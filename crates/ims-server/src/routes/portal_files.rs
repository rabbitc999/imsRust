//! 用户侧分类文件接口：学生上传毕业论文，教师查看所带学生论文并上传个人简历。
//!
//! 教师端与学生端按入口令牌隔离，分类与归属由服务层强制校验，客户端无法指定所有者。

use crate::error::ApiResult;
use crate::routes::files::file_response;
use crate::state::{AppState, StudentUser, TeacherUser};
use axum::extract::{Multipart, Path, Query, State};
use axum::response::Response;
use axum::Json;
use ims_common::ApiError;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

// ---- 学生端接口 ----

/// GET /api/student/files/categories：查询学生端可上传的文件分类。
pub async fn student_categories() -> ApiResult<Json<Value>> {
    let portal = "student";
    Ok(Json(json!({ "categories": [
        { "code": "THESIS", "name": "毕业论文", "portal": portal, "hint": "上传本人毕业论文，指导教师可查看" }
    ] })))
}

/// 文件列表查询参数，`category` 为可选分类编码。
#[derive(Debug, Deserialize)]
pub struct ListParams {
    /// 可选文件分类编码，缺省列出当前登录用户可见的全部文件。
    #[serde(default, rename = "category")]
    pub category: Option<String>,
}

/// GET /api/student/files：列出本人上传的毕业论文。
pub async fn student_list(
    State(state): State<Arc<AppState>>,
    StudentUser(user): StudentUser,
    Query(params): Query<ListParams>,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.services.portal_files.list(&user, "student", params.category.as_deref()).await?))
}

/// 上传文件查询参数，`category` 指定文件分类。
#[derive(Debug, Deserialize)]
pub struct UploadParams {
    /// 上传文件分类编码，学生端缺省为毕业论文分类。
    #[serde(default, rename = "category")]
    pub category: Option<String>,
}

/// POST /api/student/files：上传本人毕业论文，读取 multipart 的 `file` 字段。
pub async fn student_upload(
    State(state): State<Arc<AppState>>,
    StudentUser(user): StudentUser,
    Query(params): Query<UploadParams>,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let part = take_file(&mut multipart).await?;
    let category = params.category.as_deref().unwrap_or("THESIS");
    let result = state.services.portal_files.upload(
        &user, "student", category, &part.0, &part.1, &part.2,
    ).await?;
    Ok(Json(result))
}

/// GET /api/student/files/{id}/download：下载本人上传的毕业论文。
pub async fn student_download(
    State(state): State<Arc<AppState>>,
    StudentUser(user): StudentUser,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let (data, content_type, name) = state.services.portal_files.download(&user, "student", &id).await?;
    Ok(file_response(data, content_type, name, true, true))
}

/// DELETE /api/student/files/{id}：删除本人上传的毕业论文。
pub async fn student_delete(
    State(state): State<Arc<AppState>>,
    StudentUser(user): StudentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    state.services.portal_files.delete(&user, "student", &id).await?;
    Ok(Json(json!({ "ok": true })))
}

// ---- 教师端接口 ----

/// GET /api/teacher/files/categories：查询教师端可用的文件分类。
pub async fn teacher_categories() -> ApiResult<Json<Value>> {
    Ok(Json(json!({ "categories": [
        { "code": "TEACHER_RESUME", "name": "教师简历", "portal": "teacher", "hint": "上传个人简历，仅本人可管理" },
        { "code": "THESIS", "name": "学生毕业论文", "portal": "teacher", "hint": "查看所带学生上传的毕业论文" }
    ] })))
}

/// GET /api/teacher/files：列出本人简历或所带学生的毕业论文。
pub async fn teacher_list(
    State(state): State<Arc<AppState>>,
    TeacherUser(user): TeacherUser,
    Query(params): Query<ListParams>,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.services.portal_files.list(&user, "teacher", params.category.as_deref()).await?))
}

/// POST /api/teacher/files：上传教师个人简历，读取 multipart 的 `file` 字段。
pub async fn teacher_upload(
    State(state): State<Arc<AppState>>,
    TeacherUser(user): TeacherUser,
    Query(params): Query<UploadParams>,
    mut multipart: Multipart,
) -> ApiResult<Json<Value>> {
    let part = take_file(&mut multipart).await?;
    let category = params.category.as_deref().unwrap_or("TEACHER_RESUME");
    let result = state.services.portal_files.upload(
        &user, "teacher", category, &part.0, &part.1, &part.2,
    ).await?;
    Ok(Json(result))
}

/// GET /api/teacher/files/{id}/download：下载本人简历或所带学生的毕业论文。
pub async fn teacher_download(
    State(state): State<Arc<AppState>>,
    TeacherUser(user): TeacherUser,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let (data, content_type, name) = state.services.portal_files.download(&user, "teacher", &id).await?;
    Ok(file_response(data, content_type, name, true, true))
}

/// DELETE /api/teacher/files/{id}：删除本人上传的简历。
pub async fn teacher_delete(
    State(state): State<Arc<AppState>>,
    TeacherUser(user): TeacherUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    state.services.portal_files.delete(&user, "teacher", &id).await?;
    Ok(Json(json!({ "ok": true })))
}

// ---- 上传字段读取 ----
/// 从 multipart 中取出 `file` 字段，返回文件名、MIME 与字节内容。
async fn take_file(multipart: &mut Multipart) -> Result<(String, String, Vec<u8>), ApiError> {
    while let Some(field) = multipart.next_field().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))? {
        if field.name() != Some("file") {
            continue;
        }
        let name = field.file_name().unwrap_or("未命名文件").to_string();
        let content_type = field.content_type().unwrap_or("application/octet-stream").to_string();
        let data = field.bytes().await.map_err(|_| ApiError::bad_request("无法读取上传内容"))?.to_vec();
        return Ok((name, content_type, data));
    }
    Err(ApiError::bad_request("请选择要上传的文件"))
}
