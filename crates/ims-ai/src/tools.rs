//! 工具目录、权限门禁与内置业务工具。
//!
//! 每个工具的用法与参数约束直接写在自身描述与随附说明里，随工具一起按档位筛选后才送入模型；
//! 执行前必须重新加载当前账号、比对令牌版本、校验档位与业务权限，随后以该账号身份调用业务服务。
//! 绝不构造管理员身份，也不在执行模型生成期间持有数据库事务。

use crate::client::Provider;
use crate::config::ConfigService;
use crate::mcp::McpClient;
use crate::prompt;
use crate::types::{optional_object, query_params, required_str, McpServerConfig, ToolAccess, TurnAttachment};
use ims_common::util::new_id;
use ims_common::ApiError;
use ims_db::dialect_manager::dialect_impl;
use ims_db::query::SqlStatement;
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::{DataScope, LoginUser};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Instant;

/// 一轮工具循环允许的最大轮数；最后一轮不带工具定义，强制给出最终回复。
pub const MAX_TOOL_ROUNDS: usize = 8;

/// 工具来源，决定门禁强度与执行路径。
#[derive(Clone)]
pub enum ToolSource {
    /// 宿主内置能力。
    Builtin,
    /// 外部进程挂载的能力；带服务前缀，不能伪装内置名称。
    External {
        /// 服务显示名。
        server: String,
        /// 工具名前缀。
        prefix: String,
        /// 服务侧原始名称。
        remote_name: String,
        /// 子进程客户端。
        client: Arc<tokio::sync::Mutex<McpClient>>,
    },
}

/// 单个工具定义。
#[derive(Clone)]
pub struct ToolDefinition {
    /// 对外工具名。
    pub name: String,
    /// 含参数用法与约束的说明，随工具 schema 一起发送。
    pub description: String,
    /// 随工具附带的简短用法，供文字回退路径渲染能力清单。
    pub guidance: String,
    /// 参数结构描述。
    pub schema: Value,
    /// 所需最低工具权限档位。
    pub required: ToolAccess,
    /// 是否要求本轮显式授权文件写入。
    pub file_write: bool,
    /// 工具来源。
    pub source: ToolSource,
}

/// 工具定义构造与协议声明输出。
impl ToolDefinition {
    /// 构造工具定义，并把用法说明写入 schema 的描述字段。
    fn new(name: &str, description: &str, guidance: &str, schema: Value, required: ToolAccess, file_write: bool) -> Self {
        let mut schema = schema;
        if let Some(obj) = schema.as_object_mut() {
            obj.insert("description".into(), Value::String(description.to_string()));
        }
        Self {
            name: name.to_string(),
            description: description.to_string(),
            guidance: guidance.to_string(),
            schema,
            required,
            file_write,
            source: ToolSource::Builtin,
        }
    }

    /// 生成供应商协议下的工具声明；描述内已包含本工具的使用约束。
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

// ---- 档位门禁纯判定 ----
/// 宿主内置工具所需的最低档位，与现网权限矩阵一致。
pub fn required_access(name: &str) -> ToolAccess {
    match name {
        "assistant_reply" | "assistant_end" | "skill_list" | "skill_activate"
        | "ims_list_models" | "ims_model_schema" | "ims_query" | "ims_get" | "ims_stats" => ToolAccess::READ_ONLY,
        "ims_create" | "ims_upload_text_file" | "ims_attach_record_file" => ToolAccess::ADD,
        "ims_update" | "ims_update_my_avatar" => ToolAccess::ADD_EDIT,
        _ => ToolAccess::FULL,
    }
}

/// 档位门禁纯判定，返回业务语言拒绝原因；外部能力只允许全部数据范围的超级管理员在最高档位使用。
pub fn check_tier(
    access: ToolAccess,
    required: ToolAccess,
    external: bool,
    allow_file_writes: bool,
    needs_file_write: bool,
    super_all: bool,
) -> Option<String> {
    if needs_file_write && !allow_file_writes {
        return Some("本轮未授权文件写入，操作已拦截".to_string());
    }
    if external {
        if access != ToolAccess::FULL || !super_all {
            return Some("外部服务仅允许全部数据范围的超级管理员在所有权限下使用".to_string());
        }
        return None;
    }
    if !access.allows(required) {
        return Some(format!(
            "操作已拦截。当前 AI 权限为「{}」，此操作需要「{}」",
            access.label(),
            required.label()
        ));
    }
    None
}

// ---- 执行结果与文字协议意图 ----
/// 工具执行结果；区分「正常执行但业务失败」与「执行中断或超时」。
#[derive(Debug, Clone)]
pub struct ToolOutcome {
    /// 是否成功。
    pub ok: bool,
    /// 供界面与模型查看的结果对象。
    pub result: Value,
    /// 权限拒绝标记。
    pub code: Option<String>,
    /// 执行本身异常中断或超时。
    pub crashed: bool,
}

/// 工具结果的四种构造方式与审计、回填文本输出。
impl ToolOutcome {
    /// 成功结果。
    pub fn success(value: Value) -> Self {
        Self { ok: true, result: value, code: None, crashed: false }
    }

