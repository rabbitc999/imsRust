//! 用户侧与管理端账号认证接口。
//!
//! 教师端与学生端各自装配独立路由树，请求后缀按入口编号隔离；管理端用户管理接口
//! 只挂在管理端端口，并校验管理端身份与等级。所有响应均不含密码摘要与验证凭据。

use crate::error::{bad_json, ApiResult};
use crate::state::{client_ip, AppState};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use ims_common::ApiError;
use ims_core::portal_auth::{LoginOutcome, VerifyPurpose};
use ims_security::{LoginUser, TokenService};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

// ---- 请求体 ----

/// 用户侧登录请求体；账号密码在认证服务中按入口校验。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LoginReq {
    #[serde(default)]
    account: String,
    #[serde(default)]
    password: String,
}

/// 首次设密请求体，需一次性设密令牌或邮箱验证码及确认凭证。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FirstPasswordReq {
    #[serde(default)]
    setup_token: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    new_password: String,
    #[serde(default)]
    confirm_token: Option<String>,
}

/// 邮箱验证码发送请求体，`purpose` 决定验证码用途与有效期。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EmailCodeReq {
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    uid: Option<String>,
}

/// 邮箱验证码校验请求体，通过后换取一次性确认凭证。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EmailVerifyReq {
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    uid: Option<String>,
}

/// 学生端注册请求体，须携带邮箱验证码或一次性确认凭证。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RegisterReq {
    #[serde(default)]
    account: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    gender: String,
    #[serde(default)]
    cohort: Option<i32>,
    #[serde(default)]
    email: String,
    #[serde(default)]
    confirm_token: String,
    #[serde(default)]
    code: String,
}

/// 已登录改密请求体，需原密码与邮箱验证或确认凭证。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PasswordReq {
    #[serde(default, alias = "oldPassword")]
    current_password: String,
    #[serde(default)]
    new_password: String,
    #[serde(default)]
    confirm_token: String,
    #[serde(default)]
    code: String,
}

/// 未登录找回密码请求体，凭邮箱验证码与确认凭证重置。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResetPasswordReq {
    #[serde(default)]
    email: String,
    #[serde(default)]
    new_password: String,
    #[serde(default)]
    confirm_token: String,
    #[serde(default)]
    code: String,
}

/// 换绑邮箱请求体，旧邮箱与新邮箱各需一次独立验证。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EmailChangeReq {
    #[serde(default)]
    confirm_unbind_token: String,
    #[serde(default)]
    confirm_bind_token: String,
    #[serde(default)]
    new_email: String,
    #[serde(default)]
    old_code: String,
    #[serde(default)]
    new_code: String,
}

/// 短信验证码发送请求体；当前通道预留，统一返回不可用业务错误。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct SmsCodeReq {
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    phone: String,
}

/// 短信验证码校验请求体；当前通道预留，统一返回不可用业务错误。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct SmsVerifyReq {
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    phone: String,
    #[serde(default)]
    code: String,
}

/// 启停用户状态请求体。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatusReq {
    #[serde(default)]
    status: String,
}

/// 新建入口请求体，可选字段缺省时不写入配置。
#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PortalSaveReq {
    #[serde(default)]
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    sort_no: Option<i64>,
}

// ---- 教师端认证接口 ----

/// GET /api/teacher/health：教师端存活探针，免认证且仅返回固定状态。
pub async fn teacher_health() -> (StatusCode, Json<Value>) {
    (StatusCode::OK, Json(json!({"status": "ok"})))
}

/// POST /api/teacher/auth/login：教师端账号密码登录，免认证。
/// 按 `teacher` 入口校验；首次登录可能要求设密，响应不含密码摘要。
pub async fn teacher_login(
    State(state): State<Arc<AppState>>,
    body: Result<Json<LoginReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    login_for(&state, "teacher", body).await
}

/// POST /api/teacher/auth/first-password：教师端首次设置密码。
/// 校验一次性设密令牌、邮箱验证码与确认凭证，成功后直接返回登录态。
pub async fn teacher_first_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<FirstPasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    first_password_for(&state, "teacher", &headers, body).await
}

