//! 毕业论文全过程管理业务模型。
//!
//! 本文件声明的 11 个模型与既有 18 个管理端模型完全隔离，表名统一使用 `dis_` 前缀。
//! 主键按硬规则统一为 UUID v4 文本主键（MODEL_ID / VARCHAR(255)），外键同为字符串，
//! 由引擎在写入时自动生成主键；种子数据导入时由装配侧完成原整型编号到文本主键的映射。
//! 表名、列名、显示名、权限与校验规则均来自这里的 `#[model]` 声明，供注册表统一登记。

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use ims_common::meta::{
    FieldDef, FieldType, ModelMeta, ModelPermission, RustType, Validator,
};
#[cfg(test)]
use ims_common::meta::Model;
use ims_macros::model;

// ---- 基础字典 ----

/// 院系字典。
#[model(
    name = "毕业院系",
    table = "dis_department",
    icon = "fa-sitemap",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
pub struct DisDepartment {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 院系名称。
    #[field(
        column = "name",
        kind = STRING,
        text = "院系名称",
        order = 2,
        not_null,
        max = 64
    )]
    pub name: String,
    /// 院系说明。
    #[field(column = "remark", kind = STRING, text = "说明", order = 3, max = 255)]
    pub remark: String,
}

/// 专业字典。
#[model(
    name = "毕业专业",
    table = "dis_profession",
    icon = "fa-book",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
pub struct DisProfession {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 所属院系编号。
    #[field(
        column = "department_id",
        kind = STRING,
        text = "所属院系",
        order = 2,
        not_null,
    )]
    pub departmentId: String,
    /// 专业名称。
    #[field(
        column = "name",
        kind = STRING,
        text = "专业名称",
        order = 3,
        not_null,
        max = 64
    )]
    pub name: String,
}

/// 班级字典。
#[model(
    name = "毕业班级",
    table = "dis_class",
    icon = "fa-users",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
pub struct DisClass {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 班级名称。
    #[field(
        column = "name",
        kind = STRING,
        text = "班级名称",
        order = 2,
        not_null,
        max = 64
    )]
    pub name: String,
    /// 所属专业编号。
    #[field(
        column = "profession_id",
        kind = STRING,
        text = "所属专业",
        order = 3,
        not_null,
    )]
    pub professionId: String,
    /// 所属院系编号。
    #[field(
        column = "department_id",
        kind = STRING,
        text = "所属院系",
        order = 4,
        not_null,
    )]
    pub departmentId: String,
    /// 学制年数。
    #[field(column = "duration_years", kind = NUMBER, rust = INT, text = "学制(年)", order = 5)]
    pub durationYears: i32,
    /// 毕业届别。
    #[field(column = "cohort", kind = NUMBER, rust = INT, text = "届别", order = 6)]
    pub cohort: i32,
    /// 招生类型。
    #[field(column = "class_type", kind = STRING, text = "招生类型", order = 7, max = 32)]
    pub classType: String,
    /// 入学年级。
    #[field(column = "grade", kind = NUMBER, rust = INT, text = "入学年级", order = 8)]
    pub grade: i32,
}

/// 研究方向字典。
#[model(
    name = "研究方向",
    table = "dis_direction",
    icon = "fa-compass",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
pub struct DisDirection {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 方向名称。
    #[field(
        column = "name",
        kind = STRING,
        text = "方向名称",
        order = 2,
        not_null,
        max = 64
    )]
    pub name: String,
}

// ---- 师生档案 ----

/// 指导教师档案。
#[model(
    name = "毕业指导教师",
    table = "dis_teacher",
    icon = "fa-chalkboard-teacher",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
