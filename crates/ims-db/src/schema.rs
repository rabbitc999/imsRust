//! 启动期表结构同步：只建表、只补列，不改类型、不删列。
//!
//! 通过 `information_schema` 探测当前 schema 下的表和列，行为与旧版 `SchemaSync` 一致：
//! 表不存在才建表，表存在但缺列才补列；所有新增列允许为空，避免已有数据导致补列失败。
//! 改类型或删列必须由人工迁移脚本处理，避免静默截断或丢数据。

use crate::dialect::PostgresDialect;
use crate::query::SqlStatement;
use crate::session::{Db, Tx};
use crate::value::SqlValue;
use ims_common::error::ApiError;
use ims_common::meta::{FieldType, ModelMeta};
use std::collections::HashSet;

/// 按模型元数据同步一组表的结构，整个过程在一个事务内完成。
pub async fn sync_schema(db: &Db, metas: &[&'static ModelMeta]) -> Result<(), ApiError> {
    // 先转成自有值，避免事务回调的装箱异步块借用外部生命周期。
    let db = db.clone();
    let handle = db.clone();
    let metas: Vec<&'static ModelMeta> = metas.to_vec();
    db.transaction(|tx| {
        Box::pin(async move {
            for meta in &metas {
                sync_one(&handle, tx, meta).await?;
            }
            tracing::info!(count = metas.len(), "表结构同步完成");
            Ok(())
        })
    })
    .await
}

/// 同步单张表：不存在则建表，已存在则只补缺失列，不修改既有列类型。
async fn sync_one(db: &Db, tx: &mut Tx<'_>, meta: &ModelMeta) -> Result<(), ApiError> {
    let table = PostgresDialect::quote(meta.table);
    // ---- 探测表是否存在并建表 ----
    let exists_stmt = SqlStatement {
        sql: "SELECT 1 FROM information_schema.tables WHERE table_schema = current_schema() AND table_name = $1"
            .to_string(),
        params: vec![SqlValue::Str(meta.table.to_string())],
    };
    if Db::query_on(&mut **tx, &exists_stmt).await?.is_empty() {
        // 主键列固定 VARCHAR(255) PRIMARY KEY；其余列沿用方言映射。
        let definitions: Vec<String> = meta
            .column_fields()
            .iter()
            .map(|field| {
                format!(
                    "{} {}",
                    PostgresDialect::quote(field.column),
                    PostgresDialect::column_type(field.rust, field)
                )
            })
            .collect();
        let create = SqlStatement {
            sql: format!("CREATE TABLE IF NOT EXISTS {} ({})", table, definitions.join(", ")),
            params: Vec::new(),
        };
        db.execute_on(tx, &create).await?;
        tracing::info!(table = meta.table, "已建表");
        return Ok(());
    }

    // ---- 收集已有列并补缺失列 ----
    let columns_stmt = SqlStatement {
        sql: "SELECT column_name FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1"
            .to_string(),
        params: vec![SqlValue::Str(meta.table.to_string())],
    };
    let rows = Db::query_on(&mut **tx, &columns_stmt).await?;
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
        let column_type = PostgresDialect::column_type(field.rust, field)
            .replace(" PRIMARY KEY", "");
        let add = SqlStatement {
            sql: format!(
                "ALTER TABLE {} ADD COLUMN IF NOT EXISTS {} {}",
                table,
                PostgresDialect::quote(field.column),
                column_type
            ),
            params: Vec::new(),
        };
        db.execute_on(tx, &add).await?;
        tracing::info!(table = meta.table, column = field.column, "已补列");
    }
    Ok(())
}
