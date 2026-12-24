//! 试卷答题接口：管理端配置与统计、指导老师出题与分享、学生端在线答题。

use crate::error::{bad_json, ApiResult};
use crate::state::{client_ip, AppState};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::Json;
use ims_common::ApiError;
use ims_security::{LoginUser, PortalUser};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

// ---- 管理端试卷与统计接口 ----

/// GET /api/admin/exam/papers：读取全部试卷。
/// 需管理端 `AuthUser` 且达到管理员等级。
pub async fn admin_papers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.exam.admin_papers(&admin).await?))
}

/// POST /api/admin/exam/papers、PUT /api/admin/exam/papers/{id}：新增或修改试卷。
/// 需管理端管理员身份；请求体须为 JSON 对象，保存与审计由服务层完成。
pub async fn admin_save_paper(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.admin_save_paper(&admin, &map, &client_ip(&headers)).await?,
    ))
}

/// DELETE /api/admin/exam/papers/{id}：删除试卷。
/// 需管理端管理员身份；已有作答的试卷禁止删除，由服务层校验。
pub async fn admin_delete_paper(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state.services.exam.admin_delete_paper(&admin, &id, &client_ip(&headers)).await?,
    ))
}

/// GET /api/admin/exam/papers/{id}/questions：读取试题与正确答案。
/// 需管理端管理员身份；答案仅向管理端与出题教师开放。
pub async fn admin_questions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(state.services.exam.admin_questions(&admin, &id).await?))
}

/// POST /api/admin/exam/questions、PUT /api/admin/exam/questions/{id}：新增或修改试题。
/// 需管理端管理员身份；请求体须为 JSON 对象，记录来源地址审计。
pub async fn admin_save_question(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.admin_save_question(&admin, &map, &client_ip(&headers)).await?,
    ))
}

/// DELETE /api/admin/exam/questions/{id}：删除试题。
/// 需管理端管理员身份；已被作答引用的试题由服务层拒绝删除。
pub async fn admin_delete_question(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state.services.exam.admin_delete_question(&admin, &id, &client_ip(&headers)).await?,
    ))
}

/// GET /api/admin/exam/stats：读取考试成绩统计。
/// 需管理端管理员身份；可选 `paperId` 限定单份试卷。
pub async fn admin_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let paper_id = params.get("paperId").cloned().unwrap_or_default();
    Ok(Json(state.services.exam.admin_stats(&admin, &paper_id).await?))
}

/// GET /api/admin/exam/final-marks：读取启用最终评分标注的试卷成绩。
/// 需管理端管理员身份；可选 `paperId` 限定范围。
pub async fn admin_final_marks(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let paper_id = params.get("paperId").cloned().unwrap_or_default();
    Ok(Json(state.services.exam.admin_final_marks(&admin, &paper_id).await?))
}

// ---- 教师端出题、分享与评分接口 ----

/// GET /api/teacher/exam/papers：读取本人出题及被分享的试卷。
/// 需教师侧 `teacher` 入口身份，归属与分享关系由服务层过滤。
pub async fn teacher_papers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(state.services.exam.teacher_papers(&teacher).await?))
}

/// POST /api/teacher/exam/papers、PUT /api/teacher/exam/papers/{id}：创建或修改试卷。
/// 需教师侧 `teacher` 入口身份；请求体须为 JSON 对象，归属由服务层校验。
pub async fn teacher_save_paper(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.teacher_save_paper(&teacher, &map, &client_ip(&headers)).await?,
    ))
}

/// DELETE /api/teacher/exam/papers/{id}：删除本人创建的试卷。
/// 需教师侧 `teacher` 入口身份；仅本人创建的未作答试卷可删。
pub async fn teacher_delete_paper(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(
        state.services.exam.teacher_delete_paper(&teacher, &id, &client_ip(&headers)).await?,
    ))
}

/// GET /api/teacher/exam/papers/{id}/questions：读取试题与标准答案。
/// 需教师侧 `teacher` 入口身份；仅限试卷创建者或被分享教师。
pub async fn teacher_questions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(state.services.exam.teacher_questions(&teacher, &id).await?))
}

