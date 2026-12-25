//! 一次性示例数据导入：清空当前数据库、重建表结构与内置管理员，再导入种子数据。
//!
//! 导入过程不走运行配置中的开关，也不改变 `config.toml`；由 `seed.sh` / `seed.ps1`
//! 显式调用，适合毕业设计演示与测试环境重置。

use anyhow::{anyhow, Context, Result};
use ims_core::AppServices;
use ims_db::session::Db;
use seed_parser::{parse_seed_sql, SeedValue};
use sqlx::Row;
use std::path::PathBuf;
use std::time::Instant;

/// 单批合并插入的最大行数，兼顾语句长度与往返次数。
const BATCH_ROWS: usize = 200;

/// 导入参数。
#[derive(Debug, Clone)]
pub struct ImportSeedOptions {
    /// 目标数据库连接串，缺省时取运行配置中的数据库地址。
    pub url: Option<String>,
    /// 种子数据文件路径，缺省时使用仓库内的演示种子文件。
    pub file: Option<PathBuf>,
}

/// 执行一次性导入，返回导入结果摘要。
pub async fn run_import_seed(opts: &ImportSeedOptions) -> Result<()> {
    let started = Instant::now();
    // ---- 解析数据库连接串与种子文件 ----
    let url = resolve_database_url(opts.url.as_deref())?;
    let file = opts
        .file
        .clone()
        .unwrap_or_else(|| PathBuf::from("seeds/dissertation_seed.sql"));
    if !file.is_file() {
        return Err(anyhow!("找不到种子数据文件：{}", file.display()));
    }

    println!("[导入] 目标数据库：{}", redact_url(&url));
    println!("[导入] 种子数据文件：{}", file.display());
    println!("[导入] 预计耗时：纯导入通常 2～10 秒（首次运行含编译约 10～60 秒）");

    let db = Db::connect(&url)
        .await
        .map_err(|err| anyhow!("数据库连接失败，请确认数据库已启动且账号密码正确：{}", err))?;
    let pool = db
        .pg_pool()
        .ok_or_else(|| anyhow!("当前数据库类型暂不支持种子导入，请切换为默认配置后重试"))?;

    // ---- 清空业务表并重建结构与初始数据 ----
    // 清空当前库全部业务表；保留迁移记录表，随后由服务初始化器重建表结构。
    let table_rows = sqlx::query("SELECT tablename FROM pg_tables WHERE schemaname = 'public'")
        .fetch_all(pool)
        .await
        .context("读取数据库表清单失败")?;
    let mut tables: Vec<String> = table_rows
        .iter()
        .filter_map(|row| row.try_get::<String, _>("tablename").ok())
        .filter(|name| name != "_sqlx_migrations")
        .map(|name| format!("\"{}\"", name.replace('"', "\"\"")))
        .collect();
    tables.sort();
    if !tables.is_empty() {
        let truncate = format!("TRUNCATE TABLE {} RESTART IDENTITY CASCADE", tables.join(", "));
        sqlx::query(&truncate)
            .execute(pool)
            .await
            .context("清空数据库数据失败")?;
        println!("[导入] 已清空 {} 张表的数据", tables.len());
    }

    let services = AppServices::init(
        db.clone(),
        "seed-import-local-secret",
        false,
        true,
        true,
        1500,
        "logs/ims.log".to_string(),
    )
    .await
    .map_err(|err| anyhow!("重建表结构与初始管理员失败：{}", err))?;
    services
        .payment
        .ensure_products()
        .await
        .map_err(|err| anyhow!("初始化收费项目失败：{}", err))?;
    println!("[导入] 表结构、初始管理员与收费项目已就绪");

    // ---- 单遍解析种子 SQL 并分批写入 ----
    let sql = std::fs::read_to_string(&file)
        .with_context(|| format!("读取种子数据文件失败：{}", file.display()))?;
    let inserts = parse_seed_sql(&sql).map_err(|err| anyhow!("种子数据解析失败：{}", err))?;
    println!("[导入] 已解析 {} 条插入语句，开始写入…", inserts.len());

    let mut writer = BatchWriter::new(pool);
    for row in &inserts {
        writer.push(row).await?;
    }
    writer.flush().await?;

    // ---- 写入结果行数校验 ----
    let students = count_rows(pool, "dis_student").await?;
    let papers = count_rows(pool, "dis_paper").await?;
    let portal_users = count_rows(pool, "sys_portal_user").await?;
    let admins = count_rows(pool, "sys_user").await?;
    println!(
        "[导入] 完成：学生 {} 人、论文 {} 篇、用户侧账号 {} 个、管理员 {} 个，耗时 {:.1} 秒",
        students,
        papers,
        portal_users,
        admins,
        started.elapsed().as_secs_f64()
    );
    if students != 1177 || papers != 1177 || portal_users != 1308 || admins < 1 {
        return Err(anyhow!("导入结果校验未通过，请检查种子数据文件是否完整"));
    }
    println!("[导入] 现在可以运行 bash run.sh 或 .\\run.ps1 启动三端网站");
    Ok(())
}

