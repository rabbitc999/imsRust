//! 异步事件总线：可选 RabbitMQ 实现与零外部依赖的内存广播实现。

use crate::error::InfraError;
use async_trait::async_trait;
use futures::future::BoxFuture;
use futures::StreamExt;
use lapin::options::{
    BasicAckOptions, BasicConsumeOptions, BasicPublishOptions, BasicQosOptions,
    ConfirmSelectOptions, ExchangeDeclareOptions, QueueBindOptions, QueueDeclareOptions,
};
use lapin::publisher_confirm::Confirmation;
use lapin::types::FieldTable;
use lapin::{BasicProperties, Connection, ConnectionProperties, ExchangeKind};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use tracing::warn;
use uuid::Uuid;

/// 统一的异步事件信封。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// UUID v4 文本。
    pub event_id: String,
    /// 事件类型，例如 `dissertation.stage.submitted`。
    pub event_type: String,
    /// 事件发生时间，格式 `%Y-%m-%d %H:%M:%S`。
    pub occurred_at: String,
    /// 事件载荷，内容为可序列化为 JSON 的业务数据。
    pub payload: Value,
}

/// 消息总线健康检查信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusHealth {
    /// 消息总线后端名称，如 `memory` 或 `rabbitmq`。
    pub backend: &'static str,
    /// 后端是否就绪；RabbitMQ 连接断开时为 false。
    pub ready: bool,
    /// 面向健康检查接口的中文状态说明，连接串中密码已脱敏。
    pub detail: String,
}

/// 消息总线统一接口。
#[async_trait]
pub trait MessageBus: Send + Sync {
    /// 发布事件；内存实现无订阅者时仍成功，RabbitMQ 实现在 broker NACK 时返回错误。
    async fn publish(&self, event: EventEnvelope) -> Result<(), InfraError>;
    /// 返回总线健康状态与中文说明，供健康检查接口展示。
    async fn health(&self) -> BusHealth;
}

// ---- 内存广播总线 ----
/// 基于 Tokio 广播通道的内存消息总线；无订阅者时发布依然成功。
pub struct InMemoryBus {
    sender: broadcast::Sender<EventEnvelope>,
}

/// 内存总线构造与订阅管理。
impl InMemoryBus {
    /// 创建指定容量的广播通道，容量下限为 1。
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity.max(1));
        Self { sender }
    }

    /// 注册一个订阅端；订阅端只接收注册之后发布的事件。
    pub fn subscribe(&self) -> broadcast::Receiver<EventEnvelope> {
        self.sender.subscribe()
    }

    /// 当前订阅端数量。
    pub fn subscriber_count(&self) -> usize {
        self.sender.receiver_count()
    }
}

/// 默认 256 条消息缓冲。
impl Default for InMemoryBus {
    /// 提供默认容量的内存总线。
    fn default() -> Self {
        Self::new(256)
    }
}

#[async_trait]
/// 内存总线接口实现，发布失败（无订阅者）视为正常。
impl MessageBus for InMemoryBus {
    /// 向广播通道投递事件，无订阅者时忽略发送错误。
    async fn publish(&self, event: EventEnvelope) -> Result<(), InfraError> {
        // 没有订阅者时 broadcast::Sender::send 返回 Err，此处视为正常。
        let _ = self.sender.send(event);
        Ok(())
    }

    /// 返回就绪状态与当前订阅端数量。
    async fn health(&self) -> BusHealth {
        BusHealth {
            backend: "memory",
            ready: true,
            detail: format!(
                "内存消息总线就绪，当前 {} 个订阅端",
                self.sender.receiver_count()
            ),
        }
    }
}

