//! 缓存抽象：可选 Redis 实现与零外部依赖的内存实现。
//!
//! TTL 约定：`ttl_secs == 0` 表示采用 `default_ttl_secs`；若两者均为 0 则表示永不过期。

use crate::error::InfraError;
use async_trait::async_trait;
use parking_lot::Mutex;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;
use tracing::warn;

/// 缓存健康检查信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheHealth {
    /// 缓存后端名称，如 `memory` 或 `redis`。
    pub backend: &'static str,
    /// 后端是否可用；Redis 探测失败回退内存缓存时，由内存实现返回自身健康状态。
    pub ready: bool,
    /// 面向健康检查接口的中文状态说明。
    pub detail: String,
}

/// 缓存后端统一接口。
#[async_trait]
pub trait Cache: Send + Sync {
    /// 读取键值；键不存在、过期或后端不可用时均返回 `None`。
    async fn get(&self, key: &str) -> Option<String>;
    /// 写入键值；`ttl_secs == 0` 采用默认 TTL，默认 TTL 也为 0 时不过期。
    async fn set(&self, key: &str, value: String, ttl_secs: u64);
    /// 删除指定键；后端不可用时静默忽略，不中断业务。
    async fn delete(&self, key: &str);
    /// 原子递增；首次写入时设置 TTL，后续递增保留原有过期时间。
    async fn incr(&self, key: &str, ttl_secs: u64) -> i64;
    /// 返回后端健康状态与中文说明，用于健康检查接口。
    async fn health(&self) -> CacheHealth;
}

// ---- 内存缓存实现 ----
/// 单个内存缓存条目，通过写入序号实现最旧淘汰。
struct MemoryEntry {
    value: String,
    expires_at: Option<Instant>,
    seq: u64,
}

/// 内存缓存受锁保护的全部状态。
struct MemoryState {
    entries: HashMap<String, MemoryEntry>,
    next_seq: u64,
    max_entries: usize,
    default_ttl_secs: u64,
}

/// 内存状态操作，所有方法都在持有 `MemoryState` 锁时调用。
impl MemoryState {
    /// 惰性清理已过期条目，避免每次读取都扫描全表之外还要等待后台任务。
    fn purge_expired(&mut self) {
        let now = Instant::now();
        self.entries
            .retain(|_, entry| entry.expires_at.is_none_or(|exp| exp > now));
    }

    /// 按参数与默认 TTL 规则计算绝对过期时刻，返回 `None` 表示永不过期。
    fn expiry(&self, ttl_secs: u64) -> Option<Instant> {
        let effective = if ttl_secs == 0 {
            self.default_ttl_secs
        } else {
            ttl_secs
        };
        if effective == 0 {
            None
        } else {
            Some(Instant::now() + Duration::from_secs(effective))
        }
    }

    /// 写入条目并清理过期项，超出容量时淘汰写入序号最小的条目。
    fn insert(&mut self, key: String, value: String, expires_at: Option<Instant>) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.entries.insert(
            key,
            MemoryEntry {
                value,
                expires_at,
                seq,
            },
        );
        self.purge_expired();
        while self.entries.len() > self.max_entries {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.seq)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
    }
}

/// 线程安全内存缓存：容量上限淘汰最旧写入条目，并惰性清理过期条目。
#[derive(Clone)]
pub struct MemoryCache {
    state: Arc<Mutex<MemoryState>>,
}

/// 内存缓存构造，`max_entries` 至少为 1 以避免无限写入。
impl MemoryCache {
    /// 创建共享状态的内存缓存；容量参数下限为 1。
    pub fn new(max_entries: usize, default_ttl_secs: u64) -> Self {
        Self {
            state: Arc::new(Mutex::new(MemoryState {
                entries: HashMap::new(),
                next_seq: 0,
                max_entries: max_entries.max(1),
                default_ttl_secs,
            })),
        }
    }
}

/// 默认 1024 条容量、300 秒 TTL。
impl Default for MemoryCache {
    /// 提供默认容量与 TTL 的内存缓存。
    fn default() -> Self {
        Self::new(1024, 300)
    }
}

