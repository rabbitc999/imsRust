//! 认证接口：登录、当前用户、修改密码、退出登录与健康检查。

use crate::error::{bad_json, ApiResult};
use crate::state::{AuthUser, AppState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use ims_common::ApiError;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// 管理端登录请求体；字段缺省时为空字符串，由认证服务统一校验。
#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    /// 管理端登录账号，缺省为空串，由认证服务校验。
    #[serde(default)]
    pub username: String,
    /// 登录密码，缺省为空串，由认证服务校验且不回显细节。
    #[serde(default)]
    pub password: String,
}

/// 管理端改密请求体；驼峰字段映射为旧密码与新密码。
#[derive(Debug, Deserialize)]
pub struct PasswordRequest {
    /// 当前密码，用于校验原密码是否正确。
    #[serde(default, rename = "oldPassword")]
    pub old_password: String,
    /// 新密码，强度校验与令牌版本递增在认证服务中完成。
    #[serde(default, rename = "newPassword")]
    pub new_password: String,
}

/// POST /api/auth/login：管理端账号密码登录，免认证。
/// 解析失败按业务口径拒绝；是否需二次验证由认证服务决定，不回显密码细节。
pub async fn login(
    State(state): State<Arc<AppState>>,
    body: Result<Json<LoginRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let result = state.services.auth.login(&req.username, &req.password).await?;
    Ok(Json(json!({"token": result.token, "user": result.user})))
}

/// GET /api/auth/me：读取当前管理端登录用户快照。
/// 需 `AuthUser` 管理端令牌；权限在提取阶段从库重建，变更即时生效。
pub async fn me(AuthUser(user): AuthUser) -> Json<Value> {
    Json(serde_json::to_value(user).unwrap_or(Value::Null))
}

/// POST /api/auth/password：管理端已登录修改密码并返回新令牌。
/// 需 `AuthUser` 身份；旧密码与强度校验在认证服务中完成，成功后作废旧会话。
pub async fn change_password(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<PasswordRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let token = state.services.auth.change_password(&user, &req.old_password, &req.new_password).await?;
    Ok(Json(json!({"token": token})))
}

/// POST /api/auth/logout：注销当前管理端登录态。
/// 需 `AuthUser` 身份；服务端失效令牌后返回确认，重复注销由业务层处理。
pub async fn logout(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    state.services.auth.logout(&user).await?;
    Ok(Json(json!({"ok": true})))
}

/// GET /api/health：免认证存活探针，恒返回 200 与 `{"status":"ok"}`。
/// 不查询数据库或外部依赖，仅表示 HTTP 服务仍在 accepting 请求。
pub async fn health() -> (StatusCode, Json<Value>) {
    (StatusCode::OK, Json(json!({"status": "ok"})))
}

/// 参数缺失时的业务提示，避免框架默认英文文案透给用户。
pub fn require_field(name: &str) -> ApiError {
    ApiError::bad_request(format!("缺少必要内容：{}", name))
}
