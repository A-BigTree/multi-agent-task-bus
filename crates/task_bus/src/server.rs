//! 常驻进程：建目录、开账本、读配置、拿锁、绑套接字、起插件宿主、收连接。
//!
//! 起步的任何一步不顺，都把原因写进 `run/start-error.json` 再退出——客户端等
//! 套接字的时候会读到它。锁被别人拿着就是已经有常驻进程了，安静退出。

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

use crate::api::{self, Call};
use crate::config::Config;
use crate::paths::Paths;
use crate::platform::unix::try_lock;
use crate::plugin::{Host, Incoming, PluginState};
use crate::rpc::{self, RpcError};
use crate::runtime::Core;

/// 等插件宿主稳定的上限，和插件握手的 10 秒兜底对齐。
const HOST_SETTLE_TIMEOUT: Duration = Duration::from_secs(10);

/// 稳定下来之后还得稳这么久才算数：刚 ready 就退出的插件，重启马上又要
/// 走一轮，不该被当成稳了。
const SETTLE_QUIET: Duration = Duration::from_millis(150);

/// 起常驻进程；返回时套接字已经就位、插件宿主已经稳定。
pub fn serve() -> io::Result<()> {
    let paths = Paths::from_env().map_err(|error| io::Error::other(error.to_string()))?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(paths))
}

/// 把启动失败的原因写进 `run/start-error.json`；客户端会把它原样报给用户。
pub fn fail_startup(root: &Path, err: &RpcError) {
    let path = root.join("run").join("start-error.json");
    if let Ok(text) = serde_json::to_string_pretty(&err.to_json()) {
        let _ = std::fs::write(path, format!("{text}\n"));
    }
}

async fn run(paths: Paths) -> io::Result<()> {
    if let Err(error) = paths.create_dirs() {
        return give_up(&paths, RpcError::internal(format!("建目录失败：{error}")));
    }
    let config = match Config::load(&paths.config) {
        Ok(config) => config,
        Err(error) => return give_up(&paths, error.rpc()),
    };
    let lock = File::create(&paths.lock)
        .map_err(|error| io::Error::other(format!("锁文件打不开：{error}")))?;
    if !try_lock(&lock)? {
        // 已经有常驻进程在跑：一句话不说，正常退出。
        return Ok(());
    }
    // 锁在手上＝没有活的常驻进程，socket 就算还在也只是上一位没来得及收。
    let _ = std::fs::remove_file(&paths.socket);
    let listener = UnixListener::bind(&paths.socket)?;
    let _ = std::fs::remove_file(paths.root.join("run").join("start-error.json"));

    let (log_writer, log_guard) =
        tracing_appender::non_blocking(tracing_appender::rolling::never(&paths.logs, "bus.log"));
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(log_writer)
        .init();
    api::mark_started();
    tracing::info!(pid = std::process::id(), root = %paths.root.display(), "常驻进程启动");

    let (core, mut incoming) = match Core::open(&paths, &config).await {
        Ok((core, incoming)) => (core, incoming),
        Err(error) => return give_up(&paths, error.rpc()),
    };
    // 宿主收到的插件通知由这个后台任务接走：Gone 记实例没了（名下的任务
    // 转丢失）；Exited 按退避把插件重新拉起、握手登记之后再对一遍账；
    // Unavailable 说明这次拉起没成，对一遍账把它名下拉起中的记录收口；
    // Register 记一笔，种类的事实来源是宿主手里的连接，不建第二份缓存。
    // 它先于稳定等待跑起来：插件要在等待里完成重启，稳定才算数。
    let consumer = Arc::clone(&core);
    tokio::spawn(async move {
        while let Some(event) = incoming.recv().await {
            match event {
                Incoming::Gone {
                    plugin,
                    instance,
                    reason,
                } => {
                    if let Err(error) = consumer.on_gone(&plugin, &instance, &reason).await {
                        tracing::warn!(
                            plugin = %plugin,
                            instance = %instance,
                            error = %error,
                            "实例丢失记不进账本"
                        );
                    }
                }
                Incoming::Exited { plugin } => {
                    let core = Arc::clone(&consumer);
                    tokio::spawn(async move {
                        if let Err(error) = core.on_exited(&plugin).await {
                            tracing::warn!(plugin = %plugin, error = %error, "插件重启没走完");
                        }
                    });
                }
                Incoming::Unavailable { plugin } => {
                    let core = Arc::clone(&consumer);
                    tokio::spawn(async move {
                        if let Err(error) = core.on_unavailable(&plugin).await {
                            tracing::warn!(
                                plugin = %plugin,
                                error = %error,
                                "插件不可用之后对账没有走完"
                            );
                        }
                    });
                }
                Incoming::Register { plugin, kinds } => {
                    tracing::info!(plugin = %plugin, kinds = kinds.len(), "插件登记了种类表");
                }
            }
        }
    });
    wait_until_settled(&core.plugins, &config).await;
    tracing::info!("插件都稳定了，把账对回现实");
    if let Err(error) = core.reconcile().await {
        tracing::warn!(error = %error, "启动对账没有走完");
    }
    tracing::info!("开始接收连接");

    let (shutdown, mut shutdown_rx) = watch::channel(false);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let task = Connection {
                    stream,
                    core: Arc::clone(&core),
                    shutdown: shutdown.clone(),
                    socket: paths.socket.clone(),
                };
                tokio::spawn(task.serve());
            }
            _ = shutdown_rx.changed() => break,
        }
    }
    let _ = std::fs::remove_file(&paths.socket);
    tracing::info!("常驻进程退出");
    drop(core);
    drop(lock);
    drop(log_guard);
    Ok(())
}