#[async_trait]
/// 内存缓存接口实现，所有读写都在同一把锁内完成以保证原子性。
impl Cache for MemoryCache {
    /// 读取未过期的值，顺带清理过期条目。
    async fn get(&self, key: &str) -> Option<String> {
        let mut state = self.state.lock();
        state.purge_expired();
        state
            .entries
            .get(key)
            .filter(|entry| entry.expires_at.is_none_or(|exp| exp > Instant::now()))
            .map(|entry| entry.value.clone())
    }

    /// 按 TTL 规则写入值并可能触发容量淘汰。
    async fn set(&self, key: &str, value: String, ttl_secs: u64) {
        let mut state = self.state.lock();
        let expires_at = state.expiry(ttl_secs);
        state.insert(key.to_owned(), value, expires_at);
    }

    /// 删除指定键。
    async fn delete(&self, key: &str) {
        self.state.lock().entries.remove(key);
    }

    /// 原子递增；首次写入时设定 TTL，后续递增沿用原过期时刻。
    async fn incr(&self, key: &str, ttl_secs: u64) -> i64 {
        let mut state = self.state.lock();
        state.purge_expired();
        let next = state
            .entries
            .get(key)
            .map(|entry| entry.value.parse::<i64>().unwrap_or(0).saturating_add(1))
            .unwrap_or(1);
        let expires_at = state
            .entries
            .get(key)
            .and_then(|entry| entry.expires_at)
            .or_else(|| state.expiry(ttl_secs));
        state.insert(key.to_owned(), next.to_string(), expires_at);
        next
    }

    /// 清理过期条目后返回就绪状态和当前缓存规模。
    async fn health(&self) -> CacheHealth {
        let mut state = self.state.lock();
        state.purge_expired();
        let detail = format!(
            "内存缓存就绪，当前 {} 条，容量上限 {} 条，默认 TTL {} 秒",
            state.entries.len(),
            state.max_entries,
            state.default_ttl_secs
        );
        CacheHealth {
            backend: "memory",
            ready: true,
            detail,
        }
    }
}

// ---- Redis 缓存实现 ----
/// 基于 `redis` 异步连接管理器的缓存实现；所有连接与命令失败均返回中文信息，不 panic。
pub struct RedisCache {
    client: redis::Client,
    manager: OnceCell<ConnectionManager>,
    url: String,
    key_prefix: String,
    default_ttl_secs: u64,
    last_error: Mutex<Option<String>>,
}

/// Redis 缓存的构造、键前缀与错误记录辅助。
impl RedisCache {
    /// 仅解析配置地址并构造缓存实例，不立即建立网络连接。
    pub fn new(
        redis_url: &str,
        key_prefix: &str,
        default_ttl_secs: u64,
    ) -> Result<Self, InfraError> {
        let client = redis::Client::open(redis_url).map_err(|err| {
            InfraError::new(format!(
                "Redis 连接地址无效（{}）：{}",
                redact_url(redis_url),
                err
            ))
        })?;
        Ok(Self {
            client,
            manager: OnceCell::new(),
            url: redis_url.to_owned(),
            key_prefix: key_prefix.to_owned(),
            default_ttl_secs,
            last_error: Mutex::new(None),
        })
    }

    /// 构造并立即验证 Redis 连通性。
    pub async fn connect(
        redis_url: &str,
        key_prefix: &str,
        default_ttl_secs: u64,
    ) -> Result<Self, InfraError> {
        let cache = Self::new(redis_url, key_prefix, default_ttl_secs)?;
        cache.manager().await?;
        Ok(cache)
    }

    /// 返回带统一前缀的 Redis 键。
    pub fn prefixed_key(&self, key: &str) -> String {
        format!("{}{}", self.key_prefix, key)
    }

    /// 把 0 参数替换为默认 TTL；两者均为 0 时表示不设置过期时间。
    fn effective_ttl(&self, ttl_secs: u64) -> u64 {
        if ttl_secs == 0 {
            self.default_ttl_secs
        } else {
            ttl_secs
        }
    }

