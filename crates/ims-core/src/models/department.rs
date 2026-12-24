//! 部门业务模型。
//!
//! 人数与资产数是不落库的聚合字段，查询期借子表指向本表的外键统计。

use ims_macros::model;

/// 部门档案。
#[model(
    name = "部门",
    table = "ims_department",
    icon = "fa-sitemap",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
#[allow(dead_code)]
pub struct Department {
    /// 主键。
    #[field(column = "dept_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 部门编码。
    #[field(
        column = "dept_code",
        kind = STRING,
        text = "编码",
        order = 2,
        not_null,
        not_null_msg = "部门编码不能为空",
        min = 2,
        max = 32,
        length_msg = "部门编码长度需在 2–32 之间"
    )]
    pub code: String,
    /// 部门名称。
    #[field(
        column = "dept_name",
        kind = STRING,
        text = "名称",
        order = 3,
        not_null,
        not_null_msg = "部门名称不能为空",
        max = 64,
        length_msg = "部门名称最长 64 个字符"
    )]
    pub name: String,
    /// 负责人。
    #[field(column = "leader", kind = STRING, text = "负责人", order = 4)]
    pub leader: String,
    /// 联系电话。
    #[field(column = "phone", kind = STRING, text = "联系电话", order = 5)]
    pub phone: String,
    /// 显示排序。
    #[field(column = "sort_no", kind = NUMBER, rust = INT, text = "排序", order = 6)]
    pub sortNo: i32,
    /// 部门人数，聚合自员工表。
    #[field(
        column = "employee_id",
        kind = AGGREGATION,
        by_model = Employee,
        function = COUNT,
        use_related_fk,
        text = "人数",
        order = 7
    )]
    pub employeeCount: i64,
    /// 部门资产数，聚合自资产表。
    #[field(
        column = "asset_id",
        kind = AGGREGATION,
        by_model = Asset,
        function = COUNT,
        use_related_fk,
        text = "资产数",
        order = 8
    )]
    pub assetCount: i64,
    /// 备注。
    #[field(column = "remark", kind = STRING, text = "备注", order = 9)]
    pub remark: String,
}
