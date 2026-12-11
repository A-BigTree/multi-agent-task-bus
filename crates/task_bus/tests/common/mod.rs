//! 端到端测试的公共夹具：一个隔离的 [`Session`]，里面跑真的 `bus` 二进制和
//! 假插件进程。根目录在临时目录里，`bus` 跑在只有四个变量（`PATH`、`HOME`、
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

/// cargo 编出来的 `bus` 二进制，挂在测试目标的环境里。
const BUS_EXE: &str = env!("CARGO_BIN_EXE_bus");

/// 一把 `bus` 的运行结果。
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

    /// 跑一把 `bus`，喂它 stdin。
    pub fn bus(&self, args: &[&str]) -> Output {
        self.bus_in(args, b"")
    }

    /// 跑一把 `bus`，喂它 stdin。
    pub fn bus_in(&self, args: &[&str], stdin: &[u8]) -> Output {
        run_bus(&self.env, args, stdin)
    }

    /// 以指定的终端身份跑一把 `bus`：不动 `Session` 自己的环境，
    /// 其他线程可以同时用 `Session`。
    pub fn bus_as(&self, terminal: Option<&str>, args: &[&str]) -> Output {
        let mut env = self.env.clone();
        match terminal {
            Some(id) => env.insert("HC_TERMINAL_ID".into(), id.into()),
            None => env.remove("HC_TERMINAL_ID"),
        };
        run_bus(&env, args, b"")
    }

    /// 跑 `bus`，断言成功，解析标准输出。参数里没带 `--json` 就补一个，
    /// 靠它拿到机器输出。
    pub fn json(&self, args: &[&str]) -> Value {
        let args: Vec<&str> = if args.contains(&"--json") {
            args.to_vec()
        } else {
            [args, &["--json"]].concat()
        };
        let output = self.bus(&args);
        assert!(
            output.status.success(),
            "`bus {}` 应该成功，却失败了：{}",
            args.join(" "),
            output.stderr
        );
        parse_json(&args, &output.stdout)
    }

    /// 以指定的终端身份跑 `bus`，断言成功，解析标准输出。
    pub fn json_as(&self, terminal: Option<&str>, args: &[&str]) -> Value {
        let args: Vec<&str> = if args.contains(&"--json") {
            args.to_vec()
        } else {
            [args, &["--json"]].concat()
        };
        let output = self.bus_as(terminal, &args);
        assert!(
            output.status.success(),
            "`bus {}` 应该成功，却失败了：{}",
            args.join(" "),
            output.stderr
        );
        parse_json(&args, &output.stdout)
    }

    /// 跑 `bus`，断言失败，返回退出码和 stderr 里的 `error` 对象。
    pub fn err(&self, args: &[&str]) -> (i32, Value) {
        let output = self.bus(args);
        assert!(
            !output.status.success(),
            "`bus {}` 应该失败，却成功了：{}",
            args.join(" "),
            output.stdout
        );
        (
            output.status.code().unwrap_or(-1),
            parse_error(args, &output.stderr),
        )
    }

    /// 以指定的终端身份跑 `bus`，断言失败，返回退出码和 stderr 里的 `error` 对象。
    pub fn err_as(&self, terminal: Option<&str>, args: &[&str]) -> (i32, Value) {
        let output = self.bus_as(terminal, args);
        assert!(
            !output.status.success(),
            "`bus {}` 应该失败，却成功了：{}",
            args.join(" "),
            output.stdout
        );
        (
            output.status.code().unwrap_or(-1),
            parse_error(args, &output.stderr),
        )
    }

    // 下面几个方法是夹具契约的一部分，后面任务的用例还会用到
    // （`set_env` 眼下还没人用），先压住 dead_code。

    /// 设或清 `HC_TERMINAL_ID`。
    pub fn as_terminal(&mut self, id: Option<&str>) {
        match id {
            Some(id) => self.env.insert("HC_TERMINAL_ID".into(), id.into()),
            None => self.env.remove("HC_TERMINAL_ID"),
        };
    }

    #[allow(dead_code)]
    /// 往 `bus` 的环境里加一个变量。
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

/// 在给定的环境里跑一把 `bus`：干净的环境、管道化的输出；stdin 非空就接
/// 管道喂进去。
fn run_bus(env: &BTreeMap<String, String>, args: &[&str], stdin: &[u8]) -> Output {
    let mut command = Command::new(BUS_EXE);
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
            "`bus {}` 的 stdout 不是 JSON（{error}）：{:?}",
            args.join(" "),
            stdout
        )
    })
}

/// 断言失败之后的 stderr 解出 `error` 对象。
fn parse_error(args: &[&str], stderr: &str) -> Value {
    let value: Value = serde_json::from_str(stderr.trim()).unwrap_or_else(|error| {
        panic!(
            "`bus {}` 的 stderr 不是 JSON（{error}）：{:?}",
            args.join(" "),
            stderr
        )
    });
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

/// 写好配置，把 `t1` 和 `t2` 写进名单，以 `t1` 的身份建一个执行 Agent
/// （`bus agent create echo --cwd /repo --name worker`），返回它的编号和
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
        let _ = self.bus(&["server", "stop"]);
        let socket = self.paths().socket;
        for _ in 0..50 {
            if !socket.exists() {
                break;
            }
            sleep(Duration::from_millis(100));
        }
    }
}

/// 在 `current_exe()` 的目录里找名字以 `fake_plugin-` 开头的文件：
/// cargo 把测试可执行文件编进 `deps/`，名字带哈希。
pub fn fake_plugin_exe() -> PathBuf {
    let dir = current_exe_dir();
    newest_match(&dir, "fake_plugin-")
        .expect("可执行文件的目录里找不到 fake_plugin-<哈希>；先编译一遍测试")
}

/// 目录里名字以 `prefix` 开头、不带扩展名的文件里挑最新的一份。
fn newest_match(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with(prefix) || name.contains('.') || !path.is_file() {
            continue;
        }
        let modified = path
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if newest.as_ref().is_none_or(|(time, _)| modified >= *time) {
            newest = Some((modified, path));
        }
    }
    newest.map(|(_, path)| path)
}

fn current_exe_dir() -> PathBuf {
    std::env::current_exe()
        .expect("拿不到当前可执行文件")
        .parent()
        .expect("可执行文件没有父目录")
        .to_path_buf()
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
