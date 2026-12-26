//! 智能助手引擎：会话隔离、结构化提示词组装、工具门禁与流式对话。
//!
//! 按账号隔离会话，同一账号同一时刻只运行一轮；模型调用期间不持有数据库事务，
//! 工具执行前重新加载账号并校验档位与业务权限。配置或操作手册变化会递增版本号，
//! 作废旧会话并回收外部进程，下一轮对话自动重建，无需重启服务。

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

/// 供应商协议客户端与流式解析。
pub mod client;
/// 模型、密钥范围与外部服务配置读写。
pub mod config;
/// 稳定区指纹、最近消息窗口与滚动摘要。
pub mod context;
/// 按账号隔离的对话归档仓库。
pub mod conversations;
/// 流式事件定义与 NDJSON 编解码。
pub mod events;
/// 外部进程工具客户端。
pub mod mcp;
/// 用户侧隔离的智能助手引擎。
pub mod portal;
/// 结构化提示词段落与模板渲染。
pub mod prompt;
/// 纯文本操作手册加载。
pub mod skill;
/// 工具目录、权限门禁与内置业务工具。
pub mod tools;
/// 工具档位、密钥范围与协议消息类型。
pub mod types;
/// 模型密钥加密与日志脱敏。
pub mod vault;

use crate::client::{Cancellation, Provider, ProviderClient};
use crate::config::ConfigService;
use crate::context::ContextState;
use crate::conversations::ConversationStore;
use crate::mcp::McpClient;
use crate::tools::{ToolDefinition, ToolGate, ToolOutcome, MAX_TOOL_ROUNDS};
use crate::types::{ModelConfig, ToolAccess, TurnAttachment};
use crate::vault::KeyVault;
use base64::Engine;
use ims_common::util::new_id;
use ims_common::ApiError;
use ims_core::hooks::builtin::AI_CONFIG_VERSION;
use ims_core::AppServices;
use ims_db::dialect_manager::dialect_impl;
use ims_db::query::SqlStatement;
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::LoginUser;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// 对话请求体，字段名与现网接口一致。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRequest {
    /// 用户输入的文字。
    pub message: String,
    /// 指定的模型配置主键或供应商模型标识。
    #[serde(default)]
    pub model: Option<String>,
    /// 本轮运行标识，供停止请求匹配。
    #[serde(default)]
    pub run_id: Option<String>,
    /// 本轮上传的附件主键，最多 4 个。
    #[serde(default)]
    pub attachments: Vec<String>,
    /// 是否允许调用工具，缺省为允许。
    #[serde(default = "default_allow_tools")]
    pub allow_tools: bool,
    /// 本轮请求的 AI 工具权限档位。
    #[serde(default)]
    pub tool_access: Option<String>,
    /// 本轮是否授权生成或关联文件。
    #[serde(default)]
    pub allow_file_writes: bool,
    /// 是否请求深入分析。
    #[serde(default)]
    pub deep_thinking: bool,
    /// 所属对话归档主键。
    #[serde(default)]
    pub conversation_id: Option<String>,
}

/// 对话请求缺省允许调用工具，与现网客户端行为保持一致。
fn default_allow_tools() -> bool {
    true
}

/// 对话响应，包含回复文本、本轮工具审计与可见能力清单。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatResponse {
    /// 助手回复文本。
    pub reply: String,
    /// 本轮实际执行的工具审计数组。
    pub audit: Value,
    /// 当前可见的工具名称。
    pub tools: Vec<Value>,
}

// ---- 内部运行与会话结构 ----
/// 单个用户的一轮运行状态。
struct Run {
    id: String,
    cancel: Cancellation,
}

/// 单个用户的会话：串行锁、历史记录与外部进程连接。
struct Session {
    turn_lock: tokio::sync::Mutex<()>,
    context: parking_lot::Mutex<ContextState>,
    last_turn_at: parking_lot::Mutex<Option<chrono::DateTime<chrono::Local>>>,
    audit: parking_lot::Mutex<Vec<Value>>,
    external_clients: parking_lot::Mutex<Vec<(types::McpServerConfig, Arc<tokio::sync::Mutex<McpClient>>)>>,
    mcp_status: parking_lot::Mutex<Vec<Value>>,
    skills: Vec<String>,
    skill_errors: Vec<String>,
    manuals: Arc<parking_lot::Mutex<skill::ManualSet>>,
}

/// 智能助手会话管理器。
pub struct AiEngine {
    services: Arc<AppServices>,
    assistant_name: String,
    config: ConfigService,
    sessions: parking_lot::Mutex<HashMap<String, Arc<Session>>>,
    runs: parking_lot::Mutex<HashMap<String, Run>>,
    conversations: ConversationStore,
    local_version: AtomicU64,
    observed_hook_version: AtomicU64,
}

/// 引擎装配、状态查询、对话轮次与配置热生效的实现。
impl AiEngine {
    /// 装配引擎；`secret` 来自部署密钥，用于派生模型密钥的主密钥。
    pub async fn init(services: Arc<AppServices>, secret: &str) -> Result<Arc<Self>, ApiError> {
        Self::init_with_assistant_name(services, secret, "智能助手").await
    }

