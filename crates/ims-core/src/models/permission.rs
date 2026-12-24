//! 权限点定义。
//!
//! 权限点只约束功能入口；进入模型后的行级过滤由角色等级与数据范围决定。

use ims_macros::model;

/// 权限点，例如 `system:role:manage`。
#[model(
    name = "权限点",
    table = "sys_permission",
    icon = "fa-key",
    text = "${name}",
    look = ADMIN,
    edit = SUPER_ADMIN,
    delete = SUPER_ADMIN
)]
#[allow(dead_code)]
pub struct Permission {
    /// 主键。
    #[field(column = "perm_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 权限编码。
    #[field(
        column = "perm_code",
        kind = STRING,
        text = "编码",
        order = 2,
        not_null,
        not_null_msg = "权限编码不能为空"
    )]
    pub code: String,
    /// 权限名称。
    #[field(
        column = "perm_name",
        kind = STRING,
        text = "名称",
        order = 3,
        not_null,
        not_null_msg = "权限名称不能为空"
    )]
    pub name: String,
    /// 分组，用于权限矩阵分栏。
    #[field(column = "group_name", kind = STRING, text = "分组", order = 4)]
    pub groupName: String,
    /// 显示排序。
    #[field(column = "sort_no", kind = NUMBER, rust = INT, text = "排序", order = 5)]
    pub sortNo: i32,
    /// 备注。
    #[field(column = "remark", kind = STRING, text = "备注", order = 6)]
    pub remark: String,
}
