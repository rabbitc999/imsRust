//! 对话归档：按账号隔离保存历史消息与可恢复上下文。
//!
//! 归档只保留文本与工具结果，不保存密钥、连接或子进程；配置版本变化时整体清空，
//! 避免旧会话的上下文与新配置混用。

use ims_common::ApiError;
use ims_common::util::new_id;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// 对话列表条目。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// 对话主键。
    pub id: String,
    /// 对话标题。
    pub title: String,
    /// 最近更新时间。
    pub updated_at: String,
}

/// 单个对话的保存内容。
#[derive(Debug, Clone)]
pub struct StoredConversation {
    /// 列表条目。
    pub entry: Entry,
    /// 引擎上下文归档。
    pub archive: Option<Value>,
    /// 界面可见消息。
    pub messages: Vec<Value>,
    /// 用户是否手动重命名过。
    pub renamed: bool,
}

/// 按账号隔离的内存对话仓库。
#[derive(Clone, Default)]
pub struct ConversationStore {
    inner: Arc<parking_lot::Mutex<BTreeMap<String, BTreeMap<String, StoredConversation>>>>,
}

/// 按账号隔离的对话增删改查与标题生成实现。
impl ConversationStore {
    /// 构造空仓库。
    pub fn new() -> Self {
        Self::default()
    }

    /// 列出当前用户的对话，按更新时间倒序。
    pub fn list(&self, uid: &str) -> Vec<Entry> {
        let guard = self.inner.lock();
        let mut entries: Vec<Entry> = guard.get(uid).map(|m| m.values().map(|c| c.entry.clone()).collect()).unwrap_or_default();
        entries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        entries
    }

    /// 新建对话。
    pub fn create(&self, uid: &str) -> Entry {
        let entry = Entry { id: new_id(), title: "新对话".to_string(), updated_at: now_text() };
        let mut guard = self.inner.lock();
        guard.entry(uid.to_string()).or_default().insert(entry.id.clone(), StoredConversation {
            entry: entry.clone(),
            archive: None,
            messages: Vec::new(),
            renamed: false,
        });
        entry
    }

    /// 取对话归档，找不到时返回 404。
    pub fn archive(&self, uid: &str, id: &str) -> Result<Option<Value>, ApiError> {
        let guard = self.inner.lock();
        let conv = guard.get(uid).and_then(|m| m.get(id)).ok_or_else(|| ApiError::not_found("对话不存在"))?;
        Ok(conv.archive.clone())
    }

    /// 取界面可见消息，找不到时返回 404。
    pub fn messages(&self, uid: &str, id: &str) -> Result<Vec<Value>, ApiError> {
        let guard = self.inner.lock();
        let conv = guard.get(uid).and_then(|m| m.get(id)).ok_or_else(|| ApiError::not_found("对话不存在"))?;
        Ok(conv.messages.clone())
    }

    /// 保存一轮对话结果；首次保存时按用户首条消息生成标题。
    pub fn save(&self, uid: &str, id: &str, archive: Value, messages: Vec<Value>, first_message: &str) -> Result<(), ApiError> {
        let mut guard = self.inner.lock();
        let conv = guard.get_mut(uid).and_then(|m| m.get_mut(id)).ok_or_else(|| ApiError::not_found("对话不存在"))?;
        if !conv.renamed && conv.archive.is_none() {
            let title = first_message.split_whitespace().collect::<Vec<_>>().join(" ");
            let title = if title.is_empty() { "附件对话".to_string() } else {
                title.chars().take(32).collect()
            };
            conv.entry.title = title;
        }
        conv.archive = Some(archive);
        conv.messages = messages;
        conv.entry.updated_at = now_text();
        Ok(())
    }

    /// 重命名对话。
    pub fn rename(&self, uid: &str, id: &str, title: &str) -> Result<Entry, ApiError> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 120 {
            return Err(ApiError::bad_request("请输入 1 到 120 字的对话名称"));
        }
        let mut guard = self.inner.lock();
        let conv = guard.get_mut(uid).and_then(|m| m.get_mut(id)).ok_or_else(|| ApiError::not_found("对话不存在"))?;
        conv.entry.title = title.to_string();
        conv.entry.updated_at = now_text();
        conv.renamed = true;
        Ok(conv.entry.clone())
    }

    /// 删除对话。
    pub fn delete(&self, uid: &str, id: &str) -> Result<(), ApiError> {
        let mut guard = self.inner.lock();
        let removed = guard.get_mut(uid).and_then(|m| m.remove(id)).is_some();
        if !removed {
            return Err(ApiError::not_found("对话不存在"));
        }
        Ok(())
    }

    /// 清空全部账号的对话，供配置版本变更时作废旧上下文。
    pub fn clear(&self) {
        self.inner.lock().clear();
    }

    /// 校验对话标识格式与归属，避免任意路径式输入。
    pub fn require_entry(&self, uid: &str, id: &str) -> Result<(), ApiError> {
        if !is_uuid_text(id) {
            return Err(ApiError::not_found("对话不存在"));
        }
        let guard = self.inner.lock();
        if !guard.get(uid).is_some_and(|m| m.contains_key(id)) {
            return Err(ApiError::not_found("对话不存在"));
        }
        Ok(())
    }
}

