//! 数据访问 SQL 模板：按方言分目录存放语句骨架，在编译期嵌入并由公共模板引擎渲染。
//!
//! 模板只负责固定语法骨架与子句顺序，所有标识符必须由调用方基于 `ModelMeta` 按当前方言
//! 转义后传入，所有业务值继续走占位符参数绑定；模板渲染失败只返回业务语言错误并记录内部日志，
//! 不把模板名、路径或语法细节暴露给页面与接口。

use crate::dialect_manager::{dialect_impl, Dialect};
use crate::policy::check_mysql_sql;
use ims_common::error::ApiError;
use serde_json::Value;

/// 编译期嵌入的三方言 SQL 模板表，键为「方言/模板名」。
pub static SQL_TEMPLATES: &[(&str, &str)] = &[
    ("postgres/select_rows", include_str!("../sql/postgres/select_rows.tmpl")),
    ("postgres/count_rows", include_str!("../sql/postgres/count_rows.tmpl")),
    ("postgres/count_grouped", include_str!("../sql/postgres/count_grouped.tmpl")),
    ("postgres/delete_rows", include_str!("../sql/postgres/delete_rows.tmpl")),
    ("postgres/insert_row", include_str!("../sql/postgres/insert_row.tmpl")),
    ("postgres/update_rows", include_str!("../sql/postgres/update_rows.tmpl")),
    ("postgres/create_table", include_str!("../sql/postgres/create_table.tmpl")),
    ("postgres/table_exists", include_str!("../sql/postgres/table_exists.tmpl")),
    ("postgres/table_columns", include_str!("../sql/postgres/table_columns.tmpl")),
    ("postgres/add_column", include_str!("../sql/postgres/add_column.tmpl")),
    ("postgres/constraint_exists", include_str!("../sql/postgres/constraint_exists.tmpl")),
    ("postgres/create_unique_index", include_str!("../sql/postgres/create_unique_index.tmpl")),
    ("postgres/add_foreign_key", include_str!("../sql/postgres/add_foreign_key.tmpl")),
    ("postgres/widen_text", include_str!("../sql/postgres/widen_text.tmpl")),
    ("mysql/select_rows", include_str!("../sql/mysql/select_rows.tmpl")),
    ("mysql/count_rows", include_str!("../sql/mysql/count_rows.tmpl")),
    ("mysql/count_grouped", include_str!("../sql/mysql/count_grouped.tmpl")),
    ("mysql/delete_rows", include_str!("../sql/mysql/delete_rows.tmpl")),
    ("mysql/insert_row", include_str!("../sql/mysql/insert_row.tmpl")),
    ("mysql/update_rows", include_str!("../sql/mysql/update_rows.tmpl")),
    ("mysql/create_table", include_str!("../sql/mysql/create_table.tmpl")),
    ("mysql/table_exists", include_str!("../sql/mysql/table_exists.tmpl")),
    ("mysql/table_columns", include_str!("../sql/mysql/table_columns.tmpl")),
    ("mysql/add_column", include_str!("../sql/mysql/add_column.tmpl")),
    ("mysql/constraint_exists", include_str!("../sql/mysql/constraint_exists.tmpl")),
    ("mysql/create_unique_index", include_str!("../sql/mysql/create_unique_index.tmpl")),
    ("mysql/widen_text", include_str!("../sql/mysql/widen_text.tmpl")),
    ("sqlite/select_rows", include_str!("../sql/sqlite/select_rows.tmpl")),
    ("sqlite/count_rows", include_str!("../sql/sqlite/count_rows.tmpl")),
    ("sqlite/count_grouped", include_str!("../sql/sqlite/count_grouped.tmpl")),
    ("sqlite/delete_rows", include_str!("../sql/sqlite/delete_rows.tmpl")),
    ("sqlite/insert_row", include_str!("../sql/sqlite/insert_row.tmpl")),
    ("sqlite/update_rows", include_str!("../sql/sqlite/update_rows.tmpl")),
    ("sqlite/create_table", include_str!("../sql/sqlite/create_table.tmpl")),
    ("sqlite/table_exists", include_str!("../sql/sqlite/table_exists.tmpl")),
    ("sqlite/table_columns", include_str!("../sql/sqlite/table_columns.tmpl")),
    ("sqlite/add_column", include_str!("../sql/sqlite/add_column.tmpl")),
    ("sqlite/constraint_exists", include_str!("../sql/sqlite/constraint_exists.tmpl")),
    ("sqlite/create_unique_index", include_str!("../sql/sqlite/create_unique_index.tmpl")),
    ("sqlite/add_foreign_key", include_str!("../sql/sqlite/add_foreign_key.tmpl")),
    ("sqlite/widen_text", include_str!("../sql/sqlite/widen_text.tmpl")),
];

