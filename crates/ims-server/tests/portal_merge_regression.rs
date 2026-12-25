//! 端口装配模式回归：三端分离、教师学生合并、三端合并身份选择页与令牌侧别隔离。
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
    merged: axum::Router,
    all: axum::Router,
    teacher: axum::Router,
    student: axum::Router,
    _dir: PathBuf,
}

impl Harness {
    /// 若测试库可用则构造端口合并回归测试环境。
    async fn new() -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_portal_merge_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE \"{}\"", db_name))
            .execute(&pool)
            .await
            .ok()?;
        parsed.set_path(&format!("/{}", db_name));
        let db = Db::connect(parsed.as_ref()).await.ok()?;
        // ---- 核心服务初始化 ----
        let services = Arc::new(
            AppServices::init(
                db,
                "portal-merge-regression-secret",
                false,
                true,
                true,
                1500,
                "logs/test.log".to_string(),
            )
            .await
            .ok()?,
        );
        // ---- 临时静态资源准备 ----
        let dir = std::env::temp_dir().join(format!("ims-portal-merge-{}", uuid::Uuid::new_v4().simple()));
        let teacher_dir = dir.join("teacher");
        let student_dir = dir.join("student");
        std::fs::create_dir_all(dir.join("assets")).ok()?;
        std::fs::create_dir_all(teacher_dir.join("assets")).ok()?;
        std::fs::create_dir_all(student_dir.join("assets")).ok()?;
        std::fs::write(dir.join("index.html"), "admin-static-marker").ok()?;
        std::fs::write(dir.join("assets/app.css"), "admin-asset-marker").ok()?;
        std::fs::write(teacher_dir.join("index.html"), "teacher-static-marker").ok()?;
        std::fs::write(teacher_dir.join("assets/app.css"), "teacher-asset-marker").ok()?;
        std::fs::write(student_dir.join("index.html"), "student-static-marker").ok()?;
        std::fs::write(student_dir.join("assets/app.css"), "student-asset-marker").ok()?;

        // ---- 合并模式配置与多端路由装配 ----
        let mut config = AppConfig::default();
        config.server.merge_mode = "all".into();
        let i18n_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../i18n");
        config.i18n.dir = i18n_dir.to_string_lossy().to_string();
        let strings = Arc::new(
            StringCatalog::load(&i18n_dir, "zh_cn", "zh_cn").ok()?,
        );
        let state = Arc::new(AppState {
            services,
            ai: None,
            bot: None,
            portal_ai: None,
            static_dir: dir.clone(),
            teacher_static_dir: teacher_dir,
            student_static_dir: student_dir,
            ai_available: false,
            config: Arc::new(config),
            cache: memory_infra().0,
            bus: memory_infra().1,
            dialect: DialectManager::new(Dialect::Postgres),
            vue_shell_dir: None,
            strings,
        });
        Some(Self {
            merged: routes::build_portal_router(state.clone()),
            all: routes::build_all_merged_router(state.clone()),
            teacher: routes::build_teacher_router(state.clone()),
            student: routes::build_student_router(state),
            _dir: dir,
        })
    }
    /// 向路由发送 GET 请求并返回状态码与页面文本。
    async fn get(&self, router: &axum::Router, path: &str) -> (StatusCode, String) {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(path)
                    .body(axum::body::Body::empty())
                    .expect("请求构造失败"),
            )
            .await
            .expect("请求执行失败");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("响应读取失败");
        (status, String::from_utf8_lossy(&bytes).to_string())
    }
}

