//! 试卷答题模板模型：试卷、试题、选项、作答记录、逐题作答与教师分享。
//!
//! 与调查问卷模板并列，统一使用 `dis_exam_` 前缀，全部关闭通用增删改查入口。
//! 指导老师可独立出题并分享给其他老师；试卷区分交卷后是否向学生展示答案，
//! 并可勾选「用于最终评分标注」，把考试成绩带入毕业论文成绩表的考试标注分。
//! 学生端试卷详情在交卷前绝不下发正确答案与参考答案，交卷后也只在允许展示答案时下发。
//! 表名、列名与校验规则以编译期 `#[model]` 生成的 `ModelMeta` 为唯一真相源，
//! 手写静态元数据与宏生成结果在单元测试中逐字段比对。

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use ims_common::meta::{FieldDef, FieldType, ModelMeta, ModelPermission, RustType, Validator};
use ims_macros::model;

// ---- 试卷与题库 ----

/// 试卷。
#[model(
    name = "考试试卷",
    table = "dis_exam_paper",
    icon = "fa-file-circle-question",
    text = "${title}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisExamPaper {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 试卷名称。
    #[field(
        column = "title",
        kind = STRING,
        text = "试卷名称",
        order = 2,
        look = false,
        not_null,
        not_null_msg = "试卷名称不能为空",
        max = 255
    )]
    pub title: String,
    /// 试卷说明。
    #[field(column = "description", kind = STRING, text = "试卷说明", order = 3, look = false, max = 255)]
    pub description: String,
    /// 试卷总分，由服务端按试题分值汇总。
    #[field(column = "total_score", kind = NUMBER, rust = DECIMAL, text = "总分", order = 4, look = false, not_null)]
    pub totalScore: rust_decimal::Decimal,
    /// 及格线。
    #[field(column = "pass_score", kind = NUMBER, rust = DECIMAL, text = "及格线", order = 5, look = false, not_null)]
    pub passScore: rust_decimal::Decimal,
    /// 是否开放作答。
    #[field(column = "enabled", kind = BOOLEAN, rust = BOOL, text = "是否开放", order = 6, look = false, not_null)]
    pub enabled: bool,
    /// 创建时间。
    #[field(column = "created_at", kind = STRING, text = "创建时间", order = 7, look = false, not_null, max = 32)]
    pub createdAt: String,
    /// 出题教师档案编号；管理端直接创建时为空。
    #[field(column = "owner_teacher_id", kind = STRING, text = "出题教师", order = 8, look = false, max = 255)]
    pub ownerTeacherId: String,
    /// 作答范围：ADVISED 出题或分享教师所带学生，ALL 全部学生。
    #[field(column = "audience", kind = STRING, text = "作答范围", order = 9, look = false, not_null, max = 16)]
    pub audience: String,
    /// 交卷后是否允许学生查看正确答案与参考答案。
    #[field(column = "show_answer_after_submit", kind = BOOLEAN, rust = BOOL, text = "交卷后展示答案", order = 10, look = false, not_null)]
    pub showAnswerAfterSubmit: bool,
    /// 是否可用于最终评分标注。
    #[field(column = "use_for_final_score", kind = BOOLEAN, rust = BOOL, text = "用于最终评分标注", order = 11, look = false, not_null)]
    pub useForFinalScore: bool,
    /// 试卷用途：NORMAL 普通测验、REMOTE_DEFENSE 远程答辩。
    #[field(column = "exam_mode", kind = STRING, text = "试卷用途", order = 12, look = false, not_null, max = 16)]
    pub examMode: String,
    /// 远程答辩指定学生编号，其余模式为空。
    #[field(column = "target_student_id", kind = STRING, text = "指定学生", order = 13, look = false, max = 255)]
    pub targetStudentId: String,
    /// 答题限时分钟数，0 表示不限时。
    #[field(column = "time_limit_minutes", kind = NUMBER, rust = INT, text = "限时分钟", order = 14, look = false, not_null, min = 0, max = 600)]
    pub timeLimitMinutes: i32,
    /// 开放开始时间，留空表示不限制。
    #[field(column = "start_at", kind = STRING, text = "开始时间", order = 15, look = false, max = 32)]
    pub startAt: String,
    /// 开放截止时间，留空表示不限制。
    #[field(column = "end_at", kind = STRING, text = "截止时间", order = 16, look = false, max = 32)]
    pub endAt: String,
    /// 占分数比例（0~100），多卷比例之和可超过 100，不自动归一化。
    #[field(column = "score_ratio", kind = NUMBER, rust = DECIMAL, text = "占分数比例", order = 17, look = false, not_null, min = 0, max = 100)]
    pub scoreRatio: rust_decimal::Decimal,
    /// 补考对应的原试卷编号，非补考卷为空。
    #[field(column = "retake_of_paper_id", kind = STRING, text = "补考原试卷", order = 18, look = false, max = 255)]
    pub retakeOfPaperId: String,
    /// 补考折算比例（0~1），例如 0.8 表示补考得分折算为 80%，非补考卷固定为 1。
    #[field(column = "retake_ratio", kind = NUMBER, rust = DECIMAL, text = "补考折算比例", order = 19, look = false, not_null, min = 0, max = 1)]
    pub retakeRatio: rust_decimal::Decimal,
}

