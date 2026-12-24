//! MCP 服务注册表。
//!
//! `command` 是参数数组的 JSON 文本，执行时不经 shell；保存后 AI 会话在下一次对话重建。

use ims_macros::model;

/// MCP 服务配置，仅管理员可查看与编辑，删除需超级管理员。
#[model(
    name = "MCP 服务",
    table = "ai_mcp_server",
    icon = "fa-plug",
    text = "${name}",
    look = ADMIN,
    edit = ADMIN,
    delete = SUPER_ADMIN
)]
#[allow(dead_code)]
pub struct AiMcpServer {
    /// 主键。
    #[field(column = "mcp_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 显示名称。
    #[field(
        column = "mcp_name",
        kind = STRING,
        text = "名称",
        order = 2,
        not_null,
        not_null_msg = "名称不能为空",
        max = 64,
        length_msg = "名称最长 64 个字符"
    )]
    pub name: String,
    /// 工具名前缀，只允许字母、数字、下划线。
    #[field(
        column = "prefix_name",
        kind = STRING,
        text = "工具前缀",
        order = 3,
        not_null,
        not_null_msg = "前缀不能为空"
    )]
    pub prefix: String,
    /// 启动命令（JSON 数组文本）。
    #[field(
        column = "command_line",
        kind = STRING,
        text = "启动命令",
        order = 4,
        not_null,
        not_null_msg = "启动命令不能为空",
        max = 200,
        length_msg = "启动命令最长 200 个字符"
    )]
    pub command: String,
    /// 超时毫秒数。
    #[field(column = "timeout_ms", kind = NUMBER, rust = INT, text = "超时(ms)", order = 5)]
    pub timeoutMs: i32,
    /// 是否随会话启动。
    #[field(column = "enabled", kind = BOOLEAN, rust = BOOL, text = "启用", order = 6)]
    pub enabled: bool,
    /// 备注。
    #[field(column = "remark", kind = STRING, text = "备注", order = 7)]
    pub remark: String,
    /// 更新时间，不对外展示。
    #[field(column = "updated_at", kind = DATE, rust = DATETIME, text = "更新时间", order = 8, look = false)]
    pub updatedAt: chrono::NaiveDateTime,
}
