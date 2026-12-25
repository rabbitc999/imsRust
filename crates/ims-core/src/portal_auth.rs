//! 用户侧账号与认证服务。
//!
//! 与系统管理端完全隔离：账号存于 `sys_portal_user`，令牌带侧别与入口编号，
//! 每次请求从库重建权限快照并核对失效标记。邮箱验证码与一次性确认凭证只保留
//! 摘要，验证码有效期 5 分钟、最多尝试 5 次，确认凭证 10 分钟且只能用一次。

use crate::audit::AuditService;
use crate::registry::ModelRegistry;
use ims_common::meta::ModelMeta;
use ims_common::util::{format_datetime, now};
use ims_common::ApiError;
use ims_db::dialect_manager::{dialect_impl, Dialect};
use ims_db::query::{Query, SqlStatement};
use ims_db::session::{Db, Tx};
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::{LoginUser, PasswordHasher, PortalUser, TokenService};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

// ---- 流程常量 ----

/// 验证码有效期（秒）。
const CODE_TTL_SECONDS: i64 = 300;
/// 验证码最多尝试次数。
const CODE_MAX_ATTEMPTS: i32 = 5;
/// 一次性确认凭证与首次设密凭证有效期（秒）。
const ONCE_TTL_SECONDS: i64 = 600;
/// 同一用途与邮箱的发码冷却时间（秒）。
const SEND_COOLDOWN_SECONDS: i64 = 60;
/// 管理端列表每页上限。
const MAX_PAGE_SIZE: i64 = 100;
/// 密码最大长度。
const MAX_PASSWORD_LENGTH: usize = 64;
/// 密码最小长度。
const MIN_PASSWORD_LENGTH: usize = 8;

/// 学生端入口编号。
pub const PORTAL_STUDENT: &str = "student";
/// 教师端入口编号。
pub const PORTAL_TEACHER: &str = "teacher";

/// 学生端允许登录的账号状态。
const STUDENT_LOGIN_STATUS: &str = "STUDYING";
/// 教师端允许登录的账号状态。
const TEACHER_LOGIN_STATUS: &str = "ACTIVE";

/// 学生端状态允许值。
const STUDENT_STATUSES: &[&str] = &["STUDYING", "GRADUATED", "SUSPENDED", "WITHDRAWN"];
/// 教师端状态允许值。
const TEACHER_STATUSES: &[&str] = &["ACTIVE", "ON_LEAVE", "RETIRED", "DISABLED"];

/// 无入口表记录时学生端使用的稳定主键。
const FALLBACK_STUDENT_PORTAL_ID: &str = "00000000-0000-4000-8000-000000000001";
/// 无入口表记录时教师端使用的稳定主键。
const FALLBACK_TEACHER_PORTAL_ID: &str = "00000000-0000-4000-8000-000000000002";

/// 管理端用户列表允许输出的字段白名单，密码摘要与失效标记永不入选。
const ADMIN_USER_FIELDS: &[&str] = &[
    "id",
    "portalId",
    "account",
    "name",
    "gender",
    "cohort",
    "status",
    "email",
    "emailVerified",
    "profileId",
    "departmentId",
    "createdAt",
];

/// 邮箱验证与确认凭证的用途。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyPurpose {
    /// 注册新账号。
    Register,
    /// 已登录修改密码。
    ChangePassword,
    /// 找回或重置密码。
    ResetPassword,
    /// 换绑邮箱：验证原邮箱。
    ChangeEmailUnbind,
    /// 换绑邮箱：验证新邮箱。
    ChangeEmailBind,
    /// 首次设置登录密码。
    FirstPassword,
}

/// 用途常量与接口中文名称之间的转换。
impl VerifyPurpose {
    /// 落库与校验使用的用途常量名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Register => "REGISTER",
            Self::ChangePassword => "CHANGE_PASSWORD",
            Self::ResetPassword => "RESET_PASSWORD",
            Self::ChangeEmailUnbind => "CHANGE_EMAIL_UNBIND",
            Self::ChangeEmailBind => "CHANGE_EMAIL_BIND",
            Self::FirstPassword => "FIRST_PASSWORD",
        }
    }

    /// 解析接口传入的用途，兼容中文业务名称。
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "REGISTER" | "注册" => Ok(Self::Register),
            "CHANGE_PASSWORD" | "修改密码" | "改密" => Ok(Self::ChangePassword),
            "RESET_PASSWORD" | "重置密码" | "找回密码" => Ok(Self::ResetPassword),
            "CHANGE_EMAIL_UNBIND" | "解绑邮箱" | "原邮箱" => Ok(Self::ChangeEmailUnbind),
            "CHANGE_EMAIL_BIND" | "绑定邮箱" | "新邮箱" => Ok(Self::ChangeEmailBind),
            "FIRST_PASSWORD" | "首次设密" | "首次设置密码" => Ok(Self::FirstPassword),
            _ => Err(ApiError::bad_request("验证用途不正确")),
        }
    }
}

/// 登录结果：成功登录或需要首次设置密码。
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum LoginOutcome {
    /// 密码校验通过，返回用户侧令牌与身份快照。
    Ready {
        /// 用户侧令牌。
        token: String,
        /// 从库重建的身份与权限快照。
        user: PortalUser,
    },
    /// 账号尚未设置密码，只返回一次性设密凭证，不签发业务令牌。
    NeedPasswordSetup {
        /// 一次性设密凭证，绑定账号与入口。
        setup_token: String,
        /// 面向用户的下一步提示。
        message: String,
    },
}

/// 邮箱验证码与一次性确认凭证的内部记录，只以摘要形式落库或仅存一次性摘要键。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CodeRecord {
    purpose: String,
    email: String,
    portal: String,
    uid: String,
    digest: String,
    attempts: i32,
    sent_at: i64,
    expires_at: i64,
    simulated: bool,
}

/// 一次性凭证载荷，明文只返回调用方一次，库内只保留其摘要键。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OnceRecord {
    kind: String,
    purpose: String,
    email: String,
    portal: String,
    uid: String,
    expires_at: i64,
    nonce: String,
}

/// 用户侧账号与认证服务。
pub struct PortalAuthService {
    db: Db,
    registry: &'static ModelRegistry,
    audit: AuditService,
    tokens: TokenService,
    /// 进程内随机秘值，与验证码一起参与摘要，避免库内摘要被离线比对。
    pepper: String,
    mock_code: String,
    mock_enabled: bool,
}

/// 用户侧认证服务：登录、邮箱验证码、密码/邮箱变更与管理端只读处置。
impl PortalAuthService {
    /// 构造服务；`tokens` 由管理端签名密钥构建，模拟验证码仅在模拟模式生效。
    pub fn new(
        db: Db,
        registry: &'static ModelRegistry,
        audit: AuditService,
        tokens: TokenService,
        mock_code: String,
        mock_enabled: bool,
    ) -> Self {
        let mut pepper_bytes = [0u8; 32];
        OsRng.fill_bytes(&mut pepper_bytes);
        Self {
            db,
            registry,
            audit,
            tokens,
            pepper: hex_encode(&pepper_bytes),
            mock_code: if mock_code.trim().is_empty() { "123456".to_string() } else { mock_code.trim().to_string() },
            mock_enabled,
        }
    }

    /// 是否运行在模拟验证模式；模拟模式下发码响应会直接回显验证码供联调。
    pub fn is_mock(&self) -> bool {
        self.mock_enabled
    }

    // ---- 登录与身份 ----

