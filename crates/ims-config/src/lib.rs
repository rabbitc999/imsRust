//! 统一运行配置模块：从 `config.toml` 读取强类型配置，并支持环境变量覆盖与业务校验。
//!
//! 推荐启动装配顺序：
//!
//! ```no_run
//! let mut config = ims_config::load_default()?;
//! config.apply_env_overrides();
//! config.validate()?;
//! # Ok::<(), ims_config::ConfigError>(())
//! ```
//!
//! `load` 与 `load_default` 只负责读取与解析文件，不会自动应用环境变量或执行校验，
//! 从而便于调用方自行决定覆盖与校验时机；`apply_env_overrides` 幂等，重复调用无副作用。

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

use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

#[cfg(test)]
mod tests;

/// 配置读取、解析或校验过程中产生的错误。
#[derive(Debug, Error)]
pub enum ConfigError {
    /// 指定的配置文件不存在。
    #[error("配置文件「{path}」不存在，请确认路径正确或检查 IMS_CONFIG 环境变量")]
    FileNotFound { path: String },
    /// 配置文件存在但无法读取。
    #[error("读取配置文件「{path}」失败：{source}")]
    ReadFailed {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// 配置文件存在但内容格式或字段类型有误。
    #[error("配置文件「{path}」格式不正确：{detail}")]
    ParseFailed { path: String, detail: String },
    /// 配置项取值不符合业务约束。
    #[error("配置校验未通过：{0}")]
    Invalid(String),
}

/// 应用总配置，字段分组与 `config.toml` 一一对应。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// 三端监听地址、端口开关与静态资源目录。
    pub server: ServerConfig,
    /// 主数据库连接配置。
    pub database: DatabaseConfig,
    /// Redis 可选连接配置。
    pub redis: RedisConfig,
    /// RabbitMQ 可选消息通道配置。
    pub rabbitmq: RabbitMqConfig,
    /// 应用内缓存配置。
    pub cache: CacheConfig,
    /// 登录签名与验证码配置。
    pub auth: AuthConfig,
    /// 智能助手运行参数。
    pub ai: AiConfig,
    /// 支付通道配置。
    pub payment: PaymentConfig,
    /// 日志输出配置。
    pub logging: LoggingConfig,
    /// 业务功能开关。
    pub features: FeaturesConfig,
    /// 多语言字符串目录配置。
    pub i18n: I18nConfig,
}

// ---- 分组配置、默认值与局部校验 ----
/// `[server]` 分组：三端服务监听与静态页面目录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// 管理端监听地址，默认仅本机访问。
    pub admin_host: String,
    /// 管理端监听端口，取值范围 1~65535；0 会在校验时被拒绝。
    pub admin_port: u16,
    /// 教师端监听地址；`portal` 模式下须与 `student_host` 一致。
    pub teacher_host: String,
    /// 教师端监听端口，取值范围 1~65535；`portal` 模式下须与 `student_port` 一致且与管理端不同。
    pub teacher_port: u16,
    /// 学生端监听地址；`portal` 模式下须与 `teacher_host` 一致。
    pub student_host: String,
    /// 学生端监听端口，取值范围 1~65535；`portal` 模式下须与 `teacher_port` 一致。
    pub student_port: u16,
    /// 是否启动管理端服务；`all` 模式下必须为 true。
    pub admin_enabled: bool,
    /// 是否启动教师端服务；`portal` 与 `all` 模式下必须为 true。
    pub teacher_enabled: bool,
    /// 是否启动学生端服务；`portal` 与 `all` 模式下必须为 true。
    pub student_enabled: bool,
    /// 管理端前端构建产物目录，相对工作目录或绝对路径。
    pub static_dir: String,
    /// 教师端前端构建产物目录；`portal` 合并端口下需指向合并构建产物。
    pub teacher_static_dir: String,
    /// 学生端前端构建产物目录；`portal` 合并端口下需指向合并构建产物。
    pub student_static_dir: String,
    /// 是否启用可选 Vue 页面外壳示例，开启后可通过管理端 `/vue-shell/` 访问。
    pub vue_shell_enabled: bool,
    /// 端口装配模式：separated 三端分离、portal 教师学生合并、all 三端同端口合并。
    pub merge_mode: String,
}

