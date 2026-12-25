use super::*;
use std::ffi::OsString;
use std::sync::Mutex;

/// 序列化所有会修改进程环境变量的测试，避免并行测试互相污染。
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// 保存并恢复环境变量，确保测试结束后进程环境回到原状。
struct EnvGuard(Vec<(String, Option<OsString>)>);

/// 环境变量读写辅助，保证测试结束后恢复原值。
impl EnvGuard {
    /// 批量设置环境变量并记录旧值以便还原。
    fn set(pairs: &[(&str, &str)]) -> Self {
        let mut saved = Vec::with_capacity(pairs.len());
        for &(key, value) in pairs {
            saved.push((key.to_string(), std::env::var_os(key)));
            std::env::set_var(key, value);
        }
        Self(saved)
    }

    /// 批量移除环境变量并记录旧值以便还原。
    fn remove(keys: &[&str]) -> Self {
        let mut saved = Vec::with_capacity(keys.len());
        for &key in keys {
            saved.push((key.to_string(), std::env::var_os(key)));
            std::env::remove_var(key);
        }
        Self(saved)
    }
}

/// 离开作用域时按保存的旧值恢复进程环境。
impl Drop for EnvGuard {
    /// 还原所有被本测试修改过的环境变量。
    fn drop(&mut self) {
        for (key, previous) in self.0.drain(..) {
            match previous {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// 创建临时配置文件并在离开作用域时自动清理。
struct TempFile(std::path::PathBuf);

/// 临时文件辅助，离开作用域时自动删除。
impl TempFile {
    /// 在系统临时目录写入带进程号的配置文件，避免并行测试冲突。
    fn new(name: &str, content: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ims-config-{}-{}.toml", std::process::id(), name));
        std::fs::write(&path, content).expect("写入临时配置文件失败");
        Self(path)
    }
}

/// 离开作用域时清理临时配置文件。
impl Drop for TempFile {
    /// 尽力删除临时配置文件，忽略已手工清理的情况。
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 定位仓库根目录的 `config.toml`，供解析与校验用例共用。
fn workspace_config_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.toml")
}

// ---- 默认配置与解析测试 ----
#[test]
/// 验证仓库默认 `config.toml` 与代码默认值一致且能通过校验。
fn default_config_toml_parses_and_validates() {
    let config = load(workspace_config_path()).expect("默认 config.toml 应能解析");
    assert_eq!(config, AppConfig::default());
    assert_eq!(config.server.admin_port, 8080);
    assert_eq!(config.server.teacher_port, 8081);
    assert_eq!(config.server.student_port, 8082);
    assert_eq!(config.database.dialect, "postgres");
    assert_eq!(config.cache.backend, "memory");
    assert_eq!(config.payment.mode, "MOCK");
    assert_eq!(config.logging.level, "info");
    assert_eq!(config.logging.file, "logs/ims.log");
    assert_eq!(config.logging.retention_days, 30);
    assert_eq!(config.logging.max_size_mb, 20);
    assert!(config.validate().is_ok());
}

/// 验证日志级别、文件路径、保留天数与大小上限的边界条件。
#[test]
fn logging_config_validates_level_file_retention_and_size() {
    let mut config = AppConfig::default();
    assert!(config.validate().is_ok());

    config.logging.max_size_mb = 0;
    assert!(config.validate().unwrap_err().to_string().contains("max_size_mb"));
    config.logging.max_size_mb = 1025;
    assert!(config.validate().unwrap_err().to_string().contains("max_size_mb"));
    config.logging.max_size_mb = 1;
    assert!(config.validate().is_ok());
    config.logging.max_size_mb = 1024;
    assert!(config.validate().is_ok());
    config.logging.max_size_mb = 20;

    config.logging.level = "verbose".into();
    assert!(config.validate().unwrap_err().to_string().contains("level"));
    config.logging.level = "WARN".into();
    assert!(config.validate().is_ok());

    config.logging.file = "  ".into();
    assert!(config.validate().unwrap_err().to_string().contains("file"));
    config.logging.file = "logs/ims.log".into();

    config.logging.retention_days = 3651;
    assert!(config.validate().unwrap_err().to_string().contains("retention_days"));
    config.logging.retention_days = 0;
    assert!(config.validate().is_ok());
}

/// 验证 TOML 中的 `max_size_mb` 能被正确解析并保留其余默认值。
#[test]
fn logging_max_size_mb_is_parsed_from_toml() {
    let temp = TempFile::new("logging", "[logging]\nmax_size_mb = 64\n");
    let config = load(&temp.0).expect("应能解析日志大小上限");
    assert_eq!(config.logging.max_size_mb, 64);
    assert_eq!(config.logging.retention_days, 30);
    assert!(config.validate().is_ok());
}

// ---- 校验失败用例 ----
#[test]
/// 验证配置文件缺失时返回含中文提示的 FileNotFound 错误。
fn missing_config_file_returns_clear_chinese_error() {
    let missing = std::env::temp_dir().join("ims-config-definitely-missing-file.toml");
    let err = load(&missing).expect_err("文件不存在时必须报错");
    let text = err.to_string();
    assert!(text.contains("不存在"), "错误文案：{}", text);
    assert!(matches!(err, ConfigError::FileNotFound { .. }));
}

/// 验证端口 0 被拒绝且错误信息不暴露技术栈名称。
#[test]
fn invalid_port_is_rejected() {
    let mut config = AppConfig::default();
    config.server.admin_port = 0;
    let err = config.validate().expect_err("端口为 0 应报错");
    let text = err.to_string();
    assert!(text.contains("端口") && text.contains("超出可用范围"), "错误文案：{}", text);
    assert!(!text.contains("Rust") && !text.contains("axum") && !text.contains("sqlx"));
}

/// 验证已启用服务端口冲突被拒绝，已关闭服务不参与冲突检查。
#[test]
fn duplicate_enabled_ports_are_rejected() {
    let mut config = AppConfig::default();
    config.server.teacher_port = config.server.admin_port;
    let err = config.validate().expect_err("重复端口应报错");
    assert!(err.to_string().contains("相同端口"), "错误文案：{}", err);

    // 已关闭的服务不参与端口冲突校验
    let mut config = AppConfig::default();
    config.server.teacher_enabled = false;
    config.server.teacher_port = config.server.admin_port;
    assert!(config.validate().is_ok());
}

/// 验证方言、缓存后端、支付模式、密钥与连接地址均受校验约束。
#[test]
fn invalid_dialect_backend_mode_secret_and_url_are_rejected() {
    let mut config = AppConfig::default();
    config.database.dialect = "oracle".into();
    assert!(config.validate().unwrap_err().to_string().contains("dialect"));

    let mut config = AppConfig::default();
    config.cache.backend = "memcached".into();
    assert!(config.validate().unwrap_err().to_string().contains("backend"));

    let mut config = AppConfig::default();
    config.payment.mode = "PAYPAL".into();
    assert!(config.validate().unwrap_err().to_string().contains("mode"));

    let mut config = AppConfig::default();
    config.auth.secret = "   ".into();
    assert!(config.validate().unwrap_err().to_string().contains("secret"));

    let mut config = AppConfig::default();
    config.database.url = String::new();
    assert!(config.validate().unwrap_err().to_string().contains("url"));
}

// ---- 环境变量覆盖与装配模式 ----
#[test]
/// 验证环境变量覆盖文件配置，且 `load` 本身只解析文件。
fn env_overrides_take_precedence_over_file() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvGuard::set(&[
        ("IMS_SECRET", "env-secret-value"),
        ("IMS_HOST", "0.0.0.0"),
        ("IMS_PORT", "18080"),
        ("IMS_TEACHER_PORT", "18081"),
        ("IMS_STUDENT_PORT", "18082"),
        ("DATABASE_URL", "mysql://dev@localhost:3306/ims_env"),
        ("IMS_AI_AVAILABLE", "false"),
        ("IMS_MOCK_VERIFY", "0"),
        ("IMS_MOCK_CODE", "654321"),
        ("IMS_REDIS_ENABLED", "true"),
        ("IMS_REDIS_URL", "redis://127.0.0.1:6380/1"),
        ("IMS_RABBITMQ_ENABLED", "on"),
        ("IMS_RABBITMQ_URL", "amqp://dev@127.0.0.1:5673/%2f"),
        ("IMS_LOG_FILE", "logs/custom.log"),
    ]);

    let mut config = AppConfig::default();
    config.apply_env_overrides();
    assert_eq!(config.auth.secret, "env-secret-value");
    assert_eq!(config.server.admin_host, "0.0.0.0");
    assert_eq!(config.server.admin_port, 18080);
    assert_eq!(config.server.teacher_port, 18081);
    assert_eq!(config.server.student_port, 18082);
    assert_eq!(config.database.url, "mysql://dev@localhost:3306/ims_env");
    assert!(!config.ai.available);
    assert!(!config.auth.mock_verify);
    assert_eq!(config.auth.mock_code, "654321");
    assert!(config.redis.enabled);
    assert_eq!(config.redis.url, "redis://127.0.0.1:6380/1");
    assert!(config.rabbitmq.enabled);
    assert_eq!(config.rabbitmq.url, "amqp://dev@127.0.0.1:5673/%2f");
    assert_eq!(config.logging.file, "logs/custom.log");
    assert!(config.validate().is_ok());

    // load 仅解析文件，不受环境变量影响
    let from_file = load(workspace_config_path()).expect("默认 config.toml 应能解析");
    assert_eq!(from_file.server.admin_port, 8080);
}

/// 验证 `load_default` 优先使用 `IMS_CONFIG`，缺失时返回明确错误。
#[test]
fn load_default_prefers_ims_config_env_variable() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let temp = TempFile::new("override", "[server]\nadmin_port = 19090\n");
    let _env = EnvGuard::set(&[("IMS_CONFIG", temp.0.to_string_lossy().as_ref())]);

    let config = load_default().expect("IMS_CONFIG 指向的文件应能加载");
    assert_eq!(config.server.admin_port, 19090);
    assert_eq!(config.server.teacher_port, 8081);

    let _env_missing = EnvGuard::set(&[(
        "IMS_CONFIG",
        std::env::temp_dir().join("ims-config-missing-env-target.toml").to_string_lossy().as_ref(),
    )]);
    assert!(matches!(load_default(), Err(ConfigError::FileNotFound { .. })));

    drop(_env_missing);
    let _env_unset = EnvGuard::remove(&["IMS_CONFIG"]);
    assert!(matches!(load_default(), Err(ConfigError::FileNotFound { .. })));
}

/// 验证 SQLite 方言可通过配置校验，不支持的方言被拒绝。
#[test]
fn validate_accepts_sqlite_dialect_with_matching_url() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut config = AppConfig::default();
    config.database.dialect = "sqlite".into();
    config.database.url = "sqlite://data/ims.db".into();
    assert!(config.validate().is_ok(), "SQLite 方言应通过配置校验");

    config.database.dialect = "oracle".into();
    assert!(matches!(config.validate(), Err(ConfigError::Invalid(_))));
}

/// 验证 MySQL 事务模式默认值、合法取值与非法取值拦截。
#[test]
fn mysql_tx_mode_defaults_and_validates() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut config = AppConfig::default();
    assert_eq!(config.database.mysql_tx_mode, "strict");
    assert_eq!(config.database.mysql_index_key_limit, 3072);
    assert!(config.validate().is_ok());
    config.database.mysql_tx_mode = "AUTOCOMMIT_FIRST".into();
    config.database.mysql_index_key_limit = 1536;
    assert!(config.validate().is_ok());
    config.database.mysql_tx_mode = "rollback_only".into();
    assert!(matches!(config.validate(), Err(ConfigError::Invalid(_))));
    config.database.mysql_tx_mode = "strict".into();
    config.database.mysql_index_key_limit = 4096;
    assert!(matches!(config.validate(), Err(ConfigError::Invalid(_))));
}

