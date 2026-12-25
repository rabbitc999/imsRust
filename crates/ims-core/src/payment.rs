//! 支付服务：通道模式配置、服务端建单、局域网模拟收银台与业务权益发放。
//!
//! 所有金额用最小货币单位「分」由服务端按收费项目计算，归属字段一律来自登录身份；
//! 模拟支付只推进本地交易流水与订单状态，不调用外部通道、不产生真实资金结算。
//! 真实通道的验签、解密、核对与主动查单集中在本模块，未开通时明确返回业务提示，
//! 绝不把浏览器回跳或手机页面显示当成入账依据，也不静默降级为模拟支付。

use crate::audit::AuditService;
use crate::models::payment::{PayOrder, PayProduct, PayTransaction};
use crate::registry::ModelRegistry;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use chrono::{Duration, NaiveDateTime};
use ims_common::meta::{Model, ModelMeta, RustType};
use ims_common::util::{format_datetime, now};
use ims_common::ApiError;
use ims_db::dialect_manager::dialect_impl;
use ims_db::query::{select_alias, Query, SqlStatement};
use ims_db::session::{Db, Tx};
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::{LoginUser, PortalUser};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

// ---- 常量与默认业务口径 ----

/// 模拟支付凭证与订单默认有效期（分钟）。
const ORDER_TTL_MINUTES: i64 = 10;

/// 币种固定为人民币。
const CURRENCY: &str = "CNY";

/// 支付配置在设置表中的键前缀。
const SETTING_PREFIX: &str = "payment.cfg.";

/// 单条设置值的分片长度，兼容现有设置表的列宽。
const SETTING_CHUNK_SIZE: usize = 160;

/// 真实通道未开通时的统一业务提示。
const NOT_OPEN_MESSAGE: &str = "暂未开通在线支付，请联系管理员";

/// 模拟支付无法访问时的统一业务提示。
const MOCK_CLOSED_MESSAGE: &str = "模拟收银台暂未开放";

/// 预置收费项目：(编码, 名称, 金额分, 免费额度, 业务类型, 排序号)。
const PRODUCT_SEEDS: &[(&str, &str, i64, i32, &str, i32)] = &[
    ("SIMILARITY_EXTRA", "论文查重次数", 5000, 1, "SIMILARITY_QUOTA", 1),
    ("URGENT_REVIEW", "加急评阅服务", 10000, 0, "URGENT_REVIEW", 2),
    ("BINDING_COST", "论文装订工本费", 3000, 0, "BINDING_ORDER", 3),
    ("EXTERNAL_BLIND_REVIEW", "校外盲审服务", 20000, 0, "EXTERNAL_REVIEW", 4),
    ("SECOND_DEFENSE", "二次答辩申请", 8000, 0, "SECOND_DEFENSE", 5),
];

/// 业务联动默认落点：(业务类型, 过程阶段码, 阶段名称, 流转状态, 节点序号)。
const BIZ_EFFECTS: &[(&str, &str, &str, &str, i32)] = &[
    ("SIMILARITY_QUOTA", "SIMILARITY_CHECK", "查重次数加购", "PAID", 9),
    ("URGENT_REVIEW", "REVIEWER_SCORE", "加急评阅", "URGENT", 10),
    ("BINDING_ORDER", "BINDING_ORDER", "论文装订工单", "PENDING", 11),
    ("EXTERNAL_REVIEW", "EXTERNAL_BLIND_REVIEW", "校外盲审任务", "ASSIGNED", 10),
    ("SECOND_DEFENSE", "SECOND_DEFENSE", "二次答辩资格", "QUALIFIED", 12),
];

/// 支付通道模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelMode {
    /// 局域网模拟收银台，不产生真实资金结算。
    Mock,
    /// 微信支付实际通道。
    Wechat,
    /// 支付宝实际通道。
    Alipay,
}

/// 通道模式与配置字符串之间的转换。
impl ChannelMode {
    /// 转为落库与配置比较使用的通道常量名。
    pub fn as_str(self) -> &'static str {
        match self {
            ChannelMode::Mock => "MOCK",
            ChannelMode::Wechat => "WECHAT",
            ChannelMode::Alipay => "ALIPAY",
        }
    }

    /// 解析配置中的通道名，未知值按模拟支付处理。
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_uppercase().as_str() {
            "WECHAT" => ChannelMode::Wechat,
            "ALIPAY" => ChannelMode::Alipay,
            _ => ChannelMode::Mock,
        }
    }
}

/// 管理端可按业务类型覆盖权益发放的目标模型与字段。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[allow(non_snake_case)]
pub struct EffectMapping {
    /// 目标模型 key，为空时使用过程记录默认落点。
    #[serde(default)]
    pub model: String,
    /// 目标字段名，用于次数递增或标记置位。
    #[serde(default)]
    pub field: String,
    /// 发放方式：INCREMENT 递增次数，FLAG 置为已开通。
    #[serde(default)]
    pub mode: String,
    /// 定位目标记录的字段名，默认按档案编号或业务关联编号。
    #[serde(default)]
    pub whereField: String,
}

/// 支付通道配置，凭据整体加密入库，读取时只输出脱敏视图。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(non_snake_case)]
pub struct PaymentSettings {
    /// 当前通道模式。
    #[serde(default = "default_mode")]
    pub mode: String,
    /// 模拟收银台的局域网访问地址，留空时按请求主机推导。
    #[serde(default)]
    pub mockBaseUrl: String,
    /// 微信支付商户凭据。
    #[serde(default)]
    pub wechat: BTreeMap<String, String>,
    /// 支付宝开放平台凭据。
    #[serde(default)]
    pub alipay: BTreeMap<String, String>,
    /// 按业务类型配置的权益发放映射。
    #[serde(default)]
    pub effects: BTreeMap<String, EffectMapping>,
}

/// 配置缺省时默认启用模拟支付通道。
fn default_mode() -> String {
    ChannelMode::Mock.as_str().to_string()
}

/// 支付配置缺省值：模拟通道、空凭据与空权益映射。
impl Default for PaymentSettings {
    /// 构造默认支付配置，避免未配置时读写空指针。
    fn default() -> Self {
        Self {
            mode: default_mode(),
            mockBaseUrl: String::new(),
            wechat: BTreeMap::new(),
            alipay: BTreeMap::new(),
            effects: BTreeMap::new(),
        }
    }
}

/// 支付服务，按数据库与模型注册表运行，不依赖任何 HTTP 框架。
pub struct PaymentService {
    db: Db,
    registry: &'static ModelRegistry,
    audit: AuditService,
    vault: PaymentVault,
    secret_ready: bool,
}

/// 支付服务：配置管理、模拟建单结算与权益发放实现。
impl PaymentService {
    /// 以默认方式构造支付服务，优先读取环境变量中的部署密钥。
    ///
    /// 若主装配持有部署密钥，推荐调用 `new_with_secret` 显式传入，避免依赖环境变量。
    pub fn new(db: Db, registry: &'static ModelRegistry, audit: AuditService) -> Self {
        let secret = std::env::var("IMS_PAYMENT_SECRET")
            .or_else(|_| std::env::var("IMS_SECRET"))
            .unwrap_or_default();
        Self::new_with_secret(db, registry, audit, &secret)
    }

    /// 以部署密钥构造支付服务，密钥只用于派生本地加密密钥，不落库也不进日志。
    pub fn new_with_secret(
        db: Db,
        registry: &'static ModelRegistry,
        audit: AuditService,
        secret: &str,
    ) -> Self {
        Self {
            db,
            registry,
            audit,
            vault: PaymentVault::new(secret),
            secret_ready: !secret.trim().is_empty(),
        }
    }

    // ---- 配置与凭据 ----