/// 三端分离模式的默认监听地址、端口与静态目录。
impl Default for ServerConfig {
    /// 提供分离端口与 `separated` 装配模式的默认取值。
    fn default() -> Self {
        Self {
            admin_host: "127.0.0.1".into(),
            admin_port: 8080,
            teacher_host: "127.0.0.1".into(),
            teacher_port: 8081,
            student_host: "127.0.0.1".into(),
            student_port: 8082,
            admin_enabled: true,
            teacher_enabled: true,
            student_enabled: true,
            static_dir: "web/dist".into(),
            teacher_static_dir: "web/teacher/dist".into(),
            student_static_dir: "web/student/dist".into(),
            vue_shell_enabled: false,
            merge_mode: "separated".into(),
        }
    }
}

/// 端口装配模式的规范化与分组校验。
impl ServerConfig {
    /// 返回规范化后的端口装配模式。
    pub fn normalized_merge_mode(&self) -> &str {
        match self.merge_mode.trim().to_ascii_lowercase().as_str() {
            "portal" => "portal",
            "all" => "all",
            _ => "separated",
        }
    }
}

/// `[database]` 分组：主数据库连接与连接池参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    /// 数据库方言，仅支持 `postgres`、`mysql` 或 `sqlite`，大小写不敏感。
    pub dialect: String,
    /// 主数据库连接串，不能为空；需与 `dialect` 驱动的协议一致。
    pub url: String,
    /// 连接池最大连接数，默认 10，须大于 0 才能承载请求。
    pub max_connections: u32,
    /// 建立数据库连接的超时时间（秒），默认 10。
    pub connect_timeout_secs: u64,
    /// 连接加密策略：`prefer` 优先加密、`disable` 不加密、`require` 强制加密。
    pub ssl_mode: String,
    /// MySQL 事务模式：`strict` 严格短事务（默认）、`autocommit_first` 自动提交优先。
    pub mysql_tx_mode: String,
    /// MySQL 单索引键长上限（字节），默认 3072；用于按实例行格式与页大小约束联合索引。
    pub mysql_index_key_limit: usize,
}

/// 默认 PostgreSQL 连接与 10 条连接池上限。
impl Default for DatabaseConfig {
    /// 提供主数据库默认连接与超时参数。
    fn default() -> Self {
        Self {
            dialect: "postgres".into(),
            url: "postgres://postgres:123456@127.0.0.1:5432/ims_rust".into(),
            max_connections: 10,
            connect_timeout_secs: 10,
            ssl_mode: "prefer".into(),
            mysql_tx_mode: "strict".into(),
            mysql_index_key_limit: 3072,
        }
    }
}

/// `[redis]` 分组：Redis 可选连接配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RedisConfig {
    /// 是否启用 Redis；关闭时缓存与消息回退到应用内实现。
    pub enabled: bool,
    /// Redis 连接地址，校验要求非空；启用时服务须可达。
    pub url: String,
    /// 所有缓存键的统一前缀，便于多环境隔离。
    pub key_prefix: String,
    /// 未单独指定过期时间时的默认缓存有效期（秒）。
    pub default_ttl_secs: u64,
    /// 连接 Redis 的超时时间（秒）。
    pub connect_timeout_secs: u64,
}

/// 默认关闭 Redis，仅给出本地连接地址与 300 秒缓存有效期。
impl Default for RedisConfig {
    /// 提供可选的 Redis 默认参数。
    fn default() -> Self {
        Self {
            enabled: false,
            url: "redis://127.0.0.1:6379/0".into(),
            key_prefix: "ims:".into(),
            default_ttl_secs: 300,
            connect_timeout_secs: 3,
        }
    }
}

