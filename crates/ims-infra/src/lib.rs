//! 可选基础设施适配层：Redis 缓存、RabbitMQ 消息队列以及零外部依赖的内存回退实现。
//!
//! 未开启外部中间件时，所有功能均由内存实现承担，本地开发与测试无需安装 Redis / RabbitMQ。

// 生产构建禁止直接 panic 与解包，要求转为中文业务错误或兜底值；测试代码保留断言式写法。
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

/// 缓存抽象：可选 Redis 实现与零外部依赖的内存实现。
pub mod cache;
/// 基础设施层统一错误类型。
pub mod error;
/// 示例系统常用异步事件类型与事件信封构造函数。
pub mod events;
/// 消息总线抽象：可选 RabbitMQ 实现与进程内内存回退。
pub mod mq;

pub use cache::{build_cache, Cache, CacheHealth, MemoryCache, RedisCache};
pub use error::InfraError;
pub use events::{
    envelope, EVENT_DEFENSE_SCHEDULED, EVENT_FILE_UPLOADED, EVENT_NOTIFICATION_CREATED,
    EVENT_REVIEW_ASSIGNED, EVENT_STAGE_APPROVED, EVENT_STAGE_REJECTED, EVENT_STAGE_SUBMITTED,
};
pub use mq::{
    build_bus, BusHealth, EventEnvelope, InMemoryBus, MessageBus, RabbitMqBus, RabbitMqConfig,
};
