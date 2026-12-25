//! 试卷占比与补考折算回归：单卷占比 0~100、多卷占比之和可超过 100 且不自动归一化、
//! 补考关联原试卷与折算比例、超比例警告、总分封顶 100。
//!
//! 未设置 `IMS_TEST_ADMIN_URL` 或 `DATABASE_URL` 时跳过。

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use ims_config::AppConfig;
use ims_core::AppServices;
use ims_db::dialect_manager::{Dialect, DialectManager};
use ims_db::session::Db;
use ims_i18n::StringCatalog;
use ims_server::routes;
use ims_server::state::{memory_infra, AppState};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

struct Harness {
    teacher: axum::Router,
    student: axum::Router,
}

impl Harness {
    /// 若测试库可用则构造试卷占比回归测试环境。
    async fn new() -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_exam_ratio_{}", uuid::Uuid::new_v4().simple());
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
                "exam-ratio-regression-secret",
                false,
                true,
                true,
                1500,
                "logs/test.log".to_string(),
            )
            .await
            .ok()?,
        );
        let p = db.pg_pool()?.clone();
        sqlx::query("INSERT INTO sys_portal (setting_id, code, name, description, enabled, sort_no) VALUES ('p1','student','学生端','学生入口',true,1),('p2','teacher','教师端','教师入口',true,2)")
            .execute(&p).await.ok()?;
        sqlx::query("INSERT INTO dis_department (id, name, remark) VALUES ('d1','信息技术学院','')")
            .execute(&p).await.ok()?;
        sqlx::query("INSERT INTO dis_teacher (id, teacher_no, name, gender, status) VALUES ('t1','T20260001','出题教师','男','ACTIVE')")
            .execute(&p).await.ok()?;
        sqlx::query("INSERT INTO dis_student (id, class_id, name, gender, student_no, cohort, status, teacher_id, grade) VALUES ('s1','c1','学生甲','男','2242151202',2026,'STUDYING','t1',22)")
            .execute(&p).await.ok()?;
        sqlx::query("INSERT INTO dis_paper (id, student_id, teacher_id, cohort, department_id, title, current_stage) VALUES ('paper1','s1','t1',2026,'d1','论文甲','TOPIC_CONFIRM')")
            .execute(&p).await.ok()?;
        sqlx::query("INSERT INTO sys_portal_user (id, portal_id, account, password_hash, name, gender, cohort, status, email, email_verified, profile_id, department_id, token_version, created_at) VALUES ('u1','00000000-0000-4000-8000-000000000001','2242151202',NULL,'学生甲','男',2026,'STUDYING','s1@example.com',false,'s1','d1',0,'2026-01-01 00:00:00'),('u2','00000000-0000-4000-8000-000000000002','T20260001',NULL,'出题教师','男',2026,'ACTIVE','t1@example.com',false,'t1','d1',0,'2026-01-01 00:00:00')")
            .execute(&p).await.ok()?;
        // ---- 应用状态与双端路由装配 ----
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
            teacher: routes::build_teacher_router(state.clone()),
            student: routes::build_student_router(state),
        })
    }
    /// 向指定端口发送带令牌的请求并返回状态码与响应体。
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
        let (status, _) = self
            .req(router, Method::POST, &format!("{}/auth/email/code", prefix), Some(json!({"purpose":"首次设置密码","email":email})), None)
            .await;
        assert_eq!(status, StatusCode::OK);
        let (status, result) = self
            .req(router, Method::POST, &format!("{}/auth/first-password", prefix), Some(json!({
                "setupToken": setup, "email": email, "code": "123456", "newPassword": "Abcd1234"
            })), None)
            .await;
        assert_eq!(status, StatusCode::OK, "首次设密失败：{result}");
        result["token"].as_str().expect("应返回登录令牌").to_string()
    }
}
/// 创建主观试卷、提交答卷并由教师给出分数。
#[allow(clippy::too_many_arguments)]
async fn create_text_paper_and_grade(
    h: &Harness,
    teacher: &str,
    student: &str,
    title: &str,
    ratio: f64,
    retake_of: &str,
    retake_ratio: Option<f64>,
    score: i64,
) -> String {
    let mut body = json!({
        "title": title, "enabled": true, "audience": "ADVISED", "useForFinalScore": true,
        "showAnswerAfterSubmit": true, "scoreRatio": ratio
    });
    if !retake_of.is_empty() {
        body["retakeOfPaperId"] = Value::String(retake_of.to_string());
    }
    if let Some(rr) = retake_ratio {
        body["retakeRatio"] = json!(rr);
    }
    let (status, paper) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(body), Some(teacher)).await;
    assert_eq!(status, StatusCode::OK, "创建试卷失败：{paper}");
    let pid = paper["id"].as_str().unwrap_or("").to_string();
    let (status, q) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/questions", Some(json!({
        "paperId": pid, "title": "简答题", "kind": "TEXT", "score": 100, "standardAnswer": "参考答案"
    })), Some(teacher)).await;
    assert_eq!(status, StatusCode::OK);
    let qid = q["id"].as_str().unwrap_or("").to_string();
    let (status, _) = h.req(&h.student, Method::POST, &format!("/api/student/exam/papers/{}/submit", pid), Some(json!({
        "answers": [{"questionId": qid, "text": "作答内容"}]
    })), Some(student)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, attempts) = h.req(&h.teacher, Method::GET, "/api/teacher/exam/attempts", None, Some(teacher)).await;
    assert_eq!(status, StatusCode::OK);
    let aid = attempts["attempts"].as_array().unwrap_or(&Vec::new()).iter()
        .find(|a| a["paperId"] == pid)
        .and_then(|a| a["subjectiveAnswers"][0]["id"].as_str()).unwrap_or("").to_string();
    let (status, graded) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/grade", Some(json!({"id": aid, "score": score})), Some(teacher)).await;
    assert_eq!(status, StatusCode::OK, "评分失败：{graded}");
    pid
}
/// 端到端验证试卷占比、补考折算、超比例警告与总分封顶。
#[tokio::test]
async fn paper_ratio_retake_ratio_warning_and_cap_work_end_to_end() {
    let Some(h) = Harness::new().await else { return };
    let student1 = h.portal_token("student", "2242151202", "s1@example.com").await;
    let teacher1 = h.portal_token("teacher", "T20260001", "t1@example.com").await;

    let p1_id = create_text_paper_and_grade(&h, &teacher1, &student1, "原卷", 70.0, "", None, 64).await;

    // ---- 补考卷创建、超比例警告与边界拦截 ----
    // 补考试卷占比 40、关联原卷；70 + 40 = 110 超过 100 应给出警告但不阻止保存。
    let (status, p2) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(json!({
        "title": "补考卷", "enabled": true, "audience": "ADVISED", "useForFinalScore": true,
        "showAnswerAfterSubmit": true, "scoreRatio": 40, "retakeOfPaperId": p1_id
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "创建补考卷失败：{p2}");
    assert!(p2["ratioWarning"].as_str().unwrap_or("").contains("超过 100"), "超比例应返回警告：{p2}");
    let p2_id = create_text_paper_and_grade(&h, &teacher1, &student1, "补考卷作答", 40.0, &p1_id, None, 98).await;

    // 单卷占比不得超过 100，补考折算比例不得超过 1。
    let (status, _) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(json!({
        "title": "超占比", "enabled": true, "useForFinalScore": true, "scoreRatio": 101
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(json!({
        "title": "超折算", "enabled": true, "useForFinalScore": true, "scoreRatio": 50,
        "retakeOfPaperId": p1_id, "retakeRatio": 1.2
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, t_papers) = h.req(&h.teacher, Method::GET, "/api/teacher/exam/papers", None, Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(t_papers["totalRatio"], "110");
    assert!(t_papers["ratioWarning"].as_str().unwrap_or("").contains("超过 100"));

    // ---- 多卷加权计算与不归一化口径 ----
    // 0.7 * 64 + 0.4 * 98 = 84.0，不自动归一化比例。
    let (status, annotate) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/final-marks/annotate", Some(json!({"paperId": p2_id})), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "最终标注失败：{annotate}");
    let s1_mark = annotate["marks"].as_array().unwrap_or(&Vec::new()).iter()
        .find(|m| m["studentId"] == "s1").cloned().expect("应包含学生甲标注");
    assert_eq!(s1_mark["rawWeightedScore"], "84.0");
    assert_eq!(s1_mark["examScore"], "84.0");
    assert_eq!(s1_mark["capped"], false);
    let (status, score) = h.req(&h.student, Method::GET, "/api/student/score", None, Some(&student1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(score["score"]["examScore"], "84.0");

    // ---- 补考折算与总分封顶 ----
    // 补考折算比例 0.8：满分 100 折算为 80，叠加原卷 44.8 与补考卷 39.2 得 164.0，总分封顶 100。
    let p3_id = create_text_paper_and_grade(&h, &teacher1, &student1, "折算补考卷", 100.0, &p1_id, Some(0.8), 100).await;
    let (status, annotate2) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/final-marks/annotate", Some(json!({"paperId": p3_id})), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "折算补考标注失败：{annotate2}");
    let s1_mark2 = annotate2["marks"].as_array().unwrap_or(&Vec::new()).iter()
        .find(|m| m["studentId"] == "s1").cloned().expect("应包含学生甲标注");
    assert_eq!(s1_mark2["rawWeightedScore"], "164.0");
    assert_eq!(s1_mark2["examScore"], "100.0");
    assert_eq!(s1_mark2["capped"], true);
    let retake_item = s1_mark2["breakdown"].as_array().unwrap_or(&Vec::new()).iter()
        .find(|b| b["paperId"] == p3_id).cloned().expect("应包含折算补考卷明细");
    assert_eq!(retake_item["contribution"], "80.00");
}
