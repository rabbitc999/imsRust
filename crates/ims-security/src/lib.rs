//! 认证、令牌、密码与实时权限快照。
//!
//! 本层只依赖 `ims-db` 与 `ims-common`，不认识具体业务模型；
//! 认证所需的表元数据由启动装配从模型注册表注入。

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

/// 认证、权限快照重建与令牌失效管理。
pub mod auth;
/// 管理端与用户侧登录身份类型。
pub mod login_user;
/// 密码 PBKDF2 单向散列与校验。
pub mod password;
/// 无状态签名令牌的签发与校验。
pub mod token;

pub use auth::{AuthMetas, AuthResult, AuthService};
pub use login_user::{DataScope, LoginUser, PortalUser};
pub use password::PasswordHasher;
pub use token::{Claims, TokenService};
