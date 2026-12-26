//! 机器人通道、OpenAI 兼容入口、出站持久化补投与同库双跑比对。
//!
//! 所有对外入口与页面 AI 共用同一个业务身份与智能助手服务；出站消息先落库再投递，
//! 本层不认识具体 HTTP 路由，由外层装配调用。

// 生产构建禁止直接 panic 与解包，要求转为中文业务错误或兜底值；测试代码保留断言式写法。
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

/// 渠道入站排队与出站持久化补投。
pub mod channel;
/// 同库双跑灰度响应归一化与比对。
pub mod diff;
/// 出站消息队列模型与退避策略。
pub mod model;
/// OpenAI 兼容协议请求映射与响应包装。
pub mod openai;

use crate::channel::ChannelHub;
use crate::diff::{diff_values, is_safe_read_path, DiffStats};
use crate::model::BotOutbox;
use crate::openai::{
    completion_response, into_chat_request, ndjson_to_sse_lines, now_secs, openai_error_from_api_error,
    parse_openai_body, sse_data_line, SSE_DONE,
};
use async_trait::async_trait;
use ims_ai::AiEngine;
use ims_common::meta::Model;
use ims_common::ApiError;
use ims_core::{AppServices, ScheduledTask, Scheduler};
use ims_db::dialect_manager::{dialect_impl, Dialect};
use ims_db::query::SqlStatement;
use ims_db::sql;
use ims_security::LoginUser;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

pub use channel::verify_signature;
pub use diff::DiffReport;

/// 机器人与兼容协议网关。
pub struct BotGateway {
    /// 核心业务服务，用于重建用户身份与访问出站队列。
    services: Arc<AppServices>,
    /// 智能助手服务，与页面共享权限与工具门禁。
    ai: Arc<AiEngine>,
    /// 渠道入站与出站投递。
    channel: Arc<ChannelHub>,
    /// 灰度比对用的旧后端地址，未配置时不做双跑。
    legacy_url: Option<String>,
    /// 旧后端默认身份凭据，仅在配置了灰度地址时从环境变量读取。
    legacy_auth: Option<String>,
    /// 灰度转发客户端。
    http: reqwest::Client,
    /// 灰度比对累计统计。
    stats: parking_lot::Mutex<DiffStats>,
}