    /// 按入口编号与账号登录；状态不符或账号不存在统一返回同一失败提示。
    ///
    /// 密码摘要为空时返回一次性设密凭证，不签发业务令牌，业务接口仍不可访问。
    pub async fn login(&self, portal: &str, account: &str, password: &str) -> Result<LoginOutcome, ApiError> {
        let portal = valid_portal(portal)?;
        let account = account.trim();
        if account.is_empty() {
            return Err(ApiError::bad_request("请输入账号"));
        }
        // ---- 入口与账号状态校验：不存在或状态不符统一失败 ----
        let row = self.find_by_account(portal, account).await?;
        let allowed = row.as_ref().is_some_and(|r| login_status_allowed(portal, &str_val(r, "status").unwrap_or_default()));
        let Some(row) = row.filter(|_| allowed) else {
            self.audit.record_async(None, "账号登录", "用户侧账号", None, &format!("{}登录失败", portal_label(portal)), 0, false, "-");
            return Err(ApiError::unauthorized("账号或密码不正确"));
        };
        // ---- 密码摘要为空时签发首次设密凭证，不签发业务令牌 ----
        let uid = str_val(&row, "id").unwrap_or_default();
        let stored = str_val(&row, "passwordHash").unwrap_or_default();
        if stored.is_empty() {
            let setup_token = self.issue_once(OnceRecord {
                kind: "setup".to_string(),
                purpose: VerifyPurpose::FirstPassword.as_str().to_string(),
                email: str_val(&row, "email").unwrap_or_default(),
                portal: portal.to_string(),
                uid: uid.clone(),
                expires_at: now_ts() + ONCE_TTL_SECONDS,
                nonce: random_hex(16),
            }).await?;
            self.audit.record_async(None, "首次设置密码", "用户侧账号", Some(&uid), &format!("{}账号需要设置密码", portal_label(portal)), 0, true, "-");
            return Ok(LoginOutcome::NeedPasswordSetup {
                setup_token,
                message: "该账号尚未设置密码，请先设置登录密码".to_string(),
            });
        }
        // ---- 校验密码并在需要时静默升级摘要 ----
        if !PasswordHasher::matches(password, &stored) {
            self.audit.record_async(None, "账号登录", "用户侧账号", Some(&uid), &format!("{}登录失败", portal_label(portal)), 0, false, "-");
            return Err(ApiError::unauthorized("账号或密码不正确"));
        }
        if PasswordHasher::needs_upgrade(&stored) {
            let mut tx = self.db.begin().await?;
            let mut body = Map::new();
            body.insert("passwordHash".into(), Value::String(PasswordHasher::hash(password)));
            self.db.update(&mut tx, self.account_meta()?, &uid, &body).await?;
            tx.commit().await.map_err(internal)?;
        }
        // ---- 重建权限快照、签发业务令牌并记成功审计 ----
        let permissions = self.permissions_of(portal).await?;
        let user = self.snapshot(&row, portal, permissions);
        let token = self.tokens.issue_portal(&user.id, user.token_version, portal);
        self.audit.record_async(None, "账号登录", "用户侧账号", Some(&user.id), &format!("{}登录成功", portal_label(portal)), 0, true, "-");
        Ok(LoginOutcome::Ready { token, user })
    }

    /// 校验请求头中的用户侧令牌，并从库重建权限快照与账号状态。
    pub async fn authenticate(&self, header: Option<&str>, portal: &str) -> Result<PortalUser, ApiError> {
        let portal = valid_portal(portal)?;
        let token = bearer(header).ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        let claims = self.tokens.verify(token)?;
        if !TokenService::is_portal(&claims, portal) {
            return Err(ApiError::unauthorized("登录状态已失效，请重新登录"));
        }
        let row = self.db.find_by_id(self.account_meta()?, &claims.uid).await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        if claims.ver != int_val(&row, "tokenVersion").unwrap_or(0) {
            return Err(ApiError::unauthorized("登录状态已失效，请重新登录"));
        }
        self.check_portal_and_status(&row, portal).await?;
        let permissions = self.permissions_of(portal).await?;
        Ok(self.snapshot(&row, portal, permissions))
    }

    /// 按主键从库重新加载用户侧身份与权限，供工具执行前核对失效标记。
    pub async fn load_portal_user(&self, uid: &str, portal: &str) -> Result<PortalUser, ApiError> {
        let portal = valid_portal(portal)?;
        let row = self.db.find_by_id(self.account_meta()?, uid).await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        self.check_portal_and_status(&row, portal).await?;
        let permissions = self.permissions_of(portal).await?;
        Ok(self.snapshot(&row, portal, permissions))
    }

    /// 退出登录：递增失效标记，使该账号此前签发的全部令牌立即失效。
    pub async fn logout(&self, header: Option<&str>, portal: &str, ip: &str) -> Result<(), ApiError> {
        let user = self.authenticate(header, portal).await?;
        self.bump_version(&user.id, ip).await
    }

    // ---- 邮箱验证码与确认凭证 ----

