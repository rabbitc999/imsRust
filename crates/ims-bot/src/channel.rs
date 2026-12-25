//! 机器人渠道入站、会话串行队列与持久化出站补投。
//!
//! 入站消息先校验签名并按用户标识从库里重建权限快照，绝不使用调用方自报的等级或权限；
//! 同一会话串行处理，回复先入持久化队列再投递，失败按错误分类决定是否退避重试。

use crate::model::{
    classify_failure, retry_delay_with_jitter, BotOutbox, FailureKind, MAX_ATTEMPTS, OUTBOX_TTL_SECS,
    STATUS_FAILED, STATUS_PENDING, STATUS_SENT,
};
use crate::openai::{now_secs, parse_attachments};
use base64::Engine;
use hmac::{Hmac, Mac};
use ims_ai::AiEngine;
use ims_common::meta::{Model, OperatorType};
use ims_common::ApiError;
use ims_core::AppServices;
use ims_db::query::Query;
use ims_db::value::SqlValue;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex as AsyncMutex;

/// 入站签名使用的 HMAC-SHA256 类型别名。
type HmacSha256 = Hmac<Sha256>;

/// 会话队列条目，记录最近一次使用时间供过期清理。
struct ConversationQueue {
    lock: Arc<AsyncMutex<()>>,
    last_used: Instant,
}

/// 渠道入站与出站投递服务。
pub struct ChannelHub {
    /// 核心业务服务，auth 用于重建真实用户身份。
    pub services: Arc<AppServices>,
    /// 智能助手服务，与页面共用同一入口。
    pub ai: Arc<AiEngine>,
    /// 出站投递客户端。
    pub http: reqwest::Client,
    /// 入站签名密钥，未配置时跳过签名校验。
    pub secret: Option<Vec<u8>>,
    /// 会话串行锁表，键为 `(渠道, 会话)`。
    queues: parking_lot::Mutex<HashMap<(String, String), ConversationQueue>>,
    /// 出站补投串行锁，避免后台任务与手工补投重复投递。
    flush_lock: Arc<AsyncMutex<()>>,
}

