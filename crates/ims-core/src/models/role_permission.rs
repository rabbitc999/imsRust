//! 角色与权限点的关联表。
//!
//! 不暴露为通用 CRUD，由角色保存逻辑统一维护。

use ims_macros::model;

use super::{Permission, Role};

/// 角色—权限关联记录。
#[model(
    name = "角色权限",
    table = "sys_role_permission",
    icon = "fa-link",
    text = "${id}",
    look = ADMIN,
    edit = ADMIN,
    delete = ADMIN
)]
#[allow(dead_code)]
pub struct RolePermission {
    /// 主键。
    #[field(column = "role_perm_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 角色外键。
    #[field(column = "role_id", kind = ASSOCIATION_ID, by_model = Role, text = "角色", order = 2)]
    pub roleId: String,
    /// 角色对象。
    #[field(column = "role_id", kind = ASSOCIATION_MODEL, by_model = Role, text = "角色", order = 3)]
    pub role: Role,
    /// 权限外键。
    #[field(column = "perm_id", kind = ASSOCIATION_ID, by_model = Permission, text = "权限", order = 4)]
    pub permissionId: String,
    /// 权限对象。
    #[field(column = "perm_id", kind = ASSOCIATION_MODEL, by_model = Permission, text = "权限", order = 5)]
    pub permission: Permission,
}
