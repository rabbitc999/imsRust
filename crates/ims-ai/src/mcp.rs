//! 外部进程工具：通过标准输入输出交换 JSON 格式请求与响应。
//!
//! 启动命令是参数数组，直接交给系统创建进程，不经过命令解释器；工具名一律带服务前缀，
//! 且只有全部数据范围的超级管理员在最高档位才允许挂载。会话作废时立即结束子进程。

use crate::types::McpServerConfig;
use ims_common::ApiError;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// 外部工具定义（尚未加前缀的服务端原名）。
#[derive(Debug, Clone)]
pub struct ExternalTool {
    /// 服务端原始工具名。
    pub remote_name: String,
    /// 工具说明。
    pub description: String,
    /// 参数结构描述。
    pub input_schema: Value,
}

/// 外部进程客户端。
pub struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    tools: Vec<ExternalTool>,
    timeout: Duration,
}

/// 外部进程启动、握手、工具发现、调用与回收的实现。
impl McpClient {
    /// 启动进程、完成握手并发现工具清单。
    pub async fn spawn(config: &McpServerConfig) -> Result<Self, ApiError> {
        if config.argv.is_empty() || config.prefix.is_empty() {
            return Err(ApiError::bad_request("服务启动失败，请检查命令与路径"));
        }
        // ---- 创建进程并建立标准输入输出管道 ----
        let mut child = Command::new(&config.argv[0])
            .args(&config.argv[1..])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| ApiError::bad_request("服务启动失败，请检查命令与路径"))?;
        let stdin = child.stdin.take().ok_or_else(|| ApiError::bad_request("服务启动失败，请检查命令与路径"))?;
        let stdout = BufReader::new(child.stdout.take().ok_or_else(|| ApiError::bad_request("服务启动失败，请检查命令与路径"))?);
        let timeout = Duration::from_millis(config.timeout_ms.clamp(1000, 120000));
        let mut client = Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            tools: Vec::new(),
            timeout,
        };
        // ---- 完成协议握手与初始化通知 ----
        let init = client.rpc("initialize", json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "ims-ai", "version": "0.1.0" }
        })).await.map_err(|_| ApiError::bad_request("服务启动失败，请检查命令与路径"))?;
        let _ = init;
        client.notify("notifications/initialized", json!({})).await
            .map_err(|_| ApiError::bad_request("服务启动失败，请检查命令与路径"))?;
        // ---- 分页拉取工具清单并去重 ----
        let mut cursor: Option<String> = None;
        let mut seen_cursors = std::collections::BTreeSet::new();
        let mut seen_names = std::collections::BTreeSet::new();
        for _ in 0..100 {
            let mut params = json!({});
            if let Some(ref value) = cursor {
                params["cursor"] = Value::String(value.clone());
            }
            let response = client.rpc("tools/list", params).await
                .map_err(|_| ApiError::bad_request("服务启动失败，请检查命令与路径"))?;
            if let Some(items) = response.get("tools").and_then(Value::as_array) {
                for item in items {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    if name.is_empty() || !seen_names.insert(name.clone()) {
                        return Err(ApiError::bad_request("服务启动失败，请检查命令与路径"));
                    }
                    client.tools.push(ExternalTool {
                        remote_name: name,
                        description: item.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
                        input_schema: item.get("inputSchema").cloned().unwrap_or_else(|| json!({"type":"object","properties":{}})),
                    });
                }
            }
            cursor = response.get("nextCursor").and_then(Value::as_str).map(str::to_string);
            match cursor {
                None => return Ok(client),
                Some(ref value) if !seen_cursors.insert(value.clone()) => {
                    return Err(ApiError::bad_request("服务启动失败，请检查命令与路径"));
                }
                _ => {}
            }
        }
        Err(ApiError::bad_request("服务启动失败，请检查命令与路径"))
    }

    /// 已发现的工具清单。
    pub fn tools(&self) -> &[ExternalTool] {
        &self.tools
    }

    /// 调用服务端工具；超时或进程异常后直接关闭，不重试以免重复执行。
    pub async fn call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.rpc("tools/call", json!({ "name": name, "arguments": arguments })).await
    }

    /// 结束子进程；关闭失败不覆盖原始错误。
    pub fn shutdown(&mut self) {
        let _ = self.child.start_kill();
    }

    /// 发送无需等待响应的 JSON-RPC 通知。
    async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let line = serde_json::to_string(&message).map_err(|_| "外部服务通信失败".to_string())?;
        self.stdin.write_all(line.as_bytes()).await.map_err(|_| "服务启动失败，请检查命令与路径".to_string())?;
        self.stdin.write_all(b"\n").await.map_err(|_| "服务启动失败，请检查命令与路径".to_string())?;
        self.stdin.flush().await.map_err(|_| "服务启动失败，请检查命令与路径".to_string())
    }

    /// 发送 JSON-RPC 请求并按 id 匹配响应，超时立即结束子进程。
    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let line = serde_json::to_string(&message).map_err(|_| "外部服务通信失败".to_string())?;
        self.stdin.write_all(line.as_bytes()).await.map_err(|_| "服务启动失败，请检查命令与路径".to_string())?;
        self.stdin.write_all(b"\n").await.map_err(|_| "服务启动失败，请检查命令与路径".to_string())?;
        self.stdin.flush().await.map_err(|_| "服务启动失败，请检查命令与路径".to_string())?;
        // ---- 写入请求并等待匹配 id 的响应 ----
        let fut = async {
            let mut buffer = String::new();
            loop {
                buffer.clear();
                let bytes = self.stdout.read_line(&mut buffer).await
                    .map_err(|_| "外部服务通信中断".to_string())?;
                if bytes == 0 {
                    return Err("服务启动失败，请检查命令与路径".to_string());
                }
                let value: Value = serde_json::from_str(buffer.trim())
                    .map_err(|_| "外部服务返回内容无效".to_string())?;
                if value.get("id").and_then(Value::as_u64) != Some(id) {
                    continue;
                }
                if let Some(error) = value.get("error") {
                    return Err(format!("外部服务调用失败：{}", redact_external(&error.to_string())));
                }
                return value.get("result").cloned().ok_or_else(|| "外部服务返回内容无效".to_string());
            }
        };
        // ---- 超时终止子进程，避免残留 ----
        match tokio::time::timeout(self.timeout, fut).await {
            Ok(result) => result,
            Err(_) => {
                self.shutdown();
                Err("外部服务响应超时，请检查命令与路径".to_string())
            }
        }
    }
}

/// 进程退出保障：会话作废或客户端释放时结束子进程。
impl Drop for McpClient {
    /// 释放与外部进程关联的资源，关闭失败不影响析构。
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 外部服务错误信息脱敏，避免回显凭据或底层堆栈。
pub fn redact_external(text: &str) -> String {
    crate::vault::redact(&text.chars().take(300).collect::<String>())
}
