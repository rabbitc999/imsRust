//! 通用导入导出：复用列表权限与字段可见性，逐行走完整新增流程。

use crate::crud::CrudService;
use crate::tabular::{TabularFormat, MAX_ROWS};
use ims_common::meta::{FieldType, ModelMeta};
use ims_common::ApiError;
use ims_security::LoginUser;
use serde_json::{Map, Value};
use std::sync::Arc;

/// 表格导入导出服务。
pub struct TransferService {
    crud: Arc<CrudService>,
}

/// 导入导出实现：复用列表权限与逐行新增流程。
impl TransferService {
/// 构造导入导出服务，复用通用 CRUD。
    pub fn new(crud: Arc<CrudService>) -> Self {
        Self { crud }
    }

    /// 导出可见列或生成空导入模板，表头使用字段名。
    pub async fn export_table(
        &self,
        user: &LoginUser,
        key: &str,
        params: &std::collections::BTreeMap<String, String>,
        format: TabularFormat,
        template: bool,
        _ip: &str,
    ) -> Result<Vec<u8>, ApiError> {
        // ---- 模板要求编辑权限，导出要求查看权限 ----
        let meta = self.crud.registry().require(key)?;
        if !self.crud.meta_service().can_view(user, meta, key) {
            return Err(ApiError::forbidden(format!("没有查看「{}」的权限", meta.name)));
        }
        if template && !self.crud.meta_service().can_edit(user, meta, key) {
            return Err(ApiError::forbidden(format!("没有编辑「{}」的权限", meta.name)));
        }
        // ---- 模板列取可导入列，导出列取可读列 ----
        let headers: Vec<String> = if template {
            let mut names: Vec<String> = import_columns(user, meta).iter().map(|f| f.name.to_string()).collect();
            if key == "user" {
                names.push("password".to_string());
            }
            names
        } else {
            meta.column_fields()
                .iter()
                .filter(|f| self.crud.meta_service().can_read_field(user, f))
                .filter(|f| f.rust != ims_common::RustType::Bytes)
                .map(|f| f.name.to_string())
                .collect()
        };
        // ---- 仅导出时查询数据，并限制在 MAX_ROWS 内 ----
        let mut rows: Vec<Vec<String>> = Vec::new();
        if !template {
            let mut query = self.crud.build_query(user, meta, params).await?;
            query.limit = Some((MAX_ROWS + 1) as i64);
            query.offset = Some(0);
            let found = self.crud.db().select_all(&query).await?;
            if found.len() > MAX_ROWS {
                return Err(ApiError::bad_request(format!(
                    "一次最多导出 {} 条记录，请缩小筛选范围",
                    MAX_ROWS
                )));
            }
            for raw in found {
                let row = self.crud.to_row(user, meta, &raw).await?;
                rows.push(
                    headers
                        .iter()
                        .map(|name| match row.get(name) {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Null) | None => String::new(),
                            Some(other) => other.to_string(),
                        })
                        .collect(),
                );
            }
        }
        format.write(&headers, &rows)
    }

    /// 逐行导入，任何一行失败都会回滚本批次已创建的记录。
    pub async fn import_table(
        &self,
        user: &LoginUser,
        key: &str,
        data: &[u8],
        format: TabularFormat,
        ip: &str,
    ) -> Result<i64, ApiError> {
        let meta = self.crud.registry().require(key)?;
        if !self.crud.meta_service().can_edit(user, meta, key) {
            return Err(ApiError::forbidden(format!("没有编辑「{}」的权限", meta.name)));
        }
        let table = format.read(data)?;
        let headers = table.first().ok_or_else(|| ApiError::bad_request("文件缺少表头"))?;
        // ---- 解析表头并校验字段可导入且不重复 ----
        let allowed = import_columns(user, meta);
        let mut columns = Vec::new();
        for name in headers {
            let trimmed = name.trim();
            let ok = allowed.iter().any(|f| f.name == trimmed)
                || (key == "user" && trimmed == "password");
            if !ok || columns.contains(&trimmed.to_string()) {
                return Err(ApiError::bad_request(format!("表头包含未知、不可导入或重复的字段：{}", name)));
            }
            columns.push(trimmed.to_string());
        }
        // ---- 逐行调用 create，失败时回滚本批次已建记录 ----
        let mut created = Vec::new();
        for (index, values) in table.iter().enumerate().skip(1) {
            // ---- 跳过全空行 ----
            if values.iter().all(|v| v.trim().is_empty()) {
                continue;
            }
            // ---- 列数超出表头时先回滚再报错 ----
            if values.len() > columns.len() {
                self.rollback_created(user, key, &created, ip).await;
                return Err(ApiError::bad_request(format!("第 {} 行的列数超过表头", index + 1)));
            }
            let mut body = Map::new();
            for (col, value) in columns.iter().zip(values.iter()) {
                if value.trim().is_empty() {
                    continue;
                }
                body.insert(col.clone(), Value::String(value.clone()));
            }
            let result = self.crud.create(user, key, &body, ip).await;
            match result {
                Ok(row) => {
                    if let Some(id) = row.get("id").and_then(Value::as_str) {
                        created.push(id.to_string());
                    }
                }
                Err(err) => {
                    self.rollback_created(user, key, &created, ip).await;
                    return Err(ApiError::new(err.status, format!("第 {} 行：{}", index + 1, err.message)));
                }
            }
        }
        Ok(created.len() as i64)
    }

    /// 逆序删除本批次已创建的记录，尽最大努力补偿。
    async fn rollback_created(&self, user: &LoginUser, key: &str, ids: &[String], ip: &str) {
        for id in ids.iter().rev() {
            let _ = self.crud.delete(user, key, id, ip).await;
        }
    }
}

/// 收集当前用户可读、可编辑且非固定、非二进制的列。
fn import_columns<'a>(user: &LoginUser, meta: &'a ModelMeta) -> Vec<&'a ims_common::meta::FieldDef> {
    meta.column_fields()
        .into_iter()
        .filter(|f| f.ty != FieldType::ModelId && !f.fixed && f.rust != ims_common::RustType::Bytes)
        .filter(|f| f.visible && f.look_perm.granted(user.level))
        .filter(|f| f.edit_perm.granted(user.level))
        .collect()
}