/// 校验 UUID 文本格式。
pub fn is_uuid_text(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if i == 8 || i == 13 || i == 18 || i == 23 {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

// ---- 可见事件记录 ----
/// 把可见事件记入对话侧栏，仅保留文本与已生成附件。
pub fn record_visible_event(messages: &mut Vec<Value>, event: &Value) {
    match event.get("type").and_then(Value::as_str).unwrap_or("") {
        "assistant" => {
            if let Some(text) = event.get("text").and_then(Value::as_str) {
                messages.push(json!({ "role": "assistant", "text": text }));
            }
        }
        // ---- 思考文本回填到最近一次请求 ----
        "thinking" => {
            if let Some(text) = event.get("text").and_then(Value::as_str) {
                for i in (0..messages.len()).rev() {
                    if messages[i].get("role").and_then(Value::as_str) == Some("user") {
                        break;
                    }
                    if messages[i].get("thinkingRequested").and_then(Value::as_bool) == Some(true) {
                        messages[i] = json!({ "role": "assistant", "thinking": text });
                        return;
                    }
                }
                messages.push(json!({ "role": "assistant", "thinking": text }));
            }
        }
        // ---- 工具附件成功结果筛选与下载路径补全 ----
        "tool" => {
            let Some(audit) = event.get("audit") else { return };
            let name = audit.get("name").and_then(Value::as_str).unwrap_or("");
            if name != "ims_attach_record_file" && name != "ims_upload_text_file" {
                return;
            }
            let Some(result) = audit.get("result") else { return };
            if result.get("ok").and_then(Value::as_bool) != Some(true) {
                return;
            }
            let Some(file) = result.get("result").and_then(Value::as_object) else { return };
            if !file.contains_key("id") {
                return;
            }
            let mut file = Value::Object(file.clone());
            if name == "ims_attach_record_file" {
                if let (Some(model), Some(record_id), Some(id)) = (
                    file.get("model").and_then(Value::as_str),
                    file.get("recordId").and_then(Value::as_str),
                    file.get("id").and_then(Value::as_str),
                ) {
                    file["downloadPath"] = Value::String(format!(
                        "/models/{}/{}/attachments/{}/download", model, record_id, id
                    ));
                }
            }
            messages.push(json!({ "role": "assistant", "attachments": [file] }));
        }
        _ => {}
    }
}

/// 生成 UTC RFC3339 时间戳，供列表排序与更新时间使用。
fn now_text() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// 账号隔离与可见事件记录的单元测试。
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 校验对话按账号隔离、首次保存自动命名且重命名后不再覆盖。
    #[test]
    fn isolates_conversations_per_user() {
        let store = ConversationStore::new();
        let a = store.create("user-a");
        assert_eq!(store.list("user-a").len(), 1);
        assert!(store.list("user-b").is_empty());
        assert!(store.messages("user-b", &a.id).is_err());
        store.save("user-a", &a.id, json!({"version":1}), vec![json!({"role":"user","text":"查询工单"})], "查询工单").unwrap();
        assert_eq!(store.list("user-a")[0].title, "查询工单");
        store.rename("user-a", &a.id, "本周盘点").unwrap();
        assert_eq!(store.list("user-a")[0].title, "本周盘点");
        store.clear();
        assert!(store.list("user-a").is_empty());
    }

    /// 校验助手文本与附件生成事件按预期写入侧栏消息。
    #[test]
    fn records_visible_events() {
        let mut messages = Vec::new();
        record_visible_event(&mut messages, &json!({"type":"assistant","text":"已处理"}));
        record_visible_event(&mut messages, &json!({"type":"tool","audit":{"name":"ims_upload_text_file","arguments":"{}","result":{"ok":true,"result":{"id":"f1"}}}}));
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["attachments"][0]["id"], "f1");
    }
}
