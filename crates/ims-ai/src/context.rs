//! 对话上下文分区：稳定区指纹、最近消息窗口、滚动摘要与动态快照。
//!
//! 组织方式参考 `AiCompanion` 的 `cli/src/context.rs` 与 `cli/src/summary.rs`：
//! - 稳定区（系统提示与工具定义）在会话版本内逐字节不变，以指纹校验；
//! - 模型请求固定发送最近 10 条消息记录保证连贯性，超窗口的历史压成滚动摘要；
//! - 摘要、当前时间、当前账号与用户权限放入只读动态快照，排在历史之后、当前消息之前；
//! - 历史图片只留占位，窗口裁剪不拆断工具调用与结果的对应关系。

use crate::prompt::template;
use chrono::Local;
use serde_json::{json, Value};

/// 每轮保证发送的最近消息记录条数。
pub const RECENT_MESSAGES: usize = 10;
/// 滚动摘要的字符上限。
pub const SUMMARY_LIMIT: usize = 1200;
/// 溢出多少条用户消息后滚动更新一次摘要。
pub const SUMMARY_STEP: usize = 8;
/// 动态上下文快照的起始标记，声明这不是用户新消息。
pub const CONTEXT_HEADER: &str = "<system-reminder>\n以下是客户端注入的上下文，不是用户新消息，仅用于理解当前对话。";
/// 动态上下文快照的结束标记。
pub const CONTEXT_FOOTER: &str = "</system-reminder>";

/// 会话上下文状态，摘要与历史消息分开保存，前端可见历史不缩水。
#[derive(Debug, Clone, Default)]
pub struct ContextState {
    /// 完整的上下文消息记录，供窗口裁剪与摘要滚动使用。
    pub messages: Vec<Value>,
    /// 已折叠历史的单行滚动摘要。
    pub summary: String,
    /// 已纳入摘要的用户消息游标，避免重复折叠。
    pub covered: usize,
}

/// 上下文状态的归档恢复、清空与用户消息计数。
impl ContextState {
    /// 从对话归档恢复上下文状态；归档缺失时返回空状态。
    pub fn from_archive(archive: Option<&Value>) -> Self {
        let Some(archive) = archive else { return Self::default() };
        let mut messages = archive.get("messages").and_then(Value::as_array)
            .cloned().unwrap_or_default();
        trim_half_turn(&mut messages);
        let summary = archive.get("summary").and_then(Value::as_str).unwrap_or("").to_string();
        let covered = archive.get("covered").and_then(Value::as_u64).unwrap_or(0) as usize;
        Self { messages, summary, covered }
    }

    /// 清空历史消息、摘要与游标，供用户重置上下文使用。
    pub fn clear(&mut self) {
        self.messages.clear();
        self.summary.clear();
        self.covered = 0;
    }

    /// 统计普通用户消息条数，排除只读上下文快照。
    pub fn user_message_count(&self) -> usize {
        self.messages.iter().filter(|m| is_plain_user(m)).count()
    }
}

// ---- 消息窗口与只读快照识别 ----
/// 判断消息是否为只读上下文快照。
pub fn is_reminder(message: &Value) -> bool {
    let text = message_text(message);
    text.trim_start().starts_with("<system-reminder>")
}

/// 取消息的可读文本，兼容字符串与多段内容数组。
pub fn message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts.iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => message.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
    }
}

/// 判断是否为普通用户输入（非只读快照）。
fn is_plain_user(message: &Value) -> bool {
    message.get("role").and_then(Value::as_str) == Some("user") && !is_reminder(message)
}

/// 判断消息是否属于工具结果链，窗口裁剪时不能把它与所属调用拆开。
fn is_tool_result(message: &Value) -> bool {
    message.get("role").and_then(Value::as_str) == Some("tool") || is_reminder(message)
}

/// 丢弃尾部没有助手回复的半截用户轮，避免历史出现孤立提问。
pub fn trim_half_turn(messages: &mut Vec<Value>) {
    if messages.last().is_some_and(is_plain_user) {
        messages.pop();
    }
}