// ---- 试题与选项 ----

/// 试题，支持单选、多选与主观题。
#[model(
    name = "考试试题",
    table = "dis_exam_question",
    icon = "fa-circle-question",
    text = "${title}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisExamQuestion {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 所属试卷编号。
    #[field(column = "paper_id", kind = STRING, text = "所属试卷", order = 2, look = false, not_null, max = 255)]
    pub paperId: String,
    /// 题干。
    #[field(
        column = "title",
        kind = STRING,
        text = "题干",
        order = 3,
        look = false,
        not_null,
        not_null_msg = "题干不能为空",
        max = 255
    )]
    pub title: String,
    /// 题型：SINGLE 单选、MULTI 多选、TEXT 主观。
    #[field(column = "kind", kind = STRING, text = "题型", order = 4, look = false, not_null, max = 16)]
    pub kind: String,
    /// 本题分值。
    #[field(column = "score", kind = NUMBER, rust = DECIMAL, text = "分值", order = 5, look = false, not_null, min = 0, max = 100)]
    pub score: rust_decimal::Decimal,
    /// 排序号。
    #[field(column = "sort_no", kind = NUMBER, rust = INT, text = "排序号", order = 6, look = false, not_null, min = 0, max = 100000)]
    pub sortNo: i32,
    /// 是否启用。
    #[field(column = "enabled", kind = BOOLEAN, rust = BOOL, text = "是否启用", order = 7, look = false, not_null)]
    pub enabled: bool,
    /// 主观题参考答案，仅管理端与教师端可见，交卷后按试卷策略决定是否对学生展示。
    #[field(column = "standard_answer", kind = STRING, text = "参考答案", order = 8, look = false, max = 255)]
    pub standardAnswer: String,
}

/// 试题选项，标记是否为正确答案。
#[model(
    name = "考试选项",
    table = "dis_exam_option",
    icon = "fa-circle-dot",
    text = "${label}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisExamOption {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 所属试题编号。
    #[field(column = "question_id", kind = STRING, text = "所属试题", order = 2, look = false, not_null, max = 255)]
    pub questionId: String,
    /// 选项内容。
    #[field(
        column = "label",
        kind = STRING,
        text = "选项内容",
        order = 3,
        look = false,
        not_null,
        not_null_msg = "选项内容不能为空",
        max = 255
    )]
    pub label: String,
    /// 是否正确答案。
    #[field(column = "is_correct", kind = BOOLEAN, rust = BOOL, text = "正确答案", order = 4, look = false, not_null)]
    pub isCorrect: bool,
    /// 排序号。
    #[field(column = "sort_no", kind = NUMBER, rust = INT, text = "排序号", order = 5, look = false, not_null, min = 0, max = 100000)]
    pub sortNo: i32,
}

