//! 教师端学生成绩导出服务。
//!
//! 按指导教师所带学生范围生成成绩表，支持 Excel（.xlsx）与 Word（.docx）两种格式；
//! 成绩行由服务端按论文归属强制过滤，不接收客户端传入的成绩或教师编号。

use crate::dissertation::DissertationService;
use crate::registry::ModelRegistry;
use ims_common::util::now;
use ims_common::ApiError;
use ims_db::query::Query;
use ims_db::session::Db;
use ims_security::PortalUser;
use rust_xlsxwriter::{Format, Workbook};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

// ---- 成绩表列定义 ----
/// 成绩表表头，导出文件与打印视图共用同一组列。
pub const HEADERS: &[&str] = &[
    "学号", "姓名", "届别", "院系", "班级", "论文题目", "论文分", "答辩分", "考试分", "总评", "等级",
];

/// 一行学生成绩，字段均已按数据库真实记录归一。
#[derive(Debug, Clone)]
pub struct ScoreRow {
    /// 学生学号。
    pub student_no: String,
    /// 学生姓名。
    pub student_name: String,
    /// 毕业届别。
    pub cohort: String,
    /// 所属院系名称。
    pub department_name: String,
    /// 所属班级名称。
    pub class_name: String,
    /// 论文题目。
    pub title: String,
    /// 论文成绩。
    pub thesis_score: String,
    /// 答辩成绩。
    pub defense_score: String,
    /// 考试标注成绩。
    pub exam_score: String,
    /// 总评成绩。
    pub comprehensive_score: String,
    /// 成绩等级。
    pub grade: String,
}

/// 成绩导出行的列取值适配，列下标与 `HEADERS` 顺序一一对应，越界返回空串。
impl ScoreRow {
    /// 按列下标返回用于导出的文本值。
    pub fn cell(&self, col: usize) -> &str {
        match col {
            0 => &self.student_no,
            1 => &self.student_name,
            2 => &self.cohort,
            3 => &self.department_name,
            4 => &self.class_name,
            5 => &self.title,
            6 => &self.thesis_score,
            7 => &self.defense_score,
            8 => &self.exam_score,
            9 => &self.comprehensive_score,
            10 => &self.grade,
            _ => "",
        }
    }
}

/// 教师端成绩导出服务。
pub struct ScoreExportService {
    db: Db,
    registry: &'static ModelRegistry,
    dissertation: Arc<DissertationService>,
}

/// 教师端成绩导出服务实现：先校验教师身份与所带论文范围，再按参数筛选并生成文件。
impl ScoreExportService {
    /// 构造成绩导出服务。
    pub fn new(db: Db, registry: &'static ModelRegistry, dissertation: Arc<DissertationService>) -> Self {
        Self { db, registry, dissertation }
    }