pub struct DisTeacher {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 教师工号，登录账号使用。
    #[field(
        column = "teacher_no",
        kind = STRING,
        text = "教师工号",
        order = 2,
        not_null,
        max = 32
    )]
    pub teacherNo: String,
    /// 姓名。
    #[field(
        column = "name",
        kind = STRING,
        text = "姓名",
        order = 3,
        not_null,
        max = 32
    )]
    pub name: String,
    /// 性别。
    #[field(column = "gender", kind = STRING, text = "性别", order = 4, max = 8)]
    pub gender: String,
    /// 在职状态。
    #[field(column = "status", kind = STRING, text = "状态", order = 5, max = 32)]
    pub status: String,
    /// 职称。
    #[field(column = "post", kind = STRING, text = "职称", order = 6, max = 32)]
    pub post: String,
    /// 学历。
    #[field(column = "education", kind = STRING, text = "学历", order = 7, max = 32)]
    pub education: String,
    /// 联系 QQ。
    #[field(column = "qq", kind = STRING, text = "QQ", order = 8, max = 32)]
    pub qq: String,
    /// 微信。
    #[field(column = "wechat", kind = STRING, text = "微信", order = 9, max = 64)]
    pub wechat: String,
    /// 联系电话。
    #[field(column = "phone", kind = STRING, text = "联系电话", order = 10, max = 32)]
    pub phone: String,
    /// 教师备注。
    #[field(column = "detail", kind = STRING, text = "备注", order = 11, max = 255)]
    pub detail: String,
    /// 指导老师可带学生上限。
    #[field(column = "advisor_capacity", kind = NUMBER, rust = INT, text = "指导名额", order = 12, min = 0, max = 1000)]
    pub advisorCapacity: i32,
    /// 答辩老师可评阅学生上限。
    #[field(column = "defense_capacity", kind = NUMBER, rust = INT, text = "答辩名额", order = 13, min = 0, max = 1000)]
    pub defenseCapacity: i32,
}

/// 毕业生档案。
#[model(
    name = "毕业学生",
    table = "dis_student",
    icon = "fa-user-graduate",
    text = "${name}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
pub struct DisStudent {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 所属班级编号。
    #[field(
        column = "class_id",
        kind = STRING,
        text = "所属班级",
        order = 2,
        not_null,
    )]
    pub classId: String,
    /// 姓名。
    #[field(
        column = "name",
        kind = STRING,
        text = "姓名",
        order = 3,
        not_null,
        max = 32
    )]
    pub name: String,
    /// 性别。
    #[field(column = "gender", kind = STRING, text = "性别", order = 4, max = 8)]
    pub gender: String,
    /// 学号，学生端登录账号使用。
    #[field(
        column = "student_no",
        kind = STRING,
        text = "学号",
        order = 5,
        not_null,
        max = 32
    )]
    pub studentNo: String,
    /// 毕业届别。
    #[field(column = "cohort", kind = NUMBER, rust = INT, text = "届别", order = 6)]
    pub cohort: i32,
    /// 学籍状态。
    #[field(column = "status", kind = STRING, text = "学籍状态", order = 7, max = 32)]
    pub status: String,
    /// 指导教师编号。
    #[field(column = "teacher_id", kind = STRING, text = "指导教师", order = 8)]
    pub teacherId: String,
    /// 学生备注。
    #[field(column = "detail", kind = STRING, text = "备注", order = 9, max = 255)]
    pub detail: String,
    /// 入学年级。
    #[field(column = "grade", kind = NUMBER, rust = INT, text = "入学年级", order = 10)]
    pub grade: i32,
    /// 学生意向指导老师编号，满额时由管理员重新分配。
    #[field(column = "preferred_teacher_id", kind = STRING, text = "意向指导老师", order = 11, max = 255)]
    pub preferredTeacherId: String,
}

// ---- 论文主表 ----

