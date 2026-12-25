//! 全部 HTTP 路由装配与静态页面托管。
//!
//! 接口路径与请求响应的形状与现网保持一致；`/api` 未匹配路径统一返回业务错误体，
//! 其余未匹配路径回落到单页应用入口，保证前端路由刷新不报 404。

/// 管理端智能助手接口：对话、流式输出、会话与模型配置。
pub mod ai;
/// 管理端认证接口：登录、当前用户、改密、注销与健康检查。
pub mod auth;
/// 机器人通道与外部客户端接口。
pub mod bot;
/// 毕业论文全过程管理接口，三端各自校验身份与归属。
pub mod dissertation;
/// 试卷答题接口：管理端配置统计、教师出题评分与学生在线答题。
pub mod exam;
/// 文件、头像与业务记录附件接口。
pub mod files;
/// 运行支撑状态查询与异步事件发布。
pub mod infra;
/// 管理端服务器运行日志查询，仅超级管理员可访问。
pub mod logs;
/// 元数据接口：菜单、模型 schema、品牌与语言包文案。
pub mod meta;
/// 通用模型接口：分页查询、增删改、批量删除与导入导出。
pub mod models;
/// 支付接口：学生下单查单、模拟收银台、实际回调与管理端配置。
pub mod payment;
/// 用户侧智能助手接口，与管理端会话及工具集隔离。
pub mod portal_ai;
/// 用户侧与管理端账号认证及用户管理接口。
pub mod portal_auth;
/// 用户侧分类文件接口：学生毕业论文与教师简历。
pub mod portal_files;
/// 角色与权限矩阵接口。
pub mod roles;
/// 教师端学生成绩导出与打印数据接口。
pub mod score_export;
/// 系统图像设置接口。
pub mod settings;
/// 工作台统计与工单报表导出接口。
pub mod stats;
/// 指导教师调查问卷接口：配置、统计与打分。
pub mod survey;
/// 超级管理员运维接口：日志策略与数据清空确认。
pub mod system;
/// 用户级界面配置接口。
pub mod views;

use crate::error::ApiResult;
use crate::state::AppState;
use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::Arc;
use tracing::warn;

/// 组装管理端路由树，并挂载静态资源与灰度比对中间件。
pub fn build_admin_router(state: Arc<AppState>) -> Router {
    let admin_static = state.static_dir.clone();
    Router::new()
        .nest("/api", admin_api())
        .nest("/api", external_api())
        .route("/vue-shell", get(vue_shell_entry))
        .route("/vue-shell/{*path}", get(vue_shell_asset))
        .fallback(move |uri: Uri| static_or_spa(admin_static.clone(), uri))
        .layer(axum::middleware::from_fn_with_state(state.clone(), shadow_diff))
        .layer(axum::middleware::from_fn(access_log))
        .with_state(state)
}

