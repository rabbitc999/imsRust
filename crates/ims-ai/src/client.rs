//! 供应商协议客户端：兼容 OpenAI 与 Anthropic 两种协议。
//!
//! 支持流式增量解析、按序号累积结构化工具调用、取消标记、流式失败回退非流式、
//! 空回复重试与图片请求降级。所有供应商错误在进入日志或界面前统一脱敏，
//! 不泄漏密钥或底层实现细节。

use crate::types::{ModelFailure, ProviderReply, ToolCall};
use crate::vault::redact;
use futures::StreamExt;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 供应商协议类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// OpenAI 兼容协议。
    OpenAI,
    /// Anthropic 兼容协议。
    Anthropic,
}

/// 协议字符串的解析与默认回退。
impl Provider {
    /// 从配置文本解析协议，未知值按 OpenAI 兼容处理。
    pub fn parse(raw: &str) -> Self {
        if raw == "anthropic" { Provider::Anthropic } else { Provider::OpenAI }
    }
}

/// 一轮对话的取消标记，同时用于用户主动停止与配置变更失效。
#[derive(Clone)]
pub struct Cancellation {
    /// 是否已取消。
    pub flag: Arc<AtomicBool>,
    /// 可保留状态的取消通知，确保先取消后等待也能立即唤醒。
    signal: tokio::sync::watch::Receiver<bool>,
    sender: Arc<tokio::sync::watch::Sender<bool>>,
}

/// 默认构造未取消的停止标记。
impl Default for Cancellation {
    /// 等价于 [`Cancellation::new`]，方便在结构体字段中直接使用默认值。
    fn default() -> Self {
        Self::new()
    }
}

/// 取消标记的创建、查询、触发与等待。
impl Cancellation {
    /// 构造未取消的标记。
    pub fn new() -> Self {
        let (sender, signal) = tokio::sync::watch::channel(false);
        Self { flag: Arc::new(AtomicBool::new(false)), signal, sender: Arc::new(sender) }
    }

    /// 查询是否已取消。
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// 标记取消并唤醒等待者。
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        let _ = self.sender.send(true);
    }

    /// 等待取消信号；已取消时立即返回。
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut rx = self.signal.clone();
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }
}

/// 流式累积器：按序号合并分片内容与工具调用参数。
#[derive(Debug, Default)]
pub struct StreamAccumulator {
    /// 助手文本。
    pub content: String,
    /// 思考文本。
    pub reasoning: String,
    /// 按序号累积的工具调用。
    pub tool_calls: BTreeMap<usize, ToolCallAccum>,
    /// 供应商原始内容块（Anthropic 工具轮次需要原样回传）。
    pub blocks: BTreeMap<usize, Value>,
    /// 是否已收到结束标记。
    pub stopped: bool,
}

/// 单个尚未完成的工具调用。
#[derive(Debug, Default, Clone)]
pub struct ToolCallAccum {
    /// 调用标识。
    pub id: String,
    /// 工具名称。
    pub name: String,
    /// 分片拼接后的参数文本。
    pub arguments: String,
}

/// 流式分片累积与最终结果输出。
impl StreamAccumulator {
    /// 输出已完成的工具调用列表，忽略名称为空的碎片。
    pub fn finish(&mut self) -> Vec<ToolCall> {
        let mut calls = Vec::new();
        for (_, item) in std::mem::take(&mut self.tool_calls) {
            if item.name.is_empty() {
                continue;
            }
            let arguments = if item.arguments.trim().is_empty() { "{}".to_string() } else { item.arguments };
            if serde_json::from_str::<Value>(&arguments).is_err() {
                continue;
            }
            calls.push(ToolCall { id: if item.id.is_empty() { "call".to_string() } else { item.id }, name: item.name, arguments });
        }
        calls
    }

    /// 输出供应商内容块列表。
    pub fn provider_content(&self) -> Option<Value> {
        if self.blocks.is_empty() {
            None
        } else {
            Some(Value::Array(self.blocks.values().cloned().collect()))
        }
    }
}

