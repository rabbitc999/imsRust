//! 指导教师调查问卷服务：题目配置、学生打分、教师个人平均分与管理端统计。
//!
//! 作为答题/问卷类系统的可复用模板：题型支持单选（SINGLE）、多选（MULTI）与主观（TEXT），
//! 单选与多选的选项分值由管理员配置；学生只能评价自己的指导老师且每人每师限一次，
//! 主观题不计分，问卷平均分为所有计分题得分的平均值。所有读写基于编译期 `ModelMeta`，
//! 值参数绑定、写入走短事务并复用审计句柄。

use crate::audit::AuditService;
use crate::registry::ModelRegistry;
use ims_common::meta::ModelMeta;
use ims_common::util::{format_datetime, now};
use ims_common::{ApiError, Status};
use ims_db::query::Query;
use ims_db::session::Db;
use ims_db::value::SqlValue;
use ims_security::{LoginUser, PortalUser};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

// ---- 约束常量 ----
/// 单次读取的最大行数，防止全表无界扫描。
const MAX_SCAN: i64 = 5000;
/// 主观题答案最大长度，与列宽保持一致。
const MAX_TEXT_LEN: usize = 255;
/// 单个题目最多选项数。
const MAX_OPTIONS: usize = 20;

// ---- 服务入口 ----
/// 调查问卷服务。
pub struct SurveyService {
    db: Db,
    registry: &'static ModelRegistry,
    audit: AuditService,
}

/// 调查问卷服务：对外业务接口与内部读取、统计聚合实现。
impl SurveyService {
    /// 装配问卷服务，注册表须包含问卷题目、选项、答卷与作答明细等内部模型元数据。
    pub fn new(db: Db, registry: &'static ModelRegistry, audit: AuditService) -> Self {
        Self { db, registry, audit }
    }