/// 按连接串协议解析数据库地址：参数 > 环境变量 > `.env` > `config.toml`。
fn resolve_database_url(explicit: Option<&str>) -> Result<String> {
    if let Some(value) = explicit {
        if !value.trim().is_empty() {
            return Ok(value.trim().to_string());
        }
    }
    if let Ok(value) = std::env::var("DATABASE_URL") {
        if !value.trim().is_empty() {
            return Ok(value.trim().to_string());
        }
    }
    if let Ok(content) = std::fs::read_to_string(".env") {
        for line in content.lines() {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim() == "DATABASE_URL" {
                    let value = value.trim().trim_matches('"').trim_matches('\'');
                    if !value.is_empty() {
                        return Ok(value.to_string());
                    }
                }
            }
        }
    }
    if let Ok(config) = ims_config::load_default() {
        if !config.database.url.trim().is_empty() {
            return Ok(config.database.url.trim().to_string());
        }
    }
    Err(anyhow!(
        "未找到数据库连接地址，请通过 --url 参数、DATABASE_URL 或 config.toml 指定"
    ))
}

/// 隐藏连接串中的密码，仅用于屏幕提示。
fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let Some((authority, tail)) = rest.split_once('@') else {
        return url.to_string();
    };
    let host = authority.rsplit(':').next().unwrap_or(authority);
    format!("{}://{}:***@{}", scheme, host, tail)
}

/// 将解析后的字面量还原为安全的 SQL 字面量。
fn sql_literal(value: &SeedValue) -> String {
    match value {
        SeedValue::Text(text) => format!("'{}'", text.replace('\'', "''")),
        SeedValue::Number(number) => number.clone(),
        SeedValue::Bool(true) => "true".to_string(),
        SeedValue::Bool(false) => "false".to_string(),
        SeedValue::Null => "NULL".to_string(),
    }
}

/// 校验标识符仅由字母、数字与下划线组成，并加双引号包裹。
fn quote_ident(name: &str) -> Result<String> {
    let valid = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !valid {
        return Err(anyhow!("种子数据中出现非法标识符：{}", name));
    }
    Ok(format!("\"{}\"", name))
}

/// 合并相同表与列清单的插入语句，减少数据库往返次数。
struct BatchWriter<'a> {
    pool: &'a sqlx::PgPool,
    table: String,
    columns: Vec<String>,
    rows: Vec<Vec<SeedValue>>,
    written: usize,
}

/// 合并相同表与列清单的插入语句，减少数据库往返次数。
impl<'a> BatchWriter<'a> {
    /// 创建空批次写入器。
    fn new(pool: &'a sqlx::PgPool) -> Self {
        Self {
            pool,
            table: String::new(),
            columns: Vec::new(),
            rows: Vec::new(),
            written: 0,
        }
    }

    /// 累积一行；表或列清单变化、或达到 `BATCH_ROWS` 时先刷出当前批次。
    async fn push(&mut self, row: &seed_parser::SeedInsert) -> Result<()> {
        if self.table != row.table || self.columns != row.columns {
            self.flush().await?;
            self.table = row.table.clone();
            self.columns = row.columns.clone();
        }
        self.rows.push(row.values.clone());
        if self.rows.len() >= BATCH_ROWS {
            self.flush().await?;
        }
        Ok(())
    }

    /// 把当前批次合并为一条多行 INSERT 执行，并输出进度。
    async fn flush(&mut self) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        let table = quote_ident(&self.table)?;
        let columns = self
            .columns
            .iter()
            .map(|name| quote_ident(name))
            .collect::<Result<Vec<_>>>()?
            .join(", ");
        let values = self
            .rows
            .iter()
            .map(|row| {
                format!(
                    "({})",
                    row.iter().map(sql_literal).collect::<Vec<_>>().join(", ")
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "INSERT INTO {} ({}) VALUES {};",
            table, columns, values
        );
        self.written += self.rows.len();
        self.rows.clear();
        sqlx::raw_sql(&sql)
            .execute(self.pool)
            .await
            .with_context(|| format!("写入表 {} 失败（已写入 {} 行）", self.table, self.written))?;
        if self.written % 2000 < BATCH_ROWS {
            println!("[导入] 已写入 {} 条…", self.written);
        }
        Ok(())
    }
}

/// 统计指定表行数，用于导入完成后的结果核对。
async fn count_rows(pool: &sqlx::PgPool, table: &str) -> Result<i64> {
    let sql = format!("SELECT COUNT(*) AS total FROM {}", quote_ident(table)?);
    let row = sqlx::query(&sql)
        .fetch_one(pool)
        .await
        .with_context(|| format!("统计表 {} 失败", table))?;
    Ok(row.get::<i64, _>("total"))
}