/// 解析一行 OpenAI 兼容流式数据，返回是否收到结束标记。
pub fn parse_openai_sse_line(line: &str, acc: &mut StreamAccumulator) -> Result<bool, String> {
    let Some(data) = line.trim().strip_prefix("data:") else { return Ok(false) };
    let data = data.trim();
    if data.is_empty() {
        return Ok(false);
    }
    // ---- 结束标记与错误响应判定 ----
    if data == "[DONE]" {
        acc.stopped = true;
        return Ok(true);
    }
    let body: Value = serde_json::from_str(data).map_err(|_| "模型返回内容格式无效".to_string())?;
    if let Some(err) = body.get("error") {
        return Err(redact(&err.to_string()));
    }
    // ---- 增量内容与工具调用累积 ----
    let Some(choice) = body.get("choices").and_then(Value::as_array).and_then(|a| a.first()) else {
        return Ok(false);
    };
    let delta = choice.get("delta").unwrap_or(&Value::Null);
    if let Some(content) = delta.get("content").and_then(Value::as_str) {
        acc.content.push_str(content);
    }
    if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
        acc.reasoning.push_str(reasoning);
    }
    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let entry = acc.tool_calls.entry(index).or_default();
            if let Some(id) = call.get("id").and_then(Value::as_str) {
                entry.id = id.to_string();
            }
            if let Some(function) = call.get("function") {
                if let Some(name) = function.get("name").and_then(Value::as_str) {
                    entry.name.push_str(name);
                }
                if let Some(args) = function.get("arguments").and_then(Value::as_str) {
                    entry.arguments.push_str(args);
                }
            }
        }
    }
    if choice.get("finish_reason").and_then(Value::as_str).is_some() {
        acc.stopped = true;
    }
    Ok(acc.stopped)
}