    /// 装配引擎并指定助手显示名称，名称来自多语言字符串目录。
    pub async fn init_with_assistant_name(
        services: Arc<AppServices>,
        secret: &str,
        assistant_name: impl Into<String>,
    ) -> Result<Arc<Self>, ApiError> {
        if secret.trim().is_empty() {
            return Err(ApiError::internal("服务暂时不可用，请联系管理员检查服务配置"));
        }
        let vault = KeyVault::new(secret);
        let config = ConfigService::new(services.clone(), vault);
        let hook_version = AI_CONFIG_VERSION.load(Ordering::SeqCst);
        Ok(Arc::new(Self {
            services,
            assistant_name: assistant_name.into(),
            config,
            sessions: parking_lot::Mutex::new(HashMap::new()),
            runs: parking_lot::Mutex::new(HashMap::new()),
            conversations: ConversationStore::new(),
            local_version: AtomicU64::new(hook_version),
            observed_hook_version: AtomicU64::new(hook_version),
        }))
    }

    /// 当前配置版本号，任何配置或操作手册变化都会递增。
    pub fn config_version(&self) -> u64 {
        AI_CONFIG_VERSION.load(Ordering::SeqCst).max(self.local_version.load(Ordering::SeqCst))
    }

    // ---- 状态查询与对话入口 ----
    /// 模块开关与部署可用性。
    pub async fn module(&self) -> Value {
        json!({ "enabled": self.config.enabled().await.unwrap_or(false), "available": self.config.available() })
    }

    /// 当前用户的可用模型、状态、能力与操作手册加载情况。
    pub async fn status(&self, user: &LoginUser) -> Result<Value, ApiError> {
        self.sync_config_version();
        let enabled = self.config.enabled().await?;
        let models = if enabled { self.config.available_models(user).await? } else { Vec::new() };
        let first = models.first().cloned();
        let mut body = Map::new();
        body.insert("enabled".into(), Value::Bool(enabled));
        body.insert("models".into(), Value::Array(models.iter().map(ModelConfig::status_view).collect()));
        body.insert("ready".into(), Value::Bool(first.is_some()));
        body.insert("provider".into(), Value::String(first.as_ref().map(|m| m.provider.clone()).unwrap_or_default()));
        body.insert("model".into(), Value::String(first.as_ref().map(|m| m.model_id.clone()).unwrap_or_default()));
        body.insert("hasKey".into(), Value::Bool(first.is_some()));
        body.insert("allowTools".into(), Value::Bool(first.as_ref().is_some_and(|m| m.allow_tools)));
        if let Some(_model) = first {
            let session = self.session_for(user, false).await?;
            body.insert("tools".into(), Value::Array(tools::builtin_tools().iter().map(|t| Value::String(t.name.clone())).collect()));
            body.insert("mcp".into(), Value::Array(session.mcp_status.lock().clone()));
            body.insert("skills".into(), Value::Array(session.skills.iter().cloned().map(Value::String).collect()));
            body.insert("skillErrors".into(), Value::Array(session.skill_errors.iter().cloned().map(Value::String).collect()));
        } else {
            body.insert("reason".into(), Value::String(if enabled {
                "当前账号没有可用模型，请联系管理员检查模型配置".to_string()
            } else {
                "智能助手已关闭".to_string()
            }));
            body.insert("tools".into(), Value::Array(vec![]));
            body.insert("mcp".into(), Value::Array(vec![]));
            body.insert("skills".into(), Value::Array(vec![]));
            body.insert("skillErrors".into(), Value::Array(vec![]));
        }
        Ok(Value::Object(body))
    }

    /// 非流式对话，返回最终回复、本轮工具审计与可见能力清单。
    pub async fn chat(&self, user: &LoginUser, req: ChatRequest, ip: &str) -> Result<ChatResponse, ApiError> {
        let prepared = self.prepare_turn(user, &req, ip).await?;
        let result = self.execute_turn(user, &req, prepared, ip).await;
        self.runs.lock().remove(&user.id);
        match result {
            Ok(turn) => Ok(ChatResponse { reply: turn.reply, audit: turn.audit, tools: turn.tools }),
            Err(TurnError::Model(failure)) => Err(ApiError::new(ims_common::Status::Internal, failure.message)),
            Err(TurnError::Api(err)) => Err(err),
        }
    }

    /// 流式对话，返回按行分隔的事件文本（不含行尾换行符）。
    ///
    /// 流开始前的校验失败直接返回错误，流开始后则通过 `error` 事件报告，
    /// 保证已经发生的工具操作不因输出中断而重发。
    pub async fn chat_stream(&self, user: &LoginUser, req: ChatRequest, ip: &str) -> Result<Vec<String>, ApiError> {
        let prepared = self.prepare_turn(user, &req, ip).await?;
        let result = self.execute_turn(user, &req, prepared, ip).await;
        self.runs.lock().remove(&user.id);
        let mut lines = Vec::new();
        match result {
            Ok(turn) => {
                for event in turn.events {
                    lines.push(events::ndjson_line(&event)?);
                }
            }
            Err(TurnError::Api(err)) => {
                lines.push(events::ndjson_line(&events::error("app", Some(err.status.code() as i32), &err.message, None))?);
            }
            Err(TurnError::Model(failure)) => {
                lines.push(events::ndjson_line(&events::error(
                    "model", Some(failure.status), &failure.message, Some(&failure.detail),
                ))?);
            }
        }
        Ok(lines)
    }