// ---- 作答与判分 ----

/// 学生的一次答卷。
#[model(
    name = "考试作答记录",
    table = "dis_exam_attempt",
    icon = "fa-clipboard-list",
    text = "${id}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisExamAttempt {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 试卷编号。
    #[field(column = "paper_id", kind = STRING, text = "试卷编号", order = 2, look = false, not_null, max = 255)]
    pub paperId: String,
    /// 学生编号，服务端从学生档案注入。
    #[field(column = "student_id", kind = STRING, text = "学生编号", order = 3, look = false, not_null, max = 255)]
    pub studentId: String,
    /// 客观题得分。
    #[field(column = "objective_score", kind = NUMBER, rust = DECIMAL, text = "客观题得分", order = 4, look = false, not_null)]
    pub objectiveScore: rust_decimal::Decimal,
    /// 总得分（含主观题人工评分）。
    #[field(column = "total_score", kind = NUMBER, rust = DECIMAL, text = "总得分", order = 5, look = false, not_null)]
    pub totalScore: rust_decimal::Decimal,
    /// 提交时间。
    #[field(column = "submitted_at", kind = STRING, text = "提交时间", order = 6, look = false, not_null, max = 32)]
    pub submittedAt: String,
    /// 答辩判定结果：PENDING 待判定、PASSED 通过、FAILED 未通过。
    #[field(column = "defense_result", kind = STRING, text = "答辩判定", order = 7, look = false, max = 16)]
    pub defenseResult: String,
    /// 答辩判定评语。
    #[field(column = "defense_remark", kind = STRING, text = "答辩评语", order = 8, look = false, max = 255)]
    pub defenseRemark: String,
}

/// 单道题的作答与判分结果。
#[model(
    name = "考试作答明细",
    table = "dis_exam_answer",
    icon = "fa-list-check",
    text = "${id}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisExamAnswer {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 所属作答记录编号。
    #[field(column = "attempt_id", kind = STRING, text = "作答记录", order = 2, look = false, not_null, max = 255)]
    pub attemptId: String,
    /// 试题编号。
    #[field(column = "question_id", kind = STRING, text = "试题编号", order = 3, look = false, not_null, max = 255)]
    pub questionId: String,
    /// 所选选项编号列表（逗号分隔），未作答为空字符串。
    #[field(column = "selected_options", kind = STRING, text = "所选选项", order = 4, look = false, not_null, max = 1000)]
    pub selectedOptions: String,
    /// 主观题答案，最长 255 个字符。
    #[field(column = "text_answer", kind = STRING, text = "主观题答案", order = 5, look = false, not_null, max = 255)]
    pub textAnswer: String,
    /// 本题得分。
    #[field(column = "score", kind = NUMBER, rust = DECIMAL, text = "得分", order = 6, look = false, not_null)]
    pub score: rust_decimal::Decimal,
    /// 客观题是否判为正确。
    #[field(column = "correct", kind = BOOLEAN, rust = BOOL, text = "是否正确", order = 7, look = false, not_null)]
    pub correct: bool,
}

// ---- 分享与会话 ----

