//! 应用状态与当前登录用户提取器。
//!
//! 除登录与健康检查外，所有请求都在提取阶段从数据库重建权限快照，
//! 令牌只提供 `uid / ver / exp`，因此权限变更立即生效。

use crate::error::{ApiErrorResponse, ApiResult};
use axum::extract::FromRequestParts;
use axum::http::header::HeaderMap;
use axum::http::request::Parts;
use ims_ai::AiEngine;
use ims_ai::portal::PortalAiEngine;
use ims_common::ApiError;
use ims_bot::BotGateway;
use ims_config::AppConfig;
use ims_core::AppServices;
use ims_db::dialect_manager::DialectManager;
use ims_i18n::StringCatalog;
use ims_infra::{build_bus, build_cache, Cache, MessageBus};
use ims_security::{LoginUser, PortalUser};
use std::path::PathBuf;
use std::sync::Arc;

/// 全局共享状态。
pub struct AppState {
    /// 业务服务集合，集中承载认证、模型增删改查与示例系统逻辑。
    pub services: Arc<AppServices>,
    /// 管理端智能助手引擎；未部署时为 `None`。
    pub ai: Option<Arc<AiEngine>>,
    /// 机器人与外部通道网关；未部署时为 `None`，同时决定灰度比对是否启用。
    pub bot: Option<Arc<BotGateway>>,
    /// 用户侧智能助手引擎；与管理端会话和工具集隔离，未部署时为 `None`。
    pub portal_ai: Option<Arc<PortalAiEngine>>,
    /// 管理端静态页面目录。
    pub static_dir: PathBuf,
    /// 教师端静态页面目录。
    pub teacher_static_dir: PathBuf,
    /// 学生端静态页面目录。
    pub student_static_dir: PathBuf,
    /// 运行配置是否声明智能助手可用，用于页面能力展示。
    pub ai_available: bool,
    /// 统一运行配置快照，来自 `config.toml` 与环境变量覆盖。
    pub config: Arc<AppConfig>,
    /// 缓存适配层；未配置外部服务时由内存实现承担。
    pub cache: Arc<dyn Cache>,
    /// 异步事件总线；未配置外部服务时由内存实现承担。
    pub bus: Arc<dyn MessageBus>,
    /// 当前 SQL 方言管理器。
    pub dialect: DialectManager,
    /// 可选页面模板目录，开启后挂载在管理端 `/vue-shell/` 下。
    pub vue_shell_dir: Option<PathBuf>,
    /// 多语言字符串目录，提供项目名称与全部可配置显示文案。
    pub strings: Arc<StringCatalog>,
}

/// 构造测试用的内存基础设施，避免回归测试依赖外部中间件。
pub fn memory_infra() -> (Arc<dyn Cache>, Arc<dyn MessageBus>) {
    (
        build_cache("memory", "", "ims:", 64, 60),
        build_bus(false, "", "", "", ""),
    )
}

/// 智能助手按需取用：未部署时统一返回 404 业务提示，避免调用方直接处理 `None`。
impl AppState {
    /// 取管理端智能助手；AI 未部署时给出业务提示。
    pub fn require_ai(&self) -> ApiResult<&Arc<AiEngine>> {
        self.ai
            .as_ref()
            .ok_or_else(|| ApiErrorResponse(ApiError::not_found("智能助手暂未开放")))
    }

    /// 取用户侧智能助手；未部署时给出业务提示。
    pub fn require_portal_ai(&self) -> ApiResult<&Arc<PortalAiEngine>> {
        self.portal_ai
            .as_ref()
            .ok_or_else(|| ApiErrorResponse(ApiError::not_found("智能助手暂未开放")))
    }
}

/// 已认证的登录用户提取器。
pub struct AuthUser(pub LoginUser);

/// 从 `Authorization` 头解析管理端身份，每请求从库重建权限快照。
impl FromRequestParts<Arc<AppState>> for AuthUser {
    type Rejection = ApiErrorResponse;

    /// 提取失败统一转为业务错误，不向客户端暴露令牌解析细节。
    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let header = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let user = state.services.auth.authenticate(header).await?;
        Ok(Self(user))
    }
}

/// 已认证的用户侧身份提取器；校验侧别、入口编号并从库重建权限快照。
pub struct PortalAuth(pub PortalUser);

/// 用户侧身份入口，按入口编号隔离教师端与学生端，令牌侧别不符即拒绝。
impl PortalAuth {
    /// 从请求头解析指定入口的用户侧身份。
    pub async fn extract(
        parts: &mut Parts,
        state: &Arc<AppState>,
        portal: &str,
    ) -> Result<Self, ApiErrorResponse> {
        let header = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let user = state.services.portal_auth.authenticate(header, portal).await?;
        Ok(Self(user))
    }
}

/// 教师端身份提取器。
pub struct TeacherUser(pub PortalUser);

/// 教师端身份提取器，固定以 `teacher` 作为入口编号校验令牌。
impl FromRequestParts<Arc<AppState>> for TeacherUser {
    type Rejection = ApiErrorResponse;

    /// 复用 `PortalAuth::extract`，侧别或入口不符时按未登录处理。
    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        PortalAuth::extract(parts, state, "teacher").await.map(|v| Self(v.0))
    }
}

/// 学生端身份提取器。
pub struct StudentUser(pub PortalUser);

/// 学生端身份提取器，固定以 `student` 作为入口编号校验令牌。
impl FromRequestParts<Arc<AppState>> for StudentUser {
    type Rejection = ApiErrorResponse;

    /// 复用 `PortalAuth::extract`，侧别或入口不符时按未登录处理。
    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        PortalAuth::extract(parts, state, "student").await.map(|v| Self(v.0))
    }
}

/// 从请求头中取客户端来源地址，仅用于审计。
pub fn client_ip(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| headers.get("x-real-ip").and_then(|v| v.to_str().ok()).map(str::to_string))
        .unwrap_or_else(|| "-".to_string())
}
