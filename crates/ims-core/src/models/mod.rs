//! 全部业务模型声明。
//!
//! 这里只放置 `#[model]` 声明，表名、列名、显示名、可见性、权限与校验规则的唯一真相源，
//! 由过程宏在编译期生成 `ModelMeta`；`ALL_METAS` 按模型 key 排序，供注册表统一登记。
//! 字段名沿用 Java 侧驼峰命名，生成的静态元数据名含大小写混排，均在模块内放行告警。

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use ims_common::meta::{Model, ModelMeta};
use once_cell::sync::Lazy;

// ---- 模型模块 ----

pub mod ai_mcp_server;
pub mod ai_model;
pub mod ai_skill;
pub mod asset;
pub mod audit_log;
pub mod business_event;
pub mod department;
pub mod dissertation;
pub mod employee;
pub mod exam;
pub mod payment;
pub mod permission;
pub mod portal;
pub mod portal_file;
pub mod record_attachment;
pub mod role;
pub mod role_permission;
pub mod sys_file;
pub mod survey;
pub mod sys_setting;
pub mod ticket;
pub mod user;
pub mod user_role;
pub mod view_config;

// ---- 模型类型 ----

pub use self::ai_mcp_server::AiMcpServer;
pub use self::ai_model::AiModel;
pub use self::ai_skill::AiSkill;
pub use self::asset::Asset;
pub use self::audit_log::AuditLog;
pub use self::business_event::BusinessEvent;
pub use self::department::Department;
pub use self::employee::Employee;
pub use self::permission::Permission;
pub use self::record_attachment::RecordAttachment;
pub use self::role::Role;
pub use self::role_permission::RolePermission;
pub use self::sys_file::SysFile;
pub use self::sys_setting::SysSetting;
pub use self::ticket::Ticket;
pub use self::user::User;
pub use self::user_role::UserRole;
pub use self::view_config::ViewConfig;

// ---- 元数据目录 ----

/// 全部模型 key，按升序排列，与 Java `ModelRegistry` 的菜单顺序一致。
pub const ALL_KEYS: &[&str] = &[
    "aiMcpServer",
    "aiModel",
    "aiSkill",
    "asset",
    "auditLog",
    "businessEvent",
    "department",
    "employee",
    "permission",
    "recordAttachment",
    "role",
    "rolePermission",
    "sysFile",
    "sysSetting",
    "ticket",
    "user",
    "userRole",
    "viewConfig",
];

/// 按模型 key 查找静态元数据。
///
/// 宏生成的 `__IMS_META_*` 位于匿名常量块内无法直接导出，因此统一通过
/// `Model::meta()` 取得编译期生成的静态描述。
pub fn by_key(key: &str) -> Option<&'static ModelMeta> {
    match key {
        "aiMcpServer" => Some(<AiMcpServer as Model>::meta()),
        "aiModel" => Some(<AiModel as Model>::meta()),
        "aiSkill" => Some(<AiSkill as Model>::meta()),
        "asset" => Some(<Asset as Model>::meta()),
        "auditLog" => Some(<AuditLog as Model>::meta()),
        "businessEvent" => Some(<BusinessEvent as Model>::meta()),
        "department" => Some(<Department as Model>::meta()),
        "employee" => Some(<Employee as Model>::meta()),
        "permission" => Some(<Permission as Model>::meta()),
        "recordAttachment" => Some(<RecordAttachment as Model>::meta()),
        "role" => Some(<Role as Model>::meta()),
        "rolePermission" => Some(<RolePermission as Model>::meta()),
        "sysFile" => Some(<SysFile as Model>::meta()),
        "sysSetting" => Some(<SysSetting as Model>::meta()),
        "ticket" => Some(<Ticket as Model>::meta()),
        "user" => Some(<User as Model>::meta()),
        "userRole" => Some(<UserRole as Model>::meta()),
        "viewConfig" => Some(<ViewConfig as Model>::meta()),
        _ => None,
    }
}

/// 按 key 升序返回全部模型静态元数据，含示例系统与用户侧内部表。
pub fn all_metas() -> Vec<&'static ModelMeta> {
    let mut metas: Vec<&'static ModelMeta> = ALL_KEYS
        .iter()
        .filter_map(|key| match by_key(key) {
            Some(meta) => Some(meta),
            None => {
                tracing::warn!("模型缺少对应元数据，已跳过：{}", key);
                None
            }
        })
        .collect();
    metas.extend_from_slice(portal::PORTAL_METAS);
    metas.extend_from_slice(dissertation::DISSERTATION_METAS);
    metas.extend_from_slice(payment::PAYMENT_METAS);
    metas.extend_from_slice(survey::SURVEY_METAS);
    metas.extend_from_slice(exam::EXAM_METAS);
    metas.extend_from_slice(portal_file::PORTAL_FILE_METAS);
    metas
}

/// 全部模型元数据的只读缓存，按 key 升序，供注册表启动时一次登记。
pub static ALL_METAS: Lazy<Vec<&'static ModelMeta>> = Lazy::new(all_metas);