/// 毕业论文主表。
///
/// `currentStage` 保存最近通过或待处理的阶段码，与 `dis_progress` 共同构成过程留痕；
/// 成绩独立到 `dis_score`，不冗余分数列。
#[model(
    name = "毕业论文",
    table = "dis_paper",
    icon = "fa-file-alt",
    text = "${title}",
    look = LEAST,
    edit = NORMAL,
    delete = ADMIN
)]
pub struct DisPaper {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 学生编号。
    #[field(
        column = "student_id",
        kind = STRING,
        text = "学生",
        order = 2,
        not_null,
    )]
    pub studentId: String,
    /// 指导教师编号。
    #[field(
        column = "teacher_id",
        kind = STRING,
        text = "指导教师",
        order = 3,
        not_null,
    )]
    pub teacherId: String,
    /// 毕业届别。
    #[field(column = "cohort", kind = NUMBER, rust = INT, text = "届别", order = 4)]
    pub cohort: i32,
    /// 所属院系编号。
    #[field(
        column = "department_id",
        kind = STRING,
        text = "所属院系",
        order = 5,
        not_null,
    )]
    pub departmentId: String,
    /// 论文题目。
    #[field(
        column = "title",
        kind = STRING,
        text = "论文题目",
        order = 6,
        not_null,
        max = 255
    )]
    pub title: String,
    /// 课题性质。
    #[field(column = "nature", kind = STRING, text = "课题性质", order = 7, max = 32)]
    pub nature: String,
    /// 课题类型。
    #[field(column = "type", kind = STRING, text = "课题类型", order = 8, max = 32)]
    pub paperType: String,
    /// 课题来源。
    #[field(column = "source", kind = STRING, text = "课题来源", order = 9, max = 32)]
    pub source: String,
    /// 难度等级。
    #[field(column = "difficulty", kind = STRING, text = "难度", order = 10, max = 32)]
    pub difficulty: String,
    /// 当前阶段码。
    #[field(column = "current_stage", kind = STRING, text = "当前阶段", order = 11, max = 64)]
    pub currentStage: String,
    /// 答辩老师编号，须与指导教师不同。
    #[field(column = "defense_teacher_id", kind = STRING, text = "答辩老师", order = 12, max = 255)]
    pub defenseTeacherId: String,
}

// ---- 教师匹配关联 ----

/// 教师与研究方向关联表，仅供内部匹配使用，不出现在通用 schema 中。
#[model(
    name = "教师研究方向",
    table = "dis_teacher_direction",
    icon = "fa-link",
    text = "${id}",
    look = ADMIN,
    edit = ADMIN,
    delete = ADMIN
)]
pub struct DisTeacherDirection {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 教师编号。
    #[field(column = "teacher_id", kind = STRING, text = "教师", order = 2, look = false)]
    pub teacherId: String,
    /// 方向编号。
    #[field(column = "direction_id", kind = STRING, text = "研究方向", order = 3, look = false)]
    pub directionId: String,
}

/// 教师与可带专业关联表，仅供内部匹配使用，不出现在通用 schema 中。
#[model(
    name = "教师可带专业",
    table = "dis_teacher_profession",
    icon = "fa-link",
    text = "${id}",
    look = ADMIN,
    edit = ADMIN,
    delete = ADMIN
)]
pub struct DisTeacherProfession {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1, look = false)]
    pub id: String,
    /// 教师编号。
    #[field(column = "teacher_id", kind = STRING, text = "教师", order = 2, look = false)]
    pub teacherId: String,
    /// 专业编号。
    #[field(column = "profession_id", kind = STRING, text = "专业", order = 3, look = false)]
    pub professionId: String,
}

// ---- 成绩与过程留痕 ----

/// 论文成绩表，一篇论文一条评定记录。
#[model(
    name = "毕业论文成绩",
    table = "dis_score",
    icon = "fa-award",
    text = "${paperId}",
    look = ADMIN,
    edit = ADMIN,
    delete = ADMIN
)]
pub struct DisScore {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 论文编号。
    #[field(
        column = "paper_id",
        kind = STRING,
        text = "论文",
        order = 2,
        not_null,
    )]
    pub paperId: String,
    /// 开题评分。
    #[field(column = "proposal_score", kind = NUMBER, rust = DECIMAL, text = "开题评分", order = 3)]
    pub proposalScore: rust_decimal::Decimal,
    /// 中期评分。
    #[field(column = "midterm_score", kind = NUMBER, rust = DECIMAL, text = "中期评分", order = 4)]
    pub midtermScore: rust_decimal::Decimal,
    /// 论文成绩。
    #[field(column = "thesis_score", kind = NUMBER, rust = DECIMAL, text = "论文成绩", order = 5)]
    pub thesisScore: rust_decimal::Decimal,
    /// 答辩成绩。
    #[field(column = "defense_score", kind = NUMBER, rust = DECIMAL, text = "答辩成绩", order = 6)]
    pub defenseScore: rust_decimal::Decimal,
    /// 总评成绩。
    #[field(column = "comprehensive_score", kind = NUMBER, rust = DECIMAL, text = "总评成绩", order = 7)]
    pub comprehensiveScore: rust_decimal::Decimal,
    /// 成绩等级。
    #[field(column = "grade", kind = STRING, text = "等级", order = 8, max = 16)]
    pub grade: String,
    /// 评定状态。
    #[field(column = "status", kind = STRING, text = "评定状态", order = 9, max = 32)]
    pub status: String,
    /// 评定人档案编号。
    #[field(column = "scored_by", kind = STRING, text = "评定人", order = 10, max = 255)]
    pub scoredBy: String,
    /// 评定时间。
    #[field(column = "scored_at", kind = DATE, rust = DATETIME, text = "评定时间", order = 11)]
    pub scoredAt: chrono::NaiveDateTime,
    /// 考试标注成绩，来自勾选「用于最终评分标注」的试卷。
    #[field(column = "exam_score", kind = NUMBER, rust = DECIMAL, text = "考试标注成绩", order = 12)]
    pub examScore: rust_decimal::Decimal,
}

