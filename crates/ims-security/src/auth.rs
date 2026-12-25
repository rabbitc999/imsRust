//! 认证、实时权限快照与令牌失效管理。
//!
//! 权限表、角色表、用户表只通过传入的 `ModelMeta` 访问，安全层不认识具体业务模型，
//! 因此依赖方向保持 `ims-security → ims-db → ims-common`。

use crate::login_user::{DataScope, LoginUser};
use crate::password::PasswordHasher;
use crate::token::TokenService;
use ims_common::meta::ModelMeta;
use ims_common::error::Status;
use ims_common::ApiError;
use ims_db::query::Query;
use ims_db::session::Db;
use ims_db::value::SqlValue;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// 认证所需五张元数据表，由启动装配从模型注册表注入。
#[derive(Clone, Copy)]
pub struct AuthMetas {
    pub user: &'static ModelMeta,
    pub role: &'static ModelMeta,
    pub permission: &'static ModelMeta,
    pub user_role: &'static ModelMeta,
    pub role_permission: &'static ModelMeta,
}

/// 登录与会话服务。
pub struct AuthService {
    db: Db,
    tokens: TokenService,
    metas: AuthMetas,
}

/// 登录结果：令牌与当次权限快照。
pub struct AuthResult {
    /// 本次登录签发的无状态签名令牌。
    pub token: String,
    /// 登录时从库重建的当前用户权限快照。
    pub user: LoginUser,
}

/// 认证、权限快照与令牌失效的业务实现。
impl AuthService {
    /// 绑定数据库、令牌服务与认证元数据表，由启动装配注入。
    pub fn new(db: Db, tokens: TokenService, metas: AuthMetas) -> Self {
        Self { db, tokens, metas }
    }

    /// 令牌服务引用，供需要签发令牌的流程复用。
    pub fn tokens(&self) -> &TokenService {
        &self.tokens
    }

    /// 根据 `Authorization` 头解析当前用户，并校验令牌版本与账号状态。
    pub async fn authenticate(&self, header: Option<&str>) -> Result<LoginUser, ApiError> {
        let token = header
            .and_then(|h| h.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        let claims = self.tokens.verify(token)?;
        if !TokenService::is_admin(&claims) {
            return Err(ApiError::unauthorized("登录状态已失效，请重新登录"));
        }
        let user = self.load(&claims.uid).await?;
        if claims.ver != user.token_version {
            return Err(ApiError::unauthorized("登录状态已失效，请重新登录"));
        }
        Ok(user)
    }

    /// 账号密码登录；登录成功时按需要静默升级旧哈希。
    pub async fn login(&self, username: &str, password: &str) -> Result<AuthResult, ApiError> {
        if username.trim().is_empty() || password.is_empty() {
            return Err(ApiError::bad_request("请输入账号和密码"));
        }
        let mut query = Query::of(self.metas.user);
        query.where_eq("username", SqlValue::Str(username.trim().to_string()));
        let found = self.db.select_all(&query).await?;
        let row = found
            .first()
            .ok_or_else(|| ApiError::unauthorized("账号或密码不正确"))?;
        if text(row, "status").as_deref() == Some("DISABLED") {
            return Err(ApiError::forbidden("账号已停用，请联系管理员"));
        }
        let stored = text(row, "passwordHash").unwrap_or_default();
        if !PasswordHasher::matches(password, &stored) {
            return Err(ApiError::unauthorized("账号或密码不正确"));
        }
        let uid = text(row, "id").ok_or_else(|| ApiError::unauthorized("账号或密码不正确"))?;
        if PasswordHasher::needs_upgrade(&stored) {
            let mut tx = self.db.begin().await?;
            let upgrade = PassHashUpgrade { id: uid.clone(), hash: PasswordHasher::hash(password) };
            self.db
                .update(
                    &mut tx,
                    self.metas.user,
                    &upgrade.id,
                    &json_map(&[("passwordHash", Value::String(upgrade.hash))]),
                )
                .await?;
            tx.commit().await.map_err(internal)?;
        }
        let user = self.load(&uid).await?;
        let token = self.tokens.issue(&user.id, user.token_version);
        Ok(AuthResult { token, user })
    }

    /// 按主键重建权限快照；账号停用或不存在直接拒绝。
    pub async fn load(&self, uid: &str) -> Result<LoginUser, ApiError> {
        let row = self
            .db
            .find_by_id(self.metas.user, uid)
            .await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        if text(&row, "status").as_deref() == Some("DISABLED") {
            return Err(ApiError::forbidden("账号已停用，请联系管理员"));
        }
        self.snapshot(&row).await
    }

    /// 由用户行装配权限快照：等级取角色最大值，数据范围取最宽档。
    pub async fn snapshot(&self, row: &Map<String, Value>) -> Result<LoginUser, ApiError> {
        let id = text(row, "id").unwrap_or_default();
        let mut role_query = Query::of(self.metas.user_role);
        role_query.where_eq("userId", SqlValue::Str(id.clone()));
        let links = self.db.select_all(&role_query).await?;
        let role_ids: Vec<String> = links.iter().filter_map(|r| text(r, "roleId")).collect();

        // ---- 角色汇总：等级取最大值，数据范围取最宽档，权限点取并集 ----
        let mut level = i32::MIN;
        let mut scope = DataScope::SELF;
        let mut permissions = BTreeSet::new();
        if !role_ids.is_empty() {
            let mut rq = Query::of(self.metas.role);
            rq.in_values("id", role_ids.iter().cloned().map(SqlValue::Str).collect());
            for role in self.db.select_all(&rq).await? {
                if let Some(v) = int_val(&role, "level") {
                    level = level.max(v as i32);
                }
                scope = scope.max(DataScope::parse(text(&role, "dataScope").as_deref()));
            }
            let mut rp = Query::of(self.metas.role_permission);
            rp.in_values("roleId", role_ids.iter().cloned().map(SqlValue::Str).collect());
            let perm_ids: Vec<String> = self
                .db
                .select_all(&rp)
                .await?
                .iter()
                .filter_map(|r| text(r, "permissionId"))
                .collect();
            if !perm_ids.is_empty() {
                let mut pq = Query::of(self.metas.permission);
                pq.in_values("id", perm_ids.iter().cloned().map(SqlValue::Str).collect());
                for perm in self.db.select_all(&pq).await? {
                    if let Some(code) = text(&perm, "code") {
                        permissions.insert(code);
                    }
                }
            }
        }
        if level == i32::MIN {
            level = 0;
        }
        // ---- 结果组装：按等级判定管理员并带上令牌失效版本 ----
        let version = int_val(row, "tokenVersion").unwrap_or(0);
        let is_admin = level >= ims_common::ModelPermission::ADMIN.level();
        Ok(LoginUser {
            id: id.clone(),
            username: text(row, "username").unwrap_or_default(),
            name: text(row, "name").unwrap_or_default(),
            avatar: text(row, "avatar").filter(|s| !s.is_empty()),
            level,
            permissions,
            data_scope: scope,
            dept_id: text(row, "deptId").filter(|s| !s.is_empty()),
            is_admin,
            token_version: version,
        })
    }

    /// 修改自己的密码，令牌版本加一并返回新令牌。
    pub async fn change_password(
        &self,
        current: &LoginUser,
        old_password: &str,
        new_password: &str,
    ) -> Result<String, ApiError> {
        let row = self
            .db
            .find_by_id(self.metas.user, &current.id)
            .await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        let stored = text(&row, "passwordHash").unwrap_or_default();
        if !PasswordHasher::matches(old_password, &stored) {
            return Err(ApiError::bad_request("原密码不正确"));
        }
        require_strong(new_password)?;
        let new_version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let body = json_map(&[
            ("passwordHash", Value::String(PasswordHasher::hash(new_password))),
            ("tokenVersion", Value::Number(new_version.into())),
        ]);
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.metas.user, &current.id, &body).await?;
        tx.commit().await.map_err(internal)?;
        Ok(self.tokens.issue(&current.id, new_version))
    }

