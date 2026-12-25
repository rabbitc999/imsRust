//! 基于 `sqlx` 的多方言会话、事务与模型读写。
//!
//! 会话持有当前方言对应的连接池，不绑定业务模型；所有 SQL 由 `ModelMeta`、查询构建器与
//! `crates/ims-db/sql/` 中的方言模板生成，读写字段以 Rust 字段名进出，行映射把 `t_<column>` 还原成
//! `FieldDef::name`。写入前按字段校验规则统一校验，校验失败只抛业务语言提示，绝不放行非法数据到数据库。

use crate::dialect_manager::{dialect_impl, Dialect, DialectManager, SqlDialect};
use crate::policy::{MySqlTxMode, MYSQL_SLOW_TX_WARN_MS};
use crate::query::{Query, SqlStatement, MAIN_ALIAS};
use crate::sql;
use crate::value::SqlValue;
use ims_common::error::ApiError;
use ims_common::meta::{FieldDef, FieldType, ModelMeta, RustType};
use serde_json::{json, Map, Value};
use sqlx::encode::IsNull;
use sqlx::mysql::{MySql, MySqlArguments, MySqlPool, MySqlPoolOptions};
use sqlx::postgres::{PgArgumentBuffer, PgArguments, PgPool, PgPoolOptions, PgTypeInfo};
use sqlx::sqlite::{Sqlite, SqliteArguments, SqlitePool, SqlitePoolOptions};
use sqlx::{Column, Encode, Executor, Postgres, Row, Type, TypeInfo};
use rust_decimal::prelude::ToPrimitive;
use std::str::FromStr;
use std::time::Instant;
use uuid::Uuid;