    /// 从注册表读取内部模型元数据；缺失时返回统一业务错误，避免暴露配置异常。
    fn meta(&self, key: &str) -> Result<&'static ModelMeta, ApiError> {
        self.registry
            .require_internal(key)
            .map_err(|_| ApiError::internal("问卷配置不可用，请联系管理员"))
    }

    // ---- 管理端接口 ----
    /// 管理端读取全部题目与选项（含停用题），按排序号升序，最多取 MAX_SCAN 行。
    pub async fn admin_questions(&self, user: &LoginUser) -> Result<Value, ApiError> {
        require_admin(user)?;
        Ok(json!({"questions": self.load_questions(false, true).await?}))
    }

    /// 管理端新增或修改题目；标题不超 255 字，选择题需 2~20 个选项且分值 0~10，
    /// 主观题字数上限 255；修改时选项整体替换，已有作答的题目不允许改题型。
    pub async fn admin_save_question(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 参数校验与选项解析 ----
        require_admin(user)?;
        let id = text(body, "id");
        let title = text(body, "title");
        let kind = text(body, "kind").to_ascii_uppercase();
        let required = bool_of(body, "required", true);
        let enabled = bool_of(body, "enabled", true);
        let sort_no = int_of(body, "sortNo", 0).clamp(0, 100000) as i32;
        let min_length = int_of(body, "minLength", 0).clamp(0, MAX_TEXT_LEN as i64) as i32;
        let max_length = int_of(body, "maxLength", 0).clamp(0, MAX_TEXT_LEN as i64) as i32;
        if title.trim().is_empty() || title.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("题目标题不能为空且最长 255 个字符"));
        }
        if !matches!(kind.as_str(), "SINGLE" | "MULTI" | "TEXT") {
            return Err(ApiError::bad_request("题型仅支持单选、多选或主观题"));
        }
        if max_length > 0 && min_length > max_length {
            return Err(ApiError::bad_request("最少字数不能大于最多字数"));
        }
        let options = parse_options(&kind, body.get("options"))?;

        // ---- 事务内写入题目并整体替换选项 ----
        let q_meta = self.meta("disSurveyQuestion")?;
        let o_meta = self.meta("disSurveyOption")?;
        let mut tx = self.db.begin().await?;
        let question_id = if id.is_empty() {
            // 新增题不允许带编号，防止覆盖已有记录。
            let new_id = uuid::Uuid::new_v4().to_string();
            let mut row = Map::new();
            row.insert("id".into(), Value::String(new_id.clone()));
            row.insert("title".into(), Value::String(title.trim().to_string()));
            row.insert("kind".into(), Value::String(kind.clone()));
            row.insert("required".into(), Value::Bool(required));
            row.insert("sortNo".into(), Value::Number(sort_no.into()));
            row.insert("enabled".into(), Value::Bool(enabled));
            row.insert("createdAt".into(), Value::String(format_datetime(&now())));
            row.insert("minLength".into(), Value::Number(min_length.into()));
            row.insert("maxLength".into(), Value::Number(max_length.into()));
            self.db.insert(&mut tx, q_meta, &row).await?;
            new_id
        } else {
            let existing = self.db.find_by_id_tx(&mut tx, q_meta, &id).await?
                .ok_or_else(|| ApiError::not_found("题目不存在"))?;
            if text(&existing, "kind") != kind {
                let items = self.items_of_question(&id).await?;
                if !items.is_empty() {
                    return Err(ApiError::conflict("该题目已有作答记录，不能修改题型"));
                }
            }
            let mut row = Map::new();
            row.insert("title".into(), Value::String(title.trim().to_string()));
            row.insert("kind".into(), Value::String(kind.clone()));
            row.insert("required".into(), Value::Bool(required));
            row.insert("sortNo".into(), Value::Number(sort_no.into()));
            row.insert("enabled".into(), Value::Bool(enabled));
            row.insert("minLength".into(), Value::Number(min_length.into()));
            row.insert("maxLength".into(), Value::Number(max_length.into()));
            self.db.update(&mut tx, q_meta, &id, &row).await?;
            let mut del = Query::of(o_meta);
            del.where_eq("questionId", SqlValue::Str(id.clone()));
            del.set_dialect(self.db.dialect());
            self.db.execute_on(&mut tx, &del.build_delete()).await?;
            id.clone()
        };

        for (index, (label, score)) in options.iter().enumerate() {
            let mut row = Map::new();
            row.insert("id".into(), Value::String(uuid::Uuid::new_v4().to_string()));
            row.insert("questionId".into(), Value::String(question_id.clone()));
            row.insert("label".into(), Value::String(label.clone()));
            row.insert("score".into(), Value::String(score.to_string()));
            row.insert("sortNo".into(), Value::Number((index as i32).into()));
            self.db.insert(&mut tx, o_meta, &row).await?;
        }

        // ---- 审计与提交 ----
        self.audit
            .record_tx(
                &mut tx,
                Some(user),
                if id.is_empty() { "新增问卷题目" } else { "修改问卷题目" },
                "调查问卷",
                Some(&question_id),
                &format!("标题：{}，题型：{}", title.trim(), kind),
                0,
                true,
                ip,
            )
            .await;
        tx.commit().await.map_err(|e| ApiError::new(Status::Internal, format!("保存问卷题目失败：{}", e)))?;
        Ok(json!({"id": question_id, "title": title.trim(), "kind": kind, "optionCount": options.len()}))
    }

    /// 管理端删除题目及其选项；已有作答时禁止删除，应改为停用以免影响历史统计。
    pub async fn admin_delete_question(
        &self,
        user: &LoginUser,
        id: &str,
        ip: &str,
    ) -> Result<Value, ApiError> {
        require_admin(user)?;
        if id.trim().is_empty() {
            return Err(ApiError::bad_request("题目编号不能为空"));
        }
        let items = self.items_of_question(id).await?;
        if !items.is_empty() {
            return Err(ApiError::conflict("该题目已有作答记录，请改为停用而不是删除"));
        }
        let q_meta = self.meta("disSurveyQuestion")?;
        let o_meta = self.meta("disSurveyOption")?;
        let mut tx = self.db.begin().await?;
        let mut del_opts = Query::of(o_meta);
        del_opts.where_eq("questionId", SqlValue::Str(id.to_string()));
        del_opts.set_dialect(self.db.dialect());
        self.db.execute_on(&mut tx, &del_opts.build_delete()).await?;
        self.db.delete_by_id(&mut tx, q_meta, id).await?;
        self.audit
            .record_tx(&mut tx, Some(user), "删除问卷题目", "调查问卷", Some(id), "删除未作答题目", 0, true, ip)
            .await;
        tx.commit().await.map_err(|e| ApiError::new(Status::Internal, format!("删除问卷题目失败：{}", e)))?;
        Ok(json!({"deleted": true, "id": id}))
    }

    /// 管理端全量统计：教师平均分排行、总体平均分与逐题分布；主观题答卷仅抽样展示最近 10 条。
    pub async fn admin_stats(&self, user: &LoginUser) -> Result<Value, ApiError> {
        require_admin(user)?;
        let submissions = self.load_submissions(None).await?;
        let questions = self.load_questions(false, true).await?;
        let students = self.name_map("disStudent", "name").await;
        let teachers = self.name_map("disTeacher", "name").await;
        let by_teacher = self.teacher_stats(&submissions, &teachers);
        let overall = average_of(submissions.iter().filter_map(|row| decimal_of(row, "avgScore")));
        Ok(json!({
            "overallAvgScore": overall,
            "submissionCount": submissions.len(),
            "questionCount": questions.len(),
            "teachers": by_teacher,
            "questions": self.question_stats(&submissions, &questions, 10).await,
            "recent": self.recent_submissions(&submissions, &students, 10)
        }))
    }

    // ---- 学生端接口 ----
    /// 学生端读取启用题目、本人指导老师与是否已提交；指导老师由论文归属决定，不接受客户端指定。
    pub async fn student_questions(&self, user: &PortalUser) -> Result<Value, ApiError> {
        require_portal(user, "student")?;
        let teacher_id = self.advisor_of_student(&user.profile_id).await?;
        let teacher = self.profile_by_id("disTeacher", &teacher_id).await;
        let questions = self.load_questions(true, true).await?;
        let submitted = self
            .load_submissions(Some(&user.profile_id))
            .await?
            .into_iter()
            .find(|row| text(row, "teacherId") == teacher_id);
        Ok(json!({
            "questions": questions,
            "advisor": teacher.map(|row| json!({
                "id": text(&row, "id"),
                "name": text(&row, "name"),
                "teacherNo": text(&row, "teacherNo")
            })).unwrap_or(Value::Null),
            "submitted": submitted.is_some(),
            "mySubmission": submitted.map(|row| json!({
                "id": text(&row, "id"),
                "avgScore": decimal_of(&row, "avgScore"),
                "submittedAt": text(&row, "submittedAt")
            })).unwrap_or(Value::Null)
        }))
    }

    /// 学生端提交对指导老师的打分；每题取所选选项分值均值，问卷分为所有计分题均值，
    /// 主观题不计分但受 minLength/maxLength 约束（上限 255 字），每人每师限提交一次。
    pub async fn student_submit(
        &self,
        user: &PortalUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 身份与启用题目加载 ----
        require_portal(user, "student")?;
        let teacher_id = self.advisor_of_student(&user.profile_id).await?;
        let questions = self.load_questions(true, true).await?;
        let answers = body
            .get("answers")
            .and_then(Value::as_array)
            .ok_or_else(|| ApiError::bad_request("请提交完整的作答列表"))?;
        // ---- 作答去重与索引 ----
        let mut answer_map: BTreeMap<String, &Value> = BTreeMap::new();
        for item in answers {
            let qid = item.get("questionId").and_then(Value::as_str).unwrap_or("").trim();
            if qid.is_empty() {
                return Err(ApiError::bad_request("作答中包含无效的题目编号"));
            }
            if answer_map.insert(qid.to_string(), item).is_some() {
                return Err(ApiError::bad_request("同一题目不能重复作答"));
            }
        }
        // ---- 逐题校验与分值计算 ----
        let mut items: Vec<(String, String, String, Decimal)> = Vec::new();
        let mut scored_sum = Decimal::ZERO;
        let mut scored_count = 0usize;
        for question in &questions {
            let qid = vtext(question, "id");
            let kind = vtext(question, "kind");
            let required = question.get("required").and_then(Value::as_bool).unwrap_or(false);
            let answer = answer_map.get(&qid);
            let mut option_ids: Vec<String> = Vec::new();
            let mut text_answer = String::new();
            let mut score = Decimal::ZERO;
            let options = question.get("options").and_then(Value::as_array).cloned().unwrap_or_default();

            match kind.as_str() {
                "SINGLE" | "MULTI" => {
                    let picked = answer
                        .and_then(|v| v.get("optionIds"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let mut unique = BTreeSet::new();
                    for opt in &picked {
                        if !unique.insert(opt.clone()) {
                            return Err(ApiError::bad_request("选项不能重复选择"));
                        }
                    }
                    let valid: Vec<&Value> = options
                        .iter()
                        .filter(|opt| picked.contains(&vtext(opt, "id")))
                        .collect();
                    if valid.len() != picked.len() {
                        return Err(ApiError::bad_request("所选选项不属于该题目"));
                    }
                    if kind == "SINGLE" && valid.len() > 1 {
                        return Err(ApiError::bad_request("单选题只能选择一个选项"));
                    }
                    if (required || !picked.is_empty()) && valid.is_empty() {
                        return Err(ApiError::bad_request("请完成必答题"));
                    }
                    if !valid.is_empty() {
                        let sum: Decimal = valid
                            .iter()
                            .filter_map(|opt| decimal_of(opt.as_object()?, "score"))
                            .sum();
                        let count = Decimal::from(valid.len());
                        score = (sum / count).round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero);
                        scored_sum += score;
                        scored_count += 1;
                        option_ids = picked;
                    }
                }
                "TEXT" => {
                    let value = answer
                        .and_then(|v| v.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let qmap = question.as_object().cloned().unwrap_or_default();
                    let min_len = int_of(&qmap, "minLength", 0).max(0) as usize;
                    let max_len = {
                        let configured = int_of(&qmap, "maxLength", 0).max(0) as usize;
                        if configured == 0 { MAX_TEXT_LEN } else { configured.min(MAX_TEXT_LEN) }
                    };
                    if value.is_empty() {
                        if required && min_len > 0 {
                            return Err(ApiError::bad_request("请完成必答题"));
                        }
                    } else {
                        let len = value.chars().count();
                        if len < min_len {
                            return Err(ApiError::bad_request(format!("主观题答案至少需要 {} 个字符", min_len)));
                        }
                        if len > max_len {
                            return Err(ApiError::bad_request(format!("主观题答案最多 {} 个字符", max_len)));
                        }
                    }
                    if required && value.is_empty() {
                        return Err(ApiError::bad_request("请完成必答题"));
                    }
                    text_answer = value;
                }
                _ => {}
            }
            items.push((qid, option_ids.join(","), text_answer, score));
        }
        for qid in answer_map.keys() {
            if !questions.iter().any(|q| vtext(q, "id") == *qid) {
                return Err(ApiError::bad_request("作答中包含不存在或已停用的题目"));
            }
        }
        if scored_count == 0 {
            return Err(ApiError::bad_request("管理员尚未配置计分题，暂不能提交评分"));
        }
        let avg_score = (scored_sum / Decimal::from(scored_count))
            .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero);

        // ---- 重复提交检查 ----
        let sub_meta = self.meta("disSurveySubmission")?;
        let item_meta = self.meta("disSurveyItem")?;
        let mut dup = Query::of(sub_meta);
        dup.where_eq("studentId", SqlValue::Str(user.profile_id.clone()));
        dup.where_eq("teacherId", SqlValue::Str(teacher_id.clone()));
        if !self.db.select_all(&dup).await?.is_empty() {
            return Err(ApiError::conflict("您已经评价过该指导老师，不能重复提交"));
        }

        // ---- 事务内写入答卷与作答明细 ----
        let submission_id = uuid::Uuid::new_v4().to_string();
        let submitted_at = format_datetime(&now());
        let mut tx = self.db.begin().await?;
        let mut sub_row = Map::new();
        sub_row.insert("id".into(), Value::String(submission_id.clone()));
        sub_row.insert("studentId".into(), Value::String(user.profile_id.clone()));
        sub_row.insert("teacherId".into(), Value::String(teacher_id.clone()));
        sub_row.insert("avgScore".into(), Value::String(avg_score.to_string()));
        sub_row.insert("submittedAt".into(), Value::String(submitted_at.clone()));
        self.db.insert(&mut tx, sub_meta, &sub_row).await?;
        for (qid, selected, text_answer, score) in items {
            let mut row = Map::new();
            row.insert("id".into(), Value::String(uuid::Uuid::new_v4().to_string()));
            row.insert("submissionId".into(), Value::String(submission_id.clone()));
            row.insert("questionId".into(), Value::String(qid));
            row.insert("selectedOptions".into(), Value::String(selected));
            row.insert("textAnswer".into(), Value::String(text_answer));
            row.insert("score".into(), Value::String(score.to_string()));
            self.db.insert(&mut tx, item_meta, &row).await?;
        }
        self.audit
            .record_tx(
                &mut tx,
                Some(&audit_user(user)),
                "提交指导教师问卷",
                "调查问卷",
                Some(&submission_id),
                &format!("指导老师编号：{}，平均分：{}", teacher_id, avg_score),
                0,
                true,
                ip,
            )
            .await;
        tx.commit().await.map_err(|e| ApiError::new(Status::Internal, format!("提交问卷失败：{}", e)))?;
        Ok(json!({"id": submission_id, "avgScore": avg_score, "submittedAt": submitted_at}))
    }

    /// 教师端查看自己的问卷平均分、逐题统计与最近答卷；仅统计评价对象为本人 profile_id 的记录。
    pub async fn teacher_summary(&self, user: &PortalUser) -> Result<Value, ApiError> {
        require_portal(user, "teacher")?;
        let submissions = self.load_submissions_by_teacher(&user.profile_id).await?;
        let questions = self.load_questions(true, true).await?;
        let students = self.name_map("disStudent", "name").await;
        let avg_score = average_of(submissions.iter().filter_map(|row| decimal_of(row, "avgScore")));
        Ok(json!({
            "avgScore": avg_score,
            "submissionCount": submissions.len(),
            "questions": self.question_stats(&submissions, &questions, 20).await,
            "recent": self.recent_submissions(&submissions, &students, 20)
        }))
    }

    // ---- 内部读取 ----

    /// 按排序号读取题目，可按 enabled_only 只取启用题；with_options 时一次读取选项并按题目分组挂载，题目行截断到 MAX_SCAN。
    async fn load_questions(&self, enabled_only: bool, with_options: bool) -> Result<Vec<Value>, ApiError> {
        let q_meta = self.meta("disSurveyQuestion")?;
        let mut q = Query::of(q_meta);
        if enabled_only {
            q.where_eq("enabled", SqlValue::Bool(true));
        }
        q.order_by("sortNo", false);
        q.order_by("id", false);
        let mut rows = self.db.select_all(&q).await?;
        rows.truncate(MAX_SCAN as usize);
        if !with_options {
            return Ok(rows.iter().map(question_json).collect());
        }
        let o_meta = self.meta("disSurveyOption")?;
        let mut oq = Query::of(o_meta);
        oq.order_by("sortNo", false);
        oq.order_by("id", false);
        let option_rows = self.db.select_all(&oq).await?;
        let mut grouped: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for row in option_rows {
            let qid = text(&row, "questionId");
            grouped.entry(qid).or_default().push(json!({
                "id": text(&row, "id"),
                "label": text(&row, "label"),
                "score": decimal_of(&row, "score"),
                "sortNo": int_of(&row, "sortNo", 0)
            }));
        }
        Ok(rows
            .iter()
            .map(|row| {
                let mut out = question_json(row);
                let qid = text(&out.as_object().cloned().unwrap_or_default(), "id").to_string();
                if let Some(map) = out.as_object_mut() {
                    map.insert("options".into(), Value::Array(grouped.remove(&qid).unwrap_or_default()));
                }
                out
            })
            .collect())
    }

    /// 按提交时间倒序读取答卷，可限定学生；统计类调用最多保留 MAX_SCAN 条，避免全表无界扫描。
    async fn load_submissions(&self, student_id: Option<&str>) -> Result<Vec<Map<String, Value>>, ApiError> {
        let meta = self.meta("disSurveySubmission")?;
        let mut q = Query::of(meta);
        if let Some(id) = student_id {
            q.where_eq("studentId", SqlValue::Str(id.to_string()));
        }
        q.order_by("submittedAt", true);
        let mut rows = self.db.select_all(&q).await?;
        rows.truncate(MAX_SCAN as usize);
        Ok(rows)
    }

    /// 按教师读取全部评价答卷，供教师个人汇总与逐题统计使用，最多保留 MAX_SCAN 条。
    async fn load_submissions_by_teacher(&self, teacher_id: &str) -> Result<Vec<Map<String, Value>>, ApiError> {
        let meta = self.meta("disSurveySubmission")?;
        let mut q = Query::of(meta);
        q.where_eq("teacherId", SqlValue::Str(teacher_id.to_string()));
        q.order_by("submittedAt", true);
        let mut rows = self.db.select_all(&q).await?;
        rows.truncate(MAX_SCAN as usize);
        Ok(rows)
    }

    /// 只探测题目是否存在作答明细（limit 1），用于阻止修改题型或删除已被作答的题目。
    async fn items_of_question(&self, question_id: &str) -> Result<Vec<Map<String, Value>>, ApiError> {
        let meta = self.meta("disSurveyItem")?;
        let mut q = Query::of(meta);
        q.where_eq("questionId", SqlValue::Str(question_id.to_string()));
        q.limit = Some(1);
        self.db.select_all(&q).await
    }

    /// 从论文归属表解析学生的指导老师；未分配时拒绝评价，避免学生自选评价对象。
    async fn advisor_of_student(&self, student_id: &str) -> Result<String, ApiError> {
        let paper_meta = self.meta("disPaper")?;
        let mut q = Query::of(paper_meta);
        q.where_eq("studentId", SqlValue::Str(student_id.to_string()));
        q.limit = Some(1);
        let rows = self.db.select_all(&q).await?;
        let teacher_id = rows
            .first()
            .map(|row| text(row, "teacherId"))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::not_found("未找到您的论文指导老师信息，暂时无法评价"))?;
        Ok(teacher_id)
    }

    /// 按主键读取档案展示信息，模型缺失或查询失败时返回 None，不阻断主统计流程。
    async fn profile_by_id(&self, key: &str, id: &str) -> Option<Map<String, Value>> {
        let meta = self.meta(key).ok()?;
        self.db.find_by_id(meta, id).await.ok().flatten()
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

    // ---- 统计聚合 ----
    /// 按教师聚合答卷平均分并降序排行，过滤空教师编号，姓名缺失时留空。
    fn teacher_stats(
        &self,
        submissions: &[Map<String, Value>],
        teachers: &BTreeMap<String, String>,
    ) -> Vec<Value> {
        let mut grouped: BTreeMap<String, Vec<Decimal>> = BTreeMap::new();
        for row in submissions {
            if let Some(score) = decimal_of(row, "avgScore") {
                grouped.entry(text(row, "teacherId")).or_default().push(score);
            }
        }
        let mut out: Vec<Value> = grouped
            .into_iter()
            .filter(|(id, _)| !id.is_empty())
            .map(|(id, scores)| {
                let avg = average_of(scores.iter().copied());
                json!({
                    "teacherId": id,
                    "teacherName": teachers.get(&id).cloned().unwrap_or_default(),
                    "avgScore": avg,
                    "submissionCount": scores.len()
                })
            })
            .collect();
        out.sort_by(|a, b| {
            let sa = decimal_of(a.as_object().unwrap_or(&Map::new()), "avgScore").unwrap_or(Decimal::ZERO);
            let sb = decimal_of(b.as_object().unwrap_or(&Map::new()), "avgScore").unwrap_or(Decimal::ZERO);
            sb.cmp(&sa)
        });
        out
    }

    /// 按题目汇总作答分布：选择题给出各选项次数与占比，主观题最多返回 max_text_answers 条文本，
    /// 均分只统计有分值的作答明细。
    async fn question_stats(
        &self,
        submissions: &[Map<String, Value>],
        questions: &[Value],
        max_text_answers: usize,
    ) -> Vec<Value> {
        // ---- 加载作答明细并按可见答卷归属过滤 ----
        let item_meta = match self.meta("disSurveyItem") {
            Ok(meta) => meta,
            Err(_) => return Vec::new(),
        };
        let mut q = Query::of(item_meta);
        q.order_by("id", false);
        let Ok(rows) = self.db.select_all(&q).await else {
            return Vec::new();
        };
        let submission_ids: BTreeSet<String> = submissions
            .iter()
            .map(|row| text(row, "id"))
            .filter(|s| !s.is_empty())
            .collect();
        let mut by_question: BTreeMap<String, Vec<&Map<String, Value>>> = BTreeMap::new();
        for row in &rows {
            let sid = text(row, "submissionId");
            if submission_ids.contains(&sid) {
                by_question.entry(text(row, "questionId")).or_default().push(row);
            }
        }
        // ---- 按题型汇总选项分布或主观题文本 ----
        questions
            .iter()
            .map(|question| {
                let qid = text(question.as_object().unwrap_or(&Map::new()), "id").to_string();
                let kind = text(question.as_object().unwrap_or(&Map::new()), "kind").to_string();
                let items = by_question.get(&qid).cloned().unwrap_or_default();
                let mut option_stats = Vec::new();
                let mut text_answers = Vec::new();
                if kind == "TEXT" {
                    for item in &items {
                        let answer = text(item, "textAnswer");
                        if !answer.is_empty() && text_answers.len() < max_text_answers {
                            text_answers.push(answer);
                        }
                    }
                } else {
                    let options = question.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
                    for opt in options {
                        let oid = text(opt.as_object().unwrap_or(&Map::new()), "id").to_string();
                        let count = items
                            .iter()
                            .filter(|item| {
                                text(item, "selectedOptions")
                                    .split(',')
                                    .any(|s| s.trim() == oid)
                            })
                            .count();
                        let rate = if items.is_empty() {
                            Decimal::ZERO
                        } else {
                            (Decimal::from(count) * Decimal::from(100) / Decimal::from(items.len()))
                                .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
                        };
                        option_stats.push(json!({
                            "id": oid,
                            "label": text(opt.as_object().unwrap_or(&Map::new()), "label"),
                            "score": decimal_of(opt.as_object().unwrap_or(&Map::new()), "score"),
                            "count": count,
                            "rate": rate
                        }));
                    }
                }
                let avg = average_of(items.iter().filter_map(|item| decimal_of(item, "score")));
                json!({
                    "id": qid,
                    "title": text(question.as_object().unwrap_or(&Map::new()), "title"),
                    "kind": kind,
                    "answerCount": items.len(),
                    "avgScore": avg,
                    "optionStats": option_stats,
                    "textAnswers": text_answers
                })
            })
            .collect()
    }

    /// 取最近 limit 条答卷并补全学生姓名，用于管理端与教师端一览。
    fn recent_submissions(
        &self,
        submissions: &[Map<String, Value>],
        students: &BTreeMap<String, String>,
        limit: usize,
    ) -> Vec<Value> {
        submissions
            .iter()
            .take(limit)
            .map(|row| {
                let sid = text(row, "studentId");
                json!({
                    "id": text(row, "id"),
                    "studentName": students.get(&sid).cloned().unwrap_or_default(),
                    "teacherId": text(row, "teacherId"),
                    "avgScore": decimal_of(row, "avgScore"),
                    "submittedAt": text(row, "submittedAt")
                })
            })
            .collect()
    }
}

