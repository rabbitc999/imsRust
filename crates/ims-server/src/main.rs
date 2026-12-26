//! 服务启动装配入口：读取运行配置、连接数据库、装配核心服务与智能助手、托管页面。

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

use ims_server::logging;
use ims_server::routes;
use ims_server::state::AppState;
use ims_ai::portal::PortalAiEngine;
use ims_ai::AiEngine;
use ims_bot::BotGateway;
use ims_config::AppConfig;
use ims_core::AppServices;
use ims_db::dialect_manager::{Dialect, DialectManager};
use ims_db::policy::MySqlTxMode;
use ims_db::session::Db;
use ims_i18n::StringCatalog;
use ims_infra::{build_bus, build_cache, MemoryCache};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

/// 读取开关型环境变量，缺省时返回给定默认值。
fn env_bool(name: &str, default: bool) -> bool {
    std::env::var(name)
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(default)
}

/// 读取整型环境变量，非法值回落到默认值。
fn env_i64(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// 从工作区配置文件补充运行参数；已设置的环境变量优先。
fn load_config_file() {
    let Ok(content) = std::fs::read_to_string(".env") else {
        return;
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || std::env::var_os(key).is_some() {
            continue;
        }
        let value = value.trim().trim_matches('"').trim_matches('\'');
        std::env::set_var(key, value);
    }
}

/// 解析静态资源目录：优先环境变量，其次当前目录，最后相对清单目录。
fn static_dir(relative: &str, env_name: &str) -> PathBuf {
    if let Ok(dir) = std::env::var(env_name) {
        return PathBuf::from(dir);
    }
    let from_cwd = PathBuf::from(relative);
    if from_cwd.is_dir() {
        return from_cwd;
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for candidate in [
        manifest.join("../../").join(relative),
        manifest.join("../../iPage-IMS/web/dist"),
    ] {
        if candidate.is_dir() {
            return candidate;
        }
    }
    from_cwd
}

/// 读取统一运行配置：以 `config.toml` 为基准，应用环境变量覆盖并校验业务约束。
fn load_app_config() -> Result<AppConfig, Box<dyn std::error::Error>> {
    let mut config = match ims_config::load_default() {
        Ok(config) => config,
        Err(err) => {
            tracing::error!("[ims] {}", err);
            return Err(err.into());
        }
    };
    config.apply_env_overrides();
    if let Err(err) = config.validate() {
        tracing::error!("[ims] {}", err);
        return Err(err.into());
    }
    Ok(config)
}

/// 服务启动入口：装配配置、日志、数据库、核心服务与三端路由，并等待优雅退出。
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // ---- 段落：加载配置与日志系统，日志句柄与清理任务须存活到进程结束 ----
    load_config_file();
    let config = load_app_config()?;
    let _log_guard = logging::init(&config.logging);
    logging::install_panic_hook();
    let _cleanup_task = logging::spawn_cleanup(config.logging.clone());
    info!("[ims] 日志系统已启用，输出文件：{}", config.logging.file);

    // ---- 段落：校验数据库方言与连接地址，三种方言均由对应执行通道承载 ----
    let dialect = match config.database.dialect.trim().to_ascii_lowercase().as_str() {
        "postgres" => Dialect::Postgres,
        "mysql" => Dialect::MySql,
        "sqlite" => Dialect::Sqlite,
        _ => {
            let message = "配置文件中的数据库类型不受支持，请填写 postgres、mysql 或 sqlite";
            tracing::error!("[ims] {}", message);
            return Err(message.into());
        }
    };
    let dialect_manager = DialectManager::new(dialect);
    if let Err(message) = dialect_manager.validate_url(&config.database.url) {
        tracing::error!("[ims] {}", message);
        return Err(message.into());
    }

    // ---- 段落：加载多语言目录并读取启动期运行参数，占位密钥仅告警不阻断 ----
    let strings = Arc::new(match StringCatalog::load(
        Path::new(&config.i18n.dir),
        &config.i18n.default_locale,
        &config.i18n.fallback,
    ) {
        Ok(catalog) => {
            info!("[ims] 当前语言：{}，字符串目录：{}", catalog.locale(), catalog.source());
            catalog
        }
        Err(err) => {
            warn!("[ims] 语言包加载失败，已回退到内置中文目录：{}", err);
            StringCatalog::embedded()
        }
    });
    let assistant_name = strings.assistant_name();

    let database_url = config.database.url.clone();
    let host = config.server.admin_host.clone();
    let port = config.server.admin_port;
    let teacher_host = config.server.teacher_host.clone();
    let teacher_port = config.server.teacher_port;
    let student_host = config.server.student_host.clone();
    let student_port = config.server.student_port;
    let admin_enabled = config.server.admin_enabled;
    let teacher_enabled = config.server.teacher_enabled;
    let student_enabled = config.server.student_enabled;
    let ai_available = config.ai.available;
    let seed = env_bool("IMS_SEED", true);
    let sync_schema = env_bool("IMS_SYNC_SCHEMA", true);
    let dedup_window_ms = env_i64("IMS_DEDUP_WINDOW_MS", 1500);
    let log_file = config.logging.file.clone();
    let legacy_url = std::env::var("IMS_LEGACY_URL").ok().filter(|v| !v.trim().is_empty());
    let secret = config.auth.secret.clone();
    if secret == "dev-local-change-me-before-production" {
        warn!("[ims] 当前使用配置文件中的本地占位密钥，正式部署前请更换");
    }

    // ---- 段落：构建缓存与消息总线，外部服务不可用时回落到内存实现 ----
    let cache: Arc<dyn ims_infra::Cache> = if config.cache.enabled {
        let backend = if config.cache.backend.eq_ignore_ascii_case("redis") && !config.redis.enabled {
            "memory"
        } else {
            config.cache.backend.as_str()
        };
        build_cache(
            backend,
            &config.redis.url,
            &config.redis.key_prefix,
            config.cache.max_entries,
            config.cache.default_ttl_secs,
        )
    } else {
        Arc::new(MemoryCache::new(0, 0))
    };
    let bus = build_bus(
        config.rabbitmq.enabled,
        &config.rabbitmq.url,
        &config.rabbitmq.exchange,
        &config.rabbitmq.exchange_type,
        &config.rabbitmq.queue,
    );

    // ---- 段落：连接数据库并初始化核心服务（表结构同步、种子数据、审计等） ----
    let mysql_tx_mode = MySqlTxMode::parse(&config.database.mysql_tx_mode);
    ims_db::policy::set_mysql_index_key_limit(config.database.mysql_index_key_limit);
    let db = match Db::connect_with(dialect, &database_url)
        .await
        .map(|db| db.with_mysql_tx_mode(mysql_tx_mode))
    {
        Ok(db) => db,
        Err(_) => {
            let hint = "数据库连接失败，请检查 config.toml 中的连接地址、账号与密码，或确认数据库服务已启动";
            tracing::error!("[ims] {}", hint);
            return Err(hint.into());
        }
    };
    let services = Arc::new(
        AppServices::init(
            db,
            &secret,
            ai_available,
            seed,
            sync_schema,
            dedup_window_ms,
            log_file,
        )
        .await?,
    );

    // ---- 段落：按需初始化管理端智能助手、机器人网关与用户侧智能助手 ----
    let ai: Option<Arc<AiEngine>> = if ai_available {
        Some(AiEngine::init_with_assistant_name(services.clone(), &secret, &assistant_name).await?)
    } else {
        None
    };
    let bot: Option<Arc<BotGateway>> = match &ai {
        Some(ai) => {
            let gateway = BotGateway::init(services.clone(), ai.clone(), legacy_url).await?;
            gateway.spawn_scheduler();
            Some(gateway)
        }
        None => None,
    };

    let portal_ai: Option<Arc<PortalAiEngine>> = if ai_available {
        Some(PortalAiEngine::init_with_assistant_name(services.clone(), &secret, &assistant_name).await?)
    } else {
        None
    };

    // ---- 段落：解析静态目录并组装全局共享状态 ----
    let vue_shell_dir = if config.server.vue_shell_enabled {
        Some(static_dir(
            "web/vue-shell/dist",
            "IMS_VUE_SHELL_STATIC_DIR",
        ))
    } else {
        None
    };
    let state = Arc::new(AppState {
        services,
        ai,
        bot,
        portal_ai,
        static_dir: static_dir(&config.server.static_dir, "IMS_STATIC_DIR"),
        teacher_static_dir: static_dir(&config.server.teacher_static_dir, "IMS_TEACHER_STATIC_DIR"),
        student_static_dir: static_dir(&config.server.student_static_dir, "IMS_STUDENT_STATIC_DIR"),
        ai_available,
        config: Arc::new(config),
        cache,
        bus,
        dialect: dialect_manager,
        vue_shell_dir,
        strings,
    });

    // ---- 段落：按合并模式绑定监听端口与路由树 ----
    let merge_mode = state.config.server.normalized_merge_mode().to_string();
    let mut listeners = Vec::new();
    match merge_mode.as_str() {
        "all" => {
            listeners.push((
                format!("统一入口（管理员/教师/学生） http://{}:{}", host, port),
                tokio::net::TcpListener::bind(format!("{}:{}", host, port)).await?,
                routes::build_all_merged_router(state.clone()),
            ));
        }
        "portal" => {
            if admin_enabled {
                listeners.push((
                    format!("管理端 http://{}:{}", host, port),
                    tokio::net::TcpListener::bind(format!("{}:{}", host, port)).await?,
                    routes::build_admin_router(state.clone()),
                ));
            }
            listeners.push((
                format!("用户端（教师/学生） http://{}:{}", teacher_host, teacher_port),
                tokio::net::TcpListener::bind(format!("{}:{}", teacher_host, teacher_port)).await?,
                routes::build_portal_router(state.clone()),
            ));
        }
        _ => {
            if admin_enabled {
                listeners.push((
                    format!("管理端 http://{}:{}", host, port),
                    tokio::net::TcpListener::bind(format!("{}:{}", host, port)).await?,
                    routes::build_admin_router(state.clone()),
                ));
            }
            if teacher_enabled {
                listeners.push((
                    format!("教师端 http://{}:{}", teacher_host, teacher_port),
                    tokio::net::TcpListener::bind(format!("{}:{}", teacher_host, teacher_port)).await?,
                    routes::build_teacher_router(state.clone()),
                ));
            }
            if student_enabled {
                listeners.push((
                    format!("学生端 http://{}:{}", student_host, student_port),
                    tokio::net::TcpListener::bind(format!("{}:{}", student_host, student_port)).await?,
                    routes::build_student_router(state.clone()),
                ));
            }
        }
    }
    // ---- 段落：并发托管所有监听，收到终止信号后统一优雅关闭 ----
    for (label, _, _) in &listeners {
        info!("[ims] {} 已启动", label);
    }
    let mut tasks = Vec::new();
    for (_, listener, router) in listeners {
        tasks.push(tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(shutdown_signal())
                .await;
        }));
    }
    for task in tasks {
        let _ = task.await;
    }
    Ok(())
}

/// 等待终止信号，让正在处理的请求与事务正常收尾。
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("[ims] 正在停止服务");
}
