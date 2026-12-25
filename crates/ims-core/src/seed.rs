//! 启动装配：表结构同步、业务约束补齐与初始内置角色权限。
//!
//! 结构同步只建表、只补列，不改类型、不删列；初始管理员只在用户表为空时创建，
//! 已有库只幂等补齐权限定义，不恢复被撤销的授权。

use crate::registry::ModelRegistry;
use ims_common::util::{format_datetime, new_id, now};
use ims_common::ApiError;
use ims_db::dialect_manager::{dialect_impl, Dialect};
use ims_db::query::{Query, SqlStatement};
use ims_db::schema::sync_schema;
use ims_db::session::Db;
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::{DataScope, PasswordHasher};
use serde_json::{json, Map, Value};
use tracing::info;

/// 启动初始化器。
pub struct DataInitializer {
    db: Db,
    registry: &'static ModelRegistry,
    seed: bool,
    sync_schema: bool,
}

/// 启动初始化实现：表结构同步与幂等种子数据。
impl DataInitializer {
/// 构造初始化器，分别控制建表与初始数据写入。
    pub fn new(db: Db, registry: &'static ModelRegistry, seed: bool, sync_schema: bool) -> Self {
        Self { db, registry, seed, sync_schema }
    }

    /// 按模型元数据同步表结构，并按需创建初始超级管理员与内置权限。
    pub async fn run(&self) -> Result<(), ApiError> {
        // ---- 同步表结构与业务约束 ----
        if self.sync_schema {
            sync_schema(&self.db, &self.registry.all()).await?;
            self.synchronize_constraints().await?;
            info!("[ims] 表结构同步完成");
        }
        // ---- 关闭种子写入时直接返回 ----
        if !self.seed {
            return Ok(());
        }
        // ---- 已有用户时只补齐审计权限，不重建账号 ----
        let mut q = Query::of(self.registry.require_internal("user")?);
        let users = self.db.count(&q).await?;
        let _ = &mut q;
        if users > 0 {
            let mut tx = self.db.begin().await?;
            ensure_audit_permissions(&self.db, &mut tx, self.registry).await?;
            tx.commit().await.map_err(internal)?;
            info!("[ims] 已存在 {} 个用户，跳过初始账号创建", users);
            return Ok(());
        }
        // ---- 用户表为空时在同一事务内创建管理员、权限、角色与授权 ----
        let mut tx = self.db.begin().await?;
        let admin_id = new_id();
        let mut user = Map::new();
        user.insert("id".into(), Value::String(admin_id.clone()));
        user.insert("username".into(), Value::String("admin".into()));
        user.insert("name".into(), Value::String("超级管理员".into()));
        user.insert("passwordHash".into(), Value::String(PasswordHasher::hash("123456")));
        user.insert("status".into(), Value::String("ENABLED".into()));
        user.insert("tokenVersion".into(), Value::Number(0.into()));
        user.insert("createdAt".into(), Value::String(format_datetime(&now())));
        self.db.insert(&mut tx, self.registry.require_internal("user")?, &user).await?;

        let permissions = seed_permissions(&self.db, &mut tx, self.registry).await?;
        let roles = seed_roles(&self.db, &mut tx, self.registry, &permissions).await?;
        let mut link = Map::new();
        link.insert("userId".into(), Value::String(admin_id));
        link.insert("roleId".into(), Value::String(
            roles.get("SUPER_ADMIN").ok_or_else(|| ApiError::internal("超级管理员角色未初始化"))?.clone()
        ));
        self.db.insert(&mut tx, self.registry.require_internal("userRole")?, &link).await?;
        tx.commit().await.map_err(internal)?;
        info!("[ims] 已创建初始超级管理员 admin");
        Ok(())
    }

