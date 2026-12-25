//! 服务器运行日志：控制台与文件双输出、按日滚动、崩溃捕获、过期清理与日志查询。
//!
//! 所有文件读写失败仅输出诊断提示，绝不触发 panic 或阻断服务启动。

use chrono::{Duration, NaiveDate, Utc};
use ims_config::LoggingConfig;
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration as StdDuration;
use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::prelude::*;
use tracing_subscriber::{fmt, EnvFilter};

/// 管理端日志查询的默认返回行数。
pub const DEFAULT_LOG_LINES: usize = 100;
/// 管理端日志查询允许的最大返回行数。
pub const MAX_LOG_LINES: usize = 500;

/// 日志系统句柄：持有异步文件写入队列的冲刷守卫，离开作用域时自动刷盘。
pub struct LogGuard {
    _worker: Option<WorkerGuard>,
}

/// 日志查询结果，供管理端接口序列化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogReadResult {
    /// 满足筛选条件并按上限截断后返回的最新日志行。
    pub lines: Vec<String>,
    /// 满足筛选条件的总行数（未截断前）。
    pub total: usize,
    /// 本次读取使用的配置日志文件路径。
    pub file: String,
}

/// 单轮日志清理统计。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CleanupStats {
    /// 本轮删除的过期滚动归档文件数。
    pub removed: usize,
    /// 本轮按大小上限裁剪的日志文件数。
    pub trimmed: usize,
}

/// 日志级别严重度，数值越大越严重。
fn level_rank(level: &str) -> Option<u8> {
    match level {
        "trace" => Some(1),
        "debug" => Some(2),
        "info" => Some(3),
        "warn" => Some(4),
        "error" => Some(5),
        _ => None,
    }
}

/// 从单行日志文本中识别级别；未识别时返回 `None`。
pub fn parse_log_level(line: &str) -> Option<&'static str> {
    for word in line.split_whitespace() {
        let canonical = match word.to_ascii_uppercase().as_str() {
            "TRACE" => "trace",
            "DEBUG" => "debug",
            "INFO" => "info",
            "WARN" => "warn",
            "ERROR" => "error",
            _ => continue,
        };
        return Some(canonical);
    }
    None
}

/// 按最低级别与关键字筛选日志行，返回最近 `limit` 行与筛选命中的总行数。
///
/// 级别筛选按严重度下限生效，例如选择 `warn` 会显示警告与错误；无级别标记的行按 `info` 对待。
pub fn filter_log_lines(
    lines: &[String],
    level: Option<&str>,
    keyword: Option<&str>,
    limit: usize,
) -> (Vec<String>, usize) {
    let min_rank = level.and_then(|value| level_rank(value.trim().to_ascii_lowercase().as_str()));
    let keyword = keyword
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let limit = limit.clamp(1, MAX_LOG_LINES);
    let mut matched: Vec<&String> = Vec::new();
    for line in lines {
        if let Some(required) = min_rank {
            let current = parse_log_level(line).and_then(level_rank).unwrap_or(3);
            if current < required {
                continue;
            }
        }
        if let Some(needle) = keyword.as_ref() {
            if !line.to_ascii_lowercase().contains(needle) {
                continue;
            }
        }
        matched.push(line);
    }
    let total = matched.len();
    let start = total.saturating_sub(limit);
    let displayed = matched[start..].iter().map(|line| (*line).clone()).collect();
    (displayed, total)
}

/// 从配置路径拆分日志目录、滚动文件名前缀与基础文件名。
pub fn log_path_parts(file: &str) -> Option<(PathBuf, String, String)> {
    let path = Path::new(file);
    let name = path.file_name()?.to_str()?;
    if name.trim().is_empty() {
        return None;
    }
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    Some((dir, name.to_string(), name.to_string()))
}

/// 解析滚动归档文件名中的日期，仅识别 `<前缀>.YYYY-MM-DD` 形式。
pub fn archive_date(prefix: &str, filename: &str) -> Option<NaiveDate> {
    let date_text = filename.strip_prefix(prefix)?.strip_prefix('.')?;
    if date_text.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(date_text, "%Y-%m-%d").ok()
}

