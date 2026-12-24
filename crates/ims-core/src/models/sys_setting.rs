//! 系统图像设置。
//!
//! 键值对保存站点名、标志、登录页背景等整站视觉配置；
//! 值的图像引用可以是相对链接、绝对链接或内联 URI，读写经设置接口完成。

use ims_macros::model;

/// 系统设置项。
#[model(
    name = "系统设置",
    table = "sys_setting",
    icon = "fa-picture-o",
    text = "${settingKey}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct SysSetting {
    /// 主键，由引擎在插入时自动生成。
    #[field(column = "setting_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 设置键，全站唯一。
    #[field(
        column = "setting_key",
        kind = STRING,
        text = "键",
        order = 2,
        not_null,
        not_null_msg = "设置键不能为空",
        max = 64,
        length_msg = "设置键最长 64 个字符"
    )]
    pub settingKey: String,
    /// 设置值：图像链接或纯文本。
    #[field(column = "setting_value", kind = IMAGE, rust = STR, text = "值", order = 3)]
    pub settingValue: String,
    /// 最后更新时间。
    #[field(column = "updated_at", kind = DATE, rust = DATETIME, text = "更新时间", order = 4, look = false)]
    pub updatedAt: chrono::NaiveDateTime,
}
