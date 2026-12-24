//! 毕业论文全过程管理接口：学生端、教师端与管理端各自校验身份与归属。
//!
//! 管理端使用管理身份并要求达到管理员等级；学生端与教师端使用用户侧身份，
//! 由认证服务按入口编号重建权限快照，所有查询在服务端强制注入档案归属。

use crate::error::{bad_json, ApiErrorResponse, ApiResult};
use crate::routes::infra;
use crate::state::{client_ip, AppState};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use axum::Json;
use ims_common::ApiError;
use ims_core::dissertation::{ScoreInput, StageReviewInput, StageSubmitInput};
use ims_security::{LoginUser, PortalUser};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

// ---- 学生端接口 ----

/// GET /api/student/paper：查询本人论文、指导教师与当前过程节点。
/// 需学生侧 `student` 入口身份，档案归属由服务层按登录账号强制注入。
pub async fn student_paper(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = require_portal(&state, &headers, "student").await?;
    Ok(Json(
        state.services.dissertation.student_paper(&user).await?,
    ))
}

/// GET /api/student/progress：查询本人过程节点与版本历史。
/// 需学生侧 `student` 入口身份，仅返回该学生自己的过程记录。
pub async fn student_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = require_portal(&state, &headers, "student").await?;
    Ok(Json(
        state.services.dissertation.student_progress(&user).await?,
    ))
}

/// GET /api/student/progress/{id}/download：下载本人过程节点的材料信息单。
/// 需学生侧 `student` 入口身份，服务层按论文归属校验，跨归属按不存在处理。
pub async fn student_progress_download(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let user = require_portal(&state, &headers, "student").await?;
    let (data, content_type, name) = state
        .services
        .dissertation
        .download_progress_material(&user, "student", &id)
        .await?;
    Ok(crate::routes::files::file_response(data, content_type, name, true, true))
}

/// POST /api/student/progress：提交本人过程节点材料。
/// 需学生侧 `student` 入口身份；请求体按 `StageSubmitInput` 严格反序列化，
/// 节点顺序与提交窗口由服务层校验，入库成功后异步发布 `dissertation.stage.submitted`。
pub async fn student_submit_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let user = require_portal(&state, &headers, "student").await?;
    let input: StageSubmitInput = parse_body(body)?;
    let data = state
        .services
        .dissertation
        .submit_stage(&user, "student", input, &client_ip(&headers))
        .await?;
    infra::publish(
        &state,
        ims_infra::EVENT_STAGE_SUBMITTED,
        serde_json::json!({
            "paperId": data["paperId"],
            "stageCode": data["stageCode"],
            "version": data["version"],
            "portal": "student"
        }),
    )
    .await;
    Ok(Json(data))
}

/// GET /api/student/score：查询本人总评成绩与等级。
/// 需学生侧 `student` 入口身份，成绩归属由服务层按登录账号限定。
pub async fn student_score(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = require_portal(&state, &headers, "student").await?;
    Ok(Json(
        state.services.dissertation.student_score(&user).await?,
    ))
}

// ---- 教师端接口 ----

/// GET /api/teacher/papers：查询本人所带学生论文。
/// 需教师侧 `teacher` 入口身份；支持届别、院系、阶段与关键字筛选，
/// 查询结果由服务层强制限定为指导教师本人名下的论文。
pub async fn teacher_papers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let user = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(
        state
            .services
            .dissertation
            .teacher_papers(&user, &params)
            .await?,
    ))
}

/// GET /api/teacher/progress/{id}/download：下载所带学生过程节点的材料信息单。
/// 需教师侧 `teacher` 入口身份，服务层按论文归属校验，跨归属按不存在处理。
pub async fn teacher_progress_download(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let user = require_portal(&state, &headers, "teacher").await?;
    let (data, content_type, name) = state
        .services
        .dissertation
        .download_progress_material(&user, "teacher", &id)
        .await?;
    Ok(crate::routes::files::file_response(data, content_type, name, true, true))
}

/// GET /api/teacher/papers/{id}/progress：查询所带学生论文的过程节点。
/// 需教师侧 `teacher` 入口身份；师生指导关系由服务层校验，防止越权查看。
pub async fn teacher_paper_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = require_portal(&state, &headers, "teacher").await?;
    Ok(Json(
        state
            .services
            .dissertation
            .teacher_paper_progress(&user, &id)
            .await?,
    ))
}