/// 网关初始化、兼容协议入口、出站补投调度与灰度比对的实现。
impl BotGateway {
    /// 初始化出站表、签名密钥与灰度客户端。
    pub async fn init(
        services: Arc<AppServices>,
        ai: Arc<AiEngine>,
        legacy_url: Option<String>,
    ) -> Result<Arc<Self>, ApiError> {
        // 出站表结构以编译期元数据为唯一来源，启动时只建表不删列。
        ims_db::schema::sync_schema(&services.db, &[BotOutbox::meta()]).await?;
        // 回复正文可能超过普通文本列默认长度；加宽到不限长度文本，重复执行幂等。
        let payload_field = BotOutbox::meta()
            .field("payload")
            .ok_or_else(|| ApiError::internal("出站消息配置有误"))?;
        let dialect = services.db.dialect();
        // SQLite 文本列无长度限制，无需执行加宽语句。
        if dialect != Dialect::Sqlite {
            let impl_ = dialect_impl(dialect);
            let sql = sql::render(
                dialect,
                "widen_text",
                &json!({
                    "table": impl_.quote(BotOutbox::meta().table),
                    "column": impl_.quote(payload_field.column),
                }),
            )?;
            let widen = SqlStatement { sql, params: Vec::new() };
            services.db.execute(&widen).await?;
        }

        let secret = std::env::var("IMS_BOT_SECRET")
            .ok()
            .map(String::into_bytes)
            .filter(|s| !s.is_empty());
        let channel = Arc::new(ChannelHub::new(services.clone(), ai.clone(), secret)?);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| ApiError::internal("灰度比对服务初始化失败"))?;
        let legacy_auth = std::env::var("IMS_LEGACY_AUTHORIZATION")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Ok(Arc::new(Self {
            services,
            ai,
            channel,
            legacy_url: legacy_url.filter(|s| !s.trim().is_empty()),
            legacy_auth,
            http,
            stats: parking_lot::Mutex::new(DiffStats::default()),
        }))
    }

    // ---- OpenAI 兼容入口 ----

    /// OpenAI 兼容入口的响应形态（非流式），与页面 AI 使用同一业务身份和服务入口。
    pub async fn completions(
        &self,
        user: &LoginUser,
        body: &Value,
    ) -> Result<Value, ApiError> {
        if !user.has("ai:use") {
            return Err(ApiError::forbidden("没有使用智能助手的权限"));
        }
        let parsed = parse_openai_body(body)?;
        let ip = parsed.ip.clone();
        let model = parsed.model.clone().unwrap_or_else(|| "default".to_string());
        let prompt = parsed.message.clone();
        let req = into_chat_request(parsed);
        let id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
        let created = now_secs();
        match self.ai.chat(user, req, &ip).await {
            Ok(reply) => Ok(completion_response(&id, created, &model, &reply.reply, &prompt)),
            Err(err) => {
                tracing::warn!(error = %err, "兼容入口对话失败");
                Ok(openai_error_from_api_error(&err, "CHAT_FAILED"))
            }
        }
    }

    /// OpenAI 兼容入口的流式响应，返回不带末尾换行的事件行，最后一项为 `data: [DONE]`。
    pub async fn completions_stream(
        &self,
        user: &LoginUser,
        body: &Value,
    ) -> Result<Vec<String>, ApiError> {
        if !user.has("ai:use") {
            return Err(ApiError::forbidden("没有使用智能助手的权限"));
        }
        let parsed = parse_openai_body(body)?;
        let ip = parsed.ip.clone();
        let model = parsed.model.clone().unwrap_or_else(|| "default".to_string());
        let prompt = parsed.message.clone();
        let req = into_chat_request(parsed);
        let id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
        let created = now_secs();
        let events = match self.ai.chat_stream(user, req, &ip).await {
            Ok(events) => events,
            Err(err) => {
                tracing::warn!(error = %err, "兼容入口流式对话失败");
                return Ok(vec![
                    sse_data_line(&openai_error_from_api_error(&err, "CHAT_FAILED"))?,
                    SSE_DONE.to_string(),
                ]);
            }
        };
        ndjson_to_sse_lines(&events, &id, created, &model, &prompt)
    }

    /// 模型列表（OpenAI 兼容），只返回当前用户有权使用的模型。
    pub async fn models(&self, user: &LoginUser) -> Value {
        let data = if user.has("ai:use") {
            match self.ai.status(user).await {
                Ok(status) => extract_model_items(&status),
                Err(_) => Vec::new(),
            }
        } else {
            Vec::new()
        };
        json!({ "object": "list", "data": data })
    }

    // ---- 渠道与出站队列 ----

    /// 机器人渠道入站：按会话排队串行处理，回复投递失败写入持久化队列。
    pub async fn inbound(&self, channel: &str, body: &Value) -> Result<Value, ApiError> {
        self.channel.inbound(channel, body).await
    }

    /// 重试持久化出站队列中的待投递消息，返回成功投递条数。
    pub async fn flush_outbox(&self) -> Result<usize, ApiError> {
        self.channel.flush_outbox().await
    }

    /// 启动后台出站补投与过期会话清理调度。
    pub fn spawn_scheduler(self: &Arc<Self>) {
        let mut scheduler = Scheduler::new(Duration::from_secs(15));
        scheduler.register(Arc::new(OutboxFlushTask { gateway: self.clone() }));
        scheduler.register(Arc::new(OutboxCleanupTask { gateway: self.clone() }));
        scheduler.spawn();
    }

    // ---- 同库双跑灰度 ----

    /// 同库双跑灰度：把同一个请求转发到旧后端并比对响应，记录统计；未启用时返回 `Ok(None)`。
    pub async fn shadow_compare(
        &self,
        method: &str,
        path: &str,
        request_body: &Value,
        response: &Value,
    ) -> Result<Option<DiffReport>, ApiError> {
        // ---- 只读路径与查询串安全检查 ----
        let Some(base) = self.legacy_url.as_deref() else {
            return Ok(None);
        };
        if !is_safe_read_path(method, path) {
            return Ok(None);
        }
        let query = request_body
            .get("query")
            .or_else(|| request_body.get("queryString"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains("..") && !s.contains("//"));
        let url = match query {
            Some(q) => format!(
                "{}{}{}{}",
                base.trim_end_matches('/'),
                path,
                if q.starts_with('?') { "" } else { "?" },
                q.trim_start_matches('?')
            ),
            None => format!("{}{}", base.trim_end_matches('/'), path),
        };
        // ---- 转发旧后端并生成差异报告 ----
        let auth = extract_authorization(request_body).or_else(|| self.legacy_auth.clone());
        let mut req = if method.eq_ignore_ascii_case("GET") {
            self.http.get(&url)
        } else {
            self.http.post(&url).json(&forward_body(request_body))
        };
        if let Some(auth) = auth {
            req = req.header(reqwest::header::AUTHORIZATION, auth);
        }
        let legacy_resp = match req.send().await {
            Ok(resp) => resp,
            Err(err) => {
                tracing::warn!(error = %err, path, "灰度比对旧后端暂不可达");
                return Ok(None);
            }
        };
        if !legacy_resp.status().is_success() {
            return Ok(None);
        }
        let legacy: Value = match legacy_resp.json().await {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };
        let differences = diff_values(response, &legacy);
        let report = DiffReport { same: differences.is_empty(), differences };
        // ---- 汇总灰度比对计数 ----
        {
            let mut stats = self.stats.lock();
            stats.total += 1;
            if report.same {
                stats.same += 1;
            } else {
                stats.diff += 1;
            }
        }
        Ok(Some(report))
    }

    /// 灰度比对统计摘要。
    pub fn diff_stats(&self) -> Value {
        let stats = self.stats.lock().clone();
        json!({ "total": stats.total, "same": stats.same, "diff": stats.diff })
    }

    /// 核心服务引用，供外层按需读取配置。
    pub fn services(&self) -> &Arc<AppServices> {
        &self.services
    }
}

