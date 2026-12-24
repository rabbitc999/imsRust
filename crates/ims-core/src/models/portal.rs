//! 用户侧入口与账号模型。
//!
//! 教师端与学生端同属用户侧账号体系，共用入口表与账号表，由入口编号区分侧内角色、
//! 数据归属与可登录状态。密码摘要与失效标记永不进入对外字段白名单，管理端只能通过
//! 专用接口清空密码，不能查看或代为设置。

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use ims_common::meta::{FieldDef, FieldType, ModelMeta, ModelPermission, RustType, Validator};
use ims_macros::model;

// ---- 用户侧模型定义 ----

/// 用户侧入口定义：一个入口对应一套独立的身份与数据范围。
#[model(
    name = "用户侧入口",
    table = "sys_portal",
    icon = "fa-door-open",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
#[allow(dead_code)]
pub struct SysPortal {
    /// 主键，由引擎在插入时自动生成。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 入口编号，例如教师端与学生端各自唯一。
    #[field(
        column = "code",
        kind = STRING,
        text = "入口编号",
        order = 2,
        not_null,
        not_null_msg = "入口编号不能为空",
        max = 32,
        length_msg = "入口编号最长 32 个字符"
    )]
    pub code: String,
    /// 入口显示名称。
    #[field(
        column = "name",
        kind = STRING,
        text = "入口名称",
        order = 3,
        not_null,
        not_null_msg = "入口名称不能为空",
        max = 64,
        length_msg = "入口名称最长 64 个字符"
    )]
    pub name: String,
    /// 入口用途说明。
    #[field(column = "description", kind = STRING, text = "入口说明", order = 4)]
    pub description: String,
    /// 是否开放登录。
    #[field(column = "enabled", kind = BOOLEAN, rust = BOOL, text = "是否启用", order = 5)]
    pub enabled: bool,
    /// 入口展示顺序，按升序排列。
    #[field(column = "sort_no", kind = NUMBER, rust = INT, text = "排序号", order = 6)]
    pub sortNo: i32,
}

// ---- 用户侧账号 ----

/// 用户侧账号：按入口编号隔离，密码摘要为空表示需要经邮箱验证自助设置密码。
#[model(
    name = "用户侧账号",
    table = "sys_portal_user",
    icon = "fa-user-graduate",
    text = "${account}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
#[allow(dead_code)]
pub struct SysPortalUser {
    /// 主键，由引擎在插入时自动生成。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 所属入口主键。
    #[field(
        column = "portal_id",
        kind = STRING,
        text = "所属入口",
        order = 2,
        not_null,
        not_null_msg = "所属入口不能为空"
    )]
    pub portalId: String,
    /// 登录账号，学生端取学号、教师端取工号。
    #[field(
        column = "account",
        kind = STRING,
        text = "登录账号",
        order = 3,
        not_null,
        not_null_msg = "登录账号不能为空",
        max = 64,
        length_msg = "登录账号最长 64 个字符",
        pattern = "[A-Za-z0-9_.-]{3,64}",
        pattern_msg = "登录账号需为 3–64 位字母、数字或下划线"
    )]
    pub account: String,
    /// 密码摘要，永不出现在任何对外响应、导出与审计中，且禁止常规编辑。
    #[field(
        column = "password_hash",
        kind = STRING,
        text = "登录密码",
        order = 4,
        look = false,
        edit_perm = FORBIDDEN
    )]
    pub passwordHash: String,
    /// 姓名。
    #[field(
        column = "name",
        kind = STRING,
        text = "姓名",
        order = 5,
        not_null,
        not_null_msg = "姓名不能为空",
        max = 32,
        length_msg = "姓名最长 32 个字符"
    )]
    pub name: String,
    /// 性别。
    #[field(column = "gender", kind = STRING, text = "性别", order = 6, max = 16)]
    pub gender: String,
    /// 毕业届别。
    #[field(column = "cohort", kind = NUMBER, rust = INT, text = "届别", order = 7)]
    pub cohort: Option<i32>,
    /// 账号状态常量名，按入口解释：在读/毕业/休学/退学或在职/休假/退休/停用。
    #[field(column = "status", kind = STRING, text = "账号状态", order = 8, max = 32)]
    pub status: String,
    /// 绑定邮箱，入库前统一转小写且在用户侧全局唯一。
    #[field(column = "email", kind = STRING, text = "邮箱", order = 9, max = 128)]
    pub email: String,
    /// 邮箱是否已完成验证。
    #[field(column = "email_verified", kind = BOOLEAN, rust = BOOL, text = "邮箱已验证", order = 10)]
    pub emailVerified: bool,
    /// 业务档案主键，学生表或教师表，服务端强制注入归属时使用。
    #[field(column = "profile_id", kind = STRING, text = "档案编号", order = 11, look = false)]
    pub profileId: String,
    /// 所属院系编号，按院系隔离统计与审核视图。
    #[field(column = "department_id", kind = STRING, text = "院系编号", order = 12, look = false)]
    pub departmentId: String,
    /// 身份失效标记，密码变更与状态调整时递增，禁止常规编辑。
    #[field(
        column = "token_version",
        kind = NUMBER,
        rust = LONG,
        text = "失效标记",
        order = 13,
        look = false,
        edit_perm = FORBIDDEN
    )]
    pub tokenVersion: i64,
    /// 账号创建时间。
    #[field(
        column = "created_at",
        kind = DATE,
        rust = DATETIME,
        text = "创建时间",
        order = 14,
        look = false
    )]
    pub createdAt: chrono::NaiveDateTime,
}

// ---- 元数据目录 ----

