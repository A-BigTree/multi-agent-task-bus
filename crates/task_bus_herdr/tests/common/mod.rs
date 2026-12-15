//! 端到端测试的夹具：一个能跟 `tbus-plugin-herdr` 进程对话的 [`Plugin`]，
//! 外加 [`wait_until`]。插件跑在只有 `PATH`、`HOME`（临时目录）加测试
//! 自带变量的干净环境里，stdin/stdout 都接管道。

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tempfile::TempDir;

/// 一个插件进程：写入端、读线程送来的通道、下一个 id，外加等通知时
/// 顺手收下的回答（按 `id` 存着，下次 [`Plugin::reply`] 先查存货）。
// 只在 plugin 测试目标里直接开插件进程；e2e 目标全走 `tbus`，用不到这些，
// 按夹具的同一做法压住告警。
#[allow(dead_code)]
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

#[allow(dead_code)]
impl Plugin {
    /// 运行 `tbus-plugin-herdr`：环境只有 `PATH`、`HOME`（临时目录）加上
    /// 传入的 `env`；stdin、stdout 接管道，stderr 原样透传（日志直接
    /// 落在测试输出里）。stdout 交给一个读线程，逐行解成 JSON 丢进通道。
    pub fn spawn(env: &BTreeMap<String, String>) -> Plugin {
        let home = TempDir::new().expect("建临时 HOME");
        let mut command = Command::new(env!("CARGO_BIN_EXE_tbus-plugin-herdr"));
        command
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", home.path())
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = command.spawn().expect("跑不起来 tbus-plugin-herdr");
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
    /// `pending`、收到的通知存进 `notifications`（握手的 register 横幅
    /// 除外，直接丢），都不是这条的菜。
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
                Ok(value) if value.get("method").is_some() => {
                    // register 是握手的横幅：插件回完 hello 紧跟一条。等回答
                    // 的路上撞见就丢掉不囤——想看它的测试（握手那条）在
                    // hello 之后立刻等通知，拿得到；囤进存货反而会顶在后面
                    // 真正要等的 gone 前面，把等通知的测试全带歪。
                    if value["method"] != "register" {
                        self.notifications.push(value);
                    }
                }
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
// real_hc 目标带了自己的 20 秒上限变体（真 hc 慢），这个函数在那个目标
// 里没人调——按夹具的做法压住告警。
#[allow(dead_code)]
pub fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("等不到：{what}");
}

// ---------------------------------------------------------------------------
// 测试夹具 Fixture：临时目录 + 环境，驱动「真插件 → 假 hc → fake_agent」
// 这条链。
// ---------------------------------------------------------------------------

/// workspace 的 `tbus` 可执行文件（和 `tbus-plugin-herdr` 同目录的产物）。
pub fn tbus_exe() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_tbus-plugin-herdr"))
        .parent()
        .expect("CARGO_BIN_EXE_tbus-plugin-herdr 没带目录")
        .join("tbus");
    if !path.exists() {
        panic!("找不到 bus：请用 cargo test --workspace 跑（它会把 workspace 的 bin 都编出来）");
    }
    path
}

/// herdr 插件设置的那段 TOML 文本：`command` 原样照抄给的插件程序，
/// `detect = "HC_TERMINAL_ID"`、`hc = "hc"`、`ready_timeout = 5`、八个种类
/// 齐备（kind 名是测试引用的名字，模式名的映射只在这里）、`params.start =
/// ["--no-notify"]`；`extra_bus_toml` 原样接在末尾。真实 `hc` 的测试
/// （tests/real_hc.rs）也用这一份——两组测试比的是同一种配置。
pub fn herdr_config_text(plugin_command: &str, agent_dir: &str, extra_bus_toml: &str) -> String {
    // TOML 基本字符串和 JSON 字符串用同一套转义，借用 serde_json 生成。
    let quote = |text: &str| serde_json::to_string(text).expect("字符串转不成 TOML 字面量");
    let exe = env!("CARGO_BIN_EXE_fake_agent");
    let kinds = [
        ("master", "master"),
        ("worker", "worker"),
        ("silent", "silent"),
        ("blocked", "blocked"),
        ("deaf", "deaf"),
        ("busy", "busy-then-idle"),
        ("exit_soon", "exit-soon"),
        ("lurk", "lurk"),
    ];
    let mut text = format!(
        "[plugin.herdr-core]\ncommand = [{}]\ndetect = \"HC_TERMINAL_ID\"\nhc = \"hc\"\nready_timeout = 5\n",
        quote(plugin_command)
    );
    for (kind, mode) in kinds {
        text.push_str(&format!(
            "\n[plugin.herdr-core.agent.{kind}]\nsummary = {}\ncommand = [{}, {}, {}]\n",
            quote(&format!("假 Agent：{kind}")),
            quote(exe),
            quote(mode),
            quote(agent_dir),
        ));
    }
    text.push_str("\n[plugin.herdr-core.params]\nstart = [\"--no-notify\"]\n");
    text.push_str(extra_bus_toml);
    text
}

