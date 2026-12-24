//! 用户级界面配置与系统图像设置：按归属用户隔离，键白名单写入。

use crate::audit::AuditService;
use crate::registry::ModelRegistry;
use ims_common::util::{format_datetime, now};
use ims_common::ApiError;
use ims_db::query::Query;
use ims_db::session::Db;
use ims_db::value::SqlValue;
use ims_security::LoginUser;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// 界面配置最大长度，与列宽保持余量。
const MAX_CONFIG_LENGTH: usize = 240;

/// 界面配置服务。
pub struct ViewConfigService {
    db: Db,
    registry: &'static ModelRegistry,
}

/// 界面配置服务实现：按 ownerId + modelKey 隔离用户配置。
impl ViewConfigService {
/// 构造界面配置服务。
    pub fn new(db: Db, registry: &'static ModelRegistry) -> Self {
        Self { db, registry }
    }

    /// 读取当前用户对指定模型的界面配置，不存在时返回空对象。
    pub async fn get(&self, user: &LoginUser, model_key: &str) -> Result<Value, ApiError> {
        let meta = self.registry.require_internal("viewConfig")?;
        // ---- 按归属用户与模型键定位唯一配置 ----
        let mut q = Query::of(meta);
        q.where_eq("ownerId", SqlValue::Str(user.id.clone()));
        q.where_eq("modelKey", SqlValue::Str(model_key.to_string()));
        match self.db.select_all(&q).await?.first().and_then(|r| r.get("config")).and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => {
                let config: Value = serde_json::from_str(raw).unwrap_or(json!({}));
                Ok(json!({"config": config}))
            }
            _ => Ok(json!({"config": {}})),
        }
    }

    /// 保存当前用户自己的配置，管理员也不能改别人的行。
    pub async fn save(
        &self,
        user: &LoginUser,
        model_key: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        // ---- 序列化后限制长度，避免超出列宽 ----
        let raw = serde_json::to_string(body).map_err(|_| ApiError::bad_request("配置无法序列化"))?;
        if raw.len() > MAX_CONFIG_LENGTH {
            return Err(ApiError::bad_request("配置过长，请减少自定义列"));
        }
        let meta = self.registry.require_internal("viewConfig")?;
        let mut q = Query::of(meta);
        q.where_eq("ownerId", SqlValue::Str(user.id.clone()));
        q.where_eq("modelKey", SqlValue::Str(model_key.to_string()));
        let existing = self.db.select_all(&q).await?.first().cloned();
        // ---- 存在则更新，不存在则新增 ----
        let mut tx = self.db.begin().await?;
        match existing.and_then(|r| r.get("id").and_then(Value::as_str).map(str::to_string)) {
            Some(id) => {
                let mut row = Map::new();
                row.insert("config".into(), Value::String(raw));
                row.insert("updatedAt".into(), Value::String(format_datetime(&now())));
                self.db.update(&mut tx, meta, &id, &row).await?;
            }
            None => {
                let mut row = Map::new();
                row.insert("ownerId".into(), Value::String(user.id.clone()));
                row.insert("modelKey".into(), Value::String(model_key.to_string()));
                row.insert("config".into(), Value::String(raw));
                row.insert("updatedAt".into(), Value::String(format_datetime(&now())));
                self.db.insert(&mut tx, meta, &row).await?;
            }
        }
        tx.commit().await.map_err(internal)?;
        Ok(json!({"config": body}))
    }
}

/// 系统图像设置服务，管理端与公开品牌信息共用白名单。
pub struct SettingService {
    db: Db,
    registry: &'static ModelRegistry,
    audit: AuditService,
}

/// 系统设置服务实现：白名单键值存取与审计。
impl SettingService {
/// 构造系统设置服务。
    pub fn new(db: Db, registry: &'static ModelRegistry, audit: AuditService) -> Self {
        Self { db, registry, audit }
    }

    /// 全部白名单键值，未配置时返回默认值。
    pub async fn all(&self) -> Result<BTreeMap<String, String>, ApiError> {
        // ---- 用默认值兜底，仅覆盖白名单内的键 ----
        let mut out = defaults();
        for (key, value) in self.read_rows().await? {
            if out.contains_key(&key) {
                out.insert(key, value);
            }
        }
        Ok(out)
    }

    /// 公开品牌信息，不要求登录。
    pub async fn brand(&self) -> Result<BTreeMap<String, String>, ApiError> {
        self.all().await
    }

    /// 只接受白名单键，逐个 upsert 并在同一事务内写审计。
    pub async fn save(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<BTreeMap<String, String>, ApiError> {
        // ---- 逐项校验白名单、类型与长度 ----
        let defaults = defaults();
        let mut values = BTreeMap::new();
        for (key, value) in body {
            if !defaults.contains_key(key) {
                return Err(ApiError::bad_request(format!("未知设置项：{}", key)));
            }
            let text = match value {
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                _ => return Err(ApiError::bad_request(format!("设置值必须是字符串：{}", key))),
            };
            if text.len() > 255 {
                return Err(ApiError::bad_request("设置值过长，大图请通过文件接口上传后引用链接"));
            }
            values.insert(key.clone(), text);
        }
        let meta = self.registry.require_internal("sysSetting")?;
        // ---- 逐项 upsert 并在同一事务内写审计 ----
        let mut tx = self.db.begin().await?;
        for (key, value) in &values {
            let mut q = Query::of(meta);
            q.where_eq("settingKey", SqlValue::Str(key.clone()));
            let existing = self.db.select_all_on(&mut tx, &q).await?.first()
                .and_then(|r| r.get("id")).and_then(Value::as_str).map(str::to_string);
            let mut row = Map::new();
            row.insert("settingValue".into(), Value::String(value.clone()));
            row.insert("updatedAt".into(), Value::String(format_datetime(&now())));
            match existing {
                Some(id) => { self.db.update(&mut tx, meta, &id, &row).await?; }
                None => {
                    row.insert("settingKey".into(), Value::String(key.clone()));
                    self.db.insert(&mut tx, meta, &row).await?;
                }
            }
        }
        self.audit.record_tx(&mut tx, Some(user), "修改", "系统设置", None, &format!("{:?}", values.keys().collect::<Vec<_>>()), 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        self.all().await
    }

    /// 从 sysSetting 读取全部键值行。
    async fn read_rows(&self) -> Result<Vec<(String, String)>, ApiError> {
        let meta = self.registry.require_internal("sysSetting")?;
        let mut q = Query::of(meta);
        q.order_by("settingKey", false);
        let mut out = Vec::new();
        for row in self.db.select_all(&q).await? {
            if let (Some(key), Some(value)) = (
                row.get("settingKey").and_then(Value::as_str),
                row.get("settingValue").and_then(Value::as_str),
            ) {
                out.push((key.to_string(), value.to_string()));
            }
        }
        Ok(out)
    }
}

/// 系统图像设置白名单及默认空值。
fn defaults() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("siteName".to_string(), String::new()),
        ("logoUrl".to_string(), String::new()),
        ("loginImageUrl".to_string(), String::new()),
    ])
}

/// 将数据库错误包装为不泄露细节的内部错误。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ims_common::Status::Internal,
        format!("服务暂时不可用：{}", ims_common::util::redact(&err.to_string())),
    )
}