    /// 按已知业务规则补齐唯一索引与外键，已存在则跳过。
    ///
    /// MySQL 采用专属兼容策略：不创建外键与级联删除，仅补齐单列唯一索引；关联完整性
    /// 由应用层校验与模型钩子承担，详见 `ims_db::policy`。SQLite 同样不支持后补外键。
    async fn synchronize_constraints(&self) -> Result<(), ApiError> {
        // ---- 按固定规则清单补齐唯一索引与外键 ----
        let rules: &[(&str, &str, &str, Option<&str>, bool)] = &[
            ("uq_ims_department_code", "department", "code", None, false),
            ("uq_ims_employee_no", "employee", "empNo", None, false),
            ("uq_ims_asset_code", "asset", "code", None, false),
            ("fk_ims_employee_dept", "employee", "deptId", Some("department"), false),
            ("fk_ims_asset_dept", "asset", "deptId", Some("department"), false),
            ("fk_ims_asset_keeper", "asset", "keeperId", Some("employee"), false),
            ("fk_ims_ticket_dept", "ticket", "deptId", Some("department"), false),
            ("fk_ims_ticket_assignee", "ticket", "assigneeId", Some("user"), false),
            ("fk_ims_user_dept", "user", "deptId", Some("department"), false),
            ("fk_ims_attachment_file", "recordAttachment", "fileId", Some("sysFile"), false),
            ("fk_ims_attachment_ticket", "recordAttachment", "ticketId", Some("ticket"), true),
            ("fk_ims_attachment_asset", "recordAttachment", "assetId", Some("asset"), true),
        ];
        // ---- 逐条探测约束是否已存在 ----
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        for (name, owner_key, field_name, target_key, cascade) in rules {
            let Some(owner) = self.registry.get(owner_key) else { continue };
            let Some(field) = owner.field(field_name) else { continue };
            // MySQL 遵循无外键兼容策略；SQLite 不支持给已有表后补外键约束。
            // 两者的单列唯一索引仍在下方按索引规则创建，联合索引也按实例键长预算受控。
            if target_key.is_some() && matches!(dialect, Dialect::Sqlite | Dialect::MySql) {
                continue;
            }
            // 先探测约束或同名唯一索引是否已存在，避免重启时重复执行 DDL 产生错误日志。
            let probe_sql = sql::render(
                dialect,
                "constraint_exists",
                &json!({
                    "p1": impl_.placeholder(1),
                    "p2": impl_.placeholder(2),
                }),
            )?;
            let probe_name = (*name).to_string();
            let probe_params = if dialect == Dialect::MySql {
                vec![SqlValue::Str(probe_name.clone()), SqlValue::Str(probe_name)]
            } else {
                vec![SqlValue::Str(probe_name)]
            };
            let probe = SqlStatement {
                sql: probe_sql,
                params: probe_params,
            };
            if !self.db.query(&probe).await?.is_empty() {
                continue;
            }
            // ---- 按目标是否为空生成外键或唯一索引 DDL ----
            let ddl = if let Some(target_key) = target_key {
                let Some(target) = self.registry.get(target_key) else { continue };
                let suffix = if *cascade { " ON DELETE CASCADE" } else { "" };
                sql::render(
                    dialect,
                    "add_foreign_key",
                    &json!({
                        "table": impl_.quote(owner.table),
                        "name": impl_.quote(name),
                        "column": impl_.quote(field.column),
                        "ref_table": impl_.quote(target.table),
                        "ref_column": impl_.quote(target.id_column()),
                        "suffix": suffix,
                    }),
                )?
            } else {
                // ---- MySQL 按 utf8mb4 与隐式主键核算索引键长，超限时在渲染出口拦截 ----
                let key_bytes = if dialect == Dialect::MySql {
                    let column = ims_db::policy::mysql_column_key_bytes(field);
                    let pk = ims_db::policy::mysql_column_key_bytes(owner.id_field());
                    Some(ims_db::policy::mysql_index_bytes(&[column], pk))
                } else {
                    None
                };
                sql::render(
                    dialect,
                    "create_unique_index",
                    &json!({
                        "name": impl_.quote(name),
                        "table": impl_.quote(owner.table),
                        "column": impl_.quote(field.column),
                        "index_key_bytes": key_bytes,
                    }),
                )?
            };
            // 约束已存在时跳过，执行失败仅记录内部日志不阻断启动
            if let Err(err) = self.db.execute(&SqlStatement { sql: ddl, params: vec![] }).await {
                tracing::warn!(constraint = name, error = %err, "约束补齐未成功");
            }

        }
        Ok(())
    }

