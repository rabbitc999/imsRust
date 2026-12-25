//! 文件、头像与业务记录附件接口。
//!
//! `/raw` 是公开裸地址（图片标签带不上身份头），私有文件必须通过 `/download` 校验身份。

use crate::error::ApiResult;
use crate::state::{AuthUser, AppState};
use axum::extract::{Multipart, Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ims_common::ApiError;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// POST /api/files：上传文件并获取访问地址。
/// 需管理端 `AuthUser` 身份；仅读取 `file` 字段，`chatPrivate=true` 标记为私有文件，
/// 类型、大小与存储约束由 `files` 服务校验。
pub async fn upload(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    headers: HeaderMap,
    axum::extract::Query(QueryParams { chat_private }): axum::extract::Query<QueryParams>,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    while let Some(field) = multipart.next_field().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))? {
        if field.name() != Some("file") {
            continue;
        }
        let name = field.file_name().unwrap_or("未命名文件").to_string();
        let content_type = field.content_type().unwrap_or("application/octet-stream").to_string();
        let data = field.bytes().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))?;
        let stored = state.services.files.upload(
            &user, &name, &content_type, &data, chat_private, &client_ip_from(&headers),
        ).await?;
        return Ok(Json(json!({
            "id": stored.id,
            "name": stored.name,
            "contentType": stored.content_type,
            "size": stored.size,
            "url": stored.url
        })));
    }
    Err(ApiError::bad_request("请选择要上传的文件").into())
}

/// 上传查询参数，`chatPrivate` 决定文件是否仅能通过鉴权下载接口访问。
#[derive(Debug, serde::Deserialize)]
pub struct QueryParams {
    /// 为 true 时标记为私有文件，仅能通过鉴权下载接口访问。
    #[serde(default, rename = "chatPrivate")]
    pub chat_private: bool,
}

/// GET /api/files/{id}/raw：公开读取文件内容，供图片标签直接引用。
/// 免认证；仅允许公开文件，私有文件必须由 `/download` 校验身份后访问。
pub async fn raw(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let (data, content_type, name) = state.services.files.raw(&id).await?;
    Ok(file_response(data, content_type, name, false, false))
}

/// GET /api/files/{id}/download：鉴权下载文件。
/// 需管理端 `AuthUser` 身份；用于私有文件，响应头设为 `no-store` 禁止缓存。
pub async fn download(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let (data, content_type, name) = state.services.files.download(&user, &id).await?;
    Ok(file_response(data, content_type, name, true, false))
}

/// DELETE /api/files/{id}：删除文件及其存储内容。
/// 需管理端 `AuthUser` 身份；归属或管理权限由 `files` 服务校验并记录审计。
pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    state.services.files.delete(&user, &id, &client_ip_from(&headers)).await?;
    Ok(Json(json!({"ok": true})))
}

/// POST /api/profile/avatar：上传当前用户头像。
/// 需管理端 `AuthUser` 身份；仅读取 `file` 字段，图片类型与尺寸校验由服务层完成。
pub async fn upload_avatar(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    while let Some(field) = multipart.next_field().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))? {
        if field.name() != Some("file") {
            continue;
        }
        let name = field.file_name().unwrap_or("头像").to_string();
        let content_type = field.content_type().unwrap_or("").to_string();
        let data = field.bytes().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))?;
        let url = state.services.files.upload_avatar(
            &user, &name, &content_type, &data, &client_ip_from(&headers),
        ).await?;
        return Ok(Json(json!({"avatarUrl": url})));
    }
    Err(ApiError::bad_request("请选择头像图片").into())
}

/// DELETE /api/profile/avatar：清空当前用户头像。
/// 需管理端 `AuthUser` 身份；仅修改该用户自己的头像字段并记审计。
pub async fn clear_avatar(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    state.services.files.clear_avatar(&user, &client_ip_from(&headers)).await?;
    Ok(Json(json!({"avatarUrl": ""})))
}

/// GET /api/models/{model}/{recordId}/attachments：列出业务记录附件。
/// 需管理端 `AuthUser` 身份；记录与模型权限由 `files` 服务校验。
pub async fn record_attachments(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((model, record_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    Ok(Json(Value::Array(state.services.files.record_attachments(&user, &model, &record_id).await?)))
}

/// POST /api/models/{model}/{recordId}/attachments：给业务记录添加附件。
/// 需管理端 `AuthUser` 身份；读取 multipart 的 `file` 与可选 JSON `values` 字段，
/// 附件元数据与关联写入在同一服务调用内完成。
pub async fn attach_record(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((model, record_id)): Path<(String, String)>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let mut name = "未命名文件".to_string();
    let mut content_type = "application/octet-stream".to_string();
    let mut data = Vec::new();
    let mut values = None;
    while let Some(field) = multipart.next_field().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))? {
        match field.name() {
            Some("file") => {
                name = field.file_name().unwrap_or("未命名文件").to_string();
                content_type = field.content_type().unwrap_or("application/octet-stream").to_string();
                data = field.bytes().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))?.to_vec();
            }
            Some("values") => {
                let text = field.text().await.map_err(|_| ApiError::bad_request("无法读取附件信息"))?;
                if !text.trim().is_empty() {
                    let parsed: Map<String, Value> = serde_json::from_str(&text)
                        .map_err(|_| ApiError::bad_request("附件信息格式不正确"))?;
                    values = Some(parsed);
                }
            }
            _ => {}
        }
    }
    let result = state.services.files.attach_record(
        &user, &model, &record_id, &name, &content_type, &data,
        values.as_ref(), &client_ip_from(&headers),
    ).await?;
    Ok(Json(result))
}

/// GET /api/models/{model}/{recordId}/attachments/{attachmentId}/download：鉴权下载记录附件。
/// 需管理端 `AuthUser` 身份；路径中的 `recordId` 不参与权限判定，
/// 由服务层按 `model` 与 `attachmentId` 校验归属，响应禁止缓存。
pub async fn download_record_attachment(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((model, _record_id, attachment_id)): Path<(String, String, String)>,
) -> ApiResult<Response> {
    let (data, content_type, name) = state.services.files.download_record_attachment(&user, &model, &attachment_id).await?;
    Ok(file_response(data, content_type, name, true, true))
}

/// DELETE /api/models/{model}/{recordId}/attachments/{attachmentId}：解除并删除记录附件。
/// 需管理端 `AuthUser` 身份；按 `model` 与 `attachmentId` 校验归属后记审计。
pub async fn detach_record(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((model, _record_id, attachment_id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    state.services.files.detach_record(&user, &model, &attachment_id, &client_ip_from(&headers)).await?;
    Ok(Json(json!({"ok": true})))
}

/// 统一文件内容响应与下载头，私有附件不允许缓存。
pub(crate) fn file_response(data: Vec<u8>, content_type: String, name: String, attachment: bool, private: bool) -> Response {
    let mut resp = (StatusCode::OK, data).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    let disposition = if attachment { "attachment" } else { "inline" };
    let safe_name: String = name.chars().filter(|c| !matches!(c, '\r' | '\n' | '"')).collect();
    if let Ok(value) = HeaderValue::from_str(&format!("{}; filename*=UTF-8''{}", disposition, percent_encoding::utf8_percent_encode(&safe_name, percent_encoding::NON_ALPHANUMERIC))) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, value);
    }
    resp.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if private { "no-store" } else { "public, max-age=86400" }),
    );
    resp
}

/// 取 `x-forwarded-for` 首段作为审计来源地址，缺失时记为 `-`。
fn client_ip_from(headers: &HeaderMap) -> String {
    headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next()).unwrap_or("-").to_string()
}
