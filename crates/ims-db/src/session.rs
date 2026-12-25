//! 基于 `sqlx` 的 PostgreSQL 会话、事务与模型读写。
//!
//! 会话只持有连接池，不绑定业务模型；所有 SQL 由 `ModelMeta` 与 [`crate::query`] 生成，
//! 读写字段以 Rust 字段名进出，行映射把 `t_<column>` 还原成 `FieldDef::name`。
//! 写入前按字段校验规则统一校验，校验失败只抛业务语言提示，绝不放行非法数据到数据库。

use crate::dialect::PostgresDialect;
use crate::query::{Query, SqlStatement, MAIN_ALIAS};
use crate::value::SqlValue;
use ims_common::error::ApiError;
use ims_common::meta::{FieldDef, FieldType, ModelMeta, RustType};
use serde_json::{Map, Value};
use rust_decimal::prelude::ToPrimitive;
use sqlx::encode::IsNull;
use sqlx::postgres::{PgArgumentBuffer, PgArguments, PgPool, PgPoolOptions, PgTypeInfo};
use sqlx::{Column, Connection, Encode, Executor, Postgres, Row, Type, TypeInfo};
use uuid::Uuid;

/// 一个数据库事务句柄，与 `sqlx` 原生事务类型一致。
pub type Tx<'a> = sqlx::Transaction<'a, Postgres>;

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

/// 无状态的数据库访问门面，可自由克隆并跨任务共享。
#[derive(Clone)]
pub struct Db {
    pool: PgPool,
}

