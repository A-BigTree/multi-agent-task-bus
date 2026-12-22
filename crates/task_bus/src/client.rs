//! 客户端：连常驻进程、握手、必要时把常驻进程拉起来。
//!
//! 连不上套接字时先看单实例锁：锁空着＝常驻进程不在了，就把 `tbus serve` 拉
//! 成脱离进程再等套接字；锁被拿着就是有人在起，干等就行。等的过程中如果发现
//! `run/start-error.json`，说明它没起来，把原因原样报出去。

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::api::types::HelloResult;
use crate::paths::Paths;
use crate::platform::unix::{spawn_detached, try_lock};
use crate::rpc::RpcError;

/// 等常驻进程把套接字摆出来的上限。
const DAEMON_WAIT: Duration = Duration::from_secs(15);

/// 重启时等旧常驻进程收摊的上限。
const RESTART_WAIT: Duration = Duration::from_secs(10);

/// 不是我们拉起的常驻进程：锁一直空着又没留下原因，过了这么久就认定它死了。
const DEAD_SILENCE: Duration = Duration::from_secs(1);

/// 等待的轮询间隔。
const POLL: Duration = Duration::from_millis(100);

/// 和总线握手：协议版本、要看的身份变量、可用方法。没有常驻进程会随手拉起一个。
pub fn hello(paths: &Paths) -> Result<HelloResult, RpcError> {
    in_runtime(paths, async |conn: &mut Conn| handshake(conn).await)
}

/// 发一条方法调用：先握手拿身份变量，再把调用方环境里的取值放进 `params.caller`。
pub fn call(paths: &Paths, method: &str, params: Value) -> Result<Value, RpcError> {
    let method = method.to_owned();
    in_runtime(paths, async move |conn: &mut Conn| {
        let handshake = handshake(conn).await?;
        let params = with_caller(handshake.identity_env, params);
        conn.call(&method, params).await
    })
}

/// 让常驻进程退出，但绝不把它拉起来；没有常驻进程就算成功。
pub fn stop(paths: &Paths) -> Result<Value, RpcError> {
    let runtime = build_runtime()?;
    runtime.block_on(async {
        let Ok(stream) = UnixStream::connect(&paths.socket).await else {
            return Ok(json!({"stopped": false}));
        };
        let mut conn = Conn::from_stream(stream);
        handshake(&mut conn).await?;
        conn.call("server.stop", json!({})).await
    })
}

/// 重启常驻进程：让它退出、等它收摊，再按当前配置拉起一个新的并报状态。
///
/// 配置只在常驻进程启动时读一次，改了配置用这条。先停掉旧的，等套接字消失
/// （最多 [`RESTART_WAIT`]），再走 [`call`] 的自动拉起路径；回来还是同一个
/// pid 说明旧的没退干净，等一会儿再问，直到换了进程。
pub fn restart(paths: &Paths) -> Result<Value, RpcError> {
    let old_pid = if paths.socket.exists() {
        Some(call(paths, "server.status", json!({}))?["pid"].clone())
    } else {
        None
    };
    stop(paths)?;
    let deadline = Instant::now() + RESTART_WAIT;
    while paths.socket.exists() {
        if Instant::now() >= deadline {
            return Err(RpcError::new(
                "unavailable",
                "等旧常驻进程退出超时",
                "看一眼 logs/tbus.log 里有没有线索",
            ));
        }
        std::thread::sleep(POLL);
    }
    loop {
        let status = call(paths, "server.status", json!({}))?;
        if old_pid.as_ref().is_none_or(|pid| status["pid"] != *pid) {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(RpcError::new(
                "unavailable",
                "旧的常驻进程还没退干净，重试一次",
                "",
            ));
        }
        std::thread::sleep(POLL);
    }
}

/// 每次调用起一个独立的运行时：客户端进程一辈子就发一两把请求。
fn in_runtime<T>(
    paths: &Paths,
    body: impl AsyncFnOnce(&mut Conn) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    build_runtime()?.block_on(async move {
        let mut conn = Conn::open(paths).await?;
        body(&mut conn).await
    })
}

fn build_runtime() -> Result<tokio::runtime::Runtime, RpcError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| RpcError::internal(format!("起不了运行时：{error}")))
}

/// 握手：发 `hello`，读回答。
async fn handshake(conn: &mut Conn) -> Result<HelloResult, RpcError> {
    let value = conn.call("hello", json!({})).await?;
    serde_json::from_value(value)
        .map_err(|error| RpcError::internal(format!("hello 的回答形状不对：{error}")))
}

