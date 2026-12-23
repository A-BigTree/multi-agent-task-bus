//! 假 `hc`：真 `hc 0.1.22` 的测试替身，只依赖 `std` 和 `serde_json`。
//!
//! 支持 `get`/`run`/`send`/`kill`/`rm`/`ls`/`events` 七个子命令和一个隐藏
//! 模式 `--hold <addr>`（由 `run --bg` 脱离拉起的 holder 进程，真正 spawn
//! 目标命令、解析 OSC 7501 上报、泵消息文件）。输出形状照真 `hc`（见
//! `src/record.rs` 夹具里的逐字段样例），任务 9–16 的所有测试都经它驱动。
//!
//! 状态全部放在环境变量 `FAKE_HC_DIR` 指的目录里：
//! - `state.json`：全部终端记录（地址 → 记录，含内部字段 `holder_pid`、
//!   `kill_requested`、`reported`——前两个不出现在 `get`/`ls` 的输出里）。
//!   并发保护用旁边的 `state.lock` 文件锁：每次读改写都是「加锁 → 读 →
//!   改 → 原子写（写 `.tmp` 再 rename）→ 解锁」。
//! - `invocations.jsonl`：每次假 hc 调用（`--hold` 除外）追加一行
//!   `{"argv": …, "caller": …}`。
//! - `sent.jsonl`：每次 `send` 成功投递追加一行 `{"terminal", "text"}`。
//! - `events.jsonl`：事实变化追加一行 `{"seq", "type", "terminal", "data"}`
//!   （`events` 子命令把它包成 jsonrpc 通知推出去）。
//!
//! 控制文件（测试往 `FAKE_HC_DIR` 里塞，替身照办）：
//! - `delay-run-ms`：`run` 先睡对应毫秒，睡完才建终端；
//! - `delay-send-ms`：`send` 先睡对应毫秒再投递；
//! - `fail-run`：`run` 把文件内容原样打到 stderr、退出码 1；
//! - `drop-events`：存在期间，正在跑的 `events` 进程退出 1，新起的打完
//!   快照也退出 1（任务 12 确定性地测自动重连）。

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let dir = std::env::var_os("FAKE_HC_DIR")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| die_usage("FAKE_HC_DIR is not set"));
    let caller = std::env::var("HC_TERMINAL_ID")
        .ok()
        .filter(|id| !id.is_empty());
    let args: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
    // 隐藏模式：holder 进程不记 invocations，直接进 hold。
    if args.first() == Some(&"--hold") {
        hold(&dir, args.get(1).copied().unwrap_or_default());
        return;
    }
    log_invocation(&dir, &argv, caller.as_deref());
    match args.first().copied() {
        Some("get") => cmd_get(&dir, &args[1..]),
        Some("run") => cmd_run(&dir, &args[1..], caller),
        Some("send") => cmd_send(&dir, &args[1..]),
        Some("kill") => cmd_kill(&dir, &args[1..]),
        Some("rm") => cmd_rm(&dir, &args[1..]),
        Some("ls") => cmd_ls(&dir, &args[1..]),
        Some("events") => cmd_events(&dir, &args[1..]),
        other => die_usage(&format!("unknown subcommand {other:?}")),
    }
}

// ---------------------------------------------------------------------------
// 状态读写：state.lock 文件锁 + state.json 的原子写。
// ---------------------------------------------------------------------------

/// `state.json` 里的记录表：终端地址 → 记录。
type State = Map<String, Value>;

/// 拿 `state.lock` 上的排它文件锁；等锁用循环重试。返回的 `File` 活多久
/// 锁就活多久（调用方要 `let _guard = lock_state(...)` 绑住它）。
fn lock_state(dir: &Path) -> std::fs::File {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("state.lock"))
        .expect("开不了 state.lock");
    loop {
        match file.try_lock() {
            Ok(()) => return file,
            Err(std::fs::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(2)),
            Err(error) => panic!("state.lock 锁不上：{error}"),
        }
    }
}

/// 读 state.json；没有或读不懂就当空表（rename 是原子的，读不懂基本只在
/// 人为弄坏文件时发生，替身别为它炸掉）。
fn read_state(dir: &Path) -> State {
    match fs::read_to_string(dir.join("state.json")) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
            eprintln!("fake_hc：state.json 读不懂（{error}），当空表处理");
            Map::new()
        }),
        Err(_) => Map::new(),
    }
}

/// 原子写 state.json：先写 `.tmp` 再 rename。只在持锁时调用。
fn write_state(dir: &Path, state: &State) {
    let tmp = dir.join("state.json.tmp");
    let text = serde_json::to_string(state).expect("state 序列化不了");
    fs::write(&tmp, text).expect("state.json.tmp 写不了");
    fs::rename(&tmp, dir.join("state.json")).expect("state.json 换不了名");
}

/// 加锁 → 读 → 改 → 原子写 → 解锁，一次做完。闭包里可以调
/// [`append_event`]（事件必须在同一临界区里追加，seq 才不会重号）。
fn with_state<T>(dir: &Path, change: impl FnOnce(&mut State) -> T) -> T {
    let _guard = lock_state(dir);
    let mut state = read_state(dir);
    let out = change(&mut state);
    write_state(dir, &state);
    out
}