/// 一个数据库事务句柄，按当前方言包装 PostgreSQL、MySQL 或 SQLite 的原生事务。
///
/// MySQL 在「自动提交优先」模式下使用 `MySqlAutocommit` 变体：写入逐条自动提交，
/// 提交与回滚均为空操作；业务需要原子性时应通过 `Db::begin_strict` 获取原生事务。
pub enum Tx<'a> {
    /// PostgreSQL 事务。
    Postgres(sqlx::Transaction<'a, Postgres>),
    /// MySQL / MariaDB 原生事务。
    MySql(sqlx::Transaction<'a, MySql>),
    /// SQLite 事务。
    Sqlite(sqlx::Transaction<'a, Sqlite>),
    /// MySQL 自动提交优先模式下的软事务句柄，仅复用连接池不开启显式事务。
    MySqlAutocommit(MySqlPool),
}

/// 事务提交与回滚：按内部方言分派到对应驱动的原生事务。
impl<'a> Tx<'a> {
    /// 返回当前事务所属的数据库方言。
    pub fn dialect(&self) -> Dialect {
        match self {
            Tx::Postgres(_) => Dialect::Postgres,
            Tx::MySql(_) | Tx::MySqlAutocommit(_) => Dialect::MySql,
            Tx::Sqlite(_) => Dialect::Sqlite,
        }
    }

    /// 判断当前句柄是否为真正的原生事务；软事务返回 `false`。
    pub fn is_strict(&self) -> bool {
        !matches!(self, Tx::MySqlAutocommit(_))
    }

    /// 提交事务并释放连接；软事务无待提交内容，直接返回成功。
    pub async fn commit(self) -> Result<(), sqlx::Error> {
        match self {
            Tx::Postgres(tx) => tx.commit().await,
            Tx::MySql(tx) => tx.commit().await,
            Tx::Sqlite(tx) => tx.commit().await,
            Tx::MySqlAutocommit(_) => Ok(()),
        }
    }

    /// 回滚事务并释放连接；软事务无法撤销已自动提交的语句，仅记录告警。
    pub async fn rollback(self) -> Result<(), sqlx::Error> {
        match self {
            Tx::Postgres(tx) => tx.rollback().await,
            Tx::MySql(tx) => tx.rollback().await,
            Tx::Sqlite(tx) => tx.rollback().await,
            Tx::MySqlAutocommit(_) => {
                tracing::warn!("自动提交模式下无法回滚前置写入，请检查业务补偿流程");
                Ok(())
            }
        }
    }
}

/// 分页结果，页码从 1 开始，无数据时总页数为 0。
pub struct PageResult {
    /// 当前页数据行，键为 Rust 字段名，由 `t_<column>` 列别名还原而来。
    pub rows: Vec<Map<String, Value>>,
    /// 满足条件的总行数。
    pub total: i64,
    /// 当前页码，从 1 开始。
    pub page: i64,
    /// 每页条数。
    pub size: i64,
    /// 总页数，`total` 为 0 时为 0。
    pub pages: i64,
}

/// 当前连接池后端，三种方言各自持有原生连接池。
#[derive(Clone)]
enum Backend {
    Postgres(PgPool),
    MySql(MySqlPool),
    Sqlite(SqlitePool),
}

/// 无状态的数据库访问门面，可自由克隆并跨任务共享。
#[derive(Clone)]
pub struct Db {
    backend: Backend,
    dialect: Dialect,
    /// MySQL 事务模式；其他方言忽略该值。
    mysql_tx_mode: MySqlTxMode,
}

/// 会话门面：区分连接池直连与事务内执行，写操作统一先校验再按方言模板生成 SQL。
impl Db {
    /// 按连接串协议自动识别方言并建立连接池。
    ///
    /// 连接失败在启动期直接暴露，避免运行时第一条请求才报错；连接串解析失败时
    /// 返回业务语言提示且不回显凭据。
    pub async fn connect(url: &str) -> Result<Self, ApiError> {
        let dialect = DialectManager::from_url(url).map_err(ApiError::internal)?;
        Self::connect_with(dialect, url).await
    }

    /// 以显式方言建立连接池，并校验连接串协议与方言一致。
    pub async fn connect_with(dialect: Dialect, url: &str) -> Result<Self, ApiError> {
        // ---- 校验连接串协议，避免连到与配置不符的数据库 ----
        let manager = DialectManager::new(dialect);
        if let Err(message) = manager.validate_url(url) {
            return Err(ApiError::internal(message));
        }
        let trimmed = url.trim();
        let backend = match dialect {
            Dialect::Postgres => {
                let pool = PgPoolOptions::new()
                    .max_connections(10)
                    .connect(trimmed)
                    .await
                    .map_err(map_db_error)?;
                Backend::Postgres(pool)
            }
            Dialect::MySql => {
                // MariaDB 与 MySQL 协议兼容，连接驱动统一使用 mysql 协议头。
                let normalized = if trimmed.to_ascii_lowercase().starts_with("mariadb:") {
                    format!("mysql:{}", &trimmed["mariadb:".len()..])
                } else {
                    trimmed.to_string()
                };
                let pool = MySqlPoolOptions::new()
                    .max_connections(10)
                    .connect(&normalized)
                    .await
                    .map_err(map_db_error)?;
                Backend::MySql(pool)
            }
            Dialect::Sqlite => {
                // 内存库每个连接各自独立，连接池固定为单连接以共享同一份内存数据。
                let is_memory = trimmed.contains(":memory:");
                let normalized = if is_memory {
                    "sqlite::memory:".to_string()
                } else {
                    trimmed.to_string()
                };
                let max_connections = if is_memory { 1 } else { 10 };
                let options = sqlx::sqlite::SqliteConnectOptions::from_str(&normalized)
                    .map_err(map_db_error)?
                    .create_if_missing(true);
                let pool = SqlitePoolOptions::new()
                    .max_connections(max_connections)
                    .connect_with(options)
                    .await
                    .map_err(map_db_error)?;
                Backend::Sqlite(pool)
            }
        };
        Ok(Self {
            backend,
            dialect,
            mysql_tx_mode: MySqlTxMode::default(),
        })
    }

    /// 设置 MySQL 事务模式并返回新的会话门面；其他方言不受影响。
    pub fn with_mysql_tx_mode(mut self, mode: MySqlTxMode) -> Self {
        self.mysql_tx_mode = mode;
        self
    }

    /// 返回当前配置的 MySQL 事务模式。
    pub fn mysql_tx_mode(&self) -> MySqlTxMode {
        self.mysql_tx_mode
    }

    /// 返回当前连接使用的 SQL 方言。
    pub fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// 返回当前方言的语法实现。
    pub fn dialect_impl(&self) -> &'static dyn SqlDialect {
        dialect_impl(self.dialect)
    }

    /// 暴露 PostgreSQL 连接池；仅当前后端为 PostgreSQL 时返回 `Some`。
    pub fn pg_pool(&self) -> Option<&PgPool> {
        match &self.backend {
            Backend::Postgres(pool) => Some(pool),
            _ => None,
        }
    }

    /// 暴露 MySQL 连接池；仅当前后端为 MySQL 时返回 `Some`。
    pub fn mysql_pool(&self) -> Option<&MySqlPool> {
        match &self.backend {
            Backend::MySql(pool) => Some(pool),
            _ => None,
        }
    }

    /// 暴露 SQLite 连接池；仅当前后端为 SQLite 时返回 `Some`。
    pub fn sqlite_pool(&self) -> Option<&SqlitePool> {
        match &self.backend {
            Backend::Sqlite(pool) => Some(pool),
            _ => None,
        }
    }

    /// 取得显式事务句柄，调用方负责 commit/rollback；与 `transaction` 回调写法二选一。
    ///
    /// 默认 MySQL 使用原生短事务；显式启用自动提交优先模式时返回软事务句柄，单条语句立即生效。
    /// PostgreSQL 与 SQLite 始终返回原生事务。
    pub async fn begin(&self) -> Result<Tx<'static>, ApiError> {
        self.begin_inner(false).await
    }

    /// 强制取得原生事务句柄，忽略 MySQL 自动提交优先策略。
    ///
    /// 供支付、资格核销与状态同步等必须整体成功或整体失败的关键路径使用。
    pub async fn begin_strict(&self) -> Result<Tx<'static>, ApiError> {
        self.begin_inner(true).await
    }

    /// 按严格标记选择是否开启原生事务。
    async fn begin_inner(&self, strict: bool) -> Result<Tx<'static>, ApiError> {
        match &self.backend {
            Backend::Postgres(pool) => Ok(Tx::Postgres(pool.begin().await.map_err(map_db_error)?)),
            Backend::MySql(pool) => {
                if !strict && self.mysql_tx_mode == MySqlTxMode::AutocommitFirst {
                    return Ok(Tx::MySqlAutocommit(pool.clone()));
                }
                Ok(Tx::MySql(pool.begin().await.map_err(map_db_error)?))
            }
            Backend::Sqlite(pool) => Ok(Tx::Sqlite(pool.begin().await.map_err(map_db_error)?)),
        }
    }

    /// 执行原始语句，按结果列的实际数据库类型动态解码。
    pub async fn query(&self, stmt: &SqlStatement) -> Result<Vec<Vec<SqlValue>>, ApiError> {
        let (_, rows) = self.fetch_rows_pool(stmt).await?;
        Ok(rows)
    }

    /// 在指定事务句柄上执行原始语句，动态解码结果列。
    pub async fn query_tx(
        tx: &mut Tx<'_>,
        stmt: &SqlStatement,
    ) -> Result<Vec<Vec<SqlValue>>, ApiError> {
        let (_, rows) = Self::fetch_rows_tx(tx, stmt).await?;
        Ok(rows)
    }

    /// 执行写语句，返回受影响行数。
    pub async fn execute(&self, stmt: &SqlStatement) -> Result<u64, ApiError> {
        match &self.backend {
            Backend::Postgres(pool) => execute_pg(pool, stmt).await,
            Backend::MySql(pool) => execute_mysql(pool, stmt).await,
            Backend::Sqlite(pool) => execute_sqlite(pool, stmt).await,
        }
    }

    /// 在指定事务句柄上执行写语句，保证钩子、实体与审计共用同一事务。
    pub async fn execute_on(
        &self,
        tx: &mut Tx<'_>,
        stmt: &SqlStatement,
    ) -> Result<u64, ApiError> {
        Self::execute_tx(tx, stmt).await
    }

    /// 在指定事务句柄上按查询取全部行，结果以 Rust 字段名索引。
    pub async fn select_all_on(
        &self,
        tx: &mut Tx<'_>,
        query: &Query<'_>,
    ) -> Result<Vec<Map<String, Value>>, ApiError> {
        let adapted = adapt_query(query, self.dialect);
        let stmt = adapted.build();
        let (columns, rows) = Self::fetch_rows_tx(tx, &stmt).await?;
        let mapping = column_mapping(adapted.meta, &adapted, &columns);
        Ok(rows.into_iter().map(|values| map_row(values, &mapping)).collect())
    }

    /// 在指定事务句柄上统计符合条件的行数。
    pub async fn count_on(
        &self,
        tx: &mut Tx<'_>,
        query: &Query<'_>,
    ) -> Result<i64, ApiError> {
        let adapted = adapt_query(query, self.dialect);
        let stmt = adapted.build_count();
        let (_, rows) = Self::fetch_rows_tx(tx, &stmt).await?;
        Ok(rows.first().and_then(|r| r.first()).map(count_value).unwrap_or(0))
    }

    /// 在短事务中执行一组写操作：正常返回即提交，任意错误即回滚。
    ///
    /// 回调接收 `&mut Tx` 并返回装箱异步块，因此实体写入、关联表与审计日志可以共用
    /// 同一句柄；MySQL 默认使用原生短事务，超过告警阈值时记录内部日志提示排查长事务。
    pub async fn transaction<F, T>(&self, f: F) -> Result<T, ApiError>
    where
        F: for<'c, 'a> FnOnce(&'c mut Tx<'a>) -> futures::future::BoxFuture<'c, Result<T, ApiError>>,
    {
        self.run_transaction(false, f).await
    }

    /// 强制在原生短事务中执行一组写操作，保证整组写入的原子性。
    pub async fn transaction_strict<F, T>(&self, f: F) -> Result<T, ApiError>
    where
        F: for<'c, 'a> FnOnce(&'c mut Tx<'a>) -> futures::future::BoxFuture<'c, Result<T, ApiError>>,
    {
        self.run_transaction(true, f).await
    }

    /// 事务回调的统一执行骨架，按严格标记选择句柄并处理提交与回滚。
    async fn run_transaction<F, T>(&self, strict: bool, f: F) -> Result<T, ApiError>
    where
        F: for<'c, 'a> FnOnce(&'c mut Tx<'a>) -> futures::future::BoxFuture<'c, Result<T, ApiError>>,
    {
        let started = Instant::now();
        let mut tx = self.begin_inner(strict).await?;
        let outcome = f(&mut tx).await;
        // ---- MySQL 长事务告警：长锁与元数据锁会阻塞在线结构变更 ----
        if self.dialect == Dialect::MySql
            && tx.is_strict()
            && started.elapsed().as_millis() > u128::from(MYSQL_SLOW_TX_WARN_MS)
        {
            tracing::warn!(elapsed_ms = started.elapsed().as_millis(), "数据库写入耗时较长，请检查是否存在长事务");
        }
        match outcome {
            Ok(value) => {
                tx.commit().await.map_err(map_db_error)?;
                Ok(value)
            }
            Err(err) => {
                if let Err(rollback_err) = tx.rollback().await {
                    tracing::error!(error = %rollback_err, "事务回滚失败");
                }
                Err(err)
            }
        }
    }

    /// 按查询分页取数，同时统计总数。
    pub async fn select_page(
        &self,
        query: &Query<'_>,
        page: i64,
        size: i64,
    ) -> Result<PageResult, ApiError> {
        let total = self.count(query).await?;
        let page = page.max(1);
        let size = size.max(1);
        let rows = if total == 0 {
            Vec::new()
        } else {
            let mut paged = adapt_query(query, self.dialect);
            paged.limit = Some(size);
            paged.offset = Some((page - 1).saturating_mul(size));
            self.select_all(&paged).await?
        };
        let pages = if total == 0 { 0 } else { (total + size - 1) / size };
        Ok(PageResult { rows, total, page, size, pages })
    }

    /// 在事务内按查询分页取数，用于与写操作保持同一快照。
    pub async fn select_page_tx(
        &self,
        tx: &mut Tx<'_>,
        query: &Query<'_>,
        page: i64,
        size: i64,
    ) -> Result<PageResult, ApiError> {
        let total = self.count_on(tx, query).await?;
        let page = page.max(1);
        let size = size.max(1);
        let rows = if total == 0 {
            Vec::new()
        } else {
            let mut paged = adapt_query(query, self.dialect);
            paged.limit = Some(size);
            paged.offset = Some((page - 1).saturating_mul(size));
            self.select_all_on(tx, &paged).await?
        };
        let pages = if total == 0 { 0 } else { (total + size - 1) / size };
        Ok(PageResult { rows, total, page, size, pages })
    }

    /// 按查询取全部匹配行，结果以 Rust 字段名索引。
    pub async fn select_all(
        &self,
        query: &Query<'_>,
    ) -> Result<Vec<Map<String, Value>>, ApiError> {
        let adapted = adapt_query(query, self.dialect);
        let stmt = adapted.build();
        let (columns, rows) = self.fetch_rows_pool(&stmt).await?;
        let mapping = column_mapping(adapted.meta, &adapted, &columns);
        Ok(rows.into_iter().map(|values| map_row(values, &mapping)).collect())
    }

    /// 按查询统计总行数。
    pub async fn count(&self, query: &Query<'_>) -> Result<i64, ApiError> {
        let adapted = adapt_query(query, self.dialect);
        let stmt = adapted.build_count();
        let (_, rows) = self.fetch_rows_pool(&stmt).await?;
        Ok(rows.first().and_then(|r| r.first()).map(count_value).unwrap_or(0))
    }

    /// 按主键取单条记录，结果以 Rust 字段名索引。
    pub async fn find_by_id(
        &self,
        meta: &ModelMeta,
        id: &str,
    ) -> Result<Option<Map<String, Value>>, ApiError> {
        let query = find_query(meta, id, self.dialect);
        let stmt = query.build();
        let (columns, rows) = self.fetch_rows_pool(&stmt).await?;
        let mapping = column_mapping(meta, &query, &columns);
        Ok(rows.into_iter().next().map(|values| map_row(values, &mapping)))
    }

    /// 在事务内按主键取单条记录。
    pub async fn find_by_id_tx(
        &self,
        tx: &mut Tx<'_>,
        meta: &ModelMeta,
        id: &str,
    ) -> Result<Option<Map<String, Value>>, ApiError> {
        let query = find_query(meta, id, self.dialect);
        let stmt = query.build();
        let (columns, rows) = Self::fetch_rows_tx(tx, &stmt).await?;
        let mapping = column_mapping(meta, &query, &columns);
        Ok(rows.into_iter().next().map(|values| map_row(values, &mapping)))
    }

    /// 新增一条记录：先校验全部字段，再补 UUID 主键，忽略未知键与非列字段。
    ///
    /// 校验在生成 SQL 前完成，保证错误提示始终是业务语言且不产生半条写入。
    pub async fn insert(
        &self,
        tx: &mut Tx<'_>,
        meta: &ModelMeta,
        row: &Map<String, Value>,
    ) -> Result<String, ApiError> {
        let (id, stmt) = build_insert_stmt(self.dialect, meta, row)?;
        Self::execute_tx(tx, &stmt).await?;
        Ok(id)
    }

    /// 按主键更新已提供的字段；主键字段永不更新，未提供字段不参与校验。
    pub async fn update(
        &self,
        tx: &mut Tx<'_>,
        meta: &ModelMeta,
        id: &str,
        row: &Map<String, Value>,
    ) -> Result<u64, ApiError> {
        let Some(stmt) = build_update_stmt(self.dialect, meta, id, row)? else {
            return Ok(0);
        };
        Self::execute_tx(tx, &stmt).await
    }

    /// 按主键删除一条记录。
    pub async fn delete_by_id(
        &self,
        tx: &mut Tx<'_>,
        meta: &ModelMeta,
        id: &str,
    ) -> Result<u64, ApiError> {
        let dialect = self.dialect_impl();
        let where_clause = format!(
            "{} = {}",
            dialect.quote(meta.id_column()),
            dialect.placeholder(1)
        );
        let sql = sql::render(
            self.dialect,
            "delete_rows",
            &json!({"target": dialect.quote(meta.table), "where": where_clause}),
        )?;
        let stmt = SqlStatement {
            sql,
            params: vec![SqlValue::Str(id.to_string())],
        };
        Self::execute_tx(tx, &stmt).await
    }

    // ---- 内部执行与映射 ----

    /// 在连接池上取全部行并返回列名与按列顺序解码的值。
    async fn fetch_rows_pool(
        &self,
        stmt: &SqlStatement,
    ) -> Result<(Vec<String>, Vec<Vec<SqlValue>>), ApiError> {
        match &self.backend {
            Backend::Postgres(pool) => fetch_pg(pool, stmt).await,
            Backend::MySql(pool) => fetch_mysql(pool, stmt).await,
            Backend::Sqlite(pool) => fetch_sqlite(pool, stmt).await,
        }
    }

    /// 在事务句柄上取全部行，事务方言决定解码器。
    async fn fetch_rows_tx(
        tx: &mut Tx<'_>,
        stmt: &SqlStatement,
    ) -> Result<(Vec<String>, Vec<Vec<SqlValue>>), ApiError> {
        match tx {
            Tx::Postgres(inner) => fetch_pg(&mut **inner, stmt).await,
            Tx::MySql(inner) => fetch_mysql(&mut **inner, stmt).await,
            Tx::Sqlite(inner) => fetch_sqlite(&mut **inner, stmt).await,
            Tx::MySqlAutocommit(pool) => fetch_mysql(&*pool, stmt).await,
        }
    }

    /// 在事务句柄上执行写语句，返回受影响行数；供结构同步等内部端点复用。
    pub async fn execute_tx(tx: &mut Tx<'_>, stmt: &SqlStatement) -> Result<u64, ApiError> {
        match tx {
            Tx::Postgres(inner) => execute_pg(&mut **inner, stmt).await,
            Tx::MySql(inner) => execute_mysql(&mut **inner, stmt).await,
            Tx::Sqlite(inner) => execute_sqlite(&mut **inner, stmt).await,
            Tx::MySqlAutocommit(pool) => execute_mysql(&*pool, stmt).await,
        }
    }
}

