//! 统一业务错误，映射为 `{"message","status"}` 响应体，与旧版全局异常处理器一致。

use serde::Serialize;

/// HTTP 状态码的轻量枚举，避免在纯类型层引入 HTTP 库。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// 请求参数不合法。
    BadRequest,
    /// 未认证或登录已失效。
    Unauthorized,
    /// 权限不足。
    Forbidden,
    /// 资源不存在。
    NotFound,
    /// 数据冲突。
    Conflict,
    /// 功能尚未开放。
    NotImplemented,
    /// 服务端内部错误。
    Internal,
}

/// 状态码到数字值的映射，供响应体与日志统一使用。
impl Status {
    /// 状态码数字。
    pub fn code(self) -> u16 {
        match self {
            Status::BadRequest => 400,
            Status::Unauthorized => 401,
            Status::Forbidden => 403,
            Status::NotFound => 404,
            Status::Conflict => 409,
            Status::NotImplemented => 501,
            Status::Internal => 500,
        }
    }
}

/// 业务异常，由处理器统一转成 JSON 错误体。
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ApiError {
    /// 对应的 HTTP 状态码枚举，决定响应体中的数字 status。
    pub status: Status,
    /// 面向用户的错误提示；为空时由 [`ApiError::body`] 按状态码补默认原因。
    pub message: String,
}

/// 业务异常的构造与渲染方法，不直接依赖 HTTP 框架。
impl ApiError {
    /// 按状态码与面向用户的提示构造异常；提示语不得包含堆栈或密钥。
    pub fn new(status: Status, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }

    /// 参数不合法（400）。
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(Status::BadRequest, message)
    }

    /// 未登录或凭据失效（401）。
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(Status::Unauthorized, message)
    }

    /// 已登录但没有操作权限（403）。
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(Status::Forbidden, message)
    }

    /// 目标资源不存在（404）。
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(Status::NotFound, message)
    }

    /// 与现有数据冲突（409）。
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(Status::Conflict, message)
    }

    /// 功能未开放或未实现（501）。
    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self::new(Status::NotImplemented, message)
    }

    /// 服务内部异常（500）。
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(Status::Internal, message)
    }

    /// 渲染为统一错误体。
    pub fn body(&self) -> ErrorBody {
        ErrorBody {
            message: if self.message.trim().is_empty() {
                default_reason(self.status).to_string()
            } else {
                self.message.clone()
            },
            status: self.status.code(),
        }
    }
}

/// 提示为空时按状态码补充默认英文原因，保证响应体 message 不为空。
fn default_reason(status: Status) -> &'static str {
    match status {
        Status::BadRequest => "Bad Request",
        Status::Unauthorized => "Unauthorized",
        Status::Forbidden => "Forbidden",
        Status::NotFound => "Not Found",
        Status::Conflict => "Conflict",
        Status::NotImplemented => "Not Implemented",
        Status::Internal => "Internal Server Error",
    }
}

/// 统一错误响应体。
#[derive(Debug, Serialize)]
pub struct ErrorBody {
    /// 序列化输出的错误提示，非空。
    pub message: String,
    /// 序列化输出的 HTTP 状态码数字值，由 [`Status::code`] 转换而来。
    pub status: u16,
}

/// 模型校验失败的表示，等价于 Java 的 `CheckerException`，最终也映射为 400。
pub type CheckerError = ApiError;