/// 会话门面：区分连接池直连与事务内执行，写操作统一先校验再生成 SQL。
impl Db {
    /// 建立连接池；连接失败在启动期直接暴露，避免运行时第一条请求才报错。
    pub async fn connect(url: &str) -> Result<Self, ApiError> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(url)
            .await
            .map_err(map_db_error)?;
        Ok(Self { pool })
    }

    /// 暴露底层连接池，供需要原生查询的模块复用。
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// 取得显式事务句柄，调用方负责 commit/rollback；与 `transaction` 回调写法二选一。
    pub async fn begin(&self) -> Result<Tx<'static>, ApiError> {
        self.pool.begin().await.map_err(map_db_error)
    }

    /// 执行原始语句，按结果列的实际数据库类型动态解码。
    pub async fn query(&self, stmt: &SqlStatement) -> Result<Vec<Vec<SqlValue>>, ApiError> {
        Self::query_on(&self.pool, stmt).await
    }

    /// 在指定连接或事务上执行原始语句，动态解码结果列。
    pub async fn query_on<'c, E>(
        exec: E,
        stmt: &SqlStatement,
    ) -> Result<Vec<Vec<SqlValue>>, ApiError>
    where
        E: Executor<'c, Database = Postgres>,
    {
        Self::fetch_rows_exec(exec, stmt).await.map(|(_, rows)| rows)
    }

    /// 执行写语句，返回受影响行数。
    pub async fn execute(&self, stmt: &SqlStatement) -> Result<u64, ApiError> {
        Self::execute_exec(&self.pool, stmt).await
    }

    /// 在指定执行器上执行写语句。
    pub async fn execute_exec<'c, E>(exec: E, stmt: &SqlStatement) -> Result<u64, ApiError>
    where
        E: Executor<'c, Database = Postgres>,
    {
        let q = bind_all(sqlx::query(&stmt.sql), &stmt.params);
        let result = q.execute(exec).await.map_err(map_db_error)?;
        Ok(result.rows_affected())
    }

    /// 在指定事务句柄上执行写语句，保证钩子、实体与审计共用同一事务。
    pub async fn execute_on(
        &self,
        tx: &mut Tx<'_>,
        stmt: &SqlStatement,
    ) -> Result<u64, ApiError> {
        Self::execute_exec(&mut **tx, stmt).await
    }

    /// 在指定事务句柄上按查询取全部行，结果以 Rust 字段名索引。
    pub async fn select_all_on(
        &self,
        tx: &mut Tx<'_>,
        query: &Query<'_>,
    ) -> Result<Vec<Map<String, Value>>, ApiError> {
        Self::select_all_exec(&mut **tx, query).await
    }

    /// 在指定事务句柄上统计符合条件的行数。
    pub async fn count_on(
        &self,
        tx: &mut Tx<'_>,
        query: &Query<'_>,
    ) -> Result<i64, ApiError> {
        Self::count_exec(&mut **tx, query).await
    }

    /// 在短事务中执行一组写操作：正常返回即提交，任意错误即回滚。
    ///
    /// 回调接收 `&mut Tx` 并返回装箱异步块，因此实体写入、关联表与审计日志可以共用
    /// 同一事务句柄；`sqlx` 的提交会消费事务本身，只有持有可变引用才能在回调结束后提交。
    pub async fn transaction<F, T>(&self, f: F) -> Result<T, ApiError>
    where
        F: for<'c, 'a> FnOnce(&'c mut Tx<'a>) -> futures::future::BoxFuture<'c, Result<T, ApiError>>,
    {
        let mut conn = self.pool.acquire().await.map_err(map_db_error)?;
        let mut tx = conn.begin().await.map_err(map_db_error)?;
        match f(&mut tx).await {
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
            let mut paged = query.clone();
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
        let total = Self::count_exec(&mut **tx, query).await?;
        let page = page.max(1);
        let size = size.max(1);
        let rows = if total == 0 {
            Vec::new()
        } else {
            let mut paged = query.clone();
            paged.limit = Some(size);
            paged.offset = Some((page - 1).saturating_mul(size));
            Self::select_all_exec(&mut **tx, &paged).await?
        };
        let pages = if total == 0 { 0 } else { (total + size - 1) / size };
        Ok(PageResult { rows, total, page, size, pages })
    }

    /// 按查询取全部匹配行，结果以 Rust 字段名索引。
    pub async fn select_all(
        &self,
        query: &Query<'_>,
    ) -> Result<Vec<Map<String, Value>>, ApiError> {
        Self::select_all_exec(&self.pool, query).await
    }

    /// 按查询统计总行数。
    pub async fn count(&self, query: &Query<'_>) -> Result<i64, ApiError> {
        Self::count_exec(&self.pool, query).await
    }

    /// 按主键取单条记录，结果以 Rust 字段名索引。
    pub async fn find_by_id(
        &self,
        meta: &ModelMeta,
        id: &str,
    ) -> Result<Option<Map<String, Value>>, ApiError> {
        Self::find_by_id_exec(&self.pool, meta, id).await
    }

    /// 在事务内按主键取单条记录。
    pub async fn find_by_id_tx(
        &self,
        tx: &mut Tx<'_>,
        meta: &ModelMeta,
        id: &str,
    ) -> Result<Option<Map<String, Value>>, ApiError> {
        Self::find_by_id_exec(&mut **tx, meta, id).await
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
        Self::insert_exec(&mut **tx, meta, row).await
    }

    /// 按主键更新已提供的字段；主键字段永不更新，未提供字段不参与校验。
    pub async fn update(
        &self,
        tx: &mut Tx<'_>,
        meta: &ModelMeta,
        id: &str,
        row: &Map<String, Value>,
    ) -> Result<u64, ApiError> {
        Self::update_exec(&mut **tx, meta, id, row).await
    }

    /// 按主键删除一条记录。
    pub async fn delete_by_id(
        &self,
        tx: &mut Tx<'_>,
        meta: &ModelMeta,
        id: &str,
    ) -> Result<u64, ApiError> {
        let stmt = SqlStatement {
            sql: format!(
                "DELETE FROM {} WHERE {} = $1",
                PostgresDialect::quote(meta.table),
                quoted_id_column(meta)
            ),
            params: vec![SqlValue::Str(id.to_string())],
        };
        Self::execute_exec(&mut **tx, &stmt).await
    }

    // ---- 内部执行与映射 ----

    /// 执行查询并按结果列实际类型动态解码，返回列名与逐行值。
    async fn fetch_rows_exec<'c, E>(
        exec: E,
        stmt: &SqlStatement,
    ) -> Result<(Vec<String>, Vec<Vec<SqlValue>>), ApiError>
    where
        E: Executor<'c, Database = Postgres>,
    {
        let q = bind_all(sqlx::query(&stmt.sql), &stmt.params);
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

    /// 取全部匹配行并把 `t_` 列别名映射回 Rust 字段名。
    async fn select_all_exec<'c, E>(
        exec: E,
        query: &Query<'_>,
    ) -> Result<Vec<Map<String, Value>>, ApiError>
    where
        E: Executor<'c, Database = Postgres>,
    {
        let stmt = query.build();
        let (columns, rows) = Self::fetch_rows_exec(exec, &stmt).await?;
        let mapping = column_mapping(query.meta, query, &columns);
        Ok(rows
            .into_iter()
            .map(|values| map_row(values, &mapping))
            .collect())
    }

    /// 执行计数语句并把 NUMERIC / INT / BIGINT 统一收敛为 i64。
    async fn count_exec<'c, E>(exec: E, query: &Query<'_>) -> Result<i64, ApiError>
    where
        E: Executor<'c, Database = Postgres>,
    {
        let stmt = query.build_count();
        let (_, rows) = Self::fetch_rows_exec(exec, &stmt).await?;
        Ok(rows
            .first()
            .and_then(|r| r.first())
            .and_then(|v| match v {
                SqlValue::Long(n) => Some(*n),
                SqlValue::Int(n) => Some(i64::from(*n)),
                SqlValue::Decimal(d) => d.to_i64(),
                _ => None,
            })
            .unwrap_or(0))
    }

    /// 按主键查询单条记录并映射字段名。
    async fn find_by_id_exec<'c, E>(
        exec: E,
        meta: &ModelMeta,
        id: &str,
    ) -> Result<Option<Map<String, Value>>, ApiError>
    where
        E: Executor<'c, Database = Postgres>,
    {
        let mut query = Query::of(meta);
        query.where_eq(meta.id_column(), SqlValue::Str(id.to_string()));
        query.limit = Some(1);
        let (columns, rows) = Self::fetch_rows_exec(exec, &query.build()).await?;
        let mapping = column_mapping(meta, &query, &columns);
        Ok(rows
            .into_iter()
            .next()
            .map(|values| map_row(values, &mapping)))
    }

    /// 校验全部字段后插入一行；优先使用传入主键，否则生成 UUID v4。
    async fn insert_exec<'c, E>(
        exec: E,
        meta: &ModelMeta,
        row: &Map<String, Value>,
    ) -> Result<String, ApiError>
    where
        E: Executor<'c, Database = Postgres>,
    {
        let id_field = meta.id_field();
        let provided_id = row
            .get(id_field.name)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let id = provided_id.unwrap_or_else(|| Uuid::new_v4().to_string());

        // ---- 先校验再拼装 INSERT ----
        // 校验必须先于 SQL 生成：所有字段一次性检查，避免局部写入。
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
            let value = validate_field(field, raw.as_ref())?;
            if let Some(value) = value {
                columns.push(field.column);
                params.push(value);
            }
        }
        let placeholders: Vec<String> = (1..=params.len()).map(|i| format!("${}", i)).collect();
        let stmt = SqlStatement {
            sql: format!(
                "INSERT INTO {} ({}) VALUES ({})",
                PostgresDialect::quote(meta.table),
                columns
                    .iter()
                    .map(|c| PostgresDialect::quote(c))
                    .collect::<Vec<_>>()
                    .join(", "),
                placeholders.join(", ")
            ),
            params,
        };
        Self::execute_exec(exec, &stmt).await?;
        Ok(id)
    }

    /// 仅更新请求中出现的可写字段，主键与固定字段始终跳过。
    async fn update_exec<'c, E>(
        exec: E,
        meta: &ModelMeta,
        id: &str,
        row: &Map<String, Value>,
    ) -> Result<u64, ApiError>
    where
        E: Executor<'c, Database = Postgres>,
    {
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
            if let Some(value) = validate_field(field, Some(raw))? {
                params.push(value);
                assignments.push(format!(
                    "{} = ${}",
                    PostgresDialect::quote(field.column),
                    params.len()
                ));
            } else {
                params.push(SqlValue::Null);
                assignments.push(format!(
                    "{} = ${}",
                    PostgresDialect::quote(field.column),
                    params.len()
                ));
            }
        }
        // ---- 生成并执行 UPDATE ----
        if assignments.is_empty() {
            return Ok(0);
        }
        let id_placeholder = format!("${}", params.len() + 1);
        params.push(SqlValue::Str(id.to_string()));
        let stmt = SqlStatement {
            sql: format!(
                "UPDATE {} SET {} WHERE {} = {}",
                PostgresDialect::quote(meta.table),
                assignments.join(", "),
                quoted_id_column(meta),
                id_placeholder
            ),
            params,
        };
        Self::execute_exec(exec, &stmt).await
    }
}