/// POST /api/teacher/progress/{paperId}/review：审核所带学生的过程节点。
/// 需教师侧 `teacher` 入口身份；路径中的 `paperId` 覆盖请求体论文编号，
/// 审核状态变更在事务内完成，成功后按决定发布通过/驳回/回退事件。
pub async fn teacher_review_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(paper_id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let user = require_portal(&state, &headers, "teacher").await?;
    let mut input: StageReviewInput = parse_body(body)?;
    input.paper_id = paper_id;
    let data = state
        .services
        .dissertation
        .review_stage(&user, input, &client_ip(&headers))
        .await?;
    let decision = data["decision"].as_str().unwrap_or_default();
    let event_type = match decision {
        "APPROVED" => ims_infra::EVENT_STAGE_APPROVED,
        "REJECTED" => ims_infra::EVENT_STAGE_REJECTED,
        _ => "dissertation.stage.rolled_back",
    };
    infra::publish(
        &state,
        event_type,
        serde_json::json!({
            "paperId": data["paperId"],
            "progressId": data["progressId"],
            "stageCode": data["stageCode"],
            "decision": decision
        }),
    )
    .await;
    Ok(Json(data))
}

/// POST /api/teacher/score：录入所带学生论文成绩与评语。
/// 需教师侧 `teacher` 入口身份；请求体按 `ScoreInput` 严格校验，
/// 评分窗口与归属由服务层检查，保存成功后发布 `dissertation.score.saved`。
pub async fn teacher_save_score(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let user = require_portal(&state, &headers, "teacher").await?;
    let input: ScoreInput = parse_body(body)?;
    let data = state
        .services
        .dissertation
        .save_score(&user, input, &client_ip(&headers))
        .await?;
    infra::publish(
        &state,
        "dissertation.score.saved",
        serde_json::json!({
            "paperId": data["score"]["paperId"],
            "comprehensiveScore": data["score"]["comprehensiveScore"],
            "grade": data["score"]["grade"]
        }),
    )
    .await;
    Ok(Json(data))
}

// ---- 管理端接口 ----

/// GET /api/admin/dissertation/stats：查询进度与成绩分布统计。
/// 需管理端 `AuthUser` 且达到管理员等级；筛选参数由统计服务解释。
pub async fn admin_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state
            .services
            .dissertation
            .admin_stats(&admin, &params)
            .await?,
    ))
}

/// GET /api/admin/dissertation/papers：分页查询论文清单。
/// 需管理端管理员身份；分页与筛选由服务层校验。
pub async fn admin_papers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state
            .services
            .dissertation
            .admin_papers(&admin, &params)
            .await?,
    ))
}

/// GET /api/admin/dissertation/config：读取截止日期、评分权重与查重阈值。
/// 需管理端管理员身份；只读配置，不返回审计敏感信息。
pub async fn admin_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let _admin = require_admin(&state, &headers).await?;
    Ok(Json(
        serde_json::to_value(state.services.dissertation.get_config().await?)
            .unwrap_or(Value::Null),
    ))
}

/// PUT /api/admin/dissertation/config：保存全局论文配置。
/// 需管理端管理员身份；请求体须为 JSON 对象，权重合法性与审计由服务层校验。
pub async fn admin_save_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Json(body) = body.map_err(|_| bad_json())?;
    let config = state
        .services
        .dissertation
        .save_config(&admin, &body, &client_ip(&headers))
        .await?;
    Ok(Json(serde_json::to_value(config).unwrap_or(Value::Null)))
}

/// POST /api/admin/dissertation/cohort-weights：保存指定届别的分数比例。
/// 需管理端管理员身份；已结束届别禁止修改，校验与审计由服务层完成。
pub async fn admin_save_cohort_weights(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Map<String, Value>>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Json(body) = body.map_err(|_| bad_json())?;
    let config = state
        .services
        .dissertation
        .save_cohort_weights(&admin, &body, &client_ip(&headers))
        .await?;
    Ok(Json(serde_json::to_value(config).unwrap_or(Value::Null)))
}

/// GET /api/admin/dissertation/departments：查询院系字典。
/// 需管理端管理员身份，支持查询参数筛选。
pub async fn admin_departments(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state
            .services
            .dissertation
            .admin_departments(&admin, &params)
            .await?,
    ))
}

/// GET /api/admin/dissertation/classes：查询班级字典。
/// 需管理端管理员身份，支持查询参数筛选。
pub async fn admin_classes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state
            .services
            .dissertation
            .admin_classes(&admin, &params)
            .await?,
    ))
}