/// 往一个 jsonl 文件追加一行；写不进去只当这条日志丢了（替身不该因为
/// 日志炸掉）。整行连同换行拼进一个缓冲、一次 `write_all` 出去：插件
/// 盯梢之后 `events` 进程会和前台命令并发追加同一份流水，分片的写会
/// 撕行，读流水的一方就得碰运气。
fn append_jsonl(path: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let mut row = String::with_capacity(line.len() + 1);
        row.push_str(line);
        row.push('\n');
        let _ = file.write_all(row.as_bytes());
    }
}

/// 追加一条事件。只能在 state.lock 的临界区里调：seq 取现有行数 + 1。
fn append_event(dir: &Path, r#type: &str, terminal: &str, data: Value) {
    let seq = match fs::read_to_string(dir.join("events.jsonl")) {
        Ok(text) => text.lines().filter(|line| !line.trim().is_empty()).count() as u64 + 1,
        Err(_) => 1,
    };
    let line = json!({"seq": seq, "type": r#type, "terminal": terminal, "data": data});
    append_jsonl(&dir.join("events.jsonl"), &line.to_string());
}

/// 记一次假 hc 调用（`--hold` 除外）：argv 原样，caller 是调用方终端的
/// `HC_TERMINAL_ID`，没有就 null。
fn log_invocation(dir: &Path, argv: &[String], caller: Option<&str>) {
    let line = json!({"argv": argv, "caller": caller});
    append_jsonl(&dir.join("invocations.jsonl"), &line.to_string());
}

/// events.jsonl 的当前最大 seq：事件只能在 state.lock 的临界区里追加，
/// 每条的 seq 就是写入时的非空行数，所以行数即最大号。
fn events_seq(dir: &Path) -> u64 {
    match fs::read_to_string(dir.join("events.jsonl")) {
        Ok(text) => text.lines().filter(|line| !line.trim().is_empty()).count() as u64,
        Err(_) => 0,
    }
}

/// events.jsonl 当前的字节数（快照的分界线：之后的新增行从这里往后读）。
fn events_len(dir: &Path) -> u64 {
    fs::metadata(dir.join("events.jsonl"))
        .map(|meta| meta.len())
        .unwrap_or(0)
}

/// 从 `offset` 往后读 events.jsonl 的新增行（文件只追加，追加式读）：
/// 只吃完整行，最后半截留给下一轮，`offset` 推进到吃掉的字节数。文件
/// 打不开或读不了就当没有新东西（替身不该为流水炸掉）。
fn read_new_events(dir: &Path, offset: &mut u64) -> Vec<Value> {
    let Ok(meta) = fs::metadata(dir.join("events.jsonl")) else {
        return Vec::new();
    };
    if meta.len() <= *offset {
        return Vec::new();
    }
    let Ok(mut file) = fs::File::open(dir.join("events.jsonl")) else {
        return Vec::new();
    };
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let Some(end) = bytes.iter().rposition(|&byte| byte == b'\n') else {
        return Vec::new(); // 一个完整行都还没有
    };
    let complete = &bytes[..=end];
    *offset += complete.len() as u64;
    complete
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

// ---------------------------------------------------------------------------
// 记录的两种输出形状：get/kill 的完整记录和 ls/run 的裁剪记录。
// ---------------------------------------------------------------------------

/// 完整记录（`hc get` 的形状）：内部字段 `holder_pid`、`kill_requested`、
/// `reported` 留在 state.json 里，不带出去。
fn full_record(rec: &Value) -> Value {
    let mut out = Map::new();
    for key in [
        "address",
        "name",
        "labels",
        "argv",
        "cwd",
        "state",
        "pid",
        "exit_code",
        "signal",
        "reason",
        "created_ms",
        "finished_ms",
        "status",
        "status_ms",
        "turn",
        "parent",
        "notify",
        "foreground",
    ] {
        out.insert(key.to_owned(), rec[key].clone());
    }
    Value::Object(out)
}

/// 裁剪记录（`hc ls` 的形状）：不带 labels 和 argv，缺的键整个不出现。
/// `with_notify` 给 `hc run --bg --json` 的输出用（它比 ls 多报 notify）。
fn trimmed_record(rec: &Value, with_notify: bool) -> Value {
    let mut out = Map::new();
    out.insert("address".to_owned(), rec["address"].clone());
    if let Some(name) = rec["name"].as_str() {
        out.insert("name".to_owned(), json!(name));
    }
    if let Some(parent) = rec["parent"].as_str() {
        out.insert("parent".to_owned(), json!(parent));
    }
    out.insert("state".to_owned(), rec["state"].clone());
    out.insert("turn".to_owned(), rec["turn"].clone());
    if rec["state"] == "finished" {
        for key in ["exit_code", "signal", "reason"] {
            if !rec[key].is_null() {
                out.insert(key.to_owned(), rec[key].clone());
            }
        }
    }
    out.insert("cwd".to_owned(), rec["cwd"].clone());
    // 裁剪记录里的 status 是字符串形式的状态词。
    if let Some(word) = rec["status"]["state"].as_str() {
        out.insert("status".to_owned(), json!(word));
    }
    if let Some(agent) = rec["argv"][0].as_str() {
        let file = Path::new(agent)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| agent.to_owned());
        out.insert("agent".to_owned(), json!(file));
    }
    if with_notify {
        out.insert("notify".to_owned(), rec["notify"].clone());
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// 子命令。
// ---------------------------------------------------------------------------

fn cmd_get(dir: &Path, args: &[&str]) {
    let Some(addr) = positional(args) else {
        fail_json("invalid_params", "usage: hc get [--json] <address>", "", 1);
    };
    match read_state(dir).get(addr) {
        Some(rec) => print_json(&full_record(rec)),
        None => not_found(addr),
    }
}

/// `hc run --bg [--json] [--label k=v]… [--cwd d] [--name n] [--no-notify]
/// [--parent p] [--no-parent] [--] <cmd…>`。
fn cmd_run(dir: &Path, args: &[&str], caller: Option<String>) {
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut cwd = std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| ".".to_owned());
    let mut name: Option<String> = None;
    let mut notify = true;
    let mut inherit_parent = true;
    let mut explicit_parent: Option<String> = None;
    let mut command: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        if !command.is_empty() {
            // 命令已经开始：后面不管长得像不像开关，全归命令。
            command.push(arg.to_owned());
            i += 1;
            continue;
        }
        match arg {
            "--" => {}
            "--bg" | "--json" => {} // 固定开关，收下不做事
            "--no-notify" => notify = false,
            "--no-parent" => inherit_parent = false,
            "--parent" | "--label" | "--cwd" | "--name" => {
                let Some(value) = args.get(i + 1).copied() else {
                    fail_json("invalid_params", &format!("{arg} needs a value"), "", 1);
                };
                match arg {
                    "--parent" => explicit_parent = Some(value.to_owned()),
                    "--label" => match value.split_once('=') {
                        Some((key, val)) => {
                            labels.insert(key.to_owned(), val.to_owned());
                        }
                        None => fail_json(
                            "invalid_params",
                            &format!("label \"{value}\" is not k=v"),
                            "pass labels as --label key=value",
                            1,
                        ),
                    },
                    "--cwd" => cwd = value.to_owned(),
                    _ => name = Some(value.to_owned()),
                }
                i += 1;
            }
            other if other.starts_with("--label=") => match other
                .split_once('=')
                .and_then(|(_, rest)| rest.split_once('='))
            {
                Some((key, val)) => {
                    labels.insert(key.to_owned(), val.to_owned());
                }
                None => fail_json(
                    "invalid_params",
                    &format!("label \"{other}\" is not k=v"),
                    "",
                    1,
                ),
            },
            other if other.starts_with("--cwd=") => {
                cwd = other.trim_start_matches("--cwd=").to_owned();
            }
            other if other.starts_with("--name=") => {
                name = Some(other.trim_start_matches("--name=").to_owned());
            }
            // 不认识的开关原样放行（配置里 params.* 透传进来的），值吞掉不解析。
            other if other.starts_with('-') => {}
            _ => command.push(arg.to_owned()), // 命令从这里开始
        }
        i += 1;
    }

    // 控制文件 1：delay-run-ms。睡完才建终端——任务 15「拉起被打断」的前提。
    if let Ok(text) = fs::read_to_string(dir.join("delay-run-ms"))
        && let Ok(ms) = text.trim().parse::<u64>()
    {
        thread::sleep(Duration::from_millis(ms));
    }
    // 控制文件 2：fail-run。内容原样打到 stderr，退出码 1，终端不建。
    if let Ok(content) = fs::read(dir.join("fail-run")) {
        let _ = std::io::stderr().write_all(&content);
        std::process::exit(1);
    }
    if command.is_empty() {
        fail_json(
            "invalid_params",
            "no command given",
            "pass the agent command after `--`",
            1,
        );
    }
    if let Some(n) = &name
        && !valid_name(n)
    {
        fail_json(
            "invalid_params",
            &format!("invalid name \"{n}\""),
            "use 1-32 characters of a-z0-9-_. starting with a letter or digit",
            1,
        );
    }
    let parent = match explicit_parent {
        Some(parent) => Some(parent),
        None if inherit_parent => caller,
        None => None,
    };
    let now = now_ms();
    let addr;
    {
        // 临界区：查重名（只跟活终端比）+ 分配地址 + 建记录，一次做完。
        let _guard = lock_state(dir);
        let mut state = read_state(dir);
        if let Some(n) = &name
            && state
                .values()
                .any(|rec| rec["state"] == "live" && rec["name"].as_str() == Some(n.as_str()))
        {
            fail_json(
                "name_taken",
                &format!("name \"{n}\" is already taken by a live terminal"),
                "pick another --name, or kill the terminal holding it",
                1,
            );
        }
        let mut max = 100;
        for key in state.keys() {
            if let Some(num) = key
                .strip_prefix('t')
                .and_then(|rest| rest.parse::<u64>().ok())
            {
                max = max.max(num);
            }
        }
        addr = format!("t{}", max + 1);
        let record = json!({
            "address": addr,
            "name": name,
            "labels": labels,
            "argv": command,
            "cwd": cwd,
            "state": "live",
            "pid": null,
            "exit_code": null,
            "signal": null,
            "reason": null,
            "created_ms": now,
            "finished_ms": null,
            "status": null,
            "status_ms": null,
            "turn": 0,
            "parent": parent,
            "notify": notify,
            "foreground": {"cwd": cwd},
            "reported": false,
            "holder_pid": null,
            "kill_requested": false,
        });
        state.insert(addr.clone(), record);
        write_state(dir, &state);
    }
    // 脱离拉起 holder：自己的 exe、独立进程组、三根管全 null，不 wait。
    let exe = std::env::current_exe().expect("current_exe 拿不到");
    let mut holder = Command::new(exe);
    holder
        .args(["--hold", &addr])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let holder_pid = holder.spawn().expect("holder 进程拉不起来").id();
    with_state(dir, |state| {
        if let Some(rec) = state.get_mut(&addr) {
            rec["holder_pid"] = json!(holder_pid);
        }
    });
    let rec = read_state(dir)
        .get(&addr)
        .cloned()
        .expect("刚建出的终端记录不见了");
    print_json(&trimmed_record(&rec, true));
}

/// `hc send [--json] [--force] [--] <addr> <text>`。
fn cmd_send(dir: &Path, args: &[&str]) {
    let mut force = false;
    let mut rest: Vec<&str> = Vec::new();
    for arg in args {
        match *arg {
            "--json" => {}
            "--force" => force = true,
            "--" => {}
            other if other.starts_with('-') => {} // 透传
            _ => rest.push(arg),
        }
    }
    let Some(addr) = rest.first().copied() else {
        fail_json(
            "invalid_params",
            "usage: hc send [--json] [--force] [--] <address> <text>",
            "",
            1,
        );
    };
    let text = rest[1..].join(" ");
    // 控制文件：delay-send-ms。睡完才投递（任务 15「派发在途总线停了」的前提）。
    if let Ok(raw) = fs::read_to_string(dir.join("delay-send-ms"))
        && let Ok(ms) = raw.trim().parse::<u64>()
    {
        thread::sleep(Duration::from_millis(ms));
    }
    {
        // 临界区：校验 + 投递 + 记账，一次做完。
        let _guard = lock_state(dir);
        let mut state = read_state(dir);
        let Some(rec) = state.get_mut(addr) else {
            not_found(addr);
        };
        if rec["state"] != "live" {
            fail_json(
                "finished",
                &format!("terminal \"{addr}\" has finished"),
                "see `hc ls --all`",
                11,
            );
        }
        if rec["status"]["state"] == "blocked" && !force {
            let kind = rec["status"]["kind"].as_str().unwrap_or("unknown");
            fail_json(
                "blocked",
                &format!("terminal \"{addr}\" is blocked ({kind})"),
                "pass --force to deliver anyway",
                9,
            );
        }
        // 投递：写 `<毫秒>-<pid>` 消息文件（先写 .tmp 再 rename，holder 那头
        // 跳过 .tmp，读到的永远是完整内容）。
        let in_dir = dir.join(format!("in-{addr}"));
        fs::create_dir_all(&in_dir).expect("建不了消息目录");
        let name = format!("{}-{}", now_ms(), std::process::id());
        let tmp = in_dir.join(format!("{name}.tmp"));
        fs::write(&tmp, text.as_bytes()).expect("消息文件写不了");
        fs::rename(&tmp, in_dir.join(&name)).expect("消息文件落不了地");
        append_jsonl(
            &dir.join("sent.jsonl"),
            &json!({"terminal": addr, "text": text}).to_string(),
        );
    }
    // started 判定：给 Agent 一段观察窗（`FAKE_HC_STARTED_MS`，缺省
    // 1200ms），窗口结束时才下结论——不看送达那一刻的快照。刚拉起的终端
    // 报状态要几十毫秒，送达经常赶在 OSC 前头，进门就采样 `reported` 会把
    // 「窗内才报上来、其实始终没动」的终端（启动即 blocked 的）误判成
    // 「无从判定」。窗内进了 `working` 或 turn 推进过 → `true`；一条
    // OSC 都没报过 → `null`（silent 一族的送达靠这个算送到）；报过
    // （何时报的都算）却始终没动（blocked、deaf）→ `false`。
    let started = {
        let deadline = Instant::now() + Duration::from_millis(env_ms("FAKE_HC_STARTED_MS", 1200));
        let mut working = false;
        loop {
            let seen = read_state(dir).get(addr).is_some_and(|rec| {
                rec["status"]["state"] == "working" || rec["turn"].as_u64().unwrap_or(0) > 0
            });
            if seen {
                working = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let reported = read_state(dir)
            .get(addr)
            .is_some_and(|rec| rec["reported"].as_bool().unwrap_or(false));
        if working {
            Some(true)
        } else if reported {
            Some(false)
        } else {
            None
        }
    };
    // 最终的 status/turn 按返回那一刻的记录报。
    let rec = read_state(dir).get(addr).cloned();
    let status = rec
        .as_ref()
        .and_then(|rec| rec["status"]["state"].as_str())
        .map(str::to_owned);
    let turn = rec
        .as_ref()
        .and_then(|rec| rec["turn"].as_u64())
        .unwrap_or(0);
    print_json(&json!({"status": status, "turn": turn, "started": started}));
}

/// `hc kill [--json] <addr>`。
fn cmd_kill(dir: &Path, args: &[&str]) {
    let Some(addr) = positional(args) else {
        fail_json("invalid_params", "usage: hc kill [--json] <address>", "", 1);
    };
    if read_state(dir).get(addr).is_none() {
        not_found(addr);
    }
    if read_state(dir)
        .get(addr)
        .is_some_and(|rec| rec["state"] == "finished")
    {
        let rec = read_state(dir).get(addr).cloned().expect("刚查过在");
        print_json(&full_record(&rec));
        return;
    }
    with_state(dir, |state| {
        if let Some(rec) = state.get_mut(addr) {
            rec["kill_requested"] = json!(true);
        }
    });
    // holder 可能还没把子进程号写进记录（stop 紧跟 run 就会有这个竞态），
    // 先等 pid 落地（≤2s）再发信号。
    let deadline = Instant::now() + Duration::from_secs(2);
    let pid = loop {
        let pid = read_state(dir)
            .get(addr)
            .and_then(|rec| rec["pid"].as_u64())
            .map(|pid| pid.to_string());
        if pid.is_some() || Instant::now() >= deadline {
            break pid;
        }
        thread::sleep(Duration::from_millis(20));
    };
    if let Some(pid) = pid {
        // 先 TERM，发不出去（进程早没了之类）兜底 KILL。
        let term = Command::new("/bin/kill").args(["-TERM", &pid]).output();
        if !term.map(|out| out.status.success()).unwrap_or(false) {
            let _ = Command::new("/bin/kill").args(["-KILL", &pid]).output();
        }
    }
    // 轮询 ≤5s 等 holder 把记录写成 finished，然后打印最新完整记录。
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if read_state(dir)
            .get(addr)
            .is_some_and(|rec| rec["state"] == "finished")
        {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    match read_state(dir).get(addr).cloned() {
        Some(rec) => print_json(&full_record(&rec)),
        None => not_found(addr), // 等待期间被并发删掉了
    }
}

/// `hc rm [--json] <addr>`。
fn cmd_rm(dir: &Path, args: &[&str]) {
    let Some(addr) = positional(args) else {
        fail_json("invalid_params", "usage: hc rm [--json] <address>", "", 1);
    };
    let _guard = lock_state(dir);
    let mut state = read_state(dir);
    match state.get(addr).cloned() {
        None => not_found(addr),
        Some(rec) if rec["state"] == "live" => fail_json(
            "live",
            &format!("terminal \"{addr}\" is live; kill it first: hc kill {addr}"),
            "",
            9,
        ),
        Some(_) => {
            state.remove(addr);
            write_state(dir, &state);
            append_event(dir, "removed", addr, json!({}));
            print_json(&json!({"removed": addr}));
        }
    }
}

/// `hc ls [--all] [--json] [--label k=v]…`。
fn cmd_ls(dir: &Path, args: &[&str]) {
    let mut all = false;
    let mut filters: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--all" => all = true,
            "--json" | "--" => {}
            "--label" => {
                let Some(value) = args.get(i + 1) else {
                    fail_json(
                        "invalid_params",
                        "--label needs a value",
                        "pass labels as --label key=value",
                        1,
                    );
                };
                match value.split_once('=') {
                    Some((key, val)) => filters.push((key.to_owned(), val.to_owned())),
                    None => fail_json(
                        "invalid_params",
                        &format!("label \"{value}\" is not k=v"),
                        "",
                        1,
                    ),
                }
                i += 1;
            }
            other if other.starts_with("--label=") => match other
                .split_once('=')
                .and_then(|(_, rest)| rest.split_once('='))
            {
                Some((key, val)) => filters.push((key.to_owned(), val.to_owned())),
                None => fail_json(
                    "invalid_params",
                    &format!("label \"{other}\" is not k=v"),
                    "",
                    1,
                ),
            },
            other if other.starts_with('-') => {} // 透传
            _ => {}                               // hc ls 没有位置参数
        }
        i += 1;
    }
    // 地址升序；同一个数字前缀下按字符串排就够了（测试顶多造几十条）。
    let mut records: Vec<Value> = read_state(dir)
        .into_values()
        .filter(|rec| {
            filters
                .iter()
                .all(|(key, val)| rec["labels"][key.as_str()].as_str() == Some(val.as_str()))
        })
        .collect();
    records.sort_by_key(|rec| {
        rec["address"]
            .as_str()
            .and_then(|addr| addr.strip_prefix('t'))
            .and_then(|rest| rest.parse::<u64>().ok())
            .unwrap_or(u64::MAX)
    });
    let hidden = if all {
        0
    } else {
        records.iter().filter(|rec| rec["state"] != "live").count()
    };
    if !all {
        records.retain(|rec| rec["state"] == "live");
    }
    let terminals: Vec<Value> = records
        .iter()
        .map(|rec| trimmed_record(rec, false))
        .collect();
    print_json(&json!({"terminals": terminals, "hidden_finished": hidden}));
}

/// `hc events [--json] [--terminal <t>] [--label k=v]…`：先打一行快照
/// （订阅那一刻的完整终端记录，带 `labels`），之后流式推送事实变化——
/// 真 `hc` 的形状：通知一行一个 `{"jsonrpc","method":"event","params"}`
/// 信封，`params` 就是 events.jsonl 里那条裸事实。
fn cmd_events(dir: &Path, args: &[&str]) {
    // 过滤器：--terminal 精确匹配地址，--label 全部命中。事件透传只按
    // terminal 筛（插件只用 --terminal，真实 hc 的订阅集合也是订阅时定
    // 死的），--label 只裁快照。
    let mut want_terminal: Option<String> = None;
    let mut want_labels: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--json" | "--" => {} // 固定开关，收下不做事
            "--terminal" => {
                let Some(value) = args.get(i + 1).copied() else {
                    fail_json("invalid_params", "--terminal needs a value", "", 1);
                };
                want_terminal = Some(value.to_owned());
                i += 1;
            }
            other if other.starts_with("--terminal=") => {
                want_terminal = Some(other.trim_start_matches("--terminal=").to_owned());
            }
            "--label" => {
                let Some(value) = args.get(i + 1).copied() else {
                    fail_json(
                        "invalid_params",
                        "--label needs a value",
                        "pass labels as --label key=value",
                        1,
                    );
                };
                match value.split_once('=') {
                    Some((key, val)) => want_labels.push((key.to_owned(), val.to_owned())),
                    None => fail_json(
                        "invalid_params",
                        &format!("label \"{value}\" is not k=v"),
                        "",
                        1,
                    ),
                }
                i += 1;
            }
            other if other.starts_with("--label=") => match other
                .split_once('=')
                .and_then(|(_, rest)| rest.split_once('='))
            {
                Some((key, val)) => want_labels.push((key.to_owned(), val.to_owned())),
                None => fail_json(
                    "invalid_params",
                    &format!("label \"{other}\" is not k=v"),
                    "",
                    1,
                ),
            },
            _ => {} // 不认识的开关和多余位置参数都放行
        }
        i += 1;
    }
    // 快照：持锁读状态和事件流水，两边的分界线一致——事件都在锁里追加，
    // seq ≤ N 的事实此刻必然已全部落盘且字节都在 offset 之前；锁一放，
    // 后续追加（seq > N）只会落在 offset 之后。快照里的记录、seq 和读
    // 事件用的偏移量不会错位。
    let (snapshot, mut offset) = {
        let _guard = lock_state(dir);
        if !dir.join("state.json").exists() {
            std::process::exit(0); // 测试已经收摊
        }
        let state = read_state(dir);
        let terminals: Vec<Value> = state
            .values()
            .filter(|rec| {
                want_terminal
                    .as_deref()
                    .is_none_or(|addr| rec["address"].as_str() == Some(addr))
            })
            .filter(|rec| {
                want_labels
                    .iter()
                    .all(|(key, val)| rec["labels"][key.as_str()].as_str() == Some(val.as_str()))
            })
            .map(full_record)
            .collect();
        let snapshot = json!({"seq": events_seq(dir), "terminals": terminals});
        let offset = events_len(dir);
        (snapshot, offset)
    };
    let snapshot_seq = snapshot["seq"].as_u64().unwrap_or(0);
    // 快照打出去立刻冲；对端没了（写失败）就悄悄收场，退出 0。
    if !emit_line(&snapshot.to_string()) {
        std::process::exit(0);
    }
    // 控制文件 drop-events：存在就说明测试要掐断事件流，新起的进程打完
    // 快照也退出 1（模拟 hc events 崩掉或 core 断开，供任务 12 测重连）。
    if dir.join("drop-events").exists() {
        std::process::exit(1);
    }
    // 流式推送：每 40ms 看一眼 events.jsonl 的新增行，把 seq 比快照新、
    // terminal 命中过滤器的事件包进信封原样转发，写一行冲一行。
    loop {
        thread::sleep(Duration::from_millis(40));
        if dir.join("drop-events").exists() {
            std::process::exit(1); // 被掐了，立刻退场
        }
        if !dir.join("state.json").exists() {
            std::process::exit(0); // 测试已经收摊
        }
        for event in read_new_events(dir, &mut offset) {
            let hit = matches!(event["seq"].as_u64(), Some(seq) if seq > snapshot_seq)
                && want_terminal
                    .as_deref()
                    .is_none_or(|addr| event["terminal"].as_str() == Some(addr));
            if hit
                && !emit_line(
                    &json!({"jsonrpc": "2.0", "method": "event", "params": event}).to_string(),
                )
            {
                std::process::exit(0); // 对端关了
            }
        }
    }
}

// ---------------------------------------------------------------------------
// holder：`fake_hc --hold <addr>`，由 run --bg 脱离拉起。
// ---------------------------------------------------------------------------

fn hold(dir: &Path, addr: &str) {
    if addr.is_empty() {
        return;
    }
    // run 先建记录再拉起 holder，正常记录一定在；留 5 秒余量，等不到就走。
    let record = {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if !dir.join("state.json").exists() {
                return; // 测试已经收摊
            }
            if let Some(rec) = read_state(dir).get(addr).cloned() {
                break rec;
            }
            if Instant::now() >= deadline {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
    };
    let argv: Vec<String> = record["argv"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let cwd = record["cwd"].as_str().unwrap_or(".").to_owned();
    let in_dir = dir.join(format!("in-{addr}"));
    let _ = fs::create_dir_all(&in_dir);
    let Some(first) = argv.first().cloned() else {
        mark_finished(dir, addr, None, false);
        return;
    };
    let mut child = match Command::new(&first)
        .args(&argv[1..])
        .current_dir(&cwd)
        .env("HC_TERMINAL_ID", addr)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        // 命令起不来（cwd 没了之类）：记成 finished，holder 退场。
        Err(_) => {
            mark_finished(dir, addr, None, false);
            return;
        }
    };
    // 子进程号写进记录。
    with_state(dir, |state| {
        if let Some(rec) = state.get_mut(addr) {
            rec["pid"] = json!(child.id());
        }
    });
    // 线程 A：读子进程 stdout，扫 OSC 7501 实时更新状态。
    let stdout = child.stdout.take().expect("stdout 没接上管道");
    let (drained_tx, drained_rx) = channel::<()>();
    let scan_dir = dir.to_owned();
    let scan_addr = addr.to_owned();
    thread::spawn(move || scan_osc(stdout, scan_dir, scan_addr, drained_tx));
    // 线程 B：每 30ms 扫消息目录，把文件内容写进子进程 stdin。
    let stdin = child.stdin.take().expect("stdin 没接上管道");
    let pump_dir = dir.to_owned();
    let pump_in = in_dir;
    thread::spawn(move || pump_messages(pump_dir, pump_in, stdin));
    // 主循环：盯子进程退出，顺带每轮看一眼 state.json 还在不在（测试收摊
    // 就杀子进程走人，免得留孤儿）。
    let status = loop {
        if !dir.join("state.json").exists() {
            let _ = child.kill();
            let _ = child.wait();
            std::process::exit(0);
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    let Some(status) = status else {
        std::process::exit(0);
    };
    // 等 stdout 线程把子进程退出前的尾巴（最后一条 OSC）吃完。
    let _ = drained_rx.recv_timeout(Duration::from_secs(1));
    let killed = read_state(dir)
        .get(addr)
        .and_then(|rec| rec["kill_requested"].as_bool())
        .unwrap_or(false);
    mark_finished(dir, addr, Some(&status), killed);
}

/// 把一条记录写成 finished 并追加 finished 事件。只能在 state.lock 的临界
/// 区里调（`with_state` 的闭包里）。
fn finish_in_place(
    dir: &Path,
    state: &mut State,
    addr: &str,
    status: Option<&std::process::ExitStatus>,
    killed: bool,
) {
    let Some(rec) = state.get_mut(addr) else {
        return;
    };
    if rec["state"] == "finished" {
        return; // 已经有人收尾了
    }
    // turn 在离开 working 时 +1（照 herdr-core：clear/exit 也算离开）。
    if rec["status"]["state"] == "working" {
        rec["turn"] = json!(rec["turn"].as_u64().unwrap_or(0) + 1);
    }
    let (exit_code, signal) = match status {
        Some(status) => (status.code(), status.signal()),
        None => (None, None),
    };
    let reason = if killed { "killed" } else { "exited" };
    let finished_ms = now_ms();
    rec["state"] = json!("finished");
    rec["exit_code"] = json!(exit_code);
    rec["signal"] = json!(signal);
    rec["reason"] = json!(reason);
    rec["finished_ms"] = json!(finished_ms);
    append_event(
        dir,
        "finished",
        addr,
        json!({"reason": reason, "exit_code": exit_code, "signal": signal, "finished_ms": finished_ms}),
    );
}

/// holder 自己收尾（不持锁的入口）。
fn mark_finished(dir: &Path, addr: &str, status: Option<&std::process::ExitStatus>, killed: bool) {
    with_state(dir, |state| {
        finish_in_place(dir, state, addr, status, killed)
    });
}

/// 线程 A：读子进程 stdout，扫 `\x1b]7501;…\x1b\\`（也容忍 `\x07` 结尾），
/// 其余字节丢弃。EOF 之后把缓冲里剩下的也处理完，通知主线程。
fn scan_osc(stdout: impl Read, dir: PathBuf, addr: String, drained: Sender<()>) {
    let mut stdout = stdout;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        consume_osc(&mut buf, &dir, &addr);
    }
    consume_osc(&mut buf, &dir, &addr);
    let _ = drained.send(());
}

/// 从缓冲里抽出所有完整的 OSC 7501 并逐条应用。没有结束符的留到下一块。
fn consume_osc(buf: &mut Vec<u8>, dir: &Path, addr: &str) {
    const START: &[u8] = b"\x1b]7501;";
    loop {
        let Some(start) = find(buf, START) else {
            // 没有起始标记：只留可能被截断的起始字节，其余全丢。
            let keep = buf.len().min(START.len() - 1);
            buf.drain(..buf.len() - keep);
            return;
        };
        if start > 0 {
            buf.drain(..start);
        }
        let Some((rel, len)) = find_terminator(&buf[START.len()..]) else {
            return; // 缺结束符：等下一块
        };
        let body = String::from_utf8_lossy(&buf[START.len()..START.len() + rel]).to_string();
        buf.drain(..START.len() + rel + len);
        apply_status(dir, addr, &body);
    }
}

/// 在字节串里找子串。
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// 找 OSC 结束符：`\x1b\\` 或 `\x07`，回（相对位置, 长度）。
fn find_terminator(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x07 {
            return Some((i, 1));
        }
        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
            return Some((i, 2));
        }
        i += 1;
    }
    None
}

/// 应用一条 OSC 7501 的正文（冒号分隔的键值段）：更新记录的 status/
/// reported/status_ms，离开 working 时 turn +1，追加 status 事件。
fn apply_status(dir: &Path, addr: &str, body: &str) {
    let mut word = None;
    let mut kind = None;
    let mut app = None;
    for segment in body.split(':') {
        if let Some((key, value)) = segment.split_once('=') {
            match key {
                "state" => word = Some(value),
                "kind" => kind = Some(value),
                "app" => app = Some(value),
                _ => {}
            }
        }
    }
    let Some(word) = word else { return };
    with_state(dir, |state| {
        let Some(rec) = state.get_mut(addr) else {
            return;
        };
        let prev = rec["status"]["state"].as_str().map(str::to_owned);
        if prev.as_deref() == Some(word) {
            return; // 状态没变，不算事实变化
        }
        if prev.as_deref() == Some("working") {
            rec["turn"] = json!(rec["turn"].as_u64().unwrap_or(0) + 1);
        }
        rec["reported"] = json!(true);
        rec["status"] = json!({"state": word, "kind": kind, "app": app.unwrap_or("agent")});
        rec["status_ms"] = json!(now_ms());
        append_event(dir, "status", addr, json!({"state": word, "kind": kind}));
    });
}

/// 线程 B：每 30ms 扫消息目录（文件名排序），把每个文件的字节写进子进程
/// stdin（末尾补一个换行，仿终端回车）然后删文件。子进程没了就收摊。
fn pump_messages(dir: PathBuf, in_dir: PathBuf, mut stdin: impl Write) {
    loop {
        if !dir.join("state.json").exists() {
            return;
        }
        let mut paths: Vec<PathBuf> = match fs::read_dir(&in_dir) {
            Ok(entries) => entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| {
                    !path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().ends_with(".tmp"))
                })
                .collect(),
            Err(_) => {
                thread::sleep(Duration::from_millis(30));
                continue;
            }
        };
        paths.sort();
        for path in paths {
            let Ok(bytes) = fs::read(&path) else {
                continue; // 半截文件（发送方还在写）：留到下一轮
            };
            let ok = stdin.write_all(&bytes).is_ok()
                && stdin.write_all(b"\n").is_ok()
                && stdin.flush().is_ok();
            let _ = fs::remove_file(&path);
            if !ok {
                return; // 子进程没了，stdin 断了
            }
        }
        thread::sleep(Duration::from_millis(30));
    }
}