    /// 查询支付配置，凭据字段只返回是否配置与脱敏尾部，不返回明文。
    pub async fn get_settings(&self) -> Result<Value, ApiError> {
        let settings = self.load_settings().await?;
        Ok(Self::mask_settings(&settings))
    }

    /// 保存支付配置：凭据加密后分片写设置表，并校验实际模式所需凭据是否齐全。
    pub async fn save_settings(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 合并配置字段并校验长度与格式 ----
        let mut current = self.load_settings().await?;
        if let Some(mode) = body.get("mode").and_then(Value::as_str) {
            let upper = mode.trim().to_ascii_uppercase();
            if !matches!(upper.as_str(), "MOCK" | "WECHAT" | "ALIPAY") {
                return Err(ApiError::bad_request("支付通道选择不正确"));
            }
            current.mode = upper;
        }
        if let Some(base) = body.get("mockBaseUrl") {
            let text = base.as_str().unwrap_or("").trim().to_string();
            if text.len() > 200 || !is_safe_host_url(&text) {
                return Err(ApiError::bad_request("模拟收银台地址格式不正确"));
            }
            current.mockBaseUrl = text;
        }
        for (field, target) in [
            ("wechat", &mut current.wechat),
            ("alipay", &mut current.alipay),
        ] {
            if let Some(map) = body.get(field).and_then(Value::as_object) {
                for (key, value) in map {
                    if key.len() > 40 {
                        return Err(ApiError::bad_request("配置项名称过长"));
                    }
                    let text = value.as_str().unwrap_or("").trim().to_string();
                    if text.len() > 2048 {
                        return Err(ApiError::bad_request("凭据内容过长"));
                    }
                    if text.is_empty() {
                        target.remove(key);
                    } else {
                        target.insert(key.clone(), text);
                    }
                }
            }
        }
        if let Some(map) = body.get("effects").and_then(Value::as_object) {
            for (key, value) in map {
                let mapping: EffectMapping = serde_json::from_value(value.clone())
                    .map_err(|_| ApiError::bad_request("权益发放配置格式不正确"))?;
                if mapping.model.len() > 64 || mapping.field.len() > 64 || mapping.whereField.len() > 64 {
                    return Err(ApiError::bad_request("权益发放配置过长"));
                }
                current.effects.insert(key.clone(), mapping);
            }
        }
        // ---- 实际通道启动前的凭据完整性校验 ----
        let mode = ChannelMode::parse(&current.mode);
        if mode != ChannelMode::Mock {
            if !self.secret_ready {
                return Err(ApiError::bad_request("请先配置服务密钥，再启用实际支付通道"));
            }
            let (target, required): (&BTreeMap<String, String>, &[&str]) = match mode {
                ChannelMode::Wechat => (
                    &current.wechat,
                    &["mchId", "appId", "apiV3Key", "serialNo", "privateKey"],
                ),
                ChannelMode::Alipay => (
                    &current.alipay,
                    &["appId", "privateKey", "alipayPublicKey"],
                ),
                ChannelMode::Mock => (&current.wechat, &[]),
            };
            if required.iter().any(|key| target.get(*key).is_none_or(|v| v.trim().is_empty())) {
                return Err(ApiError::bad_request("实际支付通道的商户凭据不完整，暂不能启用"));
            }
        }
        // ---- 加密分片写设置表并留审计 ----
        let raw = serde_json::to_string(&current)
            .map_err(|_| ApiError::internal("支付配置无法保存"))?;
        let encrypted = self.vault.encrypt(&raw)?;
        let actor = user.clone();
        let db = self.db.clone();
        let handle = self.db.clone();
        let meta = self.setting_meta()?;
        let audit = self.audit.clone();
        let mode_name = current.mode.clone();
        let ip = ip.to_string();
        db.transaction_strict(|tx| {
            Box::pin(async move {
                let mut del = Query::of(meta);
                del.set_dialect(handle.dialect());
                del.where_value("settingKey", ims_common::meta::OperatorType::StartsWith, SqlValue::Str(SETTING_PREFIX.to_string()));
                handle.execute_on(tx, &del.build_delete()).await?;
                for (index, chunk) in encrypted.as_bytes().chunks(SETTING_CHUNK_SIZE).enumerate() {
                    let mut row = Map::new();
                    row.insert("settingKey".into(), Value::String(format!("{}{:04}", SETTING_PREFIX, index)));
                    row.insert("settingValue".into(), Value::String(String::from_utf8_lossy(chunk).to_string()));
                    row.insert("updatedAt".into(), Value::String(format_datetime(&now())));
                    handle.insert(tx, meta, &row).await?;
                }
                audit.record_tx(tx, Some(&actor), "修改", "支付配置", None, &format!("支付通道：{}", mode_name), 0, true, &ip).await;
                Ok(())
            })
        })
        .await?;
        self.get_settings().await
    }

    /// 生成不含任何凭据的脱敏配置视图。
    fn mask_settings(settings: &PaymentSettings) -> Value {
        let mask_map = |map: &BTreeMap<String, String>| -> Value {
            let mut out = Map::new();
            for key in ["mchId", "appId", "serialNo", "apiV3Key", "privateKey", "alipayPublicKey"] {
                if let Some(value) = map.get(key) {
                    out.insert(key.to_string(), Value::String(mask_secret(value)));
                }
            }
            Value::Object(out)
        };
        json!({
            "mode": settings.mode,
            "mockBaseUrl": settings.mockBaseUrl,
            "wechat": mask_map(&settings.wechat),
            "alipay": mask_map(&settings.alipay),
            "effects": settings.effects,
            "realPayAvailable": false,
        })
    }

    /// 当前是否为模拟支付模式；实际支付模式下调用模拟接口一律按不存在处理。
    pub async fn is_mock_mode(&self) -> Result<bool, ApiError> {
        let settings = self.load_settings().await?;
        Ok(ChannelMode::parse(&settings.mode) == ChannelMode::Mock)
    }

    /// 按 settingKey 前缀读取并拼接加密分片后解密；无记录时返回默认配置，解密失败时报错。
    async fn load_settings(&self) -> Result<PaymentSettings, ApiError> {
        let meta = self.setting_meta()?;
        let mut q = Query::of(meta);
        q.where_value("settingKey", ims_common::meta::OperatorType::StartsWith, SqlValue::Str(SETTING_PREFIX.to_string()));
        q.order_by("settingKey", false);
        let rows = self.db.select_all(&q).await?;
        if rows.is_empty() {
            return Ok(PaymentSettings::default());
        }
        let mut encrypted = String::new();
        for row in rows {
            if let Some(chunk) = row.get("settingValue").and_then(Value::as_str) {
                encrypted.push_str(chunk);
            }
        }
        let raw = self.vault.decrypt(&encrypted)?;
        Ok(serde_json::from_str(&raw).unwrap_or_else(|_| PaymentSettings::default()))
    }