/// POST /api/teacher/exam/questions、PUT /api/teacher/exam/questions/{id}：新增或修改试题。
/// 需教师侧 `teacher` 入口身份；请求体须为 JSON 对象，归属由服务层校验。
pub async fn teacher_save_question(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.teacher_save_question(&teacher, &map, &client_ip(&headers)).await?,
    ))
}

/// DELETE /api/teacher/exam/questions/{id}：删除试题。
/// 需教师侧 `teacher` 入口身份；仅未作答试题可删。
pub async fn teacher_delete_question(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(
        state.services.exam.teacher_delete_question(&teacher, &id, &client_ip(&headers)).await?,
    ))
}

/// GET /api/teacher/exam/teachers：读取可分享的教师列表。
/// 需教师侧 `teacher` 入口身份，仅返回允许协作的教师范围。
pub async fn teacher_teachers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(state.services.exam.teacher_teachers(&teacher).await?))
}

/// GET /api/teacher/exam/students：读取所带学生列表。
/// 需教师侧 `teacher` 入口身份，按指导关系过滤。
pub async fn teacher_students(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(state.services.exam.teacher_students(&teacher).await?))
}

/// GET /api/teacher/exam/papers/{id}/shares：读取试卷分享名单。
/// 需教师侧 `teacher` 入口身份；仅试卷所有者可查看。
pub async fn teacher_shares(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(state.services.exam.teacher_shares(&teacher, &id).await?))
}

/// POST /api/teacher/exam/papers/{id}/shares：分享试卷给其他教师。
/// 需教师侧 `teacher` 入口身份；请求体须为 JSON 对象，目标教师合法性由服务层校验。
pub async fn teacher_share(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.teacher_share(&teacher, &id, &map, &client_ip(&headers)).await?,
    ))
}

/// DELETE /api/teacher/exam/papers/{id}/shares/{teacherId}：撤销试卷分享。
/// 需教师侧 `teacher` 入口身份；仅试卷所有者可操作并记审计。
pub async fn teacher_unshare(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, teacher_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(
        state.services.exam.teacher_unshare(&teacher, &id, &teacher_id, &client_ip(&headers)).await?,
    ))
}

/// GET /api/teacher/exam/attempts：读取所带学生的答卷与主观题答案。
/// 需教师侧 `teacher` 入口身份；`paperId` 可选，结果限定在所带学生范围。
pub async fn teacher_attempts(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let paper_id = params.get("paperId").cloned().unwrap_or_default();
    Ok(Json(state.services.exam.teacher_attempts(&teacher, &paper_id).await?))
}

/// POST /api/teacher/exam/grade：主观题人工评分。
/// 需教师侧 `teacher` 入口身份；请求体须为 JSON 对象，归属与分数边界由服务层校验。
pub async fn teacher_grade(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.teacher_grade(&teacher, &map, &client_ip(&headers)).await?,
    ))
}

/// GET /api/teacher/exam/final-marks：读取最终评分标注参考。
/// 需教师侧 `teacher` 入口身份；`paperId` 可选。
pub async fn teacher_final_marks(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let paper_id = params.get("paperId").cloned().unwrap_or_default();
    Ok(Json(state.services.exam.teacher_final_marks(&teacher, &paper_id).await?))
}

/// POST /api/teacher/exam/final-marks/annotate：写入考试标注成绩。
/// 需教师侧 `teacher` 入口身份；请求体须为 JSON 对象，写入范围由服务层校验。
pub async fn teacher_annotate_final_marks(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.teacher_annotate_final_marks(&teacher, &map, &client_ip(&headers)).await?,
    ))
}

/// GET /api/teacher/exam/direct-scores：读取不出卷直评记录。
/// 需教师侧 `teacher` 入口身份；`paperId` 可选。
pub async fn teacher_direct_scores(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let paper_id = params.get("paperId").cloned().unwrap_or_default();
    Ok(Json(state.services.exam.teacher_direct_scores(&teacher, &paper_id).await?))
}

/// POST /api/teacher/exam/direct-scores：不出卷时直给满分或零分。
/// 需教师侧 `teacher` 入口身份；只允许满分或零分，由服务层强制校验。
pub async fn teacher_save_direct_score(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.teacher_save_direct_score(&teacher, &map, &client_ip(&headers)).await?,
    ))
}

