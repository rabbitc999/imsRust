//! 超级管理员运维：运行日志保留策略与清空系统数据的二次确认。

use crate::registry::ModelRegistry;
use crate::seed::DataInitializer;
use ims_common::util::redact;
use ims_common::ApiError;
use ims_db::dialect_manager::dialect_impl;
use ims_db::query::{Query, SqlStatement};
use ims_db::session::Db;
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::{LoginUser, PasswordHasher};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// 运维服务。
pub struct MaintenanceService {
    db: Db,
    registry: &'static ModelRegistry,
    initializer: DataInitializer,
    log_file: String,
    tokens: Mutex<HashMap<String, (String, Instant)>>,
}

/// 运维服务实现：日志保留策略与二次确认的数据清空。
impl MaintenanceService {
/// 构造运维服务，确认令牌保存在进程内。
    pub fn new(db: Db, registry: &'static ModelRegistry, initializer: DataInitializer, log_file: String) -> Self {
        Self { db, registry, initializer, log_file, tokens: Mutex::new(HashMap::new()) }
    }

    /// 读取运行日志保留天数与当前日志路径。
    pub async fn log_settings(&self) -> Result<Value, ApiError> {
        let days = self.read_retention().await?.unwrap_or(30);
        Ok(serde_json::json!({"retentionDays": days, "logFile": self.log_file}))
    }

    /// 修改日志保留天数，范围 0–3650，0 表示长期保留。
    pub async fn set_log_settings(&self, body: &serde_json::Map<String, Value>) -> Result<Value, ApiError> {
        // ---- 校验范围后在事务内 upsert 设置项 ----
        let days = body.get("retentionDays").and_then(Value::as_i64)
            .ok_or_else(|| ApiError::bad_request("请填写有效的保留天数"))?;
        if !(0..=3650).contains(&days) {
            return Err(ApiError::bad_request("保留天数需在 0 至 3650 之间"));
        }
        let value = days.to_string();
        let meta = self.registry.require_internal("sysSetting")?;
        let mut q = Query::of(meta);
        q.where_eq("settingKey", SqlValue::Str("logRetentionDays".into()));
        let existing = self.db.select_all(&q).await?.first()
            .and_then(|r| r.get("id")).and_then(Value::as_str).map(str::to_string);
        // ---- 保留天数写入 sysSetting ----
        let mut tx = self.db.begin().await?;
        let mut row = serde_json::Map::new();
        row.insert("settingValue".into(), Value::String(value));
        match existing {
            Some(id) => { self.db.update(&mut tx, meta, &id, &row).await?; }
            None => {
                row.insert("settingKey".into(), Value::String("logRetentionDays".into()));
                self.db.insert(&mut tx, meta, &row).await?;
            }
        }
        tx.commit().await.map_err(internal)?;
        self.log_settings().await
    }

    /// 按保留天数归档审计日志，0 表示长期保留。
    pub async fn archive_logs(&self) -> Result<u64, ApiError> {
        // ---- 未配置或 0 天表示长期保留 ----
        let Some(days) = self.read_retention().await? else { return Ok(0) };
        if days == 0 {
            return Ok(0);
        }
        // ---- 按 createdAt 早于截止时间的条件删除 ----
        let meta = self.registry.require_internal("auditLog")?;
        let column = meta.field("createdAt").ok_or_else(|| ApiError::internal("审计日志时间字段缺失"))?.column;
        let cutoff = (chrono::Local::now().naive_local() - chrono::Duration::days(days))
            .format("%Y-%m-%d %H:%M:%S").to_string();
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        let where_clause = format!(
            "{} < {}",
            impl_.quote(column),
            impl_.placeholder(1)
        );
        let sql = sql::render(
            dialect,
            "delete_rows",
            &json!({"target": impl_.quote(meta.table), "where": where_clause}),
        )?;
        let stmt = SqlStatement {
            sql,
            params: vec![SqlValue::Str(cutoff)],
        };
        self.db.execute(&stmt).await
    }

    /// 校验当前账号密码，签发一次性清空确认令牌，5 分钟有效。
    pub async fn verify_reset(&self, user: &LoginUser, password: &str) -> Result<Value, ApiError> {
        // ---- 校验当前账号密码 ----
        let meta = self.registry.require_internal("user")?;
        let row = self.db.find_by_id(meta, &user.id).await?
            .ok_or_else(|| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        let stored = row.get("passwordHash").and_then(Value::as_str).unwrap_or("");
        if !PasswordHasher::matches(password, stored) {
            return Err(ApiError::bad_request("密码不正确"));
        }
        // ---- 签发一次性令牌，5 分钟内有效 ----
        let token = ims_common::util::new_id();
        self.tokens.lock().insert(token.clone(), (user.id.clone(), Instant::now()));
        Ok(serde_json::json!({"token": token, "expiresInSeconds": 300}))
    }

    /// 凭一次性令牌与固定确认语清空业务数据，成功后旧会话失效。
    pub async fn execute_reset(&self, user: &LoginUser, token: &str, confirmation: &str) -> Result<Value, ApiError> {
        // ---- 先清理过期令牌并消费当前令牌 ----
        {
            let mut guard = self.tokens.lock();
            guard.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(300));
            match guard.get(token) {
                Some((uid, _)) if uid == &user.id => { guard.remove(token); }
                _ => return Err(ApiError::bad_request("确认令牌无效或已过期，请重新验证密码")),
            }
        }
        // ---- 固定确认语校验后执行重置 ----
        if confirmation != "清空所有数据" {
            return Err(ApiError::bad_request("确认语不正确"));
        }
        let deleted = self.initializer.reset_data(&user.id).await?;
        Ok(serde_json::json!({"deleted": deleted}))
    }

    /// 读取日志保留天数配置，缺失或非法时返回 None。
    async fn read_retention(&self) -> Result<Option<i64>, ApiError> {
        let meta = self.registry.require_internal("sysSetting")?;
        let mut q = Query::of(meta);
        q.where_eq("settingKey", SqlValue::Str("logRetentionDays".into()));
        Ok(self.db.select_all(&q).await?.first()
            .and_then(|r| r.get("settingValue").and_then(Value::as_str))
            .and_then(|s| s.parse().ok()))
    }
}

/// 将数据库错误包装为不泄露细节的内部错误。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ims_common::Status::Internal,
        format!("服务暂时不可用：{}", redact(&err.to_string())),
    )
}
