//! 文件存储、头像与业务附件：文件内容整体入库，公开裸地址仅用于非私有图片。

use base64::Engine;
use crate::audit::AuditService;
use crate::crud::CrudService;
use crate::registry::ModelRegistry;
use ims_common::util::{format_datetime, new_id, now};
use ims_common::ApiError;
use ims_db::dialect_manager::dialect_impl;
use ims_db::query::{Query, SqlStatement};
use ims_db::session::Db;
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::LoginUser;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// 文件大小上限：10MB。
pub const MAX_FILE_SIZE: usize = 10 * 1024 * 1024;
/// 头像上限：5MB。
pub const MAX_AVATAR_SIZE: usize = 5 * 1024 * 1024;

/// 文件服务。
pub struct FileService {
    db: Db,
    registry: &'static ModelRegistry,
    audit: AuditService,
    crud: Arc<CrudService>,
}

/// 上传结果，直接给前端 IMAGE 字段使用。
pub struct StoredFile {
    /// 落库后生成的文件主键，供后续下载或关联引用。
    pub id: String,
    /// 清洗后的原始文件名，用于展示与下载响应头。
    pub name: String,
    /// 文件 MIME 类型，空值时按二进制流处理。
    pub content_type: String,
    /// 文件字节数，受 10MB 上传上限约束。
    pub size: i64,
    /// 供前端使用的访问地址，私有文件走权限下载，非私有图片走公开裸地址。
    pub url: String,
}

/// 文件服务实现：内容整体入库，公开读取与权限下载分离。
impl FileService {
/// 构造文件服务。
    pub fn new(db: Db, registry: &'static ModelRegistry, audit: AuditService, crud: Arc<CrudService>) -> Self {
        Self { db, registry, audit, crud }
    }

    /// 上传文件；`chat_private` 为 true 时仅上传者可下载。
    pub async fn upload(
        &self,
        user: &LoginUser,
        name: &str,
        content_type: &str,
        data: &[u8],
        chat_private: bool,
        ip: &str,
    ) -> Result<StoredFile, ApiError> {
        // ---- 私有文件仅允许具备 ai:use 权限的用户上传 ----
        if chat_private && !user.has("ai:use") {
            return Err(ApiError::forbidden("没有使用智能助手的权限"));
        }
        self.store(user, name, content_type, data, chat_private, ip).await
    }

