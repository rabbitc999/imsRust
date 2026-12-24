//! 对话流式事件的定义、构造与解析。
//!
//! 每行一个 JSON 对象，按实际发生顺序发出：开始、助手文本、工具审计、停止、结束或错误。
//! 流开始后不再改变 HTTP 状态，错误通过独立的 error 事件报告；断连不重发已执行的操作。

use ims_common::ApiError;
use serde_json::{json, Value};

// ---- 事件构造 ----
/// 构造开始事件。
pub fn started() -> Value {
    json!({ "type": "started" })
}

/// 构造助手文本事件。
pub fn assistant(text: &str) -> Value {
    json!({ "type": "assistant", "text": text })
}

/// 构造思考过程事件。
pub fn thinking(text: &str) -> Value {
    json!({ "type": "thinking", "text": text })
}

/// 构造工具审计事件。
pub fn tool(audit: &Value) -> Value {
    json!({ "type": "tool", "audit": audit })
}

/// 构造停止事件。
pub fn cancelled() -> Value {
    json!({ "type": "cancelled" })
}

/// 构造结束事件。
pub fn done() -> Value {
    json!({ "type": "done" })
}

/// 构造错误事件，可携带来源、状态码与脱敏诊断。
pub fn error(source: &str, status: Option<i32>, message: &str, detail: Option<&str>) -> Value {
    let mut event = json!({ "type": "error", "source": source, "message": message });
    if let Some(status) = status {
        event["status"] = json!(status);
    }
    if let Some(detail) = detail.filter(|d| !d.is_empty()) {
        event["detail"] = json!(detail);
    }
    event
}

// ---- 事件序列化与解析 ----
/// 把事件序列化为不带换行的单行文本，供调用方按行输出。
pub fn ndjson_line(event: &Value) -> Result<String, ApiError> {
    serde_json::to_string(event).map_err(|_| ApiError::internal("对话事件编码失败"))
}

/// 解析一行流式事件；空行返回 `None`，非法内容返回业务语言错误。
pub fn parse_ndjson_line(line: &str) -> Result<Option<Value>, ApiError> {
    if line.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(line.trim())
        .map_err(|_| ApiError::internal("对话事件解析失败"))?;
    if value.get("type").and_then(Value::as_str).is_none() {
        return Err(ApiError::internal("对话事件内容无效"));
    }
    Ok(Some(value))
}

/// 解析整段按行分隔的事件流，供回归测试与客户端复用。
pub fn parse_ndjson(text: &str) -> Result<Vec<Value>, ApiError> {
    text.lines().filter_map(|line| parse_ndjson_line(line).transpose()).collect()
}

/// 流式事件构造与 NDJSON 解析的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验按序构造的各类事件可原样解析。
    #[test]
    fn parses_ndjson_events_in_order() {
        let mut lines = Vec::new();
        for event in [
            started(),
            assistant("已为您查询"),
            tool(&json!({"name":"ims_query","arguments":"{}","result":{"ok":true,"result":{}}})),
            cancelled(),
            done(),
            error("model", Some(401), "模型调用失败", Some("[已隐藏]")),
        ] {
            lines.push(ndjson_line(&event).unwrap());
        }
        let parsed = parse_ndjson(&lines.join("\n")).unwrap();
        assert_eq!(parsed.len(), 6);
        assert_eq!(parsed[0]["type"], "started");
        assert_eq!(parsed[1]["text"], "已为您查询");
        assert_eq!(parsed[2]["type"], "tool");
        assert_eq!(parsed[3]["type"], "cancelled");
        assert_eq!(parsed[4]["type"], "done");
        assert_eq!(parsed[5]["source"], "model");
        assert_eq!(parsed[5]["status"], 401);
        assert_eq!(parsed[5]["detail"], "[已隐藏]");
    }

    /// 校验空行忽略、非法 JSON 与缺少 type 字段均被拒绝。
    #[test]
    fn rejects_malformed_event_line() {
        assert!(parse_ndjson_line("   ").unwrap().is_none());
        assert!(parse_ndjson_line("not json").is_err());
        assert!(parse_ndjson_line("{\"message\":\"x\"}").is_err());
    }
}
