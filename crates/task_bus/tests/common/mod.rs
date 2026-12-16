//! 端到端测试的公共夹具：一个隔离的 [`Session`]，里面跑真的 `tbus` 二进制和
//! 假插件进程。根目录在临时目录里，`tbus` 跑在只有四个变量（`PATH`、`HOME`、
//! `TASK_BUS_HOME`、`FAKE_PLUGIN_DIR`）的干净环境里。

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::Duration;

use serde_json::Value;
use tempfile::TempDir;

use task_bus::paths::Paths;

/// cargo 编出来的 `tbus` 二进制，挂在测试目标的环境里。
const TBUS_EXE: &str = env!("CARGO_BIN_EXE_tbus");

/// 一把 `tbus` 的运行结果。
pub struct Output {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// 一次测试会话：临时根目录加上一份干净的环境。
pub struct Session {
    root: TempDir,
    env: BTreeMap<String, String>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    /// 临时根目录；`TASK_BUS_HOME` 和 `HOME` 都指到 `<根>/home`，
    /// `FAKE_PLUGIN_DIR` 指 `<根>/fake`。
    pub fn new() -> Session {
        let root = TempDir::new().expect("建临时根目录");
        let home = root.path().join("home");
        Paths::from_root(home.clone())
            .create_dirs()
            .expect("建 home 下的目录");
        let fake = root.path().join("fake");
        std::fs::create_dir_all(&fake).expect("建假插件的目录");
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), std::env::var("PATH").unwrap_or_default());
        env.insert("HOME".into(), home.display().to_string());
        env.insert("TASK_BUS_HOME".into(), home.display().to_string());
        env.insert("FAKE_PLUGIN_DIR".into(), fake.display().to_string());
        // 通知循环的间隔调小：静默提醒按时间到，缺省 10 秒的节拍测试等不起。
        env.insert("TBUS_NOTIFY_TICK_MS".into(), "100".into());
        Session { root, env }
    }

    /// 写配置：`[plugin.fake]` 的拉起命令是假插件加 `--fake-plugin <mode>`。
    pub fn config(&self, mode: &str) {
        let text = format!(
            "[plugin.fake]\ncommand = ['{}', '--fake-plugin', '{mode}']\n",
            fake_plugin_exe().display()
        );
        std::fs::write(self.root().join("home/config/config.toml"), text).expect("写配置");
    }

    /// 和 [`Session::config`] 一样，另外加一行 `detect = "<detect>"`：
    /// 插件在配置里声明总线要在握手前认的 ID 变量。
    pub fn config_detect(&self, mode: &str, detect: &str) {
        let text = format!(
            "[plugin.fake]\ncommand = ['{}', '--fake-plugin', '{mode}']\ndetect = \"{detect}\"\n",
            fake_plugin_exe().display()
        );
        std::fs::write(self.root().join("home/config/config.toml"), text).expect("写配置");
    }

    /// 跑一把 `tbus`，喂它 stdin。
    pub fn tbus(&self, args: &[&str]) -> Output {
        self.tbus_in(args, b"")
    }

    /// 跑一把 `tbus`，喂它 stdin。
    pub fn tbus_in(&self, args: &[&str], stdin: &[u8]) -> Output {
        run_tbus(&self.env, args, stdin)
    }

    /// 以指定的终端身份跑一把 `tbus`：不动 `Session` 自己的环境，
    /// 其他线程可以同时用 `Session`。
    pub fn tbus_as(&self, terminal: Option<&str>, args: &[&str]) -> Output {
        let mut env = self.env.clone();
        match terminal {
            Some(id) => env.insert("HC_TERMINAL_ID".into(), id.into()),
            None => env.remove("HC_TERMINAL_ID"),
        };
        run_tbus(&env, args, b"")
    }

    /// 跑 `tbus`，断言成功，解析标准输出。参数里没带 `--json` 就补一个，
    /// 靠它拿到机器输出。
    pub fn json(&self, args: &[&str]) -> Value {
        let args: Vec<&str> = if args.contains(&"--json") {
            args.to_vec()
        } else {
            [args, &["--json"]].concat()
        };
        let output = self.tbus(&args);
        assert!(
            output.status.success(),
            "`tbus {}` 应该成功，却失败了：{}",
            args.join(" "),
            output.stderr
        );
        parse_json(&args, &output.stdout)
    }

    /// 以指定的终端身份跑 `tbus`，断言成功，解析标准输出。
    pub fn json_as(&self, terminal: Option<&str>, args: &[&str]) -> Value {
        let args: Vec<&str> = if args.contains(&"--json") {
            args.to_vec()
        } else {
            [args, &["--json"]].concat()
        };
        let output = self.tbus_as(terminal, &args);
        assert!(
            output.status.success(),
            "`tbus {}` 应该成功，却失败了：{}",
            args.join(" "),
            output.stderr
        );
        parse_json(&args, &output.stdout)
    }

    /// 跑 `tbus`，断言失败，返回退出码和 stderr 里的 `error` 对象。
    pub fn err(&self, args: &[&str]) -> (i32, Value) {
        let output = self.tbus(args);
        assert!(
            !output.status.success(),
            "`tbus {}` 应该失败，却成功了：{}",
            args.join(" "),
            output.stdout
        );
        (
            output.status.code().unwrap_or(-1),
            parse_error(&output.stderr),
        )
    }

    /// 以指定的终端身份跑 `tbus`，断言失败，返回退出码和 stderr 里的 `error` 对象。
    pub fn err_as(&self, terminal: Option<&str>, args: &[&str]) -> (i32, Value) {
        let output = self.tbus_as(terminal, args);
        assert!(
            !output.status.success(),
            "`tbus {}` 应该失败，却成功了：{}",
            args.join(" "),
            output.stdout
        );
        (
            output.status.code().unwrap_or(-1),
            parse_error(&output.stderr),
        )
    }

    /// 设或清 `HC_TERMINAL_ID`。
    pub fn as_terminal(&mut self, id: Option<&str>) {
        match id {
            Some(id) => self.env.insert("HC_TERMINAL_ID".into(), id.into()),
            None => self.env.remove("HC_TERMINAL_ID"),
        };
    }

    /// 往 `tbus` 的环境里加一个变量。
    pub fn set_env(&mut self, key: &str, value: &str) {
        self.env.insert(key.into(), value.into());
    }

    /// 测试的根目录。
    pub fn root(&self) -> &Path {
        self.root.path()
    }

    /// 总线的固定路径，都挂在 `<根>/home` 下。
    pub fn paths(&self) -> Paths {
        Paths::from_root(self.root().join("home"))
    }

    /// 假插件放状态文件的目录。
    pub fn fake_dir(&self) -> PathBuf {
        self.root().join("fake")
    }

    /// 读假插件的一个状态文件，不存在当空串。
    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.fake_dir().join(name)).unwrap_or_default()
    }
}