/// POST /api/teacher/auth/email/code：教师端发送邮箱验证码。
/// `purpose` 经 `VerifyPurpose::parse` 限定用途，发送频率由服务层限制。
pub async fn teacher_email_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<EmailCodeReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    email_code_for(&state, "teacher", &headers, body).await
}

/// POST /api/teacher/auth/email/verify：教师端校验邮箱验证码。
/// 通过后签发一次性确认凭证，供设密、找回密码等后续步骤复用。
pub async fn teacher_email_verify(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<EmailVerifyReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    email_verify_for(&state, "teacher", &headers, body).await
}

/// POST /api/teacher/auth/password：教师端已登录修改密码。
/// 需 `teacher` 侧令牌；校验原密码与确认凭证，成功后作废旧会话。
pub async fn teacher_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<PasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    change_password_for(&state, "teacher", &headers, body).await
}

/// POST /api/teacher/auth/password/reset：教师端未登录找回密码。
/// 凭邮箱验证码与确认凭证重置，不依赖已有登录态。
pub async fn teacher_password_reset(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<ResetPasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    reset_password_for(&state, "teacher", &headers, body).await
}

/// POST /api/teacher/auth/sms/code：短信通道预留入口。
/// 始终返回通道不可用业务错误，不发送短信。
pub async fn teacher_sms_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<SmsCodeReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(_req) = body.map_err(|_| bad_json())?;
    Err(state.services.portal_auth.sms_unavailable(&client_ip(&headers)).into())
}

/// POST /api/teacher/auth/sms/verify：短信通道预留入口。
/// 始终返回通道不可用业务错误，不签发确认凭证。
pub async fn teacher_sms_verify(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<SmsVerifyReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(_req) = body.map_err(|_| bad_json())?;
    Err(state.services.portal_auth.sms_unavailable(&client_ip(&headers)).into())
}

/// GET /api/teacher/auth/me：读取当前教师端身份快照。
/// 需 `teacher` 侧令牌，权限在提取阶段从库重建。
pub async fn teacher_me(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    me_for(&state, "teacher", &headers).await
}

/// POST /api/teacher/auth/logout：注销当前教师端登录态。
/// 需 `teacher` 侧令牌，服务端失效令牌后返回确认。
pub async fn teacher_logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    logout_for(&state, "teacher", &headers).await
}

// ---- 学生端认证接口 ----

/// GET /api/student/health：学生端存活探针，免认证且仅返回固定状态。
pub async fn student_health() -> (StatusCode, Json<Value>) {
    (StatusCode::OK, Json(json!({"status": "ok"})))
}

/// POST /api/student/auth/login：学生端账号密码登录，免认证。
/// 按 `student` 入口校验；首次登录可能要求设密，响应不含密码摘要。
pub async fn student_login(
    State(state): State<Arc<AppState>>,
    body: Result<Json<LoginReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    login_for(&state, "student", body).await
}

/// POST /api/student/auth/first-password：学生端首次设置密码。
/// 校验一次性设密令牌、邮箱验证码与确认凭证，成功后直接返回登录态。
pub async fn student_first_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<FirstPasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    first_password_for(&state, "student", &headers, body).await
}

/// POST /api/student/auth/register：学生端自助注册，免认证。
/// 需邮箱验证码或一次性确认凭证，注册成功后直接签发学生侧登录态；
/// 教师端与管理端不开放注册。
pub async fn student_register(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<RegisterReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let ip = client_ip(&headers);
    let email = req.email.trim();
    let confirm = if req.confirm_token.trim().is_empty() {
        state.services.portal_auth.verify_email_code("student", VerifyPurpose::Register, email, &req.code, None, &ip).await?
    } else {
        req.confirm_token
    };
    let outcome = state.services.portal_auth.register(
        "student", &req.account, &req.password, &req.name, &req.gender,
        req.cohort, email, &confirm, &ip,
    ).await?;
    Ok(Json(login_json(outcome)))
}

/// POST /api/student/auth/email/code：学生端发送邮箱验证码。
/// `purpose` 经 `VerifyPurpose::parse` 限定用途，发送频率由服务层限制。
pub async fn student_email_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<EmailCodeReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    email_code_for(&state, "student", &headers, body).await
}