// ---------------------------------------------------------------------------
// 小工具和错误出口。
// ---------------------------------------------------------------------------

/// 从参数里挑第一个位置参数（跳过开关）。
fn positional<'a>(args: &[&'a str]) -> Option<&'a str> {
    args.iter()
        .copied()
        .find(|arg| !arg.starts_with('-') && *arg != "--")
}

/// hc 规则的名字校验：1–32 个 `a-z0-9-_.`、字母或数字开头、不长得像
/// 终端号。
fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .chars()
            .all(|ch| matches!(ch, 'a'..='z' | '0'..='9' | '-' | '_' | '.'))
        && name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
        && !looks_like_address(name)
}

/// 长得像终端号：`t` 加一位 1–9，后面全是 herdr 终端号的字母表
/// `0-9bcdfghjkmnpqrstvwxyz`（和 src/name.rs 里的同一套）。
fn looks_like_address(name: &str) -> bool {
    let mut chars = name.chars();
    if chars.next() != Some('t') || !matches!(chars.next(), Some('1'..='9')) {
        return false;
    }
    chars.all(|ch| matches!(ch, '0'..='9' | 'b'..='d' | 'f'..='h' | 'j'..='k' | 'm'..='n' | 'p'..='t' | 'v'..='z'))
}

/// 读一个毫秒数环境变量，读不懂就当缺省。
fn env_ms(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(default)
}

