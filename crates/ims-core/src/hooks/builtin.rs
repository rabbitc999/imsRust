//! 内置模型钩子：用户密码与角色同步、智能助手配置热生效。
//!
//! 所有关联表写入都复用 `HookContext` 中的同一事务句柄，保证实体、关联与审计原子提交。

use crate::hooks::{HookContext, ModelHook};
use async_trait::async_trait;
use ims_common::util::format_datetime;
use ims_common::ApiError;
use ims_db::dialect_manager::dialect_impl;
use ims_db::query::{Query, SqlStatement};
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::PasswordHasher;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// 智能助手配置版本号，任何配置变更都会自增以作废旧会话。
pub static AI_CONFIG_VERSION: AtomicU64 = AtomicU64::new(1);

/// 用户模型钩子：密码哈希、账号唯一、角色同步与防呆规则。
pub struct UserHook;

/// 用户钩子实现：密码哈希、账号唯一、角色同步与防呆规则。
#[async_trait]
impl ModelHook for UserHook {
    /// 返回用户模型 key。
    fn key(&self) -> &'static str {
        "user"
    }

    /// 校验初始密码并写入密码哈希、状态与创建时间。
    async fn before_create(
        &self,
        ctx: &mut HookContext<'_, '_>,
        body: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        // ---- 初始密码必填且不少于 6 位 ----
        let password = text(body.get("password"));
        let Some(password) = password.filter(|s| !s.is_empty()) else {
            return Err(ApiError::bad_request("请设置至少 6 位的初始密码"));
        };
        if password.len() < 6 {
            return Err(ApiError::bad_request("请设置至少 6 位的初始密码"));
        }
        // ---- 写入密码哈希与初始状态 ----
        ctx.row.insert("passwordHash".into(), Value::String(PasswordHasher::hash(&password)));
        ctx.row.insert("tokenVersion".into(), Value::Number(0.into()));
        if ctx.row.get("createdAt").is_none() {
            ctx.row.insert("createdAt".into(), Value::String(format_datetime(&ims_common::util::now())));
        }
        if ctx.row.get("status").is_none() {
            ctx.row.insert("status".into(), Value::String("ENABLED".into()));
        }
        // ---- 在同一事务内校验账号唯一 ----
        ensure_unique_username(ctx, None).await?;
        Ok(())
    }

    /// 新增用户后同步角色关联。
    async fn after_create(&self, ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        let role_ids = ctx.row.get("roleIds").cloned();
        sync_roles(ctx, role_ids.as_ref()).await
    }

    /// 改密时作废旧令牌，并校验账号唯一与禁止自停。
    async fn before_update(
        &self,
        ctx: &mut HookContext<'_, '_>,
        _before: &Map<String, Value>,
        body: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        // ---- 修改密码时递增 tokenVersion 作废旧令牌 ----
        if let Some(password) = text(body.get("password")).filter(|s| !s.is_empty()) {
            if password.len() < 6 {
                return Err(ApiError::bad_request("新密码至少 6 位"));
            }
            ctx.row.insert("passwordHash".into(), Value::String(PasswordHasher::hash(&password)));
            let version = ctx.row.get("tokenVersion").and_then(Value::as_i64).unwrap_or(0) + 1;
            ctx.row.insert("tokenVersion".into(), Value::Number(version.into()));
        }
        // ---- 禁止自停账号与重复账号名 ----
        let uid = text(ctx.row.get("id"));
        ensure_unique_username(ctx, uid.as_deref()).await?;
        if uid.as_deref() == Some(ctx.user.id.as_str())
            && text(ctx.row.get("status")).as_deref() == Some("DISABLED")
        {
            return Err(ApiError::bad_request("不能停用当前登录账号"));
        }
        Ok(())
    }

    /// 仅当请求体包含 roleIds 时才重建角色关联。
    async fn after_update(
        &self,
        ctx: &mut HookContext<'_, '_>,
        _before: &Map<String, Value>,
        body: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        if let Some(role_ids) = body.get("roleIds") {
            sync_roles(ctx, Some(role_ids)).await?;
        }
        Ok(())
    }

    /// 禁止删除当前账号及最后一个超级管理员。
    async fn before_delete(&self, ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        let uid = text(ctx.row.get("id"));
        if uid.as_deref() == Some(ctx.user.id.as_str()) {
            return Err(ApiError::bad_request("不能删除当前登录账号"));
        }
        if is_last_super_admin(ctx, uid.as_deref()).await? {
            return Err(ApiError::bad_request("不能删除最后一个超级管理员"));
        }
        Ok(())
    }
}