    /// 发送邮箱验证码；验证码只存摘要，模拟模式在响应中直接给出验证码并标注模拟。
    ///
    /// 无论邮箱是否绑定账号，响应口径保持一致，避免泄露账号是否存在。
    pub async fn send_email_code(
        &self,
        portal: &str,
        purpose: VerifyPurpose,
        email: &str,
        uid: Option<&str>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let portal = valid_portal(portal)?;
        let email = normalize_email(email)?;
        let uid = match uid {
            Some(value) => value.trim().to_string(),
            None => self.find_by_email(&email).await?
                .and_then(|row| str_val(&row, "id"))
                .unwrap_or_default(),
        };
        // ---- 按用途与邮箱检查发码冷却时间 ----
        let key = self.code_key(purpose, &email, portal);
        if let Some(existing) = self.kv_get(&key).await? {
            let record: CodeRecord = serde_json::from_str(&existing).unwrap_or_else(|_| CodeRecord {
                purpose: String::new(), email: String::new(), portal: String::new(),
                uid: String::new(), digest: String::new(), attempts: 0, sent_at: 0,
                expires_at: 0, simulated: false,
            });
            if record.sent_at + SEND_COOLDOWN_SECONDS > now_ts() {
                return Err(ApiError::bad_request("发送过于频繁，请稍后重试"));
            }
        }
        // ---- 生成验证码并仅保存带盐摘要 ----
        let code = self.generate_code()?;
        let record = CodeRecord {
            purpose: purpose.as_str().to_string(),
            email: email.clone(),
            portal: portal.to_string(),
            uid: uid.clone(),
            digest: code_digest(&self.pepper, purpose, &email, portal, &uid, &code),
            attempts: 0,
            sent_at: now_ts(),
            expires_at: now_ts() + CODE_TTL_SECONDS,
            simulated: self.mock_enabled,
        };
        // ---- 事务内保存验证码记录并写审计 ----
        let mut tx = self.db.begin().await?;
        self.kv_set(&mut tx, &key, &serde_json::to_string(&record).map_err(internal)?).await?;
        self.audit.record_tx(&mut tx, None, "发送邮箱验证码", "用户侧账号", Some(&uid),
            &format!("{} {} 发送验证码{}", portal_label(portal), purpose.as_str(), if self.mock_enabled { "（模拟）" } else { "" }),
            0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        // ---- 按模拟开关返回统一口径结果 ----
        if self.mock_enabled {
            Ok(json!({
                "ok": true,
                "simulated": true,
                "message": format!("模拟模式：验证码为 {}，仅用于本地联调", code),
                "mockCode": code
            }))
        } else {
            Ok(json!({"ok": true, "simulated": false, "message": "验证码已发送，请查收邮件"}))
        }
    }

    /// 校验邮箱验证码（5 分钟有效、最多尝试 5 次、常量时间比对摘要）；
    /// 通过后立即作废验证码，并签发 10 分钟一次性确认凭证。
    pub async fn verify_email_code(
        &self,
        portal: &str,
        purpose: VerifyPurpose,
        email: &str,
        code: &str,
        uid: Option<&str>,
        ip: &str,
    ) -> Result<String, ApiError> {
        let portal = valid_portal(portal)?;
        let email = normalize_email(email)?;
        let uid = uid.unwrap_or("").trim().to_string();
        // ---- 读取验证码并校验有效期、用途与归属 ----
        let key = self.code_key(purpose, &email, portal);
        let raw = self.kv_get(&key).await?.ok_or_else(|| ApiError::bad_request("验证码不正确或已失效"))?;
        let mut record: CodeRecord = serde_json::from_str(&raw).map_err(|_| ApiError::bad_request("验证码不正确或已失效"))?;
        let ts = now_ts();
        if record.expires_at < ts || record.attempts >= CODE_MAX_ATTEMPTS
            || record.purpose != purpose.as_str() || record.email != email || record.portal != portal
            || (!record.uid.is_empty() && !uid.is_empty() && record.uid != uid)
        {
            self.kv_delete_direct(&key).await?;
            self.audit.record_async(None, "校验邮箱验证码", "用户侧账号", Some(&uid),
                &format!("{} {} 验证码失效", portal_label(portal), purpose.as_str()), 0, false, ip);
            return Err(ApiError::bad_request("验证码不正确或已失效"));
        }
        // ---- 常量时间比对摘要，错误时累计尝试次数 ----
        let expected = code_digest(&self.pepper, purpose, &email, portal, &uid, code.trim());
        if !constant_time_eq(&record.digest, &expected) {
            record.attempts += 1;
            let mut tx = self.db.begin().await?;
            if record.attempts >= CODE_MAX_ATTEMPTS {
                self.kv_delete(&mut tx, &key).await?;
            } else {
                self.kv_set(&mut tx, &key, &serde_json::to_string(&record).map_err(internal)?).await?;
            }
            self.audit.record_tx(&mut tx, None, "校验邮箱验证码", "用户侧账号", Some(&uid),
                &format!("{} {} 验证码错误", portal_label(portal), purpose.as_str()), 0, false, ip).await;
            tx.commit().await.map_err(internal)?;
            return Err(ApiError::bad_request("验证码不正确或已失效"));
        }
        // ---- 通过后作废验证码并在同一事务签发一次性确认凭证 ----
        let confirm = OnceRecord {
            kind: "confirm".to_string(),
            purpose: purpose.as_str().to_string(),
            email: email.clone(),
            portal: portal.to_string(),
            uid: uid.clone(),
            expires_at: ts + ONCE_TTL_SECONDS,
            nonce: random_hex(16),
        };
        let mut tx = self.db.begin().await?;
        self.kv_delete(&mut tx, &key).await?;
        let token = self.issue_once_tx(&mut tx, confirm).await?;
        self.audit.record_tx(&mut tx, None, "校验邮箱验证码", "用户侧账号", Some(&uid),
            &format!("{} {} 邮箱验证通过", portal_label(portal), purpose.as_str()), 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(token)
    }

    /// 为已登录账号把邮箱验证码换成指定用途的一次性确认凭证。
    ///
    /// 当前账号的绑定邮箱只从库读取，不接受客户端传入，避免把验证码发往他人邮箱。
    pub async fn confirm_for_current_user(
        &self,
        portal: &str,
        uid: &str,
        purpose: VerifyPurpose,
        code: &str,
        ip: &str,
    ) -> Result<String, ApiError> {
        let portal = valid_portal(portal)?;
        let row = self.db.find_by_id(self.account_meta()?, uid).await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        let email = str_val(&row, "email").unwrap_or_default();
        self.verify_email_code(portal, purpose, &email, code, Some(uid), ip).await
    }

    /// 首次设置登录密码：核对一次性设密凭证后写入密码摘要并递增失效标记。
    ///
    /// 不填写邮箱时直接设密并保留原绑定邮箱；填写邮箱时按确认凭证或验证码完成邮箱验证，
    /// 模拟联调模式允许把首次填写的邮箱绑定到该账号。
    #[allow(clippy::too_many_arguments)]
    pub async fn setup_password(
        &self,
        portal: &str,
        setup_token: &str,
        email: &str,
        code: &str,
        confirm_token: Option<&str>,
        new_password: &str,
        ip: &str,
    ) -> Result<LoginOutcome, ApiError> {
        let portal = valid_portal(portal)?;
        let email_input = email.trim();
        let email = if email_input.is_empty() { String::new() } else { normalize_email(email_input)? };
        require_strong(new_password)?;
        let setup = self.consume_once(setup_token, "setup").await?;
        if setup.portal != portal || setup.purpose != VerifyPurpose::FirstPassword.as_str() {
            return Err(ApiError::unauthorized("设密凭证已失效，请重新登录"));
        }
        let row = self.db.find_by_id(self.account_meta()?, &setup.uid).await?
            .ok_or_else(|| ApiError::unauthorized("设密凭证已失效，请重新登录"))?;
        self.check_portal_and_status(&row, portal).await?;
        // ---- 邮箱核对：不填写邮箱时直接设密；填写时真实发信须与原绑定一致，模拟联调可改绑 ----
        let bound_email = str_val(&row, "email").unwrap_or_default();
        let same_email = bound_email.eq_ignore_ascii_case(&email);
        if !email.is_empty() {
            if !same_email && !self.mock_enabled {
                return Err(ApiError::bad_request("邮箱与该账号绑定的邮箱不一致"));
            }
            match confirm_token {
                Some(token) => {
                    let record = self.consume_once(token, "confirm").await?;
                    self.require_confirm(&record, VerifyPurpose::FirstPassword, portal, &email, &setup.uid)?;
                }
                None => {
                    let token = self.verify_email_code(portal, VerifyPurpose::FirstPassword, &email, code, Some(&setup.uid), ip).await?;
                    self.consume_once(&token, "confirm").await?;
                }
            }
        }
        let version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let mut body = Map::new();
        body.insert("passwordHash".into(), Value::String(PasswordHasher::hash(new_password)));
        body.insert("tokenVersion".into(), json!(version));
        if !email.is_empty() {
            body.insert("emailVerified".into(), Value::Bool(true));
            if !same_email {
                body.insert("email".into(), Value::String(email));
            }
        }
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.account_meta()?, &setup.uid, &body).await?;
        self.audit.record_tx(&mut tx, None, "首次设置密码", "用户侧账号", Some(&setup.uid),
            &format!("{}账号完成设密", portal_label(portal)), 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        let permissions = self.permissions_of(portal).await?;
        let user = self.snapshot(&row, portal, permissions);
        let token = self.tokens.issue_portal(&user.id, version, portal);
        Ok(LoginOutcome::Ready { token, user })
    }

    /// 学生端注册：校验邮箱确认凭证后建立账号，不信任客户端传入的归属字段。
    #[allow(clippy::too_many_arguments)]
    pub async fn register(
        &self,
        portal: &str,
        account: &str,
        password: &str,
        name: &str,
        gender: &str,
        cohort: Option<i32>,
        email: &str,
        confirm_token: &str,
        ip: &str,
    ) -> Result<LoginOutcome, ApiError> {
        // ---- 入口、字段与密码强度校验及一次性凭证核对 ----
        let portal = valid_portal(portal)?;
        if portal != PORTAL_STUDENT {
            return Err(ApiError::forbidden("仅学生端支持自助注册"));
        }
        let email = normalize_email(email)?;
        let account = account.trim();
        let name = name.trim();
        if account.len() < 3 || account.len() > 64 || !account.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
            return Err(ApiError::bad_request("登录账号需为 3–64 位字母、数字或下划线"));
        }
        if name.is_empty() || name.chars().count() > 32 {
            return Err(ApiError::bad_request("姓名不能为空且最长 32 个字符"));
        }
        require_strong(password)?;
        let confirm = self.consume_once(confirm_token, "confirm").await?;
        self.require_confirm(&confirm, VerifyPurpose::Register, portal, &email, "")?;
        // ---- 账号与邮箱唯一性检查 ----
        let portal_id = self.portal_id(portal).await?;
        let mut q = Query::of(self.account_meta()?);
        q.where_eq("portalId", SqlValue::Str(portal_id.clone()));
        q.where_eq("account", SqlValue::Str(account.to_string()));
        if self.db.count(&q).await? > 0 {
            return Err(ApiError::conflict("该登录账号已存在，请直接登录"));
        }
        if self.email_in_use(&email).await? {
            return Err(ApiError::conflict("该邮箱已绑定其他账号"));
        }
        // ---- 事务内建号、审计与签发令牌 ----
        let mut row = Map::new();
        row.insert("portalId".into(), Value::String(portal_id));
        row.insert("account".into(), Value::String(account.to_string()));
        row.insert("passwordHash".into(), Value::String(PasswordHasher::hash(password)));
        row.insert("name".into(), Value::String(name.to_string()));
        row.insert("gender".into(), Value::String(gender.trim().to_string()));
        row.insert("cohort".into(), cohort.map(Value::from).unwrap_or(Value::Null));
        row.insert("status".into(), Value::String(STUDENT_LOGIN_STATUS.to_string()));
        row.insert("email".into(), Value::String(email));
        row.insert("emailVerified".into(), Value::Bool(true));
        row.insert("profileId".into(), Value::String(String::new()));
        row.insert("departmentId".into(), Value::String(String::new()));
        row.insert("tokenVersion".into(), json!(0i64));
        row.insert("createdAt".into(), Value::String(format_datetime(&now())));
        let mut tx = self.db.begin().await?;
        let uid = self.db.insert(&mut tx, self.account_meta()?, &row).await?;
        self.audit.record_tx(&mut tx, None, "用户侧注册", "用户侧账号", Some(&uid), "学生端注册成功", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        let permissions = self.permissions_of(portal).await?;
        let user = self.snapshot(&row, portal, permissions);
        let token = self.tokens.issue_portal(&uid, 0, portal);
        Ok(LoginOutcome::Ready { token, user })
    }

    /// 已登录修改密码：校验原密码与邮箱确认凭证，成功后作废旧令牌。
    #[allow(clippy::too_many_arguments)]
    pub async fn change_password(
        &self,
        portal: &str,
        user: &PortalUser,
        current_password: &str,
        new_password: &str,
        confirm_token: &str,
        ip: &str,
    ) -> Result<LoginOutcome, ApiError> {
        let portal = valid_portal(portal)?;
        require_strong(new_password)?;
        let row = self.db.find_by_id(self.account_meta()?, &user.id).await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        self.check_portal_and_status(&row, portal).await?;
        let stored = str_val(&row, "passwordHash").unwrap_or_default();
        if !PasswordHasher::matches(current_password, &stored) {
            self.audit.record_async(None, "修改密码", "用户侧账号", Some(&user.id), "原密码不正确", 0, false, ip);
            return Err(ApiError::bad_request("原密码不正确"));
        }
        let email = str_val(&row, "email").unwrap_or_default();
        let confirm = self.consume_once(confirm_token, "confirm").await?;
        self.require_confirm(&confirm, VerifyPurpose::ChangePassword, portal, &email, &user.id)?;
        let version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let mut body = Map::new();
        body.insert("passwordHash".into(), Value::String(PasswordHasher::hash(new_password)));
        body.insert("tokenVersion".into(), json!(version));
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.account_meta()?, &user.id, &body).await?;
        self.audit.record_tx(&mut tx, None, "修改密码", "用户侧账号", Some(&user.id), "修改密码成功", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        let permissions = self.permissions_of(portal).await?;
        let snapshot = self.snapshot(&row, portal, permissions);
        let token = self.tokens.issue_portal(&snapshot.id, version, portal);
        Ok(LoginOutcome::Ready { token, user: snapshot })
    }

    /// 未登录找回密码：校验邮箱确认凭证后设置新密码并作废旧令牌。
    pub async fn reset_password(
        &self,
        portal: &str,
        email: &str,
        new_password: &str,
        confirm_token: &str,
        ip: &str,
    ) -> Result<LoginOutcome, ApiError> {
        let portal = valid_portal(portal)?;
        let email = normalize_email(email)?;
        require_strong(new_password)?;
        let confirm = self.consume_once(confirm_token, "confirm").await?;
        self.require_confirm(&confirm, VerifyPurpose::ResetPassword, portal, &email, "")?;
        let row = self.find_by_email(&email).await?
            .ok_or_else(|| ApiError::bad_request("验证已失效，请重新验证邮箱"))?;
        self.check_portal_and_status(&row, portal).await?;
        let uid = str_val(&row, "id").unwrap_or_default();
        let version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let mut body = Map::new();
        body.insert("passwordHash".into(), Value::String(PasswordHasher::hash(new_password)));
        body.insert("tokenVersion".into(), json!(version));
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.account_meta()?, &uid, &body).await?;
        self.audit.record_tx(&mut tx, None, "重置密码", "用户侧账号", Some(&uid), "找回密码成功", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        let permissions = self.permissions_of(portal).await?;
        let user = self.snapshot(&row, portal, permissions);
        let token = self.tokens.issue_portal(&uid, version, portal);
        Ok(LoginOutcome::Ready { token, user })
    }

    /// 换绑邮箱：同时校验原邮箱解绑凭证与新邮箱绑定凭证，成功后作废旧令牌。
    pub async fn change_email(
        &self,
        portal: &str,
        user: &PortalUser,
        confirm_unbind: &str,
        confirm_bind: &str,
        ip: &str,
    ) -> Result<LoginOutcome, ApiError> {
        let portal = valid_portal(portal)?;
        let row = self.db.find_by_id(self.account_meta()?, &user.id).await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        self.check_portal_and_status(&row, portal).await?;
        let old_email = str_val(&row, "email").unwrap_or_default();
        let unbind = self.consume_once(confirm_unbind, "confirm").await?;
        let bind = self.consume_once(confirm_bind, "confirm").await?;
        self.require_confirm(&unbind, VerifyPurpose::ChangeEmailUnbind, portal, &old_email, &user.id)?;
        self.require_confirm(&bind, VerifyPurpose::ChangeEmailBind, portal, &bind.email.clone(), &user.id)?;
        if bind.email == old_email || self.email_in_use(&bind.email).await? {
            return Err(ApiError::conflict("新邮箱已被使用，请更换后重试"));
        }
        let version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let mut body = Map::new();
        body.insert("email".into(), Value::String(bind.email.clone()));
        body.insert("emailVerified".into(), Value::Bool(true));
        body.insert("tokenVersion".into(), json!(version));
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.account_meta()?, &user.id, &body).await?;
        self.audit.record_tx(&mut tx, None, "更换绑定邮箱", "用户侧账号", Some(&user.id), "邮箱换绑成功", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        let mut updated = row.clone();
        updated.insert("email".into(), Value::String(bind.email));
        let permissions = self.permissions_of(portal).await?;
        let snapshot = self.snapshot(&updated, portal, permissions);
        let token = self.tokens.issue_portal(&snapshot.id, version, portal);
        Ok(LoginOutcome::Ready { token, user: snapshot })
    }

    /// 短信验证接口预留：一期不发送也不校验短信，只返回业务化提示。
    pub fn sms_unavailable(&self, ip: &str) -> ApiError {
        self.audit.record_async(None, "短信验证请求", "用户侧账号", None, "短信验证暂未开通", 0, false, ip);
        ApiError::not_implemented("暂未开通短信验证，请使用邮箱验证")
    }

    // ---- 管理端只读与密码处置 ----

    /// 管理端分页查询用户侧账号，输出字段走白名单，密码摘要永不读取。
    #[allow(clippy::too_many_arguments)]
    pub async fn admin_list_users(
        &self,
        portal: Option<&str>,
        keyword: Option<&str>,
        sort: Option<&str>,
        order: Option<&str>,
        page: i64,
        size: i64,
    ) -> Result<Value, ApiError> {
        // ---- 入口与关键字条件组装（参数绑定与 LIKE 转义） ----
        let meta = self.account_meta()?;
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        let mut params: Vec<SqlValue> = Vec::new();
        let mut wheres: Vec<String> = Vec::new();
        if let Some(portal) = portal.filter(|s| !s.trim().is_empty()) {
            let portal = valid_portal(portal)?;
            let portal_id = self.portal_id(portal).await?;
            let placeholder = push_sql_param(&mut params, SqlValue::Str(portal_id), impl_);
            wheres.push(format!(
                "{} = {}",
                quoted_column(dialect, meta, "portalId")?,
                placeholder
            ));
        }
        if let Some(kw) = keyword.map(str::trim).filter(|s| !s.is_empty()) {
            if kw.chars().count() > 64 {
                return Err(ApiError::bad_request("搜索内容过长"));
            }
            let pattern = format!("%{}%", escape_like(kw));
            let mut ors = Vec::new();
            // 模糊匹配统一忽略大小写，并按当前方言追加 LIKE 转义字符子句。
            for field in ["account", "name", "email"] {
                let placeholder = push_sql_param(&mut params, SqlValue::Str(pattern.clone()), impl_);
                ors.push(format!(
                    "LOWER({}) LIKE LOWER({}){}",
                    quoted_column(dialect, meta, field)?,
                    placeholder,
                    sql::like_escape_clause(dialect)
                ));
            }
            wheres.push(format!("({})", ors.join(" OR ")));
        }
        let where_sql = wheres.join(" AND ");
        // ---- 总数统计与排序白名单 ----
        let count_sql = sql::render(
            dialect,
            "count_rows",
            &json!({
                "from": impl_.quote(meta.table),
                "joins": Vec::<String>::new(),
                "where": where_sql,
            }),
        )?;
        let count_stmt = SqlStatement { sql: count_sql, params: params.clone() };
        let total = self.db.query(&count_stmt).await?.first().and_then(|r| r.first())
            .and_then(|v| match v { SqlValue::Long(n) => Some(*n), SqlValue::Int(n) => Some(i64::from(*n)), _ => None })
            .unwrap_or(0);
        let page = page.max(1);
        let size = size.clamp(1, MAX_PAGE_SIZE);
        let sort_field = match sort.unwrap_or("createdAt") {
            "account" => "account",
            "name" => "name",
            "status" => "status",
            "cohort" => "cohort",
            _ => "createdAt",
        };
        let direction = if order.map(str::to_ascii_lowercase).as_deref() == Some("asc") { "ASC" } else { "DESC" };
        let columns: Vec<String> = ADMIN_USER_FIELDS.iter().map(|f| quoted_column(dialect, meta, f))
            .collect::<Result<Vec<_>, _>>()?;
        let limit_p = push_sql_param(&mut params, SqlValue::Long(size), impl_);
        let offset_p = push_sql_param(&mut params, SqlValue::Long((page - 1).saturating_mul(size)), impl_);
        // ---- 按白名单列查询并组装分页结果 ----
        let sql = sql::render(
            dialect,
            "select_rows",
            &json!({
                "columns": columns.join(", "),
                "from": impl_.quote(meta.table),
                "joins": Vec::<String>::new(),
                "where": where_sql,
                "order_by": format!("{} {}", quoted_column(dialect, meta, sort_field)?, direction),
                "page": format!("LIMIT {} OFFSET {}", limit_p, offset_p),
            }),
        )?;
        let stmt = SqlStatement { sql, params };
        let rows = self.db.query(&stmt).await?
            .iter()
            .map(|values| zip_admin_row(meta, values))
            .collect::<Result<Vec<_>, _>>()?;
        let pages = if total == 0 { 0 } else { (total + size - 1) / size };
        Ok(json!({"rows": rows, "total": total, "page": page, "size": size, "pages": pages}))
    }

    /// 管理端查看用户侧账号详情，输出字段走白名单。
    pub async fn admin_get_user(&self, id: &str) -> Result<Value, ApiError> {
        let meta = self.account_meta()?;
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        let columns: Vec<String> = ADMIN_USER_FIELDS.iter().map(|f| quoted_column(dialect, meta, f))
            .collect::<Result<Vec<_>, _>>()?;
        let sql = sql::render(
            dialect,
            "select_rows",
            &json!({
                "columns": columns.join(", "),
                "from": impl_.quote(meta.table),
                "joins": Vec::<String>::new(),
                "where": format!("{} = {}", quoted_column(dialect, meta, "id")?, impl_.placeholder(1)),
            }),
        )?;
        let stmt = SqlStatement {
            sql,
            params: vec![SqlValue::Str(id.to_string())],
        };
        self.db.query(&stmt).await?.first()
            .map(|values| zip_admin_row(meta, values))
            .transpose()?
            .ok_or_else(|| ApiError::not_found("账号不存在"))
    }

    /// 管理端调整账号状态，同时递增失效标记使旧令牌立即失效。
    pub async fn admin_update_status(
        &self,
        admin: &LoginUser,
        id: &str,
        status: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let row = self.db.find_by_id(self.account_meta()?, id).await?
            .ok_or_else(|| ApiError::not_found("账号不存在"))?;
        let portal = self.portal_of_id(&str_val(&row, "portalId").unwrap_or_default()).await?;
        let allowed = if portal == PORTAL_STUDENT { STUDENT_STATUSES } else { TEACHER_STATUSES };
        let status = status.trim();
        if !allowed.contains(&status) {
            return Err(ApiError::bad_request("账号状态不在允许范围内"));
        }
        let version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let mut body = Map::new();
        body.insert("status".into(), Value::String(status.to_string()));
        body.insert("tokenVersion".into(), json!(version));
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.account_meta()?, id, &body).await?;
        self.audit.record_tx(&mut tx, Some(admin), "调整账号状态", "用户侧账号", Some(id),
            &format!("{}账号状态调整为 {}", portal_label(&portal), status), 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        self.admin_get_user(id).await
    }

    /// 管理端清空账号密码并作废旧令牌，绝不查看、返回或代为设置密码。
    pub async fn admin_clear_password(
        &self,
        admin: &LoginUser,
        id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let row = self.db.find_by_id(self.account_meta()?, id).await?
            .ok_or_else(|| ApiError::not_found("账号不存在"))?;
        let portal = self.portal_of_id(&str_val(&row, "portalId").unwrap_or_default()).await?;
        let version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let mut body = Map::new();
        body.insert("passwordHash".into(), Value::String(String::new()));
        body.insert("tokenVersion".into(), json!(version));
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.account_meta()?, id, &body).await?;
        self.audit.record_tx(&mut tx, Some(admin), "清空登录密码", "用户侧账号", Some(id),
            &format!("{}账号密码已清空，需经邮箱验证重设", portal_label(&portal)), 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        self.admin_get_user(id).await
    }

    /// 管理端读取用户侧入口列表。
    pub async fn admin_list_portals(&self) -> Result<Value, ApiError> {
        let mut q = Query::of(self.portal_meta()?);
        q.order_by("sortNo", false);
        let rows = self.db.select_all(&q).await?;
        Ok(Value::Array(rows.into_iter().map(|row| {
            let mut out = Map::new();
            for key in ["id", "code", "name", "description", "enabled", "sortNo"] {
                out.insert(key.to_string(), row.get(key).cloned().unwrap_or(Value::Null));
            }
            Value::Object(out)
        }).collect()))
    }

    /// 管理端新增或修改用户侧入口；`id` 为空表示新增。
    pub async fn admin_save_portal(
        &self,
        admin: &LoginUser,
        id: Option<&str>,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let meta = self.portal_meta()?;
        let mut row = Map::new();
        // ---- 校验入口编号、名称并收集白名单字段 ----
        if let Some(code) = body.get("code").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            if code.len() > 32 || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                return Err(ApiError::bad_request("入口编号需为 3–32 位字母、数字、下划线或连字符"));
            }
            row.insert("code".into(), Value::String(code.to_string()));
        }
        if let Some(name) = body.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            if name.chars().count() > 64 {
                return Err(ApiError::bad_request("入口名称最长 64 个字符"));
            }
            row.insert("name".into(), Value::String(name.to_string()));
        }
        if let Some(desc) = body.get("description").and_then(Value::as_str) {
            row.insert("description".into(), Value::String(desc.trim().to_string()));
        }
        if let Some(enabled) = body.get("enabled").and_then(Value::as_bool) {
            row.insert("enabled".into(), Value::Bool(enabled));
        }
        if let Some(sort) = body.get("sortNo").and_then(|v| v.as_i64()) {
            row.insert("sortNo".into(), json!(i32::try_from(sort).unwrap_or(i32::MAX)));
        }
        // ---- 事务内按新增或修改分支写入入口 ----
        let mut tx = self.db.begin().await?;
        let target = match id.filter(|s| !s.trim().is_empty()) {
            Some(existing) => {
                if self.db.find_by_id_tx(&mut tx, meta, existing).await?.is_none() {
                    return Err(ApiError::not_found("入口不存在"));
                }
                self.db.update(&mut tx, meta, existing, &row).await?;
                existing.to_string()
            }
            None => {
                if !row.contains_key("code") || !row.contains_key("name") {
                    return Err(ApiError::bad_request("入口编号与名称不能为空"));
                }
                row.insert("enabled".into(), row.get("enabled").cloned().unwrap_or(Value::Bool(true)));
                self.db.insert(&mut tx, meta, &row).await?
            }
        };
        // ---- 写入维护审计、提交事务并回读入口配置 ----
        self.audit.record_tx(&mut tx, Some(admin), "维护用户侧入口", "用户侧入口", Some(&target), "保存入口配置成功", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        self.admin_get_portal(&target).await
    }

