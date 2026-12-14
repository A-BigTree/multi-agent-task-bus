//! herdr 插件的活儿：插件状态 [`State`] 和各请求的处理函数。
//!
//! [`State`] 在 hello 握手成功后建一次，整个插件进程共用一份（`Arc` 共
//! 享）：设置、跑 `hc` 的入口，外加「拉起中途被喊停」的实例集合——`stop`
//! （任务 10）往里标，[`start`] 收尾时查。每个处理函数吃 `&State` 和解好
//! 的参数，回 JSON 或 [`Failure`]，不碰通道：回复由 lib.rs 的主循环统一
//! 交给写任务。

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::hc::{Feature, Hc};
use crate::name;
use crate::proto::{Failure, ID_ENV, IdentifyOk, IdentifyParams, StartOk, StartParams};
use crate::record;
use crate::settings::Settings;

/// 插件的状态：握手成功后建一次，后面的每个请求都拿到它。
pub struct State {
    /// hello 带来的设置。
    pub settings: Settings,
    /// 跑 `hc` 的入口：程序加上每个功能的原生参数。
    pub hc: Hc,
    /// 拉起中途被喊停的实例集合：`stop` 在拉起进行中往里标，[`start`]
    /// 收尾时看到就拆掉刚建出的终端、回 `gone`。
    pub abandoned: Mutex<BTreeSet<String>>,
    // 盯梢器（我们拉起的每个终端跟一个 `hc events`）：任务 12 挂上来。
}

impl State {
    /// 从设置建插件状态：`hc` 的入口直接取设置里的程序和参数表。
    pub fn new(settings: Settings) -> State {
        let hc = Hc {
            program: settings.hc.clone(),
            params: settings.params.clone(),
        };
        State {
            settings,
            hc,
            abandoned: Mutex::new(BTreeSet::new()),
        }
    }
}

/// `identify`：看调用方环境里那个终端是不是我们的一种 Agent，是就认领。
/// 不是自己的（没 ID、查不到、不是活着的、跑的不是配置里的种类）一律回
/// `{"none": true}`，不算错。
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
    let Some(kind) = record.kind_of(&state.settings.agent) else {
        return Ok(none());
    };
    // 认领：名字用终端自己的，没起名就用种类名；扩展里带上跑的工具和完整命令。
    let ok = IdentifyOk {
        runtime_id: record.address.clone(),
        name: record
            .name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| kind.to_owned()),
        cwd: record.workdir().to_owned(),
        extra: json!({"tool": tool_of(record.argv.first()), "command": record.argv.join(" ")}),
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
    // 第一把带名字；撞了名就去掉名字再来一次。
    let mut attempt = run_start(state, &label, &params.cwd, name.as_deref(), &kind.command).await;
    if name.is_some() && matches!(&attempt, Err(failure) if failure.kind == "name_taken") {
        attempt = run_start(state, &label, &params.cwd, None, &kind.command).await;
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
    Ok(StartOk {
        runtime_id: record.address,
        extra: json!({
            "tool": tool_of(kind.command.first()),
            "command": kind.command.join(" "),
            "params": state.hc.params_of(Feature::Start),
        }),
    })
}

/// 跑一次 `hc run --bg --json`：可选的名字在最前，然后是我们的标签和
/// 工作目录，`--` 隔开种类自己的命令；配置里的原生参数由 [`Hc::argv`]
/// 统一放在这一切之前，绝不会插进种类命令中间。
async fn run_start(
    state: &State,
    label: &str,
    cwd: &str,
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