/// 智能助手配置变更钩子：配置写入后立即作废旧会话，下一轮自动重建。
pub struct AiConfigHook;

/// 智能助手配置钩子实现：配置变更后自增版本号。
#[async_trait]
impl ModelHook for AiConfigHook {
    /// 返回 aiConfig 模型 key。
    fn key(&self) -> &'static str {
        "aiConfig"
    }

    /// 配置新增后自增版本号。
    async fn after_create(&self, _ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        AI_CONFIG_VERSION.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// 配置修改后自增版本号。
    async fn after_update(&self, _ctx: &mut HookContext<'_, '_>, _before: &Map<String, Value>, _body: &Map<String, Value>) -> Result<(), ApiError> {
        AI_CONFIG_VERSION.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// 配置删除前自增版本号。
    async fn before_delete(&self, _ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        AI_CONFIG_VERSION.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// 同时处理 MCP 服务与 Skill 目录两个模型 key 的钩子包装。
pub struct AiConfigChangedHook {
    inner: AiConfigHook,
    key: &'static str,
}

/// AI 配置变更钩子包装实现：把版本自增委托给内部钩子。
impl AiConfigChangedHook {
    /// 以指定模型 key 包装 AI 配置变更钩子。
    pub fn new(key: &'static str) -> Self {
        Self { inner: AiConfigHook, key }
    }
}

/// 钩子包装实现：把同一版本号逻辑复用到不同模型 key。
#[async_trait]
impl ModelHook for AiConfigChangedHook {
    /// 返回包装时指定的模型 key。
    fn key(&self) -> &'static str {
        self.key
    }

    /// 新增后委托内部钩子自增版本号。
    async fn after_create(&self, ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        self.inner.after_create(ctx).await
    }

    /// 修改后委托内部钩子自增版本号。
    async fn after_update(&self, ctx: &mut HookContext<'_, '_>, before: &Map<String, Value>, body: &Map<String, Value>) -> Result<(), ApiError> {
        self.inner.after_update(ctx, before, body).await
    }

    /// 删除前委托内部钩子自增版本号。
    async fn before_delete(&self, ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        self.inner.before_delete(ctx).await
    }
}

/// 系统默认权限保护钩子：默认权限不允许删除或修改编码。
pub struct PermissionHook;

/// 权限钩子实现：保护系统默认权限的编码与存在性。
#[async_trait]
impl ModelHook for PermissionHook {
    /// 返回权限模型 key。
    fn key(&self) -> &'static str {
        "permission"
    }

    /// 禁止修改系统默认权限的编码。
    async fn before_update(
        &self,
        _ctx: &mut HookContext<'_, '_>,
        before: &Map<String, Value>,
        body: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        let current = text(before.get("code"));
        if crate::seed::is_builtin_permission(current.as_deref())
            && body.get("code").is_some()
            && text(body.get("code")) != current
        {
            return Err(ApiError::bad_request("系统默认权限不允许修改编码"));
        }
        Ok(())
    }

    /// 禁止删除系统默认权限。
    async fn before_delete(&self, ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        if crate::seed::is_builtin_permission(text(ctx.row.get("code")).as_deref()) {
            return Err(ApiError::bad_request("系统默认权限不允许删除"));
        }
        Ok(())
    }
}

/// 注册全部内置钩子。
pub fn register_builtin(registry: &mut crate::hooks::HookRegistry) {
    registry.register(Arc::new(UserHook));
    registry.register(Arc::new(PermissionHook));
    registry.register(Arc::new(AiConfigChangedHook::new("aiMcpServer")));
    registry.register(Arc::new(AiConfigChangedHook::new("aiSkill")));
    // 模型配置变更同样需要重建会话（由 AI 配置接口触发版本号自增）
}

// ---- 内部实现 ----

/// 在同一事务内校验用户名唯一，排除正在编辑的用户自身。
async fn ensure_unique_username(
    ctx: &mut HookContext<'_, '_>,
    self_id: Option<&str>,
) -> Result<(), ApiError> {
    // ---- 用户名为空或元数据缺失时跳过 ----
    let Some(username) = text(ctx.row.get("username")).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let Some(meta) = ctx.registry.get("user") else { return Ok(()) };
    let mut query = Query::of(meta);
    query.where_eq("username", SqlValue::Str(username.clone()));
    let rows = ctx.db.select_all_on(ctx.tx, &query).await?;
    if let Some(existing) = rows.first() {
        if text(existing.get("id")).as_deref() != self_id {
            return Err(ApiError::bad_request(format!("账号「{}」已存在", username)));
        }
    }
    Ok(())
}

/// 全量替换用户角色关联，先删后插且复用当前事务。
async fn sync_roles(ctx: &mut HookContext<'_, '_>, raw: Option<&Value>) -> Result<(), ApiError> {
    let Some(raw) = raw else { return Ok(()) };
    let Some(uid) = text(ctx.row.get("id")) else { return Ok(()) };
    let ids = parse_ids(raw);
    let Some(link_meta) = ctx.registry.get("userRole") else { return Ok(()) };
    let Some(role_meta) = ctx.registry.get("role") else { return Ok(()) };
    // ---- 按主键删除旧关联 ----
    let delete_col = link_meta.field("userId").ok_or_else(|| ApiError::internal("用户角色关联字段缺失"))?.column;
    let dialect = ctx.tx.dialect();
    let impl_ = dialect_impl(dialect);
    let where_clause = format!(
        "{} = {}",
        impl_.quote(delete_col),
        impl_.placeholder(1)
    );
    let sql = sql::render(
        dialect,
        "delete_rows",
        &json!({"target": impl_.quote(link_meta.table), "where": where_clause}),
    )?;
    let stmt = SqlStatement {
        sql,
        params: vec![SqlValue::Str(uid.clone())],
    };
    ctx.db.execute_on(ctx.tx, &stmt).await?;
    if ids.is_empty() {
        return Ok(());
    }
    // ---- 仅插入真实存在的角色，避免外键冲突 ----
    let mut q = Query::of(role_meta);
    q.in_values("id", ids.iter().cloned().map(SqlValue::Str).collect());
    for role in ctx.db.select_all_on(ctx.tx, &q).await? {
        if let Some(role_id) = text(role.get("id")) {
            let mut link = Map::new();
            link.insert("userId".into(), Value::String(uid.clone()));
            link.insert("roleId".into(), Value::String(role_id));
            ctx.db.insert(ctx.tx, link_meta, &link).await?;
        }
    }
    Ok(())
}

/// 判断待删除用户是否为最后一个超级管理员。
async fn is_last_super_admin(
    ctx: &mut HookContext<'_, '_>,
    uid: Option<&str>,
) -> Result<bool, ApiError> {
    let Some(uid) = uid else { return Ok(false) };
    let Some(role_meta) = ctx.registry.get("role") else { return Ok(false) };
    let Some(link_meta) = ctx.registry.get("userRole") else { return Ok(false) };
    // ---- 找到超级管理员角色与全部关联用户 ----
    let mut q = Query::of(role_meta);
    q.where_eq("code", SqlValue::Str("SUPER_ADMIN".into()));
    let Some(super_role) = ctx.db.select_all_on(ctx.tx, &q).await?.first().and_then(|r| text(r.get("id"))) else {
        return Ok(false);
    };
    let mut lq = Query::of(link_meta);
    lq.where_eq("roleId", SqlValue::Str(super_role));
    let rows = ctx.db.select_all_on(ctx.tx, &lq).await?;
    let mut users = std::collections::BTreeSet::new();
    for row in &rows {
        if let Some(id) = text(row.get("userId")) {
            users.insert(id);
        }
    }
    Ok(users.contains(uid) && users.len() <= 1)
}

/// 解析数组或逗号分隔字符串中的非空 ID 并去重。
fn parse_ids(raw: &Value) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    match raw {
        Value::Array(items) => {
            for item in items {
                if let Some(s) = text(Some(item)) {
                    out.insert(s);
                }
            }
        }
        Value::String(text) => {
            for part in text.split(',') {
                let s = part.trim();
                if !s.is_empty() {
                    out.insert(s.to_string());
                }
            }
        }
        _ => {}
    }
    out.into_iter().collect()
}

/// 把字符串或数字统一转为文本，其余类型视为缺失。
fn text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}