/// 返回指定日期对应的滚动归档路径。
pub fn archive_path(dir: &Path, prefix: &str, date: NaiveDate) -> PathBuf {
    dir.join(format!("{}.{}", prefix, date.format("%Y-%m-%d")))
}

/// 装配全局日志订阅器，并保持文件写入句柄与清理任务存活至服务退出。
pub fn init(config: &LoggingConfig) -> LogGuard {
    let directive = std::env::var("RUST_LOG")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| config.level.clone());
    let file_writer = match build_file_writer(config) {
        Ok(writer) => Some(writer),
        Err(message) => {
            eprintln!("[ims] 警告：{}", message);
            None
        }
    };
    let stdout_layer = fmt::layer()
        .with_writer(std::io::stdout)
        .with_ansi(false)
        .with_target(true);
    let worker = if let Some((writer, guard)) = file_writer {
        let file_layer = fmt::layer()
            .with_writer(writer)
            .with_ansi(false)
            .with_target(true);
        let subscriber = tracing_subscriber::registry()
            .with(stdout_layer.with_filter(EnvFilter::new(&directive)))
            .with(file_layer.with_filter(EnvFilter::new(&directive)));
        if let Err(err) = tracing::subscriber::set_global_default(subscriber) {
            eprintln!("[ims] 警告：日志订阅器已初始化，跳过重复装配：{}", err);
        }
        Some(guard)
    } else {
        let subscriber = tracing_subscriber::registry()
            .with(stdout_layer.with_filter(EnvFilter::new(&directive)));
        if let Err(err) = tracing::subscriber::set_global_default(subscriber) {
            eprintln!("[ims] 警告：日志订阅器已初始化，跳过重复装配：{}", err);
        }
        None
    };
    LogGuard { _worker: worker }
}

/// 构建按日滚动的非阻塞文件写入器，并尽量创建配置中的基础日志文件。
fn build_file_writer(config: &LoggingConfig) -> Result<(NonBlocking, WorkerGuard), String> {
    let (dir, prefix, file_name) = log_path_parts(&config.file)
        .ok_or_else(|| format!("日志文件路径「{}」无效，仅保留控制台输出", config.file))?;
    fs::create_dir_all(&dir)
        .map_err(|err| format!("创建日志目录「{}」失败：{}，仅保留控制台输出", dir.display(), err))?;
    let base_path = dir.join(&file_name);
    let today = Utc::now().date_naive();
    let banner = format!(
        "{}  INFO ims_server: [ims] 日志文件已启用，当前按日归档：{}.{}\n",
        Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ"),
        prefix,
        today.format("%Y-%m-%d")
    );
    if let Err(err) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&base_path)
        .and_then(|mut file| file.write_all(banner.as_bytes()))
    {
        eprintln!("[ims] 警告：写入日志文件「{}」失败：{}", base_path.display(), err);
    }
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(&prefix)
        .build(&dir)
        .map_err(|err| format!("初始化按日滚动日志失败：{}，仅保留控制台输出", err))?;
    Ok(tracing_appender::non_blocking(appender))
}

/// 安装崩溃钩子：把异常消息与位置记入日志，再调用默认钩子输出到标准错误。
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "未知位置".to_string());
        let payload = info.payload();
        let message = if let Some(text) = payload.downcast_ref::<&str>() {
            (*text).to_string()
        } else if let Some(text) = payload.downcast_ref::<String>() {
            text.clone()
        } else {
            "未知异常".to_string()
        };
        tracing::error!("[ims] 服务发生异常崩溃：{}（位置：{}）", message, location);
        previous(info);
    }));
}

/// 启动后台定期清理：启动时执行一次，之后每 6 小时执行一次。
pub fn spawn_cleanup(config: LoggingConfig) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(StdDuration::from_secs(6 * 3600));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            let cfg = config.clone();
            let _ = tokio::task::spawn_blocking(move || run_cleanup_once(&cfg)).await;
        }
    })
}

