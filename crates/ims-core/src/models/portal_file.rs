//! 用户侧分类文件记录。
//!
//! 文件字节统一落在 `sys_file`，本表只保存分类、归属与业务关联；
//! 学生毕业论文与教师简历按入口和分类隔离，所有读写都经专用文件服务完成。

use ims_common::meta::{FieldDef, FieldType, ModelMeta, ModelPermission, RustType, Validator};

/// 用户侧分类文件记录的静态元数据，不暴露为管理端通用增删改查模型。
pub static DIS_PORTAL_FILE_META: ModelMeta = ModelMeta {
    key: "disPortalFile",
    name: "用户侧文件",
    table: "dis_portal_file",
    icon: "fa-folder-open",
    display: "${fileName}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, true, 0, 0),
        field("category", "category", "分类", FieldType::Text, RustType::Str, 2, true, 0, 32),
        field("ownerId", "owner_id", "上传者档案", FieldType::Text, RustType::Str, 3, true, 0, 255),
        field("ownerName", "owner_name", "上传者姓名", FieldType::Text, RustType::Str, 4, false, 0, 100),
        field("paperId", "paper_id", "关联论文", FieldType::Text, RustType::Str, 5, false, 0, 255),
        field("fileId", "file_id", "存储文件", FieldType::Text, RustType::Str, 6, true, 0, 255),
        field("fileName", "file_name", "文件名", FieldType::Text, RustType::Str, 7, true, 0, 255),
        field("contentType", "content_type", "文件类型", FieldType::Text, RustType::Str, 8, false, 0, 120),
        field("fileSize", "file_size", "文件大小", FieldType::Number, RustType::Long, 9, false, 0, 0),
        field("createdAt", "created_at", "上传时间", FieldType::Text, RustType::Str, 10, true, 0, 32),
    ],
};

/// 构造内部表字段定义的辅助函数，统一隐藏于通用入口。
#[allow(clippy::too_many_arguments)]
const fn field(
    name: &'static str,
    column: &'static str,
    text: &'static str,
    ty: FieldType,
    rust: RustType,
    order: i32,
    not_null: bool,
    min: i32,
    max: i32,
) -> FieldDef {
    FieldDef {
        name,
        column,
        text,
        ty,
        order,
        fixed: false,
        visible: false,
        look_perm: ModelPermission::FORBIDDEN,
        edit_perm: ModelPermission::FORBIDDEN,
        rust,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: Validator {
            not_null,
            not_null_msg: None,
            min,
            max,
            length_msg: None,
            pattern: None,
            pattern_msg: None,
        },
    }
}

/// 用户侧分类文件元数据列表，供注册表在启动时建表。
pub static PORTAL_FILE_METAS: &[&ModelMeta] = &[&DIS_PORTAL_FILE_META];
