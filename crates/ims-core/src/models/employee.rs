//! 员工业务模型。
//!
//! `deptId` 支持本部门数据范围过滤，`createBy` 支持仅本人数据范围过滤，均不对外展示。

use ims_macros::model;

use super::Department;

/// 员工档案。
#[model(
    name = "员工",
    table = "ims_employee",
    icon = "fa-id-card",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
#[allow(dead_code)]
pub struct Employee {
    /// 主键。
    #[field(column = "employee_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 工号。
    #[field(
        column = "employee_no",
        kind = STRING,
        text = "工号",
        order = 2,
        not_null,
        not_null_msg = "工号不能为空",
        min = 2,
        max = 32,
        length_msg = "工号长度需在 2–32 之间"
    )]
    pub empNo: String,
    /// 姓名。
    #[field(
        column = "employee_name",
        kind = STRING,
        text = "姓名",
        order = 3,
        not_null,
        not_null_msg = "姓名不能为空",
        max = 32,
        length_msg = "姓名最长 32 个字符"
    )]
    pub name: String,
    /// 部门外键。
    #[field(column = "dept_id", kind = ASSOCIATION_ID, by_model = Department, text = "部门", order = 4)]
    pub deptId: String,
    /// 部门对象，查询时由关联补齐。
    #[field(column = "dept_id", kind = ASSOCIATION_MODEL, by_model = Department, text = "部门", order = 5)]
    pub dept: Department,
    /// 岗位。
    #[field(column = "position", kind = STRING, text = "岗位", order = 6)]
    pub position: String,
    /// 手机号。
    #[field(column = "phone", kind = STRING, text = "手机号", order = 7)]
    pub phone: String,
    /// 邮箱。
    #[field(column = "email", kind = STRING, text = "邮箱", order = 8)]
    pub email: String,
    /// 入职日期。
    #[field(column = "hire_date", kind = DATE, rust = DATE, text = "入职日期", order = 9)]
    pub hireDate: chrono::NaiveDate,
    /// 在职状态。
    #[field(column = "employee_status", kind = ENUM, by_enum = RecordStatus, text = "状态", order = 10)]
    pub status: String,
    /// 创建人，由服务端写入。
    #[field(column = "create_by", kind = NUMBER, rust = STR, text = "创建人", order = 20, look = false)]
    pub createBy: String,
    /// 创建时间，由服务端写入。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "创建时间", order = 21, look = false)]
    pub createdAt: chrono::NaiveDateTime,
}