/// 教师之间的试卷分享授权。
#[model(
    name = "试卷分享",
    table = "dis_exam_share",
    icon = "fa-share-nodes",
    text = "${paperId}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisExamShare {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 试卷编号。
    #[field(column = "paper_id", kind = STRING, text = "试卷编号", order = 2, look = false, not_null, max = 255)]
    pub paperId: String,
    /// 出题教师档案编号。
    #[field(column = "owner_teacher_id", kind = STRING, text = "出题教师", order = 3, look = false, not_null, max = 255)]
    pub ownerTeacherId: String,
    /// 接收分享的教师档案编号。
    #[field(column = "teacher_id", kind = STRING, text = "接收教师", order = 4, look = false, not_null, max = 255)]
    pub teacherId: String,
    /// 是否允许共同编辑试题与试卷设置。
    #[field(column = "can_edit", kind = BOOLEAN, rust = BOOL, text = "允许编辑", order = 5, look = false, not_null)]
    pub canEdit: bool,
    /// 分享时间。
    #[field(column = "created_at", kind = STRING, text = "分享时间", order = 6, look = false, not_null, max = 32)]
    pub createdAt: String,
}

/// 学生开始答题的会话，用于限时交卷校验。
#[model(
    name = "答题会话",
    table = "dis_exam_session",
    icon = "fa-hourglass-half",
    text = "${paperId}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisExamSession {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 试卷编号。
    #[field(column = "paper_id", kind = STRING, text = "试卷编号", order = 2, look = false, not_null, max = 255)]
    pub paperId: String,
    /// 学生编号。
    #[field(column = "student_id", kind = STRING, text = "学生编号", order = 3, look = false, not_null, max = 255)]
    pub studentId: String,
    /// 开始答题时间。
    #[field(column = "started_at", kind = STRING, text = "开始时间", order = 4, look = false, not_null, max = 32)]
    pub startedAt: String,
}

// ---- 教师直评分 ----

/// 教师不出卷时直接给出的考试评价分（满分或零分）。
#[model(
    name = "考试直评分",
    table = "dis_exam_direct_score",
    icon = "fa-star-half-stroke",
    text = "${paperId}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisExamDirectScore {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 试卷编号。
    #[field(column = "paper_id", kind = STRING, text = "试卷编号", order = 2, look = false, not_null, max = 255)]
    pub paperId: String,
    /// 学生编号。
    #[field(column = "student_id", kind = STRING, text = "学生编号", order = 3, look = false, not_null, max = 255)]
    pub studentId: String,
    /// 评分教师档案编号。
    #[field(column = "teacher_id", kind = STRING, text = "评分教师", order = 4, look = false, not_null, max = 255)]
    pub teacherId: String,
    /// 评价方式：FULL 满分、ZERO 零分。
    #[field(column = "score_mode", kind = STRING, text = "评价方式", order = 5, look = false, not_null, max = 16)]
    pub scoreMode: String,
    /// 折算后的百分制成绩。
    #[field(column = "score", kind = NUMBER, rust = DECIMAL, text = "成绩", order = 6, look = false, not_null)]
    pub score: rust_decimal::Decimal,
    /// 评价说明。
    #[field(column = "remark", kind = STRING, text = "评价说明", order = 7, look = false, max = 255)]
    pub remark: String,
    /// 评价时间。
    #[field(column = "created_at", kind = STRING, text = "评价时间", order = 8, look = false, not_null, max = 32)]
    pub createdAt: String,
}

/// 构造内部表的字段定义，统一隐藏于通用增删改查入口。
#[allow(clippy::too_many_arguments)]
const fn internal_field(
    name: &'static str,
    column: &'static str,
    text: &'static str,
    ty: FieldType,
    rust: RustType,
    order: i32,
    not_null: bool,
    min: i32,
    max: i32,
) -> FieldDef {
    FieldDef {
        name,
        column,
        text,
        ty,
        order,
        fixed: false,
        visible: false,
        look_perm: ModelPermission::FORBIDDEN,
        edit_perm: ModelPermission::FORBIDDEN,
        rust,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: Validator {
            not_null,
            not_null_msg: None,
            min,
            max,
            length_msg: None,
            pattern: None,
            pattern_msg: None,
        },
    }
}

// ---- 手写静态元数据 ----

