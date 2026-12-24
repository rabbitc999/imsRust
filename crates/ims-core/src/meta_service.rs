//! 元数据下发：把编译期 `ModelMeta` 按当前用户权限翻译成前端 schema。

use crate::association::AssociationAccess;
use crate::registry::ModelRegistry;
use ims_common::meta::{FieldDef, FieldType, ModelMeta, ModelPermission};
use ims_common::ApiError;
use ims_security::LoginUser;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// 元数据服务。
pub struct MetaService {
    registry: &'static ModelRegistry,
    associations: AssociationAccess,
    ai_available: bool,
}

/// 元数据服务实现：把权限与字段定义投影成前端 schema。
impl MetaService {
/// 构造元数据服务，ai_available 控制相关菜单是否暴露。
    pub fn new(registry: &'static ModelRegistry, associations: AssociationAccess, ai_available: bool) -> Self {
        Self { registry, associations, ai_available }
    }

    /// 侧边菜单：仅包含当前用户有查看权限的模型。
    pub async fn nav(&self, user: &LoginUser) -> Result<Vec<Value>, ApiError> {
        let mut items = Vec::new();
        // ---- 按暴露顺序与查看权限生成菜单 ----
        for key in self.registry.exposed_keys() {
            if !self.ai_available && matches!(key, "aiMcpServer" | "aiSkill") {
                continue;
            }
            let meta = self.registry.require(key)?;
            if self.can_view(user, meta, key) {
                items.push(json!({
                    "key": key,
                    "name": meta.name,
                    "icon": meta.icon,
                    "group": ModelRegistry::group_of(meta),
                }));
            }
        }
        Ok(items)
    }

    /// 单模型完整 schema，字段级权限在服务端收敛。
    pub async fn schema(&self, user: &LoginUser, key: &str) -> Result<Value, ApiError> {
        // ---- 无查看且无编辑权限时拒绝 ----
        let meta = self.registry.require(key)?;
        let view = self.can_view(user, meta, key);
        let edit = self.can_edit(user, meta, key);
        let delete = self.can_delete(user, meta, key);
        if !view && !edit {
            return Err(ApiError::forbidden(format!("没有查看「{}」的权限", meta.name)));
        }

        // ---- 收集关联模型列，用于隐藏冗余外键列 ----
        let association_columns: BTreeSet<&str> = self
            .registry
            .get(key)
            .map(|m| {
                m.fields
                    .iter()
                    .filter(|f| f.ty == FieldType::AssociationModel)
                    .map(|f| f.column)
                    .collect()
            })
            .unwrap_or_default();

        // ---- 逐字段生成描述并按可见性与等级过滤 ----
        let mut fields = Vec::new();
        for field in meta.fields {
            if !field.visible || !field.look_perm.granted(user.level) {
                continue;
            }
            fields.push(self.describe(user, key, meta, field, &association_columns).await?);
        }
        // ---- 用户模型补充密码与角色两个虚拟表单字段 ----
        if key == "user" {
            fields.push(json!({
                "name": "password", "column": "", "text": "密码", "type": "PASSWORD",
                "order": 12, "fixed": false, "required": false, "requiredOnCreate": true,
                "maxLength": -1, "pattern": "", "table": false, "form": true, "sortable": false
            }));
            let mut role_options = Map::new();
            for (id, label) in self.associations.options_by_key("role").await? {
                role_options.insert(id, Value::String(label));
            }
            fields.push(json!({
                "name": "roleIds", "column": "", "text": "角色", "type": "MULTI_SELECT",
                "order": 13, "fixed": false, "required": false, "maxLength": -1,
                "pattern": "", "table": false, "form": true, "sortable": false,
                "options": role_options
            }));
        }
        // ---- 搜索字段只取可见且可读的文本列 ----
        fields.sort_by_key(|f| f.get("order").and_then(Value::as_i64).unwrap_or(0));

        let search_fields: Vec<&str> = meta
            .fields
            .iter()
            .filter(|f| f.ty == FieldType::Text && f.visible && f.look_perm.granted(user.level))
            .map(|f| f.name)
            .collect();

        Ok(json!({
            "key": key,
            "name": meta.name,
            "table": meta.table,
            "icon": meta.icon,
            "group": ModelRegistry::group_of(meta),
            "supportsAttachments": key == "ticket" || key == "asset",
            "idField": meta.id_field().name,
            "permissions": {"view": view, "create": edit, "edit": edit, "delete": delete},
            "fields": fields,
            "searchFields": search_fields,
            "defaultSort": {"field": meta.id_field().name, "direction": "desc"}
        }))
    }