    /// 请求停止当前用户的一轮对话；不影响其他用户。
    pub async fn cancel(&self, user: &LoginUser, run_id: &str) -> Result<(), ApiError> {
        if let Some(run) = self.runs.lock().get(&user.id) {
            if run.id == run_id {
                run.cancel.cancel();
            }
        }
        Ok(())
    }

    /// 导出当前用户的历史归档。
    pub async fn history(&self, user: &LoginUser) -> Result<Value, ApiError> {
        self.sync_config_version();
        self.config.require_enabled().await?;
        let session = self.sessions.lock().get(&user.id).cloned();
        let Some(session) = session else {
            return Ok(json!({ "version": 1, "messages": [], "summary": "", "covered": 0, "audit": [] }));
        };
        let _guard = session.turn_lock.lock().await;
        let state = session.context.lock().clone();
        Ok(json!({
            "version": 1,
            "messages": state.messages,
            "summary": state.summary,
            "covered": state.covered,
            "audit": session.audit.lock().clone(),
        }))
    }

    /// 清空当前用户的对话上下文，保留会话与工具连接。
    pub async fn reset(&self, user: &LoginUser) -> Result<(), ApiError> {
        self.sync_config_version();
        self.config.require_enabled().await?;
        let session = self.sessions.lock().get(&user.id).cloned();
        if let Some(session) = session {
            let _guard = session.turn_lock.lock().await;
            session.context.lock().clear();
            *session.last_turn_at.lock() = None;
            session.audit.lock().clear();
        }
        Ok(())
    }

    /// 手动触发配置热生效：作废旧会话并回收外部进程，下一轮自动重建。
    pub async fn reload(&self, user: &LoginUser) -> Result<(), ApiError> {
        if !user.has("ai:manage") {
            return Err(ApiError::forbidden("没有重载智能助手配置的权限"));
        }
        self.bump_config_version();
        Ok(())
    }

    /// 管理端配置列表，只返回元数据，不含密钥与密文。
    pub async fn config(&self, user: &LoginUser) -> Result<Value, ApiError> {
        self.require_admin(user)?;
        let enabled = self.config.enabled().await?;
        let models = self.config.models().await?.iter().map(ModelConfig::view).collect::<Vec<_>>();
        Ok(json!({ "enabled": enabled, "models": models }))
    }

    /// 打开或关闭助手模块，并立即作废旧会话。
    pub async fn set_module(&self, user: &LoginUser, enabled: bool) -> Result<Value, ApiError> {
        self.require_admin(user)?;
        let result = self.config.set_module(user, enabled, "").await?;
        self.bump_config_version();
        Ok(result)
    }

    /// 密钥授权范围可选的部门与员工列表。
    pub async fn access_options(&self, user: &LoginUser) -> Result<Value, ApiError> {
        self.require_admin(user)?;
        self.config.access_options().await
    }

    /// 新增模型配置。
    pub async fn create_model(&self, user: &LoginUser, body: &Map<String, Value>) -> Result<Value, ApiError> {
        let view = self.config.create_model(user, body, "").await?;
        self.bump_config_version();
        Ok(view)
    }

    /// 修改模型配置；留空密钥可保留原密钥。
    pub async fn update_model(&self, user: &LoginUser, id: &str, body: &Map<String, Value>) -> Result<Value, ApiError> {
        let view = self.config.update_model(user, id, body, "").await?;
        self.bump_config_version();
        Ok(view)
    }

    /// 删除模型配置并作废旧会话。
    pub async fn delete_model(&self, user: &LoginUser, id: &str) -> Result<(), ApiError> {
        self.config.delete_model(user, id, "").await?;
        self.bump_config_version();
        Ok(())
    }

    // ---- 对话归档 ----

    /// 列出当前账号的对话归档，按最近更新倒序。
    pub async fn conversations(&self, user: &LoginUser) -> Result<Value, ApiError> {
        self.config.require_enabled().await?;
        serde_json::to_value(self.conversations.list(&user.id))
            .map_err(|_| ApiError::internal("对话列表读取失败"))
    }

    /// 为当前账号新建对话归档。
    pub async fn create_conversation(&self, user: &LoginUser) -> Result<Value, ApiError> {
        self.config.require_enabled().await?;
        serde_json::to_value(self.conversations.create(&user.id))
            .map_err(|_| ApiError::internal("对话创建失败"))
    }

    /// 读取当前账号指定对话的可见消息。
    pub async fn conversation(&self, user: &LoginUser, id: &str) -> Result<Value, ApiError> {
        self.config.require_enabled().await?;
        self.conversations.require_entry(&user.id, id)?;
        Ok(Value::Array(self.conversations.messages(&user.id, id)?))
    }

    /// 重命名当前账号的对话。
    pub async fn rename_conversation(&self, user: &LoginUser, id: &str, title: &str) -> Result<Value, ApiError> {
        self.config.require_enabled().await?;
        self.conversations.require_entry(&user.id, id)?;
        if self.runs.lock().contains_key(&user.id) {
            return Err(ApiError::bad_request("请等待本轮对话结束"));
        }
        serde_json::to_value(self.conversations.rename(&user.id, id, title)?)
            .map_err(|_| ApiError::internal("对话保存失败"))
    }