/// 管理端接口表，独立端口与三端合并端口共用。
fn admin_api() -> Router<Arc<AppState>> {
    Router::new()
        // ---- 认证与元数据 ----
        .route("/auth/login", post(auth::login))
        .route("/auth/me", get(auth::me))
        .route("/auth/password", post(auth::change_password))
        .route("/auth/logout", post(auth::logout))
        .route("/health", get(auth::health))
        .route("/nav", get(meta::nav))
        .route("/brand", get(meta::brand))
        .route("/strings", get(meta::strings))
        .route("/i18n/locales", get(meta::locales))
        .route("/ai/module", get(meta::ai_module))
        .route("/models/{key}/schema", get(meta::schema))
        // ---- 通用模型 ----
        .route("/models/{key}", get(models::page).post(models::create))
        .route("/models/{key}/batch-delete", post(models::batch_delete))
        .route("/models/{key}/transfer/export", get(models::export_table))
        .route("/models/{key}/transfer/import", post(models::import_table))
        .route(
            "/models/{key}/{id}",
            get(models::get).put(models::update).delete(models::delete),
        )
        // ---- 界面配置与系统设置 ----
        .route("/views/{modelKey}", get(views::get).put(views::save))
        .route("/settings", get(settings::all).put(settings::save))
        .route("/settings/brand-cache/refresh", post(settings::refresh_brand_cache))
        // ---- 角色与权限 ----
        .route("/roles", get(roles::roles).post(roles::create_role))
        .route("/roles/{id}", axum::routing::delete(roles::delete_role))
        .route("/roles/{id}/permissions", get(roles::role_permissions).put(roles::replace_permissions))
        .route("/permissions", get(roles::permissions))
        // ---- 统计与报表 ----
        .route("/stats", get(stats::stats))
        .route("/stats/tickets.csv", get(stats::tickets_csv))
        // ---- 文件、头像与业务附件 ----
        .route("/files", post(files::upload))
        .route("/files/{id}/raw", get(files::raw))
        .route("/files/{id}/download", get(files::download))
        .route("/files/{id}", axum::routing::delete(files::delete))
        .route("/profile/avatar", post(files::upload_avatar).delete(files::clear_avatar))
        .route(
            "/models/{model}/{recordId}/attachments",
            get(files::record_attachments).post(files::attach_record),
        )
        .route(
            "/models/{model}/{recordId}/attachments/{attachmentId}/download",
            get(files::download_record_attachment),
        )
        .route(
            "/models/{model}/{recordId}/attachments/{attachmentId}",
            axum::routing::delete(files::detach_record),
        )
        // ---- 运维 ----
        .route("/system/log-settings", get(system::log_settings).put(system::set_log_settings))
        .route("/system/data-reset/verify", post(system::verify_reset))
        .route("/system/data-reset/execute", post(system::execute_reset))
        // ---- 智能助手 ----
        .route("/ai/status", get(ai::status))
        .route("/ai/chat", post(ai::chat))
        .route("/ai/chat/stream", post(ai::chat_stream))
        .route("/ai/cancel", post(ai::cancel))
        .route("/ai/conversations", get(ai::conversations).post(ai::create_conversation))
        .route(
            "/ai/conversations/{id}",
            get(ai::conversation).put(ai::rename_conversation).delete(ai::delete_conversation),
        )
        .route("/ai/history", get(ai::history))
        .route("/ai/reset", post(ai::reset))
        .route("/ai/reload", post(ai::reload))
        .route("/ai/config", get(ai::config))
        .route("/ai/config/access-options", get(ai::access_options))
        .route("/ai/config/module", axum::routing::put(ai::set_module))
        .route("/ai/config/models", post(ai::create_model))
        .route(
            "/ai/config/models/{id}",
            axum::routing::put(ai::update_model).delete(ai::delete_model),
        )
        // ---- 用户侧管理接口（仅管理端端口） ----
        .route("/admin/portals", get(portal_auth::admin_portals).post(portal_auth::admin_create_portal))
        .route("/admin/portal-users", get(portal_auth::admin_portal_users))
        .route("/admin/portal-users/{id}", get(portal_auth::admin_portal_user))
        .route("/admin/portal-users/{id}/status", axum::routing::patch(portal_auth::admin_set_portal_user_status))
        .route("/admin/portal-users/{id}/clear-password", post(portal_auth::admin_clear_portal_password))
        .route("/admin/email-settings", get(portal_auth::admin_email_settings).put(portal_auth::admin_save_email_settings))
        .route("/admin/sms-settings", get(portal_auth::admin_sms_settings).put(portal_auth::admin_save_sms_settings))
        // ---- 示例系统管理接口 ----
        .route("/admin/dissertation/stats", get(dissertation::admin_stats))
        .route("/admin/dissertation/papers", get(dissertation::admin_papers))
        .route("/admin/dissertation/config", get(dissertation::admin_config).put(dissertation::admin_save_config))
        .route(
            "/admin/dissertation/cohort-weights",
            post(dissertation::admin_save_cohort_weights),
        )
        .route("/admin/dissertation/departments", get(dissertation::admin_departments))
        .route("/admin/dissertation/classes", get(dissertation::admin_classes))
        .route("/admin/dissertation/directions", get(dissertation::admin_directions))
        .route("/admin/dissertation/teachers", get(dissertation::admin_teachers))
        .route("/admin/dissertation/students", get(dissertation::admin_students))
        .route(
            "/admin/dissertation/students/status",
            post(dissertation::admin_batch_student_status),
        )
        .route("/admin/dissertation/assignments", get(dissertation::admin_assignments))
        .route("/admin/dissertation/assign", post(dissertation::admin_assign_teachers))
        // ---- 运行支撑状态 ----
        .route("/admin/infra/status", get(infra::status))
        .route("/admin/logs", get(logs::query_logs))
        // ---- 指导教师调查问卷模板 ----
        .route("/admin/survey/questions", get(survey::admin_questions).post(survey::admin_save_question))
        .route(
            "/admin/survey/questions/{id}",
            axum::routing::put(survey::admin_save_question).delete(survey::admin_delete_question),
        )
        .route("/admin/survey/stats", get(survey::admin_stats))
        // ---- 试卷答题模板：管理端 ----
        .route("/admin/exam/papers", get(exam::admin_papers).post(exam::admin_save_paper))
        .route(
            "/admin/exam/papers/{id}",
            axum::routing::put(exam::admin_save_paper).delete(exam::admin_delete_paper),
        )
        .route("/admin/exam/papers/{id}/questions", get(exam::admin_questions))
        .route("/admin/exam/questions", post(exam::admin_save_question))
        .route(
            "/admin/exam/questions/{id}",
            axum::routing::put(exam::admin_save_question).delete(exam::admin_delete_question),
        )
        .route("/admin/exam/stats", get(exam::admin_stats))
        .route("/admin/exam/final-marks", get(exam::admin_final_marks))
        // ---- 支付管理接口 ----
        .route("/admin/payment-settings", get(payment::admin_payment_settings).put(payment::admin_save_payment_settings))
        .route("/admin/pay/orders", get(payment::admin_orders))
}

