//! 元数据与错误等跨 crate 共享的类型。
//!
//! 这里只放「纯数据类型」，不依赖数据库、不依赖 HTTP，保证 `ims-macros`、
//! `ims-db`、`ims-security`、`ims-core` 都能复用同一份定义。

/// 统一业务错误与状态码映射。
pub mod error;
/// 模型元数据、权限等级与查询语义定义。
pub mod meta;
/// 轻量文本模板引擎，供提示词与数据访问语句共用。
pub mod template;
/// 主键、时间格式与脱敏等通用工具。
pub mod util;

pub use error::{ApiError, Status};
pub use meta::{
    FieldDef, FieldType, ModelMeta, ModelPermission, OperatorType, RustType, SortType, SqlFunction,
    Validator,
};