/// 构造不带校验规则的字段定义，用于手写静态元数据；
/// 敏感字段通过 `visible` 与 `edit_perm` 收紧可见性和编辑权限。
#[allow(clippy::too_many_arguments)]
const fn field(
    name: &'static str,
    column: &'static str,
    text: &'static str,
    ty: FieldType,
    rust: RustType,
    order: i32,
    visible: bool,
    edit_perm: ModelPermission,
) -> FieldDef {
    FieldDef {
        name,
        column,
        text,
        ty,
        order,
        fixed: false,
        visible,
        look_perm: ModelPermission::LEAST,
        edit_perm,
        rust,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: Validator {
            not_null: false,
            not_null_msg: None,
            min: 0,
            max: 0,
            length_msg: None,
            pattern: None,
            pattern_msg: None,
        },
    }
}

/// `sysPortal` 的手写静态元数据，与 `#[model]` 声明逐字段对应，由一致性测试守护。
static SYS_PORTAL_META: ModelMeta = ModelMeta {
    key: "sysPortal",
    name: "用户侧入口",
    table: "sys_portal",
    icon: "fa-door-open",
    display: "${name}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field("id", "id", "ID", FieldType::ModelId, RustType::Str, 1, true, ModelPermission::NORMAL),
        field("code", "code", "入口编号", FieldType::Text, RustType::Str, 2, true, ModelPermission::NORMAL),
        field("name", "name", "入口名称", FieldType::Text, RustType::Str, 3, true, ModelPermission::NORMAL),
        field("description", "description", "入口说明", FieldType::Text, RustType::Str, 4, true, ModelPermission::NORMAL),
        field("enabled", "enabled", "是否启用", FieldType::Boolean, RustType::Bool, 5, true, ModelPermission::NORMAL),
        field("sortNo", "sort_no", "排序号", FieldType::Number, RustType::Int, 6, true, ModelPermission::NORMAL),
    ],
};

/// `sysPortalUser` 的手写静态元数据，密码摘要与失效标记在此隐藏并禁止常规编辑。
static SYS_PORTAL_USER_META: ModelMeta = ModelMeta {
    key: "sysPortalUser",
    name: "用户侧账号",
    table: "sys_portal_user",
    icon: "fa-user-graduate",
    display: "${account}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field("id", "id", "ID", FieldType::ModelId, RustType::Str, 1, true, ModelPermission::NORMAL),
        field("portalId", "portal_id", "所属入口", FieldType::Text, RustType::Str, 2, true, ModelPermission::NORMAL),
        field("account", "account", "登录账号", FieldType::Text, RustType::Str, 3, true, ModelPermission::NORMAL),
        field("passwordHash", "password_hash", "登录密码", FieldType::Text, RustType::Str, 4, false, ModelPermission::FORBIDDEN),
        field("name", "name", "姓名", FieldType::Text, RustType::Str, 5, true, ModelPermission::NORMAL),
        field("gender", "gender", "性别", FieldType::Text, RustType::Str, 6, true, ModelPermission::NORMAL),
        field("cohort", "cohort", "届别", FieldType::Number, RustType::Int, 7, true, ModelPermission::NORMAL),
        field("status", "status", "账号状态", FieldType::Text, RustType::Str, 8, true, ModelPermission::NORMAL),
        field("email", "email", "邮箱", FieldType::Text, RustType::Str, 9, true, ModelPermission::NORMAL),
        field("emailVerified", "email_verified", "邮箱已验证", FieldType::Boolean, RustType::Bool, 10, true, ModelPermission::NORMAL),
        field("profileId", "profile_id", "档案编号", FieldType::Text, RustType::Str, 11, false, ModelPermission::NORMAL),
        field("departmentId", "department_id", "院系编号", FieldType::Text, RustType::Str, 12, false, ModelPermission::NORMAL),
        field("tokenVersion", "token_version", "失效标记", FieldType::Number, RustType::Long, 13, false, ModelPermission::FORBIDDEN),
        field("createdAt", "created_at", "创建时间", FieldType::Date, RustType::DateTime, 14, false, ModelPermission::NORMAL),
    ],
};

/// 用户侧两张表的静态元数据，供注册表在启动期一次性登记。
///
/// 与 `#[model]` 生成的元数据保持逐字段一致，并由单元测试持续校验，避免单一真相源分叉。
#[allow(clippy::redundant_static_lifetimes)]
pub const PORTAL_METAS: &[&'static ModelMeta] = &[&SYS_PORTAL_META, &SYS_PORTAL_USER_META];

/// 返回用户侧模型元数据集合，便于合并进通用模型目录。
pub fn portal_metas() -> Vec<&'static ModelMeta> {
    PORTAL_METAS.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ims_common::meta::Model;

    /// 校验两张用户侧表的手写元数据与 `#[model]` 生成结果在关键属性上一致。
    #[test]
    fn portal_metas_match_model_macros() {
        for (expected, generated) in [
            (PORTAL_METAS[0], <SysPortal as Model>::meta()),
            (PORTAL_METAS[1], <SysPortalUser as Model>::meta()),
        ] {
            assert_eq!(expected.key, generated.key);
            assert_eq!(expected.table, generated.table);
            assert_eq!(expected.fields.len(), generated.fields.len());
            for (a, b) in expected.fields.iter().zip(generated.fields.iter()) {
                assert_eq!(a.name, b.name);
                assert_eq!(a.column, b.column);
                assert_eq!(a.ty, b.ty);
                assert_eq!(a.rust, b.rust);
                assert_eq!(a.visible, b.visible);
                assert_eq!(a.edit_perm, b.edit_perm);
            }
        }
    }
}
