//! 插件宿主：拉起插件进程、握手、收通知，替别的模块调插件。
//!
//! 分两层：[`ConnHandle`] 只管一条双向字节流上的请求和回复，不知道进程，
//! 测试用 [`tokio::io::duplex`] 接一个假插件；[`Host`] 按配置把每个插件
//! 拉起来、握手、标状态，进程退出时告诉别人，按退避把它重新拉起。

use std::collections::{BTreeMap, HashMap};
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use crate::config::{Config, PluginConfig};
use crate::model::{Error, Kind};
use crate::plugin_proto::{
    Detect, GoneParams, HelloOk, HelloParams, Notification, PROTOCOL, RegisterParams, Request,
    Wire, decode_line, encode,
};

/// 握手以 10 秒为限。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// 默认的调用超时，环境变量 `TBUS_PLUGIN_TIMEOUT_MS` 可以在启动时改小。
const DEFAULT_CALL_TIMEOUT_MS: u64 = 120_000;

/// 重启退避的起点（毫秒），环境变量 `BUS_RESTART_MS` 可以在启动时改小。
const DEFAULT_RESTART_MS: u64 = 1_000;

/// 重启退避的天花板（毫秒）。
const MAX_RESTART_MS: u64 = 60_000;

/// 插件现在的处境。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginState {
    /// 拉起了，握手还没完。
    Starting,
    /// 握手过了，可以调。
    Ready,
    /// 跑过，现在退出了。
    Down,
    /// 拉不起来或者握手失败，这次启动不再重试。
    Unavailable,
}

impl PluginState {
    /// 给 JSON 状态输出用的英文词。
    pub fn label(self) -> &'static str {
        match self {
            PluginState::Starting => "starting",
            PluginState::Ready => "ready",
            PluginState::Down => "down",
            PluginState::Unavailable => "unavailable",
        }
    }
}

/// 宿主从插件那边听到的事，交给常驻进程的主循环。
#[derive(Debug, Clone)]
pub enum Incoming {
    /// 插件登记了它的种类表。
    Register { plugin: String, kinds: Vec<Kind> },
    /// 插件报告一个实例没了。
    Gone {
        plugin: String,
        instance: String,
        reason: String,
    },
    /// 插件进程退出了。
    Exited { plugin: String },
    /// 插件这次拉起没成，标成了不可用，这次启动不再重试。
    Unavailable { plugin: String },
}

/// 插件调不上的时候统一给的错误。
fn unavailable(plugin: &str, why: &str) -> Error {
    Error::Unavailable(format!("插件 {plugin}：{why}"))
}

