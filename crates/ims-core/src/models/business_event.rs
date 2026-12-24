//! 内部事务发件箱。
//!
//! 消息确认后删除对应记录，不暴露为通用 CRUD 入口。

use ims_macros::model;

/// 业务事件记录，所有通用 CRUD 权限均为禁用。
#[model(
    name = "业务事件",
    table = "sys_business_event",
    icon = "fa-user-friends",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct BusinessEvent {
    /// 主键。
    #[field(column = "event_id", kind = MODEL_ID, rust = STR)]
    pub id: String,
    /// 模型 key。
    #[field(column = "model_key", kind = STRING)]
    pub model: String,
    /// 事件动作。
    #[field(column = "event_action", kind = STRING)]
    pub action: String,
    /// 目标记录主键。
    #[field(column = "record_id", kind = STRING)]
    pub recordId: String,
    /// 发生时间。
    #[field(column = "occurred_at", kind = DATE, rust = DATETIME)]
    pub occurredAt: chrono::NaiveDateTime,
}