/// `[rabbitmq]` 分组：RabbitMQ 可选事件消息通道。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RabbitMqConfig {
    /// 是否启用 RabbitMQ 事件消息通道，本地默认关闭。
    pub enabled: bool,
    /// AMQP 连接地址，校验要求非空，其中 `%2f` 表示默认虚拟主机。
    pub url: String,
    /// 事件交换机名称。
    pub exchange: String,
    /// 交换机类型，常用 `topic`、`direct` 或 `fanout`。
    pub exchange_type: String,
    /// 消费者队列名称。
    pub queue: String,
    /// 单次从队列预取的消息条数，默认 16。
    pub prefetch: u32,
    /// 是否开启发布确认，确保消息投递可靠。
    pub publisher_confirms: bool,
}

/// 默认关闭 RabbitMQ，使用 topic 交换机与确认发布。
impl Default for RabbitMqConfig {
    /// 提供可选的 RabbitMQ 默认参数。
    fn default() -> Self {
        Self {
            enabled: false,
            url: "amqp://guest:guest@127.0.0.1:5672/%2f".into(),
            exchange: "ims.events".into(),
            exchange_type: "topic".into(),
            queue: "ims.events.worker".into(),
            prefetch: 16,
            publisher_confirms: true,
        }
    }
}

/// `[cache]` 分组：应用内缓存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    /// 是否启用业务缓存。
    pub enabled: bool,
    /// 缓存后端，仅支持 `memory`（进程内存）或 `redis`（需同时启用 Redis）。
    pub backend: String,
    /// 内存缓存最多保留的条目数，默认 2048。
    pub max_entries: usize,
    /// 缓存条目的默认有效期（秒）。
    pub default_ttl_secs: u64,
}

/// 默认启用应用内内存缓存，最多 2048 条。
impl Default for CacheConfig {
    /// 提供应用内缓存默认参数。
    fn default() -> Self {
        Self {
            enabled: true,
            backend: "memory".into(),
            max_entries: 2048,
            default_ttl_secs: 300,
        }
    }
}

/// `[auth]` 分组：登录签名与模拟验证码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    /// 登录令牌 HMAC 签名密钥，校验要求非空；生产环境须覆盖本地默认值并妥善保管。
    pub secret: String,
    /// 登录令牌有效期（小时），默认 24。
    pub token_ttl_hours: u64,
    /// 是否启用本地模拟验证码校验，无需真实邮件或短信。
    pub mock_verify: bool,
    /// 模拟验证码固定值，仅 `mock_verify` 为 true 时生效；生产环境不应开启。
    pub mock_code: String,
}

/// 默认使用开发期签名密钥并开启模拟验证码。
impl Default for AuthConfig {
    /// 提供登录签名与模拟验证码默认参数；生产环境须覆盖 secret。
    fn default() -> Self {
        Self {
            secret: "dev-local-change-me-before-production".into(),
            token_ttl_hours: 24,
            mock_verify: true,
            mock_code: "123456".into(),
        }
    }
}

/// `[ai]` 分组：智能助手运行参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    /// 是否启用智能助手相关能力。
    pub available: bool,
    /// 单次对话允许连续调用工具的最大轮数，防止循环失控。
    pub max_tool_rounds: u32,
    /// 发送给模型的近期历史消息条数。
    pub context_messages: u32,
}

/// 默认开启智能助手并限制工具轮次与上下文条数。
impl Default for AiConfig {
    /// 提供智能助手默认运行参数。
    fn default() -> Self {
        Self {
            available: true,
            max_tool_rounds: 8,
            context_messages: 10,
        }
    }
}

/// `[payment]` 分组：支付模式与模拟支付地址。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaymentConfig {
    /// 支付模式，仅支持 `MOCK`、`WECHAT` 或 `ALIPAY`，大小写不敏感。
    pub mode: String,
    /// 模拟支付服务地址；留空时使用内置本地模拟实现。
    pub mock_base_url: String,
}

