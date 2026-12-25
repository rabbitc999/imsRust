//! `from-db`：读取 PostgreSQL 的 `information_schema` 反向生成 `#[model]` 声明。
//!
//! 为什么只产出模型声明而不生成一套重复代码：doc/02-开发指南.md要求从已有库接入时
//! 依然收敛到单一真相源。这里把列类型按 doc/03-技术说明.md映射到 `FieldType`/`RustType`，
//! 再复用 `scaffold.rs` 生成模型、钩子、枚举与回归用例模板。
//!
//! 边界：结构同步只建表补列、不改类型不删列；本命令只读数据库，不执行任何 DDL/DML。
//! 枚举列在库里只是 `VARCHAR(64)`，无法自动推断选项，生成后需手工补 `by_enum`。

use anyhow::{bail, Context, Result};
use sqlx::postgres::PgPoolOptions;
use sqlx::Row;

use crate::grammar::{check_ident, FieldAttrs, ModelAttrs};
use crate::scaffold::{
    check_snake_ident, render_all, resolve_out_root, strip_table_prefix, to_pascal_case,
    to_snake_case, verify_spec, FieldSpec, FromDbOptions, ModelSpec,
};
use std::collections::HashMap;

/// 默认连接串仅用于本地开发库；也可通过 `DATABASE_URL` 或 `--url` 覆盖。
pub const DEFAULT_DATABASE_URL: &str = "postgres://postgres:postgres@127.0.0.1:5432/ims";

/// 从 `information_schema` 读到的单列描述。
#[derive(Debug, Clone)]
pub struct DbColumn {
    /// 列名，用于映射为 Rust 字段名与 `#[field(column = ...)]`。
    pub name: String,
    /// 数据库类型名，按映射规则转换为 `FieldType` 与 `RustType`。
    pub data_type: String,
    /// 字符型列的最大长度，用于生成必填字段的长度校验；非字符型为空。
    pub character_maximum_length: Option<i32>,
    /// 是否允许为空，取反后用于生成 `not_null` 属性。
    pub is_nullable: bool,
    /// 是否属于主键，主键列映射为 `MODEL_ID` 字段。
    pub is_pk: bool,
    /// 外键指向的表名，用于生成 `by_model` 关联提示；无外键时为空。
    pub fk_table: Option<String>,
    /// 列注释，用于提取中文显示名；未写注释时为空。
    pub comment: Option<String>,
    /// 列在表中的顺序号，决定生成字段的 `order` 与输出次序。
    pub ordinal: i32,
}

/// 从 `information_schema` 读到的表描述。
#[derive(Debug, Clone)]
pub struct DbTable {
    /// 表名，校验为蛇形命名后用于生成模型声明。
    pub table: String,
    /// 表注释，用于提取模型中文名；未写注释时为空。
    pub comment: Option<String>,
    /// 按列顺序排列的列描述集合。
    pub columns: Vec<DbColumn>,
}

/// 选择连接串：显式 `--url` > `DATABASE_URL` > 本地开发默认值。
pub fn resolve_url(explicit: Option<&str>) -> String {
    explicit
        .map(str::to_string)
        .or_else(|| std::env::var("DATABASE_URL").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| DEFAULT_DATABASE_URL.to_string())
}

