//! 用户侧智能助手引擎：按「入口编号 + 用户编号」隔离会话、提示词与只读能力。
//!
//! 本模块只服务于教师端与学生端，与管理端智能助手在身份、提示词模板、会话归档、
//! 工具清单与审计空间上完全分离。模型配置沿用已启用的服务端模型，但工具白名单
//! 只开放 `portal_` 前缀的一期只读能力，绝不引用管理端 `ims_*` 工具或外部进程工具。
//! 每次工具执行前重新加载用户侧账号并比对登录失效版本，所有归属条件由服务端注入。

use crate::client::{Cancellation, Provider, ProviderClient};
use crate::config::ConfigService;
use crate::context::{self, ContextState};
use crate::conversations;
use crate::conversations::ConversationStore;
use crate::prompt;
use crate::tools::{ToolOutcome, MAX_TOOL_ROUNDS};
use crate::types::{ModelConfig, ModelFailure};
use crate::vault::KeyVault;
use ims_common::meta::{ModelMeta, OperatorType};
use ims_common::util::new_id;
use ims_common::ApiError;
use ims_core::hooks::builtin::AI_CONFIG_VERSION;
use ims_core::AppServices;
use ims_db::query::Query;
use ims_db::value::SqlValue;
use ims_security::PortalUser;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// 用户侧对话请求体，只接收文字、会话编号与能力开关，不接收归属字段。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalChatRequest {
    /// 用户输入的文字。
    pub message: String,
    /// 指定的会话归档编号，缺省时按当前入口与账号的独立上下文回答。
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// 本轮是否开放只读查询能力，缺省为开放。
    #[serde(default = "default_allow_tools")]
    pub allow_tools: bool,
}

/// 用户侧对话请求缺省允许只读查询能力。
fn default_allow_tools() -> bool {
    true
}

/// 用户侧只读能力定义，工具名统一使用 `portal_` 前缀。
#[derive(Debug, Clone)]
pub struct PortalTool {
    /// 能力名称，仅允许 `portal_` 前缀。
    pub name: String,
    /// 随能力清单展示的简短用途。
    pub guidance: String,
    /// 含参数说明、取值范围与隐私边界的完整描述。
    pub description: String,
    /// 参数结构，描述字段同时写入本能力的参数与限制。
    pub schema: Value,
}

/// 用户侧只读能力的构造与协议声明输出。
impl PortalTool {
    /// 构造一项只读能力，并把参数与限制写入参数结构描述。
    fn new(name: &str, guidance: &str, description: &str, schema: Value) -> Self {
        let mut schema = schema;
        if let Some(obj) = schema.as_object_mut() {
            obj.insert("description".into(), Value::String(description.to_string()));
        }
        Self {
            name: name.to_string(),
            guidance: guidance.to_string(),
            description: description.to_string(),
            schema,
        }
    }

    /// 生成对应协议下的模型能力声明，参数与限制已写在描述中。
    pub fn wire(&self, provider: Provider) -> Value {
        match provider {
            Provider::OpenAI => json!({
                "type": "function",
                "function": {
                    "name": self.name,
                    "description": self.description,
                    "parameters": self.schema,
                }
            }),
            Provider::Anthropic => json!({
                "name": self.name,
                "description": self.description,
                "input_schema": self.schema,
            }),
        }
    }
}

// ---- 用户侧只读能力白名单 ----
/// 生成当前入口可见的一期只读能力白名单；教师端额外包含所带学生概况查询。
///
/// 所有能力只读取服务端按入口、账号与院系注入的数据范围，不提供任何写入、
/// 账号身份操作、支付操作或通用数据入口。
pub fn portal_tools(portal: &str) -> Vec<PortalTool> {
    // ---- 通用一期只读能力 ----
    let mut tools = vec![
        PortalTool::new(
            "portal_catalog",
            "浏览本入口公开内容",
            "浏览本入口公开的院系、专业、班级与研究方向等基础信息。参数 keyword 可选，用于按名称筛选（最多 40 字，不含通配符）；limit 可选，范围 1–20，缺省 10。不返回其他入口或个人数据。",
            json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string", "maxLength": 40 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                },
                "additionalProperties": false
            }),
        ),
        PortalTool::new(
            "portal_my_paper",
            "查看本人论文与当前阶段",
            "查询当前账号本人名下的论文题目、当前阶段、届别与课题信息；不传参数。学生仅查本人论文，教师仅查本人指导的论文，归属由服务端按登录账号注入，不能指定其他人的编号。",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        PortalTool::new(
            "portal_my_progress",
            "查看本人过程节点",
            "查询当前账号相关论文的过程节点与审核意见。参数 stageCode 可选，用于按阶段码筛选（最多 40 位大写字母或下划线）；limit 可选，范围 1–30，缺省 20。论文范围由服务端按登录账号注入，不能指定他人的论文编号。",
            json!({
                "type": "object",
                "properties": {
                    "stageCode": { "type": "string", "maxLength": 40 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 30 }
                },
                "additionalProperties": false
            }),
        ),
        PortalTool::new(
            "portal_my_score",
            "查看本人成绩",
            "查询当前账号相关论文的评分、等级与评定状态；不传参数。学生仅查本人成绩，教师仅查本人指导论文的成绩，归属由服务端按登录账号注入。",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        PortalTool::new(
            "portal_notice",
            "查看本入口公告",
            "查看本入口的通知公告。参数 keyword 可选，用于按标题筛选（最多 40 字，不含通配符）；limit 可选，范围 1–20，缺省 10。只返回本入口公开公告。",
            json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string", "maxLength": 40 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                },
                "additionalProperties": false
            }),
        ),
    ];
    // ---- 教师端额外能力 ----
    if portal == "teacher" {
        tools.push(PortalTool::new(
            "portal_my_students",
            "查看本人所带学生概况",
            "查询当前指导教师本人所带学生的姓名、学号、届别、状态与班级概况。参数 keyword 可选，用于按姓名筛选（最多 40 字，不含通配符）；limit 可选，范围 1–30，缺省 20。指导关系由服务端按登录账号注入，不返回其他教师所带学生。",
            json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string", "maxLength": 40 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 30 }
                },
                "additionalProperties": false
            }),
        ));
    }
    tools
}

