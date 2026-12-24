//! 服务工单模型。
//!
//! 所属部门与处理人各有一组外键列与查询期关联对象；截止日期为空的历史工单不计逾期。

use ims_macros::model;

use super::{Department, User};

/// 服务工单。
#[model(
    name = "工单",
    table = "ims_ticket",
    icon = "fa-life-ring",
    text = "${title}",
    look = LEAST,
    edit = LEAST,
    delete = ADMIN
)]
#[allow(dead_code)]
pub struct Ticket {
    /// 主键。
    #[field(column = "ticket_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 标题。
    #[field(
        column = "title",
        kind = STRING,
        text = "标题",
        order = 2,
        not_null,
        not_null_msg = "标题不能为空",
        max = 120,
        length_msg = "标题最长 120 个字符"
    )]
    pub title: String,
    /// 类型。
    #[field(column = "ticket_type", kind = ENUM, by_enum = TicketType, text = "类型", order = 3)]
    pub r#type: String,
    /// 优先级。
    #[field(column = "priority", kind = ENUM, by_enum = TicketPriority, text = "优先级", order = 4)]
    pub priority: String,
    /// 状态。
    #[field(column = "ticket_status", kind = ENUM, by_enum = TicketStatus, text = "状态", order = 5)]
    pub status: String,
    /// 所属部门外键。
    #[field(column = "dept_id", kind = ASSOCIATION_ID, by_model = Department, text = "所属部门", order = 6)]
    pub deptId: String,
    /// 所属部门对象。
    #[field(column = "dept_id", kind = ASSOCIATION_MODEL, by_model = Department, text = "所属部门", order = 7)]
    pub dept: Department,
    /// 处理人外键。
    #[field(column = "assignee_id", kind = ASSOCIATION_ID, by_model = User, text = "处理人", order = 8)]
    pub assigneeId: String,
    /// 处理人对象。
    #[field(column = "assignee_id", kind = ASSOCIATION_MODEL, by_model = User, text = "处理人", order = 9)]
    pub assignee: User,
    /// 描述。
    #[field(column = "description", kind = STRING, text = "描述", order = 10)]
    pub description: String,
    /// 可选截止日期。
    #[field(column = "due_date", kind = DATE, rust = DATE, text = "截止日期", order = 11)]
    pub dueDate: chrono::NaiveDate,
    /// 创建人，由服务端写入。
    #[field(column = "create_by", kind = NUMBER, rust = STR, text = "创建人", order = 20, look = false)]
    pub createBy: String,
    /// 创建时间，由服务端写入。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "创建时间", order = 21, look = false)]
    pub createdAt: chrono::NaiveDateTime,
    /// 最后修改时间。
    #[field(column = "updated_at", kind = DATE, rust = DATETIME, text = "更新时间", order = 22, look = false)]
    pub updatedAt: chrono::NaiveDateTime,
}