/// POST /api/student/auth/email/verify：学生端校验邮箱验证码。
/// 通过后签发一次性确认凭证，供注册、改密、换绑邮箱复用。
pub async fn student_email_verify(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<EmailVerifyReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    email_verify_for(&state, "student", &headers, body).await
}

/// POST /api/student/auth/email/change：学生端换绑邮箱。
/// 需 `student` 侧令牌，旧邮箱解绑与新邮箱绑定各需独立确认凭证。
pub async fn student_email_change(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<EmailChangeReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    email_change_for(&state, "student", &headers, body).await
}

/// POST /api/student/auth/password：学生端已登录修改密码。
/// 需 `student` 侧令牌；校验原密码与确认凭证，成功后作废旧会话。
pub async fn student_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<PasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    change_password_for(&state, "student", &headers, body).await
}

/// POST /api/student/auth/password/reset：学生端未登录找回密码。
/// 凭邮箱验证码与确认凭证重置，不依赖已有登录态。
pub async fn student_password_reset(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<ResetPasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    reset_password_for(&state, "student", &headers, body).await
}

/// POST /api/student/auth/sms/code：短信通道预留入口。
/// 始终返回通道不可用业务错误，不发送短信。
pub async fn student_sms_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<SmsCodeReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(_req) = body.map_err(|_| bad_json())?;
    Err(state.services.portal_auth.sms_unavailable(&client_ip(&headers)).into())
}

/// POST /api/student/auth/sms/verify：短信通道预留入口。
/// 始终返回通道不可用业务错误，不签发确认凭证。
pub async fn student_sms_verify(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<SmsVerifyReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(_req) = body.map_err(|_| bad_json())?;
    Err(state.services.portal_auth.sms_unavailable(&client_ip(&headers)).into())
}

/// GET /api/student/auth/me：读取当前学生端身份快照。
/// 需 `student` 侧令牌，权限在提取阶段从库重建。
pub async fn student_me(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    me_for(&state, "student", &headers).await
}

/// POST /api/student/auth/logout：注销当前学生端登录态。
/// 需 `student` 侧令牌，服务端失效令牌后返回确认。
pub async fn student_logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    logout_for(&state, "student", &headers).await
}

// ---- 管理端用户侧管理接口 ----

/// GET /api/admin/portal-users：脱敏分页查询用户侧账号。
/// 仅管理端管理员可访问，拒绝用户侧令牌；支持入口、关键字与排序参数。
pub async fn admin_portal_users(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let _admin = require_admin(&state, &headers).await?;
    let portal = params.get("portal").map(String::as_str);
    let keyword = params.get("keyword").or_else(|| params.get("search")).map(String::as_str);
    let sort = params.get("sort").or_else(|| params.get("sortBy")).map(String::as_str);
    let order = params.get("order").map(String::as_str);
    let page = params.get("page").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1);
    let size = params.get("size").and_then(|v| v.parse::<i64>().ok()).unwrap_or(20);
    Ok(Json(state.services.portal_auth.admin_list_users(portal, keyword, sort, order, page, size).await?))
}

/// GET /api/admin/portal-users/{id}：读取用户侧账号脱敏详情。
/// 仅管理端管理员可访问，不返回密码摘要或验证凭据。
pub async fn admin_portal_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.portal_auth.admin_get_user(&id).await?))
}

/// PATCH /api/admin/portal-users/{id}/status：启停用户侧账号。
/// 仅管理端管理员可访问；停用会作废旧登录态并记审计。
pub async fn admin_set_portal_user_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<StatusReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Json(req) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.portal_auth.admin_update_status(&admin, &id, &req.status, &client_ip(&headers)).await?))
}

/// POST /api/admin/portal-users/{id}/clear-password：清空用户侧账号密码。
/// 仅管理端管理员可访问；不能查看或代设密码，仅置空并记审计。
pub async fn admin_clear_portal_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.portal_auth.admin_clear_password(&admin, &id, &client_ip(&headers)).await?))
}

/// GET /api/admin/portals：列出用户侧入口定义。
/// 仅管理端管理员可访问。
pub async fn admin_portals(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.portal_auth.admin_list_portals().await?))
}

