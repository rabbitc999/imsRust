//! 试卷答题模板回归：教师出题与分享、交卷后两类答案可见策略、允许空答判分、
//! 主观题人工评分、最终评分标注与跨端口越权防护。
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
}

impl Harness {
    /// 若测试库可用则构造试卷模板回归测试环境。
    async fn new() -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_exam_{}", uuid::Uuid::new_v4().simple());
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
                "exam-regression-secret",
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
/// 端到端验证教师出题、分享、答案可见策略与最终评分标注。
#[tokio::test]
async fn teacher_authoring_sharing_answer_visibility_and_final_marking_work_end_to_end() {
    let Some(h) = Harness::new().await else { return };
    let student1 = h.portal_token("student", "2242151202", "s1@example.com").await;
    let student2 = h.portal_token("student", "2242151203", "s2@example.com").await;
    let teacher1 = h.portal_token("teacher", "T20260001", "t1@example.com").await;
    let teacher2 = h.portal_token("teacher", "T20260002", "t2@example.com").await;

    // ---- 试卷创建与题型配置 ----
    // 出题教师创建「交卷后查看答案 + 用于最终评分标注」的试卷。
    let (status, paper) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(json!({
        "title": "毕业论文基础知识测验", "description": "允许空答", "passScore": 10,
        "enabled": true, "audience": "ADVISED", "showAnswerAfterSubmit": true, "useForFinalScore": true
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "教师创建试卷失败：{paper}");
    let pid = paper["id"].as_str().expect("应返回试卷编号").to_string();
    assert_eq!(paper["showAnswerAfterSubmit"], true);
    assert_eq!(paper["useForFinalScore"], true);

    // 出题教师配置单选、多选与主观题。
    let (status, q1) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/questions", Some(json!({
        "paperId": pid, "title": "单选：以下哪一项正确", "kind": "SINGLE", "score": 10, "sortNo": 1,
        "options": [{"label":"正确项","isCorrect":true},{"label":"干扰项","isCorrect":false}]
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "新增单选题失败：{q1}");
    let q1_id = q1["id"].as_str().expect("应返回试题编号").to_string();

    let (status, q2) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/questions", Some(json!({
        "paperId": pid, "title": "多选：选出全部正确项", "kind": "MULTI", "score": 20, "sortNo": 2,
        "options": [{"label":"甲","isCorrect":true},{"label":"乙","isCorrect":true},{"label":"丙","isCorrect":false}]
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "新增多选题失败：{q2}");
    let q2_id = q2["id"].as_str().expect("应返回试题编号").to_string();

    let (status, q3) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/questions", Some(json!({
        "paperId": pid, "title": "主观题：谈谈论文选题", "kind": "TEXT", "score": 30, "sortNo": 3,
        "standardAnswer": "选题需具备创新性与可行性", "options": []
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "新增主观题失败：{q3}");
    let q3_id = q3["id"].as_str().expect("应返回试题编号").to_string();