/// 外部通道与支付回调接口表，独立端口与三端合并端口共用。
fn external_api() -> Router<Arc<AppState>> {
    Router::new()
        // ---- 机器人与外部通道 ----
        .route("/v1/chat/completions", post(bot::completions))
        .route("/v1/models", get(bot::models))
        .route("/v1/channels/{channel}/inbound", post(bot::inbound))
        .route("/v1/system/outbox/flush", post(bot::flush_outbox))
        .route("/v1/system/diff-stats", get(bot::diff_stats))
        // ---- 实际支付异步回调 ----
        .route("/pay/wechat/notify", post(payment::wechat_notify))
        .route("/pay/alipay/notify", post(payment::alipay_notify))
}

/// HTTP 访问日志：只记录方法、路径、状态码、耗时与来源地址，绝不记录请求头、查询串或请求体。
async fn access_log(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let source = crate::state::client_ip(request.headers());
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    let status = response.status().as_u16();
    let elapsed = started.elapsed().as_millis();
    match status {
        500.. => tracing::error!(
            target: "ims_http",
            "[ims] {} {} {} {}ms {}",
            method,
            path,
            status,
            elapsed,
            source
        ),
        400.. => tracing::warn!(
            target: "ims_http",
            "[ims] {} {} {} {}ms {}",
            method,
            path,
            status,
            elapsed,
            source
        ),
        _ => tracing::info!(
            target: "ims_http",
            "[ims] {} {} {} {}ms {}",
            method,
            path,
            status,
            elapsed,
            source
        ),
    }
    response
}

/// 访问可选页面模板入口；未开启时返回 404。
async fn vue_shell_entry(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    let Some(root) = state.vue_shell_dir.clone() else {
        return Err(meta::not_found().into());
    };
    static_or_spa(root, Uri::from_static("/index.html")).await
}

/// 访问可选页面模板内的静态文件；未开启时返回 404。
async fn vue_shell_asset(
    State(state): State<Arc<AppState>>,
    uri: Uri,
) -> ApiResult<Response> {
    let Some(root) = state.vue_shell_dir.clone() else {
        return Err(meta::not_found().into());
    };
    static_or_spa(root, vue_shell_uri(uri)).await
}

/// 将可选页面模板的访问路径映射为静态目录内的相对路径。
fn vue_shell_uri(uri: Uri) -> Uri {
    let rel = uri
        .path()
        .trim_start_matches("/vue-shell")
        .trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    format!("/{}", rel)
        .parse()
        .unwrap_or_else(|_| Uri::from_static("/index.html"))
}

/// 组装教师端独立路由树，不注册任何管理端接口。
pub fn build_teacher_router(state: Arc<AppState>) -> Router {
    let root = state.teacher_static_dir.clone();
    Router::new()
        .route("/api/health", get(portal_auth::teacher_health))
        .nest("/api/teacher", teacher_api())
        .fallback(move |uri: Uri| static_or_spa(root.clone(), uri))
        .layer(axum::middleware::from_fn(access_log))
        .with_state(state)
}

/// 组装学生端独立路由树，不注册任何管理端接口。
pub fn build_student_router(state: Arc<AppState>) -> Router {
    let root = state.student_static_dir.clone();
    Router::new()
        .route("/api/health", get(portal_auth::student_health))
        .merge(mock_payment_router())
        .nest("/api/student", student_api())
        .fallback(move |uri: Uri| static_or_spa(root.clone(), uri))
        .layer(axum::middleware::from_fn(access_log))
        .with_state(state)
}

