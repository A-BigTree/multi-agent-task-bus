//! `bus` 命令行：参数解析、输出格式、退出码。
//!
//! 成功的输出带 `--json` 才是 JSON，否则给人看的一行文字；出错时 stderr 永远
//! 是 `{"error":{…}}`，退出码由错误的 kind 决定。

use clap::{CommandFactory, Parser, Subcommand};
use serde_json::{Value, json};

use crate::api;
use crate::client;
use crate::paths::Paths;
use crate::rpc::RpcError;

/// 多 Agent 任务总线的命令行入口。
#[derive(Debug, Parser)]
#[command(name = "bus", version, about = "多 Agent 任务总线")]
pub struct Cli {
    /// 成功时输出 JSON，而不是给人看的一行文字。
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// 看常驻进程：status 会随手把它拉起来，stop 不会。
    Server {
        #[command(subcommand)]
        action: ServerAction,
    },
    /// 打印总线的 OpenRPC 文档。
    Schema,
    /// 起常驻进程。给 `bus` 自己用，一般不直接调。
    #[command(hide = true)]
    Serve,
}

#[derive(Debug, Subcommand)]
enum ServerAction {
    /// 查看常驻进程和各插件的状态。
    Status,
    /// 让常驻进程退出；没有在跑的就当成功。
    Stop,
}

/// `bus` 的入口，返回进程退出码。
pub fn main() -> i32 {
    let cli = Cli::parse();
    let Some(cmd) = cli.cmd else {
        let _ = Cli::command().print_help();
        return 0;
    };
    match cmd {
        Cmd::Serve => match crate::server::serve() {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("bus serve：{error}");
                1
            }
        },
        Cmd::Schema => {
            let doc = api::openrpc();
            println!(
                "{}",
                serde_json::to_string_pretty(&doc).expect("文档编不出来")
            );
            0
        }
        Cmd::Server {
            action: ServerAction::Status,
        } => run_status(cli.json),
        Cmd::Server {
            action: ServerAction::Stop,
        } => run_stop(cli.json),
    }
}

/// `server status`：没有常驻进程就拉起一个，再问状态。
fn run_status(json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    match client::call(&paths, "server.status", json!({})) {
        Ok(result) => {
            if json_output {
                println!("{}", to_json_line(&result));
            } else {
                println!("{}", status_line(&result));
            }
            0
        }
        Err(error) => report_error(&error),
    }
}

/// `server stop`：不会自动拉起；没有常驻进程时直接成功。
fn run_stop(json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    match client::stop(&paths) {
        Ok(result) => {
            if json_output {
                println!("{}", to_json_line(&result));
            } else if result["stopped"] == true {
                println!("常驻进程已退出");
            } else {
                println!("没有在跑的常驻进程");
            }
            0
        }
        Err(error) => report_error(&error),
    }
}

/// 根目录定位失败当场报掉；报不了就回 `None`。
fn paths_or_report() -> Option<Paths> {
    match Paths::from_env() {
        Ok(paths) => Some(paths),
        Err(error) => {
            report_error(&error.rpc());
            None
        }
    }
}

fn status_line(result: &Value) -> String {
    let plugins = result["plugins"]
        .as_array()
        .map(|plugins| {
            plugins
                .iter()
                .map(|plugin| {
                    format!(
                        "{} {}",
                        plugin["name"].as_str().unwrap_or("?"),
                        plugin["state"].as_str().unwrap_or("?")
                    )
                })
                .collect::<Vec<_>>()
                .join("，")
        })
        .unwrap_or_default();
    format!(
        "常驻进程 {}（pid {}）已运行 {} 秒；插件：{}",
        result["version"].as_str().unwrap_or("?"),
        result["pid"],
        result["uptime_ms"].as_u64().unwrap_or(0) / 1000,
        if plugins.is_empty() { "无" } else { &plugins },
    )
}

/// 紧凑的单行 JSON；编不出来就兜底成 `null`。
fn to_json_line(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}

/// 出错永远走 stderr 的 JSON 信封，退出码由 kind 决定。
fn report_error(error: &RpcError) -> i32 {
    eprintln!(
        "{}",
        json!({"error": {"kind": error.kind, "message": error.message, "hint": error.hint}})
    );
    error.exit_code()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_json_flag_is_accepted_in_any_position() {
        let cli = Cli::try_parse_from(["bus", "server", "status", "--json"]).unwrap();
        assert!(cli.json);
        let cli = Cli::try_parse_from(["bus", "--json", "server", "stop"]).unwrap();
        assert!(cli.json);
    }

    #[test]
    fn serve_is_hidden_but_parseable() {
        let cli = Cli::try_parse_from(["bus", "serve"]).unwrap();
        assert!(matches!(cli.cmd, Some(Cmd::Serve)));
    }

    #[test]
    fn a_status_result_becomes_one_readable_line() {
        let line = status_line(&json!({
            "pid": 42,
            "uptime_ms": 1500,
            "version": "0.1.0",
            "plugins": [{"name": "fake", "state": "ready"}],
        }));
        assert_eq!(
            line,
            "常驻进程 0.1.0（pid 42）已运行 1 秒；插件：fake ready"
        );
    }
}
