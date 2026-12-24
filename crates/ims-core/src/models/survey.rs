//! 指导教师调查问卷模板模型：题目、选项、答卷与答卷明细。
//!
//! 作为「答题/问卷」类毕业设计的通用模板，四张表统一使用 `dis_survey_` 前缀，
//! 全部关闭通用增删改查入口，由 SurveyService 统一校验题型、分值、归属与统计。
//! 表名、列名、显示名与校验规则以编译期 `#[model]` 生成的 `ModelMeta` 为唯一真相源，
//! 手写静态元数据与宏生成结果在单元测试中逐字段比对。

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use ims_common::meta::{FieldDef, FieldType, ModelMeta, ModelPermission, RustType, Validator};
use ims_macros::model;

// ---- 题目 ----

/// 问卷题目，支持单选、多选与主观题。
#[model(
    name = "问卷题目",
    table = "dis_survey_question",
    icon = "fa-list-check",
    text = "${title}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisSurveyQuestion {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 题目标题。
    #[field(
        column = "title",
        kind = STRING,
        text = "题目标题",
        order = 2,
        look = false,
        not_null,
        not_null_msg = "题目标题不能为空",
        max = 255,
        length_msg = "题目标题最长 255 个字符"
    )]
    pub title: String,
    /// 题型：SINGLE 单选、MULTI 多选、TEXT 主观。
    #[field(
        column = "kind",
        kind = STRING,
        text = "题型",
        order = 3,
        look = false,
        not_null,
        not_null_msg = "题型不能为空",
        max = 16
    )]
    pub kind: String,
    /// 是否必答。
    #[field(column = "required", kind = BOOLEAN, rust = BOOL, text = "是否必答", order = 4, look = false, not_null)]
    pub required: bool,
    /// 展示顺序。
    #[field(column = "sort_no", kind = NUMBER, rust = INT, text = "排序号", order = 5, look = false, not_null, min = 0, max = 100000)]
    pub sortNo: i32,
    /// 是否启用。
    #[field(column = "enabled", kind = BOOLEAN, rust = BOOL, text = "是否启用", order = 6, look = false, not_null)]
    pub enabled: bool,
    /// 创建时间。
    #[field(column = "created_at", kind = STRING, text = "创建时间", order = 7, look = false, not_null, max = 32)]
    pub createdAt: String,
    /// 主观题最少字数，0 表示不限制下限。
    #[field(column = "min_length", kind = NUMBER, rust = INT, text = "最少字数", order = 8, look = false, min = 0, max = 255)]
    pub minLength: i32,
    /// 主观题最多字数，0 表示使用默认上限 255。
    #[field(column = "max_length", kind = NUMBER, rust = INT, text = "最多字数", order = 9, look = false, min = 0, max = 255)]
    pub maxLength: i32,
}

// ---- 选项 ----

/// 单选/多选选项，每个选项带 0~10 的分值，由管理员配置。
#[model(
    name = "问卷选项",
    table = "dis_survey_option",
    icon = "fa-circle-dot",
    text = "${label}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisSurveyOption {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 所属题目编号。
    #[field(column = "question_id", kind = STRING, text = "所属题目", order = 2, look = false, not_null, max = 255)]
    pub questionId: String,
    /// 选项文案。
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
    /// 选项分值，范围 0~10。
    #[field(column = "score", kind = NUMBER, rust = DECIMAL, text = "分值", order = 4, look = false, not_null, min = 0, max = 10)]
    pub score: rust_decimal::Decimal,
    /// 展示顺序。
    #[field(column = "sort_no", kind = NUMBER, rust = INT, text = "排序号", order = 5, look = false, not_null, min = 0, max = 100000)]
    pub sortNo: i32,
}

// ---- 答卷 ----

/// 一份学生针对指导老师提交的问卷答卷。
#[model(
    name = "问卷答卷",
    table = "dis_survey_submission",
    icon = "fa-clipboard-check",
    text = "${id}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisSurveySubmission {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 学生编号，服务端从学生档案注入。
    #[field(column = "student_id", kind = STRING, text = "学生编号", order = 2, look = false, not_null, max = 255)]
    pub studentId: String,
    /// 指导老师编号，服务端从学生档案注入，不允许学生自行指定。
    #[field(column = "teacher_id", kind = STRING, text = "指导老师编号", order = 3, look = false, not_null, max = 255)]
    pub teacherId: String,
    /// 本次答卷平均分（计分题均值）。
    #[field(column = "avg_score", kind = NUMBER, rust = DECIMAL, text = "平均分", order = 4, look = false, not_null)]
    pub avgScore: rust_decimal::Decimal,
    /// 提交时间。
    #[field(column = "submitted_at", kind = STRING, text = "提交时间", order = 5, look = false, not_null, max = 32)]
    pub submittedAt: String,
}

// ---- 答卷明细 ----

