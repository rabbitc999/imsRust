//! 业务核心：模型注册表、元数据下发、通用 CRUD、钩子、审计、文件与统计。
//!
//! 本层不认识 HTTP，所有对外路由由 `ims-server` 装配；依赖方向严格向下。

// 生产构建禁止直接 panic 与解包，要求转为中文业务错误或兜底值；测试代码保留断言式写法。
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

/// 关联选项与外键可选范围校验，业务表下拉与保存校验共用同一口径。
pub mod association;
/// 操作审计写入与脱敏，与业务写入共用同一事务句柄，失败不掩盖主错误。
pub mod audit;
/// 通用增删改查与分页查询，统一编排权限、数据范围、字段可见性、钩子与审计。
pub mod crud;
/// 超级管理员运维：运行日志保留策略与清空系统数据的二次确认。
pub mod data_reset;
/// 最小 Office Open XML Word 文档生成，供过程材料信息单与成绩表复用。
pub mod docx;
/// 将本系统生成的 Word 正文 XML 纯代码转换为 PDF，中文使用系统宋体呈现。
pub mod docx_to_pdf;
/// 毕业论文全过程流程服务：状态机流转、节点截止、成绩计算与三端统计。
pub mod dissertation;
/// 业务枚举显示选项表，常量名与中文标签须与模型元数据声明一致。
pub mod enums;
/// 试卷答题服务：教师出题分享、学生作答、客观题判分与最终评分标注。
pub mod exam;
/// 文件存储、头像与业务附件，内容整体入库，公开裸地址仅用于非私有图片。
pub mod files;
/// 模型扩展点与钩子注册表，模型差异与审计共用同一事务句柄。
pub mod hooks;
/// 元数据下发，把编译期模型元数据按当前用户权限翻译成前端 schema。
pub mod meta_service;
/// 全部业务模型声明与静态元数据目录，表名列名与校验规则的唯一真相源。
pub mod models;
/// 支付服务：通道模式、服务端建单、模拟收银台与权益发放，金额统一按分计算。
pub mod payment;
/// 过程材料信息单 PDF 生成，使用宋体与 Adobe-GB1 编码保证中文可读。
pub mod pdf;
/// 用户侧账号与认证服务，与管理端隔离，令牌带侧别与入口编号并重建权限快照。
pub mod portal_auth;
/// 用户侧分类文件服务，学生论文与教师简历按归属与入口隔离。
pub mod portal_files;
/// 教师端学生成绩导出服务，按所带学生范围生成 Excel 与 Word 成绩表。
pub mod score_export;
/// 指导教师调查问卷服务：题目配置、学生打分、教师个人均分与管理端统计。
pub mod survey;
/// 模型注册表，编译期元数据的运行时集合，驱动建表、菜单与通用接口。
pub mod registry;
/// 角色与权限矩阵，读要求管理员等级，写要求角色管理权限点。
pub mod roles;
/// 轻量后台调度，按固定间隔执行日志归档、过期会话清理与出站补投。
pub mod scheduler;
/// 启动初始化：表结构同步、业务约束补齐与内置角色权限幂等写入。
pub mod seed;
/// 工作台统计、工单报表与 CSV 导出，统计口径复用列表接口的数据范围与权限。
pub mod stats;
/// 表格文件导入导出，CSV 与 Excel 统一 UTF-8，含公式注入防护与行数上限。
pub mod tabular;
/// 通用导入导出，复用列表权限与字段可见性，逐行走完整新增流程。
pub mod transfer;
/// 用户级界面配置与系统图像设置，按归属用户隔离，键白名单写入。
pub mod views;

use ims_common::ApiError;
use ims_db::session::Db;
use ims_security::{AuthMetas, AuthService, TokenService};
use std::sync::Arc;