/// 渠道入站排队、签名校验与出站持久化补投的实现。
impl ChannelHub {
    /// 构造渠道服务；签名密钥来自启动环境配置，不写入源码或日志。
    pub fn new(
        services: Arc<AppServices>,
        ai: Arc<AiEngine>,
        secret: Option<Vec<u8>>,
    ) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| ApiError::internal("消息投递服务初始化失败"))?;
        Ok(Self {
            services,
            ai,
            http,
            secret: secret.filter(|s| !s.is_empty()),
            queues: parking_lot::Mutex::new(HashMap::new()),
            flush_lock: Arc::new(AsyncMutex::new(())),
        })
    }

    /// 渠道入站：验签、重建身份、按会话排队调用智能助手，并把回复存入出站队列。
    pub async fn inbound(&self, channel: &str, body: &Value) -> Result<Value, ApiError> {
        // ---- 渠道白名单、验签与身份重建 ----
        let channel = channel.trim().to_ascii_lowercase();
        if channel != "webhook" && channel != "custom" {
            return Err(ApiError::bad_request("不支持的机器人渠道"));
        }
        self.verify_inbound(body)?;

        let uid = opt_str_helper(body, &["userId", "user_id", "uid"])
            .ok_or_else(|| ApiError::unauthorized("请提供有效的用户标识"))?;
        // 权限快照完全来自数据库，入站参数中的等级与权限一律忽略。
        let user = self.services.auth.load(&uid).await?;
        if !user.has("ai:use") {
            return Err(ApiError::forbidden("没有使用智能助手的权限"));
        }
        let conversation_id = opt_str_helper(body, &["conversationId", "conversation_id", "sessionId"])
            .unwrap_or_else(|| format!("{}:{}", channel, user.id));
        let queue = self.conversation_queue(&channel, &conversation_id);
        let _guard = queue.lock().await;
        self.mark_queue_used(&channel, &conversation_id);

        // ---- 组装请求并调用智能助手 ----
        let message = opt_str_helper(body, &["message", "content", "text", "query"])
            .unwrap_or_default();
        if message.is_empty() {
            return Err(ApiError::bad_request("请填写消息内容"));
        }
        let mut attachments = parse_attachments(body);
        attachments.extend(image_data_urls(body));
        let req = ims_ai::ChatRequest {
            message,
            model: opt_str_helper(body, &["model"]),
            run_id: opt_str_helper(body, &["runId", "run_id"]),
            attachments,
            allow_tools: opt_bool_helper(body, &["allowTools", "allow_tools"], true),
            tool_access: opt_str_helper(body, &["toolAccess", "tool_access"]),
            allow_file_writes: opt_bool_helper(body, &["allowFileWrites", "allow_file_writes"], false),
            deep_thinking: opt_bool_helper(body, &["deepThinking", "deep_thinking"], false),
            // 渠道会话由通道自身按「渠道 + 会话」串行维护，不复用页面对话归档标识。
            conversation_id: None,
        };
        let ip = opt_str_helper(body, &["clientIp", "ip"]).unwrap_or_else(|| "-".to_string());
        let reply = self.ai.chat(&user, req, &ip).await.map_err(|err| {
            ApiError::new(err.status, crate::openai::business_safe_message(&err.message))
        })?;
        // ---- 生成回调载荷并写入出站队列 ----
        let target = opt_str_helper(
            body,
            &["targetUrl", "target_url", "callbackUrl", "callback_url", "replyUrl", "reply_url", "target"],
        )
        .unwrap_or_default();
        let payload = json!({
            "channel": channel,
            "conversationId": conversation_id,
            "userId": user.id,
            "message": reply.reply,
            "reply": reply.reply,
            "requestId": opt_str_helper(body, &["requestId", "request_id"]),
            "createdAt": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
        });
        let (outbox_id, status) = self.enqueue_outbox(&channel, &target, &payload).await?;
        Ok(json!({
            "ok": true,
            "message": reply.reply,
            "reply": reply.reply,
            "outboxId": outbox_id,
            "status": status,
            "conversationId": conversation_id
        }))
    }

    /// 入队一条出站消息；配置了投递地址时立即尝试一次，失败按错误分类更新状态。
    pub async fn enqueue_outbox(
        &self,
        channel: &str,
        target: &str,
        payload: &Value,
    ) -> Result<(String, String), ApiError> {
        let now = chrono::Local::now().naive_local();
        let stamp = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let mut row = Map::new();
        row.insert("channel".to_string(), json!(channel));
        row.insert("target".to_string(), json!(target));
        row.insert("payload".to_string(), json!(payload.to_string()));
        row.insert("attempts".to_string(), json!(0));
        row.insert("next_retry_at".to_string(), json!(stamp));
        row.insert("status".to_string(), json!(STATUS_PENDING));
        row.insert("error".to_string(), json!(""));
        row.insert("created_at".to_string(), json!(stamp));
        let mut tx = self.services.db.begin().await?;
        let id = self.services.db.insert(&mut tx, BotOutbox::meta(), &row).await?;
        tx.commit().await.map_err(|_| ApiError::internal("消息入队失败，请稍后重试"))?;
        if target.is_empty() {
            self.update_outbox(
                &id,
                STATUS_FAILED,
                0,
                now,
                "未配置消息投递地址",
            )
            .await?;
            return Ok((id, STATUS_FAILED.to_string()));
        }
        let status = self.deliver_row(&id, target, &payload.to_string(), 0, now).await?;
        Ok((id, status))
    }

    /// 补投所有到期且待投递的消息，返回成功投递条数。
    pub async fn flush_outbox(&self) -> Result<usize, ApiError> {
        let _guard = self.flush_lock.lock().await;
        let now = chrono::Local::now().naive_local();
        let mut query = Query::of(BotOutbox::meta());
        query.where_eq("status", SqlValue::Str(STATUS_PENDING.to_string()));
        query.where_value("next_retry_at", OperatorType::Lte, SqlValue::DateTime(now));
        query.order_by("created_at", false);
        query.limit = Some(50);
        let rows = self.services.db.select_all(&query).await?;
        let mut delivered = 0;
        for row in rows {
            let id = text(&row, "id").unwrap_or_default();
            let target = text(&row, "target").unwrap_or_default();
            let payload = text(&row, "payload").unwrap_or_default();
            let attempts = int_val(&row, "attempts").unwrap_or(0);
            let created_at = text(&row, "created_at")
                .and_then(|s| chrono::NaiveDateTime::parse_from_str(&s, "%Y-%m-%d %H:%M:%S").ok())
                .unwrap_or(now);
            if now.signed_duration_since(created_at).num_seconds() >= OUTBOX_TTL_SECS
                || attempts >= MAX_ATTEMPTS
            {
                self.update_outbox(&id, STATUS_FAILED, attempts, now, "消息已超过补发时限")
                    .await?;
                continue;
            }
            match self.deliver_row(&id, &target, &payload, attempts, created_at).await {
                Ok(status) if status == STATUS_SENT => delivered += 1,
                _ => {}
            }
        }
        Ok(delivered)
    }

    /// 清理历史已处理消息与过期会话队列，供后台调度调用。
    pub async fn cleanup(&self) -> Result<(), String> {
        let cutoff = chrono::Local::now().naive_local() - chrono::Duration::seconds(OUTBOX_TTL_SECS);
        let mut query = Query::of(BotOutbox::meta());
        query.in_values(
            "status",
            vec![SqlValue::Str(STATUS_SENT.to_string()), SqlValue::Str(STATUS_FAILED.to_string())],
        );
        query.where_value("created_at", OperatorType::Lt, SqlValue::DateTime(cutoff));
        query.set_dialect(self.services.db.dialect());
        let stmt = query.build_delete();
        self.services
            .db
            .execute(&stmt)
            .await
            .map_err(|e| e.message.clone())?;
        let mut queues = self.queues.lock();
        queues.retain(|_, item| {
            item.last_used.elapsed() < Duration::from_secs(3600) || item.lock.try_lock().is_err()
        });
        Ok(())
    }

    /// 校验入站签名；未配置密钥时跳过，配置后使用等时比较防止时序侧信道。
    pub fn verify_inbound(&self, body: &Value) -> Result<(), ApiError> {
        let Some(secret) = self.secret.as_deref() else {
            return Ok(());
        };
        let Some(signature) = extract_signature(body) else {
            return Err(ApiError::unauthorized("消息校验未通过"));
        };
        let raw = body
            .get("rawBody")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| serde_json::to_string(body).unwrap_or_default());
        if verify_signature(secret, &raw, &signature) {
            Ok(())
        } else {
            Err(ApiError::unauthorized("消息校验未通过"))
        }
    }

    // ---- 内部投递与队列 ----

    /// 按「渠道 + 会话」获取串行锁，首次访问时创建条目。
    fn conversation_queue(&self, channel: &str, conversation_id: &str) -> Arc<AsyncMutex<()>> {
        let mut queues = self.queues.lock();
        queues
            .entry((channel.to_string(), conversation_id.to_string()))
            .or_insert_with(|| ConversationQueue {
                lock: Arc::new(AsyncMutex::new(())),
                last_used: Instant::now(),
            })
            .lock
            .clone()
    }

    /// 刷新会话队列的最近使用时间，供空闲清理判定。
    fn mark_queue_used(&self, channel: &str, conversation_id: &str) {
        if let Some(item) = self.queues.lock().get_mut(&(channel.to_string(), conversation_id.to_string())) {
            item.last_used = Instant::now();
        }
    }

    /// 执行一次 HTTP 投递并更新排队状态，期间不持有数据库事务。
    async fn deliver_row(
        &self,
        id: &str,
        target: &str,
        payload: &str,
        attempts: i32,
        created_at: chrono::NaiveDateTime,
    ) -> Result<String, ApiError> {
        // ---- 执行一次 HTTP 投递并分类失败原因 ----
        let parsed: Value = serde_json::from_str(payload).unwrap_or_else(|_| json!({ "message": payload }));
        let next_attempts = attempts + 1;
        let now = chrono::Local::now().naive_local();
        let outcome = if target.is_empty() {
            Err((None, "未配置消息投递地址".to_string(), FailureKind::Permanent))
        } else {
            match self.http.post(target).json(&parsed).send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if resp.status().is_success() {
                        Ok(())
                    } else {
                        let detail = resp.text().await.unwrap_or_default();
                        tracing::warn!(status, id, "消息投递失败");
                        let kind = classify_failure(Some(status), &detail);
                        let message = match kind {
                            FailureKind::Permanent => "消息被目标拒绝，不再重试",
                            FailureKind::Transient => "消息投递暂时失败，等待补发",
                        };
                        Err((Some(status), message.to_string(), kind))
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, id, "消息投递网络异常");
                    Err((None, "消息投递暂时失败，等待补发".to_string(), FailureKind::Transient))
                }
            }
        };
        // ---- 按错误类型决定终态或退避重试时间 ----
        match outcome {
            Ok(()) => {
                self.update_outbox(id, STATUS_SENT, next_attempts, now, "").await?;
                Ok(STATUS_SENT.to_string())
            }
            Err((_, message, kind)) => {
                let final_status = if kind == FailureKind::Permanent
                    || next_attempts >= MAX_ATTEMPTS
                    || now.signed_duration_since(created_at).num_seconds() >= OUTBOX_TTL_SECS
                {
                    STATUS_FAILED
                } else {
                    STATUS_PENDING
                };
                let next_retry_at = if final_status == STATUS_FAILED {
                    now
                } else {
                    let delay = retry_delay_with_jitter(next_attempts, now_secs() ^ id.len() as i64)
                        .unwrap_or(300);
                    now + chrono::Duration::seconds(delay)
                };
                self.update_outbox_with_retry(
                    id, final_status, next_attempts, next_retry_at, &message,
                )
                .await?;
                Ok(final_status.to_string())
            }
        }
    }

    /// 更新出站消息状态的便捷入口，复用带重试的短事务写入。
    async fn update_outbox(
        &self,
        id: &str,
        status: &str,
        attempts: i32,
        next_retry_at: chrono::NaiveDateTime,
        error: &str,
    ) -> Result<(), ApiError> {
        self.update_outbox_with_retry(id, status, attempts, next_retry_at, error).await
    }

    /// 在短事务里更新出站队列状态，绝不跨网络请求持有事务。
    async fn update_outbox_with_retry(
        &self,
        id: &str,
        status: &str,
        attempts: i32,
        next_retry_at: chrono::NaiveDateTime,
        error: &str,
    ) -> Result<(), ApiError> {
        let mut row = Map::new();
        row.insert("status".to_string(), json!(status));
        row.insert("attempts".to_string(), json!(attempts));
        row.insert(
            "next_retry_at".to_string(),
            json!(next_retry_at.format("%Y-%m-%d %H:%M:%S").to_string()),
        );
        row.insert("error".to_string(), json!(error));
        let mut tx = self.services.db.begin().await?;
        self.services.db.update(&mut tx, BotOutbox::meta(), id, &row).await?;
        tx.commit().await.map_err(|_| ApiError::internal("消息状态更新失败"))
    }
}

