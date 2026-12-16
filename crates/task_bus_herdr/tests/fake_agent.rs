//! 假执行 Agent：假 `hc` 和真 `hc` 两组测试共用的执行 Agent 替身。
//!
//! 用法：`fake_agent <模式> <控制目录>`（缺参数立刻退出 0）。启动后先做
//! 模式规定的启动动作（报 OSC 7501 终端状态、按需睡一会儿），然后逐行读
//! 标准输入直到 EOF 就退出 0；worker 一族读到任务通知就去 `tbus` 领任务、
//! 申报结果，读到附注通知就去收附注。
//!
//! 怎么找到 `tbus`：`TBUS_BIN`（缺省 `"tbus"`）和 `TASK_BUS_HOME` 先读环境
//! 变量，没有就读 `<控制目录>/tbus.env`（每行 `KEY=VALUE`）——真 `hc` 拉起
//! 的终端继承的是 core 的登录环境，测试的环境变量到不了它手里，靠这个
//! 文件。两处都没有就按缺省来（`tbus`、不设 `TASK_BUS_HOME`）。
//!
//! 模式（`osc` 列指明报不报 OSC 7501）：
//! - `worker`（报）：可选等 `FAKE_AGENT_BOOT_MS`（缺省 0）后报 `idle`，
//!   正常干活：每行输入记进 `<控制目录>/inbox-<HC_TERMINAL_ID>.log`，任务
//!   通知领任务、附注通知收附注，动作前后切 `working`/`idle`。
//! - `silent`（不报）：其余同 `worker`（验证不上报状态的脚本 Agent）。
//! - `blocked`（报）：报 `blocked`（等人点权限），对输入不作任何响应。
//! - `deaf`（报）：报 `idle`，输入记 inbox 但故意不切 `working`。
//! - `busy-then-idle`（报）：报 `working`，睡 `FAKE_AGENT_BUSY_MS`（缺省
//!   500）毫秒后报 `idle`，之后同 `worker`。
//! - `exit-soon`（不报）：不读输入；`<控制目录>/exit-<HC_TERMINAL_ID>`
//!   文件一出现（或 `FAKE_AGENT_EXIT_MS > 0` 到点）立刻退出 0。
//! - `lurk`（不报）：收到输入什么都不做（测送达后一直没人领）。
//! - `master`（报）：报 `idle` 后静等退出（真 `hc` 测试的隔离主控终端）。

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(mode), Some(dir)) = (args.first().cloned(), args.get(1).cloned()) else {
        std::process::exit(0);
    };
    let dir = PathBuf::from(dir);
    let terminal = std::env::var("HC_TERMINAL_ID").unwrap_or_else(|_| "unknown".to_owned());
    let agent = Agent::new(&mode, &dir, &terminal);
    match mode.as_str() {
        // worker 一族：先把启动上报做完（busy-then-idle 的 working→idle
        // 之间的延迟也算启动动作），再进读循环。
        "worker" | "silent" | "busy-then-idle" => {
            if mode == "busy-then-idle" {
                agent.emit("working", None);
                sleep_ms("FAKE_AGENT_BUSY_MS", 500);
                agent.emit("idle", None);
            } else {
                sleep_ms("FAKE_AGENT_BOOT_MS", 0);
                agent.emit("idle", None);
            }
            agent.work();
        }
        "blocked" => {
            agent.emit("blocked", Some("permission"));
            drain();
        }
        "deaf" => {
            agent.emit("idle", None);
            agent.deaf();
        }
        "exit-soon" => agent.exit_soon(),
        "lurk" | "master" => {
            if mode == "master" {
                agent.emit("idle", None);
            }
            drain();
        }
        other => {
            eprintln!("fake_agent：不认识的模式 {other}");
            std::process::exit(2);
        }
    }
}

/// 替身本体：控制目录、终端身份、`tbus` 的位置，外加要不要报 OSC。
struct Agent {
    /// 控制目录：inbox 日志、claimed.jsonl、notes.jsonl、tbus.env 都在这里。
    dir: PathBuf,
    /// 终端身份：`HC_TERMINAL_ID`，没有就 `unknown`（真 `hc` 下一定有）。
    terminal: String,
    /// 怎么找到 `tbus`。
    bus: Bus,
    /// 报不报 OSC 7501：silent、lurk、exit-soon 不报。
    osc: bool,
}

impl Agent {
    /// 从模式、控制目录和终端身份拼出替身；`tbus` 的位置在这时定死。
    fn new(mode: &str, dir: &Path, terminal: &str) -> Agent {
        Agent {
            dir: dir.to_owned(),
            terminal: terminal.to_owned(),
            bus: Bus::find(dir),
            osc: matches!(
                mode,
                "worker" | "busy-then-idle" | "blocked" | "deaf" | "master"
            ),
        }
    }