    /// 单字段描述，供其它服务复用。
    pub async fn field_schema(
        &self,
        user: &LoginUser,
        key: &str,
        meta: &ModelMeta,
        name: &str,
    ) -> Result<Option<Value>, ApiError> {
        // ---- 未知字段返回 None ----
        let Some(field) = meta.field(name) else { return Ok(None) };
        let association_columns = meta
            .fields
            .iter()
            .filter(|f| f.ty == FieldType::AssociationModel)
            .map(|f| f.column)
            .collect();
        Ok(Some(self.describe(user, key, meta, field, &association_columns).await?))
    }

    /// 生成单字段 schema，按字段类型补充选项与表格/表单可见性。
    async fn describe(
        &self,
        user: &LoginUser,
        key: &str,
        meta: &ModelMeta,
        field: &FieldDef,
        association_columns: &BTreeSet<&str>,
    ) -> Result<Value, ApiError> {
        // ---- 仅真实列且非固定字段可编辑 ----
        let editable = field.is_column() && !field.fixed && field.edit_perm.granted(user.level);
        let mut in_table = true;
        let mut in_form = editable;
        // ---- 按字段类型决定表格与表单展示 ----
        match field.ty {
            FieldType::ModelId => {
                in_table = false;
                in_form = false;
            }
            FieldType::AssociationModel => in_form = false,
            FieldType::AssociationId => in_table = !association_columns.contains(field.column),
            FieldType::Aggregation => in_form = false,
            _ => {}
        }
        let mut out = Map::new();
        out.insert("name".into(), Value::String(field.name.into()));
        out.insert("column".into(), Value::String(field.column.into()));
        out.insert("text".into(), Value::String(field.text.into()));
        out.insert("type".into(), Value::String(field.ty.name().into()));
        out.insert("order".into(), Value::Number(field.order.into()));
        out.insert("fixed".into(), Value::Bool(field.fixed));
        out.insert("required".into(), Value::Bool(field.validator.not_null));
        out.insert("maxLength".into(), Value::Number(field.max_length().into()));
        out.insert("pattern".into(), Value::String(field.validator.pattern.unwrap_or("").into()));
        out.insert("table".into(), Value::Bool(in_table));
        out.insert("form".into(), Value::Bool(in_form));
        out.insert("sortable".into(), Value::Bool(field.is_column() || field.ty == FieldType::Aggregation));
        // ---- 枚举与关联字段附带可选项 ----
        if field.ty == FieldType::Enum {
            let mut options = Map::new();
            for (k, v) in field.by_enum.unwrap_or(&[]) {
                options.insert(k.to_string(), Value::String(v.to_string()));
            }
            out.insert("options".into(), Value::Object(options));
        } else if field.ty == FieldType::AssociationId {
            if let Some(target) = field.by_model {
                out.insert("target".into(), Value::String(target.into()));
                let mut options = Map::new();
                for (k, v) in self.associations.options(user, key, field).await? {
                    options.insert(k, Value::String(v));
                }
                out.insert("options".into(), Value::Object(options));
            }
        }
        let _ = meta;
        Ok(Value::Object(out))
    }

    /// 模型查看权限。
    /// 优先用 view_key，否则按等级或 model:<key>:view 权限点判定。
    pub fn can_view(&self, user: &LoginUser, meta: &ModelMeta, key: &str) -> bool {
        if let Some(perm) = meta.view_key {
            return user.has(perm);
        }
        user.reaches(meta.look) || user.has(&format!("model:{}:view", key))
    }

    /// 模型编辑权限。
    /// 优先用 edit_key，否则按等级或 model:<key>:edit 权限点判定。
    pub fn can_edit(&self, user: &LoginUser, meta: &ModelMeta, key: &str) -> bool {
        if let Some(perm) = meta.edit_key {
            return user.has(perm);
        }
        user.reaches(meta.edit) || user.has(&format!("model:{}:edit", key))
    }

    /// 模型删除权限。
    /// 优先用 delete_key，否则按等级或 model:<key>:delete 权限点判定。
    pub fn can_delete(&self, user: &LoginUser, meta: &ModelMeta, key: &str) -> bool {
        if let Some(perm) = meta.delete_key {
            return user.has(perm);
        }
        user.reaches(meta.delete) || user.has(&format!("model:{}:delete", key))
    }

    /// 字段级权限是否可读。
    pub fn can_read_field(&self, user: &LoginUser, field: &FieldDef) -> bool {
        field.visible && field.look_perm.granted(user.level)
    }
}

/// 把 `ModelPermission` 的常量名映射为 schema 字符串（对齐旧版元数据）。
pub fn permission_ident(p: ModelPermission) -> &'static str {
    match p.level() {
        i32::MIN => "LEAST",
        v if v == i32::MIN + 1 => "INHERIT",
        0 => "STUDENT",
        1 => "NORMAL",
        2 => "TEACHER",
        3 => "ADMIN",
        4 => "SUPER_ADMIN",
        i32::MAX => "FORBIDDEN",
        _ => "NORMAL",
    }
}