/// 解析一行 Anthropic 兼容流式数据，返回是否收到结束标记。
pub fn parse_anthropic_sse_line(line: &str, acc: &mut StreamAccumulator) -> Result<bool, String> {
    let Some(data) = line.trim().strip_prefix("data:") else { return Ok(false) };
    let data = data.trim();
    if data.is_empty() {
        return Ok(false);
    }
    let body: Value = serde_json::from_str(data).map_err(|_| "模型返回内容格式无效".to_string())?;
    // ---- 事件分派与错误拦截 ----
    match body.get("type").and_then(Value::as_str).unwrap_or("") {
        "error" => {
            let detail = body.get("error").and_then(|e| e.get("message")).and_then(Value::as_str)
                .unwrap_or("模型服务返回错误");
            return Err(redact(detail));
        }
        "message_stop" => {
            acc.stopped = true;
        }
        // ---- 内容块起始：记录工具调用与原始块 ----
        "content_block_start" => {
            let index = body.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let mut block = body.get("content_block").cloned().unwrap_or(json!({}));
            if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                if let Some(id) = block.get("id").and_then(Value::as_str) {
                    acc.tool_calls.entry(index).or_default().id = id.to_string();
                }
                if let Some(name) = block.get("name").and_then(Value::as_str) {
                    acc.tool_calls.entry(index).or_default().name = name.to_string();
                }
                if let Some(input) = block.get("input") {
                    // 起始块的 input 通常为空对象，后续分片才带完整参数，不能提前占位。
                    if !input.as_object().is_some_and(|o| o.is_empty()) {
                        acc.tool_calls.entry(index).or_default().arguments = input.to_string();
                    }
                }
            }
            if block.get("type").and_then(Value::as_str) == Some("text")
                && matches!(block.get("text"), None | Some(Value::Null))
            {
                block["text"] = Value::String(String::new());
            }
            acc.blocks.insert(index, block);
        }
        // ---- 内容块增量：拼接文本、思考与工具参数 ----
        "content_block_delta" => {
            let index = body.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let delta = body.get("delta").unwrap_or(&Value::Null);
            match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                "text_delta" => {
                    if let Some(text) = delta.get("text").and_then(Value::as_str) {
                        acc.content.push_str(text);
                        let block = acc.blocks.entry(index).or_insert_with(|| json!({"type":"text","text":""}));
                        if let Some(existing) = block.get("text").and_then(Value::as_str) {
                            block["text"] = Value::String(format!("{}{}", existing, text));
                        }
                    }
                }
                "thinking_delta" => {
                    if let Some(text) = delta.get("thinking").and_then(Value::as_str) {
                        acc.reasoning.push_str(text);
                        let block = acc.blocks.entry(index).or_insert_with(|| json!({"type":"thinking","thinking":""}));
                        if let Some(existing) = block.get("thinking").and_then(Value::as_str) {
                            block["thinking"] = Value::String(format!("{}{}", existing, text));
                        }
                    }
                }
                "signature_delta" => {
                    if let Some(sig) = delta.get("signature").and_then(Value::as_str) {
                        if let Some(block) = acc.blocks.get_mut(&index) {
                            block["signature"] = Value::String(sig.to_string());
                        }
                    }
                }
                "input_json_delta" => {
                    if let Some(part) = delta.get("partial_json").and_then(Value::as_str) {
                        acc.tool_calls.entry(index).or_default().arguments.push_str(part);
                    }
                }
                _ => {}
            }
        }
        // ---- 内容块结束：回填工具输入 ----
        "content_block_stop" => {
            let index = body.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(call) = acc.tool_calls.get(&index) {
                if let Ok(input) = serde_json::from_str::<Value>(&call.arguments) {
                    if let Some(block) = acc.blocks.get_mut(&index) {
                        block["input"] = input;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(acc.stopped)
}

/// 从非流式响应中解析 OpenAI 协议的工具调用。
pub fn parse_openai_tool_calls(message: &Value) -> Vec<ToolCall> {
    message.get("tool_calls").and_then(Value::as_array).map(|calls| {
        calls.iter().filter_map(|item| {
            let func = item.get("function")?;
            let name = func.get("name")?.as_str()?.to_string();
            let arguments = func.get("arguments").and_then(Value::as_str)
                .unwrap_or("{}").to_string();
            if serde_json::from_str::<Value>(&arguments).is_err() {
                return None;
            }
            Some(ToolCall {
                id: item.get("id").and_then(Value::as_str).unwrap_or("call").to_string(),
                name,
                arguments,
            })
        }).collect()
    }).unwrap_or_default()
}

/// 从非流式响应中解析 Anthropic 内容块，返回文本、思考、工具调用与原始块。
pub fn parse_anthropic_content(content: &Value) -> (String, String, Vec<ToolCall>, Value) {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls = Vec::new();
    let mut blocks = Vec::new();
    if let Some(items) = content.as_array() {
        for block in items {
            blocks.push(block.clone());
            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => text.push_str(block.get("text").and_then(Value::as_str).unwrap_or("")),
                "thinking" => reasoning.push_str(block.get("thinking").and_then(Value::as_str).unwrap_or("")),
                "tool_use" => {
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let arguments = block.get("input").unwrap_or(&Value::Null).to_string();
                    calls.push(ToolCall {
                        id: block.get("id").and_then(Value::as_str).unwrap_or("toolu").to_string(),
                        name,
                        arguments,
                    });
                }
                _ => {}
            }
        }
    }
    (text, reasoning, calls, Value::Array(blocks))
}

/// 把图片内容块降级为纯文本说明，用于模型不支持视觉或上游拒绝图片时重试。
pub fn degrade_images(messages: Vec<Value>) -> Vec<Value> {
    messages.into_iter().map(|mut message| {
        if let Some(Value::Array(parts)) = message.get_mut("content") {
            let mut text_parts = Vec::new();
            let mut changed = false;
            for part in parts.iter() {
                let ty = part.get("type").and_then(Value::as_str).unwrap_or("");
                if ty == "image" || ty == "image_url" {
                    changed = true;
                } else if ty == "text" {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        text_parts.push(text.to_string());
                    }
                } else {
                    return message;
                }
            }
            if changed {
                text_parts.push("（当前不支持查看图片，已仅保留文件信息）".to_string());
                message["content"] = Value::String(text_parts.join("\n"));
            }
        }
        message
    }).collect()
}

/// 消息中是否包含图片内容块。
pub fn has_images(messages: &[Value]) -> bool {
    messages.iter().any(|m| {
        m.get("content").and_then(Value::as_array).is_some_and(|parts| {
            parts.iter().any(|p| matches!(p.get("type").and_then(Value::as_str), Some("image" | "image_url")))
        })
    })
}

/// 构造上游请求：地址、认证头与请求体。工具白名单由调用方预先按档位过滤。
#[allow(clippy::too_many_arguments)]
pub fn build_request(
    provider: Provider,
    base_url: &str,
    model: &str,
    key: &str,
    max_tokens: u32,
    system: &str,
    messages: Vec<Value>,
    tools: Vec<Value>,
    stream: bool,
) -> (String, Vec<(String, String)>, Value) {
    let base = base_url.trim_end_matches('/');
    match provider {
        // ---- OpenAI 兼容协议：系统提示置于消息首位 ----
        Provider::OpenAI => {
            let mut wire = vec![json!({ "role": "system", "content": system })];
            wire.extend(messages);
            let mut body = json!({
                "model": model,
                "stream": stream,
                "max_tokens": max_tokens,
                "messages": wire,
            });
            if !tools.is_empty() {
                body["tools"] = Value::Array(tools);
            }
            (format!("{}/chat/completions", base), vec![
                ("Authorization".to_string(), format!("Bearer {}", key)),
            ], body)
        }
        // ---- Anthropic 协议：把工具链翻译为内容块 ----
        Provider::Anthropic => {
            let mut translated = Vec::with_capacity(messages.len());
            for message in messages {
                let role = message.get("role").and_then(Value::as_str).unwrap_or("");
                if role == "tool" {
                    translated.push(json!({
                        "role": "user",
                        "content": [{
                            "type": "tool_result",
                            "tool_use_id": message.get("tool_call_id"),
                            "content": message.get("content"),
                        }]
                    }));
                } else if let Some(provider_content) = message.get("provider_content") {
                    translated.push(json!({ "role": "assistant", "content": provider_content }));
                } else if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                    let mut blocks = Vec::new();
                    let text = message.get("content").and_then(Value::as_str).unwrap_or("");
                    if !text.is_empty() {
                        blocks.push(json!({ "type": "text", "text": text }));
                    }
                    for call in calls {
                        let args = call.get("function").and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str).unwrap_or("{}");
                        let input = serde_json::from_str::<Value>(args).unwrap_or(json!({}));
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": call.get("id"),
                            "name": call.get("function").and_then(|f| f.get("name")),
                            "input": input,
                        }));
                    }
                    translated.push(json!({ "role": "assistant", "content": blocks }));
                } else {
                    translated.push(message);
                }
            }
            let mut body = json!({
                "model": model,
                "stream": stream,
                "max_tokens": max_tokens,
                "system": system,
                "messages": translated,
            });
            if !tools.is_empty() {
                body["tools"] = Value::Array(tools);
            }
            (format!("{}/messages", base), vec![
                ("x-api-key".to_string(), key.to_string()),
                ("anthropic-version".to_string(), "2023-06-01".to_string()),
            ], body)
        }
    }
}

