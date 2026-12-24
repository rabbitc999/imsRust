//! 元数据驱动的数据访问层：只依赖模型元数据，不含任何业务模型定义。
//!
//! 所有表名、列名只能来自 `ims_common::meta::ModelMeta`，SQL 标识符按当前方言转义，
//! 所有值一律通过参数占位符绑定；表别名固定 `t_`，结果列别名统一 `t_` 前缀。
//! 默认方言为 PostgreSQL（双引号与 `$1` 占位符），保持原有行为逐字节兼容；
//! MySQL 与 SQLite 方言可用于查询构建，执行路径按阶段启用。

pub mod dialect;
pub mod dialect_manager;
pub mod query;
pub mod schema;
pub mod session;
pub mod value;

pub use dialect::PostgresDialect;
pub use dialect_manager::{
    dialect_impl, Dialect, DialectManager, MySqlDialectImpl, PostgresDialectImpl,
    SqliteDialectImpl, SqlDialect,
};