/// 组装教师端与学生端合并路由树：根页面显示系统选择，管理端接口一概不挂载。
///
/// 页面分区为 `/teacher/` 与 `/student/`，接口仍按 `/api/teacher/*` 与 `/api/student/*` 分离，
/// 令牌侧别校验保持不变，因此两类账号与权限互不串用。
pub fn build_portal_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(portal_auth::teacher_health))
        .route("/", get(portal_choose_page))
        .route("/choose", get(portal_choose_page))
        .merge(mock_payment_router())
        .nest("/api/teacher", teacher_api())
        .nest("/api/student", student_api())
        .route("/teacher", get(portal_teacher_entry))
        .route("/teacher/", get(portal_teacher_entry))
        .route("/teacher/{*path}", get(portal_teacher_asset))
        .route("/student", get(portal_student_entry))
        .route("/student/", get(portal_student_entry))
        .route("/student/{*path}", get(portal_student_asset))
        .fallback(portal_fallback)
        .layer(axum::middleware::from_fn(access_log))
        .with_state(state)
}

/// 组装管理端、教师端与学生端三端合并路由树：根页面选择登录身份，进入各自独立的登录入口。
///
/// 三类账号仍是互不相通的集合：管理端 `/api/*`、教师端 `/api/teacher/*`、学生端 `/api/student/*`
/// 分表校验令牌侧别与入口编号；学生端开放注册，管理员与学生均不开放注册。
pub fn build_all_merged_router(state: Arc<AppState>) -> Router {
    Router::new()
        .nest("/api", admin_api())
        .nest("/api", external_api())
        .merge(mock_payment_router())
        .nest("/api/teacher", teacher_api())
        .nest("/api/student", student_api())
        .route("/", get(all_choose_page))
        .route("/choose", get(all_choose_page))
        .route("/admin", get(portal_admin_entry))
        .route("/admin/", get(portal_admin_entry))
        .route("/admin/{*path}", get(portal_admin_asset))
        .route("/teacher", get(portal_teacher_entry))
        .route("/teacher/", get(portal_teacher_entry))
        .route("/teacher/{*path}", get(portal_teacher_asset))
        .route("/student", get(portal_student_entry))
        .route("/student/", get(portal_student_entry))
        .route("/student/{*path}", get(portal_student_asset))
        .route("/vue-shell", get(vue_shell_entry))
        .route("/vue-shell/{*path}", get(vue_shell_asset))
        .fallback(portal_fallback)
        .layer(axum::middleware::from_fn(access_log))
        .with_state(state)
}

