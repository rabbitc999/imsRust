//! 智能助手配置：模块开关、模型目录、密钥授权范围与外部服务清单。
//!
//! 所有配置都从元数据驱动的业务表实时读取，写操作复用 `AppServices` 的事务与审计通道；
//! 管理接口只返回配置元数据，密钥与密文绝不出现在响应中。

use crate::types::{AccessMode, KeyAccess, McpServerConfig, ModelConfig, SkillConfig, ToolAccess};
use crate::vault::KeyVault;
use base64::Engine;
use ims_common::util::{format_datetime, new_id, now};
use ims_common::ApiError;
use ims_db::query::Query;
use ims_db::value::SqlValue;
use ims_security::LoginUser;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// 模块开关在设置表中的键名。
pub const ENABLED_KEY: &str = "aiAssistantEnabled";

/// 配置读写门面。
pub struct ConfigService {
    services: Arc<ims_core::AppServices>,
    vault: KeyVault,
}

/// 配置表读写、密钥解密与模型可用性判定的实现。
impl ConfigService {
    /// 绑定核心服务与密钥保险箱，配置读写复用核心服务的事务与审计通道。
    pub fn new(services: Arc<ims_core::AppServices>, vault: KeyVault) -> Self {
        Self { services, vault }
    }

    // ---- 模块开关与模型读取 ----
    /// 部署层是否开放智能助手入口。
    pub fn available(&self) -> bool {
        self.services.ai_available
    }

    /// 模块开关是否打开；部署层关闭时始终为关闭。
    pub async fn enabled(&self) -> Result<bool, ApiError> {
        if !self.available() {
            return Ok(false);
        }
        let meta = self.services.registry.require_internal("sysSetting")?;
        let mut query = Query::of(meta);
        query.where_eq("settingKey", SqlValue::Str(ENABLED_KEY.to_string()));
        let rows = self.services.db.select_all(&query).await?;
        Ok(rows.first().and_then(|r| r.get("settingValue")).and_then(Value::as_str) == Some("true"))
    }

    /// 要求模块已打开，否则返回业务语言提示。
    pub async fn require_enabled(&self) -> Result<(), ApiError> {
        if !self.enabled().await? {
            return Err(ApiError::not_implemented("智能助手已关闭"));
        }
        Ok(())
    }

    /// 读取全部模型配置，按显示名称与主键稳定排序。
    pub async fn models(&self) -> Result<Vec<ModelConfig>, ApiError> {
        let meta = self.services.registry.require_internal("aiModel")?;
        let mut rows = self.services.db.select_all(&Query::of(meta)).await?;
        rows.sort_by(|a, b| text(a, "name").cmp(&text(b, "name")).then(text(a, "id").cmp(&text(b, "id"))));
        rows.into_iter().map(|row| self.model_from_row(&row)).collect()
    }

    /// 按主键读取单个模型；找不到时返回 404。
    pub async fn model(&self, id: &str) -> Result<ModelConfig, ApiError> {
        let meta = self.services.registry.require_internal("aiModel")?;
        let row = self.services.db.find_by_id(meta, id).await?
            .ok_or_else(|| ApiError::not_found("模型不存在"))?;
        self.model_from_row(&row)
    }

    /// 当前用户有权限使用的模型列表。
    pub async fn available_models(&self, user: &LoginUser) -> Result<Vec<ModelConfig>, ApiError> {
        if !user.has("ai:use") {
            return Ok(Vec::new());
        }
        Ok(self.models().await?.into_iter().filter(|model| self.can_use(model, user)).collect())
    }

    /// 模型是否启用、已配置密钥、等级达标且命中密钥使用范围。
    pub fn can_use(&self, model: &ModelConfig, user: &LoginUser) -> bool {
        model.enabled
            && model.encrypted_key.is_some()
            && user.level >= model.min_level
            && model.key_access.permits(&user.id, user.dept_id.as_deref())
    }

    /// 当前配置是否仍与会话创建时一致。
    pub fn is_current(&self, loaded: &ModelConfig, current: &ModelConfig) -> bool {
        loaded.id == current.id && loaded.revision == current.revision
    }