/// DELETE /api/teacher/exam/direct-scores/{paperId}/{studentId}：撤销直评分。
/// 需教师侧 `teacher` 入口身份；仅撤销本人所带学生的对应记录。
pub async fn teacher_delete_direct_score(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((paper_id, student_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(
        state.services.exam.teacher_delete_direct_score(&teacher, &paper_id, &student_id, &client_ip(&headers)).await?,
    ))
}

/// GET /api/teacher/exam/defense/reviews：读取答辩判定清单。
/// 需教师侧 `teacher` 入口身份；`paperId` 可选。
pub async fn teacher_defense_reviews(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let paper_id = params.get("paperId").cloned().unwrap_or_default();
    Ok(Json(state.services.exam.teacher_defense_reviews(&teacher, &paper_id).await?))
}

/// POST /api/teacher/exam/defense/review：依据试卷得分判定答辩是否通过。
/// 需教师侧 `teacher` 入口身份；请求体须为 JSON 对象，判定规则由服务层执行。
pub async fn teacher_defense_review(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let teacher = require_portal(&state, &headers, "teacher").await?;
    let map = json_object(body)?;
    Ok(Json(
        state.services.exam.teacher_defense_review(&teacher, &map, &client_ip(&headers)).await?,
    ))
}

// ---- 学生端在线答题接口 ----

/// GET /api/student/exam/papers：读取学生可见试卷。
/// 需学生侧 `student` 入口身份；仅返回对该学生开放的试卷。
pub async fn student_papers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let student = require_portal(&state, &headers, "student").await?;
    Ok(Json(state.services.exam.student_papers(&student).await?))
}

/// GET /api/student/exam/papers/{id}：读取试卷详情。
/// 需学生侧 `student` 入口身份；标准答案按试卷策略由服务层过滤后再返回。
pub async fn student_paper(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let student = require_portal(&state, &headers, "student").await?;
    Ok(Json(state.services.exam.student_paper(&student, &id).await?))
}

/// POST /api/student/exam/papers/{id}/submit：提交答卷，允许空答。
/// 需学生侧 `student` 入口身份；路径 `id` 覆盖请求体 `paperId`，
/// 重复提交与时间窗口由服务层约束，客观题判分与保存同事务完成。
pub async fn student_submit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let student = require_portal(&state, &headers, "student").await?;
    let Json(value) = body.map_err(|_| bad_json())?;
    let Some(mut map) = value.as_object().cloned() else {
        return Err(ApiError::bad_request("提交的内容不符合要求").into());
    };
    map.insert("paperId".into(), Value::String(id));
    Ok(Json(
        state.services.exam.student_submit(&student, &map, &client_ip(&headers)).await?,
    ))
}

// ---- 身份与请求体校验 ----

/// 要求请求体为 JSON 对象，否则按业务 400 返回统一提示。
fn json_object(
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Map<String, Value>> {
    let Json(value) = body.map_err(|_| bad_json())?;
    value.as_object().cloned()
        .ok_or_else(|| ApiError::bad_request("提交的内容不符合要求").into())
}

/// 校验管理端身份并要求达到管理员等级，拒绝教师与学生侧令牌。
async fn require_admin(state: &Arc<AppState>, headers: &HeaderMap) -> ApiResult<LoginUser> {
    let user = state.services.auth.authenticate(header_of(headers)).await?;
    if !user.is_admin_level() {
        return Err(ApiError::forbidden("没有管理试卷的权限").into());
    }
    Ok(user)
}

/// 校验用户侧令牌的入口编号并确认与当前 `portal` 一致，防止跨端串用。
async fn require_portal(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    portal: &str,
) -> ApiResult<PortalUser> {
    let user = state.services.portal_auth.authenticate(header_of(headers), portal).await?;
    if user.portal != portal {
        return Err(ApiError::unauthorized("登录状态与当前入口不匹配，请重新登录").into());
    }
    Ok(user)
}

/// 读取 `Authorization` 头，缺失或非 UTF-8 时按未登录处理。
fn header_of(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
}
