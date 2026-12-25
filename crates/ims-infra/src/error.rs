//! 基础设施层统一错误类型。

use std::fmt;

/// 基础设施层错误，消息统一使用中文文案，便于在接口与健康检查中直接展示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfraError {
    /// 面向日志与健康检查的中文错误说明。
    pub message: String,
}

/// 统一错误构造器。
impl InfraError {
    /// 构造一个带中文说明的错误。
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// 直接展示中文错误文案，便于日志与健康检查阅读。
impl fmt::Display for InfraError {
    /// 输出已保存的错误消息。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// 实现标准错误 trait，便于向上层装箱传递。
impl std::error::Error for InfraError {}

#[cfg(test)]
mod tests {
    use super::InfraError;

    // ---- 单元测试 ----
    #[test]
    /// 验证中文消息可原样展示并可作为标准错误使用。
    fn infra_error_displays_chinese_message() {
        let err = InfraError::new("Redis 连接失败：无法访问服务器");
        assert_eq!(err.to_string(), "Redis 连接失败：无法访问服务器");
        assert!(err.message.contains("Redis 连接失败"));
        let boxed: Box<dyn std::error::Error> = Box::new(err);
        assert!(boxed.to_string().contains("无法访问服务器"));
    }
}
