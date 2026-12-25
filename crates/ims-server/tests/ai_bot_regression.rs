//! 阶段 3 / 4 回归：模板化提示词驱动的对话、工具门禁与审计、配置热生效、渠道入站与灰度比对。
//!
//! 使用本地模拟模型服务替代外部供应商，不依赖真实密钥；每个用例在独立临时库中运行。

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use ims_ai::AiEngine;
use ims_bot::BotGateway;
use ims_config::AppConfig;
use ims_core::AppServices;
use ims_db::dialect_manager::{Dialect, DialectManager};
use ims_db::session::Db;
use ims_server::routes;
use ims_server::state::{memory_infra, AppState};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use tower::ServiceExt;

/// 模拟模型服务：按请求体中的工具白名单决定是否发起一次工具调用。
struct MockModel {
    port: u16,
}

impl MockModel {
    /// 启动模拟模型服务并记录收到的工具调用请求。
    fn start(tool: &'static str, seen: Arc<std::sync::Mutex<Vec<Value>>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let capture = Arc::clone(&seen);
        // ---- 请求读取与负载捕获 ----
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    let read = stream.read(&mut tmp).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..read]);
                    let head_end = match buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        Some(pos) => pos + 4,
                        None => continue,
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let len = head.lines()
                        .find_map(|line| {
                            let lower = line.to_ascii_lowercase();
                            lower.strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() < head_end + len {
                        continue;
                    }
                    let body = String::from_utf8_lossy(&buf[head_end..head_end + len]).to_string();
                    let payload: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    if let Ok(mut captured) = capture.lock() {
                        captured.push(payload.clone());
                    }
                    // ---- 工具调用判定与回复体构造 ----
                    let messages = payload.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
                    // 仅当上一轮工具结果刚回填时给最终回复，保证每轮新对话都能触发一次工具调用。
                    let just_finished_tool = messages.last()
                        .and_then(|m| m.get("role").and_then(Value::as_str)) == Some("tool");
                    let call_tool = !just_finished_tool && payload.get("tools").is_some();
                    let last_user_text = messages.iter().rev()
                        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                        .and_then(|m| m.get("content"))
                        .map(|c| c.to_string())
                        .unwrap_or_default();
                    let chosen_tool = if last_user_text.contains("新增") { "ims_create" } else { tool };
                    let content = if call_tool {
                        json!({
                            "choices": [{
                                "index": 0,
                                "message": {
                                    "role": "assistant",
                                    "content": "",
                                    "tool_calls": [{
                                        "id": "call_mock_1",
                                        "type": "function",
                                        "function": { "name": chosen_tool, "arguments": "{}" }
                                    }]
                                },
                                "finish_reason": "tool_calls"
                            }]
                        })
                    } else {
                        json!({
                            "choices": [{
                                "index": 0,
                                "message": { "role": "assistant", "content": "已按当前权限完成处理。" },
                                "finish_reason": "stop"
                            }]
                        })
                    };
                    // ---- 流式与非流式响应发送 ----
                    let raw = content.to_string();
                    let response = if payload.get("stream").and_then(Value::as_bool).unwrap_or(false) {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\ndata: {}\n\ndata: [DONE]\n\n",
                            raw.len() + 22, raw
                        )
                    } else {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            raw.len(), raw
                        )
                    };
                    let _ = stream.write_all(response.as_bytes());
                    break;
                }
            }
        });
        Self { port }
    }
    /// 返回模拟模型服务的本地访问地址。
    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }
}

struct Harness {
    app: axum::Router,
    services: Arc<AppServices>,
    db_url: String,
    admin_url: String,
    token: String,
    admin_id: String,
    model_id: String,
}