/// 只读查询当前 schema 下指定表的元数据。
pub async fn introspect(table: &str, url: &str) -> Result<DbTable> {
    check_snake_ident(table, "--table")?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(url)
        .await
        .with_context(|| format!("连接数据库失败（表 `{}`）", table))?;

    // ---- 列信息 ----
    // 列注释来自 pg_catalog，便于把中文显示名带进生成的模型声明。
    let col_rows = sqlx::query(
        r#"
        SELECT c.column_name,
               c.data_type,
               c.character_maximum_length,
               c.is_nullable,
               c.ordinal_position,
               pg_catalog.col_description(
                   (quote_ident(c.table_schema) || '.' || quote_ident(c.table_name))::regclass,
                   c.ordinal_position
               ) AS column_comment
        FROM information_schema.columns c
        WHERE c.table_schema = current_schema() AND c.table_name = $1
        ORDER BY c.ordinal_position
        "#,
    )
    .bind(table)
    .fetch_all(&pool)
    .await
    .with_context(|| format!("查询 information_schema.columns 失败（表 `{}`）", table))?;
    if col_rows.is_empty() {
        bail!("当前 schema 下找不到表 `{}`", table);
    }

    // ---- 主键 ----
    let pk_rows = sqlx::query(
        r#"
        SELECT kcu.column_name
        FROM information_schema.table_constraints tc
        JOIN information_schema.key_column_usage kcu
          ON tc.constraint_name = kcu.constraint_name
         AND tc.table_schema = kcu.table_schema
         AND tc.table_name = kcu.table_name
        WHERE tc.constraint_type = 'PRIMARY KEY'
          AND tc.table_schema = current_schema()
          AND tc.table_name = $1
        "#,
    )
    .bind(table)
    .fetch_all(&pool)
    .await?;
    let pks: HashMap<String, ()> = pk_rows
        .iter()
        .map(|r| r.try_get::<String, _>("column_name").map(|c| (c, ())))
        .collect::<Result<_, _>>()?;

    // ---- 外键 ----
    let fk_rows = sqlx::query(
        r#"
        SELECT kcu.column_name, ccu.table_name AS foreign_table_name
        FROM information_schema.table_constraints tc
        JOIN information_schema.key_column_usage kcu
          ON tc.constraint_name = kcu.constraint_name
         AND tc.table_schema = kcu.table_schema
         AND tc.table_name = kcu.table_name
        JOIN information_schema.constraint_column_usage ccu
          ON tc.constraint_name = ccu.constraint_name
         AND tc.table_schema = ccu.table_schema
        WHERE tc.constraint_type = 'FOREIGN KEY'
          AND tc.table_schema = current_schema()
          AND tc.table_name = $1
        "#,
    )
    .bind(table)
    .fetch_all(&pool)
    .await?;
    let mut fks: HashMap<String, String> = HashMap::new();
    for row in &fk_rows {
        let col: String = row.try_get("column_name")?;
        let ref_table: String = row.try_get("foreign_table_name")?;
        fks.insert(col, ref_table);
    }

    // ---- 表注释 ----
    let comment_row = sqlx::query(
        r#"
        SELECT pg_catalog.obj_description(
                   (quote_ident(table_schema) || '.' || quote_ident(table_name))::regclass,
                   'pg_class'
               ) AS table_comment
        FROM information_schema.tables
        WHERE table_schema = current_schema() AND table_name = $1
        "#,
    )
    .bind(table)
    .fetch_optional(&pool)
    .await?;
    let table_comment = match comment_row {
        Some(row) => row.try_get::<Option<String>, _>("table_comment")?,
        None => None,
    };
    pool.close().await;

    let mut columns = Vec::with_capacity(col_rows.len());
    for row in &col_rows {
        let name: String = row.try_get("column_name")?;
        let data_type: String = row.try_get("data_type")?;
        let character_maximum_length: Option<i32> = row.try_get("character_maximum_length")?;
        let nullable: String = row.try_get("is_nullable")?;
        let ordinal: i32 = row.try_get("ordinal_position")?;
        let comment: Option<String> = row.try_get("column_comment")?;
        columns.push(DbColumn {
            is_pk: pks.contains_key(&name),
            is_nullable: nullable.eq_ignore_ascii_case("YES"),
            fk_table: fks.get(&name).cloned(),
            name,
            data_type,
            character_maximum_length,
            comment: comment.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            ordinal,
        });
    }

    Ok(DbTable {
        table: table.to_string(),
        comment: table_comment.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        columns,
    })
}

