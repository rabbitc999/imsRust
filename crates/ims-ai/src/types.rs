//! 智能助手的领域类型：工具档位、密钥使用范围、模型配置与协议消息。
//!
//! 这里只保存纯数据结构，不接触数据库与网络；对外文案均使用业务语言，
//! 不包含实现技术名词，以免经接口返回给浏览器。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

// ---- 工具权限档位 ----

/// 累积式工具权限档位，与业务模型中的档位选项顺序一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[allow(non_camel_case_types)]
pub enum ToolAccess {
    /// 仅读取。
    READ_ONLY,
    /// 可添加。
    ADD,
    /// 可添加编辑。
    ADD_EDIT,
    /// 所有权限。
    FULL,
}

/// 工具档位的解析、展示名称与累积包含关系判定。
impl ToolAccess {
    /// 解析配置中的档位常量名，未知值按最窄的「仅读取」处理。
    pub fn parse(raw: Option<&str>) -> Self {
        match raw {
            Some("ADD") => ToolAccess::ADD,
            Some("ADD_EDIT") => ToolAccess::ADD_EDIT,
            Some("FULL") => ToolAccess::FULL,
            _ => ToolAccess::READ_ONLY,
        }
    }

    /// 档位常量名。
    pub fn as_str(self) -> &'static str {
        match self {
            ToolAccess::READ_ONLY => "READ_ONLY",
            ToolAccess::ADD => "ADD",
            ToolAccess::ADD_EDIT => "ADD_EDIT",
            ToolAccess::FULL => "FULL",
        }
    }

    /// 界面显示的业务名称。
    pub fn label(self) -> &'static str {
        match self {
            ToolAccess::READ_ONLY => "仅读取",
            ToolAccess::ADD => "可添加",
            ToolAccess::ADD_EDIT => "可添加编辑",
            ToolAccess::FULL => "所有权限",
        }
    }

    /// 当前档位是否覆盖所需档位。
    pub fn allows(self, required: ToolAccess) -> bool {
        self >= required
    }
}

// ---- 密钥使用范围 ----

/// 密钥授权模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessMode {
    /// 全部账号可用。
    ALL,
    /// 仅名单内账号可用。
    ALLOW,
    /// 名单内账号不可用。
    DENY,
}

/// 密钥使用范围：部门与账号任一命中即视为选中。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyAccess {
    /// 授权模式。
    pub mode: AccessMode,
    /// 选中的部门。
    #[serde(default)]
    pub department_ids: Vec<String>,
    /// 选中的员工账号。
    #[serde(default)]
    pub user_ids: Vec<String>,
}

/// 密钥使用范围的默认值、命中判定与容错解析。
impl KeyAccess {
    /// 默认全部账号可用。
    pub fn all() -> Self {
        Self { mode: AccessMode::ALL, department_ids: Vec::new(), user_ids: Vec::new() }
    }

    /// 判断指定用户是否命中该密钥的使用范围。
    pub fn permits(&self, user_id: &str, dept_id: Option<&str>) -> bool {
        let selected = self.user_ids.iter().any(|id| id == user_id)
            || dept_id.is_some_and(|dept| self.department_ids.iter().any(|id| id == dept));
        match self.mode {
            AccessMode::ALL => true,
            AccessMode::ALLOW => selected,
            AccessMode::DENY => !selected,
        }
    }

    /// 解析数据库中保存的范围文本；无效内容按「仅名单且名单为空」处理，默认拒绝。
    pub fn parse(raw: Option<&str>) -> Self {
        let Some(raw) = raw else { return Self::all() };
        match serde_json::from_str::<KeyAccess>(raw) {
            Ok(access) => access,
            Err(_) => Self { mode: AccessMode::ALLOW, department_ids: Vec::new(), user_ids: Vec::new() },
        }
    }
}

// ---- 模型配置 ----

/// 从配置表读取的单个模型定义，密钥密文仅在内存中流转。
#[derive(Debug, Clone)]
pub struct ModelConfig {
    /// 配置主键。
    pub id: String,
    /// 显示名称。
    pub name: String,
    /// 供应商侧模型标识。
    pub model_id: String,
    /// 协议类型：`openai` 或 `anthropic`。
    pub provider: String,
    /// 服务地址。
    pub base_url: String,
    /// 加密后的密钥文本。
    pub encrypted_key: Option<String>,
    /// 密钥名称。
    pub key_name: String,
    /// 密钥使用范围。
    pub key_access: KeyAccess,
    /// 配置版本号，用于作废旧会话。
    pub revision: String,
    /// 是否启用。
    pub enabled: bool,
    /// 是否支持图片输入。
    pub vision: bool,
    /// 是否允许调用工具。
    pub allow_tools: bool,
    /// 工具权限上限。
    pub max_tool_access: ToolAccess,
    /// 可用最低用户等级。
    pub min_level: i32,
}