pub use association::AssociationAccess;
pub use audit::AuditService;
pub use crud::{CrudService, PageResult};
pub use data_reset::MaintenanceService;
pub use dissertation::DissertationService;
pub use files::FileService;
pub use hooks::{HookContext, HookRegistry, ModelHook};
pub use meta_service::MetaService;
pub use payment::PaymentService;
pub use portal_auth::PortalAuthService;
pub use registry::ModelRegistry;
pub use roles::RoleService;
pub use scheduler::{ScheduledTask, Scheduler};
pub use seed::DataInitializer;
pub use stats::StatsService;
pub use transfer::TransferService;
pub use views::{SettingService, ViewConfigService};

/// 全部业务服务的统一装配，供 Web 层与 AI 引擎复用。
pub struct AppServices {
    /// 数据库访问句柄，供各服务与事务共用。
    pub db: Db,
    /// 编译期模型元数据注册表，供所有服务查找表名、列名与权限定义。
    pub registry: &'static ModelRegistry,
    /// 管理端认证与权限快照服务，签发并校验管理端令牌。
    pub auth: AuthService,
    /// 通用增删改查服务，统一执行权限、数据范围、钩子与审计。
    pub crud: Arc<CrudService>,
    /// 前端 schema 下发服务，按当前用户权限与字段可见性裁剪模型描述。
    pub meta: Arc<MetaService>,
    /// 关联选项查询与外键可选范围校验服务。
    pub associations: Arc<AssociationAccess>,
    /// 操作审计服务，提供事务内与独立事务两种写入方式。
    pub audit: AuditService,
    /// 模型钩子注册表，按模型 key 分发新增、修改与删除前后扩展逻辑。
    pub hooks: Arc<HookRegistry>,
    /// 文件存储服务，负责上传落库、公开读取与权限下载。
    pub files: Arc<FileService>,
    /// 工作台与报表统计服务，复用通用列表的数据范围与权限。
    pub stats: Arc<StatsService>,
    /// 用户级界面配置服务，按归属用户隔离列显隐与每页条数偏好。
    pub views: Arc<ViewConfigService>,
    /// 系统图像设置服务，按白名单键值对维护整站视觉配置。
    pub settings: Arc<SettingService>,
    /// 角色与权限矩阵服务，读要求管理员等级，写要求角色管理权限点。
    pub roles: Arc<RoleService>,
    /// 通用导入导出服务，逐行导入失败时回滚整批记录。
    pub transfer: Arc<TransferService>,
    /// 超级管理员运维服务，负责日志保留策略与清空业务的二次确认。
    pub maintenance: Arc<MaintenanceService>,
    /// 启动期表结构同步与内置角色权限初始化器。
    pub initializer: DataInitializer,
    /// 是否具备模型调用能力，供元数据下发与工具可见性判断。
    pub ai_available: bool,
    /// 部署签名密钥，供支付凭据本地加密等派生使用，不对外暴露。
    pub secret: String,
    /// 用户侧账号与认证服务（教师端、学生端共用，按入口编号隔离）。
    pub portal_auth: Arc<PortalAuthService>,
    /// 毕业论文全过程管理服务。
    pub dissertation: Arc<DissertationService>,
    /// 支付与模拟收银台服务。
    pub payment: Arc<PaymentService>,
    /// 指导教师调查问卷模板服务。
    pub survey: Arc<survey::SurveyService>,
    /// 试卷答题模板服务（教师出题、分享、判分与最终评分标注）。
    pub exam: Arc<exam::ExamService>,
    /// 用户侧分类文件服务（学生毕业论文、教师简历）。
    pub portal_files: Arc<portal_files::PortalFileService>,
    /// 教师端学生成绩导出服务（Excel、Word）。
    pub score_export: Arc<score_export::ScoreExportService>,
}

