//! PostgreSQL 方言：只负责标识符引用、列类型映射与文本转换。
//!
//! 只支持 PostgreSQL，不维护多套方言。标识符一律双引号包裹以保留大小写，
//! 表名与列名只能来自 `ModelMeta`；值与表名查询参数另走 `$n` 占位符。

use ims_common::meta::{FieldType, RustType};

/// PostgreSQL 方言实现，无状态，可直接使用。
pub struct PostgresDialect;

/// 无状态工具方法集合：供结构同步与会话层复用同一套 PostgreSQL 语法口径。
impl PostgresDialect {
    /// 给 SQL 标识符加双引号，内嵌引号按 PostgreSQL 规则翻倍转义。
    pub fn quote(identifier: &str) -> String {
        format!("\"{}\"", identifier.replace('"', "\"\""))
    }

    /// 按承载类型给出物理列类型；主键字段额外带 `PRIMARY KEY` 约束。
    ///
    /// 主键固定 `VARCHAR(255)` 而不是原生 `uuid`，以便与现有库共存；
    /// 枚举按常量名落库为 `VARCHAR(255)`，与现有 `VARCHAR(64)` 列兼容，
    /// 结构同步只补列不改类型。
    pub fn column_type(rust: RustType, field: &FieldDefLike) -> &'static str {
        let base = match rust {
            RustType::Str | RustType::Enum => "VARCHAR(255)",
            RustType::Int => "INTEGER",
            RustType::Long => "BIGINT",
            RustType::Decimal => "NUMERIC(18, 4)",
            RustType::Bool => "BOOLEAN",
            RustType::Date => "DATE",
            RustType::DateTime => "TIMESTAMP",
            RustType::Bytes => "BYTEA",
        };
        if field.ty == FieldType::ModelId {
            "VARCHAR(255) PRIMARY KEY"
        } else {
            base
        }
    }

    /// 把表达式显式转成无长度限制的 `TEXT`。
    ///
    /// PostgreSQL 的 `CHAR` 不带长度等价于 `CHAR(1)`，会截断内容，必须转成 `TEXT`。
    pub fn text_cast(expr: &str) -> String {
        format!("CAST({} AS TEXT)", expr)
    }
}

/// `column_type` 只需要字段语义类型，这里用类型别名保持签名简洁。
pub type FieldDefLike = ims_common::meta::FieldDef;
