//! 指导教师调查问卷回归：题型配置、学生打分、教师平均分、防重复提交与越权防护。
//!
//! 未设置 `IMS_TEST_ADMIN_URL` 或 `DATABASE_URL` 时跳过。

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use ims_core::AppServices;
use ims_db::session::Db;
use ims_i18n::StringCatalog;
use ims_server::routes;
use ims_server::state::{memory_infra, AppState};
use ims_config::AppConfig;
use ims_db::dialect_manager::{Dialect, DialectManager};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

struct Harness {
    admin: axum::Router,
    teacher: axum::Router,
    student: axum::Router,
}

impl Harness {
    /// 若测试库可用则构造调查问卷回归测试环境。
    async fn new() -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_survey_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE \"{}\"", db_name))
            .execute(&pool)
            .await
            .ok()?;
        parsed.set_path(&format!("/{}", db_name));
        let db = Db::connect(parsed.as_ref()).await.ok()?;
        // ---- 服务初始化与基础数据写入 ----
        let services = Arc::new(
            AppServices::init(
                db.clone(),
                "survey-regression-secret",
                false,
                true,
                true,
                1500,
                "logs/test.log".to_string(),
            )
            .await
            .ok()?,
        );
        let p = db.pg_pool()?;
        sqlx::query("INSERT INTO sys_portal (setting_id, code, name, description, enabled, sort_no) VALUES ('p1','student','学生端','学生入口',true,1),('p2','teacher','教师端','教师入口',true,2)")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_department (id, name, remark) VALUES ('d1','信息技术学院','')")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_teacher (id, teacher_no, name, gender, status) VALUES ('t1','T20260001','测试教师','男','ACTIVE')")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_student (id, class_id, name, gender, student_no, cohort, status, teacher_id, grade) VALUES ('s1','c1','测试学生','男','2242151202',2026,'STUDYING','t1',22)")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO dis_paper (id, student_id, teacher_id, cohort, department_id, title, current_stage) VALUES ('paper1','s1','t1',2026,'d1','测试论文','TOPIC_CONFIRM')")
            .execute(p).await.ok()?;
        sqlx::query("INSERT INTO sys_portal_user (id, portal_id, account, password_hash, name, gender, cohort, status, email, email_verified, profile_id, department_id, token_version, created_at) VALUES ('u1','00000000-0000-4000-8000-000000000001','2242151202',NULL,'测试学生','男',2026,'STUDYING','stu@example.com',false,'s1','d1',0,'2026-01-01 00:00:00'),('u2','00000000-0000-4000-8000-000000000002','T20260001',NULL,'测试教师','男',2026,'ACTIVE','tea@example.com',false,'t1','d1',0,'2026-01-01 00:00:00')")
            .execute(p).await.ok()?;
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
            strings: Arc::new(StringCatalog::embedded()),
        });
        Some(Self {
            admin: routes::build_admin_router(state.clone()),
            teacher: routes::build_teacher_router(state.clone()),
            student: routes::build_student_router(state),
        })
    }
    /// 向指定端口发送请求并返回状态码与响应体。
    async fn req(
        &self,
        router: &axum::Router,
        method: Method,
        path: &str,
        body: Option<Value>,
        token: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(path);
        if body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {}", token));
        }
        let request = builder
            .body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
            .expect("请求构造失败");
        let response = router.clone().oneshot(request).await.expect("请求执行失败");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("响应读取失败");
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }
    /// 以指定用户侧身份登录并获取访问令牌。
    async fn portal_token(&self, portal: &str, account: &str, email: &str) -> String {
        let (router, prefix) = if portal == "teacher" {
            (&self.teacher, "/api/teacher")
        } else {
            (&self.student, "/api/student")
        };
        let (status, login) = self
            .req(router, Method::POST, &format!("{}/auth/login", prefix), Some(json!({"account":account,"password":"x"})), None)
            .await;
        assert_eq!(status, StatusCode::OK, "首次设密入口失败：{login}");
        let setup = login["setupToken"].as_str().expect("应返回首次设密凭证").to_string();
        let (status, code) = self
            .req(router, Method::POST, &format!("{}/auth/email/code", prefix), Some(json!({"purpose":"首次设置密码","email":email})), None)
            .await;
        assert_eq!(status, StatusCode::OK, "验证码发送失败：{code}");
        let (status, result) = self
            .req(router, Method::POST, &format!("{}/auth/first-password", prefix), Some(json!({
                "setupToken": setup, "email": email, "code": "123456", "newPassword": "Abcd1234"
            })), None)
            .await;
        assert_eq!(status, StatusCode::OK, "首次设密失败：{result}");
        result["token"].as_str().expect("应返回登录令牌").to_string()
    }
}
/// 端到端验证题目配置、字数限制、打分与平均分统计。
#[tokio::test]
async fn survey_question_configuration_scoring_and_average_work_end_to_end() {
    let Some(h) = Harness::new().await else { return };
    let (status, admin) = h
        .req(&h.admin, Method::POST, "/api/auth/login", Some(json!({"username":"admin","password":"123456"})), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let admin_token = admin["token"].as_str().expect("管理端应返回令牌");

    // ---- 题目配置与字数边界校验 ----
    // 管理员配置单选、多选、主观三道题。
    let (status, q1) = h.req(&h.admin, Method::POST, "/api/admin/survey/questions", Some(json!({
        "title": "指导态度是否认真", "kind": "SINGLE", "required": true, "sortNo": 1, "enabled": true,
        "options": [{"label":"非常认真","score":5},{"label":"一般","score":3}]
    })), Some(admin_token)).await;
    assert_eq!(status, StatusCode::OK, "新增单选题失败：{q1}");
    let single_id = q1["id"].as_str().expect("应返回题目编号").to_string();

    let (status, q2) = h.req(&h.admin, Method::POST, "/api/admin/survey/questions", Some(json!({
        "title": "哪些方面有帮助", "kind": "MULTI", "required": true, "sortNo": 2, "enabled": true,
        "options": [{"label":"论文选题","score":2},{"label":"过程指导","score":4},{"label":"答疑及时","score":4}]
    })), Some(admin_token)).await;
    assert_eq!(status, StatusCode::OK, "新增多选题失败：{q2}");
    let multi_id = q2["id"].as_str().expect("应返回题目编号").to_string();

    let (status, q3) = h.req(&h.admin, Method::POST, "/api/admin/survey/questions", Some(json!({
        "title": "对指导老师的建议", "kind": "TEXT", "required": true, "sortNo": 3, "enabled": true,
        "minLength": 4, "maxLength": 8, "options": []
    })), Some(admin_token)).await;
    assert_eq!(status, StatusCode::OK, "新增主观题失败：{q3}");
    let text_id = q3["id"].as_str().expect("应返回题目编号").to_string();

    // 字数下限大于上限应被拒绝。
    let (status, _) = h.req(&h.admin, Method::POST, "/api/admin/survey/questions", Some(json!({
        "title": "无效字数配置", "kind": "TEXT", "required": false, "minLength": 20, "maxLength": 10
    })), Some(admin_token)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, questions) = h.req(&h.admin, Method::GET, "/api/admin/survey/questions", None, Some(admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(questions["questions"].as_array().expect("题目列表应为数组").len(), 3);

    // ---- 首次设密与问卷表单读取 ----
    // 学生与教师分别完成首次设密。
    let student_token = h.portal_token("student", "2242151202", "stu@example.com").await;
    let teacher_token = h.portal_token("teacher", "T20260001", "tea@example.com").await;

    let (status, paper_form) = h.req(&h.student, Method::GET, "/api/student/survey/questions", None, Some(&student_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paper_form["advisor"]["name"], "测试教师");
    assert_eq!(paper_form["questions"].as_array().expect("题目列表应为数组").len(), 3);
    assert_eq!(paper_form["submitted"], false);
    let all_options = paper_form["questions"].as_array().expect("题目列表应为数组")
        .iter()
        .flat_map(|q| q["options"].as_array().cloned().unwrap_or_default())
        .map(|opt| opt["id"].as_str().unwrap_or("").to_string())
        .collect::<Vec<_>>();
    assert_eq!(all_options.len(), 5);
    let single_opt = all_options[0].clone();
    let multi_opt_a = all_options[2].clone();
    let multi_opt_b = all_options[3].clone();

    // ---- 非法选项与主观题字数限制拦截 ----
    // 非法选项必须拒绝。
    let (status, _) = h.req(&h.student, Method::POST, "/api/student/survey/submit", Some(json!({
        "answers": [{"questionId": single_id, "optionIds": ["not-an-option"]}]
    })), Some(&student_token)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 主观题字数低于下限或超过上限均被拒绝。
    for text in ["好", "指导太细致了超过八个字啦"] {
        let (status, _) = h.req(&h.student, Method::POST, "/api/student/survey/submit", Some(json!({
            "answers": [
                {"questionId": single_id, "optionIds": [single_opt]},
                {"questionId": multi_id, "optionIds": [multi_opt_a, multi_opt_b]},
                {"questionId": text_id, "text": text}
            ]
        })), Some(&student_token)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "字数限制应拦截：{text}");
    }

    // ---- 问卷提交、平均分计算与防重复提交 ----
    // 单选 5 分、多选 (2+4)/2=3 分、主观不计分，问卷平均分为 4.0。
    let (status, submitted) = h.req(&h.student, Method::POST, "/api/student/survey/submit", Some(json!({
        "answers": [
            {"questionId": single_id, "optionIds": [single_opt]},
            {"questionId": multi_id, "optionIds": [multi_opt_a, multi_opt_b]},
            {"questionId": text_id, "text": "指导很细致"}
        ]
    })), Some(&student_token)).await;
    assert_eq!(status, StatusCode::OK, "提交问卷失败：{submitted}");
    assert_eq!(submitted["avgScore"], "4.0");

    // 同一学生对同一指导老师不能重复提交。
    let (status, _) = h.req(&h.student, Method::POST, "/api/student/survey/submit", Some(json!({"answers": []})), Some(&student_token)).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // ---- 教师与管理端统计查询 ----
    // 教师查看自己的平均分与逐题统计。
    let (status, summary) = h.req(&h.teacher, Method::GET, "/api/teacher/survey/summary", None, Some(&teacher_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["avgScore"], "4.0");
    assert_eq!(summary["submissionCount"], 1);
    let stats = summary["questions"].as_array().expect("逐题统计应为数组");
    assert_eq!(stats.len(), 3);
    assert_eq!(stats[2]["textAnswers"][0], "指导很细致");

    // 管理员查看全量统计。
    let (status, admin_stats) = h.req(&h.admin, Method::GET, "/api/admin/survey/stats", None, Some(admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admin_stats["overallAvgScore"], "4.0");
    assert_eq!(admin_stats["submissionCount"], 1);
    assert_eq!(admin_stats["teachers"][0]["teacherName"], "测试教师");
    assert_eq!(admin_stats["teachers"][0]["avgScore"], "4.0");

    // ---- 跨端口越权防护与题目删除限制 ----
    // 跨端口与越权防护：教师令牌不能提交学生问卷，学生令牌不能读取管理端统计。
    let (status, _) = h.req(&h.student, Method::GET, "/api/student/survey/questions", None, Some(&teacher_token)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = h.req(&h.admin, Method::GET, "/api/admin/survey/stats", None, Some(&student_token)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 已有作答的题目禁止删除，可停用。
    let (status, _) = h.req(&h.admin, Method::DELETE, &format!("/api/admin/survey/questions/{}", single_id), None, Some(admin_token)).await;
    assert_eq!(status, StatusCode::CONFLICT);
}