// ---- 签名与解析辅助 ----

/// 使用等时比较校验 HMAC-SHA256 签名，兼容十六进制与 Base64 编码，允许 `sha256=` 前缀。
pub fn verify_signature(secret: &[u8], raw_body: &str, signature: &str) -> bool {
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return false;
    };
    mac.update(raw_body.as_bytes());
    let digest = mac.finalize().into_bytes();
    let candidate = signature.trim().strip_prefix("sha256=").unwrap_or(signature.trim());
    let expected_hex = hex::encode(digest);
    let hex_match: bool = expected_hex.as_bytes().ct_eq(candidate.as_bytes()).into();
    if hex_match {
        return true;
    }
    match base64::engine::general_purpose::STANDARD.decode(candidate) {
        Ok(bytes) => bool::from(bytes.as_slice().ct_eq(digest.as_slice())),
        Err(_) => false,
    }
}

/// 从请求体或其 `headers` 对象里提取签名头。
fn extract_signature(body: &Value) -> Option<String> {
    for key in ["signature", "sign", "xSignature", "x-signature", "xBotSignature", "x-bot-signature"] {
        if let Some(value) = body.get(key).and_then(Value::as_str) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    let headers = body.get("headers")?.as_object()?;
    for (key, value) in headers {
        let lower = key.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "signature" | "x-signature" | "x-bot-signature" | "x-hub-signature-256"
        ) {
            if let Some(text) = value.as_str() {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

/// 提取消息中的本地图片数据，忽略远程地址。
fn image_data_urls(body: &Value) -> Vec<String> {
    let Some(items) = body.get("images").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .filter(|url| {
            let lower = url.to_ascii_lowercase();
            lower.starts_with("data:image/") && lower.contains(";base64,")
        })
        .map(str::to_string)
        .collect()
}

/// 按候选键顺序读取第一个非空字符串参数，兼容命名差异。
fn opt_str_helper(body: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = body.get(*key).and_then(Value::as_str) {
            let text = value.trim();
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

/// 按候选键顺序读取布尔参数，兼容字符串 true/1/yes 等写法。
fn opt_bool_helper(body: &Value, keys: &[&str], default: bool) -> bool {
    for key in keys {
        match body.get(*key) {
            Some(Value::Bool(b)) => return *b,
            Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => return true,
                "false" | "0" | "no" => return false,
                _ => {}
            },
            _ => {}
        }
    }
    default
}

/// 从数据库行读取字符串或数字文本。
fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// 从数据库行读取 32 位整数。
fn int_val(row: &Map<String, Value>, key: &str) -> Option<i32> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_i64().and_then(|v| i32::try_from(v).ok()),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

/// 签名校验与入站参数解析的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验十六进制、带 sha256= 前缀与 Base64 三种签名均可验过。
    #[test]
    fn verifies_hmac_signature_in_hex_and_base64() {
        let secret = b"test-secret";
        let raw = r#"{"userId":"u1","message":"你好"}"#;
        let mut mac = HmacSha256::new_from_slice(secret).unwrap();
        mac.update(raw.as_bytes());
        let digest = mac.finalize().into_bytes();
        let hex_sig = hex::encode(digest);
        let base64_sig = base64::engine::general_purpose::STANDARD.encode(digest);
        assert!(verify_signature(secret, raw, &hex_sig));
        assert!(verify_signature(secret, raw, &format!("sha256={}", hex_sig)));
        assert!(verify_signature(secret, raw, &base64_sig));
        assert!(!verify_signature(secret, raw, &hex::encode([0u8; 32])));
        assert!(!verify_signature(b"other", raw, &hex_sig));
        assert!(!verify_signature(secret, "{}", &hex_sig));
    }

    /// 校验签名头可从顶层字段或 headers 对象中提取。
    #[test]
    fn extracts_signature_from_body_or_headers() {
        let body = json!({"signature": "abc"});
        assert_eq!(extract_signature(&body).as_deref(), Some("abc"));
        let body = json!({"headers": {"X-Hub-Signature-256": "sha256=def"}});
        assert_eq!(extract_signature(&body).as_deref(), Some("sha256=def"));
        assert!(extract_signature(&json!({})).is_none());
    }

    /// 校验只接受内嵌 Base64 图片，忽略远程图片地址。
    #[test]
    fn parses_local_image_data_urls_only() {
        let body = json!({"images": ["data:image/png;base64,AAAA", "http://example.com/a.png"]});
        assert_eq!(image_data_urls(&body), vec!["data:image/png;base64,AAAA"]);
    }
}
