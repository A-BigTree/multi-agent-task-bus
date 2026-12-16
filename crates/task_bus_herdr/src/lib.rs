//! `tbus-plugin-herdr`：herdr 运行时的插件。
//!
//! 入口是 [`run`]：从标准输入一行一条读总线的请求，每条请求起一个
//! tokio 任务处理，回复序列化成一行 JSON、经通道交给一个单独的写任务
//! （写完就冲）。读不懂的行记一条日志跳过；输入结束（EOF）就退出。
//! 协议类型在 [`proto`]，设置解析在 [`settings`]；跑 `hc` 的那一层在
//! [`hc`]，终端记录的解析在 [`record`]，名字消毒在 [`name`]，就绪判定
//! 在 [`ready`]，插件状态和各请求的活儿在 [`ops`]，盯梢实例生死的在
//! [`watch`]。

pub mod hc;
pub mod name;
pub mod ops;
pub mod proto;
pub mod ready;
pub mod record;
pub mod settings;
pub mod watch;

use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use proto::{
    DeliverParams, Detect, Failure, HelloOk, HelloParams, ID_ENV, IdentifyParams, Kind,
    Notification, PROTOCOL, ProbeParams, RUNTIME, RegisterParams, Reply, Request, StartParams,
    StopParams,
};
use settings::Settings;

/// 插件入口：搭一个 tokio runtime 跑主循环，返回退出码。
/// 输入正常结束就是 0；runtime 起不来才给 1。
pub fn run() -> i32 {
    // lib 入口用不了 `#[tokio::main]`，自己搭一个。
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("herdr：起不来 tokio runtime：{error}");
            return 1;
        }
    };
    runtime.block_on(event_loop())
}

/// 主循环：一行一条读标准输入；每条请求交给一个新任务；回复都从通道
/// 交给一个单独的写任务。输入结束（EOF）就收摊，返回退出码。
async fn event_loop() -> i32 {
    // 通道不设上限：回复都是小 JSON，写任务边收边冲，不必让处理任务等它。
    let (tx, rx) = mpsc::unbounded_channel();
    let writer = tokio::spawn(writer_task(rx));
    // 插件状态：hello 握手成功后建一次，每个请求任务拿一份 Arc 快照用。
    // 锁只在取放这一瞬，不跨 await。
    let state: Arc<Mutex<Option<Arc<ops::State>>>> = Arc::new(Mutex::new(None));
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    loop {
        match stdin.next_line().await {
            Ok(Some(line)) => match proto::decode(&line) {
                Ok(request) => {
                    // 每条请求一个任务：一个答得慢不挡后面的行。
                    tokio::spawn(handle(request, tx.clone(), Arc::clone(&state)));
                }
                Err(failure) => {
                    // 读不懂的行记一条日志跳过，连接不断。
                    eprintln!(
                        "herdr：跳过读不懂的一行：{}（{}）",
                        failure.kind, failure.message
                    );
                }
            },
            Ok(None) => break, // 输入结束：总线那头关了管道，正常收摊
            Err(error) => {
                eprintln!("herdr：标准输入读挂了：{error}");
                break;
            }
        }
    }
    // 收摊：先放掉插件状态——盯梢器随 [`watch::Watcher`] 的 drop abort
    // 全部盯梢任务、`hc events` 子进程一起被收掉，不再有发送端从后台
    // 冒出来；然后撤掉主发送端，写任务把积压冲完就退。
    state.lock().expect("插件状态锁不上").take();
    drop(tx); // 发送端都没了，写任务把积压冲完就退
    let _ = writer.await;
    0
}

/// 单独的写任务：从通道收回复行，一行一行写上标准输出，写完就冲。
async fn writer_task(mut rx: mpsc::UnboundedReceiver<String>) {
    let mut stdout = tokio::io::stdout();
    while let Some(line) = rx.recv().await {
        if stdout.write_all(line.as_bytes()).await.is_err()
            || stdout.write_all(b"\n").await.is_err()
            || stdout.flush().await.is_err()
        {
            break; // 总线断了管道，排队的写不出去了
        }
    }
}