/// 调用超时，环境变量只在第一次用到时读一次，常驻进程启动后就不变了。
fn call_timeout() -> Duration {
    static MS: OnceLock<u64> = OnceLock::new();
    Duration::from_millis(*MS.get_or_init(|| {
        std::env::var("TBUS_PLUGIN_TIMEOUT_MS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(DEFAULT_CALL_TIMEOUT_MS)
    }))
}

/// 重启退避的起点，环境变量 `BUS_RESTART_MS` 也只在第一次用到时读一次。
fn restart_base() -> Duration {
    static MS: OnceLock<u64> = OnceLock::new();
    Duration::from_millis(*MS.get_or_init(|| {
        std::env::var("BUS_RESTART_MS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(DEFAULT_RESTART_MS)
    }))
}

/// 第 `restarts` 次重启要等多久：起点起步，每次翻倍，最长 60 秒。
fn backoff(base: Duration, restarts: u32) -> Duration {
    let base = base.as_millis() as u64;
    Duration::from_millis(
        base.saturating_mul(1u64 << restarts.min(6))
            .min(MAX_RESTART_MS),
    )
}

/// 一个还没等到回复的调用挂在表里的位置。
type Waiter = oneshot::Sender<Result<Value, Error>>;

/// 按 `id` 挂调用的表，读写两个任务都碰它。
#[derive(Default)]
struct CallTable {
    /// 下一个请求用的 `id`。
    next_id: u64,
    /// 连接断了就不收新调用，表里的也一起判死。
    dead: bool,
    waiting: HashMap<u64, Waiter>,
}

/// 连接里读任务和调用方共享的东西。
struct ConnShared {
    table: Mutex<CallTable>,
    /// 插件最后一次 `register` 报上来的种类表，新表整体替换旧表。
    kinds: Mutex<Vec<Kind>>,
}

/// 要写出去的一条请求，行里已经带着它的 `id`。
struct Outgoing {
    line: String,
}

/// 一条双向字节流上的请求和回复。可以复制，复制出来的把手共用同一条连接。
#[derive(Clone)]
pub struct ConnHandle {
    plugin: Arc<str>,
    calls: mpsc::UnboundedSender<Outgoing>,
    shared: Arc<ConnShared>,
}

impl ConnHandle {
    /// 在一条双向字节流上架起连接：读和写各一个任务，通知转给 `incoming`。
    fn spawn<R, W>(
        plugin: &str,
        read: R,
        write: W,
        incoming: mpsc::UnboundedSender<Incoming>,
    ) -> ConnHandle
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let plugin: Arc<str> = Arc::from(plugin);
        let shared = Arc::new(ConnShared {
            table: Mutex::new(CallTable::default()),
            kinds: Mutex::new(Vec::new()),
        });
        let (calls, outgoing) = mpsc::unbounded_channel();
        spawn_reader(Arc::clone(&plugin), read, Arc::clone(&shared), incoming);
        spawn_writer(Arc::clone(&plugin), outgoing, write, Arc::clone(&shared));
        ConnHandle {
            plugin,
            calls,
            shared,
        }
    }

    /// 插件最后一次 `register` 报上来的种类表。
    fn kinds(&self) -> Vec<Kind> {
        self.shared.kinds.lock().expect("种类表的锁没被毒").clone()
    }

    /// 发一条请求，等带着它自己 `id` 的回复。连接断了或者超时都算不可用。
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, Error> {
        self.call_with_timeout(method, params, call_timeout()).await
    }

    /// 同上，超时由调用方给：握手用它拿自己的 10 秒预算，不吃
    /// `TBUS_PLUGIN_TIMEOUT_MS`——那个旋钮管的是业务调用（start、deliver
    /// 这些），握手是拉起的基础步骤，旋钮调得再小也不该让插件连握手都
    /// 完不成（设计：握手以 10 秒为限）。
    pub async fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, Error> {
        let (waiter, receiver) = oneshot::channel();
        let (id, line) = {
            let mut table = self.shared.table.lock().expect("调用表的锁没被毒");
            if table.dead {
                return Err(unavailable(&self.plugin, "连接已经关了，调用发不出去"));
            }
            let id = table.next_id;
            table.next_id += 1;
            let request = Request {
                id,
                method: method.to_owned(),
                params,
            };
            let line = encode(&request)?;
            table.waiting.insert(id, waiter);
            (id, line)
        };
        if self.calls.send(Outgoing { line }).is_err() {
            let mut table = self.shared.table.lock().expect("调用表的锁没被毒");
            table.waiting.remove(&id);
            return Err(unavailable(&self.plugin, "连接已经关了，调用发不出去"));
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(reply)) => reply,
            // 挂在表上的位置随连接一起没了，回复不会再有。
            Ok(Err(_)) => Err(unavailable(&self.plugin, "连接断了，调用没有回音")),
            Err(_) => {
                self.shared
                    .table
                    .lock()
                    .expect("调用表的锁没被毒")
                    .waiting
                    .remove(&id);
                Err(unavailable(
                    &self.plugin,
                    &format!("对 `{method}` 的调用超时"),
                ))
            }
        }
    }
}

/// 读任务：一行一条解出来，回复唤醒等它的人，通知转给宿主。
fn spawn_reader<R>(
    plugin: Arc<str>,
    read: R,
    shared: Arc<ConnShared>,
    incoming: mpsc::UnboundedSender<Incoming>,
) where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            handle_line(&plugin, &line, &shared, &incoming);
        }
        // 流关了：没等到回复的调用一起判死，别让它们白等。
        let mut table = shared.table.lock().expect("调用表的锁没被毒");
        table.dead = true;
        for (_, waiter) in table.waiting.drain() {
            let _ = waiter.send(Err(unavailable(&plugin, "连接断了，调用没有回音")));
        }
    });
}

