//! 假插件：`harness = false` 的测试目标，直接当插件进程跑。
//!
//! 不带 `--fake-plugin <模式>` 就立刻退出 0。带上 `ok` 模式就按插件协议说话：
//! stdin 一行一个请求，stdout 一行一个回复；状态都放在环境变量
//! `FAKE_PLUGIN_DIR` 指的目录里。

use std::io::{BufRead, Write};
use std::path::PathBuf;

use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args
        .iter()
        .position(|arg| arg == "--fake-plugin")
        .and_then(|index| args.get(index + 1).cloned());
    let Some(mode) = mode else {
        std::process::exit(0);
    };
    if mode != "ok" {
        eprintln!("fake_plugin：不认识的模式 {mode}，这一版只支持 ok");
        std::process::exit(2);
    }
    serve_ok();
}

/// `ok` 模式：握手报协议 1，登记一个 `echo` 种类，然后一条一条答请求。
fn serve_ok() {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let stdin = std::io::stdin();
    let mut greeted = false;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = request["id"].as_u64().unwrap_or(0);
        let method = request["method"].as_str().unwrap_or_default().to_owned();
        let reply = handle(&method, &request["params"]);
        if write_line(&mut out, &json!({"id": id, "ok": reply, "error": null})).is_err() {
            break;
        }
        if method == "hello" && !greeted {
            greeted = true;
            let register = json!({
                "method": "register",
                "params": {
                    "kinds": [{"name": "echo", "summary": "假 Agent", "command": []}],
                },
            });
            if write_line(&mut out, &register).is_err() {
                break;
            }
        }
    }
}

/// 一个请求换一个 `ok` 载荷。
fn handle(method: &str, params: &Value) -> Value {
    match method {
        "hello" => json!({
            "protocol": 1,
            "detect": {"id_env": "HC_TERMINAL_ID", "env": []},
        }),
        "identify" => identify(params),
        "start" => start(params),
        "deliver" => {
            deliver(params);
            json!({})
        }
        "stop" => {
            stop(params);
            json!({})
        }
        "probe" => probe(params),
        other => json!({"unknown_method": other}),
    }
}

/// `HC_TERMINAL_ID` 出现在 `agents` 文件里才认领，否则认不了。
fn identify(params: &Value) -> Value {
    let id = params["env"]["HC_TERMINAL_ID"].as_str().unwrap_or_default();
    if !id.is_empty() && read_state("agents").contains(id) {
        json!({"runtime_id": id, "name": "", "cwd": "/repo"})
    } else {
        json!({"none": true})
    }
}

/// 实例编号 `r<n>` 换成运行时 `t<n>`，并把运行时记进 `started`。
fn start(params: &Value) -> Value {
    let instance = params["instance"].as_str().unwrap_or_default();
    let number = instance.strip_prefix('r').unwrap_or(instance);
    let runtime_id = format!("t{number}");
    append_state("started", &runtime_id);
    json!({"runtime_id": runtime_id})
}

/// 把 `{"instance": …, "text": …}` 追加进 `delivered.jsonl`。
fn deliver(params: &Value) {
    let line = json!({"instance": params["instance"], "text": params["text"]});
    append_state("delivered.jsonl", &line.to_string());
}

/// 把实例编号记进 `stopped`。
fn stop(params: &Value) {
    let instance = params["instance"].as_str().unwrap_or_default();
    append_state("stopped", instance);
}

/// `started` 里、不在 `stopped` 里的算活着。
fn probe(params: &Value) -> Value {
    let started = read_state("started");
    let stopped = read_state("stopped");
    let mut alive = Vec::new();
    let mut gone = Vec::new();
    for item in params["instances"].as_array().cloned().unwrap_or_default() {
        let instance = item["instance"].as_str().unwrap_or_default().to_owned();
        let runtime_id = match item["runtime_id"].as_str() {
            Some(id) if !id.is_empty() => id.to_owned(),
            _ => format!("t{}", instance.strip_prefix('r').unwrap_or(&instance)),
        };
        let in_started = started.lines().any(|line| line.trim() == runtime_id);
        let in_stopped = stopped.lines().any(|line| line.trim() == instance);
        if in_started && !in_stopped {
            alive.push(json!({"instance": instance, "runtime_id": runtime_id}));
        } else {
            gone.push(Value::String(instance));
        }
    }
    json!({"alive": alive, "gone": gone})
}

/// 状态目录：`FAKE_PLUGIN_DIR` 指的地方。只有真要动文件时才需要。
fn fake_dir() -> PathBuf {
    PathBuf::from(std::env::var("FAKE_PLUGIN_DIR").expect("FAKE_PLUGIN_DIR 没设置"))
}

/// 读一个状态文件，不存在当空串。
fn read_state(name: &str) -> String {
    std::fs::read_to_string(fake_dir().join(name)).unwrap_or_default()
}

/// 往一个状态文件追加一行。
fn append_state(name: &str, line: &str) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(fake_dir().join(name))
        .expect("状态文件打不开");
    writeln!(file, "{line}").expect("状态文件写不进");
}

/// 一行 JSON 写上标准输出。写不出去就当总线没了。
fn write_line(out: &mut impl Write, value: &Value) -> std::io::Result<()> {
    writeln!(out, "{value}")
}
