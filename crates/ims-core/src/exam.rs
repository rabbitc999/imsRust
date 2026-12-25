//! 试卷答题服务：教师出题与分享、允许空答的作答、客观题自动判分、主观题人工评分与最终评分标注。
//!
//! 与调查问卷模板并列，作为「真实答题卷」的通用模板：
//! - 管理端与指导老师均可创建试卷与试题，老师可把试卷分享给其他老师（可单独授权共同编辑）；
//! - 试卷按 `audience` 决定作答学生范围（`ADVISED` 出题或分享教师所带学生、`ALL` 全部学生）；
//! - 试卷按 `showAnswerAfterSubmit` 分为交卷后允许查看答案与交卷后永不查看答案两类，
//!   交卷前对学生一律隐藏正确答案与参考答案；
//! - 学生可以不选任何选项直接提交（客观题计 0 分），服务端按正确答案集合精确判分；
//! - 勾选 `useForFinalScore` 的试卷，教师可指定该试卷占分数比例（0~100，多卷比例之和可超过 100），
//!   按「各卷占比 × 该卷百分制得分」直接累加作为考试标注成绩，不自动归一化比例，支持补考试卷。

use crate::audit::AuditService;
use crate::dissertation::DissertationService;
use crate::registry::ModelRegistry;
use ims_common::meta::ModelMeta;
use chrono::NaiveDateTime;
use ims_common::util::{format_datetime, now};
use ims_common::{ApiError, Status};
use ims_db::query::Query;
use ims_db::session::{Db, Tx};
use ims_db::value::SqlValue;
use ims_security::{DataScope, LoginUser, PortalUser};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

/// 单次读取的最大行数。
const MAX_SCAN: i64 = 5000;
/// 主观题答案最大长度。
const MAX_TEXT_LEN: usize = 255;
/// 单题最多选项数。
const MAX_OPTIONS: usize = 20;

/// 教师对试卷的访问权限。
#[derive(Clone, Copy)]
struct PaperAccess {
    owner: bool,
    can_edit: bool,
    can_view: bool,
}

/// 试卷答题服务。
pub struct ExamService {
    db: Db,
    registry: &'static ModelRegistry,
    audit: AuditService,
    /// 毕业论文成绩服务，用于在写入考试标注或答辩成绩后按届别比例重算总评。
    dissertation: DissertationService,
}

/// 试卷答题服务：管理端与教师端出题/评分、学生端作答与最终成绩折算实现。
impl ExamService {
    /// 装配试卷服务；需要 dissertation 服务以便写入考试标注或答辩成绩后重算总评。
    pub fn new(
        db: Db,
        registry: &'static ModelRegistry,
        audit: AuditService,
        dissertation: DissertationService,
    ) -> Self {
        Self { db, registry, audit, dissertation }
    }

