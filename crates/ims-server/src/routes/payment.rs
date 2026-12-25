//! 支付接口：用户侧下单与查单、二维码、局域网模拟收银台、实际支付回调与管理端配置。
//!
//! 用户侧身份按入口从库重建，金额与归属一律由支付服务从服务端数据计算；
//! 模拟收银台与操作接口只在模拟支付模式开放，实际支付模式统一返回不存在。
//! 手机端收银台所有动态内容都经过转义，不接受浏览器回跳作为入账依据。

use crate::error::{bad_json, ApiResult};
use crate::routes::infra;
use crate::state::{client_ip, AppState, AuthUser};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ims_common::ApiError;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

/// 下单请求：客户端只提供收费项目编码与关联业务编号，归属与金额一律忽略。
#[derive(Debug, Deserialize)]
pub struct CreateOrderRequest {
    /// 收费项目编码，金额与归属由支付服务按该编码从服务端读取。
    #[serde(default, rename = "productCode", alias = "product_code")]
    pub product_code: String,
    /// 关联业务编号，仅用于登记订单来源，不决定归属与金额。
    #[serde(default, rename = "bizRefId", alias = "biz_ref_id")]
    pub biz_ref_id: String,
}

/// 分页查询参数。
#[derive(Debug, Deserialize)]
pub struct PageQuery {
    /// 页码，缺省由支付服务按首页处理。
    #[serde(default)]
    pub page: Option<i64>,
    /// 每页条数，服务端限制在 1~100。
    #[serde(default)]
    pub size: Option<i64>,
}

/// 管理端订单查询参数。
#[derive(Debug, Deserialize)]
pub struct AdminOrderQuery {
    /// 页码，缺省由支付服务按首页处理。
    #[serde(default)]
    pub page: Option<i64>,
    /// 每页条数，服务端限制在 1~100。
    #[serde(default)]
    pub size: Option<i64>,
    /// 订单状态筛选，缺省不过滤。
    #[serde(default)]
    pub status: Option<String>,
}

/// 模拟收银台结果页参数。
#[derive(Debug, Deserialize)]
pub struct MockResultQuery {
    /// 结果提示类型：`success` 或 `failed` 显示结果面板，其余显示操作按钮。
    #[serde(default)]
    pub result: Option<String>,
}

/// 从请求头读取当前学生端身份，侧别与入口由认证服务强制校验。
async fn student_user(
    state: &Arc<AppState>,
    headers: &HeaderMap,
) -> Result<ims_security::PortalUser, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    state.services.portal_auth.authenticate(token, "student").await
}

/// 取请求主机用于推导局域网二维码地址。
fn request_host(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::HOST).and_then(|value| value.to_str().ok())
}

/// 校验管理端身份等级，不足时拒绝访问支付配置与全量订单。
fn require_admin(user: &AuthUser) -> ApiResult<()> {
    if !user.0.is_admin_level() {
        return Err(ApiError::forbidden("没有查看支付管理的权限").into());
    }
    Ok(())
}

// ---- 段落：学生端缴费与订单 ----

/// GET /api/student/pay/products：列出当前启用的收费项目。
/// 需学生侧 `student` 入口身份，项目列表按入口编号过滤。
pub async fn student_products(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let user = student_user(&state, &headers).await?;
    let data = state.services.payment.products(&user.portal).await?;
    Ok(Json(data))
}

/// POST /api/student/pay/orders：服务端建单并返回一次性模拟支付入口。
/// 需学生侧 `student` 入口身份；金额与归属一律由支付服务从服务端计算，
/// 请求体中的 `productCode` 与 `bizRefId` 仅用于定位收费项与业务关联。
pub async fn student_create_order(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<CreateOrderRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let user = student_user(&state, &headers).await?;
    let Json(req) = body.map_err(|_| bad_json())?;
    let mut data = state
        .services
        .payment
        .create_order(&user.portal, &user, &req.product_code, &req.biz_ref_id)
        .await?;
    if let Some(token) = data.get("mockToken").and_then(Value::as_str).map(str::to_string) {
        let url = mock_url_from_order(&state, &data, &token, request_host(&headers)).await;
        data["mockUrl"] = Value::String(url.clone());
        if let Some(order) = data.get_mut("order").and_then(Value::as_object_mut) {
            order.insert("mockUrl".into(), Value::String(url));
        }
    }
    Ok(Json(data))
}

