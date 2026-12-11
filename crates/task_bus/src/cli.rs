//! `bus` 命令行：参数解析、输出格式、退出码。
//!
//! 成功的输出带 `--json` 才是 JSON，否则给人看的一行文字；出错时 stderr 永远
//! 是 `{"error":{…}}`，退出码由错误的 kind 决定。

use clap::{CommandFactory, Parser, Subcommand};
use serde_json::{Value, json};
use std::io::Read as _;

use crate::api;
use crate::api::types::{
    AgentCreateParams, TaskAddParams, TaskCancelParams, TaskDispatchParams, TaskGetParams,
    TaskListParams, TaskNextParams, TaskReportParams, TaskWaitParams,
};
use crate::client;
use crate::paths::Paths;
use crate::rpc::RpcError;

pub mod output;

use output::Out;

/// 给 Agent 的手册，`--skill` 打印；`COMMANDS` 里每有一条，手册就有一段。
const SKILL: &str = include_str!("SKILL.md");

/// 命令到它调用的方法；方法必须在 [`api::METHOD_NAMES`] 里，手册按这份清单逐条写。
pub const COMMANDS: &[(&str, &str)] = &[
    ("agent create", "agent.create"),
    ("agent ls", "agent.list"),
    ("agent kinds", "agent.kinds"),
    ("agent stop", "agent.stop"),
    ("agent claim", "agent.claim"),
    ("task add", "task.add"),
    ("task dispatch", "task.dispatch"),
    ("task cancel", "task.cancel"),
    ("task ls", "task.list"),
    ("task get", "task.get"),
    ("task next", "task.next"),
    ("task report", "task.report"),
    ("task note", "task.note"),
    ("task notes", "task.notes"),
    ("wait", "task.wait"),
    ("server status", "server.status"),
    ("server stop", "server.stop"),
    ("schema", "rpc.discover"),
];

/// `COMMANDS` 里的命令名，手册的检查用。
pub fn command_names() -> Vec<String> {
    COMMANDS.iter().map(|(cmd, _)| (*cmd).to_owned()).collect()
}

/// 多 Agent 任务总线的命令行入口。
#[derive(Debug, Parser)]
#[command(name = "bus", version, about = "多 Agent 任务总线")]
pub struct Cli {
    /// 成功时输出 JSON，而不是给人看的一行文字。
    #[arg(long, global = true)]
    json: bool,

    /// 打印给 Agent 看的手册就退出，不起任何进程。
    #[arg(long, global = true)]
    skill: bool,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// 管 Agent：建、列、看种类、停、认领。
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
    /// 管任务：建、派、取消、列、看详情。
    Task {
        #[command(subcommand)]
        action: TaskAction,
    },
    /// 看常驻进程：status 会随手把它拉起来，stop 不会。
    Server {
        #[command(subcommand)]
        action: ServerAction,
    },
    /// 打印总线的 OpenRPC 文档。
    Schema,
    /// 等范围内的任务有需要处理的事，或者到点签到。
    Wait {
        #[command(flatten)]
        params: TaskWaitParams,
    },
    /// 起常驻进程。给 `bus` 自己用，一般不直接调。
    #[command(hide = true)]
    Serve,
}