/// 执行单轮日志清理；错误只记录告警，不中断后台定时任务。
fn run_cleanup_once(config: &LoggingConfig) {
    let today = Utc::now().date_naive();
    match cleanup_log_files(config, today) {
        Ok(stats) if stats.removed > 0 || stats.trimmed > 0 => {
            tracing::info!(
                "[ims] 日志清理完成：删除过期归档 {} 个，限制超限文件 {} 个",
                stats.removed,
                stats.trimmed
            );
        }
        Ok(_) => {}
        Err(message) => tracing::warn!("[ims] 日志清理跳过：{}", message),
    }
}

/// 删除超出保留天数的滚动归档，并控制单个日志文件大小上限。
pub fn cleanup_log_files(
    config: &LoggingConfig,
    today: NaiveDate,
) -> Result<CleanupStats, String> {
    let (dir, prefix, file_name) = log_path_parts(&config.file)
        .ok_or_else(|| format!("日志文件路径「{}」无效", config.file))?;
    if !dir.is_dir() {
        return Ok(CleanupStats::default());
    }
    // ---- 段落：解析目录、大小上限与保留天数，计算过期分界日期 ----
    let max_bytes = config.max_size_mb.saturating_mul(1024 * 1024);
    let retention = i64::try_from(config.retention_days.min(3650)).unwrap_or(3650);
    let cutoff = today - Duration::days(retention);
    let entries = fs::read_dir(&dir)
        .map_err(|err| format!("读取日志目录「{}」失败：{}", dir.display(), err))?;
    // ---- 段落：遍历同目录文件，只处理基础日志与 `<前缀>.YYYY-MM-DD` 归档，先删过期归档 ----
    let mut stats = CleanupStats::default();
    for entry in entries {
        let entry = match entry {
            Ok(item) => item,
            Err(err) => {
                eprintln!("[ims] 警告：读取日志目录项失败：{}", err);
                continue;
            }
        };
        if !entry.path().is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let is_base = name == file_name;
        let day = if is_base {
            None
        } else {
            archive_date(&prefix, &name)
        };
        if !is_base && day.is_none() {
            continue;
        }
        if let Some(day) = day {
            if config.retention_days > 0 && day < cutoff {
                match fs::remove_file(entry.path()) {
                    Ok(()) => {
                        stats.removed += 1;
                        continue;
                    }
                    Err(err) => {
                        eprintln!("[ims] 警告：删除过期日志「{}」失败：{}", name, err);
                        continue;
                    }
                }
            }
        }
        // ---- 段落：未过期的文件若超过单文件上限，则裁剪为最新日志行 ----
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.len() > max_bytes {
            match trim_log_file(&entry.path(), max_bytes) {
                Ok(true) => stats.trimmed += 1,
                Ok(false) => {}
                Err(err) => eprintln!("[ims] 警告：限制日志「{}」大小失败：{}", name, err),
            }
        }
    }
    Ok(stats)
}

/// 仅保留超过上限文件的最新日志行，避免磁盘被单个日志文件占满。
fn trim_log_file(path: &Path, max_bytes: u64) -> io::Result<bool> {
    let data = fs::read(path)?;
    if (data.len() as u64) <= max_bytes {
        return Ok(false);
    }
    let limit = max_bytes as usize;
    let content = String::from_utf8_lossy(&data);
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for line in content.lines().rev() {
        let cost = line.len() + 1;
        if !kept.is_empty() && used + cost > limit {
            break;
        }
        used += cost;
        kept.push(line);
    }
    kept.reverse();
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    if text.len() > limit {
        let mut boundary = text.len() - limit;
        while boundary < text.len() && !text.is_char_boundary(boundary) {
            boundary += 1;
        }
        text = text[boundary..].to_string();
    }
    fs::write(path, text.as_bytes())?;
    Ok(true)
}

