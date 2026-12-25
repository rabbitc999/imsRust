//! 阶段 1 / 2 回归快照：逐项验证现网接口契约、权限边界与业务文案。
//!
//! 每个用例在独立的临时库中运行，不与开发库相互干扰；未设置 `IMS_TEST_ADMIN_URL`
//! 或 `DATABASE_URL` 时跳过，避免无数据库环境下误报。

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use ims_ai::AiEngine;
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

/// 用户可见文案中禁止出现的技术名词。
const TECHNICAL_WORDS: &[&str] = &[
    "Rust", "PostgreSQL", "axum", "sqlx", "Spring", "JVM", "H2", "MySQL", "MCP", "JSON-RPC", "SSE", "Token 版本",
];

/// 测试夹具：独立数据库、装配好的路由与管理员令牌。
struct Harness {
    app: axum::Router,
    services: Arc<AppServices>,
    db_url: String,
    admin_url: String,
    token: String,
    admin_id: String,
    errors: Vec<String>,
}

impl Harness {
    /// 建立隔离数据库并初始化全部服务。
    async fn new() -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_reg_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE \"{}\"", db_name))
            .execute(&pool)
            .await
            .ok()?;
        parsed.set_path(&format!("/{}", db_name));
        let db_url = parsed.to_string();
        // ---- 核心服务与路由装配 ----
        let db = Db::connect(&db_url).await.ok()?;
        let services = Arc::new(
            AppServices::init(db, "regression-secret", true, true, true, 1500, "logs/test.log".to_string())
                .await
                .ok()?,
        );
        let ai = AiEngine::init(services.clone(), "regression-secret").await.ok()?;
        let state = Arc::new(AppState {
            services,
            ai: Some(ai),
            bot: None,
            portal_ai: None,
            static_dir: PathBuf::from("."),
            teacher_static_dir: PathBuf::from("."),
            student_static_dir: PathBuf::from("."),
            ai_available: true,
            config: Arc::new(AppConfig::default()),
            cache: memory_infra().0,
            bus: memory_infra().1,
            dialect: DialectManager::new(Dialect::Postgres),
            vue_shell_dir: None,
            strings: Arc::new(ims_i18n::StringCatalog::embedded()),
        });
        let app = routes::build_admin_router(state.clone());
        let mut harness = Self {
            app,
            services: state.services.clone(),
            db_url,
            admin_url,
            token: String::new(),
            admin_id: String::new(),
            errors: Vec::new(),
        };
        // ---- 管理员登录与令牌初始化 ----
        let (status, body) = harness.request(Method::POST, "/api/auth/login", None, Some(json!({"username":"admin","password":"123456"}))).await;
        assert_eq!(status, StatusCode::OK, "初始管理员登录失败：{body}");
        harness.token = body["token"].as_str().unwrap_or_default().to_string();
        harness.admin_id = body["user"]["id"].as_str().unwrap_or_default().to_string();
        assert!(!harness.token.is_empty());
        Some(harness)
    }

    /// 发送一次 HTTP 请求并解析 JSON 响应；非 JSON 响应返回 `Value::Null`。
    async fn request(
        &mut self,
        method: Method,
        path: &str,
        raw: Option<Body>,
        json_body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(path);
        if !self.token.is_empty() {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let body = match raw {
            Some(body) => body,
            None => match json_body {
                Some(value) => {
                    builder = builder.header(header::CONTENT_TYPE, "application/json; charset=utf-8");
                    Body::from(value.to_string())
                }
                None => Body::empty(),
            },
        };
        let response = self.app.clone().oneshot(builder.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap_or_default();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status.is_client_error() || status.is_server_error() {
            if let Some(msg) = value.get("message").and_then(Value::as_str) {
                self.errors.push(msg.to_string());
            }
        }
        (status, value)
    }

    /// 构造 multipart/form-data 上传请求体与对应边界。
    fn multipart(field: &str, filename: &str, content_type: &str, data: &[u8]) -> (String, Body) {
        let boundary = format!("----ims-test-{}", uuid::Uuid::new_v4().simple());
        let mut bytes = Vec::new();
        bytes.extend_from_slice(format!("--{}\r\n", boundary).as_bytes());
        bytes.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                field, filename, content_type
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(data);
        bytes.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());
        (format!("multipart/form-data; boundary={}", boundary), Body::from(bytes))
    }

    /// 发送 multipart 上传请求。
    async fn upload(&mut self, path: &str, content_type: String, body: Body) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .header(header::CONTENT_TYPE, content_type)
            .body(body)
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap_or_default();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status.is_client_error() || status.is_server_error() {
            if let Some(msg) = value.get("message").and_then(Value::as_str) {
                self.errors.push(msg.to_string());
            }
        }
        (status, value)
    }

    /// 清理临时数据库，避免测试库堆积。
    async fn cleanup(self) {
        if let Ok(pool) = sqlx::PgPool::connect(&self.admin_url).await {
            let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.db_url.rsplit('/').next().unwrap_or("")))
                .execute(&pool)
                .await;
        }
    }
}
/// 验证第一、二阶段接口契约与基础权限行为。
#[tokio::test]
async fn phase_one_and_two_api_contract() {
    let mut h = Harness::new().await.expect("需要可用的 PostgreSQL 测试库");
    let _db_url = h.db_url.clone();

    // ---- 阶段 1：认证与元数据 ----
    let (status, body) = h.request(Method::GET, "/api/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");

    h.token.clear();
    let (status, body) = h.request(Method::GET, "/api/nav", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body["message"].as_str().unwrap_or("").contains("登录"));

    let (status, login) = h.request(Method::POST, "/api/auth/login", None, Some(json!({"username":"admin","password":"123456"}))).await;
    assert_eq!(status, StatusCode::OK);
    h.token = login["token"].as_str().unwrap().to_string();
    assert_eq!(login["user"]["username"], "admin");
    assert_eq!(login["user"]["dataScope"], "ALL");
    assert_eq!(login["user"]["isAdmin"], true);
    assert!(login["user"]["permissions"].as_array().unwrap().iter().any(|p| p == "ai:use"));

    let (status, me) = h.request(Method::GET, "/api/auth/me", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["id"], login["user"]["id"]);

    let (status, nav) = h.request(Method::GET, "/api/nav", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let keys: Vec<&str> = nav.as_array().unwrap().iter().filter_map(|n| n["key"].as_str()).collect();
    for key in ["department", "employee", "asset", "ticket"] {
        assert!(keys.contains(&key), "菜单缺少 {key}");
    }

    let (status, schema) = h.request(Method::GET, "/api/models/employee/schema", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(schema["key"], "employee");
    assert_eq!(schema["table"], "ims_employee");
    let field_names: Vec<&str> = schema["fields"].as_array().unwrap().iter().filter_map(|f| f["name"].as_str()).collect();
    assert!(field_names.contains(&"empNo") && field_names.contains(&"deptId"));
    assert!(!field_names.contains(&"createBy"));

    // ---- 阶段 1：通用 CRUD、校验与数据范围 ----
    let (status, dept) = h.request(Method::POST, "/api/models/department", None, Some(json!({
        "code": "D-REG-1", "name": "回归测试部", "leader": "测试负责人"
    }))).await;
    assert_eq!(status, StatusCode::OK, "新增部门失败：{dept}");
    let dept_id = dept["id"].as_str().unwrap().to_string();
    assert!(uuid::Uuid::parse_str(&dept_id).is_ok());
    assert_eq!(dept["_display"], "回归测试部");

    let (status, dup) = h.request(Method::POST, "/api/models/department", None, Some(json!({
        "code": "D-REG-1", "name": "重复部门"
    }))).await;
    assert_eq!(status, StatusCode::CONFLICT, "重复编码应被拒绝：{dup}");
    assert!(dup["message"].as_str().unwrap_or("").contains("已存在"));

    let (status, page) = h.request(Method::GET, "/api/models/department?page=1&size=10&kw=%E5%9B%9E%E5%BD%92", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 1);
    assert_eq!(page["rows"][0]["id"], dept_id);

    let (status, updated) = h.request(Method::PUT, &format!("/api/models/department/{}", dept_id), None, Some(json!({"name":"回归测试一部"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["name"], "回归测试一部");
    assert_eq!(updated["code"], "D-REG-1");

    let (status, emp) = h.request(Method::POST, "/api/models/employee", None, Some(json!({
        "empNo": "E-REG-1", "name": "回归员工", "deptId": dept_id,
        "status": "ENABLED", "hireDate": "2026-01-05"
    }))).await;
    assert_eq!(status, StatusCode::OK, "新增员工失败：{emp}");
    let emp_id = emp["id"].as_str().unwrap().to_string();
    assert_eq!(emp["statusText"], "启用");
    assert_eq!(emp["dept"]["label"], "回归测试一部");
    assert_eq!(emp["hireDate"], "2026-01-05");

    let (status, filtered) = h.request(Method::GET, "/api/models/employee?f_status=ENABLED&op_status=EQ", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(filtered["total"], 1);

    let (status, _bad_filter) = h.request(Method::GET, "/api/models/department?f_sortNo=1&op_sortNo=LIKE", None, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, detail) = h.request(Method::GET, &format!("/api/models/employee/{}", emp_id), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["name"], "回归员工");

    // ---- 阶段 2：统计、报表、导入导出、视图、角色与设置 ----
    let (status, stats) = h.request(Method::GET, "/api/stats", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(stats["cards"].as_array().unwrap().iter().any(|c| c["key"] == "employee"));
    assert!(stats["tickets"].is_object() && stats["recent"].is_array());

    let app = h.app.clone();
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/stats/tickets.csv")
        .header(header::AUTHORIZATION, format!("Bearer {}", h.token))
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let csv_bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let csv = String::from_utf8_lossy(&csv_bytes);
    assert!(!TECHNICAL_WORDS.iter().any(|w| csv.contains(w)), "导出表头含技术词：{csv}");

    let app = h.app.clone();
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/models/employee/transfer/export?format=csv")
        .header(header::AUTHORIZATION, format!("Bearer {}", h.token))
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let export_bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let export_csv = String::from_utf8_lossy(&export_bytes);
    assert!(export_csv.contains("empNo") && export_csv.contains("name"), "导出表头缺失：{export_csv}");
    assert!(!TECHNICAL_WORDS.iter().any(|w| export_csv.contains(w)), "导出表头含技术词：{export_csv}");

    let (status, _view) = h.request(Method::PUT, "/api/views/employee", None, Some(json!({"columns":["name","empNo"],"size":50}))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, view_get) = h.request(Method::GET, "/api/views/employee", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view_get["config"]["size"], 50);

    let (status, roles) = h.request(Method::GET, "/api/roles", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(roles.as_array().unwrap().len() >= 4);
    let (status, perms) = h.request(Method::GET, "/api/permissions", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(perms.as_array().unwrap().iter().any(|p| p["code"] == "ai:use"));

    let (status, settings) = h.request(Method::PUT, "/api/settings", None, Some(json!({"siteName":"回归管理系统"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["siteName"], "回归管理系统");
    h.token.clear();
    let (status, brand) = h.request(Method::GET, "/api/brand", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(brand["siteName"], "回归管理系统");
    let (_, login) = h.request(Method::POST, "/api/auth/login", None, Some(json!({"username":"admin","password":"123456"}))).await;
    h.token = login["token"].as_str().unwrap().to_string();

    // ---- 阶段 2：文件与业务附件 ----
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
    let (ctype, body) = Harness::multipart("file", "a.png", "image/png", &png);
    let (status, file) = h.upload("/api/files", ctype, body).await;
    assert_eq!(status, StatusCode::OK, "上传文件失败：{file}");
    let file_id = file["id"].as_str().unwrap().to_string();
    assert_eq!(file["url"], format!("/api/files/{}/raw", file_id));
    let app = h.app.clone();
    let req = Request::builder().uri(format!("/api/files/{}/raw", file_id)).body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(to_bytes(resp.into_body(), 1024 * 1024).await.unwrap().as_ref(), &png);

    let (status, ticket) = h.request(Method::POST, "/api/models/ticket", None, Some(json!({
        "title": "回归工单", "type": "REQUEST", "priority": "NORMAL", "status": "OPEN",
        "deptId": dept_id, "description": "用于附件回归"
    }))).await;
    assert_eq!(status, StatusCode::OK, "创建工单失败：{ticket}");
    let ticket_id = ticket["id"].as_str().unwrap().to_string();
    let (ctype, body) = Harness::multipart("file", "b.txt", "text/plain", b"regression attachment");
    let (status, att) = h.upload(&format!("/api/models/ticket/{}/attachments", ticket_id), ctype, body).await;
    assert!(status.is_success(), "上传业务附件失败：{att}");

    // ---- 权限回归：普通员工默认拒绝 ----
    let (status, staff) = h.request(Method::POST, "/api/models/user", None, Some(json!({
        "username": "reg_staff", "name": "回归员工账号", "password": "123456",
        "status": "ENABLED", "deptId": dept_id
    }))).await;
    assert_eq!(status, StatusCode::OK, "创建普通账号失败：{staff}");
    let staff_id = staff["id"].as_str().unwrap().to_string();
    let (_, roles) = h.request(Method::GET, "/api/roles", None, None).await;
    let staff_role_id = roles.as_array().unwrap().iter()
        .find(|r| r["code"] == "STAFF")
        .and_then(|r| r["id"].as_str())
        .unwrap()
        .to_string();
    let mut link = serde_json::Map::new();
    link.insert("userId".into(), Value::String(staff_id.clone()));
    link.insert("roleId".into(), Value::String(staff_role_id));
    let mut tx = h.services.db.begin().await.unwrap();
    h.services.db.insert(&mut tx, h.services.registry.get("userRole").unwrap(), &link).await.unwrap();
    tx.commit().await.unwrap();

    let admin_token = h.token.clone();
    h.token.clear();
    let (status, staff_login) = h.request(Method::POST, "/api/auth/login", None, Some(json!({"username":"reg_staff","password":"123456"}))).await;
    assert_eq!(status, StatusCode::OK, "普通账号登录失败：{staff_login}");
    h.token = staff_login["token"].as_str().unwrap().to_string();
    assert_eq!(staff_login["user"]["dataScope"], "SELF");
    let (status, staff_nav) = h.request(Method::GET, "/api/nav", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(staff_nav.as_array().unwrap().iter().all(|n| n["key"] != "auditLog"));
    let (status, forbidden) = h.request(Method::GET, "/api/system/log-settings", None, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "普通账号不得访问运维接口：{forbidden}");
    let (status, _) = h.request(Method::PUT, "/api/settings", None, Some(json!({"siteName":"越权修改"}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, staff_page) = h.request(Method::GET, "/api/models/employee", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(staff_page["total"], 0, "SELF 数据范围不应看到他人创建的数据");

    // ---- 退出登录使旧令牌失效 ----
    h.token = admin_token.clone();
    let (status, _) = h.request(Method::POST, "/api/auth/logout", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h.request(Method::GET, "/api/auth/me", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // ---- 用户可见文案硬边界 ----
    for message in &h.errors {
        for word in TECHNICAL_WORDS {
            assert!(!message.contains(word), "错误文案含技术名词「{}」：{}", word, message);
        }
    }
    h.cleanup().await;
}