    /// 退出登录：令牌版本加一，该用户全部已签发令牌失效。
    pub async fn logout(&self, current: &LoginUser) -> Result<(), ApiError> {
        let row = match self.db.find_by_id(self.metas.user, &current.id).await? {
            Some(row) => row,
            None => return Ok(()),
        };
        let version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let body = json_map(&[("tokenVersion", Value::Number(version.into()))]);
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.metas.user, &current.id, &body).await?;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// 管理员重置他人密码，同样使目标用户的旧令牌失效。
    pub async fn reset_password(&self, uid: &str, new_password: &str) -> Result<(), ApiError> {
        require_strong(new_password)?;
        let row = self
            .db
            .find_by_id(self.metas.user, uid)
            .await?
            .ok_or_else(|| ApiError::not_found("用户不存在"))?;
        let version = int_val(&row, "tokenVersion").unwrap_or(0) + 1;
        let body = json_map(&[
            ("passwordHash", Value::String(PasswordHasher::hash(new_password))),
            ("tokenVersion", Value::Number(version.into())),
        ]);
        let mut tx = self.db.begin().await?;
        self.db.update(&mut tx, self.metas.user, uid, &body).await?;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }
}

// ---- 辅助 ----

/// 登录成功后静默升级旧密码哈希时使用的更新载荷。
struct PassHashUpgrade {
    id: String,
    hash: String,
}

/// 校验新密码的最低长度；强度策略由业务层按需扩展。
fn require_strong(password: &str) -> Result<(), ApiError> {
    if password.len() < 6 {
        return Err(ApiError::bad_request("新密码至少 6 位"));
    }
    Ok(())
}

/// 把底层数据库错误转为脱敏后的 500 业务异常，避免泄漏连接信息。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(Status::Internal, format!("服务暂时不可用：{}", ims_common::util::redact(&err.to_string())))
}

/// 从行数据读取字符串或数字文本。
pub fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// 从行数据读取整数。
pub fn int_val(row: &Map<String, Value>, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

/// 把键值对列表组装为行更新使用的 JSON 对象。
fn json_map(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}