// ---- 查询适配与写语句构建 ----

/// 克隆查询并改用当前连接方言，调用方无需逐个感知实际数据库类型。
fn adapt_query<'a>(query: &Query<'a>, dialect: Dialect) -> Query<'a> {
    let mut adapted = query.clone();
    adapted.dialect = dialect;
    adapted
}

/// 构造按主键读取单行且只取一条的查询。
fn find_query<'a>(meta: &'a ModelMeta, id: &str, dialect: Dialect) -> Query<'a> {
    let mut query = Query::with_dialect(meta, dialect);
    query.where_eq(meta.id_column(), SqlValue::Str(id.to_string()));
    query.limit = Some(1);
    query
}

/// 把计数结果统一收敛为 64 位整数，兼容三种数据库返回数值类型差异。
fn count_value(value: &SqlValue) -> i64 {
    match value {
        SqlValue::Long(n) => *n,
        SqlValue::Int(n) => i64::from(*n),
        SqlValue::Decimal(d) => d.to_i64().unwrap_or(0),
        _ => 0,
    }
}

/// 校验字段并生成插入语句与生成的主键，不执行数据库写入。
fn build_insert_stmt(
    dialect: Dialect,
    meta: &ModelMeta,
    row: &Map<String, Value>,
) -> Result<(String, SqlStatement), ApiError> {
    let impl_ = dialect_impl(dialect);
    let id_field = meta.id_field();
    let provided_id = row
        .get(id_field.name)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let id = provided_id.unwrap_or_else(|| Uuid::new_v4().to_string());

    // ---- 先校验再拼装 INSERT ----
    let mut columns: Vec<&'static str> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    for field in meta.column_fields() {
        if field.fixed && field.ty != FieldType::ModelId {
            continue;
        }
        let raw = if field.ty == FieldType::ModelId {
            Some(Value::String(id.clone()))
        } else {
            row.get(field.name).cloned()
        };
        if let Some(value) = validate_field(field, raw.as_ref())? {
            columns.push(field.column);
            params.push(value);
        }
    }
    let quoted_columns = columns
        .iter()
        .map(|column| impl_.quote(column))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = (1..=params.len())
        .map(|index| impl_.placeholder(index))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = sql::render(
        dialect,
        "insert_row",
        &json!({
            "table": impl_.quote(meta.table),
            "columns": quoted_columns,
            "placeholders": placeholders,
        }),
    )?;
    Ok((id, SqlStatement { sql, params }))
}