// ---- 标识符与类型映射辅助 ----
/// 把数据库列注释或列名转成安全的 Rust 字段名（撞关键字时追加 `_`）。
fn rust_field_name(col: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in col.chars() {
        let c = if ch.is_ascii_alphanumeric() || ch == '_' {
            ch.to_ascii_lowercase()
        } else {
            '_'
        };
        if c == '_' && prev_underscore {
            continue;
        }
        prev_underscore = c == '_';
        out.push(c);
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    if is_reserved(&out) {
        out.push('_');
    }
    out
}

/// 判断字符串是否为 Rust 保留关键字，用于生成合法字段名。
fn is_reserved(s: &str) -> bool {
    matches!(
        s,
        "as" | "async" | "await" | "break" | "const" | "continue" | "crate" | "dyn" | "else"
            | "enum" | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let"
            | "loop" | "match" | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "self"
            | "static" | "struct" | "super" | "trait" | "true" | "type" | "unsafe" | "use"
            | "where" | "while"
    )
}

/// 判断是否为 UUID 文本列（AGENTS.md 硬规则 3：主键与外键均为 VARCHAR(255) 字符串）。
fn is_uuid_text(col: &DbColumn) -> bool {
    matches!(
        col.data_type.as_str(),
        "character varying" | "character" | "bpchar" | "text"
    ) && col.character_maximum_length == Some(255)
}

/// 根据主键命名约定识别 `MODEL_ID`。
fn is_conventional_pk(col: &DbColumn, table: &str) -> bool {
    let base = strip_table_prefix(table);
    col.is_pk
        && is_uuid_text(col)
        && (col.name == "id"
            || col.name == format!("{}_id", table)
            || col.name == format!("{}_id", base))
}

/// 将 PostgreSQL 类型映射到 `#[field]` 语义。
///
/// 映射口径：TIMESTAMP → `DATE` + `DATETIME`；NUMERIC → `NUMBER` + `DECIMAL`；
/// BYTEA → `IMAGE` + `BYTES`；BOOLEAN → `BOOLEAN`；INT/BIGINT → `NUMBER`；
/// VARCHAR/TEXT → `STRING`。`DATE`/`TIME` 按 doc/03-技术说明.md落到日期类型，
/// 其中 `TIME` 因宏暂无独立 `RustType::Time` 以字符串承载。
pub fn db_column_to_field(col: &DbColumn, table: &str, order: i32) -> Result<FieldSpec> {
    let rust_name = rust_field_name(&col.name);
    // 优先使用数据库列注释作中文名；无注释时退回列名，避免凭空编造业务文案。
    let label = col
        .comment
        .clone()
        .unwrap_or_else(|| col.name.clone());

    // ---- 主键、外键与 PostgreSQL 类型映射 ----
    let (rust_type, kind, rust) = if is_conventional_pk(col, table) {
        ("String", "MODEL_ID", "STRING")
    } else if col.fk_table.is_some()
        || (col.name.ends_with("_id") && is_uuid_text(col))
    {
        ("String", "ASSOCIATION_ID", "STRING")
    } else {
        match col.data_type.as_str() {
            "timestamp without time zone" | "timestamp with time zone" | "timestamp" => {
                ("chrono::NaiveDateTime", "DATE", "DATETIME")
            }
            "date" => ("chrono::NaiveDate", "DATE", "DATE"),
            "time without time zone" | "time with time zone" | "time" => {
                ("String", "DATE", "STRING")
            }
            "numeric" | "decimal" | "real" | "double precision" => {
                ("rust_decimal::Decimal", "NUMBER", "DECIMAL")
            }
            "bytea" => ("Vec<u8>", "IMAGE", "BYTES"),
            "boolean" => ("bool", "BOOLEAN", "BOOL"),
            "smallint" | "integer" => ("i32", "NUMBER", "INT"),
            "bigint" => ("i64", "NUMBER", "LONG"),
            "character varying" | "character" | "bpchar" | "text" => {
                ("String", "STRING", "STRING")
            }
            "json" | "jsonb" => ("String", "STRING", "STRING"),
            other => bail!(
                "列 `{}` 的 PostgreSQL 类型 `{}` 暂不在 doc/03-技术说明.md映射表内，请手工定义模型",
                col.name,
                other
            ),
        }
    };

    // ---- 非空与表单长度口径 ----
    let not_null = !col.is_nullable || col.is_pk;
    let mut max = col.character_maximum_length.unwrap_or(0).max(0);
    if not_null && max == 0 && rust_type == "String" {
        // 无长度上限的 TEXT/NOT NULL 列统一给 255 的表单长度口径，物理列类型不会被改动。
        max = 255;
    }
    let mut attrs = FieldAttrs {
        column: Some(col.name.clone()),
        text: Some(label),
        kind: Some(kind.to_string()),
        rust: Some(rust.to_string()),
        order: Some(order),
        not_null,
        max,
        ..Default::default()
    };

    // ---- 按外键约定推导 by_model ----
    if kind == "ASSOCIATION_ID" {
        let ref_table = col
            .fk_table
            .as_deref()
            .map(str::to_string)
            .or_else(|| {
                let prefix = col.name.strip_suffix("_id").unwrap_or(&col.name);
                let t = format!("ims_{}", prefix);
                Some(t)
            });
        if let Some(t) = ref_table {
            let candidate = to_pascal_case(&strip_table_prefix(&t));
            if check_ident(&candidate, "by_model").is_ok()
                && candidate.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false)
            {
                attrs.by_model = Some(candidate);
            }
        }
    }
    Ok(FieldSpec {
        rust_name,
        rust_type: rust_type.to_string(),
        attrs,
    })
}

