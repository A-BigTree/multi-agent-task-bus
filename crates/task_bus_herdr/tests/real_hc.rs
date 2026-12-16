//! 用真实 `hc` 的测试：验证假 `hc` 测不出来的东西——`send` 的就绪等待和
//! `started`、`hc get`/`hc ls` 的字段裁剪、按 label 过滤、`run` 的挂靠和
//! 通知行为（设计第 16 节）。默认套件（plugin/e2e）走假 `hc`，这组只在
//! 只读探活发现本机当前会话的 core 正在运行时才跑；CI 没装 `hc`，自动跳过。
//!
//! 红线（计划 Global Constraints 第 8 条，不可协商，守卫和测试都受约束）：
//! - **绝不自动启动 core**：`hc` 的每条命令连不上 socket 都会顺手把 core
//!   拉起来，所以绝不借 `hc` 命令问 core 在不在——只按 hc 自己的路径规则
//!   凑出候选 socket 逐个 [`UnixStream::connect`]，一个都连不上就跳过。
//!   每条子进程的环境都钉上 `HC_SOCKET`＝探活连通的那个 socket，杜绝任何
//!   一条 `hc` 命令在测试中途走「连不上就拉起」的路。
//! - **只动自建、带 `task-bus=` label 的终端**：隔离主控用 `hc run --bg
//!   --json --no-parent --no-notify --label task-bus=test-master-<pid>-<seq>
//!   -- …` 自建，插件建的 worker 全挂它之下；`hc get`/`kill`/`rm` 只对
//!   [`RealHc::track`] 登记过的地址；绝不跑不带 `--label` 的 `hc ls`。
//! - **不继承开发机 shell 的 `HC_TERMINAL_ID`**：构造时从测试进程环境清掉，
//!   守卫自己的 `hc` 调用不带这个变量（守卫只当旁观者），`tbus` 调用的身份
//!   一律显式设成隔离主控。
//! - **绝不停也不重启 core**：没有 `hc server stop/restart`（`tbus server
//!   stop` 停的是测试自己的总线常驻进程，两码事）。
//! - **零 LLM 费用**：Agent 全部由 `fake_agent` 扮演（真 OSC 7501），配置
//!   里没有任何真实 Agent 命令。唯一的例外是文件末尾 `#[ignore]` 的真实
//!   Agent 冒烟：须人同意、设了 `TASK_BUS_SMOKE_AGENT_CMD` 才会跑。
//! - **清理走 RAII**：[`RealHc::drop`] 先停测试隔离的 `tbus`，再只对登记的
//!   地址逐个 `hc kill` + `hc rm`（已不存在的忽略）；测试失败也照清。

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{herdr_config_text, tbus_exe};
use serde_json::Value;
use tempfile::TempDir;

/// 串行闸：三个测试共用一把进程内互斥锁。测试进程的环境（构造时要清掉
/// 开发机 shell 的 `HC_TERMINAL_ID`）和真实 core 都是全局的，并行跑会互相
/// 踩——一个个来才稳。锁被中毒（前一个测试 panic）也不传染：直接拿内件，
/// 让后面的测试照跑照清。
static SERIES: Mutex<()> = Mutex::new(());

/// 本进程里第几个隔离主控：label 的去重序号。
static MASTER_SEQ: AtomicU64 = AtomicU64::new(0);

/// 一套隔离的测试环境外加真实 `hc` 的入口：临时目录里放着 `tbus` 的
/// `TASK_BUS_HOME`、fake_agent 的控制目录和工作目录；`tbus`/插件/守卫自己
/// 的 `hc` 全走同一份显式环境（`HC_SOCKET` 钉死探活连通的 socket）。收摊
/// （[`RealHc::drop`]）停掉测试隔离的 `tbus`，只清理自己登记的自建终端。
struct RealHc {
    /// 串行闸：活着就把本目标的别的测试挡在门外，Drop 时释放。
    _serial: MutexGuard<'static, ()>,
    /// 临时根目录，Drop 时自然删掉。
    _root: TempDir,
    /// `tbus` 的根目录（`TASK_BUS_HOME`，套接字在 `run/tbus.sock`）。
    home: PathBuf,
    /// fake_agent 的控制目录（tbus.env、exit-<终端> 都在这里）。
    agent_dir: PathBuf,
    /// 工作目录（[`RealHc::root_str`] 给 `--cwd` 用）。
    work: PathBuf,
    /// 真实 `hc` 的绝对路径。
    hc: PathBuf,
    /// 子进程共用的环境（`tbus`、插件、守卫自己的 `hc` 全用这份；里面没有
    /// `HC_TERMINAL_ID`——`tbus` 的身份由 [`RealHc::tbus_raw`] 显式设置）。
    env: BTreeMap<String, String>,
    /// 隔离主控终端的地址（`tbus` 调用的身份；插件建出的 worker 全挂它下）。
    master: String,
    /// 本测试自建的终端地址：Drop 只清理这里登记的，绝不扫全量。
    tracked: Vec<String>,
}

