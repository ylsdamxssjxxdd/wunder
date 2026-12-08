// __APP_TITLE__ —— 命令行程序骨架。
// 参数一律用 clap derive 描述；输出走 stdout，错误交给 anyhow 链式返回。
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde::Serialize;

#[derive(Parser)]
#[command(name = "__APP_NAME__", version, about = "__APP_TITLE__")]
struct Cli {
    /// 输出 JSON，方便别的程序消费
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 打印一行问候
    Greet {
        /// 名字
        #[arg(default_value = "world")]
        name: String,
    },
    /// 统计文件行数
    Lines {
        #[arg(value_name = "FILE")]
        file: PathBuf,
    },
}

#[derive(Serialize)]
struct Report {
    ok: bool,
    payload: String,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let payload = match cli.command {
        Command::Greet { name } => format!("hello, {name}"),
        Command::Lines { file } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("读取 {}", file.display()))?;
            format!("{} 行 / {} 字节", text.lines().count(), text.len())
        }
    };
    if cli.json {
        println!("{}", serde_json::to_string(&Report { ok: true, payload })?);
    } else {
        println!("{payload}");
    }
    Ok(())
}