    /// 从注册表取内部模型元数据；缺失时返回统一业务错误，避免暴露配置异常。
    fn meta(&self, key: &str) -> Result<&'static ModelMeta, ApiError> {
        self.registry
            .require_internal(key)
            .map_err(|_| ApiError::internal("试卷配置不可用，请联系管理员"))
    }

    // ---- 管理端：试卷 ----

    /// 管理端读取全部试卷及题目数、作答人数、平均分与分享数。
    pub async fn admin_papers(&self, user: &LoginUser) -> Result<Value, ApiError> {
        require_admin(user)?;
        let papers = self.load_papers(None).await?;
        let attempts = self.load_attempts(None).await?;
        let questions = self.load_questions(None, false).await?;
        let shares = self.load_shares(None).await?;
        let teacher_names = self.name_map("disTeacher", "name").await;
        let mut q_by_paper: BTreeMap<String, usize> = BTreeMap::new();
        for q in &questions {
            *q_by_paper.entry(text_of_obj(q, "paperId")).or_default() += 1;
        }
        let mut a_by_paper: BTreeMap<String, Vec<Decimal>> = BTreeMap::new();
        for row in &attempts {
            if let Some(score) = decimal_of(row, "totalScore") {
                a_by_paper.entry(text(row, "paperId")).or_default().push(score);
            }
        }
        let mut s_by_paper: BTreeMap<String, usize> = BTreeMap::new();
        for share in &shares {
            *s_by_paper.entry(text(share, "paperId")).or_default() += 1;
        }
        let list = papers
            .iter()
            .map(|row| {
                self.paper_json(row, &teacher_names, &q_by_paper, &a_by_paper, &s_by_paper, None)
            })
            .collect::<Vec<_>>();
        Ok(json!({"papers": list}))
    }

    /// 管理端新增或修改试卷；及格线 0~1000、占比 0~100、补考折算 0~1、限时 0~600 分钟，
    /// 远程答辩卷必须指定所带学生。
    pub async fn admin_save_paper(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_admin(user)?;
        self.save_paper(None, Some(user), body, ip).await
    }

    /// 管理端删除试卷；已有作答时禁止删除。
    pub async fn admin_delete_paper(
        &self,
        user: &LoginUser,
        id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_admin(user)?;
        self.delete_paper(id, Some(user), None, ip).await
    }

    // ---- 管理端：试题与统计 ----

    /// 管理端读取指定试卷的题目与选项（含正确答案与参考答案）。
    pub async fn admin_questions(
        &self,
        user: &LoginUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_admin(user)?;
        if paper_id.is_empty() {
            return Err(ApiError::bad_request("请先选择试卷"));
        }
        Ok(json!({"questions": self.load_questions(Some(paper_id), true).await?}))
    }

    /// 管理端新增或修改试题；分值 0~100、题干与参考答案不超 255 字，选项整体替换，
    /// 已有作答的试卷禁止新增试题，已有作答的试题禁止改题型，试卷总分同步重算。
    pub async fn admin_save_question(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_admin(user)?;
        self.save_question(Some(user), None, body, ip).await
    }

    /// 管理端删除试题；已有作答时禁止删除。
    pub async fn admin_delete_question(
        &self,
        user: &LoginUser,
        id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_admin(user)?;
        self.delete_question(id, Some(user), None, ip).await
    }

    /// 管理端考试成绩统计与逐题正确率。
    pub async fn admin_stats(
        &self,
        user: &LoginUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_admin(user)?;
        let filter = if paper_id.is_empty() { None } else { Some(paper_id) };
        let question_list = self.load_questions(filter, true).await?;
        let attempts = self.load_attempts(filter).await?;
        let students = self.name_map("disStudent", "name").await;
        let answers = self.load_answers(&attempts).await?;
        let scores: Vec<Decimal> = attempts.iter().filter_map(|r| decimal_of(r, "totalScore")).collect();
        Ok(json!({
            "attemptCount": attempts.len(),
            "avgScore": average_of(scores.iter().copied()),
            "passCount": self.pass_count(&attempts, filter).await,
            "attempts": self.attempt_rows(&attempts, &students),
            "questions": self.question_accuracy(&question_list, &answers)
        }))
    }

    /// 管理端读取所有启用「最终评分标注」的试卷成绩清单。
    pub async fn admin_final_marks(
        &self,
        user: &LoginUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_admin(user)?;
        let papers = self.load_papers(Some(true)).await?
            .into_iter()
            .filter(|p| bool_col(p, "useForFinalScore", false))
            .filter(|p| paper_id.is_empty() || text(p, "id") == paper_id)
            .collect::<Vec<_>>();
        let attempts = self.load_attempts(None).await?;
        let directs = self.load_direct_scores(None).await?;
        let students = self.name_map("disStudent", "name").await;
        let marks = self.final_mark_rows(&papers, &attempts, &directs, &students);
        Ok(json!({"papers": self.simple_paper_rows(&papers), "marks": marks}))
    }

    // ---- 教师端：出题与分享 ----

    /// 教师端读取本人出题与分享给我的试卷，并汇总本人名下最终评分占比合计与超额警告。
    pub async fn teacher_papers(&self, user: &PortalUser) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let teacher_id = user.profile_id.clone();
        // ---- 加载试卷、分享、作答、试题与教师姓名基础数据 ----
        let all = self.load_papers(None).await?;
        let shares = self.load_shares(None).await?;
        let attempts = self.load_attempts(None).await?;
        let questions = self.load_questions(None, false).await?;
        let teacher_names = self.name_map("disTeacher", "name").await;
        // ---- 按试卷汇总题数、作答得分与分享数 ----
        let mut q_by_paper: BTreeMap<String, usize> = BTreeMap::new();
        for q in &questions {
            *q_by_paper.entry(text_of_obj(q, "paperId")).or_default() += 1;
        }
        let mut a_by_paper: BTreeMap<String, Vec<Decimal>> = BTreeMap::new();
        for row in &attempts {
            if let Some(score) = decimal_of(row, "totalScore") {
                a_by_paper.entry(text(row, "paperId")).or_default().push(score);
            }
        }
        let mut s_by_paper: BTreeMap<String, usize> = BTreeMap::new();
        for share in &shares {
            *s_by_paper.entry(text(share, "paperId")).or_default() += 1;
        }
        // ---- 按教师访问权限筛选并补全试卷展示字段 ----
        let list = all
            .iter()
            .filter(|p| {
                let access = self.teacher_access(&teacher_id, p, &shares);
                access.can_view
            })
            .map(|p| {
                let access = self.teacher_access(&teacher_id, p, &shares);
                let mut row = self.paper_json(
                    p,
                    &teacher_names,
                    &q_by_paper,
                    &a_by_paper,
                    &s_by_paper,
                    Some(&teacher_id),
                );
                if let Some(map) = row.as_object_mut() {
                    map.insert("canEdit".into(), Value::Bool(access.can_edit));
                    map.insert("isOwner".into(), Value::Bool(access.owner));
                }
                row
            })
            .collect::<Vec<_>>();
        // ---- 汇总本人出题试卷的占比并生成超额警告 ----
        let total_ratio = all
            .iter()
            .filter(|p| text(p, "ownerTeacherId") == teacher_id && bool_col(p, "useForFinalScore", false))
            .map(|p| decimal_of(p, "scoreRatio").unwrap_or(Decimal::from(100)))
            .sum::<Decimal>();
        Ok(json!({
            "papers": list,
            "totalRatio": total_ratio,
            "ratioWarning": ratio_warning(total_ratio)
        }))
    }

    /// 教师端创建或修改试卷；出题教师从登录态注入，修改时须有编辑权限。
    pub async fn teacher_save_paper(
        &self,
        user: &PortalUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        if let Some(id) = body.get("id").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            self.teacher_paper_access_or_err(&user.profile_id, id).await?;
        }
        self.save_paper(Some(&user.profile_id), None, body, ip).await
    }

    /// 教师端删除本人创建的试卷；共同编辑者不能删除。
    pub async fn teacher_delete_paper(
        &self,
        user: &PortalUser,
        id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        self.delete_paper(id, None, Some(&user.profile_id), ip).await
    }

    /// 教师端读取试卷题目与选项（含标准答案），需有查看或编辑权限。
    pub async fn teacher_questions(
        &self,
        user: &PortalUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        self.teacher_paper_access_or_err(&user.profile_id, paper_id).await?;
        Ok(json!({"questions": self.load_questions(Some(paper_id), true).await?}))
    }

    /// 教师端新增或修改试题；须有试卷编辑权限，选项整体替换并重算试卷总分。
    pub async fn teacher_save_question(
        &self,
        user: &PortalUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        self.save_question(None, Some(&user.profile_id), body, ip).await
    }

    /// 教师端删除试题；须有试卷编辑权限，已有作答的试题不能删除，可改为停用。
    pub async fn teacher_delete_question(
        &self,
        user: &PortalUser,
        id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        self.delete_question(id, None, Some(&user.profile_id), ip).await
    }

    /// 教师端读取可供分享的教师列表。
    pub async fn teacher_teachers(&self, user: &PortalUser) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let rows = self.db.select_all(&{
            let mut q = Query::of(self.meta("disTeacher")?);
            q.order_by("id", false);
            q
        }).await?;
        let teachers = rows
            .into_iter()
            .filter(|r| text(r, "id") != user.profile_id)
            .map(|r| {
                json!({
                    "id": text(&r, "id"),
                    "name": text(&r, "name"),
                    "account": text(&r, "account")
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"teachers": teachers}))
    }

    /// 教师端读取所带学生列表，供不出卷直评分与远程答辩选择。
    pub async fn teacher_students(&self, user: &PortalUser) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let ids = self.advised_student_ids(&user.profile_id).await?;
        let mut q = Query::of(self.meta("disStudent")?);
        q.order_by("studentNo", false);
        q.limit = Some(MAX_SCAN);
        let rows = self.db.select_all(&q).await?;
        let students = rows
            .iter()
            .filter(|r| ids.contains(&text(r, "id")))
            .map(|r| {
                json!({
                    "id": text(r, "id"),
                    "name": text(r, "name"),
                    "studentNo": text(r, "studentNo"),
                    "cohort": int_of(r, "cohort", 0)
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"students": students}))
    }

    /// 教师端读取试卷的分享名单，仅出题教师可见。
    pub async fn teacher_shares(
        &self,
        user: &PortalUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let paper = self.find_paper(paper_id).await?;
        if text(&paper, "ownerTeacherId") != user.profile_id {
            return Err(ApiError::forbidden("只有出题教师可以查看分享名单"));
        }
        let names = self.name_map("disTeacher", "name").await;
        let shares = self.load_shares(Some(paper_id)).await?
            .iter()
            .map(|s| {
                let tid = text(s, "teacherId");
                json!({
                    "id": text(s, "id"),
                    "paperId": text(s, "paperId"),
                    "teacherId": tid,
                    "teacherName": names.get(&tid).cloned().unwrap_or_default(),
                    "canEdit": bool_col(s, "canEdit", false),
                    "createdAt": text(s, "createdAt")
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"shares": shares}))
    }

    /// 教师端把试卷分享给其他老师；重复分享时更新编辑权限。
    pub async fn teacher_share(
        &self,
        user: &PortalUser,
        paper_id: &str,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let teacher_id = text(body, "teacherId");
        let can_edit = bool_col(body, "canEdit", false);
        // ---- 出题教师归属与接收教师校验 ----
        let paper = self.find_paper(paper_id).await?;
        if text(&paper, "ownerTeacherId") != user.profile_id {
            return Err(ApiError::forbidden("只有出题教师可以分享试卷"));
        }
        if teacher_id.is_empty() || teacher_id == user.profile_id {
            return Err(ApiError::bad_request("请选择其他教师接收分享"));
        }
        if self.db.find_by_id(self.meta("disTeacher")?, &teacher_id).await?.is_none() {
            return Err(ApiError::not_found("接收分享的教师不存在"));
        }
        // ---- 事务内更新已有分享或新建分享记录 ----
        let shares = self.load_shares(Some(paper_id)).await?;
        let share_meta = self.meta("disExamShare")?;
        let mut tx = self.db.begin().await?;
        let share_id = if let Some(existing) = shares.iter().find(|s| text(s, "teacherId") == teacher_id) {
            let sid = text(existing, "id");
            let mut row = Map::new();
            row.insert("canEdit".into(), Value::Bool(can_edit));
            self.db.update(&mut tx, share_meta, &sid, &row).await?;
            sid
        } else {
            let sid = uuid::Uuid::new_v4().to_string();
            let mut row = Map::new();
            row.insert("id".into(), Value::String(sid.clone()));
            row.insert("paperId".into(), Value::String(paper_id.to_string()));
            row.insert("ownerTeacherId".into(), Value::String(user.profile_id.clone()));
            row.insert("teacherId".into(), Value::String(teacher_id.clone()));
            row.insert("canEdit".into(), Value::Bool(can_edit));
            row.insert("createdAt".into(), Value::String(format_datetime(&now())));
            self.db.insert(&mut tx, share_meta, &row).await?;
            sid
        };
        // ---- 写入分享审计并提交事务 ----
        self.audit
            .record_tx(&mut tx, Some(&audit_user(user)), "分享试卷", "考试试卷", Some(&share_id),
                &format!("试卷：{}，接收教师：{}，允许编辑：{}", paper_id, teacher_id, can_edit), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        // ---- 补全接收教师姓名并组装结果 ----
        let names = self.name_map("disTeacher", "name").await;
        Ok(json!({
            "id": share_id,
            "paperId": paper_id,
            "teacherId": teacher_id,
            "teacherName": names.get(&teacher_id).cloned().unwrap_or_default(),
            "canEdit": can_edit
        }))
    }

    /// 教师端撤销对某位老师的试卷分享。
    pub async fn teacher_unshare(
        &self,
        user: &PortalUser,
        paper_id: &str,
        teacher_id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let paper = self.find_paper(paper_id).await?;
        if text(&paper, "ownerTeacherId") != user.profile_id {
            return Err(ApiError::forbidden("只有出题教师可以撤销分享"));
        }
        let shares = self.load_shares(Some(paper_id)).await?;
        let Some(share) = shares.iter().find(|s| text(s, "teacherId") == teacher_id) else {
            return Err(ApiError::not_found("分享记录不存在"));
        };
        let mut tx = self.db.begin().await?;
        self.db.delete_by_id(&mut tx, self.meta("disExamShare")?, &text(share, "id")).await?;
        self.audit
            .record_tx(&mut tx, Some(&audit_user(user)), "撤销试卷分享", "考试试卷", Some(paper_id),
                &format!("撤销教师：{}", teacher_id), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({"deleted": true, "paperId": paper_id, "teacherId": teacher_id}))
    }

    /// 教师端查看所带学生的答卷与主观题答案，供人工评分参考。
    pub async fn teacher_attempts(
        &self,
        user: &PortalUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        if !paper_id.is_empty() {
            self.teacher_paper_access_or_err(&user.profile_id, paper_id).await?;
        }
        // ---- 仅加载所带学生在该试卷下的答卷 ----
        let student_ids = self.advised_student_ids(&user.profile_id).await?;
        let attempts = self.load_attempts(if paper_id.is_empty() { None } else { Some(paper_id) }).await?
            .into_iter()
            .filter(|row| student_ids.contains(&text(row, "studentId")))
            .collect::<Vec<_>>();
        let students = self.name_map("disStudent", "name").await;
        let papers = self.load_papers(None).await?;
        let answers = self.load_answers(&attempts).await?;
        // ---- 提取答卷对应的作答明细供人工评分参考 ----
        let attempt_ids: BTreeSet<String> = attempts.iter().map(|r| text(r, "id")).collect();
        let details = answers
            .iter()
            .filter(|a| attempt_ids.contains(&text(a, "attemptId")))
            .map(|a| {
                json!({
                    "id": text(a, "id"),
                    "attemptId": text(a, "attemptId"),
                    "questionId": text(a, "questionId"),
                    "textAnswer": text(a, "textAnswer"),
                    "score": decimal_of(a, "score"),
                    "correct": bool_col(a, "correct", false)
                })
            })
            .collect::<Vec<_>>();
        // ---- 组装答卷列表并补全试卷名、学生名与主观题答案 ----
        let rows = attempts
            .iter()
            .map(|a| {
                let sid = text(a, "studentId");
                let pid = text(a, "paperId");
                let paper_title = papers.iter()
                    .find(|p| text(p, "id") == pid)
                    .map(|p| text(p, "title"))
                    .unwrap_or_default();
                json!({
                    "id": text(a, "id"),
                    "paperId": pid,
                    "paperTitle": paper_title,
                    "studentId": sid,
                    "studentName": students.get(&sid).cloned().unwrap_or_default(),
                    "objectiveScore": decimal_of(a, "objectiveScore"),
                    "totalScore": decimal_of(a, "totalScore"),
                    "submittedAt": text(a, "submittedAt"),
                    "subjectiveAnswers": details.iter()
                        .filter(|d| d["attemptId"] == a["id"] && !d["textAnswer"].as_str().unwrap_or("").is_empty())
                        .cloned()
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"attempts": rows}))
    }

    /// 教师端对主观题答案人工给分，并重算该次答卷总分。
    pub async fn teacher_grade(
        &self,
        user: &PortalUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let answer_id = text(body, "id");
        let score = parse_decimal(body.get("score"), "评分")?;
        if answer_id.is_empty() || score < Decimal::ZERO {
            return Err(ApiError::bad_request("请填写有效的评分"));
        }
        // ---- 作答、试题类型、分值上限与所带学生归属校验 ----
        let a_meta = self.meta("disExamAnswer")?;
        let answer = self.db.find_by_id(a_meta, &answer_id).await?
            .ok_or_else(|| ApiError::not_found("作答明细不存在"))?;
        let question = self.db.find_by_id(self.meta("disExamQuestion")?, &text(&answer, "questionId"))
            .await?.ok_or_else(|| ApiError::not_found("试题不存在"))?;
        if text(&question, "kind") != "TEXT" {
            return Err(ApiError::bad_request("只有主观题支持人工评分"));
        }
        let max_score = decimal_of(&question, "score").unwrap_or(Decimal::ZERO);
        if score > max_score {
            return Err(ApiError::bad_request(format!("评分不能超过本题分值 {}", max_score)));
        }
        let attempt_id = text(&answer, "attemptId");
        let attempt = self.db.find_by_id(self.meta("disExamAttempt")?, &attempt_id).await?
            .ok_or_else(|| ApiError::not_found("作答记录不存在"))?;
        let paper_id = text(&attempt, "paperId");
        self.teacher_paper_access_or_err(&user.profile_id, &paper_id).await?;
        if !self.advised_student_ids(&user.profile_id).await?.contains(&text(&attempt, "studentId")) {
            return Err(ApiError::forbidden("只能评阅所带学生的答卷"));
        }
        // ---- 事务内写入主观题得分 ----
        let mut tx = self.db.begin().await?;
        let mut row = Map::new();
        row.insert("score".into(), Value::String(score.to_string()));
        self.db.update(&mut tx, a_meta, &answer_id, &row).await?;
        // ---- 汇总该答卷全部作答明细并回写总分 ----
        let mut aq = Query::of(a_meta);
        aq.where_eq("attemptId", SqlValue::Str(attempt_id.clone()));
        let all_answers = self.db.select_all_on(&mut tx, &aq).await?;
        let total: Decimal = all_answers.iter().filter_map(|a| decimal_of(a, "score")).sum();
        let mut arow = Map::new();
        arow.insert("totalScore".into(), Value::String(total.round_dp(1).to_string()));
        self.db.update(&mut tx, self.meta("disExamAttempt")?, &attempt_id, &arow).await?;
        // ---- 写入评分审计并提交事务 ----
        self.audit
            .record_tx(&mut tx, Some(&audit_user(user)), "主观题评分", "考试试卷", Some(&answer_id),
                &format!("得分：{}，答卷总分：{}", score, total.round_dp(1)), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({"answerId": answer_id, "attemptId": attempt_id, "score": score, "totalScore": total.round_dp(1)}))
    }

    /// 教师端读取可用于最终评分标注的试卷与所带学生的考试得分，含不出卷直评分记录。
    pub async fn teacher_final_marks(
        &self,
        user: &PortalUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let student_ids = self.advised_student_ids(&user.profile_id).await?;
        let shares = self.load_shares(None).await?;
        // ---- 按教师访问权限与最终评分开关筛选试卷 ----
        let papers = self.load_papers(None).await?
            .into_iter()
            .filter(|p| {
                let access = self.teacher_access(&user.profile_id, p, &shares);
                access.can_view && bool_col(p, "useForFinalScore", false)
            })
            .filter(|p| paper_id.is_empty() || text(p, "id") == paper_id)
            .collect::<Vec<_>>();
        // ---- 加载所带学生答卷并按试卷得分生成评分清单 ----
        let attempts = self.load_attempts(None).await?
            .into_iter()
            .filter(|a| student_ids.contains(&text(a, "studentId")))
            .collect::<Vec<_>>();
        let students = self.name_map("disStudent", "name").await;
        let directs = self.load_direct_scores(None).await?;
        let mut marks = self.final_mark_rows(&papers, &attempts, &directs, &students)
            .into_iter()
            .filter(|m| m["useForFinalScore"] == true)
            .collect::<Vec<_>>();
        // ---- 补入不出卷直评分记录 ----
        for direct in directs {
            let pid = text(&direct, "paperId");
            let sid = text(&direct, "studentId");
            if !student_ids.contains(&sid) || !papers.iter().any(|p| text(p, "id") == pid) { continue }
            let paper = papers.iter().find(|p| text(p, "id") == pid);
            marks.push(json!({
                "paperId": pid,
                "paperTitle": paper.map(|p| text(p, "title")).unwrap_or_default(),
                "attemptId": "",
                "studentId": sid,
                "studentName": students.get(&sid).cloned().unwrap_or_default(),
                "rawScore": decimal_of(&direct, "score"),
                "fullScore": 100,
                "examScore": decimal_of(&direct, "score"),
                "submittedAt": text(&direct, "createdAt"),
                "useForFinalScore": true,
                "source": "DIRECT",
                "sourceLabel": text(&direct, "scoreMode")
            }));
        }
        Ok(json!({"papers": self.simple_paper_rows(&papers), "marks": marks}))
    }

    /// 教师端把勾选「用于最终评分标注」的试卷得分折算为百分制写入成绩表。
    /// 未传 `studentIds` 时批量标注所带学生中已完成该试卷的全部学生；
    /// 不出卷直给满分或零分的学生按直评分计入，已出卷作答的学生必须按试卷得分计入。
    pub async fn teacher_annotate_final_marks(
        &self,
        user: &PortalUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 试卷权限、最终标注开关与学生范围校验 ----
        require_portal(user, "teacher")?;
        let paper_id = text(body, "paperId");
        let paper = self.find_paper(&paper_id).await?;
        self.teacher_paper_access_or_err(&user.profile_id, &paper_id).await?;
        if !bool_col(&paper, "useForFinalScore", false) {
            return Err(ApiError::bad_request("该试卷未启用最终评分标注"));
        }
        let full_score = decimal_of(&paper, "totalScore").unwrap_or(Decimal::ZERO);
        let advised = self.advised_student_ids(&user.profile_id).await?;
        let selected: BTreeSet<String> = match body.get("studentIds") {
            Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str)
                .map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
            _ => advised.clone(),
        };
        for sid in &selected {
            if !advised.contains(sid) {
                return Err(ApiError::forbidden("只能标注所带学生的成绩"));
            }
        }
        // ---- 汇总直评记录与答卷得分并折算为百分制 ----
        let directs = self.load_direct_scores(Some(&paper_id)).await?;
        let attempts = self.load_attempts(Some(&paper_id)).await?
            .into_iter()
            .filter(|a| selected.contains(&text(a, "studentId")))
            .collect::<Vec<_>>();
        let mut entries: BTreeMap<String, (Decimal, Decimal, String, String)> = BTreeMap::new();
        for direct in directs {
            let sid = text(&direct, "studentId");
            if !selected.contains(&sid) { continue }
            entries.insert(sid, (
                decimal_of(&direct, "score").unwrap_or(Decimal::ZERO),
                Decimal::from(100),
                text(&direct, "scoreMode"),
                "DIRECT".to_string(),
            ));
        }
        for attempt in &attempts {
            let sid = text(attempt, "studentId");
            if entries.contains_key(&sid) { continue }
            let raw = decimal_of(attempt, "totalScore").unwrap_or(Decimal::ZERO);
            let normalized = if full_score > Decimal::ZERO {
                (raw * Decimal::from(100) / full_score)
                    .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
                    .max(Decimal::ZERO)
                    .min(Decimal::from(100))
            } else {
                Decimal::ZERO
            };
            entries.insert(sid, (normalized, raw, "EXAM".to_string(), "EXAM".to_string()));
        }
        if entries.is_empty() {
            return Err(ApiError::bad_request("所选学生尚无该试卷的作答或直评记录"));
        }
        // ---- 事务内按各卷加权写入考试标注并审计 ----
        let thesis_by_student = self.thesis_paper_by_student().await?;
        let mut tx = self.db.begin().await?;
        let mut marks = Vec::new();
        for (sid, (normalized, raw, source_label, source)) in entries {
            let Some(thesis_id) = thesis_by_student.get(&sid) else { continue };
            let weighted = self.write_exam_score(&mut tx, thesis_id, &sid).await?;
            marks.push(json!({
                "studentId": sid,
                "thesisPaperId": thesis_id,
                "examPaperId": paper_id,
                "rawScore": raw,
                "fullScore": if source == "DIRECT" { Decimal::from(100) } else { full_score },
                "paperExamScore": normalized,
                "rawWeightedScore": weighted["rawScore"],
                "examScore": weighted["examScore"],
                "capped": weighted["capped"],
                "breakdown": weighted["breakdown"],
                "source": source,
                "sourceLabel": source_label
            }));
        }
        if marks.is_empty() {
            return Err(ApiError::bad_request("所选学生缺少毕业论文记录，无法标注"));
        }
        self.audit
            .record_tx(&mut tx, Some(&audit_user(user)), "最终评分标注", "考试试卷", Some(&paper_id),
                &format!("标注人数：{}", marks.len()), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({"paperId": paper_id, "count": marks.len(), "marks": marks}))
    }

    /// 教师端读取不出卷直给满分或零分的记录。
    pub async fn teacher_direct_scores(
        &self,
        user: &PortalUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        if !paper_id.is_empty() {
            self.teacher_paper_access_or_err(&user.profile_id, paper_id).await?;
        }
        let students = self.name_map("disStudent", "name").await;
        let advised = self.advised_student_ids(&user.profile_id).await?;
        let rows = self.load_direct_scores(if paper_id.is_empty() { None } else { Some(paper_id) }).await?
            .into_iter()
            .filter(|r| advised.contains(&text(r, "studentId")))
            .map(|r| {
                let sid = text(&r, "studentId");
                json!({
                    "id": text(&r, "id"),
                    "paperId": text(&r, "paperId"),
                    "studentId": sid,
                    "studentName": students.get(&sid).cloned().unwrap_or_default(),
                    "teacherId": text(&r, "teacherId"),
                    "scoreMode": text(&r, "scoreMode"),
                    "score": decimal_of(&r, "score"),
                    "remark": text(&r, "remark"),
                    "createdAt": text(&r, "createdAt")
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"directScores": rows}))
    }

    /// 教师端选择不出卷时直接给满分或零分，作为试卷评价写入最终评分标注。
    pub async fn teacher_save_direct_score(
        &self,
        user: &PortalUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 权限、直评分模式、所带学生与未作答校验 ----
        require_portal(user, "teacher")?;
        let paper_id = text(body, "paperId");
        let student_id = text(body, "studentId");
        let mode = text(body, "mode").to_ascii_uppercase();
        let remark = text(body, "remark");
        let paper = self.find_paper(&paper_id).await?;
        self.teacher_paper_access_or_err(&user.profile_id, &paper_id).await?;
        if !bool_col(&paper, "useForFinalScore", false) {
            return Err(ApiError::bad_request("只有启用最终评分标注的试卷支持直给满分或零分"));
        }
        if !matches!(mode.as_str(), "FULL" | "ZERO") {
            return Err(ApiError::bad_request("不出卷评价只能选择满分或零分"));
        }
        if student_id.is_empty() || !self.advised_student_ids(&user.profile_id).await?.contains(&student_id) {
            return Err(ApiError::forbidden("只能评价所带学生"));
        }
        if remark.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("评价说明最长 255 个字符"));
        }
        let attempts = self.load_attempts(Some(&paper_id)).await?;
        if attempts.iter().any(|a| text(a, "studentId") == student_id) {
            return Err(ApiError::conflict("该学生已出卷作答，必须按试卷实际得分计分"));
        }
        let score = if mode == "FULL" { Decimal::from(100) } else { Decimal::ZERO };
        // ---- 事务内写入或更新直评记录并重算考试标注 ----
        let directs = self.load_direct_scores(Some(&paper_id)).await?;
        let meta = self.meta("disExamDirectScore")?;
        let mut tx = self.db.begin().await?;
        let record_id = if let Some(existing) = directs.iter().find(|d| text(d, "studentId") == student_id) {
            let rid = text(existing, "id");
            let mut row = Map::new();
            row.insert("scoreMode".into(), Value::String(mode.clone()));
            row.insert("score".into(), Value::String(score.to_string()));
            row.insert("teacherId".into(), Value::String(user.profile_id.clone()));
            row.insert("remark".into(), Value::String(remark.clone()));
            self.db.update(&mut tx, meta, &rid, &row).await?;
            rid
        } else {
            let rid = uuid::Uuid::new_v4().to_string();
            let mut row = Map::new();
            row.insert("id".into(), Value::String(rid.clone()));
            row.insert("paperId".into(), Value::String(paper_id.clone()));
            row.insert("studentId".into(), Value::String(student_id.clone()));
            row.insert("teacherId".into(), Value::String(user.profile_id.clone()));
            row.insert("scoreMode".into(), Value::String(mode.clone()));
            row.insert("score".into(), Value::String(score.to_string()));
            row.insert("remark".into(), Value::String(remark.clone()));
            row.insert("createdAt".into(), Value::String(format_datetime(&now())));
            self.db.insert(&mut tx, meta, &row).await?;
            rid
        };
        let thesis_by_student = self.thesis_paper_by_student().await?;
        if let Some(thesis_id) = thesis_by_student.get(&student_id) {
            self.write_exam_score(&mut tx, thesis_id, &student_id).await?;
        }
        // ---- 审计与返回 ----
        self.audit
            .record_tx(&mut tx, Some(&audit_user(user)), "考试直评分", "考试试卷", Some(&record_id),
                &format!("试卷：{}，学生：{}，评价：{}", paper_id, student_id, mode), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({
            "id": record_id,
            "paperId": paper_id,
            "studentId": student_id,
            "scoreMode": mode,
            "score": score,
            "remark": remark
        }))
    }

    /// 教师端撤销不出卷直评分。
    pub async fn teacher_delete_direct_score(
        &self,
        user: &PortalUser,
        paper_id: &str,
        student_id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        self.teacher_paper_access_or_err(&user.profile_id, paper_id).await?;
        let directs = self.load_direct_scores(Some(paper_id)).await?;
        let Some(record) = directs.iter().find(|d| text(d, "studentId") == student_id) else {
            return Err(ApiError::not_found("直评记录不存在"));
        };
        let mut tx = self.db.begin().await?;
        self.db.delete_by_id(&mut tx, self.meta("disExamDirectScore")?, &text(record, "id")).await?;
        self.audit
            .record_tx(&mut tx, Some(&audit_user(user)), "撤销考试直评分", "考试试卷", Some(paper_id),
                &format!("撤销学生：{}", student_id), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({"deleted": true, "paperId": paper_id, "studentId": student_id}))
    }

    /// 教师端读取答辩判定清单，便于依据试卷得分判断学生是否通过答辩。
    pub async fn teacher_defense_reviews(
        &self,
        user: &PortalUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        if !paper_id.is_empty() {
            self.teacher_paper_access_or_err(&user.profile_id, paper_id).await?;
        }
        // ---- 加载所带学生名单与试卷字典 ----
        let student_ids = self.advised_student_ids(&user.profile_id).await?;
        let papers = self.load_papers(None).await?;
        // ---- 筛选最终评分或远程答辩试卷下的答卷 ----
        let attempts = self.load_attempts(if paper_id.is_empty() { None } else { Some(paper_id) }).await?
            .into_iter()
            .filter(|a| student_ids.contains(&text(a, "studentId")))
            .filter(|a| {
                papers.iter().find(|p| text(p, "id") == text(a, "paperId")).is_some_and(|p| {
                    bool_col(p, "useForFinalScore", false) || text(p, "examMode") == "REMOTE_DEFENSE"
                })
            })
            .collect::<Vec<_>>();
        // ---- 归一化百分制得分并组装答辩判定清单 ----
        let students = self.name_map("disStudent", "name").await;
        let rows = attempts.iter().map(|a| {
            let sid = text(a, "studentId");
            let pid = text(a, "paperId");
            let paper = papers.iter().find(|p| text(p, "id") == pid);
            let full = paper.and_then(|p| decimal_of(p, "totalScore")).unwrap_or(Decimal::ZERO);
            let raw = decimal_of(a, "totalScore").unwrap_or(Decimal::ZERO);
            let normalized = if full > Decimal::ZERO {
                (raw * Decimal::from(100) / full)
                    .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
                    .min(Decimal::from(100))
            } else { Decimal::ZERO };
            json!({
                "attemptId": text(a, "id"),
                "paperId": pid,
                "paperTitle": paper.map(|p| text(p, "title")).unwrap_or_default(),
                "examMode": paper.map(|p| text(p, "examMode")).unwrap_or_default(),
                "studentId": sid,
                "studentName": students.get(&sid).cloned().unwrap_or_default(),
                "rawScore": raw,
                "fullScore": full,
                "examScore": normalized,
                "defenseResult": text(a, "defenseResult"),
                "defenseRemark": text(a, "defenseRemark"),
                "submittedAt": text(a, "submittedAt")
            })
        }).collect::<Vec<_>>();
        Ok(json!({"reviews": rows}))
    }

    /// 答辩老师依据试卷得分判定学生是否通过答辩，可选同步写入答辩成绩。
    pub async fn teacher_defense_review(
        &self,
        user: &PortalUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 参数归属与试卷用途校验 ----
        require_portal(user, "teacher")?;
        let attempt_id = text(body, "attemptId");
        let passed = bool_col(body, "passed", false);
        let remark = text(body, "remark");
        let apply_defense_score = bool_col(body, "applyDefenseScore", false);
        if attempt_id.is_empty() {
            return Err(ApiError::bad_request("请选择要判定的答卷"));
        }
        if remark.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("答辩评语最长 255 个字符"));
        }
        let a_meta = self.meta("disExamAttempt")?;
        let attempt = self.db.find_by_id(a_meta, &attempt_id).await?
            .ok_or_else(|| ApiError::not_found("答卷记录不存在"))?;
        let paper_id = text(&attempt, "paperId");
        let paper = self.find_paper(&paper_id).await?;
        self.teacher_paper_access_or_err(&user.profile_id, &paper_id).await?;
        if !bool_col(&paper, "useForFinalScore", false) && text(&paper, "examMode") != "REMOTE_DEFENSE" {
            return Err(ApiError::bad_request("该试卷不用于答辩判定"));
        }
        let sid = text(&attempt, "studentId");
        if !self.advised_student_ids(&user.profile_id).await?.contains(&sid) {
            return Err(ApiError::forbidden("只能判定所带学生的答辩"));
        }
        let full = decimal_of(&paper, "totalScore").unwrap_or(Decimal::ZERO);
        let raw = decimal_of(&attempt, "totalScore").unwrap_or(Decimal::ZERO);
        let exam_score = if full > Decimal::ZERO {
            (raw * Decimal::from(100) / full)
                .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
                .min(Decimal::from(100))
        } else { Decimal::ZERO };
        // ---- 事务内写入答辩判定及可选答辩成绩 ----
        let result = if passed { "PASSED" } else { "FAILED" };
        let mut tx = self.db.begin().await?;
        let mut row = Map::new();
        row.insert("defenseResult".into(), Value::String(result.to_string()));
        row.insert("defenseRemark".into(), Value::String(remark.clone()));
        self.db.update(&mut tx, a_meta, &attempt_id, &row).await?;
        let mut defense_written = false;
        if apply_defense_score && passed {
            let thesis_by_student = self.thesis_paper_by_student().await?;
            if let Some(thesis_id) = thesis_by_student.get(&sid) {
                let score_meta = self.meta("disScore")?;
                let mut score_row = Map::new();
                score_row.insert("defenseScore".into(), Value::String(exam_score.to_string()));
                let existing = self.db.find_by_id_tx(&mut tx, score_meta, thesis_id).await?;
                if let Some(existing) = existing {
                    self.db.update(&mut tx, score_meta, thesis_id, &score_row).await?;
                    if text(&existing, "status").is_empty() {
                        let mut st = Map::new();
                        st.insert("status".into(), Value::String("PENDING".into()));
                        self.db.update(&mut tx, score_meta, thesis_id, &st).await?;
                    }
                } else {
                    let mut created = score_row;
                    created.insert("paperId".into(), Value::String(thesis_id.clone()));
                    created.insert("status".into(), Value::String("PENDING".into()));
                    self.db.insert(&mut tx, score_meta, &created).await?;
                }
                self.dissertation
                    .recompute_score_on(&mut tx, thesis_id)
                    .await?;
                defense_written = true;
            }
        }
        // ---- 审计与返回 ----
        self.audit
            .record_tx(&mut tx, Some(&audit_user(user)), "答辩判定", "考试试卷", Some(&attempt_id),
                &format!("结果：{}，试卷得分：{}，评语：{}", result, exam_score, remark), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({
            "attemptId": attempt_id,
            "studentId": sid,
            "defenseResult": result,
            "defenseRemark": remark,
            "examScore": exam_score,
            "defenseScoreWritten": defense_written
        }))
    }

    // ---- 学生端 ----

    /// 学生端读取可见试卷与本人作答状态；仅列出启用试卷，按 audience、教师分享与直评记录收敛。
    pub async fn student_papers(&self, user: &PortalUser) -> Result<Value, ApiError> {
        require_portal(user, "student")?;
        let visible = self.student_visible_papers(&user.profile_id).await?;
        let attempts = self.load_attempts_by_student(&user.profile_id).await?;
        let list = visible
            .iter()
            .map(|row| {
                let pid = text(row, "id");
                let mine = attempts.iter().find(|a| text(a, "paperId") == pid);
                json!({
                    "id": pid,
                    "title": text(row, "title"),
                    "description": text(row, "description"),
                    "totalScore": decimal_of(row, "totalScore"),
                    "passScore": decimal_of(row, "passScore"),
                    "showAnswerAfterSubmit": bool_col(row, "showAnswerAfterSubmit", false),
                    "useForFinalScore": bool_col(row, "useForFinalScore", false),
                    "examMode": text(row, "examMode"),
                    "timeLimitMinutes": int_of(row, "timeLimitMinutes", 0),
                    "startAt": text(row, "startAt"),
                    "endAt": text(row, "endAt"),
                    "scoreRatio": decimal_of(row, "scoreRatio").unwrap_or(Decimal::from(100)),
                    "retakeOfPaperId": text(row, "retakeOfPaperId"),
                    "retakeRatio": decimal_of(row, "retakeRatio").unwrap_or(Decimal::ONE),
                    "submitted": mine.is_some(),
                    "myScore": mine.and_then(|a| decimal_of(a, "totalScore")),
                    "submittedAt": mine.map(|a| text(a, "submittedAt"))
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"papers": list}))
    }

    /// 学生端读取试卷详情；交卷前一律隐藏答案，交卷后按 showAnswerAfterSubmit 决定展示，
    /// 首次打开未交卷试卷会建立计时会话。
    pub async fn student_paper(
        &self,
        user: &PortalUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        require_portal(user, "student")?;
        let paper = self.student_visible_paper(&user.profile_id, paper_id).await?;
        // ---- 查找本人答卷，首次打开未交卷试卷时建立计时会话 ----
        let mine = self.load_attempts_by_student(&user.profile_id).await?
            .into_iter()
            .find(|a| text(a, "paperId") == paper_id);
        let started_at = if mine.is_none() {
            check_open_window(&paper)?;
            self.ensure_session(paper_id, &user.profile_id).await?
        } else {
            String::new()
        };
        // ---- 按交卷后查看答案开关过滤试题与作答明细 ----
        let questions = self.load_questions(Some(paper_id), true).await?;
        let show_answers = mine.is_some() && bool_col(&paper, "showAnswerAfterSubmit", false);
        let safe_questions: Vec<Value> = questions
            .iter()
            .map(|q| sanitize_question_for_student(q, show_answers))
            .collect();
        let my_answers: Value = match &mine {
            Some(attempt) if show_answers => Value::Array(self.student_answer_details(attempt, &questions).await),
            _ => Value::Null,
        };
        // ---- 组装试卷详情、限时状态与作答结果 ----
        Ok(json!({
            "paper": json!({
                "id": text(&paper, "id"),
                "title": text(&paper, "title"),
                "description": text(&paper, "description"),
                "totalScore": decimal_of(&paper, "totalScore"),
                "passScore": decimal_of(&paper, "passScore"),
                "showAnswerAfterSubmit": bool_col(&paper, "showAnswerAfterSubmit", false),
                "useForFinalScore": bool_col(&paper, "useForFinalScore", false),
                "examMode": text(&paper, "examMode"),
                "timeLimitMinutes": int_of(&paper, "timeLimitMinutes", 0),
                "startAt": text(&paper, "startAt"),
                "endAt": text(&paper, "endAt"),
                "scoreRatio": decimal_of(&paper, "scoreRatio").unwrap_or(Decimal::from(100)),
                "retakeOfPaperId": text(&paper, "retakeOfPaperId"),
                "retakeRatio": decimal_of(&paper, "retakeRatio").unwrap_or(Decimal::ONE),
                "startedAt": started_at,
                "remainingSeconds": remaining_seconds(&paper, &started_at),
                "expired": remaining_seconds(&paper, &started_at) == Some(0)
            }),
            "questions": safe_questions,
            "submitted": mine.is_some(),
            "myResult": mine.map(|a| json!({
                "id": text(&a, "id"),
                "totalScore": decimal_of(&a, "totalScore"),
                "passed": self.is_passed(&a, &paper),
                "submittedAt": text(&a, "submittedAt"),
                "showAnswers": show_answers
            })).unwrap_or(Value::Null),
            "myAnswers": my_answers
        }))
    }

    /// 学生端提交答卷；允许空答且客观题由服务端按正确答案集合精确判分，主观题答案最长 255 字，
    /// 限时超时不拒绝交卷而是标记强制提交，初始总分仅含客观分，每人每卷仅可提交一次。
    pub async fn student_submit(
        &self,
        user: &PortalUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 可见性、开放窗口、计时会话与超时强制提交判定 ----
        require_portal(user, "student")?;
        let paper_id = text(body, "paperId");
        let paper = self.student_visible_paper(&user.profile_id, &paper_id).await?;
        check_open_window(&paper)?;
        let started_at = self.ensure_session(&paper_id, &user.profile_id).await?;
        let limit_minutes = int_of(&paper, "timeLimitMinutes", 0);
        let mut forced_submit = false;
        if limit_minutes > 0 {
            if let Some(start) = parse_datetime_str(&started_at) {
                if (now() - start).num_minutes() >= limit_minutes {
                    // 超时不拒绝交卷，改为强制提交当前答案并由服务端判分。
                    forced_submit = true;
                }
            }
        }
        let questions = self.load_questions(Some(&paper_id), true).await?;
        if questions.is_empty() {
            return Err(ApiError::bad_request("该试卷尚未配置试题"));
        }
        // ---- 作答去重、试题合法性校验与客观题判分 ----
        let answers_input = body
            .get("answers")
            .and_then(Value::as_array)
            .ok_or_else(|| ApiError::bad_request("请提交作答列表，未作答题可留空"))?;
        let mut input_map: BTreeMap<String, &Value> = BTreeMap::new();
        for item in answers_input {
            let qid = item.get("questionId").and_then(Value::as_str).unwrap_or("").trim();
            if qid.is_empty() || input_map.insert(qid.to_string(), item).is_some() {
                return Err(ApiError::bad_request("作答中包含无效或重复的试题编号"));
            }
        }
        for qid in input_map.keys() {
            if !questions.iter().any(|q| text_of_obj(q, "id") == *qid) {
                return Err(ApiError::bad_request("作答中包含不存在或已停用的试题"));
            }
        }
        let show_answers = bool_col(&paper, "showAnswerAfterSubmit", false);
        let mut rows: Vec<(String, String, String, Decimal, bool, Decimal)> = Vec::new();
        let mut objective_sum = Decimal::ZERO;
        for question in &questions {
            let qid = text_of_obj(question, "id");
            let kind = text_of_obj(question, "kind");
            let q_score = decimal_of_obj(question, "score").unwrap_or(Decimal::ZERO);
            let input = input_map.get(&qid);
            let mut selected = Vec::new();
            let mut text_answer = String::new();
            let mut score = Decimal::ZERO;
            let mut correct = false;
            match kind.as_str() {
                "SINGLE" | "MULTI" => {
                    let picked = input
                        .and_then(|v| v.get("optionIds"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter().filter_map(Value::as_str).map(str::trim)
                                .filter(|s| !s.is_empty()).map(str::to_string).collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let unique: BTreeSet<String> = picked.iter().cloned().collect();
                    if unique.len() != picked.len() {
                        return Err(ApiError::bad_request("选项不能重复选择"));
                    }
                    let options = question.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
                    let valid: Vec<&Value> = options.iter()
                        .filter(|opt| picked.contains(&text_of_obj(opt, "id")))
                        .collect();
                    if valid.len() != picked.len() {
                        return Err(ApiError::bad_request("所选选项不属于该试题"));
                    }
                    if kind == "SINGLE" && valid.len() > 1 {
                        return Err(ApiError::bad_request("单选题只能选择一个选项"));
                    }
                    let expected: BTreeSet<String> = options.iter()
                        .filter(|opt| bool_col_obj(opt, "isCorrect", false))
                        .map(|opt| text_of_obj(opt, "id"))
                        .filter(|s| !s.is_empty())
                        .collect();
                    // 允许不选：空答得 0 分；所选集合与正确答案完全一致才得分。
                    if !unique.is_empty() && unique == expected {
                        score = q_score;
                        correct = true;
                        objective_sum += score;
                    }
                    selected = picked;
                }
                "TEXT" => {
                    let value = input
                        .and_then(|v| v.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if value.chars().count() > MAX_TEXT_LEN {
                        return Err(ApiError::bad_request("主观题答案最长 255 个字符"));
                    }
                    text_answer = value;
                }
                _ => {}
            }
            rows.push((qid, selected.join(","), text_answer, score, correct, q_score));
        }

        // ---- 重复提交检查 ----
        let attempt_meta = self.meta("disExamAttempt")?;
        let answer_meta = self.meta("disExamAnswer")?;
        let mut dup = Query::of(attempt_meta);
        dup.where_eq("paperId", SqlValue::Str(paper_id.clone()));
        dup.where_eq("studentId", SqlValue::Str(user.profile_id.clone()));
        if !self.db.select_all(&dup).await?.is_empty() {
            return Err(ApiError::conflict("您已提交过这份试卷，不能重复作答"));
        }
        // ---- 事务内写入答卷与作答明细并清理计时会话 ----
        let attempt_id = uuid::Uuid::new_v4().to_string();
        let submitted_at = format_datetime(&now());
        let mut tx = self.db.begin().await?;
        let mut attempt_row = Map::new();
        attempt_row.insert("id".into(), Value::String(attempt_id.clone()));
        attempt_row.insert("paperId".into(), Value::String(paper_id.clone()));
        attempt_row.insert("studentId".into(), Value::String(user.profile_id.clone()));
        attempt_row.insert("objectiveScore".into(), Value::String(objective_sum.to_string()));
        attempt_row.insert("totalScore".into(), Value::String(objective_sum.to_string()));
        attempt_row.insert("submittedAt".into(), Value::String(submitted_at.clone()));
        self.db.insert(&mut tx, attempt_meta, &attempt_row).await?;
        let mut details = Vec::new();
        for (qid, selected, text_answer, score, correct, max_score) in rows {
            let answer_id = uuid::Uuid::new_v4().to_string();
            let mut row = Map::new();
            row.insert("id".into(), Value::String(answer_id.clone()));
            row.insert("attemptId".into(), Value::String(attempt_id.clone()));
            row.insert("questionId".into(), Value::String(qid.clone()));
            row.insert("selectedOptions".into(), Value::String(selected));
            row.insert("textAnswer".into(), Value::String(text_answer));
            row.insert("score".into(), Value::String(score.to_string()));
            row.insert("correct".into(), Value::Bool(correct));
            self.db.insert(&mut tx, answer_meta, &row).await?;
            if show_answers {
                details.push(json!({
                    "questionId": qid, "score": score, "maxScore": max_score, "correct": correct
                }));
            }
        }
        let mut del_session = Query::of(self.meta("disExamSession")?);
        del_session.where_eq("paperId", SqlValue::Str(paper_id.clone()));
        del_session.where_eq("studentId", SqlValue::Str(user.profile_id.clone()));
        del_session.set_dialect(self.db.dialect());
        self.db.execute_on(&mut tx, &del_session.build_delete()).await?;
        self.audit
            .record_tx(&mut tx, Some(&audit_user(user)), "提交试卷", "考试试卷", Some(&attempt_id),
                &format!("试卷：{}，客观得分：{}{}", paper_id, objective_sum,
                    if forced_submit { "，超时强制提交" } else { "" }), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        // ---- 组装成绩与答案展示结果 ----
        let full_score = decimal_of(&paper, "totalScore").unwrap_or(Decimal::ZERO);
        Ok(json!({
            "id": attempt_id,
            "paperId": paper_id,
            "objectiveScore": objective_sum,
            "totalScore": objective_sum,
            "fullScore": full_score,
            "passed": objective_sum >= decimal_of(&paper, "passScore").unwrap_or(Decimal::ZERO),
            "submittedAt": submitted_at,
            "showAnswers": show_answers,
            "forcedSubmit": forced_submit,
            "details": details
        }))
    }

    // ---- 内部：试卷创建、修改与删除 ----

    /// 管理端或教师端共用的试卷保存逻辑；教师侧强制校验出题/编辑权限，出题教师来自登录态。
    #[allow(clippy::too_many_arguments)]
    async fn save_paper(
        &self,
        owner_teacher_id: Option<&str>,
        _admin: Option<&LoginUser>,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 参数解析与业务口径校验 ----
        let id = text(body, "id");
        let title = text(body, "title");
        let description = text(body, "description");
        let pass_score = parse_decimal(body.get("passScore"), "及格线")?;
        let enabled = bool_col(body, "enabled", true);
        let audience = {
            let raw = text(body, "audience").to_ascii_uppercase();
            if raw.is_empty() {
                if owner_teacher_id.is_some() { "ADVISED" } else { "ALL" }.to_string()
            } else {
                raw
            }
        };
        if audience != "ADVISED" && audience != "ALL" {
            return Err(ApiError::bad_request("作答范围仅支持所带学生或全部学生"));
        }
        let show_answer_after_submit = bool_col(body, "showAnswerAfterSubmit", false);
        let use_for_final_score = bool_col(body, "useForFinalScore", false);
        let exam_mode = {
            let raw = text(body, "examMode").to_ascii_uppercase();
            if raw.is_empty() { "NORMAL".to_string() } else { raw }
        };
        if exam_mode != "NORMAL" && exam_mode != "REMOTE_DEFENSE" {
            return Err(ApiError::bad_request("试卷用途仅支持普通测验或远程答辩"));
        }
        let target_student_id = text(body, "targetStudentId");
        let time_limit_minutes = int_of(body, "timeLimitMinutes", 0).clamp(0, 600) as i32;
        let start_at = text(body, "startAt");
        let end_at = text(body, "endAt");
        if !start_at.is_empty() && parse_datetime_str(&start_at).is_none() {
            return Err(ApiError::bad_request("开放开始时间格式不正确，请使用年-月-日 时:分:秒"));
        }
        if !end_at.is_empty() && parse_datetime_str(&end_at).is_none() {
            return Err(ApiError::bad_request("开放截止时间格式不正确，请使用年-月-日 时:分:秒"));
        }
        if !start_at.is_empty() && !end_at.is_empty() && start_at > end_at {
            return Err(ApiError::bad_request("开放开始时间不能晚于截止时间"));
        }
        if exam_mode == "REMOTE_DEFENSE" {
            if target_student_id.is_empty() {
                return Err(ApiError::bad_request("远程答辩试卷需要指定学生"));
            }
            if self.db.find_by_id(self.meta("disStudent")?, &target_student_id).await?.is_none() {
                return Err(ApiError::not_found("指定的学生不存在"));
            }
            if let Some(tid) = owner_teacher_id {
                if !self.advised_student_ids(tid).await?.contains(&target_student_id) {
                    return Err(ApiError::forbidden("只能给所带学生出远程答辩试卷"));
                }
            }
        }
        if title.is_empty() || title.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("试卷名称不能为空且最长 255 个字符"));
        }
        if description.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("试卷说明最长 255 个字符"));
        }
        if pass_score < Decimal::ZERO || pass_score > Decimal::from(1000) {
            return Err(ApiError::bad_request("及格线需在 0 至 1000 之间"));
        }
        let score_ratio = match body.get("scoreRatio") {
            Some(v) => parse_decimal(Some(v), "占分数比例")?,
            None => Decimal::from(100),
        };
        if score_ratio < Decimal::ZERO || score_ratio > Decimal::from(100) {
            return Err(ApiError::bad_request("试卷占分数比例需在 0 至 100 之间"));
        }
        let retake_of_paper_id = text(body, "retakeOfPaperId");
        let retake_ratio = match body.get("retakeRatio") {
            Some(v) => parse_decimal(Some(v), "补考折算比例")?,
            None => Decimal::ONE,
        };
        if retake_ratio < Decimal::ZERO || retake_ratio > Decimal::ONE {
            return Err(ApiError::bad_request("补考折算比例需在 0 至 1 之间"));
        }
        if !retake_of_paper_id.is_empty() {
            if retake_of_paper_id == id {
                return Err(ApiError::bad_request("补考试卷不能关联自身"));
            }
            let original = self.find_paper(&retake_of_paper_id).await?;
            if !text(&original, "retakeOfPaperId").is_empty() {
                return Err(ApiError::bad_request("补考试卷不能再作为其他补考试卷的原试卷"));
            }
        }
        // ---- 新增试卷分支 ----
        let meta = self.meta("disExamPaper")?;
        let paper_id = if id.is_empty() {
            let new_id = uuid::Uuid::new_v4().to_string();
            let mut row = Map::new();
            row.insert("id".into(), Value::String(new_id.clone()));
            row.insert("title".into(), Value::String(title.clone()));
            row.insert("description".into(), Value::String(description.clone()));
            row.insert("totalScore".into(), Value::String("0".into()));
            row.insert("passScore".into(), Value::String(pass_score.to_string()));
            row.insert("enabled".into(), Value::Bool(enabled));
            row.insert("createdAt".into(), Value::String(format_datetime(&now())));
            row.insert("ownerTeacherId".into(), Value::String(owner_teacher_id.unwrap_or("").to_string()));
            row.insert("audience".into(), Value::String(audience.clone()));
            row.insert("showAnswerAfterSubmit".into(), Value::Bool(show_answer_after_submit));
            row.insert("useForFinalScore".into(), Value::Bool(use_for_final_score));
            row.insert("examMode".into(), Value::String(exam_mode.clone()));
            row.insert("targetStudentId".into(), Value::String(target_student_id.clone()));
            row.insert("timeLimitMinutes".into(), Value::Number(time_limit_minutes.into()));
            row.insert("startAt".into(), Value::String(start_at.clone()));
            row.insert("endAt".into(), Value::String(end_at.clone()));
            row.insert("scoreRatio".into(), Value::String(score_ratio.to_string()));
            row.insert("retakeOfPaperId".into(), Value::String(retake_of_paper_id.clone()));
            row.insert("retakeRatio".into(), Value::String(retake_ratio.to_string()));
            let mut tx = self.db.begin().await?;
            self.db.insert(&mut tx, meta, &row).await?;
            if let Some(user) = _admin {
                self.audit
                    .record_tx(&mut tx, Some(user), "新增试卷", "考试试卷", Some(&new_id), &title, 0, true, ip)
                    .await;
            } else if let Some(user) = owner_teacher_id {
                self.audit
                    .record_tx(&mut tx, Some(&audit_teacher(user)), "教师新增试卷", "考试试卷", Some(&new_id), &title, 0, true, ip)
                    .await;
            }
            tx.commit().await.map_err(commit_err)?;
            new_id
        // ---- 修改试卷与编辑权限分支 ----
        } else {
            let access = match owner_teacher_id {
                Some(tid) => self.teacher_paper_access_or_err(tid, &id).await?,
                None => PaperAccess { owner: true, can_edit: true, can_view: true },
            };
            if !access.can_edit {
                return Err(ApiError::forbidden("该试卷仅允许出题教师或有编辑授权的老师修改"));
            }
            let mut row = Map::new();
            row.insert("title".into(), Value::String(title.clone()));
            row.insert("description".into(), Value::String(description.clone()));
            row.insert("passScore".into(), Value::String(pass_score.to_string()));
            row.insert("enabled".into(), Value::Bool(enabled));
            row.insert("audience".into(), Value::String(audience.clone()));
            row.insert("showAnswerAfterSubmit".into(), Value::Bool(show_answer_after_submit));
            row.insert("useForFinalScore".into(), Value::Bool(use_for_final_score));
            row.insert("examMode".into(), Value::String(exam_mode.clone()));
            row.insert("targetStudentId".into(), Value::String(target_student_id.clone()));
            row.insert("timeLimitMinutes".into(), Value::Number(time_limit_minutes.into()));
            row.insert("startAt".into(), Value::String(start_at.clone()));
            row.insert("endAt".into(), Value::String(end_at.clone()));
            row.insert("scoreRatio".into(), Value::String(score_ratio.to_string()));
            row.insert("retakeOfPaperId".into(), Value::String(retake_of_paper_id.clone()));
            row.insert("retakeRatio".into(), Value::String(retake_ratio.to_string()));
            let mut tx = self.db.begin().await?;
            self.db.update(&mut tx, meta, &id, &row).await?;
            if let Some(user) = _admin {
                self.audit
                    .record_tx(&mut tx, Some(user), "修改试卷", "考试试卷", Some(&id), &title, 0, true, ip)
                    .await;
            } else if let Some(tid) = owner_teacher_id {
                self.audit
                    .record_tx(&mut tx, Some(&audit_teacher(tid)), "教师修改试卷", "考试试卷", Some(&id), &title, 0, true, ip)
                    .await;
            }
            tx.commit().await.map_err(commit_err)?;
            id.clone()
        };
        // ---- 组装返回 ----
        Ok(json!({
            "id": paper_id,
            "title": title,
            "passScore": pass_score,
            "audience": audience,
            "showAnswerAfterSubmit": show_answer_after_submit,
            "useForFinalScore": use_for_final_score,
            "examMode": exam_mode,
            "targetStudentId": target_student_id,
            "timeLimitMinutes": time_limit_minutes,
            "startAt": start_at,
            "endAt": end_at,
            "scoreRatio": score_ratio,
            "retakeOfPaperId": retake_of_paper_id,
            "retakeRatio": retake_ratio
        }))
    }

    /// 删除试卷及其试题、选项和分享记录；已有作答时禁止删除，教师侧仅出题教师可删。
    async fn delete_paper(
        &self,
        id: &str,
        admin: Option<&LoginUser>,
        teacher_id: Option<&str>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        if id.is_empty() {
            return Err(ApiError::bad_request("试卷编号不能为空"));
        }
        let paper = self.find_paper(id).await?;
        // ---- 出题教师归属与无作答记录校验 ----
        if let Some(tid) = teacher_id {
            if text(&paper, "ownerTeacherId") != tid {
                return Err(ApiError::forbidden("只有出题教师可以删除试卷"));
            }
        }
        if !self.load_attempts(Some(id)).await?.is_empty() {
            return Err(ApiError::conflict("该试卷已有作答记录，不能删除，可改为关闭开放"));
        }
        // ---- 收集待删除试题编号 ----
        let questions = self.load_questions(Some(id), false).await?;
        let qids: Vec<String> = questions.iter().map(|q| text_of_obj(q, "id")).collect();
        // ---- 事务内依次删除选项、试题、分享与试卷 ----
        let mut tx = self.db.begin().await?;
        let opt_meta = self.meta("disExamOption")?;
        if !qids.is_empty() {
            let mut del_opts = Query::of(opt_meta);
            del_opts.in_values("questionId", qids.into_iter().map(SqlValue::Str).collect());
            del_opts.set_dialect(self.db.dialect());
            self.db.execute_on(&mut tx, &del_opts.build_delete()).await?;
        }
        let q_meta = self.meta("disExamQuestion")?;
        let mut del_q = Query::of(q_meta);
        del_q.where_eq("paperId", SqlValue::Str(id.to_string()));
        del_q.set_dialect(self.db.dialect());
        self.db.execute_on(&mut tx, &del_q.build_delete()).await?;
        let mut del_shares = Query::of(self.meta("disExamShare")?);
        del_shares.where_eq("paperId", SqlValue::Str(id.to_string()));
        del_shares.set_dialect(self.db.dialect());
        self.db.execute_on(&mut tx, &del_shares.build_delete()).await?;
        self.db.delete_by_id(&mut tx, self.meta("disExamPaper")?, id).await?;
        // ---- 按管理端或教师端写入审计并提交事务 ----
        if let Some(user) = admin {
            self.audit
                .record_tx(&mut tx, Some(user), "删除试卷", "考试试卷", Some(id), "删除未作答试卷", 0, true, ip)
                .await;
        } else if let Some(tid) = teacher_id {
            self.audit
                .record_tx(&mut tx, Some(&audit_teacher(tid)), "教师删除试卷", "考试试卷", Some(id), "删除未作答试卷", 0, true, ip)
                .await;
        }
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({"deleted": true, "id": id}))
    }

    // ---- 内部：试题创建、修改与删除 ----

    /// 管理端或教师端共用的试题保存逻辑；选项整体替换，已有作答的试卷禁止新增题、已有作答的题禁止改题型。
    async fn save_question(
        &self,
        admin: Option<&LoginUser>,
        teacher_id: Option<&str>,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 权限、试卷状态与题目参数校验 ----
        let id = text(body, "id");
        let paper_id = text(body, "paperId");
        let title = text(body, "title");
        let kind = text(body, "kind").to_ascii_uppercase();
        let score = parse_decimal(body.get("score"), "试题分值")?;
        let sort_no = int_of(body, "sortNo", 0).clamp(0, 100000) as i32;
        let enabled = bool_col(body, "enabled", true);
        let standard_answer = text(body, "standardAnswer");
        if paper_id.is_empty() {
            return Err(ApiError::bad_request("请先选择所属试卷"));
        }
        if let Some(tid) = teacher_id {
            let access = self.teacher_paper_access_or_err(tid, &paper_id).await?;
            if !access.can_edit {
                return Err(ApiError::forbidden("该试卷仅允许出题教师或有编辑授权的老师修改试题"));
            }
        }
        let paper = self.find_paper(&paper_id).await?;
        if !self.load_attempts(Some(&paper_id)).await?.is_empty() && id.is_empty() {
            return Err(ApiError::conflict("该试卷已有作答记录，不能新增试题，可另建试卷"));
        }
        if title.is_empty() || title.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("题干不能为空且最长 255 个字符"));
        }
        if !matches!(kind.as_str(), "SINGLE" | "MULTI" | "TEXT") {
            return Err(ApiError::bad_request("题型仅支持单选、多选或主观题"));
        }
        if score <= Decimal::ZERO || score > Decimal::from(100) {
            return Err(ApiError::bad_request("试题分值需在 0 至 100 之间"));
        }
        if standard_answer.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("参考答案最长 255 个字符"));
        }
        let options = parse_exam_options(&kind, body.get("options"))?;
        // ---- 事务内写入题目、整体替换选项并重算总分 ----
        let q_meta = self.meta("disExamQuestion")?;
        let o_meta = self.meta("disExamOption")?;
        let mut tx = self.db.begin().await?;
        let question_id = if id.is_empty() {
            let new_id = uuid::Uuid::new_v4().to_string();
            let mut row = Map::new();
            row.insert("id".into(), Value::String(new_id.clone()));
            row.insert("paperId".into(), Value::String(paper_id.clone()));
            row.insert("title".into(), Value::String(title.clone()));
            row.insert("kind".into(), Value::String(kind.clone()));
            row.insert("score".into(), Value::String(score.to_string()));
            row.insert("sortNo".into(), Value::Number(sort_no.into()));
            row.insert("enabled".into(), Value::Bool(enabled));
            row.insert("standardAnswer".into(), Value::String(standard_answer.clone()));
            self.db.insert(&mut tx, q_meta, &row).await?;
            new_id
        } else {
            let existing = self.db.find_by_id_tx(&mut tx, q_meta, &id).await?
                .ok_or_else(|| ApiError::not_found("试题不存在"))?;
            if text(&existing, "paperId") != paper_id {
                return Err(ApiError::bad_request("不能跨试卷修改试题"));
            }
            let target_pid = text(&existing, "paperId");
            if let Some(tid) = teacher_id {
                let access = self.teacher_paper_access_or_err(tid, &target_pid).await?;
                if !access.can_edit {
                    return Err(ApiError::forbidden("该试卷仅允许出题教师或有编辑授权的老师修改试题"));
                }
            }
            if text(&existing, "kind") != kind && !self.answers_of_question(&id).await?.is_empty() {
                return Err(ApiError::conflict("该试题已有作答，不能修改题型"));
            }
            let mut row = Map::new();
            row.insert("title".into(), Value::String(title.clone()));
            row.insert("kind".into(), Value::String(kind.clone()));
            row.insert("score".into(), Value::String(score.to_string()));
            row.insert("sortNo".into(), Value::Number(sort_no.into()));
            row.insert("enabled".into(), Value::Bool(enabled));
            row.insert("standardAnswer".into(), Value::String(standard_answer.clone()));
            self.db.update(&mut tx, q_meta, &id, &row).await?;
            let mut del = Query::of(o_meta);
            del.where_eq("questionId", SqlValue::Str(id.clone()));
            del.set_dialect(self.db.dialect());
            self.db.execute_on(&mut tx, &del.build_delete()).await?;
            id.clone()
        };
        for (index, (label, is_correct)) in options.iter().enumerate() {
            let mut row = Map::new();
            row.insert("id".into(), Value::String(uuid::Uuid::new_v4().to_string()));
            row.insert("questionId".into(), Value::String(question_id.clone()));
            row.insert("label".into(), Value::String(label.clone()));
            row.insert("isCorrect".into(), Value::Bool(*is_correct));
            row.insert("sortNo".into(), Value::Number((index as i32).into()));
            self.db.insert(&mut tx, o_meta, &row).await?;
        }
        self.recompute_paper_total_on(&mut tx, &paper_id).await?;
        // ---- 审计与提交 ----
        let actor = admin.map(|u| u.id.clone())
            .or_else(|| teacher_id.map(|s| s.to_string()))
            .unwrap_or_default();
        let audit_name = if admin.is_some() { "保存考试试题" } else { "教师保存考试试题" };
        self.audit
            .record_tx(&mut tx, Some(&audit_identity(&actor)),
                audit_name, "考试试卷", Some(&question_id),
                &format!("试卷：{}，题型：{}，分值：{}", text(&paper, "title"), kind, score), 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({"id": question_id, "paperId": paper_id, "title": title, "kind": kind, "score": score}))
    }

    /// 删除试题及其选项并重算试卷总分；已有作答时禁止删除，可改为停用。
    async fn delete_question(
        &self,
        id: &str,
        admin: Option<&LoginUser>,
        teacher_id: Option<&str>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let q_meta = self.meta("disExamQuestion")?;
        let existing = self.db.find_by_id(q_meta, id).await?
            .ok_or_else(|| ApiError::not_found("试题不存在"))?;
        let paper_id = text(&existing, "paperId");
        if let Some(tid) = teacher_id {
            let access = self.teacher_paper_access_or_err(tid, &paper_id).await?;
            if !access.can_edit {
                return Err(ApiError::forbidden("该试卷仅允许出题教师或有编辑授权的老师删除试题"));
            }
        }
        if !self.answers_of_question(id).await?.is_empty() {
            return Err(ApiError::conflict("该试题已有作答，不能删除，可改为停用"));
        }
        let mut tx = self.db.begin().await?;
        let mut del_opts = Query::of(self.meta("disExamOption")?);
        del_opts.where_eq("questionId", SqlValue::Str(id.to_string()));
        del_opts.set_dialect(self.db.dialect());
        self.db.execute_on(&mut tx, &del_opts.build_delete()).await?;
        self.db.delete_by_id(&mut tx, q_meta, id).await?;
        self.recompute_paper_total_on(&mut tx, &paper_id).await?;
        let actor = admin.map(|u| u.id.clone())
            .or_else(|| teacher_id.map(|s| s.to_string()))
            .unwrap_or_default();
        let audit_name = if admin.is_some() { "删除考试试题" } else { "教师删除考试试题" };
        self.audit
            .record_tx(&mut tx, Some(&audit_identity(&actor)),
                audit_name, "考试试卷", Some(id), &paper_id, 0, true, ip)
            .await;
        tx.commit().await.map_err(commit_err)?;
        Ok(json!({"deleted": true, "id": id}))
    }

    // ---- 内部读取与权限判定 ----

    /// 按主键读取试卷，空编号或不存在时返回对应业务错误。
    async fn find_paper(&self, paper_id: &str) -> Result<Map<String, Value>, ApiError> {
        if paper_id.is_empty() {
            return Err(ApiError::bad_request("请先选择试卷"));
        }
        self.db.find_by_id(self.meta("disExamPaper")?, paper_id).await?
            .ok_or_else(|| ApiError::not_found("试卷不存在"))
    }

    /// 校验教师对试卷的查看权限，无权时抛出需联系出题教师分享的提示。
    async fn teacher_paper_access_or_err(
        &self,
        teacher_id: &str,
        paper_id: &str,
    ) -> Result<PaperAccess, ApiError> {
        let paper = self.find_paper(paper_id).await?;
        let shares = self.load_shares(Some(paper_id)).await?;
        let access = self.teacher_access(teacher_id, &paper, &shares);
        if !access.can_view {
            return Err(ApiError::forbidden("没有该试卷的操作权限，请联系出题教师分享"));
        }
        Ok(access)
    }

    /// 按出题人归属与分享记录判定教师权限：owner 仅出题教师，can_edit 含被授权共同编辑者。
    fn teacher_access(
        &self,
        teacher_id: &str,
        paper: &Map<String, Value>,
        shares: &[Map<String, Value>],
    ) -> PaperAccess {
        let owner = text(paper, "ownerTeacherId") == teacher_id && !teacher_id.is_empty();
        let share = shares.iter().find(|s| {
            text(s, "paperId") == text(paper, "id") && text(s, "teacherId") == teacher_id
        });
        let can_edit = owner || share.is_some_and(|s| bool_col(s, "canEdit", false));
        PaperAccess { owner, can_edit, can_view: owner || share.is_some() }
    }

    /// 按启用状态、直评排除、远程答辩指定学生与 audience/教师分享关系计算学生可见试卷。
    async fn student_visible_papers(
        &self,
        student_id: &str,
    ) -> Result<Vec<Map<String, Value>>, ApiError> {
        let papers = self.load_papers(Some(true)).await?;
        let shares = self.load_shares(None).await?;
        let my_teachers = self.student_teacher_ids(student_id).await?;
        let directs = self.load_direct_scores(None).await?;
        let mut out = Vec::new();
        for paper in papers {
            let pid = text(&paper, "id");
            // 老师选择不出卷并给出满分或零分时，该试卷不向学生开放作答。
            if directs.iter().any(|d| text(d, "paperId") == pid && text(d, "studentId") == student_id) {
                continue;
            }
            // 远程答辩试卷只向指定学生开放。
            if text(&paper, "examMode") == "REMOTE_DEFENSE" {
                if text(&paper, "targetStudentId") == student_id {
                    out.push(paper);
                }
                continue;
            }
            if text(&paper, "audience") == "ALL" {
                out.push(paper);
                continue;
            }
            let owner = text(&paper, "ownerTeacherId");
            if !owner.is_empty() && my_teachers.contains(&owner) {
                out.push(paper);
                continue;
            }
            let shared_to_my_teachers = shares.iter().any(|s| {
                text(s, "paperId") == pid && my_teachers.contains(&text(s, "teacherId"))
            });
            if shared_to_my_teachers {
                out.push(paper);
            }
        }
        Ok(out)
    }

    /// 校验试卷存在于学生可见集合内，否则按未开放作答拒绝。
    async fn student_visible_paper(
        &self,
        student_id: &str,
        paper_id: &str,
    ) -> Result<Map<String, Value>, ApiError> {
        let paper = self.find_paper(paper_id).await?;
        let visible = self.student_visible_papers(student_id).await?
            .iter().any(|p| text(p, "id") == paper_id);
        if !visible {
            return Err(ApiError::forbidden("该试卷未向您开放作答"));
        }
        Ok(paper)
    }

    /// 按创建时间倒序读取试卷，可按 enabled 过滤，最多取 MAX_SCAN 行。
    async fn load_papers(&self, enabled_only: Option<bool>) -> Result<Vec<Map<String, Value>>, ApiError> {
        let mut q = Query::of(self.meta("disExamPaper")?);
        if let Some(flag) = enabled_only {
            q.where_eq("enabled", SqlValue::Bool(flag));
        }
        q.order_by("createdAt", true);
        q.order_by("id", false);
        let mut rows = self.db.select_all(&q).await?;
        rows.truncate(MAX_SCAN as usize);
        Ok(rows)
    }

    /// 只读取启用试题并按排序号升序；with_options 时一次读取选项并按题目分组挂载。
    async fn load_questions(
        &self,
        paper_id: Option<&str>,
        with_options: bool,
    ) -> Result<Vec<Value>, ApiError> {
        let mut q = Query::of(self.meta("disExamQuestion")?);
        if let Some(pid) = paper_id {
            q.where_eq("paperId", SqlValue::Str(pid.to_string()));
        }
        q.where_eq("enabled", SqlValue::Bool(true));
        q.order_by("sortNo", false);
        q.order_by("id", false);
        let rows = self.db.select_all(&q).await?;
        let mut out: Vec<Value> = rows.iter().map(question_json).collect();
        if with_options {
            let mut oq = Query::of(self.meta("disExamOption")?);
            oq.order_by("sortNo", false);
            oq.order_by("id", false);
            let option_rows = self.db.select_all(&oq).await?;
            let mut grouped: BTreeMap<String, Vec<Value>> = BTreeMap::new();
            for row in option_rows {
                let qid = text(&row, "questionId");
                grouped.entry(qid).or_default().push(json!({
                    "id": text(&row, "id"),
                    "label": text(&row, "label"),
                    "isCorrect": bool_col(&row, "isCorrect", false),
                    "sortNo": int_of(&row, "sortNo", 0)
                }));
            }
            for item in &mut out {
                let qid = text_of_obj(item, "id");
                if let Some(map) = item.as_object_mut() {
                    map.insert("options".into(), Value::Array(grouped.remove(&qid).unwrap_or_default()));
                }
            }
        }
        Ok(out)
    }

    /// 按提交时间倒序读取答卷，可按试卷过滤，最多取 MAX_SCAN 行。
    async fn load_attempts(&self, paper_id: Option<&str>) -> Result<Vec<Map<String, Value>>, ApiError> {
        let mut q = Query::of(self.meta("disExamAttempt")?);
        if let Some(pid) = paper_id {
            q.where_eq("paperId", SqlValue::Str(pid.to_string()));
        }
        q.order_by("submittedAt", true);
        let mut rows = self.db.select_all(&q).await?;
        rows.truncate(MAX_SCAN as usize);
        Ok(rows)
    }

    /// 读取某学生全部答卷，用于本人作答状态与重复提交判断，不做条数截断。
    async fn load_attempts_by_student(&self, student_id: &str) -> Result<Vec<Map<String, Value>>, ApiError> {
        let mut q = Query::of(self.meta("disExamAttempt")?);
        q.where_eq("studentId", SqlValue::Str(student_id.to_string()));
        q.order_by("submittedAt", true);
        self.db.select_all(&q).await
    }

    /// 读取全部作答明细并按给定答卷编号集合过滤，避免逐份答卷查询。
    async fn load_answers(&self, attempts: &[Map<String, Value>]) -> Result<Vec<Map<String, Value>>, ApiError> {
        if attempts.is_empty() {
            return Ok(Vec::new());
        }
        let mut q = Query::of(self.meta("disExamAnswer")?);
        q.order_by("id", false);
        let rows = self.db.select_all(&q).await?;
        let ids: BTreeSet<String> = attempts.iter().map(|a| text(a, "id")).collect();
        Ok(rows.into_iter().filter(|a| ids.contains(&text(a, "attemptId"))).collect())
    }

    /// 读取试卷分享名单，可按试卷过滤，最多取 MAX_SCAN 行。
    async fn load_shares(&self, paper_id: Option<&str>) -> Result<Vec<Map<String, Value>>, ApiError> {
        let mut q = Query::of(self.meta("disExamShare")?);
        if let Some(pid) = paper_id {
            q.where_eq("paperId", SqlValue::Str(pid.to_string()));
        }
        q.order_by("createdAt", false);
        let mut rows = self.db.select_all(&q).await?;
        rows.truncate(MAX_SCAN as usize);
        Ok(rows)
    }

    /// 判断某试题是否已有作答明细，用于阻止改题型或删除。
    async fn answers_of_question(&self, question_id: &str) -> Result<Vec<Map<String, Value>>, ApiError> {
        let answers = self.load_answers(&self.load_attempts(None).await?).await?;
        Ok(answers.into_iter().filter(|a| text(a, "questionId") == question_id).collect())
    }

    /// 从论文归属表取得教师所带学生编号集合。
    async fn advised_student_ids(&self, teacher_id: &str) -> Result<BTreeSet<String>, ApiError> {
        let mut q = Query::of(self.meta("disPaper")?);
        q.where_eq("teacherId", SqlValue::Str(teacher_id.to_string()));
        let rows = self.db.select_all(&q).await?;
        Ok(rows.iter().map(|r| text(r, "studentId")).filter(|s| !s.is_empty()).collect())
    }

    /// 从论文归属表取得学生关联的指导教师编号集合。
    async fn student_teacher_ids(&self, student_id: &str) -> Result<BTreeSet<String>, ApiError> {
        let mut q = Query::of(self.meta("disPaper")?);
        q.where_eq("studentId", SqlValue::Str(student_id.to_string()));
        let rows = self.db.select_all(&q).await?;
        Ok(rows.iter().map(|r| text(r, "teacherId")).filter(|s| !s.is_empty()).collect())
    }

    /// 构建学生编号到毕业论文编号的映射，用于把考试标注写入成绩表。
    async fn thesis_paper_by_student(&self) -> Result<BTreeMap<String, String>, ApiError> {
        let mut q = Query::of(self.meta("disPaper")?);
        q.order_by("id", false);
        let rows = self.db.select_all(&q).await?;
        let mut out = BTreeMap::new();
        for row in rows {
            let sid = text(&row, "studentId");
            let pid = text(&row, "id");
            if !sid.is_empty() && !pid.is_empty() {
                out.insert(sid, pid);
            }
        }
        Ok(out)
    }

    /// 批量构建编号到姓名的映射，仅用于统计展示；读取失败时静默返回空表。
    async fn name_map(&self, key: &str, name_col: &str) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        if let Ok(meta) = self.meta(key) {
            let mut q = Query::of(meta);
            q.order_by("id", false);
            if let Ok(rows) = self.db.select_all(&q).await {
                for row in rows {
                    let id = text(&row, "id");
                    if !id.is_empty() {
                        out.insert(id, text(&row, name_col));
                    }
                }
            }
        }
        out
    }

    /// 在已有事务内汇总试卷启用试题分值并回写 disExamPaper.totalScore。
    async fn recompute_paper_total_on(
        &self,
        tx: &mut Tx<'_>,
        paper_id: &str,
    ) -> Result<(), ApiError> {
        let mut q = Query::of(self.meta("disExamQuestion")?);
        q.where_eq("paperId", SqlValue::Str(paper_id.to_string()));
        q.where_eq("enabled", SqlValue::Bool(true));
        let rows = self.db.select_all_on(tx, &q).await?;
        let total: Decimal = rows.iter().filter_map(|r| decimal_of(r, "score")).sum();
        let mut update = Map::new();
        update.insert("totalScore".into(), Value::String(total.to_string()));
        self.db.update(tx, self.meta("disExamPaper")?, paper_id, &update).await?;
        Ok(())
    }

    /// 将试卷行组装为列表视图，补全出题教师姓名、题目数、作答人数、平均分与分享数。
    fn paper_json(
        &self,
        row: &Map<String, Value>,
        teacher_names: &BTreeMap<String, String>,
        q_by_paper: &BTreeMap<String, usize>,
        a_by_paper: &BTreeMap<String, Vec<Decimal>>,
        s_by_paper: &BTreeMap<String, usize>,
        _viewer: Option<&str>,
    ) -> Value {
        let pid = text(row, "id");
        let owner = text(row, "ownerTeacherId");
        let scores = a_by_paper.get(&pid).cloned().unwrap_or_default();
        json!({
            "id": pid,
            "title": text(row, "title"),
            "description": text(row, "description"),
            "totalScore": decimal_of(row, "totalScore"),
            "passScore": decimal_of(row, "passScore"),
            "enabled": bool_col(row, "enabled", true),
            "createdAt": text(row, "createdAt"),
            "ownerTeacherId": owner,
            "ownerTeacherName": teacher_names.get(&owner).cloned().unwrap_or_default(),
            "audience": text(row, "audience"),
            "showAnswerAfterSubmit": bool_col(row, "showAnswerAfterSubmit", false),
            "useForFinalScore": bool_col(row, "useForFinalScore", false),
            "examMode": text(row, "examMode"),
            "targetStudentId": text(row, "targetStudentId"),
            "timeLimitMinutes": int_of(row, "timeLimitMinutes", 0),
            "startAt": text(row, "startAt"),
            "endAt": text(row, "endAt"),
            "scoreRatio": decimal_of(row, "scoreRatio").unwrap_or(Decimal::from(100)),
            "retakeOfPaperId": text(row, "retakeOfPaperId"),
            "retakeRatio": decimal_of(row, "retakeRatio").unwrap_or(Decimal::ONE),
            "questionCount": q_by_paper.get(&pid).copied().unwrap_or(0),
            "attemptCount": scores.len(),
            "avgScore": average_of(scores.iter().copied()),
            "shareCount": s_by_paper.get(&pid).copied().unwrap_or(0)
        })
    }

    /// 生成最终评分标注页的精简试卷清单。
    fn simple_paper_rows(&self, papers: &[Map<String, Value>]) -> Vec<Value> {
        papers.iter().map(|p| json!({
            "id": text(p, "id"),
            "title": text(p, "title"),
            "totalScore": decimal_of(p, "totalScore"),
            "passScore": decimal_of(p, "passScore"),
            "showAnswerAfterSubmit": bool_col(p, "showAnswerAfterSubmit", false),
            "useForFinalScore": bool_col(p, "useForFinalScore", false)
        })).collect()
    }

    /// 按答卷与直评记录生成最终评分清单：得分按试卷满分归一化为百分制，再按占比与补考折算计算贡献。
    fn final_mark_rows(
        &self,
        papers: &[Map<String, Value>],
        attempts: &[Map<String, Value>],
        directs: &[Map<String, Value>],
        students: &BTreeMap<String, String>,
    ) -> Vec<Value> {
        let mut rows = Vec::new();
        // ---- 遍历答卷并按试卷满分归一化为百分制 ----
        for attempt in attempts {
            let pid = text(attempt, "paperId");
            let Some(paper) = papers.iter().find(|p| text(p, "id") == pid) else { continue };
            let full = decimal_of(paper, "totalScore").unwrap_or(Decimal::ZERO);
            let raw = decimal_of(attempt, "totalScore").unwrap_or(Decimal::ZERO);
            let normalized = if full > Decimal::ZERO {
                (raw * Decimal::from(100) / full)
                    .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
                    .min(Decimal::from(100))
            } else {
                Decimal::ZERO
            };
            // ---- 读取占比、补考折算与直评分并计算贡献分 ----
            let sid = text(attempt, "studentId");
            let ratio = decimal_of(paper, "scoreRatio").unwrap_or(Decimal::from(100));
            let retake_ratio = decimal_of(paper, "retakeRatio").unwrap_or(Decimal::ONE);
            let direct_score = directs.iter()
                .find(|d| text(d, "paperId") == pid && text(d, "studentId") == sid)
                .and_then(|d| decimal_of(d, "score"));
            let effective = direct_score.unwrap_or(normalized);
            let contribution = ((ratio / Decimal::from(100)) * effective * retake_ratio)
                .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
            // ---- 汇总最终评分清单行 ----
            rows.push(json!({
                "paperId": pid,
                "paperTitle": text(paper, "title"),
                "attemptId": text(attempt, "id"),
                "studentId": sid,
                "studentName": students.get(&sid).cloned().unwrap_or_default(),
                "rawScore": raw,
                "fullScore": full,
                "examScore": normalized,
                "scoreRatio": ratio,
                "retakeRatio": retake_ratio,
                "retakeOfPaperId": text(paper, "retakeOfPaperId"),
                "contribution": contribution,
                "directScore": direct_score,
                "submittedAt": text(attempt, "submittedAt"),
                "useForFinalScore": bool_col(paper, "useForFinalScore", false)
            }));
        }
        rows
    }

    /// 读取某次答卷的作答明细并补全标准答案与选项，仅在试卷允许交卷后查看答案时调用。
    async fn student_answer_details(
        &self,
        attempt: &Map<String, Value>,
        questions: &[Value],
    ) -> Vec<Value> {
        let mut rows = Vec::new();
        if let Ok(answers) = self.load_answers(std::slice::from_ref(attempt)).await {
            for answer in answers {
                let qid = text(&answer, "questionId");
                let question = questions.iter().find(|q| text_of_obj(q, "id") == qid);
                rows.push(json!({
                    "questionId": qid,
                    "selectedOptions": text(&answer, "selectedOptions"),
                    "textAnswer": text(&answer, "textAnswer"),
                    "score": decimal_of(&answer, "score"),
                    "correct": bool_col(&answer, "correct", false),
                    "standardAnswer": question.map(|q| text_of_obj(q, "standardAnswer")).unwrap_or_default(),
                    "options": question.and_then(|q| q.get("options")).cloned().unwrap_or(Value::Null)
                }));
            }
        }
        rows
    }

    /// 按各试卷及格线统计答卷及格数；加载试卷失败时返回 0。
    async fn pass_count(&self, attempts: &[Map<String, Value>], paper_id: Option<&str>) -> usize {
        let Ok(papers) = self.load_papers(None).await else { return 0 };
        let pass_by_paper: BTreeMap<String, Decimal> = papers.iter()
            .map(|p| (text(p, "id"), decimal_of(p, "passScore").unwrap_or(Decimal::ZERO)))
            .collect();
        attempts
            .iter()
            .filter(|a| {
                if paper_id.is_some_and(|pid| text(a, "paperId") != pid) {
                    return false;
                }
                let pass = pass_by_paper.get(&text(a, "paperId"))
                    .copied().unwrap_or(Decimal::ZERO);
                decimal_of(a, "totalScore").unwrap_or(Decimal::ZERO) >= pass
            })
            .count()
    }

    /// 判断单次答卷总分是否达到所属试卷及格线。
    fn is_passed(&self, attempt: &Map<String, Value>, paper: &Map<String, Value>) -> bool {
        decimal_of(attempt, "totalScore").unwrap_or(Decimal::ZERO)
            >= decimal_of(paper, "passScore").unwrap_or(Decimal::ZERO)
    }

    /// 将答卷行转为统计列表视图并补全学生姓名。
    fn attempt_rows(&self, attempts: &[Map<String, Value>], students: &BTreeMap<String, String>) -> Vec<Value> {
        attempts
            .iter()
            .map(|a| {
                let sid = text(a, "studentId");
                json!({
                    "id": text(a, "id"),
                    "paperId": text(a, "paperId"),
                    "studentName": students.get(&sid).cloned().unwrap_or_default(),
                    "objectiveScore": decimal_of(a, "objectiveScore"),
                    "totalScore": decimal_of(a, "totalScore"),
                    "submittedAt": text(a, "submittedAt")
                })
            })
            .collect()
    }

    /// 按试题统计作答数、答对数、正确率（保留一位小数）与平均分。
    fn question_accuracy(&self, questions: &[Value], answers: &[Map<String, Value>]) -> Vec<Value> {
        questions
            .iter()
            .map(|q| {
                let qid = text_of_obj(q, "id");
                let items: Vec<&Map<String, Value>> = answers.iter()
                    .filter(|a| text(a, "questionId") == qid)
                    .collect();
                let correct = items.iter().filter(|a| bool_col(a, "correct", false)).count();
                let rate = if items.is_empty() {
                    Decimal::ZERO
                } else {
                    (Decimal::from(correct) * Decimal::from(100) / Decimal::from(items.len()))
                        .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
                };
                let avg = average_of(items.iter().filter_map(|a| decimal_of(a, "score")));
                json!({
                    "id": qid,
                    "title": text_of_obj(q, "title"),
                    "kind": text_of_obj(q, "kind"),
                    "score": decimal_of_obj(q, "score"),
                    "answerCount": items.len(),
                    "correctCount": correct,
                    "correctRate": rate,
                    "avgScore": avg
                })
            })
            .collect()
    }

    /// 按提交时间倒序读取不出卷直评分记录，可按试卷过滤，最多取 MAX_SCAN 行。
    async fn load_direct_scores(
        &self,
        paper_id: Option<&str>,
    ) -> Result<Vec<Map<String, Value>>, ApiError> {
        let mut q = Query::of(self.meta("disExamDirectScore")?);
        if let Some(pid) = paper_id {
            q.where_eq("paperId", SqlValue::Str(pid.to_string()));
        }
        q.order_by("createdAt", true);
        let mut rows = self.db.select_all(&q).await?;
        rows.truncate(MAX_SCAN as usize);
        Ok(rows)
    }

    /// 读取或创建学生在该试卷的计时会话，返回开始时间；交卷时由调用方删除会话。
    async fn ensure_session(
        &self,
        paper_id: &str,
        student_id: &str,
    ) -> Result<String, ApiError> {
        let meta = self.meta("disExamSession")?;
        let mut q = Query::of(meta);
        q.where_eq("paperId", SqlValue::Str(paper_id.to_string()));
        q.where_eq("studentId", SqlValue::Str(student_id.to_string()));
        q.limit = Some(1);
        if let Some(existing) = self.db.select_all(&q).await?.into_iter().next() {
            return Ok(text(&existing, "startedAt"));
        }
        let started_at = format_datetime(&now());
        let mut row = Map::new();
        row.insert("id".into(), Value::String(uuid::Uuid::new_v4().to_string()));
        row.insert("paperId".into(), Value::String(paper_id.to_string()));
        row.insert("studentId".into(), Value::String(student_id.to_string()));
        row.insert("startedAt".into(), Value::String(started_at.clone()));
        let mut tx = self.db.begin().await?;
        self.db.insert(&mut tx, meta, &row).await?;
        tx.commit().await.map_err(commit_err)?;
        Ok(started_at)
    }

    /// 按学生所有启用最终标注的试卷计算加权考试标注成绩。
    /// 单卷占比 0~100、补考折算比例 0~1，各卷贡献为 `占比 / 100 × 该卷百分制得分 × 补考折算比例`；
    /// 占比之和可超过 100 且不自动归一化（补考或加试场景），最终成绩封顶 100。
    async fn weighted_exam_score_on(
        &self,
        tx: &mut Tx<'_>,
        student_id: &str,
    ) -> Result<Value, ApiError> {
        // ---- 加载启用最终标注的试卷与本人答卷、直评记录 ----
        let mut pq = Query::of(self.meta("disExamPaper")?);
        pq.where_eq("useForFinalScore", SqlValue::Bool(true));
        pq.limit = Some(MAX_SCAN);
        let papers = self.db.select_all_on(tx, &pq).await?;
        let mut aq = Query::of(self.meta("disExamAttempt")?);
        aq.where_eq("studentId", SqlValue::Str(student_id.to_string()));
        aq.limit = Some(MAX_SCAN);
        let attempts = self.db.select_all_on(tx, &aq).await?;
        let mut dq = Query::of(self.meta("disExamDirectScore")?);
        dq.where_eq("studentId", SqlValue::Str(student_id.to_string()));
        dq.limit = Some(MAX_SCAN);
        let directs = self.db.select_all_on(tx, &dq).await?;
        // ---- 逐卷归一化为百分制并按占比与补考折算累加贡献 ----
        let mut raw = Decimal::ZERO;
        let mut total_ratio = Decimal::ZERO;
        let mut breakdown = Vec::new();
        for paper in &papers {
            let ratio = decimal_of(paper, "scoreRatio").unwrap_or(Decimal::from(100));
            if ratio <= Decimal::ZERO {
                continue;
            }
            total_ratio += ratio;
            let pid = text(paper, "id");
            let full = decimal_of(paper, "totalScore").unwrap_or(Decimal::ZERO);
            let retake_ratio = decimal_of(paper, "retakeRatio").unwrap_or(Decimal::ONE);
            let retake_of = text(paper, "retakeOfPaperId");
            let (score, source) = if let Some(d) = directs.iter().find(|d| text(d, "paperId") == pid) {
                (decimal_of(d, "score").unwrap_or(Decimal::ZERO), "DIRECT")
            } else if let Some(a) = attempts.iter().find(|a| text(a, "paperId") == pid) {
                let got = decimal_of(a, "totalScore").unwrap_or(Decimal::ZERO);
                let normalized = if full > Decimal::ZERO {
                    (got * Decimal::from(100) / full)
                        .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
                        .max(Decimal::ZERO)
                        .min(Decimal::from(100))
                } else {
                    Decimal::ZERO
                };
                (normalized, "EXAM")
            } else {
                continue;
            };
            let contribution = (ratio / Decimal::from(100)) * score * retake_ratio;
            raw += contribution;
            breakdown.push(json!({
                "paperId": pid,
                "paperTitle": text(paper, "title"),
                "scoreRatio": ratio,
                "retakeRatio": retake_ratio,
                "retakeOfPaperId": retake_of,
                "isRetake": !retake_of.is_empty(),
                "rawScore": score,
                "source": source,
                "contribution": contribution
                    .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
            }));
        }
        // ---- 封顶 100 分并组装明细 ----
        let raw = raw.round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero);
        let exam_score = raw.max(Decimal::ZERO).min(Decimal::from(100));
        Ok(json!({
            "rawScore": raw,
            "examScore": exam_score,
            "capped": raw > Decimal::from(100),
            "totalRatio": total_ratio,
            "breakdown": breakdown
        }))
    }

    /// 在已有事务中写入加权考试标注成绩并调用论文服务重算总评，成绩状态为空时置为 PENDING。
    async fn write_exam_score(
        &self,
        tx: &mut Tx<'_>,
        thesis_paper_id: &str,
        student_id: &str,
    ) -> Result<Value, ApiError> {
        let meta = self.meta("disScore")?;
        let weighted = self.weighted_exam_score_on(tx, student_id).await?;
        let score = weighted["examScore"].as_str().unwrap_or("0").to_string();
        let mut row = Map::new();
        row.insert("examScore".into(), Value::String(score.clone()));
        let existing = self.db.find_by_id_tx(tx, meta, thesis_paper_id).await?;
        if let Some(existing) = existing {
            self.db.update(tx, meta, thesis_paper_id, &row).await?;
            if text(&existing, "status").is_empty() {
                let mut st = Map::new();
                st.insert("status".into(), Value::String("PENDING".into()));
                self.db.update(tx, meta, thesis_paper_id, &st).await?;
            }
        } else {
            row.insert("paperId".into(), Value::String(thesis_paper_id.to_string()));
            row.insert("status".into(), Value::String("PENDING".into()));
            self.db.insert(tx, meta, &row).await?;
        }
        self.dissertation
            .recompute_score_on(tx, thesis_paper_id)
            .await?;
        Ok(weighted)
    }
}