    /// 取系统设置表元数据，未注册时返回业务提示。
    fn setting_meta(&self) -> Result<&'static ModelMeta, ApiError> {
        self.registry
            .get("sysSetting")
            .ok_or_else(|| ApiError::not_found("支付配置暂不可用"))
    }

    /// 取支付业务内部模型元数据，缺失时返回内部错误，避免运行期空引用。
    fn meta(&self, key: &str) -> Result<&'static ModelMeta, ApiError> {
        self.registry
            .require_internal(key)
            .map_err(|_| ApiError::internal(format!("支付服务依赖的模型未注册：{}", key)))
    }

    // ---- 预置收费项目与用户侧接口 ----

    /// 补齐预置收费项目；已存在的项目不覆盖管理端调整后的金额与状态。
    pub async fn ensure_products(&self) -> Result<(), ApiError> {
        let meta = self.meta(PayProduct::key())?;
        let existing = self.db.select_all(&Query::of(meta)).await?;
        let mut codes = std::collections::HashSet::new();
        for row in &existing {
            if let Some(code) = row.get("code").and_then(Value::as_str) {
                codes.insert(code.to_string());
            }
        }
        let missing: Vec<_> = PRODUCT_SEEDS
            .iter()
            .filter(|(code, _, _, _, _, _)| !codes.contains(*code))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let db = self.db.clone();
        let handle = self.db.clone();
        db.transaction_strict(|tx| {
            Box::pin(async move {
                for (code, name, cents, quota, biz_type, sort_no) in missing {
                    let mut row = Map::new();
                    row.insert("code".into(), Value::String(code.to_string()));
                    row.insert("name".into(), Value::String(name.to_string()));
                    row.insert("amountCents".into(), json!(cents));
                    row.insert("freeQuota".into(), json!(quota));
                    row.insert("bizType".into(), Value::String(biz_type.to_string()));
                    row.insert("enabled".into(), Value::Bool(true));
                    row.insert("sortNo".into(), json!(sort_no));
                    handle.insert(tx, meta, &row).await?;
                }
                Ok(())
            })
        })
        .await
    }

    /// 列出启用的收费项目，金额同时提供分与元两种可读形式。
    pub async fn products(&self, portal: &str) -> Result<Value, ApiError> {
        let _ = portal;
        self.ensure_products().await?;
        let meta = self.meta(PayProduct::key())?;
        let mut q = Query::of(meta);
        q.where_eq("enabled", SqlValue::Bool(true));
        q.order_by("sortNo", false);
        let rows = self.db.select_all(&q).await?;
        let items: Vec<Value> = rows.iter().map(|row| {
            let cents = row.get("amountCents").and_then(Value::as_i64).unwrap_or(0);
            json!({
                "id": row.get("id").cloned().unwrap_or(Value::Null),
                "code": row.get("code").cloned().unwrap_or(Value::Null),
                "name": row.get("name").cloned().unwrap_or(Value::Null),
                "amountCents": cents,
                "amountYuan": amount_yuan(cents),
                "freeQuota": row.get("freeQuota").cloned().unwrap_or(Value::Null),
                "bizType": row.get("bizType").cloned().unwrap_or(Value::Null),
                "currency": CURRENCY,
            })
        }).collect();
        Ok(json!({"items": items}))
    }

    /// 服务端建单：金额、商户订单号与归属全部由服务端计算注入，忽略客户端传入的金额与归属。
    pub async fn create_order(
        &self,
        portal: &str,
        user: &PortalUser,
        product_code: &str,
        biz_ref_id: &str,
    ) -> Result<Value, ApiError> {
        // ---- 通道模式、学生状态与参数校验 ----
        let settings = self.load_settings().await?;
        let mode = ChannelMode::parse(&settings.mode);
        if mode != ChannelMode::Mock {
            return Err(ApiError::not_implemented(NOT_OPEN_MESSAGE));
        }
        if portal == "student" && user.status != "STUDYING" {
            return Err(ApiError::forbidden("当前状态不可发起缴费"));
        }
        let code = product_code.trim();
        let biz_ref = biz_ref_id.trim();
        if code.is_empty() || biz_ref.is_empty() {
            return Err(ApiError::bad_request("请选择收费项目并填写关联业务"));
        }
        // ---- 项目定价与重复缴费检查 ----
        self.ensure_products().await?;
        let product_meta = self.meta(PayProduct::key())?;
        let mut pq = Query::of(product_meta);
        pq.where_eq("code", SqlValue::Str(code.to_string()));
        pq.where_eq("enabled", SqlValue::Bool(true));
        let product = self.db.select_all(&pq).await?.into_iter().next()
            .ok_or_else(|| ApiError::not_found("收费项目不存在或已停用"))?;
        let product_id = text(&product, "id").ok_or_else(|| ApiError::not_found("收费项目不存在"))?;
        let amount_cents = product.get("amountCents").and_then(Value::as_i64)
            .ok_or_else(|| ApiError::internal("收费金额配置有误"))?;
        if amount_cents < 0 {
            return Err(ApiError::internal("收费金额配置有误"));
        }

        let order_meta = self.meta(PayOrder::key())?;
        let mut dup = Query::of(order_meta);
        dup.where_eq("portal", SqlValue::Str(portal.to_string()));
        dup.where_eq("userId", SqlValue::Str(user.id.clone()));
        dup.where_eq("productId", SqlValue::Str(product_id.clone()));
        dup.where_eq("bizRefId", SqlValue::Str(biz_ref.to_string()));
        dup.where_eq("status", SqlValue::Str("PAID".to_string()));
        if !self.db.select_all(&dup).await?.is_empty() {
            return Err(ApiError::conflict("该业务已完成缴费，请勿重复下单"));
        }

        // ---- 事务内创建订单与模拟流水 ----
        let code = code.to_string();
        let biz_ref = biz_ref.to_string();
        let now_dt = now();
        let expire_at = now_dt + Duration::minutes(ORDER_TTL_MINUTES);
        let order_no = make_serial("P");
        let token = random_token();
        let db = self.db.clone();
        let handle = self.db.clone();
        let audit = self.audit.clone();
        let order_meta = self.meta(PayOrder::key())?;
        let tx_meta = self.meta(PayTransaction::key())?;
        let ip = "-".to_string();
        let account = user.account.clone();
        let portal_owned = portal.to_string();
        let user_id = user.id.clone();
        let profile_id = user.profile_id.clone();
        let biz_type = text(&product, "bizType").unwrap_or_default();

        let (order_id, mock_token) = db.transaction_strict(|tx| {
            Box::pin(async move {
                let mut row = Map::new();
                row.insert("orderNo".into(), Value::String(order_no.clone()));
                row.insert("portal".into(), Value::String(portal_owned));
                row.insert("userId".into(), Value::String(user_id));
                row.insert("profileId".into(), Value::String(profile_id));
                row.insert("productId".into(), Value::String(product_id));
                row.insert("bizRefId".into(), Value::String(biz_ref.to_string()));
                row.insert("amountCents".into(), json!(amount_cents));
                row.insert("currency".into(), Value::String(CURRENCY.to_string()));
                row.insert("status".into(), Value::String("PENDING".to_string()));
                row.insert("channel".into(), Value::String(ChannelMode::Mock.as_str().to_string()));
                row.insert("expireAt".into(), Value::String(format_datetime(&expire_at)));
                let order_id = handle.insert(tx, order_meta, &row).await?;

                let note = json!({
                    "kind": "MOCK_CASHIER",
                    "orderNo": order_no,
                    "amountCents": amount_cents,
                    "expireAt": format_datetime(&expire_at),
                }).to_string();
                let mut tx_row = Map::new();
                tx_row.insert("orderId".into(), Value::String(order_id.clone()));
                tx_row.insert("channel".into(), Value::String(ChannelMode::Mock.as_str().to_string()));
                tx_row.insert("tradeNo".into(), Value::String(order_no.clone()));
                tx_row.insert("amountCents".into(), json!(amount_cents));
                tx_row.insert("status".into(), Value::String("PENDING".to_string()));
                tx_row.insert("idempotencyKey".into(), Value::String(token.clone()));
                tx_row.insert("rawNote".into(), Value::String(note));
                tx_row.insert("createdAt".into(), Value::String(format_datetime(&now_dt)));
                handle.insert(tx, tx_meta, &tx_row).await?;
                audit.record_tx(tx, None, "创建缴费订单", "支付订单", Some(&order_id),
                    &format!("账号：{}，项目：{}，业务类型：{}，金额：{}分", account, code, biz_type, amount_cents),
                    0, true, &ip).await;
                Ok::<(String, String), ApiError>((order_id, token))
            })
        })
        .await?;

        // ---- 组装订单响应与模拟收银台地址 ----
        let mut order = self.order_row_by_id(&order_id).await?;
        order.insert("mockToken".into(), Value::String(mock_token.clone()));
        order.insert("mockPath".into(), Value::String(format!("/pay/mock/{}", mock_token)));
        order.insert("mockUrl".into(), Value::String(self.mock_url(&settings, &mock_token, None)));
        order.insert("productName".into(), Value::String(text(&product, "name").unwrap_or_default()));
        order.insert("amountYuan".into(), Value::String(amount_yuan(amount_cents)));
        Ok(json!({"order": order, "mockToken": mock_token, "mockUrl": order["mockUrl"].clone()}))
    }

    /// 生成或复用订单当前有效的一次性模拟支付凭证，仅订单所有人可调用。
    pub async fn mock_token(
        &self,
        portal: &str,
        user: &PortalUser,
        order_id: &str,
        host: Option<&str>,
    ) -> Result<Value, ApiError> {
        self.require_mock_mode().await?;
        let order = self.order_row_by_id(order_id).await?;
        self.assert_owner(&order, portal, user)?;
        if text(&order, "status").as_deref() != Some("PENDING") {
            return Err(ApiError::conflict("订单状态已变更，请刷新后重试"));
        }
        let settings = self.load_settings().await?;
        let token = self.active_token_for_order(order_id).await?;
        let token = match token {
            Some(value) => value,
            None => self.issue_token_for_order(&order).await?,
        };
        Ok(json!({
            "token": token,
            "mockPath": format!("/pay/mock/{}", token),
            "mockUrl": self.mock_url(&settings, &token, host),
        }))
    }

    /// 凭一次性凭证读取手机端模拟收银台展示信息，不依赖登录态。
    pub async fn mock_page_info(&self, token: &str) -> Result<Value, ApiError> {
        self.require_mock_mode().await?;
        if !is_valid_token(token) {
            return Err(ApiError::not_found("支付凭证不存在或已失效"));
        }
        // ---- 查询待支付流水并核对有效期与订单一致性 ----
        let tx_meta = self.meta(PayTransaction::key())?;
        let mut q = Query::of(tx_meta);
        q.where_eq("idempotencyKey", SqlValue::Str(token.to_string()));
        q.where_eq("channel", SqlValue::Str(ChannelMode::Mock.as_str().to_string()));
        q.where_eq("status", SqlValue::Str("PENDING".to_string()));
        let tx_row = self.db.select_all(&q).await?.into_iter().next()
            .ok_or_else(|| ApiError::not_found("支付凭证不存在或已失效"))?;
        let order_id = text(&tx_row, "orderId")
            .ok_or_else(|| ApiError::not_found("支付凭证不存在或已失效"))?;
        let note = parse_note(&tx_row);
        let expire_at = note.get("expireAt").and_then(Value::as_str)
            .and_then(parse_datetime)
            .ok_or_else(|| ApiError::not_found("支付凭证不存在或已失效"))?;
        if now() > expire_at {
            return Err(ApiError::not_found("支付凭证已失效，请重新生成二维码"));
        }
        let order = self.order_row_by_id(&order_id).await?;
        if text(&order, "status").as_deref() != Some("PENDING")
            || text(&order, "channel").as_deref() != Some(ChannelMode::Mock.as_str())
            || order.get("amountCents") != tx_row.get("amountCents")
        {
            return Err(ApiError::not_found("支付凭证不存在或已失效"));
        }
        // ---- 读取收费项目并组装收银台展示信息 ----
        let product_id = text(&order, "productId").unwrap_or_default();
        let product = self.db.find_by_id(self.meta(PayProduct::key())?, &product_id).await?
            .ok_or_else(|| ApiError::not_found("收费项目不存在"))?;
        let cents = order.get("amountCents").and_then(Value::as_i64).unwrap_or(0);
        let encoded = urlencode(token);
        Ok(json!({
            "token": token,
            "orderNo": text(&order, "orderNo").unwrap_or_default(),
            "amountCents": cents,
            "amountYuan": amount_yuan(cents),
            "currency": CURRENCY,
            "productName": text(&product, "name").unwrap_or_default(),
            "description": text(&product, "name").unwrap_or_default(),
            "portal": text(&order, "portal").unwrap_or_default(),
            "status": "PENDING",
            "expireAt": format_datetime(&expire_at),
            "completePath": format!("/api/pay/mock/{}/complete", encoded),
            "failPath": format!("/api/pay/mock/{}/fail", encoded),
            "resultSuccessPath": format!("/pay/mock/{}?result=success", encoded),
            "resultFailPath": format!("/pay/mock/{}?result=failed", encoded),
        }))
    }

    /// 手机端点击「模拟支付完成」：校验凭证、流水与订单后推进为已支付并发放权益。
    pub async fn complete_mock(&self, token: &str, ip: &str) -> Result<Value, ApiError> {
        self.settle_mock(token, true, ip).await
    }

    /// 手机端点击「模拟支付失败」：记录失败状态，不改变订单应付金额。
    pub async fn fail_mock(&self, token: &str, ip: &str) -> Result<Value, ApiError> {
        self.settle_mock(token, false, ip).await
    }

    /// 用户侧订单列表，按入口与账号强制过滤。
    pub async fn list_orders(
        &self,
        portal: &str,
        user: &PortalUser,
        page: i64,
        size: i64,
        host: Option<&str>,
    ) -> Result<Value, ApiError> {
        let settings = self.load_settings().await?;
        let order_meta = self.meta(PayOrder::key())?;
        let mut q = Query::of(order_meta);
        q.where_eq("portal", SqlValue::Str(portal.to_string()));
        q.where_eq("userId", SqlValue::Str(user.id.clone()));
        q.order_by("expireAt", true);
        let paged = self.db.select_page(&q, page, size).await?;
        let product_names = self.product_name_map().await?;
        let items = self.decorate_orders(paged.rows, &product_names, &settings, host).await?;
        Ok(json!({
            "items": items,
            "total": paged.total,
            "page": paged.page,
            "size": paged.size,
            "pages": paged.pages,
        }))
    }

    /// 用户侧查询本人订单状态；电脑端轮询以服务端结果为准。
    pub async fn order_status(
        &self,
        portal: &str,
        user: &PortalUser,
        order_id: &str,
        host: Option<&str>,
    ) -> Result<Value, ApiError> {
        let settings = self.load_settings().await?;
        let order = self.order_row_by_id(order_id).await?;
        self.assert_owner(&order, portal, user)?;
        let names = self.product_name_map().await?;
        let mut items = self.decorate_orders(vec![order], &names, &settings, host).await?;
        Ok(items.remove(0))
    }

    /// 用户侧取消未支付订单，并同步作废对应的一次性支付凭证。
    pub async fn cancel_order(
        &self,
        portal: &str,
        user: &PortalUser,
        order_id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let db = self.db.clone();
        let handle = self.db.clone();
        let order_meta = self.meta(PayOrder::key())?;
        let tx_meta = self.meta(PayTransaction::key())?;
        let audit = self.audit.clone();
        let portal_owned = portal.to_string();
        let user_id = user.id.clone();
        let account = user.account.clone();
        let target = order_id.to_string();
        let ip = ip.to_string();
        db.transaction_strict(|tx| {
            Box::pin(async move {
                // ---- 锁定订单并校验入口归属与待支付状态 ----
                let order = lock_row(tx, order_meta, "id", SqlValue::Str(target.clone())).await?
                    .ok_or_else(|| ApiError::not_found("订单不存在"))?;
                if text(&order, "portal").as_deref() != Some(portal_owned.as_str())
                    || text(&order, "userId").as_deref() != Some(user_id.as_str())
                {
                    return Err(ApiError::not_found("订单不存在"));
                }
                if text(&order, "status").as_deref() != Some("PENDING") {
                    return Err(ApiError::conflict("当前订单状态不可取消"));
                }
                // ---- 更新订单状态并作废关联待支付流水 ----
                handle.update(tx, order_meta, &target, &json_map(&[("status", "CANCELLED")])).await?;
                let mut q = Query::of(tx_meta);
                q.where_eq("orderId", SqlValue::Str(target.clone()));
                q.where_eq("status", SqlValue::Str("PENDING".to_string()));
                let pending = handle.select_all_on(tx, &q).await?;
                for row in pending {
                    if let Some(id) = text(&row, "id") {
                        handle.update(tx, tx_meta, &id, &json_map(&[("status", "FAILED")])).await?;
                    }
                }
                // ---- 在同一事务内写审计并返回取消结果 ----
                audit.record_tx(tx, None, "取消缴费订单", "支付订单", Some(&target),
                    &format!("账号：{}", account), 0, true, &ip).await;
                Ok(json!({"id": target, "status": "CANCELLED"}))
            })
        })
        .await
    }

    /// 管理端订单列表，可按键筛选状态。
    pub async fn list_admin_orders(
        &self,
        page: i64,
        size: i64,
        status: Option<&str>,
    ) -> Result<Value, ApiError> {
        let settings = self.load_settings().await?;
        let order_meta = self.meta(PayOrder::key())?;
        let mut q = Query::of(order_meta);
        if let Some(status) = status.map(str::trim).filter(|s| !s.is_empty()) {
            q.where_eq("status", SqlValue::Str(status.to_string()));
        }
        q.order_by("expireAt", true);
        let paged = self.db.select_page(&q, page, size).await?;
        let names = self.product_name_map().await?;
        let items = self.decorate_orders(paged.rows, &names, &settings, None).await?;
        Ok(json!({
            "items": items,
            "total": paged.total,
            "page": paged.page,
            "size": paged.size,
            "pages": paged.pages,
        }))
    }

    // ---- 实际支付回调预留 ----

    /// 微信支付异步通知骨架：需先验签解密，再核对商户号、应用标识、商户订单号与金额，
    /// 幂等更新订单，并在状态未知时主动查单；未开通时返回业务提示，不伪装成功。
    pub async fn verify_wechat_notify(
        &self,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<Value, ApiError> {
        let settings = self.load_settings().await?;
        if ChannelMode::parse(&settings.mode) != ChannelMode::Wechat {
            return Err(ApiError::not_found("通知地址不存在"));
        }
        notify_skeleton("微信支付", headers, body)
    }

    /// 支付宝异步通知骨架：需验签并核对应用标识、商户订单号、金额与收款方，
    /// 交易状态符合要求后幂等更新，未开通时返回业务提示，不伪装成功。
    pub async fn verify_alipay_notify(
        &self,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<Value, ApiError> {
        let settings = self.load_settings().await?;
        if ChannelMode::parse(&settings.mode) != ChannelMode::Alipay {
            return Err(ApiError::not_found("通知地址不存在"));
        }
        notify_skeleton("支付宝", headers, body)
    }

    /// 主动查单骨架：真实通道只在服务端确认交易成功后入账，未开通时不返回成功。
    pub async fn query_real_order(&self, order_no: &str) -> Result<Value, ApiError> {
        let settings = self.load_settings().await?;
        if ChannelMode::parse(&settings.mode) == ChannelMode::Mock {
            return Err(ApiError::not_found("查询地址不存在"));
        }
        let _ = order_no;
        Err(ApiError::not_implemented(NOT_OPEN_MESSAGE))
    }

    // ---- 内部流程 ----

    /// 仅允许模拟支付模式访问模拟收银台接口，实际模式下统一按不存在处理。
    async fn require_mock_mode(&self) -> Result<(), ApiError> {
        if !self.is_mock_mode().await? {
            return Err(ApiError::not_found(MOCK_CLOSED_MESSAGE));
        }
        Ok(())
    }

    /// 校验订单属于当前入口与账号；不匹配时按不存在返回，防止枚举他人订单。
    fn assert_owner(&self, order: &Map<String, Value>, portal: &str, user: &PortalUser) -> Result<(), ApiError> {
        if text(order, "portal").as_deref() != Some(portal)
            || text(order, "userId").as_deref() != Some(user.id.as_str())
        {
            return Err(ApiError::not_found("订单不存在"));
        }
        Ok(())
    }

    /// 按主键读取订单行，不存在时返回订单不存在。
    async fn order_row_by_id(&self, id: &str) -> Result<Map<String, Value>, ApiError> {
        let meta = self.meta(PayOrder::key())?;
        self.db.find_by_id(meta, id).await?
            .ok_or_else(|| ApiError::not_found("订单不存在"))
    }

    /// 构建项目编号到名称的映射，仅用于订单列表展示，缺项时显示空名。
    async fn product_name_map(&self) -> Result<BTreeMap<String, String>, ApiError> {
        let mut out = BTreeMap::new();
        for row in self.db.select_all(&Query::of(self.meta(PayProduct::key())?)).await? {
            if let (Some(id), Some(name)) = (text(&row, "id"), text(&row, "name")) {
                out.insert(id, name);
            }
        }
        Ok(out)
    }

    /// 构造模拟收银台地址：优先使用管理端配置的局域网地址，否则按当前请求主机推导。
    fn mock_url(&self, settings: &PaymentSettings, token: &str, host: Option<&str>) -> String {
        let path = format!("/pay/mock/{}", urlencode(token));
        let base = settings.mockBaseUrl.trim().trim_end_matches('/');
        if !base.is_empty() {
            return format!("{}{}", base, path);
        }
        let host = host.map(str::trim).filter(|h| is_safe_host(h)).unwrap_or("127.0.0.1:8082");
        format!("http://{}{}", host, path)
    }

    /// 查找订单尚未过期的模拟支付凭证，可复用以免重复生成二维码；无有效凭证时返回 None。
    async fn active_token_for_order(&self, order_id: &str) -> Result<Option<String>, ApiError> {
        let tx_meta = self.meta(PayTransaction::key())?;
        let mut q = Query::of(tx_meta);
        q.where_eq("orderId", SqlValue::Str(order_id.to_string()));
        q.where_eq("channel", SqlValue::Str(ChannelMode::Mock.as_str().to_string()));
        q.where_eq("status", SqlValue::Str("PENDING".to_string()));
        for row in self.db.select_all(&q).await? {
            if let (Some(token), note) = (text(&row, "idempotencyKey"), parse_note(&row)) {
                let valid = note.get("expireAt").and_then(Value::as_str)
                    .and_then(parse_datetime)
                    .is_some_and(|expire| expire >= now());
                if valid {
                    return Ok(Some(token));
                }
            }
        }
        Ok(None)
    }

    /// 为订单新建一条 PENDING 模拟流水，凭证同时作为幂等键，有效期与订单 expireAt 对齐。
    async fn issue_token_for_order(
        &self,
        order: &Map<String, Value>,
    ) -> Result<String, ApiError> {
        let token = random_token();
        let now_dt = now();
        let expire_at = order.get("expireAt").and_then(Value::as_str)
            .and_then(parse_datetime)
            .unwrap_or_else(|| now_dt + Duration::minutes(ORDER_TTL_MINUTES));
        let note = json!({
            "kind": "MOCK_CASHIER",
            "orderNo": text(order, "orderNo").unwrap_or_default(),
            "amountCents": order.get("amountCents").cloned().unwrap_or(Value::Null),
            "expireAt": format_datetime(&expire_at),
        }).to_string();
        let mut row = Map::new();
        row.insert("orderId".into(), Value::String(text(order, "id").unwrap_or_default()));
        row.insert("channel".into(), Value::String(ChannelMode::Mock.as_str().to_string()));
        row.insert("tradeNo".into(), Value::String(text(order, "orderNo").unwrap_or_default()));
        row.insert("amountCents".into(), order.get("amountCents").cloned().unwrap_or(Value::Null));
        row.insert("status".into(), Value::String("PENDING".to_string()));
        row.insert("idempotencyKey".into(), Value::String(token.clone()));
        row.insert("rawNote".into(), Value::String(note));
        row.insert("createdAt".into(), Value::String(format_datetime(&now_dt)));
        let db = self.db.clone();
        let handle = self.db.clone();
        let meta = self.meta(PayTransaction::key())?;
        db.transaction_strict(|tx| {
            Box::pin(async move {
                handle.insert(tx, meta, &row).await?;
                Ok(())
            })
        })
        .await?;
        Ok(token)
    }

    /// 为订单补充项目名称、元金额、可取消标记与当前可用的模拟收银台地址。
    async fn decorate_orders(
        &self,
        rows: Vec<Map<String, Value>>,
        names: &BTreeMap<String, String>,
        settings: &PaymentSettings,
        host: Option<&str>,
    ) -> Result<Vec<Value>, ApiError> {
        let mut out = Vec::with_capacity(rows.len());
        for mut row in rows {
            let id = text(&row, "id").unwrap_or_default();
            let product_id = text(&row, "productId").unwrap_or_default();
            let name = names.get(&product_id).cloned().unwrap_or_default();
            let cents = row.get("amountCents").and_then(Value::as_i64).unwrap_or(0);
            let paid = text(&row, "status").as_deref() == Some("PAID");
            row.insert("productName".into(), Value::String(name));
            row.insert("amountYuan".into(), Value::String(amount_yuan(cents)));
            row.insert("isMock".into(), Value::Bool(text(&row, "channel").as_deref() == Some("MOCK")));
            if !paid {
                row.insert("canCancel".into(), Value::Bool(text(&row, "status").as_deref() == Some("PENDING")));
            } else {
                row.insert("canCancel".into(), Value::Bool(false));
            }
            if text(&row, "channel").as_deref() == Some(ChannelMode::Mock.as_str())
                && text(&row, "status").as_deref() == Some("PENDING")
            {
                if let Some(token) = self.active_token_for_order(&id).await? {
                    row.insert("mockToken".into(), Value::String(token.clone()));
                    row.insert("mockPath".into(), Value::String(format!("/pay/mock/{}", token)));
                    row.insert("mockUrl".into(), Value::String(self.mock_url(settings, &token, host)));
                }
            }
            out.push(Value::Object(row));
        }
        Ok(out)
    }

    /// 模拟支付结算：以凭证行与订单行的行级锁保证并发下只有一次成功入账。
    async fn settle_mock(&self, token: &str, success: bool, ip: &str) -> Result<Value, ApiError> {
        // ---- 凭证与订单加锁及有效性校验 ----
        self.require_mock_mode().await?;
        if !is_valid_token(token) {
            return Err(ApiError::not_found("支付凭证不存在或已失效"));
        }
        let settings = self.load_settings().await?;
        let registry = self.registry;
        let db = self.db.clone();
        let handle = self.db.clone();
        let audit = self.audit.clone();
        let order_meta = self.meta(PayOrder::key())?;
        let tx_meta = self.meta(PayTransaction::key())?;
        let product_meta = self.meta(PayProduct::key())?;
        let token_owned = token.to_string();
        let ip_owned = ip.to_string();
        db.transaction_strict(|tx| {
            Box::pin(async move {
                let tx_row = lock_row(tx, tx_meta, "idempotencyKey", SqlValue::Str(token_owned.clone())).await?
                    .ok_or_else(|| ApiError::not_found("支付凭证不存在或已失效"))?;
                if text(&tx_row, "channel").as_deref() != Some(ChannelMode::Mock.as_str())
                    || text(&tx_row, "status").as_deref() != Some("PENDING")
                {
                    return Err(ApiError::conflict("支付凭证已使用，请重新发起缴费"));
                }
                let note = parse_note(&tx_row);
                let expire_at = note.get("expireAt").and_then(Value::as_str)
                    .and_then(parse_datetime)
                    .ok_or_else(|| ApiError::not_found("支付凭证不存在或已失效"))?;
                if now() > expire_at {
                    return Err(ApiError::not_found("支付凭证已失效，请重新扫码"));
                }
                let order_id = text(&tx_row, "orderId")
                    .ok_or_else(|| ApiError::not_found("支付凭证不存在或已失效"))?;
                let order = lock_row(tx, order_meta, "id", SqlValue::Str(order_id.clone())).await?
                    .ok_or_else(|| ApiError::not_found("订单不存在"))?;
                if text(&order, "status").as_deref() != Some("PENDING")
                    || text(&order, "channel").as_deref() != Some(ChannelMode::Mock.as_str())
                    || order.get("amountCents") != tx_row.get("amountCents")
                {
                    return Err(ApiError::conflict("订单状态已变更，请勿重复提交"));
                }
                // ---- 流水与订单状态更新及权益发放 ----
                let tx_id = text(&tx_row, "id").unwrap_or_default();
                let order_no = text(&order, "orderNo").unwrap_or_default();
                let cents = order.get("amountCents").and_then(Value::as_i64).unwrap_or(0);
                let now_str = format_datetime(&now());
                let trade_no = if success { make_serial("M") } else { text(&tx_row, "tradeNo").unwrap_or_default() };
                let tx_status = if success { "SUCCESS" } else { "FAILED" };
                let mut updated_note = note;
                updated_note.insert("kind".into(), Value::String("MOCK_PAYMENT".to_string()));
                updated_note.insert("result".into(), Value::String(tx_status.to_string()));
                updated_note.insert("tradeNo".into(), Value::String(trade_no.clone()));
                let mut tx_update = Map::new();
                tx_update.insert("status".into(), Value::String(tx_status.to_string()));
                tx_update.insert("tradeNo".into(), Value::String(trade_no.clone()));
                tx_update.insert("rawNote".into(), Value::String(serde_json::to_string(&updated_note).unwrap_or_default()));
                handle.update(tx, tx_meta, &tx_id, &tx_update).await?;

                if success {
                    handle.update(tx, order_meta, &order_id, &json_map(&[
                        ("status", "PAID"),
                        ("paidAt", now_str.as_str()),
                    ])).await?;
                    let product_id = text(&order, "productId").unwrap_or_default();
                    let product = handle.find_by_id_tx(tx, product_meta, &product_id).await?
                        .unwrap_or_default();
                    apply_business_effect(&handle, tx, registry, &settings, &order, &product).await?;
                } else {
                    handle.update(tx, order_meta, &order_id, &json_map(&[("status", "FAILED")])).await?;
                }
                // ---- 审计留痕与结果返回 ----
                audit.record_tx(tx, None,
                    if success { "模拟支付完成" } else { "模拟支付失败" },
                    "支付订单", Some(&order_id),
                    &format!("订单号：{}，金额：{}分，模拟流水：{}", order_no, cents, trade_no),
                    0, success, &ip_owned).await;
                Ok(json!({
                    "status": if success { "PAID" } else { "FAILED" },
                    "orderId": order_id,
                    "orderNo": order_no,
                    "amountCents": cents,
                    "amountYuan": amount_yuan(cents),
                    "tradeNo": trade_no,
                    "channel": "MOCK",
                    "message": if success { "模拟支付已完成，未产生真实扣款" } else { "模拟支付未完成" },
                    "resultPath": if success { format!("/pay/mock/{}?result=success", urlencode(&token_owned)) }
                        else { format!("/pay/mock/{}?result=failed", urlencode(&token_owned)) },
                }))
            })
        })
        .await
    }
}

/// 回调核对骨架：先验签再核对商户号、应用标识、商户订单号与金额，
/// 幂等更新订单并在状态未知时主动查单；未开通时一律返回业务提示，不伪装成功。
fn notify_skeleton(channel: &str, headers: &BTreeMap<String, String>, body: &[u8]) -> Result<Value, ApiError> {
    let signature = if channel == "微信支付" {
        headers.get("wechatpay-signature").or_else(|| headers.get("signature"))
    } else {
        headers.get("sign").or_else(|| headers.get("signature"))
    };
    if signature.is_none_or(|v| v.trim().is_empty()) || body.is_empty() {
        return Err(ApiError::bad_request("通知内容不完整"));
    }
    Err(ApiError::not_implemented(NOT_OPEN_MESSAGE))
}

// ---- 业务联动 ----

/// 支付成功后按业务类型发放权益：优先按管理端配置的目标模型更新，
/// 否则在论文过程记录表写入对应阶段记录，并始终留下权益发放事件供业务模块消费。
async fn apply_business_effect(
    db: &Db,
    tx: &mut Tx<'_>,
    registry: &'static ModelRegistry,
    settings: &PaymentSettings,
    order: &Map<String, Value>,
    product: &Map<String, Value>,
) -> Result<(), ApiError> {
    let biz_type = text(product, "bizType").unwrap_or_default();
    let profile_id = text(order, "profileId").unwrap_or_default();
    let biz_ref = text(order, "bizRefId").unwrap_or_default();
    let order_no = text(order, "orderNo").unwrap_or_default();
    let target = if biz_ref.is_empty() { profile_id.clone() } else { biz_ref.clone() };

    let mut mapped = false;
    if let Some(mapping) = settings.effects.get(&biz_type) {
        if let Some(meta) = registry.get(&mapping.model) {
            mapped = apply_mapped_effect(db, tx, meta, mapping, &target).await?;
        }
    }
    if !mapped {
        if let Some((_, stage_code, stage_name, status, step_no)) = BIZ_EFFECTS.iter().find(|(code, _, _, _, _)| *code == biz_type) {
            if let Some(meta) = registry.get("disProgress") {
                insert_progress_effect(db, tx, meta, &order_no, &biz_ref, &profile_id, stage_code, stage_name, status, *step_no).await?;
            }
        }
    }
    if let Some(event_meta) = registry.get("businessEvent") {
        let mut row = Map::new();
        row.insert("model".into(), Value::String(if biz_type.is_empty() { "PAYMENT".to_string() } else { biz_type }));
        row.insert("action".into(), Value::String("PAYMENT_ENTITLEMENT".to_string()));
        row.insert("recordId".into(), Value::String(target));
        row.insert("occurredAt".into(), Value::String(format_datetime(&now())));
        db.insert(tx, event_meta, &row).await?;
    }
    Ok(())
}

/// 按管理端配置的模型与字段直接发放权益，仅在字段确实存在时执行。
async fn apply_mapped_effect(
    db: &Db,
    tx: &mut Tx<'_>,
    meta: &'static ModelMeta,
    mapping: &EffectMapping,
    target: &str,
) -> Result<bool, ApiError> {
    if mapping.field.is_empty() || target.is_empty() {
        return Ok(false);
    }
    let Some(field) = meta.field(&mapping.field) else { return Ok(false) };
    let where_field = if mapping.whereField.is_empty() {
        ["id", "studentId", "profileId", "paperId", "userId"]
            .iter()
            .find_map(|name| meta.field(name).map(|_| *name))
    } else {
        Some(mapping.whereField.as_str())
    };
    let Some(where_name) = where_field else { return Ok(false) };
    let Some(where_field) = meta.field(where_name) else { return Ok(false) };
    let dialect = db.dialect();
    let impl_ = dialect_impl(dialect);
    let col = impl_.quote(field.column);
    let where_col = impl_.quote(where_field.column);
    let table = impl_.quote(meta.table);
    let p1 = impl_.placeholder(1);
    let p2 = impl_.placeholder(2);
    let (assignments, value) = if mapping.mode.eq_ignore_ascii_case("INCREMENT") {
        (format!("{} = COALESCE({}, 0) + {}", col, col, p1), SqlValue::Long(1))
    } else {
        let flag = match field.rust {
            RustType::Bool => SqlValue::Bool(true),
            RustType::Int => SqlValue::Int(1),
            RustType::Long => SqlValue::Long(1),
            _ => SqlValue::Str("QUALIFIED".to_string()),
        };
        (format!("{} = {}", col, p1), flag)
    };
    let sql = sql::render(
        dialect,
        "update_rows",
        &json!({
            "table": table,
            "assignments": assignments,
            "where": format!("{} = {}", where_col, p2),
        }),
    )?;
    let stmt = SqlStatement { sql, params: vec![value, SqlValue::Str(target.to_string())] };
    Ok(db.execute_on(tx, &stmt).await? > 0)
}

/// 在过程记录表写入一条权益发放记录；字段以模型元数据为准，未知字段自动跳过。
#[allow(clippy::too_many_arguments)]
async fn insert_progress_effect(
    db: &Db,
    tx: &mut Tx<'_>,
    meta: &'static ModelMeta,
    order_no: &str,
    biz_ref: &str,
    profile_id: &str,
    stage_code: &str,
    stage_name: &str,
    status: &str,
    step_no: i32,
) -> Result<bool, ApiError> {
    let mut row = default_row(meta);
    let values: &[(&str, String)] = &[
        ("paperId", biz_ref.to_string()),
        ("submitterId", profile_id.to_string()),
        ("stageCode", stage_code.to_string()),
        ("stageName", stage_name.to_string()),
        ("status", status.to_string()),
        ("stepNo", step_no.to_string()),
        ("version", "1".to_string()),
        ("comment", format!("缴费权益已发放，订单号：{}", order_no)),
        ("submittedAt", format_datetime(&now())),
    ];
    for (name, value) in values {
        if meta.field(name).is_some() {
            row.insert((*name).to_string(), Value::String(value.clone()));
        }
    }
    db.insert(tx, meta, &row).await?;
    Ok(true)
}

/// 按模型元数据为所有非空字段填充类型匹配的零值，保证插入过程记录时不缺必填列。
fn default_row(meta: &ModelMeta) -> Map<String, Value> {
    let mut row = Map::new();
    for field in meta.column_fields() {
        if field.validator.not_null {
            let value = match field.rust {
                RustType::Int => json!(0),
                RustType::Long => json!(0_i64),
                RustType::Decimal => Value::String("0".to_string()),
                RustType::Bool => Value::Bool(false),
                RustType::Date => Value::String(now().format("%Y-%m-%d").to_string()),
                RustType::DateTime => Value::String(format_datetime(&now())),
                RustType::Bytes => Value::String(String::new()),
                _ => Value::String(String::new()),
            };
            row.insert(field.name.to_string(), value);
        }
    }
    row
}

// ---- 本地加密保险箱 ----

/// 凭据加密保险箱：部署密钥经 AES 派生固定主密钥，每次写入使用独立随机向量。
struct PaymentVault {
    key: [u8; 32],
}

/// 凭据加密保险箱的构造与加解密实现。
impl PaymentVault {
    /// 由部署密钥派生主密钥；空密钥也能构造，但启用实际通道前会被 secret_ready 拦截。
    fn new(secret: &str) -> Self {
        Self { key: derive_key(secret) }
    }

    /// 用 AES-256-GCM 加密配置 JSON，附带固定 AAD 与随机 12 字节 nonce，输出 `v1:` 前缀的 Base64。
    fn encrypt(&self, plain: &str) -> Result<String, ApiError> {
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let mut nonce = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let sealed = cipher
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain.as_bytes(), aad: b"ims-payment-settings-v1".as_slice() })
            .map_err(|_| ApiError::internal("支付配置无法保存"))?;
        let mut payload = Vec::with_capacity(nonce.len() + sealed.len());
        payload.extend_from_slice(&nonce);
        payload.extend_from_slice(&sealed);
        Ok(format!("v1:{}", STANDARD.encode(payload)))
    }

    /// 校验 `v1:` 前缀并解密配置；密钥不符、密文损坏或长度不足时统一返回配置不可读。
    fn decrypt(&self, sealed: &str) -> Result<String, ApiError> {
        let body = sealed.strip_prefix("v1:").ok_or_else(|| ApiError::internal("支付配置无法读取，请联系管理员"))?;
        let payload = STANDARD.decode(body).map_err(|_| ApiError::internal("支付配置无法读取，请联系管理员"))?;
        if payload.len() < 29 {
            return Err(ApiError::internal("支付配置无法读取，请联系管理员"));
        }
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let plain = cipher
            .decrypt(Nonce::from_slice(&payload[..12]), Payload { msg: &payload[12..], aad: b"ims-payment-settings-v1".as_slice() })
            .map_err(|_| ApiError::internal("支付配置无法读取，请联系管理员"))?;
        String::from_utf8(plain).map_err(|_| ApiError::internal("支付配置无法读取，请联系管理员"))
    }
}

