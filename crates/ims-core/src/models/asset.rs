//! 资产业务模型。
//!
//! 所属部门与保管人各有一组外键列与查询期关联对象；`create_by` 用于本人数据范围过滤。

use ims_macros::model;

use super::{Department, Employee};

/// 资产台账记录。
#[model(
    name = "资产",
    table = "ims_asset",
    icon = "fa-box",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
#[allow(dead_code)]
pub struct Asset {
    /// 主键。
    #[field(column = "asset_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 资产编号。
    #[field(
        column = "asset_code",
        kind = STRING,
        text = "资产编号",
        order = 2,
        not_null,
        not_null_msg = "资产编号不能为空",
        max = 32,
        length_msg = "资产编号最长 32 个字符"
    )]
    pub code: String,
    /// 资产名称。
    #[field(
        column = "asset_name",
        kind = STRING,
        text = "名称",
        order = 3,
        not_null,
        not_null_msg = "资产名称不能为空"
    )]
    pub name: String,
    /// 分类。
    #[field(column = "category", kind = ENUM, by_enum = AssetCategory, text = "分类", order = 4)]
    pub category: String,
    /// 所属部门外键。
    #[field(column = "dept_id", kind = ASSOCIATION_ID, by_model = Department, text = "所属部门", order = 5)]
    pub deptId: String,
    /// 所属部门对象。
    #[field(column = "dept_id", kind = ASSOCIATION_MODEL, by_model = Department, text = "所属部门", order = 6)]
    pub dept: Department,
    /// 保管人工号外键。
    #[field(column = "keeper_id", kind = ASSOCIATION_ID, by_model = Employee, text = "保管人", order = 7)]
    pub keeperId: String,
    /// 保管人对象。
    #[field(column = "keeper_id", kind = ASSOCIATION_MODEL, by_model = Employee, text = "保管人", order = 8)]
    pub keeper: Employee,
    /// 购置金额。
    #[field(column = "price", kind = NUMBER, rust = DECIMAL, text = "金额", order = 9)]
    pub price: rust_decimal::Decimal,
    /// 购置日期。
    #[field(column = "purchase_date", kind = DATE, rust = DATE, text = "购置日期", order = 10)]
    pub purchaseDate: chrono::NaiveDate,
    /// 资产状态。
    #[field(column = "asset_status", kind = ENUM, by_enum = AssetStatus, text = "状态", order = 11)]
    pub status: String,
    /// 创建人，由服务端写入。
    #[field(column = "create_by", kind = NUMBER, rust = STR, text = "创建人", order = 20, look = false)]
    pub createBy: String,
    /// 创建时间，由服务端写入。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "创建时间", order = 21, look = false)]
    pub createdAt: chrono::NaiveDateTime,
}
