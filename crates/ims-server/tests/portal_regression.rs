//! 三端口与示例系统回归：端口隔离、首次设密、批量学籍状态、模拟支付与注入防护。
//!
//! 每个用例在独立临时库中运行；未设置 `IMS_TEST_ADMIN_URL` 或 `DATABASE_URL` 时跳过。

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use ims_config::AppConfig;
use ims_core::AppServices;
use ims_db::dialect_manager::{Dialect, DialectManager};
use ims_db::session::Db;
use ims_server::routes;
use ims_server::state::{memory_infra, AppState};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

const STUDENT_PORTAL: &str = "00000000-0000-4000-8000-000000000001";
const TEACHER_PORTAL: &str = "00000000-0000-4000-8000-000000000002";

struct Harness {
    admin: axum::Router,
    teacher: axum::Router,
    student: axum::Router,
    pool: sqlx::PgPool,
}

impl Harness {
    /// 若测试库可用则构造用户侧回归测试环境。
    async fn new() -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_portal_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE \"{}\"", db_name))
            .execute(&pool)
            .await
            .ok()?;
        parsed.set_path(&format!("/{}", db_name));
        let db_url = parsed.to_string();
        // ---- 核心服务初始化 ----
        let db = Db::connect(&db_url).await.ok()?;
        let services = Arc::new(
            AppServices::init(
                db.clone(),
                "portal-regression-secret",
                false,
                true,
                true,
                1500,
                "logs/test.log".to_string(),
            )
            .await
            .ok()?,
        );
        // ---- 用户侧基础数据写入 ----
        let p = db.pg_pool()?;
        sqlx::query("INSERT INTO sys_portal (setting_id, code, name, description, enabled, sort_no) VALUES ($1,$2,$3,$4,$5,$6)")
            .bind("p1").bind("student").bind("学生端").bind("学生入口").bind(true).bind(1)
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO sys_portal (setting_id, code, name, description, enabled, sort_no) VALUES ($1,$2,$3,$4,$5,$6)")
            .bind("p2").bind("teacher").bind("教师端").bind("教师入口").bind(true).bind(2)
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_department (id, name, remark) VALUES ('1','信息技术学院','')")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_class (id, name, profession_id, department_id, class_type, duration_years, cohort, grade) VALUES ('1','22计科本1班','1','1','统招',4,2026,22),('2','23计科本1班','1','1','统招',4,2027,23),('3','25计科（专升本）1班','1','1','专升本',2,2027,25)")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_teacher (id, teacher_no, name, gender, status) VALUES ('1','T20260001','测试教师','男','ACTIVE')")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_student (id, class_id, name, gender, student_no, cohort, status, teacher_id, grade) VALUES ('1','1','在读学生','男','2242151202',2026,'STUDYING','1',22),('2','2','休学学生','女','2342151203',2027,'SUSPENDED','1',23),('3','3','退学学生','男','2342151204',2027,'WITHDRAWN','1',25),('4','2','在读学生2','女','2342151205',2027,'STUDYING','1',23)")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_paper (id, student_id, teacher_id, cohort, department_id, title, current_stage) VALUES ('1','1','1',2026,'1','测试论文','TOPIC_CONFIRM')")
            .execute(p).await.ok()?;
        for (id, portal, account, name, student_id, cohort, status, email) in [
            ("a1", STUDENT_PORTAL, "2242151202", "在读学生", "1", 2026, "STUDYING", "chen@example.com"),
            ("a2", STUDENT_PORTAL, "2342151203", "休学学生", "2", 2027, "SUSPENDED", "suspend@example.com"),
            ("a3", STUDENT_PORTAL, "2342151204", "退学学生", "3", 2027, "WITHDRAWN", "withdraw@example.com"),
            ("a4", STUDENT_PORTAL, "2342151205", "在读学生2", "4", 2027, "STUDYING", "other@example.com"),
            ("a5", TEACHER_PORTAL, "T20260001", "测试教师", "1", 2026, "ACTIVE", "teacher@example.com"),
        ] {
            sqlx::query("INSERT INTO sys_portal_user (id, portal_id, account, password_hash, name, gender, cohort, status, email, email_verified, profile_id, department_id, token_version, created_at) VALUES ($1,$2,$3,NULL,$4,'男',$5,$6,$7,false,$8,'1',0,'2026-01-01 00:00:00')")
                .bind(id).bind(portal).bind(account).bind(name).bind(cohort).bind(status).bind(email).bind(student_id)
                .execute(p).await.ok()?;
        }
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
            config: Arc::new(AppConfig::default()),
            cache: memory_infra().0,
            bus: memory_infra().1,
            dialect: DialectManager::new(Dialect::Postgres),
            vue_shell_dir: None,
            strings: Arc::new(ims_i18n::StringCatalog::embedded()),
        });
        Some(Self {
            admin: routes::build_admin_router(state.clone()),
            teacher: routes::build_teacher_router(state.clone()),
            student: routes::build_student_router(state),
            pool: p.clone(),
        })
    }
    /// 向指定端口发送请求并返回状态码与响应体。
    async fn req(
        &self,
        router: axum::Router,
        method: Method,
        path: impl AsRef<str>,
        body: Option<Value>,
        token: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(path.as_ref());
        if body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {}", token));
        }
        let request = builder
            .body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
            .unwrap();
        let response = router.oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }
}
/// 验证三端隔离与令牌不可跨侧使用。
#[tokio::test]
async fn three_ports_are_isolated_and_tokens_cannot_cross_sides() {
    let Some(h) = Harness::new().await else { return };
    let (status, _) = h.req(h.admin.clone(), Method::POST, "/api/auth/login", Some(json!({"username":"admin","password":"123456"})), None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, admin) = h.req(h.admin.clone(), Method::POST, "/api/auth/login", Some(json!({"username":"admin","password":"123456"})), None).await;
    let token = admin["token"].as_str().unwrap();

    // 管理端路径在用户侧端口一律 404，用户侧令牌与管理端令牌不能跨端口。
    let (status, _) = h.req(h.teacher.clone(), Method::GET, "/api/admin/dissertation/stats", None, Some(token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h.req(h.student.clone(), Method::GET, "/api/admin/portals", None, Some(token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = h.req(h.teacher.clone(), Method::GET, "/api/teacher/ai/status", None, Some(token)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = h.req(h.student.clone(), Method::GET, "/api/student/ai/status", None, Some(token)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
/// 验证首次登录设密与管理员清空密码流程。
#[tokio::test]
async fn first_password_setup_and_admin_clear_password() {
    let Some(h) = Harness::new().await else { return };
    let (status, login) = h.req(h.student.clone(), Method::POST, "/api/student/auth/login", Some(json!({"account":"2242151202","password":"x"})), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(login["needPasswordSetup"], true);
    let setup = login["setupToken"].as_str().unwrap().to_string();

    let (status, code) = h.req(h.student.clone(), Method::POST, "/api/student/auth/email/code", Some(json!({"purpose":"首次设置密码","email":"chen@example.com"})), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(code["mockCode"], "123456");

    let (status, setup_res) = h.req(h.student.clone(), Method::POST, "/api/student/auth/first-password", Some(json!({
        "setupToken": setup, "email": "chen@example.com", "code": "123456", "newPassword": "Abcd1234"
    })), None).await;
    assert_eq!(status, StatusCode::OK, "首次设密失败：{setup_res}");
    let token = setup_res["token"].as_str().unwrap().to_string();
    let (status, me) = h.req(h.student.clone(), Method::GET, "/api/student/auth/me", None, Some(&token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["account"], "2242151202");

    // 管理员清空密码后回到首次设密流程，响应不出现密码字段。
    let (_, admin) = h.req(h.admin.clone(), Method::POST, "/api/auth/login", Some(json!({"username":"admin","password":"123456"})), None).await;
    let admin_tok = admin["token"].as_str().unwrap();
    let (status, users) = h.req(h.admin.clone(), Method::GET, "/api/admin/portal-users?keyword=2242151202", None, Some(admin_tok)).await;
    assert_eq!(status, StatusCode::OK);
    let uid = users["rows"][0]["id"].as_str().unwrap().to_string();
    assert!(!users.to_string().contains("passwordHash"));
    let (status, _) = h.req(h.admin.clone(), Method::POST, format!("/api/admin/portal-users/{}/clear-password", uid), Some(json!({})), Some(admin_tok)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, login) = h.req(h.student.clone(), Method::POST, "/api/student/auth/login", Some(json!({"account":"2242151202","password":"Abcd1234"})), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(login["needPasswordSetup"], true);
}
/// 验证批量调整学生状态时跳过特殊状态并同步登录状态。
#[tokio::test]
async fn admin_batch_status_skips_special_states_and_syncs_login() {
    let Some(h) = Harness::new().await else { return };
    let (_, admin) = h.req(h.admin.clone(), Method::POST, "/api/auth/login", Some(json!({"username":"admin","password":"123456"})), None).await;
    let admin_tok = admin["token"].as_str().unwrap();

    // 未指定范围时拒绝，避免误操作全表。
    let (status, _) = h.req(h.admin.clone(), Method::POST, "/api/admin/dissertation/students/status", Some(json!({"status":"GRADUATED"})), Some(admin_tok)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, res) = h.req(h.admin.clone(), Method::POST, "/api/admin/dissertation/students/status", Some(json!({"cohort":2027,"status":"GRADUATED"})), Some(admin_tok)).await;
    assert_eq!(status, StatusCode::OK, "批量设置失败：{res}");
    assert_eq!(res["updated"], 1);
    assert_eq!(res["skipped"], 2);

    // 休学与退学状态仍受保护，不能登录；已同步为已毕业的学生可登录只读，但不能提交过程材料。
    for account in ["2342151203", "2342151204"] {
        let (status, _) = h.req(h.student.clone(), Method::POST, "/api/student/auth/login", Some(json!({"account":account,"password":"x"})), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, login) = h.req(h.student.clone(), Method::POST, "/api/student/auth/login", Some(json!({"account":"2342151205","password":"x"})), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(login["needPasswordSetup"], true);
    let setup = login["setupToken"].as_str().unwrap().to_string();
    let (_, _) = h.req(h.student.clone(), Method::POST, "/api/student/auth/email/code", Some(json!({"purpose":"首次设置密码","email":"other@example.com"})), None).await;
    let (status, res) = h.req(h.student.clone(), Method::POST, "/api/student/auth/first-password", Some(json!({
        "setupToken": setup, "email": "other@example.com", "code": "123456", "newPassword": "Abcd1234"
    })), None).await;
    assert_eq!(status, StatusCode::OK);
    let token = res["token"].as_str().unwrap();
    let (status, _) = h.req(h.student.clone(), Method::POST, "/api/student/progress", Some(json!({"stageCode":"TOPIC_CONFIRM"})), Some(token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
/// 验证模拟支付结算与常见注入拦截。
#[tokio::test]
async fn mock_payment_and_injection_guards() {
    let Some(h) = Harness::new().await else { return };
    let (_, login) = h.req(h.student.clone(), Method::POST, "/api/student/auth/login", Some(json!({"account":"2242151202","password":"x"})), None).await;
    let setup = login["setupToken"].as_str().unwrap().to_string();
    let (_, _) = h.req(h.student.clone(), Method::POST, "/api/student/auth/email/code", Some(json!({"purpose":"首次设置密码","email":"chen@example.com"})), None).await;
    let (_, res) = h.req(h.student.clone(), Method::POST, "/api/student/auth/first-password", Some(json!({
        "setupToken": setup, "email": "chen@example.com", "code": "123456", "newPassword": "Abcd1234"
    })), None).await;
    let token = res["token"].as_str().unwrap();

    // 常见注入在账号与关键字筛选中都被参数绑定拦截，不返回业务数据。
    let (status, _) = h.req(h.student.clone(), Method::POST, "/api/student/auth/login", Some(json!({"account":"2242151202' OR 1=1 --","password":"x"})), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (_, admin) = h.req(h.admin.clone(), Method::POST, "/api/auth/login", Some(json!({"username":"admin","password":"123456"})), None).await;
    let admin_tok = admin["token"].as_str().unwrap();
    let (status, users) = h.req(h.admin.clone(), Method::GET, "/api/admin/portal-users?keyword=' OR 1=1 --", None, Some(admin_tok)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(users["total"], 0);

    // 模拟支付：下单 → 扫码页面 → 服务端结算 → 查询状态。
    let (status, products) = h.req(h.student.clone(), Method::GET, "/api/student/pay/products", None, Some(token)).await;
    assert_eq!(status, StatusCode::OK);
    let code = products["items"][0]["code"].as_str().unwrap();
    let (status, order) = h.req(h.student.clone(), Method::POST, "/api/student/pay/orders", Some(json!({"productCode":code,"bizRefId":"paper-1"})), Some(token)).await;
    assert_eq!(status, StatusCode::OK, "下单失败：{order}");
    let pay_token = order["mockToken"].as_str().unwrap().to_string();
    let order_id = order["order"]["id"].as_str().unwrap().to_string();
    let (status, _) = h.req(h.student.clone(), Method::POST, format!("/api/pay/mock/{}/complete", pay_token), Some(json!({})), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, state) = h.req(h.student.clone(), Method::GET, format!("/api/student/pay/orders/{}/status", order_id), None, Some(token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["status"], "PAID");
}

/// 验证空密码直进设密、不填邮箱设密，以及过程材料下载与归属拦截。
#[tokio::test]
async fn simplified_first_password_and_progress_material_download() {
    let Some(h) = Harness::new().await else { return };
    // ---- 空密码登录直接进入首次设密，不要求邮箱 ----
    let (status, login) = h.req(h.student.clone(), Method::POST, "/api/student/auth/login", Some(json!({"account":"2242151202","password":""})), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(login["needPasswordSetup"], true);
    let setup = login["setupToken"].as_str().unwrap().to_string();
    let (status, res) = h.req(h.student.clone(), Method::POST, "/api/student/auth/first-password", Some(json!({
        "setupToken": setup, "newPassword": "Abcd1234"
    })), None).await;
    assert_eq!(status, StatusCode::OK, "简化首次设密失败：{res}");
    let token = res["token"].as_str().unwrap().to_string();
    // ---- 教师账号同样不填邮箱设密 ----
    let (status, tlogin) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/auth/login", Some(json!({"account":"T20260001","password":""})), None).await;
    assert_eq!(status, StatusCode::OK);
    let tsetup = tlogin["setupToken"].as_str().unwrap().to_string();
    let (status, tres) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/auth/first-password", Some(json!({
        "setupToken": tsetup, "newPassword": "Abcd1234"
    })), None).await;
    assert_eq!(status, StatusCode::OK, "教师简化首次设密失败：{tres}");
    let teacher_token = tres["token"].as_str().unwrap().to_string();
    // ---- 写入一条过程材料并验证下载与归属 ----
    sqlx::query("INSERT INTO dis_progress (id, paper_id, step_no, stage_code, stage_name, status, attachment_name) VALUES ('prog1','1',1,'TOPIC_CONFIRM','选题确认','DONE','选题确认_65.pdf')")
        .execute(&h.pool).await.unwrap();
    let request = Request::builder().method(Method::GET).uri("/api/student/progress/prog1/download")
        .header(header::AUTHORIZATION, format!("Bearer {}", token)).body(Body::empty()).unwrap();
    let response = h.student.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get(header::CONTENT_TYPE).unwrap(), "application/pdf");
    assert!(response.headers().get(header::CONTENT_DISPOSITION).unwrap().to_str().unwrap().contains("UTF-8"));
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(bytes.windows(b"/BaseFont/SimSun".len()).any(|w| w == b"/BaseFont/SimSun"));
    assert!(bytes.windows(b"/UniGB-UCS2-H".len()).any(|w| w == b"/UniGB-UCS2-H"));
    let request = Request::builder().method(Method::GET).uri("/api/teacher/progress/prog1/download")
        .header(header::AUTHORIZATION, format!("Bearer {}", teacher_token)).body(Body::empty()).unwrap();
    let response = h.teacher.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let request = Request::builder().method(Method::GET).uri("/api/student/progress/prog1/download").body(Body::empty()).unwrap();
    let response = h.student.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// 构造带 Bearer 令牌的 multipart 上传请求，返回状态码与 JSON 响应。
async fn req_multipart(
    router: axum::Router,
    path: &str,
    token: &str,
    file_name: &str,
    content: &[u8],
) -> (StatusCode, Value) {
    let boundary = "ims-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: application/pdf\r\n\r\n", boundary, file_name).as_bytes());
    body.extend_from_slice(content);
    body.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {}", token))
        .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={}", boundary))
        .body(Body::from(body))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// 验证已过届别锁定过程审核，列表返回锁定标记且服务端拒绝通过或驳回。
#[tokio::test]
async fn archived_cohort_locks_progress_review() {
    let Some(h) = Harness::new().await else { return };
    // 将 2026 届设置为全部毕业归档，并写入一条待审核过程记录。
    sqlx::query("UPDATE dis_student SET status = 'GRADUATED' WHERE id = '1'").execute(&h.pool).await.unwrap();
    sqlx::query("INSERT INTO dis_progress (id, paper_id, step_no, stage_code, stage_name, status, attachment_name) VALUES ('prog2','1',1,'TOPIC_CONFIRM','选题确认','SUBMITTED','选题确认_65.pdf')")
        .execute(&h.pool).await.unwrap();
    let (_, tlogin) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/auth/login", Some(json!({"account":"T20260001","password":""})), None).await;
    let tsetup = tlogin["setupToken"].as_str().unwrap().to_string();
    let (_, tres) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/auth/first-password", Some(json!({"setupToken": tsetup, "newPassword": "Abcd1234"})), None).await;
    let teacher_token = tres["token"].as_str().unwrap().to_string();
    let (status, papers) = h.req(h.teacher.clone(), Method::GET, "/api/teacher/papers", None, Some(&teacher_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(papers["rows"][0]["reviewLocked"], true);
    let (status, res) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/progress/prog2/review", Some(json!({"decision":"APPROVE","comment":"同意"})), Some(&teacher_token)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "已归档届别仍可审核：{res}");
    assert!(res.to_string().contains("不能审核"));
}

/// 验证学生上传毕业论文、教师查看下载以及跨入口分类隔离。
#[tokio::test]
async fn portal_file_upload_and_category_isolation() {
    let Some(h) = Harness::new().await else { return };
    let (_, login) = h.req(h.student.clone(), Method::POST, "/api/student/auth/login", Some(json!({"account":"2242151202","password":""})), None).await;
    let setup = login["setupToken"].as_str().unwrap().to_string();
    let (_, res) = h.req(h.student.clone(), Method::POST, "/api/student/auth/first-password", Some(json!({"setupToken": setup, "newPassword": "Abcd1234"})), None).await;
    let student_token = res["token"].as_str().unwrap().to_string();
    let (_, tlogin) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/auth/login", Some(json!({"account":"T20260001","password":""})), None).await;
    let tsetup = tlogin["setupToken"].as_str().unwrap().to_string();
    let (_, tres) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/auth/first-password", Some(json!({"setupToken": tsetup, "newPassword": "Abcd1234"})), None).await;
    let teacher_token = tres["token"].as_str().unwrap().to_string();

    let pdf = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n";
    // 教师简历拒收图片，毕业论文拒收伪装成 PDF 的文本内容。
    let (status, _) = req_multipart(h.teacher.clone(), "/api/teacher/files?category=TEACHER_RESUME", &teacher_token, "avatar.png", pdf).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = req_multipart(h.student.clone(), "/api/student/files?category=THESIS", &student_token, "fake.pdf", b"not a pdf").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 学生上传毕业论文，教师按 THESIS 分类可查看并下载原始字节。
    let (status, uploaded) = req_multipart(h.student.clone(), "/api/student/files?category=THESIS", &student_token, "thesis.pdf", pdf).await;
    assert_eq!(status, StatusCode::OK, "学生上传失败：{uploaded}");
    let file_id = uploaded["id"].as_str().unwrap().to_string();
    let (status, list) = h.req(h.teacher.clone(), Method::GET, "/api/teacher/files?category=THESIS", None, Some(&teacher_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"][0]["id"], file_id);
    let request = Request::builder().method(Method::GET).uri(format!("/api/teacher/files/{}/download", file_id))
        .header(header::AUTHORIZATION, format!("Bearer {}", teacher_token)).body(Body::empty()).unwrap();
    let response = h.teacher.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap();
    assert_eq!(bytes.as_ref(), pdf);

    // 教师上传简历；学生不能上传简历，也不能下载教师简历。
    let (status, resume) = req_multipart(h.teacher.clone(), "/api/teacher/files?category=TEACHER_RESUME", &teacher_token, "resume.pdf", pdf).await;
    assert_eq!(status, StatusCode::OK, "教师上传简历失败：{resume}");
    let resume_id = resume["id"].as_str().unwrap().to_string();
    let (status, _) = req_multipart(h.student.clone(), "/api/student/files?category=TEACHER_RESUME", &student_token, "resume.pdf", pdf).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let request = Request::builder().method(Method::GET).uri(format!("/api/student/files/{}/download", resume_id))
        .header(header::AUTHORIZATION, format!("Bearer {}", student_token)).body(Body::empty()).unwrap();
    let response = h.student.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// 验证教师成绩表可导出为 Excel 与 Word，且仅包含本人所带学生。
#[tokio::test]
async fn teacher_score_export_xlsx_and_docx() {
    let Some(h) = Harness::new().await else { return };
    sqlx::query("INSERT INTO dis_score (id, paper_id, thesis_score, defense_score, exam_score, comprehensive_score, grade, status) VALUES ('s1','1',88,90,85,89,'良好','FINAL')")
        .execute(&h.pool).await.unwrap();
    let (_, tlogin) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/auth/login", Some(json!({"account":"T20260001","password":""})), None).await;
    let tsetup = tlogin["setupToken"].as_str().unwrap().to_string();
    let (_, tres) = h.req(h.teacher.clone(), Method::POST, "/api/teacher/auth/first-password", Some(json!({"setupToken": tsetup, "newPassword": "Abcd1234"})), None).await;
    let teacher_token = tres["token"].as_str().unwrap().to_string();
    let (status, rows) = h.req(h.teacher.clone(), Method::GET, "/api/teacher/scores/rows", None, Some(&teacher_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows["rows"][0]["studentNo"], "2242151202");
    assert_eq!(rows["rows"][0]["grade"], "良好");
    for format in ["xlsx", "docx"] {
        let path = format!("/api/teacher/scores/export?format={}", format);
        let request = Request::builder().method(Method::GET).uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {}", teacher_token)).body(Body::empty()).unwrap();
        let response = h.teacher.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get(header::CONTENT_DISPOSITION).unwrap().to_str().unwrap().ends_with(&format!(".{}", format)));
        let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024).await.unwrap();
        assert!(bytes.starts_with(b"PK"), "{} 不是有效的 Office 文档", format);
    }
}
