//! `bus-plugin-herdr`：herdr 运行时的插件。
//!
//! 入口是 [`run`]：从标准输入一行一条读总线的请求，每条请求起一个
//! tokio 任务处理，回复序列化成一行 JSON、经通道交给一个单独的写任务
//! （写完就冲）。读不懂的行记一条日志跳过；输入结束（EOF）就退出。
//! 协议类型在 [`proto`]，设置解析在 [`settings`]；跑 `hc` 的那一层在
//! [`hc`]，终端记录的解析在 [`record`]，名字消毒在 [`name`]，就绪判定
//! 在 [`ready`]。

pub mod hc;
pub mod name;
pub mod proto;
pub mod ready;
pub mod record;
pub mod settings;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use proto::{
    Detect, Failure, HelloOk, HelloParams, ID_ENV, Kind, Notification, PROTOCOL, RUNTIME,
    RegisterParams, Reply, Request,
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
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    loop {
        match stdin.next_line().await {
            Ok(Some(line)) => match proto::decode(&line) {
                Ok(request) => {
                    // 每条请求一个任务：一个答得慢不挡后面的行。
                    tokio::spawn(handle(request, tx.clone()));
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
async fn handle(request: Request, tx: mpsc::UnboundedSender<String>) {
    // 这一版只实现 hello，别的方法一律 unknown_method。
    if request.method != "hello" {
        let failure = Failure::new(
            "unknown_method",
            format!("这个插件不认得方法 {}", request.method),
            "这一版只实现 hello 握手",
        );
        send_reply(&tx, request.id, Err(failure));
        return;
    }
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
    send_reply(
        &tx,
        request.id,
        Ok(serde_json::to_value(ok).expect("HelloOk 总能变成 JSON")),
    );
    // 紧跟着发一条 register：种类来自设置里的 agent 表，
    // name/summary/command 原样报上去。
    let kinds = settings
        .agent
        .iter()
        .map(|(name, kind)| Kind {
            name: name.clone(),
            summary: kind.summary.clone(),
            command: kind.command.clone(),
        })
        .collect();
    send_notice(
        &tx,
        &Notification {
            method: "register".to_owned(),
            params: serde_json::to_value(RegisterParams { kinds })
                .expect("RegisterParams 总能变成 JSON"),
        },
    );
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