/// 一条连着常驻进程的连接：一行请求换一行回复，一次只有一件悬着的事。
struct Conn {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl Conn {
    /// 连上套接字；连不上就把常驻进程弄起来，再等套接字出现。
    async fn open(paths: &Paths) -> Result<Conn, RpcError> {
        Ok(Self::from_stream(open_stream(paths).await?))
    }

    fn from_stream(stream: UnixStream) -> Conn {
        let (reader, writer) = stream.into_split();
        Conn {
            reader: BufReader::new(reader),
            writer,
        }
    }

    /// 发一条 JSON-RPC 请求，读下一行当它的回复。
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut line = serde_json::to_string(&request)
            .map_err(|error| RpcError::internal(format!("请求编不出来：{error}")))?;
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .await
            .map_err(|_| mid_call())?;
        let mut reply = String::new();
        match self.reader.read_line(&mut reply).await {
            Ok(n) if n > 0 => {}
            _ => return Err(mid_call()),
        }
        let value: Value = serde_json::from_str(reply.trim())
            .map_err(|error| RpcError::internal(format!("回复不是合法 JSON：{error}")))?;
        if let Some(error) = value.get("error") {
            return Err(RpcError::from_json(error));
        }
        value
            .get("result")
            .cloned()
            .ok_or_else(|| RpcError::internal("回复里没有 result 也没有 error"))
    }
}

/// 常驻进程在这次调用中途停了。
fn mid_call() -> RpcError {
    RpcError::new("unavailable", "常驻进程在这次调用中途停了，重试一次", "")
}

/// 连上套接字；连不上就检查锁，需要的话把常驻进程拉起来，再等它把套接字摆出来。
async fn open_stream(paths: &Paths) -> Result<UnixStream, RpcError> {
    if let Ok(stream) = UnixStream::connect(&paths.socket).await {
        return Ok(stream);
    }
    // 锁能拿到＝常驻进程不在了，由我拉起一个；锁被拿着就是有人在起，干等就行。
    let we_started_it = if lock_free(paths) {
        // 上一任失败留下的原因已经过时，清掉再来。
        let _ = std::fs::remove_file(paths.root.join("run").join("start-error.json"));
        start_daemon(paths)?;
        true
    } else {
        false
    };
    let started_at = Instant::now();
    let mut free_since: Option<Instant> = None;
    loop {
        if let Ok(stream) = UnixStream::connect(&paths.socket).await {
            return Ok(stream);
        }
        if started_at.elapsed() >= DAEMON_WAIT {
            return Err(RpcError::new(
                "unavailable",
                "等了 15 秒还是连不上常驻进程的套接字",
                "看一眼 logs/tbus.log 里有没有线索",
            ));
        }
        if let Some(error) = read_start_error(paths) {
            return Err(error);
        }
        // 不是我们拉起的常驻进程：锁一松就是它死了。自己拉起的不用盯锁——
        // 它从起步到拿到锁，本来就有一段锁空着的窗口。
        if !we_started_it && lock_free(paths) {
            let since = free_since.get_or_insert(Instant::now());
            if since.elapsed() >= DEAD_SILENCE {
                return Err(RpcError::new(
                    "unavailable",
                    "常驻进程没了，也没留下原因",
                    "看一眼 logs/tbus.log",
                ));
            }
        } else {
            free_since = None;
        }
        tokio::time::sleep(POLL).await;
    }
}

/// 锁现在是不是没人拿着。开不出锁文件也算没人看着。
fn lock_free(paths: &Paths) -> bool {
    let Ok(lock) = File::create(&paths.lock) else {
        return true;
    };
    matches!(try_lock(&lock), Ok(true))
}

/// 把 `tbus serve` 拉成脱离进程，日志进 `logs/tbus.log`。
fn start_daemon(paths: &Paths) -> Result<(), RpcError> {
    paths
        .create_dirs()
        .map_err(|error| RpcError::internal(format!("建目录失败：{error}")))?;
    let program = daemon_program()?;
    let mut command = Command::new(program);
    command.arg("serve");
    // 常驻进程必须守着和客户端同一个根目录；客户端手里的根目录就是权威。
    command.env("TASK_BUS_HOME", &paths.root);
    spawn_detached(&mut command, &paths.logs.join("tbus.log"))
        .map_err(|error| RpcError::internal(format!("拉不起常驻进程：{error}")))?;
    Ok(())
}

