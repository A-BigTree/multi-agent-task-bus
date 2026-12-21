//! `tbus` 命令行：参数解析、输出格式、退出码。
//!
//! 成功的输出带 `--json` 才是 JSON，否则给人看的一行文字；出错时 stderr 永远
//! 是 `{"error":{…}}`，退出码由错误的 kind 决定。

use clap::{CommandFactory, Parser, Subcommand};
use serde_json::{Value, json};
use std::io::Read as _;

use crate::api;
use crate::api::types::{
    AgentCreateParams, ReqInitParams, TaskAddParams, TaskCancelParams, TaskDispatchParams,
    TaskGetParams, TaskListParams, TaskNextParams, TaskReportParams,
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
    ("req init", "req.init"),
    ("req ls", "req.list"),
    ("task add", "task.add"),
    ("task dispatch", "task.dispatch"),
    ("task cancel", "task.cancel"),
    ("task ls", "task.list"),
    ("task get", "task.get"),
    ("task next", "task.next"),
    ("task report", "task.report"),
    ("task note", "task.note"),
    ("task notes", "task.notes"),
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
#[command(name = "tbus", version, about = "多 Agent 任务总线")]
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
    /// 管需求：初始化（顺带指定调度 Agent）、列。
    Req {
        #[command(subcommand)]
        action: ReqAction,
    },
    /// 打印总线的 OpenRPC 文档。
    Schema,
    /// 起常驻进程。给 `tbus` 自己用，一般不直接调。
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
#[allow(clippy::large_enum_variant)]
enum ReqAction {
    /// 建一条需求并指定它的调度 Agent。
    Init {
        #[command(flatten)]
        params: ReqInitParams,
    },
    /// 列出范围内的需求。
    Ls,
}

#[derive(Debug, Subcommand)]
enum ServerAction {
    /// 查看常驻进程和各插件的状态。
    Status,
    /// 让常驻进程退出；没有在跑的就当成功。
    Stop,
    /// 重启常驻进程，让改过的配置生效。
    Restart,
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

/// `tbus` 的入口，返回进程退出码。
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
                eprintln!("tbus serve：{error}");
                1
            }
        },
        Cmd::Agent { action } => run_agent(action, cli.json),
        Cmd::Req { action } => run_req(action, cli.json),
        Cmd::Task { action } => run_task(action, cli.json),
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
        Cmd::Server {
            action: ServerAction::Restart,
        } => run_restart(cli.json),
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
                "跑 `tbus --help` 看用法",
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