/// 由数据库表描述生成模型规格。
pub fn db_table_to_spec(db: &DbTable) -> Result<ModelSpec> {
    let struct_name = to_pascal_case(&strip_table_prefix(&db.table));
    check_ident(&struct_name, "结构体名")?;
    let snake = to_snake_case(&struct_name);
    let name = db
        .comment
        .clone()
        .unwrap_or_else(|| struct_name.clone());

    // ---- 逐列映射并补主键约定 ----
    let mut fields = Vec::with_capacity(db.columns.len());
    for (idx, col) in db.columns.iter().enumerate() {
        fields.push(db_column_to_field(col, &db.table, idx as i32 + 1)?);
    }
    // 若表没有主键约束但列名符合 `<table>_id` / `id` 的 VARCHAR(255) 约定，按约定提升为主键。
    if !fields.iter().any(|f| f.attrs.kind.as_deref() == Some("MODEL_ID")) {
        let base = strip_table_prefix(&db.table);
        if let Some(f) = fields.iter_mut().find(|f| {
            let c = f.attrs.column.as_deref().unwrap_or("");
            is_uuid_text(&DbColumn {
                name: c.to_string(),
                data_type: "character varying".to_string(),
                character_maximum_length: Some(255),
                is_nullable: false,
                is_pk: true,
                fk_table: None,
                comment: None,
                ordinal: 0,
            }) && (c == "id" || c == format!("{}_id", db.table) || c == format!("{}_id", base))
        }) {
            f.attrs.kind = Some("MODEL_ID".to_string());
            f.attrs.by_model = None;
        }
    }

    // ---- 显示模板与模型级默认权限 ----
    // 显示模板优先 `${name}`，否则取第一个非主键文本字段。
    let text = if fields.iter().any(|f| f.rust_name == "name") {
        Some("${name}".to_string())
    } else {
        fields
            .iter()
            .find(|f| f.rust_type == "String" && f.attrs.kind.as_deref() != Some("MODEL_ID"))
            .map(|f| format!("${{{}}}", f.rust_name))
    };

    let attrs = ModelAttrs {
        name: Some(name),
        table: Some(db.table.clone()),
        icon: Some("fa-table".to_string()),
        text,
        look: Some("NORMAL".to_string()),
        edit: Some("TEACHER".to_string()),
        delete: Some("ADMIN".to_string()),
        ..Default::default()
    };
    let spec = ModelSpec {
        struct_name,
        snake,
        attrs,
        fields,
    };
    verify_spec(&spec)?;
    Ok(spec)
}

/// `from-db` 完整执行：连接 → 反向建模 → 生成模板 → 写盘。
pub async fn run_from_db(opts: &FromDbOptions) -> Result<Vec<std::path::PathBuf>> {
    let url = resolve_url(opts.url.as_deref());
    let db = introspect(&opts.table, &url).await?;
    let spec = db_table_to_spec(&db)?;
    let rendered = render_all(&spec)?;
    let root = resolve_out_root(opts.out.as_deref())?;
    crate::scaffold::write_files(&root, &rendered, opts.force)
}