/// 论文过程节点记录，支持驳回重提、回退与版本历史。
#[model(
    name = "论文过程记录",
    table = "dis_progress",
    icon = "fa-tasks",
    text = "${stageName}",
    look = ADMIN,
    edit = ADMIN,
    delete = SUPER_ADMIN
)]
pub struct DisProgress {
    /// 主键。
    #[field(column = "id", kind = MODEL_ID, rust = STR, text = "编号", order = 1)]
    pub id: String,
    /// 论文编号。
    #[field(
        column = "paper_id",
        kind = STRING,
        text = "论文",
        order = 2,
        not_null,
    )]
    pub paperId: String,
    /// 节点序号。
    #[field(column = "step_no", kind = NUMBER, rust = INT, text = "节点序号", order = 3)]
    pub stepNo: i32,
    /// 阶段码。
    #[field(
        column = "stage_code",
        kind = STRING,
        text = "阶段码",
        order = 4,
        not_null,
        max = 64
    )]
    pub stageCode: String,
    /// 阶段名称。
    #[field(
        column = "stage_name",
        kind = STRING,
        text = "阶段名称",
        order = 5,
        not_null,
        max = 64
    )]
    pub stageName: String,
    /// 节点状态。
    #[field(column = "status", kind = STRING, text = "节点状态", order = 6, max = 32)]
    pub status: String,
    /// 提交人档案编号。
    #[field(column = "submitter_id", kind = STRING, text = "提交人", order = 7, max = 255)]
    pub submitterId: String,
    /// 提交时间。
    #[field(column = "submitted_at", kind = DATE, rust = DATETIME, text = "提交时间", order = 8)]
    pub submittedAt: chrono::NaiveDateTime,
    /// 审核时间。
    #[field(column = "reviewed_at", kind = DATE, rust = DATETIME, text = "审核时间", order = 9)]
    pub reviewedAt: chrono::NaiveDateTime,
    /// 审核人档案编号。
    #[field(column = "reviewer_id", kind = STRING, text = "审核人", order = 10, max = 255)]
    pub reviewerId: String,
    /// 审核意见或批注。
    #[field(column = "comment", kind = STRING, text = "意见", order = 11, max = 500)]
    pub comment: String,
    /// 材料文件名。
    #[field(column = "attachment_name", kind = STRING, text = "材料名称", order = 12, max = 255)]
    pub attachmentName: String,
    /// 材料版本号。
    #[field(column = "version", kind = STRING, text = "版本号", order = 13, max = 32)]
    pub version: String,
}

// ---- 手写静态元数据 ----

/// 构造手写静态元数据所需的字段定义，参数与 `#[model]` 展开结果逐项对齐。
#[allow(clippy::too_many_arguments)]
const fn field_def(
    name: &'static str,
    column: &'static str,
    text: &'static str,
    ty: FieldType,
    rust: RustType,
    order: i32,
    not_null: bool,
    max: i32,
    visible: bool,
    look_perm: ModelPermission,
    edit_perm: ModelPermission,
) -> FieldDef {
    FieldDef {
        name,
        column,
        text,
        ty,
        order,
        fixed: false,
        visible,
        look_perm,
        edit_perm,
        rust,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: Validator {
            not_null,
            not_null_msg: None,
            min: 0,
            max,
            length_msg: None,
            pattern: None,
            pattern_msg: None,
        },
    }
}

