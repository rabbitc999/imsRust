//! 用户侧分类文件服务。
//!
//! 学生可以把毕业论文上传到本人系统，指导教师查看所带学生的论文；
//! 教师可以上传个人简历。文件字节落在 `sys_file`，分类与归属落在 `dis_portal_file`，
//! 所有读写按入口与业务归属校验，不依赖客户端传入的所有者字段。

use crate::dissertation::{DissertationConfig, DissertationService};
use crate::files::FileService;
use crate::registry::ModelRegistry;
use ims_common::util::{format_datetime, new_id, now};
use ims_common::ApiError;
use ims_db::query::Query;
use ims_db::session::Db;
use ims_db::value::SqlValue;
use ims_security::PortalUser;
use serde_json::{json, Map, Value};
use std::sync::Arc;

// ---- 分类常量 ----
/// 学生毕业论文分类编码。
pub const CATEGORY_THESIS: &str = "THESIS";
/// 教师个人简历分类编码。
pub const CATEGORY_TEACHER_RESUME: &str = "TEACHER_RESUME";
/// 教师简历允许的扩展名，仅接受常见文档格式。
const RESUME_EXT: &[&str] = &["pdf", "doc", "docx"];
/// 学生毕业论文允许的扩展名，接受论文文档与常见源码压缩包。
const THESIS_EXT: &[&str] = &["pdf", "doc", "docx", "zip", "rar", "7z"];

/// 按分类返回允许的扩展名与中文格式说明。
fn allowed_formats(category: &str) -> (&'static [&'static str], &'static str) {
    if category == CATEGORY_TEACHER_RESUME {
        (RESUME_EXT, "教师简历仅支持 PDF、DOC、DOCX 文档")
    } else {
        (THESIS_EXT, "毕业论文仅支持 PDF、DOC、DOCX 文档或 ZIP、RAR、7Z 压缩包")
    }
}

/// 校验文件头魔数与扩展名一致，避免仅改后缀名的伪装文件入库。
fn check_signature(ext: &str, data: &[u8]) -> bool {
    match ext {
        "pdf" => data.starts_with(b"%PDF-"),
        "doc" => data.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]),
        "docx" | "zip" => data.starts_with(b"PK\x03\x04"),
        "rar" => data.starts_with(b"Rar!\x1A\x07"),
        "7z" => data.starts_with(b"7z\xBC\xAF\x27\x1C"),
        _ => false,
    }
}

/// 用户侧分类文件服务。
pub struct PortalFileService {
    db: Db,
    registry: &'static ModelRegistry,
    files: Arc<FileService>,
    dissertation: Arc<DissertationService>,
}

/// 用户侧分类文件服务的实现：按入口隔离上传与下载权限，附件归属条件在服务端强制注入。
impl PortalFileService {
    /// 构造用户侧文件服务。
    pub fn new(
        db: Db,
        registry: &'static ModelRegistry,
        files: Arc<FileService>,
        dissertation: Arc<DissertationService>,
    ) -> Self {
        Self { db, registry, files, dissertation }
    }

    /// 返回可选文件分类及其适用入口，供前端渲染上传与筛选控件。
    pub fn categories(&self, portal: &str) -> Value {
        let list = match portal {
            "student" => vec![json!({
                "code": CATEGORY_THESIS,
                "name": "毕业论文",
                "portal": "student",
                "hint": "上传本人毕业论文，指导教师可查看"
            })],
            "teacher" => vec![
                json!({
                    "code": CATEGORY_TEACHER_RESUME,
                    "name": "教师简历",
                    "portal": "teacher",
                    "hint": "上传个人简历，仅本人可管理"
                }),
                json!({
                    "code": CATEGORY_THESIS,
                    "name": "学生毕业论文",
                    "portal": "teacher",
                    "hint": "查看所带学生上传的毕业论文"
                }),
            ],
            _ => Vec::new(),
        };
        json!({ "categories": list })
    }