/// `disExamPaper` 的手写静态元数据，共 19 个字段，限时与补考折算等约束与 `#[model]` 一致。
static DIS_EXAM_PAPER_META: ModelMeta = ModelMeta {
    key: "disExamPaper",
    name: "考试试卷",
    table: "dis_exam_paper",
    icon: "fa-file-circle-question",
    display: "${title}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("title", "title", "试卷名称", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("description", "description", "试卷说明", FieldType::Text, RustType::Str, 3, false, 0, 255),
        internal_field("totalScore", "total_score", "总分", FieldType::Number, RustType::Decimal, 4, true, 0, 0),
        internal_field("passScore", "pass_score", "及格线", FieldType::Number, RustType::Decimal, 5, true, 0, 0),
        internal_field("enabled", "enabled", "是否开放", FieldType::Boolean, RustType::Bool, 6, true, 0, 0),
        internal_field("createdAt", "created_at", "创建时间", FieldType::Text, RustType::Str, 7, true, 0, 32),
        internal_field("ownerTeacherId", "owner_teacher_id", "出题教师", FieldType::Text, RustType::Str, 8, false, 0, 255),
        internal_field("audience", "audience", "作答范围", FieldType::Text, RustType::Str, 9, true, 0, 16),
        internal_field("showAnswerAfterSubmit", "show_answer_after_submit", "交卷后展示答案", FieldType::Boolean, RustType::Bool, 10, true, 0, 0),
        internal_field("useForFinalScore", "use_for_final_score", "用于最终评分标注", FieldType::Boolean, RustType::Bool, 11, true, 0, 0),
        internal_field("examMode", "exam_mode", "试卷用途", FieldType::Text, RustType::Str, 12, true, 0, 16),
        internal_field("targetStudentId", "target_student_id", "指定学生", FieldType::Text, RustType::Str, 13, false, 0, 255),
        internal_field("timeLimitMinutes", "time_limit_minutes", "限时分钟", FieldType::Number, RustType::Int, 14, true, 0, 600),
        internal_field("startAt", "start_at", "开始时间", FieldType::Text, RustType::Str, 15, false, 0, 32),
        internal_field("endAt", "end_at", "截止时间", FieldType::Text, RustType::Str, 16, false, 0, 32),
        internal_field("scoreRatio", "score_ratio", "占分数比例", FieldType::Number, RustType::Decimal, 17, true, 0, 100),
        internal_field("retakeOfPaperId", "retake_of_paper_id", "补考原试卷", FieldType::Text, RustType::Str, 18, false, 0, 255),
        internal_field("retakeRatio", "retake_ratio", "补考折算比例", FieldType::Number, RustType::Decimal, 19, true, 0, 1),
    ],
};

/// `disExamQuestion` 的手写静态元数据，参考答案字段隐藏，按需由服务层控制下发。
static DIS_EXAM_QUESTION_META: ModelMeta = ModelMeta {
    key: "disExamQuestion",
    name: "考试试题",
    table: "dis_exam_question",
    icon: "fa-circle-question",
    display: "${title}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("paperId", "paper_id", "所属试卷", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("title", "title", "题干", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("kind", "kind", "题型", FieldType::Text, RustType::Str, 4, true, 0, 16),
        internal_field("score", "score", "分值", FieldType::Number, RustType::Decimal, 5, true, 0, 100),
        internal_field("sortNo", "sort_no", "排序号", FieldType::Number, RustType::Int, 6, true, 0, 100000),
        internal_field("enabled", "enabled", "是否启用", FieldType::Boolean, RustType::Bool, 7, true, 0, 0),
        internal_field("standardAnswer", "standard_answer", "参考答案", FieldType::Text, RustType::Str, 8, false, 0, 255),
    ],
};