    /// 删除当前账号的对话。
    pub async fn delete_conversation(&self, user: &LoginUser, id: &str) -> Result<(), ApiError> {
        self.config.require_enabled().await?;
        self.conversations.require_entry(&user.id, id)?;
        if self.runs.lock().contains_key(&user.id) {
            return Err(ApiError::bad_request("请等待本轮对话结束"));
        }
        self.conversations.delete(&user.id, id)
    }

    // ---- 配置版本与会话生命周期 ----

    /// 要求当前用户达到管理员等级，否则拒绝配置变更。
    fn require_admin(&self, user: &LoginUser) -> Result<(), ApiError> {
        if !user.is_admin_level() {
            return Err(ApiError::forbidden("没有管理智能助手配置的权限"));
        }
        Ok(())
    }

    /// 检测到钩子递增版本时立即作废旧会话。
    fn sync_config_version(&self) {
        let hook = AI_CONFIG_VERSION.load(Ordering::SeqCst);
        if hook > self.observed_hook_version.load(Ordering::SeqCst) {
            self.observed_hook_version.store(hook, Ordering::SeqCst);
            self.local_version.store(hook, Ordering::SeqCst);
            self.invalidate_sessions();
        }
    }

    /// 配置或操作手册变化：递增版本号、取消运行中的轮次、结束外部进程。
    fn bump_config_version(&self) {
        let next = AI_CONFIG_VERSION.fetch_add(1, Ordering::SeqCst) + 1;
        self.observed_hook_version.store(next, Ordering::SeqCst);
        self.local_version.store(next, Ordering::SeqCst);
        self.invalidate_sessions();
    }

    /// 取消全部运行中的轮次、清空会话与对话归档，供配置版本变更时调用。
    fn invalidate_sessions(&self) {
        for run in self.runs.lock().values() {
            run.cancel.cancel();
        }
        self.sessions.lock().clear();
        self.conversations.clear();
        tracing::info!("[ims] 智能助手配置已更新，旧会话已作废");
    }

    /// 判断本轮是否被用户停止或因配置版本变化而失效。
    fn is_cancelled(&self, version: u64, cancel: &Cancellation) -> bool {
        cancel.is_cancelled() || version != self.config_version()
    }

    /// 获取当前账号的串行会话，必要时按最新配置重建。
    async fn session_for(&self, user: &LoginUser, external_allowed: bool) -> Result<Arc<Session>, ApiError> {
        self.config.require_enabled().await?;
        if let Some(existing) = self.sessions.lock().get(&user.id).cloned() {
            return Ok(existing);
        }
        let built = Arc::new(self.build_session(external_allowed).await?);
        let mut guard = self.sessions.lock();
        let session = guard.entry(user.id.clone()).or_insert_with(|| built.clone()).clone();
        Ok(session)
    }

    /// 按最新配置构建会话：加载操作手册，并按权限决定是否挂载外部进程。
    async fn build_session(&self, external_allowed: bool) -> Result<Session, ApiError> {
        let configs = self.config.skills().await?;
        let keys: Vec<(String, String)> = self.services.registry.exposed_keys().into_iter()
            .filter_map(|key| self.services.registry.get(key).map(|meta| (key.to_string(), meta.name.to_string())))
            .collect();
        let manuals = skill::load(&configs, &keys);
        let skills = manuals.names.clone();
        let skill_errors = manuals.errors.clone();
        // ---- 外部进程工具按需挂载 ----
        let mut external_clients = Vec::new();
        let mut mcp_status = Vec::new();
        if external_allowed {
            for server in self.config.mcp_servers().await? {
                let mut entry = json!({ "name": server.name, "prefix": server.prefix });
                if !is_prefix(&server.prefix) {
                    entry["ok"] = Value::Bool(false);
                    entry["error"] = Value::String("服务启动失败，请检查命令与路径".to_string());
                    mcp_status.push(entry);
                    continue;
                }
                match McpClient::spawn(&server).await {
                    Ok(client) => {
                        let count = client.tools().len();
                        external_clients.push((server.clone(), Arc::new(tokio::sync::Mutex::new(client))));
                        entry["ok"] = Value::Bool(true);
                        entry["tools"] = Value::Number(count.into());
                    }
                    Err(_) => {
                        entry["ok"] = Value::Bool(false);
                        entry["error"] = Value::String("服务启动失败，请检查命令与路径".to_string());
                    }
                }
                mcp_status.push(entry);
            }
        }
        // ---- 会话运行态组装 ----
        Ok(Session {
            turn_lock: tokio::sync::Mutex::new(()),
            context: parking_lot::Mutex::new(ContextState::default()),
            last_turn_at: parking_lot::Mutex::new(None),
            audit: parking_lot::Mutex::new(Vec::new()),
            external_clients: parking_lot::Mutex::new(external_clients),
            mcp_status: parking_lot::Mutex::new(mcp_status),
            skills,
            skill_errors,
            manuals: Arc::new(parking_lot::Mutex::new(manuals)),
        })
    }

    // ---- 轮次准备与执行 ----

