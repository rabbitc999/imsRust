//! 可选基础设施适配层：Redis 缓存、RabbitMQ 消息队列以及零外部依赖的内存回退实现。
//!
//! 未开启外部中间件时，所有功能均由内存实现承担，本地开发与测试无需安装 Redis / RabbitMQ。

pub mod cache;
pub mod error;
pub mod events;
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