/// 供应商协议客户端。
pub struct ProviderClient {
    http: Client,
    provider: Provider,
    base_url: String,
    model: String,
    key: String,
    max_tokens: u32,
    context_budget: usize,
}

/// 单次模型请求的实现：预算检查、流式优先与回退。
impl ProviderClient {
    /// 构造客户端；`key` 只保存在内存中，绝不写入日志。
    pub fn new(provider: Provider, base_url: String, model: String, key: String, max_tokens: u32, context_budget: usize) -> Self {
        Self {
            http: Client::builder().timeout(Duration::from_secs(120)).build().unwrap_or_else(|_| Client::new()),
            provider,
            base_url,
            model,
            key,
            max_tokens,
            context_budget,
        }
    }

    /// 单次模型请求：优先流式，失败后回退非流式，空回复自动重试一次。
    pub async fn complete(
        &self,
        system: &str,
        messages: Vec<Value>,
        tools: Vec<Value>,
        cancel: &Cancellation,
    ) -> Result<ProviderReply, ModelFailure> {
        let budget = serde_json::to_string(&json!({ "system": system, "messages": messages, "tools": tools }))
            .map(|s| s.len()).unwrap_or(0);
        if budget > self.context_budget {
            return Err(ModelFailure::new(413, "发送内容超出模型处理上限，请清空历史或缩短消息", "context budget exceeded", Some(&self.key)));
        }
        let mut reply = match self.stream_once(system, messages.clone(), tools.clone(), cancel).await {
            Ok(reply) => reply,
            Err(failure) => {
                if cancel.is_cancelled() {
                    return Err(failure);
                }
                // 流式失败且尚未产生任何可见结果时回退非流式，避免重复执行已发出的工具。
                tracing::warn!("[ims] 流式回复未成功，尝试常规回复：{}", failure.detail);
                self.non_stream_once(system, messages.clone(), tools.clone(), cancel).await?
            }
        };
        if reply.content.trim().is_empty() && reply.tool_calls.is_empty() && reply.reasoning.trim().is_empty() {
            reply = self.non_stream_once(system, messages, tools, cancel).await?;
            if reply.content.trim().is_empty() && reply.tool_calls.is_empty() && reply.reasoning.trim().is_empty() {
                reply.content = "抱歉，暂时没有收到回复，请再试一次。".to_string();
            }
        }
        reply.content = visible_reply(&reply.content);
        Ok(reply)
    }