/// GET /api/admin/dissertation/directions：查询研究方向字典。
/// 需管理端管理员身份，支持查询参数筛选。
pub async fn admin_directions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state
            .services
            .dissertation
            .admin_directions(&admin, &params)
            .await?,
    ))
}

/// GET /api/admin/dissertation/teachers：查询指导教师档案。
/// 需管理端管理员身份，支持查询参数筛选。
pub async fn admin_teachers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state
            .services
            .dissertation
            .admin_teachers(&admin, &params)
            .await?,
    ))
}

/// GET /api/admin/dissertation/students：查询毕业学生档案。
/// 需管理端管理员身份，支持查询参数筛选。
pub async fn admin_students(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    Ok(Json(
        state
            .services
            .dissertation
            .admin_students(&admin, &params)
            .await?,
    ))
}

/// POST /api/admin/dissertation/students/status：批量设置学生学籍状态。
/// 需管理端管理员身份；请求体须为 JSON 对象，特殊状态由服务层跳过并记审计。
pub async fn admin_batch_student_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Some(map) = body.as_object() else {
        return Err(ApiError::bad_request("提交的内容不符合要求").into());
    };
    Ok(Json(
        state
            .services
            .dissertation
            .admin_batch_student_status(&admin, map, &client_ip(&headers))
            .await?,
    ))
}

/// GET /api/teacher/score-windows：读取过程性评价评分窗口。
/// 需教师侧 `teacher` 入口身份；返回全局配置中的窗口设置。
pub async fn teacher_score_windows(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    require_portal(&state, &headers, "teacher").await?;
    let config = state.services.dissertation.get_config().await?;
    Ok(Json(json!({"windows": config.windows})))
}

/// GET /api/student/score-windows：读取过程性评价评分窗口。
/// 需学生侧 `student` 入口身份；返回全局配置中的窗口设置。
pub async fn student_score_windows(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    require_portal(&state, &headers, "student").await?;
    let config = state.services.dissertation.get_config().await?;
    Ok(Json(json!({"windows": config.windows})))
}

/// GET /api/admin/dissertation/assignments：读取师生分配概况。
/// 需管理端管理员身份；`cohort` 仅限整数，`onlyUnassigned` 接受 1/true/yes。
pub async fn admin_assignments(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let mut body = Map::new();
    if let Some(v) = params.get("cohort").and_then(|s| s.trim().parse::<i64>().ok()) {
        body.insert("cohort".into(), json!(v));
    }
    if let Some(v) = params.get("departmentId").filter(|s| !s.trim().is_empty()) {
        body.insert("departmentId".into(), json!(v));
    }
    if let Some(v) = params.get("onlyUnassigned") {
        body.insert("onlyUnassigned".into(), json!(matches!(v.as_str(), "1" | "true" | "yes")));
    }
    Ok(Json(state.services.dissertation.admin_assignment_overview(&admin, &body).await?))
}

/// POST /api/admin/dissertation/assign：手动或自动分配指导与答辩老师。
/// 需管理端管理员身份；请求体须为 JSON 对象，分配冲突与事务边界由服务层处理。
pub async fn admin_assign_teachers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let admin = require_admin(&state, &headers).await?;
    let Json(value) = body.map_err(|_| bad_json())?;
    let Some(map) = value.as_object() else {
        return Err(ApiErrorResponse(bad_json()));
    };
    Ok(Json(
        state.services.dissertation.admin_assign_teachers(&admin, map, &client_ip(&headers)).await?,
    ))
}

// ---- 身份与请求体校验 ----

/// 校验管理端身份并确认达到管理员等级。
async fn require_admin(state: &Arc<AppState>, headers: &HeaderMap) -> ApiResult<LoginUser> {
    let user = state.services.auth.authenticate(header_of(headers)).await?;
    if !user.is_admin_level() {
        return Err(ApiError::forbidden("没有查看毕业论文管理的权限").into());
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

/// 统一解析 JSON 请求体为强类型输入，格式错误按业务 400 返回而不透出 serde 细节。
fn parse_body<T: DeserializeOwned>(
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<T> {
    let Json(value) = body.map_err(|_| ApiErrorResponse(bad_json()))?;
    serde_json::from_value(value).map_err(|_| ApiError::bad_request("提交的内容不符合要求").into())
}