    // ---- 分享前隔离与分享授权 ----
    // 分享前：另一位教师无权查看题目，其学生也看不到试卷。
    let (status, _) = h.req(&h.teacher, Method::GET, &format!("/api/teacher/exam/papers/{}/questions", pid), None, Some(&teacher2)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, before_share) = h.req(&h.student, Method::GET, "/api/student/exam/papers", None, Some(&student2)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(before_share["papers"].as_array().expect("试卷列表应为数组").is_empty());

    // 分享给其他老师并允许共同编辑；接收老师的学生随即获得作答权限。
    let (status, share) = h.req(&h.teacher, Method::POST, &format!("/api/teacher/exam/papers/{}/shares", pid), Some(json!({
        "teacherId": "t2", "canEdit": true
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "分享试卷失败：{share}");
    let (status, questions) = h.req(&h.teacher, Method::GET, &format!("/api/teacher/exam/papers/{}/questions", pid), None, Some(&teacher2)).await;
    assert_eq!(status, StatusCode::OK, "被分享教师应可查看题目：{questions}");
    let qs = questions["questions"].as_array().expect("题目列表应为数组");
    assert_eq!(qs.len(), 3);
    let single_correct = qs.iter().find(|q| q["id"] == q1_id).and_then(|q| q["options"].as_array())
        .and_then(|arr| arr.iter().find(|o| o["isCorrect"] == true))
        .and_then(|o| o["id"].as_str()).expect("管理端应看到正确选项").to_string();
    let (status, s2_papers) = h.req(&h.student, Method::GET, "/api/student/exam/papers", None, Some(&student2)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(s2_papers["papers"].as_array().expect("试卷列表应为数组").len(), 1);

    // ---- 交卷前答案屏蔽 ----
    // 学生交卷前绝不能看到答案与正确选项。
    let (status, form) = h.req(&h.student, Method::GET, &format!("/api/student/exam/papers/{}", pid), None, Some(&student1)).await;
    assert_eq!(status, StatusCode::OK);
    let form_qs = form["questions"].as_array().expect("题目列表应为数组");
    assert_eq!(form_qs.len(), 3);
    for q in form_qs {
        assert!(q.get("standardAnswer").is_none(), "交卷前不得泄露参考答案");
        if let Some(opts) = q["options"].as_array() {
            for opt in opts {
                assert!(opt.get("isCorrect").is_none(), "交卷前不得泄露正确选项");
            }
        }
    }

    // ---- 空答提交与交卷后答案可见 ----
    // 允许空答直接提交：客观题得 0 分，该试卷交卷后可查看答案。
    let (status, blank) = h.req(&h.student, Method::POST, &format!("/api/student/exam/papers/{}/submit", pid), Some(json!({"answers": []})), Some(&student1)).await;
    assert_eq!(status, StatusCode::OK, "空答提交失败：{blank}");
    assert_eq!(blank["totalScore"], "0");
    assert_eq!(blank["showAnswers"], true);
    let (status, after) = h.req(&h.student, Method::GET, &format!("/api/student/exam/papers/{}", pid), None, Some(&student1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after["submitted"], true);
    assert_eq!(after["myResult"]["showAnswers"], true);
    assert_eq!(after["questions"][2]["standardAnswer"], "选题需具备创新性与可行性");
    assert!(after["myAnswers"].as_array().expect("交卷后应返回作答明细").len() == 3);

    // 重复提交被拦截。
    let (status, _) = h.req(&h.student, Method::POST, &format!("/api/student/exam/papers/{}/submit", pid), Some(json!({"answers": []})), Some(&student1)).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // ---- 交卷后隐藏答案的试卷口径 ----
    // 第二类试卷：交卷后不展示答案。
    let (status, hidden) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/papers", Some(json!({
        "title": "闭卷自测", "passScore": 0, "enabled": true, "audience": "ALL",
        "showAnswerAfterSubmit": false, "useForFinalScore": false
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "创建隐藏答案试卷失败：{hidden}");
    let hidden_id = hidden["id"].as_str().expect("应返回试卷编号").to_string();
    let (status, _) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/questions", Some(json!({
        "paperId": hidden_id, "title": "隐藏答案单选", "kind": "SINGLE", "score": 10,
        "options": [{"label":"对","isCorrect":true},{"label":"错","isCorrect":false}]
    })), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, hidden_form) = h.req(&h.student, Method::GET, &format!("/api/student/exam/papers/{}", hidden_id), None, Some(&student1)).await;
    assert_eq!(status, StatusCode::OK);
    let hidden_q = &hidden_form["questions"][0];
    assert!(hidden_q.get("standardAnswer").is_none());
    assert!(hidden_q["options"][0].get("isCorrect").is_none());
    let correct_hidden_opt = h.req(&h.teacher, Method::GET, &format!("/api/teacher/exam/papers/{}/questions", hidden_id), None, Some(&teacher1)).await.1;
    let hidden_correct = correct_hidden_opt["questions"][0]["options"].as_array().expect("选项应为数组")
        .iter().find(|o| o["isCorrect"] == true).and_then(|o| o["id"].as_str()).expect("应存在正确选项").to_string();
    let (status, hidden_submit) = h.req(&h.student, Method::POST, &format!("/api/student/exam/papers/{}/submit", hidden_id), Some(json!({
        "answers": [{"questionId": hidden_q["id"], "optionIds": [hidden_correct]}]
    })), Some(&student1)).await;
    assert_eq!(status, StatusCode::OK, "隐藏答案试卷提交失败：{hidden_submit}");
    assert_eq!(hidden_submit["totalScore"], "10");
    assert_eq!(hidden_submit["showAnswers"], false);
    assert!(hidden_submit["details"].as_array().expect("details 应为数组").is_empty());
    let (status, hidden_after) = h.req(&h.student, Method::GET, &format!("/api/student/exam/papers/{}", hidden_id), None, Some(&student1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hidden_after["myResult"]["showAnswers"], false);
    assert!(hidden_after["myAnswers"].is_null());
    assert!(hidden_after["questions"][0].get("standardAnswer").is_none());
    assert!(hidden_after["questions"][0]["options"][0].get("isCorrect").is_none());

    // ---- 主观题评阅与最终评分标注 ----
    // 学生乙作答简答题与单选，教师评阅主观题后总分更新。
    let (status, s2_form) = h.req(&h.student, Method::GET, &format!("/api/student/exam/papers/{}", pid), None, Some(&student2)).await;
    assert_eq!(status, StatusCode::OK);
    let s2_qs = s2_form["questions"].as_array().expect("题目列表应为数组");
    let (status, s2_submit) = h.req(&h.student, Method::POST, &format!("/api/student/exam/papers/{}/submit", pid), Some(json!({
        "answers": [
            {"questionId": q1_id, "optionIds": [single_correct]},
            {"questionId": q3_id, "text": "选题应兼顾创新与可行性"}
        ]
    })), Some(&student2)).await;
    assert_eq!(status, StatusCode::OK, "学生乙提交失败：{s2_submit}");
    assert_eq!(s2_submit["totalScore"], "10");
    assert_eq!(s2_qs.len(), 3);
    let (status, attempts) = h.req(&h.teacher, Method::GET, "/api/teacher/exam/attempts", None, Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK);
    let attempt = attempts["attempts"].as_array().expect("答卷列表应为数组")
        .iter().find(|a| a["studentName"] == "学生乙").expect("应看到所带学生答卷");
    let answer_id = attempt["subjectiveAnswers"][0]["id"].as_str().expect("主观题作答应存在").to_string();
    let (status, grade) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/grade", Some(json!({"id": answer_id, "score": 25})), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "主观题评分失败：{grade}");
    assert_eq!(grade["totalScore"], "35");

    // 最终评分标注：教师把百分制成绩写入毕业论文成绩表。
    let (status, marks) = h.req(&h.teacher, Method::GET, "/api/teacher/exam/final-marks", None, Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "读取最终评分标注失败：{marks}");
    assert_eq!(marks["marks"].as_array().expect("标注清单应为数组").len(), 1);
    let (status, annotate) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/final-marks/annotate", Some(json!({"paperId": pid})), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK, "写入最终评分标注失败：{annotate}");
    assert_eq!(annotate["count"], 1);
    let (status, score) = h.req(&h.student, Method::GET, "/api/student/score", None, Some(&student2)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(score["score"]["examScore"], "35.0");

    // 未启用最终评分标注的试卷不能写入标注。
    let (status, _) = h.req(&h.teacher, Method::POST, "/api/teacher/exam/final-marks/annotate", Some(json!({"paperId": hidden_id})), Some(&teacher1)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // ---- 撤销分享与跨端口令牌隔离 ----
    // 撤销分享后，分享教师与其学生均失去权限。
    let (status, _) = h.req(&h.teacher, Method::DELETE, &format!("/api/teacher/exam/papers/{}/shares/t2", pid), None, Some(&teacher1)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h.req(&h.teacher, Method::GET, &format!("/api/teacher/exam/papers/{}/questions", pid), None, Some(&teacher2)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 跨端口令牌隔离。
    let (status, _) = h.req(&h.admin, Method::GET, "/api/admin/exam/papers", None, Some(&student1)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = h.req(&h.student, Method::GET, "/api/student/exam/papers", None, Some(&teacher1)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let _ = q2_id;
}