/// `disClass` 的手写静态元数据，与 `#[model]` 声明逐字段对应，由一致性测试守护。
static META_DISCLASS: ModelMeta = ModelMeta {
    key: "disClass",
    name: "毕业班级",
    table: "dis_class",
    icon: "fa-users",
    display: "${name}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "name",
            "name",
            "班级名称",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            64,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "professionId",
            "profession_id",
            "所属专业",
            FieldType::Text,
            RustType::Str,
            3,
            true,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "departmentId",
            "department_id",
            "所属院系",
            FieldType::Text,
            RustType::Str,
            4,
            true,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "durationYears",
            "duration_years",
            "学制(年)",
            FieldType::Number,
            RustType::Int,
            5,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "cohort",
            "cohort",
            "届别",
            FieldType::Number,
            RustType::Int,
            6,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "classType",
            "class_type",
            "招生类型",
            FieldType::Text,
            RustType::Str,
            7,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "grade",
            "grade",
            "入学年级",
            FieldType::Number,
            RustType::Int,
            8,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
    ],
};

/// `disDepartment` 的手写静态元数据，院系名称上限 64 字符且说明可空。
static META_DISDEPARTMENT: ModelMeta = ModelMeta {
    key: "disDepartment",
    name: "毕业院系",
    table: "dis_department",
    icon: "fa-sitemap",
    display: "${name}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "name",
            "name",
            "院系名称",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            64,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "remark",
            "remark",
            "说明",
            FieldType::Text,
            RustType::Str,
            3,
            false,
            255,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
    ],
};

/// `disDirection` 的手写静态元数据，方向名称必填且上限 64 字符。
static META_DISDIRECTION: ModelMeta = ModelMeta {
    key: "disDirection",
    name: "研究方向",
    table: "dis_direction",
    icon: "fa-compass",
    display: "${name}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "name",
            "name",
            "方向名称",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            64,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
    ],
};

/// `disPaper` 的手写静态元数据，含学生、指导教师与答辩老师等归属外键，题目上限 255 字符。
static META_DISPAPER: ModelMeta = ModelMeta {
    key: "disPaper",
    name: "毕业论文",
    table: "dis_paper",
    icon: "fa-file-alt",
    display: "${title}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "studentId",
            "student_id",
            "学生",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "teacherId",
            "teacher_id",
            "指导教师",
            FieldType::Text,
            RustType::Str,
            3,
            true,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "cohort",
            "cohort",
            "届别",
            FieldType::Number,
            RustType::Int,
            4,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "departmentId",
            "department_id",
            "所属院系",
            FieldType::Text,
            RustType::Str,
            5,
            true,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "title",
            "title",
            "论文题目",
            FieldType::Text,
            RustType::Str,
            6,
            true,
            255,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "nature",
            "nature",
            "课题性质",
            FieldType::Text,
            RustType::Str,
            7,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "paperType",
            "type",
            "课题类型",
            FieldType::Text,
            RustType::Str,
            8,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "source",
            "source",
            "课题来源",
            FieldType::Text,
            RustType::Str,
            9,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "difficulty",
            "difficulty",
            "难度",
            FieldType::Text,
            RustType::Str,
            10,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "currentStage",
            "current_stage",
            "当前阶段",
            FieldType::Text,
            RustType::Str,
            11,
            false,
            64,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "defenseTeacherId",
            "defense_teacher_id",
            "答辩老师",
            FieldType::Text,
            RustType::Str,
            12,
            false,
            255,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
    ],
};

/// `disProfession` 的手写静态元数据，所属院系与专业名称均为必填项。
static META_DISPROFESSION: ModelMeta = ModelMeta {
    key: "disProfession",
    name: "毕业专业",
    table: "dis_profession",
    icon: "fa-book",
    display: "${name}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "departmentId",
            "department_id",
            "所属院系",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "name",
            "name",
            "专业名称",
            FieldType::Text,
            RustType::Str,
            3,
            true,
            64,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
    ],
};

