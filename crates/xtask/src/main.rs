//! `cargo xtask` 入口：模型脚手架与数据库反向生成命令。
//!
//! 命令只产出可读的 Rust 源码，不修改 `models/mod.rs`、`hooks/mod.rs` 等注册表，
//! 也不在运行期解释模型配置（见 doc/02-开发指南.md）。

// 生产构建禁止直接 panic 与解包，输入异常一律返回中文错误；测试代码保留断言式写法。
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

use std::path::PathBuf;

use anyhow::Result;
use clap::{ArgAction, Parser, Subcommand};

use xtask::from_db;
use xtask::import_seed::{self, ImportSeedOptions};
use xtask::scaffold::{
    build_new_model_spec, render_all, resolve_out_root, write_files, FromDbOptions, NewModelOptions,
};

/// 模型脚手架命令集。
#[derive(Debug, Parser)]
#[command(name = "xtask", about = "模型脚手架：生成或反向生成 #[model] 声明")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

// ---- 命令定义 ----
/// 子命令集合：脚手架生成、反向建模与示例数据导入。
#[derive(Debug, Subcommand)]
enum Command {
    /// 按字段规格生成模型、枚举、钩子骨架与回归用例模板
    NewModel(NewModelArgs),
    /// 读取 PostgreSQL information_schema 反向生成模型定义
    FromDb(FromDbArgs),
    /// 一次性清空数据库并导入毕业论文示例种子数据
    ImportSeed(ImportSeedArgs),
}

/// `import-seed` 参数：数据库地址与种子文件路径均可省略，自动读取默认配置。
#[derive(Debug, Parser)]
struct ImportSeedArgs {
    /// 数据库连接串，默认取 DATABASE_URL、.env 或 config.toml
    #[arg(long)]
    url: Option<String>,
    /// 种子数据文件路径，默认 seeds/dissertation_seed.sql
    #[arg(long)]
    file: Option<PathBuf>,
}

/// `new-model` 参数；`<ClassName>` 允许中文，纯中文时从 `--table` 推导 Rust 结构体名。
#[derive(Debug, Parser)]
struct NewModelArgs {
    /// 类名（如 Customer 或中文「客户」）
    class_name: String,
    /// 物理表名（如 ims_customer）
    #[arg(long)]
    table: String,
    /// 中文模型名
    #[arg(long)]
    name: Option<String>,
    /// 菜单图标名
    #[arg(long)]
    icon: Option<String>,
    /// 行标题显示模板，如 "${name}"
    #[arg(long)]
    text: Option<String>,
    /// 查看权限等级（默认 NORMAL）
    #[arg(long)]
    look: Option<String>,
    /// 编辑权限等级（默认 TEACHER）
    #[arg(long)]
    edit: Option<String>,
    /// 删除权限等级（默认 ADMIN）
    #[arg(long)]
    delete: Option<String>,
    /// 字段规格 `name:type:label:opts`，可重复；opts 支持 max_length=N 等宏选项
    #[arg(long = "field", action = ArgAction::Append)]
    fields: Vec<String>,
    /// 输出根目录（默认 workspace 的 crates/ims-core）
    #[arg(long)]
    out: Option<PathBuf>,
    /// 允许覆盖已有文件
    #[arg(long)]
    force: bool,
}

/// `from-db` 参数。
#[derive(Debug, Parser)]
struct FromDbArgs {
    /// 已有表名
    table: String,
    /// PostgreSQL 连接串（默认取 DATABASE_URL，否则本地开发库）
    #[arg(long)]
    url: Option<String>,
    /// 输出根目录（默认 workspace 的 crates/ims-core）
    #[arg(long)]
    out: Option<PathBuf>,
    /// 允许覆盖已有文件
    #[arg(long)]
    force: bool,
}

// ---- 生成清单输出 ----
/// 打印相对输出根目录的生成清单；统一用 `/` 便于跨平台阅读。
fn print_written(root: &PathBuf, written: &[PathBuf]) {
    println!("已生成 {} 个文件（根目录 {}）：", written.len(), root.display());
    for path in written {
        let label = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .to_string_lossy()
            .replace('\\', "/");
        println!("  {}", label);
    }
    println!("请将新模块声明到 models/mod.rs、hooks/mod.rs；枚举需并入 enums.rs。");
}

// ---- 命令分发 ----
/// 解析命令行参数并分发到对应子命令；命令本身只产出源码或导入演示数据。
#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::NewModel(args) => {
            let opts = NewModelOptions {
                class_name: args.class_name,
                table: args.table,
                name: args.name,
                icon: args.icon,
                text: args.text,
                look: args.look,
                edit: args.edit,
                delete: args.delete,
                fields: args.fields,
                out: args.out,
                force: args.force,
            };
            let spec = build_new_model_spec(&opts)?;
            let rendered = render_all(&spec)?;
            let root = resolve_out_root(opts.out.as_deref())?;
            let written = write_files(&root, &rendered, opts.force)?;
            print_written(&root, &written);
        }
        Command::FromDb(args) => {
            let opts = FromDbOptions {
                table: args.table,
                url: args.url,
                out: args.out,
                force: args.force,
            };
            let root = resolve_out_root(opts.out.as_deref())?;
            let written = from_db::run_from_db(&opts).await?;
            print_written(&root, &written);
        }
        Command::ImportSeed(args) => {
            import_seed::run_import_seed(&ImportSeedOptions {
                url: args.url,
                file: args.file,
            })
            .await?;
        }
    }
    Ok(())
}