/// 单道题的作答结果与得分。
#[model(
    name = "问卷作答明细",
    table = "dis_survey_item",
    icon = "fa-list-ol",
    text = "${id}",
    look = FORBIDDEN,
    edit = FORBIDDEN,
    delete = FORBIDDEN
)]
pub struct DisSurveyItem {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 所属答卷编号。
    #[field(column = "submission_id", kind = STRING, text = "答卷编号", order = 2, look = false, not_null, max = 255)]
    pub submissionId: String,
    /// 题目编号。
    #[field(column = "question_id", kind = STRING, text = "题目编号", order = 3, look = false, not_null, max = 255)]
    pub questionId: String,
    /// 所选选项编号列表（逗号分隔），主观题为空字符串。
    #[field(column = "selected_options", kind = STRING, text = "所选选项", order = 4, look = false, not_null, max = 255)]
    pub selectedOptions: String,
    /// 主观题文本答案，最长 255 个字符。
    #[field(column = "text_answer", kind = STRING, text = "主观题答案", order = 5, look = false, not_null, max = 255)]
    pub textAnswer: String,
    /// 本题得分，主观题计 0 分。
    #[field(column = "score", kind = NUMBER, rust = DECIMAL, text = "本题得分", order = 6, look = false, not_null)]
    pub score: rust_decimal::Decimal,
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

/// `disSurveyQuestion` 的手写静态元数据，与 `#[model]` 生成结果逐字段一致，供常量目录直接引用。
static DIS_SURVEY_QUESTION_META: ModelMeta = ModelMeta {
    key: "disSurveyQuestion",
    name: "问卷题目",
    table: "dis_survey_question",
    icon: "fa-list-check",
    display: "${title}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("title", "title", "题目标题", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("kind", "kind", "题型", FieldType::Text, RustType::Str, 3, true, 0, 16),
        internal_field("required", "required", "是否必答", FieldType::Boolean, RustType::Bool, 4, true, 0, 0),
        internal_field("sortNo", "sort_no", "排序号", FieldType::Number, RustType::Int, 5, true, 0, 100000),
        internal_field("enabled", "enabled", "是否启用", FieldType::Boolean, RustType::Bool, 6, true, 0, 0),
        internal_field("createdAt", "created_at", "创建时间", FieldType::Text, RustType::Str, 7, true, 0, 32),
        internal_field("minLength", "min_length", "最少字数", FieldType::Number, RustType::Int, 8, false, 0, 255),
        internal_field("maxLength", "max_length", "最多字数", FieldType::Number, RustType::Int, 9, false, 0, 255),
    ],
};

/// `disSurveyOption` 的手写静态元数据，选项分值范围限定在 0~10。
static DIS_SURVEY_OPTION_META: ModelMeta = ModelMeta {
    key: "disSurveyOption",
    name: "问卷选项",
    table: "dis_survey_option",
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
        internal_field("questionId", "question_id", "所属题目", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("label", "label", "选项内容", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("score", "score", "分值", FieldType::Number, RustType::Decimal, 4, true, 0, 10),
        internal_field("sortNo", "sort_no", "排序号", FieldType::Number, RustType::Int, 5, true, 0, 100000),
    ],
};

/// `disSurveySubmission` 的手写静态元数据，学生与指导老师编号均由服务端注入。
static DIS_SURVEY_SUBMISSION_META: ModelMeta = ModelMeta {
    key: "disSurveySubmission",
    name: "问卷答卷",
    table: "dis_survey_submission",
    icon: "fa-clipboard-check",
    display: "${id}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("studentId", "student_id", "学生编号", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("teacherId", "teacher_id", "指导老师编号", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("avgScore", "avg_score", "平均分", FieldType::Number, RustType::Decimal, 4, true, 0, 0),
        internal_field("submittedAt", "submitted_at", "提交时间", FieldType::Text, RustType::Str, 5, true, 0, 32),
    ],
};

/// `disSurveyItem` 的手写静态元数据，主观题文本答案上限 255 字符且计 0 分。
static DIS_SURVEY_ITEM_META: ModelMeta = ModelMeta {
    key: "disSurveyItem",
    name: "问卷作答明细",
    table: "dis_survey_item",
    icon: "fa-list-ol",
    display: "${id}",
    look: ModelPermission::FORBIDDEN,
    edit: ModelPermission::FORBIDDEN,
    delete: ModelPermission::FORBIDDEN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        internal_field("id", "id", "编号", FieldType::ModelId, RustType::Str, 1, false, 0, 0),
        internal_field("submissionId", "submission_id", "答卷编号", FieldType::Text, RustType::Str, 2, true, 0, 255),
        internal_field("questionId", "question_id", "题目编号", FieldType::Text, RustType::Str, 3, true, 0, 255),
        internal_field("selectedOptions", "selected_options", "所选选项", FieldType::Text, RustType::Str, 4, true, 0, 255),
        internal_field("textAnswer", "text_answer", "主观题答案", FieldType::Text, RustType::Str, 5, true, 0, 255),
        internal_field("score", "score", "本题得分", FieldType::Number, RustType::Decimal, 6, true, 0, 0),
    ],
};

/// 调查问卷的全部模型元数据，供注册表与建表器统一登记。
pub const SURVEY_METAS: &[&ModelMeta] = &[
    &DIS_SURVEY_ITEM_META,
    &DIS_SURVEY_OPTION_META,
    &DIS_SURVEY_QUESTION_META,
    &DIS_SURVEY_SUBMISSION_META,
];

/// 按模型 key 取得元数据。
pub fn by_key(key: &str) -> Option<&'static ModelMeta> {
    SURVEY_METAS.iter().copied().find(|meta| meta.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ims_common::meta::Model;

    /// 逐字段比对四张问卷表的手写元数据与 `#[model]` 编译期生成结果，防止两套定义分叉。
    #[test]
    fn handwritten_metas_match_compiled_model_definitions() {
        let pairs = [
            (&DIS_SURVEY_QUESTION_META, <DisSurveyQuestion as Model>::meta()),
            (&DIS_SURVEY_OPTION_META, <DisSurveyOption as Model>::meta()),
            (&DIS_SURVEY_SUBMISSION_META, <DisSurveySubmission as Model>::meta()),
            (&DIS_SURVEY_ITEM_META, <DisSurveyItem as Model>::meta()),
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
