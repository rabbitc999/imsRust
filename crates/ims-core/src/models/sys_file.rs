//! 上传文件记录。
//!
//! 元数据与内容二进制一体落库，`file_data` 为字节列，列表与元数据接口不查询该列；
//! 所有读写都经文件接口完成，不暴露为通用 CRUD。

use ims_macros::model;

/// 文件元数据与内容。
#[model(
    name = "文件",
    table = "sys_file",
    icon = "fa-file-image-o",
    text = "${name}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct SysFile {
    /// 主键，由引擎在插入时自动生成。
    #[field(column = "file_id", kind = MODEL_ID, rust = STR, text = "ID", order = 1)]
    pub id: String,
    /// 原始文件名，下载时作为附件名返回。
    #[field(
        column = "file_name",
        kind = STRING,
        text = "文件名",
        order = 2,
        not_null,
        not_null_msg = "文件名不能为空",
        max = 200,
        length_msg = "文件名最长 200 个字符"
    )]
    pub name: String,
    /// MIME 类型。
    #[field(column = "content_type", kind = STRING, text = "类型", order = 3)]
    pub contentType: String,
    /// 文件字节数。
    #[field(column = "file_size", kind = NUMBER, rust = LONG, text = "大小", order = 4)]
    pub size: i64,
    /// 文件内容本体，只存不查且禁止编辑。
    #[field(column = "file_data", kind = IMAGE, rust = BYTES, text = "内容", order = 5, look = false, edit_perm = FORBIDDEN)]
    pub data: Vec<u8>,
    /// 上传者用户主键。
    #[field(column = "create_by", kind = STRING, text = "上传者", order = 6, look = false)]
    pub createBy: String,
    /// 上传时间。
    #[field(column = "created_at", kind = DATE, rust = DATETIME, text = "上传时间", order = 7, look = false)]
    pub createdAt: chrono::NaiveDateTime,
    /// 对话附件只允许上传者读取。
    #[field(column = "chat_private", kind = BOOLEAN, rust = BOOL, text = "对话私有", order = 8, look = false)]
    pub chatPrivate: bool,
}