    /// 流式请求；按行增量累积文本与工具调用。
    async fn stream_once(
        &self,
        system: &str,
        messages: Vec<Value>,
        tools: Vec<Value>,
        cancel: &Cancellation,
    ) -> Result<ProviderReply, ModelFailure> {
        // ---- 构造请求并等待上游响应 ----
        let (url, headers, body) = build_request(
            self.provider, &self.base_url, &self.model, &self.key, self.max_tokens,
            system, messages, tools, true,
        );
        let mut request = self.http.post(&url).header("Content-Type", "application/json");
        for (name, value) in headers {
            request = request.header(&name, &value);
        }
        let response = tokio::select! {
            result = request.json(&body).send() => result,
            _ = cancel.cancelled() => return Err(cancelled_failure()),
        }.map_err(|err| http_failure(err, &self.key))?;
        if !response.status().is_success() {
            let status = response.status().as_u16() as i32;
            let detail = response.text().await.unwrap_or_default();
            return Err(vision_or_http_failure(self.provider, status, &detail, &self.key));
        }
        // ---- 逐行解析流式事件并响应取消 ----
        let mut stream = response.bytes_stream();
        let mut acc = StreamAccumulator::default();
        let mut pending = String::new();
        let mut emitted_text = false;
        loop {
            if cancel.is_cancelled() {
                return Err(cancelled_failure());
            }
            let chunk = tokio::select! {
                next = stream.next() => next,
                _ = cancel.cancelled() => return Err(cancelled_failure()),
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|err| http_failure(err, &self.key))?;
            pending.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = pending.find('\n') {
                let line = pending[..pos].trim_end_matches('\r').to_string();
                pending.drain(..pos + 1);
                if line.trim().is_empty() {
                    continue;
                }
                let done = match self.provider {
                    Provider::OpenAI => parse_openai_sse_line(&line, &mut acc),
                    Provider::Anthropic => parse_anthropic_sse_line(&line, &mut acc),
                }.map_err(|detail| ModelFailure::new(502, "模型回复失败", detail, Some(&self.key)))?;
                emitted_text |= !acc.content.is_empty() || !acc.tool_calls.is_empty();
                if done {
                    break;
                }
            }
            if acc.stopped {
                break;
            }
        }
        // ---- 处理尾部未换行分片并组装回复 ----
        if !pending.trim().is_empty() && !acc.stopped {
            let done = match self.provider {
                Provider::OpenAI => parse_openai_sse_line(&pending, &mut acc),
                Provider::Anthropic => parse_anthropic_sse_line(&pending, &mut acc),
            }.map_err(|detail| ModelFailure::new(502, "模型回复失败", detail, Some(&self.key)))?;
            emitted_text |= !acc.content.is_empty() || !acc.tool_calls.is_empty();
            if done {
                acc.stopped = true;
            }
        }
        if !emitted_text && !acc.stopped {
            return Err(ModelFailure::new(502, "模型回复失败", "stream ended without payload", Some(&self.key)));
        }
        let tool_calls = acc.finish();
        let provider_content = if self.provider == Provider::Anthropic { acc.provider_content() } else { None };
        Ok(ProviderReply {
            content: acc.content,
            reasoning: acc.reasoning,
            tool_calls,
            provider_content,
        })
    }