/// 处理一条请求，把回复（和 `hello` 紧跟着的那条 `register` 通知）交给
/// 写任务。写任务不在了（总线断了管道）就只当这条回复丢掉。
async fn handle(
    request: Request,
    tx: mpsc::UnboundedSender<String>,
    state: Arc<Mutex<Option<Arc<ops::State>>>>,
) {
    match request.method.as_str() {
        "hello" => hello(request, tx, state).await,
        "identify" => handle_identify(request, tx, state).await,
        "start" => handle_start(request, tx, state).await,
        "deliver" => handle_deliver(request, tx, state).await,
        "stop" => handle_stop(request, tx, state).await,
        "probe" => handle_probe(request, tx, state).await,
        _ => {
            let failure = Failure::new(
                "unknown_method",
                format!("这个插件不认得方法 {}", request.method),
                "这一版实现 hello、identify、start、deliver、stop、probe",
            );
            send_reply(&tx, request.id, Err(failure));
        }
    }
}

/// 读一份插件状态的快照：握手成功后有值。锁只在取的这一瞬，不跨 await。
fn plugin_state(state: &Mutex<Option<Arc<ops::State>>>) -> Option<Arc<ops::State>> {
    state.lock().expect("插件状态锁不上").clone()
}

/// 没握手就来请求的错误：总线按协议先 hello，落到这边就是乱序了。
fn not_ready(method: &str) -> Failure {
    Failure::new(
        "not_ready",
        format!("{method} 来得太早：插件还没握手成功"),
        "先发 hello 握手",
    )
}

/// `hello`：解设置、把插件状态存下来（后面的请求全用它），回握手并
/// 紧跟着报一遍种类表。状态一定在回复之前就位，总线收到回复才发下一条。
async fn hello(
    request: Request,
    tx: mpsc::UnboundedSender<String>,
    state: Arc<Mutex<Option<Arc<ops::State>>>>,
) {
    let hello: HelloParams = match serde_json::from_value(request.params) {
        Ok(hello) => hello,
        Err(error) => {
            send_reply(
                &tx,
                request.id,
                Err(Failure::new(
                    "invalid_params",
                    format!("hello 的参数不对：{error}"),
                    "",
                )),
            );
            return;
        }
    };
    let settings = match Settings::parse(&hello.config) {
        Ok(settings) => settings,
        Err(failure) => {
            send_reply(&tx, request.id, Err(failure));
            return;
        }
    };
    // 握手成了：报协议版本、自报的名字和版本、认领规则。
    let ok = HelloOk {
        protocol: PROTOCOL,
        plugin: RUNTIME.to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        detect: Detect {
            id_env: ID_ENV.to_owned(),
            env: Vec::new(),
        },
    };
    // 把插件状态存起来：设置加上按设置拼的 `hc` 入口；盯梢器拿着写
    // 通道发送端的克隆，`gone` 通知和回复走同一根管。
    // register 的种类来自设置里的 agent 表，name/summary/command 原样报上去。
    let kinds = settings
        .agent
        .iter()
        .map(|(name, kind)| Kind {
            name: name.clone(),
            summary: kind.summary.clone(),
            command: kind.command.clone(),
        })
        .collect();
    *state.lock().expect("插件状态锁不上") = Some(Arc::new(ops::State::new(settings, tx.clone())));
    send_reply(
        &tx,
        request.id,
        Ok(serde_json::to_value(ok).expect("HelloOk 总能变成 JSON")),
    );
    send_notice(
        &tx,
        &Notification {
            method: "register".to_owned(),
            params: serde_json::to_value(RegisterParams { kinds })
                .expect("RegisterParams 总能变成 JSON"),
        },
    );
}

/// `identify`：要插件状态（没握手回 `not_ready`），解参数交给
/// [`ops::identify`]，回答或错误原样回给总线。
async fn handle_identify(
    request: Request,
    tx: mpsc::UnboundedSender<String>,
    state: Arc<Mutex<Option<Arc<ops::State>>>>,
) {
    let Some(state) = plugin_state(&state) else {
        send_reply(&tx, request.id, Err(not_ready(&request.method)));
        return;
    };
    let params: IdentifyParams = match serde_json::from_value(request.params) {
        Ok(params) => params,
        Err(error) => {
            send_reply(
                &tx,
                request.id,
                Err(Failure::new(
                    "invalid_params",
                    format!("identify 的参数不对：{error}"),
                    "",
                )),
            );
            return;
        }
    };
    send_reply(&tx, request.id, ops::identify(&state, params).await);
}