// ---- 内部运行与会话结构 ----
/// 单个用户侧账号的一轮运行状态。
struct Run {
    id: String,
    cancel: Cancellation,
}

/// 单个「入口 + 用户」的串行会话与上下文状态。
struct Session {
    turn_lock: tokio::sync::Mutex<()>,
    context: parking_lot::Mutex<ContextState>,
    last_turn_at: parking_lot::Mutex<Option<chrono::DateTime<chrono::Local>>>,
    audit: parking_lot::Mutex<Vec<Value>>,
    fingerprint: parking_lot::Mutex<String>,
}

/// 用户侧智能助手引擎。
pub struct PortalAiEngine {
    services: Arc<AppServices>,
    assistant_name: String,
    config: ConfigService,
    sessions: parking_lot::Mutex<HashMap<String, Arc<Session>>>,
    runs: parking_lot::Mutex<HashMap<String, Run>>,
    conversations: ConversationStore,
    local_version: AtomicU64,
    observed_hook_version: AtomicU64,
}

/// 用户侧会话隔离、只读能力循环与归属条件注入的实现。
impl PortalAiEngine {
    /// 装配用户侧引擎；`secret` 用于解密已启用的模型连接凭据。
    pub async fn init(services: Arc<AppServices>, secret: &str) -> Result<Arc<Self>, ApiError> {
        Self::init_with_assistant_name(services, secret, "智能助手").await
    }

    /// 装配用户侧引擎并指定助手显示名称，名称来自多语言字符串目录。
    pub async fn init_with_assistant_name(
        services: Arc<AppServices>,
        secret: &str,
        assistant_name: impl Into<String>,
    ) -> Result<Arc<Self>, ApiError> {
        if secret.trim().is_empty() {
            return Err(unopened());
        }
        let config = ConfigService::new(services.clone(), KeyVault::new(secret));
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

    /// 返回当前入口的开放状态、可用模型与本入口可见能力清单。
    pub async fn status(&self, user: &PortalUser) -> Result<Value, ApiError> {
        self.sync_config_version();
        let enabled = self.config.available() && self.config.enabled().await.unwrap_or(false);
        let model = if enabled { self.enabled_model().await.ok() } else { None };
        let allow_tools = model.as_ref().is_some_and(|m| m.allow_tools);
        let tools: Vec<Value> = if allow_tools {
            portal_tools(&user.portal).iter().map(|t| Value::String(t.name.clone())).collect()
        } else {
            Vec::new()
        };
        let mut body = json!({
            "enabled": enabled,
            "ready": model.is_some(),
            "model": model.as_ref().map(|m| m.model_id.as_str()).unwrap_or(""),
            "allowTools": allow_tools,
            "tools": tools,
        });
        if model.is_none() {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("reason".into(), Value::String("智能助手暂未开放".into()));
            }
        }
        Ok(body)
    }

    /// 执行一轮用户侧对话，返回最终回复、可见能力清单与本轮工具审计。
    ///
    /// 会话与归档按「入口编号 + 用户编号」隔离；工具循环最多 8 轮，最后一轮
    /// 不提供工具定义以强制生成最终回复，取消标记在每轮与每次工具执行前检查。
    pub async fn chat(
        &self,
        user: &PortalUser,
        req: PortalChatRequest,
        ip: &str,
    ) -> Result<Value, ApiError> {
        self.sync_config_version();
        let model = self.enabled_model().await?;
        let key = self.config.credential(&model)?;
        let provider = Provider::parse(&model.provider);
        let message = req.message.trim();
        if message.is_empty() {
            return Err(ApiError::bad_request("请输入要咨询的内容"));
        }
        if let Some(id) = req.conversation_id.as_deref() {
            if !conversations::is_uuid_text(id) {
                return Err(ApiError::not_found("对话不存在"));
            }
        }
        let session_key = session_key(user);
        let cancel = Cancellation::new();
        let run_id = new_id();
        {
            let mut runs = self.runs.lock();
            if runs.contains_key(&session_key) {
                return Err(ApiError::bad_request("请等待本轮对话结束"));
            }
            runs.insert(session_key.clone(), Run { id: run_id, cancel: cancel.clone() });
        }
        let version = self.config_version();
        let outcome = self.execute_turn(
            user, &session_key, &model, key, provider, message,
            req.conversation_id.as_deref(), req.allow_tools, ip, version, cancel,
        ).await;
        self.runs.lock().remove(&session_key);
        match outcome {
            Ok(value) => Ok(value),
            Err(TurnError::Model(failure)) => Err(ApiError::new(ims_common::Status::Internal, failure.message)),
            Err(TurnError::Api(err)) => Err(err),
        }
    }

