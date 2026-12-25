//! xtask 库入口：把文法校验、脚手架模板与数据库反向建模暴露给命令与集成测试。

/// 从数据库元数据反向生成模型声明与脚手架文件。
pub mod from_db;
/// 校验并解析 `#[model]`、`#[field]` 文法与模型契约。
pub mod grammar;
/// 将种子数据导入目标数据库的辅助命令。
pub mod import_seed;
/// 模型、枚举与回归用例的代码生成模板与命令行参数解析。
pub mod scaffold;