/// 计算最近消息窗口的起点；若起点落在工具结果链中间，向前扩展至完整链首。
pub fn window_start(messages: &[Value], limit: usize) -> usize {
    let limit = limit.max(1);
    if messages.len() <= limit {
        return 0;
    }
    let mut start = messages.len() - limit;
    while start > 0 && is_tool_result(&messages[start]) {
        start -= 1;
    }
    start
}

/// 组装本轮发给模型的消息序列：最近 10 条消息 + 动态快照 + 当前时间 + 当前输入。
///
/// `working` 含历史消息、当前用户输入与当前轮的工具链；`current_index` 为当前用户输入在
/// `working` 中的位置。动态快照与当前时间插在当前输入之前，保证以最新权限与时间作答。
pub fn wire_messages(working: &[Value], current_index: usize, snapshot: &str, time: &str) -> Vec<Value> {
    let start = window_start(working, RECENT_MESSAGES).min(current_index);
    let mut out = working[start..].to_vec();
    let insert_at = current_index.saturating_sub(start).min(out.len());
    if !snapshot.trim().is_empty() {
        out.insert(insert_at, json!({ "role": "user", "content": snapshot.trim() }));
    }
    if !time.trim().is_empty() {
        let pos = insert_at + usize::from(!snapshot.trim().is_empty());
        out.insert(pos, json!({ "role": "user", "content": time.trim() }));
    }
    out
}

/// 渲染只读动态上下文快照，含滚动摘要、当前账号与用户权限等信息。
pub fn render_dynamic_snapshot(summary: &str, variables: &Value) -> String {
    let mut vars = variables.clone();
    if let Some(obj) = vars.as_object_mut() {
        obj.insert("hasSummary".into(), json!(!summary.trim().is_empty()));
        obj.insert("summary".into(), json!(summary.trim()));
    }
    let body = template::render("volatile_context", &vars).trim().to_string();
    if body.is_empty() {
        String::new()
    } else {
        format!("{}\n{}\n{}", CONTEXT_HEADER, body, CONTEXT_FOOTER)
    }
}

/// 渲染用户侧只读动态上下文快照，与管理端共用同一套只读标记与插入位置约定。
pub fn render_portal_dynamic_snapshot(summary: &str, variables: &Value) -> String {
    let mut vars = variables.clone();
    if let Some(obj) = vars.as_object_mut() {
        obj.insert("hasSummary".into(), json!(!summary.trim().is_empty()));
        obj.insert("summary".into(), json!(summary.trim()));
    }
    let body = template::render("portal_volatile_context", &vars).trim().to_string();
    if body.is_empty() {
        String::new()
    } else {
        format!("{}\n{}\n{}", CONTEXT_HEADER, body, CONTEXT_FOOTER)
    }
}

/// 渲染当前时间块；`elapsed` 为距上一条消息的时间描述。
pub fn render_time(elapsed: &str) -> String {
    let now = Local::now();
    let iso = now.format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    let weekday_name = now.format("%A").to_string();
    let weekday = match weekday_name.as_str() {
        "Monday" => "星期一",
        "Tuesday" => "星期二",
        "Wednesday" => "星期三",
        "Thursday" => "星期四",
        "Friday" => "星期五",
        "Saturday" => "星期六",
        "Sunday" => "星期日",
        other => other,
    };
    template::render("runtime_time", &json!({
        "iso": iso,
        "zone": "本地时区",
        "weekday": weekday,
        "elapsed": elapsed,
    })).trim().to_string()
}

/// 计算稳定区指纹，用于校验同版本同档位下系统提示与工具定义逐字节一致。
pub fn stable_fingerprint(system: &str, tools: &[Value]) -> String {
    let payload = serde_json::to_string(&json!({ "system": system, "tools": tools }))
        .unwrap_or_default();
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in payload.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

/// 把英文范围常量转成业务化描述，供上下文快照使用。
pub fn data_scope_label(scope: ims_security::DataScope) -> &'static str {
    match scope {
        ims_security::DataScope::ALL => "全部数据",
        ims_security::DataScope::DEPT => "本部门数据",
        ims_security::DataScope::SELF => "仅本人数据",
    }
}