// ---- RabbitMQ 总线 ----
/// RabbitMQ 连接与拓扑配置。
#[derive(Debug, Clone)]
pub struct RabbitMqConfig {
    /// AMQP 连接地址，包含主机、端口与虚拟主机；错误文案中的密码会被脱敏。
    pub url: String,
    /// 交换机名称，声明为持久交换机。
    pub exchange: String,
    /// 交换机类型，支持 `topic`、`direct` 或 `fanout`。
    pub exchange_type: String,
    /// 队列名称，声明为持久队列并绑定到交换机。
    pub queue: String,
    /// 队列绑定路由键：topic 通常为 `#`，direct 可设为具体事件类型，fanout 忽略此项。
    pub routing_key: String,
    /// 单次预取消息条数，大于 0 时通过 `basic_qos` 生效。
    pub prefetch: u16,
    /// 是否开启发布确认，开启后等待 broker 的确认结果。
    pub publisher_confirms: bool,
}

/// 默认指向本机 topic 交换机与 `ims.events` 队列。
impl Default for RabbitMqConfig {
    /// 提供带 publisher confirms 与绑定键 `#` 的默认配置。
    fn default() -> Self {
        Self {
            url: "amqp://guest:guest@127.0.0.1:5672/%2f".to_owned(),
            exchange: "ims.events".to_owned(),
            exchange_type: "topic".to_owned(),
            queue: "ims.events".to_owned(),
            routing_key: "#".to_owned(),
            prefetch: 16,
            publisher_confirms: true,
        }
    }
}

/// 基于 `lapin` 的 RabbitMQ 消息总线，发布 JSON 编码的事件信封到 topic exchange。
pub struct RabbitMqBus {
    connection: Connection,
    publish_channel: lapin::Channel,
    config: RabbitMqConfig,
    exchange_kind: ExchangeKind,
    last_error: Mutex<Option<String>>,
}

/// RabbitMQ 连接建立、拓扑声明、消费与错误记录。
impl RabbitMqBus {
    /// 使用简化参数连接 RabbitMQ，自动声明 exchange、queue 并完成绑定。
    pub async fn connect(
        url: &str,
        exchange: &str,
        exchange_type: &str,
        queue: &str,
    ) -> Result<Self, InfraError> {
        let config = RabbitMqConfig {
            url: url.to_owned(),
            exchange: exchange.to_owned(),
            exchange_type: exchange_type.to_owned(),
            queue: queue.to_owned(),
            ..Default::default()
        };
        Self::connect_with_config(config).await
    }

    /// 使用完整配置连接 RabbitMQ 并声明拓扑。
    pub async fn connect_with_config(config: RabbitMqConfig) -> Result<Self, InfraError> {
        // ---- 解析交换机类型并建立连接 ----
        let exchange_kind = parse_exchange_kind(&config.exchange_type)?;
        let connection = tokio::time::timeout(
            Duration::from_secs(3),
            Connection::connect(&config.url, ConnectionProperties::default()),
        )
        .await
        .map_err(|_| {
            InfraError::new(format!(
                "RabbitMQ 连接超时（超过 3 秒，地址：{}）",
                redact_url(&config.url)
            ))
        })?
        .map_err(|err| {
            InfraError::new(format!(
                "RabbitMQ 连接失败（{}）：{}",
                redact_url(&config.url),
                err
            ))
        })?;

        // ---- 声明持久交换机与持久队列 ----
        let channel = connection
            .create_channel()
            .await
            .map_err(|err| InfraError::new(format!("RabbitMQ 创建通道失败：{}", err)))?;

        channel
            .exchange_declare(
                &config.exchange,
                exchange_kind.clone(),
                ExchangeDeclareOptions {
                    durable: true,
                    ..Default::default()
                },
                FieldTable::default(),
            )
            .await
            .map_err(|err| {
                InfraError::new(format!(
                    "RabbitMQ 声明交换机「{}」失败：{}",
                    config.exchange, err
                ))
            })?;

        channel
            .queue_declare(
                &config.queue,
                QueueDeclareOptions {
                    durable: true,
                    ..Default::default()
                },
                FieldTable::default(),
            )
            .await
            .map_err(|err| {
                InfraError::new(format!(
                    "RabbitMQ 声明队列「{}」失败：{}",
                    config.queue, err
                ))
            })?;

        // ---- 绑定队列、设置 QoS 与发布确认 ----
        let binding_key = if matches!(exchange_kind, ExchangeKind::Fanout) {
            ""
        } else {
            config.routing_key.as_str()
        };
        channel
            .queue_bind(
                &config.queue,
                &config.exchange,
                binding_key,
                QueueBindOptions::default(),
                FieldTable::default(),
            )
            .await
            .map_err(|err| {
                InfraError::new(format!(
                    "RabbitMQ 绑定队列「{}」到交换机「{}」失败：{}",
                    config.queue, config.exchange, err
                ))
            })?;

        if config.prefetch > 0 {
            channel
                .basic_qos(config.prefetch, BasicQosOptions::default())
                .await
                .map_err(|err| InfraError::new(format!("RabbitMQ 设置 prefetch 失败：{}", err)))?;
        }

        if config.publisher_confirms {
            channel
                .confirm_select(ConfirmSelectOptions::default())
                .await
                .map_err(|err| {
                    InfraError::new(format!("RabbitMQ 开启 publisher confirms 失败：{}", err))
                })?;
        }

        // ---- 构造总线实例 ----
        Ok(Self {
            connection,
            publish_channel: channel,
            config,
            exchange_kind,
            last_error: Mutex::new(None),
        })
    }

