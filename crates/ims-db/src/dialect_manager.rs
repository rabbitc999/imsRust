//! SQL 方言管理器：统一封装 PostgreSQL、MySQL 与 SQLite 的语法差异。
//!
//! 所有 SQL 片段中的标识符（表名、列名、别名）只能来自 `ims_common::meta::ModelMeta`，
//! 并按当前方言转义后写入 SQL；所有业务值一律通过占位符参数绑定，绝不拼接进 SQL 文本。
//! 会话层与结构同步按连接方言分派到对应模板与执行通道，本模块提供可独立使用的方言语法与查询构建能力。

use ims_common::meta::{FieldDef, FieldType, RustType};

/// 兼容旧调用：`ims_db::dialect::PostgresDialect` 的静态方法保持不变。
pub use crate::dialect::PostgresDialect;

/// 支持的数据库方言种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// PostgreSQL，使用双引号标识符与 `$n` 占位符。
    Postgres,
    /// MySQL / MariaDB，使用反引号标识符与 `?` 占位符。
    MySql,
    /// SQLite，使用双引号标识符与 `?` 占位符。
    Sqlite,
}

/// SQL 方言能力集合：覆盖标识符引用、占位符、列类型、转换与分页/ upsert 语法。
pub trait SqlDialect: Send + Sync {
    /// 返回当前方言种类。
    fn kind(&self) -> Dialect;

    /// 转义并包裹 SQL 标识符。
    fn quote(&self, identifier: &str) -> String;

    /// 生成第 `index` 个（从 1 开始）参数的绑定占位符。
    fn placeholder(&self, index: usize) -> String;

    /// 按承载类型给出物理列类型；主键字段统一带 `PRIMARY KEY` 约束。
    fn column_type(&self, rust: RustType, field: &FieldDef) -> String;

    /// 把表达式显式转换成无长度限制的文本类型。
    fn text_cast(&self, expr: &str) -> String;

    /// 生成布尔字面量（供元数据或常量 SQL 片段使用，业务值仍应参数绑定）。
    fn bool_literal(&self, value: bool) -> &'static str;

    /// 生成分页子句；入参为已校验的 `i64`，负值按 0 处理，只输出数字字面量。
    fn limit_offset(&self, limit: Option<i64>, offset: Option<i64>) -> String;

    /// 生成数据库当前时间表达式。
    fn now_expr(&self) -> &'static str;

    /// 生成冲突更新后缀（不含前导空格），入参均为元数据列名。
    fn upsert_suffix(&self, conflict_columns: &[&str], update_columns: &[&str]) -> String;
}

/// PostgreSQL 方言实现，无状态。
#[derive(Debug, Clone, Copy, Default)]
pub struct PostgresDialectImpl;

/// MySQL / MariaDB 方言实现，无状态。
#[derive(Debug, Clone, Copy, Default)]
pub struct MySqlDialectImpl;

/// SQLite 方言实现，无状态。
#[derive(Debug, Clone, Copy, Default)]
pub struct SqliteDialectImpl;

// ---- PostgreSQL 方言实现 ----
/// PostgreSQL 语法实现：以双引号与 `$n` 占位符保持与历史 SQL 逐字节一致。
impl SqlDialect for PostgresDialectImpl {
    /// 返回 PostgreSQL 方言标识。
    fn kind(&self) -> Dialect {
        Dialect::Postgres
    }

    /// 复用旧版双引号转义规则，保留标识符大小写。
    fn quote(&self, identifier: &str) -> String {
        PostgresDialect::quote(identifier)
    }

    /// 生成 `$1`、`$2` 等按序编号的占位符。
    fn placeholder(&self, index: usize) -> String {
        format!("${index}")
    }

    /// 直接复用旧版列类型映射，保证物理列类型逐字节兼容。
    fn column_type(&self, rust: RustType, field: &FieldDef) -> String {
        // 直接复用旧实现，保证 PostgreSQL 物理列类型逐字节兼容。
        PostgresDialect::column_type(rust, field).to_string()
    }

    /// 转为无长度限制的 `TEXT`，避免 `CHAR` 截断。
    fn text_cast(&self, expr: &str) -> String {
        PostgresDialect::text_cast(expr)
    }