/// `disProgress` 的手写静态元数据，保留阶段码、版本号与审核意见以支撑驳回重提与版本历史。
static META_DISPROGRESS: ModelMeta = ModelMeta {
    key: "disProgress",
    name: "论文过程记录",
    table: "dis_progress",
    icon: "fa-tasks",
    display: "${stageName}",
    look: ModelPermission::ADMIN,
    edit: ModelPermission::ADMIN,
    delete: ModelPermission::SUPER_ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "paperId",
            "paper_id",
            "论文",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "stepNo",
            "step_no",
            "节点序号",
            FieldType::Number,
            RustType::Int,
            3,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "stageCode",
            "stage_code",
            "阶段码",
            FieldType::Text,
            RustType::Str,
            4,
            true,
            64,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "stageName",
            "stage_name",
            "阶段名称",
            FieldType::Text,
            RustType::Str,
            5,
            true,
            64,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "status",
            "status",
            "节点状态",
            FieldType::Text,
            RustType::Str,
            6,
            false,
            32,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "submitterId",
            "submitter_id",
            "提交人",
            FieldType::Text,
            RustType::Str,
            7,
            false,
            255,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "submittedAt",
            "submitted_at",
            "提交时间",
            FieldType::Date,
            RustType::DateTime,
            8,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "reviewedAt",
            "reviewed_at",
            "审核时间",
            FieldType::Date,
            RustType::DateTime,
            9,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "reviewerId",
            "reviewer_id",
            "审核人",
            FieldType::Text,
            RustType::Str,
            10,
            false,
            255,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "comment",
            "comment",
            "意见",
            FieldType::Text,
            RustType::Str,
            11,
            false,
            500,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "attachmentName",
            "attachment_name",
            "材料名称",
            FieldType::Text,
            RustType::Str,
            12,
            false,
            255,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "version",
            "version",
            "版本号",
            FieldType::Text,
            RustType::Str,
            13,
            false,
            32,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
    ],
};

/// `disScore` 的手写静态元数据，按论文维度保存各阶段评分与考试标注成绩，编辑与删除均需管理员权限。
static META_DISSCORE: ModelMeta = ModelMeta {
    key: "disScore",
    name: "毕业论文成绩",
    table: "dis_score",
    icon: "fa-award",
    display: "${paperId}",
    look: ModelPermission::ADMIN,
    edit: ModelPermission::ADMIN,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "paperId",
            "paper_id",
            "论文",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "proposalScore",
            "proposal_score",
            "开题评分",
            FieldType::Number,
            RustType::Decimal,
            3,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "midtermScore",
            "midterm_score",
            "中期评分",
            FieldType::Number,
            RustType::Decimal,
            4,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "thesisScore",
            "thesis_score",
            "论文成绩",
            FieldType::Number,
            RustType::Decimal,
            5,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "defenseScore",
            "defense_score",
            "答辩成绩",
            FieldType::Number,
            RustType::Decimal,
            6,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "comprehensiveScore",
            "comprehensive_score",
            "总评成绩",
            FieldType::Number,
            RustType::Decimal,
            7,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "grade",
            "grade",
            "等级",
            FieldType::Text,
            RustType::Str,
            8,
            false,
            16,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "status",
            "status",
            "评定状态",
            FieldType::Text,
            RustType::Str,
            9,
            false,
            32,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "scoredBy",
            "scored_by",
            "评定人",
            FieldType::Text,
            RustType::Str,
            10,
            false,
            255,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "scoredAt",
            "scored_at",
            "评定时间",
            FieldType::Date,
            RustType::DateTime,
            11,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "examScore",
            "exam_score",
            "考试标注成绩",
            FieldType::Number,
            RustType::Decimal,
            12,
            false,
            0,
            true,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
    ],
};

/// `disStudent` 的手写静态元数据，学号用于学生端登录，意向指导老师满额时由管理员重分配。
static META_DISSTUDENT: ModelMeta = ModelMeta {
    key: "disStudent",
    name: "毕业学生",
    table: "dis_student",
    icon: "fa-user-graduate",
    display: "${name}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "classId",
            "class_id",
            "所属班级",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "name",
            "name",
            "姓名",
            FieldType::Text,
            RustType::Str,
            3,
            true,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "gender",
            "gender",
            "性别",
            FieldType::Text,
            RustType::Str,
            4,
            false,
            8,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "studentNo",
            "student_no",
            "学号",
            FieldType::Text,
            RustType::Str,
            5,
            true,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "cohort",
            "cohort",
            "届别",
            FieldType::Number,
            RustType::Int,
            6,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "status",
            "status",
            "学籍状态",
            FieldType::Text,
            RustType::Str,
            7,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "teacherId",
            "teacher_id",
            "指导教师",
            FieldType::Text,
            RustType::Str,
            8,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "detail",
            "detail",
            "备注",
            FieldType::Text,
            RustType::Str,
            9,
            false,
            255,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "grade",
            "grade",
            "入学年级",
            FieldType::Number,
            RustType::Int,
            10,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "preferredTeacherId",
            "preferred_teacher_id",
            "意向指导老师",
            FieldType::Text,
            RustType::Str,
            11,
            false,
            255,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
    ],
};

