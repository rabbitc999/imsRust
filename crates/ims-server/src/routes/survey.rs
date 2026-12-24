//! 指导教师调查问卷接口：管理端配置题目与统计、教师端查看个人平均分、学生端打分。

use crate::error::{bad_json, ApiResult};
use crate::state::{client_ip, AppState};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap};
use axum::Json;
use ims_common::ApiError;
use ims_security::{LoginUser, PortalUser};
use serde_json::Value;
use std::sync::Arc;

/// GET /api/admin/survey/questions：读取调查问卷全部题目与选项。
/// 需管理端 `AuthUser` 且达到管理员等级。
pub async fn admin_questions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.survey.admin_questions(&admin).await?))
}

/// POST /api/admin/survey/questions、PUT /api/admin/survey/questions/{id}：新增或修改问卷题目。
/// 需管理端管理员身份；请求体须为 JSON 对象，保存时记录来源地址审计。
pub async fn admin_save_question(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Json(value) = body.map_err(|_| bad_json())?;
    let Some(map) = value.as_object() else {
        return Err(ApiError::bad_request("提交的内容不符合要求").into());
    };
    Ok(Json(
        state
            .services
            .survey
            .admin_save_question(&admin, map, &client_ip(&headers))
            .await?,
    ))
}

/// DELETE /api/admin/survey/questions/{id}：删除问卷题目。
/// 需管理端管理员身份；仅未作答题目的删除被允许，已有答卷时的约束由服务层校验。
pub async fn admin_delete_question(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state
            .services
            .survey
            .admin_delete_question(&admin, &id, &client_ip(&headers))
            .await?,
    ))
}

/// GET /api/admin/survey/stats：读取教师平均分排行与逐题统计。
/// 需管理端管理员身份，返回全量汇总数据。
pub async fn admin_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.survey.admin_stats(&admin).await?))
}

/// GET /api/teacher/survey/summary：读取当前教师的问卷统计与答卷明细。
/// 需教师侧 `teacher` 入口身份，数据严格限定为该教师本人。
pub async fn teacher_summary(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(state.services.survey.teacher_summary(&teacher).await?))
}

/// GET /api/student/survey/questions：读取问卷题目与本人指导老师。
/// 需学生侧 `student` 入口身份，仅返回该学生关联的指导老师。
pub async fn student_questions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let student = require_portal(&state, &headers, "student").await?;
    Ok(Json(state.services.survey.student_questions(&student).await?))
}

/// POST /api/student/survey/submit：提交对本人指导老师的问卷打分。
/// 需学生侧 `student` 入口身份；请求体须为 JSON 对象，
/// 重复提交与时间窗口由服务层约束，入账成功后异步发布 `dis_survey.submitted` 事件。
pub async fn student_submit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let student = require_portal(&state, &headers, "student").await?;
    let Json(value) = body.map_err(|_| bad_json())?;
    let Some(map) = value.as_object().cloned() else {
        return Err(ApiError::bad_request("提交的内容不符合要求").into());
    };
    let data = state
        .services
        .survey
        .student_submit(&student, &map, &client_ip(&headers))
        .await?;
    crate::routes::infra::publish(
        &state,
        "dis_survey.submitted",
        serde_json::json!({
            "avgScore": data["avgScore"],
            "portal": "student"
        }),
    )
    .await;
    Ok(Json(data))
}

/// 校验管理端身份并确认达到管理员等级。
async fn require_admin(state: &Arc<AppState>, headers: &HeaderMap) -> ApiResult<LoginUser> {
    let user = state
        .services
        .auth
        .authenticate(header_of(headers))
        .await?;
    if !user.is_admin_level() {
        return Err(ApiError::forbidden("没有管理调查问卷的权限").into());
    }
    Ok(user)
}

/// 校验用户侧身份并确认入口编号与当前端口一致。
async fn require_portal(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    portal: &str,
) -> ApiResult<PortalUser> {
    let user = state
        .services
        .portal_auth
        .authenticate(header_of(headers), portal)
        .await?;
    if user.portal != portal {
        return Err(ApiError::unauthorized("登录状态与当前入口不匹配，请重新登录").into());
    }
    Ok(user)
}

/// 读取 `Authorization` 头，缺失或非 UTF-8 时按未登录处理。
fn header_of(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
}
