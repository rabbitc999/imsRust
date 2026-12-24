//! 用户级界面配置。
//!
//! 按归属用户隔离列显隐与每页条数偏好，有独立接口，不暴露为通用 CRUD。

use ims_macros::model;

/// 界面配置记录。
#[model(
    name = "界面配置",
    table = "sys_view_config",
    icon = "fa-sliders-h",
    text = "${modelKey}",
    look = STUDENT,
    edit = STUDENT,
    delete = STUDENT
)]
#[allow(dead_code)]
pub struct ViewConfig {
    /// 主键。
    #[field(column = "view_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 归属用户主键。
    #[field(column = "owner_id", kind = STRING, text = "用户", order = 2)]
    pub ownerId: String,
    /// 模型 key。
    #[field(column = "model_key", kind = STRING, text = "模型", order = 3)]
    pub modelKey: String,
    /// 配置 JSON 文本。
    #[field(column = "config", kind = STRING, text = "配置", order = 4)]
    pub config: String,
    /// 更新时间。
    #[field(column = "updated_at", kind = DATE, rust = DATETIME, text = "更新时间", order = 5)]
    pub updatedAt: chrono::NaiveDateTime,
}