/// 找能 `serve` 的程序：生产里客户端就在 bus 进程里，直接用自己；测试里跑的
/// 是测试二进制，cargo 把真的 `tbus` 摆在上层的 `target/debug/tbus`（`deps/`
/// 里的 `bus-<哈希>` 可能是 `cargo test` 给 `main.rs` 编出来的测试壳，起不了
/// 常驻进程），先找它；再在同目录里扫编出来的 `tbus`（名字带哈希）兜底。CI
/// 上（GitHub Actions 的 runner 镜像）lib 测试二进制还会被摆进
/// `target/debug/build/task_bus/<哈希>/out/`——两个目录启发式在那里都落空，
/// 所以最后用编译期的检出路径指到 `target/debug/tbus`：那次编译就发生在同
/// 一个检出的 target 目录里，CI 和本地都成立。
fn daemon_program() -> Result<PathBuf, RpcError> {
    let exe = std::env::current_exe()
        .map_err(|error| RpcError::internal(format!("拿不到当前可执行文件：{error}")))?;
    if exe.file_name().and_then(|name| name.to_str()) == Some("tbus") {
        return Ok(exe);
    }
    if let Some(dir) = exe.parent() {
        if let Some(parent) = dir.parent() {
            let canonical = parent.join("tbus");
            if canonical.is_file() {
                return Ok(canonical);
            }
        }
        if let Ok(found) = newest_tbus_in(dir) {
            return Ok(found);
        }
    }
    let checked_out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/tbus");
    if checked_out.is_file() {
        return Ok(checked_out);
    }
    Err(RpcError::internal(
        "可执行文件的目录里找不到编出来的 bus 程序",
    ))
}

/// 目录里编出来的 `tbus`：名字是 `tbus` 或 `bus-<哈希>`（不含点），取修改时间最新的。
fn newest_tbus_in(dir: &Path) -> Result<PathBuf, RpcError> {
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    let entries = std::fs::read_dir(dir)
        .map_err(|error| RpcError::internal(format!("读不了目录 {}：{error}", dir.display())))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let is_tbus = name == "tbus" || (name.starts_with("tbus-") && !name.contains('.'));
        if !is_tbus || !path.is_file() {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if newest.as_ref().is_none_or(|(time, _)| modified >= *time) {
            newest = Some((modified, path));
        }
    }
    newest
        .map(|(_, path)| path)
        .ok_or_else(|| RpcError::internal("可执行文件的目录里找不到编出来的 bus 程序"))
}

/// 常驻进程启动失败留下的原因；没写就是 `None`。
fn read_start_error(paths: &Paths) -> Option<RpcError> {
    let text = std::fs::read_to_string(paths.root.join("run").join("start-error.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    Some(RpcError::from_json(&value))
}

/// 把身份变量从当前环境里读出来（没有的跳过），塞进参数的 `caller`。
fn with_caller(identity_env: Vec<String>, params: Value) -> Value {
    let mut merged = match params {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    let mut caller = Map::new();
    for name in identity_env {
        if let Some(value) = std::env::var_os(&name).and_then(|value| value.into_string().ok()) {
            caller.insert(name, Value::String(value));
        }
    }
    merged.insert("caller".into(), Value::Object(caller));
    Value::Object(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_program_is_findable_from_the_test_binary() {
        let program = daemon_program().unwrap();
        assert!(program.is_file());
        let name = program.file_name().and_then(|name| name.to_str()).unwrap();
        assert!(
            name == "tbus" || name.starts_with("tbus-"),
            "找到的是 {}",
            program.display()
        );
    }

    #[test]
    fn the_newest_built_bus_wins_and_lookalikes_are_ignored() {
        let dir = std::env::temp_dir().join(format!("tbus-find-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let touch = |path: &Path, seconds: u64| {
            let file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds),
            ))
            .unwrap();
        };
        let write = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, b"").unwrap();
            path
        };
        let old = write("tbus-old");
        touch(&old, 10);
        let lookalike = write("tbus-1.2"); // 带点，不是编出来的二进制
        touch(&lookalike, 30);
        let unrelated = write("other"); // 根本不是 bus
        touch(&unrelated, 30);
        let new = write("tbus-new");
        touch(&new, 20);
        assert_eq!(newest_tbus_in(&dir).unwrap(), new);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_directory_without_a_built_bus_is_an_error() {
        let dir = std::env::temp_dir().join(format!("tbus-find-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tbus.d"), b"").unwrap(); // 带点
        std::fs::write(dir.join("readme.md"), b"").unwrap();
        assert!(newest_tbus_in(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn identity_vars_missing_from_the_environment_are_skipped() {
        let params = with_caller(
            vec!["HOME".into(), "BUS_NO_SUCH_VAR".into()],
            json!({"keep": 1}),
        );
        assert_eq!(params["keep"], 1);
        assert!(params["caller"]["HOME"].is_string());
        assert!(params["caller"]["BUS_NO_SUCH_VAR"].is_null());
    }

    #[test]
    fn non_object_params_become_a_caller_only_object() {
        let params = with_caller(Vec::new(), Value::Null);
        assert_eq!(params, json!({"caller": {}}));
    }
}