/// 默认使用 MOCK 支付模式。
impl Default for PaymentConfig {
    /// 提供支付通道默认参数。
    fn default() -> Self {
        Self {
            mode: "MOCK".into(),
            mock_base_url: String::new(),
        }
    }
}

/// `[logging]` 分组：日志级别、输出文件、保留周期与单文件大小上限。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// 日志级别，仅支持 `trace`、`debug`、`info`、`warn`、`error`，大小写不敏感。
    pub level: String,
    /// 日志文件路径，相对工作目录或绝对路径，校验要求非空。
    pub file: String,
    /// 日志文件保留天数，仅支持 0~3650，0 表示长期保留。
    pub retention_days: u64,
    /// 单个日志文件大小上限（兆字节），仅支持 1~1024，超出时保留最近内容。
    pub max_size_mb: u64,
}

/// 默认 info 级别，日志保留 30 天、单文件 20 MB。
impl Default for LoggingConfig {
    /// 提供日志输出默认参数。
    fn default() -> Self {
        Self {
            level: "info".into(),
            file: "logs/ims.log".into(),
            retention_days: 30,
            max_size_mb: 20,
        }
    }
}

/// 日志分组的独立校验，便于在总校验中复用。
impl LoggingConfig {
    /// 校验日志级别、文件路径、保留天数与单文件大小上限。
    pub fn validate(&self) -> Result<(), ConfigError> {
        let level = self.level.trim().to_ascii_lowercase();
        if !matches!(level.as_str(), "trace" | "debug" | "info" | "warn" | "error") {
            return Err(ConfigError::Invalid(format!(
                "[logging] level 当前为「{}」，仅支持 trace、debug、info、warn、error",
                self.level
            )));
        }
        if self.file.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "[logging] file 不能为空，请填写日志文件路径".into(),
            ));
        }
        if self.retention_days > 3650 {
            return Err(ConfigError::Invalid(format!(
                "[logging] retention_days 当前为 {}，仅支持 0 至 3650 天，0 表示长期保留",
                self.retention_days
            )));
        }
        if !(1..=1024).contains(&self.max_size_mb) {
            return Err(ConfigError::Invalid(format!(
                "[logging] max_size_mb 当前为 {}，仅支持 1 至 1024 兆字节",
                self.max_size_mb
            )));
        }
        Ok(())
    }
}

/// `[features]` 分组：业务功能开关。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FeaturesConfig {
    /// 是否使用本地模拟邮件发送，不投递真实邮件。
    pub mock_email: bool,
    /// 是否启用短信通知。
    pub sms_enabled: bool,
    /// 是否启用新旧系统双跑结果比对。
    pub shadow_diff: bool,
    /// 是否启用操作审计记录。
    pub audit_enabled: bool,
}

/// 默认开启模拟邮件与审计，关闭短信与影子比对。
impl Default for FeaturesConfig {
    /// 提供业务功能开关默认值。
    fn default() -> Self {
        Self {
            mock_email: true,
            sms_enabled: false,
            shadow_diff: false,
            audit_enabled: true,
        }
    }
}

/// `[i18n]` 分组：多语言框架开关、默认语言与语言包目录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct I18nConfig {
    /// 是否真正启用多语言框架；关闭时固定使用默认语言且页面不提供语言切换。
    pub enabled: bool,
    /// 默认语言标识，对应 `i18n/{default_locale}.toml`，同时作为浏览器首次访问语言。
    pub default_locale: String,
    /// 兜底语言标识，用于补齐当前语言缺失的键。
    pub fallback: String,
    /// 语言包所在目录，相对工作目录或绝对路径。
    pub dir: String,
    /// 是否允许浏览器把用户选择的语言持久化保存。
    pub browser_persist: bool,
}