// ---- 纯工具函数 ----
/// 将题目行转为对外 JSON，统一布尔默认值与整数字段，避免缺列时前端读到 null。
fn question_json(row: &Map<String, Value>) -> Value {
    json!({
        "id": text(row, "id"),
        "title": text(row, "title"),
        "kind": text(row, "kind"),
        "required": row.get("required").and_then(Value::as_bool).unwrap_or(false),
        "sortNo": int_of(row, "sortNo", 0),
        "enabled": row.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        "createdAt": text(row, "createdAt"),
        "minLength": int_of(row, "minLength", 0),
        "maxLength": int_of(row, "maxLength", 0)
    })
}

/// 解析选择题选项：主观题返回空列表，选择题要求 2~20 个选项、内容非空且分值在 0~10 之间。
fn parse_options(kind: &str, raw: Option<&Value>) -> Result<Vec<(String, Decimal)>, ApiError> {
    if kind == "TEXT" {
        return Ok(Vec::new());
    }
    let array = raw
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::bad_request("选择题必须配置选项"))?;
    if array.len() < 2 || array.len() > MAX_OPTIONS {
        return Err(ApiError::bad_request("选择题需要配置 2 至 20 个选项"));
    }
    let mut out = Vec::with_capacity(array.len());
    for item in array {
        let map = item.as_object().ok_or_else(|| ApiError::bad_request("选项格式不正确"))?;
        let label = text(map, "label");
        if label.trim().is_empty() || label.chars().count() > MAX_TEXT_LEN {
            return Err(ApiError::bad_request("选项内容不能为空且最长 255 个字符"));
        }
        let score = parse_decimal(map.get("score"), "选项分值")?;
        if score < Decimal::ZERO || score > Decimal::from(10) {
            return Err(ApiError::bad_request("选项分值需在 0 至 10 之间"));
        }
        out.push((label.trim().to_string(), score));
    }
    Ok(out)
}

