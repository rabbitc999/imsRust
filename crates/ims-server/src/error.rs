//! 统一 HTTP 错误响应：业务异常映射为 `{"message", "status"}`，不泄露技术细节。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ims_common::error::ErrorBody;
use ims_common::ApiError;
use tracing::warn;

/// 业务异常响应包装：为下层纯业务错误补上 HTTP 表现，保持分层依赖方向。
#[derive(Debug)]
pub struct ApiErrorResponse(pub ApiError);

/// 让业务层 `?` 可直接把 `ApiError` 提升为可返回的 HTTP 响应。
impl From<ApiError> for ApiErrorResponse {
    /// 无额外转换逻辑，仅作分层边界的类型包装。
    fn from(error: ApiError) -> Self {
        Self(error)
    }
}

/// 按业务状态码输出统一 JSON 错误体；内部错误写日志但仅向客户端返回脱敏文案。
impl IntoResponse for ApiErrorResponse {
    /// 状态码非法时回落到 500，确保异常错误不会导致响应构造失败。
    fn into_response(self) -> Response {
        let error = self.0;
        let status = StatusCode::from_u16(error.status.code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        if error.status == ims_common::Status::Internal {
            warn!("[ims] 请求处理失败：{}", ims_common::util::redact(&error.message));
        }
        (status, Json(ErrorBody { message: error.message, status: error.status.code() })).into_response()
    }
}

/// 业务处理器返回类型。
pub type ApiResult<T> = Result<T, ApiErrorResponse>;

/// 请求体解析失败时使用业务口径，绝不回显 JSON 解析器或编码错误。
pub fn bad_json() -> ApiError {
    ApiError::bad_request("请求体不是合法的 JSON 或字符编码不是 UTF-8")
}
