//! 通用模型接口：分页、单条、增删改、批量删除与导入导出。

use crate::error::{bad_json, ApiResult};
use crate::state::{client_ip, AuthUser, AppState};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ims_common::ApiError;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// GET /api/models/{key}：按查询参数分页读取模型记录。
/// 需管理端 `AuthUser` 身份；模型可见性与行级权限由 `crud` 服务校验。
pub async fn page(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let result = state.services.crud.page(&user, &key, &params).await?;
    Ok(Json(serde_json::to_value(result).unwrap_or(Value::Null)))
}

/// GET /api/models/{key}/{id}：读取单条模型记录。
/// 需管理端 `AuthUser` 身份；模型与记录归属由 `crud` 服务校验。
pub async fn get(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((key, id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.services.crud.get(&user, &key, &id).await?))
}

/// POST /api/models/{key}：创建模型记录。
/// 需管理端 `AuthUser` 身份；请求体须为 JSON 对象，写入时记录来源地址审计。
pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.crud.create(&user, &key, &body, &client_ip_from(&headers)).await?))
}

/// PUT /api/models/{key}/{id}：更新模型记录。
/// 需管理端 `AuthUser` 身份；请求体须为 JSON 对象，字段与权限由 `crud` 服务校验。
pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((key, id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    Ok(Json(state.services.crud.update(&user, &key, &id, &body, &client_ip_from(&headers)).await?))
}

/// DELETE /api/models/{key}/{id}：删除单条模型记录。
/// 需管理端 `AuthUser` 身份；删除事务与审计由 `crud` 服务统一完成。
pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((key, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    state.services.crud.delete(&user, &key, &id, &client_ip_from(&headers)).await?;
    Ok(Json(serde_json::json!({"ok": true})))
}

/// POST /api/models/{key}/batch-delete：按 `ids` 数组批量删除记录。
/// 需管理端 `AuthUser` 身份；非字符串项被忽略，单条失败时的事务边界由 `crud` 服务决定。
pub async fn batch_delete(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.map_err(|_| bad_json())?;
    let ids: Vec<String> = body
        .get("ids")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let deleted = state.services.crud.delete_batch(&user, &key, &ids, &client_ip_from(&headers)).await?;
    Ok(Json(serde_json::json!({"deleted": deleted})))
}

/// GET /api/models/{key}/transfer/export：导出模型表格数据。
/// 需管理端 `AuthUser` 身份；`format` 限定 CSV/Excel，`template=true` 仅导出表头模板。
pub async fn export_table(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Response> {
    let format = ims_core::tabular::TabularFormat::parse(params.get("format").map(String::as_str).unwrap_or("csv"))?;
    let template = params.get("template").map(String::as_str) == Some("true");
    let data = state.services.transfer.export_table(&user, &key, &params, format, template, "-").await?;
    let filename = format!("{}{}", key, format.extension());
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(format.content_type()).unwrap_or(HeaderValue::from_static("text/csv;charset=UTF-8")),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{}\"", filename)).unwrap_or(HeaderValue::from_static("attachment")),
    );
    Ok((StatusCode::OK, headers, data).into_response())
}

/// POST /api/models/{key}/transfer/import：通过 multipart 导入表格文件。
/// 需管理端 `AuthUser` 身份；仅读取 `file` 字段，限制 5 MB 非空文件，
/// 扩展名决定解析格式，逐行校验与入库事务由 `transfer` 服务负责。
pub async fn import_table(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(key): Path<String>,
    headers: HeaderMap,
    mut multipart: axum::extract::Multipart,
) -> ApiResult<Json<Value>> {
    let max = 5 * 1024 * 1024;
    while let Some(field) = multipart.next_field().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))? {
        if field.name() != Some("file") {
            continue;
        }
        let filename = field.file_name().unwrap_or("").to_string();
        let data = field.bytes().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))?;
        if data.is_empty() || data.len() > max {
            return Err(ApiError::bad_request("请选择不超过 5 MB 的非空文件").into());
        }
        let ext = filename.rsplit('.').next().unwrap_or("csv");
        let format = ims_core::tabular::TabularFormat::parse(ext)?;
        let imported = state.services.transfer.import_table(
            &user,
            &key,
            &data,
            format,
            &client_ip_from(&headers),
        ).await?;
        return Ok(Json(serde_json::json!({"imported": imported})));
    }
    Err(ApiError::bad_request("请选择要上传的文件").into())
}

/// 取 `x-forwarded-for` 首段作为审计来源地址，缺失时记为 `-`。
fn client_ip_from(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .unwrap_or("-")
        .to_string()
}

/// 从请求部分取来源地址，供其它模块复用。
pub fn ip_from_parts(parts: &axum::http::request::Parts) -> String {
    client_ip(&parts.headers)
}