    /// 记录最近一次 Redis 错误并生成隐藏密码的中文提示。
    fn record_error(&self, action: &str, err: &redis::RedisError) -> String {
        let detail = format!(
            "Redis {} 失败（{}）：{}",
            action,
            redact_url(&self.url),
            err
        );
        *self.last_error.lock() = Some(detail.clone());
        detail
    }

    /// 惰性初始化并复用 `ConnectionManager`，由它负责断线重连。
    async fn manager(&self) -> Result<&ConnectionManager, InfraError> {
        self.manager
            .get_or_try_init(|| async {
                let config = ConnectionManagerConfig::new()
                    .set_connection_timeout(Duration::from_millis(1500))
                    .set_response_timeout(Duration::from_secs(3))
                    .set_number_of_retries(1);
                ConnectionManager::new_with_config(self.client.clone(), config).await
            })
            .await
            .map_err(|err| InfraError::new(self.record_error("连接", &err)))
    }
}

#[async_trait]
/// Redis 缓存接口实现：命令失败降级为空值/零值，不向业务抛异常。
impl Cache for RedisCache {
    /// 读取键值，连接或命令失败时返回 `None`。
    async fn get(&self, key: &str) -> Option<String> {
        let manager = self.manager().await.ok()?;
        let mut conn = manager.clone();
        match redis::cmd("GET")
            .arg(self.prefixed_key(key))
            .query_async::<Option<String>>(&mut conn)
            .await
        {
            Ok(value) => {
                *self.last_error.lock() = None;
                value
            }
            Err(err) => {
                self.record_error("读取缓存", &err);
                None
            }
        }
    }

    /// 写入键值，TTL 大于 0 时附带 `EX` 选项。
    async fn set(&self, key: &str, value: String, ttl_secs: u64) {
        let Ok(manager) = self.manager().await else {
            return;
        };
        let mut conn = manager.clone();
        let ttl = self.effective_ttl(ttl_secs);
        let mut cmd = redis::cmd("SET");
        cmd.arg(self.prefixed_key(key)).arg(value);
        if ttl > 0 {
            cmd.arg("EX").arg(ttl);
        }
        match cmd.query_async::<()>(&mut conn).await {
            Ok(()) => {
                *self.last_error.lock() = None;
            }
            Err(err) => {
                self.record_error("写入缓存", &err);
            }
        }
    }

    /// 删除指定键，失败时只记录最近错误。
    async fn delete(&self, key: &str) {
        let Ok(manager) = self.manager().await else {
            return;
        };
        let mut conn = manager.clone();
        match redis::cmd("DEL")
            .arg(self.prefixed_key(key))
            .query_async::<i64>(&mut conn)
            .await
        {
            Ok(_) => {
                *self.last_error.lock() = None;
            }
            Err(err) => {
                self.record_error("删除缓存", &err);
            }
        }
    }

    /// 原子递增；仅当键由本次调用创建时设置 TTL，避免重复递增续期。
    async fn incr(&self, key: &str, ttl_secs: u64) -> i64 {
        let Ok(manager) = self.manager().await else {
            return 0;
        };
        let mut conn = manager.clone();
        let full_key = self.prefixed_key(key);
        let ttl = self.effective_ttl(ttl_secs);
        match redis::cmd("INCR")
            .arg(&full_key)
            .query_async::<i64>(&mut conn)
            .await
        {
            Ok(value) => {
                if value == 1 && ttl > 0 {
                    if let Err(err) = redis::cmd("EXPIRE")
                        .arg(&full_key)
                        .arg(ttl)
                        .query_async::<i64>(&mut conn)
                        .await
                    {
                        self.record_error("设置过期时间", &err);
                        return value;
                    }
                }
                *self.last_error.lock() = None;
                value
            }
            Err(err) => {
                self.record_error("递增计数", &err);
                0
            }
        }
    }