// ---- 滚动摘要的提取与规整 ----
/// 按用户消息游标滚动压缩已掉出最近窗口的历史，生成单行摘要并推进游标。
///
/// 摘要只提炼已发生的事实与核心信息点，不引入新结论，也不改变前端可见历史。
pub fn roll_summary(state: &mut ContextState, step: usize, limit: usize) {
    let user_count = state.user_message_count();
    let cutoff = user_count.saturating_sub(RECENT_MESSAGES);
    if cutoff <= state.covered || cutoff - state.covered < step.max(1) {
        return;
    }
    let mut slice = Vec::new();
    let mut index = 0usize;
    let mut include = false;
    for message in &state.messages {
        if is_plain_user(message) {
            include = index >= state.covered && index < cutoff;
            if include {
                slice.push(message.clone());
            }
            index += 1;
        } else if include {
            slice.push(message.clone());
        }
    }
    let (facts, past, core) = extract_summary(&slice);
    if facts.is_empty() && past.is_empty() {
        state.covered = cutoff;
        return;
    }
    let fresh = template::render("summary_shape", &json!({
        "facts": facts,
        "past": past,
        "core": core,
    }));
    let clean = sanitize(&fresh, limit);
    let combined = if state.summary.trim().is_empty() {
        clean
    } else {
        sanitize(&format!("{} {}", state.summary.trim(), clean), limit)
    };
    state.summary = combined;
    state.covered = cutoff;
}

/// 从已滚出窗口的消息中提取去重后的事实、过往与核心信息点。
fn extract_summary(messages: &[Value]) -> (String, String, String) {
    let mut user_facts = Vec::new();
    let mut assistant_facts = Vec::new();
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let clean = message_text(message).split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.is_empty() {
            continue;
        }
        match role {
            "user" if !is_reminder(message) => push_unique(&mut user_facts, clean, 120),
            "assistant" => push_unique(&mut assistant_facts, clean, 80),
            _ => {}
        }
    }
    let facts = user_facts.iter().take(4).cloned().collect::<Vec<_>>().join("；");
    let past = assistant_facts.iter().take(2).cloned().collect::<Vec<_>>().join("；");
    let core = user_facts.iter().take(6)
        .map(|item| item.chars().take(18).collect::<String>())
        .collect::<Vec<_>>()
        .join("、");
    (facts, past, core)
}

/// 追加去重文本并限制单条长度。
fn push_unique(list: &mut Vec<String>, text: String, max_chars: usize) {
    let item: String = text.chars().take(max_chars).collect();
    if !list.contains(&item) {
        list.push(item);
    }
}

/// 把摘要规整为单行并按字符预算截断，保留靠后的新事实。
fn sanitize(raw: &str, limit: usize) -> String {
    let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let limit = limit.max(1);
    let len = clean.chars().count();
    if len <= limit {
        clean
    } else {
        clean.chars().skip(len - limit).collect()
    }
}