    /// 启动后台消费者，按到达顺序调用 `handler` 并确认消息；调用立即返回。
    pub async fn consume<F>(&self, mut handler: F) -> Result<(), InfraError>
    where
        F: FnMut(EventEnvelope) -> BoxFuture<'static, ()> + Send + 'static,
    {
        // ---- 检查 Tokio 运行时并创建消费通道 ----
        tokio::runtime::Handle::try_current()
            .map_err(|_| InfraError::new("启动 RabbitMQ 消费者需要处于 Tokio 运行时中"))?;

        let channel = self
            .connection
            .create_channel()
            .await
            .map_err(|err| InfraError::new(format!("RabbitMQ 消费通道创建失败：{}", err)))?;
        if self.config.prefetch > 0 {
            channel
                .basic_qos(self.config.prefetch, BasicQosOptions::default())
                .await
                .map_err(|err| InfraError::new(format!("RabbitMQ 设置 prefetch 失败：{}", err)))?;
        }
        let mut consumer = channel
            .basic_consume(
                &self.config.queue,
                &format!("ims-infra-{}", Uuid::new_v4()),
                BasicConsumeOptions::default(),
                FieldTable::default(),
            )
            .await
            .map_err(|err| {
                InfraError::new(format!(
                    "RabbitMQ 订阅队列「{}」失败：{}",
                    self.config.queue, err
                ))
            })?;

        // ---- 后台消费者：反序列化、派发与确认 ----
        tokio::spawn(async move {
            while let Some(delivery) = consumer.next().await {
                match delivery {
                    Ok(delivery) => {
                        match serde_json::from_slice::<EventEnvelope>(&delivery.data) {
                            Ok(event) => handler(event).await,
                            Err(err) => {
                                warn!("RabbitMQ 事件反序列化失败，已确认并忽略：{}", err);
                            }
                        }
                        if let Err(err) = delivery.ack(BasicAckOptions::default()).await {
                            warn!("RabbitMQ 消息确认失败：{}", err);
                        }
                    }
                    Err(err) => {
                        warn!("RabbitMQ 消费流异常，消费者退出：{}", err);
                        break;
                    }
                }
            }
        });
        Ok(())
    }

    /// 记录最近一次错误并包装成中文 `InfraError`。
    fn record_error(&self, detail: String) -> InfraError {
        *self.last_error.lock() = Some(detail.clone());
        InfraError::new(detail)
    }
}