/// 教师端接口表，独立端口与合并端口共用。
fn teacher_api() -> Router<Arc<AppState>> {
    Router::new()
        // ---- 健康检查与公开文案 ----
        .route("/health", get(portal_auth::teacher_health))
        .route("/strings", get(meta::strings))
        .route("/i18n/locales", get(meta::locales))
        // ---- 教师端认证 ----
        .route("/auth/login", post(portal_auth::teacher_login))
        .route("/auth/first-password", post(portal_auth::teacher_first_password))
        .route("/auth/email/code", post(portal_auth::teacher_email_code))
        .route("/auth/email/verify", post(portal_auth::teacher_email_verify))
        .route("/auth/password", post(portal_auth::teacher_password))
        .route("/auth/password/reset", post(portal_auth::teacher_password_reset))
        .route("/auth/sms/code", post(portal_auth::teacher_sms_code))
        .route("/auth/sms/verify", post(portal_auth::teacher_sms_verify))
        .route("/auth/me", get(portal_auth::teacher_me))
        .route("/auth/logout", post(portal_auth::teacher_logout))
        // ---- 论文过程与成绩 ----
        .route("/papers", get(dissertation::teacher_papers))
        .route("/papers/{id}/progress", get(dissertation::teacher_paper_progress))
        .route("/progress/{id}/download", get(dissertation::teacher_progress_download))
        .route("/progress/{paperId}/review", post(dissertation::teacher_review_progress))
        .route("/score", post(dissertation::teacher_save_score))
        .route("/score-windows", get(dissertation::teacher_score_windows))
        // ---- 指导教师问卷 ----
        .route("/survey/summary", get(survey::teacher_summary))
        // ---- 试卷与评分 ----
        .route("/exam/papers", get(exam::teacher_papers).post(exam::teacher_save_paper))
        .route(
            "/exam/papers/{id}",
            axum::routing::put(exam::teacher_save_paper).delete(exam::teacher_delete_paper),
        )
        .route("/exam/papers/{id}/questions", get(exam::teacher_questions))
        .route("/exam/papers/{id}/shares", get(exam::teacher_shares).post(exam::teacher_share))
        .route("/exam/papers/{id}/shares/{teacherId}", axum::routing::delete(exam::teacher_unshare))
        .route("/exam/questions", post(exam::teacher_save_question))
        .route(
            "/exam/questions/{id}",
            axum::routing::put(exam::teacher_save_question).delete(exam::teacher_delete_question),
        )
        .route("/exam/teachers", get(exam::teacher_teachers))
        .route("/exam/students", get(exam::teacher_students))
        .route("/exam/attempts", get(exam::teacher_attempts))
        .route("/exam/grade", post(exam::teacher_grade))
        .route("/exam/final-marks", get(exam::teacher_final_marks))
        .route("/exam/final-marks/annotate", post(exam::teacher_annotate_final_marks))
        .route("/exam/direct-scores", get(exam::teacher_direct_scores).post(exam::teacher_save_direct_score))
        .route("/exam/direct-scores/{paperId}/{studentId}", axum::routing::delete(exam::teacher_delete_direct_score))
        .route("/exam/defense/reviews", get(exam::teacher_defense_reviews))
        .route("/exam/defense/review", post(exam::teacher_defense_review))
        // ---- 分类文件与成绩导出 ----
        .route("/files/categories", get(portal_files::teacher_categories))
        .route("/files", get(portal_files::teacher_list).post(portal_files::teacher_upload))
        .route("/files/{id}/download", get(portal_files::teacher_download))
        .route("/files/{id}", axum::routing::delete(portal_files::teacher_delete))
        .route("/scores/export", get(score_export::teacher_export))
        .route("/scores/rows", get(score_export::teacher_rows))
        // ---- 教师端智能助手 ----
        .route("/ai/status", get(portal_ai::teacher_status))
        .route("/ai/chat", post(portal_ai::teacher_chat))
        .route("/ai/history", get(portal_ai::teacher_history))
        .route("/ai/reset", post(portal_ai::teacher_reset))
}

/// 学生端接口表，独立端口与合并端口共用。
fn student_api() -> Router<Arc<AppState>> {
    Router::new()
        // ---- 健康检查与公开文案 ----
        .route("/health", get(portal_auth::student_health))
        .route("/strings", get(meta::strings))
        .route("/i18n/locales", get(meta::locales))
        // ---- 学生端认证与注册 ----
        .route("/auth/login", post(portal_auth::student_login))
        .route("/auth/first-password", post(portal_auth::student_first_password))
        .route("/auth/register", post(portal_auth::student_register))
        .route("/auth/email/code", post(portal_auth::student_email_code))
        .route("/auth/email/verify", post(portal_auth::student_email_verify))
        .route("/auth/email/change", post(portal_auth::student_email_change))
        .route("/auth/password", post(portal_auth::student_password))
        .route("/auth/password/reset", post(portal_auth::student_password_reset))
        .route("/auth/sms/code", post(portal_auth::student_sms_code))
        .route("/auth/sms/verify", post(portal_auth::student_sms_verify))
        .route("/auth/me", get(portal_auth::student_me))
        .route("/auth/logout", post(portal_auth::student_logout))
        // ---- 论文过程与评分窗口 ----
        .route("/paper", get(dissertation::student_paper))
        .route("/progress", get(dissertation::student_progress).post(dissertation::student_submit_progress))
        .route("/progress/{id}/download", get(dissertation::student_progress_download))
        .route("/score", get(dissertation::student_score))
        .route("/score-windows", get(dissertation::student_score_windows))
        // ---- 指导教师问卷 ----
        .route("/survey/questions", get(survey::student_questions))
        .route("/survey/submit", post(survey::student_submit))
        // ---- 在线答题 ----
        .route("/exam/papers", get(exam::student_papers))
        .route("/exam/papers/{id}", get(exam::student_paper))
        .route("/exam/papers/{id}/submit", post(exam::student_submit))
        // ---- 缴费与订单 ----
        .route("/pay/products", get(payment::student_products))
        .route("/pay/orders", get(payment::student_orders).post(payment::student_create_order))
        .route("/pay/orders/{id}/status", get(payment::student_order_status))
        .route("/pay/orders/{id}/cancel", post(payment::student_cancel_order))
        .route("/pay/orders/{id}/qrcode", get(payment::student_order_qrcode))
        // ---- 分类文件上传 ----
        .route("/files/categories", get(portal_files::student_categories))
        .route("/files", get(portal_files::student_list).post(portal_files::student_upload))
        .route("/files/{id}/download", get(portal_files::student_download))
        .route("/files/{id}", axum::routing::delete(portal_files::student_delete))
        // ---- 学生端智能助手 ----
        .route("/ai/status", get(portal_ai::student_status))
        .route("/ai/chat", post(portal_ai::student_chat))
        .route("/ai/history", get(portal_ai::student_history))
        .route("/ai/reset", post(portal_ai::student_reset))
}