    /// 非流式请求，同时作为流式失败与空回复的回退路径。
    async fn non_stream_once(
        &self,
        system: &str,
        messages: Vec<Value>,
        tools: Vec<Value>,
        cancel: &Cancellation,
    ) -> Result<ProviderReply, ModelFailure> {
        let (url, headers, body) = build_request(
            self.provider, &self.base_url, &self.model, &self.key, self.max_tokens,
            system, messages, tools, false,
        );
        let mut request = self.http.post(&url).header("Content-Type", "application/json");
        for (name, value) in headers {
            request = request.header(&name, &value);
        }
        // ---- 取消感知发送与 HTTP 状态检查 ----
        let response = tokio::select! {
            result = request.json(&body).send() => result,
            _ = cancel.cancelled() => return Err(cancelled_failure()),
        }.map_err(|err| http_failure(err, &self.key))?;
        if !response.status().is_success() {
            let status = response.status().as_u16() as i32;
            let detail = response.text().await.unwrap_or_default();
            return Err(vision_or_http_failure(self.provider, status, &detail, &self.key));
        }
        // ---- 响应体解析与错误拦截 ----
        let raw = response.text().await.map_err(|err| http_failure(err, &self.key))?;
        let data: Value = serde_json::from_str(&raw)
            .map_err(|_| ModelFailure::new(502, "模型回复失败", "invalid response body", Some(&self.key)))?;
        if let Some(err) = data.get("error") {
            return Err(ModelFailure::new(502, "模型回复失败", err.to_string(), Some(&self.key)));
        }
        // ---- 按供应商提取回复内容 ----
        if self.provider == Provider::Anthropic {
            let content = data.get("content").unwrap_or(&Value::Null);
            let (text, reasoning, calls, blocks) = parse_anthropic_content(content);
            Ok(ProviderReply {
                content: text,
                reasoning,
                tool_calls: calls,
                provider_content: Some(blocks),
            })
        } else {
            let message = data.get("choices").and_then(Value::as_array)
                .and_then(|a| a.first()).and_then(|c| c.get("message"))
                .ok_or_else(|| ModelFailure::new(502, "模型回复失败", "missing assistant message", Some(&self.key)))?;
            Ok(ProviderReply {
                content: message.get("content").and_then(Value::as_str).unwrap_or("").to_string(),
                reasoning: message.get("reasoning_content").and_then(Value::as_str).unwrap_or("").to_string(),
                tool_calls: parse_openai_tool_calls(message),
                provider_content: None,
            })
        }
    }
}