/// `disTeacher` 的手写静态元数据，工号用于教师端登录，指导与答辩名额分别限制。
static META_DISTEACHER: ModelMeta = ModelMeta {
    key: "disTeacher",
    name: "毕业指导教师",
    table: "dis_teacher",
    icon: "fa-chalkboard-teacher",
    display: "${name}",
    look: ModelPermission::LEAST,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "teacherNo",
            "teacher_no",
            "教师工号",
            FieldType::Text,
            RustType::Str,
            2,
            true,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "name",
            "name",
            "姓名",
            FieldType::Text,
            RustType::Str,
            3,
            true,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "gender",
            "gender",
            "性别",
            FieldType::Text,
            RustType::Str,
            4,
            false,
            8,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "status",
            "status",
            "状态",
            FieldType::Text,
            RustType::Str,
            5,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "post",
            "post",
            "职称",
            FieldType::Text,
            RustType::Str,
            6,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "education",
            "education",
            "学历",
            FieldType::Text,
            RustType::Str,
            7,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "qq",
            "qq",
            "QQ",
            FieldType::Text,
            RustType::Str,
            8,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "wechat",
            "wechat",
            "微信",
            FieldType::Text,
            RustType::Str,
            9,
            false,
            64,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "phone",
            "phone",
            "联系电话",
            FieldType::Text,
            RustType::Str,
            10,
            false,
            32,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "detail",
            "detail",
            "备注",
            FieldType::Text,
            RustType::Str,
            11,
            false,
            255,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "advisorCapacity",
            "advisor_capacity",
            "指导名额",
            FieldType::Number,
            RustType::Int,
            12,
            false,
            1000,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
        field_def(
            "defenseCapacity",
            "defense_capacity",
            "答辩名额",
            FieldType::Number,
            RustType::Int,
            13,
            false,
            1000,
            true,
            ModelPermission::LEAST,
            ModelPermission::NORMAL,
        ),
    ],
};

/// `disTeacherDirection` 的手写静态元数据，字段全部隐藏，仅供内部师生匹配使用。
static META_DISTEACHERDIRECTION: ModelMeta = ModelMeta {
    key: "disTeacherDirection",
    name: "教师研究方向",
    table: "dis_teacher_direction",
    icon: "fa-link",
    display: "${id}",
    look: ModelPermission::ADMIN,
    edit: ModelPermission::ADMIN,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            false,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "teacherId",
            "teacher_id",
            "教师",
            FieldType::Text,
            RustType::Str,
            2,
            false,
            0,
            false,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "directionId",
            "direction_id",
            "研究方向",
            FieldType::Text,
            RustType::Str,
            3,
            false,
            0,
            false,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
    ],
};

