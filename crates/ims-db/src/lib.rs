//! 元数据驱动的数据访问层：只依赖模型元数据，不含任何业务模型定义。
//!
//! 所有表名、列名只能来自 `ims_common::meta::ModelMeta`，SQL 标识符按当前方言转义，
//! 所有值一律通过参数占位符绑定；表别名固定 `t_`，结果列别名统一 `t_` 前缀。
//! 默认方言为 PostgreSQL（双引号与 `$1` 占位符），保持原有行为逐字节兼容；
//! MySQL 与 SQLite 方言可用于查询构建，执行路径按阶段启用。

/// PostgreSQL 方言：标识符引用、列类型映射与文本转换。
pub mod dialect;
/// SQL 方言管理器：统一封装 PostgreSQL、MySQL 与 SQLite 的语法差异。
pub mod dialect_manager;
/// 元数据驱动的 SQL 查询构建器。
pub mod query;
/// 启动期表结构同步：只建表、只补列，不改类型、不删列。
pub mod schema;
/// 基于 `sqlx` 的 PostgreSQL 会话、事务与模型读写。
pub mod session;
/// 数据库值与 JSON 值之间的双向转换。
pub mod value;

pub use dialect::PostgresDialect;
pub use dialect_manager::{
    dialect_impl, Dialect, DialectManager, MySqlDialectImpl, PostgresDialectImpl,
    SqliteDialectImpl, SqlDialect,
};