/// 统一持有全部核心服务，负责启动期的依赖装配与初始化顺序。
impl AppServices {
    /// 一次性装配全部核心服务并执行建表与种子初始化。
    ///
    /// 注册表以 `'static` 泄漏方式常驻内存，供各服务共享；通常在进程启动时只调用一次。
    #[allow(clippy::too_many_arguments)]
    pub async fn init(
        db: Db,
        secret: &str,
        ai_available: bool,
        seed: bool,
        sync_schema: bool,
        dedup_window_ms: i64,
        log_file: String,
    ) -> Result<Self, ApiError> {
        // ---- 注册表与启动初始化 ----
        let registry: &'static ModelRegistry = Box::leak(Box::new(ModelRegistry::new(
            &models::ALL_METAS,
            ai_available,
        )));
        let initializer = DataInitializer::new(db.clone(), registry, seed, sync_schema);
        initializer.run().await?;

        // ---- 认证、元数据与通用业务服务 ----
        let auth_metas = AuthMetas {
            user: registry.require_internal("user")?,
            role: registry.require_internal("role")?,
            permission: registry.require_internal("permission")?,
            user_role: registry.require_internal("userRole")?,
            role_permission: registry.require_internal("rolePermission")?,
        };
        let auth = AuthService::new(db.clone(), TokenService::new(secret, 24), auth_metas);
        let associations = Arc::new(AssociationAccess::new(db.clone(), registry));
        let meta = Arc::new(MetaService::new(registry, (*associations).clone(), ai_available));
        let audit = AuditService::new(db.clone(), registry.require_internal("auditLog")?);
        let mut hook_registry = HookRegistry::default();
        hooks::builtin::register_builtin(&mut hook_registry);
        let hooks = Arc::new(hook_registry);
        let crud = Arc::new(CrudService::new(
            db.clone(),
            registry,
            meta.clone(),
            audit.clone(),
            hooks.clone(),
            associations.clone(),
            dedup_window_ms,
        ));
        let files = Arc::new(FileService::new(db.clone(), registry, audit.clone(), crud.clone()));
        let stats = Arc::new(StatsService::new(crud.clone(), registry, associations.clone()));
        let views = Arc::new(ViewConfigService::new(db.clone(), registry));
        let settings = Arc::new(SettingService::new(db.clone(), registry, audit.clone()));
        let roles = Arc::new(RoleService::new(db.clone(), registry, audit.clone()));
        let transfer = Arc::new(TransferService::new(crud.clone()));
        let maintenance = Arc::new(MaintenanceService::new(
            db.clone(),
            registry,
            DataInitializer::new(db.clone(), registry, seed, false),
            log_file,
        ));
        // ---- 用户侧与专题服务 ----
        let mock_verify = std::env::var("IMS_MOCK_VERIFY")
            .ok()
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(true);
        let mock_code = std::env::var("IMS_MOCK_CODE").unwrap_or_else(|_| "123456".to_string());
        let portal_auth = Arc::new(PortalAuthService::new(
            db.clone(),
            registry,
            audit.clone(),
            TokenService::new(secret, 24),
            mock_code,
            mock_verify,
        ));
        let dissertation = Arc::new(DissertationService::new(db.clone(), registry, audit.clone()));
        let payment = Arc::new(PaymentService::new_with_secret(
            db.clone(),
            registry,
            audit.clone(),
            secret,
        ));
        let survey = Arc::new(survey::SurveyService::new(db.clone(), registry, audit.clone()));
        let exam = Arc::new(exam::ExamService::new(
            db.clone(),
            registry,
            audit.clone(),
            (*dissertation).clone(),
        ));
        let portal_files = Arc::new(portal_files::PortalFileService::new(
            db.clone(),
            registry,
            files.clone(),
            dissertation.clone(),
        ));
        let score_export = Arc::new(score_export::ScoreExportService::new(
            db.clone(),
            registry,
            dissertation.clone(),
        ));
        // ---- 汇总返回 ----
        Ok(Self {
            db,
            registry,
            auth,
            crud,
            meta,
            associations,
            audit,
            hooks,
            files,
            stats,
            views,
            settings,
            roles,
            transfer,
            maintenance,
            initializer,
            ai_available,
            secret: secret.to_string(),
            portal_auth,
            dissertation,
            payment,
            survey,
            exam,
            portal_files,
            score_export,
        })
    }
}
