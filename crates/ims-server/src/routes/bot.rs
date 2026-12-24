//! 机器人通道与外部客户端接口。
//!
//! 统一收口到 `/api/v1/chat/completions`，与页面使用同一个业务身份校验和智能助手入口；
//! 渠道入站按消息签名与用户绑定校验，不额外开一套权限体系。

use crate::error::{bad_json, ApiErrorResponse, ApiResult};
use crate::state::{AuthUser, AppState};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use futures::stream;
use ims_common::meta::ModelPermission;
use ims_common::ApiError;
use ims_security::LoginUser;
use serde_json::Value;
use std::convert::Infallible;
use std::sync::Arc;

/// 取机器人网关；未部署时给出业务提示。
fn require_bot(state: &AppState) -> ApiResult<&Arc<ims_bot::BotGateway>> {
    state.bot.as_ref().ok_or_else(|| ApiErrorResponse(ApiError::not_found("外部接入暂未开放")))
}

/// 检查外部客户端身份是否具备智能助手使用权限。
fn require_use(user: &LoginUser) -> ApiResult<()> {
    if user.has("ai:use") {
        Ok(())
    } else {
        Err(ApiError::forbidden("没有使用智能助手的权限").into())
    }
}

/// 仅超级管理员可查看通道运维信息。
fn require_admin(user: &LoginUser) -> ApiResult<()> {
    if user.reaches(ModelPermission::SUPER_ADMIN) {
        Ok(())
    } else {
        Err(ApiError::forbidden("没有查看通道运行信息的权限").into())
    }
}

/// POST /api/v1/chat/completions：OpenAI 兼容对话接口，支持流式与非流式。
/// 需管理端 `AuthUser` 且具备 `ai:use`；Bot 网关未部署时返回 404。
/// `stream=true` 按 SSE 逐行推送且关闭缓存，业务身份校验与页面对话共用同一入口。
pub async fn completions(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Response> {
    require_use(&user)?;
    let Json(body) = body.map_err(|_| bad_json())?;
    let bot = require_bot(&state)?;
    let streaming = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if streaming {
        let lines = bot.completions_stream(&user, &body).await?;
        let chunks = stream::iter(lines.into_iter().map(|line| {
            Ok::<Bytes, Infallible>(Bytes::from(format!("{}\n\n", line)))
        }));
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=UTF-8"));
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        Ok((StatusCode::OK, headers, Body::from_stream(chunks)).into_response())
    } else {
        let value = bot.completions(&user, &body).await?;
        Ok(Json(value).into_response())
    }
}

/// GET /api/v1/models：OpenAI 兼容模型列表。
/// 需管理端 `AuthUser` 且具备 `ai:use`，模型清单按当前用户可见范围返回。
pub async fn models(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_use(&user)?;
    Ok(Json(require_bot(&state)?.models(&user).await))
}

/// POST /api/v1/channels/{channel}/inbound：外部渠道消息入站，免管理端登录。
/// 由 `BotGateway` 按渠道签名与用户绑定校验，不额外引入一套权限体系。
pub async fn inbound(
    State(state): State<Arc<AppState>>,
    Path(channel): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(require_bot(&state)?.inbound(&channel, &body).await?))
}

/// POST /api/v1/system/outbox/flush：手动触发出站消息队列补投。
/// 需管理端 `AuthUser` 且达到超级管理员等级；仅重试待投递消息。
pub async fn flush_outbox(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_admin(&user)?;
    let sent = require_bot(&state)?.flush_outbox().await?;
    Ok(Json(serde_json::json!({"sent": sent})))
}

/// GET /api/v1/system/diff-stats：读取同库双跑灰度比对统计。
/// 需管理端 `AuthUser` 且达到超级管理员等级；只读统计，不触发新的比对。
pub async fn diff_stats(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    require_admin(&user)?;
    Ok(Json(require_bot(&state)?.diff_stats()))
}
