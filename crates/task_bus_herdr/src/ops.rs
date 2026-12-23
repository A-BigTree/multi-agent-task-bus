//! herdr 插件的活儿：插件状态 [`State`] 和各请求的处理函数。
//!
//! [`State`] 在 hello 握手成功后建一次，整个插件进程共用一份（`Arc` 共
//! 享）：设置、跑 `hc` 的入口，外加「拉起中途被喊停」的实例集合——`stop`
//! （任务 10）往里标，[`start`] 收尾时查。每个处理函数吃 `&State` 和解好
//! 的参数，回 JSON 或 [`Failure`]，不碰通道：回复由 lib.rs 的主循环统一
//! 交给写任务。唯一的例外是盯梢器的 `gone` 通知——[`State`] 里的
//! [`Watcher`] 拿着写通道的发送端，终端没了直接把通知交给写任务。

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::sleep;

use crate::hc::{Feature, Hc};
use crate::name;
use crate::proto::{
    Alive, DeliverParams, Failure, ID_ENV, IdentifyOk, IdentifyParams, ProbeOk, ProbeParams,
    StartOk, StartParams, StopParams,
};
use crate::ready::{self, Decision};
use crate::record;
use crate::settings::Settings;
use crate::watch::Watcher;

/// 插件的状态：握手成功后建一次，后面的每个请求都拿到它。
pub struct State {
    /// hello 带来的设置。
    pub settings: Settings,
    /// 跑 `hc` 的入口：程序加上每个功能的原生参数。
    pub hc: Hc,
    /// 拉起中途被喊停的实例集合：`stop` 在拉起进行中往里标，[`start`]
    /// 收尾时看到就拆掉刚建出的终端、回 `gone`。
    pub abandoned: Mutex<BTreeSet<String>>,
    /// 盯梢器：我们拉起的每个终端跟一个 `hc events`，终端没了由它报
    /// `gone`（任务 12）。
    pub watcher: Watcher,
}

impl State {
    /// 从设置建插件状态：`hc` 的入口直接取设置里的程序和参数表；
    /// `notify` 是写通道的发送端，盯梢器的 `gone` 通知从这里上桌。
    pub fn new(settings: Settings, notify: mpsc::UnboundedSender<String>) -> State {
        let hc = Hc {
            program: settings.hc.clone(),
            params: settings.params.clone(),
        };
        State {
            settings,
            hc,
            abandoned: Mutex::new(BTreeSet::new()),
            watcher: Watcher::new(notify),
        }
    }
}

/// `identify`：看调用方环境里那个终端是不是一个 Agent，是就认领。
/// 判断依据是终端里的程序自己用 OSC 7501 上报过状态（hc 记录的 `status`
/// 非空）；配置里的种类只用于拉起，不参与识别。没 ID、查不到、不是活着
/// 的、没上报状态的（普通 shell），一律回 `{"none": true}`，不算错。
pub async fn identify(state: &State, params: IdentifyParams) -> Result<Value, Failure> {
    let none = || json!({"none": true});
    // 环境里没有 ID 或是空的：调用方就是个普通 shell，不认领。
    let Some(id) = params.env.get(ID_ENV).filter(|id| !id.is_empty()) else {
        return Ok(none());
    };
    // 查终端记录：不存在（not_found）也不认领，其余错误原样回。
    let value = match state
        .hc
        .run_json(Some(Feature::Identify), &[id.as_str()])
        .await
    {
        Ok(value) => value,
        Err(failure) if failure.kind == "not_found" => return Ok(none()),
        Err(failure) => return Err(failure),
    };
    let record = record::parse_record(&value)?;
    if !record.live() {
        return Ok(none());
    }
    let Some(status) = record.status.as_ref() else {
        return Ok(none());
    };
    // 认领：名字用终端自己的，没起名就用程序自报的标题或 app；扩展里
    // 带上工具和完整命令。
    let tool = if status.app.is_empty() {
        tool_of(record.argv.first())
    } else {
        status.app.clone()
    };
    let name = record
        .name
        .clone()
        .filter(|name| !name.is_empty())
        .or_else(|| (!status.title.is_empty()).then(|| status.title.clone()))
        .or_else(|| (!status.app.is_empty()).then(|| status.app.clone()))
        .unwrap_or_else(|| tool.clone());
    let ok = IdentifyOk {
        runtime_id: record.address.clone(),
        name,
        cwd: record.workdir().to_owned(),
        extra: json!({"tool": tool, "command": record.argv.join(" ")}),
    };
    Ok(serde_json::to_value(ok).expect("IdentifyOk 总能变成 JSON"))
}