// ---- 校验与绑定 ----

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

/// 将 SQL 占位符参数按顺序绑定到查询。
fn bind_all<'q>(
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

// ---- 无类型空值与行映射 ----
/// 无类型空值编码器，避免 `None::<String>` 被固定推断成文本类型。
struct SqlNull;

/// 将 `SqlNull` 编码为 SQL NULL，不写入任何字节。
impl<'q> Encode<'q, Postgres> for SqlNull {
    /// 始终返回 `IsNull::Yes`，让 PostgreSQL 按目标列推断类型。
    fn encode_by_ref(&self, _buf: &mut PgArgumentBuffer) -> Result<IsNull, Box<dyn std::error::Error + Send + Sync>> {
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

/// 返回按当前方言转义的主键列名。
fn quoted_id_column(meta: &ModelMeta) -> String {
    PostgresDialect::quote(meta.id_column())
}

/// 把驱动错误收敛成业务语言提示，细节只写内部日志。
fn map_db_error(err: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db) = &err {
        match db.code().as_deref() {
            Some("23505") => return ApiError::conflict("记录已存在，请勿重复提交"),
            Some("23503") => return ApiError::bad_request("关联数据不存在或仍被引用"),
            Some("23514") => return ApiError::bad_request("提交的内容不符合要求"),
            Some("22P02") => return ApiError::bad_request("提交的内容格式不正确"),
            _ => {}
        }
    }
    tracing::error!(error = %err, "数据库操作失败");
    ApiError::internal("数据处理失败，请稍后重试")
}