/// 结合管理端配置的局域网地址与当前请求主机生成完整的模拟收银台地址。
async fn mock_url_from_order(
    state: &Arc<AppState>,
    data: &Value,
    token: &str,
    host: Option<&str>,
) -> String {
    let fallback = data.get("mockUrl").and_then(Value::as_str).unwrap_or("");
    let configured = state.services.payment.get_settings().await
        .ok()
        .and_then(|settings| settings.get("mockBaseUrl").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));
    if let Some(base) = configured {
        return format!("{}/pay/mock/{}", base.trim_end_matches('/'), token);
    }
    if let Some(host) = host.filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-' | b'[' | b']'))) {
        return format!("http://{}/pay/mock/{}", host, token);
    }
    fallback.to_string()
}

/// GET /api/student/pay/orders：分页查询本人缴费订单。
/// 需学生侧 `student` 入口身份；每页条数限制在 1~100，结果按登录账号隔离。
pub async fn student_orders(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<PageQuery>,
) -> ApiResult<Json<Value>> {
    let user = student_user(&state, &headers).await?;
    let data = state
        .services
        .payment
        .list_orders(&user.portal, &user, query.page.unwrap_or(1), query.size.unwrap_or(20).clamp(1, 100), request_host(&headers))
        .await?;
    Ok(Json(data))
}

/// GET /api/student/pay/orders/{id}/status：查询服务端确认的订单状态。
/// 需学生侧 `student` 入口身份；不采信浏览器回跳，归属由服务层校验。
pub async fn student_order_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = student_user(&state, &headers).await?;
    let data = state
        .services
        .payment
        .order_status(&user.portal, &user, &id, request_host(&headers))
        .await?;
    Ok(Json(data))
}

/// POST /api/student/pay/orders/{id}/cancel：取消本人未支付订单。
/// 需学生侧 `student` 入口身份；仅未支付订单可取消，状态变更与审计由服务层处理。
pub async fn student_cancel_order(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let user = student_user(&state, &headers).await?;
    let data = state
        .services
        .payment
        .cancel_order(&user.portal, &user, &id, &client_ip(&headers))
        .await?;
    Ok(Json(data))
}

/// GET /api/student/pay/orders/{id}/qrcode：本地生成模拟收银台二维码。
/// 需学生侧 `student` 入口身份且支付处于模拟模式，否则返回 404；
/// 响应为禁止缓存的 SVG 并带严格 CSP 头。
pub async fn student_order_qrcode(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    if !state.services.payment.is_mock_mode().await? {
        return Err(ApiError::not_found("二维码暂不可用").into());
    }
    let user = student_user(&state, &headers).await?;
    let order = state.services.payment.order_status(&user.portal, &user, &id, request_host(&headers)).await?;
    let token = order.get("mockToken").and_then(Value::as_str)
        .ok_or_else(|| ApiError::not_found("当前订单没有可用的支付二维码"))?;
    let url = mock_url_from_order(&state, &order, token, request_host(&headers)).await;
    let svg = qrcode::QrCode::new(url)
        .map_err(|_| ApiError::internal("二维码生成失败"))?
        .render::<qrcode::render::svg::Color>()
        .module_dimensions(4, 4)
        .build();
    let mut response_headers = HeaderMap::new();
    response_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/svg+xml; charset=utf-8"));
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response_headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response_headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"),
    );
    Ok((StatusCode::OK, response_headers, svg).into_response())
}

// ---- 段落：局域网模拟收银台 ----

