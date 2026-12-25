//! 角色与权限矩阵：读要求管理员等级，写要求角色管理权限点。

use crate::registry::ModelRegistry;
use ims_common::ApiError;
use ims_db::dialect_manager::dialect_impl;
use ims_db::query::{Query, SqlStatement};
use ims_db::session::Db;
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::{DataScope, LoginUser};
use serde_json::{json, Map, Value};

/// 角色权限服务。
pub struct RoleService {
    db: Db,
    registry: &'static ModelRegistry,
    audit: crate::audit::AuditService,
}

/// 角色权限服务实现：读与写分别校验管理员等级与权限点。
impl RoleService {
/// 构造角色权限服务。
    pub fn new(db: Db, registry: &'static ModelRegistry, audit: crate::audit::AuditService) -> Self {
        Self { db, registry, audit }
    }

    /// 读取角色与权限矩阵前要求管理员等级。
    fn require_admin(&self, user: &LoginUser) -> Result<(), ApiError> {
        if !user.is_admin_level() {
            return Err(ApiError::forbidden("没有查看「角色与权限」的权限"));
        }
        Ok(())
    }

    /// 修改角色或权限前要求角色管理权限点。
    fn require_manage(&self, user: &LoginUser) -> Result<(), ApiError> {
        if !user.has("system:role:manage") {
            return Err(ApiError::forbidden("没有管理角色与权限的权限"));
        }
        Ok(())
    }

    /// 全部角色，按等级降序。
    pub async fn roles(&self, user: &LoginUser) -> Result<Vec<Value>, ApiError> {
        self.require_admin(user)?;
        let meta = self.registry.require_internal("role")?;
        let mut q = Query::of(meta);
        q.order_by("level", true);
        let mut out = Vec::new();
        for row in self.db.select_all(&q).await? {
            out.push(serde_json::json!({
                "id": row.get("id"),
                "code": row.get("code"),
                "name": row.get("name"),
                "level": row.get("level"),
                "dataScope": row.get("dataScope"),
                "builtin": row.get("builtin"),
                "remark": row.get("remark")
            }));
        }
        Ok(out)
    }