// ---- 纯工具函数 ----
/// 当教师名下参与最终标注的试卷占比之和超过 100 时给出警告，不阻止保存。
fn ratio_warning(total: Decimal) -> String {
    if total > Decimal::from(100) {
        format!(
            "当前占分数比例合计为 {}%，已超过 100%；系统将按各卷占比直接累加且不自动分配比例（总分上限 100），请确认是否用于补考或加试",
            total
        )
    } else {
        String::new()
    }
}

/// 解析 `YYYY-MM-DD HH:MM:SS` 格式时间，失败返回 None。
fn parse_datetime_str(raw: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M:%S").ok()
}

/// 计算试卷剩余答题秒数；未设限时或开始时间无效时返回 None，最小为 0。
fn remaining_seconds(paper: &Map<String, Value>, started_at: &str) -> Option<i64> {
    let limit = int_of(paper, "timeLimitMinutes", 0);
    if limit <= 0 { return None }
    let start = parse_datetime_str(started_at)?;
    let used = (now() - start).num_seconds().max(0);
    Some((limit * 60 - used).max(0))
}

/// 校验当前时间落在试卷 startAt/endAt 开放窗口内；时间格式异常时跳过该边界。
fn check_open_window(paper: &Map<String, Value>) -> Result<(), ApiError> {
    let current = now();
    let start = text(paper, "startAt");
    let end = text(paper, "endAt");
    if !start.is_empty() {
        if let Some(at) = parse_datetime_str(&start) {
            if current < at {
                return Err(ApiError::forbidden("该试卷尚未到开放时间"));
            }
        }
    }
    if !end.is_empty() {
        if let Some(at) = parse_datetime_str(&end) {
            if current > at {
                return Err(ApiError::forbidden("该试卷开放时间已结束"));
            }
        }
    }
    Ok(())
}