/// 启动失败：写 `start-error.json`，把原因交给调用方（serve 再退出）。
fn give_up(paths: &Paths, err: RpcError) -> io::Result<()> {
    fail_startup(&paths.root, &err);
    Err(io::Error::other(err.message))
}

/// 等每个插件走到稳定状态（ready/unavailable），最多 10 秒。
/// `down` 不算稳定：它只是重启路上的过路状态，等下一次 ready。
async fn wait_until_settled(host: &Host, config: &Config) {
    let deadline = tokio::time::Instant::now() + HOST_SETTLE_TIMEOUT;
    let settled = || {
        config.plugin.keys().all(|name| {
            matches!(
                host.state(name),
                PluginState::Ready | PluginState::Unavailable
            )
        })
    };
    while tokio::time::Instant::now() < deadline {
        if settled() {
            tokio::time::sleep(SETTLE_QUIET).await;
            if settled() {
                return;
            }
        } else {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// 一条连接：第一条消息必须是 `hello`，之后逐条分派；`server.stop` 回完就收摊。
struct Connection {
    stream: UnixStream,
    core: Arc<Core>,
    shutdown: watch::Sender<bool>,
    socket: std::path::PathBuf,
}

impl Connection {
    async fn serve(self) {
        let call = Call {
            paths: &self.core.paths,
            config: &self.core.config,
            plugins: &self.core.plugins,
            core: &self.core,
        };
        let (reader, mut writer) = tokio::io::split(self.stream);
        let mut lines = BufReader::new(reader).lines();
        let mut first = true;
        while let Ok(Some(line)) = lines.next_line().await {
            let Some((id, method, params)) = parse_request(&line) else {
                let reply = rpc::response(
                    serde_json::Value::Null,
                    Err(RpcError::parse_error("这行不是合法的 JSON-RPC 请求")),
                );
                if write_reply(&mut writer, &reply).await.is_err() {
                    return;
                }
                continue;
            };
            if first {
                first = false;
                if method != "hello" {
                    let reply = rpc::response(
                        id,
                        Err(RpcError::invalid_request("连接的第一条消息必须是 hello")),
                    );
                    let _ = write_reply(&mut writer, &reply).await;
                    return;
                }
            }
            let result = api::dispatch(&call, &method, params).await;
            let stopping = method == "server.stop" && result.is_ok();
            if stopping {
                // 先撤套接字、告诉主循环收摊，再回话：
                // 客户端拿到回复的时候，socket 已经不在了。
                let _ = std::fs::remove_file(&self.socket);
                let _ = self.shutdown.send(true);
            }
            let reply = rpc::response(id, result);
            if write_reply(&mut writer, &reply).await.is_err() {
                return;
            }
            if stopping {
                return;
            }
        }
    }
}

/// 一行文本解成 `(id, method, params)`；不是请求对象就回 `None`。
fn parse_request(line: &str) -> Option<(serde_json::Value, String, serde_json::Value)> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;
    let id = object.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let method = object.get("method")?.as_str()?.to_owned();
    let params = object
        .get("params")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    Some((id, method, params))
}

/// 回复写成一行 JSON。
async fn write_reply(
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    reply: &serde_json::Value,
) -> io::Result<()> {
    let mut line =
        serde_json::to_string(reply).map_err(|error| io::Error::other(error.to_string()))?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn a_failed_startup_is_recorded_for_the_client() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("run")).unwrap();
        let err = RpcError::new("invalid_params", "配置文件 x 解析失败", "");
        fail_startup(dir.path(), &err);
        let text = std::fs::read_to_string(dir.path().join("run/start-error.json")).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let read_back = RpcError::from_json(&value);
        assert_eq!(read_back.kind, "invalid_params");
        assert_eq!(read_back.message, "配置文件 x 解析失败");
    }

    #[test]
    fn requests_that_are_not_objects_are_rejected() {
        assert!(parse_request("[1]").is_none());
        let (id, method, params) = parse_request(r#"{"id":7,"method":"hello"}"#).unwrap();
        // params 缺省就是 Null，分派前由 parse_params 当成空对象。
        assert_eq!(
            (id, method.as_str(), params),
            (7.into(), "hello", Value::Null)
        );
    }
}