#[async_trait]
/// RabbitMQ 总线接口实现：按事件类型路由并校验发布确认。
impl MessageBus for RabbitMqBus {
    /// 序列化事件信封并发布；开启 publisher confirms 时 NACK 视为失败。
    async fn publish(&self, event: EventEnvelope) -> Result<(), InfraError> {
        // ---- 计算路由键并序列化事件信封 ----
        let routing_key = if matches!(self.exchange_kind, ExchangeKind::Fanout) {
            ""
        } else {
            event.event_type.as_str()
        };
        let payload = serde_json::to_vec(&event)
            .map_err(|err| InfraError::new(format!("事件序列化失败：{}", err)))?;
        let properties = BasicProperties::default()
            .with_content_type("application/json".into())
            .with_message_id(event.event_id.clone().into())
            .with_delivery_mode(2);

        // ---- 投递到交换机并等待发布确认 ----
        let confirm = self
            .publish_channel
            .basic_publish(
                &self.config.exchange,
                routing_key,
                BasicPublishOptions::default(),
                &payload,
                properties,
            )
            .await
            .map_err(|err| {
                self.record_error(format!(
                    "RabbitMQ 发布事件「{}」失败：{}",
                    event.event_type, err
                ))
            })?;
        // ---- 处理确认结果并记录最近错误 ----
        let confirmation = confirm
            .await
            .map_err(|err| self.record_error(format!("RabbitMQ 等待发布确认失败：{}", err)))?;
        if confirmation == Confirmation::NotRequested {
            *self.last_error.lock() = None;
            return Ok(());
        }
        if confirmation.is_nack() {
            return Err(self.record_error(format!(
                "RabbitMQ 拒绝事件「{}」（broker NACK）",
                event.event_type
            )));
        }
        *self.last_error.lock() = None;
        Ok(())
    }

    /// 依据连接状态与最近错误返回健康信息，地址中密码已脱敏。
    async fn health(&self) -> BusHealth {
        let connected = self.connection.status().connected();
        let last_error = self.last_error.lock().clone();
        if connected {
            BusHealth {
                backend: "rabbitmq",
                ready: true,
                detail: format!(
                    "RabbitMQ 消息总线已就绪（交换机：{}，队列：{}，类型：{}）",
                    self.config.exchange, self.config.queue, self.config.exchange_type
                ),
            }
        } else {
            BusHealth {
                backend: "rabbitmq",
                ready: false,
                detail: last_error.unwrap_or_else(|| {
                    "RabbitMQ 连接已断开（地址：".to_owned() + &redact_url(&self.config.url) + "）"
                }),
            }
        }
    }
}

// ---- 后端选择与辅助 ----
/// 按配置构造消息总线；`enabled` 为 true 但 RabbitMQ 不可用时回退内存总线并打印中文警告。
pub fn build_bus(
    enabled: bool,
    url: &str,
    exchange: &str,
    exchange_type: &str,
    queue: &str,
) -> Arc<dyn MessageBus> {
    if enabled {
        let config = RabbitMqConfig {
            url: url.to_owned(),
            exchange: exchange.to_owned(),
            exchange_type: exchange_type.to_owned(),
            queue: queue.to_owned(),
            ..Default::default()
        };
        match connect_rabbitmq_sync(config) {
            Ok(bus) => return Arc::new(bus),
            Err(err) => warn!("RabbitMQ 初始化失败，已回退内存消息总线：{}", err.message),
        }
    }
    Arc::new(InMemoryBus::default())
}

/// 在独立线程与临时运行时中连接 RabbitMQ，避免阻塞调用方 Tokio 运行时。
fn connect_rabbitmq_sync(config: RabbitMqConfig) -> Result<RabbitMqBus, InfraError> {
    // lapin 的 IO 循环运行在独立线程上，连接对象跨运行时使用是安全的；
    // 使用独立线程 + 临时 CurrentThread 运行时避免阻塞调用方正在运行的 Tokio 运行时。
    let handle = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| InfraError::new(format!("RabbitMQ 连接运行时创建失败：{}", err)))?;
        runtime.block_on(RabbitMqBus::connect_with_config(config))
    });
    handle
        .join()
        .unwrap_or_else(|_| Err(InfraError::new("RabbitMQ 连接线程异常退出")))
}

