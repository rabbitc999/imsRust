//! 智能助手接口：状态、对话、流式输出、停止、会话归档与模型配置。
//!
//! 所有对话入口与页面共用同一套登录身份与权限快照；流式输出按行推送业务事件，
//! 断连不重发已执行的操作。

use crate::error::{bad_json, ApiResult};
use crate::state::{client_ip, AuthUser, AppState};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use futures::stream;
use ims_ai::ChatRequest;
use ims_common::ApiError;
use ims_security::LoginUser;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::convert::Infallible;
use std::sync::Arc;

/// 校验智能助手使用权限，未授权时给出业务提示。
fn require_use(user: &LoginUser) -> ApiResult<()> {
    if user.has("ai:use") {
        Ok(())
    } else {
        Err(ApiError::forbidden("没有使用智能助手的权限").into())
    }
}

/// 校验智能助手管理权限，配置与重载入口使用；缺权返回 403 业务提示。
fn require_manage(user: &LoginUser) -> ApiResult<()> {
    if user.has("ai:manage") {
        Ok(())
    } else {
        Err(ApiError::forbidden("没有管理智能助手的权限").into())
    }
}

/// GET /api/ai/status：读取管理端智能助手状态与可用能力。
/// 需管理端 `AuthUser` 身份；AI 引擎未部署时由 `require_ai` 返回业务 404。
pub async fn status(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.require_ai()?.status(&user).await?))
}

/// POST /api/ai/chat：管理端一次性对话。
/// 需管理端 `AuthUser` 且具备 `ai:use`；请求解析失败按业务口径拒绝，
/// 业务执行与审计记录来源地址。
pub async fn chat(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    headers: HeaderMap,
    body: Result<Json<ChatRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    let Json(req) = body.map_err(|_| bad_json())?;
    let response = state.require_ai()?.chat(&user, req, &client_ip(&headers)).await?;
    Ok(Json(serde_json::to_value(response).unwrap_or(Value::Null)))
}