/// GET /pay/mock/{token}：手机端模拟收银台页面，凭一次性凭证访问，无需登录。
/// 仅模拟模式开放；凭证有效性由服务层校验，动态内容与跳转路径全部转义，
/// 响应禁止缓存并限制脚本与表单来源。
pub async fn mock_page(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    Query(query): Query<MockResultQuery>,
) -> ApiResult<Response> {
    let info = state.services.payment.mock_page_info(&token).await?;
    let html = render_mock_page(&info, query.result.as_deref());
    let mut response_headers = HeaderMap::new();
    response_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    response_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response_headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response_headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"),
    );
    Ok((StatusCode::OK, response_headers, html).into_response())
}

/// POST /api/pay/mock/{token}/complete：手机端模拟支付完成，服务端校验后入账。
/// 凭一次性凭证访问，无需登录且仅模拟模式开放；重复入账由服务层幂等约束，
/// 入账成功后异步发布 `payment.order.paid`。
pub async fn mock_complete(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let data = state.services.payment.complete_mock(&token, &client_ip(&headers)).await?;
    infra::publish(
        &state,
        "payment.order.paid",
        serde_json::json!({
            "orderId": data["orderId"],
            "orderNo": data["orderNo"],
            "tradeNo": data["tradeNo"],
            "amountCents": data["amountCents"],
            "channel": "MOCK"
        }),
    )
    .await;
    Ok(Json(data))
}

/// POST /api/pay/mock/{token}/fail：手机端模拟支付失败，记录失败状态。
/// 凭一次性凭证访问，仅模拟模式开放；失败状态落库后发布 `payment.order.failed`。
pub async fn mock_fail(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let data = state.services.payment.fail_mock(&token, &client_ip(&headers)).await?;
    infra::publish(
        &state,
        "payment.order.failed",
        serde_json::json!({
            "orderId": data["orderId"],
            "orderNo": data["orderNo"],
            "channel": "MOCK"
        }),
    )
    .await;
    Ok(Json(data))
}

// ---- 段落：实际支付异步回调 ----

/// POST /api/pay/wechat/notify：微信支付异步通知，无需登录。
/// 仅实际模式开放；原始字节与全部回调头交由支付服务验签并核对金额，
/// 验签失败不产生入账。
pub async fn wechat_notify(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let data = state.services.payment.verify_wechat_notify(&collect_headers(&headers), &body).await?;
    Ok(Json(data))
}

/// POST /api/pay/alipay/notify：支付宝异步通知，无需登录。
/// 仅实际模式开放；原始字节与全部回调头交由支付服务验签并核对金额，
/// 验签失败不产生入账。
pub async fn alipay_notify(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let data = state.services.payment.verify_alipay_notify(&collect_headers(&headers), &body).await?;
    Ok(Json(data))
}

// ---- 段落：管理端支付配置与订单 ----

/// GET /api/admin/payment-settings：读取脱敏后的支付通道配置。
/// 需管理端 `AuthUser` 且达到管理员等级，凭据仅回显脱敏形式。
pub async fn admin_payment_settings(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> ApiResult<Json<Value>> {
    require_admin(&user)?;
    let data = state.services.payment.get_settings().await?;
    Ok(Json(data))
}

/// PUT /api/admin/payment-settings：保存通道模式与加密凭据。
/// 需管理端管理员身份；请求体须为 JSON 对象，凭据加密与审计由服务层完成。
pub async fn admin_save_payment_settings(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    require_admin(&user)?;
    let Json(value) = body.map_err(|_| bad_json())?;
    let map = value.as_object().ok_or_else(bad_json)?;
    let data = state.services.payment.save_settings(&user.0, map, &client_ip(&headers)).await?;
    Ok(Json(data))
}

/// GET /api/admin/pay/orders：管理端查看全量缴费订单。
/// 需管理端管理员身份；支持分页与状态筛选，每页条数限制在 1~100。
pub async fn admin_orders(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Query(query): Query<AdminOrderQuery>,
) -> ApiResult<Json<Value>> {
    require_admin(&user)?;
    let data = state
        .services
        .payment
        .list_admin_orders(query.page.unwrap_or(1), query.size.unwrap_or(20).clamp(1, 100), query.status.as_deref())
        .await?;
    Ok(Json(data))
}

// ---- 页面渲染与安全处理 ----

/// 收集回调请求头并统一转为小写键，供通道验签使用。
fn collect_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, value) in headers {
        if let Ok(text) = value.to_str() {
            out.insert(name.as_str().to_ascii_lowercase(), text.to_string());
        }
    }
    out
}