/// 解析交换机类型名称，仅接受 topic/direct/fanout/headers。
fn parse_exchange_kind(kind: &str) -> Result<ExchangeKind, InfraError> {
    match kind.to_ascii_lowercase().as_str() {
        "topic" => Ok(ExchangeKind::Topic),
        "direct" => Ok(ExchangeKind::Direct),
        "fanout" => Ok(ExchangeKind::Fanout),
        "headers" => Ok(ExchangeKind::Headers),
        other => Err(InfraError::new(format!(
            "不支持的 RabbitMQ 交换机类型「{}」，可选 topic/direct/fanout/headers",
            other
        ))),
    }
}

/// 隐藏 AMQP 连接串中的凭据部分。
fn redact_url(url: &str) -> String {
    match url.find("://") {
        Some(pos) => {
            let (scheme, rest) = url.split_at(pos + 3);
            match rest.find('@') {
                Some(at) => format!("{}***@{}", scheme, &rest[at + 1..]),
                None => url.to_owned(),
            }
        }
        None => url.to_owned(),
    }
}

// ---- 单元测试 ----
#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{envelope, EVENT_STAGE_SUBMITTED};

    /// 验证内存总线的发布与订阅能收到完整事件信封。
    #[tokio::test]
    async fn in_memory_bus_publish_and_subscribe() {
        let bus = InMemoryBus::new(8);
        let mut rx = bus.subscribe();
        let event = envelope(
            EVENT_STAGE_SUBMITTED,
            serde_json::json!({ "stage": "开题" }),
        );
        bus.publish(event.clone()).await.expect("发布应成功");
        let received = rx.recv().await.expect("应收到事件");
        assert_eq!(received.event_id, event.event_id);
        assert_eq!(received.event_type, EVENT_STAGE_SUBMITTED);
        assert_eq!(received.payload["stage"], "开题");
        let health = bus.health().await;
        assert_eq!(health.backend, "memory");
        assert!(health.ready);
    }

    /// 验证无订阅者时发布依然成功。
    #[tokio::test]
    async fn in_memory_bus_publish_without_subscribers_is_ok() {
        let bus = InMemoryBus::default();
        assert_eq!(bus.subscriber_count(), 0);
        bus.publish(envelope("test.no.subscriber", serde_json::json!({})))
            .await
            .expect("无订阅者时也不应报错");
    }

    /// 验证禁用 RabbitMQ 或地址非法时回退内存总线。
    #[tokio::test]
    async fn build_bus_disabled_and_fallback_on_invalid_url() {
        let memory = build_bus(false, "not-a-url", "ims.events", "topic", "ims.events");
        assert_eq!(memory.health().await.backend, "memory");

        let fallback = build_bus(true, "not-a-url", "ims.events", "topic", "ims.events");
        assert_eq!(fallback.health().await.backend, "memory");
    }

    /// 验证 RabbitMQ 不可达时回退内存总线。
    #[tokio::test]
    async fn build_bus_falls_back_when_rabbitmq_unreachable() {
        let fallback = build_bus(
            true,
            "amqp://guest:guest@127.0.0.1:1/%2f",
            "ims.events",
            "topic",
            "ims.events",
        );
        assert_eq!(fallback.health().await.backend, "memory");
    }

    /// 验证非法交换机类型在连接前即被拒绝。
    #[tokio::test]
    async fn rabbitmq_connect_rejects_invalid_exchange_type() {
        let err = RabbitMqBus::connect(
            "amqp://127.0.0.1:1/%2f",
            "ims.events",
            "invalid",
            "ims.events",
        )
        .await
        .err()
        .expect("非法交换机类型应返回错误");
        assert!(err.message.contains("不支持的 RabbitMQ 交换机类型"));
    }
}
