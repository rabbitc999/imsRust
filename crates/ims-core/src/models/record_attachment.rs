//! 业务附件索引。
//!
//! 文件索引独立于内容二进制，附件权限由所属工单或资产记录决定。

use ims_macros::model;

/// 业务附件记录，所有通用 CRUD 权限均为禁用。
#[model(
    name = "业务附件",
    table = "ims_record_attachment",
    icon = "fa-user-friends",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
#[allow(dead_code)]
pub struct RecordAttachment {
    /// 主键。
    #[field(column = "attachment_id", kind = MODEL_ID, rust = STR)]
    pub id: String,
    /// 文件主键。
    #[field(column = "file_id", kind = STRING)]
    pub fileId: String,
    /// 所属工单主键。
    #[field(column = "ticket_id", kind = STRING)]
    pub ticketId: String,
    /// 所属资产主键。
    #[field(column = "asset_id", kind = STRING)]
    pub assetId: String,
    /// 原始文件名。
    #[field(column = "file_name", kind = STRING)]
    pub name: String,
    /// MIME 类型。
    #[field(column = "content_type", kind = STRING)]
    pub contentType: String,
    /// 文件字节数。
    #[field(column = "byte_size", kind = NUMBER, rust = LONG)]
    pub size: i64,
}