/// 写任务：把要发的请求一行一行写出去；写不了了也把表里的调用判死。
fn spawn_writer<W>(
    plugin: Arc<str>,
    mut calls: mpsc::UnboundedReceiver<Outgoing>,
    mut write: W,
    shared: Arc<ConnShared>,
) where
    W: AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        while let Some(outgoing) = calls.recv().await {
            let mut line = outgoing.line;
            line.push('\n');
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
        let mut table = shared.table.lock().expect("调用表的锁没被毒");
        table.dead = true;
        for (_, waiter) in table.waiting.drain() {
            let _ = waiter.send(Err(unavailable(&plugin, "连接断了，调用没有回音")));
        }
    });
}

/// 一行文本分派到该去的地方。读不懂的只记一条日志，连接不断。
fn handle_line(
    plugin: &str,
    line: &str,
    shared: &ConnShared,
    incoming: &mpsc::UnboundedSender<Incoming>,
) {
    match decode_line(line) {
        Ok(Wire::Reply(reply)) => {
            let waiter = shared
                .table
                .lock()
                .expect("调用表的锁没被毒")
                .waiting
                .remove(&reply.id);
            match waiter {
                Some(waiter) => {
                    let result = match (reply.ok, reply.error) {
                        (Some(ok), _) => Ok(ok),
                        (None, Some(error)) => Err(Error::Plugin {
                            kind: error.kind,
                            message: error.message,
                            hint: error.hint,
                        }),
                        // decode_line 不放这种行进来；真来了就当连接坏了。
                        (None, None) => Err(unavailable(plugin, "回复既没有 ok 也没有 error")),
                    };
                    let _ = waiter.send(result);
                }
                // 晚到的回复、重复的回复、没人等的 id 都走这里。
                None => {
                    tracing::warn!(plugin = %plugin, id = reply.id, "回复没有对应的调用，丢掉")
                }
            }
        }
        Ok(Wire::Notification(notification)) => {
            handle_notification(plugin, notification, shared, incoming)
        }
        Ok(Wire::Request(request)) => tracing::warn!(
            plugin = %plugin,
            method = %request.method,
            id = request.id,
            "插件发来请求，总线没有反方向的服务，丢掉"
        ),
        Err(error) => {
            tracing::warn!(plugin = %plugin, error = %error, line = %line, "插件发来一行读不懂的消息，丢掉")
        }
    }
}

/// 通知换成宿主的事件。参数不对的只记一条日志。
fn handle_notification(
    plugin: &str,
    notification: Notification,
    shared: &ConnShared,
    incoming: &mpsc::UnboundedSender<Incoming>,
) {
    match notification.method.as_str() {
        "register" => match serde_json::from_value::<RegisterParams>(notification.params) {
            Ok(params) => {
                *shared.kinds.lock().expect("种类表的锁没被毒") = params.kinds.clone();
                let _ = incoming.send(Incoming::Register {
                    plugin: plugin.to_owned(),
                    kinds: params.kinds,
                });
            }
            Err(error) => {
                tracing::warn!(plugin = %plugin, error = %error, "register 的参数不对，丢掉")
            }
        },
        "gone" => match serde_json::from_value::<GoneParams>(notification.params) {
            Ok(params) => {
                let _ = incoming.send(Incoming::Gone {
                    plugin: plugin.to_owned(),
                    instance: params.instance,
                    reason: params.reason,
                });
            }
            Err(error) => {
                tracing::warn!(plugin = %plugin, error = %error, "gone 的参数不对，丢掉")
            }
        },
        other => tracing::warn!(plugin = %plugin, method = other, "不认识的通知，丢掉"),
    }
}

/// 宿主手里一个插件的条目。
#[derive(Clone)]
struct PluginEntry {
    state: PluginState,
    /// 插件在 hello 里声明的认领规则；只要回过 hello 就有，握手成没成不影响——
    /// 认人要靠它分辨「插件挂了的终端」。
    detect: Option<Detect>,
    /// 和插件的连接；拉不起来或者握手失败就没有。
    conn: Option<ConnHandle>,
    /// 到目前为止重启过几次：退避按它翻倍。
    restarts: u32,
}