/// 校验管理端权限等级，非管理员不能修改问卷配置或查看全量统计。
fn require_admin(user: &LoginUser) -> Result<(), ApiError> {
    if !user.is_admin_level() {
        return Err(ApiError::forbidden("没有管理调查问卷的权限"));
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

/// 从任意 JSON 对象安全读取字符串字段，非对象或缺字段时返回空串。
fn vtext(value: &Value, key: &str) -> String {
    value.as_object().map(|map| text(map, key)).unwrap_or_default()
}

/// 读取字符串或数字字段并去除首尾空白，供数据库行与请求体共用。
fn text(map: &Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// 兼容布尔、字符串（1/true/yes）与数字三种布尔表达，缺失或类型不符时回退默认值。
fn bool_of(map: &Map<String, Value>, key: &str, default: bool) -> bool {
    match map.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => default,
    }
}

/// 读取整数或数字字符串，缺失或无法解析时回退默认值。
fn int_of(map: &Map<String, Value>, key: &str, default: i64) -> i64 {
    map.get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok())))
        .unwrap_or(default)
}

/// 将字符串或数字列解析为 Decimal，用于分值与均分计算，避免浮点误差。
fn decimal_of(map: &Map<String, Value>, key: &str) -> Option<Decimal> {
    map.get(key).and_then(|v| match v {
        Value::String(s) => Decimal::from_str(s.trim()).ok(),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    })
}

/// 强制把选项分值等字段解析为 Decimal，缺失或非数字时返回带字段名的参数错误。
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

/// 将用户侧身份转换为审计日志所需的管理端身份视图，仅用于记录操作人。
fn audit_user(user: &PortalUser) -> LoginUser {
    LoginUser {
        id: user.id.clone(),
        username: user.account.clone(),
        name: user.name.clone(),
        avatar: None,
        level: 0,
        permissions: BTreeSet::new(),
        data_scope: ims_security::DataScope::SELF,
        dept_id: None,
        is_admin: false,
        token_version: user.token_version,
    }
}