/// 默认启用简体中文，并以 `i18n` 作为语言包目录。
impl Default for I18nConfig {
    /// 提供多语言默认参数，默认语言同时作为兜底语言。
    fn default() -> Self {
        Self {
            enabled: true,
            default_locale: "zh_cn".into(),
            fallback: "zh_cn".into(),
            dir: "i18n".into(),
            browser_persist: true,
        }
    }
}

/// 多语言分组的独立校验，防止路径穿越字符进入语言包文件名。
impl I18nConfig {
    /// 校验语言标识与目录路径，避免非法字符或路径穿越。
    pub fn validate(&self) -> Result<(), ConfigError> {
        for (field, value) in [
            ("[i18n] default_locale", self.default_locale.as_str()),
            ("[i18n] fallback", self.fallback.as_str()),
        ] {
            let normalized = value.trim().replace('-', "_").to_ascii_lowercase();
            let valid = !normalized.is_empty()
                && normalized.len() <= 32
                && normalized
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_');
            if !valid {
                return Err(ConfigError::Invalid(format!(
                    "{} 当前为「{}」，仅支持字母、数字、下划线或连字符",
                    field, value
                )));
            }
        }
        if self.dir.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "[i18n] dir 不能为空，请填写语言包目录".into(),
            ));
        }
        Ok(())
    }
}

// ---- 配置文件读取 ----
/// 从指定路径读取并解析 TOML 配置文件；文件不存在时返回中文错误，不静默回退到默认值。
pub fn load(path: impl AsRef<Path>) -> Result<AppConfig, ConfigError> {
    let path = path.as_ref();
    let display = path.display().to_string();
    if !path.exists() {
        return Err(ConfigError::FileNotFound { path: display });
    }
    let content = std::fs::read_to_string(path).map_err(|source| ConfigError::ReadFailed {
        path: display.clone(),
        source,
    })?;
    toml::from_str(&content).map_err(|err| ConfigError::ParseFailed {
        path: display,
        detail: err.to_string(),
    })
}

/// 读取默认配置文件：优先使用 `IMS_CONFIG` 指定的路径，否则使用 `./config.toml`。
pub fn load_default() -> Result<AppConfig, ConfigError> {
    let path = std::env::var("IMS_CONFIG")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "./config.toml".to_string());
    load(path)
}

// ---- 环境变量覆盖与业务校验 ----
/// 环境变量覆盖与启动期业务校验。
impl AppConfig {
    /// 用已设置的环境变量覆盖配置；未设置或取值无法识别的环境变量保持文件原值。
    ///
    /// 支持 `IMS_SECRET`、`IMS_HOST`、`IMS_PORT`、`IMS_TEACHER_PORT`、`IMS_STUDENT_PORT`、
    /// `IMS_MERGE_MODE`、`DATABASE_URL`、`IMS_AI_AVAILABLE`、`IMS_MOCK_VERIFY`、
    /// `IMS_MOCK_CODE`、`IMS_REDIS_ENABLED`、`IMS_REDIS_URL`、`IMS_RABBITMQ_ENABLED`、
    /// `IMS_RABBITMQ_URL`、`IMS_LOG_FILE`、`IMS_LOCALE`、`IMS_I18N_DIR`。
    pub fn apply_env_overrides(&mut self) {
        // ---- 服务与端口覆盖 ----
        if let Some(value) = env_string("IMS_SECRET") {
            self.auth.secret = value;
        }
        if let Some(value) = env_string("IMS_HOST") {
            self.server.admin_host = value;
        }
        if let Some(port) = env_port("IMS_PORT") {
            self.server.admin_port = port;
        }
        if let Some(port) = env_port("IMS_TEACHER_PORT") {
            self.server.teacher_port = port;
        }
        if let Some(port) = env_port("IMS_STUDENT_PORT") {
            self.server.student_port = port;
        }
        if let Some(value) = env_string("IMS_MERGE_MODE") {
            self.server.merge_mode = value;
        }
        // ---- 数据库与功能开关覆盖 ----
        if let Some(value) = env_string("DATABASE_URL") {
            self.database.url = value;
        }
        if let Some(value) = env_bool("IMS_AI_AVAILABLE") {
            self.ai.available = value;
        }
        if let Some(value) = env_bool("IMS_MOCK_VERIFY") {
            self.auth.mock_verify = value;
        }
        if let Some(value) = env_string("IMS_MOCK_CODE") {
            self.auth.mock_code = value;
        }
        // ---- 缓存与消息通道覆盖 ----
        if let Some(value) = env_bool("IMS_REDIS_ENABLED") {
            self.redis.enabled = value;
        }
        if let Some(value) = env_string("IMS_REDIS_URL") {
            self.redis.url = value;
        }
        if let Some(value) = env_bool("IMS_RABBITMQ_ENABLED") {
            self.rabbitmq.enabled = value;
        }
        if let Some(value) = env_string("IMS_RABBITMQ_URL") {
            self.rabbitmq.url = value;
        }
        // ---- 日志与多语言覆盖 ----
        if let Some(value) = env_string("IMS_LOG_FILE") {
            self.logging.file = value;
        }
        if let Some(value) = env_string("IMS_LOCALE") {
            self.i18n.default_locale = value;
        }
        if let Some(value) = env_string("IMS_I18N_DIR") {
            self.i18n.dir = value;
        }
    }