/// 所有插件的宿主。状态从进程退出到握手完成都在变，用锁包着，
/// 所以 [`Host`] 自己可以随便复制。
#[derive(Clone)]
pub struct Host {
    inner: Arc<HostInner>,
}

struct HostInner {
    plugins: Mutex<BTreeMap<String, PluginEntry>>,
    /// 各插件的拉起配置：重启的时候要照着再拉一遍。
    launches: BTreeMap<String, PluginConfig>,
    /// 总线的根目录，重启时原样再给一遍。
    root: PathBuf,
    /// 插件日志的目录，重启时原样再给一遍。
    log_dir: PathBuf,
    /// 通知的出口，重启出来的进程发到同一个地方。
    incoming: mpsc::UnboundedSender<Incoming>,
}

impl Host {
    /// 按配置把每个插件拉起来。要在 tokio 运行时里调。
    ///
    /// 这条不等于握手完成：回来的时候每个插件都是 `starting`，
    /// ready 还是 unavailable 要等各自的握手结束（10 秒为限）。
    /// 插件的日志写进 `log_dir` 下的 `plugin-<名字>.log`。
    pub fn start(
        config: &Config,
        root: &Path,
        log_dir: &Path,
    ) -> (Host, mpsc::UnboundedReceiver<Incoming>) {
        let (incoming, receiver) = mpsc::unbounded_channel();
        let plugins = config
            .plugin
            .keys()
            .map(|name| {
                (
                    name.clone(),
                    PluginEntry {
                        state: PluginState::Starting,
                        detect: None,
                        conn: None,
                        restarts: 0,
                    },
                )
            })
            .collect();
        let host = Host {
            inner: Arc::new(HostInner {
                plugins: Mutex::new(plugins),
                launches: config.plugin.clone(),
                root: root.to_path_buf(),
                log_dir: log_dir.to_path_buf(),
                incoming: incoming.clone(),
            }),
        };
        for (name, plugin_config) in &config.plugin {
            let launch = Launch {
                name: name.clone(),
                config: plugin_config.clone(),
                root: root.to_path_buf(),
                log_dir: log_dir.to_path_buf(),
                inner: Arc::clone(&host.inner),
                incoming: incoming.clone(),
            };
            tokio::spawn(launch.run());
        }
        (host, receiver)
    }

    /// 各个报过认领规则的插件：插件名和它声明的环境变量。
    ///
    /// 不止就绪的：插件挂了，它声明过的变量也算数——调用方环境里带着它
    /// 声明的变量就得报错，不能把调用方当成操作者（设计第 5.2 节）。
    /// 还没握手的插件，配置里声明过的 `detect` 顶上；握过手的以 `hello`
    /// 报的为准。
    pub fn identity_vars(&self) -> Vec<(String, Detect)> {
        let declared: Vec<(String, Option<Detect>)> = self
            .inner
            .plugins
            .lock()
            .expect("插件表的锁没被毒")
            .iter()
            .map(|(name, entry)| (name.clone(), entry.detect.clone()))
            .collect();
        let mut vars = Vec::new();
        for (name, detect) in declared {
            match detect {
                Some(detect) => vars.push((name, detect)),
                None => {
                    // 配置里声明过的，握手之前也算数；没声明就没有。
                    if let Some(id_env) = self
                        .inner
                        .launches
                        .get(&name)
                        .and_then(|c| c.detect.clone())
                    {
                        vars.push((
                            name,
                            Detect {
                                id_env,
                                env: Vec::new(),
                            },
                        ));
                    }
                }
            }
        }
        vars
    }

    /// 插件现在的处境；不认识的插件算不可用。
    pub fn state(&self, plugin: &str) -> PluginState {
        self.inner
            .plugins
            .lock()
            .expect("插件表的锁没被毒")
            .get(plugin)
            .map_or(PluginState::Unavailable, |entry| entry.state)
    }

    /// 插件最后一次登记的种类表。
    pub fn kinds(&self, plugin: &str) -> Vec<Kind> {
        self.inner
            .plugins
            .lock()
            .expect("插件表的锁没被毒")
            .get(plugin)
            .and_then(|entry| entry.conn.as_ref())
            .map_or_else(Vec::new, ConnHandle::kinds)
    }