    /// 按主键读取单个入口配置，只输出允许展示的字段。
    pub async fn admin_get_portal(&self, id: &str) -> Result<Value, ApiError> {
        self.db.find_by_id(self.portal_meta()?, id).await?
            .map(|row| {
                let mut out = Map::new();
                for key in ["id", "code", "name", "description", "enabled", "sortNo"] {
                    out.insert(key.to_string(), row.get(key).cloned().unwrap_or(Value::Null));
                }
                Value::Object(out)
            })
            .ok_or_else(|| ApiError::not_found("入口不存在"))
    }

    /// 管理端读取邮箱发信参数，连接凭据统一脱敏展示。
    pub async fn admin_email_settings(&self) -> Result<Value, ApiError> {
        self.read_channel_settings("portal:email-settings", EMAIL_SETTING_KEYS, EMAIL_SECRET_KEYS).await
    }

    /// 管理端保存邮箱发信参数，传入脱敏掩码时保留原凭据。
    pub async fn admin_save_email_settings(
        &self,
        admin: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        self.save_channel_settings(admin, "portal:email-settings", EMAIL_SETTING_KEYS, EMAIL_SECRET_KEYS, body, ip).await
    }

    /// 管理端读取短信参数（接口预留），凭据统一脱敏展示。
    pub async fn admin_sms_settings(&self) -> Result<Value, ApiError> {
        self.read_channel_settings("portal:sms-settings", SMS_SETTING_KEYS, SMS_SECRET_KEYS).await
    }