/// 返回方言在模板注册表中的目录名。
pub fn dialect_key(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres => "postgres",
        Dialect::MySql => "mysql",
        Dialect::Sqlite => "sqlite",
    }
}

/// 按方言与模板名渲染 SQL 模板，返回去掉末尾换行的单条语句文本。
///
/// MySQL 渲染结果会经过专属结构白名单与索引键长预算校验，禁止外键、枚举、触发器与级联删除，
/// 联合索引允许但不得超过实例键长上限；调用方可通过 `index_key_bytes` 变量传入基于元数据
/// 精确核算的索引字节数。模板缺失或语法错误时记录内部日志并返回业务化提示，不泄露实现细节。
pub fn render(dialect: Dialect, name: &str, vars: &Value) -> Result<String, ApiError> {
    // ---- 定位模板并渲染 ----
    let key = format!("{}/{}", dialect_key(dialect), name);
    let rendered = ims_common::template::render_with(SQL_TEMPLATES, &key, vars).map_err(|detail| {
        tracing::error!(template = %key, error = %detail, "数据访问语句模板渲染失败");
        ApiError::internal("数据处理失败，请稍后重试")
    })?;
    let sql = rendered.trim().to_string();
    // ---- MySQL 结构白名单与索引键长预算校验 ----
    if dialect == Dialect::MySql {
        let index_key_bytes = vars.get("index_key_bytes").and_then(Value::as_u64).map(|v| v as usize);
        check_mysql_sql(&sql, index_key_bytes)?;
    }
    Ok(sql)
}

/// 生成从 `start`（1 基序号）开始的 `count` 个占位符并用逗号空格连接。
pub fn placeholder_list(dialect: Dialect, start: usize, count: usize) -> String {
    let impl_ = dialect_impl(dialect);
    (start..start + count)
        .map(|index| impl_.placeholder(index))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 行锁子句：PostgreSQL 与 MySQL 使用 `FOR UPDATE`，SQLite 写事务天然串行，返回空串。
pub fn for_update_clause(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres | Dialect::MySql => "FOR UPDATE",
        Dialect::Sqlite => "",
    }
}