/// `start`：按种类拉起一个终端。名字消毒出合法终端名才带 `--name`；撞了
/// 名（`name_taken`）去掉名字再试一次——名字只是给人看的，不能挡住拉起。
/// 拉起中途被 `stop` 喊停的话，把刚建出的终端 kill 加 rm 掉、回 `gone`。
pub async fn start(state: &State, params: StartParams) -> Result<StartOk, Failure> {
    let kind = state.settings.agent.get(&params.kind).ok_or_else(|| {
        Failure::new(
            "not_found",
            format!("不认识种类 {}", params.kind),
            "看看 register 通知里报过的种类表",
        )
    })?;
    // 名字是自由文本：消毒出合法终端名才带 --name，消不出来就不带。
    let name = name::terminal_name(&params.name);
    let label = record::label(&params.instance);
    // 实际拉起的命令：种类自己的命令，接上创建时给的参数。
    let mut command = kind.command.clone();
    command.extend(params.args.iter().cloned());
    // 新终端挂在调用方终端下；调用方没有终端就谁也不挂。不传的话 hc 会
    // 默认挂在插件进程继承的终端（第一次启动总线的那个）下面。
    let parent = params
        .env
        .get(ID_ENV)
        .map(String::as_str)
        .filter(|id| !id.is_empty());
    // 第一把带名字；撞了名就去掉名字再来一次。
    let mut attempt = run_start(
        state,
        &label,
        &params.cwd,
        parent,
        name.as_deref(),
        &command,
    )
    .await;
    if name.is_some() && matches!(&attempt, Err(failure) if failure.kind == "name_taken") {
        attempt = run_start(state, &label, &params.cwd, parent, None, &command).await;
    }
    let value = attempt?;
    // stop 可能在拉起期间喊了停：立刻把刚建出的终端拆掉，回 gone。
    let address = value
        .get("address")
        .and_then(Value::as_str)
        .ok_or_else(|| Failure::new("hc_failed", "hc run 的输出里没有终端号", "检查 hc 的版本"))?
        .to_owned();
    if state
        .abandoned
        .lock()
        .expect("abandoned 锁不上")
        .remove(&params.instance)
    {
        let _ = state
            .hc
            .run_json(Some(Feature::Stop), &[address.as_str()])
            .await;
        let _ = state
            .hc
            .run_json(None, &["rm", "--json", address.as_str()])
            .await;
        return Err(Failure::new("gone", "拉起中途被停掉了", ""));
    }
    let record = record::parse_record(&value)?;
    // 拉起成功：挂上盯梢。往后终端退出、被杀、被删，都由盯梢器报
    // `gone`；认领（identify）来的终端不盯——控制方已定的裁定。
    state
        .watcher
        .watch(state.hc.clone(), params.instance, address);
    Ok(StartOk {
        runtime_id: record.address,
        extra: json!({
            "tool": tool_of(command.first()),
            "command": command.join(" "),
            "params": state.hc.params_of(Feature::Start),
        }),
    })
}