    /// 请求停止当前入口与账号正在进行的一轮对话；不影响其他账号。
    pub async fn cancel(&self, user: &PortalUser, run_id: &str) -> Result<(), ApiError> {
        if let Some(run) = self.runs.lock().get(&session_key(user)) {
            if run.id == run_id {
                run.cancel.cancel();
            }
        }
        Ok(())
    }

    /// 导出当前「入口 + 用户」的可见对话历史与滚动摘要。
    pub async fn history(&self, user: &PortalUser) -> Result<Value, ApiError> {
        self.sync_config_version();
        self.enabled_model().await?;
        let key = session_key(user);
        let Some(session) = self.sessions.lock().get(&key).cloned() else {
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

    /// 清空当前「入口 + 用户」的对话上下文、滚动摘要与会话归档。
    pub async fn reset(&self, user: &PortalUser) -> Result<(), ApiError> {
        self.sync_config_version();
        self.enabled_model().await?;
        let key = session_key(user);
        let session = self.sessions.lock().get(&key).cloned();
        if let Some(session) = session {
            let _guard = session.turn_lock.lock().await;
            session.context.lock().clear();
            *session.last_turn_at.lock() = None;
            session.audit.lock().clear();
        }
        for entry in self.conversations.list(&key) {
            let _ = self.conversations.delete(&key, &entry.id);
        }
        Ok(())
    }

    // ---- 配置与会话维护 ----

    /// 返回部署钩子与本地版本中的较大值，用作会话失效判据。
    fn config_version(&self) -> u64 {
        AI_CONFIG_VERSION.load(Ordering::SeqCst).max(self.local_version.load(Ordering::SeqCst))
    }

    /// 发现配置版本递增时取消运行中的轮次并作废旧会话。
    fn sync_config_version(&self) {
        let hook = AI_CONFIG_VERSION.load(Ordering::SeqCst);
        if hook > self.observed_hook_version.load(Ordering::SeqCst) {
            self.observed_hook_version.store(hook, Ordering::SeqCst);
            self.local_version.store(hook, Ordering::SeqCst);
            self.invalidate_sessions();
        }
    }

    /// 取消全部用户侧运行轮次并清空会话与归档。
    fn invalidate_sessions(&self) {
        for run in self.runs.lock().values() {
            run.cancel.cancel();
        }
        self.sessions.lock().clear();
        self.conversations.clear();
    }

    /// 判断本轮是否被取消或配置版本已变化。
    fn is_cancelled(&self, version: u64, cancel: &Cancellation) -> bool {
        cancel.is_cancelled() || version != self.config_version()
    }

    /// 选取当前启用的模型配置；模块关闭或无可用模型时返回未开放。
    async fn enabled_model(&self) -> Result<ModelConfig, ApiError> {
        if !self.config.available() || !self.config.enabled().await? {
            return Err(unopened());
        }
        self.config.models().await?
            .into_iter()
            .find(|m| m.enabled && m.encrypted_key.is_some())
            .ok_or_else(unopened)
    }

    /// 按「入口 + 用户」获取串行会话，不存在时创建。
    fn session_for(&self, key: &str) -> Arc<Session> {
        if let Some(existing) = self.sessions.lock().get(key).cloned() {
            return existing;
        }
        let built = Arc::new(Session {
            turn_lock: tokio::sync::Mutex::new(()),
            context: parking_lot::Mutex::new(ContextState::default()),
            last_turn_at: parking_lot::Mutex::new(None),
            audit: parking_lot::Mutex::new(Vec::new()),
            fingerprint: parking_lot::Mutex::new(String::new()),
        });
        self.sessions.lock().entry(key.to_string()).or_insert(built).clone()
    }

    // ---- 轮次执行 ----

    #[allow(clippy::too_many_arguments)]
    /// 在串行会话内组装用户侧稳定区与动态窗口，执行最多 8 轮只读能力循环。
    async fn execute_turn(
        &self,
        user: &PortalUser,
        session_key: &str,
        model: &ModelConfig,
        key: String,
        provider: Provider,
        message: &str,
        conversation_id: Option<&str>,
        allow_tools_request: bool,
        ip: &str,
        version: u64,
        cancel: Cancellation,
    ) -> Result<Value, TurnError> {
        let session = self.session_for(session_key);
        let _guard = session.turn_lock.lock().await;

        // ---- 载入会话归档与可见消息 ----
        let mut visible_messages = Vec::new();
        let mut state = ContextState::default();
        if let Some(id) = conversation_id {
            self.conversations.require_entry(session_key, id).map_err(TurnError::api)?;
            let archive = self.conversations.archive(session_key, id).map_err(TurnError::api)?;
            state = ContextState::from_archive(archive.as_ref());
            visible_messages = self.conversations.messages(session_key, id).unwrap_or_default();
        }
        visible_messages.push(json!({ "role": "user", "text": message }));
        let mut working = state.messages.clone();
        let current_index = working.len();
        working.push(json!({ "role": "user", "content": message }));

        // ---- 组装用户侧稳定区与动态快照 ----
        let allow_tools = allow_tools_request && model.allow_tools;
        let tools = if allow_tools { portal_tools(&user.portal) } else { Vec::new() };
        let catalog_pairs: Vec<(String, String)> = tools.iter()
            .map(|t| (t.name.clone(), t.guidance.clone())).collect();
        let portal_name = portal_name(&user.portal);
        let role_label = portal_role_label(user);
        let data_scope_label = if user.portal == "teacher" { "本人所带学生" } else { "仅本人数据" };
        let model_names = if user.portal == "teacher" {
            "论文、过程节点、成绩、通知公告、所带学生概况"
        } else {
            "论文、过程节点、成绩、通知公告"
        };
        let variables = json!({
            "assistantName": self.assistant_name,
            "userName": user.name,
            "portalName": portal_name,
            "portalRoleLabel": role_label,
            "dataScopeLabel": data_scope_label,
            "modelNames": model_names,
            "attachmentNames": "无",
        });
        let assembled = prompt::assemble_portal(
            allow_tools, "仅查询公开与本人内容", portal_name, role_label, "", &variables,
        );
        let mut system = assembled.system;
        system.push_str("\n\n涉及密码、邮箱换绑、支付、退款与订单取消时，只引导用户通过本人验证或模拟收银台流程办理；不代为执行，也不索要验证码、密码或支付凭据。");
        let catalog = prompt::render_portal_tool_catalog(&catalog_pairs);
        if !catalog.trim().is_empty() {
            system.push_str("\n\n");
            system.push_str(catalog.trim());
        }
        // ---- 稳定区指纹校验与窗口组装 ----
        let wire_tools: Vec<Value> = tools.iter().map(|t| t.wire(provider)).collect();
        let fingerprint_input = format!(
            "{}|{}|{}|{}|{}", user.portal, role_label, self.config_version(), model.revision, system
        );
        let fingerprint = context::stable_fingerprint(&fingerprint_input, &wire_tools);
        if *session.fingerprint.lock() != fingerprint {
            session.context.lock().clear();
            *session.last_turn_at.lock() = None;
            session.audit.lock().clear();
            *session.fingerprint.lock() = fingerprint.clone();
            state = ContextState::default();
            working = vec![json!({ "role": "user", "content": message })];
        }
        let elapsed = match *session.last_turn_at.lock() {
            Some(prev) => {
                let mins = (chrono::Local::now() - prev).num_minutes().max(0);
                if mins < 1 { "刚刚".to_string() } else { format!("约 {} 分钟", mins) }
            }
            None => "这是本次对话的第一条消息".to_string(),
        };
        let snapshot = context::render_portal_dynamic_snapshot(&state.summary, &variables);
        let time = context::render_time(&elapsed);
        let wire = context::wire_messages(&working, current_index, &snapshot, &time);
        let client = ProviderClient::new(provider, model.base_url.clone(), model.model_id.clone(), key, 2048, 16000);

        // ---- 工具轮次循环 ----
        let mut last_reply = String::new();
        let mut turn_audit = Vec::new();
        for round in 0..=MAX_TOOL_ROUNDS {
            if self.is_cancelled(version, &cancel) {
                return Ok(self.finish_turn(
                    session_key, &session, conversation_id, &working, &mut visible_messages,
                    turn_audit, &tools, "本轮已停止。".to_string(), &mut state, &fingerprint,
                ));
            }
            let round_tools = if round == MAX_TOOL_ROUNDS { Vec::new() } else { wire_tools.clone() };
            let reply = match client.complete(&system, wire.clone(), round_tools, &cancel).await {
                Ok(reply) => reply,
                Err(failure) if failure.message == "本轮已停止" || self.is_cancelled(version, &cancel) => {
                    return Ok(self.finish_turn(
                        session_key, &session, conversation_id, &working, &mut visible_messages,
                        turn_audit, &tools, "本轮已停止。".to_string(), &mut state, &fingerprint,
                    ));
                }
                Err(failure) => return Err(TurnError::Model(failure)),
            };
            if !reply.content.trim().is_empty() {
                working.push(json!({ "role": "assistant", "content": reply.content }));
                visible_messages.push(json!({ "role": "assistant", "text": reply.content }));
                last_reply = reply.content.clone();
            }

            // ---- 结构化能力调用路径 ----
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
                        return Ok(self.finish_turn(
                            session_key, &session, conversation_id, &working, &mut visible_messages,
                            turn_audit, &tools, "本轮已停止。".to_string(), &mut state, &fingerprint,
                        ));
                    }
                    let outcome = self.invoke_tool(user, &tools, &call.name, &call.arguments, ip).await;
                    let audit = outcome.audit(&call.name, &call.arguments);
                    turn_audit.push(audit);
                    working.push(json!({ "role": "tool", "tool_call_id": call.id, "content": outcome.feedback() }));
                }
                continue;
            }

            // ---- 文字能力协议回退路径 ----
            let intents = crate::tools::parse_json_tool_intents(&reply.content);
            if intents.is_empty() || round == MAX_TOOL_ROUNDS {
                break;
            }
            working.push(json!({ "role": "assistant", "content": reply.content }));
            for intent in intents {
                if self.is_cancelled(version, &cancel) {
                    return Ok(self.finish_turn(
                        session_key, &session, conversation_id, &working, &mut visible_messages,
                        turn_audit, &tools, "本轮已停止。".to_string(), &mut state, &fingerprint,
                    ));
                }
                match intent {
                    crate::tools::JsonToolIntent::LoadSkill { name } => {
                        let text = tools.iter().find(|t| t.name == name)
                            .map(|t| format!("能力「{}」的用法说明：{}", name, t.description))
                            .unwrap_or_else(|| "当前没有这项操作能力".to_string());
                        working.push(json!({
                            "role": "user",
                            "content": format!("<system-reminder>\n{}\n</system-reminder>", text)
                        }));
                    }
                    crate::tools::JsonToolIntent::Invoke { name, arguments } => {
                        let args_text = arguments.to_string();
                        let outcome = self.invoke_tool(user, &tools, &name, &args_text, ip).await;
                        let audit = outcome.audit(&name, &args_text);
                        turn_audit.push(audit);
                        working.push(json!({
                            "role": "user",
                            "content": format!("<system-reminder>\n能力「{}」执行结果：{}\n</system-reminder>", name, outcome.feedback())
                        }));
                    }
                }
            }
        }
        // ---- 兜底回复与轮次收尾 ----
        if last_reply.trim().is_empty() {
            last_reply = "抱歉，暂时没有收到回复，请再试一次。".to_string();
            visible_messages.push(json!({ "role": "assistant", "text": last_reply }));
        }
        Ok(self.finish_turn(
            session_key, &session, conversation_id, &working, &mut visible_messages,
            turn_audit, &tools, last_reply, &mut state, &fingerprint,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    /// 滚动压缩摘要、保存对话归档并组装用户侧响应。
    fn finish_turn(
        &self,
        session_key: &str,
        session: &Arc<Session>,
        conversation_id: Option<&str>,
        working: &[Value],
        visible_messages: &mut [Value],
        turn_audit: Vec<Value>,
        tools: &[PortalTool],
        reply: String,
        state: &mut ContextState,
        fingerprint: &str,
    ) -> Value {
        state.messages = working.to_vec();
        context::roll_summary(state, context::SUMMARY_STEP, context::SUMMARY_LIMIT);
        *session.context.lock() = state.clone();
        *session.last_turn_at.lock() = Some(chrono::Local::now());
        // ---- 审计记录累积 ----
        let mut all_audit = session.audit.lock();
        for item in &turn_audit {
            all_audit.push(item.clone());
        }
        let archive_audit = all_audit.clone();
        drop(all_audit);
        // ---- 对话归档保存 ----
        if let Some(id) = conversation_id {
            let archive = json!({
                "version": 1,
                "messages": working,
                "summary": state.summary.clone(),
                "covered": state.covered,
                "fingerprint": fingerprint,
                "audit": archive_audit,
            });
            let title = visible_messages.iter().rev()
                .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                .and_then(|m| m.get("text").and_then(Value::as_str))
                .unwrap_or("新对话");
            let _ = self.conversations.save(
                session_key, id, archive, visible_messages.to_vec(), title,
            );
        }
        // ---- 轮次响应组装 ----
        json!({
            "reply": reply,
            "tools": tools.iter().map(|t| Value::String(t.name.clone())).collect::<Vec<_>>(),
            "audit": turn_audit,
        })
    }

    // ---- 能力门禁与分发 ----

    /// 校验 portal_ 前缀、白名单与登录失效版本后执行只读能力，并记录审计。
    async fn invoke_tool(
        &self,
        user: &PortalUser,
        tools: &[PortalTool],
        name: &str,
        arguments: &str,
        ip: &str,
    ) -> ToolOutcome {
        let started = Instant::now();
        let parsed: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
        if !name.starts_with("portal_") || !tools.iter().any(|t| t.name == name) {
            self.audit_tool(user, name, arguments, Some("tool_permission_denied"), false, started, ip);
            return ToolOutcome::denied("当前没有这项操作能力");
        }
        let current = match self.services.portal_auth.load_portal_user(&user.id, &user.portal).await {
            Ok(current) if current.token_version == user.token_version
                && current.portal == user.portal => current,
            _ => {
                self.audit_tool(user, name, arguments, Some("tool_permission_denied"), false, started, ip);
                return ToolOutcome::denied("登录状态已失效，请重新登录");
            }
        };
        let outcome = self.execute_portal_tool(&current, name, &parsed).await;
        self.audit_tool(user, name, arguments, outcome.code.as_deref(), outcome.ok, started, ip);
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    /// 记录用户侧工具调用审计，参数先脱敏且不关联管理端用户身份。
    fn audit_tool(
        &self,
        user: &PortalUser,
        name: &str,
        arguments: &str,
        code: Option<&str>,
        ok: bool,
        started: Instant,
        ip: &str,
    ) {
        let detail = match code {
            Some(code) => format!(
                "{} | {} | {} | {} | {}", user.portal, user.account, code, name,
                crate::vault::redact(arguments)
            ),
            None => format!(
                "{} | {} | {} | {}", user.portal, user.account, name,
                crate::vault::redact(arguments)
            ),
        };
        self.services.audit.record_async(
            None, "调用工具", "用户侧助手", Some(name), &detail,
            started.elapsed().as_millis() as i64, ok, ip,
        );
    }

    /// 只读能力分发；所有归属字段均来自服务端重建的当前账号。
    async fn execute_portal_tool(&self, user: &PortalUser, name: &str, args: &Value) -> ToolOutcome {
        let obj = match crate::types::as_object(args) {
            Ok(obj) => obj,
            Err(err) => return ToolOutcome::explained(err),
        };
        let result = match name {
            "portal_catalog" => self.tool_catalog(obj).await,
            "portal_my_paper" => self.tool_my_paper(user, obj).await,
            "portal_my_progress" => self.tool_my_progress(user, obj).await,
            "portal_my_score" => self.tool_my_score(user, obj).await,
            "portal_notice" => self.tool_notice(user, obj).await,
            "portal_my_students" if user.portal == "teacher" => self.tool_my_students(user, obj).await,
            _ => return ToolOutcome::denied("当前没有这项操作能力"),
        };
        match result {
            Ok(value) => ToolOutcome::success(value),
            Err(ToolError::Explained(message)) => ToolOutcome::explained(message),
            Err(ToolError::Crashed) => ToolOutcome::crashed(),
        }
    }

    // ---- 只读查询实现 ----

    /// 按关键字与条数上限查询本入口公开的院系、专业、班级与方向信息。
    async fn tool_catalog(&self, args: &Map<String, Value>) -> Result<Value, ToolError> {
        let keyword = keyword_of(args);
        let limit = limit_of(args, 10, 20);
        let mut body = Map::new();
        let groups: [(&str, &[&str]); 4] = [
            ("departments", &["disDepartment"]),
            ("professions", &["disProfession"]),
            ("classes", &["disClass"]),
            ("directions", &["disDirection"]),
        ];
        for (label, keys) in groups {
            let Some(meta) = self.meta(keys) else { continue };
            let mut query = Query::of(meta);
            if !keyword.is_empty() {
                query.where_value("name", OperatorType::Like, SqlValue::Str(keyword.clone()));
            }
            query.order_by("id", false);
            query.limit = Some(limit);
            let rows = self.select_rows(&query).await?;
            body.insert(label.into(), Value::Array(rows.into_iter().map(Value::Object).collect()));
        }
        if body.is_empty() {
            return Err(ToolError::Explained("本入口暂时没有可浏览的公开内容".into()));
        }
        Ok(Value::Object(body))
    }

    /// 查询当前账号本人论文概况，归属由服务端按登录账号注入。
    async fn tool_my_paper(&self, user: &PortalUser, _args: &Map<String, Value>) -> Result<Value, ToolError> {
        let rows = self.my_paper_rows(user).await?;
        let papers: Vec<Value> = rows.iter().take(20).map(|row| json!({
            "id": field_text(row, "id"),
            "title": field_text(row, "title"),
            "currentStage": field_text(row, "currentStage"),
            "cohort": field_text(row, "cohort"),
            "departmentId": field_text(row, "departmentId"),
            "nature": field_text(row, "nature"),
            "paperType": field_text(row, "paperType"),
            "source": field_text(row, "source"),
            "difficulty": field_text(row, "difficulty"),
        })).collect();
        Ok(json!({ "papers": papers, "total": papers.len(), "found": !papers.is_empty() }))
    }

    /// 查询本人相关论文的过程节点与审核意见，最多取 30 篇论文。
    async fn tool_my_progress(&self, user: &PortalUser, args: &Map<String, Value>) -> Result<Value, ToolError> {
        let paper_ids = self.my_paper_ids(user).await?;
        if paper_ids.is_empty() {
            return Ok(json!({ "nodes": [], "total": 0, "found": false }));
        }
        let meta = self.meta(&["disProgress"])
            .ok_or_else(|| ToolError::Explained("本入口暂时没有过程节点信息".into()))?;
        let mut query = Query::of(meta);
        query.in_values("paperId", paper_ids.into_iter().map(SqlValue::Str).collect());
        if let Some(stage) = args.get("stageCode").and_then(Value::as_str) {
            let stage = stage.trim();
            if !stage.is_empty() && stage.len() <= 40
                && stage.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            {
                query.where_eq("stageCode", SqlValue::Str(stage.to_string()));
            }
        }
        query.order_by("stepNo", false);
        query.limit = Some(limit_of(args, 20, 30));
        let rows = self.select_rows(&query).await?;
        let nodes: Vec<Value> = rows.iter().map(|row| json!({
            "paperId": field_text(row, "paperId"),
            "stepNo": field_text(row, "stepNo"),
            "stageCode": field_text(row, "stageCode"),
            "stageName": field_text(row, "stageName"),
            "status": field_text(row, "status"),
            "submittedAt": field_text(row, "submittedAt"),
            "reviewedAt": field_text(row, "reviewedAt"),
            "comment": field_text(row, "comment"),
            "attachmentName": field_text(row, "attachmentName"),
            "version": field_text(row, "version"),
        })).collect();
        Ok(json!({ "nodes": nodes, "total": nodes.len(), "found": !nodes.is_empty() }))
    }

    /// 查询本人相关论文的评分与等级信息。
    async fn tool_my_score(&self, user: &PortalUser, _args: &Map<String, Value>) -> Result<Value, ToolError> {
        let paper_ids = self.my_paper_ids(user).await?;
        if paper_ids.is_empty() {
            return Ok(json!({ "scores": [], "total": 0, "found": false }));
        }
        let meta = self.meta(&["disScore"])
            .ok_or_else(|| ToolError::Explained("本入口暂时没有成绩信息".into()))?;
        let mut query = Query::of(meta);
        query.in_values("paperId", paper_ids.into_iter().map(SqlValue::Str).collect());
        query.order_by("paperId", false);
        query.limit = Some(20);
        let rows = self.select_rows(&query).await?;
        let scores: Vec<Value> = rows.iter().map(|row| json!({
            "paperId": field_text(row, "paperId"),
            "proposalScore": field_text(row, "proposalScore"),
            "midtermScore": field_text(row, "midtermScore"),
            "thesisScore": field_text(row, "thesisScore"),
            "defenseScore": field_text(row, "defenseScore"),
            "comprehensiveScore": field_text(row, "comprehensiveScore"),
            "grade": field_text(row, "grade"),
            "status": field_text(row, "status"),
            "scoredAt": field_text(row, "scoredAt"),
        })).collect();
        Ok(json!({ "scores": scores, "total": scores.len(), "found": !scores.is_empty() }))
    }

    /// 查询本入口公告，强制按入口过滤并限制返回条数。
    async fn tool_notice(&self, user: &PortalUser, args: &Map<String, Value>) -> Result<Value, ToolError> {
        let meta = self.meta(&["disNotice", "dissertationNotice", "portalNotice", "notice"])
            .ok_or_else(|| ToolError::Explained("本入口暂时没有可查看的公告".into()))?;
        let keyword = keyword_of(args);
        let mut query = Query::of(meta);
        query.where_eq("portal", SqlValue::Str(user.portal.clone()));
        if !keyword.is_empty() {
            query.where_value("title", OperatorType::Like, SqlValue::Str(keyword));
        }
        if meta.field("createdAt").is_some() {
            query.order_by("createdAt", true);
        } else {
            query.order_by("id", true);
        }
        query.limit = Some(limit_of(args, 10, 20));
        let rows = self.select_rows(&query).await?;
        let notices: Vec<Value> = rows.into_iter().map(Value::Object).collect();
        Ok(json!({ "notices": notices, "total": notices.len(), "found": !notices.is_empty() }))
    }

    /// 仅教师端可用：查询当前指导教师本人所带学生概况。
    async fn tool_my_students(&self, user: &PortalUser, args: &Map<String, Value>) -> Result<Value, ToolError> {
        let meta = self.meta(&["disStudent"])
            .ok_or_else(|| ToolError::Explained("本入口暂时没有学生概况信息".into()))?;
        let teacher_id = self.profile_ref(user).await?;
        let mut query = Query::of(meta);
        query.where_eq("teacherId", SqlValue::Str(teacher_id));
        let keyword = keyword_of(args);
        if !keyword.is_empty() {
            query.where_value("name", OperatorType::Like, SqlValue::Str(keyword));
        }
        query.order_by("studentNo", false);
        query.limit = Some(limit_of(args, 20, 30));
        let rows = self.select_rows(&query).await?;
        let students: Vec<Value> = rows.iter().map(|row| json!({
            "id": field_text(row, "id"),
            "name": field_text(row, "name"),
            "studentNo": field_text(row, "studentNo"),
            "gender": field_text(row, "gender"),
            "cohort": field_text(row, "cohort"),
            "status": field_text(row, "status"),
            "classId": field_text(row, "classId"),
        })).collect();
        Ok(json!({ "students": students, "total": students.len(), "found": !students.is_empty() }))
    }

    // ---- 元数据查询辅助 ----

    /// 按候选模型键顺序查找已注册元数据。
    fn meta(&self, keys: &[&str]) -> Option<&'static ModelMeta> {
        keys.iter().find_map(|key| self.services.registry.get(key))
    }

    /// 执行只读查询，数据库异常统一转为崩溃型工具失败。
    async fn select_rows(&self, query: &Query<'_>) -> Result<Vec<Map<String, Value>>, ToolError> {
        self.services.db.select_all(query).await.map_err(|_| ToolError::Crashed)
    }

    /// 按登录账号解析业务档案编号，绝不使用模型传入的归属字段。
    async fn profile_ref(&self, user: &PortalUser) -> Result<String, ToolError> {
        if !user.profile_id.is_empty() {
            return Ok(user.profile_id.clone());
        }
        let (keys, account_field) = if user.portal == "teacher" {
            (&["disTeacher"][..], "teacherNo")
        } else {
            (&["disStudent"][..], "studentNo")
        };
        let meta = self.meta(keys).ok_or_else(|| ToolError::Explained("未找到当前账号的业务档案".into()))?;
        let mut query = Query::of(meta);
        query.where_eq(account_field, SqlValue::Str(user.account.clone()));
        query.limit = Some(1);
        let rows = self.select_rows(&query).await?;
        rows.first()
            .and_then(|row| row.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .ok_or_else(|| ToolError::Explained("未找到当前账号的业务档案".into()))
    }

    /// 按登录账号与入口解析本人论文行，学生按学号与届别、教师按指导教师过滤。
    async fn my_paper_rows(&self, user: &PortalUser) -> Result<Vec<Map<String, Value>>, ToolError> {
        let meta = self.meta(&["disPaper"])
            .ok_or_else(|| ToolError::Explained("本入口暂时没有论文信息".into()))?;
        let profile = self.profile_ref(user).await?;
        let mut query = Query::of(meta);
        if user.portal == "teacher" {
            query.where_eq("teacherId", SqlValue::Str(profile));
        } else {
            query.where_eq("studentId", SqlValue::Str(profile));
            if let Some(cohort) = user.cohort {
                query.where_eq("cohort", SqlValue::Int(cohort));
            }
        }
        query.order_by("id", false);
        query.limit = Some(50);
        self.services.db.select_all(&query).await.map_err(|_| ToolError::Crashed)
    }

    /// 取本人论文主键列表，最多 30 条，供过程节点与成绩查询复用。
    async fn my_paper_ids(&self, user: &PortalUser) -> Result<Vec<String>, ToolError> {
        let rows = self.my_paper_rows(user).await?;
        Ok(rows.iter().take(30).map(|row| field_text(row, "id"))
            .filter(|id| !id.is_empty()).collect())
    }
}

/// 只读工具的业务失败分类：说明性失败如实转述，异常中断不暴露内部原因。
enum ToolError {
    /// 业务层面的说明性失败，可如实转述给用户。
    Explained(String),
    /// 查询执行异常中断，不向用户暴露内部原因。
    Crashed,
}

/// 轮次错误：区分进入模型前的业务错误与模型调用失败。
enum TurnError {
    /// 进入模型前的业务错误。
    Api(ApiError),
    /// 模型调用或供应商返回失败。
    Model(ModelFailure),
}

/// 轮次错误的构造辅助。
impl TurnError {
    /// 把业务异常包装为轮次错误。
    fn api(err: ApiError) -> Self {
        TurnError::Api(err)
    }
}

/// 构造模块未开放的业务提示。
fn unopened() -> ApiError {
    ApiError::not_implemented("智能助手暂未开放")
}

/// 会话隔离键：入口编号加用户编号，确保跨入口与跨账号均不可见。
fn session_key(user: &PortalUser) -> String {
    format!("{}:{}", user.portal, user.id)
}

/// 把入口编号映射为展示名称，非教师端统一按学生端处理。
fn portal_name(portal: &str) -> &'static str {
    if portal == "teacher" { "教师端" } else { "学生端" }
}

/// 根据入口与毕业状态生成用户侧角色标签。
fn portal_role_label(user: &PortalUser) -> &'static str {
    if user.portal == "teacher" {
        "指导教师"
    } else if user.status == "GRADUATED" {
        "已毕业学生"
    } else {
        "在读学生"
    }
}

/// 去掉可能改变模糊匹配语义的字符，防止通配符与引号进入查询条件。
fn keyword_of(args: &Map<String, Value>) -> String {
    args.get("keyword").and_then(Value::as_str).unwrap_or("")
        .chars().filter(|c| !matches!(c, '%' | '_' | '\'' | '\\'))
        .take(40).collect::<String>().trim().to_string()
}

/// 读取并裁剪分页条数，避免模型给出越界 limit。
fn limit_of(args: &Map<String, Value>, default: i64, max: i64) -> i64 {
    let raw = args.get("limit").and_then(Value::as_i64).unwrap_or(default);
    raw.clamp(1, max)
}

/// 从数据库行读取字符串、数字或布尔文本，缺失时返回空串。
fn field_text(row: &Map<String, Value>, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// 用户侧请求默认值、能力白名单与查询参数边界的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验请求缺省开放只读能力。
    #[test]
    fn portal_chat_request_defaults_allow_tools() {
        let req: PortalChatRequest = serde_json::from_str(
            r#"{"message":"我的论文进度","conversationId":"abc","allowTools":false}"#
        ).unwrap();
        assert_eq!(req.message, "我的论文进度");
        assert_eq!(req.conversation_id.as_deref(), Some("abc"));
        assert!(!req.allow_tools);
        let default: PortalChatRequest = serde_json::from_str(r#"{"message":"你好"}"#).unwrap();
        assert!(default.allow_tools);
    }

    /// 校验能力白名单仅含 portal_ 前缀且教师端额外包含所带学生查询。
    #[test]
    fn tool_whitelist_uses_only_portal_prefix_and_teacher_extra() {
        let student = portal_tools("student");
        let teacher = portal_tools("teacher");
        let student_names: Vec<&str> = student.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(student_names, vec![
            "portal_catalog", "portal_my_paper", "portal_my_progress", "portal_my_score", "portal_notice"
        ]);
        assert_eq!(teacher.len(), 6);
        assert!(teacher.iter().any(|t| t.name == "portal_my_students"));
        for tool in teacher.iter().chain(student.iter()) {
            assert!(tool.name.starts_with("portal_"));
            assert!(!tool.name.starts_with("ims_"));
            assert_eq!(tool.schema["description"], tool.description);
            assert_eq!(tool.wire(Provider::OpenAI)["function"]["name"], tool.name);
            assert_eq!(tool.wire(Provider::Anthropic)["name"], tool.name);
        }
    }

    /// 校验关键字剔除通配符与引号，limit 被限制在上界内。
    #[test]
    fn keyword_strips_wildcards_and_limit_is_bounded() {
        let args = serde_json::from_str::<Map<String, Value>>(
            r#"{"keyword":"  AI%_'算法  ","limit":99}"#
        ).unwrap();
        assert_eq!(keyword_of(&args), "AI算法");
        assert_eq!(limit_of(&args, 10, 20), 20);
        let empty = Map::new();
        assert_eq!(limit_of(&empty, 10, 20), 10);
    }
}