/// 模拟支付手机页面与确认接口，独立学生端与合并用户端共用。
fn mock_payment_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/pay/mock/{token}", get(payment::mock_page))
        .route("/api/pay/mock/{token}/complete", post(payment::mock_complete))
        .route("/api/pay/mock/{token}/fail", post(payment::mock_fail))
}

/// 教师与学生合并端口根页面：显示系统选择入口，绝不暴露管理端入口。
async fn portal_choose_page(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    Ok(render_choose_page(&state, false))
}

/// 三端合并端口根页面：说明选择登录身份、账号与密码，并注明管理员不支持注册。
async fn all_choose_page(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    Ok(render_choose_page(&state, true))
}

/// 渲染身份选择页；`include_admin` 决定是否为三端合并模式。
fn render_choose_page(state: &AppState, include_admin: bool) -> Response {
    let brand = state.strings.t("portal.brand_name");
    let brand = if brand == "portal.brand_name" {
        state.strings.t("project.name")
    } else {
        brand
    };
    // ---- 段落：按运行模式选取标题、提示与语言包文案 ----
    let title = if include_admin {
        state.strings.t("portal.choose_identity")
    } else {
        state.strings.t("portal.choose_title")
    };
    let hint = if include_admin {
        state.strings.t("portal.choose_login_hint")
    } else {
        String::new()
    };
    // ---- 段落：拼接身份入口卡片，文案均做 HTML 转义 ----
    let cards = if include_admin {
        let admin = state.strings.t("portal.role_admin");
        let teacher = state.strings.t("portal.role_teacher");
        let student = state.strings.t("portal.role_student");
        let no_register = state.strings.t("portal.admin_no_register");
        let enter_admin = state.strings.t("portal.enter_admin");
        format!(
            "<a class=\"card admin\" href=\"/admin/\"><span class=\"icon\">管</span>\
             <span class=\"label\">{admin}</span><span class=\"sub\">{no_register}</span>\
             <span class=\"action\">{enter_admin}</span></a>\
             <a class=\"card teacher\" href=\"/teacher/\"><span class=\"icon\">师</span>\
             <span class=\"label\">{teacher}</span><span class=\"action\">{teacher}</span></a>\
             <a class=\"card student\" href=\"/student/\"><span class=\"icon\">学</span>\
             <span class=\"label\">{student}</span><span class=\"action\">{student}</span></a>",
            admin = html_escape(&admin),
            teacher = html_escape(&teacher),
            student = html_escape(&student),
            no_register = html_escape(&no_register),
            enter_admin = html_escape(&enter_admin)
        )
    } else {
        let teacher = state.strings.t("portal.enter_teacher");
        let student = state.strings.t("portal.enter_student");
        format!(
            "<a class=\"card teacher\" href=\"/teacher/\"><span class=\"icon\">师</span>\
             <span class=\"label\">{teacher}</span></a>\
             <a class=\"card student\" href=\"/student/\"><span class=\"icon\">学</span>\
             <span class=\"label\">{student}</span></a>",
            teacher = html_escape(&teacher),
            student = html_escape(&student)
        )
    };
    let hint_html = if hint.is_empty() {
        String::new()
    } else {
        format!("<p class=\"hint\">{}</p>", html_escape(&hint))
    };
    // ---- 段落：输出内联样式的单页 HTML，附带 nosniff 响应头 ----
    let html = format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"UTF-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title} · {brand}</title><style>\
         *{{box-sizing:border-box}}body{{margin:0;min-height:100vh;display:flex;align-items:center;\
         justify-content:center;background:#f4f6fa;color:#1f2937;font-family:-apple-system,\
         BlinkMacSystemFont,\"Segoe UI\",\"PingFang SC\",\"Microsoft YaHei\",sans-serif}}\
         .wrap{{width:min(820px,92vw);text-align:center}}\
         .brand{{font-size:14px;letter-spacing:.08em;color:#64748b}}\
         h1{{margin:14px 0 8px;font-size:28px;font-weight:600}}\
         .hint{{margin:0 0 30px;color:#64748b;font-size:14px}}\
         .cards{{display:grid;grid-template-columns:repeat(auto-fit,minmax(210px,1fr));gap:18px}}\
         a.card{{display:flex;flex-direction:column;align-items:center;justify-content:center;\
         min-height:176px;padding:24px;border-radius:14px;background:#fff;color:#1f2937;\
         text-decoration:none;border:1px solid #e2e8f0;box-shadow:0 6px 18px rgba(15,23,42,.04);\
         transition:transform .15s,border-color .15s,box-shadow .15s}}\
         a.card:hover{{transform:translateY(-3px);border-color:#2563eb;box-shadow:0 12px 28px rgba(37,99,235,.12)}}\
         .icon{{width:44px;height:44px;border-radius:12px;display:grid;place-items:center;\
         font-size:20px;font-weight:600;margin-bottom:14px;background:#eff6ff;color:#2563eb}}\
         .student .icon{{background:#ecfdf5;color:#059669}}\
         .admin .icon{{background:#fef3c7;color:#b45309}}\
         .label{{font-size:17px;font-weight:600}}\
         .sub{{font-size:12px;color:#94a3b8;margin-top:6px}}\
         .action{{font-size:13px;color:#2563eb;margin-top:12px}}</style></head><body><div class=\"wrap\">\
         <div class=\"brand\">{brand}</div><h1>{title}</h1>{hint_html}<div class=\"cards\">{cards}</div>\
         </div></body></html>",
        title = html_escape(&title),
        brand = html_escape(&brand),
        hint_html = hint_html,
        cards = cards
    );
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    (StatusCode::OK, headers, html).into_response()
}