/// 校验并生成按主键更新语句；没有任何可更新字段时返回 `None`。
fn build_update_stmt(
    dialect: Dialect,
    meta: &ModelMeta,
    id: &str,
    row: &Map<String, Value>,
) -> Result<Option<SqlStatement>, ApiError> {
    let impl_ = dialect_impl(dialect);
    // ---- 组装可写字段赋值 ----
    let mut assignments: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    for field in meta.column_fields() {
        // 主键与固定字段不允许通过普通更新改写。
        if field.ty == FieldType::ModelId || field.fixed {
            continue;
        }
        let Some(raw) = row.get(field.name) else {
            continue;
        };
        let value = validate_field(field, Some(raw))?.unwrap_or(SqlValue::Null);
        params.push(value);
        assignments.push(format!(
            "{} = {}",
            impl_.quote(field.column),
            impl_.placeholder(params.len())
        ));
    }
    // ---- 生成并执行 UPDATE ----
    if assignments.is_empty() {
        return Ok(None);
    }
    params.push(SqlValue::Str(id.to_string()));
    let where_clause = format!(
        "{} = {}",
        impl_.quote(meta.id_column()),
        impl_.placeholder(params.len())
    );
    let sql = sql::render(
        dialect,
        "update_rows",
        &json!({
            "table": impl_.quote(meta.table),
            "assignments": assignments.join(", "),
            "where": where_clause,
        }),
    )?;
    Ok(Some(SqlStatement { sql, params }))
}

