//! 多语言字符串目录回归：三端字典下发、语言切换、品牌回退与多语言开关。
//!
//! 未设置 `IMS_TEST_ADMIN_URL` 或 `DATABASE_URL` 时跳过。

use axum::http::{Method, Request, StatusCode};
use ims_config::AppConfig;
use ims_core::AppServices;
use ims_db::dialect_manager::{Dialect, DialectManager};
use ims_db::session::Db;
use ims_i18n::StringCatalog;
use ims_server::routes;
use ims_server::state::{memory_infra, AppState};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

struct Harness {
    admin: axum::Router,
    teacher: axum::Router,
    student: axum::Router,
}

impl Harness {
    /// 若测试库可用则构造可切换多语言开关的测试环境。
    async fn new(i18n_enabled: bool) -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_i18n_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE \"{}\"", db_name))
            .execute(&pool)
            .await
            .ok()?;
        parsed.set_path(&format!("/{}", db_name));
        let db = Db::connect(parsed.as_ref()).await.ok()?;
        // ---- 核心服务与语言目录加载 ----
        let services = Arc::new(
            AppServices::init(db, "i18n-regression-secret", false, true, true, 1500,
                "logs/test.log".to_string())
                .await
                .ok()?,
        );
        let mut config = AppConfig::default();
        config.i18n.enabled = i18n_enabled;
        let i18n_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../i18n");
        config.i18n.dir = i18n_dir.to_string_lossy().to_string();
        let strings = Arc::new(
            StringCatalog::load(
                &i18n_dir,
                &config.i18n.default_locale,
                &config.i18n.fallback,
            )
            .ok()?,
        );
        // ---- 应用状态与三端路由装配 ----
        let state = Arc::new(AppState {
            services,
            ai: None,
            bot: None,
            portal_ai: None,
            static_dir: PathBuf::from("."),
            teacher_static_dir: PathBuf::from("."),
            student_static_dir: PathBuf::from("."),
            ai_available: false,
            config: Arc::new(config),
            cache: memory_infra().0,
            bus: memory_infra().1,
            dialect: DialectManager::new(Dialect::Postgres),
            vue_shell_dir: None,
            strings,
        });
        Some(Self {
            admin: routes::build_admin_router(state.clone()),
            teacher: routes::build_teacher_router(state.clone()),
            student: routes::build_student_router(state),
        })
    }
    /// 向路由发送 GET 请求并解析状态码与 JSON 响应。
    async fn get(&self, router: &axum::Router, path: &str) -> (StatusCode, Value) {
        let response = router
            .clone()
            .oneshot(Request::builder().method(Method::GET).uri(path).body(axum::body::Body::empty()).expect("请求构造失败"))
            .await
            .expect("请求执行失败");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("响应读取失败");
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }
}
/// 验证三端公开字符串与语言列表接口。
#[tokio::test]
async fn strings_and_locales_are_public_on_all_three_ports() {
    let Some(h) = Harness::new(true).await else { return };
    for (router, prefix) in [
        (&h.admin, "/api"),
        (&h.teacher, "/api/teacher"),
        (&h.student, "/api/student"),
    ] {
        let (status, body) = h.get(router, &format!("{}/strings", prefix)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["project.name"], "信息管理系统");
        assert_eq!(body["nav.dashboard"], "工作台");
        assert!(body["common.save"].is_string());

        let (status, locales) = h.get(router, &format!("{}/i18n/locales", prefix)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(locales["enabled"], true);
        assert_eq!(locales["browserPersist"], true);
        assert_eq!(locales["defaultLocale"], "zh_cn");
        let names = locales["locales"].as_array().expect("语言列表应为数组");
        assert!(names.iter().any(|v| v == "en_us"));
        assert!(names.iter().any(|v| v == "zh_cn"));
    }

    let (status, english) = h.get(&h.admin, "/api/strings?locale=en_us").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(english["project.name"], "Information Management System");
    assert_eq!(english["nav.dashboard"], "Dashboard");

    let (status, brand) = h.get(&h.admin, "/api/brand").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(brand["siteName"], "信息管理系统");
}
/// 验证关闭多语言后忽略请求中指定的语言。
#[tokio::test]
async fn disabled_i18n_ignores_requested_locale() {
    let Some(h) = Harness::new(false).await else { return };
    let (status, body) = h.get(&h.admin, "/api/strings?locale=en_us").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["project.name"], "信息管理系统");
    let (_, locales) = h.get(&h.admin, "/api/i18n/locales").await;
    assert_eq!(locales["enabled"], false);
    assert_eq!(locales["browserPersist"], false);
}