    /// 正常执行但返回业务说明性失败，模型应把说明转述给用户。
    pub fn explained(error: impl Into<String>) -> Self {
        Self { ok: false, result: json!({ "error": error.into() }), code: None, crashed: false }
    }

    /// 档位或权限拒绝。
    pub fn denied(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            result: json!({ "code": "tool_permission_denied", "error": error.into() }),
            code: Some("tool_permission_denied".to_string()),
            crashed: false,
        }
    }

    /// 工具执行中断或超时的业务级失败，不编造结果。
    pub fn crashed() -> Self {
        Self {
            ok: false,
            result: json!({ "error": "工具执行失败，请稍后重试" }),
            code: None,
            crashed: true,
        }
    }

    /// 界面事件使用的审计对象。
    pub fn audit(&self, name: &str, arguments: &str) -> Value {
        let mut result = match &self.code {
            Some(code) => json!({ "ok": false, "code": code, "error": self.result.get("error").and_then(Value::as_str).unwrap_or("") }),
            None => json!({ "ok": self.ok, "result": self.result }),
        };
        if self.ok {
            result = json!({ "ok": true, "result": self.result });
        }
        json!({ "name": name, "arguments": arguments, "result": result })
    }

    /// 回填给模型的结果文本。
    pub fn feedback(&self) -> String {
        if self.ok {
            self.result.to_string()
        } else if self.crashed {
            json!({ "ok": false, "error": "工具执行失败，请稍后重试" }).to_string()
        } else {
            json!({ "ok": false, "error": self.result.get("error").and_then(Value::as_str).unwrap_or("操作未能完成") }).to_string()
        }
    }
}

/// 文字回退协议中的操作意图。
#[derive(Debug, Clone, PartialEq)]
pub enum JsonToolIntent {
    /// 执行指定工具。
    Invoke { name: String, arguments: Value },
    /// 先获取该工具的用法说明。
    LoadSkill { name: String },
}

/// 解析正文中的操作意图；只接受完整独立的操作对象，不把普通回复或数据误认为操作请求。
pub fn parse_json_tool_intents(text: &str) -> Vec<JsonToolIntent> {
    let trimmed = text.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return Vec::new();
    }
    let Ok(root) = serde_json::from_str::<Value>(trimmed) else { return Vec::new() };
    let Some(obj) = root.as_object() else { return Vec::new() };
    let list: Vec<Value> = if let Some(Value::Array(items)) = obj.get("tool_calls") {
        items.clone()
    } else if let Some(single @ Value::Object(_)) = obj.get("tool_call") {
        vec![single.clone()]
    } else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in list {
        let Some(entry) = item.as_object() else { continue };
        let name = entry.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if name.is_empty() {
            continue;
        }
        let action = entry.get("action").and_then(Value::as_str).unwrap_or("invoke");
        if action == "load_skill" {
            out.push(JsonToolIntent::LoadSkill { name });
        } else if action == "invoke" {
            let arguments = entry.get("arguments").cloned().unwrap_or_else(|| json!({}));
            out.push(JsonToolIntent::Invoke { name, arguments });
        }
    }
    out
}

// ---- 工具上下文与目录 ----
/// 工具调用上下文，仅在门禁通过后才进入业务执行。
pub struct ToolContext<'a> {
    /// 实时加载的当前账号。
    pub user: LoginUser,
    /// 工具参数。
    pub args: Value,
    /// 客户端地址。
    pub ip: &'a str,
    /// 本轮上传的附件。
    pub attachments: &'a HashMap<String, TurnAttachment>,
    /// 已加载的操作手册。
    pub manuals: &'a Arc<parking_lot::Mutex<crate::skill::ManualSet>>,
    /// 文件服务。
    pub files: &'a Arc<ims_core::FileService>,
}