/// 用部署密钥派生 32 字节主密钥，保证密钥不落源码、不因重启变化。
fn derive_key(secret: &str) -> [u8; 32] {
    let label = b"ims-payment-key-derive-v1";
    let mut seed = [0u8; 32];
    seed[..label.len()].copy_from_slice(label);
    for (index, byte) in secret.as_bytes().iter().enumerate() {
        seed[index % 32] ^= byte.wrapping_add((index / 32) as u8);
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&seed));
    let mut nonce = [0u8; 12];
    nonce[..8].copy_from_slice(b"ims-pay-");
    let sealed = cipher
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: b"payment-master-key-material".as_slice(), aad: label.as_slice() })
        .unwrap_or_default();
    let mut key = [0u8; 32];
    let take = sealed.len().min(key.len());
    key[..take].copy_from_slice(&sealed[..take]);
    key
}

// ---- 纯工具函数 ----

/// 将字符串键值对快捷组装为 JSON 对象，用于单字段更新。
fn json_map(pairs: &[(&str, &str)]) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert((*key).to_string(), Value::String((*value).to_string()));
    }
    map
}

/// 读取字符串列，非字符串或缺列返回 None。
fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_string)
}

/// 将流水 rawNote 解析为 JSON 对象，格式异常时返回空对象。
fn parse_note(row: &Map<String, Value>) -> Map<String, Value> {
    row.get("rawNote")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<Map<String, Value>>(raw).ok())
        .unwrap_or_default()
}

