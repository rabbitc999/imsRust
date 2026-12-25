//! 启动期表结构同步：只建表、只补列，不改类型、不删列。
//!
//! 通过当前方言对应的模板探测表与列是否存在：PostgreSQL 与 MySQL 读取系统目录视图，
//! SQLite 读取 `sqlite_master` 与 `pragma_table_info`。表不存在才建表，表存在但缺列才补列，
//! 所有新增列允许为空，避免已有数据导致补列失败；改类型或删列必须由人工迁移脚本处理。
//! MySQL 的建表与加列语句本身会隐式提交并持有元数据锁，因此不包外层大事务，逐条自动提交
//! 以尽快释放元数据锁；其余方言仍在单个短事务内完成同步。

use crate::dialect_manager::{dialect_impl, Dialect, SqlDialect};
use crate::query::SqlStatement;
use crate::session::{Db, Tx};
use crate::sql;
use crate::value::SqlValue;
use ims_common::error::ApiError;
use ims_common::meta::{FieldType, ModelMeta};
use serde_json::json;
use std::collections::HashSet;

/// 结构同步的执行端点：连接池自动提交或显式事务句柄。
enum SyncExec<'a, 'b> {
    /// 连接池直连，每条语句独立提交。
    Pool(&'a Db),
    /// 显式事务内执行，与其他方言的结构同步保持同一句柄。
    Tx(&'b mut Tx<'a>),
}

/// 结构同步端点的读写实现。
impl SyncExec<'_, '_> {
    /// 执行查询并按列顺序动态解码。
    async fn query(&mut self, stmt: &SqlStatement) -> Result<Vec<Vec<SqlValue>>, ApiError> {
        match self {
            SyncExec::Pool(db) => db.query(stmt).await,
            SyncExec::Tx(tx) => Db::query_tx(tx, stmt).await,
        }
    }

    /// 执行结构变更语句并返回受影响行数。
    async fn execute(&mut self, stmt: &SqlStatement) -> Result<u64, ApiError> {
        match self {
            SyncExec::Pool(db) => db.execute(stmt).await,
            SyncExec::Tx(tx) => Db::execute_tx(tx, stmt).await,
        }
    }
}

/// 按模型元数据同步一组表的结构。
///
/// MySQL 逐表自动提交以缩短元数据锁持有时间；PostgreSQL 与 SQLite 在一个短事务内完成。
pub async fn sync_schema(db: &Db, metas: &[&'static ModelMeta]) -> Result<(), ApiError> {
    let handle = db.clone();
    let metas: Vec<&'static ModelMeta> = metas.to_vec();
    // ---- MySQL：不包外层事务，逐表自动提交 ----
    if db.dialect() == Dialect::MySql {
        for meta in &metas {
            let mut exec = SyncExec::Pool(&handle);
            sync_one(&handle, &mut exec, meta).await?;
        }
        tracing::info!(count = metas.len(), "表结构同步完成");
        return Ok(());
    }
    // ---- 其他方言：共用同一短事务 ----
    db.transaction(|tx| {
        Box::pin(async move {
            for meta in &metas {
                let mut exec = SyncExec::Tx(tx);
                sync_one(&handle, &mut exec, meta).await?;
            }
            tracing::info!(count = metas.len(), "表结构同步完成");
            Ok(())
        })
    })
    .await
}

/// 同步单张表：不存在则建表，已存在则只补缺失列，不修改既有列类型。
async fn sync_one(db: &Db, exec: &mut SyncExec<'_, '_>, meta: &ModelMeta) -> Result<(), ApiError> {
    let dialect = db.dialect();
    let impl_ = dialect_impl(dialect);
    let p1 = impl_.placeholder(1);
    let table = impl_.quote(meta.table);
    // ---- 探测表是否存在并建表 ----
    let exists_sql = sql::render(dialect, "table_exists", &json!({"p1": p1}))?;
    let exists_stmt = SqlStatement {
        sql: exists_sql,
        params: vec![SqlValue::Str(meta.table.to_string())],
    };
    if exec.query(&exists_stmt).await?.is_empty() {
        let create = SqlStatement {
            sql: sql::render(
                dialect,
                "create_table",
                &json!({"table": table, "definitions": column_definitions(impl_, meta)}),
            )?,
            params: Vec::new(),
        };
        exec.execute(&create).await?;
        tracing::info!(table = meta.table, "已建表");
        return Ok(());
    }

    // ---- 收集已有列并补缺失列 ----
    let columns_sql = sql::render(dialect, "table_columns", &json!({"p1": p1}))?;
    let columns_stmt = SqlStatement {
        sql: columns_sql,
        params: vec![SqlValue::Str(meta.table.to_string())],
    };
    let rows = exec.query(&columns_stmt).await?;
    let existing: HashSet<String> = rows
        .iter()
        .filter_map(|row| row.first())
        .map(SqlValue::as_text)
        .collect();

    for field in meta.column_fields() {
        if field.ty == FieldType::AssociationModel || field.ty == FieldType::Aggregation {
            continue;
        }
        if existing
            .iter()
            .any(|name| name.eq_ignore_ascii_case(field.column))
        {
            continue;
        }
        // 补列不带主键约束：表里已有主键时再声明主键会失败。
        let column_type = impl_
            .column_type(field.rust, field)
            .replace(" PRIMARY KEY", "");
        let add = SqlStatement {
            sql: sql::render(
                dialect,
                "add_column",
                &json!({
                    "table": table,
                    "column": impl_.quote(field.column),
                    "column_type": column_type,
                }),
            )?,
            params: Vec::new(),
        };
        exec.execute(&add).await?;
        tracing::info!(table = meta.table, column = field.column, "已补列");
    }
    Ok(())
}

/// 按模型元数据生成建表列定义，主键列固定带 `PRIMARY KEY`。
fn column_definitions(impl_: &dyn SqlDialect, meta: &ModelMeta) -> String {
    meta.column_fields()
        .iter()
        .map(|field| {
            format!(
                "{} {}",
                impl_.quote(field.column),
                impl_.column_type(field.rust, field)
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}
