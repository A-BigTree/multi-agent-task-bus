//! 假插件：`harness = false` 的测试目标，直接当插件进程跑。
//!
//! 不带 `--fake-plugin <模式>` 就立刻退出 0。带上模式就按插件协议说话：
//! stdin 一行一个请求，stdout 一行一个回复；状态都放在环境变量
//! `FAKE_PLUGIN_DIR` 指的目录里。模式有六种：
//!
//! - `ok`：规规矩矩的插件。
//! - `bad-version`：握手回协议 99，握手过不去。
//! - `bad-version-exit`：握手回协议 99 然后进程退出；每被拉起一次就往
//!   `launched` 记一行，断言重启次数用。
//! - `fail-start`：`start` 一律回 `spawn_failed`。
//! - `blocked`：`deliver` 一律回 `blocked`（Agent 在等人点权限）。
//! - `swallow`：`deliver` 回成功，但什么都不记。
//! - `gone-on-file`：和 `ok` 一样，另外每 100 毫秒看一眼状态目录里有没有
//!   `gone-<运行时 ID>`，有就发一次 `gone`（实例编号、原因 `exited`），
//!   然后把文件删掉。
//! - `crash-once`：第一次启动时登记完就退出，留下记号文件；之后和 `ok` 一样。
//! - `crash-after-start`：第一次收到 `start` 时先把实例记进 `started`，
//!   然后不回话直接退出；被重新拉起后和 `ok` 一样。
//! - `crash-and-stay-down`：第一次收到 `start` 时先把实例记进 `started`、
//!   留下记号文件 `crashed-start`，然后不回话直接退出；被重新拉起后
//!   握手回协议 99，这次握手也过不去，插件从此不可用。
//! - `die-before-hello`：一启动就退出，不读输入，握手必然失败。
//! - `hang-start`、`hang-deliver`：对应的请求永远不回。
//! - `slow-start`：和 `ok` 一样，另外 `start` 先睡 `FAKE_PLUGIN_SLOW_MS`
//!   毫秒（缺省 600）再照常回答，好让总线在拉起回来之前把记录停掉。
//! - `slow-start-late`：和 `ok` 一样，另外 `start` 的应答由后台线程睡
//!   `FAKE_PLUGIN_SLOW_MS` 毫秒（缺省 600）之后再写——主循环不等它，
//!   排队的 `stop` 会先被处理并应答，`start` 的应答晚到（停先落地的次序）。
//! - `noisy`：和 `ok` 一样，另外 `start` 回两次、再报一条实例编号 `r999`
//!   的 `gone`；收到 `deliver` 时对真正的实例发两条一样的 `gone`。
//! - `bad-probe`：和 `ok` 一样，但 `probe` 一律回错——总线分不清实例死活。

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
    match mode.as_str() {
        // die-before-hello：一启动就退出，不读输入，握手必然失败。
        "die-before-hello" => std::process::exit(0),
        "ok"
        | "bad-version"
        | "bad-version-exit"
        | "fail-start"
        | "blocked"
        | "swallow"
        | "gone-on-file"
        | "crash-once"
        | "crash-after-start"
        | "crash-and-stay-down"
        | "hang-start"
        | "hang-deliver"
        | "noisy"
        | "slow-start"
        | "slow-start-late"
        | "bad-probe" => {
            if mode == "gone-on-file" {
                std::thread::spawn(watch_gone);
            }
            if mode == "bad-version-exit" {
                append_state("launched", "1");
            }
            serve(&mode);
        }
        other => {
            eprintln!(
                "fake_plugin：不认识的模式 {other}，这一版只支持 ok、bad-version、bad-version-exit、fail-start、blocked、swallow、gone-on-file、crash-once、crash-after-start、crash-and-stay-down、hang-start、hang-deliver、die-before-hello、noisy、slow-start、slow-start-late、bad-probe"
            );
            std::process::exit(2);
        }
    }
}