    /// worker 一族的读循环：每行输入先记 inbox，再看是不是通知——任务
    /// 通知领任务，附注通知收附注。EOF 就退出（`main` 落到结尾）。
    fn work(&self) {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            self.record_inbox(&line);
            if line.contains("[tbus] 新任务 ") {
                self.claim_and_report();
            } else if line.contains("有新附注")
                && let Some(task) = note_number(&line)
            {
                self.process_notes(&task);
            }
        }
    }

    /// 领任务并申报：`task next` 拿到带 `id` 的任务就把
    /// `{"terminal", "id", "title"}` 记进 claimed.jsonl，再按标题里的
    /// `BLOCK:`/`FAIL:` 前缀报 blocked/failed，否则报 done；没领到
    /// （`null` 或没有 `id`，含解不成的）就把解析结果记一条备查。
    /// 两条路最后都回到 `idle`。
    fn claim_and_report(&self) {
        self.emit("working", None);
        let out = self.bus.run(&["task", "next", "--json"]);
        let value: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
        if value.get("id").is_some() {
            append_line(
                &self.claimed_file(),
                &json!({
                    "terminal": self.terminal,
                    "id": value["id"].clone(),
                    "title": value["title"].clone(),
                })
                .to_string(),
            );
            self.report(&value);
        } else {
            append_line(&self.claimed_file(), &value.to_string());
        }
        self.emit("idle", None);
    }

    /// 按标题前缀申报结果：`BLOCK:` 报 blocked（附注是冒号后的文字），
    /// `FAIL:` 报 failed（结果是冒号后的文字），否则报 done（结果是
    /// `完成:<id>`）。
    fn report(&self, task: &Value) {
        let id = task["id"].as_str().unwrap_or_default();
        let title = task["title"].as_str().unwrap_or_default();
        if let Some((_, note)) = title.split_once("BLOCK:") {
            self.bus.run(&[
                "task",
                "report",
                id,
                "blocked",
                "--note",
                note.trim(),
                "--json",
            ]);
        } else if let Some((_, result)) = title.split_once("FAIL:") {
            self.bus.run(&[
                "task",
                "report",
                id,
                "failed",
                "--result",
                result.trim(),
                "--json",
            ]);
        } else {
            let result = format!("完成:{id}");
            self.bus
                .run(&["task", "report", id, "done", "--result", &result, "--json"]);
        }
    }

    /// 收附注：`task notes` 的 stdout 原样记进 notes.jsonl，报 running 再
    /// 报 done --result "附注已处理"，回到 `idle`。
    fn process_notes(&self, task: &str) {
        self.emit("working", None);
        let out = self.bus.run(&["task", "notes", task, "--json"]);
        append_line(&self.notes_file(), out.trim());
        self.bus.run(&["task", "report", task, "running", "--json"]);
        self.bus.run(&[
            "task",
            "report",
            task,
            "done",
            "--result",
            "附注已处理",
            "--json",
        ]);
        self.emit("idle", None);
    }

    /// deaf 的读循环：只记 inbox，故意不切 `working`（测 `started: false`）。
    fn deaf(&self) {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            self.record_inbox(&line);
        }
    }

    /// exit-soon：不读输入，盯 `<控制目录>/exit-<终端>` 文件，一出现就退；
    /// `FAKE_AGENT_EXIT_MS > 0` 时到点也退。
    fn exit_soon(&self) {
        let wait = env_ms("FAKE_AGENT_EXIT_MS", 0);
        let deadline = (wait > 0).then(|| Instant::now() + Duration::from_millis(wait));
        let file = self.dir.join(format!("exit-{}", self.terminal));
        loop {
            if file.exists() || deadline.is_some_and(|at| Instant::now() >= at) {
                std::process::exit(0);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 报一段 OSC 7501 终端状态并立刻冲出去（序列不带换行，不冲会在
    /// 缓冲里留到退出）；`kind` 用于 blocked 的 `:kind=permission`。
    /// 不该报的模式（`osc` 为 false）一律不报。
    fn emit(&self, state: &str, kind: Option<&str>) {
        if !self.osc {
            return;
        }
        let seq = match kind {
            Some(kind) => format!("\x1b]7501;state={state}:kind={kind}:app=fake_agent\x1b\\"),
            None => format!("\x1b]7501;state={state}:app=fake_agent\x1b\\"),
        };
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(seq.as_bytes());
        let _ = out.flush();
    }

    /// 把一行输入按 JSON 行记进 inbox 日志：`json!` + `to_string` 会把
    /// 引号、换行、emoji 转义干净，断言时再解回来比对。
    fn record_inbox(&self, text: &str) {
        append_line(&self.inbox_file(), &json!({ "text": text }).to_string());
    }

    /// inbox 日志按终端号分开。
    fn inbox_file(&self) -> PathBuf {
        self.dir.join(format!("inbox-{}.log", self.terminal))
    }

    /// 领到的任务记这里。
    fn claimed_file(&self) -> PathBuf {
        self.dir.join("claimed.jsonl")
    }

    /// 收到的附注记这里。
    fn notes_file(&self) -> PathBuf {
        self.dir.join("notes.jsonl")
    }
}

/// 怎么找到 `tbus`：可执行文件路径加可选的 `TASK_BUS_HOME`。
struct Bus {
    /// `tbus` 可执行文件；缺省 `"tbus"`（靠 PATH）。
    bin: String,
    /// 隔离的 `TASK_BUS_HOME`；没有就不设（用调用环境里的）。
    home: Option<String>,
}

impl Bus {
    /// 先读环境变量，没有就读 `<控制目录>/tbus.env`——真 `hc` 拉起的终端
    /// 继承的是 core 的登录环境，测试的环境变量到不了它手里，靠这个文件。
    fn find(dir: &Path) -> Bus {
        let file = read_tbus_env(dir);
        let bin = std::env::var("TBUS_BIN")
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(|| find_env(&file, "TBUS_BIN"))
            .unwrap_or_else(|| "tbus".to_owned());
        let home = std::env::var("TASK_BUS_HOME")
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(|| find_env(&file, "TASK_BUS_HOME"));
        Bus { bin, home }
    }

    /// 跑一条 `tbus` 子命令，回它的 stdout；身份变量（`HC_TERMINAL_ID`）
    /// 随父环境原样继承过去。`tbus` 拉不起来（`TBUS_BIN` 指错、真 `hc` 终端
    /// 的登录环境 PATH 里没有）是预期内的环境状况：记一行日志回空串，
    /// 调用方落进「没领到」的 Null 分支，替身继续活着，不 panic。
    fn run(&self, args: &[&str]) -> String {
        let mut command = Command::new(&self.bin);
        command.args(args);
        if let Some(home) = &self.home {
            command.env("TASK_BUS_HOME", home);
        }
        match command.output() {
            Ok(output) => String::from_utf8_lossy(&output.stdout).to_string(),
            Err(error) => {
                eprintln!("fake_agent：跑不起来 bus（{}）：{error}", self.bin);
                String::new()
            }
        }
    }
}

/// 读 `<控制目录>/tbus.env`：每行 `KEY=VALUE`，空行和 `#` 开头的跳过；
/// 文件不存在就当空表。
fn read_tbus_env(dir: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(dir.join("tbus.env")) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// 在 KEY=VALUE 表里找一个键。
fn find_env(entries: &[(String, String)], key: &str) -> Option<String> {
    entries
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.clone())
}

/// 从一行里抽出「j<数字>」的任务号：从 `[tbus] ` 那里开始找第一个 `j` 后面
/// 跟着的连续数字。通知可能被真实 `hc send` 包进 `<hc from="t3 master">…</hc>`，
/// 所以不假设它在行首。
fn note_number(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let start = line.find("[tbus]").unwrap_or(0);
    for i in start..bytes.len() {
        if bytes[i] == b'j' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            let mut end = i + 1;
            while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                end += 1;
            }
            // 首尾都是 ASCII（j 和数字），切出来不会卡在字符中间。
            return Some(line[i..end].to_owned());
        }
    }
    None
}

