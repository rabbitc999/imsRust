//! 教师端学生成绩导出与打印数据接口。
//!
//! 仅返回当前指导教师所带学生的成绩，导出文件由服务端生成，筛选条件在服务端校验。

use crate::error::ApiResult;
use crate::routes::files::file_response;
use crate::state::{AppState, TeacherUser};
use axum::extract::{Query, State};
use axum::response::Response;
use axum::Json;
use ims_core::score_export::HEADERS;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// 成绩筛选与导出格式查询参数。
#[derive(Debug, Deserialize)]
pub struct ExportParams {
    /// 导出格式：`xlsx` 或 `docx`。
    #[serde(default)]
    pub format: String,
    /// 可选届别筛选。
    #[serde(default, rename = "cohort")]
    pub cohort: Option<String>,
    /// 可选院系筛选。
    #[serde(default, rename = "departmentId")]
    pub department_id: Option<String>,
    /// 可选姓名、学号或题目关键词。
    #[serde(default)]
    pub keyword: Option<String>,
}

/// 成绩导出查询参数的规范化实现，空筛选值不写入服务层参数映射。
impl ExportParams {
    /// 转换为服务层使用的筛选参数映射，忽略空值。
    pub(crate) fn filters(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        if let Some(v) = self.cohort.as_deref().filter(|v| !v.trim().is_empty()) {
            map.insert("cohort".into(), v.trim().to_string());
        }
        if let Some(v) = self.department_id.as_deref().filter(|v| !v.trim().is_empty()) {
            map.insert("departmentId".into(), v.trim().to_string());
        }
        if let Some(v) = self.keyword.as_deref().filter(|v| !v.trim().is_empty()) {
            map.insert("keyword".into(), v.trim().to_string());
        }
        map
    }
}

/// GET /api/teacher/scores/export：按筛选条件导出 Excel 或 Word 成绩表。
pub async fn teacher_export(
    State(state): State<Arc<AppState>>,
    TeacherUser(user): TeacherUser,
    Query(params): Query<ExportParams>,
) -> ApiResult<Response> {
    let (data, content_type, name) = state
        .services
        .score_export
        .export(&user, &params.format, &params.filters())
        .await?;
    Ok(file_response(data, content_type, name, true, true))
}

/// GET /api/teacher/scores/rows：返回可打印的成绩表行与表头。
pub async fn teacher_rows(
    State(state): State<Arc<AppState>>,
    TeacherUser(user): TeacherUser,
    Query(params): Query<ExportParams>,
) -> ApiResult<Json<Value>> {
    let rows = state.services.score_export.rows(&user, &params.filters()).await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "studentNo": r.student_no,
                "studentName": r.student_name,
                "cohort": r.cohort,
                "departmentName": r.department_name,
                "className": r.class_name,
                "title": r.title,
                "thesisScore": r.thesis_score,
                "defenseScore": r.defense_score,
                "examScore": r.exam_score,
                "comprehensiveScore": r.comprehensive_score,
                "grade": r.grade
            })
        })
        .collect();
    Ok(Json(json!({ "headers": HEADERS, "rows": items })))
}