/// `disTeacherProfession` 的手写静态元数据，字段全部隐藏，仅供内部师生匹配使用。
static META_DISTEACHERPROFESSION: ModelMeta = ModelMeta {
    key: "disTeacherProfession",
    name: "教师可带专业",
    table: "dis_teacher_profession",
    icon: "fa-link",
    display: "${id}",
    look: ModelPermission::ADMIN,
    edit: ModelPermission::ADMIN,
    delete: ModelPermission::ADMIN,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: &[
        field_def(
            "id",
            "id",
            "编号",
            FieldType::ModelId,
            RustType::Str,
            1,
            false,
            0,
            false,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "teacherId",
            "teacher_id",
            "教师",
            FieldType::Text,
            RustType::Str,
            2,
            false,
            0,
            false,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
        field_def(
            "professionId",
            "profession_id",
            "专业",
            FieldType::Text,
            RustType::Str,
            3,
            false,
            0,
            false,
            ModelPermission::ADMIN,
            ModelPermission::ADMIN,
        ),
    ],
};

// ---- 注册清单 ----

/// 全部毕业论文业务模型的静态元数据，按模型 key 升序排列。
pub const DISSERTATION_METAS: &[&ModelMeta] = &[
    &META_DISCLASS,
    &META_DISDEPARTMENT,
    &META_DISDIRECTION,
    &META_DISPAPER,
    &META_DISPROFESSION,
    &META_DISPROGRESS,
    &META_DISSCORE,
    &META_DISSTUDENT,
    &META_DISTEACHER,
    &META_DISTEACHERDIRECTION,
    &META_DISTEACHERPROFESSION,
];



/// 全部毕业论文模型 key，按升序排列。
pub const DISSERTATION_KEYS: &[&str] = &[
    "disClass",
    "disDepartment",
    "disDirection",
    "disPaper",
    "disProfession",
    "disProgress",
    "disScore",
    "disStudent",
    "disTeacher",
    "disTeacherDirection",
    "disTeacherProfession",
];

// ---- 查询与合并 ----

/// 返回全部毕业论文模型元数据的只读切片。
pub fn metas() -> &'static [&'static ModelMeta] {
    DISSERTATION_METAS
}

/// 按模型 key 查找毕业论文静态元数据。
pub fn by_key(key: &str) -> Option<&'static ModelMeta> {
    DISSERTATION_METAS
        .iter()
        .copied()
        .find(|meta| meta.key == key)
}

/// 把毕业论文元数据合并到既有元数据列表中，供主 Agent 一次性装配注册表。
///
/// 已存在相同 key 时保留原有定义，避免覆盖既有管理端模型。
pub fn merge_metas(base: &[&'static ModelMeta]) -> Vec<&'static ModelMeta> {
    let mut merged = base.to_vec();
    for meta in DISSERTATION_METAS.iter().copied() {
        if !merged.iter().any(|item| item.key == meta.key) {
            merged.push(meta);
        }
    }
    merged.sort_by_key(|meta| meta.key);
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 逐字段比对 11 张毕业论文表的手写元数据与 `#[model]` 生成结果，防止两套定义分叉。
    #[test]
    fn static_metas_match_model_macros() {
        for (expected, generated) in [
            (&META_DISCLASS, <DisClass as Model>::meta()),
            (&META_DISDEPARTMENT, <DisDepartment as Model>::meta()),
            (&META_DISDIRECTION, <DisDirection as Model>::meta()),
            (&META_DISPAPER, <DisPaper as Model>::meta()),
            (&META_DISPROFESSION, <DisProfession as Model>::meta()),
            (&META_DISPROGRESS, <DisProgress as Model>::meta()),
            (&META_DISSCORE, <DisScore as Model>::meta()),
            (&META_DISSTUDENT, <DisStudent as Model>::meta()),
            (&META_DISTEACHER, <DisTeacher as Model>::meta()),
            (
                &META_DISTEACHERDIRECTION,
                <DisTeacherDirection as Model>::meta(),
            ),
            (
                &META_DISTEACHERPROFESSION,
                <DisTeacherProfession as Model>::meta(),
            ),
        ] {
            assert_eq!(expected.key, generated.key);
            assert_eq!(expected.name, generated.name);
            assert_eq!(expected.table, generated.table);
            assert_eq!(expected.icon, generated.icon);
            assert_eq!(expected.display, generated.display);
            assert_eq!(expected.look, generated.look);
            assert_eq!(expected.edit, generated.edit);
            assert_eq!(expected.delete, generated.delete);
            assert_eq!(expected.fields.len(), generated.fields.len());
            for (a, b) in expected.fields.iter().zip(generated.fields.iter()) {
                assert_eq!(a.name, b.name);
                assert_eq!(a.column, b.column);
                assert_eq!(a.text, b.text);
                assert_eq!(a.ty, b.ty);
                assert_eq!(a.order, b.order);
                assert_eq!(a.visible, b.visible);
                assert_eq!(a.look_perm, b.look_perm);
                assert_eq!(a.edit_perm, b.edit_perm);
                assert_eq!(a.rust, b.rust);
                assert_eq!(a.validator.not_null, b.validator.not_null);
                assert_eq!(a.validator.max, b.validator.max);
            }
        }
    }
}