/// 交卷前移除标准答案与选项的 isCorrect 标记，防止学生从接口获取答案。
fn sanitize_question_for_student(question: &Value, show_answers: bool) -> Value {
    let mut out = question.clone();
    if let Some(map) = out.as_object_mut() {
        if !show_answers {
            map.remove("standardAnswer");
        }
        if let Some(opts) = map.get_mut("options").and_then(Value::as_array_mut) {
            for opt in opts.iter_mut() {
                if !show_answers {
                    if let Some(om) = opt.as_object_mut() {
                        om.remove("isCorrect");
                    }
                }
            }
        }
    }
    out
}

/// 将试题行转为对外 JSON，统一布尔默认值并提供空选项数组占位。
fn question_json(row: &Map<String, Value>) -> Value {
    json!({
        "id": text(row, "id"),
        "paperId": text(row, "paperId"),
        "title": text(row, "title"),
        "kind": text(row, "kind"),
        "score": decimal_of(row, "score"),
        "sortNo": int_of(row, "sortNo", 0),
        "enabled": bool_col(row, "enabled", true),
        "standardAnswer": text(row, "standardAnswer"),
        "options": Vec::<Value>::new()
    })
}

/// 解析选择题选项：主观题返回空列表，选择题要求 2~20 个选项、内容不超 255 字，
/// 至少有一个正确答案且单选题只能有一个正确答案。
fn parse_exam_options(kind: &str, raw: Option<&Value>) -> Result<Vec<(String, bool)>, ApiError> {
    if kind == "TEXT" {
        return Ok(Vec::new());
    }
    let array = raw.and_then(Value::as_array)
        .ok_or_else(|| ApiError::bad_request("选择题必须配置选项"))?;
    if array.len() < 2 || array.len() > MAX_OPTIONS {
        return Err(ApiError::bad_request("选择题需要配置 2 至 20 个选项"));
    }
    let mut out = Vec::with_capacity(array.len());
    let mut correct_count = 0usize;
    for item in array {
        let map = item.as_object().ok_or_else(|| ApiError::bad_request("选项格式不正确"))?;
        let label = text(map, "label");
        if label.is_empty() || label.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("选项内容不能为空且最长 255 个字符"));
        }
        let correct = bool_col(map, "isCorrect", false);
        if correct {
            correct_count += 1;
        }
        out.push((label, correct));
    }
    if correct_count == 0 || (kind == "SINGLE" && correct_count != 1) {
        return Err(ApiError::bad_request("请至少设置一个正确答案，单选题只能有一个正确答案"));
    }
    Ok(out)
}