/// HTML 文本与属性统一转义，杜绝动态内容注入页面。
fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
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

/// 仅保留站内路径允许的字符，防止跳转地址被篡改。
fn safe_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/') {
        return "/".to_string();
    }
    if trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'?' | b'=' | b'&' | b'%')
    }) {
        trimmed.to_string()
    } else {
        "/".to_string()
    }
}

/// 渲染手机端模拟收银台页面；所有展示字段与接口路径均经过转义。
fn render_mock_page(info: &Value, result: Option<&str>) -> String {
    let text = |key: &str| escape_html(info.get(key).and_then(Value::as_str).unwrap_or(""));
    let order_no = text("orderNo");
    let amount = text("amountYuan");
    let description = text("description");
    let expire_at = text("expireAt");
    let complete_path = safe_path(info.get("completePath").and_then(Value::as_str).unwrap_or("/"));
    let fail_path = safe_path(info.get("failPath").and_then(Value::as_str).unwrap_or("/"));
    let success_path = safe_path(info.get("resultSuccessPath").and_then(Value::as_str).unwrap_or("/"));
    let fail_result_path = safe_path(info.get("resultFailPath").and_then(Value::as_str).unwrap_or("/"));

    let panel = match result {
        Some("success") => format!(
            "<div class=\"result ok\"><h2>模拟支付已完成</h2><p>订单 {} 已按应付金额完成模拟入账，未产生真实扣款。</p><a class=\"back\" href=\"{}\">返回商户结果页</a></div>",
            order_no, success_path
        ),
        Some("failed") => format!(
            "<div class=\"result warn\"><h2>模拟支付未完成</h2><p>订单 {} 未入账，可返回原页面重新发起。</p><a class=\"back\" href=\"{}\">返回原页面</a></div>",
            order_no, fail_result_path
        ),
        _ => format!(
            "<div class=\"actions\"><button id=\"okBtn\" type=\"button\" class=\"primary\" data-url=\"{}\">模拟支付完成</button><button id=\"failBtn\" type=\"button\" class=\"secondary\" data-url=\"{}\">模拟支付失败</button><p id=\"err\" class=\"error\" role=\"alert\"></p></div>",
            complete_path, fail_path
        ),
    };
    let script = match result {
        Some("success") | Some("failed") => String::new(),
        _ => format!(
            "<script>\n(function(){{\nvar ok=document.getElementById('okBtn'),bad=document.getElementById('failBtn'),err=document.getElementById('err');\nfunction submit(url,done){{err.textContent='';fetch(url,{{method:'POST',headers:{{'Accept':'application/json'}}}}).then(function(r){{return r.json().then(function(d){{return {{ok:r.ok,data:d}};}});}}).then(function(res){{if(res.ok){{window.location.assign(done);}}else{{err.textContent=(res.data&&res.data.message)?res.data.message:'操作未完成，请稍后重试';}}}}).catch(function(){{err.textContent='网络繁忙，请稍后重试';}});}}\nok.addEventListener('click',function(){{submit(ok.getAttribute('data-url'),'{}');}});\nbad.addEventListener('click',function(){{submit(bad.getAttribute('data-url'),'{}');}});\n}})();\n</script>",
            success_path, fail_result_path
        ),
    };

    format!(
        "<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>模拟支付收银台</title><style>body{{margin:0;font-family:system-ui,-apple-system,'Microsoft YaHei',sans-serif;background:#f3f5f8;color:#1f2937;}}main{{max-width:420px;margin:32px auto;padding:20px;background:#fff;border-radius:14px;box-shadow:0 6px 24px rgba(0,0,0,.06);}}.tag{{display:inline-block;padding:4px 10px;border-radius:999px;background:#fff4e5;color:#9a5b00;font-size:13px;font-weight:600;}}h1{{font-size:20px;margin:14px 0 4px;}}.hint{{color:#6b7280;font-size:13px;margin:0 0 18px;}}dl{{margin:0;}}div.row{{display:flex;justify-content:space-between;gap:12px;padding:11px 0;border-top:1px solid #eef0f3;font-size:14px;}}dt{{color:#6b7280;}}dd{{margin:0;font-weight:600;text-align:right;word-break:break-all;}}dd.amount{{font-size:24px;color:#d13b28;}}.actions{{margin-top:22px;display:grid;gap:10px;}}button{{padding:12px 16px;border:0;border-radius:9px;font-size:15px;font-weight:600;cursor:pointer;}}.primary{{background:#d13b28;color:#fff;}}.secondary{{background:#eef0f3;color:#374151;}}.error{{color:#d13b28;font-size:13px;min-height:18px;margin:0;}}.result{{margin-top:22px;padding:18px;border-radius:10px;}}.ok{{background:#ecfdf3;color:#166534;}}.warn{{background:#fff4e5;color:#9a5b00;}}.result h2{{font-size:18px;margin:0 0 8px;}}.result p{{font-size:14px;margin:0 0 14px;}}.back{{display:inline-block;padding:9px 14px;border-radius:8px;background:#1f2937;color:#fff;text-decoration:none;font-size:14px;}}</style></head><body><main><span class=\"tag\">模拟支付</span><h1>模拟支付收银台</h1><p class=\"hint\">仅用于局域网联调演示，不会产生真实扣款。</p><dl><div class=\"row\"><dt>收费项目</dt><dd>{}</dd></div><div class=\"row\"><dt>订单号</dt><dd>{}</dd></div><div class=\"row\"><dt>应付金额</dt><dd class=\"amount\">{} 元</dd></div><div class=\"row\"><dt>有效期至</dt><dd>{}</dd></div></dl>{}</main>{}</body></html>",
        description, order_no, amount, expire_at, panel, script
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 转义动态文本并限制站内跳转路径，阻断 XSS 与开放重定向。
    #[test]
    fn escapes_dynamic_content_and_restricts_paths() {
        let text = "<img src=x onerror=\"alert(1)\">&'";
        assert_eq!(escape_html(text), "&lt;img src=x onerror=&quot;alert(1)&quot;&gt;&amp;&#39;");
        assert_eq!(safe_path("/api/pay/mock/abc/complete"), "/api/pay/mock/abc/complete");
        assert_eq!(safe_path("https://evil.example/x"), "/");
        assert_eq!(safe_path("/pay/mock/abc\" onclick=\"x"), "/");
    }

    /// 模拟收银台页面把订单号等字段原样转义后再嵌入 HTML。
    #[test]
    fn renders_mock_page_without_raw_injection() {
        let info = json!({
            "orderNo": "<script>alert(1)</script>",
            "amountYuan": "30.00",
            "description": "论文装订工本费",
            "expireAt": "2026-12-24 12:00:00",
            "completePath": "/api/pay/mock/abc/complete",
            "failPath": "/api/pay/mock/abc/fail",
            "resultSuccessPath": "/pay/mock/abc?result=success",
            "resultFailPath": "/pay/mock/abc?result=failed",
        });
        let html = render_mock_page(&info, None);
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("模拟支付完成"));
        assert!(html.contains("模拟支付失败"));
        assert!(html.contains("不会产生真实扣款"));
    }
}
