//! 管理端服务器运行日志查询：仅超级管理员可查看，路径完全由配置决定，不接受路径参数。

use crate::error::{ApiErrorResponse, ApiResult};
use crate::logging::{self, DEFAULT_LOG_LINES, MAX_LOG_LINES};
use crate::state::{AppState, AuthUser};
use axum::extract::{Query, State};
use axum::Json;
use ims_common::ApiError;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// 运行日志查询参数：级别下限、关键字与期望行数，行数上限由服务端截断。
#[derive(Debug, Default, Deserialize)]
pub struct LogQuery {
    /// 级别下限，支持 trace/debug/info/warn/error 与 all，缺省为全部。
    pub level: Option<String>,
    /// 行内匹配关键字，最长取 100 个字符。
    pub keyword: Option<String>,
    /// 期望返回行数，缺省 100，服务端限制在 1~500。
    pub limit: Option<usize>,
}

/// GET /api/admin/logs：查询当前服务器运行日志。
/// 需管理端 `AuthUser` 且 `user.level >= 4`（超级管理员）；
/// 不接受文件路径参数，仅读取配置日志文件与当天归档，关键字截断至 100 字符，
/// 行数限制在 500 以内，文件读取放到阻塞线程池执行。
pub async fn query_logs(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Query(query): Query<LogQuery>,
) -> ApiResult<Json<Value>> {
    if user.level < 4 {
        return Err(ApiErrorResponse(ApiError::forbidden(
            "仅超级管理员可查看服务器运行日志",
        )));
    }
    let level = query
        .level
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    if let Some(ref value) = level {
        if !matches!(value.as_str(), "trace" | "debug" | "info" | "warn" | "error" | "all") {
            return Err(ApiErrorResponse(ApiError::bad_request(
                "日志级别仅支持全部、追踪、调试、信息、警告或错误",
            )));
        }
    }
    let level = level.filter(|value| value != "all");
    let keyword = query
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(100).collect::<String>());
    let limit = query.limit.unwrap_or(DEFAULT_LOG_LINES).min(MAX_LOG_LINES);
    let config = state.config.logging.clone();
    let result = tokio::task::spawn_blocking(move || {
        logging::read_log_lines(&config, level.as_deref(), keyword.as_deref(), limit)
    })
    .await
    .map_err(|_| ApiErrorResponse(ApiError::internal("读取服务器日志失败，请稍后重试")))?
    .map_err(|message| ApiErrorResponse(ApiError::internal(message)))?;
    Ok(Json(json!({
        "lines": result.lines,
        "total": result.total,
        "file": result.file
    })))
}