    /// 查询当前教师有权查看的成绩行，可按届别、院系与关键词筛选。
    pub async fn rows(
        &self,
        user: &PortalUser,
        params: &BTreeMap<String, String>,
    ) -> Result<Vec<ScoreRow>, ApiError> {
        self.dissertation.require_portal(user, "teacher")?;
        let owned = self.dissertation.owned_paper_ids(user, "teacher").await?;
        if owned.is_empty() {
            return Ok(Vec::new());
        }
        let allowed: BTreeSet<String> = owned.into_iter().collect();
        // ---- 加载论文、学生、成绩、院系与班级字典 ----
        let papers = self.all_rows("disPaper").await?;
        let students = self.all_rows("disStudent").await?;
        let scores = self.all_rows("disScore").await?;
        let departments = self.all_rows("disDepartment").await?;
        let classes = self.all_rows("disClass").await?;
        let student_map: BTreeMap<String, &Map<String, Value>> = students
            .iter()
            .map(|r| (text_of(r, "id").to_string(), r))
            .collect();
        let score_map: BTreeMap<String, &Map<String, Value>> = scores
            .iter()
            .map(|r| (text_of(r, "paperId").to_string(), r))
            .collect();
        let dept_map: BTreeMap<String, &str> = departments
            .iter()
            .map(|r| (text_of(r, "id").to_string(), text_of(r, "name")))
            .collect();
        let class_map: BTreeMap<String, &str> = classes
            .iter()
            .map(|r| (text_of(r, "id").to_string(), text_of(r, "name")))
            .collect();
        let cohort_filter = params.get("cohort").map(|v| v.trim()).filter(|v| !v.is_empty());
        let dept_filter = params.get("departmentId").map(|v| v.trim()).filter(|v| !v.is_empty());
        let keyword = params.get("keyword").map(|v| v.trim().to_ascii_lowercase()).filter(|v| !v.is_empty());
        // ---- 按教师可见论文与筛选条件汇总成绩行 ----
        let mut rows = Vec::new();
        for paper in &papers {
            let paper_id = text_of(paper, "id");
            if !allowed.contains(paper_id) {
                continue;
            }
            if let Some(value) = cohort_filter {
                if text_of(paper, "cohort") != value {
                    continue;
                }
            }
            if let Some(value) = dept_filter {
                if text_of(paper, "departmentId") != value {
                    continue;
                }
            }
            let student = student_map.get(text_of(paper, "studentId")).copied();
            let score = score_map.get(paper_id).copied();
            let student_no = student.map(|r| text_of(r, "studentNo")).unwrap_or("");
            let student_name = student.map(|r| text_of(r, "name")).unwrap_or("");
            let title = text_of(paper, "title");
            if let Some(ref kw) = keyword {
                if !(student_no.to_ascii_lowercase().contains(kw)
                    || student_name.to_ascii_lowercase().contains(kw)
                    || title.to_ascii_lowercase().contains(kw))
                {
                    continue;
                }
            }
            rows.push(ScoreRow {
                student_no: student_no.to_string(),
                student_name: student_name.to_string(),
                cohort: text_of(paper, "cohort").to_string(),
                department_name: dept_map.get(text_of(paper, "departmentId")).copied().unwrap_or("").to_string(),
                class_name: student
                    .and_then(|r| class_map.get(text_of(r, "classId")).copied())
                    .unwrap_or("")
                    .to_string(),
                title: title.to_string(),
                thesis_score: score.map(|r| text_of(r, "thesisScore")).unwrap_or("0").to_string(),
                defense_score: score.map(|r| text_of(r, "defenseScore")).unwrap_or("0").to_string(),
                exam_score: score.map(|r| text_of(r, "examScore")).unwrap_or("0").to_string(),
                comprehensive_score: score
                    .map(|r| text_of(r, "comprehensiveScore"))
                    .unwrap_or("0")
                    .to_string(),
                grade: score.map(|r| text_of(r, "grade")).unwrap_or("").to_string(),
            });
        }
        // ---- 按届别降序、学号升序输出稳定顺序 ----
        rows.sort_by(|a, b| b.cohort.cmp(&a.cohort).then_with(|| a.student_no.cmp(&b.student_no)));
        Ok(rows)
    }

    /// 按指定格式生成成绩文件，返回字节、MIME 类型与带日期的文件名。
    pub async fn export(
        &self,
        user: &PortalUser,
        format: &str,
        params: &BTreeMap<String, String>,
    ) -> Result<(Vec<u8>, String, String), ApiError> {
        let rows = self.rows(user, params).await?;
        let stamp = now().format("%Y%m%d").to_string();
        let teacher = self.dissertation.teacher_profile(&user.profile_id).await?;
        let owner = text_of(&teacher, "name");
        match format.trim().to_ascii_lowercase().as_str() {
            "xlsx" | "excel" => Ok((
                render_xlsx(&rows, owner)?,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string(),
                format!("学生成绩表_{}_{}.xlsx", owner, stamp),
            )),
            "docx" | "word" => {
                let table: Vec<Vec<String>> = rows
                    .iter()
                    .map(|r| (0..HEADERS.len()).map(|col| r.cell(col).to_string()).collect())
                    .collect();
                Ok((
                    crate::docx::render_table_document(
                        &format!("学生成绩表（{}）", owner),
                        &format!("共 {} 条记录", rows.len()),
                        HEADERS,
                        &table,
                    )?,
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document".to_string(),
                    format!("学生成绩表_{}_{}.docx", owner, stamp),
                ))
            }
            _ => Err(ApiError::bad_request("仅支持导出 Excel 或 Word 成绩表")),
        }
    }