// ---- 三方言原始执行与参数绑定 ----

/// 在 PostgreSQL 执行器上查询并按实际列类型解码。
async fn fetch_pg<'c, E>(
    exec: E,
    stmt: &SqlStatement,
) -> Result<(Vec<String>, Vec<Vec<SqlValue>>), ApiError>
where
    E: Executor<'c, Database = Postgres>,
{
    let q = bind_pg(sqlx::query(&stmt.sql), &stmt.params);
    let rows = q.fetch_all(exec).await.map_err(map_db_error)?;
    let mut columns = Vec::new();
    let mut result = Vec::with_capacity(rows.len());
    for row in &rows {
        if columns.is_empty() {
            columns = row.columns().iter().map(|c| c.name().to_string()).collect();
        }
        let mut values = Vec::with_capacity(row.columns().len());
        for col in row.columns() {
            let raw = row.try_get_raw(col.ordinal()).map_err(map_db_error)?;
            values.push(SqlValue::from_pg_value(&raw)?);
        }
        result.push(values);
    }
    Ok((columns, result))
}

/// 在 MySQL 执行器上查询并按实际列类型解码。
async fn fetch_mysql<'c, E>(
    exec: E,
    stmt: &SqlStatement,
) -> Result<(Vec<String>, Vec<Vec<SqlValue>>), ApiError>
where
    E: Executor<'c, Database = MySql>,
{
    let q = bind_mysql(sqlx::query(&stmt.sql), &stmt.params);
    let rows = q.fetch_all(exec).await.map_err(map_db_error)?;
    let mut columns = Vec::new();
    let mut result = Vec::with_capacity(rows.len());
    for row in &rows {
        if columns.is_empty() {
            columns = row.columns().iter().map(|c| c.name().to_string()).collect();
        }
        let mut values = Vec::with_capacity(row.columns().len());
        for col in row.columns() {
            let raw = row.try_get_raw(col.ordinal()).map_err(map_db_error)?;
            values.push(SqlValue::from_mysql_value(&raw)?);
        }
        result.push(values);
    }
    Ok((columns, result))
}

