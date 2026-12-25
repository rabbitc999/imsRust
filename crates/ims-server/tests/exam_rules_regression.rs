//! 试卷规则回归：超时强制提交、不出卷直评分、远程答辩判定、评分窗口、
//! 按届别分数比例与届别结束后锁定、管理员师生分配。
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
    admin: axum::Router,
    teacher: axum::Router,
    student: axum::Router,
    pool: sqlx::PgPool,
}

impl Harness {
    /// 若测试库可用则构造试卷规则回归测试环境。
    async fn new() -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_exam_rules_{}", uuid::Uuid::new_v4().simple());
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
                "exam-rules-regression-secret",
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
        sqlx::query("INSERT INTO dis_teacher (id, teacher_no, name, gender, status) VALUES ('t1','T20260001','出题教师','男','ACTIVE'),('t2','T20260002','分享教师','女','ACTIVE')")
            .execute(&p).await.ok()?;
        sqlx::query("INSERT INTO dis_student (id, class_id, name, gender, student_no, cohort, status, teacher_id, grade) VALUES ('s1','c1','学生甲','男','2242151202',2026,'STUDYING','t1',22),('s2','c1','学生乙','女','2242151203',2026,'STUDYING','t2',22)")
            .execute(&p).await.ok()?;
        sqlx::query("INSERT INTO dis_paper (id, student_id, teacher_id, cohort, department_id, title, current_stage) VALUES ('paper1','s1','t1',2026,'d1','论文甲','TOPIC_CONFIRM'),('paper2','s2','t2',2026,'d1','论文乙','TOPIC_CONFIRM')")
            .execute(&p).await.ok()?;
        sqlx::query("INSERT INTO sys_portal_user (id, portal_id, account, password_hash, name, gender, cohort, status, email, email_verified, profile_id, department_id, token_version, created_at) VALUES ('u1','00000000-0000-4000-8000-000000000001','2242151202',NULL,'学生甲','男',2026,'STUDYING','s1@example.com',false,'s1','d1',0,'2026-01-01 00:00:00'),('u2','00000000-0000-4000-8000-000000000002','T20260001',NULL,'出题教师','男',2026,'ACTIVE','t1@example.com',false,'t1','d1',0,'2026-01-01 00:00:00'),('u3','00000000-0000-4000-8000-000000000001','2242151203',NULL,'学生乙','女',2026,'STUDYING','s2@example.com',false,'s2','d1',0,'2026-01-01 00:00:00'),('u4','00000000-0000-4000-8000-000000000002','T20260002',NULL,'分享教师','女',2026,'ACTIVE','t2@example.com',false,'t2','d1',0,'2026-01-01 00:00:00')")
            .execute(&p).await.ok()?;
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
            pool: p,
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
/// 端到端验证超时强制提交、直评分、远程答辩、评分窗口、按届别比例与师生分配。
#[tokio::test]
async fn forced_submit_direct_score_remote_defense_windows_cohort_weights_and_assignment_work() {
    let Some(h) = Harness::new().await else { return };
    let student1 = h.portal_token("student", "2242151202", "s1@example.com").await;
    let teacher1 = h.portal_token("teacher", "T20260001", "t1@example.com").await;
    let (status, admin_login) = h
        .req(&h.admin, Method::POST, "/api/auth/login", Some(json!({"username":"admin","password":"123456"})), None)
        .await;
    assert_eq!(status, StatusCode::OK, "管理端登录失败：{admin_login}");
    let admin = admin_login["token"].as_str().expect("管理端应返回令牌").to_string();

    // ---- 超时强制提交 ----
    // 限时试卷超时后强制提交当前答案，不再拒绝交卷。
    let (status, timed) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(json!({
        "title": "限时测验", "enabled": true, "audience": "ALL", "timeLimitMinutes": 1,
        "showAnswerAfterSubmit": true, "useForFinalScore": false
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "创建限时试卷失败：{timed}");
    let timed_id = timed["id"].as_str().expect("应返回试卷编号").to_string();
    let (status, _) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/questions", Some(json!({
        "paperId": timed_id, "title": "限时单选题", "kind": "SINGLE", "score": 10,
        "options": [{"label":"对","isCorrect":true},{"label":"错","isCorrect":false}]
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, form) = h.req(&h.student, Method::GET, &format!("/api/student/exam/papers/{}", timed_id), None, Some(&student1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(form["expired"], false);
    assert!(form["remainingSeconds"].as_i64().unwrap_or(0) > 0);
    sqlx::query("UPDATE dis_exam_session SET started_at = '2020-01-01 00:00:00' WHERE paper_id = $1 AND student_id = 's1'")
        .bind(&timed_id)
        .execute(&h.pool)
        .await
        .expect("调整答题开始时间失败");
    let (status, forced) = h.req(&h.student, Method::POST, &format!("/api/student/exam/papers/{}/submit", timed_id), Some(json!({"answers": []})), Some(&student1)).await;
    assert_eq!(status, StatusCode::OK, "超时应强制提交而非拒绝：{forced}");
    assert_eq!(forced["forcedSubmit"], true);
    assert_eq!(forced["totalScore"], "0");

    // ---- 不出卷直接评分 ----
    // 教师不出卷直接给满分或零分，并同步写入考试标注成绩。
    let (status, direct_paper) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(json!({
        "title": "不出卷评价", "enabled": true, "audience": "ADVISED", "showAnswerAfterSubmit": false,
        "useForFinalScore": true
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK);
    let direct_id = direct_paper["id"].as_str().expect("应返回试卷编号").to_string();
    let (status, direct) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/direct-scores", Some(json!({
        "paperId": direct_id, "studentId": "s1", "mode": "FULL", "remark": "免考"
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "直给满分失败：{direct}");
    assert_eq!(direct["score"], "100");
    let (status, score) = h.req(&h.student, Method::GET, "/api/student/score", None, Some(&student1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(score["score"]["examScore"], "100.0");

    // ---- 远程答辩与成绩写入 ----
    // 远程答辩：仅指定学生可见，答辩老师依据得分判定通过并写入答辩成绩。
    let (status, remote) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(json!({
        "title": "远程答辩卷", "enabled": true, "audience": "ADVISED", "examMode": "REMOTE_DEFENSE",
        "targetStudentId": "s1", "timeLimitMinutes": 30, "showAnswerAfterSubmit": false, "useForFinalScore": true
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "创建远程答辩卷失败：{remote}");
    let remote_id = remote["id"].as_str().expect("应返回试卷编号").to_string();
    let (status, rq) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/questions", Some(json!({
        "paperId": remote_id, "title": "答辩简答题", "kind": "TEXT", "score": 100,
        "standardAnswer": "参考答案", "options": []
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK);
    let rq_id = rq["id"].as_str().expect("应返回试题编号").to_string();
    let (status, _) = h.req(&h.student, Method::POST, &format!("/api/student/exam/papers/{}/submit", remote_id), Some(json!({
        "answers": [{"questionId": rq_id, "text": "我的答辩说明"}]
    })), Some(&student1)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, reviews) = h.req(&h.teacher, Method::GET, "/api/teacher/exam/defense/reviews", None, Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK);
    let attempt_id = reviews["reviews"].as_array().expect("答辩列表应为数组")
        .iter().find(|r| r["paperId"] == remote_id)
        .and_then(|r| r["attemptId"].as_str()).expect("应存在远程答辩答卷").to_string();
    let (status, review) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/defense/review", Some(json!({
        "attemptId": attempt_id, "passed": true, "applyDefenseScore": true, "remark": "答辩通过"
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "答辩判定失败：{review}");
    assert_eq!(review["defenseResult"], "PASSED");
    assert_eq!(review["defenseScoreWritten"], true);

    // ---- 评分窗口门禁 ----
    // 评分窗口关闭时教师不能录入成绩。
    let (status, cfg) = h.req(&h.admin, Method::PUT, "/api/admin/dissertation/config", Some(json!({
        "windows": {"ADVISOR_REVIEW": {"startAt": "2099-01-01 00:00:00", "endAt": "2099-12-31 23:59:59"}}
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::OK, "配置评分窗口失败：{cfg}");
    let (status, blocked) = h.req(&h.teacher, Method::POST, "/api/teacher/score", Some(json!({
        "paperId": "paper1", "thesisScore": 70, "defenseScore": 90
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "窗口未开放应拦截成绩录入：{blocked}");
    let (status, _) = h.req(&h.admin, Method::PUT, "/api/admin/dissertation/config", Some(json!({
        "windows": {"ADVISOR_REVIEW": null}
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::OK);

    // ---- 届别比例配置、锁定与重算 ----
    // 不同届别分数比例不同；已结束届别不可修改；计分按所属届别权重生效。
    let (status, cw) = h.req(&h.admin, Method::POST, "/api/admin/dissertation/cohort-weights", Some(json!({
        "cohort": 2026, "thesisWeight": 0.5, "defenseWeight": 0.5, "examWeight": 0.0
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::OK, "配置 2026 届比例失败：{cw}");
    let (status, cw) = h.req(&h.admin, Method::POST, "/api/admin/dissertation/cohort-weights", Some(json!({
        "cohort": 2027, "thesisWeight": 0.3, "defenseWeight": 0.5, "examWeight": 0.2
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::OK, "配置 2027 届比例失败：{cw}");
    assert_eq!(cw["cohortWeights"]["2026"]["thesisWeight"], "0.5");
    assert_eq!(cw["cohortWeights"]["2027"]["examWeight"], "0.2");
    assert_eq!(cw["cohortWeights"]["2027"]["locked"], false);
    assert_eq!(cw["cohortWeights"]["2024"]["locked"], true);
    let (status, denied) = h.req(&h.admin, Method::POST, "/api/admin/dissertation/cohort-weights", Some(json!({
        "cohort": 2024, "thesisWeight": 0.4, "defenseWeight": 0.6, "examWeight": 0.0
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "已过届别不得修改比例：{denied}");
    let (status, _) = h.req(&h.admin, Method::POST, "/api/admin/dissertation/cohort-weights", Some(json!({
        "cohort": 2027, "thesisWeight": 0.5, "defenseWeight": 0.5, "examWeight": 0.5
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, saved) = h.req(&h.teacher, Method::POST, "/api/teacher/score", Some(json!({
        "paperId": "paper1", "thesisScore": 70, "defenseScore": 90
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "按 2026 届 0.5/0.5 计算成绩失败：{saved}");
    assert_eq!(saved["score"]["comprehensiveScore"], "80.0");
    let (status, _) = h.req(&h.admin, Method::POST, "/api/admin/dissertation/cohort-weights", Some(json!({
        "cohort": 2026, "thesisWeight": 0.2, "defenseWeight": 0.8, "examWeight": 0.0
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, saved2) = h.req(&h.teacher, Method::POST, "/api/teacher/score", Some(json!({
        "paperId": "paper1", "thesisScore": 70, "defenseScore": 90
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "按新比例重算成绩失败：{saved2}");
    assert_eq!(saved2["score"]["comprehensiveScore"], "86.0");

    // ---- 管理员师生分配与名额配置 ----
    // 管理员师生分配：指导老师与答辩老师不得为同一人，默认名额可配置。
    let (status, _) = h.req(&h.admin, Method::PUT, "/api/admin/dissertation/config", Some(json!({
        "advisorCapacity": 20, "defenseCapacity": 15
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, overview) = h.req(&h.admin, Method::GET, "/api/admin/dissertation/assignments", None, Some(&admin)).await;
    assert_eq!(status, StatusCode::OK, "读取分配概况失败：{overview}");
    assert_eq!(overview["defaultAdvisorCapacity"], 20);
    assert_eq!(overview["defaultDefenseCapacity"], 15);
    let (status, same_err) = h.req(&h.admin, Method::POST, "/api/admin/dissertation/assign", Some(json!({
        "studentId": "s1", "advisorTeacherId": "t1", "defenseTeacherId": "t1"
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "指导与答辩不得同人：{same_err}");
    let (status, assigned) = h.req(&h.admin, Method::POST, "/api/admin/dissertation/assign", Some(json!({
        "studentId": "s1", "advisorTeacherId": "t1", "defenseTeacherId": "t2"
    })), Some(&admin)).await;
    assert_eq!(status, StatusCode::OK, "手动分配失败：{assigned}");
}