    /// 解密模型密钥，供本次请求使用；解密失败返回业务语言提示。
    pub fn credential(&self, model: &ModelConfig) -> Result<String, ApiError> {
        let encrypted = model.encrypted_key.as_deref()
            .ok_or_else(|| ApiError::bad_request("模型尚未配置密钥"))?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(encrypted)
            .map_err(|_| ApiError::internal("无法读取模型密钥，请重新填写密钥"))?;
        self.vault.decrypt(&model.id, &bytes).map_err(ApiError::internal)
    }

    /// 校验本次请求的 AI 工具权限档位是否超过模型上限。
    pub fn require_tool_access(&self, model: &ModelConfig, requested: ToolAccess) -> Result<ToolAccess, ApiError> {
        if !model.allow_tools {
            return Err(ApiError::forbidden("此模型未启用工具"));
        }
        if !model.max_tool_access.allows(requested) {
            return Err(ApiError::forbidden(format!(
                "请求的工具权限超过此模型的上限「{}」", model.max_tool_access.label()
            )));
        }
        Ok(requested)
    }

    /// 列出启用的外部服务配置。
    pub async fn mcp_servers(&self) -> Result<Vec<McpServerConfig>, ApiError> {
        let meta = self.services.registry.require_internal("aiMcpServer")?;
        let mut query = Query::of(meta);
        query.where_eq("enabled", SqlValue::Bool(true));
        let rows = self.services.db.select_all(&query).await?;
        rows.into_iter().map(|row| {
            let argv = serde_json::from_str::<Vec<String>>(&text(&row, "command"))
                .map_err(|_| ApiError::bad_request("服务启动失败，请检查命令与路径"))?;
            if argv.is_empty() {
                return Err(ApiError::bad_request("服务启动失败，请检查命令与路径"));
            }
            Ok(McpServerConfig {
                name: text(&row, "name"),
                prefix: text(&row, "prefix"),
                argv,
                timeout_ms: row.get("timeoutMs").and_then(Value::as_i64).unwrap_or(15000).max(1000) as u64,
                enabled: true,
            })
        }).collect()
    }

    /// 列出操作手册配置。
    pub async fn skills(&self) -> Result<Vec<SkillConfig>, ApiError> {
        let meta = self.services.registry.require_internal("aiSkill")?;
        let rows = self.services.db.select_all(&Query::of(meta)).await?;
        Ok(rows.into_iter().map(|row| SkillConfig {
            name: text(&row, "name"),
            directory: text(&row, "directory"),
            enabled: row.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            auto_activate: row.get("autoActivate").and_then(Value::as_bool).unwrap_or(false),
        }).collect())
    }

    /// 管理端可用的部门与员工选项。
    pub async fn access_options(&self) -> Result<Value, ApiError> {
        let dept_meta = self.services.registry.require("department")?;
        let mut departments: Vec<Value> = self.services.db.select_all(&Query::of(dept_meta)).await?
            .into_iter()
            .map(|row| json!({
                "id": text(&row, "id"),
                "label": format!("{}（{}）", text(&row, "name"), text(&row, "code"))
            }))
            .collect();
        departments.sort_by(|a, b| a["label"].as_str().cmp(&b["label"].as_str()));

        let user_meta = self.services.registry.require("user")?;
        let mut query = Query::of(user_meta);
        query.where_eq("status", SqlValue::Str("ENABLED".to_string()));
        let mut users: Vec<Value> = self.services.db.select_all(&query).await?
            .into_iter()
            .map(|row| json!({
                "id": text(&row, "id"),
                "label": format!("{}（{}）", text(&row, "name"), text(&row, "username"))
            }))
            .collect();
        users.sort_by(|a, b| a["label"].as_str().cmp(&b["label"].as_str()));
        Ok(json!({ "departments": departments, "users": users }))
    }