    /// 管理端保存短信参数（接口预留）。
    pub async fn admin_save_sms_settings(
        &self,
        admin: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        self.save_channel_settings(admin, "portal:sms-settings", SMS_SETTING_KEYS, SMS_SECRET_KEYS, body, ip).await
    }

    // ---- 内部流程 ----

    /// 取用户侧账号表元数据，未注册时返回服务不可用。
    fn account_meta(&self) -> Result<&'static ModelMeta, ApiError> {
        self.registry.get("sysPortalUser").ok_or_else(|| ApiError::internal("账号服务暂不可用"))
    }

    /// 取用户侧入口表元数据，未注册时返回服务不可用。
    fn portal_meta(&self) -> Result<&'static ModelMeta, ApiError> {
        self.registry.get("sysPortal").ok_or_else(|| ApiError::internal("入口服务暂不可用"))
    }

    /// 取系统设置表元数据，未注册时返回服务不可用。
    fn setting_meta(&self) -> Result<&'static ModelMeta, ApiError> {
        self.registry.get("sysSetting").ok_or_else(|| ApiError::internal("配置服务暂不可用"))
    }

    /// 按入口编码解析入口主键；入口被停用则拒绝，无记录时回落稳定 UUID。
    async fn portal_id(&self, portal: &str) -> Result<String, ApiError> {
        let mut q = Query::of(self.portal_meta()?);
        q.where_eq("code", SqlValue::Str(portal.to_string()));
        q.limit = Some(1);
        match self.db.select_all(&q).await?.first() {
            Some(row) => {
                if row.get("enabled").and_then(Value::as_bool) == Some(false) {
                    return Err(ApiError::forbidden("该入口暂未开放"));
                }
                Ok(str_val(row, "id").unwrap_or_else(|| fallback_portal_id(portal)))
            }
            None => Ok(fallback_portal_id(portal)),
        }
    }

    /// 按入口主键反查编码，无记录时按稳定 UUID 回落，未知主键返回空串。
    async fn portal_of_id(&self, portal_id: &str) -> Result<String, ApiError> {
        let mut q = Query::of(self.portal_meta()?);
        q.where_eq("id", SqlValue::Str(portal_id.to_string()));
        q.limit = Some(1);
        if let Some(code) = self.db.select_all(&q).await?.first().and_then(|r| str_val(r, "code")) {
            return Ok(code);
        }
        Ok(match portal_id {
            FALLBACK_STUDENT_PORTAL_ID => PORTAL_STUDENT.to_string(),
            FALLBACK_TEACHER_PORTAL_ID => PORTAL_TEACHER.to_string(),
            _ => String::new(),
        })
    }

    /// 按入口与账号查找账号；命中多条视为数据异常，避免歧义登录。
    async fn find_by_account(&self, portal: &str, account: &str) -> Result<Option<Map<String, Value>>, ApiError> {
        let mut q = Query::of(self.account_meta()?);
        q.where_eq("portalId", SqlValue::Str(self.portal_id(portal).await?));
        q.where_eq("account", SqlValue::Str(account.to_string()));
        q.limit = Some(2);
        let mut rows = self.db.select_all(&q).await?;
        if rows.len() > 1 {
            return Err(ApiError::internal("账号数据异常，请联系管理员"));
        }
        Ok(rows.pop())
    }

    /// 按邮箱查找账号；命中多条视为数据异常，避免找回密码发给错误账号。
    async fn find_by_email(&self, email: &str) -> Result<Option<Map<String, Value>>, ApiError> {
        let mut q = Query::of(self.account_meta()?);
        q.where_eq("email", SqlValue::Str(email.to_string()));
        q.limit = Some(2);
        let mut rows = self.db.select_all(&q).await?;
        if rows.len() > 1 {
            return Err(ApiError::internal("账号数据异常，请联系管理员"));
        }
        Ok(rows.pop())
    }

    /// 判断邮箱是否已被任意账号占用。
    async fn email_in_use(&self, email: &str) -> Result<bool, ApiError> {
        let mut q = Query::of(self.account_meta()?);
        q.where_eq("email", SqlValue::Str(email.to_string()));
        Ok(self.db.count(&q).await? > 0)
    }

    /// 核对账号所属入口与登录状态，不符时统一按登录失效处理。
    async fn check_portal_and_status(&self, row: &Map<String, Value>, portal: &str) -> Result<(), ApiError> {
        let row_portal_id = str_val(row, "portalId").unwrap_or_default();
        let row_portal = if row_portal_id.is_empty() {
            String::new()
        } else {
            self.portal_of_id(&row_portal_id).await?
        };
        if row_portal != portal || !login_status_allowed(portal, &str_val(row, "status").unwrap_or_default()) {
            return Err(ApiError::unauthorized("登录状态已失效，请重新登录"));
        }
        Ok(())
    }

    /// 从数据库行与权限集合重建用户侧身份快照，不信任令牌中的权限与姓名。
    fn snapshot(&self, row: &Map<String, Value>, portal: &str, permissions: BTreeSet<String>) -> PortalUser {
        PortalUser {
            id: str_val(row, "id").unwrap_or_default(),
            account: str_val(row, "account").unwrap_or_default(),
            name: str_val(row, "name").unwrap_or_default(),
            gender: str_val(row, "gender").unwrap_or_default(),
            cohort: int_val(row, "cohort").and_then(|n| i32::try_from(n).ok()),
            status: str_val(row, "status").unwrap_or_default(),
            portal: portal.to_string(),
            permissions,
            token_version: int_val(row, "tokenVersion").unwrap_or(0),
            profile_id: str_val(row, "profileId").unwrap_or_default(),
            department_id: str_val(row, "departmentId").unwrap_or_default(),
        }
    }

    /// 读取入口权限配置，未配置或为空时回退到该入口的默认权限集合。
    async fn permissions_of(&self, portal: &str) -> Result<BTreeSet<String>, ApiError> {
        let key = format!("portal:permissions:{}", portal);
        let configured = match self.kv_get(&key).await? {
            Some(raw) => serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default(),
            None => Vec::new(),
        };
        let mut perms: BTreeSet<String> = if configured.is_empty() { default_permissions(portal) } else { configured.into_iter().collect() };
        if perms.is_empty() {
            perms = default_permissions(portal);
        }
        Ok(perms)
    }

    /// 递增 tokenVersion 并使该账号此前签发的令牌全部失效，操作与审计同事务。
    async fn bump_version(&self, uid: &str, ip: &str) -> Result<(), ApiError> {
        let row = self.db.find_by_id(self.account_meta()?, uid).await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        let mut body = Map::new();
        body.insert("tokenVersion".into(), json!(int_val(&row, "tokenVersion").unwrap_or(0) + 1));
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.account_meta()?, uid, &body).await?;
        self.audit.record_tx(&mut tx, None, "更新登录状态", "用户侧账号", Some(uid), "登录状态已更新", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// 由用途、邮箱与入口生成验证码键摘要，隔离不同用途的验证码。
    fn code_key(&self, purpose: VerifyPurpose, email: &str, portal: &str) -> String {
        sha256_hex(format!("portal|code|{}|{}|{}", purpose.as_str(), email, portal).as_bytes())
    }

    /// 生成六位数字验证码；真实模式拒绝使用与模拟码相同的固定值。
    fn generate_code(&self) -> Result<String, ApiError> {
        if self.mock_enabled {
            return Ok(self.mock_code.clone());
        }
        for _ in 0..8 {
            let mut bytes = [0u8; 8];
            OsRng.fill_bytes(&mut bytes);
            let num = u64::from_be_bytes(bytes) % 1_000_000;
            let code = format!("{:06}", num);
            if code != self.mock_code {
                return Ok(code);
            }
        }
        Err(ApiError::internal("验证码生成失败，请稍后重试"))
    }

    /// 在独立短事务中签发一次性凭证，供登录设密流程使用。
    async fn issue_once(&self, record: OnceRecord) -> Result<String, ApiError> {
        let mut tx = self.db.begin().await?;
        let token = self.issue_once_tx(&mut tx, record).await?;
        tx.commit().await.map_err(internal)?;
        Ok(token)
    }

    /// 在给定事务内写入一次性凭证：明文只返回调用方，库内以 SHA-256 摘要键保存载荷。
    async fn issue_once_tx(&self, tx: &mut Tx<'_>, record: OnceRecord) -> Result<String, ApiError> {
        let token = random_hex(32);
        let key = sha256_hex(format!("portal|once|{}", token).as_bytes());
        let raw = serde_json::to_string(&record).map_err(internal)?;
        self.kv_set(tx, &key, &raw).await?;
        Ok(token)
    }

    /// 按摘要键取出并立即删除一次性凭证，校验凭证类型与 10 分钟有效期；
    /// 因此同一凭证即使并发也只能成功消费一次。
    async fn consume_once(&self, token: &str, kind: &str) -> Result<OnceRecord, ApiError> {
        let token = token.trim();
        if token.len() < 32 {
            return Err(ApiError::bad_request("验证已失效，请重新验证"));
        }
        let key = sha256_hex(format!("portal|once|{}", token).as_bytes());
        let mut tx = self.db.begin().await?;
        let raw = self.kv_delete(&mut tx, &key).await?
            .ok_or_else(|| ApiError::bad_request("验证已失效，请重新验证"))?;
        tx.commit().await.map_err(internal)?;
        let record: OnceRecord = serde_json::from_str(&raw)
            .map_err(|_| ApiError::bad_request("验证已失效，请重新验证"))?;
        if record.kind != kind || record.expires_at < now_ts() {
            return Err(ApiError::bad_request("验证已失效，请重新验证"));
        }
        Ok(record)
    }

    /// 核对一次性确认凭证的用途、入口、邮箱与账号必须与当前操作完全一致。
    fn require_confirm(
        &self,
        record: &OnceRecord,
        purpose: VerifyPurpose,
        portal: &str,
        email: &str,
        uid: &str,
    ) -> Result<(), ApiError> {
        if record.purpose != purpose.as_str() || record.portal != portal || record.email != email || record.uid != uid {
            return Err(ApiError::bad_request("验证已失效，请重新验证邮箱"));
        }
        Ok(())
    }

    // ---- 通用键值存储（表名与列名全部来自元数据，长值按分片写入） ----

    /// 系统设置列宽有限，验证码与确认凭证按 200 字符分片，避免超长写入失败。
    const KV_CHUNK_SIZE: usize = 200;

    /// 设置键最长 64 字符；超长键先取摘要作为分片前缀，避免写入被字段校验拒绝。
    fn kv_prefix(key: &str) -> String {
        if key.len() + 6 <= 64 {
            key.to_string()
        } else {
            format!("kv:{}", &sha256_hex(key.as_bytes())[..32])
        }
    }

    /// 生成分片设置键，序号补零保证按字典序读取时顺序正确。
    fn kv_chunk_key(key: &str, index: usize) -> String {
        format!("{}#{:04}", Self::kv_prefix(key), index)
    }

    /// 构造匹配该键所有分片的 LIKE 前缀，预转义通配符由调用方保证。
    fn kv_like(key: &str) -> String {
        format!("{}#%", Self::kv_prefix(key))
    }

    /// 构造按键前缀顺序读取所有分片的查询语句。
    fn kv_select_stmt(&self, key: &str) -> Result<SqlStatement, ApiError> {
        let meta = self.setting_meta()?;
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        let sql = sql::render(
            dialect,
            "select_rows",
            &json!({
                "columns": format!(
                    "{}, {}",
                    quoted_column(dialect, meta, "settingKey")?,
                    quoted_column(dialect, meta, "settingValue")?
                ),
                "from": impl_.quote(meta.table),
                "joins": Vec::<String>::new(),
                "where": format!(
                    "{} LIKE {}",
                    quoted_column(dialect, meta, "settingKey")?,
                    impl_.placeholder(1)
                ),
                "order_by": quoted_column(dialect, meta, "settingKey")?,
            }),
        )?;
        Ok(SqlStatement {
            sql,
            params: vec![SqlValue::Str(Self::kv_like(key))],
        })
    }

    /// 构造按键前缀删除所有分片的语句。
    fn kv_delete_stmt(&self, key: &str) -> Result<SqlStatement, ApiError> {
        let meta = self.setting_meta()?;
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        let sql = sql::render(
            dialect,
            "delete_rows",
            &json!({
                "target": impl_.quote(meta.table),
                "where": format!(
                    "{} LIKE {}",
                    quoted_column(dialect, meta, "settingKey")?,
                    impl_.placeholder(1)
                ),
            }),
        )?;
        Ok(SqlStatement {
            sql,
            params: vec![SqlValue::Str(Self::kv_like(key))],
        })
    }

    /// 从查询结果中提取字符串分片键值对，非字符串行直接忽略。
    fn kv_decode(rows: Vec<Vec<SqlValue>>) -> Vec<(String, String)> {
        rows.into_iter()
            .filter_map(|row| match (row.first(), row.get(1)) {
                (Some(SqlValue::Str(k)), Some(SqlValue::Str(v))) => Some((k.clone(), v.clone())),
                _ => None,
            })
            .collect()
    }

    /// 按序拼接所有分片还原键值内容，无分片时返回 None。
    async fn kv_get(&self, key: &str) -> Result<Option<String>, ApiError> {
        let chunks = Self::kv_decode(Db::query(&self.db, &self.kv_select_stmt(key)?).await?);
        if chunks.is_empty() {
            return Ok(None);
        }
        Ok(Some(chunks.into_iter().map(|(_, v)| v).collect()))
    }

    /// 先删除旧分片再按 KV_CHUNK_SIZE 分片写入，保证覆盖写不残留旧数据。
    async fn kv_set(&self, tx: &mut Tx<'_>, key: &str, value: &str) -> Result<(), ApiError> {
        let meta = self.setting_meta()?;
        self.db.execute_on(tx, &self.kv_delete_stmt(key)?).await?;
        let stamp = format_datetime(&now());
        for (index, chunk) in value.as_bytes().chunks(Self::KV_CHUNK_SIZE).enumerate() {
            let mut row = Map::new();
            row.insert("settingKey".into(), Value::String(Self::kv_chunk_key(key, index)));
            row.insert("settingValue".into(), Value::String(String::from_utf8_lossy(chunk).into_owned()));
            row.insert("updatedAt".into(), Value::String(stamp.clone()));
            self.db.insert(tx, meta, &row).await?;
        }
        Ok(())
    }

    /// 在同一事务内读取并删除全部分片，用于一次性凭证消费。
    async fn kv_delete(&self, tx: &mut Tx<'_>, key: &str) -> Result<Option<String>, ApiError> {
        let chunks = Self::kv_decode(Db::query_tx(tx, &self.kv_select_stmt(key)?).await?);
        self.db.execute_on(tx, &self.kv_delete_stmt(key)?).await?;
        if chunks.is_empty() {
            return Ok(None);
        }
        Ok(Some(chunks.into_iter().map(|(_, v)| v).collect()))
    }

    /// 不经事务直接删除键的全部分片，用于验证码失效后的清理。
    async fn kv_delete_direct(&self, key: &str) -> Result<(), ApiError> {
        self.db.execute(&self.kv_delete_stmt(key)?).await?;
        Ok(())
    }

    /// 按白名单读取发信配置，密钥类字段用固定掩码替代，未配置字段返回空串。
    async fn read_channel_settings(
        &self,
        key: &str,
        allowed: &[&str],
        secrets: &[&str],
    ) -> Result<Value, ApiError> {
        let mut out = Map::new();
        for field in allowed {
            out.insert((*field).to_string(), Value::String(String::new()));
        }
        if let Some(raw) = self.kv_get(key).await? {
            if let Ok(stored) = serde_json::from_str::<Map<String, Value>>(&raw) {
                for field in allowed {
                    let text = match stored.get(*field) {
                        Some(Value::String(value)) => Some(value.clone()),
                        Some(Value::Bool(value)) => Some(value.to_string()),
                        Some(Value::Number(value)) => Some(value.to_string()),
                        _ => None,
                    };
                    if let Some(value) = text {
                        let text = if secrets.contains(field) && !value.is_empty() {
                            MASKED_SECRET.to_string()
                        } else {
                            value
                        };
                        out.insert((*field).to_string(), Value::String(text));
                    }
                }
            }
        }
        Ok(Value::Object(out))
    }

    /// 按白名单合并并保存发信配置；传入脱敏掩码时保留原密钥，单字段最长 255 字符。
    async fn save_channel_settings(
        &self,
        admin: &LoginUser,
        key: &str,
        allowed: &[&str],
        secrets: &[&str],
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let previous = self.kv_get(key).await?
            .and_then(|raw| serde_json::from_str::<Map<String, Value>>(&raw).ok())
            .unwrap_or_default();
        let mut merged = previous.clone();
        for field in allowed {
            let value = match body.get(*field) {
                Some(Value::String(text)) => text.trim().to_string(),
                Some(Value::Bool(flag)) => flag.to_string(),
                _ => continue,
            };
            if value.len() > 255 {
                return Err(ApiError::bad_request("配置内容过长"));
            }
            if secrets.contains(field) && value == MASKED_SECRET {
                continue;
            }
            merged.insert((*field).to_string(), Value::String(value));
        }
        let raw = serde_json::to_string(&merged).map_err(internal)?;
        let mut tx = self.db.begin().await?;
        self.kv_set(&mut tx, key, &raw).await?;
        self.audit.record_tx(&mut tx, Some(admin), "维护发信设置", "用户侧配置", None, "保存发信参数成功", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        self.read_channel_settings(key, allowed, secrets).await
    }
}

// ---- 配置白名单 ----

const MASKED_SECRET: &str = "******";

const EMAIL_SETTING_KEYS: &[&str] = &["host", "port", "username", "password", "fromName", "fromAddress", "simulated"];
const EMAIL_SECRET_KEYS: &[&str] = &["password"];
const SMS_SETTING_KEYS: &[&str] = &["provider", "signName", "templateCode", "accessKeyId", "accessKeySecret", "enabled", "simulated"];
const SMS_SECRET_KEYS: &[&str] = &["accessKeySecret"];

// ---- 辅助函数 ----

/// 账号状态是否允许登录：学生仅在读或已毕业（可只读查看归档），教师仅在职。
fn login_status_allowed(portal: &str, status: &str) -> bool {
    match portal {
        // 已毕业学生可登录只读查看本人归档与成绩，但提交过程材料与付费仍由业务层按「在读」拦截。
        PORTAL_STUDENT => status == STUDENT_LOGIN_STATUS || status == "GRADUATED",
        PORTAL_TEACHER => status == TEACHER_LOGIN_STATUS,
        _ => false,
    }
}

/// 校验入口编号，只允许系统已定义的两个用户侧入口。
fn valid_portal(portal: &str) -> Result<&str, ApiError> {
    match portal {
        PORTAL_STUDENT | PORTAL_TEACHER => Ok(portal),
        _ => Err(ApiError::bad_request("入口不存在")),
    }
}

/// 面向审计与提示的入口中文名，未知入口按学生端展示。
fn portal_label(portal: &str) -> &'static str {
    if portal == PORTAL_TEACHER { "教师端" } else { "学生端" }
}