/// `start`：同 `identify` 的路数，回答是 [`StartOk`]，在这里统一变成 JSON。
async fn handle_start(
    request: Request,
    tx: mpsc::UnboundedSender<String>,
    state: Arc<Mutex<Option<Arc<ops::State>>>>,
) {
    let Some(state) = plugin_state(&state) else {
        send_reply(&tx, request.id, Err(not_ready(&request.method)));
        return;
    };
    let params: StartParams = match serde_json::from_value(request.params) {
        Ok(params) => params,
        Err(error) => {
            send_reply(
                &tx,
                request.id,
                Err(Failure::new(
                    "invalid_params",
                    format!("start 的参数不对：{error}"),
                    "",
                )),
            );
            return;
        }
    };
    let outcome = ops::start(&state, params)
        .await
        .map(|ok| serde_json::to_value(ok).expect("StartOk 总能变成 JSON"));
    send_reply(&tx, request.id, outcome);
}

/// `deliver`：同 `identify` 的路数，参数解好交给 [`ops::deliver`]——它
/// 回的本来就是 JSON 值，原样交给写任务。
async fn handle_deliver(
    request: Request,
    tx: mpsc::UnboundedSender<String>,
    state: Arc<Mutex<Option<Arc<ops::State>>>>,
) {
    let Some(state) = plugin_state(&state) else {
        send_reply(&tx, request.id, Err(not_ready(&request.method)));
        return;
    };
    let params: DeliverParams = match serde_json::from_value(request.params) {
        Ok(params) => params,
        Err(error) => {
            send_reply(
                &tx,
                request.id,
                Err(Failure::new(
                    "invalid_params",
                    format!("deliver 的参数不对：{error}"),
                    "",
                )),
            );
            return;
        }
    };
    send_reply(&tx, request.id, ops::deliver(&state, params).await);
}

/// `stop`：同 `deliver` 的路数，参数解好交给 [`ops::stop`]。
async fn handle_stop(
    request: Request,
    tx: mpsc::UnboundedSender<String>,
    state: Arc<Mutex<Option<Arc<ops::State>>>>,
) {
    let Some(state) = plugin_state(&state) else {
        send_reply(&tx, request.id, Err(not_ready(&request.method)));
        return;
    };
    let params: StopParams = match serde_json::from_value(request.params) {
        Ok(params) => params,
        Err(error) => {
            send_reply(
                &tx,
                request.id,
                Err(Failure::new(
                    "invalid_params",
                    format!("stop 的参数不对：{error}"),
                    "",
                )),
            );
            return;
        }
    };
    send_reply(&tx, request.id, ops::stop(&state, params).await);
}

/// `probe`：同 `start` 的路数，回答是 [`ProbeOk`]，在这里统一变成 JSON。
async fn handle_probe(
    request: Request,
    tx: mpsc::UnboundedSender<String>,
    state: Arc<Mutex<Option<Arc<ops::State>>>>,
) {
    let Some(state) = plugin_state(&state) else {
        send_reply(&tx, request.id, Err(not_ready(&request.method)));
        return;
    };
    let params: ProbeParams = match serde_json::from_value(request.params) {
        Ok(params) => params,
        Err(error) => {
            send_reply(
                &tx,
                request.id,
                Err(Failure::new(
                    "invalid_params",
                    format!("probe 的参数不对：{error}"),
                    "",
                )),
            );
            return;
        }
    };
    let outcome = ops::probe(&state, params)
        .await
        .map(|ok| serde_json::to_value(ok).expect("ProbeOk 总能变成 JSON"));
    send_reply(&tx, request.id, outcome);
}

/// 把一条回复交给写任务。
fn send_reply(tx: &mpsc::UnboundedSender<String>, id: u64, outcome: Result<Value, Failure>) {
    let reply = match outcome {
        Ok(ok) => Reply {
            id,
            ok: Some(ok),
            error: None,
        },
        Err(error) => Reply {
            id,
            ok: None,
            error: Some(error),
        },
    };
    let _ = tx.send(proto::encode(&reply));
}

/// 把一条通知交给写任务。
fn send_notice(tx: &mpsc::UnboundedSender<String>, notice: &Notification) {
    let _ = tx.send(proto::encode(notice));
}
