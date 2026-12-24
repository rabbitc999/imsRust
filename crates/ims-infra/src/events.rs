//! 毕业论文示例系统常用异步事件类型与事件信封构造函数。

use crate::mq::EventEnvelope;
use chrono::Local;
use serde_json::Value;
use uuid::Uuid;

/// 阶段提交事件：论文阶段材料提交完成。
pub const EVENT_STAGE_SUBMITTED: &str = "dissertation.stage.submitted";
/// 阶段通过事件：审批人同意当前阶段。
pub const EVENT_STAGE_APPROVED: &str = "dissertation.stage.approved";
/// 阶段驳回事件：审批人退回当前阶段。
pub const EVENT_STAGE_REJECTED: &str = "dissertation.stage.rejected";
/// 评审分配事件：为论文分配评阅人。
pub const EVENT_REVIEW_ASSIGNED: &str = "dissertation.review.assigned";
/// 答辩安排事件：已确定答辩时间与地点。
pub const EVENT_DEFENSE_SCHEDULED: &str = "dissertation.defense.scheduled";
/// 文件上传事件：附件已上传完成。
pub const EVENT_FILE_UPLOADED: &str = "dissertation.file.uploaded";
/// 通知创建事件：站内通知已生成。
pub const EVENT_NOTIFICATION_CREATED: &str = "dissertation.notification.created";

/// 生成一个带 UUID v4 事件编号与本地时间戳（`%Y-%m-%d %H:%M:%S`）的事件信封。
pub fn envelope(event_type: &str, payload: Value) -> EventEnvelope {
    EventEnvelope {
        event_id: Uuid::new_v4().to_string(),
        event_type: event_type.to_owned(),
        occurred_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        payload,
    }
}

// ---- 单元测试 ----
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDateTime;

    #[test]
    /// 验证事件信封字段格式与 JSON 序列化往返一致。
    fn envelope_serialization_and_field_validation() {
        let event = envelope(EVENT_STAGE_SUBMITTED, serde_json::json!({ "topic_id": 42 }));
        let parsed_id = Uuid::parse_str(&event.event_id).expect("event_id 应为合法 UUID");
        assert_eq!(parsed_id.get_version_num(), 4);
        assert_eq!(event.event_type, "dissertation.stage.submitted");
        assert_eq!(event.payload["topic_id"], 42);
        NaiveDateTime::parse_from_str(&event.occurred_at, "%Y-%m-%d %H:%M:%S")
            .expect("occurred_at 应符合指定时间格式");

        let json = serde_json::to_string(&event).expect("事件序列化应成功");
        let restored: EventEnvelope = serde_json::from_str(&json).expect("事件反序列化应成功");
        assert_eq!(restored.event_id, event.event_id);
        assert_eq!(restored.event_type, event.event_type);
        assert_eq!(restored.occurred_at, event.occurred_at);
        assert_eq!(restored.payload, event.payload);
    }
}