    /// 通过 PING 探测连通性，并给出隐藏凭据的健康详情。
    async fn health(&self) -> CacheHealth {
        match self.manager().await {
            Ok(manager) => {
                let mut conn = manager.clone();
                match redis::cmd("PING").query_async::<String>(&mut conn).await {
                    Ok(pong) if pong.eq_ignore_ascii_case("PONG") => {
                        *self.last_error.lock() = None;
                        CacheHealth {
                            backend: "redis",
                            ready: true,
                            detail: format!(
                                "Redis 缓存已就绪（{}，键前缀：{}）",
                                redact_url(&self.url),
                                self.key_prefix
                            ),
                        }
                    }
                    Ok(other) => CacheHealth {
                        backend: "redis",
                        ready: false,
                        detail: format!("Redis 健康检查响应异常：{}", other),
                    },
                    Err(err) => CacheHealth {
                        backend: "redis",
                        ready: false,
                        detail: self.record_error("健康检查", &err),
                    },
                }
            }
            Err(err) => CacheHealth {
                backend: "redis",
                ready: false,
                detail: err.message,
            },
        }
    }
}

// ---- 后端选择与连通性探测 ----
/// 根据配置构造缓存后端；`redis` 初始化失败时回退内存缓存并打印中文警告。
pub fn build_cache(
    backend: &str,
    redis_url: &str,
    key_prefix: &str,
    max_entries: usize,
    default_ttl_secs: u64,
) -> Arc<dyn Cache> {
    if backend.eq_ignore_ascii_case("redis") {
        match build_redis_cache(redis_url, key_prefix, default_ttl_secs) {
            Ok(cache) => return Arc::new(cache),
            Err(err) => warn!("Redis 缓存初始化失败，已回退内存缓存：{}", err.message),
        }
    }
    Arc::new(MemoryCache::new(max_entries, default_ttl_secs))
}

/// 在独立线程与短超时运行时中探测 Redis 连通性，供 `build_cache` 决定是否回退。
fn build_redis_cache(
    redis_url: &str,
    key_prefix: &str,
    default_ttl_secs: u64,
) -> Result<RedisCache, InfraError> {
    let cache = RedisCache::new(redis_url, key_prefix, default_ttl_secs)?;
    // 在独立线程与临时运行时中探测连通性，避免阻塞调用方已有的 Tokio 运行时；
    // 真正的 ConnectionManager 在应用运行时中惰性创建，以保证自动重连任务存活。
    let client = cache.client.clone();
    let probe = std::thread::spawn(move || {
        // ---- 在探测线程创建临时单线程运行时 ----
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(err) => {
                return Err(InfraError::new(format!(
                    "Redis 连通性探测运行时创建失败：{}",
                    err
                )))
            }
        };
        runtime.block_on(async move {
            // ---- 建立连接管理器并发送短超时 PING ----
            let config = ConnectionManagerConfig::new()
                .set_connection_timeout(Duration::from_millis(1200))
                .set_response_timeout(Duration::from_secs(2))
                .set_number_of_retries(0);
            let manager = tokio::time::timeout(
                Duration::from_secs(2),
                ConnectionManager::new_with_config(client, config),
            )
            .await
            .map_err(|_| InfraError::new("Redis 连接超时（超过 2 秒）"))?
            .map_err(|err| InfraError::new(format!("Redis 连接失败：{}", err)))?;
            let mut conn = manager.clone();
            let pong = tokio::time::timeout(
                Duration::from_secs(2),
                redis::cmd("PING").query_async::<String>(&mut conn),
            )
            .await
            .map_err(|_| InfraError::new("Redis 健康检查超时（超过 2 秒）"))?
            .map_err(|err| InfraError::new(format!("Redis 健康检查失败：{}", err)))?;
            if pong.eq_ignore_ascii_case("PONG") {
                Ok(())
            } else {
                Err(InfraError::new(format!("Redis 健康检查响应异常：{}", pong)))
            }
        })
    });
    // ---- 汇总探测结果并决定是否回退 ----
    probe
        .join()
        .unwrap_or_else(|_| Err(InfraError::new("Redis 连通性探测线程异常退出")))?;
    Ok(cache)
}