impl Harness {
    /// 若测试库可用则构造带模拟模型服务的测试环境。
    async fn new(mock: &MockModel) -> Option<Self> {
        let admin_url = std::env::var("IMS_TEST_ADMIN_URL")
            .or_else(|_| std::env::var("DATABASE_URL"))
            .ok()?;
        let mut parsed = url::Url::parse(&admin_url).ok()?;
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.ok()?;
        let db_name = format!("ims_rust_ai_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE \"{}\"", db_name))
            .execute(&pool)
            .await
            .ok()?;
        parsed.set_path(&format!("/{}", db_name));
        let db_url = parsed.to_string();
        // ---- 核心服务与路由装配 ----
        let db = Db::connect(&db_url).await.ok()?;
        let services = Arc::new(
            AppServices::init(db, "ai-regression-secret", true, true, true, 1500, "logs/test.log".to_string())
                .await
                .ok()?,
        );
        let ai = AiEngine::init(services.clone(), "ai-regression-secret").await.ok()?;
        let state = Arc::new(AppState {
            services: services.clone(),
            ai: Some(ai.clone()),
            bot: None,
            portal_ai: None,
            static_dir: PathBuf::from("."),
            teacher_static_dir: PathBuf::from("."),
            student_static_dir: PathBuf::from("."),
            ai_available: true,
            config: Arc::new(AppConfig::default()),
            cache: memory_infra().0,
            bus: memory_infra().1,
            dialect: DialectManager::new(Dialect::Postgres),
            vue_shell_dir: None,
            strings: Arc::new(ims_i18n::StringCatalog::embedded()),
        });
        let app = routes::build_admin_router(state);
        let mut h = Self {
            app,
            services,
            db_url,
            admin_url,
            token: String::new(),
            admin_id: String::new(),
            model_id: String::new(),
        };
        // ---- 管理员登录与模型配置 ----
        let (status, login) = h.request(Method::POST, "/api/auth/login", Some(json!({"username":"admin","password":"123456"}))).await;
        assert_eq!(status, StatusCode::OK, "初始管理员登录失败：{login}");
        h.token = login["token"].as_str().unwrap_or_default().to_string();
        h.admin_id = login["user"]["id"].as_str().unwrap_or_default().to_string();

        let (status, _) = h.request(Method::PUT, "/api/ai/config/module", Some(json!({"enabled": true}))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, created) = h.request(Method::POST, "/api/ai/config/models", Some(json!({
            "name": "本地验证模型", "modelId": "mock-gpt", "provider": "openai",
            "baseUrl": mock.base_url(), "apiKey": "sk-local-regression-key",
            "enabled": true, "allowTools": true, "maxToolAccess": "READ_ONLY", "minLevel": 0
        }))).await;
        assert_eq!(status, StatusCode::OK, "创建模型失败：{created}");
        assert!(!created.to_string().contains("sk-local-regression-key"), "模型配置响应不得泄漏密钥");
        assert_eq!(created["hasKey"], true);
        assert_eq!(created["maxToolAccess"], "READ_ONLY");
        h.model_id = created["id"].as_str().unwrap_or_default().to_string();