/// 模型配置对外视图：管理页保留范围元数据，对话页只给必要能力位。
impl ModelConfig {
    /// 输出给管理页的视图，绝不返回密钥或密文。
    pub fn view(&self) -> Value {
        serde_json::json!({
            "id": self.id,
            "name": self.name,
            "modelId": self.model_id,
            "provider": self.provider,
            "baseUrl": self.base_url,
            "enabled": self.enabled,
            "vision": self.vision,
            "allowTools": self.allow_tools,
            "maxToolAccess": self.max_tool_access.as_str(),
            "minLevel": self.min_level,
            "hasKey": self.encrypted_key.is_some(),
            "keyName": if self.key_name.is_empty() { "默认密钥" } else { &self.key_name },
            "keyAccess": self.key_access,
        })
    }

    /// 输出给对话页的精简模型信息。
    pub fn status_view(&self) -> Value {
        serde_json::json!({
            "id": self.id,
            "name": self.name,
            "vision": self.vision,
            "provider": self.provider,
            "allowTools": self.allow_tools,
            "maxToolAccess": self.max_tool_access.as_str(),
        })
    }
}

/// 外部服务配置。
#[derive(Debug, Clone)]
pub struct McpServerConfig {
    /// 显示名称。
    pub name: String,
    /// 工具名前缀。
    pub prefix: String,
    /// 参数数组形式的启动命令。
    pub argv: Vec<String>,
    /// 单次调用超时毫秒数。
    pub timeout_ms: u64,
    /// 是否启用。
    pub enabled: bool,
}

/// 操作手册配置。
#[derive(Debug, Clone)]
pub struct SkillConfig {
    /// 名称。
    pub name: String,
    /// 说明文本所在目录。
    pub directory: String,
    /// 是否加载。
    pub enabled: bool,
    /// 是否自动激活。
    pub auto_activate: bool,
}

// ---- 协议消息 ----

/// 统一协议内部的助手工具调用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// 调用标识，用于把结果回传给模型。
    pub id: String,
    /// 工具名称。
    pub name: String,
    /// 参数文本（合法的对象序列化结果）。
    pub arguments: String,
}

/// 一次模型回复的归一化结果。
#[derive(Debug, Clone, Default)]
pub struct ProviderReply {
    /// 助手可见文本。
    pub content: String,
    /// 深入思考文本。
    pub reasoning: String,
    /// 结构化工具调用。
    pub tool_calls: Vec<ToolCall>,
    /// 供应商原始内容块，供下一轮原样回传。
    pub provider_content: Option<Value>,
}

/// 供应商返回错误时携带的业务诊断信息。
#[derive(Debug, Clone)]
pub struct ModelFailure {
    /// 供应商状态码，连接失败为 0，未知为 -1。
    pub status: i32,
    /// 面向用户的业务提示。
    pub message: String,
    /// 脱敏后的诊断详情。
    pub detail: String,
}

/// 构造脱敏后的模型调用失败信息，避免密钥进入诊断文本。
impl ModelFailure {
    /// 构造一条脱敏后的模型调用失败信息。
    pub fn new(status: i32, message: impl Into<String>, detail: impl AsRef<str>, key: Option<&str>) -> Self {
        let mut text = detail.as_ref().to_string();
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            text = text.replace(key, "[已隐藏]");
        }
        text = crate::vault::redact(&text);
        Self { status, message: message.into(), detail: text }
    }
}

// ---- 对话附件 ----

/// 本轮上传的附件元信息。
#[derive(Debug, Clone)]
pub struct TurnAttachment {
    /// 附件主键。
    pub id: String,
    /// 文件名。
    pub name: String,
    /// 内容类型。
    pub content_type: String,
    /// 文件字节内容。
    pub data: Vec<u8>,
}

/// 构建工具参数映射的辅助函数。
pub fn as_object(value: &Value) -> Result<&Map<String, Value>, String> {
    value.as_object().ok_or_else(|| "参数格式不正确".to_string())
}

/// 读取必填字符串参数。
pub fn required_str(args: &Map<String, Value>, name: &str) -> Result<String, String> {
    match args.get(name) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.trim().to_string()),
        _ => Err(format!("缺少参数 {}", name)),
    }
}

/// 读取可选对象参数。
pub fn optional_object(args: &Map<String, Value>, name: &str) -> Result<Map<String, Value>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map.clone()),
        _ => Err(format!("参数 {} 格式不正确", name)),
    }
}

/// 参数映射转分页查询使用的有序键值表。
pub fn query_params(args: &Map<String, Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for key in ["keyword", "page", "size"] {
        if let Some(value) = args.get(key) {
            let text = match value {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            out.insert(if key == "keyword" { "kw".to_string() } else { key.to_string() }, text);
        }
    }
    out
}