/// `server restart`：停掉旧常驻进程，按当前配置拉起新的再报状态。
fn run_restart(json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    match client::restart(&paths) {
        Ok(result) => {
            let human = format!("常驻进程已重启。{}", status_line(&result));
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
                "args": p.args,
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

/// `req` 组命令：都先握手（客户端会把身份变量带上），再调对应的方法。
/// `--description-file` 在这边读成文字，放进 `description` 送上。
fn run_req(action: ReqAction, json_output: bool) -> i32 {
    let Some(paths) = paths_or_report() else {
        return 1;
    };
    let (method, params): (&str, Value) = match action {
        ReqAction::Init { params: p } => {
            let description = match &p.description_file {
                Some(file) => match read_text(file) {
                    Ok(text) => Some(text),
                    Err(error) => return output::fail(&error, json_output),
                },
                None => None,
            };
            (
                "req.init",
                json!({
                    "title": p.title,
                    "summary": p.summary,
                    "description": description,
                    "scheduler": p.scheduler,
                    "cwd": p.cwd,
                    "name": p.name,
                    "plugin": p.plugin,
                    "args": p.args,
                }),
            )
        }
        ReqAction::Ls => ("req.list", json!({})),
    };
    match client::call(&paths, method, params) {
        Ok(result) => {
            let human = req_line(method, &result);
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

/// `req` 命令成功结果的一行文字。
fn req_line(method: &str, result: &Value) -> String {
    match method {
        "req.init" => format!(
            "已建需求 {}「{}」，调度 Agent 是 {}（{}）",
            result["task"]["id"].as_str().unwrap_or("?"),
            result["task"]["title"].as_str().unwrap_or(""),
            result["scheduler"]["id"].as_str().unwrap_or("?"),
            result["scheduler"]["name"].as_str().unwrap_or(""),
        ),
        "req.list" => {
            let list = result.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                return "没有需求".to_owned();
            }
            list.iter()
                .map(|r| {
                    format!(
                        "{} {}（{}，后代 {} 条、未结束 {} 条）",
                        r["id"].as_str().unwrap_or("?"),
                        r["title"].as_str().unwrap_or(""),
                        task_state_label(r["state"].as_str().unwrap_or("")),
                        r["counts"]["total"],
                        r["counts"]["open"],
                    )
                })
                .collect::<Vec<_>>()
                .join("、")
        }
        _ => String::new(),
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
                    "silent_timeout": p.silent_timeout,
                }),
            )
        }
        TaskAction::Dispatch { params: p } => (
            "task.dispatch",
            json!({ "id": p.id, "to": p.to, "silent_timeout": p.silent_timeout }),
        ),
        TaskAction::Cancel { params: p } => ("task.cancel", json!({ "id": p.id })),
        TaskAction::Ls { params: p } => (
            "task.list",
            json!({
                "under": p.under,
                "all": p.all,
                "req": p.req,
                "states": p.states,
                "assignee": p.assignee,
            }),
        ),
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
         tbus task report {id} done --result-file <文件>     做完了\n\
         tbus task report {id} blocked --note \"卡在哪\"     卡住了，等主控在任务上写附注\n\
         tbus task report {id} failed --note \"原因\"     做不成{}",
        id,
        result["title"].as_str().unwrap_or(""),
        result["summary"].as_str().unwrap_or(""),
        task_state_label(result["state"].as_str().unwrap_or("")),
        result["description"].as_str().unwrap_or(""),
        note_hint(result),
    )
}

/// 调度模式下多的一行：任务所属的需求有调度 Agent 时，提示用附注上报。
fn note_hint(result: &Value) -> String {
    if result["scheduler"].is_string() {
        format!(
            "\n         tbus task note {id} \"进度或结果\"     上报信息，由调度 Agent 或有上下文的上级判定",
            id = result["id"].as_str().unwrap_or("?")
        )
    } else {
        String::new()
    }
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
        let cli = Cli::try_parse_from(["tbus", "server", "status", "--json"]).unwrap();
        assert!(cli.json);
        let cli = Cli::try_parse_from(["tbus", "--json", "server", "stop"]).unwrap();
        assert!(cli.json);
    }

    #[test]
    fn agent_create_takes_repeated_args_in_order() {
        let cli = Cli::try_parse_from([
            "tbus", "agent", "create", "worker", "--cwd", "/repo", "--arg=-m", "--arg", "glm-4.6",
        ])
        .unwrap();
        let Cmd::Agent {
            action: AgentAction::Create { params },
        } = cli.cmd.unwrap()
        else {
            panic!("应当解析成 agent create");
        };
        assert_eq!(params.args, ["-m", "glm-4.6"]);
    }

    #[test]
    fn serve_is_hidden_but_parseable() {
        let cli = Cli::try_parse_from(["tbus", "serve"]).unwrap();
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
                skill.contains(&format!("tbus {name}")),
                "手册里没有 tbus {name}"
            );
        }
    }

    #[test]
    fn the_manual_spells_out_the_usage_and_parameters_of_every_command() {
        let skill = include_str!("SKILL.md");
        for name in command_names() {
            let heading = format!("## tbus {name}\n");
            let start = skill
                .find(&heading)
                .unwrap_or_else(|| panic!("手册里没有单独的 {heading}段"));
            let rest = &skill[start + heading.len()..];
            let section = rest.split("\n## ").next().unwrap_or(rest);
            let usage = section
                .lines()
                .find(|line| line.starts_with("用法："))
                .unwrap_or_else(|| panic!("tbus {name} 的段落缺「用法：」"));
            assert!(
                usage.contains(&format!("tbus {name}")),
                "tbus {name} 的用法行没带完整命令名：{usage}"
            );
            assert!(
                section.contains("\n参数："),
                "tbus {name} 的段落缺「参数：」"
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