/// 在 SQLite 执行器上查询并按存储类别解码。
async fn fetch_sqlite<'c, E>(
    exec: E,
    stmt: &SqlStatement,
) -> Result<(Vec<String>, Vec<Vec<SqlValue>>), ApiError>
where
    E: Executor<'c, Database = Sqlite>,
{
    let q = bind_sqlite(sqlx::query(&stmt.sql), &stmt.params);
    let rows = q.fetch_all(exec).await.map_err(map_db_error)?;
    let mut columns = Vec::new();
    let mut result = Vec::with_capacity(rows.len());
    for row in &rows {
        if columns.is_empty() {
            columns = row.columns().iter().map(|c| c.name().to_string()).collect();
        }
        let mut values = Vec::with_capacity(row.columns().len());
        for col in row.columns() {
            values.push(SqlValue::from_sqlite_row(row, col.ordinal())?);
        }
        result.push(values);
    }
    Ok((columns, result))
}

/// 在 PostgreSQL 执行器上执行写语句。
async fn execute_pg<'c, E>(exec: E, stmt: &SqlStatement) -> Result<u64, ApiError>
where
    E: Executor<'c, Database = Postgres>,
{
    let q = bind_pg(sqlx::query(&stmt.sql), &stmt.params);
    let result = q.execute(exec).await.map_err(map_db_error)?;
    Ok(result.rows_affected())
}

/// 在 MySQL 执行器上执行写语句。
async fn execute_mysql<'c, E>(exec: E, stmt: &SqlStatement) -> Result<u64, ApiError>
where
    E: Executor<'c, Database = MySql>,
{
    let q = bind_mysql(sqlx::query(&stmt.sql), &stmt.params);
    let result = q.execute(exec).await.map_err(map_db_error)?;
    Ok(result.rows_affected())
}