    /// 统一文件落库入口，供业务附件与助手生成文件复用。
    pub async fn store(
        &self,
        user: &LoginUser,
        name: &str,
        content_type: &str,
        data: &[u8],
        chat_private: bool,
        ip: &str,
    ) -> Result<StoredFile, ApiError> {
        let stored = self.store_portal(&user.id, name, content_type, data, chat_private).await?;
        let mut tx = self.db.begin().await?;
        self.audit.record_tx(&mut tx, Some(user), "上传", "文件", Some(&stored.id), &stored.name, 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(stored)
    }

    /// 用户侧文件落库入口，以档案编号作为创建者，统一执行 10MB 上限与文件名清洗。
    pub async fn store_portal(
        &self,
        create_by: &str,
        name: &str,
        content_type: &str,
        data: &[u8],
        chat_private: bool,
    ) -> Result<StoredFile, ApiError> {
        // ---- 校验非空与 10MB 上限 ----
        if data.is_empty() {
            return Err(ApiError::bad_request("请选择要上传的文件"));
        }
        if data.len() > MAX_FILE_SIZE {
            return Err(ApiError::bad_request("文件超过 10MB 上限"));
        }
        // ---- 清洗文件名并编码二进制内容 ----
        let meta = self.registry.require_internal("sysFile")?;
        let id = new_id();
        let safe_name = sanitize_name(name);
        let content_type = if content_type.trim().is_empty() { "application/octet-stream" } else { content_type };
        let mut row = Map::new();
        row.insert("id".into(), Value::String(id.clone()));
        row.insert("name".into(), Value::String(safe_name.clone()));
        row.insert("contentType".into(), Value::String(content_type.to_string()));
        row.insert("size".into(), Value::Number((data.len() as i64).into()));
        row.insert("data".into(), Value::String(base64::engine::general_purpose::STANDARD.encode(data)));
        row.insert("createBy".into(), Value::String(create_by.to_string()));
        row.insert("chatPrivate".into(), Value::Bool(chat_private));
        row.insert("createdAt".into(), Value::String(format_datetime(&now())));
        let mut tx = self.db.begin().await?;
        self.db.insert(&mut tx, meta, &row).await?;
        tx.commit().await.map_err(internal)?;
        let url = format!("/api/files/{}/{}", id, if chat_private { "download" } else { "raw" });
        Ok(StoredFile { id, name: safe_name, content_type: content_type.to_string(), size: data.len() as i64, url })
    }

    /// 按文件编号读取字节内容，归属与分类权限由调用方校验。
    pub async fn read_for_portal(&self, id: &str) -> Result<(Vec<u8>, String, String), ApiError> {
        let file = self.require_file(id).await?;
        let data = self.read_bytes(id).await?.ok_or_else(|| ApiError::not_found("文件不存在或已被删除"))?;
        Ok((data, file.content_type, file.name))
    }

    /// 公开内联读取：私有文件返回 404，内容不可变可缓存一天。
    pub async fn raw(&self, id: &str) -> Result<(Vec<u8>, String, String), ApiError> {
        // ---- 私有文件不提供公开裸地址 ----
        let file = self.require_file(id).await?;
        if file.chat_private {
            return Err(ApiError::not_found("文件不存在"));
        }
        let data = self.read_bytes(id).await?.ok_or_else(|| ApiError::not_found("文件不存在或已被删除"))?;
        Ok((data, file.content_type, file.name))
    }

    /// 登录下载：私有附件只允许上传者下载。
    pub async fn download(&self, user: &LoginUser, id: &str) -> Result<(Vec<u8>, String, String), ApiError> {
        // ---- 私有文件仅上传者可下载，越权统一返回 404 ----
        let file = self.require_file(id).await?;
        if file.chat_private && file.create_by.as_deref() != Some(user.id.as_str()) {
            return Err(ApiError::not_found("文件不存在"));
        }
        let data = self.read_bytes(id).await?.ok_or_else(|| ApiError::not_found("文件不存在或已被删除"))?;
        Ok((data, file.content_type, file.name))
    }

    /// 仅上传者本人或管理员可删除，仍关联业务记录时拒绝。
    pub async fn delete(&self, user: &LoginUser, id: &str, ip: &str) -> Result<(), ApiError> {
        // ---- 仅上传者或管理员可删除 ----
        let file = self.require_file(id).await?;
        if !user.is_admin_level() && file.create_by.as_deref() != Some(user.id.as_str()) {
            return Err(ApiError::forbidden("只能删除自己上传的文件"));
        }
        let Some(link_meta) = self.registry.get("recordAttachment") else {
            return Err(ApiError::conflict("请先解除该文件的业务记录关联"));
        };
        // ---- 仍被业务记录引用时禁止删除 ----
        let mut q = Query::of(link_meta);
        q.where_eq("fileId", SqlValue::Str(id.to_string()));
        if self.db.count(&q).await? > 0 {
            return Err(ApiError::conflict("请先解除该文件的业务记录关联"));
        }
        // ---- 删除文件行并写审计 ----
        let mut tx = self.db.begin().await?;
        self.db.delete_by_id(&mut tx, self.registry.require_internal("sysFile")?, id).await?;
        self.audit.record_tx(&mut tx, Some(user), "删除", "文件", Some(id), &file.name, 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// 校验当前用户是否拥有某私有对话附件。
    pub async fn chat_attachment(&self, user: &LoginUser, id: &str) -> Result<(), ApiError> {
        let file = self.require_file(id).await?;
        if !file.chat_private || file.create_by.as_deref() != Some(user.id.as_str()) {
            return Err(ApiError::not_found("附件不存在"));
        }
        Ok(())
    }

    /// 上传个人头像，仅允许图片类型且 ≤5MB，返回可直接写入用户行的地址。
    pub async fn upload_avatar(
        &self,
        user: &LoginUser,
        name: &str,
        content_type: &str,
        data: &[u8],
        ip: &str,
    ) -> Result<String, ApiError> {
        // ---- 头像仅接受图片类型且不超过 5MB ----
        if !content_type.starts_with("image/") {
            return Err(ApiError::bad_request("只能上传图片作为头像"));
        }
        if data.is_empty() || data.len() > MAX_AVATAR_SIZE {
            return Err(ApiError::bad_request("头像不能超过 5MB"));
        }
        let stored = self.store(user, name, content_type, data, false, ip).await?;
        let url = format!("/api/files/{}/raw", stored.id);
        let mut body = Map::new();
        body.insert("avatar".into(), Value::String(url.clone()));
        // ---- 写回用户头像地址并记审计 ----
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.registry.require_internal("user")?, &user.id, &body).await?;
        self.audit.record_tx(&mut tx, Some(user), "修改", "用户", Some(&user.id), "更新头像", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(url)
    }

    /// 清空头像引用，不删文件记录。
    pub async fn clear_avatar(&self, user: &LoginUser, ip: &str) -> Result<(), ApiError> {
        let mut body = Map::new();
        body.insert("avatar".into(), Value::String(String::new()));
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.registry.require_internal("user")?, &user.id, &body).await?;
        self.audit.record_tx(&mut tx, Some(user), "修改", "用户", Some(&user.id), "清空头像", 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// 读取业务记录附件列表，仅持有记录权限者可访问。
    pub async fn record_attachments(
        &self,
        user: &LoginUser,
        model: &str,
        record_id: &str,
    ) -> Result<Vec<Value>, ApiError> {
        // ---- 仅允许 ticket 与 asset 两种业务记录 ----
        self.crud.require_editable_record(user, model, record_id).await?;
        let link_meta = self.registry.require_internal("recordAttachment")?;
        let column = match model {
            "ticket" => "ticketId",
            "asset" => "assetId",
            _ => return Err(ApiError::not_found("未知模型")),
        };
        // ---- 关联行与文件元数据逐一拼装 ----
        let mut q = Query::of(link_meta);
        q.where_eq(column, SqlValue::Str(record_id.to_string()));
        q.order_by("createdAt", true);
        let mut out = Vec::new();
        for row in self.db.select_all(&q).await? {
            let Some(file_id) = row.get("fileId").and_then(Value::as_str) else { continue };
            let Some(file) = self.registry.get("sysFile") else { continue };
            let mut fq = Query::of(file);
            fq.where_eq("id", SqlValue::Str(file_id.to_string()));
            if let Some(f) = self.db.select_all(&fq).await?.first() {
                out.push(serde_json::json!({
                    "id": row.get("id"),
                    "fileId": file_id,
                    "name": f.get("name"),
                    "contentType": f.get("contentType"),
                    "size": f.get("size"),
                    "url": format!("/api/files/{}/download", file_id)
                }));
            }
        }
        Ok(out)
    }

    /// 上传并关联业务附件，字段更新与关联写入同一事务。
    #[allow(clippy::too_many_arguments)]
    pub async fn attach_record(
        &self,
        user: &LoginUser,
        model: &str,
        record_id: &str,
        name: &str,
        content_type: &str,
        data: &[u8],
        values: Option<&Map<String, Value>>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        // ---- 复用记录编辑权限与文件大小校验 ----
        self.crud.require_editable_record(user, model, record_id).await?;
        if data.len() > MAX_FILE_SIZE || data.is_empty() {
            return Err(ApiError::bad_request("请选择不超过 10MB 的非空文件"));
        }
        let file_meta = self.registry.require_internal("sysFile")?;
        let link_meta = self.registry.require_internal("recordAttachment")?;
        let file_id = new_id();
        let safe_name = sanitize_name(name);
        // ---- 组装文件行与关联行 ----
        let mut file_row = Map::new();
        file_row.insert("id".into(), Value::String(file_id.clone()));
        file_row.insert("name".into(), Value::String(safe_name.clone()));
        file_row.insert("contentType".into(), Value::String(content_type.to_string()));
        file_row.insert("size".into(), Value::Number((data.len() as i64).into()));
        file_row.insert("data".into(), Value::String(base64::engine::general_purpose::STANDARD.encode(data)));
        file_row.insert("createBy".into(), Value::String(user.id.clone()));
        file_row.insert("chatPrivate".into(), Value::Bool(false));
        file_row.insert("createdAt".into(), Value::String(format_datetime(&now())));
        let mut link = Map::new();
        link.insert("id".into(), Value::String(new_id()));
        link.insert("fileId".into(), Value::String(file_id.clone()));
        match model {
            "ticket" => { link.insert("ticketId".into(), Value::String(record_id.to_string())); }
            "asset" => { link.insert("assetId".into(), Value::String(record_id.to_string())); }
            _ => return Err(ApiError::not_found("未知模型")),
        }
        link.insert("createdAt".into(), Value::String(format_datetime(&now())));
        // ---- 文件、关联、可选字段更新与审计同事务提交 ----
        let mut tx = self.db.begin().await?;
        self.db.insert(&mut tx, file_meta, &file_row).await?;
        self.db.insert(&mut tx, link_meta, &link).await?;
        if let Some(values) = values.filter(|v| !v.is_empty()) {
            self.db.update(&mut tx, self.registry.require_internal(model)?, record_id, values).await?;
        }
        self.audit.record_tx(&mut tx, Some(user), "上传", "业务附件", Some(record_id), &safe_name, 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(serde_json::json!({
            "id": link.get("id"),
            "fileId": file_id,
            "name": safe_name,
            "contentType": content_type,
            "size": data.len(),
            "url": format!("/api/files/{}/download", file_id)
        }))
    }

    /// 解除附件与业务记录的关联。
    pub async fn detach_record(&self, user: &LoginUser, model: &str, attachment_id: &str, ip: &str) -> Result<(), ApiError> {
        // ---- 反查关联所属记录后再校验编辑权限 ----
        let link_meta = self.registry.require_internal("recordAttachment")?;
        let row = self.db.find_by_id(link_meta, attachment_id).await?
            .ok_or_else(|| ApiError::not_found("附件不存在"))?;
        let column = match model {
            "ticket" => "ticketId",
            "asset" => "assetId",
            _ => return Err(ApiError::not_found("未知模型")),
        };
        let record_id = row.get(column).and_then(Value::as_str)
            .ok_or_else(|| ApiError::not_found("附件不存在"))?;
        self.crud.require_editable_record(user, model, record_id).await?;
        let mut tx = self.db.begin().await?;
        self.db.delete_by_id(&mut tx, link_meta, attachment_id).await?;
        self.audit.record_tx(&mut tx, Some(user), "删除", "业务附件", Some(record_id), attachment_id, 0, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// 下载已关联的业务附件，先按业务记录权限校验。
    pub async fn download_record_attachment(
        &self,
        user: &LoginUser,
        model: &str,
        attachment_id: &str,
    ) -> Result<(Vec<u8>, String, String), ApiError> {
        // ---- 反查关联所属记录后校验可见性 ----
        let link_meta = self.registry.require_internal("recordAttachment")?;
        let row = self.db.find_by_id(link_meta, attachment_id).await?
            .ok_or_else(|| ApiError::not_found("附件不存在"))?;
        let column = match model {
            "ticket" => "ticketId",
            "asset" => "assetId",
            _ => return Err(ApiError::not_found("未知模型")),
        };
        let record_id = row.get(column).and_then(Value::as_str)
            .ok_or_else(|| ApiError::not_found("附件不存在"))?;
        self.crud.require_visible_row(user, model, record_id).await?;
        let file_id = row.get("fileId").and_then(Value::as_str)
            .ok_or_else(|| ApiError::not_found("附件不存在"))?;
        self.download(user, file_id).await
    }

    /// 读取文件元数据，失败时统一返回 404。
    async fn require_file(&self, id: &str) -> Result<FileRecord, ApiError> {
        let meta = self.registry.require_internal("sysFile")?;
        let row = self.db.find_by_id(meta, id).await?
            .ok_or_else(|| ApiError::not_found("文件不存在或已被删除"))?;
        Ok(FileRecord {
            chat_private: row.get("chatPrivate").and_then(Value::as_bool).unwrap_or(false),
            create_by: row.get("createBy").and_then(Value::as_str).map(str::to_string),
            content_type: row.get("contentType").and_then(Value::as_str).unwrap_or("application/octet-stream").to_string(),
            name: row.get("name").and_then(Value::as_str).unwrap_or("未命名文件").to_string(),
        })
    }

    /// 直接按列读取 BYTEA 内容，避免把大字段序列化进通用行数据。
    async fn read_bytes(&self, id: &str) -> Result<Option<Vec<u8>>, ApiError> {
        let meta = self.registry.require_internal("sysFile")?;
        let data_col = meta.field("data").ok_or_else(|| ApiError::internal("文件数据字段缺失"))?.column;
        let id_col = meta.id_column();
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        let where_clause = format!(
            "{} = {}",
            impl_.quote(id_col),
            impl_.placeholder(1)
        );
        let sql = sql::render(
            dialect,
            "select_rows",
            &json!({
                "columns": impl_.quote(data_col),
                "from": impl_.quote(meta.table),
                "joins": Vec::<String>::new(),
                "where": where_clause,
            }),
        )?;
        let stmt = SqlStatement {
            sql,
            params: vec![SqlValue::Str(id.to_string())],
        };
        for row in self.db.query(&stmt).await? {
            if let Some(SqlValue::Bytes(bytes)) = row.first() {
                return Ok(Some(bytes.clone()));
            }
        }
        Ok(None)
    }
}

/// 文件元数据子集，供权限判定与响应头使用。
struct FileRecord {
    chat_private: bool,
    create_by: Option<String>,
    content_type: String,
    name: String,
}

/// 清洗原始文件名，去掉路径与换行控制字符，避免响应头注入。
fn sanitize_name(original: &str) -> String {
    if original.trim().is_empty() {
        return "未命名文件".to_string();
    }
    let base = original.rsplit(['/', '\\']).next().unwrap_or(original);
    let cleaned: String = base.chars().filter(|c| !matches!(c, '\r' | '\n' | '\t')).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "未命名文件".to_string();
    }
    if trimmed.chars().count() > 200 {
        trimmed.chars().skip(trimmed.chars().count() - 200).collect()
    } else {
        trimmed.to_string()
    }
}

/// 将数据库错误包装为不泄露细节的内部错误。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ims_common::Status::Internal,
        format!("服务暂时不可用：{}", ims_common::util::redact(&err.to_string())),
    )
}