    /// 替调用方给插件发一条请求。插件不在、没就绪或者调用失败都算错误。
    pub async fn call(&self, plugin: &str, method: &str, params: Value) -> Result<Value, Error> {
        let conn = self
            .inner
            .plugins
            .lock()
            .expect("插件表的锁没被毒")
            .get(plugin)
            .filter(|entry| entry.state == PluginState::Ready)
            .and_then(|entry| entry.conn.clone());
        match conn {
            Some(conn) => conn.call(method, params).await,
            None => Err(unavailable(
                plugin,
                &format!("现在不可用，调不了 `{method}`"),
            )),
        }
    }

    /// 一次重启前要等多久：`BUS_RESTART_MS`（默认 1000）起步，这个插件每
    /// 重启过一次就翻倍，最长 60 秒。
    pub fn restart_delay(&self, plugin: &str) -> Duration {
        let restarts = self
            .inner
            .plugins
            .lock()
            .expect("插件表的锁没被毒")
            .get(plugin)
            .map_or(0, |entry| entry.restarts);
        backoff(restart_base(), restarts)
    }

    /// 把一个插件重新拉起来（重启流程用）：条目回到 `starting`，重新走一遍
    /// 拉起和握手，退避的计数在这里加一。表里没有这个插件就不动。
    /// 握手成不成是那条拉起任务的事；失败照旧标 `unavailable`，不无限重试。
    pub fn relaunch(&self, plugin: &str) -> bool {
        let Some(config) = self.inner.launches.get(plugin) else {
            return false;
        };
        let launch = {
            let mut plugins = self.inner.plugins.lock().expect("插件表的锁没被毒");
            let Some(entry) = plugins.get_mut(plugin) else {
                return false;
            };
            entry.state = PluginState::Starting;
            entry.conn = None;
            entry.restarts = entry.restarts.saturating_add(1);
            Launch {
                name: plugin.to_owned(),
                config: config.clone(),
                root: self.inner.root.clone(),
                log_dir: self.inner.log_dir.clone(),
                inner: Arc::clone(&self.inner),
                incoming: self.inner.incoming.clone(),
            }
        };
        tokio::spawn(launch.run());
        true
    }
}