/// `/admin`、`/admin/` 返回管理端单页入口，仅三端合并模式挂载；
/// 页面本身不校验身份，接口权限仍由 `/api/*` 的管理端令牌校验负责。
async fn portal_admin_entry(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    static_or_spa(state.static_dir.clone(), Uri::from_static("/index.html")).await
}

/// `/admin/{*path}` 去掉分区前缀后在管理端静态目录内查找文件，
/// 拒绝路径穿越，找不到时回落到 `index.html`。
async fn portal_admin_asset(State(state): State<Arc<AppState>>, uri: Uri) -> ApiResult<Response> {
    static_or_spa(state.static_dir.clone(), strip_portal_prefix(&uri, "/admin")).await
}

/// `/teacher`、`/teacher/` 返回教师端单页入口，页面无身份校验，
/// 业务接口通过 `/api/teacher/*` 校验教师侧令牌。
async fn portal_teacher_entry(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    static_or_spa(state.teacher_static_dir.clone(), Uri::from_static("/index.html")).await
}

/// `/teacher/{*path}` 去掉分区前缀后在教师端静态目录内查找文件，
/// 拒绝路径穿越，找不到时回落到 `index.html`。
async fn portal_teacher_asset(State(state): State<Arc<AppState>>, uri: Uri) -> ApiResult<Response> {
    static_or_spa(state.teacher_static_dir.clone(), strip_portal_prefix(&uri, "/teacher")).await
}

/// `/student`、`/student/` 返回学生端单页入口，页面无身份校验，
/// 业务接口通过 `/api/student/*` 校验学生侧令牌。
async fn portal_student_entry(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    static_or_spa(state.student_static_dir.clone(), Uri::from_static("/index.html")).await
}

/// `/student/{*path}` 去掉分区前缀后在学生端静态目录内查找文件，
/// 拒绝路径穿越，找不到时回落到 `index.html`。
async fn portal_student_asset(State(state): State<Arc<AppState>>, uri: Uri) -> ApiResult<Response> {
    static_or_spa(state.student_static_dir.clone(), strip_portal_prefix(&uri, "/student")).await
}

/// 合并模式的兜底处理器，仅返回业务 404；
/// 已挂载各端口的静态入口均由具体路由处理，避免误把前端路径透到别的端。
async fn portal_fallback(uri: Uri) -> ApiResult<Response> {
    let _ = uri;
    Err(meta::not_found().into())
}

/// 去掉合并端口的页面分区前缀，保留静态目录内的相对路径。
fn strip_portal_prefix(uri: &Uri, prefix: &str) -> Uri {
    let rel = uri
        .path()
        .trim_start_matches(prefix)
        .trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    format!("/{}", rel)
        .parse()
        .unwrap_or_else(|_| Uri::from_static("/index.html"))
}

