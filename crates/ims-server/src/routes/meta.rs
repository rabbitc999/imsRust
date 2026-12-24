//! 元数据接口：侧边菜单、模型 schema、模块状态、公开品牌信息与字符串目录。

use crate::error::ApiResult;
use crate::state::{AuthUser, AppState};
use axum::extract::{Path as AxumPath, Query, State};
use axum::Json;
use ims_common::ApiError;
use ims_i18n::{available_locales, is_valid_locale, StringCatalog};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// GET /api/nav：按当前权限生成侧边菜单。
/// 需管理端 `AuthUser` 身份；不可见菜单项由 `meta` 服务依据权限快照过滤。
pub async fn nav(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Value>> {
    Ok(Json(Value::Array(state.services.meta.nav(&user).await?)))
}

/// GET /api/models/{key}/schema：读取指定模型的字段与操作元数据。
/// 需管理端 `AuthUser` 身份；未知模型或无权模型由业务服务拒绝。
pub async fn schema(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(key): AxumPath<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(state.services.meta.schema(&user, &key).await?))
}

/// GET /api/ai/module：读取智能助手模块开关状态，免认证。
/// 未部署引擎时仅返回 `enabled:false` 与配置可用性，不暴露内部实现。
pub async fn ai_module(State(state): State<Arc<AppState>>) -> Json<Value> {
    match &state.ai {
        Some(ai) => Json(ai.module().await),
        None => Json(serde_json::json!({"enabled": false, "available": state.ai_available})),
    }
}

/// GET /api/brand：公开品牌信息，无需登录。
/// 数据库未单独设置站点名时回退到字符串目录中的项目名称。
pub async fn brand(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    let mut brand = state.services.settings.brand().await?;
    let site = brand.get("siteName").map(String::as_str).unwrap_or("").trim().to_string();
    if site.is_empty() {
        brand.insert("siteName".into(), state.strings.project_name());
    }
    Ok(Json(serde_json::to_value(brand).unwrap_or(Value::Null)))
}

/// GET /api/strings：公开扁平字符串字典，供页面读取项目名称与显示文案。
/// 仅当 `[i18n].enabled` 为真时支持 `?locale=en_us` 切换语言；
/// 非法语言标识或语言包不可用时静默回退启动期目录，不影响页面加载。
pub async fn strings(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Json<Value> {
    let catalog = select_catalog(&state, params.get("locale").map(String::as_str));
    Json(serde_json::to_value(catalog.as_map()).unwrap_or(Value::Null))
}

/// GET /api/i18n/locales：公开多语言开关、默认语言与可用语言列表。
/// 可用语言来自配置目录扫描，浏览器持久化标志仅在框架启用时为真。
pub async fn locales(State(state): State<Arc<AppState>>) -> Json<Value> {
    let i18n = &state.config.i18n;
    Json(json!({
        "enabled": i18n.enabled,
        "browserPersist": i18n.enabled && i18n.browser_persist,
        "defaultLocale": state.strings.locale(),
        "current": state.strings.locale(),
        "locales": available_locales(Path::new(&i18n.dir)),
    }))
}

/// 按请求语言选取字符串目录；未启用多语言、语言标识非法或加载失败时，
/// 回退启动期目录，避免单条错误请求影响全局状态。
fn select_catalog(state: &AppState, requested: Option<&str>) -> Arc<StringCatalog> {
    if !state.config.i18n.enabled {
        return state.strings.clone();
    }
    let Some(locale) = requested else {
        return state.strings.clone();
    };
    if !is_valid_locale(locale) {
        return state.strings.clone();
    }
    match StringCatalog::load(
        Path::new(&state.config.i18n.dir),
        locale,
        &state.config.i18n.fallback,
    ) {
        Ok(catalog) if catalog.locale() == state.strings.locale() => state.strings.clone(),
        Ok(catalog) => Arc::new(catalog),
        Err(_) => state.strings.clone(),
    }
}

/// 未知路径统一返回业务 404，不暴露框架信息。
pub fn not_found() -> ApiError {
    ApiError::not_found("请求的内容不存在")
}