/// 无入口表记录时按入口返回稳定主键，保证账号与入口关联不随环境变化。
fn fallback_portal_id(portal: &str) -> String {
    if portal == PORTAL_TEACHER { FALLBACK_TEACHER_PORTAL_ID.to_string() } else { FALLBACK_STUDENT_PORTAL_ID.to_string() }
}

/// 未配置权限时的默认权限集合：教师端可评阅录分，学生端可提交进程与查看成绩。
fn default_permissions(portal: &str) -> BTreeSet<String> {
    let codes: &[&str] = if portal == PORTAL_TEACHER {
        &[
            "teacher:profile:view", "teacher:profile:edit", "teacher:progress:review",
            "teacher:topic:manage", "teacher:score:input", "teacher:notice:view", "teacher:ai:chat",
        ]
    } else {
        &[
            "student:profile:view", "student:profile:edit", "student:progress:submit",
            "student:notice:view", "student:score:view", "student:ai:chat",
        ]
    };
    codes.iter().map(|s| (*s).to_string()).collect()
}

/// 从 Authorization 头提取 Bearer 令牌，缺失或空白时返回 None。
fn bearer(header: Option<&str>) -> Option<&str> {
    header.and_then(|h| h.strip_prefix("Bearer ")).map(str::trim).filter(|s| !s.is_empty())
}