/// 在给定的环境里跑一把 `tbus`：干净的环境、管道化的输出；stdin 非空就接
/// 管道喂进去。
fn run_tbus(env: &BTreeMap<String, String>, args: &[&str], stdin: &[u8]) -> Output {
    let mut command = Command::new(TBUS_EXE);
    command.args(args).env_clear().envs(env);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin.is_empty() {
        command.stdin(Stdio::null());
    } else {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn().expect("跑不起来 bus");
    if !stdin.is_empty() {
        child
            .stdin
            .take()
            .expect("stdin 没接上")
            .write_all(stdin)
            .expect("stdin 写不进");
    }
    let output = child.wait_with_output().expect("等不到 bus 退出");
    Output {
        status: output.status,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// 断言成功之后的 stdout 解成 JSON。
fn parse_json(args: &[&str], stdout: &str) -> Value {
    serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
        panic!(
            "`tbus {}` 的 stdout 不是 JSON（{error}）：{:?}",
            args.join(" "),
            stdout
        )
    })
}

/// 失败输出的 stderr 解出 `error` 对象。
pub fn parse_error(stderr: &str) -> Value {
    let value: Value = serde_json::from_str(stderr.trim())
        .unwrap_or_else(|error| panic!("`tbus` 的 stderr 不是 JSON（{error}）：{stderr:?}"));
    value["error"].clone()
}

/// 假插件 `delivered.jsonl` 里记下的每一次送达，按行解析。
pub fn delivered(s: &Session) -> Vec<Value> {
    s.read("delivered.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|error| {
                panic!("delivered.jsonl 里有读不懂的一行（{error}）：{line}")
            })
        })
        .collect()
}

/// 到目前为止送达的条数。
pub fn deliver_count(s: &Session) -> usize {
    delivered(s).len()
}

/// 送给某个实例（`r1` 这样的地址）的全部通知。
pub fn delivered_to(s: &Session, instance: &str) -> Vec<Value> {
    delivered(s)
        .into_iter()
        .filter(|d| d["instance"] == instance)
        .collect()
}

/// 某个实例收到的通知里，有没有一条正文包含 `text`。
pub fn got(s: &Session, instance: &str, text: &str) -> bool {
    delivered_to(s, instance)
        .iter()
        .any(|d| d["text"].as_str().is_some_and(|t| t.contains(text)))
}

/// 假插件 `starts.jsonl` 里记下的每一次拉起，按行解析。
pub fn starts(s: &Session) -> Vec<Value> {
    s.read("starts.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("starts.jsonl 里有读不懂的一行（{error}）：{line}"))
        })
        .collect()
}