/// POST /api/admin/portals：新建用户侧入口。
/// 仅管理端管理员可访问；编码与名称由服务层校验唯一性并记审计。
pub async fn admin_create_portal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<PortalSaveReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Json(req) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.portal_auth.admin_save_portal(&admin, None, &portal_body(req), &client_ip(&headers)).await?))
}

/// GET /api/admin/email-settings：读取邮件通道配置。
/// 仅管理端管理员可访问，连接凭据脱敏展示。
pub async fn admin_email_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.portal_auth.admin_email_settings().await?))
}

/// PUT /api/admin/email-settings：保存邮件通道配置。
/// 仅管理端管理员可访问；凭据由服务层加密存储并记审计。
pub async fn admin_save_email_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Json(req) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.portal_auth.admin_save_email_settings(&admin, &req, &client_ip(&headers)).await?))
}

/// GET /api/admin/sms-settings：读取短信通道配置。
/// 仅管理端管理员可访问，通道预留且凭据脱敏展示。
pub async fn admin_sms_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.portal_auth.admin_sms_settings().await?))
}

/// PUT /api/admin/sms-settings：保存短信通道配置。
/// 仅管理端管理员可访问，通道预留；仅持久化配置并记审计。
pub async fn admin_save_sms_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Json(req) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.portal_auth.admin_save_sms_settings(&admin, &req, &client_ip(&headers)).await?))
}

// ---- 共用实现 ----

/// 按入口执行登录，并把两种登录结果映射成统一响应体。
async fn login_for(
    state: &Arc<AppState>,
    portal: &str,
    body: Result<Json<LoginReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    Ok(Json(login_json(state.services.portal_auth.login(portal, &req.account, &req.password).await?)))
}

/// 将登录成功或「需要首次设密」两种结果映射为统一响应体，绝不携带密码摘要。
fn login_json(outcome: LoginOutcome) -> Value {
    match outcome {
        LoginOutcome::Ready { token, user } => json!({"token": token, "user": user}),
        LoginOutcome::NeedPasswordSetup { setup_token, message } => {
            json!({"needPasswordSetup": true, "setupToken": setup_token, "message": message})
        }
    }
}

/// 按入口执行首次设密。
async fn first_password_for(
    state: &Arc<AppState>,
    portal: &str,
    headers: &HeaderMap,
    body: Result<Json<FirstPasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let outcome = state.services.portal_auth.setup_password(
        portal, &req.setup_token, &req.email, &req.code,
        req.confirm_token.as_deref().filter(|s| !s.trim().is_empty()),
        &req.new_password, &client_ip(headers),
    ).await?;
    Ok(Json(login_json(outcome)))
}

/// 按入口发送邮箱验证码。
async fn email_code_for(
    state: &Arc<AppState>,
    portal: &str,
    headers: &HeaderMap,
    body: Result<Json<EmailCodeReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let purpose = VerifyPurpose::parse(&req.purpose)?;
    Ok(Json(state.services.portal_auth.send_email_code(portal, purpose, &req.email, req.uid.as_deref(), &client_ip(headers)).await?))
}

/// 按入口校验邮箱验证码并签发一次性确认凭证。
async fn email_verify_for(
    state: &Arc<AppState>,
    portal: &str,
    headers: &HeaderMap,
    body: Result<Json<EmailVerifyReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let purpose = VerifyPurpose::parse(&req.purpose)?;
    let token = state.services.portal_auth.verify_email_code(
        portal, purpose, &req.email, &req.code, req.uid.as_deref(), &client_ip(headers),
    ).await?;
    Ok(Json(json!({"confirmToken": token})))
}

/// 按入口执行已登录改密。
async fn change_password_for(
    state: &Arc<AppState>,
    portal: &str,
    headers: &HeaderMap,
    body: Result<Json<PasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let ip = client_ip(headers);
    let user = state.services.portal_auth.authenticate(auth_header(headers), portal).await?;
    let confirm = if req.confirm_token.trim().is_empty() {
        state.services.portal_auth.confirm_for_current_user(portal, &user.id, VerifyPurpose::ChangePassword, &req.code, &ip).await?
    } else {
        req.confirm_token
    };
    let outcome = state.services.portal_auth.change_password(
        portal, &user, &req.current_password, &req.new_password, &confirm, &ip,
    ).await?;
    Ok(Json(login_json(outcome)))
}