/// POST /api/ai/chat/stream：管理端流式对话，按行输出 NDJSON 事件。
/// 需管理端 `AuthUser` 且具备 `ai:use`；禁用代理缓冲与缓存，
/// 事件先由引擎生成完毕再逐行推送，不在 HTTP 层重放已执行的操作。
pub async fn chat_stream(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    headers: HeaderMap,
    body: Result<Json<ChatRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Response> {
    require_use(&user)?;
    let Json(req) = body.map_err(|_| bad_json())?;
    let events = state.require_ai()?.chat_stream(&user, req, &client_ip(&headers)).await?;
    let lines = stream::iter(events.into_iter().map(|line| {
        Ok::<Bytes, Infallible>(Bytes::from(format!("{}\n", line)))
    }));
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-ndjson; charset=UTF-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok((StatusCode::OK, headers, Body::from_stream(lines)).into_response())
}

/// POST /api/ai/cancel：取消指定运行中的对话任务。
/// 需管理端 `AuthUser` 且具备 `ai:use`；仅能取消当前用户名下的运行。
pub async fn cancel(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<CancelRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    let Json(req) = body.map_err(|_| bad_json())?;
    state.require_ai()?.cancel(&user, &req.run_id).await?;
    Ok(Json(serde_json::json!({"ok": true})))
}

/// 取消对话请求体，`runId` 标识待中断的运行实例。
#[derive(Debug, Deserialize)]
pub struct CancelRequest {
    /// 待取消的运行编号，缺省时为空串并由业务层处理。
    #[serde(default, rename = "runId")]
    pub run_id: String,
}

/// GET /api/ai/conversations：列出当前用户的会话。
/// 需管理端 `AuthUser` 且具备 `ai:use`；会话按登录用户隔离。
pub async fn conversations(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    Ok(Json(state.require_ai()?.conversations(&user).await?))
}

/// POST /api/ai/conversations：新建会话。
/// 需管理端 `AuthUser` 且具备 `ai:use`；新会话归属当前登录用户。
pub async fn create_conversation(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    Ok(Json(state.require_ai()?.create_conversation(&user).await?))
}

/// GET /api/ai/conversations/{id}：读取单个会话详情。
/// 需管理端 `AuthUser` 且具备 `ai:use`；归属校验由 `AiEngine` 负责。
pub async fn conversation(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    Ok(Json(state.require_ai()?.conversation(&user, &id).await?))
}

/// PUT /api/ai/conversations/{id}：重命名会话。
/// 需管理端 `AuthUser` 且具备 `ai:use`；标题字段缺省为空串，由业务层校验。
pub async fn rename_conversation(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
    body: Result<Json<ConversationTitle>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    let Json(req) = body.map_err(|_| bad_json())?;
    Ok(Json(state.require_ai()?.rename_conversation(&user, &id, &req.title).await?))
}

/// 会话重命名请求体。
#[derive(Debug, Deserialize)]
pub struct ConversationTitle {
    /// 会话新标题，缺省为空串，由业务层校验长度与内容。
    #[serde(default)]
    pub title: String,
}

/// DELETE /api/ai/conversations/{id}：删除会话及其消息。
/// 需管理端 `AuthUser` 且具备 `ai:use`；仅允许删除当前用户自己的会话。
pub async fn delete_conversation(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    state.require_ai()?.delete_conversation(&user, &id).await?;
    Ok(Json(serde_json::json!({"ok": true})))
}

/// GET /api/ai/history：读取当前用户的对话历史。
/// 需管理端 `AuthUser` 且具备 `ai:use`；历史范围由引擎按用户过滤。
pub async fn history(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    Ok(Json(state.require_ai()?.history(&user).await?))
}

/// POST /api/ai/reset：清空当前用户的对话上下文。
/// 需管理端 `AuthUser` 且具备 `ai:use`；仅影响当前用户的会话状态。
pub async fn reset(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    state.require_ai()?.reset(&user).await?;
    Ok(Json(serde_json::json!({"ok": true})))
}

/// POST /api/ai/reload：重新加载智能助手配置与知识上下文。
/// 需管理端 `AuthUser` 且具备 `ai:manage`；属于全局运维动作，影响所有会话。
pub async fn reload(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_manage(&user)?;
    state.require_ai()?.reload(&user).await?;
    Ok(Json(serde_json::json!({"ok": true})))
}

/// GET /api/ai/config：读取智能助手配置。
/// 需管理端 `AuthUser` 身份；可见配置范围由 `AiEngine::config` 控制。
pub async fn config(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.require_ai()?.config(&user).await?))
}

/// GET /api/ai/config/access-options：读取可配置的访问范围选项。
/// 需管理端 `AuthUser` 身份；仅返回枚举选项，不暴露凭据。
pub async fn access_options(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.require_ai()?.access_options(&user).await?))
}

/// PUT /api/ai/config/module：开启或关闭智能助手模块。
/// 需管理端 `AuthUser` 身份；`enabled` 缺失时直接 400，避免误把缺省当作关闭。
pub async fn set_module(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<ModuleInput>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body.map_err(|_| bad_json())?;
    let enabled = req.enabled.ok_or_else(|| ApiError::bad_request("请选择模块开关状态"))?;
    Ok(Json(state.require_ai()?.set_module(&user, enabled).await?))
}

/// 模块开关请求体，`enabled` 必须显式给出布尔值。
#[derive(Debug, Deserialize)]
pub struct ModuleInput {
    /// 模块开关状态，必须显式传布尔值，缺失时接口直接拒绝。
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// POST /api/ai/config/models：新增模型配置。
/// 需管理端 `AuthUser` 身份；请求体须为 JSON 对象，凭据校验与加密由引擎负责。
pub async fn create_model(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(state.require_ai()?.create_model(&user, &body).await?))
}

/// PUT /api/ai/config/models/{id}：修改模型配置。
/// 需管理端 `AuthUser` 身份；请求体须为 JSON 对象，未知编号由业务层拒绝。
pub async fn update_model(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(state.require_ai()?.update_model(&user, &id, &body).await?))
}

/// DELETE /api/ai/config/models/{id}：删除模型配置。
/// 需管理端 `AuthUser` 身份；已有会话引用时的约束由引擎校验。
pub async fn delete_model(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    state.require_ai()?.delete_model(&user, &id).await?;
    Ok(Json(serde_json::json!({"ok": true})))
}