/// 返回当前 Unix 秒级时间戳，用于验证码与凭证时效判断。
fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 规范化邮箱（去首尾空白并转小写），限制 128 字符并要求包含 @。
fn normalize_email(raw: &str) -> Result<String, ApiError> {
    let email = raw.trim().to_ascii_lowercase();
    if email.len() > 128 || !email.contains('@') || email.starts_with('@') || email.ends_with('@') {
        return Err(ApiError::bad_request("邮箱格式不正确"));
    }
    Ok(email)
}

/// 校验密码强度：8–64 位且同时包含字母与数字。
fn require_strong(password: &str) -> Result<(), ApiError> {
    if password.len() < MIN_PASSWORD_LENGTH || password.len() > MAX_PASSWORD_LENGTH
        || !password.chars().any(|c| c.is_ascii_alphabetic())
        || !password.chars().any(|c| c.is_ascii_digit())
    {
        return Err(ApiError::bad_request("密码需为 8–64 位并包含字母和数字"));
    }
    Ok(())
}

/// 生成指定字节数的密码学随机数并转为十六进制字符串。
fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buf);
    hex_encode(&buf)
}

/// 计算验证码摘要，绑定进程内 pepper、用途、邮箱、入口与账号，防止跨用途复用。
fn code_digest(pepper: &str, purpose: VerifyPurpose, email: &str, portal: &str, uid: &str, code: &str) -> String {
    sha256_hex(format!("{}|{}|{}|{}|{}|{}", pepper, purpose.as_str(), email, portal, uid, code.trim()).as_bytes())
}

