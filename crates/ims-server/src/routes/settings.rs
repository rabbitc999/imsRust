//! 系统图像设置接口。

use crate::error::{bad_json, ApiResult};
use crate::state::{client_ip, AuthUser, AppState};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use serde_json::{Map, Value};
use std::sync::Arc;

/// GET /api/settings：读取系统图像设置。
/// 需管理端 `AuthUser` 且具备 `system:setting:manage`；站点名为空时以语言包项目名兜底。
pub async fn all(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    if !user.has("system:setting:manage") {
        return Err(ims_common::ApiError::forbidden("没有管理系统设置的权限").into());
    }
    let mut settings = state.services.settings.all().await?;
    if settings.get("siteName").map(String::as_str).unwrap_or("").trim().is_empty() {
        settings.insert("siteName".into(), state.strings.project_name());
    }
    Ok(Json(serde_json::to_value(settings).unwrap_or(Value::Null)))
}

/// PUT /api/settings：保存系统图像设置。
/// 需 `system:setting:manage`；请求体须为 JSON 对象，写入记录来源地址审计。
pub async fn save(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    if !user.has("system:setting:manage") {
        return Err(ims_common::ApiError::forbidden("没有管理系统设置的权限").into());
    }
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(serde_json::to_value(state.services.settings.save(&user, &body, &client_ip(&headers)).await?).unwrap_or(Value::Null)))
}

/// POST /api/settings/brand-cache/refresh：重新读取并返回品牌配置。
/// 需 `system:setting:manage`；仅刷新读缓存，不修改数据库内容。
pub async fn refresh_brand_cache(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    if !user.has("system:setting:manage") {
        return Err(ims_common::ApiError::forbidden("没有管理系统设置的权限").into());
    }
    let brand = state.services.settings.brand().await?;
    Ok(Json(serde_json::json!({"status": "refreshed", "brand": brand})))
}