    /// 上传分类文件：学生仅可上传本人毕业论文，教师仅可上传个人简历。
    pub async fn upload(
        &self,
        user: &PortalUser,
        portal: &str,
        category: &str,
        name: &str,
        content_type: &str,
        data: &[u8],
    ) -> Result<Value, ApiError> {
        // ---- 入口与分类校验 ----
        self.dissertation.require_portal(user, portal)?;
        self.dissertation.check_portal_status(user, portal, false).await?;
        let category = category.trim().to_ascii_uppercase();
        let allowed = matches!(
            (portal, category.as_str()),
            ("student", CATEGORY_THESIS) | ("teacher", CATEGORY_TEACHER_RESUME)
        );
        if !allowed {
            return Err(ApiError::bad_request("当前入口不支持上传该分类文件"));
        }
        let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let (allowed, hint) = allowed_formats(&category);
        if !allowed.contains(&ext.as_str()) {
            return Err(ApiError::bad_request(hint));
        }
        if !check_signature(&ext, data) {
            return Err(ApiError::bad_request("文件内容与扩展名不符，请检查文件格式后重新上传"));
        }
        // ---- 确定业务归属 ----
        let (owner_name, paper_id) = if portal == "student" {
            let paper = self.student_paper(&user.profile_id).await?;
            let cohort = int_of(&paper, "cohort") as i32;
            let students = self.dissertation.all_rows("disStudent", 100_000).await?;
            let (closed, reason) = DissertationConfig::cohort_closed(cohort, &students);
            if closed {
                return Err(ApiError::bad_request(format!("{}，不能上传毕业论文", reason)));
            }
            (text_of(&paper, "studentName").to_string(), text_of(&paper, "id").to_string())
        } else {
            let teacher = self.dissertation.teacher_profile(&user.profile_id).await?;
            (text_of(&teacher, "name").to_string(), String::new())
        };
        // ---- 写入文件与分类记录 ----
        let stored = self.files.store_portal(&user.profile_id, name, content_type, data, true).await?;
        let meta = self.registry.require_internal("disPortalFile")?;
        let id = new_id();
        let mut row = Map::new();
        row.insert("id".into(), Value::String(id.clone()));
        row.insert("category".into(), Value::String(category.clone()));
        row.insert("ownerId".into(), Value::String(user.profile_id.clone()));
        row.insert("ownerName".into(), Value::String(owner_name.clone()));
        row.insert("paperId".into(), Value::String(paper_id.clone()));
        row.insert("fileId".into(), Value::String(stored.id.clone()));
        row.insert("fileName".into(), Value::String(stored.name.clone()));
        row.insert("contentType".into(), Value::String(stored.content_type.clone()));
        row.insert("fileSize".into(), Value::Number(stored.size.into()));
        row.insert("createdAt".into(), Value::String(format_datetime(&now())));
        let mut tx = self.db.begin().await?;
        self.db.insert(&mut tx, meta, &row).await?;
        tx.commit().await.map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(json!({
            "id": id,
            "category": category,
            "ownerName": owner_name,
            "paperId": paper_id,
            "fileName": stored.name,
            "contentType": stored.content_type,
            "fileSize": stored.size,
            "createdAt": text_of(&row, "createdAt"),
            "url": format!("/api/{}/files/{}/download", portal, id)
        }))
    }

