//! Skill 注册表。
//!
//! `directory` 指向包含说明文本的目录；只加载文本指令，不执行脚本，不因文案获得额外工具权限。

use ims_macros::model;

/// Skill 配置，仅管理员可查看与编辑，删除需超级管理员。
#[model(
    name = "Skill",
    table = "ai_skill",
    icon = "fa-book",
    text = "${name}",
    look = ADMIN,
    edit = ADMIN,
    delete = SUPER_ADMIN
)]
#[allow(dead_code)]
pub struct AiSkill {
    /// 主键。
    #[field(column = "skill_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// Skill 名称，必须与目录名一致。
    #[field(
        column = "skill_name",
        kind = STRING,
        text = "名称",
        order = 2,
        not_null,
        not_null_msg = "名称不能为空"
    )]
    pub name: String,
    /// Skill 目录。
    #[field(
        column = "directory",
        kind = STRING,
        text = "目录",
        order = 3,
        not_null,
        not_null_msg = "目录不能为空"
    )]
    pub directory: String,
    /// 是否加载。
    #[field(column = "enabled", kind = BOOLEAN, rust = BOOL, text = "加载", order = 4)]
    pub enabled: bool,
    /// 是否自动激活。
    #[field(column = "auto_activate", kind = BOOLEAN, rust = BOOL, text = "自动激活", order = 5)]
    pub autoActivate: bool,
    /// 备注。
    #[field(column = "remark", kind = STRING, text = "备注", order = 6)]
    pub remark: String,
    /// 更新时间，不对外展示。
    #[field(column = "updated_at", kind = DATE, rust = DATETIME, text = "更新时间", order = 7, look = false)]
    pub updatedAt: chrono::NaiveDateTime,
}
