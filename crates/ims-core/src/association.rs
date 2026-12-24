//! 关联选项与外键可选范围校验：业务表选项与保存校验共用同一口径。

use crate::registry::ModelRegistry;
use ims_common::meta::{FieldDef, ModelMeta};
use ims_common::util::NO_MATCH;
use ims_common::ApiError;
use ims_db::query::Query;
use ims_db::session::Db;
use ims_db::value::SqlValue;
use ims_security::{DataScope, LoginUser};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// 受数据范围约束的业务模型。
const CONTROLLED: &[&str] = &["ticket", "employee", "asset"];

/// 关联访问服务。
#[derive(Clone)]
pub struct AssociationAccess {
    db: Db,
    registry: &'static ModelRegistry,
}

/// 关联访问实现：选项与保存校验共用同一数据范围口径。
impl AssociationAccess {
/// 构造关联访问服务，复用数据库连接与模型注册表。
    pub fn new(db: Db, registry: &'static ModelRegistry) -> Self {
        Self { db, registry }
    }

    /// 当前用户可选择的关联记录 `{id: 显示名}`。
    pub async fn options(
        &self,
        user: &LoginUser,
        owner_key: &str,
        field: &FieldDef,
    ) -> Result<BTreeMap<String, String>, ApiError> {
        // ---- 未配置目标模型时返回空选项 ----
        let Some(target_key) = field.by_model else {
            return Ok(BTreeMap::new());
        };
        let Some(target) = self.registry.get(target_key) else {
            return Ok(BTreeMap::new());
        };
        // ---- 按当前用户范围查询并排序 ----
        let mut query = self.scoped(user, owner_key, target);
        query.order_by(target.id_field().name, true);
        let mut out = BTreeMap::new();
        for row in self.db.select_all(&query).await? {
            if let Some(id) = target.id_value(&row) {
                out.insert(id, target.display(&row));
            }
        }
        Ok(out)
    }

    /// 按模型 key 取全部显示名选项（不做数据范围过滤，仅用于角色、部门等基础数据）。
    pub async fn options_by_key(&self, key: &str) -> Result<BTreeMap<String, String>, ApiError> {
        let meta = self.registry.get(key).ok_or_else(|| ApiError::not_found("未知模型"))?;
        let mut query = Query::of(meta);
        query.order_by(meta.id_field().name, true);
        let mut out = BTreeMap::new();
        for row in self.db.select_all(&query).await? {
            if let Some(id) = meta.id_value(&row) {
                out.insert(id, meta.display(&row));
            }
        }
        Ok(out)
    }

    /// 保存外键前校验目标是否在可选范围内。
    pub async fn validate(
        &self,
        user: &LoginUser,
        owner_key: &str,
        field: &FieldDef,
        id: Option<&str>,
    ) -> Result<(), ApiError> {
        let Some(id) = id else { return Ok(()) };
        // ---- 仅对受控业务模型校验外键，避免影响基础数据 ----
        if !CONTROLLED.contains(&owner_key) {
            return Ok(());
        }
        let Some(target_key) = field.by_model else {
            return Ok(());
        };
        let Some(target) = self.registry.get(target_key) else {
            return Ok(());
        };
        // ---- 目标必须在当前用户可见范围内 ----
        let mut query = self.scoped(user, owner_key, target);
        query.where_eq(target.id_field().name, SqlValue::Str(id.to_string()));
        if self.db.count(&query).await? == 0 {
            return Err(ApiError::forbidden(format!(
                "所选「{}」不存在或不在可选范围",
                field.text
            )));
        }
        Ok(())
    }

    /// 部门范围的用户新增业务记录时自动补上本人部门。
    pub async fn assign_department(
        &self,
        user: &LoginUser,
        meta: &ModelMeta,
        row: &mut Map<String, Value>,
    ) -> Result<(), ApiError> {
        // ---- 仅部门范围的业务表需要补部门 ----
        if !CONTROLLED.contains(&meta.key) || unrestricted(user) || user.data_scope != DataScope::DEPT {
            return Ok(());
        }
        let dept_id = user.dept_id.as_deref().ok_or_else(|| ApiError::forbidden("当前账号未分配部门"))?;
        if meta.field("deptId").is_some() && row.get("deptId").is_none() {
            row.insert("deptId".to_string(), Value::String(dept_id.to_string()));
        }
        Ok(())
    }

    /// 部门选项，按当前用户范围收敛。
    pub async fn departments(&self, user: &LoginUser) -> Result<BTreeMap<String, String>, ApiError> {
        let Some(dept) = self.registry.get("department") else {
            return Ok(BTreeMap::new());
        };
        // ---- 受限用户只能看到本部门 ----
        let mut query = if unrestricted(user) {
            Query::of(dept)
        } else {
            let mut q = Query::of(dept);
            q.where_eq(
                dept.id_field().name,
                SqlValue::Str(user.dept_id.clone().unwrap_or_else(|| NO_MATCH.to_string())),
            );
            q
        };
        query.order_by(dept.id_field().name, true);
        let mut out = BTreeMap::new();
        for row in self.db.select_all(&query).await? {
            if let Some(id) = dept.id_value(&row) {
                out.insert(id, dept.display(&row));
            }
        }
        Ok(out)
    }

    /// 按当前用户数据范围生成关联目标查询。
    fn scoped(&self, user: &LoginUser, owner_key: &str, target: &'static ModelMeta) -> Query<'static> {
        let mut query = Query::of(target);
        // ---- 管理员或全局范围不做限制 ----
        if unrestricted(user) {
            return query;
        }
        let dept = user.dept_id.as_deref().unwrap_or(NO_MATCH);
        // ---- 部门本身按用户所属部门收敛 ----
        if target.key == "department" {
            query.where_eq(target.id_field().name, SqlValue::Str(dept.to_string()));
            return query;
        }
        // ---- 部门范围按目标表的 deptId 收敛 ----
        if user.data_scope == DataScope::DEPT {
            query.where_eq("deptId", SqlValue::Str(dept.to_string()));
            return query;
        }
        // ---- 个人范围按创建人收敛，用户表按主键收敛 ----
        if target.key == "user" {
            query.where_eq(target.id_field().name, SqlValue::Str(user.id.clone()));
        } else {
            query.where_eq("createBy", SqlValue::Str(user.id.clone()));
        }
        let _ = owner_key;
        query
    }
}

/// 是否不受数据范围限制。
pub fn unrestricted(user: &LoginUser) -> bool {
    user.is_admin_level() || user.data_scope == DataScope::ALL
}