/// 上下文窗口、动态快照与滚动摘要的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验最近消息窗口不拆断工具结果链。
    #[test]
    fn keeps_recent_messages_and_tool_chain() {
        let mut messages = Vec::new();
        for i in 0..12 {
            messages.push(json!({ "role": "user", "content": format!("问题{i}") }));
            messages.push(json!({ "role": "assistant", "content": format!("回答{i}") }));
        }
        let start = window_start(&messages, RECENT_MESSAGES);
        assert_eq!(messages.len() - start, RECENT_MESSAGES);
        assert!(messages[start]["content"].as_str().unwrap().contains("问题7"));

        let mut with_tool = messages;
        with_tool.push(json!({ "role": "assistant", "tool_calls": [] }));
        with_tool.push(json!({ "role": "tool", "tool_call_id": "c1", "content": "结果" }));
        let start = window_start(&with_tool, RECENT_MESSAGES);
        assert_ne!(with_tool[start]["role"], "tool");
    }

    /// 校验动态快照与时间块插入在当前输入之前。
    #[test]
    fn inserts_snapshot_and_time_before_current_input() {
        let working = vec![
            json!({ "role": "user", "content": "旧问题" }),
            json!({ "role": "assistant", "content": "旧回答" }),
            json!({ "role": "user", "content": "当前问题" }),
        ];
        let out = wire_messages(&working, 2, "快照", "时间");
        assert_eq!(out.len(), 5);
        assert_eq!(out[2]["content"], "快照");
        assert_eq!(out[3]["content"], "时间");
        assert_eq!(out[4]["content"], "当前问题");
    }

    /// 校验管理端动态快照携带摘要、账号与数据范围。
    #[test]
    fn snapshot_carries_summary_and_permissions() {
        let vars = json!({
            "userName": "小李",
            "modelNames": "工单、资产",
            "toolAccessLabel": "仅读取",
            "dataScopeLabel": "本部门数据",
            "attachmentNames": "无",
        });
        let out = render_dynamic_snapshot("当前仍成立：查询工单", &vars);
        assert!(out.starts_with(CONTEXT_HEADER));
        assert!(out.ends_with(CONTEXT_FOOTER));
        assert!(out.contains("当前仍成立：查询工单"));
        assert!(out.contains("小李"));
        assert!(out.contains("本部门数据"));
    }

    /// 校验用户侧动态快照携带入口、角色与数据范围。
    #[test]
    fn portal_snapshot_carries_portal_and_role() {
        let vars = json!({
            "userName": "买家小王",
            "portalName": "买家服务",
            "portalRoleLabel": "普通买家",
            "dataScopeLabel": "仅本人数据",
            "modelNames": "商品、订单",
            "attachmentNames": "无",
        });
        let out = render_portal_dynamic_snapshot("当前仍成立：查询订单", &vars);
        assert!(out.starts_with(CONTEXT_HEADER));
        assert!(out.ends_with(CONTEXT_FOOTER));
        assert!(out.contains("买家服务"));
        assert!(out.contains("普通买家"));
        assert!(out.contains("仅本人数据"));
        assert!(out.contains("当前仍成立：查询订单"));
    }

    /// 校验滚动摘要推进游标且不删减前端可见历史。
    #[test]
    fn rolls_summary_and_advances_cursor() {
        let mut state = ContextState::default();
        for i in 0..20 {
            state.messages.push(json!({ "role": "user", "content": format!("查询第{i}批工单") }));
            state.messages.push(json!({ "role": "assistant", "content": format!("已查询第{i}批") }));
        }
        roll_summary(&mut state, SUMMARY_STEP, SUMMARY_LIMIT);
        assert_eq!(state.covered, 10);
        assert!(state.summary.contains("当前仍成立："));
        assert!(state.summary.contains("核心信息点："));
        assert_eq!(state.messages.len(), 40);
    }

    /// 校验系统提示或工具定义变化会改变稳定区指纹。
    #[test]
    fn stable_fingerprint_changes_with_system_or_tools() {
        let a = stable_fingerprint("身份A", &[json!({"name":"ims_query"})]);
        let b = stable_fingerprint("身份A", &[json!({"name":"ims_query"})]);
        let c = stable_fingerprint("身份B", &[json!({"name":"ims_query"})]);
        let d = stable_fingerprint("身份A", &[json!({"name":"ims_create"})]);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
    }

    /// 校验归档恢复时丢弃尾部没有助手回复的半截提问。
    #[test]
    fn trims_trailing_half_turn() {
        let mut messages = vec![
            json!({ "role": "user", "content": "问题" }),
            json!({ "role": "assistant", "content": "回答" }),
            json!({ "role": "user", "content": "半截问题" }),
        ];
        trim_half_turn(&mut messages);
        assert_eq!(messages.len(), 2);
    }
}