/// 解析 `YYYY-MM-DD HH:MM:SS` 格式的过期时间，用于凭证与订单时效校验。
fn parse_datetime(raw: &str) -> Option<NaiveDateTime> {
    chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S").ok()
}

/// 把分换算为「元.角分」展示串，负金额时取绝对值的小数部分。
fn amount_yuan(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents.abs() % 100)
}

/// 凭据脱敏：只保留后 4 位，长度不超过 4 时全部遮蔽，避免管理端泄露明文。
fn mask_secret(raw: &str) -> String {
    let chars: Vec<char> = raw.trim().chars().collect();
    if chars.len() <= 4 {
        return "****".to_string();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("****{}", tail)
}

/// 生成 32 字节密码学随机数的 URL 安全 Base64 凭证，作为一次性模拟支付令牌。
fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// 生成带时间戳与随机后缀的商户订单号或模拟流水号，降低碰撞概率。
fn make_serial(prefix: &str) -> String {
    let mut bytes = [0u8; 6];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!("{}{}{}", prefix, now().format("%Y%m%d%H%M%S"), hex_of(&bytes))
}

/// 将字节数组转为小写十六进制字符串。
fn hex_of(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 校验一次性凭证格式（43 位 URL 安全 Base64 字符），在查库前挡掉无效输入。
fn is_valid_token(token: &str) -> bool {
    token.len() == 43
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 按 RFC 3986 对凭证做 URL 编码，供收银台路径与回跳地址拼接。
fn urlencode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

/// 校验主机或 `host:port` 仅含安全字符且不含路径穿越，防止构造跳转地址时被注入。
fn is_safe_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 128
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-' | b'[' | b']'))
        && !host.contains("..")
}

/// 校验管理端配置的收银台基础地址：允许为空或 http(s) 加安全主机，拒绝其他协议与路径穿越。
fn is_safe_host_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Some(rest) = trimmed.strip_prefix("http://").or_else(|| trimmed.strip_prefix("https://")) else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    is_safe_host(host)
}

/// 以行级锁读取单行并按模型字段还原为 JSON，保证并发回调只有一次能推进状态。
async fn lock_row(
    tx: &mut Tx<'_>,
    meta: &'static ModelMeta,
    field_name: &str,
    value: SqlValue,
) -> Result<Option<Map<String, Value>>, ApiError> {
    let Some(field) = meta.field(field_name) else {
        return Err(ApiError::bad_request("查询字段不正确"));
    };
    let dialect = tx.dialect();
    let impl_ = dialect_impl(dialect);
    let alias = impl_.quote("t_");
    let columns = meta.column_fields();
    let select = columns
        .iter()
        .map(|f| {
            format!(
                "{}.{} AS {}",
                alias,
                impl_.quote(f.column),
                impl_.quote(&select_alias(f.column))
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sql = sql::render(
        dialect,
        "select_rows",
        &json!({
            "columns": select,
            "from": format!("{} AS {}", impl_.quote(meta.table), alias),
            "joins": Vec::<String>::new(),
            "where": format!("{}.{} = {}", alias, impl_.quote(field.column), impl_.placeholder(1)),
            "lock": sql::for_update_clause(dialect),
        }),
    )?;
    let stmt = SqlStatement { sql, params: vec![value] };
    let rows = Db::query_tx(tx, &stmt).await?;
    Ok(rows.into_iter().next().map(|values| {
        let mut row = Map::new();
        for (index, field) in columns.iter().enumerate() {
            if let Some(value) = values.get(index) {
                row.insert(field.name.to_string(), value.to_json(field.rust));
            }
        }
        row
    }))
}

// ---- 单元测试 ----
/// 覆盖本地密钥保险箱加解密、凭据脱敏与凭证/金额辅助函数的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 验证保险箱加解密可逆、密文不泄露明文以及短凭据脱敏规则。
    #[test]
    fn vault_roundtrip_and_redaction() {
        let vault = PaymentVault::new("deploy-secret-for-unit-test");
        let json = r#"{"mode":"WECHAT","wechat":{"apiV3Key":"SUPER_SECRET_VALUE"}}"#;
        let sealed = vault.encrypt(json).unwrap();
        assert!(!sealed.contains("SUPER_SECRET_VALUE"));
        assert_eq!(vault.decrypt(&sealed).unwrap(), json);
        assert_eq!(mask_secret("SUPER_SECRET_VALUE"), "****ALUE");
        assert_eq!(mask_secret("1234"), "****");
    }

    /// 验证随机凭证格式、分转元展示与主机白名单边界。
    #[test]
    fn token_and_amount_helpers() {
        let token = random_token();
        assert!(is_valid_token(&token));
        assert_eq!(amount_yuan(5000), "50.00");
        assert_eq!(amount_yuan(0), "0.00");
        assert!(is_safe_host("192.168.1.10:8082"));
        assert!(!is_safe_host("evil.com@192.168.1.10"));
    }
}
