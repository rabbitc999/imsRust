//! 操作审计日志。
//!
//! 由通用 CRUD 自动写入，禁止人工新增与编辑；查看与删除由独立权限点控制。

use ims_macros::model;

/// 审计日志，编辑权限禁用。
#[model(
    name = "审计日志",
    table = "sys_audit_log",
    icon = "fa-history",
    text = "${action}",
    look = ADMIN,
    edit = FORBIDDEN,
    delete = SUPER_ADMIN,
    view_key = "system:audit:view",
    delete_key = "system:audit:delete"
)]
#[allow(dead_code)]
pub struct AuditLog {
    /// 主键。
    #[field(column = "log_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 操作人主键。
    #[field(column = "actor_id", kind = NUMBER, rust = STR, text = "操作人ID", order = 2)]
    pub actorId: String,
    /// 操作人姓名。
    #[field(column = "actor_name", kind = STRING, text = "操作人", order = 3)]
    pub actorName: String,
    /// 动作：CREATE / UPDATE / DELETE / LOGIN。
    #[field(column = "action_name", kind = STRING, text = "动作", order = 4)]
    pub action: String,
    /// 模型名称。
    #[field(column = "model_name", kind = STRING, text = "模型", order = 5)]
    pub model: String,
    /// 目标记录主键。
    #[field(column = "target_id", kind = STRING, text = "记录ID", order = 6)]
    pub targetId: String,
    /// 变更摘要。
    #[field(column = "detail", kind = STRING, text = "详情", order = 7)]
    pub detail: String,
    /// 来源地址。
    #[field(column = "ip", kind = STRING, text = "来源", order = 8)]
    pub ip: String,
    /// 发生时间。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "时间", order = 9)]
    pub createdAt: chrono::NaiveDateTime,
}