    /// 清空业务数据并重建权限，仅超级管理员二次确认后调用。
    pub async fn reset_data(&self, operator_id: &str) -> Result<i64, ApiError> {
        // ---- 在同一事务内清空业务表 ----
        let mut total = 0;
        let mut tx = self.db.begin().await?;
        for meta in self.registry.all() {
            if meta.key == "user" || meta.key == "role" || meta.key == "permission"
                || meta.key == "rolePermission" || meta.key == "userRole" || meta.key == "sysSetting"
            {
                continue;
            }
            let dialect = self.db.dialect();
            let impl_ = dialect_impl(dialect);
            let sql = sql::render(
                dialect,
                "delete_rows",
                &json!({"target": impl_.quote(meta.table)}),
            )?;
            let stmt = SqlStatement { sql, params: vec![] };
            total += self.db.execute_on(&mut tx, &stmt).await? as i64;
        }
        // ---- 删除除当前操作者外的其他用户 ----
        let mut q = Query::of(self.registry.require_internal("user")?);
        q.where_value("id", ims_common::OperatorType::Ne, SqlValue::Str(operator_id.to_string()));
        q.set_dialect(self.db.dialect());
        let stmt = q.build_delete();
        total += self.db.execute_on(&mut tx, &stmt).await? as i64;
        // ---- 重建权限、角色与当前操作者的超级管理员授权 ----
        let permissions = seed_permissions(&self.db, &mut tx, self.registry).await?;
        let roles = seed_roles(&self.db, &mut tx, self.registry, &permissions).await?;
        let mut link = Map::new();
        link.insert("userId".into(), Value::String(operator_id.to_string()));
        link.insert("roleId".into(), Value::String(
            roles.get("SUPER_ADMIN").ok_or_else(|| ApiError::internal("超级管理员角色未初始化"))?.clone()
        ));
        self.db.insert(&mut tx, self.registry.require_internal("userRole")?, &link).await?;
        tx.commit().await.map_err(internal)?;
        Ok(total)
    }
}

// ---- 权限与角色种子 ----

/// 幂等补齐审计相关权限点，不修改已有授权。
async fn ensure_audit_permissions(
    db: &Db,
    tx: &mut ims_db::session::Tx<'_>,
    registry: &ModelRegistry,
) -> Result<(), ApiError> {
    let meta = registry.require_internal("permission")?;
    for (code, name, sort) in [
        ("system:audit:view", "查看审计日志", 3),
        ("system:audit:delete", "删除审计日志", 5),
    ] {
        let mut q = Query::of(meta);
        q.where_eq("code", SqlValue::Str(code.into()));
        if db.select_all_on(tx, &q).await?.is_empty() {
            let mut row = Map::new();
            row.insert("code".into(), Value::String(code.into()));
            row.insert("name".into(), Value::String(name.into()));
            row.insert("groupName".into(), Value::String("系统管理".into()));
            row.insert("sortNo".into(), Value::Number(sort.into()));
            db.insert(tx, meta, &row).await?;
        }
    }
    Ok(())
}

/// 系统默认权限点定义（编码、名称、分组、排序）；默认权限不允许删除或改编码。
pub const BUILTIN_PERMISSIONS: &[(&str, &str, &str, i32)] = &[
    ("system:user:manage", "用户管理", "系统管理", 1),
    ("system:role:manage", "角色与权限", "系统管理", 2),
    ("system:audit:view", "查看审计日志", "系统管理", 3),
    ("system:setting:manage", "系统图像设置", "系统管理", 4),
    ("system:audit:delete", "删除审计日志", "系统管理", 5),
    ("ai:use", "使用 AI 助手", "智能助手", 1),
    ("ai:manage", "管理 MCP 与 Skill", "智能助手", 2),
];

/// 判断权限编码是否属于系统默认权限。
pub fn is_builtin_permission(code: Option<&str>) -> bool {
    code.map(|c| BUILTIN_PERMISSIONS.iter().any(|(builtin, ..)| *builtin == c))
        .unwrap_or(false)
}