/// 隐藏连接串中的密码部分，避免错误信息泄露凭据。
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

    /// 验证显式 TTL 与默认 TTL 的过期行为。
    #[tokio::test]
    async fn memory_cache_ttl_expiry_and_default_ttl() {
        let cache = MemoryCache::new(16, 0);
        cache.set("short", "v1".into(), 1).await;
        assert_eq!(cache.get("short").await.as_deref(), Some("v1"));
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(cache.get("short").await, None);

        let cache = MemoryCache::new(16, 1);
        cache.set("default", "v2".into(), 0).await;
        assert_eq!(cache.get("default").await.as_deref(), Some("v2"));
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(cache.get("default").await, None);
    }

    /// 验证超出容量时淘汰最早写入的条目。
    #[tokio::test]
    async fn memory_cache_capacity_evicts_oldest_entry() {
        let cache = MemoryCache::new(2, 60);
        cache.set("a", "1".into(), 60).await;
        cache.set("b", "2".into(), 60).await;
        cache.set("c", "3".into(), 60).await;
        assert_eq!(cache.get("a").await, None);
        assert_eq!(cache.get("b").await.as_deref(), Some("2"));
        assert_eq!(cache.get("c").await.as_deref(), Some("3"));

        let health = cache.health().await;
        assert_eq!(health.backend, "memory");
        assert!(health.ready);
        assert!(health.detail.contains("容量上限 2 条"));

        cache.delete("b").await;
        assert_eq!(cache.get("b").await, None);
    }

    /// 验证递增的原子性与首次写入 TTL 不被后续递增重置。
    #[tokio::test]
    async fn memory_cache_incr_is_atomic_and_sets_ttl_once() {
        let cache = MemoryCache::new(8, 0);
        assert_eq!(cache.incr("counter", 1).await, 1);
        assert_eq!(cache.incr("counter", 60).await, 2);
        assert_eq!(cache.get("counter").await.as_deref(), Some("2"));
        // 首次写入的 1 秒 TTL 不因后续递增而重置
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(cache.get("counter").await, None);
        assert_eq!(cache.incr("counter", 60).await, 1);
    }

    /// 验证无 Redis 服务时仍可构造配置并给出中文健康说明。
    #[tokio::test]
    async fn redis_cache_construction_and_health_without_server() {
        let cache = RedisCache::new("redis://127.0.0.1:1/0", "ims:", 300)
            .expect("合法 Redis URL 应可构造配置");
        assert_eq!(cache.prefixed_key("token"), "ims:token");
        let health = cache.health().await;
        assert_eq!(health.backend, "redis");
        assert!(!health.ready);
        assert!(
            health.detail.contains("Redis"),
            "健康详情应含中文说明：{}",
            health.detail
        );

        let err = RedisCache::new("not-a-redis-url", "ims:", 300)
            .err()
            .expect("非法 Redis URL 应返回错误");
        assert!(err.message.contains("Redis 连接地址无效"));
    }

    /// 验证选择内存后端及 Redis 地址非法时回退内存。
    #[tokio::test]
    async fn build_cache_uses_memory_and_falls_back_on_invalid_redis() {
        let memory = build_cache("memory", "redis://127.0.0.1:1/0", "ims:", 8, 60);
        assert_eq!(memory.health().await.backend, "memory");

        let fallback = build_cache("redis", "invalid-url", "ims:", 8, 60);
        assert_eq!(fallback.health().await.backend, "memory");
        assert_eq!(fallback.incr("count", 60).await, 1);
    }

    /// 验证 Redis 不可达时回退内存缓存。
    #[tokio::test]
    async fn build_cache_falls_back_when_redis_unreachable() {
        let fallback = build_cache("redis", "redis://127.0.0.1:1/0", "ims:", 8, 60);
        assert_eq!(fallback.health().await.backend, "memory");
    }

    /// 验证连接串脱敏会遮蔽密码而保留无密码地址。
    #[test]
    fn redact_url_hides_password() {
        assert_eq!(
            redact_url("redis://user:secret@127.0.0.1:6379/0"),
            "redis://***@127.0.0.1:6379/0"
        );
        assert_eq!(
            redact_url("redis://127.0.0.1:6379/0"),
            "redis://127.0.0.1:6379/0"
        );
    }
}
