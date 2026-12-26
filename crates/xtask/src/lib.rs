//! xtask 库入口：把文法校验、脚手架模板与数据库反向建模暴露给命令与集成测试。

// 生产构建禁止直接 panic 与解包，输入异常一律返回中文错误；测试代码保留断言式写法。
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

/// 从数据库元数据反向生成模型声明与脚手架文件。
pub mod from_db;
/// 校验并解析 `#[model]`、`#[field]` 文法与模型契约。
pub mod grammar;
/// 将种子数据导入目标数据库的辅助命令。
pub mod import_seed;
/// 模型、枚举与回归用例的代码生成模板与命令行参数解析。
pub mod scaffold;