/// 读取当前配置的日志文件与同目录当天滚动归档，并按条件筛选。
pub fn read_log_lines(
    config: &LoggingConfig,
    level: Option<&str>,
    keyword: Option<&str>,
    limit: usize,
) -> Result<LogReadResult, String> {
    let (dir, prefix, file_name) = log_path_parts(&config.file)
        .ok_or_else(|| format!("日志文件路径「{}」无效", config.file))?;
    let mut paths = BTreeSet::new();
    paths.insert(dir.join(&file_name));
    paths.insert(archive_path(&dir, &prefix, Utc::now().date_naive()));
    let mut all = Vec::new();
    for path in paths {
        match fs::read(&path) {
            Ok(bytes) => {
                let content = String::from_utf8_lossy(&bytes);
                all.extend(content.lines().map(|line| line.trim_end_matches('\r').to_string()));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                let name = path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("未知文件");
                return Err(format!("读取日志文件「{}」失败：{}", name, err));
            }
        }
    }
    let (lines, total) = filter_log_lines(&all, level, keyword, limit);
    Ok(LogReadResult {
        lines,
        total,
        file: config.file.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造覆盖五种级别与无级别文本的日志样本。
    fn sample_lines() -> Vec<String> {
        vec![
            "2026-12-24T01:00:00.000Z  INFO ims_server: 服务启动".into(),
            "2026-12-24T01:00:01.000Z DEBUG ims_server::cache: 缓存命中".into(),
            "2026-12-24T01:00:02.000Z  WARN ims_http: GET /api/admin/logs 401 1ms 127.0.0.1".into(),
            "2026-12-24T01:00:03.000Z ERROR ims_http: GET /api/admin/logs 500 3ms 127.0.0.1".into(),
            "2026-12-24T01:00:04.000Z  INFO ims_http: GET /api/health 200 0ms 127.0.0.1".into(),
        ]
    }

    /// 级别识别应逐词匹配并归一化大小写，普通文本不产生级别。
    #[test]
    fn parses_log_levels() {
        assert_eq!(parse_log_level("2026-12-24T01:00:00Z  INFO ims: ok"), Some("info"));
        assert_eq!(parse_log_level("2026-12-24T01:00:00Z  WARN ims: ok"), Some("warn"));
        assert_eq!(parse_log_level("2026-12-24T01:00:00Z ERROR ims: ok"), Some("error"));
        assert_eq!(parse_log_level("2026-12-24T01:00:00Z TRACE ims: ok"), Some("trace"));
        assert_eq!(parse_log_level("2026-12-24T01:00:00Z DEBUG ims: ok"), Some("debug"));
        assert_eq!(parse_log_level("无级别文本"), None);
    }

    /// 校验级别下限、关键字与最近 N 行的组合筛选语义。
    #[test]
    fn filters_by_level_keyword_and_limit() {
        let lines = sample_lines();
        let (result, total) = filter_log_lines(&lines, Some("warn"), None, 500);
        assert_eq!(total, 2);
        assert_eq!(result.len(), 2);
        assert!(result[0].contains("WARN"));
        assert!(result[1].contains("ERROR"));

        let (result, total) = filter_log_lines(&lines, None, Some("LOGS"), 500);
        assert_eq!(total, 2);
        assert!(result.iter().all(|line| line.contains("/api/admin/logs")));

        let (result, total) = filter_log_lines(&lines, None, None, 2);
        assert_eq!(total, 5);
        assert_eq!(result.len(), 2);
        assert!(result[0].contains("ERROR"));
        assert!(result[1].contains("INFO ims_http"));

        let (result, total) = filter_log_lines(&lines, Some("info"), Some("不存在的关键字"), 10);
        assert_eq!((total, result.len()), (0, 0));
    }

    /// 仅 `<前缀>.YYYY-MM-DD` 形式被视为滚动归档，防止误删其它文件。
    #[test]
    fn recognizes_only_dated_archives() {
        assert_eq!(archive_date("ims.log", "ims.log.2026-12-24"), NaiveDate::from_ymd_opt(2026, 12, 24));
        assert_eq!(archive_date("ims.log", "ims.log"), None);
        assert_eq!(archive_date("ims.log", "ims.log.2026-12-24.bak"), None);
        assert_eq!(archive_date("ims.log", "other.log.2026-12-24"), None);
        assert_eq!(archive_date("ims.log", "ims.log.not-a-date"), None);
    }

    /// 过期归档被删除、基础日志与无关文件保留，保留天数为 0 表示不删除。
    #[test]
    fn cleanup_removes_expired_archives_and_respects_retention_zero() {
        let dir = std::env::temp_dir().join(format!("ims-logging-cleanup-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let old = archive_path(&dir, "ims.log", today - Duration::days(40));
        let recent = archive_path(&dir, "ims.log", today - Duration::days(2));
        let base = dir.join("ims.log");
        let unrelated = dir.join("notes.txt");
        fs::write(&old, "2026-11-14T00:00:00Z  INFO old\n").unwrap();
        fs::write(&recent, "2026-12-22T00:00:00Z  INFO recent\n").unwrap();
        fs::write(&base, "2026-12-24T00:00:00Z  INFO base\n").unwrap();
        fs::write(&unrelated, "keep me").unwrap();

        let config = LoggingConfig {
            file: dir.join("ims.log").to_string_lossy().into_owned(),
            retention_days: 30,
            max_size_mb: 1,
            ..LoggingConfig::default()
        };
        let stats = cleanup_log_files(&config, today).unwrap();
        assert_eq!(stats.removed, 1);
        assert!(!old.exists());
        assert!(recent.exists());
        assert!(base.exists());
        assert!(unrelated.exists());

        let keep_all = LoggingConfig {
            retention_days: 0,
            ..config.clone()
        };
        fs::write(&old, "old again\n").unwrap();
        let stats = cleanup_log_files(&keep_all, today).unwrap();
        assert_eq!(stats.removed, 0);
        assert!(old.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    /// 超限文件裁剪后保留最新日志行且不超过字节上限。
    #[test]
    fn cleanup_trims_oversized_files_keeping_recent_lines() {
        let dir = std::env::temp_dir().join(format!("ims-logging-size-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ims.log");
        // 配置允许的最小上限为 1MB，这里直接验证裁剪函数保留尾部行的行为。
        let mut content = String::new();
        for i in 0..1000 {
            content.push_str(&format!("2026-12-24T00:00:00Z  INFO line-{}\n", i));
        }
        fs::write(&path, &content).unwrap();
        assert!(trim_log_file(&path, 1024).unwrap());
        let trimmed = fs::read_to_string(&path).unwrap();
        assert!(trimmed.len() <= 1024);
        assert!(trimmed.contains("line-999"));
        assert!(!trimmed.contains("line-0\n"));
        assert!(!trim_log_file(&path, 1024).unwrap());

        let _ = fs::remove_dir_all(&dir);
    }

    /// 读取基础日志与当天归档并筛选，同时确认路径拆分不越出配置目录。
    #[test]
    fn reads_configured_file_and_today_archive_without_path_traversal() {
        let dir = std::env::temp_dir().join(format!("ims-logging-read-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let today = Utc::now().date_naive();
        fs::write(dir.join("ims.log"), "").unwrap();
        fs::write(
            archive_path(&dir, "ims.log", today),
            "2026-12-24T01:00:00Z  INFO ims: 第一条\n2026-12-24T01:00:01Z ERROR ims: 失败\n",
        )
        .unwrap();
        let config = LoggingConfig {
            file: dir.join("ims.log").to_string_lossy().into_owned(),
            ..LoggingConfig::default()
        };
        let result = read_log_lines(&config, Some("error"), None, 50).unwrap();
        assert_eq!(result.total, 1);
        assert_eq!(result.lines.len(), 1);
        assert!(result.lines[0].contains("失败"));
        assert_eq!(result.file, config.file);
        assert_eq!(log_path_parts("../secret/ims.log").unwrap().0, PathBuf::from("../secret"));
        let _ = fs::remove_dir_all(&dir);
    }

}