/// 仅接受完整的独立回复标记，不把正文里的示例文本当作工具调用。
pub fn visible_reply(answer: &str) -> String {
    /// 完整独立回复标记的正则缓存，避免重复编译。
    static TAGGED: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    let pattern = TAGGED.get_or_init(|| regex::Regex::new(r"(?s)^\s*<assistant_reply>(.*?)</assistant_reply>(?:\s*<assistant_end>.*?</assistant_end>)?\s*$").ok());
    if let Some(pattern) = pattern.as_ref() {
        if let Some(caps) = pattern.captures(answer) {
            return caps.get(1).map(|m| m.as_str().trim().to_string()).unwrap_or_else(|| answer.to_string());
        }
    }
    answer.to_string()
}

/// 构造用户主动停止或配置变更取消对应的失败信息。
fn cancelled_failure() -> ModelFailure {
    ModelFailure::new(0, "本轮已停止", "cancelled", None)
}

/// 把网络异常映射为带状态码与业务提示的失败信息，并脱敏诊断详情。
fn http_failure(err: reqwest::Error, key: &str) -> ModelFailure {
    let status = if err.is_timeout() {
        408
    } else if err.is_connect() || err.is_request() {
        0
    } else {
        -1
    };
    let message = if err.is_timeout() {
        "等待模型回复超时"
    } else {
        "模型服务暂时无法连接"
    };
    ModelFailure::new(status, message, err.to_string(), Some(key))
}

/// 把上游 HTTP 错误码翻译为业务提示，并把诊断详情裁剪到 1200 字符后脱敏。
fn vision_or_http_failure(provider: Provider, status: i32, detail: &str, key: &str) -> ModelFailure {
    let message = match status {
        401 => "模型服务的身份验证失败，请联系管理员检查服务端密钥配置",
        402 => "模型服务账户可能余额不足，请联系管理员检查计费状态",
        403 => "模型服务拒绝了请求，请联系管理员检查该密钥是否有权使用所选模型",
        404 => "模型服务找不到所选模型或接口，请尝试切换模型，或联系管理员检查模型 ID 和服务地址",
        408 => "等待模型回复超时",
        413 => "发送给模型的内容过大，请减少附件或缩短消息",
        422 if provider == Provider::Anthropic || provider == Provider::OpenAI => "模型服务无法处理当前内容，请检查图片格式和所选模型的能力",
        429 => "模型服务暂时限制了请求频率，或用量已达上限",
        s if s >= 500 => "模型服务暂时无法响应，请稍后重试",
        _ => "模型服务无法处理这条消息，请检查所选模型是否支持当前附件和工具",
    };
    ModelFailure::new(status, message, detail.chars().take(1200).collect::<String>(), Some(key))
}