/// LIKE 转义字符子句：按方言字符串字面量规则表示反斜杠转义符。
///
/// PostgreSQL/SQLite 标准字符串中反斜杠是普通字符，写作 `ESCAPE '\'`；
/// MySQL 字符串字面量会消耗一层反斜杠，写作 `ESCAPE '\\'`。
pub fn like_escape_clause(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres | Dialect::Sqlite => " ESCAPE '\\'",
        Dialect::MySql => " ESCAPE '\\\\'",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 验证三方言模板均已嵌入且能渲染出各自占位符与方言语法。
    #[test]
    fn all_dialects_render_embedded_templates() {
        for dialect in [Dialect::Postgres, Dialect::MySql, Dialect::Sqlite] {
            let out = render(
                dialect,
                "select_rows",
                &json!({
                    "columns": "c",
                    "from": "\"t\"",
                    "joins": [],
                    "where": "a = b",
                    "order_by": "a ASC",
                    "page": "LIMIT 1"
                }),
            )
            .unwrap();
            assert_eq!(out, "SELECT c FROM \"t\" WHERE a = b ORDER BY a ASC LIMIT 1");
            assert!(render(dialect, "create_table", &json!({"table": "t", "definitions": "id INT"})).is_ok());
        }
    }

    /// 验证占位符列表、行锁与 LIKE 转义子句符合各数据库语法口径。
    #[test]
    fn dialect_helpers_produce_expected_syntax() {
        assert_eq!(placeholder_list(Dialect::Postgres, 1, 3), "$1, $2, $3");
        assert_eq!(placeholder_list(Dialect::MySql, 2, 2), "?, ?");
        assert_eq!(placeholder_list(Dialect::Sqlite, 1, 1), "?");
        assert_eq!(for_update_clause(Dialect::Postgres), "FOR UPDATE");
        assert_eq!(for_update_clause(Dialect::MySql), "FOR UPDATE");
        assert_eq!(for_update_clause(Dialect::Sqlite), "");
        assert_eq!(like_escape_clause(Dialect::Postgres), " ESCAPE '\\'");
        assert_eq!(like_escape_clause(Dialect::MySql), " ESCAPE '\\\\'");
    }

    /// 验证缺失模板返回业务语言错误且不泄露模板名。
    #[test]
    fn missing_template_returns_business_error() {
        let err = render(Dialect::Postgres, "not_exists", &json!({})).unwrap_err();
        assert!(!err.message.contains("not_exists"));
        assert!(!err.message.contains("template"));
        let err = render(Dialect::MySql, "add_foreign_key", &json!({})).unwrap_err();
        assert!(!err.message.contains("add_foreign_key"));
    }

    /// 验证 MySQL 专属模板全部符合结构白名单，且列类型不生成 ENUM。
    #[test]
    fn mysql_templates_comply_with_schema_policy() {
        use crate::policy::check_mysql_sql;
        use ims_common::meta::{FieldDef, FieldType, ModelPermission, RustType, Validator};
        let validator = Validator {
            not_null: false,
            not_null_msg: None,
            min: 0,
            max: 0,
            length_msg: None,
            pattern: None,
            pattern_msg: None,
        };
        let column_type = |rust: RustType| -> String {
            let field = FieldDef {
                name: "f",
                column: "f",
                text: "f",
                ty: FieldType::Text,
                order: 1,
                fixed: false,
                visible: true,
                look_perm: ModelPermission::STUDENT,
                edit_perm: ModelPermission::NORMAL,
                rust,
                by_model: None,
                by_enum: None,
                function: None,
                use_related_fk: false,
                validator,
            };
            dialect_impl(Dialect::MySql).column_type(rust, &field)
        };
        for rust in [
            RustType::Str,
            RustType::Enum,
            RustType::Int,
            RustType::Long,
            RustType::Decimal,
            RustType::Bool,
            RustType::Date,
            RustType::DateTime,
            RustType::Bytes,
        ] {
            assert!(!column_type(rust).to_ascii_uppercase().contains("ENUM"));
        }
        let vars = json!({
            "table": "`t`",
            "definitions": "`id` VARCHAR(255) PRIMARY KEY, `status` VARCHAR(255)",
            "columns": "`id`",
            "placeholders": "?",
            "assignments": "`status` = ?",
            "where": "`id` = ?",
            "from": "`t` AS `t_`",
            "target": "`t`",
            "name": "`uq_code`",
            "column": "`code`",
            "column_type": "VARCHAR(255)",
            "p1": "?",
            "p2": "?",
        });
        for name in [
            "select_rows",
            "count_rows",
            "count_grouped",
            "delete_rows",
            "insert_row",
            "update_rows",
            "create_table",
            "table_exists",
            "table_columns",
            "add_column",
            "constraint_exists",
            "create_unique_index",
            "widen_text",
        ] {
            let sql = render(Dialect::MySql, name, &vars).unwrap();
            assert!(check_mysql_sql(&sql, None).is_ok(), "{name}: {sql}");
        }
    }
}
