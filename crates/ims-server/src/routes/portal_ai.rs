//! 用户侧智能助手接口：教师端与学生端各自独立的状态、对话、历史与重置入口。
//!
//! 身份经 `portal_auth` 校验侧别、入口编号与登录失效版本；业务处理统一交给
//! 用户侧独立引擎，与管理端智能助手接口、会话及工具集互不相通。

use crate::error::{bad_json, ApiErrorResponse, ApiResult};
use crate::state::{client_ip, AppState};
use axum::extract::State;
use axum::http::{header, HeaderMap};
use axum::Json;
use ims_ai::portal::PortalChatRequest;
use ims_security::PortalUser;
use serde_json::{json, Value};
use std::sync::Arc;

/// 按入口校验用户侧令牌并重建权限快照，侧别或入口不匹配一律按未登录处理。
async fn authenticate(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    portal: &str,
) -> Result<PortalUser, ApiErrorResponse> {
    let header = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    Ok(state.services.portal_auth.authenticate(header, portal).await?)
}

/// GET /api/student/ai/status：学生端智能助手开放状态与可见能力。
/// 需 `student` 侧身份；引擎未部署时返回业务 404，能力清单由用户侧引擎按侧别生成。
pub async fn student_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = authenticate(&state, &headers, "student").await?;
    Ok(Json(state.require_portal_ai()?.status(&user).await?))
}

/// POST /api/student/ai/chat：学生端只读问答与本人信息查询。
/// 需 `student` 侧身份；请求体解析失败按业务口径拒绝，
/// 用户侧引擎与管理端会话及工具集隔离，禁止写入或跨用户查询。
pub async fn student_chat(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<PortalChatRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let user = authenticate(&state, &headers, "student").await?;
    let Json(req) = body.map_err(|_| bad_json())?;
    let reply = state.require_portal_ai()?.chat(&user, req, &client_ip(&headers)).await?;
    Ok(Json(reply))
}

/// GET /api/student/ai/history：学生端当前账号的对话历史与摘要。
/// 需 `student` 侧身份；历史按当前账号隔离，与管理端历史互不相通。
pub async fn student_history(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = authenticate(&state, &headers, "student").await?;
    Ok(Json(state.require_portal_ai()?.history(&user).await?))
}

/// POST /api/student/ai/reset：清空学生端当前账号的对话上下文。
/// 需 `student` 侧身份；仅重置本入口下该账号的上下文。
pub async fn student_reset(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = authenticate(&state, &headers, "student").await?;
    state.require_portal_ai()?.reset(&user).await?;
    Ok(Json(json!({ "ok": true })))
}

/// GET /api/teacher/ai/status：教师端智能助手开放状态与可见能力。
/// 需 `teacher` 侧身份；引擎未部署时返回业务 404，能力清单由用户侧引擎按侧别生成。
pub async fn teacher_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = authenticate(&state, &headers, "teacher").await?;
    Ok(Json(state.require_portal_ai()?.status(&user).await?))
}

/// POST /api/teacher/ai/chat：教师端只读问答、本人论文与所带学生概况查询。
/// 需 `teacher` 侧身份；请求体解析失败按业务口径拒绝，
/// 用户侧引擎按教师归属过滤数据，不开放写操作。
pub async fn teacher_chat(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<PortalChatRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let user = authenticate(&state, &headers, "teacher").await?;
    let Json(req) = body.map_err(|_| bad_json())?;
    let reply = state.require_portal_ai()?.chat(&user, req, &client_ip(&headers)).await?;
    Ok(Json(reply))
}

/// GET /api/teacher/ai/history：教师端当前账号的对话历史与摘要。
/// 需 `teacher` 侧身份；历史按当前账号隔离，与学生端及管理端历史互不相通。
pub async fn teacher_history(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = authenticate(&state, &headers, "teacher").await?;
    Ok(Json(state.require_portal_ai()?.history(&user).await?))
}

/// POST /api/teacher/ai/reset：清空教师端当前账号的对话上下文。
/// 需 `teacher` 侧身份；仅重置本入口下该账号的上下文。
pub async fn teacher_reset(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = authenticate(&state, &headers, "teacher").await?;
    state.require_portal_ai()?.reset(&user).await?;
    Ok(Json(json!({ "ok": true })))
}
