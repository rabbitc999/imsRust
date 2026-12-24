//! 用户与角色的关联表。
//!
//! 不暴露为通用 CRUD，由用户保存逻辑整体替换。

use ims_macros::model;

use super::{Role, User};

/// 用户—角色关联记录。
#[model(
    name = "用户角色",
    table = "sys_user_role",
    icon = "fa-link",
    text = "${id}",
    look = ADMIN,
    edit = ADMIN,
    delete = ADMIN
)]
#[allow(dead_code)]
pub struct UserRole {
    /// 主键。
    #[field(column = "user_role_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 用户外键。
    #[field(column = "user_id", kind = ASSOCIATION_ID, by_model = User, text = "用户", order = 2)]
    pub userId: String,
    /// 用户对象。
    #[field(column = "user_id", kind = ASSOCIATION_MODEL, by_model = User, text = "用户", order = 3)]
    pub user: User,
    /// 角色外键。
    #[field(column = "role_id", kind = ASSOCIATION_ID, by_model = Role, text = "角色", order = 4)]
    pub roleId: String,
    /// 角色对象。
    #[field(column = "role_id", kind = ASSOCIATION_MODEL, by_model = Role, text = "角色", order = 5)]
    pub role: Role,
}