/// 构建 11 个内置业务工具及 4 个宿主辅助工具，每项用法写在自身说明中。
pub fn builtin_tools() -> Vec<ToolDefinition> {
    vec![
        // ---- 宿主辅助工具：阶段回复、结束与手册切换 ----
        ToolDefinition::new(
            "assistant_reply",
            "向用户发送一条阶段回复并继续当前工作，不结束本轮。参数 text 为必填的非空回复文字；不要与最终回复重复。",
            "发送阶段回复并继续处理",
            json!({"type":"object","properties":{"text":{"type":"string","minLength":1}},"required":["text"],"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        ToolDefinition::new(
            "assistant_end",
            "在任务完成或需要用户补充信息时结束本轮；不传任何参数，调用前应先发送最终回复。",
            "结束本轮对话",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        ToolDefinition::new(
            "skill_list",
            "列出当前已加载的操作手册名称；不传参数。",
            "查看可用的操作手册",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        ToolDefinition::new(
            "skill_activate",
            "按名称激活已加载的操作手册，传入空名称可取消激活；只能使用 skill_list 返回的名称。参数 name 为必填字符串，最大 64 字。",
            "切换当前使用的操作手册",
            json!({"type":"object","properties":{"name":{"type":"string","maxLength":64}},"required":["name"],"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        // ---- 只读业务查询工具 ----
        ToolDefinition::new(
            "ims_list_models",
            "列出当前账号有权查看的业务对象名称与标识；不传参数。新增或修改记录前可用它确认对象标识。",
            "查看可访问的业务对象",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        ToolDefinition::new(
            "ims_model_schema",
            "获取指定业务对象的字段定义、必填项与可选值。参数 model 为必填的业务对象标识，应来自 ims_list_models；修改或新增前必须先调用。",
            "查看业务对象的字段结构",
            json!({"type":"object","properties":{"model":{"type":"string"}},"required":["model"],"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        ToolDefinition::new(
            "ims_query",
            "分页查询业务记录，结果只含当前账号可见的数据。参数 model 必填；keyword 可选，用于按关键字筛选；page 从 1 开始；size 为 1–50。",
            "分页查询业务记录",
            json!({"type":"object","properties":{"model":{"type":"string"},"keyword":{"type":"string"},"page":{"type":"integer","minimum":1},"size":{"type":"integer","minimum":1,"maximum":50}},"required":["model"],"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        ToolDefinition::new(
            "ims_get",
            "按主键读取一条业务记录。参数 model 与 id 均为必填；id 必须是字符串形式的真实主键，不得编造，查不到时如实说明。",
            "按主键读取单条记录",
            json!({"type":"object","properties":{"model":{"type":"string"},"id":{"type":"string","description":"记录主键"}},"required":["model","id"],"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        ToolDefinition::new(
            "ims_stats",
            "统计当前账号在各业务对象中可见的记录条数；不传参数，仅作汇总，不替代分页查询。",
            "统计各业务对象可见条数",
            json!({"type":"object","properties":{},"additionalProperties":false}),
            ToolAccess::READ_ONLY, false,
        ),
        // ---- 写入与文件工具 ----
        ToolDefinition::new(
            "ims_create",
            "新增一条业务记录。参数 model 必填，values 为必填的字段对象，字段名必须来自 ims_model_schema；仅传入有权限写入的字段，新增后应回读确认。",
            "新增业务记录",
            json!({"type":"object","properties":{"model":{"type":"string"},"values":{"type":"object"}},"required":["model","values"],"additionalProperties":false}),
            ToolAccess::ADD, false,
        ),
        ToolDefinition::new(
            "ims_upload_text_file",
            "把用户明确要求保存的文字内容生成当前账号私有的下载文件。参数 name 与 text 必填，text 须为 1–65536 字节的纯文本；本轮须开启文件写入。",
            "生成私有文本文件",
            json!({"type":"object","properties":{"name":{"type":"string"},"text":{"type":"string"}},"required":["name","text"],"additionalProperties":false}),
            ToolAccess::ADD, true,
        ),
        ToolDefinition::new(
            "ims_attach_record_file",
            "把本轮上传的附件关联到指定工单或资产，并可同时更新记录字段。参数 model 仅可为 ticket 或 asset，recordId、fileId 必填；fileId 必须来自本轮附件；传入非空 values 时需「可添加编辑」档位且本轮开启文件写入。",
            "关联本轮附件到工单或资产",
            json!({"type":"object","properties":{"model":{"type":"string","enum":["ticket","asset"]},"recordId":{"type":"string"},"fileId":{"type":"string"},"values":{"type":"object"}},"required":["model","recordId","fileId"],"additionalProperties":false}),
            ToolAccess::ADD, true,
        ),
        // ---- 修改与删除工具 ----
        ToolDefinition::new(
            "ims_update",
            "按主键修改业务记录，只更新 values 中出现的字段。参数 model、id、values 必填；字段名须来自 ims_model_schema，修改前应确认记录存在且有编辑权限，改完应回读确认。",
            "按主键修改业务记录",
            json!({"type":"object","properties":{"model":{"type":"string"},"id":{"type":"string","description":"记录主键"},"values":{"type":"object"}},"required":["model","id","values"],"additionalProperties":false}),
            ToolAccess::ADD_EDIT, false,
        ),
        ToolDefinition::new(
            "ims_update_my_avatar",
            "使用本轮上传的图片更新当前账号头像。参数 id 必填，指向本轮 5MB 以内的 PNG、JPEG、WebP 或 GIF 图片；本轮须开启文件写入。",
            "更新当前账号头像",
            json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}),
            ToolAccess::ADD_EDIT, true,
        ),
        ToolDefinition::new(
            "ims_delete",
            "按主键删除一条业务记录。参数 model 与 id 必填；必须在用户二次确认且当前账号具备删除权限后才可调用，需「所有权限」档位，删除操作不可撤销。",
            "按主键删除业务记录",
            json!({"type":"object","properties":{"model":{"type":"string"},"id":{"type":"string","description":"记录主键"}},"required":["model","id"],"additionalProperties":false}),
            ToolAccess::FULL, false,
        ),
    ]
}

/// 按当前档位与模型配置筛选可见工具，外部能力仅在最高档位且全部数据范围超级管理员下挂载。
pub async fn visible_tools(
    access: ToolAccess,
    external_enabled: bool,
    external_clients: &[(McpServerConfig, Arc<tokio::sync::Mutex<McpClient>>)],
) -> Vec<ToolDefinition> {
    let mut out: Vec<ToolDefinition> = builtin_tools().into_iter()
        .filter(|tool| access.allows(tool.required))
        .collect();
    if !external_enabled {
        return out;
    }
    let mut names: std::collections::BTreeSet<String> = out.iter().map(|t| t.name.clone()).collect();
    for (config, client) in external_clients {
        let prefix = config.prefix.clone();
        let tools_snapshot = client.lock().await.tools().to_vec();
        for item in tools_snapshot {
            let exposed = format!("{}_{}", prefix, item.remote_name);
            if !is_tool_name(&exposed) || !names.insert(exposed.clone()) {
                continue;
            }
            let description = if item.description.trim().is_empty() {
                format!("{} 提供的外部能力 {}", config.name, item.remote_name)
            } else {
                item.description.clone()
            };
            out.push(ToolDefinition {
                name: exposed,
                guidance: format!("{}：{}", config.name, description.chars().take(80).collect::<String>()),
                description,
                schema: item.input_schema,
                required: ToolAccess::FULL,
                file_write: false,
                source: ToolSource::External {
                    server: config.name.clone(),
                    prefix: prefix.clone(),
                    remote_name: item.remote_name,
                    client: client.clone(),
                },
            });
        }
    }
    out
}

/// 校验工具名合法性（字母、数字、下划线，首字符为字母）。
pub fn is_tool_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() => chars.all(|c| c.is_ascii_alphanumeric() || c == '_'),
        _ => false,
    }
}

/// 把可见工具集合渲染为随工具一起生效的能力简表。
pub fn catalog_for(tools: &[ToolDefinition]) -> String {
    let pairs: Vec<(String, String)> = tools.iter().map(|t| (t.name.clone(), t.guidance.clone())).collect();
    prompt::render_tool_catalog(&pairs)
}

// ---- 执行门禁与分发 ----
/// 工具执行门禁与业务分发。
pub struct ToolGate<'a> {
    /// 业务服务集合。
    pub services: Arc<ims_core::AppServices>,
    /// 配置服务。
    pub config: &'a ConfigService,
    /// 会话所属账号。
    pub owner_id: String,
    /// 会话创建时的令牌版本。
    pub token_version: i64,
    /// 本次使用的模型主键。
    pub model_id: String,
    /// 本轮档位。
    pub access: ToolAccess,
    /// 本轮文件写入授权。
    pub allow_file_writes: bool,
    /// 本轮附件。
    pub attachments: HashMap<String, TurnAttachment>,
    /// 操作手册集合。
    pub manuals: Arc<parking_lot::Mutex<crate::skill::ManualSet>>,
    /// 客户端地址。
    pub ip: String,
    /// 会话创建时的配置版本。
    pub config_version: u64,
}

/// 工具执行前的实时重验、审计与业务分发。
impl<'a> ToolGate<'a> {
    /// 记录伪装或不在当前档位可见集合内的工具名，便于事后排查越权尝试。
    pub async fn audit_unknown_tool(&self, name: &str, arguments: &str) {
        let user = self.reload_user().await.ok();
        self.services.audit.record_async(
            user.as_ref(), "调用工具", "智能助手", Some(name),
            &format!("{} | tool_permission_denied | {}", name, crate::vault::redact(arguments)),
            0, false, &self.ip,
        );
    }

    /// 门禁通过后执行单个工具：重新加载账号与模型、校验档位和业务权限，再分发并记录审计。
    pub async fn execute(&self, tool: &ToolDefinition, args: &Value) -> ToolOutcome {
        let started = Instant::now();
        let arguments = args.to_string();
        // ---- 每次执行前重新加载账号与配置 ----
        let current = match self.reload_user().await {
            Ok(user) => user,
            Err(err) => return self.audit_and_return(tool, &arguments, None, ToolOutcome::denied(err.message), started),
        };
        if let Err(err) = self.check_model(&current).await {
            return self.audit_and_return(tool, &arguments, Some(&current), ToolOutcome::denied(err.message), started);
        }
        let is_external = matches!(tool.source, ToolSource::External { .. });
        let super_all = current.reaches(ims_common::ModelPermission::SUPER_ADMIN)
            && current.data_scope == DataScope::ALL;
        let mut required = tool.required;
        if tool.name == "ims_attach_record_file" {
            if let Ok(obj) = crate::types::as_object(args) {
                if matches!(obj.get("values"), Some(Value::Object(v)) if !v.is_empty()) {
                    required = ToolAccess::ADD_EDIT;
                }
            }
        }
        // ---- 档位、文件写入与模型授权门禁 ----
        if let Some(denial) = check_tier(
            self.access, required, is_external, self.allow_file_writes, tool.file_write, super_all,
        ) {
            return self.audit_and_return(tool, &arguments, Some(&current), ToolOutcome::denied(denial), started);
        }
        let parsed = match crate::types::as_object(args) {
            Ok(obj) => obj,
            Err(err) => return self.audit_and_return(tool, &arguments, Some(&current), ToolOutcome::explained(err), started),
        };
        let ctx = ToolContext {
            user: current.clone(),
            args: Value::Object(parsed.clone()),
            ip: &self.ip,
            attachments: &self.attachments,
            manuals: &self.manuals,
            files: &self.services.files,
        };
        // ---- 按工具来源分发到内置或外部实现 ----
        let outcome = match &tool.source {
            ToolSource::Builtin => match execute_builtin(self, &ctx, &tool.name, parsed).await {
                Ok(value) => ToolOutcome::success(value),
                Err(error) => ToolOutcome::explained(error),
            },
            ToolSource::External { client, remote_name, .. } => {
                let call = client.lock().await.call(remote_name, Value::Object(parsed.clone())).await;
                match call {
                    Ok(result) => {
                        let failed = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
                        if failed {
                            let message = result.get("content").and_then(Value::as_str)
                                .or_else(|| result.get("error").and_then(Value::as_str))
                                .unwrap_or("外部操作未能完成");
                            ToolOutcome::explained(message)
                        } else {
                            ToolOutcome::success(result)
                        }
                    }
                    Err(_) => ToolOutcome::crashed(),
                }
            }
        };
        self.audit_and_return(tool, &arguments, Some(&current), outcome, started)
    }

    /// 重新加载账号并比对令牌版本，防止撤权或登录失效后继续执行。
    async fn reload_user(&self) -> Result<LoginUser, ApiError> {
        let current = self.services.auth.load(&self.owner_id).await?;
        if current.token_version != self.token_version {
            return Err(ApiError::forbidden("登录状态已失效，请重新登录"));
        }
        if !current.has("ai:use") {
            return Err(ApiError::forbidden("当前账号没有使用智能助手的权限"));
        }
        Ok(current)
    }

    /// 校验模型仍启用、密钥范围命中、版本一致且允许的档位未变化。
    async fn check_model(&self, user: &LoginUser) -> Result<(), ApiError> {
        let model = self.config.model(&self.model_id).await?;
        if !self.config.can_use(&model, user) {
            return Err(ApiError::forbidden("没有使用该 AI 模型的权限"));
        }
        self.config.require_tool_access(&model, self.access)?;
        Ok(())
    }

    /// 按业务口径记录工具审计，并在档位拒绝时带 `tool_permission_denied` 标记。
    fn audit_and_return(
        &self,
        tool: &ToolDefinition,
        arguments: &str,
        user: Option<&LoginUser>,
        outcome: ToolOutcome,
        started: Instant,
    ) -> ToolOutcome {
        let detail = if let Some(code) = &outcome.code {
            format!("{} | {} | {}", tool.name, code, crate::vault::redact(arguments))
        } else {
            format!("{} | {}", tool.name, crate::vault::redact(arguments))
        };
        self.services.audit.record_async(
            user, "调用工具", "智能助手", Some(&tool.name), &detail,
            started.elapsed().as_millis() as i64, outcome.ok, &self.ip,
        );
        outcome
    }
}

// ---- 内置工具分发 ----
/// 执行内置工具；仅使用实时加载的 `ctx.user`，绝不构造管理员身份。
async fn execute_builtin(
    gate: &ToolGate<'_>,
    ctx: &ToolContext<'_>,
    name: &str,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let services = &gate.services;
    let user = &ctx.user;
    let ip = ctx.ip;
    match name {
        // ---- 宿主辅助与手册工具 ----
        "assistant_reply" => required_str(args, "text").map(|text| json!({ "text": text })),
        "assistant_end" => Ok(json!({ "ended": true })),
        "skill_list" => {
            let names = ctx.manuals.lock().names.clone();
            Ok(Value::Array(names.into_iter().map(Value::String).collect()))
        }
        "skill_activate" => {
            let target = required_str(args, "name")?;
            ctx.manuals.lock().activate(&target).map(|_| json!({ "active": target }))
        }
        // ---- 只读业务查询 ----
        "ims_list_models" => services.meta.nav(user).await
            .map(Value::Array)
            .map_err(biz_error),
        "ims_model_schema" => {
            let model = required_str(args, "model")?;
            services.meta.schema(user, &model).await.map_err(biz_error)
        }
        "ims_query" => {
            let model = required_str(args, "model")?;
            let params = query_params(args);
            services.crud.page(user, &model, &params).await
                .map(|page| serde_json::to_value(page).unwrap_or(Value::Null))
                .map_err(biz_error)
        }
        "ims_get" => {
            let model = required_str(args, "model")?;
            let id = required_str(args, "id")?;
            services.crud.get(user, &model, &id).await.map_err(biz_error)
        }
        "ims_stats" => {
            let mut counts = BTreeMap::new();
            for item in services.meta.nav(user).await.map_err(biz_error)? {
                if let Some(key) = item.get("key").and_then(Value::as_str) {
                    counts.insert(key.to_string(), services.crud.count(user, key).await.map_err(biz_error)?);
                }
            }
            Ok(serde_json::to_value(counts).unwrap_or(Value::Null))
        }
        // ---- 写入与文件工具 ----
        "ims_create" => {
            let model = required_str(args, "model")?;
            let values = optional_object(args, "values")?;
            services.crud.create(user, &model, &values, ip).await.map_err(biz_error)
        }
        "ims_update" => {
            let model = required_str(args, "model")?;
            let id = required_str(args, "id")?;
            let values = optional_object(args, "values")?;
            if values.is_empty() {
                return Err("请提供要修改的字段".to_string());
            }
            services.crud.update(user, &model, &id, &values, ip).await.map_err(biz_error)
        }
        "ims_delete" => {
            let model = required_str(args, "model")?;
            let id = required_str(args, "id")?;
            services.crud.delete(user, &model, &id, ip).await.map_err(biz_error)?;
            Ok(json!({ "deleted": true }))
        }
        "ims_upload_text_file" => {
            let name = required_str(args, "name")?;
            let text = required_str(args, "text")?;
            let bytes = text.as_bytes();
            if bytes.is_empty() || bytes.len() > 65536 {
                return Err("文本文件须为 1–65536 字节".to_string());
            }
            services.files.store(user, &name, "text/plain", bytes, true, ip).await
                .map(|f| json!({ "id": f.id, "name": f.name, "contentType": f.content_type, "size": f.size, "url": f.url }))
                .map_err(biz_error)
        }
        "ims_attach_record_file" => attach_record_file(gate, ctx, args).await,
        "ims_update_my_avatar" => update_my_avatar(gate, ctx, args).await,
        _ => Err("当前没有这项操作能力".to_string()),
    }
}

/// 将本轮私有附件关联到工单或资产，并按需更新已授权的记录字段。
async fn attach_record_file(
    gate: &ToolGate<'_>,
    ctx: &ToolContext<'_>,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    // ---- 参数校验与记录编辑权限 ----
    let model = required_str(args, "model")?;
    if model != "ticket" && model != "asset" {
        return Err("目前支持关联工单和资产的附件".to_string());
    }
    let record_id = required_str(args, "recordId")?;
    let file_id = required_str(args, "fileId")?;
    let values = optional_object(args, "values")?;
    let file = ctx.attachments.get(&file_id)
        .ok_or_else(|| "请选择本轮上传的附件".to_string())?;
    gate.services.crud.require_editable_record(&ctx.user, &model, &record_id)
        .await.map_err(biz_error)?;
    if !values.is_empty() {
        gate.services.crud.update(&ctx.user, &model, &record_id, &values, ctx.ip)
            .await.map_err(biz_error)?;
    }
    // ---- 读取附件元数据 ----
    let file_meta = gate.services.registry.get("sysFile").ok_or_else(|| "附件信息暂不可用".to_string())?;
    let columns = ["name", "contentType", "size"]
        .iter().map(|field| file_meta.field(field).map(|f| f.column))
        .collect::<Option<Vec<_>>>().ok_or_else(|| "附件信息暂不可用".to_string())?;
    let dialect = gate.services.db.dialect();
    let impl_ = dialect_impl(dialect);
    let columns = columns.iter().map(|column| impl_.quote(column)).collect::<Vec<_>>().join(", ");
    let sql = sql::render(
        dialect,
        "select_rows",
        &json!({
            "columns": columns,
            "from": impl_.quote(file_meta.table),
            "joins": Vec::<String>::new(),
            "where": format!("{} = {}", impl_.quote(file_meta.id_column()), impl_.placeholder(1)),
        }),
    )
    .map_err(|_| "附件信息暂不可用".to_string())?;
    let stmt = SqlStatement {
        sql,
        params: vec![SqlValue::Str(file_id.clone())],
    };
    let rows = gate.services.db.query(&stmt).await.map_err(|_| "附件信息暂不可用".to_string())?;
    let first = rows.first().ok_or_else(|| "附件不存在或已被删除".to_string())?;
    let name = first.first().map(|v| v.as_text()).unwrap_or_else(|| file.name.clone());
    let content_type = first.get(1).map(|v| v.as_text()).unwrap_or_else(|| file.content_type.clone());
    let size = first.get(2).and_then(|v| v.as_text().parse::<i64>().ok()).unwrap_or(file.data.len() as i64);

    // ---- 写入关联记录与审计 ----
    let link_meta = gate.services.registry.get("recordAttachment").ok_or_else(|| "暂时无法关联附件".to_string())?;
    let link_id = new_id();
    let mut row = Map::new();
    row.insert("id".into(), Value::String(link_id.clone()));
    row.insert("fileId".into(), Value::String(file_id.clone()));
    match model.as_str() {
        "ticket" => { row.insert("ticketId".into(), Value::String(record_id.clone())); }
        _ => { row.insert("assetId".into(), Value::String(record_id.clone())); }
    }
    row.insert("name".into(), Value::String(name.clone()));
    row.insert("contentType".into(), Value::String(content_type.clone()));
    row.insert("size".into(), Value::Number(size.into()));
    let mut tx = gate.services.db.begin().await.map_err(|_| "暂时无法关联附件".to_string())?;
    gate.services.db.insert(&mut tx, link_meta, &row).await.map_err(|_| "无法保存附件关联".to_string())?;
    gate.services.audit.record_tx(
        &mut tx, Some(&ctx.user), "关联", "业务附件", Some(&link_id),
        &format!("{}：{}", model, record_id), 0, true, ctx.ip,
    ).await;
    tx.commit().await.map_err(|_| "无法保存附件关联".to_string())?;
    Ok(json!({
        "id": link_id,
        "fileId": file_id,
        "name": name,
        "contentType": content_type,
        "size": size,
        "model": model,
        "recordId": record_id,
        "url": format!("/api/files/{}/download", file_id)
    }))
}

/// 使用本轮上传的图片更新当前账号头像。
async fn update_my_avatar(
    _gate: &ToolGate<'_>,
    ctx: &ToolContext<'_>,
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let id = required_str(args, "id")?;
    let file = ctx.attachments.get(&id).ok_or_else(|| "请选择本轮上传的图片".to_string())?;
    /// 允许作为头像上传的图片内容类型。
    const IMAGES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
    if !IMAGES.contains(&file.content_type.as_str()) || file.data.len() > 5 * 1024 * 1024 {
        return Err("请选择本轮 5MB 以内的 PNG、JPEG、WebP 或 GIF 图片".to_string());
    }
    let url = ctx.files.upload_avatar(&ctx.user, &file.name, &file.content_type, &file.data, ctx.ip)
        .await.map_err(biz_error)?;
    Ok(json!({ "avatar": url }))
}

/// 把业务异常收敛为面向模型与用户的提示文本。
fn biz_error(err: ApiError) -> String {
    err.message
}

/// 工具目录、档位门禁、文字协议解析与审计的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验内置工具名称、档位与参数说明完整且一致。
    #[test]
    fn builtin_tools_have_exact_names_tiers_and_usage() {
        let tools = builtin_tools();
        let expected = [
            ("ims_list_models", ToolAccess::READ_ONLY),
            ("ims_model_schema", ToolAccess::READ_ONLY),
            ("ims_query", ToolAccess::READ_ONLY),
            ("ims_get", ToolAccess::READ_ONLY),
            ("ims_stats", ToolAccess::READ_ONLY),
            ("ims_create", ToolAccess::ADD),
            ("ims_upload_text_file", ToolAccess::ADD),
            ("ims_attach_record_file", ToolAccess::ADD),
            ("ims_update", ToolAccess::ADD_EDIT),
            ("ims_update_my_avatar", ToolAccess::ADD_EDIT),
            ("ims_delete", ToolAccess::FULL),
        ];
        for (name, tier) in expected {
            let tool = tools.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("缺少工具 {}", name));
            assert_eq!(tool.required, tier);
            assert!(tool.description.len() > 20);
            assert_eq!(tool.schema["description"], tool.description);
            assert!(!tool.guidance.is_empty());
        }
        assert_eq!(tools.len(), 15);
    }

    /// 校验只读、新增、编辑、最高档位及文件写入门禁边界。
    #[test]
    fn tiers_gate_read_add_edit_full_and_file_writes() {
        assert!(check_tier(ToolAccess::READ_ONLY, ToolAccess::READ_ONLY, false, false, false, false).is_none());
        assert!(check_tier(ToolAccess::READ_ONLY, ToolAccess::ADD, false, false, false, false).is_some());
        assert!(check_tier(ToolAccess::ADD, ToolAccess::ADD, false, false, false, false).is_none());
        assert!(check_tier(ToolAccess::ADD, ToolAccess::ADD, false, false, true, false).is_some());
        assert!(check_tier(ToolAccess::ADD, ToolAccess::ADD, false, true, true, false).is_none());
        assert!(check_tier(ToolAccess::ADD_EDIT, ToolAccess::ADD_EDIT, false, false, false, false).is_none());
        assert!(check_tier(ToolAccess::FULL, ToolAccess::FULL, true, false, false, false).is_some());
        assert!(check_tier(ToolAccess::FULL, ToolAccess::FULL, true, false, false, true).is_none());
        let denial = check_tier(ToolAccess::READ_ONLY, ToolAccess::FULL, false, false, false, false).unwrap();
        assert!(denial.contains("仅读取"));
        assert!(denial.contains("所有权限"));
    }

    /// 校验可见工具随档位过滤，能力简表不含隐藏工具。
    #[tokio::test]
    async fn visible_tools_follow_tier_and_no_stale_guidance() {
        let read_only = visible_tools(ToolAccess::READ_ONLY, false, &[]).await;
        assert!(!read_only.iter().any(|t| t.name == "ims_create"));
        assert!(catalog_for(&read_only).contains("ims_query"));
        assert!(!catalog_for(&read_only).contains("ims_delete"));
        let full = visible_tools(ToolAccess::FULL, false, &[]).await;
        assert!(full.iter().any(|t| t.name == "ims_delete"));
    }

    /// 校验只解析完整独立的操作对象，普通文本与数据不误判。
    #[test]
    fn parses_json_protocol_intents() {
        let text = r#"{"tool_calls":[{"action":"load_skill","name":"ims_query"},{"action":"invoke","name":"ims_get","arguments":{"model":"ticket","id":"abc"}}]}"#;
        let intents = parse_json_tool_intents(text);
        assert_eq!(intents.len(), 2);
        assert_eq!(intents[0], JsonToolIntent::LoadSkill { name: "ims_query".into() });
        assert_eq!(intents[1], JsonToolIntent::Invoke {
            name: "ims_get".into(),
            arguments: json!({"model": "ticket", "id": "abc"}),
        });
        assert!(parse_json_tool_intents("这是一段普通说明").is_empty());
        assert!(parse_json_tool_intents(r#"{"rows":[1,2]}"#).is_empty());
    }

    /// 校验业务失败、权限拒绝与执行崩溃在审计和回填中的区分。
    #[test]
    fn audit_separates_explained_failure_from_crash() {
        let explained = ToolOutcome::explained("没有查看「员工」的权限");
        assert!(!explained.crashed);
        assert!(explained.feedback().contains("没有查看「员工」的权限"));
        assert!(explained.feedback().contains(r#""ok":false"#));
        let crashed = ToolOutcome::crashed();
        assert!(crashed.crashed);
        assert!(crashed.feedback().contains("工具执行失败"));
        let denied = ToolOutcome::denied("操作已拦截");
        assert_eq!(denied.code.as_deref(), Some("tool_permission_denied"));
        assert_eq!(denied.audit("ims_create", "{}")["result"]["code"], "tool_permission_denied");
    }

    /// 校验工具名仅含字母数字下划线且以字母开头。
    #[test]
    fn tool_names_are_safe() {
        assert!(is_tool_name("demo_ping"));
        assert!(is_tool_name("ims_create"));
        assert!(!is_tool_name("demo-ims_create"));
        assert!(!is_tool_name("a-b"));
    }
}