    /// 布尔字面量使用 `TRUE` / `FALSE`。
    fn bool_literal(&self, value: bool) -> &'static str {
        if value { "TRUE" } else { "FALSE" }
    }

    /// 使用 `LIMIT ... OFFSET ...`，负值按 0 处理。
    fn limit_offset(&self, limit: Option<i64>, offset: Option<i64>) -> String {
        let mut clause = String::new();
        if let Some(limit) = limit {
            clause.push_str(&format!(" LIMIT {}", limit.max(0)));
        }
        if let Some(offset) = offset {
            clause.push_str(&format!(" OFFSET {}", offset.max(0)));
        }
        clause
    }

    /// 当前时间表达式为 `CURRENT_TIMESTAMP`。
    fn now_expr(&self) -> &'static str {
        "CURRENT_TIMESTAMP"
    }

    /// 生成 `ON CONFLICT ... DO UPDATE/NOTHING`，冲突列需为元数据列名。
    fn upsert_suffix(&self, conflict_columns: &[&str], update_columns: &[&str]) -> String {
        if conflict_columns.is_empty() {
            return String::new();
        }
        let conflicts = conflict_columns
            .iter()
            .map(|column| self.quote(column))
            .collect::<Vec<_>>()
            .join(", ");
        if update_columns.is_empty() {
            return format!("ON CONFLICT ({conflicts}) DO NOTHING");
        }
        let assignments = update_columns
            .iter()
            .map(|column| {
                let quoted = self.quote(column);
                format!("{quoted} = EXCLUDED.{quoted}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("ON CONFLICT ({conflicts}) DO UPDATE SET {assignments}")
    }
}

// ---- MySQL 方言实现 ----
/// MySQL / MariaDB 语法实现：反引号标识符与 `?` 占位符。
impl SqlDialect for MySqlDialectImpl {
    /// 返回 MySQL 方言标识。
    fn kind(&self) -> Dialect {
        Dialect::MySql
    }

    /// 反引号包裹标识符，内嵌反引号翻倍转义。
    fn quote(&self, identifier: &str) -> String {
        // MySQL 用反引号包裹标识符，内嵌反引号按翻倍规则转义。
        format!("`{}`", identifier.replace('`', "``"))
    }

    /// 位置参数统一为 `?`，序号由参数排列顺序决定。
    fn placeholder(&self, index: usize) -> String {
        // MySQL 位置参数统一为 `?`，序号由 params 的顺序隐式决定。
        let _ = index;
        "?".to_string()
    }

    /// 按 MySQL 类型映射列；主键统一文本主键，需 DYNAMIC 行格式支持 255 字符索引。
    fn column_type(&self, rust: RustType, field: &FieldDef) -> String {
        // 主键统一 VARCHAR(255) PRIMARY KEY（不用原生 uuid），与 PostgreSQL 保持一致的存储口径。
        // utf8mb4 下 255 字符最多占 1020 字节，MySQL 5.7.7+/8.0 默认 DYNAMIC 行格式支持
        // 3072 字节索引上限，可直接建主键；若对接旧版 767 字节上限的库，
        // 需启用 innodb_large_prefix/DYNAMIC，或改列前缀索引与 VARCHAR(191) 迁移方案。
        if field.ty == FieldType::ModelId {
            return "VARCHAR(255) PRIMARY KEY".to_string();
        }
        match rust {
            RustType::Str | RustType::Enum => "VARCHAR(255)",
            RustType::Int => "INT",
            RustType::Long => "BIGINT",
            RustType::Decimal => "DECIMAL(18, 4)",
            RustType::Bool => "TINYINT(1)",
            RustType::Date => "DATE",
            RustType::DateTime => "DATETIME(6)",
            RustType::Bytes => "LONGBLOB",
        }
        .to_string()
    }

    /// MySQL 使用 `CAST(... AS CHAR)` 得到不截断的文本。
    fn text_cast(&self, expr: &str) -> String {
        // MySQL 的 CAST(... AS CHAR) 不截断，等价于无长度限制文本。
        format!("CAST({expr} AS CHAR)")
    }

    /// 布尔字面量用 `1` / `0` 表示，适配 TINYINT(1)。
    fn bool_literal(&self, value: bool) -> &'static str {
        if value { "1" } else { "0" }
    }

    /// 使用 `LIMIT offset, count`，仅有偏移时以最大无符号整数取到末尾。
    fn limit_offset(&self, limit: Option<i64>, offset: Option<i64>) -> String {
        // MySQL 支持 `LIMIT offset, count`；仅指定 offset 时用最大无符号整数取到末尾。
        match (limit, offset) {
            (None, None) => String::new(),
            (Some(limit), None) => format!(" LIMIT {}", limit.max(0)),
            (Some(limit), Some(offset)) => {
                format!(" LIMIT {}, {}", offset.max(0), limit.max(0))
            }
            (None, Some(offset)) => {
                format!(" LIMIT {}, 18446744073709551615", offset.max(0))
            }
        }
    }

    /// 当前时间表达式为 `NOW()`。
    fn now_expr(&self) -> &'static str {
        "NOW()"
    }

    /// 生成 `ON DUPLICATE KEY UPDATE`，冲突由表上唯一键判定，无需列出冲突列。
    ///
    /// 表上索引（含联合唯一索引）须满足 `ims_db::policy` 的键长预算，本方法只负责生成后缀。
    fn upsert_suffix(&self, conflict_columns: &[&str], update_columns: &[&str]) -> String {
        // MySQL 由表上的唯一键/主键判定冲突，无需显式列出冲突列。
        let _ = conflict_columns;
        if update_columns.is_empty() {
            return String::new();
        }
        let assignments = update_columns
            .iter()
            .map(|column| {
                let quoted = self.quote(column);
                format!("{quoted} = VALUES({quoted})")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("ON DUPLICATE KEY UPDATE {assignments}")
    }
}

// ---- SQLite 方言实现 ----
/// SQLite 语法实现：双引号标识符与 `?` 占位符。
impl SqlDialect for SqliteDialectImpl {
    /// 返回 SQLite 方言标识。
    fn kind(&self) -> Dialect {
        Dialect::Sqlite
    }

    /// 双引号包裹标识符，内嵌双引号翻倍转义。
    fn quote(&self, identifier: &str) -> String {
        // SQLite 同样用双引号包裹标识符，内嵌双引号按翻倍规则转义。
        format!("\"{}\"", identifier.replace('"', "\"\""))
    }

    /// 位置参数统一为 `?`，序号由参数排列顺序决定。
    fn placeholder(&self, index: usize) -> String {
        // SQLite 位置参数统一为 `?`，序号由 params 的顺序隐式决定。
        let _ = index;
        "?".to_string()
    }

    /// 按 SQLite 亲和类型映射列；主键仍用文本主键保持跨方言口径一致。
    fn column_type(&self, rust: RustType, field: &FieldDef) -> String {
        // 主键统一 VARCHAR(255) PRIMARY KEY，与 PostgreSQL/MySQL 的文本主键口径一致。
        if field.ty == FieldType::ModelId {
            return "VARCHAR(255) PRIMARY KEY".to_string();
        }
        match rust {
            RustType::Str | RustType::Enum => "TEXT",
            RustType::Int | RustType::Long => "INTEGER",
            RustType::Decimal => "NUMERIC",
            RustType::Bool => "INTEGER",
            RustType::Date | RustType::DateTime => "TEXT",
            RustType::Bytes => "BLOB",
        }
        .to_string()
    }

    /// 转为 `TEXT`，避免长度或类型隐式转换。
    fn text_cast(&self, expr: &str) -> String {
        format!("CAST({expr} AS TEXT)")
    }

    /// 布尔字面量用 `1` / `0` 表示。
    fn bool_literal(&self, value: bool) -> &'static str {
        if value { "1" } else { "0" }
    }

    /// 使用 `LIMIT ... OFFSET ...`，仅有偏移时补 `LIMIT -1` 表示不限制行数。
    fn limit_offset(&self, limit: Option<i64>, offset: Option<i64>) -> String {
        // SQLite 不支持只写 OFFSET；仅指定 offset 时用 LIMIT -1 表示不限制行数。
        match (limit, offset) {
            (None, None) => String::new(),
            (Some(limit), None) => format!(" LIMIT {}", limit.max(0)),
            (Some(limit), Some(offset)) => {
                format!(" LIMIT {} OFFSET {}", limit.max(0), offset.max(0))
            }
            (None, Some(offset)) => format!(" LIMIT -1 OFFSET {}", offset.max(0)),
        }
    }

    /// 当前时间表达式为 `CURRENT_TIMESTAMP`。
    fn now_expr(&self) -> &'static str {
        "CURRENT_TIMESTAMP"
    }

    /// 生成 SQLite 3.24+ 的 `ON CONFLICT ... DO UPDATE/NOTHING` 后缀。
    fn upsert_suffix(&self, conflict_columns: &[&str], update_columns: &[&str]) -> String {
        // SQLite 3.24+ 的 UPSERT 语法，冲突列由唯一键/主键构成。
        if conflict_columns.is_empty() {
            return String::new();
        }
        let conflicts = conflict_columns
            .iter()
            .map(|column| self.quote(column))
            .collect::<Vec<_>>()
            .join(", ");
        if update_columns.is_empty() {
            return format!("ON CONFLICT ({conflicts}) DO NOTHING");
        }
        let assignments = update_columns
            .iter()
            .map(|column| {
                let quoted = self.quote(column);
                format!("{quoted} = excluded.{quoted}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("ON CONFLICT ({conflicts}) DO UPDATE SET {assignments}")
    }
}

// ---- 方言选择与连接串校验 ----
/// 返回指定方言对应的静态 trait 对象，供查询构建器等无状态复用。
pub fn dialect_impl(dialect: Dialect) -> &'static dyn SqlDialect {
    match dialect {
        Dialect::Postgres => &PostgresDialectImpl,
        Dialect::MySql => &MySqlDialectImpl,
        Dialect::Sqlite => &SqliteDialectImpl,
    }
}

/// 方言管理器：记录当前方言，并提供连接串识别与一致性校验。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialectManager {
    current: Dialect,
}

/// 记录当前方言，并提供连接串协议识别与一致性校验。
impl DialectManager {
    /// 以指定方言创建管理器。
    pub fn new(dialect: Dialect) -> Self {
        Self { current: dialect }
    }

    /// 返回当前配置的方言。
    pub fn current(&self) -> Dialect {
        self.current
    }

    /// 返回当前方言的语法实现。
    pub fn impl_for(&self) -> &'static dyn SqlDialect {
        dialect_impl(self.current)
    }

    /// 根据连接串协议自动识别方言，支持 `postgres`/`postgresql`、`mysql`/`mariadb`
    /// 与 `sqlite`/`sqlite3`（含 `sqlite://relative.db`、`sqlite:///abs/path.db` 与
    /// `sqlite::memory:` 等路径形式）。仅解析协议名，不回显凭据。
    pub fn from_url(url: &str) -> Result<Dialect, String> {
        let trimmed = url.trim();
        if trimmed.eq_ignore_ascii_case(":memory:") {
            return Ok(Dialect::Sqlite);
        }
        let scheme = trimmed
            .split_once(':')
            .map(|(scheme, _)| scheme)
            .unwrap_or_default()
            .to_ascii_lowercase();
        match scheme.as_str() {
            "postgres" | "postgresql" => Ok(Dialect::Postgres),
            "mysql" | "mariadb" => Ok(Dialect::MySql),
            "sqlite" | "sqlite3" => Ok(Dialect::Sqlite),
            _ => Err(
                "无法识别数据库连接协议，仅支持 PostgreSQL、MySQL/MariaDB 与 SQLite".to_string(),
            ),
        }
    }

    /// 校验连接串协议是否与当前方言一致，错误提示使用中文业务语言且不回显凭据。
    pub fn validate_url(&self, url: &str) -> Result<(), String> {
        let detected = Self::from_url(url)?;
        if detected == self.current {
            Ok(())
        } else {
            Err("数据库连接协议与当前方言不一致，请检查连接地址或切换方言".to_string())
        }
    }
}

