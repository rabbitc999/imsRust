//! 跨层通用工具：主键、时间格式、敏感信息脱敏与哨兵值。
//!
//! 这些函数不依赖数据库或 HTTP，供元数据、安全、业务服务与审计统一复用。

use chrono::{NaiveDate, NaiveDateTime};
use uuid::Uuid;

/// 关键字搜索无命中时使用的哨兵主键，真实主键都是 UUID v4，不会与之相等。
pub const NO_MATCH: &str = "__ims_no_match__";

/// 生成服务端主键（UUID v4 文本）。
pub fn new_id() -> String {
    Uuid::new_v4().to_string()
}

/// 当前本地时间（无时区，与现有库 TIMESTAMP 列一致）。
pub fn now() -> NaiveDateTime {
    chrono::Local::now().naive_local()
}

/// 统一日期时间输出格式。
pub fn format_datetime(value: &NaiveDateTime) -> String {
    value.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 统一日期输出格式。
pub fn format_date(value: &NaiveDate) -> String {
    value.format("%Y-%m-%d").to_string()
}

/// 把任意文本中的密钥片段替换为固定掩码，供日志与响应错误体统一脱敏。
///
/// 采用保守策略：识别常见密钥前缀与赋值形态，避免真实密钥进入日志或错误体。
pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    let patterns = [
        "sk-", "Bearer ", "apiKey", "api_key", "apikey", "keyName", "secret", "password",
        "token", "Authorization",
    ];
    for marker in patterns {
        if let Some(start) = out.find(marker) {
            let tail = &out[start + marker.len()..];
            // 按字符边界计算字节长度，避免长中文密钥被截断在字符中间导致越界。
            let take = tail
                .char_indices()
                .find(|(_, c)| c.is_whitespace() || matches!(c, ',' | '}' | ';' | '"'))
                .map(|(idx, _)| idx)
                .unwrap_or_else(|| tail.char_indices().nth(80).map(|(idx, _)| idx).unwrap_or(tail.len()));
            if take > 0 {
                let secret = &tail[..take];
                if secret.len() >= 4 {
                    out.replace_range(start + marker.len()..start + marker.len() + take, "***");
                }
            }
        }
    }
    out
}

/// 截断过长的文本，用于审计参数与响应，避免大字段撑爆日志表。
pub fn truncate(text: &str, max_chars: usize) -> String {
    for (count, (idx, _ch)) in text.char_indices().enumerate() {
        if count == max_chars {
            return format!("{}…", &text[..idx]);
        }
    }
    text.to_string()
}

/// 通用工具的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验生成的主键是 36 字符的 UUID v4。
    #[test]
    fn generates_uuid_v4() {
        let id = new_id();
        assert_eq!(id.len(), 36);
        assert_eq!(Uuid::parse_str(&id).unwrap().get_version_num(), 4);
    }

    /// 校验常见授权头中的密钥片段会被掩码。
    #[test]
    fn redacts_secret_like_text() {
        let text = "Authorization: Bearer sk-abcdef123456";
        let out = redact(text);
        assert!(!out.contains("abcdef123456"));
    }

    /// 校验长中文密钥脱敏时按字符边界截断，不发生 UTF-8 越界。
    #[test]
    fn redacts_long_utf8_secret_without_panic() {
        let text = format!("sk-{}", "中文密钥内容".repeat(30));
        let out = redact(&text);
        assert!(out.starts_with("sk-***"));
    }

    /// 校验超长文本按字符截断并追加省略号，未超限文本原样返回。
    #[test]
    fn truncates_long_text() {
        assert_eq!(truncate("abcdef", 3), "abc…");
        assert_eq!(truncate("abc", 3), "abc");
    }
}
