//! 供应商模型与权限配置。
//!
//! 密文与权限 ACL 只由 AI 配置服务读写，模型本身不暴露为通用 CRUD 入口。

use ims_macros::model;

/// AI 模型配置，所有通用 CRUD 权限均为禁用。
#[model(
    name = "AI 模型",
    table = "ai_model",
    icon = "fa-user-friends",
    text = "${name}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct AiModel {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR)]
    pub id: String,
    /// 显示名称。
    #[field(column = "display_name", kind = STRING)]
    pub name: String,
    /// 供应商侧模型标识。
    #[field(column = "model_id", kind = STRING)]
    pub modelId: String,
    /// 供应商名称。
    #[field(column = "provider", kind = STRING)]
    pub provider: String,
    /// 服务地址。
    #[field(column = "base_url", kind = STRING)]
    pub baseUrl: String,
    /// 模型密钥密文，禁止编辑且不可见。
    #[field(column = "encrypted_key", kind = IMAGE, rust = BYTES, look = false, edit_perm = FORBIDDEN)]
    pub encryptedKey: Vec<u8>,
    /// 密钥名称。
    #[field(column = "key_name", kind = STRING)]
    pub keyName: String,
    /// 工具权限 ACL 密文，与密钥同一行更新。
    #[field(column = "key_access", kind = IMAGE, rust = BYTES, look = false)]
    pub keyAccess: Vec<u8>,
    /// 配置版本号，用于作废旧会话。
    #[field(column = "config_revision", kind = STRING, look = false)]
    pub revision: String,
    /// 是否启用。
    #[field(column = "enabled", kind = BOOLEAN, rust = BOOL)]
    pub enabled: bool,
    /// 是否支持视觉输入。
    #[field(column = "vision", kind = BOOLEAN, rust = BOOL)]
    pub vision: bool,
    /// 是否允许调用工具。
    #[field(column = "allow_tools", kind = BOOLEAN, rust = BOOL)]
    pub allowTools: bool,
    /// 最高工具权限档位。
    #[field(column = "max_tool_access", kind = ENUM, by_enum = ToolAccess)]
    pub maxToolAccess: String,
    /// 可用最低用户等级。
    #[field(column = "min_level", kind = NUMBER, rust = INT)]
    pub minLevel: i32,
}