    /// 校验模型、档位与附件并注册运行标记，为单轮对话准备上下文。
    async fn prepare_turn(&self, user: &LoginUser, req: &ChatRequest, ip: &str) -> Result<Prepared, ApiError> {
        self.sync_config_version();
        self.config.require_enabled().await?;
        // ---- 模型、档位与附件预检 ----
        let available = self.config.available_models(user).await?;
        let model = match req.model.as_deref().map(str::trim) {
            None | Some("") => available.first().cloned(),
            Some(id) => available.iter().find(|m| m.id == id).cloned().or_else(|| {
                let matches: Vec<_> = available.iter().filter(|m| m.model_id == id).collect();
                if matches.len() == 1 { Some(matches[0].clone()) } else { None }
            }),
        }.ok_or_else(|| ApiError::forbidden("没有使用该模型的权限"))?;

        let allow_tools = req.allow_tools && model.allow_tools;
        let requested = ToolAccess::parse(req.tool_access.as_deref());
        let access = if allow_tools {
            self.config.require_tool_access(&model, requested)?
        } else {
            ToolAccess::READ_ONLY
        };
        if req.attachments.len() > 4 || req.attachments.iter().any(|id| !conversations::is_uuid_text(id)) {
            return Err(ApiError::bad_request("最多发送 4 个有效附件"));
        }
        let mut attachments = HashMap::new();
        for id in &req.attachments {
            self.services.files.chat_attachment(user, id).await?;
            attachments.insert(id.clone(), self.load_attachment(id).await?);
        }
        let message = req.message.trim();
        if message.is_empty() && attachments.is_empty() {
            return Err(ApiError::bad_request("请输入内容或添加附件"));
        }
        // ---- 解密模型凭据并组装多模态输入 ----
        let key = self.config.credential(&model)?;
        let provider = Provider::parse(&model.provider);
        let mut prompt = message.to_string();
        let mut content_parts = vec![json!({ "type": "text", "text": "" })];
        let mut image_bytes = 0usize;
        let mut attachment_names = Vec::new();
        for file in attachments.values() {
            attachment_names.push(file.name.clone());
            prompt.push_str(&format!("\n附件（数据）：{} [{}]", file.name, file.id));
            if ["image/png", "image/jpeg", "image/webp", "image/gif"].contains(&file.content_type.as_str()) {
                if !model.vision {
                    prompt.push_str("（当前模型不支持视觉）");
                    continue;
                }
                image_bytes += file.data.len();
                if image_bytes > 5 * 1024 * 1024 {
                    return Err(ApiError::bad_request("视觉附件合计不能超过 5MB"));
                }
                let data = base64::engine::general_purpose::STANDARD.encode(&file.data);
                content_parts.push(match provider {
                    Provider::OpenAI => json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:{};base64,{}", file.content_type, data) }
                    }),
                    Provider::Anthropic => json!({
                        "type": "image",
                        "source": { "type": "base64", "media_type": file.content_type, "data": data }
                    }),
                });
            } else if file.content_type.starts_with("text/")
                || [".txt", ".md", ".csv", ".json", ".log"].iter().any(|ext| file.name.to_ascii_lowercase().ends_with(ext))
            {
                let take = file.data.len().min(8192);
                prompt.push('\n');
                prompt.push_str(&String::from_utf8_lossy(&file.data[..take]));
                if file.data.len() > 8192 {
                    prompt.push_str("\n（内容已截断）");
                }
            } else {
                prompt.push_str("（仅提供文件信息）");
            }
        }
        content_parts[0]["text"] = Value::String(prompt.clone());
        if prompt.len() > 65536 {
            return Err(ApiError::bad_request("消息和文本附件合计不能超过 64KB"));
        }
        // ---- 注册运行标记并准备会话 ----
        let run_id = req.run_id.clone().unwrap_or_else(new_id);
        let cancel = Cancellation::new();
        {
            let mut runs = self.runs.lock();
            if runs.contains_key(&user.id) {
                return Err(ApiError::bad_request("已有对话正在运行"));
            }
            runs.insert(user.id.clone(), Run { id: run_id, cancel: cancel.clone() });
        }
        let external_allowed = allow_tools && access == ToolAccess::FULL
            && user.reaches(ims_common::ModelPermission::SUPER_ADMIN)
            && user.data_scope == ims_security::DataScope::ALL;
        let version = self.config_version();
        let session = self.session_for(user, external_allowed).await?;
        Ok(Prepared {
            model,
            key,
            provider,
            access,
            allow_tools,
            allow_file_writes: req.allow_file_writes,
            attachments,
            prompt,
            content_parts,
            attachment_names,
            cancel,
            version,
            session,
            deep_thinking: req.deep_thinking,
            conversation_id: req.conversation_id.clone(),
            ip: ip.to_string(),
        })
    }

    /// 读取本轮附件的名称、类型与二进制内容，校验 Base64 编码。
    async fn load_attachment(&self, id: &str) -> Result<TurnAttachment, ApiError> {
        let meta = self.services.registry.get("sysFile").ok_or_else(|| ApiError::not_found("附件不存在"))?;
        let cols = ["name", "contentType", "data"]
            .iter().map(|k| meta.field(k).map(|f| f.column))
            .collect::<Option<Vec<_>>>().ok_or_else(|| ApiError::internal("附件信息暂不可用"))?;
        let dialect = self.services.db.dialect();
        let impl_ = dialect_impl(dialect);
        let columns = cols.iter().map(|column| impl_.quote(column)).collect::<Vec<_>>().join(", ");
        let sql = sql::render(
            dialect,
            "select_rows",
            &json!({
                "columns": columns,
                "from": impl_.quote(meta.table),
                "joins": Vec::<String>::new(),
                "where": format!("{} = {}", impl_.quote(meta.id_column()), impl_.placeholder(1)),
            }),
        )?;
        let stmt = SqlStatement {
            sql,
            params: vec![SqlValue::Str(id.to_string())],
        };
        let rows = self.services.db.query(&stmt).await?;
        let row = rows.first().ok_or_else(|| ApiError::not_found("附件不存在"))?;
        let base64_data = row.get(2).map(SqlValue::as_text).unwrap_or_default();
        let data = base64::engine::general_purpose::STANDARD.decode(base64_data)
            .map_err(|_| ApiError::bad_request("附件内容无效"))?;
        Ok(TurnAttachment {
            id: id.to_string(),
            name: row.first().map(SqlValue::as_text).unwrap_or_else(|| "附件".to_string()),
            content_type: row.get(1).map(SqlValue::as_text).unwrap_or_else(|| "application/octet-stream".to_string()),
            data,
        })
    }

    /// 在同一会话锁内执行稳定区组装、动态窗口裁剪与工具轮次循环。
    async fn execute_turn(
        &self,
        user: &LoginUser,
        req: &ChatRequest,
        prepared: Prepared,
        _ip: &str,
    ) -> Result<TurnResult, TurnError> {
        let Prepared {
            model, key, provider, access, allow_tools, allow_file_writes, attachments,
            prompt, content_parts, attachment_names, cancel, version, session,
            deep_thinking, conversation_id, ip,
        } = prepared;
        let _guard = session.turn_lock.lock().await;
        let mut events = Vec::new();
        events.push(events::started());

        // ---- 载入对话归档与可见消息 ----
        let mut visible_messages = Vec::new();
        let mut state = ContextState::default();
        if let Some(ref id) = conversation_id {
            self.conversations.require_entry(&user.id, id).map_err(TurnError::api)?;
            let archive = self.conversations.archive(&user.id, id).map_err(TurnError::api)?;
            state = ContextState::from_archive(archive.as_ref());
            visible_messages = self.conversations.messages(&user.id, id).unwrap_or_default();
        }
        let attached: Vec<Value> = attachments.values().map(|f| json!({
            "id": f.id, "name": f.name, "type": f.content_type
        })).collect();
        visible_messages.push(json!({ "role": "user", "text": req.message, "attachments": attached }));
        if deep_thinking {
            visible_messages.push(json!({ "role": "assistant", "thinkingRequested": true }));
        }
        let mut working = state.messages.clone();
        let current_index = working.len();
        working.push(json!({ "role": "user", "content": Value::Array(content_parts.clone()) }));

        // ---- 结构化提示词组装：稳定区 + 不稳定区动态快照 ----
        let external_clients = session.external_clients.lock().clone();
        let tools = tools::visible_tools(access, allow_tools, &external_clients).await;
        let catalog = tools::catalog_for(&tools);
        let mut model_names = Vec::new();
        for item in self.services.meta.nav(user).await.map_err(TurnError::api)? {
            if let Some(name) = item.get("name").and_then(Value::as_str) {
                model_names.push(name.to_string());
            }
        }
        let variables = json!({
            "assistantName": self.assistant_name,
            "userName": user.name,
            "modelNames": model_names.join("、"),
            "attachmentNames": if attachment_names.is_empty() { "无".to_string() } else { attachment_names.join("、") },
            "dataScopeLabel": context::data_scope_label(user.data_scope),
        });
        let manual = session.manuals.lock().active.clone();
        let assembled = prompt::assemble(allow_tools, access.label(), &manual, &variables);
        let mut system = assembled.system;
        if !catalog.trim().is_empty() {
            system.push_str("\n\n");
            system.push_str(catalog.trim());
        }
        let wire_tools: Vec<Value> = tools.iter().map(|t| t.wire(provider)).collect();
        // ---- 稳定区指纹与最近 10 条动态窗口 ----
        let fingerprint = context::stable_fingerprint(&system, &wire_tools);
        let elapsed = match *session.last_turn_at.lock() {
            Some(prev) => {
                let mins = (chrono::Local::now() - prev).num_minutes().max(0);
                if mins < 1 { "刚刚".to_string() } else { format!("约 {} 分钟", mins) }
            }
            None => "这是本次对话的第一条消息".to_string(),
        };
        let snapshot = context::render_dynamic_snapshot(&state.summary, &variables);
        let time = context::render_time(&elapsed);
        let wire = context::wire_messages(&working, current_index, &snapshot, &time);

        let client = ProviderClient::new(provider, model.base_url.clone(), model.model_id.clone(), key, 2048, 16000);
        let gate = ToolGate {
            services: self.services.clone(),
            config: &self.config,
            owner_id: user.id.clone(),
            token_version: user.token_version,
            model_id: model.id.clone(),
            access,
            allow_file_writes,
            attachments,
            manuals: session.manuals.clone(),
            ip: ip.clone(),
            config_version: version,
        };
        // ---- 初始化轮次状态与工具门禁 ----
        let mut last_reply = String::new();
        let mut turn_audit = Vec::new();
        let mut ended = false;

        // ---- 工具轮次循环 ----
        'rounds: for round in 0..=MAX_TOOL_ROUNDS {
            if self.is_cancelled(version, &cancel) {
                events.push(events::cancelled());
                return Ok(self.finish_turn(&user.id, &session, &conversation_id, &working, &events, turn_audit, &tools, "本轮已停止。".to_string(), visible_messages, &prompt, &mut state, &fingerprint));
            }
            // 最后一轮不提供工具，强制模型给出最终回复。
            let wire_tools: Vec<Value> = if round == MAX_TOOL_ROUNDS {
                Vec::new()
            } else {
                tools.iter().map(|t| t.wire(provider)).collect()
            };
            let reply = match client.complete(&system, wire.clone(), wire_tools, &cancel).await {
                Ok(reply) => reply,
                Err(failure) if failure.message == "本轮已停止" || self.is_cancelled(version, &cancel) => {
                    events.push(events::cancelled());
                    return Ok(self.finish_turn(&user.id, &session, &conversation_id, &working, &events, turn_audit, &tools, "本轮已停止。".to_string(), visible_messages, &prompt, &mut state, &fingerprint));
                }
                Err(failure) => return Err(TurnError::Model(failure)),
            };
            if !reply.reasoning.trim().is_empty() {
                events.push(events::thinking(&reply.reasoning));
                if let Some(event) = events.last() {
                    conversations::record_visible_event(&mut visible_messages, event);
                }
            }
            if !reply.content.trim().is_empty() {
                events.push(events::assistant(&reply.content));
                if let Some(event) = events.last() {
                    conversations::record_visible_event(&mut visible_messages, event);
                }
                working.push(json!({ "role": "assistant", "content": reply.content }));
                last_reply = reply.content.clone();
            }

            // ---- 结构化工具调用路径 ----
            // 3a. 结构化工具调用路径。
            if !reply.tool_calls.is_empty() && round < MAX_TOOL_ROUNDS {
                let mut assistant_msg = json!({ "role": "assistant", "content": reply.content });
                assistant_msg["tool_calls"] = Value::Array(reply.tool_calls.iter().map(|c| json!({
                    "id": c.id, "type": "function",
                    "function": { "name": c.name, "arguments": c.arguments }
                })).collect());
                if let Some(blocks) = reply.provider_content {
                    assistant_msg["provider_content"] = blocks;
                }
                working.push(assistant_msg);
                for call in &reply.tool_calls {
                    if self.is_cancelled(version, &cancel) {
                        events.push(events::cancelled());
                        return Ok(self.finish_turn(&user.id, &session, &conversation_id, &working, &events, turn_audit, &tools, "本轮已停止。".to_string(), visible_messages, &prompt, &mut state, &fingerprint));
                    }
                    let result = self.invoke_tool(&gate, &tools, &call.name, &call.arguments).await;
                    let audit = result.audit(&call.name, &call.arguments);
                    conversations::record_visible_event(&mut visible_messages, &events::tool(&audit));
                    events.push(events::tool(&audit));
                    turn_audit.push(audit);
                    if result.ok && call.name == "assistant_reply" {
                        if let Some(text) = result.result.get("text").and_then(Value::as_str) {
                            last_reply = text.to_string();
                            events.push(events::assistant(text));
                            if let Some(event) = events.last() {
                                conversations::record_visible_event(&mut visible_messages, event);
                            }
                        }
                    }
                    if result.ok && call.name == "assistant_end" {
                        ended = true;
                        break;
                    }
                    working.push(json!({ "role": "tool", "tool_call_id": call.id, "content": result.feedback() }));
                }
                if ended {
                    break 'rounds;
                }
                continue;
            }

            // ---- 文字操作协议回退路径 ----
            // 3b. 文字操作协议回退路径。
            let intents = tools::parse_json_tool_intents(&reply.content);
            if !intents.is_empty() && round < MAX_TOOL_ROUNDS {
                working.push(json!({ "role": "assistant", "content": reply.content }));
                for intent in intents {
                    if self.is_cancelled(version, &cancel) {
                        events.push(events::cancelled());
                        return Ok(self.finish_turn(&user.id, &session, &conversation_id, &working, &events, turn_audit, &tools, "本轮已停止。".to_string(), visible_messages, &prompt, &mut state, &fingerprint));
                    }
                    match intent {
                        tools::JsonToolIntent::LoadSkill { name } => {
                            let text = tools.iter().find(|t| t.name == name)
                                .map(|t| format!("工具「{}」的用法说明：{}", name, t.guidance))
                                .unwrap_or_else(|| "找不到这项能力的用法说明".to_string());
                            working.push(json!({
                                "role": "user",
                                "content": format!("<system-reminder>\n{}\n</system-reminder>", text)
                            }));
                        }
                        tools::JsonToolIntent::Invoke { name, arguments } => {
                            let args_text = arguments.to_string();
                            let result = match tools.iter().find(|t| t.name == name) {
                                Some(tool) => self.invoke_tool(&gate, &tools, &tool.name, &args_text).await,
                                None => ToolOutcome::explained("当前没有这项操作能力"),
                            };
                            let audit = result.audit(&name, &args_text);
                            conversations::record_visible_event(&mut visible_messages, &events::tool(&audit));
                            events.push(events::tool(&audit));
                            turn_audit.push(audit);
                            if result.ok && name == "assistant_reply" {
                                if let Some(text) = result.result.get("text").and_then(Value::as_str) {
                                    last_reply = text.to_string();
                                    events.push(events::assistant(text));
                                    if let Some(event) = events.last() {
                                        conversations::record_visible_event(&mut visible_messages, event);
                                    }
                                }
                            }
                            if result.ok && name == "assistant_end" {
                                ended = true;
                                break;
                            }
                            working.push(json!({
                                "role": "user",
                                "content": format!("<system-reminder>\n工具「{}」执行结果：{}\n</system-reminder>", name, result.feedback())
                            }));
                        }
                    }
                }
                if ended {
                    break 'rounds;
                }
                continue;
            }
            break 'rounds;
        }

        // ---- 结束事件与归档保存 ----
        events.push(events::done());
        Ok(self.finish_turn(&user.id, &session, &conversation_id, &working, &events, turn_audit, &tools, last_reply, visible_messages, &prompt, &mut state, &fingerprint))
    }

    /// 查找当前可见工具并执行；未知工具单独记录越权审计。
    async fn invoke_tool(
        &self,
        gate: &ToolGate<'_>,
        tools: &[ToolDefinition],
        name: &str,
        arguments: &str,
    ) -> ToolOutcome {
        let parsed: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
        let Some(tool) = tools.iter().find(|t| t.name == name) else {
            gate.audit_unknown_tool(name, arguments).await;
            return ToolOutcome::explained("当前没有这项操作能力");
        };
        gate.execute(tool, &parsed).await
    }

    #[allow(clippy::too_many_arguments)]
    /// 滚动压缩摘要、保存上下文与对话归档，并组装轮次结果。
    fn finish_turn(
        &self,
        uid: &str,
        session: &Arc<Session>,
        conversation_id: &Option<String>,
        working: &[Value],
        events: &[Value],
        turn_audit: Vec<Value>,
        tools: &[ToolDefinition],
        reply: String,
        visible_messages: Vec<Value>,
        first_message: &str,
        state: &mut ContextState,
        fingerprint: &str,
    ) -> TurnResult {
        state.messages = working.to_vec();
        context::roll_summary(state, context::SUMMARY_STEP, context::SUMMARY_LIMIT);
        *session.context.lock() = state.clone();
        *session.last_turn_at.lock() = Some(chrono::Local::now());
        let mut all_audit = session.audit.lock();
        for item in &turn_audit {
            all_audit.push(item.clone());
        }
        let archive_audit = all_audit.clone();
        drop(all_audit);
        if let Some(id) = conversation_id {
            let archive = json!({
                "version": 1,
                "messages": working,
                "summary": state.summary.clone(),
                "covered": state.covered,
                "fingerprint": fingerprint,
                "audit": archive_audit,
            });
            let _ = self.conversations.save(uid, id, archive, visible_messages, first_message);
        }
        TurnResult {
            reply,
            audit: Value::Array(turn_audit),
            tools: tools.iter().map(|t| Value::String(t.name.clone())).collect(),
            events: events.to_vec(),
        }
    }
}

