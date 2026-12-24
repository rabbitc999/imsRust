//! 超级管理员运维接口：运行日志策略与数据清空二次确认。

use crate::error::{bad_json, ApiResult};
use crate::state::{AuthUser, AppState};
use axum::extract::State;
use axum::Json;
use ims_common::ApiError;
use ims_common::meta::ModelPermission;
use serde_json::{Map, Value};
use std::sync::Arc;

/// 运维接口统一要求管理端超级管理员等级，低于该等级一律 403。
fn require_super(user: &ims_security::LoginUser) -> Result<(), ApiError> {
    if !user.reaches(ModelPermission::SUPER_ADMIN) {
        return Err(ApiError::forbidden("没有执行该运维操作的权限"));
    }
    Ok(())
}

/// GET /api/system/log-settings：读取运行日志策略。
/// 需管理端 `AuthUser` 且达到超级管理员等级；仅返回配置允许公开的策略字段。
pub async fn log_settings(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_super(&user)?;
    Ok(Json(state.services.maintenance.log_settings().await?))
}

/// PUT /api/system/log-settings：修改运行日志策略。
/// 需超级管理员；请求体须为 JSON 对象，参数范围由 `maintenance` 服务校验。
pub async fn set_log_settings(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    require_super(&user)?;
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.maintenance.set_log_settings(&body).await?))
}

/// POST /api/system/data-reset/verify：清空数据前的密码二次确认。
/// 需超级管理员；仅校验密码并签发一次性确认令牌，不执行任何删除。
pub async fn verify_reset(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    require_super(&user)?;
    let Json(body) = body.map_err(|_| bad_json())?;
    let password = body.get("password").and_then(Value::as_str).unwrap_or("");
    Ok(Json(state.services.maintenance.verify_reset(&user, password).await?))
}

/// POST /api/system/data-reset/execute：凭一次性令牌与确认词执行数据清空。
/// 需超级管理员；令牌与确认词均在 `maintenance` 服务中严格校验，
/// 清空为不可逆操作，成功后旧令牌立即失效。
pub async fn execute_reset(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    require_super(&user)?;
    let Json(body) = body.map_err(|_| bad_json())?;
    let token = body.get("token").and_then(Value::as_str).unwrap_or("");
    let confirmation = body.get("confirmation").and_then(Value::as_str).unwrap_or("");
    Ok(Json(state.services.maintenance.execute_reset(&user, token, confirmation).await?))
}
