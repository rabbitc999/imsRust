//! 角色模型。
//!
//! `level` 对应权限等级，与模型上的查看/编辑/删除权限比较；
//! `dataScope` 决定该角色登录后能看见哪些行。

use ims_macros::model;

/// 角色定义。
#[model(
    name = "角色",
    table = "sys_role",
    icon = "fa-user-shield",
    text = "${name}",
    look = ADMIN,
    edit = SUPER_ADMIN,
    delete = SUPER_ADMIN
)]
#[allow(dead_code)]
pub struct Role {
    /// 主键。
    #[field(column = "role_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 角色编码。
    #[field(
        column = "role_code",
        kind = STRING,
        text = "编码",
        order = 2,
        not_null,
        not_null_msg = "角色编码不能为空",
        max = 32,
        length_msg = "角色编码最长 32 个字符"
    )]
    pub code: String,
    /// 角色名称。
    #[field(
        column = "role_name",
        kind = STRING,
        text = "名称",
        order = 3,
        not_null,
        not_null_msg = "角色名称不能为空"
    )]
    pub name: String,
    /// 权限等级，取值参考 `ModelPermission::level()`。
    #[field(column = "role_level", kind = NUMBER, rust = INT, text = "等级", order = 4)]
    pub level: i32,
    /// 数据范围。
    #[field(column = "data_scope", kind = ENUM, by_enum = DataScope, text = "数据范围", order = 5)]
    pub dataScope: String,
    /// 是否内置角色（内置角色不允许删除）。
    #[field(column = "builtin", kind = BOOLEAN, rust = BOOL, text = "内置", order = 6)]
    pub builtin: bool,
    /// 备注。
    #[field(column = "remark", kind = STRING, text = "备注", order = 7)]
    pub remark: String,
}