/// 按入口执行未登录找回密码。
async fn reset_password_for(
    state: &Arc<AppState>,
    portal: &str,
    headers: &HeaderMap,
    body: Result<Json<ResetPasswordReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let ip = client_ip(headers);
    let confirm = if req.confirm_token.trim().is_empty() {
        state.services.portal_auth.verify_email_code(
            portal, VerifyPurpose::ResetPassword, &req.email, &req.code, None, &ip,
        ).await?
    } else {
        req.confirm_token
    };
    let outcome = state.services.portal_auth.reset_password(portal, &req.email, &req.new_password, &confirm, &ip).await?;
    Ok(Json(login_json(outcome)))
}

/// 按入口执行换绑邮箱，旧邮箱与新邮箱各需一次验证。
async fn email_change_for(
    state: &Arc<AppState>,
    portal: &str,
    headers: &HeaderMap,
    body: Result<Json<EmailChangeReq>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let ip = client_ip(headers);
    let user = state.services.portal_auth.authenticate(auth_header(headers), portal).await?;
    let unbind = if req.confirm_unbind_token.trim().is_empty() {
        state.services.portal_auth.confirm_for_current_user(portal, &user.id, VerifyPurpose::ChangeEmailUnbind, &req.old_code, &ip).await?
    } else {
        req.confirm_unbind_token
    };
    let bind = if req.confirm_bind_token.trim().is_empty() {
        state.services.portal_auth.verify_email_code(
            portal, VerifyPurpose::ChangeEmailBind, &req.new_email, &req.new_code, Some(&user.id), &ip,
        ).await?
    } else {
        req.confirm_bind_token
    };
    let outcome = state.services.portal_auth.change_email(portal, &user, &unbind, &bind, &ip).await?;
    Ok(Json(login_json(outcome)))
}

/// 读取当前入口身份快照。
async fn me_for(state: &Arc<AppState>, portal: &str, headers: &HeaderMap) -> ApiResult<Json<Value>> {
    let user = state.services.portal_auth.authenticate(auth_header(headers), portal).await?;
    Ok(Json(serde_json::to_value(user).unwrap_or(Value::Null)))
}

/// 退出当前入口登录。
async fn logout_for(state: &Arc<AppState>, portal: &str, headers: &HeaderMap) -> ApiResult<Json<Value>> {
    state.services.portal_auth.logout(auth_header(headers), portal, &client_ip(headers)).await?;
    Ok(Json(json!({"ok": true})))
}

/// 校验管理端身份与管理员等级，拒绝用户侧令牌。
async fn require_admin(state: &Arc<AppState>, headers: &HeaderMap) -> ApiResult<LoginUser> {
    let header = auth_header(headers);
    let token = header.and_then(|h| h.strip_prefix("Bearer ")).map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
    let claims = state.services.auth.tokens().verify(token)?;
    if !TokenService::is_admin(&claims) {
        return Err(ApiError::unauthorized("登录状态已失效，请重新登录").into());
    }
    let user = state.services.auth.authenticate(header).await?;
    if !user.is_admin_level() {
        return Err(ApiError::forbidden("没有管理用户侧账号的权限").into());
    }
    Ok(user)
}

/// 把新建入口请求体转换为服务层配置映射，未提供的可选字段不写入。
fn portal_body(req: PortalSaveReq) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("code".into(), Value::String(req.code));
    out.insert("name".into(), Value::String(req.name));
    out.insert("description".into(), Value::String(req.description));
    if let Some(enabled) = req.enabled {
        out.insert("enabled".into(), Value::Bool(enabled));
    }
    if let Some(sort_no) = req.sort_no {
        out.insert("sortNo".into(), json!(sort_no));
    }
    out
}

/// 读取 `Authorization` 头，缺失或非 UTF-8 时按未登录处理。
fn auth_header(headers: &HeaderMap) -> Option<&str> {
    headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok())
}
