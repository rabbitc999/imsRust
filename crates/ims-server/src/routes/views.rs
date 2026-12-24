//! 用户级界面配置接口。

use crate::error::{bad_json, ApiResult};
use crate::state::{AuthUser, AppState};
use axum::extract::{Path, State};
use axum::Json;
use serde_json::{Map, Value};
use std::sync::Arc;

/// GET /api/views/{modelKey}：读取当前用户的模型界面配置。
/// 需管理端 `AuthUser` 身份；结果按登录用户隔离，模型键非法时由业务服务拒绝。
pub async fn get(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(model_key): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.services.views.get(&user, &model_key).await?))
}

/// PUT /api/views/{modelKey}：保存当前用户的模型界面配置。
/// 需管理端 `AuthUser` 身份；请求体须为 JSON 对象，仅覆盖该用户该模型的配置。
pub async fn save(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(model_key): Path<String>,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.views.save(&user, &model_key, &body).await?))
}