#[derive(Debug, Subcommand)]
enum AgentAction {
    /// 建 Agent：插件拉起实例，账本记下编号和映射。
    Create {
        #[command(flatten)]
        params: AgentCreateParams,
    },
    /// 列出自己范围里的 Agent；操作者看整本账。
    Ls,
    /// 现在能建的种类。
    Kinds,
    /// 让插件停掉一个实例，账本记成 gone。
    Stop {
        /// 要停的 Agent，`r1` 这样的地址。
        id: String,
    },
    /// 把一个 Agent 的映射换到这个终端。
    Claim {
        /// 要认领的 Agent，`r1` 这样的地址。
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum ServerAction {
    /// 查看常驻进程和各插件的状态。
    Status,
    /// 让常驻进程退出；没有在跑的就当成功。
    Stop,
}

#[derive(Debug, Subcommand)]
enum TaskAction {
    /// 建一条任务；带 `--to` 的建好就派。
    Add {
        #[command(flatten)]
        params: TaskAddParams,
    },
    /// 把任务派给一个 Agent，通知送过去。
    Dispatch {
        #[command(flatten)]
        params: TaskDispatchParams,
    },
    /// 取消一条还没被领取的任务，没结束的后代一起取消。
    Cancel {
        #[command(flatten)]
        params: TaskCancelParams,
    },
    /// 列出自己范围里的任务；操作者看整本账。
    Ls {
        #[command(flatten)]
        params: TaskListParams,
    },
    /// 看一条任务的详情。
    Get {
        #[command(flatten)]
        params: TaskGetParams,
    },
    /// 领取派给自己的下一条任务。
    Next {
        #[command(flatten)]
        params: TaskNextParams,
    },
    /// 申报进度：running、blocked、done、failed。
    Report {
        #[command(flatten)]
        params: TaskReportParams,
    },
    /// 在一条任务上写附注。
    Note {
        /// 要写附注的任务，`j1` 这样的地址。
        id: String,
        /// 附注的正文。
        text: String,
    },
    /// 看一条任务的附注。
    Notes {
        /// 要看附注的任务，`j1` 这样的地址。
        id: String,
    },
}

/// `bus` 的入口，返回进程退出码。
pub fn main() -> i32 {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return usage_exit(error),
    };
    if cli.skill {
        print!("{SKILL}");
        return 0;
    }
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
        Cmd::Agent { action } => run_agent(action, cli.json),
        Cmd::Task { action } => run_task(action, cli.json),
        Cmd::Wait { params } => run_wait(params, cli.json),
        Cmd::Schema => {
            let doc = api::openrpc();
            let human = serde_json::to_string_pretty(&doc).expect("文档编不出来");
            output::print(&Out { json: doc, human }, cli.json);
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

/// clap 认不出来的用法按 `usage` 报错——信封和别的错误一个形状，退出码 2；
/// 帮助和版本不是错，照旧给人看、退出 0。
fn usage_exit(error: clap::Error) -> i32 {
    use clap::error::ErrorKind;
    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            print!("{}", error.render());
            0
        }
        _ => output::fail(
            &RpcError::new(
                "usage",
                error.render().to_string().trim(),
                "跑 `bus --help` 看用法",
            ),
            false,
        ),
    }
}

/// `server status`：没有常驻进程就拉起一个，再问状态。
fn run_status(json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    match client::call(&paths, "server.status", json!({})) {
        Ok(result) => {
            let human = status_line(&result);
            output::print(
                &Out {
                    json: result,
                    human,
                },
                json_output,
            );
            0
        }
        Err(error) => output::fail(&error, json_output),
    }
}

/// `server stop`：不会自动拉起；没有常驻进程时直接成功。
fn run_stop(json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    match client::stop(&paths) {
        Ok(result) => {
            let human = if result["stopped"] == true {
                "常驻进程已退出"
            } else {
                "没有在跑的常驻进程"
            };
            output::print(
                &Out {
                    json: result,
                    human: human.to_owned(),
                },
                json_output,
            );
            0
        }
        Err(error) => output::fail(&error, json_output),
    }
}

/// `agent` 组命令：都先握手（客户端会把身份变量带上），再调对应的方法。
fn run_agent(action: AgentAction, json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    let (method, params): (&str, Value) = match action {
        AgentAction::Create { params: p } => (
            "agent.create",
            json!({
                "kind": p.kind,
                "cwd": p.cwd,
                "name": p.name,
                "plugin": p.plugin,
            }),
        ),
        AgentAction::Ls => ("agent.list", json!({})),
        AgentAction::Kinds => ("agent.kinds", json!({})),
        AgentAction::Stop { id } => ("agent.stop", json!({ "id": id })),
        AgentAction::Claim { id } => ("agent.claim", json!({ "id": id })),
    };
    match client::call(&paths, method, params) {
        Ok(result) => {
            let human = agent_line(method, &result);
            output::print(
                &Out {
                    json: result,
                    human,
                },
                json_output,
            );
            0
        }
        Err(error) => output::fail(&error, json_output),
    }
}

/// `task` 组命令：都先握手（客户端会把身份变量带上），再调对应的方法。
/// `--description-file` 在这边读成文字，放进 `description` 送上。
fn run_task(action: TaskAction, json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    let (method, params): (&str, Value) = match action {
        TaskAction::Add { params: p } => {
            let description = match &p.description_file {
                Some(file) => match read_text(file) {
                    Ok(text) => Some(text),
                    Err(error) => return output::fail(&error, json_output),
                },
                None => None,
            };
            (
                "task.add",
                json!({
                    "title": p.title,
                    "summary": p.summary,
                    "description": description,
                    "under": p.under,
                    "after": p.after,
                    "to": p.to,
                }),
            )
        }
        TaskAction::Dispatch { params: p } => ("task.dispatch", json!({ "id": p.id, "to": p.to })),
        TaskAction::Cancel { params: p } => ("task.cancel", json!({ "id": p.id })),
        TaskAction::Ls { params: p } => ("task.list", json!({ "under": p.under, "all": p.all })),
        TaskAction::Get { params: p } => (
            "task.get",
            json!({ "id": p.id, "description": p.description, "events": p.events }),
        ),
        TaskAction::Next { .. } => ("task.next", json!({})),
        TaskAction::Report { params: p } => {
            // 结果要么是内联的 --result，要么从 --result-file 读（`-` 是标准
            // 输入），读好了放进 result 送上。
            let result = match &p.result_file {
                Some(file) => match read_text(file) {
                    Ok(text) => Some(text),
                    Err(error) => return output::fail(&error, json_output),
                },
                None => p.result.clone(),
            };
            (
                "task.report",
                json!({
                    "task": p.task,
                    "state": p.state,
                    "note": p.note,
                    "result": result,
                }),
            )
        }
        TaskAction::Note { id, text } => ("task.note", json!({ "id": id, "text": text })),
        TaskAction::Notes { id } => ("task.notes", json!({ "id": id })),
    };
    match client::call(&paths, method, params) {
        Ok(result) => {
            let human = task_line(method, &result);
            output::print(
                &Out {
                    json: result,
                    human,
                },
                json_output,
            );
            0
        }
        Err(error) => output::fail(&error, json_output),
    }
}

/// 全文从文件或 stdin（`-`）读进来。
fn read_text(file: &str) -> Result<String, RpcError> {
    if file == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| {
                RpcError::new("invalid_params", format!("读不了标准输入：{error}"), "")
            })?;
        return Ok(text);
    }
    std::fs::read_to_string(file)
        .map_err(|error| RpcError::new("invalid_params", format!("读不了 {file}：{error}"), ""))
}