/// 在 SQLite 执行器上执行写语句。
async fn execute_sqlite<'c, E>(exec: E, stmt: &SqlStatement) -> Result<u64, ApiError>
where
    E: Executor<'c, Database = Sqlite>,
{
    let q = bind_sqlite(sqlx::query(&stmt.sql), &stmt.params);
    let result = q.execute(exec).await.map_err(map_db_error)?;
    Ok(result.rows_affected())
}

/// 将 SQL 占位符参数按顺序绑定到 PostgreSQL 查询。
fn bind_pg<'q>(
    mut q: sqlx::query::Query<'q, Postgres, PgArguments>,
    params: &'q [SqlValue],
) -> sqlx::query::Query<'q, Postgres, PgArguments> {
    for value in params {
        q = match value {
            // 无类型 NULL（OID 705）由 PostgreSQL 按目标列推断类型，兼容所有可空列。
            SqlValue::Null => q.bind(SqlNull),
            SqlValue::Str(v) => q.bind(v.clone()),
            SqlValue::Int(v) => q.bind(*v),
            SqlValue::Long(v) => q.bind(*v),
            SqlValue::Decimal(v) => q.bind(*v),
            SqlValue::Bool(v) => q.bind(*v),
            SqlValue::Date(v) => q.bind(*v),
            SqlValue::DateTime(v) => q.bind(*v),
            SqlValue::Bytes(v) => q.bind(v.clone()),
        };
    }
    q
}

/// 将 SQL 占位符参数按顺序绑定到 MySQL 查询；空值绑定为无类型空值。
fn bind_mysql<'q>(
    mut q: sqlx::query::Query<'q, MySql, MySqlArguments>,
    params: &'q [SqlValue],
) -> sqlx::query::Query<'q, MySql, MySqlArguments> {
    for value in params {
        q = match value {
            SqlValue::Null => q.bind(Option::<String>::None),
            SqlValue::Str(v) => q.bind(v.clone()),
            SqlValue::Int(v) => q.bind(*v),
            SqlValue::Long(v) => q.bind(*v),
            SqlValue::Decimal(v) => q.bind(*v),
            SqlValue::Bool(v) => q.bind(*v),
            SqlValue::Date(v) => q.bind(*v),
            SqlValue::DateTime(v) => q.bind(*v),
            SqlValue::Bytes(v) => q.bind(v.clone()),
        };
    }
    q
}

/// 将 SQL 占位符参数按顺序绑定到 SQLite 查询。
///
/// SQLite 使用动态亲和类型，日期时间按固定格式文本存储、小数按文本绑定以保留精度。
fn bind_sqlite<'q>(
    mut q: sqlx::query::Query<'q, Sqlite, SqliteArguments<'q>>,
    params: &'q [SqlValue],
) -> sqlx::query::Query<'q, Sqlite, SqliteArguments<'q>> {
    for value in params {
        q = match value {
            SqlValue::Null => q.bind(Option::<String>::None),
            SqlValue::Str(v) => q.bind(v.clone()),
            SqlValue::Int(v) => q.bind(*v),
            SqlValue::Long(v) => q.bind(*v),
            SqlValue::Decimal(v) => q.bind(v.to_string()),
            SqlValue::Bool(v) => q.bind(*v),
            SqlValue::Date(v) => q.bind(v.format("%Y-%m-%d").to_string()),
            SqlValue::DateTime(v) => q.bind(v.format("%Y-%m-%d %H:%M:%S").to_string()),
            SqlValue::Bytes(v) => q.bind(v.clone()),
        };
    }
    q
}

// ---- 校验与行映射 ----

/// 校验单个字段并把原始值转成 `SqlValue`；空值返回 `None`。
fn validate_field(field: &FieldDef, raw: Option<&Value>) -> Result<Option<SqlValue>, ApiError> {
    // ---- 空值与非空校验 ----
    let v = field.validator;
    let is_blank = raw.is_none()
        || raw.is_some_and(|r| match r {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            _ => false,
        });
    if is_blank && v.not_null {
        let msg = v
            .not_null_msg
            .map(str::to_string)
            .unwrap_or_else(|| format!("字段「{}」不能为空", field.text));
        return Err(ApiError::bad_request(msg));
    }
    if is_blank {
        return Ok(None);
    }
    let mut value = SqlValue::from_json(raw.unwrap_or(&Value::Null), field.rust)?;
    if value.is_blank() {
        if v.not_null {
            return Err(ApiError::bad_request(format!("字段「{}」不能为空", field.text)));
        }
        return Ok(None);
    }
    // ---- 数值范围与文本长度校验 ----
    let text = value.as_text();
    if v.max > 0 && v.max < i32::MAX {
        let lower = v.min.max(0);
        match field.rust {
            RustType::Int | RustType::Long | RustType::Decimal => {
                let decimal = rust_decimal::Decimal::from_str_exact(text.trim())
                    .ok()
                    .or_else(|| text.trim().parse::<rust_decimal::Decimal>().ok());
                let out_of_range = decimal.is_some_and(|d| {
                    d < rust_decimal::Decimal::from(v.min)
                        || d > rust_decimal::Decimal::from(v.max)
                });
                if out_of_range {
                    let msg = v.length_msg.map(str::to_string).unwrap_or_else(|| {
                        format!("字段「{}」必须在 {} 到 {} 之间", field.text, v.min, v.max)
                    });
                    return Err(ApiError::bad_request(msg));
                }
            }
            _ => {
                let len = text.chars().count() as i32;
                if len < lower || len > v.max {
                    let msg = v.length_msg.map(str::to_string).unwrap_or_else(|| {
                        format!("字段「{}」长度必须在 {} 到 {} 之间", field.text, lower, v.max)
                    });
                    return Err(ApiError::bad_request(msg));
                }
            }
        }
    }
    // ---- 正则与枚举取值校验 ----
    if let Some(pattern) = v.pattern {
        let regex = regex::Regex::new(pattern).map_err(|_| {
            ApiError::internal("字段校验规则配置有误，请联系管理员")
        })?;
        if !regex.is_match(text.trim()) {
            let msg = v
                .pattern_msg
                .map(str::to_string)
                .unwrap_or_else(|| format!("字段「{}」格式不正确", field.text));
            return Err(ApiError::bad_request(msg));
        }
    }
    if let Some(options) = field.by_enum {
        let matched = options
            .iter()
            .find(|(constant, label)| *constant == text.trim() || *label == text.trim())
            .map(|(constant, _)| *constant);
        match matched {
            Some(constant) => value = SqlValue::Str(constant.to_string()),
            None => {
                return Err(ApiError::bad_request(format!(
                    "字段「{}」的取值不在允许范围内",
                    field.text
                )))
            }
        }
    }
    Ok(Some(value))
}