    // ---- 管理端写入操作 ----
    /// 打开或关闭助手模块，并写入审计记录。
    pub async fn set_module(&self, user: &LoginUser, enabled: bool, ip: &str) -> Result<Value, ApiError> {
        self.require_admin(user)?;
        let meta = self.services.registry.require_internal("sysSetting")?;
        let mut query = Query::of(meta);
        query.where_eq("settingKey", SqlValue::Str(ENABLED_KEY.to_string()));
        let existing = self.services.db.select_all(&query).await?.first().cloned();
        let services = self.services.clone();
        services.db.transaction(|tx| {
            let existing = existing.clone();
            let user = user.clone();
            let ip = ip.to_string();
            let services = services.clone();
            Box::pin(async move {
                let id = if let Some(row) = existing {
                    let id = text(&row, "id");
                    let mut body = Map::new();
                    body.insert("settingValue".into(), Value::String(enabled.to_string()));
                    body.insert("updatedAt".into(), Value::String(format_datetime(&now())));
                    services.db.update(tx, meta, &id, &body).await?;
                    id
                } else {
                    let mut row = Map::new();
                    row.insert("settingKey".into(), Value::String(ENABLED_KEY.to_string()));
                    row.insert("settingValue".into(), Value::String(enabled.to_string()));
                    row.insert("updatedAt".into(), Value::String(format_datetime(&now())));
                    services.db.insert(tx, meta, &row).await?
                };
                services.audit.record_tx(
                    tx, Some(&user), if enabled { "启用" } else { "关闭" }, "智能助手",
                    Some(&id), "调整模块开关", 0, true, &ip,
                ).await;
                Ok(())
            })
        }).await?;
        Ok(json!({ "enabled": enabled }))
    }

    /// 新增模型；返回不含密钥的视图。
    pub async fn create_model(&self, user: &LoginUser, body: &Map<String, Value>, ip: &str) -> Result<Value, ApiError> {
        self.require_admin(user)?;
        let id = new_id();
        let mut value = self.validate_model_input(user, &id, None, body).await?;
        value.insert("id".into(), Value::String(id.clone()));
        value.insert("revision".into(), Value::String(new_id()));
        let meta = self.services.registry.require_internal("aiModel")?;
        let services = self.services.clone();
        services.db.transaction(|tx| {
            let value = value.clone();
            let user = user.clone();
            let ip = ip.to_string();
            let id = id.clone();
            let services = services.clone();
            Box::pin(async move {
                services.db.insert(tx, meta, &value).await?;
                let name = text(&value, "name");
                services.audit.record_tx(tx, Some(&user), "新增", "AI 模型", Some(&id), &name, 0, true, &ip).await;
                Ok(())
            })
        }).await?;
        Ok(self.model(&id).await?.view())
    }

    /// 修改模型；编辑留空可保留旧密钥，变更地址或协议时必须重填密钥。
    pub async fn update_model(&self, user: &LoginUser, id: &str, body: &Map<String, Value>, ip: &str) -> Result<Value, ApiError> {
        self.require_admin(user)?;
        let existing = self.model(id).await?;
        let mut value = self.validate_model_input(user, id, Some(&existing), body).await?;
        value.insert("revision".into(), Value::String(new_id()));
        let meta = self.services.registry.require_internal("aiModel")?;
        let services = self.services.clone();
        services.db.transaction(|tx| {
            let value = value.clone();
            let user = user.clone();
            let ip = ip.to_string();
            let id = id.to_string();
            let services = services.clone();
            Box::pin(async move {
                let affected = services.db.update(tx, meta, &id, &value).await?;
                if affected == 0 {
                    return Err(ApiError::not_found("模型不存在或已被删除"));
                }
                let name = text(&value, "name");
                services.audit.record_tx(tx, Some(&user), "修改", "AI 模型", Some(&id), &name, 0, true, &ip).await;
                Ok(())
            })
        }).await?;
        Ok(self.model(id).await?.view())
    }

    /// 删除模型配置。
    pub async fn delete_model(&self, user: &LoginUser, id: &str, ip: &str) -> Result<(), ApiError> {
        self.require_admin(user)?;
        let existing = self.model(id).await?;
        let meta = self.services.registry.require_internal("aiModel")?;
        let services = self.services.clone();
        services.db.transaction(|tx| {
            let user = user.clone();
            let ip = ip.to_string();
            let id = id.to_string();
            let name = existing.name.clone();
            let services = services.clone();
            Box::pin(async move {
                services.db.delete_by_id(tx, meta, &id).await?;
                services.audit.record_tx(tx, Some(&user), "删除", "AI 模型", Some(&id), &name, 0, true, &ip).await;
                Ok(())
            })
        }).await
    }

    // ---- 内部实现 ----

    /// 要求当前用户达到管理员等级，否则拒绝配置变更。
    fn require_admin(&self, user: &LoginUser) -> Result<(), ApiError> {
        if !user.is_admin_level() {
            return Err(ApiError::forbidden("没有管理模型配置的权限"));
        }
        Ok(())
    }

