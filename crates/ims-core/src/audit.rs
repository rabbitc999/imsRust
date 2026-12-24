//! 审计日志：与业务写入共用同一事务句柄，失败不掩盖主错误，敏感信息统一脱敏。

use ims_common::util::{format_datetime, now, redact, truncate};
use ims_db::session::{Db, Tx};
use ims_security::LoginUser;
use serde_json::{Map, Value};
use tracing::warn;

/// 审计详情上限（字符）。
const DETAIL_LIMIT: usize = 180;

/// 审计服务。
#[derive(Clone)]
pub struct AuditService {
    db: Db,
    meta: &'static ims_common::meta::ModelMeta,
}

/// 审计服务实现：事务内写入与异步写入两条路径。
impl AuditService {
/// 构造审计服务，绑定审计日志模型元数据。
    pub fn new(db: Db, meta: &'static ims_common::meta::ModelMeta) -> Self {
        Self { db, meta }
    }

    /// 在业务事务内写入审计记录，与实体、关联表一起提交。
    ///
    /// 审计失败只记录应用日志，不把已通过校验的业务写入回滚。
    #[allow(clippy::too_many_arguments)]
    pub async fn record_tx(
        &self,
        tx: &mut Tx<'_>,
        user: Option<&LoginUser>,
        action: &str,
        model: &str,
        target: Option<&str>,
        detail: &str,
        elapsed_ms: i64,
        success: bool,
        ip: &str,
    ) {
        // ---- 组装审计行，详情先折叠换行再脱敏截断 ----
        let mut row = Map::new();
        row.insert("actorId".into(), Value::String(user.map(|u| u.id.clone()).unwrap_or_default()));
        row.insert("actorName".into(), Value::String(user.map(|u| u.name.clone()).unwrap_or_else(|| "anonymous".into())));
        row.insert("action".into(), Value::String(action.into()));
        row.insert("model".into(), Value::String(model.into()));
        row.insert("targetId".into(), Value::String(target.unwrap_or("").into()));
        let text = format!(
            "{} | {}ms | {}",
            truncate(&redact(detail.replace('\n', " ").trim()), DETAIL_LIMIT),
            elapsed_ms,
            if success { "成功" } else { "失败" }
        );
        row.insert("detail".into(), Value::String(text));
        row.insert("ip".into(), Value::String(ip.to_string()));
        row.insert("createdAt".into(), Value::String(format_datetime(&now())));
        // ---- 写入失败仅告警，不回滚已通过校验的业务事务 ----
        if let Err(err) = self.db.insert(tx, self.meta, &row).await {
            warn!("[ims] 审计日志写入失败：{}", redact(&err.to_string()));
        }
    }

    /// 非事务路径的异步落库，供工具调用与后台任务使用，不阻塞主请求。
    #[allow(clippy::too_many_arguments)]
    pub fn record_async(
        &self,
        user: Option<&LoginUser>,
        action: &str,
        model: &str,
        target: Option<&str>,
        detail: &str,
        elapsed_ms: i64,
        success: bool,
        ip: &str,
    ) {
        // ---- 先克隆所需数据，避免借用跨越 spawn 边界 ----
        let db = self.db.clone();
        let meta = self.meta;
        let actor_id = user.map(|u| u.id.clone()).unwrap_or_default();
        let actor_name = user.map(|u| u.name.clone()).unwrap_or_else(|| "anonymous".into());
        let action = action.to_string();
        let model = model.to_string();
        let target = target.unwrap_or("").to_string();
        let detail = truncate(&redact(detail.replace('\n', " ").trim()), DETAIL_LIMIT);
        let ip = ip.to_string();
        // ---- 后台任务中独立开事务落库 ----
        tokio::spawn(async move {
            let mut row = Map::new();
            row.insert("actorId".into(), Value::String(actor_id));
            row.insert("actorName".into(), Value::String(actor_name));
            row.insert("action".into(), Value::String(action));
            row.insert("model".into(), Value::String(model));
            row.insert("targetId".into(), Value::String(target));
            row.insert("detail".into(), Value::String(format!("{} | {}ms | {}", detail, elapsed_ms, if success { "成功" } else { "失败" })));
            row.insert("ip".into(), Value::String(ip));
            row.insert("createdAt".into(), Value::String(format_datetime(&now())));
            match async {
                let mut tx = db.begin().await?;
                let id = db.insert(&mut tx, meta, &row).await?;
                tx.commit().await.map_err(|e| ims_common::ApiError::internal(e.to_string()))?;
                Ok::<String, ims_common::ApiError>(id)
            }.await {
                Ok(_) => {}
                Err(err) => warn!("[ims] 异步审计写入失败：{}", redact(&err.to_string())),
            }
        });
    }
}