/// 按模式答请求：握手报出声明的认领规则，登记一个 `echo` 种类，一条一条答。
/// `gone-on-file` 模式另有后台线程盯状态文件，两处都经 [`write_line`] 写
/// 标准输出（它每次上锁），谁也不挡谁。
fn serve(mode: &str) {
    let stdin = std::io::stdin();
    let mut greeted = false;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // 没带 method 的行（宿主的回复混进来之类）不是请求，跳过不回。
        let Some(method) = request["method"].as_str() else {
            continue;
        };
        let id = request["id"].as_u64().unwrap_or(0);
        let method = method.to_owned();
        // hang-start、hang-deliver：请求收下，但永远不回，调用方等到超时。
        if (mode == "hang-start" && method == "start")
            || (mode == "hang-deliver" && method == "deliver")
        {
            continue;
        }
        // slow-start-late：start 照 ok 一样记账，应答交给后台线程睡够
        // FAKE_PLUGIN_SLOW_MS 毫秒（缺省 600）再写（write_line 每次上锁，
        // 和主循环错开写）；主循环对这条请求不再应答，排队的 stop 会先
        // 被处理并应答，start 的应答晚到——停先落地的次序。
        if mode == "slow-start-late" && method == "start" {
            let ok = start(&request["params"]);
            let reply = json!({"id": id, "ok": ok, "error": null});
            std::thread::spawn(move || {
                let ms = std::env::var("FAKE_PLUGIN_SLOW_MS")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(600);
                std::thread::sleep(std::time::Duration::from_millis(ms));
                let _ = write_line(&reply);
            });
            continue;
        }
        let reply = match handle(mode, &method, &request["params"]) {
            Ok(ok) => json!({"id": id, "ok": ok, "error": null}),
            Err(error) => json!({"id": id, "ok": null, "error": error}),
        };
        if write_line(&reply).is_err() {
            break;
        }
        // bad-version-exit：握手注定过不去，回完就走。
        if mode == "bad-version-exit" && method == "hello" {
            std::process::exit(0);
        }
        // noisy：start 回两次（第二条找不到等它的人），再报一条不认识的实例没了。
        if mode == "noisy" && method == "start" {
            let _ = write_line(&reply);
            let _ = write_line(&json!({
                "method": "gone",
                "params": {"instance": "r999", "reason": "exited"},
            }));
        }
        // noisy：送完通知，对真正的实例发两条一样的 gone（第二条会被丢掉）。
        if mode == "noisy" && method == "deliver" {
            let instance = request["params"]["instance"].as_str().unwrap_or_default();
            let gone = json!({
                "method": "gone",
                "params": {"instance": instance, "reason": "exited"},
            });
            let _ = write_line(&gone);
            let _ = write_line(&gone);
        }
        if method == "hello" && !greeted {
            greeted = true;
            let register = json!({
                "method": "register",
                "params": {
                    "kinds": [{"name": "echo", "summary": "假 Agent", "command": []}],
                },
            });
            if write_line(&register).is_err() {
                break;
            }
            // crash-once：第一次登记完就退出，留下记号；再被拉起就和 ok 一样。
            if mode == "crash-once" && read_state("crashed-once").trim().is_empty() {
                append_state("crashed-once", "1");
                std::process::exit(0);
            }
        }
    }
}

/// `gone-on-file` 模式的后台线程：每 100 毫秒看一眼，哪个活着运行时有了
/// `gone-<运行时 ID>` 文件，就发一次 `gone`（实例编号、原因 `exited`），
/// 发出去之后把文件删掉，保证只发一次。
fn watch_gone() {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let stopped = read_state("stopped");
        for runtime in read_state("started")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            let number = runtime.strip_prefix('t').unwrap_or(runtime);
            let instance = format!("r{number}");
            if stopped.lines().any(|line| line.trim() == instance) {
                continue; // 停掉的不用报
            }
            let file = fake_dir().join(format!("gone-{runtime}"));
            if !file.exists() {
                continue;
            }
            let gone = json!({
                "method": "gone",
                "params": {"instance": instance, "reason": "exited"},
            });
            if write_line(&gone).is_ok() {
                let _ = std::fs::remove_file(file);
            }
        }
    }
}