    /// 列出当前入口有权查看的分类文件；教师查看学生论文时自动限制在本人所带学生范围。
    pub async fn list(
        &self,
        user: &PortalUser,
        portal: &str,
        category: Option<&str>,
    ) -> Result<Value, ApiError> {
        self.dissertation.require_portal(user, portal)?;
        let meta = self.registry.require_internal("disPortalFile")?;
        let mut q = Query::of(meta);
        // ---- 规范化分类并按入口与归属注入过滤条件 ----
        let cat = category.map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_uppercase);
        match (portal, cat.as_deref()) {
            ("student", None | Some(CATEGORY_THESIS)) => {
                q.where_eq("category", SqlValue::Str(CATEGORY_THESIS.to_string()));
                q.where_eq("ownerId", SqlValue::Str(user.profile_id.clone()));
            }
            ("teacher", None) => {
                q.where_eq("ownerId", SqlValue::Str(user.profile_id.clone()));
            }
            ("teacher", Some(CATEGORY_TEACHER_RESUME)) => {
                q.where_eq("category", SqlValue::Str(CATEGORY_TEACHER_RESUME.to_string()));
                q.where_eq("ownerId", SqlValue::Str(user.profile_id.clone()));
            }
            ("teacher", Some(CATEGORY_THESIS)) => {
                let owned = self.dissertation.owned_paper_ids(user, "teacher").await?;
                if owned.is_empty() {
                    return Ok(json!({ "items": [] }));
                }
                q.where_eq("category", SqlValue::Str(CATEGORY_THESIS.to_string()));
                q.in_values("paperId", owned.into_iter().map(SqlValue::Str).collect());
            }
            _ => return Err(ApiError::bad_request("不支持的文件分类")),
        }
        // ---- 按创建时间倒序查询并组装文件项 ----
        q.order_by("createdAt", true);
        let rows = self.db.select_all(&q).await?;
        let items: Vec<Value> = rows.into_iter().map(|row| json!({
            "id": text_of(&row, "id"),
            "category": text_of(&row, "category"),
            "ownerId": text_of(&row, "ownerId"),
            "ownerName": text_of(&row, "ownerName"),
            "paperId": text_of(&row, "paperId"),
            "fileName": text_of(&row, "fileName"),
            "contentType": text_of(&row, "contentType"),
            "fileSize": int_of(&row, "fileSize"),
            "createdAt": text_of(&row, "createdAt"),
            "url": format!("/api/{}/files/{}/download", portal, text_of(&row, "id")),
        })).collect();
        Ok(json!({ "items": items }))
    }

    /// 按分类归属校验后读取文件内容，返回字节、MIME 与原始文件名。
    pub async fn download(
        &self,
        user: &PortalUser,
        portal: &str,
        id: &str,
    ) -> Result<(Vec<u8>, String, String), ApiError> {
        let row = self.authorized_row(user, portal, id).await?;
        self.files.read_for_portal(text_of(&row, "fileId")).await
    }

    /// 删除本人上传的文件；教师只能删除自己的简历，不能删除学生论文。
    pub async fn delete(
        &self,
        user: &PortalUser,
        portal: &str,
        id: &str,
    ) -> Result<(), ApiError> {
        let row = self.authorized_row(user, portal, id).await?;
        let category = text_of(&row, "category");
        if !(portal == "student" && category == CATEGORY_THESIS)
            && !(portal == "teacher" && category == CATEGORY_TEACHER_RESUME)
        {
            return Err(ApiError::forbidden("只能删除本人上传的文件"));
        }
        let file_meta = self.registry.require_internal("sysFile")?;
        let meta = self.registry.require_internal("disPortalFile")?;
        let mut tx = self.db.begin().await?;
        self.db.delete_by_id(&mut tx, meta, id).await?;
        self.db.delete_by_id(&mut tx, file_meta, text_of(&row, "fileId")).await?;
        tx.commit().await.map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(())
    }

    /// 校验文件访问归属：学生按本人论文，教师按所带学生论文或本人简历。
    async fn authorized_row(
        &self,
        user: &PortalUser,
        portal: &str,
        id: &str,
    ) -> Result<Map<String, Value>, ApiError> {
        self.dissertation.require_portal(user, portal)?;
        let meta = self.registry.require_internal("disPortalFile")?;
        let row = self.db.find_by_id(meta, id).await?
            .ok_or_else(|| ApiError::not_found("文件不存在或无权查看"))?;
        let category = text_of(&row, "category");
        let permitted = match (portal, category) {
            ("student", CATEGORY_THESIS) => text_of(&row, "ownerId") == user.profile_id,
            ("teacher", CATEGORY_TEACHER_RESUME) => text_of(&row, "ownerId") == user.profile_id,
            ("teacher", CATEGORY_THESIS) => {
                let owned = self.dissertation.owned_paper_ids(user, "teacher").await?;
                owned.iter().any(|p| p == text_of(&row, "paperId"))
            }
            _ => false,
        };
        if !permitted {
            return Err(ApiError::not_found("文件不存在或无权查看"));
        }
        Ok(row)
    }

    /// 按学生档案编号解析本人论文，论文不存在时提示先完成选题。
    async fn student_paper(&self, student_id: &str) -> Result<Map<String, Value>, ApiError> {
        let meta = self.registry.require_internal("disPaper")?;
        let mut q = Query::of(meta);
        q.where_eq("studentId", SqlValue::Str(student_id.to_string()));
        self.db.select_all(&q).await?.into_iter().next()
            .ok_or_else(|| ApiError::bad_request("尚未找到本人的毕业论文记录"))
    }
}

// ---- 通用字段读取 ----
/// 按字段名读取字符串值，缺失时返回空串。
fn text_of<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

/// 按字段名读取整数值，缺失或类型不符时返回 0。
fn int_of(row: &Map<String, Value>, key: &str) -> i64 {
    row.get(key).and_then(Value::as_i64).unwrap_or(0)
}