/// 跑一次 `hc run --bg --json`：可选的名字在最前，然后是我们的标签、
/// 工作目录和父终端（调用方终端号；没有就 `--no-parent`），`--` 隔开
/// 种类自己的命令；配置里的原生参数由 [`Hc::argv`] 统一放在这一切之前，
/// 绝不会插进种类命令中间。
async fn run_start(
    state: &State,
    label: &str,
    cwd: &str,
    parent: Option<&str>,
    name: Option<&str>,
    command: &[String],
) -> Result<Value, Failure> {
    let mut args: Vec<String> = Vec::new();
    if let Some(name) = name {
        args.push("--name".to_owned());
        args.push(name.to_owned());
    }
    args.push("--label".to_owned());
    args.push(label.to_owned());
    args.push("--cwd".to_owned());
    args.push(cwd.to_owned());
    match parent {
        Some(parent) => {
            args.push("--parent".to_owned());
            args.push(parent.to_owned());
        }
        None => args.push("--no-parent".to_owned()),
    }
    args.push("--".to_owned());
    args.extend(command.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    state.hc.run_json(Some(Feature::Start), &args).await
}

/// 一个程序路径的文件名（给人看的「工具名」）：取不出就用原样。
fn tool_of(program: Option<&String>) -> String {
    program
        .and_then(|program| Path::new(program).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| program.cloned().unwrap_or_default())
}

/// `rm` 撞上短暂 `live` 窗口（kill 发出了、状态还没落地）时的重试间隔
/// 和次数上限。
const RM_RETRY_MS: u64 = 50;
const RM_RETRIES: u32 = 20;

/// `deliver`：等终端就绪（闲着或没报状态）再把正文送进去。就绪判定一轮
/// 轮来：间隔 [`ready::poll`]，上限 [`ready::timeout`]；`hc get` 查到
/// `not_found` 是终端没了，按 `gone` 报；判定说停（`blocked`、已结束）
/// 也立刻报。送达绝不带 `--force`——终端挡人（blocked）就该报错回去，
/// 不能硬闯。`hc send` 成功但 `started == false` 说明正文塞进去了、
/// Agent 却没动，按 `not_started` 报，提示去读终端。
pub async fn deliver(state: &State, params: DeliverParams) -> Result<Value, Failure> {
    let interval = ready::poll();
    let limit = ready::timeout(state.settings.ready_timeout.saturating_mul(1000));
    let deadline = Instant::now() + limit;
    loop {
        // 查一条终端记录，交给就绪判定。
        let value = match state
            .hc
            .run_json(Some(Feature::Identify), &[params.runtime_id.as_str()])
            .await
        {
            Ok(value) => value,
            // 记录查不到：终端已经不在了。
            Err(failure) if failure.kind == "not_found" => {
                return Err(Failure::new(
                    "gone",
                    format!("{} 已经不在了", params.runtime_id),
                    "",
                ));
            }
            Err(failure) => return Err(failure),
        };
        match ready::decide(&record::parse_record(&value)?) {
            Decision::Send => {
                // 正文走 `--` 隔开，防它长得像开关。
                let args = ["--", params.runtime_id.as_str(), params.text.as_str()];
                match state.hc.run_json(Some(Feature::Deliver), &args).await {
                    // Agent 没动：算没送过去。
                    Ok(value) if value.get("started") == Some(&Value::Bool(false)) => {
                        return Err(Failure::new(
                            "not_started",
                            format!("{} 未开始工作", params.runtime_id),
                            format!("hc read {}", params.runtime_id),
                        ));
                    }
                    // `started` 是 true 或没有（Agent 不上报状态）：送到。
                    Ok(_) => return Ok(json!({})),
                    // 它还在启动、画面没稳定：当这一轮等空，再试。
                    Err(failure) if failure.kind == "unavailable" => {}
                    Err(failure) => return Err(failure),
                }
            }
            // 卡在要人处理的状态：别等了。
            Decision::Stop(failure) => return Err(failure),
            Decision::Wait => {}
        }
        // 这一轮没送出去：到点了报超时，不然睡一轮再查。
        if Instant::now() >= deadline {
            return Err(Failure::new(
                "timeout",
                format!(
                    "等 {} 就绪超过了 {} 毫秒",
                    params.runtime_id,
                    limit.as_millis()
                ),
                format!("hc get {}", params.runtime_id),
            ));
        }
        sleep(interval).await;
    }
}

/// `probe`：对账一批实例。每个实例先按标签列我们的终端——有活着的就
/// 记进 `alive` 并重新挂上盯梢（插件崩溃重启后靠这一步找回实例、续上
/// `gone` 通知）；列表非空但全是已结束、或列表为空又没带 `runtime_id`，
/// 记进 `gone`；列表为空但带了非空 `runtime_id`（外部 `joined` 的终端
/// 没有我们的标签）就查那一条：活着记 `alive`（按已裁定不盯梢），不在
/// 或已结束记 `gone`。列终端的命令或查终端的其他错误直接往上传——宁可
/// 让调用方重试，也不把活实例误标 `gone`。
pub async fn probe(state: &State, params: ProbeParams) -> Result<ProbeOk, Failure> {
    let mut alive = Vec::new();
    let mut gone = Vec::new();
    for item in params.instances {
        // 按标签列出我们的终端。
        let label = record::label(&item.instance);
        let value = state
            .hc
            .run_json(Some(Feature::Probe), &["--label", label.as_str()])
            .await?;
        let records = record::parse_list(&value)?;
        // 有活着的：找回实例，重新挂上盯梢（重复调用安全）。
        let found = records
            .iter()
            .find(|record| record.live())
            .map(|record| record.address.clone());
        if let Some(address) = found {
            state
                .watcher
                .watch(state.hc.clone(), item.instance.clone(), address.clone());
            alive.push(Alive {
                instance: item.instance,
                runtime_id: address,
            });
            continue;
        }
        // 列表非空但全是已结束：没了。
        if !records.is_empty() {
            gone.push(item.instance);
            continue;
        }
        // 列表为空：带了非空 runtime_id 就查那条外部终端，没带就是没了。
        let Some(runtime_id) = item.runtime_id.filter(|id| !id.is_empty()) else {
            gone.push(item.instance);
            continue;
        };
        match state
            .hc
            .run_json(Some(Feature::Identify), &[runtime_id.as_str()])
            .await
        {
            Ok(value) => {
                if record::parse_record(&value)?.live() {
                    // joined 的终端不盯：控制方已定的裁定。
                    alive.push(Alive {
                        instance: item.instance,
                        runtime_id,
                    });
                } else {
                    gone.push(item.instance);
                }
            }
            // 查不到：没了。
            Err(failure) if failure.kind == "not_found" => gone.push(item.instance),
            // 其他错误中断整个 probe。
            Err(failure) => return Err(failure),
        }
    }
    Ok(ProbeOk { alive, gone })
}

/// `stop`：停掉一个实例的终端并删记录。先把实例标进 [`State::abandoned`]，
/// 这样并发跑着的 [`start`] 收尾时一定会看到标记、自己拆掉刚建出的终端
/// 回 `gone`——`stop` 和 `start` 谁后到都能收拾干净。`runtime_id` 是空串
/// （停「拉起中」）就按标签找我们的终端，找不到说明还没拉起什么，直接
/// 回成功。kill 报 `not_found` 当已停，rm 报 `not_found` 当已删，其余
/// 错误原样往上传。
pub async fn stop(state: &State, params: StopParams) -> Result<Value, Failure> {
    // 主动停：第一件事先摘盯梢——任务 abort 掉、表里除名，之后 kill
    // 和 rm 造成的死亡就没人报 `gone` 了（主动停的不重复报）。
    state.watcher.unwatch(&params.instance);
    state
        .abandoned
        .lock()
        .expect("abandoned 锁不上")
        .insert(params.instance.clone());
    // 停哪个终端：给了 runtime_id 就用它；空串按标签找。
    let target = if params.runtime_id.is_empty() {
        let label = record::label(&params.instance);
        let value = state
            .hc
            .run_json(Some(Feature::Probe), &["--label", label.as_str()])
            .await?;
        let found = record::parse_list(&value)?
            .into_iter()
            .find(|record| record.live())
            .map(|record| record.address);
        match found {
            Some(address) => address,
            // 一条活着的都没有：没什么可停的。
            None => return Ok(json!({})),
        }
    } else {
        params.runtime_id
    };
    // kill：not_found 当已停。
    match state
        .hc
        .run_json(Some(Feature::Stop), &[target.as_str()])
        .await
    {
        Ok(_) => {}
        Err(failure) if failure.kind == "not_found" => {}
        Err(failure) => return Err(failure),
    }
    // rm：not_found 当已删；短暂的 live 窗口每 50ms 重试，重试用尽就把
    // 最后一次的错误报出去。
    let mut attempts = 0;
    loop {
        match state
            .hc
            .run_json(None, &["rm", "--json", target.as_str()])
            .await
        {
            Ok(_) => return Ok(json!({})),
            Err(failure) if failure.kind == "not_found" => return Ok(json!({})),
            Err(failure) if failure.kind == "live" && attempts < RM_RETRIES => {
                attempts += 1;
                sleep(Duration::from_millis(RM_RETRY_MS)).await;
            }
            Err(failure) => return Err(failure),
        }
    }
}
