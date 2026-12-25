//! 运行支撑状态查询：向管理端展示缓存、异步事件通道与运行配置的当前状态。

use crate::error::ApiResult;
use crate::state::{AppState, AuthUser};
use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;

/// 发布异步业务事件；消息通道异常不影响已经提交的数据库事务。
pub async fn publish(state: &Arc<AppState>, event_type: &str, payload: Value) {
    let event = ims_infra::envelope(event_type, payload);
    if let Err(err) = state.bus.publish(event).await {
        tracing::warn!("[ims] 异步事件发布失败，不影响业务结果：{}", err.message);
    }
}

/// 将缓存后端名称转换为面向用户的中文说明。
fn cache_label(backend: &str) -> &'static str {
    if backend.eq_ignore_ascii_case("redis") {
        "高速缓存"
    } else {
        "本地缓存"
    }
}

/// 将消息通道名称转换为面向用户的中文说明。
fn bus_label(backend: &str) -> &'static str {
    if backend.eq_ignore_ascii_case("rabbitmq") {
        "消息队列"
    } else {
        "本地消息"
    }
}

/// GET /api/admin/infra/status：查询缓存、消息总线、数据库方言与关键开关状态。
/// 需管理端 `AuthUser` 身份；只读探测健康状态，凭据类配置不出现在响应中。
pub async fn status(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
) -> ApiResult<Json<Value>> {
    // ---- 健康检查：只读探测缓存与消息通道，异常降级为连接异常提示 ----
    let cache = state.cache.health().await;
    let bus = state.bus.health().await;
    let config = &state.config;
    // ---- 结果汇总：输出数据库方言、页面模板可用性与关键功能开关，不含凭据 ----
    Ok(Json(json!({
        "cache": {
            "enabled": config.cache.enabled,
            "backend": cache_label(cache.backend),
            "ready": cache.ready,
            "detail": if cache.ready { "运行正常" } else { "连接异常，请检查服务配置" }
        },
        "bus": {
            "enabled": config.rabbitmq.enabled,
            "backend": bus_label(bus.backend),
            "ready": bus.ready,
            "detail": if bus.ready { "运行正常" } else { "连接异常，请检查服务配置" }
        },
        "database": {
            "dialect": match state.dialect.current() {
                ims_db::Dialect::MySql => "mysql",
                ims_db::Dialect::Sqlite => "sqlite",
                ims_db::Dialect::Postgres => "postgres",
            },
            "mode": if state.dialect.current() == ims_db::Dialect::Postgres {
                "标准运行"
            } else {
                "兼容模式（构建就绪）"
            }
        },
        "vueShell": {
            "enabled": config.server.vue_shell_enabled,
            "available": state.vue_shell_dir.as_ref().is_some_and(|dir| dir.join("index.html").is_file())
        },
        "config": {
            "mockVerify": config.auth.mock_verify,
            "paymentMode": config.payment.mode.to_ascii_uppercase(),
            "smsEnabled": config.features.sms_enabled,
            "auditEnabled": config.features.audit_enabled,
            "aiAvailable": config.ai.available
        }
    })))
}