/// 供应商协议解析与流式累积的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验 OpenAI 流按 index 合并文本、思考与乱序到达的工具调用分片。
    #[test]
    fn openai_stream_accumulates_text_and_tool_calls_by_index() {
        let mut acc = StreamAccumulator::default();
        parse_openai_sse_line(r#"data: {"choices":[{"delta":{"content":"正在","reasoning_content":"思考"}}]}"#, &mut acc).unwrap();
        parse_openai_sse_line(r#"data: {"choices":[{"delta":{"content":"查询"}}]}"#, &mut acc).unwrap();
        parse_openai_sse_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_2","function":{"name":"ims_update","arguments":"{\"id\":"}}]}}]}"#, &mut acc).unwrap();
        parse_openai_sse_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"ims_query","arguments":"{\"model\":"}}]}}]}"#, &mut acc).unwrap();
        parse_openai_sse_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"ticket\"}"}}]}}]}"#, &mut acc).unwrap();
        parse_openai_sse_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"\"abc\"}"}}]}}]}"#, &mut acc).unwrap();
        assert_eq!(acc.content, "正在查询");
        assert_eq!(acc.reasoning, "思考");
        let calls = acc.finish();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "ims_query");
        assert_eq!(calls[0].arguments, r#"{"model":"ticket"}"#);
        assert_eq!(calls[1].name, "ims_update");
        assert_eq!(calls[1].arguments, r#"{"id":"abc"}"#);
    }

    /// 校验 [DONE] 结束标记与 error 事件中的密钥脱敏。
    #[test]
    fn openai_stream_handles_done_and_error() {
        let mut acc = StreamAccumulator::default();
        assert!(parse_openai_sse_line("data: [DONE]", &mut acc).unwrap());
        assert!(acc.stopped);
        let err = parse_openai_sse_line(r#"data: {"error":{"message":"sk-badSecret123456"}}"#, &mut acc).unwrap_err();
        assert!(!err.contains("badSecret123456"));
    }

    /// 校验 Anthropic 流拼接增量工具参数并保留原始内容块。
    #[test]
    fn anthropic_stream_accumulates_partial_tool_input() {
        let mut acc = StreamAccumulator::default();
        parse_anthropic_sse_line(r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#, &mut acc).unwrap();
        parse_anthropic_sse_line(r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"好的"}}"#, &mut acc).unwrap();
        parse_anthropic_sse_line(r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"ims_get","input":{}}}"#, &mut acc).unwrap();
        parse_anthropic_sse_line(r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"model\":\""}}"#, &mut acc).unwrap();
        parse_anthropic_sse_line(r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"ticket\"}"}}"#, &mut acc).unwrap();
        parse_anthropic_sse_line(r#"data: {"type":"content_block_stop","index":1}"#, &mut acc).unwrap();
        assert!(parse_anthropic_sse_line(r#"data: {"type":"message_stop"}"#, &mut acc).unwrap());
        assert_eq!(acc.content, "好的");
        let calls = acc.finish();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "toolu_1");
        assert_eq!(calls[0].name, "ims_get");
        assert_eq!(calls[0].arguments, r#"{"model":"ticket"}"#);
        let blocks = acc.provider_content().unwrap();
        assert_eq!(blocks[0]["text"], "好的");
        assert_eq!(blocks[1]["input"]["model"], "ticket");
    }

    /// 校验非流式内容块解析出文本、思考与工具调用。
    #[test]
    fn anthropic_non_stream_content_parsing() {
        let content = json!([
            {"type":"thinking","thinking":"先确认结构"},
            {"type":"text","text":"正在创建"},
            {"type":"tool_use","id":"toolu_2","name":"ims_create","input":{"model":"ticket","values":{}}}
        ]);
        let (text, reasoning, calls, blocks) = parse_anthropic_content(&content);
        assert_eq!(text, "正在创建");
        assert_eq!(reasoning, "先确认结构");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "ims_create");
        assert_eq!(blocks.as_array().unwrap().len(), 3);
    }

    /// 校验两种协议请求构造及图片降级行为。
    #[test]
    fn builds_provider_specific_requests_and_degrades_images() {
        let messages = vec![json!({"role":"user","content":[{"type":"text","text":"看图"},{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}]})];
        assert!(has_images(&messages));
        let (url, headers, body) = build_request(Provider::OpenAI, "https://api.test/v1", "m1", "sk-test", 100, "规则", messages.clone(), vec![], true);
        assert_eq!(url, "https://api.test/v1/chat/completions");
        assert_eq!(headers[0].1, "Bearer sk-test");
        assert_eq!(body["stream"], true);
        let degraded = degrade_images(messages.clone());
        assert!(!has_images(&degraded));
        assert!(degraded[0]["content"].as_str().unwrap().contains("不支持查看图片"));
        let (url, headers, body) = build_request(Provider::Anthropic, "https://api.anthropic.com/v1", "claude", "token", 100, "规则", degraded, vec![json!({"name":"ims_query"})], false);
        assert_eq!(url, "https://api.anthropic.com/v1/messages");
        assert!(headers.iter().any(|(k, _)| k == "x-api-key"));
        assert_eq!(body["tools"][0]["name"], "ims_query");
    }
}
