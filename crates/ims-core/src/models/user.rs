//! 系统用户模型。
//!
//! 明文密码与角色主键集合属于表单/服务端逻辑，不标注 `@ModelField`，
//! 因此不进入元数据、建表与通用 CRUD 写库路径。

use ims_macros::model;

use super::Department;

/// 系统用户。
#[model(
    name = "用户",
    table = "sys_user",
    icon = "fa-users",
    text = "${name}",
    look = ADMIN,
    edit = ADMIN,
    delete = SUPER_ADMIN
)]
#[allow(dead_code)]
pub struct User {
    /// 主键。
    #[field(column = "user_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 登录账号。
    #[field(
        column = "user_name",
        kind = STRING,
        text = "账号",
        order = 2,
        not_null,
        not_null_msg = "账号不能为空",
        pattern = "[A-Za-z0-9_]{3,32}",
        pattern_msg = "账号必须是 3–32 位字母、数字或下划线"
    )]
    pub username: String,
    /// 密码哈希，永不出现在接口响应里且禁止编辑。
    #[field(column = "password_hash", kind = STRING, text = "密码", order = 3, look = false, edit_perm = FORBIDDEN)]
    pub passwordHash: String,
    /// 姓名。
    #[field(
        column = "display_name",
        kind = STRING,
        text = "姓名",
        order = 4,
        not_null,
        not_null_msg = "姓名不能为空",
        max = 32,
        length_msg = "姓名最长 32 个字符"
    )]
    pub name: String,
    /// 部门外键。
    #[field(column = "dept_id", kind = ASSOCIATION_ID, by_model = Department, text = "部门", order = 5)]
    pub deptId: String,
    /// 部门对象。
    #[field(column = "dept_id", kind = ASSOCIATION_MODEL, by_model = Department, text = "部门", order = 6)]
    pub dept: Department,
    /// 手机号。
    #[field(column = "phone", kind = STRING, text = "手机号", order = 7)]
    pub phone: String,
    /// 邮箱。
    #[field(column = "email", kind = STRING, text = "邮箱", order = 8)]
    pub email: String,
    /// 账号状态。
    #[field(column = "user_status", kind = ENUM, by_enum = RecordStatus, text = "状态", order = 9)]
    pub status: String,
    /// 令牌版本，禁止编辑，变更时作废旧令牌。
    #[field(column = "token_version", kind = NUMBER, rust = INT, text = "令牌版本", order = 10, look = false, edit_perm = FORBIDDEN)]
    pub tokenVersion: i32,
    /// 创建时间。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "创建时间", order = 11, look = false)]
    pub createdAt: chrono::NaiveDateTime,
    /// 头像图像引用。
    #[field(column = "avatar", kind = IMAGE, rust = STR, text = "头像", order = 12)]
    pub avatar: String,
}