/// 写好配置，把 `t1` 和 `t2` 写进名单，以 `t1` 的身份建一个执行 Agent
/// （`tbus agent create echo --cwd /repo --name worker`），返回它的编号和
/// 运行时 ID（`"r2"`、`"t2"`）；之后 `s` 的身份留在 `t1`。
pub fn master_and_worker(s: &mut Session, mode: &str) -> (String, String) {
    s.config(mode);
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\n").unwrap();
    s.as_terminal(Some("t1"));
    let agent = s.json(&[
        "agent", "create", "echo", "--cwd", "/repo", "--name", "worker",
    ]);
    let id = agent["id"]
        .as_str()
        .expect("agent create 回了编号")
        .to_owned();
    let runtime_id = agent["runtime_id"]
        .as_str()
        .expect("agent create 回了运行时 ID")
        .to_owned();
    (id, runtime_id)
}

/// `master_and_worker` 再往下走一层：`t1` 建 Agent `r2`，建父任务 `j1`
/// 派给 `r2`；`r2` 认领之后，在 `j1` 下面建子任务 `j2`，再建一个 Agent
/// `r3`，把 `j2` 派给 `r3`。返回 `(r2, r3)`；之后 `s` 的身份是 `t2`，
/// 也就是 `r2`。名单里有 `t1`、`t2`、`t3`。
pub fn split_family(s: &mut Session) -> (String, String) {
    s.config("ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\n").unwrap();
    s.as_terminal(Some("t1"));
    let agent = s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    let id = agent["id"]
        .as_str()
        .expect("agent create 回了编号")
        .to_owned();
    let runtime_id = agent["runtime_id"]
        .as_str()
        .expect("agent create 回了运行时 ID")
        .to_owned();
    let j1 = s.json(&[
        "task",
        "add",
        "父任务",
        "--summary",
        "交给下级的一棵子树",
        "--to",
        &id,
    ])["id"]
        .as_str()
        .expect("task add 回了编号")
        .to_owned();
    s.as_terminal(Some(&runtime_id));
    s.json(&["task", "next"]);
    s.json(&[
        "task",
        "add",
        "子任务",
        "--summary",
        "下级再往下拆的活",
        "--under",
        &j1,
    ]);
    let underling = s.json(&["agent", "create", "echo", "--cwd", "/repo"])["id"]
        .as_str()
        .expect("agent create 回了编号")
        .to_owned();
    s.json(&["task", "dispatch", "j2", "--to", &underling]);
    (id, underling)
}

impl Drop for Session {
    fn drop(&mut self) {
        // 让常驻进程收摊（不成功也不管），等套接字消失再删目录，最多等 5 秒。
        let _ = self.tbus(&["server", "stop"]);
        let socket = self.paths().socket;
        for _ in 0..50 {
            if !socket.exists() {
                break;
            }
            sleep(Duration::from_millis(100));
        }
    }
}

/// 假插件的可执行文件：cargo 为集成测试把包里的 bin 都编好，编译期就能
/// 拿到绝对路径（`CARGO_BIN_EXE_fake_plugin`），不依赖测试二进制自己的目录
/// 布局——CI 会把测试二进制摆进 `target/debug/build/…/out/`。
pub fn fake_plugin_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake_plugin"))
}

/// 最多等 10 秒，条件一直不成立就带上 `what` 失败。
pub fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        sleep(Duration::from_millis(100));
    }
    panic!("等不到：{what}");
}

/// 把一条任务的上报时间往前挪 `minutes` 分钟：直接改账本的事件，
/// 模拟「很久没有上报」。静默只能靠等，测试等不起，只好造数据。
pub fn backdate_reports(s: &Session, task: &str, minutes: i64) {
    let id = task_bus::model::parse_task_addr(task).expect("任务地址");
    let at = task_bus::model::now_ms() - minutes * 60_000;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("建运行时");
    rt.block_on(async {
        let pool = sqlx::SqlitePool::connect(&format!("sqlite:{}", s.paths().db.display()))
            .await
            .expect("连账本");
        let done = sqlx::query("UPDATE task_events SET create_time = ?1 WHERE task_id = ?2")
            .bind(at)
            .bind(id)
            .execute(&pool)
            .await
            .expect("改上报时间");
        assert!(done.rows_affected() > 0, "要在账本里改到 {task} 的事件");
        pool.close().await;
    });
}

/// 读一条任务的 `silent_checked_time`：静默到期这一期处理过没有。
pub fn silent_checked_at(s: &Session, task: &str) -> Option<i64> {
    let id = task_bus::model::parse_task_addr(task).expect("任务地址");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("建运行时");
    rt.block_on(async {
        let pool = sqlx::SqlitePool::connect(&format!("sqlite:{}", s.paths().db.display()))
            .await
            .expect("连账本");
        let row: Option<Option<i64>> =
            sqlx::query_scalar("SELECT silent_checked_time FROM tasks WHERE id = ?1")
                .bind(id)
                .fetch_optional(&pool)
                .await
                .expect("读检查时间");
        pool.close().await;
        row.expect("任务在账上")
    })
}
