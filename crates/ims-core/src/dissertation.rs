//! 毕业论文全过程流程服务：状态机流转、截止时间、成绩计算与三端统计。
//!
//! 所有读写以 `ModelRegistry` 中的编译期元数据为唯一表名/列名来源；查询条件与写入值
//! 一律参数绑定，排序字段走白名单，用户归属与入口编号在服务端强制注入；
//! 过程提交、审核、成绩录入与配置变更均在短事务内完成并同步写入审计。

use crate::audit::AuditService;
use crate::registry::ModelRegistry;
use ims_common::meta::OperatorType;
use ims_common::util::{format_datetime, now, redact, truncate, NO_MATCH};
use ims_common::{ApiError, Status};
use ims_db::query::Query;
use ims_db::session::{Db, PageResult};
use ims_db::value::SqlValue;
use ims_security::{DataScope, LoginUser, PortalUser};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

// ---- 状态机与业务常量 ----
/// 14 个过程节点，序号即状态机顺序。
pub const STAGES: &[(&str, &str)] = &[
    ("TOPIC_CONFIRM", "选题确认"),
    ("TASK_BOOK", "任务书下达"),
    ("PROPOSAL_SUBMIT", "提交开题报告"),
    ("PROPOSAL_REVIEW", "开题评审通过"),
    ("MIDTERM_SUBMIT", "提交中期检查"),
    ("DRAFT_SUBMIT", "提交初稿"),
    ("ADVISOR_REVIEW", "指导教师审阅通过"),
    ("REVISION_SUBMIT", "提交修改稿"),
    ("SIMILARITY_CHECK", "查重检测通过"),
    ("REVIEWER_SCORE", "评阅教师评阅完成"),
    ("FINAL_SUBMIT", "提交定稿"),
    ("DEFENSE", "答辩完成"),
    ("SCORE_ARCHIVE", "成绩归档"),
    ("ARCHIVE", "材料归档完成"),
];

/// 教师默认指导与答辩名额。
const DEFAULT_TEACHER_CAPACITY: i32 = 10;

// ---- 前置纯工具函数 ----
/// 将数字或数字字符串解析为整数，缺失或格式错误时返回带字段名的参数错误。
fn parse_int(value: &Value, label: &str) -> Result<i64, ApiError> {
    let raw = match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_string(),
        _ => return Err(ApiError::bad_request(format!("{}必须是整数", label))),
    };
    raw.parse::<i64>()
        .map_err(|_| ApiError::bad_request(format!("{}必须是整数", label)))
}

/// 读取字符串行字段，缺字段或类型不符返回空串。
fn str_of(row: &Map<String, Value>, key: &str) -> String {
    text_of(row, key).to_string()
}

/// 兼容布尔、字符串（1/true/yes）与数字三种布尔表达，缺失时返回 false。
fn bool_of(map: &Map<String, Value>, key: &str) -> bool {
    match map.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

/// 读取教师名额字段，为空或非法时回退默认名额。
fn capacity_of(row: &Map<String, Value>, key: &str, default: i32) -> i32 {
    match row.get(key) {
        None | Some(Value::Null) => default,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(default as i64) as i32,
        Some(Value::String(s)) => s.trim().parse::<i32>().unwrap_or(default),
        _ => default,
    }
}

/// 从负载表中选出剩余名额最多且不是 exclude 的老师；全员满额或无候选时返回空串。
fn pick_teacher(load: &BTreeMap<String, (i64, i32)>, exclude: &str) -> String {
    let mut best = String::new();
    let mut best_remaining = 0i64;
    for (tid, (used, cap)) in load {
        if tid == exclude || *used >= *cap as i64 { continue }
        let remaining = *cap as i64 - *used;
        if remaining > best_remaining {
            best_remaining = remaining;
            best = tid.clone();
        }
    }
    best
}

/// 取得过程节点的中文名称，未知阶段码回退为「过程评价」。
pub fn stage_label(code: &str) -> &'static str {
    STAGES.iter().find(|(c, _)| *c == code).map(|(_, label)| *label).unwrap_or("过程评价")
}

/// 允许学生提交的节点。
pub const STUDENT_STAGES: &[&str] = &[
    "TOPIC_CONFIRM",
    "PROPOSAL_SUBMIT",
    "MIDTERM_SUBMIT",
    "DRAFT_SUBMIT",
    "REVISION_SUBMIT",
    "FINAL_SUBMIT",
];

/// 允许指导教师提交或确认的节点。
pub const TEACHER_STAGES: &[&str] = &[
    "TASK_BOOK",
    "PROPOSAL_REVIEW",
    "ADVISOR_REVIEW",
    "SIMILARITY_CHECK",
    "REVIEWER_SCORE",
    "DEFENSE",
    "SCORE_ARCHIVE",
    "ARCHIVE",
];

/// 过程节点状态常量。
const STATUS_APPROVED: &str = "APPROVED";
const STATUS_SUBMITTED: &str = "SUBMITTED";
const STATUS_PENDING: &str = "PENDING";
const STATUS_REJECTED: &str = "REJECTED";
const STATUS_ROLLED_BACK: &str = "ROLLED_BACK";

/// 系统设置中毕业论文配置的键前缀，与站点视觉配置隔离。
const CONFIG_PREFIX: &str = "dis_";
/// 单页最大条数，防止一次拉取全表。
const MAX_PAGE_SIZE: i64 = 100;
/// 列表最多取数，用于统计计算时的安全上限。
const MAX_SCAN: i64 = 5000;
/// 默认评分权重与查重阈值（百分比）。
const DEFAULT_THESIS_WEIGHT: &str = "0.4000";
const DEFAULT_DEFENSE_WEIGHT: &str = "0.6000";
const DEFAULT_EXAM_WEIGHT: &str = "0.0000";
const DEFAULT_SIMILARITY_THRESHOLD: &str = "30.0000";

// ---- 配置与权重模型 ----
/// 单个过程性评价的评分窗口。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScoreWindow {
    /// 窗口开始时间，`yyyy-MM-dd HH:mm:ss`。
    #[serde(rename = "startAt", default)]
    pub start_at: String,
    /// 窗口结束时间，`yyyy-MM-dd HH:mm:ss`。
    #[serde(rename = "endAt", default)]
    pub end_at: String,
}

/// 单个届别的分数比例，届别结束后锁定，不可再修改。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CohortWeights {
    /// 届别年份，如 2027。
    #[serde(rename = "cohort")]
    pub cohort: i32,
    /// 论文成绩权重。
    #[serde(rename = "thesisWeight")]
    pub thesis_weight: Decimal,
    /// 答辩成绩权重。
    #[serde(rename = "defenseWeight")]
    pub defense_weight: Decimal,
    /// 考试标注成绩权重。
    #[serde(rename = "examWeight")]
    pub exam_weight: Decimal,
    /// 是否已结束并锁定。
    #[serde(rename = "locked")]
    pub locked: bool,
    /// 锁定原因，未锁定时为空串。
    #[serde(rename = "lockReason")]
    pub lock_reason: String,
}

/// 截止日期与评分权重配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DissertationConfig {
    /// 默认论文成绩权重，仅对未单独配置比例的届别生效。
    #[serde(rename = "thesisWeight")]
    pub thesis_weight: Decimal,
    /// 默认答辩成绩权重，仅对未单独配置比例的届别生效。
    #[serde(rename = "defenseWeight")]
    pub defense_weight: Decimal,
    /// 默认考试标注成绩权重，仅对未单独配置比例的届别生效。
    #[serde(rename = "examWeight")]
    pub exam_weight: Decimal,
    /// 教师默认指导名额，可在教师档案中单独覆盖。
    #[serde(rename = "advisorCapacity")]
    pub advisor_capacity: i32,
    /// 教师默认答辩名额，可在教师档案中单独覆盖。
    #[serde(rename = "defenseCapacity")]
    pub defense_capacity: i32,
    /// 查重通过阈值（百分比）。
    #[serde(rename = "similarityThreshold")]
    pub similarity_threshold: Decimal,
    /// 各节点截止时间，键为阶段码，值为 `yyyy-MM-dd HH:mm:ss`。
    pub deadlines: BTreeMap<String, String>,
    /// 过程性评价评分窗口，键为阶段码，未配置表示不限制。
    pub windows: BTreeMap<String, ScoreWindow>,
    /// 按届别划分的分数比例，键为届别年份字符串；届别结束后只读。
    #[serde(rename = "cohortWeights", default)]
    pub cohort_weights: BTreeMap<String, CohortWeights>,
    /// 系统中出现过的届别列表，供管理端配置界面选择。
    #[serde(rename = "cohorts", default)]
    pub cohorts: Vec<i32>,
}

/// 配置缺省值：论文 0.4、答辩 0.6、考试 0、查重阈值 30%、教师名额 10。
impl Default for DissertationConfig {
    /// 构造默认配置，保证设置表无记录时业务仍可运行。
    fn default() -> Self {
        Self {
            thesis_weight: Decimal::from_str(DEFAULT_THESIS_WEIGHT)
                .unwrap_or(Decimal::ZERO),
            defense_weight: Decimal::from_str(DEFAULT_DEFENSE_WEIGHT)
                .unwrap_or(Decimal::ONE),
            exam_weight: Decimal::from_str(DEFAULT_EXAM_WEIGHT).unwrap_or(Decimal::ZERO),
            advisor_capacity: DEFAULT_TEACHER_CAPACITY,
            defense_capacity: DEFAULT_TEACHER_CAPACITY,
            similarity_threshold: Decimal::from_str(DEFAULT_SIMILARITY_THRESHOLD)
                .unwrap_or_else(|_| Decimal::from(30)),
            deadlines: BTreeMap::new(),
            windows: BTreeMap::new(),
            cohort_weights: BTreeMap::new(),
            cohorts: Vec::new(),
        }
    }
}

/// 评分窗口、权重与届别锁定状态的校验逻辑。
impl DissertationConfig {
    /// 校验指定评价阶段的评分窗口是否开放；未配置窗口或起止时间为空时不限制，
    /// 时间格式错误按参数错误处理。
    pub fn check_score_window(&self, stage_code: &str, stage_name: &str) -> Result<(), ApiError> {
        let Some(window) = self.windows.get(stage_code) else { return Ok(()) };
        let start = window.start_at.trim();
        let end = window.end_at.trim();
        if start.is_empty() && end.is_empty() {
            return Ok(());
        }
        let current = now();
        if !start.is_empty() {
            let Some(start_at) = parse_deadline(start) else {
                return Err(ApiError::bad_request("评分窗口开始时间格式不正确"));
            };
            if current < start_at {
                return Err(ApiError::bad_request(format!("{}评分窗口尚未开放", stage_name)));
            }
        }
        if !end.is_empty() {
            let Some(end_at) = parse_deadline(end) else {
                return Err(ApiError::bad_request("评分窗口结束时间格式不正确"));
            };
            if current > end_at {
                return Err(ApiError::bad_request(format!("{}评分窗口已关闭", stage_name)));
            }
        }
        Ok(())
    }

    /// 校验三项分数比例是否合法：均在 0 到 1 之间且总和为 1。
    pub fn validate_weights(
        thesis: Decimal,
        defense: Decimal,
        exam: Decimal,
    ) -> Result<(), ApiError> {
        let zero = Decimal::ZERO;
        let one = Decimal::ONE;
        if thesis < zero || thesis > one
            || defense < zero || defense > one
            || exam < zero || exam > one
        {
            return Err(ApiError::bad_request(
                "论文、答辩与考试比例均需在 0 到 1 之间",
            ));
        }
        let sum = thesis + defense + exam;
        if (sum - one).abs() > Decimal::from_str("0.0001").unwrap_or(zero) {
            return Err(ApiError::bad_request(
                "论文成绩、答辩成绩与考试标注成绩的权重之和必须为 1",
            ));
        }
        Ok(())
    }

    /// 判断届别是否已结束归档：当前年份大于届别年份，或该届学生已全部毕业且无在读/休学学生。
    ///
    /// 已结束的届别不再允许修改分数比例，也不再允许审核过程材料或提交过程材料。
    pub fn cohort_closed(cohort: i32, student_rows: &[Map<String, Value>]) -> (bool, String) {
        let current_year = now()
            .format("%Y")
            .to_string()
            .parse::<i32>()
            .unwrap_or(cohort);
        if current_year > cohort {
            return (true, format!("{}届已过", cohort));
        }
        let mut total = 0usize;
        let mut graduated = 0usize;
        let mut active = 0usize;
        for row in student_rows {
            if int_of(row, "cohort") != cohort as i64 {
                continue;
            }
            total += 1;
            match text_of(row, "status") {
                "STUDYING" | "SUSPENDED" => active += 1,
                "GRADUATED" => graduated += 1,
                _ => {}
            }
        }
        if total > 0 && graduated > 0 && active == 0 {
            return (true, format!("{}届已全部毕业归档", cohort));
        }
        (false, String::new())
    }

    /// 判断届别是否已结束，结束后分数比例不可再修改。
    pub fn cohort_lock_state(
        cohort: i32,
        student_rows: &[Map<String, Value>],
    ) -> (bool, String) {
        let (closed, reason) = DissertationConfig::cohort_closed(cohort, student_rows);
        if closed {
            return (true, format!("{}，分数比例不可修改", reason));
        }
        (false, String::new())
    }
}

// ---- 输入模型 ----
/// 学生或指导教师提交过程材料的输入。
#[derive(Debug, Clone, Deserialize)]
pub struct StageSubmitInput {
    /// 论文编号，学生端可省略并按本人论文解析。
    #[serde(default, rename = "paperId")]
    pub paper_id: Option<String>,
    /// 阶段码。
    #[serde(rename = "stageCode")]
    pub stage_code: String,
    /// 提交材料文件名。
    #[serde(default, rename = "attachmentName")]
    pub attachment_name: Option<String>,
    /// 提交说明。
    #[serde(default)]
    pub comment: Option<String>,
}