    /// 新建角色，`builtin` 固定为 false。
    pub async fn create_role(&self, user: &LoginUser, body: &Map<String, Value>) -> Result<Value, ApiError> {
        self.require_manage(user)?;
        // ---- 编码必填且不可重复 ----
        let code = body.get("code").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::bad_request("角色编码不能为空"))?;
        let meta = self.registry.require_internal("role")?;
        let mut q = Query::of(meta);
        q.where_eq("code", SqlValue::Str(code.to_string()));
        if !self.db.select_all(&q).await?.is_empty() {
            return Err(ApiError::bad_request("角色编码已存在"));
        }
        // ---- 等级限制在 0–4，内置标记恒为 false ----
        let level = body.get("level").and_then(Value::as_i64).unwrap_or(1).clamp(0, 4);
        let scope = DataScope::parse(body.get("dataScope").and_then(Value::as_str));
        let name = body.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            .unwrap_or(code);
        let mut row = Map::new();
        row.insert("code".into(), Value::String(code.to_string()));
        row.insert("name".into(), Value::String(name.to_string()));
        row.insert("level".into(), Value::Number(level.into()));
        row.insert("dataScope".into(), Value::String(scope.as_str().into()));
        row.insert("builtin".into(), Value::Bool(false));
        row.insert("remark".into(), body.get("remark").cloned().unwrap_or(Value::Null));
        // ---- 在事务内写入角色 ----
        let mut tx = self.db.begin().await?;
        let id = self.db.insert(&mut tx, meta, &row).await?;
        tx.commit().await.map_err(internal)?;
        Ok(serde_json::json!({"id": id, "code": code, "name": name}))
    }

    /// 删除非内置角色，并清理两张关联表中的引用。
    pub async fn delete_role(&self, user: &LoginUser, id: &str) -> Result<(), ApiError> {
        self.require_manage(user)?;
        let meta = self.registry.require_internal("role")?;
        let row = self.db.find_by_id(meta, id).await?
            .ok_or_else(|| ApiError::not_found("角色不存在"))?;
        // ---- 内置角色受保护 ----
        if row.get("builtin").and_then(Value::as_bool).unwrap_or(false) {
            return Err(ApiError::bad_request("内置角色不允许删除"));
        }
        // ---- 同一事务内清理关联并删除角色 ----
        let mut tx = self.db.begin().await?;
        for (key, column) in [("rolePermission", "roleId"), ("userRole", "roleId")] {
            let link = self.registry.require_internal(key)?;
            let col = link.field(column).ok_or_else(|| ApiError::internal("关联字段缺失"))?.column;
            let dialect = self.db.dialect();
            let impl_ = dialect_impl(dialect);
            let where_clause = format!("{} = {}", impl_.quote(col), impl_.placeholder(1));
            let sql = sql::render(
                dialect,
                "delete_rows",
                &json!({"target": impl_.quote(link.table), "where": where_clause}),
            )?;
            let stmt = SqlStatement {
                sql,
                params: vec![SqlValue::Str(id.to_string())],
            };
            self.db.execute_on(&mut tx, &stmt).await?;
        }
        self.db.delete_by_id(&mut tx, meta, id).await?;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// 全部权限点，按分组与序号排序。
    pub async fn permissions(&self, user: &LoginUser) -> Result<Vec<Value>, ApiError> {
        self.require_admin(user)?;
        let meta = self.registry.require_internal("permission")?;
        let mut q = Query::of(meta);
        q.order_by("groupName", false);
        q.order_by("sortNo", false);
        let mut out = Vec::new();
        for row in self.db.select_all(&q).await? {
            out.push(serde_json::json!({
                "id": row.get("id"),
                "code": row.get("code"),
                "name": row.get("name"),
                "group": row.get("groupName"),
                "remark": row.get("remark")
            }));
        }
        Ok(out)
    }

    /// 角色已授权的权限点主键。
    pub async fn role_permissions(&self, user: &LoginUser, role_id: &str) -> Result<Value, ApiError> {
        self.require_admin(user)?;
        let meta = self.registry.require_internal("rolePermission")?;
        let mut q = Query::of(meta);
        q.where_eq("roleId", SqlValue::Str(role_id.to_string()));
        let ids: Vec<String> = self.db.select_all(&q).await?
            .iter()
            .filter_map(|r| r.get("permissionId").and_then(Value::as_str).map(str::to_string))
            .collect();
        Ok(serde_json::json!({"permissionIds": ids}))
    }

    /// 整体替换角色权限，先删后插在同一事务内完成。
    pub async fn replace_permissions(
        &self,
        user: &LoginUser,
        role_id: &str,
        ids: &[String],
        ip: &str,
    ) -> Result<Value, ApiError> {
        self.require_manage(user)?;
        let role_meta = self.registry.require_internal("role")?;
        if self.db.find_by_id(role_meta, role_id).await?.is_none() {
            return Err(ApiError::not_found("角色不存在"));
        }
        let link_meta = self.registry.require_internal("rolePermission")?;
        let perm_meta = self.registry.require_internal("permission")?;
        // ---- 去重提交的权限 ID ----
        let mut unique = Vec::new();
        for id in ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }
        // ---- 先删旧授权，再按存在的权限逐条插入 ----
        let mut tx = self.db.begin().await?;
        let col = link_meta.field("roleId").ok_or_else(|| ApiError::internal("角色关联字段缺失"))?.column;
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        let where_clause = format!("{} = {}", impl_.quote(col), impl_.placeholder(1));
        let sql = sql::render(
            dialect,
            "delete_rows",
            &json!({"target": impl_.quote(link_meta.table), "where": where_clause}),
        )?;
        let stmt = SqlStatement {
            sql,
            params: vec![SqlValue::Str(role_id.to_string())],
        };
        self.db.execute_on(&mut tx, &stmt).await?;
        if !unique.is_empty() {
            let mut pq = Query::of(perm_meta);
            pq.in_values("id", unique.iter().cloned().map(SqlValue::Str).collect());
            for perm in self.db.select_all_on(&mut tx, &pq).await? {
                if let Some(pid) = perm.get("id").and_then(Value::as_str) {
                    let mut link = Map::new();
                    link.insert("roleId".into(), Value::String(role_id.to_string()));
                    link.insert("permissionId".into(), Value::String(pid.to_string()));
                    self.db.insert(&mut tx, link_meta, &link).await?;
                }
            }
        }
        // ---- 审计与授权在同一事务内提交 ----
        self.audit.record_tx(
            &mut tx, Some(user), "修改", "角色权限", Some(role_id),
            &format!("分配 {} 个权限点", unique.len()), 0, true, ip,
        ).await;
        tx.commit().await.map_err(internal)?;
        Ok(serde_json::json!({"permissionIds": unique}))
    }
}

/// 将数据库错误包装为不泄露细节的内部错误。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ims_common::Status::Internal,
        format!("服务暂时不可用：{}", ims_common::util::redact(&err.to_string())),
    )
}