/// 拉起命令里写的程序怎么找：带路径分隔符的原样用；裸名先看根目录下的
/// `plugins/<名>/<名>`、`plugins/<名>`（安装脚本把插件装在这里），都没有就
/// 交回原名，按 `PATH` 找。
fn resolve_program(program: &str, root: &Path) -> PathBuf {
    if program.contains('/') {
        return PathBuf::from(program);
    }
    let plugins = root.join("plugins");
    let candidates = [plugins.join(program).join(program), plugins.join(program)];
    for candidate in candidates {
        if is_executable(&candidate) {
            return candidate;
        }
    }
    PathBuf::from(program)
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// 一个插件从拉起到握手的整件事，在单独的任务里做。
struct Launch {
    name: String,
    config: PluginConfig,
    root: PathBuf,
    log_dir: PathBuf,
    inner: Arc<HostInner>,
    incoming: mpsc::UnboundedSender<Incoming>,
}

impl Launch {
    async fn run(self) {
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, self.handshake()).await {
            Ok(Ok(())) => {}
            Ok(Err(why)) => self.give_up(&why),
            Err(_) => self.give_up("握手超过 10 秒"),
        }
    }

    /// 拉起进程、握手、把条目标成 ready。出的任何岔子都变成文字。
    async fn handshake(&self) -> Result<(), String> {
        let conn = self.launch_process()?;
        let params = serde_json::to_value(&HelloParams {
            protocol: PROTOCOL,
            bus: env!("CARGO_PKG_VERSION").to_owned(),
            plugin: self.name.clone(),
            root: self.root.display().to_string(),
            config: self.config.settings_json(),
        })
        .map_err(|error| format!("hello 编不出来：{error}"))?;
        let reply = conn
            .call_with_timeout("hello", params, HANDSHAKE_TIMEOUT)
            .await
            .map_err(|error| error.to_string())?;
        let hello: HelloOk = serde_json::from_value(reply)
            .map_err(|error| format!("hello 的回答形状不对：{error}"))?;
        // 认领规则先记下：哪怕协议对不上、握手失败，认人也要知道这个插件
        // 看哪几个变量，好在调用方带着它们时报「插件不可用」而不是当操作者。
        {
            let mut plugins = self.inner.plugins.lock().expect("插件表的锁没被毒");
            if let Some(entry) = plugins.get_mut(&self.name) {
                entry.detect = Some(hello.detect.clone());
            }
        }
        if hello.protocol != PROTOCOL {
            return Err(format!(
                "插件只认协议 {}，总线是 {PROTOCOL}",
                hello.protocol
            ));
        }
        let mut plugins = self.inner.plugins.lock().expect("插件表的锁没被毒");
        if let Some(entry) = plugins.get_mut(&self.name)
            && entry.state == PluginState::Starting
        {
            // 进程可能已经死了（条目不是 starting 了），那就别复活它。
            entry.state = PluginState::Ready;
            entry.detect = Some(hello.detect);
            entry.conn = Some(conn);
        }
        Ok(())
    }

    /// 拉起进程，接好管道，挂一个退出监视。连接桥好了。
    fn launch_process(&self) -> Result<ConnHandle, String> {
        let Some((program, args)) = self.config.command.split_first() else {
            return Err("配置里没有拉起命令".into());
        };
        let program = resolve_program(program, &self.root);
        let log = self.log_dir.join(format!("plugin-{}.log", self.name));
        let log_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .map_err(|error| format!("插件日志 {} 打不开：{error}", log.display()))?;
        let mut command = Command::new(&program);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log_file))
            .kill_on_drop(false);
        // 自己一组，总线的信号不连坐。
        command.process_group(0);
        let mut child = command
            .spawn()
            .map_err(|error| format!("插件进程拉不起来：{error}"))?;
        let stdout = child.stdout.take().expect("标准输出已经设成管道");
        let stdin = child.stdin.take().expect("标准输入已经设成管道");
        let conn = ConnHandle::spawn(&self.name, stdout, stdin, self.incoming.clone());
        let inner = Arc::clone(&self.inner);
        let incoming = self.incoming.clone();
        let name = self.name.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            tracing::warn!(plugin = %name, status = ?status, "插件进程退出");
            // 只有活过的进程（拉起中/就绪）死了才算「退出」：握手失败定成
            // unavailable 的，死了也不发消息、不重启（任务 7 的裁定）。
            let exited = {
                let mut plugins = inner.plugins.lock().expect("插件表的锁没被毒");
                if let Some(entry) = plugins.get_mut(&name)
                    && matches!(entry.state, PluginState::Starting | PluginState::Ready)
                {
                    entry.state = PluginState::Down;
                    true
                } else {
                    false
                }
            };
            if exited {
                let _ = incoming.send(Incoming::Exited { plugin: name });
            }
        });
        Ok(conn)
    }

    /// 握手出岔子：标成 unavailable，这次启动不再重试。真把条目从
    /// `starting` 改成 `unavailable` 才发 [`Incoming::Unavailable`]——
    /// 条目已经不在 starting（进程退出先把它标成了 down 之类）就不发，
    /// 别让对账多跑冤枉路。
    fn give_up(&self, why: &str) {
        tracing::warn!(plugin = %self.name, why = %why, "插件用不了，标成 unavailable");
        let mut transferred = false;
        {
            let mut plugins = self.inner.plugins.lock().expect("插件表的锁没被毒");
            if let Some(entry) = plugins.get_mut(&self.name)
                && entry.state == PluginState::Starting
            {
                entry.state = PluginState::Unavailable;
                entry.conn = None;
                transferred = true;
            }
        }
        if transferred {
            let _ = self.incoming.send(Incoming::Unavailable {
                plugin: self.name.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};

    use crate::plugin_proto::{Notification, Reply, Request, encode};

    use super::*;

    /// tokio 的 `DuplexStream` 没有现成的 `into_split`，测试要一手读一手写，
    /// 这里补一个：拆出来的读半边只用读，写半边只用写。
    trait IntoSplit: Sized {
        fn into_split(self) -> (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>);
    }

    impl IntoSplit for DuplexStream {
        fn into_split(self) -> (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) {
            tokio::io::split(self)
        }
    }

    /// 总线这边一条假连接：接好 [`ConnHandle`]，另一头留给假插件。
    pub(crate) fn pair() -> (ConnHandle, DuplexStream, mpsc::UnboundedReceiver<Incoming>) {
        let (tbus_side, plugin_side) = tokio::io::duplex(64 * 1024);
        let (incoming, receiver) = mpsc::unbounded_channel();
        let (read, write) = tbus_side.into_split();
        let conn = ConnHandle::spawn("fake", read, write, incoming);
        (conn, plugin_side, receiver)
    }

    async fn echo_plugin(side: DuplexStream) {
        let (read, mut write) = side.into_split();
        let mut lines = tokio::io::BufReader::new(read).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            let req: Request = serde_json::from_str(&line).unwrap();
            if req.method == "slow" {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            let reply = Reply {
                id: req.id,
                ok: Some(json!({"echo": req.method})),
                error: None,
            };
            write
                .write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes())
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_request_gets_the_reply_with_its_own_id_even_out_of_order() {
        let (bus, side, _incoming) = pair();
        tokio::spawn(echo_plugin(side));
        let (slow, fast) = tokio::join!(bus.call("slow", json!({})), bus.call("fast", json!({})));
        assert_eq!(
            (slow.unwrap(), fast.unwrap()),
            (json!({"echo":"slow"}), json!({"echo":"fast"}))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_plugin_that_never_answers_makes_the_call_unavailable() {
        let (bus, _side, _incoming) = pair();
        assert!(matches!(
            bus.call("slow", json!({})).await,
            Err(Error::Unavailable(_))
        ));
    }

    #[tokio::test]
    async fn notifications_reach_the_host_and_a_closed_stream_fails_the_call() {
        let (bus, side, mut incoming) = pair();
        tokio::spawn(async move {
            let (read, mut write) = side.into_split();
            let n = encode(&Notification {
                method: "gone".into(),
                params: json!({"instance":"r2","reason":"exited"}),
            })
            .unwrap();
            write.write_all(format!("{n}\n").as_bytes()).await.unwrap();
            let _ = tokio::io::BufReader::new(read).lines().next_line().await; // 读完一条就关掉，相当于插件崩了
        });
        assert!(
            matches!(incoming.recv().await, Some(Incoming::Gone { instance, reason, .. }) if instance == "r2" && reason == "exited")
        );
        assert!(matches!(
            bus.call("hello", json!({})).await,
            Err(Error::Unavailable(_))
        ));
    }

    #[test]
    fn an_unknown_reply_or_a_broken_line_does_not_panic() {
        assert!(decode_line("not json").is_err());
        assert!(
            decode_line(r#"{"id":42,"ok":{}}"#).is_ok(),
            "不认识的 id 只是找不到等待的人"
        );
    }

    #[test]
    fn restart_backoff_doubles_and_caps_at_a_minute() {
        let base = Duration::from_millis(1_000);
        assert_eq!(backoff(base, 0), base);
        assert_eq!(backoff(base, 1), Duration::from_millis(2_000));
        assert_eq!(backoff(base, 2), Duration::from_millis(4_000));
        assert_eq!(
            backoff(base, 30),
            Duration::from_millis(60_000),
            "翻倍翻到头是最长 60 秒"
        );
    }

    #[cfg(unix)]
    fn executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_bare_program_name_is_found_under_the_root_plugins_dir() {
        let root = std::env::temp_dir().join(format!("bus-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // 含分隔符的原样用，不去 plugins/ 里找。
        assert_eq!(
            resolve_program("/opt/x/tbus-plugin-herdr", &root),
            PathBuf::from("/opt/x/tbus-plugin-herdr")
        );
        // 裸名先看 plugins/<名>/<名>，没有再看 plugins/<名>，都没有就交回原名走 PATH。
        assert_eq!(
            resolve_program("tbus-plugin-herdr", &root),
            PathBuf::from("tbus-plugin-herdr")
        );
        let direct = root.join("plugins/tbus-plugin-herdr");
        executable(&direct);
        assert_eq!(resolve_program("tbus-plugin-herdr", &root), direct);
        let nested = root.join("plugins/other/other");
        executable(&nested);
        assert_eq!(resolve_program("other", &root), nested);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