/// 指导教师审核过程节点的输入。
#[derive(Debug, Clone, Deserialize)]
pub struct StageReviewInput {
    /// 论文编号。
    #[serde(rename = "paperId")]
    pub paper_id: String,
    /// 阶段码，省略时取该论文最近一条待审核记录。
    #[serde(default, rename = "stageCode")]
    pub stage_code: Option<String>,
    /// 审核决定：APPROVE 通过、REJECT 驳回重提、ROLLBACK 回退。
    pub decision: String,
    /// 审核意见，驳回与回退时必填。
    #[serde(default)]
    pub comment: Option<String>,
    /// 回退到的目标节点序号，仅在回退时使用。
    #[serde(default, rename = "targetStep")]
    pub target_step: Option<i32>,
}

/// 录入论文成绩的输入。
#[derive(Debug, Clone, Deserialize)]
pub struct ScoreInput {
    /// 论文编号。
    #[serde(rename = "paperId")]
    pub paper_id: String,
    /// 开题评分。
    #[serde(default, rename = "proposalScore")]
    pub proposal_score: Option<Value>,
    /// 中期评分。
    #[serde(default, rename = "midtermScore")]
    pub midterm_score: Option<Value>,
    /// 论文成绩。
    #[serde(rename = "thesisScore")]
    pub thesis_score: Value,
    /// 答辩成绩。
    #[serde(rename = "defenseScore")]
    pub defense_score: Value,
    /// 评语。
    #[serde(default)]
    pub comment: Option<String>,
}

// ---- 服务入口 ----
/// 毕业论文过程与统计服务。
#[derive(Clone)]
pub struct DissertationService {
    db: Db,
    registry: &'static ModelRegistry,
    audit: AuditService,
}

/// 毕业论文过程与统计服务：配置、状态机流转、成绩计算与三端查询实现。
impl DissertationService {
    /// 装配毕业论文服务，注册表须包含 11 个 `dis_` 模型元数据。
    pub fn new(db: Db, registry: &'static ModelRegistry, audit: AuditService) -> Self {
        Self {
            db,
            registry,
            audit,
        }
    }

