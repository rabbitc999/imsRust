//! HTTP 服务装配库：路由、状态与统一错误体，供启动程序与回归测试共用。

// 生产构建禁止直接 panic 与解包，要求转为中文业务错误或兜底值；测试代码保留断言式写法。
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

/// 统一业务错误体与接口响应别名。
pub mod error;
/// 服务器运行日志：双输出、滚动归档、清理与日志读取。
pub mod logging;
/// 各端 HTTP 路由装配、静态资源托管与灰度比对中间件。
pub mod routes;
/// 全局共享应用状态与当前登录用户提取器。
pub mod state;