impl Drop for Harness {
    /// 测试环境释放时清理临时资源。
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self._dir);
    }
}
/// 验证教师学生合并选择页与管理端端口隔离。
#[tokio::test]
async fn merged_portal_shows_choice_page_and_keeps_admin_isolated() {
    let Some(h) = Harness::new().await else { return };

    // ---- 身份选择页内容断言 ----
    for path in ["/", "/choose"] {
        let (status, html) = h.get(&h.merged, path).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("请选择系统"));
        assert!(html.contains("进入教师系统"));
        assert!(html.contains("进入学生系统"));
        assert!(html.contains("href=\"/teacher/\""));
        assert!(html.contains("href=\"/student/\""));
        assert!(!html.contains("管理端"));
    }

    // ---- 健康检查与用户侧字典 ----
    let (status, body) = h.get(&h.merged, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    let health: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    assert_eq!(health["status"], "ok");

    let (status, body) = h.get(&h.merged, "/api/teacher/strings").await;
    assert_eq!(status, StatusCode::OK);
    let teacher_strings: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    assert_eq!(teacher_strings["portal.enter_teacher"], "进入教师系统");

    let (status, body) = h.get(&h.merged, "/api/student/strings").await;
    assert_eq!(status, StatusCode::OK);
    let student_strings: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    assert_eq!(student_strings["portal.enter_student"], "进入学生系统");

    // ---- 管理端路径隔离 ----
    for admin_path in [
        "/api/auth/login",
        "/api/admin/dissertation/stats",
        "/api/models/sys_user",
        "/api/strings",
    ] {
        let (status, _) = h.get(&h.merged, admin_path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "管理端接口不得出现在用户端端口：{}", admin_path);
    }

    // ---- 静态资源挂载与未登录门禁 ----
    let (status, html) = h.get(&h.merged, "/teacher/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("teacher-static-marker"));

    let (status, css) = h.get(&h.merged, "/teacher/assets/app.css").await;
    assert_eq!(status, StatusCode::OK);
    assert!(css.contains("teacher-asset-marker"));

    let (status, html) = h.get(&h.merged, "/student/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("student-static-marker"));

    let (status, css) = h.get(&h.merged, "/student/assets/app.css").await;
    assert_eq!(status, StatusCode::OK);
    assert!(css.contains("student-asset-marker"));

    for path in ["/api/teacher/auth/me", "/api/student/auth/me"] {
        let (status, _) = h.get(&h.merged, path).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}
/// 验证分离模式三端直接进入各自页面且无身份选择页。
#[tokio::test]
async fn separated_portals_serve_direct_pages_without_choice_screen() {
    let Some(h) = Harness::new().await else { return };

    let (status, teacher_html) = h.get(&h.teacher, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(teacher_html.contains("teacher-static-marker"));
    assert!(!teacher_html.contains("请选择系统"));

    let (status, student_html) = h.get(&h.student, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(student_html.contains("student-static-marker"));
    assert!(!student_html.contains("请选择系统"));

    let (status, _) = h.get(&h.teacher, "/api/student/strings").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h.get(&h.student, "/api/teacher/strings").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
/// 验证三端合并身份选择页与三类账号侧别隔离。
#[tokio::test]
async fn all_merged_shows_role_selection_and_keeps_three_identity_sets_separate() {
    let Some(h) = Harness::new().await else { return };

    // ---- 三端身份选择页断言 ----
    let (status, html) = h.get(&h.all, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("请选择登录身份"));
    assert!(html.contains("选择身份后，输入账号和密码登录"));
    assert!(html.contains("管理员不支持注册"));
    assert!(html.contains("href=\"/admin/\""));
    assert!(html.contains("href=\"/teacher/\""));
    assert!(html.contains("href=\"/student/\""));

    // ---- 三端静态资源与健康检查 ----
    let (status, admin_html) = h.get(&h.all, "/admin/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(admin_html.contains("admin-static-marker"));
    let (status, admin_css) = h.get(&h.all, "/admin/assets/app.css").await;
    assert_eq!(status, StatusCode::OK);
    assert!(admin_css.contains("admin-asset-marker"));

    let (status, teacher_html) = h.get(&h.all, "/teacher/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(teacher_html.contains("teacher-static-marker"));
    let (status, student_html) = h.get(&h.all, "/student/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(student_html.contains("student-static-marker"));

    let (status, health) = h.get(&h.all, "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert!(health.contains("\"status\":\"ok\""));

    // ---- 字典下发与未登录门禁 ----
    for path in ["/api/teacher/strings", "/api/student/strings", "/api/strings"] {
        let (status, _) = h.get(&h.all, path).await;
        assert_eq!(status, StatusCode::OK, "合并入口应提供本端字典：{}", path);
    }
    for path in ["/api/auth/me", "/api/teacher/auth/me", "/api/student/auth/me"] {
        let (status, _) = h.get(&h.all, path).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "未登录访问身份信息应拒绝：{}", path);
    }

    // ---- 注册入口侧别隔离 ----
    // 学生注册接口仅挂在学生侧，管理员与教师侧均无注册路由。
    let response = h
        .all
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/student/auth/register")
                .header("content-type", "application/json")
                .body(axum::body::Body::from("{}"))
                .expect("请求构造失败"),
        )
        .await
        .expect("请求执行失败");
    assert_ne!(response.status(), StatusCode::NOT_FOUND, "学生侧应开放注册入口");

    for path in ["/api/auth/register", "/api/teacher/auth/register"] {
        let response = h
            .all
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from("{}"))
                    .expect("请求构造失败"),
            )
            .await
            .expect("请求执行失败");
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "管理员与教师侧不得开放注册：{}", path);
    }
}