/// `disExamOption` 的手写静态元数据，正确答案标记仅由教师端与判分逻辑使用。
static DIS_EXAM_OPTION_META: ModelMeta = ModelMeta {
    key: "disExamOption",
    name: "考试选项",
    table: "dis_exam_option",
    icon: "fa-circle-dot",
    display: "${label}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("questionId", "question_id", "所属试题", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("label", "label", "选项内容", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("isCorrect", "is_correct", "正确答案", FieldType::Boolean, RustType::Bool, 4, true, 0, 0),
        internal_field("sortNo", "sort_no", "排序号", FieldType::Number, RustType::Int, 5, true, 0, 100000),
    ],
};

/// `disExamAttempt` 的手写静态元数据，答辩判定与评语允许为空，待教师后续填写。
static DIS_EXAM_ATTEMPT_META: ModelMeta = ModelMeta {
    key: "disExamAttempt",
    name: "考试作答记录",
    table: "dis_exam_attempt",
    icon: "fa-clipboard-list",
    display: "${id}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("paperId", "paper_id", "试卷编号", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("studentId", "student_id", "学生编号", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("objectiveScore", "objective_score", "客观题得分", FieldType::Number, RustType::Decimal, 4, true, 0, 0),
        internal_field("totalScore", "total_score", "总得分", FieldType::Number, RustType::Decimal, 5, true, 0, 0),
        internal_field("submittedAt", "submitted_at", "提交时间", FieldType::Text, RustType::Str, 6, true, 0, 32),
        internal_field("defenseResult", "defense_result", "答辩判定", FieldType::Text, RustType::Str, 7, false, 0, 16),
        internal_field("defenseRemark", "defense_remark", "答辩评语", FieldType::Text, RustType::Str, 8, false, 0, 255),
    ],
};

/// `disExamAnswer` 的手写静态元数据，所选选项列表最长 1000 字符以容纳多选题。
static DIS_EXAM_ANSWER_META: ModelMeta = ModelMeta {
    key: "disExamAnswer",
    name: "考试作答明细",
    table: "dis_exam_answer",
    icon: "fa-list-check",
    display: "${id}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("attemptId", "attempt_id", "作答记录", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("questionId", "question_id", "试题编号", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("selectedOptions", "selected_options", "所选选项", FieldType::Text, RustType::Str, 4, true, 0, 1000),
        internal_field("textAnswer", "text_answer", "主观题答案", FieldType::Text, RustType::Str, 5, true, 0, 255),
        internal_field("score", "score", "得分", FieldType::Number, RustType::Decimal, 6, true, 0, 0),
        internal_field("correct", "correct", "是否正确", FieldType::Boolean, RustType::Bool, 7, true, 0, 0),
    ],
};

/// `disExamShare` 的手写静态元数据，以 `canEdit` 区分只读共享与共同编辑。
static DIS_EXAM_SHARE_META: ModelMeta = ModelMeta {
    key: "disExamShare",
    name: "试卷分享",
    table: "dis_exam_share",
    icon: "fa-share-nodes",
    display: "${paperId}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("paperId", "paper_id", "试卷编号", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("ownerTeacherId", "owner_teacher_id", "出题教师", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("teacherId", "teacher_id", "接收教师", FieldType::Text, RustType::Str, 4, true, 0, 255),
        internal_field("canEdit", "can_edit", "允许编辑", FieldType::Boolean, RustType::Bool, 5, true, 0, 0),
        internal_field("createdAt", "created_at", "分享时间", FieldType::Text, RustType::Str, 6, true, 0, 32),
    ],
};

/// `disExamSession` 的手写静态元数据，记录开始时间供限时交卷校验。
static DIS_EXAM_SESSION_META: ModelMeta = ModelMeta {
    key: "disExamSession",
    name: "答题会话",
    table: "dis_exam_session",
    icon: "fa-hourglass-half",
    display: "${paperId}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("paperId", "paper_id", "试卷编号", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("studentId", "student_id", "学生编号", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("startedAt", "started_at", "开始时间", FieldType::Text, RustType::Str, 4, true, 0, 32),
    ],
};