// ---- 单元测试 ----
#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::Query;
    use crate::value::SqlValue;
    use ims_common::meta::{ModelMeta, ModelPermission, OperatorType, Validator};

    // ---- 测试元数据构造 ----
    /// 测试用的空校验规则，避免为每个字段重复声明默认值。
    const NO_VALIDATOR: Validator = Validator {
        not_null: false,
        not_null_msg: None,
        min: 0,
        max: 0,
        length_msg: None,
        pattern: None,
        pattern_msg: None,
    };

    /// 构造测试字段，只显式指定用例关心的类型信息。
    const fn field(
        name: &'static str,
        column: &'static str,
        ty: FieldType,
        rust: RustType,
    ) -> FieldDef {
        FieldDef {
            name,
            column,
            text: name,
            ty,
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
            validator: NO_VALIDATOR,
        }
    }

    /// 构造四列的测试模型元数据，供查询与方言测试共用。
    fn meta() -> ModelMeta {
        static FIELDS: &[FieldDef] = &[
            field("id", "dept_id", FieldType::ModelId, RustType::Str),
            field("deptName", "dept_name", FieldType::Text, RustType::Str),
            field("sortNo", "sort_no", FieldType::Number, RustType::Int),
            field("enabled", "enabled", FieldType::Boolean, RustType::Bool),
        ];
        ModelMeta {
            key: "department",
            name: "部门",
            table: "ims_test_department",
            icon: "",
            display: "${deptName}",
            look: ModelPermission::STUDENT,
            edit: ModelPermission::NORMAL,
            delete: ModelPermission::TEACHER,
            view_key: None,
            edit_key: None,
            delete_key: None,
            fields: FIELDS,
        }
    }

    /// 验证双引号与反引号转义能中和注入片段。
    #[test]
    fn quote_escapes_quotes_and_backticks() {
        let pg = DialectManager::new(Dialect::Postgres).impl_for();
        let my = DialectManager::new(Dialect::MySql).impl_for();
        assert_eq!(pg.quote("dept_name"), "\"dept_name\"");
        assert_eq!(pg.quote("a\"b"), "\"a\"\"b\"");
        assert_eq!(pg.quote("a`b"), "\"a`b\"");
        assert_eq!(pg.quote("x\"; DROP TABLE users; --"), "\"x\"\"; DROP TABLE users; --\"");
        assert_eq!(my.quote("dept_name"), "`dept_name`");
        assert_eq!(my.quote("a`b"), "`a``b`");
        assert_eq!(my.quote("a\"b"), "`a\"b`");
        assert_eq!(my.quote("x`; DROP TABLE users; --"), "`x``; DROP TABLE users; --`");
    }

    /// 验证 PostgreSQL 编号占位符与 MySQL 位置占位符序列。
    #[test]
    fn placeholder_sequences() {
        let pg = dialect_impl(Dialect::Postgres);
        let my = dialect_impl(Dialect::MySql);
        let pg_seq: Vec<String> = (1..=5).map(|i| pg.placeholder(i)).collect();
        let my_seq: Vec<String> = (1..=5).map(|i| my.placeholder(i)).collect();
        assert_eq!(pg_seq, vec!["$1", "$2", "$3", "$4", "$5"]);
        assert_eq!(my_seq, vec!["?", "?", "?", "?", "?"]);
    }

    /// 验证各方言分页组合及负值归零行为。
    #[test]
    fn limit_offset_clauses() {
        let pg = dialect_impl(Dialect::Postgres);
        let my = dialect_impl(Dialect::MySql);
        assert_eq!(pg.limit_offset(Some(10), Some(20)), " LIMIT 10 OFFSET 20");
        assert_eq!(pg.limit_offset(Some(10), None), " LIMIT 10");
        assert_eq!(pg.limit_offset(None, Some(20)), " OFFSET 20");
        assert_eq!(pg.limit_offset(None, None), "");
        assert_eq!(pg.limit_offset(Some(-3), Some(-5)), " LIMIT 0 OFFSET 0");
        assert_eq!(my.limit_offset(Some(10), Some(20)), " LIMIT 20, 10");
        assert_eq!(my.limit_offset(Some(10), None), " LIMIT 10");
        assert_eq!(
            my.limit_offset(None, Some(20)),
            " LIMIT 20, 18446744073709551615"
        );
        assert_eq!(my.limit_offset(None, None), "");
    }

    /// 验证 PostgreSQL 列类型映射与旧实现完全一致。
    #[test]
    fn column_type_postgres_matches_legacy() {
        let pg = dialect_impl(Dialect::Postgres);
        let pk = field("id", "id", FieldType::ModelId, RustType::Str);
        let cases = [
            (RustType::Str, "VARCHAR(255)"),
            (RustType::Enum, "VARCHAR(255)"),
            (RustType::Int, "INTEGER"),
            (RustType::Long, "BIGINT"),
            (RustType::Decimal, "NUMERIC(18, 4)"),
            (RustType::Bool, "BOOLEAN"),
            (RustType::Date, "DATE"),
            (RustType::DateTime, "TIMESTAMP"),
            (RustType::Bytes, "BYTEA"),
        ];
        for (rust, expected) in cases {
            let f = field("f", "f", FieldType::Text, rust);
            assert_eq!(pg.column_type(rust, &f), expected);
            assert_eq!(pg.column_type(rust, &f), PostgresDialect::column_type(rust, &f));
        }
        assert_eq!(pg.column_type(RustType::Str, &pk), "VARCHAR(255) PRIMARY KEY");
        assert_eq!(
            pg.column_type(RustType::Long, &pk),
            PostgresDialect::column_type(RustType::Long, &pk)
        );
    }

    /// 验证 MySQL 列类型映射与文本主键口径。
    #[test]
    fn column_type_mysql_mapping() {
        let my = dialect_impl(Dialect::MySql);
        let pk = field("id", "id", FieldType::ModelId, RustType::Str);
        let cases = [
            (RustType::Str, "VARCHAR(255)"),
            (RustType::Enum, "VARCHAR(255)"),
            (RustType::Int, "INT"),
            (RustType::Long, "BIGINT"),
            (RustType::Decimal, "DECIMAL(18, 4)"),
            (RustType::Bool, "TINYINT(1)"),
            (RustType::Date, "DATE"),
            (RustType::DateTime, "DATETIME(6)"),
            (RustType::Bytes, "LONGBLOB"),
        ];
        for (rust, expected) in cases {
            let f = field("f", "f", FieldType::Text, rust);
            assert_eq!(my.column_type(rust, &f), expected);
        }
        assert_eq!(my.column_type(RustType::Str, &pk), "VARCHAR(255) PRIMARY KEY");
    }

    /// 验证文本转换、布尔字面量与当前时间表达式的方言差异。
    #[test]
    fn text_cast_bool_literal_and_now_expr() {
        let pg = dialect_impl(Dialect::Postgres);
        let my = dialect_impl(Dialect::MySql);
        assert_eq!(
            pg.text_cast("\"t_\".\"dept_id\""),
            "CAST(\"t_\".\"dept_id\" AS TEXT)"
        );
        assert_eq!(my.text_cast("`t_`.`dept_id`"), "CAST(`t_`.`dept_id` AS CHAR)");
        assert_eq!((pg.bool_literal(true), pg.bool_literal(false)), ("TRUE", "FALSE"));
        assert_eq!((my.bool_literal(true), my.bool_literal(false)), ("1", "0"));
        assert_eq!(pg.now_expr(), "CURRENT_TIMESTAMP");
        assert_eq!(my.now_expr(), "NOW()");
    }

    /// 验证 PostgreSQL 冲突更新与冲突忽略后缀。
    #[test]
    fn upsert_suffix_postgres() {
        let pg = dialect_impl(Dialect::Postgres);
        assert_eq!(
            pg.upsert_suffix(&["dept_id"], &["dept_name", "sort_no"]),
            "ON CONFLICT (\"dept_id\") DO UPDATE SET \"dept_name\" = EXCLUDED.\"dept_name\", \"sort_no\" = EXCLUDED.\"sort_no\""
        );
        assert_eq!(
            pg.upsert_suffix(&["dept_id"], &[]),
            "ON CONFLICT (\"dept_id\") DO NOTHING"
        );
        assert_eq!(pg.upsert_suffix(&[], &["dept_name"]), "");
    }

    /// 验证 MySQL `ON DUPLICATE KEY UPDATE` 后缀及空更新列行为。
    #[test]
    fn upsert_suffix_mysql() {
        let my = dialect_impl(Dialect::MySql);
        assert_eq!(
            my.upsert_suffix(&["dept_id"], &["dept_name", "sort_no"]),
            "ON DUPLICATE KEY UPDATE `dept_name` = VALUES(`dept_name`), `sort_no` = VALUES(`sort_no`)"
        );
        assert_eq!(my.upsert_suffix(&["dept_id"], &[]), "");
        assert_eq!(
            my.upsert_suffix(&["dept_id", "tenant_id"], &["dept_name"]),
            "ON DUPLICATE KEY UPDATE `dept_name` = VALUES(`dept_name`)"
        );
    }

    /// 验证连接串协议识别与错误信息不回显凭据。
    #[test]
    fn from_url_recognizes_protocols() {
        assert_eq!(
            DialectManager::from_url("postgresql://user:secret@localhost:5432/ims?sslmode=disable"),
            Ok(Dialect::Postgres)
        );
        assert_eq!(
            DialectManager::from_url("POSTGRES://localhost/ims"),
            Ok(Dialect::Postgres)
        );
        assert_eq!(
            DialectManager::from_url("mysql://user:secret@localhost:3306/ims"),
            Ok(Dialect::MySql)
        );
        assert_eq!(
            DialectManager::from_url("mariadb://localhost:3306/ims"),
            Ok(Dialect::MySql)
        );
        let err = DialectManager::from_url("oracle://user:secret@localhost/ims").unwrap_err();
        assert!(err.contains("仅支持"));
        assert!(!err.contains("secret"));
    }

    /// 验证连接串协议与当前方言的一致性校验。
    #[test]
    fn validate_url_consistency() {
        let pg = DialectManager::new(Dialect::Postgres);
        let my = DialectManager::new(Dialect::MySql);
        assert_eq!(pg.current(), Dialect::Postgres);
        assert_eq!(my.current(), Dialect::MySql);
        assert_eq!(pg.impl_for().kind(), Dialect::Postgres);
        assert_eq!(my.impl_for().kind(), Dialect::MySql);
        assert!(pg.validate_url("postgres://localhost/ims").is_ok());
        assert!(pg.validate_url("postgresql://localhost/ims").is_ok());
        assert!(my.validate_url("mysql://localhost/ims").is_ok());
        assert!(my.validate_url("mariadb://localhost/ims").is_ok());
        assert!(pg
            .validate_url("mysql://user:secret@localhost/ims")
            .unwrap_err()
            .contains("不一致"));
        assert!(my
            .validate_url("postgresql://localhost/ims")
            .unwrap_err()
            .contains("不一致"));
        assert!(pg.validate_url("oracle://localhost/ims").is_err());
    }

    /// 验证显式 PostgreSQL 方言与旧查询构建结果逐字节一致。
    #[test]
    fn postgres_impl_matches_legacy_dialect_byte_for_byte() {
        let pg = dialect_impl(Dialect::Postgres);
        assert_eq!(pg.quote("a\"b"), PostgresDialect::quote("a\"b"));
        assert_eq!(
            pg.text_cast("\"t_\".\"enabled\""),
            PostgresDialect::text_cast("\"t_\".\"enabled\"")
        );
        let m = meta();
        let mut legacy = Query::of(&m);
        legacy.where_value("deptName", OperatorType::Like, SqlValue::Str("研发".into()));
        legacy.order_by("sortNo", true);
        legacy.limit = Some(10);
        legacy.offset = Some(20);
        let mut explicit = Query::with_dialect(&m, Dialect::Postgres);
        explicit.where_value("deptName", OperatorType::Like, SqlValue::Str("研发".into()));
        explicit.order_by("sortNo", true);
        explicit.limit = Some(10);
        explicit.offset = Some(20);
        assert_eq!(legacy.build().sql, explicit.build().sql);
        assert_eq!(legacy.build().params, explicit.build().params);
        assert_eq!(legacy.build_count().sql, explicit.build_count().sql);
        assert_eq!(legacy.build_delete().sql, explicit.build_delete().sql);
        assert!(legacy.build().sql.contains("LOWER(\"t_\".\"dept_name\") LIKE LOWER($1)"));
        assert!(legacy.build().sql.contains("LIMIT $2 OFFSET $3"));
    }

    /// 验证 MySQL 查询标识符与占位符不混入 PostgreSQL 语法。
    #[test]
    fn mysql_query_is_isolated_from_postgres() {
        let m = meta();
        let mut pg = Query::of(&m);
        let mut my = Query::with_dialect(&m, Dialect::MySql);
        for q in [&mut pg, &mut my] {
            q.where_value("deptName", OperatorType::Like, SqlValue::Str("研发".into()));
            q.where_eq("sortNo", SqlValue::Int(3));
            q.order_by("deptName", false);
            q.limit = Some(10);
            q.offset = Some(20);
        }
        let pg_stmt = pg.build();
        let my_stmt = my.build();
        assert_eq!(pg_stmt.params, my_stmt.params);
        assert_eq!(my_stmt.params.len(), 4);
        assert!(my_stmt.sql.contains("FROM `ims_test_department` AS `t_`"));
        assert!(my_stmt.sql.contains("LOWER(`t_`.`dept_name`) LIKE LOWER(?)"));
        assert!(my_stmt.sql.contains("`t_`.`sort_no` = ?"));
        assert!(my_stmt.sql.contains("LIMIT ? OFFSET ?"));
        assert!(!my_stmt.sql.contains('"'));
        assert!(!my_stmt.sql.contains("$1"));
        assert!(my_stmt.sql.matches('?').count() == my_stmt.params.len());
        assert!(pg_stmt.sql.contains("FROM \"ims_test_department\" AS \"t_\""));
        assert!(pg_stmt.sql.contains("LIMIT $3 OFFSET $4"));

        let my_count = my.build_count();
        assert!(my_count.sql.contains("SELECT COUNT(*) FROM `ims_test_department` AS `t_`"));
        assert!(!my_count.sql.contains('"'));
        let my_delete = my.build_delete();
        assert!(my_delete.sql.starts_with("DELETE FROM `ims_test_department` AS `t_` WHERE "));
        assert!(!my_delete.sql.contains('"'));
        assert_eq!(my_delete.params.len(), 2);

        // 显式设置方言后不影响已有 Postgres 实例。
        assert_eq!(pg.dialect, Dialect::Postgres);
        assert_eq!(my.dialect, Dialect::MySql);
    }

    /// 验证 MySQL 分组计数使用反引号子查询别名。
    #[test]
    fn mysql_grouped_count_uses_backtick_subquery_alias() {
        let m = meta();
        let mut my = Query::with_dialect(&m, Dialect::MySql);
        my.group_by.push("`t_`.`enabled`".to_string());
        let count = my.build_count();
        assert!(count.sql.contains("SELECT COUNT(*) FROM (SELECT `t_`.`dept_id` FROM `ims_test_department` AS `t_`"));
        assert!(count.sql.contains(") AS `t_count`"));
        assert!(!count.sql.contains('"'));
    }

    /// 验证两种方言的占位符数量与参数数量一致。
    #[test]
    fn placeholders_match_params_in_both_dialects() {
        let m = meta();
        for dialect in [Dialect::Postgres, Dialect::MySql] {
            let mut q = Query::with_dialect(&m, dialect);
            q.in_values("deptName", vec![SqlValue::Str("A".into()), SqlValue::Str("B".into())]);
            q.where_eq("enabled", SqlValue::Bool(true));
            let stmt = q.build();
            assert_eq!(stmt.params.len(), 3);
            if dialect == Dialect::Postgres {
                assert!(stmt.sql.contains("IN ($1, $2)"));
                assert!(stmt.sql.contains("\"t_\".\"enabled\" = $3"));
                assert!(!stmt.sql.contains('`'));
            } else {
                assert!(stmt.sql.contains("IN (?, ?)"));
                assert!(stmt.sql.contains("`t_`.`enabled` = ?"));
                assert!(!stmt.sql.contains('$'));
                assert_eq!(stmt.sql.matches('?').count(), stmt.params.len());
            }
        }
    }

    /// 验证 SQLite 双引号转义与注入片段隔离。
    #[test]
    fn sqlite_quote_escapes_quotes_and_injection() {
        let sq = dialect_impl(Dialect::Sqlite);
        assert_eq!(sq.quote("dept_name"), "\"dept_name\"");
        assert_eq!(sq.quote("a\"b"), "\"a\"\"b\"");
        assert_eq!(sq.quote("a\"\"b"), "\"a\"\"\"\"b\"");
        assert_eq!(sq.quote("a`b"), "\"a`b\"");
        assert_eq!(sq.quote(""), "\"\"");
        assert_eq!(
            sq.quote("x\"; DROP TABLE users; --"),
            "\"x\"\"; DROP TABLE users; --\""
        );
    }

    /// 验证 SQLite 位置占位符序列。
    #[test]
    fn sqlite_placeholder_sequences() {
        let sq = dialect_impl(Dialect::Sqlite);
        let seq: Vec<String> = (1..=5).map(|i| sq.placeholder(i)).collect();
        assert_eq!(seq, vec!["?", "?", "?", "?", "?"]);
    }

    /// 验证 SQLite 分页子句及仅有偏移时的 `LIMIT -1`。
    #[test]
    fn sqlite_limit_offset_clauses() {
        let sq = dialect_impl(Dialect::Sqlite);
        assert_eq!(sq.limit_offset(Some(10), Some(20)), " LIMIT 10 OFFSET 20");
        assert_eq!(sq.limit_offset(Some(10), None), " LIMIT 10");
        assert_eq!(sq.limit_offset(None, Some(20)), " LIMIT -1 OFFSET 20");
        assert_eq!(sq.limit_offset(None, None), "");
        assert_eq!(sq.limit_offset(Some(-3), Some(-5)), " LIMIT 0 OFFSET 0");
        assert_eq!(sq.limit_offset(None, Some(-5)), " LIMIT -1 OFFSET 0");
    }

    /// 验证 SQLite 列类型映射与文本主键口径。
    #[test]
    fn sqlite_column_type_mapping() {
        let sq = dialect_impl(Dialect::Sqlite);
        let pk = field("id", "id", FieldType::ModelId, RustType::Str);
        let cases = [
            (RustType::Str, "TEXT"),
            (RustType::Enum, "TEXT"),
            (RustType::Int, "INTEGER"),
            (RustType::Long, "INTEGER"),
            (RustType::Decimal, "NUMERIC"),
            (RustType::Bool, "INTEGER"),
            (RustType::Date, "TEXT"),
            (RustType::DateTime, "TEXT"),
            (RustType::Bytes, "BLOB"),
        ];
        for (rust, expected) in cases {
            let f = field("f", "f", FieldType::Text, rust);
            assert_eq!(sq.column_type(rust, &f), expected);
        }
        assert_eq!(sq.column_type(RustType::Str, &pk), "VARCHAR(255) PRIMARY KEY");
        assert_eq!(sq.column_type(RustType::Long, &pk), "VARCHAR(255) PRIMARY KEY");
    }

    /// 验证 SQLite 文本转换、布尔字面量与时间表达式。
    #[test]
    fn sqlite_text_cast_bool_literal_now_expr() {
        let sq = dialect_impl(Dialect::Sqlite);
        assert_eq!(
            sq.text_cast("\"t_\".\"dept_id\""),
            "CAST(\"t_\".\"dept_id\" AS TEXT)"
        );
        assert_eq!((sq.bool_literal(true), sq.bool_literal(false)), ("1", "0"));
        assert_eq!(sq.now_expr(), "CURRENT_TIMESTAMP");
    }

    /// 验证 SQLite UPSERT 后缀与标识符转义。
    #[test]
    fn sqlite_upsert_suffix() {
        let sq = dialect_impl(Dialect::Sqlite);
        assert_eq!(
            sq.upsert_suffix(&["dept_id"], &["dept_name", "sort_no"]),
            "ON CONFLICT (\"dept_id\") DO UPDATE SET \"dept_name\" = excluded.\"dept_name\", \"sort_no\" = excluded.\"sort_no\""
        );
        assert_eq!(
            sq.upsert_suffix(&["dept_id", "tenant_id"], &["dept_name"]),
            "ON CONFLICT (\"dept_id\", \"tenant_id\") DO UPDATE SET \"dept_name\" = excluded.\"dept_name\""
        );
        assert_eq!(
            sq.upsert_suffix(&["dept_id"], &[]),
            "ON CONFLICT (\"dept_id\") DO NOTHING"
        );
        assert_eq!(sq.upsert_suffix(&[], &["dept_name"]), "");
        assert_eq!(
            sq.upsert_suffix(&["a\"b"], &["c\"d"]),
            "ON CONFLICT (\"a\"\"b\") DO UPDATE SET \"c\"\"d\" = excluded.\"c\"\"d\""
        );
    }

    /// 验证 `dialect_impl` 返回 SQLite 静态实现。
    #[test]
    fn dialect_impl_sqlite_returns_sqlite_impl() {
        let sq = dialect_impl(Dialect::Sqlite);
        assert_eq!(sq.kind(), Dialect::Sqlite);
        let expected: &'static dyn SqlDialect = &SqliteDialectImpl;
        assert_eq!(
            sq as *const dyn SqlDialect as *const (),
            expected as *const dyn SqlDialect as *const ()
        );
        assert_eq!(
            DialectManager::new(Dialect::Sqlite).impl_for().kind(),
            Dialect::Sqlite
        );
    }

    /// 验证 SQLite 各类路径与内存连接串识别且不回显凭据。
    #[test]
    fn sqlite_from_url_recognizes_protocols_and_memory_paths() {
        for url in [
            "sqlite://relative.db",
            "sqlite:///abs/path/ims.db",
            "sqlite:relative.db",
            "sqlite::memory:",
            "sqlite://:memory:",
            "sqlite3://relative.db",
            "sqlite3:///abs/path/ims.db",
            "sqlite3::memory:",
            "SQLITE://relative.db",
            "SQLITE3::memory:",
            ":memory:",
            "  sqlite::memory:  ",
        ] {
            assert_eq!(DialectManager::from_url(url), Ok(Dialect::Sqlite), "{url}");
        }
        let err = DialectManager::from_url("unknown://user:secret@host/db").unwrap_err();
        assert!(err.contains("仅支持") && err.contains("SQLite"));
        assert!(!err.contains("secret"));
    }

    /// 验证 SQLite 方言与连接串的一致性校验。
    #[test]
    fn sqlite_validate_url_consistency() {
        let sq = DialectManager::new(Dialect::Sqlite);
        assert_eq!(sq.current(), Dialect::Sqlite);
        assert_eq!(sq.impl_for().kind(), Dialect::Sqlite);
        for url in [
            "sqlite://relative.db",
            "sqlite:///abs/path/ims.db",
            "sqlite::memory:",
            "sqlite3::memory:",
        ] {
            assert_eq!(sq.validate_url(url), Ok(()), "{url}");
        }
        for url in [
            "postgresql://user:pwd@localhost/ims",
            "mysql://user:pwd@localhost/ims",
        ] {
            let err = sq.validate_url(url).unwrap_err();
            assert!(err.contains("不一致"));
            assert!(!err.contains("pwd"));
        }
        for url in ["sqlite://relative.db", "sqlite::memory:"] {
            assert!(DialectManager::new(Dialect::Postgres)
                .validate_url(url)
                .unwrap_err()
                .contains("不一致"));
            assert!(DialectManager::new(Dialect::MySql)
                .validate_url(url)
                .unwrap_err()
                .contains("不一致"));
        }
    }

    /// 验证 SQLite 查询、计数与删除语句的构建结果及未知字段忽略。
    #[test]
    fn sqlite_query_build_select_count_delete_and_clauses() {
        let m = meta();
        let mut sq = Query::with_dialect(&m, Dialect::Sqlite);
        assert_eq!(sq.dialect_impl().kind(), Dialect::Sqlite);
        sq.where_value("deptName", OperatorType::Like, SqlValue::Str("研发".into()));
        sq.where_eq("sortNo", SqlValue::Int(3));
        sq.in_values("deptName", vec![SqlValue::Str("A".into()), SqlValue::Str("B".into())]);
        sq.where_value("unknown'; DROP TABLE ims_test_department; --", OperatorType::Eq, SqlValue::Str("x".into()));
        sq.order_by("sortNo", true);
        sq.limit = Some(10);
        sq.offset = Some(20);

        // ---- SELECT 语句与参数绑定断言 ----
        let stmt = sq.build();
        assert_eq!(
            stmt.sql,
            "SELECT \"t_\".\"dept_id\" AS \"t_dept_id\", \"t_\".\"dept_name\" AS \"t_dept_name\", \"t_\".\"sort_no\" AS \"t_sort_no\", \"t_\".\"enabled\" AS \"t_enabled\" FROM \"ims_test_department\" AS \"t_\" WHERE LOWER(\"t_\".\"dept_name\") LIKE LOWER(?) AND \"t_\".\"sort_no\" = ? AND \"t_\".\"dept_name\" IN (?, ?) ORDER BY \"t_\".\"sort_no\" DESC LIMIT ? OFFSET ?"
        );
        assert_eq!(
            stmt.params,
            vec![
                SqlValue::Str("%研发%".into()),
                SqlValue::Int(3),
                SqlValue::Str("A".into()),
                SqlValue::Str("B".into()),
                SqlValue::Long(10),
                SqlValue::Long(20),
            ]
        );
        assert_eq!(stmt.sql.matches('?').count(), stmt.params.len());
        assert!(!stmt.sql.contains('$') && !stmt.sql.contains('`') && !stmt.sql.contains("DROP TABLE ims_test_department"));

        // ---- COUNT 语句与占位符数量断言 ----
        let count = sq.build_count();
        assert_eq!(
            count.sql,
            "SELECT COUNT(*) FROM \"ims_test_department\" AS \"t_\" WHERE LOWER(\"t_\".\"dept_name\") LIKE LOWER(?) AND \"t_\".\"sort_no\" = ? AND \"t_\".\"dept_name\" IN (?, ?)"
        );
        assert_eq!(count.params.len(), 4);
        assert_eq!(count.sql.matches('?').count(), count.params.len());

        // ---- DELETE 语句与占位符数量断言 ----
        let delete = sq.build_delete();
        assert_eq!(
            delete.sql,
            "DELETE FROM \"ims_test_department\" AS \"t_\" WHERE LOWER(\"t_\".\"dept_name\") LIKE LOWER(?) AND \"t_\".\"sort_no\" = ? AND \"t_\".\"dept_name\" IN (?, ?)"
        );
        assert_eq!(delete.params.len(), 4);
        assert_eq!(delete.sql.matches('?').count(), delete.params.len());
    }

    /// 验证 SQLite 仅有偏移的查询与分组计数语句。
    #[test]
    fn sqlite_query_offset_without_limit_and_grouped_count() {
        let m = meta();
        let mut sq = Query::with_dialect(&m, Dialect::Sqlite);
        sq.offset = Some(20);
        let stmt = sq.build();
        assert!(stmt.sql.ends_with(" LIMIT -1 OFFSET ?"));
        assert_eq!(stmt.params, vec![SqlValue::Long(20)]);
        assert_eq!(stmt.sql.matches('?').count(), stmt.params.len());

        let mut sq = Query::with_dialect(&m, Dialect::Sqlite);
        sq.group_by.push("\"t_\".\"enabled\"".to_string());
        let count = sq.build_count();
        assert!(count.sql.starts_with("SELECT COUNT(*) FROM (SELECT \"t_\".\"dept_id\" FROM \"ims_test_department\" AS \"t_\""));
        assert!(count.sql.contains(" GROUP BY \"t_\".\"enabled\""));
        assert!(count.sql.ends_with(") AS \"t_count\""));
        assert!(!count.sql.contains('$') && !count.sql.contains('`'));
    }

    /// 锁定 PostgreSQL 与 MySQL 查询 SQL 逐字节不变。
    #[test]
    fn postgres_and_mysql_queries_remain_byte_for_byte_unchanged() {
        let m = meta();
        let expected_pg = "SELECT \"t_\".\"dept_id\" AS \"t_dept_id\", \"t_\".\"dept_name\" AS \"t_dept_name\", \"t_\".\"sort_no\" AS \"t_sort_no\", \"t_\".\"enabled\" AS \"t_enabled\" FROM \"ims_test_department\" AS \"t_\" WHERE LOWER(\"t_\".\"dept_name\") LIKE LOWER($1) AND \"t_\".\"sort_no\" = $2 ORDER BY \"t_\".\"sort_no\" DESC LIMIT $3 OFFSET $4";
        let expected_my = "SELECT `t_`.`dept_id` AS `t_dept_id`, `t_`.`dept_name` AS `t_dept_name`, `t_`.`sort_no` AS `t_sort_no`, `t_`.`enabled` AS `t_enabled` FROM `ims_test_department` AS `t_` WHERE LOWER(`t_`.`dept_name`) LIKE LOWER(?) AND `t_`.`sort_no` = ? ORDER BY `t_`.`sort_no` DESC LIMIT ? OFFSET ?";
        for (dialect, expected) in [
            (Dialect::Postgres, expected_pg),
            (Dialect::MySql, expected_my),
        ] {
            let mut q = Query::with_dialect(&m, dialect);
            q.where_value("deptName", OperatorType::Like, SqlValue::Str("研发".into()));
            q.where_eq("sortNo", SqlValue::Int(3));
            q.order_by("sortNo", true);
            q.limit = Some(10);
            q.offset = Some(20);
            assert_eq!(q.build().sql, expected);
        }
    }
}