impl RealHc {
    /// 探活通过才进：设了 `TASK_BUS_SKIP_REAL_HC=1`、PATH 上没有 `hc`、
    /// `hc --version` 跑不起来、或候选 socket 一个都连不上（core 没在跑），
    /// 都打印跳过并回 `None`（测试体 `let Some(..) else { return }` 放行）。
    /// 探活只读不写：绝不借 `hc` 命令问 core 在不在。
    pub fn try_enter() -> Option<RealHc> {
        Self::try_enter_with("")
    }

    /// 同 [`RealHc::try_enter`]，但 `extra_config` 原样接在 config.toml 的
    /// 末尾：真实 Agent 的冒烟测试靠它把 `TASK_BUS_SMOKE_AGENT_CMD` 那个
    /// 种类加进配置。
    pub fn try_enter_with(extra_config: &str) -> Option<RealHc> {
        let _serial = SERIES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if std::env::var("TASK_BUS_SKIP_REAL_HC").as_deref() == Ok("1") {
            println!("real_hc：TASK_BUS_SKIP_REAL_HC=1，按要求跳过");
            return None;
        }
        let Some(hc) = find_hc() else {
            println!("real_hc：PATH 上找不到 hc，跳过");
            return None;
        };
        // `hc --version` 是本地命令（不连 core）：跑不起来说明这副 hc 用不了。
        let version = Command::new(&hc)
            .arg("--version")
            .env_clear()
            .output()
            .expect("跑不起来 hc --version");
        if !version.status.success() {
            println!("real_hc：hc --version 失败（{}），跳过", version.status);
            return None;
        }
        let Some(socket) = probe_socket() else {
            println!(
                "real_hc：候选 socket 一个都连不上，判定当前会话的 core 没在跑，跳过（绝不自动启动）"
            );
            return None;
        };
        println!(
            "real_hc：探活命中 {}（hc = {}），core 在跑，进",
            socket.display(),
            hc.display()
        );
        Some(RealHc::enter(_serial, hc, socket, extra_config))
    }