    /// 校验端口、枚举取值、密钥与连接地址是否符合业务要求。
    /// 校验会阻断启动的关键配置；错误文案指明分组与字段名，便于运维定位。
    pub fn validate(&self) -> Result<(), ConfigError> {
        // ---- 端口与装配模式校验 ----
        self.validate_server_ports()?;

        // ---- 数据库方言、缓存后端与支付模式校验 ----
        let dialect = self.database.dialect.trim().to_ascii_lowercase();
        if !matches!(dialect.as_str(), "postgres" | "mysql" | "sqlite") {
            return Err(ConfigError::Invalid(format!(
                "[database] dialect 当前为「{}」，仅支持 postgres、mysql 或 sqlite",
                self.database.dialect
            )));
        }
        let tx_mode = self.database.mysql_tx_mode.trim().to_ascii_lowercase();
        if !matches!(tx_mode.as_str(), "autocommit_first" | "strict") {
            return Err(ConfigError::Invalid(format!(
                "[database] mysql_tx_mode 当前为「{}」，仅支持 strict 或 autocommit_first",
                self.database.mysql_tx_mode
            )));
        }
        if !(256..=3072).contains(&self.database.mysql_index_key_limit) {
            return Err(ConfigError::Invalid(format!(
                "[database] mysql_index_key_limit 当前为「{}」，仅支持 256 到 3072 字节",
                self.database.mysql_index_key_limit
            )));
        }

        let backend = self.cache.backend.trim().to_ascii_lowercase();
        if backend != "memory" && backend != "redis" {
            return Err(ConfigError::Invalid(format!(
                "[cache] backend 当前为「{}」，仅支持 memory 或 redis",
                self.cache.backend
            )));
        }

        let mode = self.payment.mode.trim().to_ascii_uppercase();
        if mode != "MOCK" && mode != "WECHAT" && mode != "ALIPAY" {
            return Err(ConfigError::Invalid(format!(
                "[payment] mode 当前为「{}」，仅支持 MOCK、WECHAT 或 ALIPAY",
                self.payment.mode
            )));
        }

        // ---- 签名密钥与连接地址非空校验 ----
        if self.auth.secret.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "[auth] secret 不能为空，请设置令牌签名密钥".into(),
            ));
        }

        for (field, value) in [
            ("[database] url", self.database.url.as_str()),
            ("[redis] url", self.redis.url.as_str()),
            ("[rabbitmq] url", self.rabbitmq.url.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "{} 不能为空，请填写服务连接地址",
                    field
                )));
            }
        }
        // ---- 日志与多语言分组校验 ----
        self.logging.validate()?;
        self.i18n.validate()?;
        Ok(())
    }

    /// 校验端口装配模式与已启用服务的端口范围、唯一性。
    fn validate_server_ports(&self) -> Result<(), ConfigError> {
        // ---- 装配模式与管理端端口 ----
        let mode = self.server.merge_mode.trim().to_ascii_lowercase();
        if !matches!(mode.as_str(), "separated" | "portal" | "all") {
            return Err(ConfigError::Invalid(format!(
                "[server] merge_mode 当前为「{}」，仅支持 separated、portal 或 all",
                self.server.merge_mode
            )));
        }
        if self.server.admin_port == 0 {
            return Err(ConfigError::Invalid(format!(
                "[server] 管理端端口 {} 超出可用范围，请设置为 1~65535 之间的端口",
                self.server.admin_port
            )));
        }
        // ---- all 模式三端同端口 ----
        if mode == "all" {
            if !self.server.admin_enabled || !self.server.teacher_enabled || !self.server.student_enabled {
                return Err(ConfigError::Invalid(
                    "[server] merge_mode 为 all 时需要同时启用管理端、教师端与学生端".into(),
                ));
            }
            return Ok(());
        }
        // ---- separated / portal 端口唯一性 ----
        let services = [
            ("管理端", self.server.admin_enabled, self.server.admin_port),
            ("教师端", self.server.teacher_enabled, self.server.teacher_port),
            ("学生端", self.server.student_enabled, self.server.student_port),
        ];
        let mut used: Vec<(&str, u16)> = Vec::new();
        for (name, enabled, port) in services {
            if !enabled {
                continue;
            }
            if port == 0 {
                return Err(ConfigError::Invalid(format!(
                    "[server] {}端口 {} 超出可用范围，请设置为 1~65535 之间的端口",
                    name, port
                )));
            }
            let merged_portal = mode == "portal" && matches!(name, "教师端" | "学生端");
            if !merged_portal {
                if let Some((other, _)) = used.iter().find(|(_, used_port)| *used_port == port) {
                    return Err(ConfigError::Invalid(format!(
                        "[server] {}与{}使用了相同端口 {}，请为已启用的服务端分别分配不同端口",
                        other, name, port
                    )));
                }
            }
            used.push((name, port));
        }
        // ---- portal 合并约束 ----
        if mode == "portal" {
            if !self.server.teacher_enabled || !self.server.student_enabled {
                return Err(ConfigError::Invalid(
                    "[server] merge_mode 为 portal 时需要同时启用教师端与学生端".into(),
                ));
            }
            if self.server.teacher_host.trim() != self.server.student_host.trim() {
                return Err(ConfigError::Invalid(
                    "[server] 合并教师端与学生端时，teacher_host 与 student_host 必须一致".into(),
                ));
            }
            if self.server.teacher_port != self.server.student_port {
                return Err(ConfigError::Invalid(
                    "[server] 合并教师端与学生端时，teacher_port 与 student_port 必须一致".into(),
                ));
            }
            if self.server.admin_enabled && self.server.admin_port == self.server.teacher_port {
                return Err(ConfigError::Invalid(format!(
                    "[server] 管理端不能与用户端共用端口 {}，管理端须保持独立端口",
                    self.server.admin_port
                )));
            }
        }
        Ok(())
    }
}

// ---- 环境变量解析辅助 ----
/// 读取字符串型环境变量；未设置或非有效文本时返回 `None`。
fn env_string(name: &str) -> Option<String> {
    std::env::var_os(name).and_then(|value| value.into_string().ok())
}

/// 读取布尔型环境变量，兼容 1/0、true/false、yes/no、on/off。
fn env_bool(name: &str) -> Option<bool> {
    std::env::var(name).ok().and_then(|value| {
        match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        }
    })
}

/// 读取端口型环境变量；非数字或超出范围时保持文件原值。
fn env_port(name: &str) -> Option<u16> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
}