/// 按 BUILTIN_PERMISSIONS 幂等写入权限点，返回编码到主键的映射。
async fn seed_permissions(
    db: &Db,
    tx: &mut ims_db::session::Tx<'_>,
    registry: &ModelRegistry,
) -> Result<std::collections::BTreeMap<String, String>, ApiError> {
    let meta = registry.require_internal("permission")?;
    let mut out = std::collections::BTreeMap::new();
        // ---- 已存在则复用主键，缺失则插入 ----
    for &(code, name, group, sort) in BUILTIN_PERMISSIONS {
        let mut q = Query::of(meta);
        q.where_eq("code", SqlValue::Str(code.into()));
        let id = match db.select_all_on(tx, &q).await?.first().and_then(|r| r.get("id").and_then(Value::as_str)) {
            Some(id) => id.to_string(),
            None => {
                let mut row = Map::new();
                row.insert("code".into(), Value::String(code.into()));
                row.insert("name".into(), Value::String(name.into()));
                row.insert("groupName".into(), Value::String(group.into()));
            row.insert("sortNo".into(), Value::Number(sort.into()));
            db.insert(tx, meta, &row).await?
            }
        };
        out.insert(code.to_string(), id);
    }
    Ok(out)
}

/// 幂等写入四个内置角色并补齐默认授权，不恢复被撤销的授权。
async fn seed_roles(
    db: &Db,
    tx: &mut ims_db::session::Tx<'_>,
    registry: &ModelRegistry,
    permissions: &std::collections::BTreeMap<String, String>,
) -> Result<std::collections::BTreeMap<String, String>, ApiError> {
    let role_meta = registry.require_internal("role")?;
    let link_meta = registry.require_internal("rolePermission")?;
    let defs = [
        ("SUPER_ADMIN", "超级管理员", 4, DataScope::ALL, "拥有全部权限"),
        ("ADMIN", "系统管理员", 3, DataScope::ALL, "管理用户、角色与数据"),
        ("MANAGER", "部门主管", 2, DataScope::DEPT, "只能看到本部门数据"),
        ("STAFF", "普通员工", 1, DataScope::SELF, "只能看到自己创建的数据"),
    ];
    let mut roles = std::collections::BTreeMap::new();
        // ---- 角色不存在时创建，已存在则复用 ----
    for (code, name, level, scope, remark) in defs {
        let mut q = Query::of(role_meta);
        q.where_eq("code", SqlValue::Str(code.into()));
        let role_id = match db.select_all_on(tx, &q).await?.first().and_then(|r| r.get("id").and_then(Value::as_str)) {
            Some(id) => id.to_string(),
            None => {
                let mut row = Map::new();
                row.insert("code".into(), Value::String(code.into()));
                row.insert("name".into(), Value::String(name.into()));
                row.insert("level".into(), Value::Number(level.into()));
                row.insert("dataScope".into(), Value::String(scope.as_str().into()));
                row.insert("builtin".into(), Value::Bool(true));
                row.insert("remark".into(), Value::String(remark.into()));
                db.insert(tx, role_meta, &row).await?
            }
        };
        // ---- 只补缺失的授权，不恢复管理员撤销过的权限 ----
        // 幂等补齐内置角色的授权，不恢复已被管理员撤销的授权
        let allowed: Vec<&str> = match code {
            "SUPER_ADMIN" => permissions.keys().map(String::as_str).collect(),
            "ADMIN" => permissions.keys().map(String::as_str).filter(|k| *k != "system:audit:delete").collect(),
            "MANAGER" | "STAFF" => vec!["ai:use"],
            _ => vec![],
        };
        for perm_code in allowed {
            let Some(perm_id) = permissions.get(perm_code) else { continue };
            let mut lq = Query::of(link_meta);
            lq.where_eq("roleId", SqlValue::Str(role_id.clone()));
            lq.where_eq("permissionId", SqlValue::Str(perm_id.clone()));
            if db.count_on(tx, &lq).await? == 0 {
                let mut link = Map::new();
                link.insert("roleId".into(), Value::String(role_id.clone()));
                link.insert("permissionId".into(), Value::String(perm_id.clone()));
                db.insert(tx, link_meta, &link).await?;
            }
        }
        roles.insert(code.to_string(), role_id);
    }
    Ok(roles)
}

/// 将数据库错误包装为不泄露细节的内部错误。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ims_common::Status::Internal,
        format!("服务暂时不可用：{}", ims_common::util::redact(&err.to_string())),
    )
}
