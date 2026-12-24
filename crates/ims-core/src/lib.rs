//! 业务核心：模型注册表、元数据下发、通用 CRUD、钩子、审计、文件与统计。
//!
//! 本层不认识 HTTP，所有对外路由由 `ims-server` 装配；依赖方向严格向下。

pub mod association;
pub mod audit;
pub mod crud;
pub mod data_reset;
pub mod docx;
pub mod docx_to_pdf;
pub mod dissertation;
pub mod enums;
pub mod exam;
pub mod files;
pub mod hooks;
pub mod meta_service;
pub mod models;
pub mod payment;
pub mod pdf;
pub mod portal_auth;
pub mod portal_files;
pub mod score_export;
pub mod survey;
pub mod registry;
pub mod roles;
pub mod scheduler;
pub mod seed;
pub mod stats;
pub mod tabular;
pub mod transfer;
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
    pub db: Db,
    pub registry: &'static ModelRegistry,
    pub auth: AuthService,
    pub crud: Arc<CrudService>,
    pub meta: Arc<MetaService>,
    pub associations: Arc<AssociationAccess>,
    pub audit: AuditService,
    pub hooks: Arc<HookRegistry>,
    pub files: Arc<FileService>,
    pub stats: Arc<StatsService>,
    pub views: Arc<ViewConfigService>,
    pub settings: Arc<SettingService>,
    pub roles: Arc<RoleService>,
    pub transfer: Arc<TransferService>,
    pub maintenance: Arc<MaintenanceService>,
    pub initializer: DataInitializer,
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