/// 将字节数组编码为小写十六进制字符串。
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// 常量时间字符串比较，避免通过响应耗时推测验证码内容。
fn constant_time_eq(left: &str, right: &str) -> bool {
    let (a, b) = (left.as_bytes(), right.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 从元数据解析字段名对应的物理列并按当前方言加引号，避免拼接未经校验的列名。
fn quoted_column(dialect: Dialect, meta: &ModelMeta, field: &str) -> Result<String, ApiError> {
    let column = meta.field(field)
        .ok_or_else(|| ApiError::internal(format!("账号字段元数据缺失：{}", field)))?
        .column;
    Ok(dialect_impl(dialect).quote(column))
}

/// 追加 SQL 值参数并返回当前方言对应的绑定占位符。
fn push_sql_param(
    params: &mut Vec<SqlValue>,
    value: SqlValue,
    impl_: &'static dyn ims_db::SqlDialect,
) -> String {
    params.push(value);
    impl_.placeholder(params.len())
}

/// 转义 LIKE 模式中的反斜杠、% 与 _，防止关键字搜索被通配符注入。
fn escape_like(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// 读取字符串或数字行字段并保留原值，供身份快照组装使用。
fn str_val(row: &Map<String, Value>, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// 读取整数或数字字符串行字段，用于 tokenVersion 与 cohort。
fn int_val(row: &Map<String, Value>, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

/// 按 ADMIN_USER_FIELDS 顺序将查询结果还原为 JSON，并补充账号状态中文名。
fn zip_admin_row(meta: &ModelMeta, values: &[SqlValue]) -> Result<Value, ApiError> {
    let mut out = Map::new();
    for (field, value) in ADMIN_USER_FIELDS.iter().zip(values.iter()) {
        let rust = meta.field(field)
            .ok_or_else(|| ApiError::internal(format!("账号字段元数据缺失：{}", field)))?
            .rust;
        out.insert((*field).to_string(), value.to_json(rust));
    }
    let portal_id = out.get("portalId").and_then(Value::as_str).unwrap_or("");
    let status = out.get("status").and_then(Value::as_str).unwrap_or("");
    out.insert("statusText".into(), Value::String(status_label(portal_id, status).to_string()));
    Ok(Value::Object(out))
}

/// 按入口与状态码返回中文状态文案，未知状态返回空串。
fn status_label(portal_id: &str, status: &str) -> &'static str {
    if portal_id == FALLBACK_TEACHER_PORTAL_ID {
        match status {
            "ACTIVE" => "在职",
            "ON_LEAVE" => "休假",
            "RETIRED" => "退休",
            "DISABLED" => "停用",
            _ => "",
        }
    } else {
        match status {
            "STUDYING" => "在读",
            "GRADUATED" => "已毕业",
            "SUSPENDED" => "休学",
            "WITHDRAWN" => "退学",
            _ => "",
        }
    }
}

/// 将内部错误脱敏后包装为 500，避免把数据库或密钥细节暴露给前端。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ims_common::Status::Internal,
        format!("服务暂时不可用：{}", ims_common::util::redact(&err.to_string())),
    )
}

// ---- 摘要算法 ----

/// SHA-256 轮常量。
const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// 计算输入字节的 SHA-256 摘要，供验证码与一次性凭证只存摘要使用。
fn sha256_hex(input: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    // ---- 填充消息至 64 字节整块并追加原始比特长度 ----
    let mut padded = input.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    // ---- 逐块拆分为大端字并扩展出 64 轮消息字 ----
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().enumerate().take(16) {
            let at = i * 4;
            *word = u32::from_be_bytes([chunk[at], chunk[at + 1], chunk[at + 2], chunk[at + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        // ---- 64 轮主循环压缩当前块 ----
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        // ---- 将压缩结果累加到哈希状态 ----
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    // ---- 输出 32 字节摘要的十六进制表示 ----
    let mut digest = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    hex_encode(&digest)
}

// ---- 单元测试 ----
/// 覆盖摘要算法、登录/密码规则与用途解析的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 用已知向量验证手写 SHA-256 实现的正确性。
    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    /// 验证学生与教师登录状态边界、密码强度、邮箱规范化与 LIKE 转义。
    #[test]
    fn status_and_password_rules() {
        assert!(login_status_allowed(PORTAL_STUDENT, "STUDYING"));
        assert!(login_status_allowed(PORTAL_STUDENT, "GRADUATED"));
        assert!(!login_status_allowed(PORTAL_STUDENT, "SUSPENDED"));
        assert!(!login_status_allowed(PORTAL_STUDENT, "WITHDRAWN"));
        assert!(login_status_allowed(PORTAL_TEACHER, "ACTIVE"));
        assert!(!login_status_allowed(PORTAL_TEACHER, "ON_LEAVE"));
        assert!(require_strong("abc12345").is_ok());
        assert!(require_strong("abcdefgh").is_err());
        assert_eq!(normalize_email("  AbC@Example.COM ").unwrap(), "abc@example.com");
        assert_eq!(escape_like("a%_\\b"), "a\\%\\_\\\\b");
    }

    /// 验证验证用途同时接受英文常量与中文业务名称，并拒绝未知值。
    #[test]
    fn purpose_parse_accept_business_names() {
        assert_eq!(VerifyPurpose::parse("注册").unwrap(), VerifyPurpose::Register);
        assert_eq!(VerifyPurpose::parse("CHANGE_EMAIL_BIND").unwrap(), VerifyPurpose::ChangeEmailBind);
        assert!(VerifyPurpose::parse("未知").is_err());
    }
}