/// `disExamDirectScore` 的手写静态元数据，评分说明可空，成绩由服务层按满分/零分折算。
static DIS_EXAM_DIRECT_SCORE_META: ModelMeta = ModelMeta {
    key: "disExamDirectScore",
    name: "考试直评分",
    table: "dis_exam_direct_score",
    icon: "fa-star-half-stroke",
    display: "${paperId}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("paperId", "paper_id", "试卷编号", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("studentId", "student_id", "学生编号", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("teacherId", "teacher_id", "评分教师", FieldType::Text, RustType::Str, 4, true, 0, 255),
        internal_field("scoreMode", "score_mode", "评价方式", FieldType::Text, RustType::Str, 5, true, 0, 16),
        internal_field("score", "score", "成绩", FieldType::Number, RustType::Decimal, 6, true, 0, 0),
        internal_field("remark", "remark", "评价说明", FieldType::Text, RustType::Str, 7, false, 0, 255),
        internal_field("createdAt", "created_at", "评价时间", FieldType::Text, RustType::Str, 8, true, 0, 32),
    ],
};

/// 试卷答题模块的全部模型元数据，按模型 key 升序排列。
pub const EXAM_METAS: &[&ModelMeta] = &[
    &DIS_EXAM_ANSWER_META,
    &DIS_EXAM_ATTEMPT_META,
    &DIS_EXAM_DIRECT_SCORE_META,
    &DIS_EXAM_OPTION_META,
    &DIS_EXAM_PAPER_META,
    &DIS_EXAM_QUESTION_META,
    &DIS_EXAM_SESSION_META,
    &DIS_EXAM_SHARE_META,
];

/// 按模型 key 取得元数据。
pub fn by_key(key: &str) -> Option<&'static ModelMeta> {
    EXAM_METAS.iter().copied().find(|meta| meta.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ims_common::meta::Model;

    /// 逐字段比对八张试卷表的手写元数据与 `#[model]` 编译期生成结果，防止答案可见性与分值规则分叉。
    #[test]
    fn handwritten_metas_match_compiled_model_definitions() {
        let pairs = [
            (&DIS_EXAM_PAPER_META, <DisExamPaper as Model>::meta()),
            (&DIS_EXAM_QUESTION_META, <DisExamQuestion as Model>::meta()),
            (&DIS_EXAM_OPTION_META, <DisExamOption as Model>::meta()),
            (&DIS_EXAM_ATTEMPT_META, <DisExamAttempt as Model>::meta()),
            (&DIS_EXAM_ANSWER_META, <DisExamAnswer as Model>::meta()),
            (&DIS_EXAM_DIRECT_SCORE_META, <DisExamDirectScore as Model>::meta()),
            (&DIS_EXAM_SESSION_META, <DisExamSession as Model>::meta()),
            (&DIS_EXAM_SHARE_META, <DisExamShare as Model>::meta()),
        ];
        for (expected, generated) in pairs {
            assert_eq!(expected.key, generated.key);
            assert_eq!(expected.name, generated.name);
            assert_eq!(expected.table, generated.table);
            assert_eq!(expected.look, generated.look);
            assert_eq!(expected.edit, generated.edit);
            assert_eq!(expected.delete, generated.delete);
            assert_eq!(expected.fields.len(), generated.fields.len());
            for (a, b) in expected.fields.iter().zip(generated.fields.iter()) {
                assert_eq!(a.name, b.name);
                assert_eq!(a.column, b.column);
                assert_eq!(a.text, b.text);
                assert_eq!(a.ty, b.ty);
                assert_eq!(a.rust, b.rust);
                assert_eq!(a.order, b.order);
                assert_eq!(a.visible, b.visible);
                assert_eq!(a.validator.not_null, b.validator.not_null);
                assert_eq!(a.validator.min, b.validator.min);
                assert_eq!(a.validator.max, b.validator.max);
            }
        }
    }
}