/// e2e 串行闸：整个测试目标共用一把文件锁，[`Fixture::new`] 拿住、夹具
/// 收摊时释放。这些测试全是「拉起一堆进程、按毫秒级余量断言」的活儿
/// （有的旋钮只留几百毫秒余量），并行跑会让机器塞满、余量击穿——一个个
/// 来才稳。
fn serial_lock() -> fs::File {
    let path = std::env::temp_dir().join("task-bus-herdr-e2e-serial.lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("开不了 e2e 串行闸");
    loop {
        match file.try_lock() {
            Ok(()) => return file,
            Err(std::fs::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(5)),
            Err(error) => panic!("e2e 串行闸锁不上：{error}"),
        }
    }
}

/// 一套隔离的测试环境：临时目录里放着 `bin/hc`（软链到假 hc）、假 hc 的
/// 状态目录、fake_agent 的控制目录、`tbus` 的 `TASK_BUS_HOME` 和工作目录；
/// 外加一份子进程们共用的环境。Drop 时停掉 `tbus` 常驻进程、收掉残留的
/// holder 进程。
// 夹具的方法覆盖任务 9–16 的全部需要（计划的预检表钉死的），当前这个
// 测试目标还用不到一批，先压住 dead_code 告警。
#[allow(dead_code)]
pub struct Fixture {
    /// e2e 串行闸：活着就把别的测试挡在门外，Drop 时释放。
    _serial: fs::File,
    /// 临时根目录，Drop 时自然删掉。
    root: TempDir,
    /// `bin/`：`hc` 软链在这里，插在 PATH 最前。
    bin: PathBuf,
    /// 假 hc 的状态目录（`FAKE_HC_DIR`）。
    hc_dir: PathBuf,
    /// fake_agent 的控制目录（tbus.env、inbox 日志、exit-<t> 都在这里）。
    agent_dir: PathBuf,
    /// `tbus` 的根目录（`TASK_BUS_HOME`，套接字在 `run/tbus.sock`）。
    home: PathBuf,
    /// 工作目录（`root_str()` 给 `--cwd` 用）。
    work: PathBuf,
    /// 子进程们共用的环境。
    env: BTreeMap<String, String>,
}

#[allow(dead_code)]
impl Fixture {
    /// 搭一套环境：建目录、软链假 hc、写 tbus.env、拼环境表。
    pub fn new() -> Fixture {
        let root = TempDir::new().expect("建临时根目录");
        let bin = root.path().join("bin");
        let hc_dir = root.path().join("hc");
        let agent_dir = root.path().join("agents");
        let home = root.path().join("home");
        let work = root.path().join("work");
        for dir in [&bin, &hc_dir, &agent_dir, &work] {
            fs::create_dir_all(dir).expect("建不了夹具目录");
        }
        for dir in ["config", "db", "logs", "run"] {
            fs::create_dir_all(home.join(dir)).expect("建不了 TASK_BUS_HOME 的子目录");
        }
        symlink(env!("CARGO_BIN_EXE_fake_hc"), bin.join("hc")).expect("软链不了 bin/hc");
        fs::write(
            agent_dir.join("tbus.env"),
            format!(
                "TBUS_BIN={}\nTASK_BUS_HOME={}\n",
                tbus_exe().display(),
                home.display()
            ),
        )
        .expect("写不了 tbus.env");
        let env = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!(
                    "{}:{}",
                    bin.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            ),
            ("HOME".to_owned(), home.display().to_string()),
            ("TASK_BUS_HOME".to_owned(), home.display().to_string()),
            ("FAKE_HC_DIR".to_owned(), hc_dir.display().to_string()),
            ("TBUS_BIN".to_owned(), tbus_exe().display().to_string()),
            ("BUS_HERDR_POLL_MS".to_owned(), "50".to_owned()),
            ("FAKE_HC_STARTED_MS".to_owned(), "400".to_owned()),
        ]);
        Fixture {
            _serial: serial_lock(),
            root,
            bin,
            hc_dir,
            agent_dir,
            home,
            work,
            env,
        }
    }

    /// `bin/hc` 的绝对路径（假 hc 的软链）。
    pub fn hc_bin(&self) -> PathBuf {
        self.bin.join("hc")
    }

    /// 假 hc 的状态目录（`FAKE_HC_DIR`）。
    pub fn hc_dir(&self) -> &Path {
        &self.hc_dir
    }

    /// 同上，字符串形式。
    pub fn hc_dir_str(&self) -> String {
        self.hc_dir.display().to_string()
    }

    /// 夹具的环境表（给要自己 spawn 子进程的测试用）。
    pub fn hc_env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// fake_agent 的控制目录。
    pub fn agent_dir(&self) -> &Path {
        &self.agent_dir
    }

    /// 同上，字符串形式。
    pub fn agent_dir_str(&self) -> String {
        self.agent_dir.display().to_string()
    }

    /// 工作目录（`<root>/work`），给 `--cwd` 用。
    pub fn root_str(&self) -> String {
        self.work.display().to_string()
    }

    /// 改一个环境变量（要在拉起子进程之前调）。
    pub fn set_env(&mut self, key: &str, value: &str) {
        self.env.insert(key.to_owned(), value.to_owned());
    }

    /// 跑一条假 hc（caller 语义：环境里没有 `HC_TERMINAL_ID` 就不设；需要
    /// 指定 caller 的测试自己 spawn）。
    pub fn hc(&self, args: &[&str]) -> Output {
        Command::new(self.hc_bin())
            .args(args)
            .env_clear()
            .envs(&self.env)
            .output()
            .expect("跑不起来假 hc")
    }

    /// 跑一条假 hc，断言成功并解析 stdout 的 JSON。
    pub fn hc_json(&self, args: &[&str]) -> Value {
        let out = self.hc(args);
        assert!(
            out.status.success(),
            "hc {args:?} 失败了（{}）：{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|error| {
            panic!(
                "hc {args:?} 的 stdout 不是 JSON（{error}）：{}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
    }

    /// 跑一条假 hc，断言失败并解析 stderr 里的 `error` 对象。
    pub fn hc_err(&self, args: &[&str]) -> Value {
        let out = self.hc(args);
        assert!(
            !out.status.success(),
            "hc {args:?} 竟然成功了：{}",
            String::from_utf8_lossy(&out.stdout)
        );
        let parsed: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|error| {
            panic!(
                "hc {args:?} 的 stderr 不是 JSON（{error}）：{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        parsed["error"].clone()
    }

    /// 在夹具环境里拉起一个插件进程。
    pub fn plugin(&self) -> Plugin {
        Plugin::spawn(&self.env)
    }

    /// 同上，环境里再叠几条变量。
    pub fn plugin_with_env(&self, extra: &[(&str, &str)]) -> Plugin {
        let mut env = self.env.clone();
        for (key, value) in extra {
            env.insert((*key).to_owned(), (*value).to_owned());
        }
        Plugin::spawn(&env)
    }

    /// 插件设置 JSON：每个种类 `command` 原样照抄调用给的参数尾部，
    /// `params.start = ["--no-notify"]`。
    pub fn herdr_config_with(&self, kinds: &[(&str, &[&str])]) -> String {
        let mut agent = Map::new();
        for (name, command) in kinds {
            agent.insert(
                (*name).to_owned(),
                json!({"summary": format!("假 Agent：{name}"), "command": command}),
            );
        }
        json!({"hc": "hc", "agent": agent, "params": {"start": ["--no-notify"]}}).to_string()
    }

    /// 只有 `worker` 一个种类的设置。
    pub fn herdr_config_worker(&self) -> String {
        let exe = env!("CARGO_BIN_EXE_fake_agent");
        let dir = self.agent_dir_str();
        self.herdr_config_with(&[("worker", &[exe, "worker", dir.as_str()])])
    }

    /// 八个种类齐备的设置；kind 名到 fake_agent 模式名的映射只在这里。
    pub fn herdr_config_all_modes(&self) -> String {
        let exe = env!("CARGO_BIN_EXE_fake_agent");
        let dir = self.agent_dir_str();
        self.herdr_config_with(&[
            ("master", &[exe, "master", dir.as_str()]),
            ("worker", &[exe, "worker", dir.as_str()]),
            ("silent", &[exe, "silent", dir.as_str()]),
            ("blocked", &[exe, "blocked", dir.as_str()]),
            ("deaf", &[exe, "deaf", dir.as_str()]),
            ("busy", &[exe, "busy-then-idle", dir.as_str()]),
            ("exit_soon", &[exe, "exit-soon", dir.as_str()]),
            ("lurk", &[exe, "lurk", dir.as_str()]),
        ])
    }

    /// 把 herdr-core 插件写进总线的 `config.toml`（`<TASK_BUS_HOME>/config/`）：
    /// `command` 指到本仓库的插件二进制、`detect = "HC_TERMINAL_ID"`、八种
    /// Agent 齐备（kind 名是测试引用的名字，模式名的映射只在这里）、
    /// `params.start = ["--no-notify"]`；`extra_bus_toml` 原样接在文件末尾。
    /// 得在第一次 `tbus` 调用之前调——常驻进程只在启动时读一次配置。
    pub fn write_herdr_config(&self, extra_bus_toml: &str) {
        self.write_herdr_config_with_plugin(
            env!("CARGO_BIN_EXE_tbus-plugin-herdr"),
            extra_bus_toml,
        );
    }

    /// 同上，但插件的 `command` 用调用方给的程序；
    /// [`Fixture::write_herdr_config_recording_pid`] 靠它换成小包装脚本。
    fn write_herdr_config_with_plugin(&self, plugin_command: &str, extra_bus_toml: &str) {
        let text = herdr_config_text(plugin_command, &self.agent_dir_str(), extra_bus_toml);
        fs::write(self.home.join("config").join("config.toml"), text).expect("写不了 config.toml");
    }

    /// 和 [`Fixture::write_herdr_config`]（空尾巴）同一份配置，但插件的
    /// `command` 换成一个先记进程号再 `exec` 插件本体的小包装脚本：脚本写
    /// 进夹具目录、加执行位 0o755，总线每次（重）拉插件都会刷新
    /// `<hc_dir>/plugin.pid`——测试靠它精准杀掉自己那个插件进程，不误伤
    /// 别的进程。
    pub fn write_herdr_config_recording_pid(&self) {
        let wrapper = self.root.path().join("plugin-wrapper.sh");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec '{}' \"$@\"\n",
                self.hc_dir.join("plugin.pid").display(),
                env!("CARGO_BIN_EXE_tbus-plugin-herdr"),
            ),
        )
        .expect("写不了插件包装脚本");
        let mut perms = fs::metadata(&wrapper)
            .expect("刚写好的包装脚本不见了")
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&wrapper, perms).expect("给包装脚本加不了执行位");
        let command = wrapper.display().to_string();
        self.write_herdr_config_with_plugin(&command, "");
    }

    /// 读 `<hc_dir>/plugin.pid`（包装脚本记下的插件进程号）并解析。
    pub fn read_plugin_pid(&self) -> u32 {
        let text = fs::read_to_string(self.hc_dir.join("plugin.pid")).expect("读不了 plugin.pid");
        text.trim().parse().expect("plugin.pid 里不是进程号")
    }

    /// `/bin/kill -9 <pid>`；进程已经没了之类的错误一律忽略。
    pub fn kill_pid(&self, pid: u32) {
        let _ = Command::new("/bin/kill")
            .args(["-9", &pid.to_string()])
            .output();
    }

    /// 直接往 state.json 塞一条外部终端（无 holder、无 pid、labels 空、
    /// notify true、turn 0、parent null、foreground 照 cwd），测 `identify`
    /// 和 `probe` 用。
    pub fn seed_terminal(
        &self,
        addr: &str,
        name: Option<&str>,
        argv: &[&str],
        cwd: &str,
        status: Option<&str>,
        live: bool,
    ) {
        let now = now_ms();
        let record = json!({
            "address": addr,
            "name": name,
            "labels": {},
            "argv": argv,
            "cwd": cwd,
            "state": if live { "live" } else { "finished" },
            "pid": null,
            "exit_code": if live { Value::Null } else { json!(0) },
            "signal": null,
            "reason": if live { Value::Null } else { json!("exited") },
            "created_ms": now,
            "finished_ms": if live { Value::Null } else { json!(now) },
            "status": status.map(|word| json!({"state": word, "kind": null, "app": "agent"})),
            "status_ms": if status.is_some() { json!(now) } else { Value::Null },
            "turn": 0,
            "parent": null,
            "notify": true,
            "foreground": {"cwd": cwd},
            "reported": status.is_some(),
        });
        let _guard = lock_state(&self.hc_dir);
        let mut state = read_state(&self.hc_dir);
        state.insert(addr.to_owned(), record);
        write_state(&self.hc_dir, &state);
    }

    /// 假 hc 的调用流水（`invocations.jsonl` 逐行解析，坏行 panic 带上下文）。
    pub fn invocations(&self) -> Vec<Value> {
        read_jsonl(&self.hc_dir.join("invocations.jsonl"), "invocations.jsonl")
    }

    /// 假 hc 的送达流水（`sent.jsonl` 逐行解析，坏行 panic 带上下文）。
    pub fn sent(&self) -> Vec<Value> {
        read_jsonl(&self.hc_dir.join("sent.jsonl"), "sent.jsonl")
    }

    /// 跑一条 `tbus` 子命令：`HC_TERMINAL_ID` 只在给了终端号时设置。
    pub fn tbus(&self, terminal: Option<&str>, args: &[&str]) -> Output {
        let mut command = Command::new(tbus_exe());
        command.args(args).env_clear().envs(&self.env);
        if let Some(terminal) = terminal {
            command.env("HC_TERMINAL_ID", terminal);
        }
        command.output().expect("跑不起来 bus")
    }

    /// 跑一条 `tbus` 子命令（自动补 `--json`），断言成功并解析 stdout。
    pub fn tbus_json(&self, terminal: Option<&str>, args: &[&str]) -> Value {
        let mut full = args.to_vec();
        full.push("--json");
        let out = self.tbus(terminal, &full);
        assert!(
            out.status.success(),
            "tbus {args:?} 失败了（{}）：{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|error| {
            panic!(
                "tbus {args:?} 的 stdout 不是 JSON（{error}）：{}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
    }

    /// 跑一条 `tbus` 子命令，断言失败，回退出码和 stderr 里的 `error` 对象。
    pub fn tbus_err(&self, terminal: Option<&str>, args: &[&str]) -> (i32, Value) {
        let out = self.tbus(terminal, args);
        assert!(
            !out.status.success(),
            "tbus {args:?} 竟然成功了：{}",
            String::from_utf8_lossy(&out.stdout)
        );
        let parsed: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|error| {
            panic!(
                "tbus {args:?} 的 stderr 不是 JSON（{error}）：{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap_or(-1), parsed["error"].clone())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // 先停 bus 常驻进程（没有就直接成功），等套接字消失。
        let _ = self.tbus(None, &["server", "stop"]);
        let sock = self.home.join("run").join("tbus.sock");
        let deadline = Instant::now() + Duration::from_secs(5);
        while sock.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        // 再收掉 state.json 里残留的 holder（只杀 holder_pid，绝不碰
        // seed_terminal 塞的 pid 字段）。
        if let Ok(state) = fs::read_to_string(self.hc_dir.join("state.json"))
            && let Ok(Value::Object(records)) = serde_json::from_str::<Value>(&state)
        {
            for record in records.values() {
                if let Some(pid) = record.get("holder_pid").and_then(Value::as_u64) {
                    let _ = Command::new("/bin/kill")
                        .args(["-KILL", &pid.to_string()])
                        .output();
                }
            }
        }
    }
}

// 同上：这些影子实现在部分测试目标里暂时没人调，压住告警。
/// 和假 hc 同一套进程间锁：`state.lock` 上的排它文件锁，等锁循环重试。
/// 返回的 `File` 活多久锁就活多久。
#[allow(dead_code)]
fn lock_state(dir: &Path) -> fs::File {
    let file = fs::OpenOptions::new()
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

/// 读 state.json（夹具侧的影子实现，和假 hc 的同一套约定）。
#[allow(dead_code)]
fn read_state(dir: &Path) -> Map<String, Value> {
    fs::read_to_string(dir.join("state.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// 原子写 state.json（夹具侧的影子实现）。
#[allow(dead_code)]
fn write_state(dir: &Path, state: &Map<String, Value>) {
    let tmp = dir.join("state.json.tmp");
    let text = serde_json::to_string(state).expect("state 序列化不了");
    fs::write(&tmp, text).expect("state.json.tmp 写不了");
    fs::rename(&tmp, dir.join("state.json")).expect("state.json 换不了名");
}

/// 逐行解析一个 jsonl 文件；坏行 panic 带上下文（空行跳过，非对象行也
/// 容忍——领不到任务时 fake_agent 会记 `null` 行）。
#[allow(dead_code)]
fn read_jsonl(path: &Path, what: &str) -> Vec<Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .enumerate()
        .map(|(i, line)| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("{what} 第 {} 行读不懂（{error}）：{line}", i + 1))
        })
        .collect()
}

/// 现在的毫秒时间戳（夹具侧）。
#[allow(dead_code)]
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|at| at.as_millis() as u64)
        .unwrap_or(0)
}