    /// 返回阶段码对应的中文名称，未知阶段返回空串。
    pub fn stage_name(code: &str) -> &'static str {
        STAGES
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, name)| *name)
            .unwrap_or("")
    }

    /// 返回阶段码在状态机中的下标（从 0 开始）。
    pub fn stage_index(code: &str) -> Option<usize> {
        STAGES.iter().position(|(c, _)| *c == code)
    }

    /// 按论文成绩与答辩成绩计算总评成绩，保留一位小数。
    pub fn comprehensive_score(
        thesis: Decimal,
        defense: Decimal,
        thesis_weight: Decimal,
        defense_weight: Decimal,
    ) -> Decimal {
        Self::comprehensive_score_with_exam(
            thesis,
            defense,
            None,
            thesis_weight,
            defense_weight,
            Decimal::ZERO,
        )
    }

    /// 按管理员划分的论文、答辩、考试三项比例计算总评成绩。
    /// 学生没有考试标注成绩时，考试权重按论文与答辩权重等比回摊，避免无考试学生被扣分。
    pub fn comprehensive_score_with_exam(
        thesis: Decimal,
        defense: Decimal,
        exam: Option<Decimal>,
        thesis_weight: Decimal,
        defense_weight: Decimal,
        exam_weight: Decimal,
    ) -> Decimal {
        let (tw, dw, ew) = match exam {
            Some(_) if exam_weight > Decimal::ZERO => (thesis_weight, defense_weight, exam_weight),
            _ => {
                let base = thesis_weight + defense_weight;
                if base > Decimal::ZERO {
                    (
                        thesis_weight / base,
                        defense_weight / base,
                        Decimal::ZERO,
                    )
                } else {
                    (Decimal::ZERO, Decimal::ONE, Decimal::ZERO)
                }
            }
        };
        (thesis * tw + defense * dw + exam.unwrap_or(Decimal::ZERO) * ew)
            .round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
    }

    /// 按总评成绩换算等级：90 优秀、80 良好、70 中等、60 及格，低于 60 不及格。
    pub fn grade_of(score: Decimal) -> &'static str {
        if score >= Decimal::from(90) {
            "优秀"
        } else if score >= Decimal::from(80) {
            "良好"
        } else if score >= Decimal::from(70) {
            "中等"
        } else if score >= Decimal::from(60) {
            "及格"
        } else {
            "不及格"
        }
    }

    // ---- 配置与权重管理 ----
    /// 读取截止日期与评分权重配置，未配置时使用默认值。
    pub async fn get_config(&self) -> Result<DissertationConfig, ApiError> {
        let mut config = DissertationConfig::default();
        // ---- 读取 dis_ 配置键并解析权重、名额、截止日期与评分窗口 ----
        let meta = self.meta("sysSetting")?;
        let mut q = Query::of(meta);
        q.where_value(
            "settingKey",
            OperatorType::StartsWith,
            SqlValue::Str(CONFIG_PREFIX.to_string()),
        );
        let rows = self.db.select_all(&q).await?;
        for row in rows {
            let (Some(key), Some(value)) = (
                row.get("settingKey").and_then(Value::as_str),
                row.get("settingValue").and_then(Value::as_str),
            ) else {
                continue;
            };
            match key {
                "dis_thesis_weight" => {
                    if let Ok(v) = Decimal::from_str(value.trim()) {
                        config.thesis_weight = v;
                    }
                }
                "dis_defense_weight" => {
                    if let Ok(v) = Decimal::from_str(value.trim()) {
                        config.defense_weight = v;
                    }
                }
                "dis_exam_weight" => {
                    if let Ok(v) = Decimal::from_str(value.trim()) {
                        config.exam_weight = v;
                    }
                }
                "dis_advisor_capacity" => {
                    if let Ok(v) = value.trim().parse::<i32>() {
                        config.advisor_capacity = v;
                    }
                }
                "dis_defense_capacity" => {
                    if let Ok(v) = value.trim().parse::<i32>() {
                        config.defense_capacity = v;
                    }
                }
                "dis_similarity_threshold" => {
                    if let Ok(v) = Decimal::from_str(value.trim()) {
                        config.similarity_threshold = v;
                    }
                }
                other if other.starts_with("dis_deadline_") => {
                    let code = other.trim_start_matches("dis_deadline_");
                    if Self::stage_index(code).is_some() && !value.trim().is_empty() {
                        config
                            .deadlines
                            .insert(code.to_string(), value.trim().to_string());
                    }
                }
                other if other.starts_with("dis_window_") => {
                    let code = other.trim_start_matches("dis_window_");
                    if Self::stage_index(code).is_some() && !value.trim().is_empty() {
                        let mut parts = value.splitn(2, '|');
                        let start_at = parts.next().unwrap_or("").trim().to_string();
                        let end_at = parts.next().unwrap_or("").trim().to_string();
                        config.windows.insert(code.to_string(), ScoreWindow { start_at, end_at });
                    }
                }
                other if other.starts_with("dis_cohort_weights_") => {
                    let raw_cohort = other.trim_start_matches("dis_cohort_weights_");
                    if let Ok(cohort) = raw_cohort.parse::<i32>() {
                        let mut parts = value.split('|');
                        let tw = Decimal::from_str(parts.next().unwrap_or("").trim()).ok();
                        let dw = Decimal::from_str(parts.next().unwrap_or("").trim()).ok();
                        let ew = Decimal::from_str(parts.next().unwrap_or("").trim()).ok();
                        if let (Some(thesis_weight), Some(defense_weight), Some(exam_weight)) =
                            (tw, dw, ew)
                        {
                            config.cohort_weights.insert(
                                cohort.to_string(),
                                CohortWeights {
                                    cohort,
                                    thesis_weight,
                                    defense_weight,
                                    exam_weight,
                                    locked: false,
                                    lock_reason: String::new(),
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        // ---- 从学生档案归纳届别并标注锁定状态 ----
        // 从学生档案统计届别并标记已结束届别，供管理端区分可编辑与只读比例。
        let students = self.all_rows("disStudent", MAX_SCAN).await?;
        let mut cohorts = BTreeSet::new();
        for row in &students {
            let cohort = int_of(row, "cohort");
            if (2000..=2100).contains(&cohort) {
                cohorts.insert(cohort as i32);
            }
        }
        for cohort in &cohorts {
            let (locked, lock_reason) = DissertationConfig::cohort_lock_state(*cohort, &students);
            let entry = config
                .cohort_weights
                .entry(cohort.to_string())
                .or_insert_with(|| CohortWeights {
                    cohort: *cohort,
                    thesis_weight: config.thesis_weight,
                    defense_weight: config.defense_weight,
                    exam_weight: config.exam_weight,
                    locked,
                    lock_reason: lock_reason.clone(),
                });
            entry.locked = locked;
            entry.lock_reason = lock_reason;
        }
        config.cohorts = cohorts.into_iter().collect();
        Ok(config)
    }

    /// 返回指定届别生效的分数比例；未单独配置时使用管理员默认比例。
    pub async fn weights_for_cohort(
        &self,
        cohort: i32,
    ) -> Result<(Decimal, Decimal, Decimal), ApiError> {
        let config = self.get_config().await?;
        Ok(
            match config.cohort_weights.get(&cohort.to_string()) {
                Some(w) => (w.thesis_weight, w.defense_weight, w.exam_weight),
                None => (config.thesis_weight, config.defense_weight, config.exam_weight),
            },
        )
    }

    /// 保存指定届别的分数比例，要求三项权重在 0~1 且总和为 1；已结束届别拒绝修改。
    pub async fn save_cohort_weights(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<DissertationConfig, ApiError> {
        // ---- 届别范围与结束锁定检查 ----
        let Some(cohort) = body.get("cohort").and_then(Value::as_i64) else {
            return Err(ApiError::bad_request("请选择要配置分数比例的届别"));
        };
        if !(2000..=2100).contains(&cohort) {
            return Err(ApiError::bad_request("届别年份需在 2000 到 2100 之间"));
        }
        let config = self.get_config().await?;
        let students = self.all_rows("disStudent", MAX_SCAN).await?;
        let (locked, lock_reason) = DissertationConfig::cohort_lock_state(cohort as i32, &students);
        if locked {
            return Err(ApiError::bad_request(lock_reason));
        }
        // ---- 权重解析与总和校验 ----
        let current = config
            .cohort_weights
            .get(&cohort.to_string())
            .cloned()
            .unwrap_or_else(|| CohortWeights {
                cohort: cohort as i32,
                thesis_weight: config.thesis_weight,
                defense_weight: config.defense_weight,
                exam_weight: config.exam_weight,
                locked: false,
                lock_reason: String::new(),
            });
        let thesis = body
            .get("thesisWeight")
            .map(|v| parse_decimal(v, "论文成绩权重"))
            .transpose()?
            .unwrap_or(current.thesis_weight);
        let defense = body
            .get("defenseWeight")
            .map(|v| parse_decimal(v, "答辩成绩权重"))
            .transpose()?
            .unwrap_or(current.defense_weight);
        let exam = body
            .get("examWeight")
            .map(|v| parse_decimal(v, "考试标注成绩权重"))
            .transpose()?
            .unwrap_or(current.exam_weight);
        DissertationConfig::validate_weights(thesis, defense, exam)?;

        // ---- 事务内写入届别比例并留审计 ----
        let key = format!("dis_cohort_weights_{}", cohort);
        let value = format!("{}|{}|{}", thesis, defense, exam);
        let meta = self.meta("sysSetting")?;
        let stamp = format_datetime(&now());
        let mut tx = self.db.begin().await?;
        let mut q = Query::of(meta);
        q.where_eq("settingKey", SqlValue::Str(key.clone()));
        q.limit = Some(1);
        let existing = self
            .db
            .select_all_on(&mut tx, &q)
            .await?
            .first()
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut row = Map::new();
        row.insert("settingValue".into(), Value::String(value));
        row.insert("updatedAt".into(), Value::String(stamp));
        match existing {
            Some(id) => {
                self.db.update(&mut tx, meta, &id, &row).await?;
            }
            None => {
                row.insert("settingKey".into(), Value::String(key.clone()));
                self.db.insert(&mut tx, meta, &row).await?;
            }
        }
        self.audit
            .record_tx(
                &mut tx,
                Some(user),
                "修改",
                "毕业论文配置",
                None,
                &format!("设置 {}届分数比例：论文 {}、答辩 {}、考试 {}", cohort, thesis, defense, exam),
                0,
                true,
                ip,
            )
            .await;
        tx.commit().await.map_err(internal)?;
        self.get_config().await
    }

    /// 在已有事务中按论文所属届别的比例重新计算总评成绩与等级。
    pub async fn recompute_score_on(
        &self,
        tx: &mut ims_db::session::Tx<'_>,
        thesis_paper_id: &str,
    ) -> Result<(), ApiError> {
        let score_meta = self.meta("disScore")?;
        let Some(score) = self
            .db
            .find_by_id_tx(tx, score_meta, thesis_paper_id)
            .await?
        else {
            return Ok(());
        };
        let paper_meta = self.meta("disPaper")?;
        let cohort = match self.db.find_by_id_tx(tx, paper_meta, thesis_paper_id).await? {
            Some(paper) => int_of(&paper, "cohort") as i32,
            None => 0,
        };
        let (tw, dw, ew) = if cohort > 0 {
            self.weights_for_cohort(cohort).await?
        } else {
            let config = self.get_config().await?;
            (config.thesis_weight, config.defense_weight, config.exam_weight)
        };
        let comprehensive = Self::comprehensive_score_with_exam(
            decimal_of(&score, "thesisScore").unwrap_or(Decimal::ZERO),
            decimal_of(&score, "defenseScore").unwrap_or(Decimal::ZERO),
            decimal_of(&score, "examScore"),
            tw,
            dw,
            ew,
        );
        let mut patch = Map::new();
        patch.insert("comprehensiveScore".into(), Value::String(comprehensive.to_string()));
        patch.insert("grade".into(), Value::String(Self::grade_of(comprehensive).to_string()));
        self.db.update(tx, score_meta, thesis_paper_id, &patch).await?;
        Ok(())
    }

    /// 保存管理员配置的截止日期与评分权重，仅接受白名单键，并写入审计。
    pub async fn save_config(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<DissertationConfig, ApiError> {
        let current = self.get_config().await?;
        let mut thesis_weight = current.thesis_weight;
        let mut defense_weight = current.defense_weight;
        let mut exam_weight = current.exam_weight;
        let mut deadlines = current.deadlines.clone();
        let mut windows = current.windows.clone();
        let mut updates: BTreeMap<String, String> = BTreeMap::new();

        // ---- 白名单解析各配置项并检查格式与范围 ----
        for (key, value) in body {
            match key.as_str() {
                "thesisWeight" => {
                    let v = parse_decimal(value, "论文成绩权重")?;
                    if v.is_sign_negative() || v > Decimal::ONE {
                        return Err(ApiError::bad_request("论文成绩权重必须在 0 到 1 之间"));
                    }
                    thesis_weight = v;
                    updates.insert("dis_thesis_weight".to_string(), v.to_string());
                }
                "defenseWeight" => {
                    let v = parse_decimal(value, "答辩成绩权重")?;
                    if v.is_sign_negative() || v > Decimal::ONE {
                        return Err(ApiError::bad_request("答辩成绩权重必须在 0 到 1 之间"));
                    }
                    defense_weight = v;
                    updates.insert("dis_defense_weight".to_string(), v.to_string());
                }
                "examWeight" => {
                    let v = parse_decimal(value, "考试标注成绩权重")?;
                    if v.is_sign_negative() || v > Decimal::ONE {
                        return Err(ApiError::bad_request("考试标注成绩权重必须在 0 到 1 之间"));
                    }
                    exam_weight = v;
                    updates.insert("dis_exam_weight".to_string(), v.to_string());
                }
                "advisorCapacity" => {
                    let v = parse_int(value, "默认指导名额")?;
                    if !(1..=1000).contains(&v) {
                        return Err(ApiError::bad_request("默认指导名额需在 1 至 1000 之间"));
                    }
                    updates.insert("dis_advisor_capacity".to_string(), v.to_string());
                }
                "defenseCapacity" => {
                    let v = parse_int(value, "默认答辩名额")?;
                    if !(1..=1000).contains(&v) {
                        return Err(ApiError::bad_request("默认答辩名额需在 1 至 1000 之间"));
                    }
                    updates.insert("dis_defense_capacity".to_string(), v.to_string());
                }
                "similarityThreshold" => {
                    let v = parse_decimal(value, "查重阈值")?;
                    if v.is_sign_negative() || v > Decimal::from(100) {
                        return Err(ApiError::bad_request("查重阈值必须在 0 到 100 之间"));
                    }
                    updates.insert("dis_similarity_threshold".to_string(), v.to_string());
                }
                "deadlines" => {
                    let Some(map) = value.as_object() else {
                        return Err(ApiError::bad_request("截止时间配置格式不正确"));
                    };
                    for (code, raw) in map {
                        if Self::stage_index(code).is_none() {
                            return Err(ApiError::bad_request(format!(
                                "过程节点「{}」不存在",
                                truncate(code, 32)
                            )));
                        }
                        let text = raw.as_str().map(str::trim).unwrap_or("");
                        if text.is_empty() {
                            deadlines.remove(code);
                            updates.insert(format!("dis_deadline_{}", code), String::new());
                            continue;
                        }
                        let parsed = parse_deadline(text).ok_or_else(|| {
                            ApiError::bad_request("截止日期格式不正确，请使用年-月-日 时:分:秒")
                        })?;
                        let formatted = format_datetime(&parsed);
                        deadlines.insert(code.clone(), formatted.clone());
                        updates.insert(format!("dis_deadline_{}", code), formatted);
                    }
                }
                "windows" => {
                    let Some(map) = value.as_object() else {
                        return Err(ApiError::bad_request("评分窗口配置格式不正确"));
                    };
                    for (code, raw) in map {
                        if Self::stage_index(code).is_none() {
                            return Err(ApiError::bad_request(format!(
                                "过程节点「{}」不存在",
                                truncate(code, 32)
                            )));
                        }
                        if raw.is_null() || raw.as_str().is_some_and(str::is_empty) {
                            windows.remove(code);
                            updates.insert(format!("dis_window_{}", code), String::new());
                            continue;
                        }
                        let obj = raw.as_object().ok_or_else(|| {
                            ApiError::bad_request("评分窗口需包含开始与结束时间")
                        })?;
                        let format_window = |key: &str| -> Result<String, ApiError> {
                            let text = obj.get(key).and_then(Value::as_str).unwrap_or("").trim();
                            if text.is_empty() {
                                return Ok(String::new());
                            }
                            let parsed = parse_deadline(text).ok_or_else(|| {
                                ApiError::bad_request("评分窗口时间格式不正确，请使用年-月-日 时:分:秒")
                            })?;
                            Ok(format_datetime(&parsed))
                        };
                        let start_at = format_window("startAt")?;
                        let end_at = format_window("endAt")?;
                        if !start_at.is_empty() && !end_at.is_empty() && start_at > end_at {
                            return Err(ApiError::bad_request("评分窗口开始时间不能晚于结束时间"));
                        }
                        windows.insert(code.clone(), ScoreWindow { start_at: start_at.clone(), end_at: end_at.clone() });
                        updates.insert(format!("dis_window_{}", code), format!("{}|{}", start_at, end_at));
                    }
                }
                _ => {
                    return Err(ApiError::bad_request(format!(
                        "配置项「{}」不受支持",
                        truncate(key, 32)
                    )))
                }
            }
        }
        // ---- 默认权重三项之和必须为 1 ----
        let sum = thesis_weight + defense_weight + exam_weight;
        if (sum - Decimal::ONE).abs() > Decimal::from_str("0.0001").unwrap_or(Decimal::ZERO) {
            return Err(ApiError::bad_request(
                "论文成绩、答辩成绩与考试标注成绩的权重之和必须为 1",
            ));
        }

        // ---- 事务内写入设置表并留审计 ----
        let meta = self.meta("sysSetting")?;
        let stamp = format_datetime(&now());
        let mut tx = self.db.begin().await?;
        for (key, value) in &updates {
            let mut q = Query::of(meta);
            q.where_eq("settingKey", SqlValue::Str(key.clone()));
            q.limit = Some(1);
            let existing = self
                .db
                .select_all_on(&mut tx, &q)
                .await?
                .first()
                .and_then(|r| r.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let mut row = Map::new();
            row.insert("settingValue".into(), Value::String(value.clone()));
            row.insert("updatedAt".into(), Value::String(stamp.clone()));
            match existing {
                Some(id) => {
                    self.db.update(&mut tx, meta, &id, &row).await?;
                }
                None => {
                    row.insert("settingKey".into(), Value::String(key.clone()));
                    self.db.insert(&mut tx, meta, &row).await?;
                }
            }
        }
        self.audit
            .record_tx(
                &mut tx,
                Some(user),
                "修改",
                "毕业论文配置",
                None,
                &format!(
                    "更新配置项 {}",
                    updates.keys().map(String::as_str).collect::<Vec<_>>().join("、")
                ),
                0,
                true,
                ip,
            )
            .await;
        tx.commit().await.map_err(internal)?;
        self.get_config().await
    }

    // ---- 学生端与过程流转 ----
    /// 学生端查询本人论文与当前阶段，按档案编号强制归属。
    pub async fn student_paper(&self, user: &PortalUser) -> Result<Value, ApiError> {
        self.require_portal(user, "student")?;
        let student = self.student_profile(&user.profile_id).await?;
        let paper = self.own_student_paper(&user.profile_id).await?;
        let teacher_id = text_of(&paper, "teacherId");
        let teacher = self
            .profile_by_id("disTeacher", teacher_id)
            .await
            .map(|r| {
                json!({
                    "id": text_of(&r, "id"),
                    "name": text_of(&r, "name"),
                    "teacherNo": text_of(&r, "teacherNo"),
                    "post": text_of(&r, "post")
                })
            })
            .unwrap_or(Value::Null);
        let stage_code = text_of(&paper, "currentStage");
        Ok(json!({
            "paper": paper,
            "student": {
                "id": text_of(&student, "id"),
                "name": text_of(&student, "name"),
                "studentNo": text_of(&student, "studentNo"),
                "cohort": int_of(&student, "cohort"),
                "status": text_of(&student, "status"),
                "classId": text_of(&student, "classId")
            },
            "teacher": teacher,
            "currentStage": stage_code,
            "currentStageName": Self::stage_name(stage_code),
            "stages": Self::stage_catalog()
        }))
    }

    /// 学生端查询本人过程节点与版本历史，按档案编号强制归属。
    pub async fn student_progress(&self, user: &PortalUser) -> Result<Value, ApiError> {
        self.require_portal(user, "student")?;
        let paper = self.own_student_paper(&user.profile_id).await?;
        let rows = self.progress_rows(text_of(&paper, "id")).await?;
        Ok(json!({
            "paperId": text_of(&paper, "id"),
            "currentStage": text_of(&paper, "currentStage"),
            "currentStageName": Self::stage_name(text_of(&paper, "currentStage")),
            "rows": rows,
            "total": rows.len()
        }))
    }

    /// 下载过程节点材料信息单：按入口与论文归属核对后生成可打开的 PDF 文档。
    ///
    /// 演示数据只保存材料文件名，下载内容由该条过程记录汇总生成；后续接入真实文件存储时
    /// 可在此优先返回已上传的原始文件。
    pub async fn download_progress_material(
        &self,
        user: &PortalUser,
        portal: &str,
        progress_id: &str,
    ) -> Result<(Vec<u8>, String, String), ApiError> {
        self.require_portal(user, portal)?;
        let row = self.db.find_by_id(self.meta("disProgress")?, progress_id).await?
            .ok_or_else(|| ApiError::not_found("过程记录不存在"))?;
        let paper_id = text_of(&row, "paperId");
        let paper = self.paper_by_id(paper_id).await?;
        if !self.can_access_paper(user, portal, &paper).await? {
            return Err(ApiError::not_found("过程记录不存在或无权查看"));
        }
        let name = text_of(&row, "attachmentName").to_string();
        if name.is_empty() {
            return Err(ApiError::not_found("该节点暂无材料"));
        }
        let rows = [
            ("论文题目", text_of(&paper, "title")),
            ("提交节点", text_of(&row, "stageName")),
            ("材料名称", name.as_str()),
            ("节点状态", text_of(&row, "status")),
            ("提交时间", text_of(&row, "submittedAt")),
            ("审核意见", text_of(&row, "comment")),
        ];
        // 先生成 Word 信息单，再由内置转换器解析 Word 正文并渲染为 PDF 下载。
        let docx = crate::docx::render_document("论文过程材料信息单", &rows)?;
        let pdf = crate::docx_to_pdf::convert(&docx)?;
        let stem = name
            .strip_suffix(".pdf")
            .or_else(|| name.strip_suffix(".PDF"))
            .unwrap_or(&name);
        Ok((pdf, "application/pdf".to_string(), format!("材料信息_{}.pdf", stem)))
    }

    /// 学生端查询本人成绩，按档案编号强制归属。
    pub async fn student_score(&self, user: &PortalUser) -> Result<Value, ApiError> {
        self.require_portal(user, "student")?;
        let paper = self.own_student_paper(&user.profile_id).await?;
        let score = self.score_by_paper(text_of(&paper, "id")).await?;
        let config = self.get_config().await?;
        let cohort = int_of(&paper, "cohort") as i32;
        let weights = config.cohort_weights.get(&cohort.to_string()).cloned().unwrap_or_else(|| {
            CohortWeights {
                cohort,
                thesis_weight: config.thesis_weight,
                defense_weight: config.defense_weight,
                exam_weight: config.exam_weight,
                locked: false,
                lock_reason: String::new(),
            }
        });
        Ok(json!({
            "paperId": text_of(&paper, "id"),
            "title": text_of(&paper, "title"),
            "score": score,
            "windows": config.windows,
            "cohort": cohort,
            "weights": weights
        }))
    }

    /// 学生或指导教师提交过程节点材料：校验状态机顺序、身份归属与截止时间，
    /// 保留所有驳回与重提的版本历史，并以短事务同步更新论文当前阶段和审计。
    pub async fn submit_stage(
        &self,
        user: &PortalUser,
        portal: &str,
        input: StageSubmitInput,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 身份、论文归属与提交入口校验 ----
        self.require_portal(user, portal)?;
        let student_submit = portal == "student";
        self.check_portal_status(user, portal, false).await?;

        let paper_id = match (input.paper_id.as_deref(), student_submit) {
            (Some(id), _) if !id.trim().is_empty() => id.trim().to_string(),
            (_, true) => {
                text_of(&self.own_student_paper(&user.profile_id).await?, "id").to_string()
            }
            _ => return Err(ApiError::bad_request("请选择要提交的论文")),
        };
        let paper = self.paper_by_id(&paper_id).await?;
        if !self.can_access_paper(user, portal, &paper).await? {
            return Err(ApiError::not_found("论文不存在或无权操作"));
        }

        // ---- 状态机顺序、重复提交与截止时间校验 ----
        let code = input.stage_code.trim();
        if Self::stage_index(code).is_none() {
            return Err(ApiError::bad_request("过程节点不存在"));
        }
        let allowed = if student_submit {
            STUDENT_STAGES
        } else {
            TEACHER_STAGES
        };
        if !allowed.contains(&code) {
            return Err(ApiError::bad_request("当前身份不能提交该过程节点"));
        }
        let target_step = (Self::stage_index(code).unwrap_or(0) + 1) as i64;
        let progress = self.progress_rows(&paper_id).await?;
        let approved_step = progress
            .iter()
            .filter(|r| text_of(r, "status") == STATUS_APPROVED)
            .map(|r| int_of(r, "stepNo"))
            .max()
            .unwrap_or(0);
        if target_step > approved_step + 1 {
            return Err(ApiError::bad_request("请先完成前序过程节点"));
        }
        if target_step <= approved_step {
            let resubmittable = progress.iter().any(|r| {
                int_of(r, "stepNo") == target_step
                    && matches!(text_of(r, "status"), STATUS_REJECTED | STATUS_ROLLED_BACK)
            });
            if !resubmittable {
                return Err(ApiError::bad_request("该过程节点已完成，无需重复提交"));
            }
        } else if progress.iter().any(|r| {
            int_of(r, "stepNo") == target_step
                && matches!(text_of(r, "status"), STATUS_SUBMITTED | STATUS_PENDING)
        }) {
            return Err(ApiError::bad_request("该过程节点已提交，请等待审核结果"));
        }
        self.check_deadline(code).await?;

        // ---- 事务内写入过程版本并同步论文当前阶段 ----
        let version = next_version(&progress, target_step);
        let stamp = format_datetime(&now());
        let comment = clean_text(input.comment.as_deref(), 500);
        let attachment = clean_text(input.attachment_name.as_deref(), 255);
        let mut row = Map::new();
        row.insert("paperId".into(), Value::String(paper_id.clone()));
        row.insert("stepNo".into(), json!(target_step));
        row.insert("stageCode".into(), Value::String(code.to_string()));
        row.insert(
            "stageName".into(),
            Value::String(Self::stage_name(code).to_string()),
        );
        row.insert("status".into(), Value::String(STATUS_SUBMITTED.to_string()));
        row.insert("submitterId".into(), Value::String(user.profile_id.clone()));
        row.insert("submittedAt".into(), Value::String(stamp.clone()));
        row.insert("version".into(), Value::String(version.clone()));
        if !comment.is_empty() {
            row.insert("comment".into(), Value::String(comment.clone()));
        }
        if !attachment.is_empty() {
            row.insert("attachmentName".into(), Value::String(attachment.clone()));
        }

        let progress_meta = self.meta("disProgress")?;
        let paper_meta = self.meta("disPaper")?;
        let mut tx = self.db.begin().await?;
        self.db.insert(&mut tx, progress_meta, &row).await?;
        let mut paper_patch = Map::new();
        paper_patch.insert("currentStage".into(), Value::String(code.to_string()));
        self.db
            .update(&mut tx, paper_meta, &paper_id, &paper_patch)
            .await?;
        let detail = if attachment.is_empty() {
            format!("{}（第 {} 版）", Self::stage_name(code), version)
        } else {
            format!(
                "{}（第 {} 版），材料：{}",
                Self::stage_name(code),
                version,
                attachment
            )
        };
        self.audit
            .record_tx(
                &mut tx,
                Some(&audit_user(user)),
                "提交过程材料",
                "毕业论文过程",
                Some(&paper_id),
                &detail,
                0,
                true,
                ip,
            )
            .await;
        tx.commit().await.map_err(internal)?;
        // ---- 组装提交结果 ----
        Ok(json!({
            "paperId": paper_id,
            "stageCode": code,
            "stageName": Self::stage_name(code),
            "stepNo": target_step,
            "status": STATUS_SUBMITTED,
            "version": version,
            "submittedAt": stamp,
            "currentStage": code
        }))
    }

    /// 指导教师审核所带学生的过程节点：支持通过、驳回重提与回退，
    /// 审核意见留痕，状态变更与审计在同一事务中提交。
    pub async fn review_stage(
        &self,
        user: &PortalUser,
        input: StageReviewInput,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 审核决定与意见校验 ----
        self.require_portal(user, "teacher")?;
        self.check_portal_status(user, "teacher", false).await?;
        let decision = match input.decision.trim().to_ascii_uppercase().as_str() {
            "APPROVE" | "APPROVED" | "通过" => STATUS_APPROVED,
            "REJECT" | "REJECTED" | "驳回" => STATUS_REJECTED,
            "ROLLBACK" | "ROLLED_BACK" | "回退" => STATUS_ROLLED_BACK,
            _ => return Err(ApiError::bad_request("审核决定只能是通过、驳回或回退")),
        };
        let comment = clean_text(input.comment.as_deref(), 500);
        if decision != STATUS_APPROVED && comment.is_empty() {
            return Err(ApiError::bad_request("驳回或回退时请填写审核意见"));
        }

        // ---- 定位待审核节点并计算回退目标 ----
        let paper_id = input.paper_id.trim();
        let paper = self.paper_by_id(paper_id).await?;
        if !self.can_access_paper(user, "teacher", &paper).await? {
            return Err(ApiError::not_found("论文不存在或无权审核"));
        }
        let cohort = int_of(&paper, "cohort") as i32;
        let students = self.all_rows("disStudent", MAX_SCAN).await?;
        let (closed, reason) = DissertationConfig::cohort_closed(cohort, &students);
        if closed {
            return Err(ApiError::bad_request(format!("{}，不能审核过程材料", reason)));
        }
        let progress = self.progress_rows(paper_id).await?;
        let pending = match input
            .stage_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(code) => progress.into_iter().rev().find(|r| {
                text_of(r, "stageCode") == code
                    && matches!(text_of(r, "status"), STATUS_SUBMITTED | STATUS_PENDING)
            }),
            None => progress
                .into_iter()
                .rev()
                .find(|r| matches!(text_of(r, "status"), STATUS_SUBMITTED | STATUS_PENDING)),
        }
        .ok_or_else(|| ApiError::bad_request("没有待审核的过程材料"))?;

        let step_no = int_of(&pending, "stepNo");
        let stage_code = text_of(&pending, "stageCode").to_string();
        let stamp = format_datetime(&now());
        let mut patch = Map::new();
        patch.insert("status".into(), Value::String(decision.to_string()));
        patch.insert("reviewedAt".into(), Value::String(stamp.clone()));
        patch.insert("reviewerId".into(), Value::String(user.profile_id.clone()));
        if !comment.is_empty() {
            patch.insert("comment".into(), Value::String(comment.clone()));
        }

        let mut current_stage = stage_code.clone();
        if decision == STATUS_ROLLED_BACK {
            let target = input.target_step.unwrap_or((step_no - 1) as i32);
            if target < 1 || i64::from(target) >= step_no {
                return Err(ApiError::bad_request("回退的目标节点不在允许范围内"));
            }
            current_stage = STAGES
                .get((target - 1) as usize)
                .or_else(|| STAGES.first())
                .map(|(c, _)| (*c).to_string())
                .unwrap_or_default();
        }

        // ---- 事务内更新审核状态并留审计 ----
        let progress_meta = self.meta("disProgress")?;
        let progress_id = text_of(&pending, "id");
        let paper_meta = self.meta("disPaper")?;
        let mut tx = self.db.begin().await?;
        self.db
            .update(&mut tx, progress_meta, progress_id, &patch)
            .await?;
        let mut paper_patch = Map::new();
        paper_patch.insert("currentStage".into(), Value::String(current_stage.clone()));
        self.db
            .update(&mut tx, paper_meta, paper_id, &paper_patch)
            .await?;
        let action = match decision {
            STATUS_APPROVED => "审核通过过程材料",
            STATUS_REJECTED => "驳回过程材料",
            _ => "回退过程节点",
        };
        self.audit
            .record_tx(
                &mut tx,
                Some(&audit_user(user)),
                action,
                "毕业论文过程",
                Some(paper_id),
                &format!("{}：{}", Self::stage_name(&stage_code), comment),
                0,
                true,
                ip,
            )
            .await;
        tx.commit().await.map_err(internal)?;
        // ---- 组装审核结果 ----
        Ok(json!({
            "paperId": paper_id,
            "progressId": progress_id,
            "stageCode": stage_code,
            "stageName": Self::stage_name(&stage_code),
            "decision": decision,
            "status": decision,
            "currentStage": current_stage,
            "reviewedAt": stamp,
            "comment": comment
        }))
    }

    /// 教师端查询本人所带学生论文列表，可按届别、院系、阶段与关键字筛选。
    /// 归属条件按档案编号与入口编号强制注入，不信任请求中的教师编号。
    pub async fn teacher_papers(
        &self,
        user: &PortalUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Value, ApiError> {
        self.require_portal(user, "teacher")?;
        let teacher = self.teacher_profile(&user.profile_id).await?;
        let owned = self.owned_paper_ids(user, "teacher").await?;
        if owned.is_empty() {
            return Ok(page_empty(params));
        }
        let paper_meta = self.meta("disPaper")?;
        let mut q = Query::of(paper_meta);
        q.in_values("id", owned.into_iter().map(SqlValue::Str).collect());
        if let Some(cohort) = param_i32(params, "cohort") {
            q.where_eq("cohort", SqlValue::Int(cohort));
        }
        if let Some(dept) = param_text(params, "departmentId") {
            q.where_eq("departmentId", SqlValue::Str(dept));
        }
        if let Some(stage) = param_text(params, "stage") {
            q.where_eq("currentStage", SqlValue::Str(stage));
        }
        if let Some(keyword) = param_text(params, "keyword") {
            q.where_value("title", OperatorType::Like, SqlValue::Str(keyword));
        }
        q.order_by("cohort", true);
        q.order_by("id", false);
        let (page, size) = paging(params);
        let result = self.db.select_page(&q, page, size).await?;
        let rows = self.enrich_papers(result.rows.clone()).await?;
        let mut body = page_json(result);
        if let Value::Object(ref mut map) = body {
            map.insert("rows".into(), Value::Array(rows));
            map.insert(
                "teacherStatus".into(),
                Value::String(text_of(&teacher, "status").to_string()),
            );
        }
        Ok(body)
    }

    /// 教师端查询所带学生某篇论文的过程节点，跨归属一律按不存在处理。
    pub async fn teacher_paper_progress(
        &self,
        user: &PortalUser,
        paper_id: &str,
    ) -> Result<Value, ApiError> {
        self.require_portal(user, "teacher")?;
        let paper = self.paper_by_id(paper_id).await?;
        if !self.can_access_paper(user, "teacher", &paper).await? {
            return Err(ApiError::not_found("论文不存在或无权查看"));
        }
        let rows = self.progress_rows(paper_id).await?;
        Ok(json!({
            "paperId": paper_id,
            "title": text_of(&paper, "title"),
            "studentId": text_of(&paper, "studentId"),
            "currentStage": text_of(&paper, "currentStage"),
            "currentStageName": Self::stage_name(text_of(&paper, "currentStage")),
            "rows": rows,
            "total": rows.len()
        }))
    }

    /// 录入论文成绩：按配置权重计算总评与等级，校验教师归属，重复提交同值幂等。
    pub async fn save_score(
        &self,
        user: &PortalUser,
        input: ScoreInput,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 归属、分值范围与评分窗口校验 ----
        self.require_portal(user, "teacher")?;
        self.check_portal_status(user, "teacher", false).await?;
        let paper_id = input.paper_id.trim();
        let paper = self.paper_by_id(paper_id).await?;
        if !self.can_access_paper(user, "teacher", &paper).await? {
            return Err(ApiError::not_found("论文不存在或无权评定成绩"));
        }
        let thesis = parse_decimal(&input.thesis_score, "论文成绩")?;
        let defense = parse_decimal(&input.defense_score, "答辩成绩")?;
        check_score_range(thesis, "论文成绩")?;
        check_score_range(defense, "答辩成绩")?;
        let proposal = optional_score(&input.proposal_score, "开题评分")?;
        let midterm = optional_score(&input.midterm_score, "中期评分")?;
        let config = self.get_config().await?;
        if proposal.is_some() {
            config.check_score_window("PROPOSAL_REVIEW", stage_label("PROPOSAL_REVIEW"))?;
        }
        if midterm.is_some() {
            config.check_score_window("MIDTERM_SUBMIT", stage_label("MIDTERM_SUBMIT"))?;
        }
        config.check_score_window("ADVISOR_REVIEW", stage_label("ADVISOR_REVIEW"))?;
        config.check_score_window("DEFENSE", stage_label("DEFENSE"))?;
        let meta = self.meta("disScore")?;
        let existing = self.score_by_paper(paper_id).await?;
        let exam_score = existing
            .as_ref()
            .and_then(|row| decimal_of(row, "examScore"));
        let cohort = int_of(&paper, "cohort") as i32;
        let (tw, dw, ew) = match config.cohort_weights.get(&cohort.to_string()) {
            Some(w) => (w.thesis_weight, w.defense_weight, w.exam_weight),
            None => (config.thesis_weight, config.defense_weight, config.exam_weight),
        };
        let comprehensive = Self::comprehensive_score_with_exam(
            thesis,
            defense,
            exam_score,
            tw,
            dw,
            ew,
        );
        let grade = Self::grade_of(comprehensive);
        let stamp = format_datetime(&now());
        // ---- 同值重复提交幂等返回 ----
        let comment = clean_text(input.comment.as_deref(), 500);
        let same = existing.as_ref().is_some_and(|row| {
            decimal_of(row, "thesisScore") == Some(thesis)
                && decimal_of(row, "defenseScore") == Some(defense)
                && decimal_of(row, "comprehensiveScore") == Some(comprehensive)
        });
        if same {
            return Ok(json!({"score": existing, "idempotent": true}));
        }

        // ---- 事务内写入成绩并留审计 ----
        let mut row = Map::new();
        row.insert("thesisScore".into(), Value::String(thesis.to_string()));
        row.insert("defenseScore".into(), Value::String(defense.to_string()));
        row.insert(
            "comprehensiveScore".into(),
            Value::String(comprehensive.to_string()),
        );
        row.insert("grade".into(), Value::String(grade.to_string()));
        row.insert("status".into(), Value::String("FINAL".to_string()));
        row.insert("scoredBy".into(), Value::String(user.profile_id.clone()));
        row.insert("scoredAt".into(), Value::String(stamp.clone()));
        if let Some(v) = proposal {
            row.insert("proposalScore".into(), Value::String(v.to_string()));
        }
        if let Some(v) = midterm {
            row.insert("midtermScore".into(), Value::String(v.to_string()));
        }

        let mut tx = self.db.begin().await?;
        let saved =
            match existing.and_then(|r| r.get("id").and_then(Value::as_str).map(str::to_string)) {
                Some(id) => {
                    self.db.update(&mut tx, meta, &id, &row).await?;
                    id
                }
                None => {
                    row.insert("paperId".into(), Value::String(paper_id.to_string()));
                    self.db.insert(&mut tx, meta, &row).await?
                }
            };
        self.audit
            .record_tx(
                &mut tx,
                Some(&audit_user(user)),
                "录入论文成绩",
                "毕业论文成绩",
                Some(paper_id),
                &format!(
                    "论文 {} 分、答辩 {} 分、总评 {} 分、等级 {} {}",
                    thesis, defense, comprehensive, grade, comment
                ),
                0,
                true,
                ip,
            )
            .await;
        tx.commit().await.map_err(internal)?;
        let score = self.db.find_by_id(meta, &saved).await?;
        Ok(json!({"score": score, "idempotent": false}))
    }

    // ---- 管理端：统计与字典 ----
    /// 管理端进度与成绩分布统计，按届别、院系、学籍状态与阶段过滤。
    /// 数据范围按当前管理员归属与范围强制注入，排序与筛选不接受原始 SQL。
    pub async fn admin_stats(
        &self,
        user: &LoginUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Value, ApiError> {
        // ---- 加载可见论文与学籍、院系、成绩基础字典 ----
        let dept_scope = admin_scope(user);
        let cohort = param_i32(params, "cohort");
        let stage = param_text(params, "stage");
        let status = param_text(params, "status");
        let papers = self
            .papers_in_scope(dept_scope.as_deref(), cohort, stage.as_deref(), None)
            .await?;
        let students = self.all_rows("disStudent", MAX_SCAN).await?;
        let mut student_status_by_cohort: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
        for row in &students {
            let cohort = row
                .get("cohort")
                .map(|value| value.to_string())
                .unwrap_or_default();
            let status = text_of(row, "status").to_string();
            *student_status_by_cohort
                .entry(cohort)
                .or_default()
                .entry(status)
                .or_insert(0) += 1;
        }
        let student_map: BTreeMap<String, Map<String, Value>> = students
            .into_iter()
            .map(|r| (text_of(&r, "id").to_string(), r))
            .collect();
        let departments = self.all_rows("disDepartment", MAX_SCAN).await?;
        let dept_names: BTreeMap<String, String> = departments
            .into_iter()
            .map(|r| {
                (
                    text_of(&r, "id").to_string(),
                    text_of(&r, "name").to_string(),
                )
            })
            .collect();
        let scores = self.all_rows("disScore", MAX_SCAN).await?;
        let score_map: BTreeMap<String, Map<String, Value>> = scores
            .into_iter()
            .map(|r| (text_of(&r, "paperId").to_string(), r))
            .collect();

        // ---- 按阶段、院系与学籍状态聚合 ----
        let mut by_stage: BTreeMap<String, i64> = BTreeMap::new();
        for (code, _) in STAGES {
            by_stage.insert((*code).to_string(), 0);
        }
        let mut by_department: BTreeMap<String, i64> = BTreeMap::new();
        let mut by_status: BTreeMap<String, i64> = BTreeMap::new();
        let mut visible: Vec<Map<String, Value>> = Vec::new();
        for paper in papers {
            let student_status = student_map
                .get(text_of(&paper, "studentId"))
                .map(|r| text_of(r, "status"))
                .unwrap_or("");
            if let Some(ref want) = status {
                if want != student_status {
                    continue;
                }
            }
            let stage_code = text_of(&paper, "currentStage");
            *by_stage.entry(stage_code.to_string()).or_insert(0) += 1;
            *by_department
                .entry(text_of(&paper, "departmentId").to_string())
                .or_insert(0) += 1;
            *by_status.entry(student_status.to_string()).or_insert(0) += 1;
            visible.push(paper);
        }

        // ---- 成绩分布与逾期材料统计 ----
        let mut total_score = Decimal::ZERO;
        let mut score_count = 0i64;
        let mut in_range = 0i64;
        let mut excellent = 0i64;
        let mut bands: BTreeMap<&str, i64> = BTreeMap::from([
            ("不及格", 0),
            ("及格", 0),
            ("中等", 0),
            ("良好", 0),
            ("优秀", 0),
        ]);
        for paper in &visible {
            let Some(score) = score_map.get(text_of(paper, "id")) else {
                continue;
            };
            let Some(value) = decimal_of(score, "comprehensiveScore") else {
                continue;
            };
            if text_of(score, "status") == "PENDING" {
                continue;
            }
            score_count += 1;
            total_score += value;
            if value >= Decimal::from(60) && value <= Decimal::from(90) {
                in_range += 1;
            }
            if value >= Decimal::from(90) {
                excellent += 1;
            }
            *bands.entry(Self::grade_of(value)).or_insert(0) += 1;
        }
        let average = if score_count > 0 {
            (total_score / Decimal::from(score_count))
                .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
        } else {
            Decimal::ZERO
        };
        let ratio = |part: i64, all: i64| -> Decimal {
            if all == 0 {
                Decimal::ZERO
            } else {
                (Decimal::from(part) * Decimal::from(100) / Decimal::from(all))
                    .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
            }
        };
        let overdue = self.overdue_papers(&visible, &student_map).await?;

        // ---- 组装统计响应 ----
        Ok(json!({
            "cohort": cohort,
            "departmentScope": dept_scope,
            "total": visible.len(),
            "byStage": STAGES.iter().map(|(code, name)| json!({
                "stageCode": code,
                "stageName": name,
                "count": by_stage.get(*code).copied().unwrap_or(0)
            })).collect::<Vec<_>>(),
            "byDepartment": by_department.iter().map(|(id, count)| json!({
                "departmentId": id,
                "departmentName": dept_names.get(id).map(String::as_str).unwrap_or(""),
                "count": count
            })).collect::<Vec<_>>(),
            "byStatus": by_status,
            "studentStatusByCohort": student_status_by_cohort,
            "score": {
                "count": score_count,
                "average": average.to_string(),
                "range60to90": in_range,
                "range60to90Ratio": ratio(in_range, score_count).to_string(),
                "excellent": excellent,
                "excellentRatio": ratio(excellent, score_count).to_string(),
                "distribution": bands.iter().map(|(label, count)| json!({
                    "grade": label,
                    "count": count,
                    "ratio": ratio(*count, score_count).to_string()
                })).collect::<Vec<_>>()
            },
            "overdue": overdue
        }))
    }

    /// 管理端论文列表，支持届别、院系、状态、阶段、关键字与白名单排序。
    pub async fn admin_papers(
        &self,
        user: &LoginUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Value, ApiError> {
        // ---- 范围筛选与学籍状态过滤 ----
        let dept_scope = admin_scope(user);
        let cohort = param_i32(params, "cohort");
        let stage = param_text(params, "stage");
        let status = param_text(params, "status");
        let keyword = param_text(params, "keyword");
        let mut papers = self
            .papers_in_scope(
                dept_scope.as_deref(),
                cohort,
                stage.as_deref(),
                keyword.as_deref(),
            )
            .await?;
        if let Some(ref want) = status {
            let students = self.all_rows("disStudent", MAX_SCAN).await?;
            let allowed: BTreeSet<String> = students
                .into_iter()
                .filter(|r| text_of(r, "status") == want)
                .map(|r| text_of(&r, "id").to_string())
                .collect();
            papers.retain(|r| allowed.contains(text_of(r, "studentId")));
        }
        // ---- 白名单排序与分页 ----
        let sort_field = whitelist(
            params.get("sort").map(String::as_str),
            &["cohort", "currentStage", "title", "id"],
            "cohort",
        );
        let desc = params
            .get("order")
            .map(String::as_str)
            .unwrap_or("desc")
            .eq_ignore_ascii_case("desc");
        match sort_field {
            "cohort" => {
                papers.sort_by(|a, b| cmp_i64(int_of(a, "cohort"), int_of(b, "cohort"), desc))
            }
            "currentStage" => papers.sort_by(|a, b| {
                cmp_text(text_of(a, "currentStage"), text_of(b, "currentStage"), desc)
            }),
            "title" => {
                papers.sort_by(|a, b| cmp_text(text_of(a, "title"), text_of(b, "title"), desc))
            }
            _ => papers.sort_by(|a, b| cmp_text(text_of(a, "id"), text_of(b, "id"), desc)),
        }
        let (page, size) = paging(params);
        let total = papers.len() as i64;
        let start = ((page - 1).saturating_mul(size)).min(total) as usize;
        let end = (start as i64 + size).min(total) as usize;
        let rows = self.enrich_papers(papers[start..end].to_vec()).await?;
        // ---- 补全展示字段并返回 ----
        Ok(json!({
            "rows": rows,
            "total": total,
            "page": page,
            "size": size,
            "pages": if total == 0 { 0 } else { (total + size - 1) / size }
        }))
    }

    /// 管理端院系字典，按管理员数据范围强制收敛。
    pub async fn admin_departments(
        &self,
        user: &LoginUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Value, ApiError> {
        let mut q = Query::of(self.meta("disDepartment")?);
        if let Some(dept) = admin_scope(user) {
            if dept.is_empty() {
                return Ok(page_empty(params));
            }
            q.where_eq("id", SqlValue::Str(dept));
        }
        if let Some(keyword) = param_text(params, "keyword") {
            q.where_value("name", OperatorType::Like, SqlValue::Str(keyword));
        }
        q.order_by("name", false);
        let (page, size) = paging(params);
        Ok(page_json(self.db.select_page(&q, page, size).await?))
    }

    /// 管理端班级字典，按管理员所属院系收敛。
    pub async fn admin_classes(
        &self,
        user: &LoginUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Value, ApiError> {
        let mut q = Query::of(self.meta("disClass")?);
        if let Some(dept) = admin_scope(user) {
            let profession_ids = self.profession_ids_of(&dept).await?;
            if profession_ids.is_empty() {
                return Ok(page_empty(params));
            }
            q.in_values(
                "professionId",
                profession_ids.into_iter().map(SqlValue::Str).collect(),
            );
        }
        if let Some(keyword) = param_text(params, "keyword") {
            q.where_value("name", OperatorType::Like, SqlValue::Str(keyword));
        }
        if let Some(grade) = param_i32(params, "grade") {
            q.where_eq("grade", SqlValue::Int(grade));
        }
        if let Some(cohort) = param_i32(params, "cohort") {
            q.where_eq("cohort", SqlValue::Int(cohort));
        }
        if let Some(duration) = param_i32(params, "durationYears") {
            q.where_eq("durationYears", SqlValue::Int(duration));
        }
        if let Some(dept) = param_text(params, "departmentId") {
            q.where_eq("departmentId", SqlValue::Str(dept));
        }
        q.order_by("name", false);
        let (page, size) = paging(params);
        Ok(page_json(self.db.select_page(&q, page, size).await?))
    }

    /// 管理端研究方向字典，全院共用的公开字典。
    pub async fn admin_directions(
        &self,
        user: &LoginUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Value, ApiError> {
        let _ = user;
        let mut q = Query::of(self.meta("disDirection")?);
        if let Some(keyword) = param_text(params, "keyword") {
            q.where_value("name", OperatorType::Like, SqlValue::Str(keyword));
        }
        q.order_by("name", false);
        let (page, size) = paging(params);
        Ok(page_json(self.db.select_page(&q, page, size).await?))
    }

    /// 管理端指导教师档案，按本院系关联的师生关系收敛。
    pub async fn admin_teachers(
        &self,
        user: &LoginUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Value, ApiError> {
        let mut q = Query::of(self.meta("disTeacher")?);
        if let Some(dept) = admin_scope(user) {
            let ids = self.visible_teacher_ids(&dept).await?;
            if ids.is_empty() {
                return Ok(page_empty(params));
            }
            q.in_values("id", ids.into_iter().map(SqlValue::Str).collect());
        }
        if let Some(keyword) = param_text(params, "keyword") {
            q.where_value("name", OperatorType::Like, SqlValue::Str(keyword));
        }
        if let Some(status) = param_text(params, "status") {
            q.where_eq("status", SqlValue::Str(status));
        }
        q.order_by("teacherNo", false);
        let (page, size) = paging(params);
        Ok(page_json(self.db.select_page(&q, page, size).await?))
    }

    /// 管理端毕业学生档案，按本院系班级收敛并可按届别、学籍状态筛选。
    pub async fn admin_students(
        &self,
        user: &LoginUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Value, ApiError> {
        let mut q = Query::of(self.meta("disStudent")?);
        if let Some(dept) = admin_scope(user) {
            let class_ids = self.class_ids_of(&dept).await?;
            if class_ids.is_empty() {
                return Ok(page_empty(params));
            }
            q.in_values(
                "classId",
                class_ids.into_iter().map(SqlValue::Str).collect(),
            );
        }
        if let Some(cohort) = param_i32(params, "cohort") {
            q.where_eq("cohort", SqlValue::Int(cohort));
        }
        if let Some(status) = param_text(params, "status") {
            q.where_eq("status", SqlValue::Str(status));
        }
        if let Some(keyword) = param_text(params, "keyword") {
            q.where_value("studentNo", OperatorType::Like, SqlValue::Str(keyword));
        }
        q.order_by("studentNo", false);
        let (page, size) = paging(params);
        Ok(page_json(self.db.select_page(&q, page, size).await?))
    }

    /// 管理员批量设置学生学籍状态；休学、退学等特殊状态受保护，不会被批量覆盖。
    ///
    /// 必须指定届别、院系或班级中的至少一项，避免误操作影响全部学生；
    /// 同一短事务内同步 `sys_portal_user` 的登录状态并写审计。
    pub async fn admin_batch_student_status(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 目标状态与批量范围校验 ----
        if !user.is_admin_level() {
            return Err(ApiError::forbidden("需要管理员权限"));
        }
        const ALLOWED: &[&str] = &["STUDYING", "GRADUATED", "SUSPENDED", "WITHDRAWN"];
        const PROTECTED: &[&str] = &["SUSPENDED", "WITHDRAWN"];
        let target = body.get("status").and_then(Value::as_str).unwrap_or("").trim();
        if !ALLOWED.contains(&target) {
            return Err(ApiError::bad_request("学籍状态不受支持"));
        }
        let cohort = body.get("cohort").and_then(Value::as_i64);
        let department_id = body
            .get("departmentId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        let class_id = body
            .get("classId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        if cohort.is_none() && department_id.is_none() && class_id.is_none() {
            return Err(ApiError::bad_request("请至少指定届别、院系或班级"));
        }
        // ---- 管理员院系范围收敛与候选学生查询 ----
        let student_meta = self.meta("disStudent")?;
        let account_meta = self.meta("sysPortalUser")?;
        let mut q = Query::of(student_meta);
        if let Some(cohort) = cohort {
            q.where_eq("cohort", SqlValue::Int(cohort as i32));
        }
        if let Some(class_id) = &class_id {
            q.where_eq("classId", SqlValue::Str(class_id.clone()));
        }
        let allowed_classes = match admin_scope(user) {
            Some(scope) => Some(self.class_ids_of(&scope).await?),
            None => None,
        };
        let mut scoped_classes = match (&department_id, &allowed_classes) {
            (Some(dept), Some(allowed)) => {
                let dept_ids = self.class_ids_of(dept).await?;
                dept_ids.into_iter().filter(|id| allowed.contains(id)).collect()
            }
            (Some(dept), None) => self.class_ids_of(dept).await?,
            (None, Some(allowed)) => allowed.clone(),
            (None, None) => Vec::new(),
        };
        if let Some(class_id) = &class_id {
            if !scoped_classes.is_empty() && !scoped_classes.contains(class_id) {
                return Ok(json!({"updated": 0, "skipped": 0, "status": target, "cohort": cohort}));
            }
            scoped_classes = vec![class_id.clone()];
        }
        if !scoped_classes.is_empty() {
            q.in_values("classId", scoped_classes.into_iter().map(SqlValue::Str).collect());
        }
        q.limit = Some(MAX_SCAN);
        let rows = self.db.select_all(&q).await?;
        // ---- 事务内同步学生档案与登录账号状态 ----
        let mut tx = self.db.begin().await?;
        let mut updated: i64 = 0;
        let mut skipped: i64 = 0;
        for row in rows {
            let current = text_of(&row, "status");
            if PROTECTED.contains(&current) || current == target {
                skipped += 1;
                continue;
            }
            let id = text_of(&row, "id").to_string();
            let mut changes = Map::new();
            changes.insert("status".into(), Value::String(target.to_string()));
            self.db.update(&mut tx, student_meta, &id, &changes).await?;
            let mut qa = Query::of(account_meta);
            qa.where_eq("profileId", SqlValue::Str(id.clone()));
            qa.limit = Some(1);
            for account in self.db.select_all_on(&mut tx, &qa).await? {
                let aid = text_of(&account, "id").to_string();
                let mut achanges = Map::new();
                achanges.insert("status".into(), Value::String(target.to_string()));
                self.db.update(&mut tx, account_meta, &aid, &achanges).await?;
            }
            updated += 1;
        }
        // ---- 审计与返回 ----
        let scope_text = cohort
            .map(|c| format!("{}届", c))
            .or_else(|| class_id.clone())
            .or_else(|| department_id.clone())
            .unwrap_or_else(|| "指定范围".to_string());
        self.audit
            .record_tx(
                &mut tx,
                Some(user),
                "批量设置",
                "学生学籍状态",
                None,
                &format!("将{}学生状态批量设为{}，跳过特殊状态 {} 人", scope_text, target, skipped),
                updated,
                updated > 0,
                ip,
            )
            .await;
        tx.commit().await.map_err(internal)?;
        Ok(json!({
            "updated": updated,
            "skipped": skipped,
            "status": target,
            "cohort": cohort
        }))
    }

    // ---- 管理端：师生分配 ----
    /// 管理员读取按届别/院系筛选的师生分配概况、教师名额与意向教师满额提示。
    pub async fn admin_assignment_overview(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        // ---- 加载档案并统计教师指导/答辩名额 ----
        if !user.is_admin_level() {
            return Err(ApiError::forbidden("需要管理员权限"));
        }
        let cohort = body.get("cohort").and_then(Value::as_i64);
        let department_id = body.get("departmentId").and_then(Value::as_str)
            .map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        let only_unassigned = bool_of(body, "onlyUnassigned");
        let config = self.get_config().await?;
        let default_advisor = config.advisor_capacity;
        let default_defense = config.defense_capacity;
        let students = self.all_rows("disStudent", MAX_SCAN).await?;
        let papers = self.all_rows("disPaper", MAX_SCAN).await?;
        let teachers = self.all_rows("disTeacher", MAX_SCAN).await?;
        let classes = self.all_rows("disClass", MAX_SCAN).await?;
        let departments = self.all_rows("disDepartment", MAX_SCAN).await?;
        let teacher_names: BTreeMap<String, String> = teachers.iter()
            .map(|t| (str_of(t, "id"), str_of(t, "name"))).collect();
        let dept_names: BTreeMap<String, String> = departments.iter()
            .map(|d| (str_of(d, "id"), str_of(d, "name"))).collect();
        let class_dept: BTreeMap<String, String> = classes.iter()
            .map(|c| (str_of(c, "id"), str_of(c, "departmentId"))).collect();
        let paper_by_student: BTreeMap<String, &Map<String, Value>> = papers.iter()
            .filter_map(|p| {
                let sid = str_of(p, "studentId");
                if sid.is_empty() { None } else { Some((sid, p)) }
            }).collect();
        let mut advisor_load: BTreeMap<String, (i64, i32)> = BTreeMap::new();
        let mut defense_load: BTreeMap<String, (i64, i32)> = BTreeMap::new();
        for t in &teachers {
            let tid = str_of(t, "id");
            advisor_load.insert(tid.clone(), (0, capacity_of(t, "advisorCapacity", default_advisor)));
            defense_load.insert(tid, (0, capacity_of(t, "defenseCapacity", default_defense)));
        }
        for p in &papers {
            if let Some(entry) = advisor_load.get_mut(&str_of(p, "teacherId")) { entry.0 += 1; }
            if let Some(entry) = defense_load.get_mut(&str_of(p, "defenseTeacherId")) { entry.0 += 1; }
        }
        let teacher_rows = teachers.iter().map(|t| {
            let tid = str_of(t, "id");
            let (a_used, a_cap) = advisor_load.get(&tid).copied().unwrap_or((0, default_advisor));
            let (d_used, d_cap) = defense_load.get(&tid).copied().unwrap_or((0, default_advisor));
            json!({
                "id": tid,
                "name": str_of(t, "name"),
                "teacherNo": str_of(t, "teacherNo"),
                "status": str_of(t, "status"),
                "advisorCapacity": a_cap,
                "advisorUsed": a_used,
                "advisorRemaining": (a_cap - a_used as i32).max(0),
                "advisorFull": a_used >= a_cap as i64,
                "defenseCapacity": d_cap,
                "defenseUsed": d_used,
                "defenseRemaining": (d_cap - d_used as i32).max(0),
                "defenseFull": d_used >= d_cap as i64
            })
        }).collect::<Vec<_>>();
        // ---- 筛选学生并标注分配缺口与意向满额 ----
        let mut rows = Vec::new();
        for s in &students {
            let sc = int_of(s, "cohort");
            if cohort.is_some_and(|c| c != sc) { continue }
            let dept = class_dept.get(&str_of(s, "classId")).cloned().unwrap_or_default();
            if department_id.as_deref().is_some_and(|d| d != dept) { continue }
            let p = paper_by_student.get(&str_of(s, "id")).copied();
            let advisor = p.map(|r| str_of(r, "teacherId")).unwrap_or_default();
            let defense = p.map(|r| str_of(r, "defenseTeacherId")).unwrap_or_default();
            let preferred = str_of(s, "preferredTeacherId");
            let preferred_full = !preferred.is_empty() && advisor_load.get(&preferred)
                .is_some_and(|(used, cap)| *used >= i64::from(*cap));
            let missing = advisor.is_empty() || defense.is_empty();
            if only_unassigned && !missing && !preferred_full { continue }
            rows.push(json!({
                "studentId": str_of(s, "id"),
                "studentNo": str_of(s, "studentNo"),
                "studentName": str_of(s, "name"),
                "status": str_of(s, "status"),
                "cohort": sc,
                "departmentId": dept,
                "departmentName": dept_names.get(&dept).cloned().unwrap_or_default(),
                "paperId": p.map(|r| str_of(r, "id")).unwrap_or_default(),
                "advisorTeacherId": advisor,
                "advisorTeacherName": teacher_names.get(&advisor).cloned().unwrap_or_default(),
                "defenseTeacherId": defense,
                "defenseTeacherName": teacher_names.get(&defense).cloned().unwrap_or_default(),
                "preferredTeacherId": preferred,
                "preferredTeacherName": teacher_names.get(&preferred).cloned().unwrap_or_default(),
                "preferredFull": preferred_full,
                "advisorMissing": advisor.is_empty(),
                "defenseMissing": defense.is_empty(),
                "sameTeacher": !advisor.is_empty() && advisor == defense
            }));
        }
        rows.sort_by(|a, b| {
            a["studentNo"].as_str().unwrap_or("").cmp(b["studentNo"].as_str().unwrap_or(""))
        });
        // ---- 组装分配概况返回 ----
        Ok(json!({
            "teachers": teacher_rows,
            "students": rows,
            "defaultAdvisorCapacity": default_advisor,
            "defaultDefenseCapacity": default_defense,
            "total": rows.len(),
            "unassigned": rows.iter().filter(|r| r["advisorMissing"] == true || r["defenseMissing"] == true).count(),
            "preferredFull": rows.iter().filter(|r| r["preferredFull"] == true).count()
        }))
    }

    /// 管理员手动或自动分配指导老师与答辩老师；两位老师必须不同且受名额限制。
    pub async fn admin_assign_teachers(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 权限校验与自动分配分流 ----
        if !user.is_admin_level() {
            return Err(ApiError::forbidden("需要管理员权限"));
        }
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("MANUAL").to_ascii_uppercase();
        if mode == "AUTO" {
            return self.auto_assign_teachers(user, body, ip).await;
        }
        // ---- 教师在职状态与名额校验 ----
        let student_id = str_of(body, "studentId");
        let paper_id = str_of(body, "paperId");
        let advisor = str_of(body, "advisorTeacherId");
        let defense = str_of(body, "defenseTeacherId");
        if advisor.is_empty() && defense.is_empty() {
            return Err(ApiError::bad_request("请至少指定指导老师或答辩老师"));
        }
        let config = self.get_config().await?;
        let default_advisor = config.advisor_capacity;
        let default_defense = config.defense_capacity;
        let papers = self.all_rows("disPaper", MAX_SCAN).await?;
        let students = self.all_rows("disStudent", MAX_SCAN).await?;
        let teachers = self.all_rows("disTeacher", MAX_SCAN).await?;
        let teacher_map: BTreeMap<String, &Map<String, Value>> = teachers.iter()
            .map(|t| (str_of(t, "id"), t)).collect();
        let Some(paper) = papers.iter().find(|p| {
            (!paper_id.is_empty() && str_of(p, "id") == paper_id)
                || (!student_id.is_empty() && str_of(p, "studentId") == student_id)
        }) else {
            return Err(ApiError::not_found("未找到对应的毕业论文"));
        };
        let pid = str_of(paper, "id");
        let sid = str_of(paper, "studentId");
        let old_advisor = str_of(paper, "teacherId");
        let old_defense = str_of(paper, "defenseTeacherId");
        let final_advisor = if advisor.is_empty() { old_advisor.clone() } else { advisor.clone() };
        let final_defense = if defense.is_empty() { old_defense.clone() } else { defense.clone() };
        if !final_advisor.is_empty() && final_advisor == final_defense {
            return Err(ApiError::bad_request("答辩老师不能与指导老师为同一人"));
        }
        for (tid, kind) in [(&final_advisor, "指导"), (&final_defense, "答辩")] {
            if tid.is_empty() { continue }
            let Some(teacher) = teacher_map.get(tid) else {
                return Err(ApiError::bad_request(format!("{}老师不存在", kind)));
            };
            if str_of(teacher, "status") != "ACTIVE" {
                return Err(ApiError::bad_request(format!("所选{}老师当前不可分配", kind)));
            }
            let cap_key = if kind == "指导" { "advisorCapacity" } else { "defenseCapacity" };
            let fallback = if kind == "指导" { default_advisor } else { default_defense };
            let cap = capacity_of(teacher, cap_key, fallback);
            let used = papers.iter().filter(|p| {
                let col = if kind == "指导" { "teacherId" } else { "defenseTeacherId" };
                str_of(p, col) == *tid && str_of(p, "id") != pid
            }).count() as i32;
            if used >= cap {
                return Err(ApiError::conflict(format!(
                    "{}老师「{}」名额已满（{} / {}），请改选其他老师",
                    kind, str_of(teacher, "name"), used, cap
                )));
            }
        }
        // ---- 事务内写入分配结果并留审计 ----
        let mut tx = self.db.begin().await?;
        let mut paper_changes = Map::new();
        if !final_advisor.is_empty() { paper_changes.insert("teacherId".into(), Value::String(final_advisor.clone())); }
        if !final_defense.is_empty() { paper_changes.insert("defenseTeacherId".into(), Value::String(final_defense.clone())); }
        self.db.update(&mut tx, self.meta("disPaper")?, &pid, &paper_changes).await?;
        if !final_advisor.is_empty() {
            if let Some(student) = students.iter().find(|s| str_of(s, "id") == sid) {
                let mut sc = Map::new();
                sc.insert("teacherId".into(), Value::String(final_advisor.clone()));
                self.db.update(&mut tx, self.meta("disStudent")?, &str_of(student, "id"), &sc).await?;
            }
        }
        self.audit.record_tx(
            &mut tx, Some(user), "分配指导与答辩老师", "毕业论文", Some(&pid),
            &format!("学生：{}，指导老师：{} → {}，答辩老师：{} → {}",
                sid, old_advisor, final_advisor, old_defense, final_defense),
            1, true, ip,
        ).await;
        tx.commit().await.map_err(internal)?;
        Ok(json!({
            "paperId": pid,
            "studentId": sid,
            "advisorTeacherId": final_advisor,
            "defenseTeacherId": final_defense
        }))
    }

    /// 自动分配指定届别（可选院系）的指导老师与答辩老师，尊重学生意向与名额上限。
    async fn auto_assign_teachers(
        &self,
        user: &LoginUser,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 届别范围与教师名额基线加载 ----
        let cohort = body.get("cohort").and_then(Value::as_i64)
            .ok_or_else(|| ApiError::bad_request("自动分配需要指定届别"))?;
        let department_id = body.get("departmentId").and_then(Value::as_str)
            .map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        let overwrite = bool_of(body, "overwrite");
        let config = self.get_config().await?;
        let default_advisor = config.advisor_capacity;
        let default_defense = config.defense_capacity;
        let papers = self.all_rows("disPaper", MAX_SCAN).await?;
        let students = self.all_rows("disStudent", MAX_SCAN).await?;
        let teachers = self.all_rows("disTeacher", MAX_SCAN).await?;
        let classes = self.all_rows("disClass", MAX_SCAN).await?;
        let class_dept: BTreeMap<String, String> = classes.iter()
            .map(|c| (str_of(c, "id"), str_of(c, "departmentId"))).collect();
        let student_map: BTreeMap<String, &Map<String, Value>> = students.iter()
            .map(|s| (str_of(s, "id"), s)).collect();
        let mut active: Vec<&Map<String, Value>> = teachers.iter()
            .filter(|t| str_of(t, "status") == "ACTIVE").collect();
        active.sort_by_key(|t| str_of(t, "id"));
        let mut advisor_load: BTreeMap<String, (i64, i32)> = BTreeMap::new();
        let mut defense_load: BTreeMap<String, (i64, i32)> = BTreeMap::new();
        for t in &active {
            let tid = str_of(t, "id");
            advisor_load.insert(tid.clone(), (0, capacity_of(t, "advisorCapacity", default_advisor)));
            defense_load.insert(tid, (0, capacity_of(t, "defenseCapacity", default_defense)));
        }
        for p in &papers {
            if let Some(e) = advisor_load.get_mut(&str_of(p, "teacherId")) { e.0 += 1; }
            if let Some(e) = defense_load.get_mut(&str_of(p, "defenseTeacherId")) { e.0 += 1; }
        }
        // ---- 按学生意向与剩余名额选师并收集告警 ----
        let mut changes: Vec<(String, String, String, String, String)> = Vec::new();
        let mut assigned_advisor = 0i64;
        let mut assigned_defense = 0i64;
        let mut warnings = Vec::new();
        for paper in &papers {
            if int_of(paper, "cohort") != cohort { continue }
            if let Some(dept) = &department_id {
                let sid = str_of(paper, "studentId");
                let sdept = student_map.get(&sid)
                    .and_then(|s| class_dept.get(&str_of(s, "classId")))
                    .cloned().unwrap_or_default();
                if &sdept != dept { continue }
            }
            let pid = str_of(paper, "id");
            let sid = str_of(paper, "studentId");
            let old_advisor = str_of(paper, "teacherId");
            let old_defense = str_of(paper, "defenseTeacherId");
            let mut advisor = if overwrite { String::new() } else { old_advisor.clone() };
            let mut defense = if overwrite { String::new() } else { old_defense.clone() };
            let preferred = student_map.get(&sid).map(|s| str_of(s, "preferredTeacherId")).unwrap_or_default();
            if advisor.is_empty() {
                if !preferred.is_empty() && preferred != defense
                    && advisor_load.get(&preferred).is_some_and(|(u, c)| *u < *c as i64)
                {
                    advisor = preferred.clone();
                } else {
                    advisor = pick_teacher(&advisor_load, &defense);
                }
                if let Some(e) = advisor_load.get_mut(&advisor) { e.0 += 1; }
                assigned_advisor += 1;
            }
            if defense.is_empty() {
                defense = pick_teacher(&defense_load, &advisor);
                if let Some(e) = defense_load.get_mut(&defense) { e.0 += 1; }
                assigned_defense += 1;
            }
            if advisor.is_empty() || defense.is_empty() || advisor == defense {
                warnings.push(format!("学生 {}：可用指导或答辩老师名额不足，请调整名额后重试", sid));
                continue;
            }
            if advisor != old_advisor || defense != old_defense {
                changes.push((pid, sid, advisor.clone(), defense.clone(), preferred.clone()));
            }
        }
        // ---- 事务内批量写入并留审计 ----
        if !changes.is_empty() {
            let paper_meta = self.meta("disPaper")?;
            let student_meta = self.meta("disStudent")?;
            let mut tx = self.db.begin().await?;
            for (pid, sid, advisor, defense, _preferred) in &changes {
                let mut row = Map::new();
                row.insert("teacherId".into(), Value::String(advisor.clone()));
                row.insert("defenseTeacherId".into(), Value::String(defense.clone()));
                self.db.update(&mut tx, paper_meta, pid, &row).await?;
                let mut srow = Map::new();
                srow.insert("teacherId".into(), Value::String(advisor.clone()));
                self.db.update(&mut tx, student_meta, sid, &srow).await?;
            }
            self.audit.record_tx(
                &mut tx, Some(user), "自动分配老师", "毕业论文", None,
                &format!("{}届自动分配指导老师 {} 人、答辩老师 {} 人", cohort, assigned_advisor, assigned_defense),
                changes.len() as i64, true, ip,
            ).await;
            tx.commit().await.map_err(internal)?;
        }
        // ---- 返回分配统计与告警 ----
        Ok(json!({
            "cohort": cohort,
            "covered": changes.len(),
            "assignedAdvisor": assigned_advisor,
            "assignedDefense": assigned_defense,
            "warnings": warnings
        }))
    }

    // ---- 内部查询与校验 ----

    /// 从注册表取模型元数据，未注册时返回功能未开放提示。
    fn meta(&self, key: &str) -> Result<&'static ims_common::meta::ModelMeta, ApiError> {
        self.registry
            .get(key)
            .ok_or_else(|| ApiError::not_found("毕业论文功能暂未开放"))
    }

    /// 校验用户侧入口与接口匹配，且账号已关联业务档案。
    pub(crate) fn require_portal(&self, user: &PortalUser, portal: &str) -> Result<(), ApiError> {
        if user.portal != portal {
            return Err(ApiError::unauthorized(
                "登录状态与当前入口不匹配，请重新登录",
            ));
        }
        if user.profile_id.trim().is_empty() {
            return Err(ApiError::forbidden("当前账号尚未关联业务档案"));
        }
        Ok(())
    }

    /// 校验当前账号状态是否可办理业务：学生须在读，教师按 creating 区分仅在职或含休假。
    pub(crate) async fn check_portal_status(
        &self,
        user: &PortalUser,
        portal: &str,
        creating: bool,
    ) -> Result<(), ApiError> {
        if portal == "student" {
            let student = self.student_profile(&user.profile_id).await?;
            if text_of(&student, "status") != "STUDYING" {
                return Err(ApiError::forbidden("当前学籍状态不允许提交过程材料"));
            }
        } else {
            let teacher = self.teacher_profile(&user.profile_id).await?;
            let status = text_of(&teacher, "status");
            if creating && status != "ACTIVE" {
                return Err(ApiError::forbidden("当前教师状态不允许新分配指导任务"));
            }
            if !creating && status != "ACTIVE" && status != "ON_LEAVE" {
                return Err(ApiError::forbidden("当前教师状态不允许办理该业务"));
            }
        }
        Ok(())
    }

    /// 校验指定阶段是否已过配置截止时间；未配置或格式非法时不拦截。
    async fn check_deadline(&self, stage_code: &str) -> Result<(), ApiError> {
        let config = self.get_config().await?;
        if let Some(raw) = config.deadlines.get(stage_code) {
            if let Some(deadline) = parse_deadline(raw) {
                if now() > deadline {
                    return Err(ApiError::bad_request(format!(
                        "「{}」已超过提交截止时间，无法提交",
                        Self::stage_name(stage_code)
                    )));
                }
            }
        }
        Ok(())
    }

    /// 按主键读取业务档案，空编号或不存在时返回档案不存在。
    async fn profile_by_id(&self, key: &str, id: &str) -> Result<Map<String, Value>, ApiError> {
        if id.is_empty() {
            return Err(ApiError::not_found("业务档案不存在"));
        }
        let meta = self.meta(key)?;
        let mut q = Query::of(meta);
        q.where_eq("id", SqlValue::Str(id.to_string()));
        q.limit = Some(1);
        self.db
            .select_all(&q)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::not_found("业务档案不存在"))
    }

    /// 读取学生档案，供学生端接口注入本人身份。
    async fn student_profile(&self, id: &str) -> Result<Map<String, Value>, ApiError> {
        self.profile_by_id("disStudent", id).await
    }

    /// 读取教师档案，供教师端状态与统计使用。
    pub(crate) async fn teacher_profile(&self, id: &str) -> Result<Map<String, Value>, ApiError> {
        self.profile_by_id("disTeacher", id).await
    }

    /// 按主键读取毕业论文，不存在时返回论文不存在。
    pub(crate) async fn paper_by_id(&self, id: &str) -> Result<Map<String, Value>, ApiError> {
        let meta = self.meta("disPaper")?;
        let mut q = Query::of(meta);
        q.where_eq("id", SqlValue::Str(id.to_string()));
        q.limit = Some(1);
        self.db
            .select_all(&q)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::not_found("论文不存在"))
    }

    /// 按档案编号读取学生本人论文，供学生端强制归属。
    async fn own_student_paper(&self, profile_id: &str) -> Result<Map<String, Value>, ApiError> {
        let meta = self.meta("disPaper")?;
        let mut q = Query::of(meta);
        q.where_eq("studentId", SqlValue::Str(profile_id.to_string()));
        q.limit = Some(1);
        self.db
            .select_all(&q)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::not_found("尚未找到本人论文"))
    }

    /// 校验用户是否有权访问该论文：学生仅本人，教师为论文指导老师或学生档案中的指导老师。
    pub(crate) async fn can_access_paper(
        &self,
        user: &PortalUser,
        portal: &str,
        paper: &Map<String, Value>,
    ) -> Result<bool, ApiError> {
        if portal == "student" {
            return Ok(text_of(paper, "studentId") == user.profile_id);
        }
        if text_of(paper, "teacherId") == user.profile_id {
            return Ok(true);
        }
        if let Ok(student) = self
            .profile_by_id("disStudent", text_of(paper, "studentId"))
            .await
        {
            return Ok(text_of(&student, "teacherId") == user.profile_id);
        }
        Ok(false)
    }

    /// 按入口读取用户拥有的论文编号列表，归属条件来自登录态。
    pub(crate) async fn owned_paper_ids(
        &self,
        user: &PortalUser,
        portal: &str,
    ) -> Result<Vec<String>, ApiError> {
        let meta = self.meta("disPaper")?;
        let mut q = Query::of(meta);
        if portal == "student" {
            q.where_eq("studentId", SqlValue::Str(user.profile_id.clone()));
        } else {
            q.where_eq("teacherId", SqlValue::Str(user.profile_id.clone()));
        }
        Ok(self
            .db
            .select_all(&q)
            .await?
            .into_iter()
            .map(|r| text_of(&r, "id").to_string())
            .collect())
    }

    /// 按节点序号与版本号升序读取论文过程记录，最多取 MAX_SCAN 条。
    async fn progress_rows(&self, paper_id: &str) -> Result<Vec<Map<String, Value>>, ApiError> {
        let meta = self.meta("disProgress")?;
        let mut q = Query::of(meta);
        q.where_eq("paperId", SqlValue::Str(paper_id.to_string()));
        q.order_by("stepNo", false);
        q.order_by("version", false);
        q.limit = Some(MAX_SCAN);
        self.db.select_all(&q).await
    }

    /// 读取论文成绩记录，不存在时返回 None。
    async fn score_by_paper(&self, paper_id: &str) -> Result<Option<Map<String, Value>>, ApiError> {
        let meta = self.meta("disScore")?;
        let mut q = Query::of(meta);
        q.where_eq("paperId", SqlValue::Str(paper_id.to_string()));
        q.limit = Some(1);
        Ok(self.db.select_all(&q).await?.into_iter().next())
    }

    /// 按模型读取至多 limit 条记录，用于统计与字典聚合。
    pub(crate) async fn all_rows(&self, key: &str, limit: i64) -> Result<Vec<Map<String, Value>>, ApiError> {
        let meta = self.meta(key)?;
        let mut q = Query::of(meta);
        q.limit = Some(limit);
        self.db.select_all(&q).await
    }

    /// 按管理员院系范围、届别、阶段与题名关键字筛选论文，使用元数据查询与参数绑定。
    async fn papers_in_scope(
        &self,
        dept_scope: Option<&str>,
        cohort: Option<i32>,
        stage: Option<&str>,
        keyword: Option<&str>,
    ) -> Result<Vec<Map<String, Value>>, ApiError> {
        let meta = self.meta("disPaper")?;
        let mut q = Query::of(meta);
        match dept_scope {
            Some("") => {
                q.where_eq("id", SqlValue::Str(NO_MATCH.to_string()));
            }
            Some(dept) => {
                q.where_eq("departmentId", SqlValue::Str(dept.to_string()));
            }
            None => {}
        }
        if let Some(cohort) = cohort {
            q.where_eq("cohort", SqlValue::Int(cohort));
        }
        if let Some(stage) = stage {
            q.where_eq("currentStage", SqlValue::Str(stage.to_string()));
        }
        if let Some(keyword) = keyword {
            q.where_value(
                "title",
                OperatorType::Like,
                SqlValue::Str(keyword.to_string()),
            );
        }
        q.limit = Some(MAX_SCAN);
        self.db.select_all(&q).await
    }

    /// 为论文列表补全学生姓名/学号/学籍状态、教师姓名、总评等级与阶段中文名。
    async fn enrich_papers(
        &self,
        mut rows: Vec<Map<String, Value>>,
    ) -> Result<Vec<Value>, ApiError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        // ---- 批量加载学生、教师与成绩字典 ----
        let students = self.all_rows("disStudent", MAX_SCAN).await?;
        let teachers = self.all_rows("disTeacher", MAX_SCAN).await?;
        let scores = self.all_rows("disScore", MAX_SCAN).await?;
        let student_map: BTreeMap<String, Map<String, Value>> = students
            .into_iter()
            .map(|r| (text_of(&r, "id").to_string(), r))
            .collect();
        let teacher_map: BTreeMap<String, Map<String, Value>> = teachers
            .into_iter()
            .map(|r| (text_of(&r, "id").to_string(), r))
            .collect();
        let score_map: BTreeMap<String, Map<String, Value>> = scores
            .into_iter()
            .map(|r| (text_of(&r, "paperId").to_string(), r))
            .collect();
        let student_rows: Vec<Map<String, Value>> = student_map.values().cloned().collect();
        let mut cohort_closed: BTreeMap<i32, (bool, String)> = BTreeMap::new();
        // ---- 逐篇补全姓名、学籍、成绩与阶段名 ----
        let mut out = Vec::with_capacity(rows.len());
        for paper in rows.drain(..) {
            let student_id = text_of(&paper, "studentId");
            let teacher_id = text_of(&paper, "teacherId");
            let student = student_map.get(student_id);
            let teacher = teacher_map.get(teacher_id);
            let score = score_map.get(text_of(&paper, "id"));
            let mut item = paper;
            item.insert(
                "studentName".into(),
                Value::String(
                    student
                        .map(|r| text_of(r, "name"))
                        .unwrap_or("")
                        .to_string(),
                ),
            );
            item.insert(
                "studentNo".into(),
                Value::String(
                    student
                        .map(|r| text_of(r, "studentNo"))
                        .unwrap_or("")
                        .to_string(),
                ),
            );
            item.insert(
                "studentStatus".into(),
                Value::String(
                    student
                        .map(|r| text_of(r, "status"))
                        .unwrap_or("")
                        .to_string(),
                ),
            );
            item.insert(
                "teacherName".into(),
                Value::String(
                    teacher
                        .map(|r| text_of(r, "name"))
                        .unwrap_or("")
                        .to_string(),
                ),
            );
            item.insert(
                "comprehensiveScore".into(),
                score
                    .and_then(|r| r.get("comprehensiveScore"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            item.insert(
                "grade".into(),
                score
                    .and_then(|r| r.get("grade"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            let stage_name = Self::stage_name(text_of(&item, "currentStage")).to_string();
            item.insert("currentStageName".into(), Value::String(stage_name));
            let cohort = int_of(&item, "cohort") as i32;
            let (closed, reason) = cohort_closed
                .entry(cohort)
                .or_insert_with(|| DissertationConfig::cohort_closed(cohort, &student_rows))
                .clone();
            item.insert("reviewLocked".into(), Value::Bool(closed));
            item.insert("reviewLockReason".into(), Value::String(reason));
            out.push(Value::Object(item));
        }
        Ok(out)
    }

    /// 查询院系下全部专业编号，最多取 MAX_SCAN 条。
    async fn profession_ids_of(&self, dept_id: &str) -> Result<Vec<String>, ApiError> {
        let meta = self.meta("disProfession")?;
        let mut q = Query::of(meta);
        q.where_eq("departmentId", SqlValue::Str(dept_id.to_string()));
        q.limit = Some(MAX_SCAN);
        Ok(self
            .db
            .select_all(&q)
            .await?
            .into_iter()
            .map(|r| text_of(&r, "id").to_string())
            .collect())
    }

    /// 由院系下专业反查班级编号，无专业时返回空列表。
    async fn class_ids_of(&self, dept_id: &str) -> Result<Vec<String>, ApiError> {
        let profession_ids = self.profession_ids_of(dept_id).await?;
        if profession_ids.is_empty() {
            return Ok(Vec::new());
        }
        let meta = self.meta("disClass")?;
        let mut q = Query::of(meta);
        q.in_values(
            "professionId",
            profession_ids.into_iter().map(SqlValue::Str).collect(),
        );
        q.limit = Some(MAX_SCAN);
        Ok(self
            .db
            .select_all(&q)
            .await?
            .into_iter()
            .map(|r| text_of(&r, "id").to_string())
            .collect())
    }

    /// 汇总与院系有关联的指导教师编号：论文所属院系与学生所属班级两条路径。
    async fn visible_teacher_ids(&self, dept_id: &str) -> Result<Vec<String>, ApiError> {
        let paper_meta = self.meta("disPaper")?;
        let mut q = Query::of(paper_meta);
        q.where_eq("departmentId", SqlValue::Str(dept_id.to_string()));
        q.limit = Some(MAX_SCAN);
        let mut ids: BTreeSet<String> = self
            .db
            .select_all(&q)
            .await?
            .into_iter()
            .map(|r| text_of(&r, "teacherId").to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let class_ids = self.class_ids_of(dept_id).await?;
        if !class_ids.is_empty() {
            let student_meta = self.meta("disStudent")?;
            let mut sq = Query::of(student_meta);
            sq.in_values(
                "classId",
                class_ids.into_iter().map(SqlValue::Str).collect(),
            );
            sq.limit = Some(MAX_SCAN);
            for row in self.db.select_all(&sq).await? {
                let teacher_id = text_of(&row, "teacherId");
                if !teacher_id.is_empty() {
                    ids.insert(teacher_id.to_string());
                }
            }
        }
        Ok(ids.into_iter().collect())
    }

    /// 统计当前可见论文中已提交但超过节点截止日期的在读学生材料数量。
    async fn overdue_papers(
        &self,
        papers: &[Map<String, Value>],
        students: &BTreeMap<String, Map<String, Value>>,
    ) -> Result<i64, ApiError> {
        let config = self.get_config().await?;
        if config.deadlines.is_empty() || papers.is_empty() {
            return Ok(0);
        }
        let paper_ids: BTreeSet<String> = papers
            .iter()
            .map(|p| text_of(p, "id").to_string())
            .collect();
        // ---- 查询可见论文的过程记录 ----
        let meta = self.meta("disProgress")?;
        let mut q = Query::of(meta);
        q.in_values(
            "paperId",
            paper_ids.iter().cloned().map(SqlValue::Str).collect(),
        );
        q.limit = Some(MAX_SCAN);
        let rows = self.db.select_all(&q).await?;
        // ---- 按提交状态、节点截止与在读学籍统计逾期数量 ----
        let mut count = 0i64;
        for row in rows {
            if !matches!(text_of(&row, "status"), STATUS_SUBMITTED | STATUS_PENDING) {
                continue;
            }
            let stage_code = text_of(&row, "stageCode");
            let Some(deadline) = config
                .deadlines
                .get(stage_code)
                .and_then(|s| parse_deadline(s))
            else {
                continue;
            };
            let Some(submitted) = parse_deadline(text_of(&row, "submittedAt")) else {
                continue;
            };
            if submitted > deadline {
                continue;
            }
            let paper_id = text_of(&row, "paperId");
            let active = papers
                .iter()
                .find(|p| text_of(p, "id") == paper_id)
                .and_then(|p| students.get(text_of(p, "studentId")))
                .map(|s| text_of(s, "status") == "STUDYING")
                .unwrap_or(false);
            if active {
                count += 1;
            }
        }
        Ok(count)
    }

    /// 生成 14 个过程节点的步骤条目录，标注学生与教师各自可提交的节点。
    fn stage_catalog() -> Vec<Value> {
        STAGES
            .iter()
            .enumerate()
            .map(|(idx, (code, name))| {
                json!({
                    "stepNo": idx + 1,
                    "stageCode": code,
                    "stageName": name,
                    "studentSubmit": STUDENT_STAGES.contains(code),
                    "teacherSubmit": TEACHER_STAGES.contains(code)
                })
            })
            .collect()
    }
}

// ---- 辅助函数 ----

/// 将用户侧身份映射为审计快照，使业务档案姓名与编号进入操作审计。
fn audit_user(user: &PortalUser) -> LoginUser {
    LoginUser {
        id: user.id.clone(),
        username: user.account.clone(),
        name: user.name.clone(),
        avatar: None,
        level: 0,
        permissions: BTreeSet::new(),
        data_scope: DataScope::SELF,
        dept_id: None,
        is_admin: false,
        token_version: user.token_version,
    }
}

/// 非管理员一律只看到本院系数据；无归属院系时按无数据处理。
fn admin_scope(user: &LoginUser) -> Option<String> {
    if user.data_scope == DataScope::ALL {
        None
    } else {
        Some(user.dept_id.clone().unwrap_or_default())
    }
}

/// 把分页结构转成对外一致的 JSON 响应体。
fn page_json(result: PageResult) -> Value {
    json!({
        "rows": result.rows,
        "total": result.total,
        "page": result.page,
        "size": result.size,
        "pages": result.pages
    })
}

/// 生成空页响应，用于数据范围无可见记录时快速返回。
fn page_empty(params: &BTreeMap<String, String>) -> Value {
    let (page, size) = paging(params);
    json!({"rows": [], "total": 0, "page": page, "size": size, "pages": 0})
}

/// 解析分页参数并限制单页上限。
fn paging(params: &BTreeMap<String, String>) -> (i64, i64) {
    let page = params
        .get("page")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(1)
        .clamp(1, 100_000);
    let size = params
        .get("size")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(20)
        .clamp(1, MAX_PAGE_SIZE);
    (page, size)
}

/// 读取并截断查询文本参数（最多 64 字符），空白按未传处理。
fn param_text(params: &BTreeMap<String, String>, key: &str) -> Option<String> {
    let raw = params.get(key)?.trim();
    if raw.is_empty() {
        None
    } else {
        Some(truncate(raw, 64).trim_end_matches('…').to_string())
    }
}

/// 解析整数查询参数，非法或缺失时返回 None。
fn param_i32(params: &BTreeMap<String, String>, key: &str) -> Option<i32> {
    params.get(key).and_then(|s| s.trim().parse::<i32>().ok())
}

/// 排序字段白名单校验，不在允许列表时回退默认值。
fn whitelist<'a>(value: Option<&'a str>, allowed: &'a [&'a str], default: &'a str) -> &'a str {
    value
        .and_then(|v| allowed.iter().copied().find(|a| *a == v))
        .unwrap_or(default)
}

/// 读取行中的字符串字段，非字符串或缺字段返回空串。
fn text_of<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

/// 读取整数或数字字符串行字段，无法解析时返回 0。
fn int_of(row: &Map<String, Value>, key: &str) -> i64 {
    row.get(key)
        .and_then(|v| v.as_i64())
        .or_else(|| {
            row.get(key)
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<i64>().ok())
        })
        .unwrap_or(0)
}

/// 将字符串或数字列解析为 Decimal，用于成绩与权重计算。
fn decimal_of(row: &Map<String, Value>, key: &str) -> Option<Decimal> {
    row.get(key).and_then(|v| match v {
        Value::String(s) => Decimal::from_str(s.trim()).ok(),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    })
}

/// 强制把成绩或权重解析为 Decimal，缺失或格式错误时返回带字段名的参数错误。
fn parse_decimal(value: &Value, label: &str) -> Result<Decimal, ApiError> {
    let text = match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return Err(ApiError::bad_request(format!("{}必须是数字", label))),
    };
    Decimal::from_str(&text).map_err(|_| ApiError::bad_request(format!("{}格式不正确", label)))
}

/// 解析可选评分项：空值或 JSON null 视为未填，否则校验 0~100 范围。
fn optional_score(value: &Option<Value>, label: &str) -> Result<Option<Decimal>, ApiError> {
    match value {
        Some(v) if !v.is_null() => {
            let d = parse_decimal(v, label)?;
            check_score_range(d, label)?;
            Ok(Some(d))
        }
        _ => Ok(None),
    }
}

/// 校验成绩必须在 0 到 100 之间。
fn check_score_range(score: Decimal, label: &str) -> Result<(), ApiError> {
    if score.is_sign_negative() || score > Decimal::from(100) {
        return Err(ApiError::bad_request(format!(
            "{}必须在 0 到 100 之间",
            label
        )));
    }
    Ok(())
}

/// 解析常见的日期时间格式；仅给日期时按当天 23:59:59 处理，无法解析返回 None。
fn parse_deadline(text: &str) -> Option<chrono::NaiveDateTime> {
    use chrono::NaiveDateTime;
    for format in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M:%S",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(text.trim(), format) {
            return Some(dt);
        }
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d") {
        return date.and_hms_opt(23, 59, 59);
    }
    None
}

/// 去除首尾空白并按字符数截断文本，用于说明、评语与附件名。
fn clean_text(raw: Option<&str>, max_chars: usize) -> String {
    raw.unwrap_or("").trim().chars().take(max_chars).collect()
}

/// 为同一过程节点生成递增版本号，格式为「主版本号.0」。
fn next_version(rows: &[Map<String, Value>], step_no: i64) -> String {
    let max = rows
        .iter()
        .filter(|r| int_of(r, "stepNo") == step_no)
        .filter_map(|r| {
            text_of(r, "version")
                .split('.')
                .next()
                .and_then(|s| s.parse::<i64>().ok())
        })
        .max()
        .unwrap_or(0);
    format!("{}.0", max + 1)
}

/// 按升降序比较两个整数。
fn cmp_i64(a: i64, b: i64, desc: bool) -> std::cmp::Ordering {
    if desc {
        b.cmp(&a)
    } else {
        a.cmp(&b)
    }
}

/// 按升降序比较两个字符串。
fn cmp_text(a: &str, b: &str, desc: bool) -> std::cmp::Ordering {
    if desc {
        b.cmp(a)
    } else {
        a.cmp(b)
    }
}

/// 将内部错误脱敏后包装为 500，避免把数据库细节暴露给前端。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        Status::Internal,
        format!("服务暂时不可用：{}", redact(&err.to_string())),
    )
}