/// 将事务提交失败包装为保存试卷数据失败的内部错误。
fn commit_err(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(Status::Internal, format!("保存试卷数据失败：{}", err))
}

/// 校验管理端权限等级，非管理员不能管理试卷。
fn require_admin(user: &LoginUser) -> Result<(), ApiError> {
    if !user.is_admin_level() {
        return Err(ApiError::forbidden("没有管理试卷的权限"));
    }
    Ok(())
}

/// 校验用户侧入口与接口匹配，防止学生端与教师端互相越权调用。
fn require_portal(user: &PortalUser, portal: &str) -> Result<(), ApiError> {
    if user.portal != portal {
        return Err(ApiError::forbidden("没有这项操作权限"));
    }
    Ok(())
}

/// 以学生档案编号构造审计身份，仅用于记录操作人。
fn audit_user(user: &PortalUser) -> LoginUser {
    audit_identity(&user.profile_id)
}

/// 以教师档案编号构造审计身份，仅用于记录操作人。
fn audit_teacher(profile_id: &str) -> LoginUser {
    audit_identity(profile_id)
}

/// 以档案编号构造最小权限的审计身份视图，不参与鉴权。
fn audit_identity(id: &str) -> LoginUser {
    LoginUser {
        id: id.to_string(),
        username: String::new(),
        name: String::new(),
        avatar: None,
        level: 0,
        permissions: BTreeSet::new(),
        data_scope: DataScope::SELF,
        dept_id: None,
        is_admin: false,
        token_version: 0,
    }
}

