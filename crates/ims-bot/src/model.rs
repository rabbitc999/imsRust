//! 出站消息模型：编译期元数据是渠道投递表结构的唯一来源。
//!
//! 渠道入站生成回复后先落库为「待投递」，再由即时投递或后台补投发送到目标地址；
//! 投递失败按退避策略更新下次重试时间与尝试次数，达到上限后标记为「失败」。

#![allow(non_upper_case_globals)]

use ims_macros::model;

/// 出站消息队列记录，供渠道回调失败后持久化重试。
#[model(
    name = "出站消息",
    table = "bot_outbox",
    icon = "fa-paper-plane",
    look = SUPER_ADMIN,
    edit = SUPER_ADMIN,
    delete = SUPER_ADMIN,
    text = "${channel}"
)]
pub struct BotOutbox {
    /// 主键，UUID 文本。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 渠道标识，如 webhook 或 custom。
    #[field(column = "channel", kind = STRING, text = "渠道", order = 2, not_null)]
    pub channel: String,
    /// 回调投递地址。
    #[field(column = "target", kind = STRING, text = "投递地址", order = 3)]
    pub target: String,
    /// 投递内容。
    #[field(column = "payload", kind = STRING, text = "消息内容", order = 4)]
    pub payload: String,
    /// 已尝试投递次数。
    #[field(column = "attempts", kind = NUMBER, rust = INT, text = "尝试次数", order = 5, not_null)]
    pub attempts: i32,
    /// 下次允许投递的时间。
    #[field(column = "next_retry_at", kind = DATE, rust = DATETIME, text = "下次重试时间", order = 6)]
    pub next_retry_at: chrono::NaiveDateTime,
    /// 队列状态：pending、sent 或 failed。
    #[field(column = "status", kind = STRING, text = "状态", order = 7, not_null)]
    pub status: String,
    /// 最近一次投递失败的业务提示。
    #[field(column = "error", kind = STRING, text = "失败原因", order = 8)]
    pub error: String,
    /// 入队时间。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "创建时间", order = 9)]
    pub created_at: chrono::NaiveDateTime,
}

// ---- 队列状态常量 ----

/// 待投递。
pub const STATUS_PENDING: &str = "pending";
/// 已投递成功。
pub const STATUS_SENT: &str = "sent";
/// 超过重试上限或无法投递。
pub const STATUS_FAILED: &str = "failed";

/// 失败后的退避间隔（秒），对应第 1 至第 4 次失败。
pub const RETRY_DELAYS_SECS: [i64; 4] = [5, 15, 60, 300];
/// 最大投递尝试次数。
pub const MAX_ATTEMPTS: i32 = 5;
/// 单条消息最长存活时间（秒），避免长时间限流导致消息永久滞留。
pub const OUTBOX_TTL_SECS: i64 = 6 * 3600;

/// 投递失败分类：仅可等待恢复的失败才进入退避重试。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// 网络波动、服务暂时不可用或限流，等待后补发。
    Transient,
    /// 参数错误、鉴权失败、用户拒收或内容拦截，立即标记失败。
    Permanent,
}

/// 按 HTTP 状态码与响应文本分类投递失败。
///
/// 先判永久错误，避免把鉴权或参数问题误当作限流反复重试。
pub fn classify_failure(status: Option<u16>, detail: &str) -> FailureKind {
    let lower = detail.to_ascii_lowercase();
    let permanent_code = ["400", "401", "403", "404", "405", "410", "422", "451", "invalid", "unauthorized", "forbidden"];
    if permanent_code.iter().any(|c| lower.contains(c)) {
        return FailureKind::Permanent;
    }
    if matches!(status, Some(400..=404) | Some(410) | Some(422) | Some(451)) {
        return FailureKind::Permanent;
    }
    let transient_code = ["429", "too many requests", "rate limit", "timeout", "限流", "频控"];
    if matches!(status, Some(429) | Some(500..=599))
        || transient_code.iter().any(|c| lower.contains(c))
    {
        return FailureKind::Transient;
    }
    // 网络错误没有状态码，默认按可恢复的临时故障处理。
    FailureKind::Transient
}

/// 计算一次失败后的下次重试等待秒数；已达上限时返回 `None`。
pub fn retry_delay_secs(attempts: i32) -> Option<i64> {
    if !(1..MAX_ATTEMPTS).contains(&attempts) {
        return None;
    }
    RETRY_DELAYS_SECS.get((attempts - 1) as usize).copied()
}

/// 在指数退避基础上加入不超过 25% 的确定性抖动，避免多条消息同时恢复再次打满目标服务。
pub fn retry_delay_with_jitter(attempts: i32, seed: i64) -> Option<i64> {
    let base = retry_delay_secs(attempts)?;
    let jitter = (seed.unsigned_abs() ^ (attempts as u64).wrapping_mul(2654435761)) % (base as u64 / 4 + 1);
    Some(base + jitter as i64)
}

/// 退避策略与失败分类的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验退避时间表与确定性抖动的上界。
    #[test]
    fn retry_delay_matches_backoff_schedule() {
        assert_eq!(retry_delay_secs(1), Some(5));
        assert_eq!(retry_delay_secs(2), Some(15));
        assert_eq!(retry_delay_secs(3), Some(60));
        assert_eq!(retry_delay_secs(4), Some(300));
        assert_eq!(retry_delay_secs(5), None);
        assert_eq!(retry_delay_secs(0), None);
        for attempts in 1..MAX_ATTEMPTS {
            let base = retry_delay_secs(attempts).unwrap();
            let jittered = retry_delay_with_jitter(attempts, 42).unwrap();
            assert!(jittered >= base && jittered <= base + base / 4);
        }
    }

    /// 校验鉴权、参数等永久错误与限流、网络等临时错误的分类。
    #[test]
    fn classifies_permanent_and_transient_failures() {
        assert_eq!(classify_failure(Some(401), "鉴权失败"), FailureKind::Permanent);
        assert_eq!(classify_failure(Some(400), "参数错误"), FailureKind::Permanent);
        assert_eq!(classify_failure(None, "HTTP 403 用户拒收"), FailureKind::Permanent);
        assert_eq!(classify_failure(Some(429), "限流"), FailureKind::Transient);
        assert_eq!(classify_failure(Some(503), ""), FailureKind::Transient);
        assert_eq!(classify_failure(None, "connection reset"), FailureKind::Transient);
    }

    /// 校验出站表元数据声明了投递所需的全部列。
    #[test]
    fn outbox_meta_declares_expected_columns() {
        use ims_common::meta::Model;
        let meta = BotOutbox::meta();
        assert_eq!(meta.table, "bot_outbox");
        assert_eq!(meta.id_column(), "id");
        assert_eq!(meta.field("payload").unwrap().column, "payload");
        assert_eq!(meta.field("next_retry_at").unwrap().column, "next_retry_at");
    }
}