    /// 按元数据读取内部表全部行，限制在最大扫描范围内。
    async fn all_rows(&self, key: &str) -> Result<Vec<Map<String, Value>>, ApiError> {
        let meta = self.registry.require_internal(key)?;
        let mut q = Query::of(meta);
        q.limit = Some(100_000);
        self.db.select_all(&q).await
    }
}

// ---- 表格与文档生成 ----
/// 读取指定字段的字符串值，缺失时返回空串。
fn text_of<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

/// 把成绩行渲染为 Excel 工作簿字节流，成绩列以数值写入便于汇总。
fn render_xlsx(rows: &[ScoreRow], owner: &str) -> Result<Vec<u8>, ApiError> {
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("学生成绩").map_err(xlsx_err)?;
    let head = Format::new().set_bold().set_background_color("#EEF2FF");
    ws.write_string_with_format(0, 0, format!("学生成绩表（{}）", owner), &head.clone()).map_err(xlsx_err)?;
    for (col, title) in HEADERS.iter().enumerate() {
        ws.write_string_with_format(1, col as u16, *title, &head.clone()).map_err(xlsx_err)?;
    }
    let plain = Format::new();
    for (index, row) in rows.iter().enumerate() {
        for (col, _) in HEADERS.iter().enumerate() {
            let value = row.cell(col);
            let r = (index + 2) as u32;
            let c = col as u16;
            if (6..=9).contains(&col) {
                if let Ok(num) = value.parse::<f64>() {
                    ws.write_number_with_format(r, c, num, &plain.clone()).map_err(xlsx_err)?;
                    continue;
                }
            }
            ws.write_string_with_format(r, c, value, &plain.clone()).map_err(xlsx_err)?;
        }
    }
    for (col, width) in [12, 10, 8, 18, 20, 48, 10, 10, 10, 10, 8].iter().enumerate() {
        ws.set_column_width(col as u16, *width).map_err(xlsx_err)?;
    }
    wb.save_to_buffer().map_err(xlsx_err)
}

/// 将 Excel 生成错误转换为中文业务错误。
fn xlsx_err<E: std::fmt::Display>(err: E) -> ApiError {
    ApiError::internal(format!("生成成绩表失败：{}", err))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一行测试成绩，用于验证导出内容与中文编码。
    fn sample_row() -> ScoreRow {
        ScoreRow {
            student_no: "2242151202".into(),
            student_name: "示例学生".into(),
            cohort: "2026".into(),
            department_name: "人工智能学院".into(),
            class_name: "22计科本1班".into(),
            title: "基于STM32和边缘视觉的智能小车设计与实现".into(),
            thesis_score: "88".into(),
            defense_score: "90".into(),
            exam_score: "85".into(),
            comprehensive_score: "89".into(),
            grade: "良好".into(),
        }
    }

    /// 验证 Excel 与 Word 导出均为有效 Office 文档并包含中文成绩内容。
    #[test]
    fn render_excel_and_word_documents() {
        let rows = vec![sample_row()];
        let xlsx = render_xlsx(&rows, "测试教师").expect("生成 Excel 失败");
        let docx = crate::docx::render_table_document("学生成绩表", "共 1 条记录", HEADERS, &[vec!["2242151202".into(), "示例学生".into(), "2026".into(), "人工智能学院".into(), "22计科本1班".into(), rows[0].title.clone(), "88".into(), "90".into(), "85".into(), "89".into(), "良好".into()]]).expect("生成 Word 失败");
        assert!(xlsx.starts_with(b"PK"));
        assert!(docx.starts_with(b"PK"));
        let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let _ = std::fs::write(out.join("sample_scores.xlsx"), &xlsx);
        let _ = std::fs::write(out.join("sample_scores.docx"), &docx);
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(docx)).expect("Word 文档不是有效压缩包");
        let mut xml = String::new();
        use std::io::Read;
        zip.by_name("word/document.xml").expect("缺少正文").read_to_string(&mut xml).expect("读取正文失败");
        assert!(xml.contains("示例学生"));
        assert!(xml.contains("学生成绩表"));
    }
}
