//! 元数据驱动的数据访问层：只依赖模型元数据，不含任何业务模型定义。
//!
//! 所有表名、列名只能来自 `ims_common::meta::ModelMeta`，SQL 标识符按当前方言转义，
//! 所有值一律通过参数占位符绑定；表别名固定 `t_`，结果列别名统一 `t_` 前缀。
//! 三方言语句骨架集中在 `crates/ims-db/sql/` 目录，由 `sql` 模块在编译期嵌入并渲染；
//! 会话层按连接方言分派到 PostgreSQL、MySQL 或 SQLite 原生连接池与事务。

// 生产构建禁止直接 panic 与解包，要求转为中文业务错误或兜底值；测试代码保留断言式写法。
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

/// PostgreSQL 方言：标识符引用、列类型映射与文本转换。
pub mod dialect;
/// SQL 方言管理器：统一封装 PostgreSQL、MySQL 与 SQLite 的语法差异。
pub mod dialect_manager;
/// 应用层关联完整性校验：MySQL 不建外键时替代物理约束。
pub mod integrity;
/// MySQL 专属兼容策略：结构能力白名单与事务模式。
pub mod policy;
/// 元数据驱动的 SQL 查询构建器。
pub mod query;
/// 启动期表结构同步：只建表、只补列，不改类型、不删列。
pub mod schema;
/// 基于 `sqlx` 的多方言会话、事务与模型读写。
pub mod session;
/// 按方言分目录存放并编译期嵌入的 SQL 模板。
pub mod sql;
/// 数据库值与 JSON 值之间的双向转换。
pub mod value;

pub use dialect::PostgresDialect;
pub use dialect_manager::{
    dialect_impl, Dialect, DialectManager, MySqlDialectImpl, PostgresDialectImpl,
    SqliteDialectImpl, SqlDialect,
};