// ---- 无类型空值 ----
/// 无类型空值编码器，避免 `None::<String>` 被固定推断成文本类型。
struct SqlNull;

/// 将 `SqlNull` 编码为 SQL NULL，不写入任何字节。
impl<'q> Encode<'q, Postgres> for SqlNull {
    /// 始终返回 `IsNull::Yes`，让 PostgreSQL 按目标列推断类型。
    fn encode_by_ref(
        &self,
        _buf: &mut PgArgumentBuffer,
    ) -> Result<IsNull, Box<dyn std::error::Error + Send + Sync>> {
        Ok(IsNull::Yes)
    }
}

/// 声明无类型 UNKNOWN（OID 705），避免固定推断成文本列。
impl Type<Postgres> for SqlNull {
    /// 返回 PostgreSQL UNKNOWN 类型信息。
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_oid(sqlx::postgres::types::Oid(705))
    }

    /// 只与 UNKNOWN 或自身类型兼容。
    fn compatible(ty: &PgTypeInfo) -> bool {
        ty.name() == "UNKNOWN" || ty == &Self::type_info()
    }
}

/// 建立「结果列别名 → (Rust 字段名, Rust 类型)」的映射。
fn column_mapping(
    meta: &ModelMeta,
    query: &Query<'_>,
    columns: &[String],
) -> Vec<Option<(String, RustType)>> {
    let extras = query.extra_selects();
    columns
        .iter()
        .map(|name| {
            let key = name.strip_prefix(MAIN_ALIAS).unwrap_or(name);
            if let Some(field) = meta.field_by_column(key) {
                return Some((field.name.to_string(), field.rust));
            }
            if let Some(field) = meta.field(key) {
                return Some((field.name.to_string(), field.rust));
            }
            extras
                .iter()
                .find(|(alias, _, _)| alias == name || alias == key)
                .map(|(alias, _, rust)| {
                    let out = alias.strip_prefix(MAIN_ALIAS).unwrap_or(alias);
                    (out.to_string(), *rust)
                })
        })
        .collect()
}

/// 按映射把一行数据库值转成以 Rust 字段名索引的 JSON 对象。
fn map_row(values: Vec<SqlValue>, mapping: &[Option<(String, RustType)>]) -> Map<String, Value> {
    let mut row = Map::new();
    for (index, value) in values.into_iter().enumerate() {
        if let Some((name, rust)) = mapping.get(index).and_then(|m| m.as_ref()) {
            row.insert(name.clone(), value.to_json(*rust));
        }
    }
    row
}

/// 把驱动错误收敛成业务语言提示，细节只写内部日志。
fn map_db_error(err: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db) = &err {
        match db.kind() {
            sqlx::error::ErrorKind::UniqueViolation => {
                return ApiError::conflict("记录已存在，请勿重复提交")
            }
            sqlx::error::ErrorKind::ForeignKeyViolation => {
                return ApiError::bad_request("关联数据不存在或仍被引用")
            }
            sqlx::error::ErrorKind::NotNullViolation | sqlx::error::ErrorKind::CheckViolation => {
                return ApiError::bad_request("提交的内容不符合要求")
            }
            _ => {}
        }
        if let Some(code) = db.code().as_deref() {
            match code {
                "23514" => return ApiError::bad_request("提交的内容不符合要求"),
                "22P02" => return ApiError::bad_request("提交的内容格式不正确"),
                _ => {}
            }
        }
    }
    tracing::error!(error = %err, "数据库操作失败");
    ApiError::internal("数据处理失败，请稍后重试")
}