// ---- 单元测试 ----
#[cfg(test)]
mod tests {
    use super::*;

    /// 构造测试用列描述，未关注的约束保持默认值。
    fn col(name: &str, data_type: &str, len: Option<i32>, nullable: bool) -> DbColumn {
        DbColumn {
            name: name.to_string(),
            data_type: data_type.to_string(),
            character_maximum_length: len,
            is_nullable: nullable,
            is_pk: false,
            fk_table: None,
            comment: None,
            ordinal: 1,
        }
    }

    /// 验证 PostgreSQL 常见类型到 `FieldType` / `RustType` / Rust 声明类型的映射。
    #[test]
    fn maps_pg_types_to_plan_table() {
        let table = "ims_customer";
        let cases = vec![
            ("created_at", "timestamp without time zone", None, "DATE", "DATETIME", "chrono::NaiveDateTime"),
            ("birthday", "date", None, "DATE", "DATE", "chrono::NaiveDate"),
            ("amount", "numeric", None, "NUMBER", "DECIMAL", "rust_decimal::Decimal"),
            ("avatar", "bytea", None, "IMAGE", "BYTES", "Vec<u8>"),
            ("enabled", "boolean", None, "BOOLEAN", "BOOL", "bool"),
            ("sort_no", "integer", None, "NUMBER", "INT", "i32"),
            ("version_no", "bigint", None, "NUMBER", "LONG", "i64"),
            ("name", "character varying", Some(64), "STRING", "STRING", "String"),
        ];
        for (name, ty, len, kind, rust, rust_type) in cases {
            let f = db_column_to_field(&col(name, ty, len, true), table, 1).unwrap();
            assert_eq!(f.attrs.kind.as_deref(), Some(kind), "{}", name);
            assert_eq!(f.attrs.rust.as_deref(), Some(rust), "{}", name);
            assert_eq!(f.rust_type, rust_type, "{}", name);
        }
    }

    /// 验证主键与外键能识别为 MODEL_ID / ASSOCIATION_ID 并推导 by_model。
    #[test]
    fn detects_pk_and_foreign_keys() {
        let mut pk = col("customer_id", "character varying", Some(255), false);
        pk.is_pk = true;
        let f = db_column_to_field(&pk, "ims_customer", 1).unwrap();
        assert_eq!(f.attrs.kind.as_deref(), Some("MODEL_ID"));
        assert_eq!(f.attrs.max, 255);
        assert!(f.attrs.not_null);

        let mut fk = col("dept_id", "character varying", Some(255), false);
        fk.fk_table = Some("ims_department".to_string());
        let f = db_column_to_field(&fk, "ims_customer", 2).unwrap();
        assert_eq!(f.attrs.kind.as_deref(), Some("ASSOCIATION_ID"));
        assert_eq!(f.attrs.by_model.as_deref(), Some("Department"));

        let fk2 = db_column_to_field(
            &col("owner_id", "character varying", Some(255), true),
            "ims_customer",
            3,
        )
        .unwrap();
        assert_eq!(fk2.attrs.kind.as_deref(), Some("ASSOCIATION_ID"));
        assert_eq!(fk2.attrs.by_model.as_deref(), Some("Owner"));
    }

    /// 验证表级描述可生成通过 `verify_spec` 的模型规格。
    #[test]
    fn db_table_generates_valid_model() {
        let mut pk = col("customer_id", "character varying", Some(255), false);
        pk.is_pk = true;
        let mut name = col("name", "character varying", Some(64), false);
        name.comment = Some("客户名称".to_string());
        let db = DbTable {
            table: "ims_customer".to_string(),
            comment: Some("客户".to_string()),
            columns: vec![pk, name, col("amount", "numeric", None, true)],
        };
        let spec = db_table_to_spec(&db).unwrap();
        assert_eq!(spec.struct_name, "Customer");
        assert_eq!(spec.attrs.name.as_deref(), Some("客户"));
        assert_eq!(spec.fields[1].attrs.text.as_deref(), Some("客户名称"));
        verify_spec(&spec).unwrap();
    }
}