/// 读一个毫秒数环境变量，缺省 `default`；读不懂就当缺省。
fn env_ms(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// 睡环境变量给的毫秒数。
fn sleep_ms(name: &str, default: u64) {
    std::thread::sleep(Duration::from_millis(env_ms(name, default)));
}

/// blocked、lurk、master 的读法：读到 EOF 就退出，内容看都不看。
fn drain() {
    for line in std::io::stdin().lock().lines() {
        if line.is_err() {
            break;
        }
    }
}

/// 往一个文件追加一行；测试替身写不进去就直接炸，别装没事。
fn append_line(path: &Path, line: &str) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("状态文件打不开");
    writeln!(file, "{line}").expect("状态文件写不进");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `TBUS_BIN` 指到不存在的路径时不 panic：回空串（调用方落进「没领到」
    /// 的 Null 分支，记一条后回 idle），替身继续活着。
    #[test]
    fn a_missing_bus_binary_returns_empty_output_instead_of_panicking() {
        let bus = Bus {
            bin: "/nonexistent/fake-agent-missing-bus".to_owned(),
            home: None,
        };
        assert_eq!(bus.run(&["task", "next", "--json"]), "");
        // 连跑几次也一样，不会在第一条命令上炸掉读循环。
        assert_eq!(bus.run(&["task", "report", "j1", "done", "--json"]), "");
    }
}
