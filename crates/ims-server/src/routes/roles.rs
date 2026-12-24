//! 角色与权限矩阵接口。

use crate::error::{bad_json, ApiResult};
use crate::state::{client_ip, AuthUser, AppState};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use serde_json::{Map, Value};
use std::sync::Arc;

/// GET /api/roles：列出角色定义。
/// 需管理端 `AuthUser` 身份；可见范围与操作权限由 `roles` 服务按权限快照裁剪。
pub async fn roles(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    Ok(Json(Value::Array(state.services.roles.roles(&user).await?)))
}

/// POST /api/roles：新建角色。
/// 需管理端 `AuthUser` 身份与角色管理权限；请求体必须是 JSON 对象。
pub async fn create_role(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.roles.create_role(&user, &body).await?))
}

/// DELETE /api/roles/{id}：删除指定角色。
/// 需管理端 `AuthUser` 身份；内置角色或仍被用户引用时的限制由业务服务校验。
pub async fn delete_role(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    state.services.roles.delete_role(&user, &id).await?;
    Ok(Json(serde_json::json!({"ok": true})))
}

/// GET /api/permissions：列出权限项字典。
/// 需管理端 `AuthUser` 身份，仅返回当前权限体系定义的权限清单。
pub async fn permissions(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    Ok(Json(Value::Array(state.services.roles.permissions(&user).await?)))
}

/// GET /api/roles/{id}/permissions：读取角色当前绑定的权限编号。
/// 需管理端 `AuthUser` 身份，角色不存在时由业务服务返回 404。
pub async fn role_permissions(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.services.roles.role_permissions(&user, &id).await?))
}

/// PUT /api/roles/{id}/permissions：整体替换角色的权限集合。
/// 需管理端 `AuthUser` 身份；仅取 `permissionIds` 中的字符串项，记录审计并附带来源地址。
pub async fn replace_permissions(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    let ids: Vec<String> = body.get("permissionIds").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    Ok(Json(state.services.roles.replace_permissions(&user, &id, &ids, &client_ip(&headers)).await?))
}
