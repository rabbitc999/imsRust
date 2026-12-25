//! 工作台统计与工单报表导出。

use crate::error::ApiResult;
use crate::state::{AuthUser, AppState};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

/// 统计与工单导出的可选筛选条件：起止日期与院系。
#[derive(Debug, Default, Deserialize)]
pub struct ReportQuery {
    /// 统计起始日期，缺省由统计服务决定。
    #[serde(default)]
    pub from: Option<String>,
    /// 统计截止日期，缺省由统计服务决定。
    #[serde(default)]
    pub to: Option<String>,
    /// 院系筛选条件，缺省不限院系且受当前用户可见范围约束。
    #[serde(default)]
    pub department: Option<String>,
}

/// GET /api/stats：查询工作台统计指标。
/// 需管理端 `AuthUser` 身份；日期与院系筛选透传给统计服务，由服务端控制可见范围。
pub async fn stats(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Query(q): Query<ReportQuery>,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.services.stats.stats(&user, q.from.as_deref(), q.to.as_deref(), q.department.as_deref()).await?))
}

/// GET /api/stats/tickets.csv：导出工单明细 CSV 附件。
/// 需管理端 `AuthUser` 身份；筛选条件与统计接口一致，响应带附件下载头。
pub async fn tickets_csv(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Query(q): Query<ReportQuery>,
) -> ApiResult<Response> {
    let data = state.services.stats.tickets_csv(&user, q.from.as_deref(), q.to.as_deref(), q.department.as_deref()).await?;
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/csv; charset=utf-8"));
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=ims-tickets.csv"));
    Ok((StatusCode::OK, headers, data).into_response())
}