// ---- 后台任务 ----

/// 出站补投周期任务。
struct OutboxFlushTask {
    gateway: Arc<BotGateway>,
}

/// ScheduledTask 的补投任务实现，供后台调度器周期调用。
#[async_trait]
impl ScheduledTask for OutboxFlushTask {
    /// 返回调度器展示的任务名称。
    fn name(&self) -> &'static str {
        "出站消息补投"
    }

    /// 触发一次出站补投，失败时把业务提示交给调度器记录。
    async fn run(&self) -> Result<(), String> {
        self.gateway
            .flush_outbox()
            .await
            .map(|_| ())
            .map_err(|err| err.message)
    }
}

/// 过期队列与已处理消息清理任务。
struct OutboxCleanupTask {
    gateway: Arc<BotGateway>,
}

/// ScheduledTask 的过期数据清理任务实现，供后台调度器周期调用。
#[async_trait]
impl ScheduledTask for OutboxCleanupTask {
    /// 返回调度器展示的任务名称。
    fn name(&self) -> &'static str {
        "过期会话与队列清理"
    }

    /// 清理过期出站记录与闲置会话队列。
    async fn run(&self) -> Result<(), String> {
        self.gateway.channel.cleanup().await
    }
}

// ---- 灰度辅助 ----

/// 从智能助手状态中提取可供外部客户端选择的模型条目。
pub fn extract_model_items(status: &Value) -> Vec<Value> {
    let list = status
        .get("models")
        .or_else(|| status.get("data"))
        .and_then(Value::as_array);
    let Some(items) = list else {
        return Vec::new();
    };
    let created = now_secs();
    items
        .iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .or_else(|| item.get("modelId"))
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            Some(json!({
                "id": id,
                "object": "model",
                "created": created,
                "owned_by": "ims"
            }))
        })
        .collect()
}

/// 从灰度请求体里提取透传的身份凭据。
fn extract_authorization(body: &Value) -> Option<String> {
    body.get("headers")
        .and_then(|h| h.as_object())
        .and_then(|map| {
            map.iter().find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .and_then(|(_, v)| v.as_str())
        })
        .or_else(|| body.get("authorization").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 构造转发给旧后端的请求体，剔除仅供灰度使用的凭据字段。
fn forward_body(body: &Value) -> Value {
    match body.as_object() {
        Some(map) => {
            let mut out = map.clone();
            out.remove("headers");
            out.remove("authorization");
            out.remove("Authorization");
            out.remove("query");
            out.remove("queryString");
            Value::Object(out)
        }
        None => json!({}),
    }
}

/// 模型提取、凭据剥离与错误脱敏的单元测试。
#[cfg(test)]
mod tests {
    use super::*;
    use ims_common::Status;

    /// 校验从状态响应中兼容多种模型标识字段。
    #[test]
    fn extracts_model_list_from_status() {
        let status = json!({
            "models": [
                {"id": "m1", "name": "默认模型"},
                {"modelId": "m2"},
                {"name": "仅名称"}
            ]
        });
        let items = extract_model_items(&status);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["id"], "m1");
        assert_eq!(items[1]["id"], "m2");
        assert_eq!(items[2]["id"], "仅名称");
        assert_eq!(items[0]["object"], "model");
        assert_eq!(items[0]["owned_by"], "ims");
    }

    /// 校验转发给旧后端的请求体不含鉴权凭据。
    #[test]
    fn strips_authorization_from_forwarded_body() {
        let body = json!({"headers": {"Authorization": "Bearer x"}, "keyword": "工单"});
        assert_eq!(extract_authorization(&body).as_deref(), Some("Bearer x"));
        assert_eq!(forward_body(&body), json!({"keyword": "工单"}));
    }

    /// 校验权限错误被映射为不含技术词的 OpenAI 错误体。
    #[test]
    fn reports_api_error_status_without_technical_words() {
        let err = ApiError::new(Status::Forbidden, "没有使用智能助手的权限");
        let body = openai_error_from_api_error(&err, "");
        assert_eq!(body["error"]["type"], "permission_error");
        assert_eq!(body["error"]["code"], "PERMISSION_DENIED");
        assert_eq!(body["error"]["message"], "没有使用智能助手的权限");
    }
}