/// 读取字符串或数字字段并去除首尾空白，缺字段返回空串。
fn text(map: &Map<String, Value>, key: &str) -> String {
    map.get(key).map(value_text).unwrap_or_default()
}

/// 从任意 JSON 对象安全读取字符串字段，非对象时返回空串。
fn text_of_obj(value: &Value, key: &str) -> String {
    value.as_object().map(|m| text(m, key)).unwrap_or_default()
}

/// 将 JSON 字符串或数字转为去空白字符串，其余类型返回空串。
fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// 兼容布尔、字符串（1/true/yes）与数字三种布尔表达，缺失或类型不符时回退默认值。
fn bool_col(map: &Map<String, Value>, key: &str, default: bool) -> bool {
    match map.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => default,
    }
}

/// 从任意 JSON 对象读取布尔字段，非对象时回退默认值。
fn bool_col_obj(value: &Value, key: &str, default: bool) -> bool {
    value.as_object().map(|m| bool_col(m, key, default)).unwrap_or(default)
}

/// 读取整数或数字字符串，缺失或无法解析时回退默认值。
fn int_of(map: &Map<String, Value>, key: &str, default: i64) -> i64 {
    map.get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok())))
        .unwrap_or(default)
}

/// 将字符串或数字列解析为 Decimal，用于分值计算，避免浮点误差。
fn decimal_of(map: &Map<String, Value>, key: &str) -> Option<Decimal> {
    map.get(key).and_then(|v| match v {
        Value::String(s) => Decimal::from_str(s.trim()).ok(),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    })
}

/// 从任意 JSON 对象读取 Decimal 字段，非对象或缺字段返回 None。
fn decimal_of_obj(value: &Value, key: &str) -> Option<Decimal> {
    value.as_object().and_then(|m| decimal_of(m, key))
}

/// 强制把及格线、占比等字段解析为 Decimal，缺失或非数字时返回带字段名的参数错误。
fn parse_decimal(value: Option<&Value>, label: &str) -> Result<Decimal, ApiError> {
    let raw = value.ok_or_else(|| ApiError::bad_request(format!("{}不能为空", label)))?;
    let text = match raw {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return Err(ApiError::bad_request(format!("{}必须是数字", label))),
    };
    Decimal::from_str(&text).map_err(|_| ApiError::bad_request(format!("{}必须是数字", label)))
}

/// 计算平均值并按四舍五入远离零保留一位小数，无样本时返回 0。
fn average_of(values: impl Iterator<Item = Decimal>) -> Decimal {
    let list: Vec<Decimal> = values.collect();
    if list.is_empty() {
        return Decimal::ZERO;
    }
    let sum: Decimal = list.iter().sum();
    (sum / Decimal::from(list.len())).round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
}