    /// 探活已过：搭隔离环境、自建带 `task-bus=` label 的隔离主控终端、等它
    /// 活着。环境搭不起来就 panic——探活已过还搭不起来是真实的问题，该
    /// 响亮地红；主控一建出来就登记，之后任何一步 panic，Drop 照样清干净。
    fn enter(
        serial: MutexGuard<'static, ()>,
        hc: PathBuf,
        socket: PathBuf,
        extra_config: &str,
    ) -> RealHc {
        // 红线：不继承开发机 shell 的 HC_TERMINAL_ID。守卫的三个测试被
        // `_serial` 串成一前一后，此刻没有别的研究这个进程环境的线程。
        unsafe { std::env::remove_var("HC_TERMINAL_ID") };
        let root = TempDir::new().expect("建不了临时根目录");
        let home = root.path().join("home");
        let agent_dir = root.path().join("agents");
        let work = root.path().join("work");
        let xdg_state = root.path().join("xdg-state");
        let xdg_runtime = root.path().join("xdg-runtime");
        for dir in [&home, &agent_dir, &work, &xdg_state, &xdg_runtime] {
            fs::create_dir_all(dir).expect("建不了夹具目录");
        }
        for dir in ["config", "db", "logs", "run"] {
            fs::create_dir_all(home.join(dir)).expect("建不了 TASK_BUS_HOME 的子目录");
        }
        // 真 hc 拉起的终端继承的是 core 的登录环境，测试的环境变量到不了它
        // 手里：fake_agent 靠这个文件找到测试隔离的 `tbus`，绝不碰用户默认的
        // ~/.task-bus。
        fs::write(
            agent_dir.join("tbus.env"),
            format!(
                "TBUS_BIN={}\nTASK_BUS_HOME={}\n",
                tbus_exe().display(),
                home.display()
            ),
        )
        .expect("写不了 tbus.env");
        // 插件配置和默认套件同一种（common 的种类表）：command 指到真插件、
        // hc = "hc" 走真 hc、detect = "HC_TERMINAL_ID"、ready_timeout = 5、
        // params.start = ["--no-notify"]；冒烟测试的 `extra_config` 原样接在
        // 末尾（多出一个真命令的种类）。
        let config = herdr_config_text(
            env!("CARGO_BIN_EXE_tbus-plugin-herdr"),
            &agent_dir.display().to_string(),
            extra_config,
        );
        fs::write(home.join("config").join("config.toml"), config).expect("写不了 config.toml");
        // 子进程共用环境：hc 的目录插在 PATH 最前（配置里 hc = "hc" 必须解到
        // 真 hc）；HC_SOCKET 钉死探活连通的 socket；HOME 和 XDG 落在临时
        // 目录——真 hc 客户端带着 HC_SOCKET 直连现 core，万一哪个组件要写
        // 状态，也写不进开发机的真实目录。
        let env = BTreeMap::from([
            (
                "PATH".to_owned(),
                format!(
                    "{}:{}",
                    hc.parent().expect("hc 的路径没带目录").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            ),
            ("HOME".to_owned(), home.display().to_string()),
            ("TASK_BUS_HOME".to_owned(), home.display().to_string()),
            ("HC_SOCKET".to_owned(), socket.display().to_string()),
            ("XDG_STATE_HOME".to_owned(), xdg_state.display().to_string()),
            (
                "XDG_RUNTIME_DIR".to_owned(),
                xdg_runtime.display().to_string(),
            ),
        ]);
        let mut guard = RealHc {
            _serial: serial,
            _root: root,
            home,
            agent_dir,
            work,
            hc,
            env,
            master: String::new(),
            tracked: Vec::new(),
        };
        // 自建隔离主控（红线 3 的原文命令行）：--no-parent --no-notify，挂
        // task-bus=test-master-<pid>-<seq>，跑 fake_agent master。
        let seq = MASTER_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let label = format!("task-bus=test-master-{}-{seq}", std::process::id());
        let out = Command::new(&guard.hc)
            .args([
                "run",
                "--bg",
                "--json",
                "--no-parent",
                "--no-notify",
                "--label",
            ])
            .arg(&label)
            .args(["--cwd"])
            .arg(guard.root_str())
            .arg("--")
            .arg(env!("CARGO_BIN_EXE_fake_agent"))
            .arg("master")
            .arg(guard.agent_dir().display().to_string())
            .env_clear()
            .envs(&guard.env)
            .output()
            .expect("跑不起来真实 hc run");
        assert!(
            out.status.success(),
            "自建隔离主控失败了（{}）：{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        let value: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|error| panic!("hc run 的 stdout 不是 JSON（{error}）"));
        let master = value["address"]
            .as_str()
            .expect("hc run --bg --json 的输出里没有 address")
            .to_owned();
        println!("real_hc：自建隔离主控 {master}（label {label}）");
        guard.master = master.clone();
        guard.tracked.push(master.clone());
        // 等主控活着（真 hc 慢，20 秒上限）：identify 一上来就要查它。
        wait_until("自建隔离主控活着", || {
            guard.hc_json(&["get", "--json", &master])["state"] == "live"
        });
        guard
    }

    /// 跑一条真实 `hc`：显式环境（没有 `HC_TERMINAL_ID`——守卫只当旁观者，
    /// 身份不冒充任何终端）。
    fn hc_raw<S: AsRef<str>>(&self, args: &[S]) -> Output {
        Command::new(&self.hc)
            .args(args.iter().map(AsRef::as_ref))
            .env_clear()
            .envs(&self.env)
            .output()
            .expect("跑不起来真实 hc")
    }

    /// 跑一条 `tbus` 子命令：身份是隔离主控（`HC_TERMINAL_ID`＝master），
    /// 握手带着它走，插件建的 worker 因此全挂在主控之下。
    fn tbus_raw<S: AsRef<str>>(&self, args: &[S]) -> Output {
        Command::new(tbus_exe())
            .args(args.iter().map(AsRef::as_ref))
            .env_clear()
            .envs(&self.env)
            .env("HC_TERMINAL_ID", &self.master)
            .output()
            .expect("跑不起来 bus")
    }

    /// 跑一条 `tbus` 子命令（自动补 `--json`），断言成功并解析 stdout。
    pub fn tbus_json<S: AsRef<str>>(&self, args: &[S]) -> Value {
        let shown: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
        let mut full = shown.clone();
        full.push("--json");
        let out = self.tbus_raw(&full);
        assert!(
            out.status.success(),
            "tbus {shown:?} 失败了（{}）：{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|error| {
            panic!(
                "tbus {shown:?} 的 stdout 不是 JSON（{error}）：{}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
    }

    /// 跑一条 `tbus` 子命令，断言失败，回退出码和 stderr 里的 `error` 对象。
    // 接口按任务书钉死；当前三个测试还没用到，先压住告警。
    #[allow(dead_code)]
    pub fn tbus_err<S: AsRef<str>>(&self, args: &[S]) -> (i32, Value) {
        let shown: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
        let out = self.tbus_raw(&shown);
        assert!(
            !out.status.success(),
            "tbus {shown:?} 竟然成功了：{}",
            String::from_utf8_lossy(&out.stdout)
        );
        let parsed: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|error| {
            panic!(
                "tbus {shown:?} 的 stderr 不是 JSON（{error}）：{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap_or(-1), parsed["error"].clone())
    }

    /// 跑一条真实 `hc`，断言成功并解析 stdout 的 JSON。
    pub fn hc_json<S: AsRef<str>>(&self, args: &[S]) -> Value {
        let shown: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
        let out = self.hc_raw(&shown);
        assert!(
            out.status.success(),
            "hc {shown:?} 失败了（{}）：{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|error| {
            panic!(
                "hc {shown:?} 的 stdout 不是 JSON（{error}）：{}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
    }

    /// 跑一条真实 `hc`，断言失败并解析 stderr 里的 `error` 对象。
    pub fn hc_err<S: AsRef<str>>(&self, args: &[S]) -> Value {
        let shown: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
        let out = self.hc_raw(&shown);
        assert!(
            !out.status.success(),
            "hc {shown:?} 竟然成功了：{}",
            String::from_utf8_lossy(&out.stdout)
        );
        let parsed: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|error| {
            panic!(
                "hc {shown:?} 的 stderr 不是 JSON（{error}）：{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        parsed["error"].clone()
    }

    /// 登记一个本测试自建的终端地址：Drop 只清理登记过的。回原地址，方便
    /// `let t2 = g.track(r2["runtime_id"].as_str().unwrap());` 一行用。
    pub fn track(&mut self, addr: &str) -> String {
        println!("real_hc：登记自建终端 {addr}");
        self.tracked.push(addr.to_owned());
        addr.to_owned()
    }

    /// 隔离主控终端的地址。
    pub fn master(&self) -> &str {
        &self.master
    }

    /// 工作目录（`<root>/work`），给 `--cwd` 用。
    pub fn root_str(&self) -> String {
        self.work.display().to_string()
    }

    /// fake_agent 的控制目录。
    pub fn agent_dir(&self) -> &Path {
        &self.agent_dir
    }
}

impl Drop for RealHc {
    fn drop(&mut self) {
        // 1. 先停测试隔离的 bus 常驻进程（TASK_BUS_HOME 钉在临时目录，碰不
        //    到用户默认的 ~/.task-bus）：停了它，插件和它手下的 hc events
        //    一起收摊，后面清理终端就不会再触发 gone 通知。等套接字消失。
        let _ = self.tbus_raw(&["server", "stop"]);
        let sock = self.home.join("run").join("tbus.sock");
        let deadline = Instant::now() + Duration::from_secs(5);
        while sock.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        // 2. 只清理自己登记的地址（红线：绝不扫全量终端、绝不动别人的）：
        //    kill + rm，已不存在的忽略；rm 撞上 kill 刚发出、状态没落地的
        //    短暂 live 窗口就重试（同插件 stop 的做法）。
        for addr in &self.tracked {
            let killed = self.hc_raw(&["kill", "--json", addr]);
            let mut removed = false;
            for _ in 0..20 {
                let out = self.hc_raw(&["rm", "--json", addr]);
                let live_window = !out.status.success()
                    && String::from_utf8_lossy(&out.stderr).contains("\"live\"");
                if out.status.success() || !live_window {
                    removed = out.status.success();
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            println!(
                "real_hc：清理 {addr} → kill {}，rm {}",
                if killed.status.success() {
                    "ok"
                } else {
                    "已不在，忽略"
                },
                if removed { "ok" } else { "已不在，忽略" },
            );
        }
    }
}

/// 按 `PATH` 找真实 `hc` 的绝对路径（子进程的 PATH 我们另拼，hc 的目录插
/// 在最前）。找不到回 `None`。
fn find_hc() -> Option<PathBuf> {
    let path = std::env::var("PATH").ok()?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("hc"))
        .find(|candidate| candidate.is_file())
}

/// 只读探活：按 hc 自己的路径规则凑出候选 socket，逐个 [`UnixStream::connect`]，
/// 连上才算在跑，回第一个连通的路径。候选次序照任务书：`$HC_SOCKET`；
/// `<state>/core.lock` 里记的那一行（hc 把实际监听的 socket 路径写在里头）；
/// `$XDG_RUNTIME_DIR/herdr-core/<session>.sock`；`<state>/<session>.sock`。
/// `<state>` 是 `${XDG_STATE_HOME:-$HOME/.local/state}/herdr-core/<session>`，
/// `<session>` 取 `$HC_SESSION`，缺省 `"default"`。
fn probe_socket() -> Option<PathBuf> {
    let session = std::env::var("HC_SESSION").unwrap_or_else(|_| "default".to_owned());
    // <state> = ${XDG_STATE_HOME:-$HOME/.local/state}/herdr-core/<session>。
    let state = std::env::var("XDG_STATE_HOME")
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|home| PathBuf::from(home).join(".local").join("state"))
        })
        .map(|base| base.join("herdr-core").join(&session));
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(socket) = std::env::var("HC_SOCKET")
        && !socket.is_empty()
    {
        candidates.push(PathBuf::from(socket));
    }
    if let Some(state) = state {
        if let Ok(text) = fs::read_to_string(state.join("core.lock")) {
            candidates.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(PathBuf::from),
            );
        }
        if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR")
            && !runtime.is_empty()
        {
            candidates.push(
                PathBuf::from(runtime)
                    .join("herdr-core")
                    .join(format!("{session}.sock")),
            );
        }
        candidates.push(state.join(format!("{session}.sock")));
    }
    candidates
        .into_iter()
        .find(|path| UnixStream::connect(path).is_ok())
}

/// 最多等 20 秒（真 hc 慢，默认套件的 10 秒不够），条件一直不成立就带上
/// `what` 失败。同一套轮询节奏，只是上限放宽——common 里的 [`common::wait_until`]
/// 原样不动。
fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if ok() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("等不到：{what}");
}

/// 给真 Agent 用的 `wait_until`：真 Agent 慢，等 300 秒。
fn wait_until_long(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline {
        if ok() {
            return;
        }
        thread::sleep(Duration::from_millis(500));
    }
    panic!("等不到：{what}");
}

#[test]
fn real_hc_six_step_parent_notify_and_label_trimming() {
    let Some(mut g) = RealHc::try_enter() else {
        return;
    };
    // 1. 自建主控 T_master，bus 认领成 r1（测真 hc get 字段解析）
    assert_eq!(g.tbus_json(&["agent", "ls"])[0]["id"], "r1");
    // 2. bus agent create worker（params.start = ["--no-notify"]）
    let r2 = g.tbus_json(&[
        "agent",
        "create",
        "worker",
        "--cwd",
        &g.root_str(),
        "--name",
        "bus-test-w1",
    ]);
    let t2 = g.track(r2["runtime_id"].as_str().unwrap());
    // 核对真 hc get：挂靠在 T_master 下、notify = false、带 task-bus=r2 label
    let rec = g.hc_json(&["get", "--json", &t2]);
    assert_eq!(
        (
            rec["parent"].as_str(),
            rec["notify"].as_bool(),
            rec["labels"]["task-bus"].as_str()
        ),
        (Some(g.master()), Some(false), Some("r2"))
    );
    // 核对真 hc ls 按 label 过滤且裁剪掉 labels 字段
    let ls = g.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r2"]);
    assert_eq!(ls["terminals"].as_array().unwrap().len(), 1);
    assert_eq!(ls["terminals"][0]["address"], t2);
    assert!(
        ls["terminals"][0].get("labels").is_none(),
        "真 hc ls --json 裁剪掉了 labels"
    );
    // 3. 建任务并派发 → 真 hc send 送达（started: true）→ fake_agent 领取并申报 → bus wait 收结果
    g.tbus_json(&[
        "task",
        "add",
        "真hc主线",
        "--summary",
        "跑通六步",
        "--to",
        "r2",
    ]);
    wait_until("执行方申报完成", || {
        g.tbus_json(&["task", "get", "j1"])["state"] == "done"
    });
    assert_eq!(g.tbus_json(&["task", "get", "j1"])["result"], "完成:j1");
    // 4. bus agent stop 彻底 kill + rm
    assert_eq!(g.tbus_json(&["agent", "stop", "r2"])["state"], "gone");
    assert_eq!(g.hc_err(&["get", "--json", &t2])["kind"], "not_found");
}

#[test]
fn real_hc_deliver_waits_for_working_and_detects_blocked_and_not_started() {
    let Some(mut g) = RealHc::try_enter() else {
        return;
    };
    // 1. busy-then-idle：真 OSC 7501 working → idle 就绪等待
    let r_busy = g.tbus_json(&["agent", "create", "busy", "--cwd", &g.root_str()]);
    g.track(r_busy["runtime_id"].as_str().unwrap());
    g.tbus_json(&[
        "task",
        "add",
        "等空闲",
        "--summary",
        "s",
        "--to",
        r_busy["id"].as_str().unwrap(),
    ]);
    wait_until("忙碌的实例空闲后领到并做完", || {
        g.tbus_json(&["task", "get", "j1"])["state"] == "done"
    });
    // 2. blocked：真 OSC 7501 blocked → 真 hc send 拒送（不带 --force）
    let r_blk = g.tbus_json(&["agent", "create", "blocked", "--cwd", &g.root_str()]);
    let t_blk = g.track(r_blk["runtime_id"].as_str().unwrap());
    wait_until("真 hc 看到 blocked", || {
        g.hc_json(&["get", "--json", &t_blk])["status"]["state"] == "blocked"
    });
    g.tbus_json(&[
        "task",
        "add",
        "被挡",
        "--summary",
        "s",
        "--to",
        r_blk["id"].as_str().unwrap(),
    ]);
    wait_until("记下送不过去", || {
        g.tbus_json(&["task", "get", "j2"])["delivery_error"].is_string()
    });
    // 3. deaf：真 OSC 7501 idle 后不切 working → 真 hc send 回 started: false
    let r_deaf = g.tbus_json(&["agent", "create", "deaf", "--cwd", &g.root_str()]);
    let t_deaf = g.track(r_deaf["runtime_id"].as_str().unwrap());
    wait_until("真 hc 看到 idle", || {
        g.hc_json(&["get", "--json", &t_deaf])["status"]["state"] == "idle"
    });
    g.tbus_json(&[
        "task",
        "add",
        "不工作",
        "--summary",
        "s",
        "--to",
        r_deaf["id"].as_str().unwrap(),
    ]);
    wait_until("记下未启动", || {
        g.tbus_json(&["task", "get", "j3"])["delivery_error"].is_string()
    });
}

#[test]
fn real_hc_events_report_gone_and_restart_reconciles_by_label() {
    let Some(mut g) = RealHc::try_enter() else {
        return;
    };
    // 1. 终端自己退出 → 真 hc events 触发 gone → 任务变 lost
    let r2 = g.tbus_json(&["agent", "create", "exit_soon", "--cwd", &g.root_str()]);
    let t2 = g.track(r2["runtime_id"].as_str().unwrap());
    g.tbus_json(&["task", "add", "退出测生死", "--summary", "s", "--to", "r2"]);
    wait_until("送达", || {
        g.tbus_json(&["task", "get", "j1"])["delivered"] == true
    });
    std::fs::write(g.agent_dir().join(format!("exit-{t2}")), "").unwrap();
    wait_until("真 hc events 报 lost", || {
        g.tbus_json(&["task", "get", "j1"])["state"] == "lost"
    });
    // 2. 活终端熬过总线重启 → 真 hc ls --label 对账找回并继续盯梢
    let r3 = g.tbus_json(&["agent", "create", "master", "--cwd", &g.root_str()]);
    let t3 = g.track(r3["runtime_id"].as_str().unwrap());
    g.tbus_json(&["server", "stop"]);
    let agents = g.tbus_json(&["agent", "ls"]);
    assert_eq!(
        (
            agents[0]["state"].as_str().unwrap(),
            agents[2]["state"].as_str().unwrap()
        ),
        ("idle", "idle")
    );
    g.hc_json(&["kill", "--json", &t3]);
    wait_until("对账重挂盯梢后 kill 触发 gone", || {
        g.tbus_json(&["agent", "ls"])[2]["state"] == "gone"
    });
}

/// 真实 Agent 冒烟：读 TASK_BUS_SMOKE_AGENT_CMD（空格分隔的启动命令，如
/// "mf -m glm-5.4"）作为真实 Agent，走一遍「建 Agent → 建任务派发 → wait →
/// 取结果 → 停 Agent」。花钱，跑之前须经人同意（先去 ask 人，再
/// cargo test --workspace -- --ignored）。
#[ignore = "真实 Agent 冒烟测试花钱，跑之前须经人同意"]
#[test]
fn real_agent_smoke_test() {
    let raw = match std::env::var("TASK_BUS_SMOKE_AGENT_CMD") {
        Ok(raw) if !raw.trim().is_empty() => raw,
        _ => {
            println!(
                "real_agent_smoke：没设 TASK_BUS_SMOKE_AGENT_CMD（真实 Agent 的启动命令，\
                 空格分隔，如 \"mf -m glm-5.4\"），跳过。它花钱，先去问人同意了，\
                 再 cargo test --workspace -- --ignored"
            );
            return;
        }
    };
    // 种类 smoke：环境变量按空白切分当拉起命令，接在默认配置末尾（TOML
    // 基本字符串和 JSON 字符串同一套转义，借 serde_json 生成，同 common）。
    let quoted = raw
        .split_whitespace()
        .map(|piece| serde_json::to_string(piece).expect("命令片段转不成字符串字面量"))
        .collect::<Vec<_>>()
        .join(", ");
    let extra = format!(
        "\n[plugin.herdr-core.agent.smoke]\nsummary = \"真 Agent 冒烟\"\ncommand = [{quoted}]\n"
    );
    let Some(mut g) = RealHc::try_enter_with(&extra) else {
        return;
    };
    // 1. 建真实 Agent（smoke 种类）
    let r2 = g.tbus_json(&[
        "agent",
        "create",
        "smoke",
        "--cwd",
        &g.root_str(),
        "--name",
        "bus-smoke-w1",
    ]);
    let t2 = g.track(r2["runtime_id"].as_str().unwrap());
    // 2. 建任务并派发：让真 Agent 干完把结果写回
    g.tbus_json(&[
        "task",
        "add",
        "冒烟",
        "--summary",
        "做完之后报 done，并把你做成的事写成一句话放进结果",
        "--to",
        "r2",
    ]);
    // 3. 等它干完（真 Agent 慢，给 300 秒）
    wait_until_long("真 Agent 干完", || {
        g.tbus_json(&["task", "get", "j1"])["state"] == "done"
    });
    // 4. 取结果：状态要到 done，结果非空（内容是真 Agent 自己写的，只打印不断言）
    let got = g.tbus_json(&["task", "get", "j1"]);
    assert_eq!(got["state"], "done");
    assert!(
        got["result"].as_str().is_some_and(|text| !text.is_empty()),
        "真 Agent 没交回结果：{}",
        got["result"]
    );
    println!("real_agent_smoke：真 Agent 交回的结果：{}", got["result"]);
    // 5. 停 Agent（Drop 再兜底清理登记的终端）
    assert_eq!(g.tbus_json(&["agent", "stop", "r2"])["state"], "gone");
    assert_eq!(g.hc_err(&["get", "--json", &t2])["kind"], "not_found");
}