/// `wait`：等到范围内有要处理的事，或者到点签到。
fn run_wait(params: TaskWaitParams, json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    let params = json!({
        "tasks": params.tasks,
        "under": params.under,
        "timeout": params.timeout,
    });
    match client::call(&paths, "task.wait", params) {
        Ok(result) => {
            let human = wait_line(&result);
            output::print(
                &Out {
                    json: result,
                    human,
                },
                json_output,
            );
            0
        }
        Err(error) => output::fail(&error, json_output),
    }
}

/// `wait` 的人看输出：每个任务一行「编号 标题 状态 [原因]」，原因只给
/// 需要处理的；范围里没有任务就说一句。
fn wait_line(result: &Value) -> String {
    let tasks = result["tasks"].as_array().cloned().unwrap_or_default();
    if tasks.is_empty() {
        return "没有要等的任务".to_owned();
    }
    let actions = &result["actions"];
    tasks
        .iter()
        .map(|t| {
            let mut line = format!(
                "{} {} {}",
                t["id"].as_str().unwrap_or("?"),
                t["title"].as_str().unwrap_or(""),
                task_state_label(t["state"].as_str().unwrap_or("")),
            );
            if let Some(what) = actions[t["id"].as_str().unwrap_or("")].as_str() {
                line.push(' ');
                line.push_str(what);
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `task` 命令成功结果的一行文字。
fn task_line(method: &str, result: &Value) -> String {
    match method {
        "task.add" | "task.dispatch" | "task.cancel" | "task.get" | "task.report" | "task.note" => {
            format!(
                "{} {}：{}",
                result["id"].as_str().unwrap_or("?"),
                task_state_label(result["state"].as_str().unwrap_or("")),
                result["title"].as_str().unwrap_or(""),
            )
        }
        "task.next" => {
            if result.is_null() {
                return "没有派给你的任务".to_owned();
            }
            next_line(result)
        }
        "task.notes" => {
            let list = result.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                return "没有附注".to_owned();
            }
            list.iter()
                .map(|n| {
                    format!(
                        "#{} {}：{}",
                        n["id"],
                        n["author"].as_str().unwrap_or("人"),
                        n["text"].as_str().unwrap_or(""),
                    )
                })
                .collect::<Vec<_>>()
                .join("；")
        }
        "task.list" => {
            let list = result.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                return "没有任务".to_owned();
            }
            list.iter()
                .map(|t| {
                    format!(
                        "{} {}（{}）",
                        t["id"].as_str().unwrap_or("?"),
                        t["title"].as_str().unwrap_or(""),
                        task_state_label(t["state"].as_str().unwrap_or("")),
                    )
                })
                .collect::<Vec<_>>()
                .join("、")
        }
        _ => String::new(),
    }
}

/// `task next` 的人看输出（设计第 8 节）：编号、标题、简述、状态、全文，
/// 末尾是一段固定的申报说明，执行 Agent 不必另找手册。
fn next_line(result: &Value) -> String {
    let id = result["id"].as_str().unwrap_or("?");
    format!(
        "{}  {}\n简要描述：{}\n状态：{}\n--- 全文 ---\n{}\n--- 怎么申报 ---\n\
         bus task report {id} done --result-file <文件>     做完了\n\
         bus task report {id} blocked --note \"卡在哪\"     卡住了，等主控在任务上写附注\n\
         bus task report {id} failed --note \"原因\"     做不成",
        id,
        result["title"].as_str().unwrap_or(""),
        result["summary"].as_str().unwrap_or(""),
        task_state_label(result["state"].as_str().unwrap_or("")),
        result["description"].as_str().unwrap_or(""),
    )
}

/// JSON 里 snake_case 的任务状态换成给人看的词。
fn task_state_label(state: &str) -> &'static str {
    match state {
        "waiting" => "待前置",
        "ready" => "可派",
        "queued" => "排队中",
        "running" => "进行中",
        "blocked" => "阻塞",
        "done" => "完成",
        "failed" => "失败",
        "lost" => "丢失",
        "cancelled" => "已取消",
        _ => "?",
    }
}

/// `agent` 命令成功结果的一行文字。
fn agent_line(method: &str, result: &Value) -> String {
    match method {
        "agent.create" => format!(
            "已建 {}（{}），运行时 ID 是 {}",
            result["id"].as_str().unwrap_or("?"),
            result["name"].as_str().unwrap_or(""),
            result["runtime_id"].as_str().unwrap_or("?"),
        ),
        "agent.list" => {
            let list = result.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                return "没有 Agent".to_owned();
            }
            let ids: Vec<&str> = list
                .iter()
                .map(|a| a["id"].as_str().unwrap_or("?"))
                .collect();
            format!("{}（{}）", list.len(), ids.join("、"))
        }
        "agent.kinds" => {
            let list = result.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                return "没有能建的种类".to_owned();
            }
            let names: Vec<&str> = list
                .iter()
                .map(|k| k["name"].as_str().unwrap_or("?"))
                .collect();
            format!("能建的种类：{}", names.join("、"))
        }
        "agent.stop" => format!("{} 已停", result["id"].as_str().unwrap_or("?")),
        "agent.claim" => format!("{} 已认领到这个终端", result["id"].as_str().unwrap_or("?")),
        _ => String::new(),
    }
}

/// 根目录定位失败当场报掉；报不了就回 `None`。
fn paths_or_report() -> Option<Paths> {
    match Paths::from_env() {
        Ok(paths) => Some(paths),
        Err(error) => {
            output::fail(&error.rpc(), false);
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
    fn every_command_calls_a_method_that_exists() {
        for (cmd, method) in COMMANDS {
            assert!(
                api::METHOD_NAMES.contains(method),
                "{cmd} 调用的 {method} 不存在"
            );
        }
    }

    #[test]
    fn the_manual_names_every_command() {
        let skill = include_str!("SKILL.md");
        for name in command_names() {
            assert!(
                skill.contains(&format!("bus {name}")),
                "手册里没有 bus {name}"
            );
        }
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