    /// 把模型配置行映射为领域对象，密文仅保留在内存中。
    fn model_from_row(&self, row: &Map<String, Value>) -> Result<ModelConfig, ApiError> {
        Ok(ModelConfig {
            id: text(row, "id"),
            name: text(row, "name"),
            model_id: text(row, "modelId"),
            provider: text(row, "provider"),
            base_url: text(row, "baseUrl"),
            encrypted_key: row.get("encryptedKey").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
            key_name: text(row, "keyName"),
            key_access: KeyAccess::parse(row.get("keyAccess").and_then(Value::as_str)),
            revision: text(row, "revision"),
            enabled: row.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            vision: row.get("vision").and_then(Value::as_bool).unwrap_or(false),
            allow_tools: row.get("allowTools").and_then(Value::as_bool).unwrap_or(false),
            max_tool_access: ToolAccess::parse(row.get("maxToolAccess").and_then(Value::as_str)),
            min_level: row.get("minLevel").and_then(Value::as_i64).unwrap_or(0) as i32,
        })
    }

    /// 校验模型表单并生成入库行；更改协议或地址时必须重填密钥。
    async fn validate_model_input(
        &self,
        _user: &LoginUser,
        id: &str,
        existing: Option<&ModelConfig>,
        body: &Map<String, Value>,
    ) -> Result<Map<String, Value>, ApiError> {
        // ---- 协议、地址、等级与密钥输入校验 ----
        let provider = required(body, "provider")?;
        if provider != "openai" && provider != "anthropic" {
            return Err(ApiError::bad_request("不支持该协议"));
        }
        let base_url = validate_base_url(&required(body, "baseUrl")?)?;
        let name = required(body, "name")?;
        let model_id = required(body, "modelId")?;
        let min_level = body.get("minLevel").and_then(Value::as_i64).unwrap_or(1);
        if !(0..=4).contains(&min_level) {
            return Err(ApiError::bad_request("角色等级必须在 0–4 之间"));
        }
        let key = body.get("apiKey").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if key.len() > 4096 || key.chars().any(|c| c <= ' ' || c as u32 >= 127) || key == "sk-" {
            return Err(ApiError::bad_request("请输入完整的供应商 API Key，支持带 sk- 前缀和普通令牌。请去掉 Bearer 和空格"));
        }
        let changed_endpoint = existing.is_none()
            || existing.is_some_and(|m| m.base_url != base_url || m.provider != provider || m.encrypted_key.is_none());
        if key.is_empty() && changed_endpoint {
            return Err(ApiError::bad_request("新增模型或更改服务地址、协议时，请输入 API Key"));
        }
        // ---- 组装入库字段并按需加密密钥 ----
        let mut row = Map::new();
        row.insert("name".into(), Value::String(name));
        row.insert("modelId".into(), Value::String(model_id));
        row.insert("provider".into(), Value::String(provider.clone()));
        row.insert("baseUrl".into(), Value::String(base_url.clone()));
        row.insert("enabled".into(), Value::Bool(bool_field(body, "enabled", existing.map(|m| m.enabled).unwrap_or(true))));
        row.insert("vision".into(), Value::Bool(bool_field(body, "vision", existing.map(|m| m.vision).unwrap_or(false))));
        row.insert("allowTools".into(), Value::Bool(bool_field(body, "allowTools", existing.map(|m| m.allow_tools).unwrap_or(false))));
        row.insert("minLevel".into(), Value::Number(min_level.into()));
        let max_access = body.get("maxToolAccess").and_then(Value::as_str)
            .map(|raw| ToolAccess::parse(Some(raw)))
            .or_else(|| existing.map(|m| m.max_tool_access))
            .unwrap_or(ToolAccess::READ_ONLY);
        row.insert("maxToolAccess".into(), Value::String(max_access.as_str().to_string()));
        let key_name = body.get("keyName").and_then(Value::as_str)
            .map(str::trim).filter(|s| !s.is_empty())
            .unwrap_or_else(|| existing.map(|m| m.key_name.as_str()).unwrap_or("默认密钥"));
        row.insert("keyName".into(), Value::String(key_name.to_string()));
        if !key.is_empty() {
            let encrypted = self.vault.encrypt(id, &key).map_err(ApiError::internal)?;
            row.insert("encryptedKey".into(), Value::String(base64::engine::general_purpose::STANDARD.encode(encrypted)));
        }
        if let Some(raw) = body.get("keyAccess") {
            let access = self.validate_key_access(raw).await?;
            row.insert("keyAccess".into(), Value::String(serde_json::to_string(&access)
                .map_err(|_| ApiError::bad_request("密钥使用范围无效"))?));
        }
        Ok(row)
    }