/// 转义选择页中的文案，避免语言包内容破坏页面结构。
fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 管理端灰度比对中间件：仅覆盖 `/api/*` 的非流式、非文件传输、非聊天接口，
/// 排除流式响应与 big payload，完整缓冲请求与响应体（上限 1 MB）后异步比对，
/// 不改动主响应语义，也不阻塞当前请求。
async fn shadow_diff(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let path = uri.path().to_string();
    let base = state.bot.is_some()
        && path.starts_with("/api/")
        && !path.starts_with("/api/student/")
        && !path.starts_with("/api/teacher/")
        && !path.starts_with("/api/pay/mock/")
        && !path.ends_with("/stream")
        && !path.contains("/files/")
        && !path.contains("/transfer/")
        && !path.contains("tickets.csv")
        && !path.contains("/inbound");
    let shadow = (base && method == Method::GET)
        || (base && method == Method::POST && !path.ends_with("/chat"));
    if !shadow {
        return next.run(request).await;
    }
    // ---- 参数与范围：缓冲上限 1 MB，仅接管非流式、非文件传输的管理端读写请求 ----
    let body_limit = 1024 * 1024;
    // ---- 写请求：先缓冲请求体再转发，响应返回后携带请求与响应体发起后台比对 ----
    if method == Method::POST {
        let (parts, body) = request.into_parts();
        let bytes = to_bytes(body, body_limit).await.unwrap_or_default();
        let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        let rebuilt = Request::from_parts(parts, Body::from(bytes));
        let response = next.run(rebuilt).await;
        let (parts, rbody) = response.into_parts();
        let rbytes = to_bytes(rbody, body_limit).await.unwrap_or_default();
        let rvalue = serde_json::from_slice(&rbytes).unwrap_or(serde_json::Value::Null);
        spawn_compare(state.clone(), &method, &path, &value, &rvalue);
        return Response::from_parts(parts, Body::from(rbytes));
    }
    // ---- 读请求：转发并缓冲响应体，用查询串组装请求侧数据异步比对 ----
    let response = next.run(request).await;
    let (parts, rbody) = response.into_parts();
    let rbytes = to_bytes(rbody, body_limit).await.unwrap_or_default();
    let rvalue = serde_json::from_slice(&rbytes).unwrap_or(serde_json::Value::Null);
    let query_body = uri.query().map(|q| serde_json::json!({ "query": q }))
        .unwrap_or(serde_json::Value::Null);
    spawn_compare(state.clone(), &method, &path, &query_body, &rvalue);
    Response::from_parts(parts, Body::from(rbytes))
}

/// 后台发起灰度比对，不阻塞当前请求。
fn spawn_compare(
    state: Arc<AppState>,
    method: &Method,
    path: &str,
    request_body: &serde_json::Value,
    response: &serde_json::Value,
) {
    let Some(bot) = state.bot.clone() else { return };
    let method = method.clone();
    let path = path.to_string();
    let request_body = request_body.clone();
    let response = response.clone();
    tokio::spawn(async move {
        if let Err(err) = bot
            .shadow_compare(method.as_str(), &path, &request_body, &response)
            .await
        {
            warn!("[ims] 灰度比对失败：{}", ims_common::util::redact(&err.message));
        }
    });
}

/// 仅服务当前端口绑定的静态目录；`/api` 路径一律返回业务 404，
/// 静态文件不存在时回落到 `index.html` 供前端路由自行处理。
async fn static_or_spa(root: PathBuf, uri: Uri) -> ApiResult<Response> {
    let path = uri.path();
    if path.starts_with("/api/") || path == "/api" {
        return Err(meta::not_found().into());
    }
    let rel = path.trim_start_matches('/');
    if let Some(content) = safe_static_file(&root, rel) {
        return Ok(content);
    }
    if let Some(content) = safe_static_file(&root, "index.html") {
        return Ok(content);
    }
    Err(meta::not_found().into())
}

/// 逐段检查路径成分，仅允许普通文件段；过滤 `..`、绝对路径与空字节等越界形式。
fn safe_static_file(root: &FsPath, rel: &str) -> Option<Response> {
    let mut target = PathBuf::from(root);
    for component in FsPath::new(rel).components() {
        match component {
            Component::Normal(part) => target.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if !target.is_file() {
        return None;
    }
    let data = std::fs::read(&target).ok()?;
    let mime = mime_guess::from_path(&target).first_or_octet_stream();
    let value = HeaderValue::from_str(mime.as_ref()).unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, value);
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Some((StatusCode::OK, headers, data).into_response())
}