/// 一个请求换一个载荷；错误回复走 `Err`。
fn handle(mode: &str, method: &str, params: &Value) -> Result<Value, Value> {
    match method {
        "hello" => {
            let mut protocol = if mode == "bad-version" || mode == "bad-version-exit" {
                99
            } else {
                1
            };
            // crash-and-stay-down：第一次已经退过（记号在），再被拉起就回
            // 协议 99，这次握手也过不去，插件从此标成不可用。
            if mode == "crash-and-stay-down" && !read_state("crashed-start").trim().is_empty() {
                protocol = 99;
            }
            Ok(json!({
                "protocol": protocol,
                "detect": {"id_env": "HC_TERMINAL_ID", "env": []},
            }))
        }
        "identify" => Ok(identify(params)),
        "start" => {
            if mode == "fail-start" {
                Err(json!({"kind": "spawn_failed", "message": "起不来", "hint": ""}))
            } else {
                // slow-start：先把拉起拖住再回话（FAKE_PLUGIN_SLOW_MS 毫秒，
                // 缺省 600），总线就有机会在拉起回来之前把这条记录停掉。
                if mode == "slow-start" {
                    let ms = std::env::var("FAKE_PLUGIN_SLOW_MS")
                        .ok()
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or(600);
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
                let ok = start(params);
                // crash-after-start：实例记下了，回话不发了，进程直接退；
                // 再被拉起就和 ok 一样。
                if mode == "crash-after-start" && read_state("crashed-start").trim().is_empty() {
                    append_state("crashed-start", "1");
                    std::process::exit(0);
                }
                // crash-and-stay-down：同样先把实例记下、退出去（留记号）；
                // 再被拉起握手回协议 99（看 hello 那一臂），这次拉起成不了。
                if mode == "crash-and-stay-down" && read_state("crashed-start").trim().is_empty() {
                    append_state("crashed-start", "1");
                    std::process::exit(0);
                }
                Ok(ok)
            }
        }
        "deliver" => {
            if mode == "blocked" {
                return Err(json!({
                    "kind": "blocked",
                    "message": "Agent 在等人点权限",
                    "hint": "看那个终端",
                }));
            }
            if mode != "swallow" {
                deliver(params);
            }
            Ok(json!({}))
        }
        "stop" => {
            stop(params);
            Ok(json!({}))
        }
        "probe" => {
            // bad-probe：探活一律失败，总线分不清实例死活，只好惊动上级。
            if mode == "bad-probe" {
                return Err(json!({
                    "kind": "probe_failed",
                    "message": "探不了",
                    "hint": "",
                }));
            }
            Ok(probe(params))
        }
        other => Ok(json!({"unknown_method": other})),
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

/// 实例编号 `r<n>` 换成运行时 `t<n>`，把运行时记进 `started`，再把
/// `{"instance": …, "env": …}` 追加进 `starts.jsonl` 备查；回答带一份
/// 插件自己定义的 `extra`，总线原样记进 Agent 记录。
fn start(params: &Value) -> Value {
    let instance = params["instance"].as_str().unwrap_or_default();
    let number = instance.strip_prefix('r').unwrap_or(instance);
    let runtime_id = format!("t{number}");
    append_state("started", &runtime_id);
    let mut line = json!({"instance": params["instance"], "env": params["env"]});
    // 创建时给了参数才记下来，没给的老形状保持原样。
    if let Some(args) = params["args"].as_array()
        && !args.is_empty()
    {
        line["args"] = json!(args);
    }
    append_state("starts.jsonl", &line.to_string());
    json!({"runtime_id": runtime_id, "extra": {"tool": "echo", "from": "fake"}})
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

/// `started` 里、不在 `stopped` 里的算活着；名单（`agents`）里的终端也算——
/// `identify` 认领的就是它们，对账时不能把它们报没了。
fn probe(params: &Value) -> Value {
    let started = read_state("started");
    let stopped = read_state("stopped");
    let agents = read_state("agents");
    let mut alive = Vec::new();
    let mut gone = Vec::new();
    for item in params["instances"].as_array().cloned().unwrap_or_default() {
        let instance = item["instance"].as_str().unwrap_or_default().to_owned();
        let runtime_id = match item["runtime_id"].as_str() {
            Some(id) if !id.is_empty() => id.to_owned(),
            _ => format!("t{}", instance.strip_prefix('r').unwrap_or(&instance)),
        };
        let in_started = started.lines().any(|line| line.trim() == runtime_id);
        let in_roster = agents.lines().any(|line| line.trim() == runtime_id);
        let in_stopped = stopped.lines().any(|line| line.trim() == instance);
        if (in_started || in_roster) && !in_stopped {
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

/// 一行 JSON 写上标准输出；每次上锁，让请求回复和 `gone-on-file` 的通知
/// 错开写。写不出去就当总线没了。
fn write_line(value: &Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{value}")
}
