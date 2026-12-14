//! 端到端测试的夹具：一个能跟 `bus-plugin-herdr` 进程对话的 [`Plugin`]，
//! 外加 [`wait_until`]。插件跑在只有 `PATH`、`HOME`（临时目录）加测试
//! 自带变量的干净环境里，stdin/stdout 都接管道。

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

/// 一个插件进程：写入端、读线程送来的通道、下一个 id，外加等通知时
/// 顺手收下的回答（按 `id` 存着，下次 [`Plugin::reply`] 先查存货）。
pub struct Plugin {
    /// 插件的 `HOME` 指到的临时目录；留着别删，进程可能还要写文件。
    _home: TempDir,
    /// 子进程本体，`Drop` 里负责收摊。
    child: Child,
    /// 往插件标准输入的写入端；`None` 表示已经关掉（插件会看到 EOF）。
    stdin: Option<ChildStdin>,
    /// 读线程逐行解出来的消息：回复和通知都从这里来。
    messages: Receiver<Value>,
    /// 下一个请求用的 id（握手固定用 0，从这里开始计数）。
    next_id: u64,
    /// 等通知时顺手收下的回答，按收到的次序存着。
    pending: Vec<Value>,
    /// 等回答时顺手收下的通知，按收到的次序存着。
    notifications: Vec<Value>,
}

impl Plugin {
    /// 运行 `bus-plugin-herdr`：环境只有 `PATH`、`HOME`（临时目录）加上
    /// 传入的 `env`；stdin、stdout 接管道，stderr 原样透传（日志直接
    /// 落在测试输出里）。stdout 交给一个读线程，逐行解成 JSON 丢进通道。
    pub fn spawn(env: &BTreeMap<String, String>) -> Plugin {
        let home = TempDir::new().expect("建临时 HOME");
        let mut command = Command::new(env!("CARGO_BIN_EXE_bus-plugin-herdr"));
        command
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", home.path())
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = command.spawn().expect("跑不起来 bus-plugin-herdr");
        let stdin = child.stdin.take().expect("stdin 没接上管道");
        let stdout = child.stdout.take().expect("stdout 没接上管道");
        let (sender, receiver) = channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    eprintln!("plugin 测试夹具：丢掉一行读不懂的输出：{line}");
                    continue;
                };
                if sender.send(value).is_err() {
                    break; // 测试已经不要消息了，收摊
                }
            }
        });
        Plugin {
            _home: home,
            child,
            stdin: Some(stdin),
            messages: receiver,
            next_id: 1,
            pending: Vec::new(),
            notifications: Vec::new(),
        }
    }

    /// 发 hello 握手（`config` 是设置原文），等 id 0 的回答。
    /// 之后的请求 id 从 1 起。
    pub fn hello(&mut self, config: &str) -> Result<Value, Value> {
        let config: Value = serde_json::from_str(config).expect("测试的 config 得是合法 JSON");
        let params = json!({
            "protocol": 1,
            "bus": "0.1.0",
            "plugin": "herdr-core",
            "root": "/tmp/task-bus-test",
            "config": config,
        });
        self.send_line(&json!({"id": 0, "method": "hello", "params": params}).to_string());
        self.next_id = 1;
        self.reply(0, Duration::from_secs(5))
            .expect("等不到 hello 的回答")
    }

    /// 发一个请求，等它 id 的回答，最多 5 秒。
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.request(method, params);
        self.reply(id, Duration::from_secs(5))
            .unwrap_or_else(|| panic!("等不到 {method} 的回答"))
    }

    /// 只发一个请求不等回答，返回它的 id。
    pub fn request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send_line(&json!({"id": id, "method": method, "params": params}).to_string());
        id
    }

    /// 等指定 id 的回答，最多 `timeout`；等的过程中收到的别的回答存进
    /// `pending`、收到的通知存进 `notifications`，都不是这条的菜。
    pub fn reply(&mut self, id: u64, timeout: Duration) -> Option<Result<Value, Value>> {
        // 先查存货：等通知时收下的回答可能正好是这条。
        if let Some(index) = self
            .pending
            .iter()
            .position(|reply| reply.get("id").and_then(Value::as_u64) == Some(id))
        {
            return Some(Self::to_result(self.pending.remove(index)));
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match self
                .messages
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(value) if value.get("method").is_some() => self.notifications.push(value),
                Ok(value) => {
                    if value.get("id").and_then(Value::as_u64) == Some(id) {
                        return Some(Self::to_result(value));
                    }
                    self.pending.push(value);
                }
                Err(RecvTimeoutError::Timeout) => break,
                // 读线程收摊（插件退了）也没有回答可等了。
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        None
    }

    /// 等插件的一条通知（带 `method` 的消息），最多 `timeout`；等的过程
    /// 中收到的回答先存进 `pending`，下次 [`Plugin::reply`] 先查存货。
    pub fn notification(&mut self, timeout: Duration) -> Option<Value> {
        // 先查存货：等回答时收下的通知可能正好是这条。
        if !self.notifications.is_empty() {
            return Some(self.notifications.remove(0));
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match self
                .messages
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(value) if value.get("method").is_some() => return Some(value),
                Ok(value) => self.pending.push(value),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        None
    }

    /// 往插件的标准输入写一行。
    pub fn send_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin 已经关了");
        stdin.write_all(line.as_bytes()).expect("stdin 写不进");
        stdin.write_all(b"\n").expect("stdin 的换行写不进");
        stdin.flush().expect("stdin 冲不出去");
    }

    /// 关掉标准输入：插件那头看到 EOF，按协议该退出。
    pub fn close_stdin(&mut self) {
        self.stdin.take();
    }

    /// 插件进程退了吗。
    pub fn exited(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|status| status.is_some())
    }

    /// 回复的信封换 `Ok`/`Err`：带 `ok` 的进 `Ok`，带 `error` 的进 `Err`。
    fn to_result(reply: Value) -> Result<Value, Value> {
        if reply.get("ok").is_some() {
            Ok(reply["ok"].clone())
        } else {
            Err(reply["error"].clone())
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        // 先关标准输入让插件自然退出，最多等 2 秒；没退就杀掉、收走状态。
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !self.exited() {
            thread::sleep(Duration::from_millis(50));
        }
        if !self.exited() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// 最多等 10 秒，条件一直不成立就带上 `what` 失败。
pub fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("等不到：{what}");
}
