//! 全部业务模型声明。
//!
//! 这里只放置 `#[model]` 声明，表名、列名、显示名、可见性、权限与校验规则的唯一真相源，
//! 由过程宏在编译期生成 `ModelMeta`；`ALL_METAS` 按模型 key 排序，供注册表统一登记。
//! 字段名沿用 Java 侧驼峰命名，生成的静态元数据名含大小写混排，均在模块内放行告警。

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use ims_common::meta::{Model, ModelMeta};
use once_cell::sync::Lazy;

// ---- 模型模块 ----

/// 外部进程工具注册表，执行时不经 shell，变更后在下一次对话重建时生效。
pub mod ai_mcp_server;
/// 供应商模型与权限配置，密文与 ACL 只由 AI 配置服务读写，不暴露为通用 CRUD。
pub mod ai_model;
/// 技能注册表，只加载说明文本指令，不执行脚本也不额外授予工具权限。
pub mod ai_skill;
/// 资产业务模型，所属部门与保管人各有一组外键与查询期关联对象。
pub mod asset;
/// 操作审计日志，由通用 CRUD 自动写入，禁止人工新增与编辑。
pub mod audit_log;
/// 内部事务发件箱，消息确认后删除对应记录，不暴露为通用 CRUD。
pub mod business_event;
/// 部门业务模型，人数与资产数为查询期借子表外键统计的聚合字段。
pub mod department;
/// 毕业论文全过程管理模型，表名统一使用 `dis_` 前缀，与管理端模型隔离。
pub mod dissertation;
/// 员工业务模型，支持本部门与仅本人两种数据范围过滤。
pub mod employee;
/// 试卷答题模板模型，统一使用 `dis_exam_` 前缀，关闭通用增删改查入口。
pub mod exam;
/// 支付业务模型，收费项目、订单、流水与退款只由支付服务及专用接口读写。
pub mod payment;
/// 权限点定义，仅约束功能入口，行级过滤由角色等级与数据范围决定。
pub mod permission;
/// 用户侧入口与账号模型，教师端与学生端共用入口表及账号表，按入口编号区分。
pub mod portal;
/// 用户侧分类文件记录，保存分类、归属与业务关联，文件字节统一落在 `sys_file`。
pub mod portal_file;
/// 业务附件索引，文件索引独立于内容二进制，权限由所属工单或资产记录决定。
pub mod record_attachment;
/// 角色模型，`level` 对应权限等级并与模型查看、编辑、删除权限比较。
pub mod role;
/// 角色与权限点关联表，不暴露为通用 CRUD，由角色保存逻辑统一维护。
pub mod role_permission;
/// 上传文件记录，元数据与内容二进制一体落库，列表与元数据接口不查询字节列。
pub mod sys_file;
/// 指导教师调查问卷模板模型，统一使用 `dis_survey_` 前缀，关闭通用增删改查入口。
pub mod survey;
/// 系统图像设置，白名单键值对保存站点名、标志与登录页背景等视觉配置。
pub mod sys_setting;
/// 服务工单模型，所属部门与处理人各有一组外键与查询期关联对象。
pub mod ticket;
/// 系统用户模型，不将明文密码与角色主键集合标注为模型字段。
pub mod user;
/// 用户与角色关联表，不暴露为通用 CRUD，由用户保存逻辑整体替换。
pub mod user_role;
/// 用户级界面配置，按归属用户隔离列显隐与每页条数偏好，有独立接口。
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