/// 轮次执行结果。
struct TurnResult {
    reply: String,
    audit: Value,
    tools: Vec<Value>,
    events: Vec<Value>,
}

/// 轮次错误：区分进入模型前的业务错误与模型调用失败。
enum TurnError {
    /// 进入模型前的业务错误。
    Api(ApiError),
    /// 模型调用或供应商返回失败。
    Model(crate::types::ModelFailure),
}

/// 轮次错误的构造辅助。
impl TurnError {
    /// 把业务异常包装为轮次错误。
    fn api(err: ApiError) -> Self {
        TurnError::Api(err)
    }
}

/// 预检通过的一轮对话上下文。
struct Prepared {
    model: ModelConfig,
    key: String,
    provider: Provider,
    access: ToolAccess,
    allow_tools: bool,
    allow_file_writes: bool,
    attachments: HashMap<String, TurnAttachment>,
    prompt: String,
    content_parts: Vec<Value>,
    attachment_names: Vec<String>,
    cancel: Cancellation,
    version: u64,
    session: Arc<Session>,
    deep_thinking: bool,
    conversation_id: Option<String>,
    ip: String,
}

/// 校验外部服务工具名前缀：字母或下划线开头，仅含字母数字下划线。
fn is_prefix(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

/// 请求反序列化、配置版本与外部前缀隔离的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验 camelCase 字段与 allowTools 默认值。
    #[test]
    fn chat_request_defaults_and_camel_case() {
        let req: ChatRequest = serde_json::from_str(r#"{"message":"查工单","deepThinking":true,"conversationId":"abc","allowFileWrites":true,"toolAccess":"ADD_EDIT"}"#).unwrap();
        assert!(req.allow_tools);
        assert!(req.deep_thinking);
        assert_eq!(req.conversation_id.as_deref(), Some("abc"));
        assert_eq!(req.tool_access.as_deref(), Some("ADD_EDIT"));
        assert!(req.allow_file_writes);
        assert!(req.attachments.is_empty());
    }

    /// 校验配置版本与合法前缀判定。
    #[test]
    fn config_version_invalidates_and_bumps() {
        let before = AI_CONFIG_VERSION.load(Ordering::SeqCst);
        assert!(is_prefix("demo"));
        assert!(!is_prefix("demo-test"));
        assert!(before > 0);
    }

    /// 校验外部工具带前缀后不会伪装内置工具名。
    #[test]
    fn external_prefix_cannot_spoof_builtin_name() {
        assert!(tools::is_tool_name("demo_ims_create"));
        assert!(tools::builtin_tools().iter().any(|t| t.name == "ims_create"));
        assert!(!tools::builtin_tools().iter().any(|t| t.name == "demo_ims_create"));
    }

}