/// 验证多语言默认值、环境变量覆盖与非法目录名拦截。
#[test]
fn i18n_config_defaults_and_env_overrides() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut config = AppConfig::default();
    assert_eq!(config.i18n.default_locale, "zh_cn");
    assert_eq!(config.i18n.fallback, "zh_cn");
    assert_eq!(config.i18n.dir, "i18n");
    assert!(config.i18n.enabled);
    assert!(config.i18n.browser_persist);
    assert!(config.validate().is_ok());

    let _env = EnvGuard::set(&[("IMS_LOCALE", "en_us"), ("IMS_I18N_DIR", "i18n")]);
    config.apply_env_overrides();
    assert_eq!(config.i18n.default_locale, "en_us");

    config.i18n.default_locale = "../outside".into();
    assert!(matches!(config.validate(), Err(ConfigError::Invalid(_))));
}

/// 验证 `separated`、`portal`、`all` 三种端口装配模式的校验规则。
#[test]
fn merge_mode_validates_portal_and_all_modes() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut config = AppConfig::default();
    assert_eq!(config.server.merge_mode, "separated");
    assert!(config.validate().is_ok());

    config.server.merge_mode = "portal".into();
    assert!(config.validate().unwrap_err().to_string().contains("teacher_port"));

    config.server.student_port = config.server.teacher_port;
    assert!(config.validate().is_ok(), "教师端与学生端同端口合并应通过校验");

    config.server.student_host = "0.0.0.0".into();
    assert!(config.validate().unwrap_err().to_string().contains("teacher_host"));
    config.server.student_host = config.server.teacher_host.clone();

    config.server.admin_port = config.server.teacher_port;
    assert!(config.validate().unwrap_err().to_string().contains("管理端须保持独立端口"));

    config.server.admin_port = 8080;
    config.server.student_enabled = false;
    assert!(config.validate().unwrap_err().to_string().contains("同时启用"));

    let mut all = AppConfig::default();
    all.server.merge_mode = "all".into();
    all.server.teacher_port = all.server.admin_port;
    all.server.student_port = all.server.admin_port;
    assert!(all.validate().is_ok(), "三端同端口合并无需端口互异");
    all.server.admin_enabled = false;
    assert!(all.validate().unwrap_err().to_string().contains("同时启用"));

    let mut bad = AppConfig::default();
    bad.server.merge_mode = "unknown".into();
    assert!(bad.validate().unwrap_err().to_string().contains("merge_mode"));

    let _env = EnvGuard::set(&[("IMS_MERGE_MODE", "all")]);
    let mut from_env = AppConfig::default();
    from_env.apply_env_overrides();
    assert_eq!(from_env.server.merge_mode, "all");
}