/// 现在的毫秒时间戳。
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|at| at.as_millis() as u64)
        .unwrap_or(0)
}

/// 打一行 JSON 到 stdout（写失败只当对端没了，不炸）。
fn print_json(value: &Value) {
    let _ = std::io::stdout().write_all(format!("{value}\n").as_bytes());
}

/// 往 stdout 写一行并立刻冲出去（events 的订阅者靠一行一行读 stdout 过
/// 日子，不冲它就憋着）；对端没了（写失败）回 false，调用方按约定退场。
fn emit_line(line: &str) -> bool {
    let mut stdout = std::io::stdout();
    stdout.write_all(line.as_bytes()).is_ok()
        && stdout.write_all(b"\n").is_ok()
        && stdout.flush().is_ok()
}

/// 按 hc 的错误约定往 stderr 打一行 `{"error":{…}}` 并退出。
fn fail_json(kind: &str, message: &str, hint: &str, code: i32) -> ! {
    let body = json!({"error": {"kind": kind, "message": message, "hint": hint}});
    let _ = std::io::stderr().write_all(format!("{body}\n").as_bytes());
    std::process::exit(code);
}

/// not_found：退出码 3。
fn not_found(addr: &str) -> ! {
    fail_json(
        "not_found",
        &format!("no terminal \"{addr}\""),
        "see `hc ls --all`",
        3,
    );
}

/// usage 错误：退出码 2。
fn die_usage(message: &str) -> ! {
    fail_json("usage", message, "see `hc --help`", 2);
}