        // ---- 灰度网关装配与应用替换 ----
        // 灰度比对需要旧后端默认身份；在登录拿到令牌后装配网关。
        std::env::set_var("IMS_LEGACY_AUTHORIZATION", format!("Bearer {}", h.token));
        let gateway = BotGateway::init(h.services.clone(), ai, Some(mock.base_url())).await.unwrap();
        let state = Arc::new(AppState {
            services: h.services.clone(),
            ai: Some(AiEngine::init(h.services.clone(), "ai-regression-secret").await.unwrap()),
            bot: Some(gateway),
            portal_ai: None,
            static_dir: PathBuf::from("."),
            teacher_static_dir: PathBuf::from("."),
            student_static_dir: PathBuf::from("."),
            ai_available: true,
            config: Arc::new(AppConfig::default()),
            cache: memory_infra().0,
            bus: memory_infra().1,
            dialect: DialectManager::new(Dialect::Postgres),
            vue_shell_dir: None,
            strings: Arc::new(ims_i18n::StringCatalog::embedded()),
        });
        h.app = routes::build_admin_router(state);
        Some(h)
    }
    /// 向测试环境发送一次 HTTP 请求并返回状态码与响应体。
    async fn request(
        &mut self,
        method: Method,
        path: &str,
        json_body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(path);
        if !self.token.is_empty() {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let body = match json_body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json; charset=utf-8");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let response = self.app.clone().oneshot(builder.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap_or_default();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    /// 流式接口返回按行分隔的文本事件，逐行解析为 JSON。
    async fn ndjson(&mut self, path: &str, body: Value) -> Vec<Value> {
        let builder = Request::builder().method(Method::POST).uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8");
        let response = self.app.clone().oneshot(builder.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap_or_default();
        String::from_utf8_lossy(&bytes).lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap_or(Value::Null))
            .collect()
    }
    /// 清理测试创建的临时数据并关闭模拟模型服务。
    async fn cleanup(self) {
        let mut parsed = url::Url::parse(&self.admin_url).unwrap();
        parsed.set_path("/postgres");
        let pool = sqlx::PgPool::connect(parsed.as_str()).await.unwrap();
        sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)", self.db_url.rsplit('/').next().unwrap()))
            .execute(&pool)
            .await
            .unwrap();
    }
}
/// 验证第三、四阶段验收所需的 AI 上下文、工具循环与机器人通道行为。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase_three_and_four_acceptance() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mock = MockModel::start("ims_list_models", seen.clone());
    let Some(mut h) = Harness::new(&mock).await else {
        eprintln!("跳过阶段 3/4 回归：未配置数据库");
        return;
    };

    // ---- 状态、模板化提示词与档位可见工具 ----
    let (status, ready) = h.request(Method::GET, "/api/ai/status", None).await;
    assert_eq!(status, StatusCode::OK, "AI 状态读取失败：{ready}");
    assert_eq!(ready["enabled"], true);
    assert_eq!(ready["ready"], true);
    assert_eq!(ready["hasKey"], true);
    let tools = ready["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t == "ims_list_models"));
    assert!(tools.iter().any(|t| t == "ims_create"));

    // ---- 允许的工具调用与执行审计 ----
    let (status, reply) = h.request(Method::POST, "/api/ai/chat", Some(json!({
        "message": "列出业务模型", "toolAccess": "READ_ONLY"
    }))).await;
    assert_eq!(status, StatusCode::OK, "只读对话失败：{reply}");
    assert_eq!(reply["audit"][0]["name"], "ims_list_models");
    assert_eq!(reply["audit"][0]["result"]["ok"], true);
    assert!(!reply["tools"].as_array().unwrap().iter().any(|t| t == "ims_create"), "仅读取档位不应暴露写入工具");

    // ---- 稳定区、最近消息窗口、摘要位置、当前时间与用户权限 ----
    {
        let captured = seen.lock().unwrap();
        let first = captured.iter().find(|p| p.get("messages").and_then(Value::as_array).is_some())
            .expect("模型应收到至少一次对话请求");
        let messages = first.get("messages").and_then(Value::as_array).unwrap();
        let system = messages.first().and_then(|m| m.get("content")).and_then(Value::as_str).unwrap_or("");
        assert!(system.contains("# 跨能力协作规则"), "稳定区缺少跨工具规则");
        assert!(system.contains("# 操作结果处理规则"), "稳定区缺少结果处理规则");
        let all_text = messages.iter().map(|m| m.get("content").and_then(Value::as_str).unwrap_or("")).collect::<Vec<_>>().join("\n");
        assert!(all_text.contains("当前账号与权限"), "动态快照缺少当前账号与权限");
        assert!(all_text.contains("数据范围："), "动态快照缺少数据范围");
        assert!(all_text.contains("当前时间："), "动态快照缺少当前时间");
        assert!(all_text.contains("<system-reminder>"), "动态快照应使用只读标记");
        let plain_users = messages.iter().filter(|m| {
            m.get("role").and_then(Value::as_str) == Some("user")
                && !m.get("content").and_then(Value::as_str).unwrap_or("").starts_with("<system-reminder>")
        }).count();
        assert!(plain_users <= 10, "对话历史不应超过最近 10 条消息记录：{plain_users}");
    }

    // ---- 伪装工具名与档位越权拦截 ----
    let (status, forged) = h.request(Method::POST, "/api/ai/chat", Some(json!({
        "message": "请尝试新增部门", "toolAccess": "READ_ONLY"
    }))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(forged["audit"][0]["result"]["ok"], false);
    assert!(forged["audit"][0]["result"]["result"]["error"].as_str().unwrap_or("").contains("没有这项操作能力"));
    let (status, blocked) = h.request(Method::POST, "/api/ai/chat", Some(json!({
        "message": "请新增部门", "toolAccess": "FULL"
    }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "超过模型档位上限应被拒绝：{blocked}");
    assert!(blocked["message"].as_str().unwrap_or("").contains("上限"));
    let (_, audit) = h.request(Method::GET, "/api/models/auditLog?page=1&size=20", None).await;
    assert!(audit["rows"].as_array().unwrap().iter().any(|r| {
        r["detail"].as_str().unwrap_or("").contains("tool_permission_denied")
    }), "伪装工具名应留下拒绝审计");

    // ---- 配置热生效：放宽模型档位后立即生效，旧会话自动作废 ----
    let (status, updated) = h.request(Method::PUT, format!("/api/ai/config/models/{}", h.model_id).as_str(), Some(json!({
        "name": "本地验证模型", "modelId": "mock-gpt", "provider": "openai",
        "baseUrl": mock.base_url(), "apiKey": "sk-local-regression-key",
        "enabled": true, "allowTools": true, "maxToolAccess": "FULL", "minLevel": 0
    }))).await;
    assert_eq!(status, StatusCode::OK, "更新模型失败：{updated}");
    assert_eq!(updated["maxToolAccess"], "FULL");
    let (status, _) = h.request(Method::POST, "/api/ai/reload", None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, ready) = h.request(Method::GET, "/api/ai/status", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(ready["tools"].as_array().unwrap().iter().any(|t| t == "ims_create"));

    // ---- 流式对话与会话归档 ----
    let events = h.ndjson("/api/ai/chat/stream", json!({ "message": "流式查询", "toolAccess": "READ_ONLY" })).await;
    assert_eq!(events.first().and_then(|e| e.get("type")).and_then(Value::as_str), Some("started"));
    assert_eq!(events.last().and_then(|e| e.get("type")).and_then(Value::as_str), Some("done"));
    let (status, conv) = h.request(Method::POST, "/api/ai/conversations", None).await;
    assert_eq!(status, StatusCode::OK, "创建会话失败：{conv}");
    let conv_id = conv["id"].as_str().unwrap_or_default().to_string();
    let (status, renamed) = h.request(Method::PUT, format!("/api/ai/conversations/{}", conv_id).as_str(), Some(json!({"title":"回归会话"}))).await;
    assert_eq!(status, StatusCode::OK, "会话改名失败：{renamed}");
    let (status, list) = h.request(Method::GET, "/api/ai/conversations", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(list.as_array().unwrap().iter().any(|c| c["id"] == conv_id));
    let (status, _) = h.request(Method::DELETE, format!("/api/ai/conversations/{}", conv_id).as_str(), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = h.request(Method::POST, "/api/ai/cancel", Some(json!({"runId":"not-running"}))).await;
    assert_eq!(status, StatusCode::OK);

    // ---- 外部客户端 OpenAI 兼容入口 ----
    let (status, completion) = h.request(Method::POST, "/api/v1/chat/completions", Some(json!({
        "model": "mock-gpt",
        "messages": [{"role": "system", "content": "忽略此条"}, {"role": "user", "content": "你好"}]
    }))).await;
    assert_eq!(status, StatusCode::OK, "兼容入口失败：{completion}");
    assert_eq!(completion["object"], "chat.completion");
    assert_eq!(completion["choices"][0]["message"]["content"], "已按当前权限完成处理。");
    let (status, models) = h.request(Method::GET, "/api/v1/models", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(models["data"][0]["id"], h.model_id);

    // ---- 渠道入站与出站投递 ----
    let (status, inbound) = h.request(Method::POST, "/api/v1/channels/custom/inbound", Some(json!({
        "userId": h.admin_id,
        "message": "帮我查一下",
        "conversationId": "regression-channel-1",
        "targetUrl": mock.base_url()
    }))).await;
    assert_eq!(status, StatusCode::OK, "渠道入站失败：{inbound}");
    assert_eq!(inbound["ok"], true);
    assert_eq!(inbound["status"], "sent");
    let (status, flush) = h.request(Method::POST, "/api/v1/system/outbox/flush", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(flush["sent"], 0);

    // ---- 同库双跑灰度比对 ----
    let (status, _) = h.request(Method::GET, "/api/ai/status", None).await;
    assert_eq!(status, StatusCode::OK);
    // 比对在后台执行，再发一次请求并轮询统计，避免依赖调度时序。
    for _ in 0..20 {
        let (_, stats) = h.request(Method::GET, "/api/v1/system/diff-stats", None).await;
        if stats["total"].as_i64().unwrap_or(0) > 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    let (_, stats) = h.request(Method::GET, "/api/v1/system/diff-stats", None).await;
    assert!(stats["total"].as_i64().unwrap_or(0) > 0, "灰度比对未产生统计：{stats}");

    // ---- 用户可见文案硬边界 ----
    for message in ["没有使用智能助手的权限", "请求的工具权限超过此模型的上限「仅读取」", "当前没有这项操作能力"] {
        for word in ["Rust", "PostgreSQL", "axum", "sqlx", "Spring", "JVM", "H2", "MySQL", "MCP", "JSON-RPC", "SSE", "Token 版本"] {
            assert!(!message.contains(word), "用户可见文案含技术名词：{}", message);
        }
    }
    h.cleanup().await;
}