    /// 校验密钥授权范围：名单大小受限且引用的部门与员工必须真实存在。
    async fn validate_key_access(&self, raw: &Value) -> Result<KeyAccess, ApiError> {
        let access: KeyAccess = serde_json::from_value(raw.clone())
            .map_err(|_| ApiError::bad_request("请选择密钥使用范围"))?;
        if access.mode == AccessMode::ALL {
            return Ok(access);
        }
        let size = access.department_ids.len() + access.user_ids.len();
        if size == 0 || size > 2000 {
            return Err(ApiError::bad_request("请选择 1–2000 个部门或员工账号"));
        }
        if !access.department_ids.is_empty() {
            let meta = self.services.registry.require("department")?;
            let mut query = Query::of(meta);
            query.in_values("id", access.department_ids.iter().cloned().map(SqlValue::Str).collect());
            if self.services.db.count(&query).await? != access.department_ids.len() as i64 {
                return Err(ApiError::bad_request("所选部门或员工账号已不存在，请重新选择"));
            }
        }
        if !access.user_ids.is_empty() {
            let meta = self.services.registry.require("user")?;
            let mut query = Query::of(meta);
            query.in_values("id", access.user_ids.iter().cloned().map(SqlValue::Str).collect());
            if self.services.db.count(&query).await? != access.user_ids.len() as i64 {
                return Err(ApiError::bad_request("所选部门或员工账号已不存在，请重新选择"));
            }
        }
        Ok(access)
    }
}

/// 校验服务地址只允许安全协议，且不回显原始输入以免泄漏误粘贴的凭据。
pub fn validate_base_url(raw: &str) -> Result<String, ApiError> {
    let url = required_str(raw, "服务地址")?;
    let url = url.trim_end_matches('/');
    let parsed = url::Url::parse(url).map_err(|_| ApiError::bad_request("服务地址须为 HTTPS，或本机回环 HTTP 地址"))?;
    let host = parsed.host_str().unwrap_or("");
    let allowed = parsed.scheme() == "https"
        || (parsed.scheme() == "http" && matches!(host, "localhost" | "127.0.0.1" | "[::1]"));
    if !allowed || !parsed.username().is_empty() || parsed.password().is_some()
        || parsed.query().is_some() || parsed.fragment().is_some()
    {
        return Err(ApiError::bad_request("服务地址须为 HTTPS，或本机回环 HTTP 地址"));
    }
    Ok(url.to_string())
}

/// 读取必填短文本，限制在 1–255 字符。
fn required(body: &Map<String, Value>, field: &str) -> Result<String, ApiError> {
    let value = body.get(field).and_then(Value::as_str).map(str::trim).unwrap_or("");
    if value.is_empty() || value.chars().count() > 255 {
        return Err(ApiError::bad_request("请填写 1–255 个字符的必填内容"));
    }
    Ok(value.to_string())
}

/// 读取必填地址文本，去除首尾空白并限制长度。
fn required_str(raw: &str, label: &str) -> Result<String, ApiError> {
    if raw.trim().is_empty() || raw.trim().chars().count() > 255 {
        return Err(ApiError::bad_request(format!("{}须为 1–255 个字符", label)));
    }
    Ok(raw.trim().to_string())
}

/// 读取布尔配置字段，缺失时沿用默认值。
fn bool_field(body: &Map<String, Value>, key: &str, default: bool) -> bool {
    body.get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// 从行数据读取字符串或数字文本，缺失时返回空串。
fn text(row: &Map<String, Value>, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// 服务地址校验的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验仅允许 HTTPS 或本机回环 HTTP，且拒绝内嵌凭据与查询串。
    #[test]
    fn validates_base_url_safely() {
        assert_eq!(validate_base_url("https://api.example.com/v1/").unwrap(), "https://api.example.com/v1");
        assert_eq!(validate_base_url("http://127.0.0.1:8080/v1").unwrap(), "http://127.0.0.1:8080/v1");
        assert!(validate_base_url("http://example.com/v1").is_err());
        assert!(validate_base_url("https://user:pass@example.com/v1").is_err());
    }
}
