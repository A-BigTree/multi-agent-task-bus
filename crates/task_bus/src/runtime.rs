//! 运行时：[`Core`] 是常驻进程的核心，认人、记账、调插件都从它走；
//! [`flow`] 和 [`rules`] 是不碰 IO 的纯规则，被 [`Core`] 和后面的命令吃。

pub mod flow;
pub mod rules;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crate::api::types::{
    AgentCreateParams, CallerEnv, ReqInitParams, ReqInitResult, TaskAddParams, TaskReportParams,
};
use crate::config::Config;
use crate::model::{
    Agent, AgentOrigin, AgentState, Caller, Error, Id, Kind, TaskState, TaskType, agent_addr,
    now_ms, parse_agent_addr, parse_task_addr, task_addr,
};
use crate::notice;
use crate::notify::{self, Facts, Limits, Notice, NoticeKind};
use crate::paths::Paths;
use crate::plugin::{Host, Incoming, PluginState};
use crate::plugin_proto::{
    DeliverParams, IdentifyOk, IdentifyParams, ProbeItem, ProbeOk, ProbeParams, StartOk,
    StartParams, StopParams,
};
use crate::runtime::rules::Target;
use crate::store::{AgentDraft, Change, Snapshot, Store, TaskDraft};
use crate::view::{AgentView, KindView, NoteView, ReqView, TaskDetailView, TaskView};

/// 派任务时给的静默时限：分钟换成毫秒，给了就得是正数。
fn silent_ms(minutes: Option<i64>) -> Result<Option<i64>, Error> {
    minutes
        .map(|m| {
            if m <= 0 {
                Err(Error::InvalidParams(format!(
                    "静默时限得是正的分钟数，收到 {m}"
                )))
            } else {
                Ok(m * 60_000)
            }
        })
        .transpose()
}

fn req_id(view: &TaskView) -> Result<Id, Error> {
    parse_task_addr(&view.id)
}

/// 常驻进程的核心：账本、配置、插件宿主都在手上。
///
/// 对账本的「读快照、算变更、写回去」整段拿住 [`Core::write_lock`]；
/// 通知的送达登记在 [`Core::delivering`]，一个实例同时最多一条在途；
/// 账本有变化就 [`Core::wake`] 叫一声通知循环。
pub struct Core {
    pub store: Store,
    pub paths: Paths,
    pub config: Config,
    pub plugins: Host,
    pub started: Instant,
    /// 写锁：命令和 pump 的判定加记账都要拿住它。
    write_lock: tokio::sync::Mutex<()>,
    /// 账本有变化时叫醒通知循环。
    pub wake: tokio::sync::Notify,
    /// 送不过去的通知下一次什么时候再试：实例 → (下次时刻, 已经失败几次)。
    retry: std::sync::Mutex<BTreeMap<Id, (Instant, u32)>>,
    /// 正在送通知的实例：一个实例同时最多一条在途。
    delivering: std::sync::Mutex<BTreeSet<Id>>,
    /// 附注通知正在送的任务：一条附注只送一次，送成之前重扫账本也不重复发。
    notes_inflight: std::sync::Mutex<BTreeSet<Id>>,
    /// 自己的弱引用，[`Core::pump`] 用它把送通知的循环挂到 `Arc` 上。
    self_ref: Weak<Core>,
}

/// 通知循环多久扫一遍账本：静默提醒是按时间到的，账本不变也要到点触发。
/// 环境变量 `TBUS_NOTIFY_TICK_MS` 可以改，测试用它把间隔调小。
fn notify_tick() -> Duration {
    std::env::var("TBUS_NOTIFY_TICK_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(10))
}
/// 重试的起步秒数，每次失败翻倍。
const RETRY_MIN_SECS: u64 = 1;

/// 认领的一个候选：哪个插件认的，插件报了什么，或者账本对上的编号。
struct Claim {
    plugin: String,
    /// 插件的回答；对上账本时没有。
    ok: Option<IdentifyOk>,
    ledger_id: Option<Id>,
}

/// 静默到期探活的结果：实例还在、不在了，或者问不出结果。
enum CheckOutcome {
    Alive,
    Gone,
    Unknown,
}

impl Core {
    /// 打开账本、拉起插件宿主。常驻进程起步时调一次。
    ///
    /// 宿主收到的插件通知跟着返回值一起出去：常驻进程拿住 `Arc<Core>`
    /// 起一个后台任务消费它（`Gone` 记实例没了，其余记日志）。
    pub async fn open(
        paths: &Paths,
        config: &Config,
    ) -> Result<(Arc<Core>, tokio::sync::mpsc::UnboundedReceiver<Incoming>), Error> {
        let store = Store::open(&paths.db)
            .await
            .map_err(|error| Error::Store(format!("打不开账本：{error}")))?;
        let (plugins, incoming) = Host::start(config, &paths.root, &paths.logs);
        let core = Arc::new_cyclic(|self_ref| Core {
            store,
            paths: paths.clone(),
            config: config.clone(),
            plugins,
            started: Instant::now(),
            write_lock: tokio::sync::Mutex::new(()),
            wake: tokio::sync::Notify::new(),
            retry: std::sync::Mutex::new(BTreeMap::new()),
            delivering: std::sync::Mutex::new(BTreeSet::new()),
            notes_inflight: std::sync::Mutex::new(BTreeSet::new()),
            self_ref: self_ref.clone(),
        });
        Ok((core, incoming))
    }

    /// 认人（设计第 5.2 节）：看调用方环境里带着哪个插件声明的 ID 变量。
    ///
    /// 「运行时、运行时里的 ID」对上账本就是它——账本认得出的不问插件，
    /// 插件重启的空当也照认；对不上而插件不 ready，报错不降级；问插件，
    /// 认领了就记一条 `joined`，报的 `runtime_id` 和环境对不上算插件出错；
    /// 两个插件都认领是 `ambiguous_runtime`；没人认领，调用方是操作者。
    pub async fn identify(&self, caller_env: &BTreeMap<String, String>) -> Result<Caller, Error> {
        let s = self.store.snapshot().await?;
        let mut claims: Vec<Claim> = Vec::new();
        for (plugin, detect) in self.plugins.identity_vars() {
            let Some(value) = caller_env.get(&detect.id_env) else {
                continue;
            };
            if let Some(a) = rules::live_agent_by_mapping(&s, &plugin, value) {
                claims.push(Claim {
                    plugin,
                    ok: None,
                    ledger_id: Some(a.id),
                });
                continue;
            }
            let state = self.plugins.state(&plugin);
            if state != PluginState::Ready {
                return Err(Error::Unavailable(format!(
                    "调用方环境带着插件 {plugin} 声明的 {}，但它现在是 {}，认不了人",
                    detect.id_env,
                    state.label()
                )));
            }
            let mut env = BTreeMap::new();
            env.insert(detect.id_env.clone(), value.clone());
            for name in &detect.env {
                if let Some(value) = caller_env.get(name) {
                    env.insert(name.clone(), value.clone());
                }
            }
            let params = serde_json::to_value(IdentifyParams { env })
                .map_err(|error| Error::Io(format!("identify 的参数编不出来：{error}")))?;
            let reply = self.plugins.call(&plugin, "identify", params).await?;
            let ok: IdentifyOk = serde_json::from_value(reply).map_err(|error| Error::Plugin {
                kind: "internal".to_owned(),
                message: format!("插件 {plugin} 的 identify 回答形状不对：{error}"),
                hint: String::new(),
            })?;
            if !ok.claimed() {
                continue;
            }
            if ok.runtime_id != *value {
                return Err(Error::Plugin {
                    kind: "internal".to_owned(),
                    message: format!(
                        "插件 {plugin} 认领的 {} 和环境里的 {value} 不一致",
                        ok.runtime_id
                    ),
                    hint: String::new(),
                });
            }
            claims.push(Claim {
                plugin,
                ok: Some(ok),
                ledger_id: None,
            });
        }
        match claims.as_slice() {
            [] => Ok(Caller(None)),
            [one] => match one.ledger_id {
                Some(id) => Ok(Caller(Some(id))),
                None => {
                    let ok = one.ok.as_ref().expect("认领的候选带着插件的回答");
                    // 写锁里再查一遍再落账：两个调用方同时认领同一条映射，
                    // 不加锁会都插一遍，撞唯一索引回 internal（任务 10 的
                    // Minor，这里收口）。
                    let _write = self.write_lock.lock().await;
                    let s = self.store.snapshot().await?;
                    if let Some(a) = rules::live_agent_by_mapping(&s, &one.plugin, &ok.runtime_id) {
                        return Ok(Caller(Some(a.id)));
                    }
                    let agent = self
                        .store
                        .insert_agent(&AgentDraft {
                            runtime: one.plugin.clone(),
                            runtime_id: Some(ok.runtime_id.clone()),
                            name: ok.name.clone(),
                            origin: AgentOrigin::Joined,
                            state: AgentState::Idle,
                            cwd: ok.cwd.clone(),
                            extra_info: if ok.extra.is_null() {
                                None
                            } else {
                                Some(ok.extra.clone())
                            },
                            ..AgentDraft::default()
                        })
                        .await?;
                    tracing::info!(
                        agent = %agent_addr(agent.id),
                        plugin = %one.plugin,
                        runtime_id = %ok.runtime_id,
                        "认领了新终端"
                    );
                    Ok(Caller(Some(agent.id)))
                }
            },
            [one, two, ..] => Err(Error::Conflict {
                kind: "ambiguous_runtime",
                message: format!("插件 {} 和 {} 都认领了这个调用方", one.plugin, two.plugin),
                hint: String::new(),
            }),
        }
    }

    /// 建 Agent（设计第 8 节）：解析种类，先记一笔 `starting` 再拉起，
    /// 回来记运行时 ID、转 `idle`；拉不起来就把同一条记成 `gone`，错误原样回。
    /// 回来时记录已经不是 `starting`（等的这几秒里被停掉了）就只回
    /// `gone`、不动账，拉起回来不再复活。
    pub async fn agent_create(
        &self,
        by: Caller,
        p: &AgentCreateParams,
    ) -> Result<AgentView, Error> {
        let s = self.store.snapshot().await?;
        let caller_runtime =
            by.0.and_then(|id| s.agents.get(&id))
                .map(|a| a.runtime.clone());
        let preferred = p.plugin.clone().or(caller_runtime);
        let (plugin, kind) = self.resolve_kind(preferred.as_deref(), &p.kind)?;
        // 建它的时候创建者手里拿着的任务。
        let under_task_id = by.0.and_then(|id| rules::held_task(&s, id)).map(|t| t.id);
        let agent = self
            .store
            .insert_agent(&AgentDraft {
                runtime: plugin.clone(),
                name: p.name.clone().unwrap_or_else(|| kind.name.clone()),
                origin: AgentOrigin::Created,
                owner_id: by.0,
                under_task_id,
                state: AgentState::Starting,
                cwd: p.cwd.clone(),
                ..AgentDraft::default()
            })
            .await?;
        let params = serde_json::to_value(StartParams {
            instance: agent_addr(agent.id),
            kind: kind.name.clone(),
            name: agent.name.clone(),
            cwd: p.cwd.clone(),
            args: p.args.clone(),
            // 调用方随请求带来的运行时变量，原样交给插件，要用哪个它自己挑。
            env: p.caller.caller.clone(),
        })
        .map_err(|error| Error::Io(format!("start 的参数编不出来：{error}")))?;
        match self.plugins.call(&plugin, "start", params).await {
            Ok(reply) => {
                let ok: StartOk = serde_json::from_value(reply).map_err(|error| {
                    // 回答形状不对：账上留着拉起中，等对账收拾（设计第 10.4 节）。
                    Error::Plugin {
                        kind: "internal".to_owned(),
                        message: format!("插件 {plugin} 的 start 回答形状不对：{error}"),
                        hint: String::new(),
                    }
                })?;
                // 写锁里重读快照再落账：等的这几秒里这条记录可能已经被停掉
                // 了（不再是 starting）——只回 gone、不动账，拉起回来不再复活。
                let _write = self.write_lock.lock().await;
                let s = self.store.snapshot().await?;
                let gone = || {
                    conflict(
                        "gone",
                        format!("{} 拉起中途被停掉了", agent_addr(agent.id)),
                        "",
                    )
                };
                let latest = s.agents.get(&agent.id).ok_or_else(gone)?;
                if latest.state != AgentState::Starting {
                    return Err(gone());
                }
                let mut fresh = latest.clone();
                fresh.extra_info = if ok.extra.is_null() {
                    None
                } else {
                    Some(ok.extra.clone())
                };
                fresh.runtime_id = Some(ok.runtime_id);
                fresh.state = AgentState::Idle;
                fresh.update_time = now_ms();
                self.store.apply(&[Change::Agent(fresh.clone())]).await?;
                Ok(crate::view::agent(&fresh, &s))
            }
            Err(error) => {
                // 插件明确回绝的（起不来之类）：这条记录标 gone，错误原样回。
                // 只是调用断了（超时、连接断、插件正重启）：账上停在拉起中，
                // 等对账收拾（设计第 10.4 节）。
                if matches!(error, Error::Unavailable(_)) {
                    return Err(error);
                }
                // 写锁里重读快照：停掉它的人可能已经先把它标成 gone，
                // 那就不再动账（拉起回来不再复活）；还停在拉起中才标。
                let _write = self.write_lock.lock().await;
                let s = self.store.snapshot().await?;
                if let Some(latest) = s
                    .agents
                    .get(&agent.id)
                    .filter(|a| a.state == AgentState::Starting)
                {
                    let mut fresh = latest.clone();
                    fresh.state = AgentState::Gone;
                    fresh.gone_reason = Some(error.to_string());
                    fresh.update_time = now_ms();
                    self.store.apply(&[Change::Agent(fresh)]).await?;
                }
                Err(error)
            }
        }
    }

    /// 范围里的 Agent（设计第 6 节）；操作者看整本账。
    pub async fn agent_list(&self, by: Caller) -> Result<Vec<AgentView>, Error> {
        let s = self.store.snapshot().await?;
        Ok(s.agents
            .values()
            .filter(|a| rules::visible(&s, by.clone(), Target::Agent(a.id)))
            .map(|a| crate::view::agent(a, &s))
            .collect())
    }

    /// 现在能建的种类：各插件登记的，不落账。
    pub async fn agent_kinds(&self, _by: Caller) -> Result<Vec<KindView>, Error> {
        let mut kinds = Vec::new();
        for name in self.config.plugin.keys() {
            for k in self.plugins.kinds(name) {
                kinds.push(KindView {
                    name: k.name,
                    runtime: name.clone(),
                    summary: k.summary,
                    command: k.command,
                });
            }
        }
        Ok(kinds)
    }

    /// 停掉一个 Agent：先让插件停。实例从此没了，账照「实例没了」记
    /// （[`flow::instance_gone`]）：它标成 `gone`，它名下的进行中、阻塞和
    /// 排队任务全部转 `lost`，它创建的任务和 Agent 原样留着，不做级联
    /// （设计第 6 节）。插件那边的错误原样回，账不动。
    ///
    /// 拉起中的也能停：原因按调用插件之前看到的状态定，`starting` 记
    /// 「拉起中断，手动停止」，其余记「手动停止」。插件回来之后在写锁里
    /// 重读快照再落账——等的这几秒里拉起可能已经回来（记录转了 `idle`），
    /// 照停不误。拉起中而插件不就绪时停不了，回 `Unavailable`：稍后再试，
    /// 或者重启之后让对账把它对上或标成不在。
    pub async fn agent_stop(&self, by: Caller, id: Id) -> Result<AgentView, Error> {
        let s = self.store.snapshot().await?;
        let agent = s
            .agents
            .get(&id)
            .ok_or_else(|| Error::NotFound(agent_addr(id)))?
            .clone();
        if agent.state == AgentState::Gone {
            return Err(conflict(
                "gone",
                format!("{} 已经不在了", agent_addr(id)),
                "",
            ));
        }
        if !can_stop(&s, &by, &agent) {
            return Err(Error::NotFound(agent_addr(id)));
        }
        // 原因按调用插件之前看到的状态定：拉起中的停掉是「拉起中断」。
        let reason = if agent.state == AgentState::Starting {
            "拉起中断，手动停止"
        } else {
            "手动停止"
        };
        // 拉起中的实例多半还没到插件手里：插件不就绪时停不了，报错不落账。
        if agent.state == AgentState::Starting
            && self.plugins.state(&agent.runtime) != PluginState::Ready
        {
            return Err(Error::Unavailable(format!(
                "{} 还在拉起中，插件 {} 现在不可用，停不了；稍后再试，或者 `tbus server stop` 之后重启，对账会把它对上或标成不在",
                agent_addr(id),
                agent.runtime
            )));
        }
        let params = serde_json::to_value(StopParams {
            instance: agent_addr(id),
            runtime_id: agent.runtime_id.clone().unwrap_or_default(),
        })
        .map_err(|error| Error::Io(format!("stop 的参数编不出来：{error}")))?;
        self.plugins.call(&agent.runtime, "stop", params).await?;
        // 插件回来了在写锁里对着新快照记账，免得盖掉等它这几秒里别处
        // 落下的账（拉起回来、对账、gone 通知都可能动过这条记录）。
        let _write = self.write_lock.lock().await;
        let s = self.store.snapshot().await?;
        let changes = flow::instance_gone(&s, id, reason, now_ms());
        self.store.apply(&changes).await?;
        let s = self.store.snapshot().await?;
        let agent = s
            .agents
            .get(&id)
            .ok_or_else(|| Error::NotFound(agent_addr(id)))?
            .clone();
        Ok(crate::view::agent(&agent, &s))
    }

    /// 认领（设计第 6 节）：把 `id` 的映射换成调用方现在的终端。
    /// 调用方名下有东西的被拒——活着创建的 Agent，或者派给它还没结束的
    /// 任务（已经完结的不挡认领）；对应着一条空记录时让位——joined 的
    /// 删掉，created 的把映射让出来、记录留着（它是总线拉起的真实例）。
    /// 判定和落账整段拿住写锁，并发认领不会撞车。
    pub async fn agent_claim(&self, by: Caller, id: Id) -> Result<AgentView, Error> {
        let _write = self.write_lock.lock().await;
        let s = self.store.snapshot().await?;
        let Some(me) = by.0 else {
            return Err(conflict(
                "not_claimable",
                "操作者没有运行时身份，认不了领",
                "",
            ));
        };
        let mine = s
            .agents
            .get(&me)
            .ok_or_else(|| Error::NotFound(agent_addr(me)))?
            .clone();
        let mut target = s
            .agents
            .get(&id)
            .ok_or_else(|| Error::NotFound(agent_addr(id)))?
            .clone();
        if target.state == AgentState::Gone {
            return Err(conflict(
                "gone",
                format!("{} 已经不在了", agent_addr(id)),
                "",
            ));
        }
        if id == me {
            return Err(conflict(
                "not_claimable",
                format!("{} 就是调用方自己", agent_addr(id)),
                "",
            ));
        }
        let has_stuff = s
            .agents
            .values()
            .any(|a| a.owner_id == Some(me) && a.state != AgentState::Gone)
            || s.tasks
                .values()
                .any(|t| t.assignee_id == Some(me) && !t.state.is_end());
        if has_stuff {
            return Err(conflict(
                "not_claimable",
                format!("{} 名下还有东西，不能认领别的", agent_addr(me)),
                "先把手里的任务交代清楚",
            ));
        }
        target.runtime = mine.runtime.clone();
        target.runtime_id = mine.runtime_id.clone();
        target.update_time = now_ms();
        // 自己的记录让位：joined 的空记录删掉；created 的是总线拉起的真
        // 实例，记录留着，只把映射让出来。先让位再改目标的映射，同一个
        // 事务里，活着的 (runtime, runtime_id) 映射始终只有一份。
        let mut changes = Vec::new();
        match mine.origin {
            AgentOrigin::Joined => changes.push(Change::DeleteAgent(me)),
            AgentOrigin::Created => {
                let mut husk = mine;
                husk.runtime_id = None;
                husk.update_time = now_ms();
                changes.push(Change::Agent(husk));
            }
        }
        changes.push(Change::Agent(target.clone()));
        self.store.apply(&changes).await?;
        let s = self.store.snapshot().await?;
        Ok(crate::view::agent(&target, &s))
    }

    /// 建任务（设计第 8 节）：三段文字都查上限；`--under` 的父任务要存在、
    /// 在范围内、调用方是它的经手人，结束了就回 `not_dispatchable`；
    /// `--after` 每一条都要存在、在范围内。状态看前置齐不齐，先提交账本，
    /// `owner` 是调用方；带 `to` 就接着派出去；最后把父任务结算一遍，
    /// 容器被新子任务推动。
    pub async fn task_add(&self, by: Caller, p: &TaskAddParams) -> Result<TaskView, Error> {
        flow::check_len("标题", &p.title, flow::TITLE_MAX)?;
        flow::check_len("简述", &p.summary, flow::SUMMARY_MAX)?;
        if let Some(text) = &p.description {
            flow::check_len("全文", text, flow::TEXT_MAX)?;
        }
        let silent = silent_ms(p.silent_timeout)?;
        let (id, parent) = {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            let parent = match &p.under {
                Some(addr) => {
                    let id = parse_task_addr(addr)?;
                    s.tasks
                        .get(&id)
                        .filter(|_| rules::visible(&s, by.clone(), Target::Task(id)))
                        .ok_or_else(|| Error::NotFound(addr.clone()))?;
                    if rules::manager_of(&s, id) != by {
                        return Err(Error::NotFound(addr.clone()));
                    }
                    if s.tasks[&id].state.is_end() {
                        return Err(conflict(
                            "not_dispatchable",
                            format!("{} 已经结束，不能在它下面建任务", task_addr(id)),
                            "",
                        ));
                    }
                    Some(id)
                }
                None => None,
            };
            let mut after = Vec::new();
            for addr in &p.after {
                let id = parse_task_addr(addr)?;
                if !s.tasks.contains_key(&id) || !rules::visible(&s, by.clone(), Target::Task(id)) {
                    return Err(Error::NotFound(addr.clone()));
                }
                after.push(id);
            }
            let draft = TaskDraft {
                title: p.title.clone(),
                summary: p.summary.clone(),
                description: p.description.clone(),
                parent_id: parent,
                owner_id: by.0,
                state: flow::initial_state(&s, &after),
                after_ids: after,
                ..TaskDraft::default()
            };
            let task = self.store.insert_task(&draft).await?;
            (task.id, parent)
        };
        let view = match &p.to {
            Some(addr) => {
                let to = parse_agent_addr(addr)?;
                self.task_dispatch(by, id, to, silent).await?
            }
            None => {
                let s = self.store.snapshot().await?;
                let t = s
                    .tasks
                    .get(&id)
                    .ok_or_else(|| Error::NotFound(task_addr(id)))?;
                crate::view::task(t, &s, 0)
            }
        };
        if let Some(parent) = parent {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            let changes = flow::settle(&s, &[parent], now_ms());
            if !changes.is_empty() {
                self.store.apply(&changes).await?;
            }
        }
        Ok(view)
    }

    /// 派任务：[`flow::dispatch`] 算变更，提交账本，叫醒等待者，然后让
    /// [`Core::pump`] 在后台把通知送过去；命令不等它。
    pub async fn task_dispatch(
        &self,
        by: Caller,
        id: Id,
        to: Id,
        silent_timeout: Option<i64>,
    ) -> Result<TaskView, Error> {
        let view = {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            let changes = flow::dispatch(&s, id, to, by, silent_timeout, now_ms())?;
            self.store.apply(&changes).await?;
            let s = self.store.snapshot().await?;
            let t = s
                .tasks
                .get(&id)
                .ok_or_else(|| Error::NotFound(task_addr(id)))?;
            let notes = self.store.note_counts().await?;
            crate::view::task(t, &s, notes.get(&id).copied().unwrap_or(0))
        };
        self.wake.notify_waiters();
        self.pump(to);
        Ok(view)
    }

    /// 建需求：`--scheduler self` 的，需求建出来就归调用方持有；给了 `r<n>` 的，
    /// 建好就派给它；给了种类名的，先按 `agent create` 的规则拉起一个再派给它。
    /// 派出去的需求要等调度 Agent 领取之后才算被持有。
    pub async fn req_init(&self, by: Caller, p: &ReqInitParams) -> Result<ReqInitResult, Error> {
        flow::check_len("标题", &p.title, flow::TITLE_MAX)?;
        flow::check_len("简述", &p.summary, flow::SUMMARY_MAX)?;
        if let Some(text) = &p.description {
            flow::check_len("全文", text, flow::TEXT_MAX)?;
        }
        let mut created: Option<AgentView> = None;
        let scheduler = if p.scheduler == "self" {
            by.0.ok_or_else(|| {
                Error::Usage(
                    "操作者不能自己当调度 Agent：用 --scheduler <种类> 拉起一个，或者 --scheduler r<n> 指定已有的 Agent"
                        .into(),
                )
            })?
        } else if let Ok(id) = parse_agent_addr(&p.scheduler) {
            let s = self.store.snapshot().await?;
            if !rules::visible(&s, by.clone(), Target::Agent(id)) {
                return Err(Error::NotFound(p.scheduler.clone()));
            }
            id
        } else {
            let cwd = p.cwd.clone().ok_or_else(|| {
                Error::Usage(format!(
                    "--scheduler {} 是种类名，要新拉一个 Agent，必须给 --cwd",
                    p.scheduler
                ))
            })?;
            let agent = self
                .agent_create(
                    by.clone(),
                    &AgentCreateParams {
                        kind: p.scheduler.clone(),
                        cwd,
                        name: p.name.clone(),
                        plugin: p.plugin.clone(),
                        args: p.args.clone(),
                        caller: CallerEnv {
                            caller: p.caller.caller.clone(),
                        },
                    },
                )
                .await?;
            let id = parse_agent_addr(&agent.id)?;
            created = Some(agent);
            id
        };
        let req = {
            let _write = self.write_lock.lock().await;
            let req = self
                .store
                .insert_task(&TaskDraft {
                    title: p.title.clone(),
                    summary: p.summary.clone(),
                    description: p.description.clone(),
                    owner_id: by.0,
                    task_type: TaskType::Req,
                    ..TaskDraft::default()
                })
                .await?;
            if p.scheduler == "self" {
                self.store
                    .apply(&[flow::req_self_claim(&req, now_ms())])
                    .await?;
            }
            let s = self.store.snapshot().await?;
            crate::view::task(&s.tasks[&req.id], &s, 0)
        };
        let task = if p.scheduler == "self" {
            req
        } else {
            self.task_dispatch(by, req_id(&req)?, scheduler, None)
                .await?
        };
        let s = self.store.snapshot().await?;
        let agent = match created {
            Some(agent) => agent,
            None => crate::view::agent(&s.agents[&scheduler], &s),
        };
        Ok(ReqInitResult {
            task,
            scheduler: agent,
        })
    }

    /// 范围内的需求，每条带全部后代按状态的计数。
    pub async fn req_list(&self, by: Caller) -> Result<Vec<ReqView>, Error> {
        let s = self.store.snapshot().await?;
        Ok(s.tasks
            .values()
            .filter(|t| t.task_type == TaskType::Req)
            .filter(|t| rules::visible(&s, by.clone(), Target::Task(t.id)))
            .map(|t| crate::view::req(t, &s))
            .collect())
    }

    /// 取消任务：[`flow::cancel`] 算变更（级联到没结束的后代），提交账本。
    pub async fn task_cancel(&self, by: Caller, id: Id) -> Result<TaskView, Error> {
        let _write = self.write_lock.lock().await;
        let s = self.store.snapshot().await?;
        let changes = flow::cancel(&s, id, by, now_ms())?;
        self.store.apply(&changes).await?;
        let s = self.store.snapshot().await?;
        let t = s
            .tasks
            .get(&id)
            .ok_or_else(|| Error::NotFound(task_addr(id)))?;
        let notes = self.store.note_counts().await?;
        Ok(crate::view::task(
            t,
            &s,
            notes.get(&id).copied().unwrap_or(0),
        ))
    }

    /// 列任务：调用方范围内的，编号升序；默认只列没结束的，
    /// `under` 是一棵子树（子树根本身也在内）。
    pub async fn task_list(
        &self,
        by: Caller,
        under: Option<Id>,
        all: bool,
        req: Option<Id>,
        states: &[TaskState],
        assignee: Option<Id>,
    ) -> Result<Vec<TaskView>, Error> {
        let s = self.store.snapshot().await?;
        for root in [under, req].into_iter().flatten() {
            s.tasks
                .get(&root)
                .filter(|_| rules::visible(&s, by.clone(), Target::Task(root)))
                .ok_or_else(|| Error::NotFound(task_addr(root)))?;
        }
        let notes = self.store.note_counts().await?;
        Ok(s.tasks
            .values()
            .filter(|t| all || !t.state.is_end())
            .filter(|t| under.is_none_or(|root| rules::in_subtree(&s, root, t.id)))
            .filter(|t| req.is_none_or(|root| rules::in_subtree(&s, root, t.id)))
            .filter(|t| states.is_empty() || states.contains(&t.state))
            .filter(|t| assignee.is_none_or(|a| t.assignee_id == Some(a)))
            .filter(|t| rules::visible(&s, by.clone(), Target::Task(t.id)))
            .map(|t| crate::view::task(t, &s, notes.get(&t.id).copied().unwrap_or(0)))
            .collect())
    }

    pub async fn task_get(
        &self,
        by: Caller,
        id: Id,
        with_description: bool,
        with_events: bool,
    ) -> Result<TaskDetailView, Error> {
        {
            let s = self.store.snapshot().await?;
            if !s
                .tasks
                .get(&id)
                .is_some_and(|_| rules::visible(&s, by.clone(), Target::Task(id)))
            {
                return Err(Error::NotFound(task_addr(id)));
            }
        }
        // 上级来看一条已结束的任务，就算把结果取走了：这是结果通知的回执
        // （设计 2026-12-15 第 6.2 节）。操作者只是看，不算。
        {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            if let Some(change) = flow::collect(&s, id, by.clone(), now_ms()) {
                self.store.apply(&[change]).await?;
            }
        }
        let s = self.store.snapshot().await?;
        let t = s
            .tasks
            .get(&id)
            .ok_or_else(|| Error::NotFound(task_addr(id)))?;
        let notes = self.store.notes(id).await?;
        let events = if with_events {
            self.store.events(id).await?
        } else {
            Vec::new()
        };
        let description = if with_description {
            t.description.clone()
        } else {
            None
        };
        Ok(crate::view::task_detail(t, &s, description, notes, events))
    }

    /// 领取（设计第 8 节）：拿到派给调用方的、编号最小的排队任务，转
    /// 进行中，回它的详情（全文和附注一起给）；没有派来的就回空。
    ///
    /// 领取是总线拉起的执行 Agent 的事：操作者、还有自己加进来的终端
    /// （人的主控），都领不了——人的终端要接手实例，走 `agent claim`，
    /// 认领过去的那条记录仍然是总线拉起的。
    pub async fn task_next(&self, by: Caller) -> Result<Option<TaskDetailView>, Error> {
        let Some(me) = by.0 else {
            return Err(Error::Usage(
                "操作者不能领取任务：领取是执行 Agent 的事".into(),
            ));
        };
        let detail = {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            if s.agents
                .get(&me)
                .is_some_and(|a| a.origin == AgentOrigin::Joined)
            {
                return Err(Error::Usage(
                    "这个终端是自己加进来的，不是总线拉起的执行 Agent，领不了任务；要接手实例，用 bus agent claim".into(),
                ));
            }
            let Some(changes) = flow::claim(&s, me, now_ms()) else {
                return Ok(None);
            };
            self.store.apply(&changes).await?;
            let task_id = changes[0].task().expect("claim 的变更带着任务").id;
            let s = self.store.snapshot().await?;
            let t = s.tasks.get(&task_id).expect("刚领取的任务在账上");
            let notes = self.store.notes(task_id).await?;
            crate::view::task_detail(t, &s, t.description.clone(), notes, Vec::new())
        };
        Ok(Some(detail))
    }

    /// 申报（设计第 7 节）：只有持有者能报；`blocked` 的问题落成附注。
    /// 报完对这条任务结算一遍（后继和容器跟着走），然后叫醒等待者，在
    /// 后台给它这个实例送下一条排队任务——前一条结束了，可能该送了。
    pub async fn task_report(
        &self,
        by: Caller,
        p: &TaskReportParams,
    ) -> Result<TaskDetailView, Error> {
        if let Some(text) = &p.note {
            flow::check_len("附注", text, flow::NOTE_MAX)?;
        }
        if let Some(text) = &p.result {
            flow::check_len("结果", text, flow::TEXT_MAX)?;
        }
        let id = parse_task_addr(&p.task)?;
        let Some(holder) = by.0 else {
            return Err(Error::NotFound(task_addr(id)));
        };
        let detail = {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            let changes = flow::report(
                &s,
                id,
                holder,
                p.state.into(),
                p.note.clone(),
                p.result.clone(),
                now_ms(),
            )?;
            self.store.apply(&changes).await?;
            let s = self.store.snapshot().await?;
            let settled = flow::settle(&s, &[id], now_ms());
            if !settled.is_empty() {
                self.store.apply(&settled).await?;
            }
            let s = self.store.snapshot().await?;
            let t = s
                .tasks
                .get(&id)
                .ok_or_else(|| Error::NotFound(task_addr(id)))?;
            let notes = self.store.notes(id).await?;
            crate::view::task_detail(t, &s, None, notes, Vec::new())
        };
        self.wake.notify_waiters();
        // 这一条结束之后，别人名下等它当前置的任务就可以送了。
        self.pump_queued().await;
        Ok(detail)
    }

    /// 写附注（设计第 7 节）：经手人、持有者、上级、操作者都行，范围外的
    /// 一律当不存在。写完给持有者发一条「有新附注」的通知——没有持有者
    /// 就不发——顺带把它的送达队列往前推一格。
    pub async fn task_note(&self, by: Caller, id: Id, text: &str) -> Result<TaskDetailView, Error> {
        let detail = {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            let change = flow::note(&s, id, by.clone(), text, now_ms())?;
            self.store.apply(&[change]).await?;
            let s = self.store.snapshot().await?;
            let t = s
                .tasks
                .get(&id)
                .ok_or_else(|| Error::NotFound(task_addr(id)))?;
            let notes = self.store.notes(id).await?;
            crate::view::task_detail(t, &s, None, notes, Vec::new())
        };
        self.wake.notify_waiters();
        let s = self.store.snapshot().await?;
        if let Some(holder) = s.tasks.get(&id).and_then(|t| t.assignee_id)
            && by.0 != Some(holder)
        {
            self.tell(holder, notice::note(&task_addr(id)));
            self.pump(holder);
        }
        Ok(detail)
    }

    /// 一条任务的附注，按先后排；范围外的当不存在。
    pub async fn task_notes(&self, by: Caller, id: Id) -> Result<Vec<NoteView>, Error> {
        let s = self.store.snapshot().await?;
        s.tasks
            .get(&id)
            .filter(|_| rules::visible(&s, by.clone(), Target::Task(id)))
            .ok_or_else(|| Error::NotFound(task_addr(id)))?;
        let notes = self.store.notes(id).await?;
        Ok(crate::view::notes(&notes))
    }

    /// 插件报告一个实例没了（宿主的 [`Incoming::Gone`] 触发）：账上记成
    /// gone，它名下的进行中、阻塞和排队任务全部转 lost（[`flow::instance_gone`]），
    /// 叫醒等待者。编号读不懂、账上没有这条映射、报信的插件对不上、
    /// 或者本来就 gone，都记一条日志丢掉，不动账。
    pub async fn on_gone(&self, plugin: &str, instance: &str, reason: &str) -> Result<(), Error> {
        let Ok(id) = parse_agent_addr(instance) else {
            tracing::warn!(
                plugin = %plugin,
                instance = %instance,
                "gone 里的实例编号读不懂，丢掉"
            );
            return Ok(());
        };
        {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            let Some(agent) = s.agents.get(&id) else {
                tracing::warn!(plugin = %plugin, instance = %instance, "gone 的是账上没有的实例");
                return Ok(());
            };
            if agent.runtime != plugin {
                tracing::warn!(
                    agent = %agent_addr(id),
                    plugin = %plugin,
                    "gone 是别的插件报的，丢掉"
                );
                return Ok(());
            }
            if agent.state == AgentState::Gone {
                tracing::warn!(
                    agent = %agent_addr(id),
                    plugin = %plugin,
                    "gone 的是已经不在的实例，丢掉"
                );
                return Ok(());
            }
            let changes = flow::instance_gone(&s, id, reason, now_ms());
            if !changes.is_empty() {
                self.store.apply(&changes).await?;
            }
        }
        tracing::info!(
            agent = %instance,
            reason = %reason,
            "实例没了，名下的任务转丢失"
        );
        self.wake.notify_waiters();
        Ok(())
    }

    /// 插件进程退出了（宿主的 [`Incoming::Exited`] 触发）：按退避把它重新
    /// 拉起——`BUS_RESTART_MS`（默认 1000）起步，每重启一次翻倍，最长 60 秒；
    /// 重新握手、登记都回来了就对一遍账（[`Core::reconcile`]）。协议版本
    /// 对不上而 `unavailable` 的不走这里（任务 7 的裁定：那不重启）。
    pub async fn on_exited(&self, plugin: &str) -> Result<(), Error> {
        let delay = self.plugins.restart_delay(plugin);
        tracing::warn!(
            plugin = %plugin,
            delay = delay.as_millis() as u64,
            "插件进程退出，稍后重启"
        );
        tokio::time::sleep(delay).await;
        if !self.plugins.relaunch(plugin) {
            return Ok(());
        }
        // 等它走到 ready：握手以 10 秒为限，比它多等一点。走不到就算了——
        // 再退出的那一次会触发下一轮重启。
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while self.plugins.state(plugin) == PluginState::Starting
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if self.plugins.state(plugin) == PluginState::Ready {
            tracing::info!(plugin = %plugin, "插件重启完成，对一遍账");
            self.reconcile().await?;
        }
        Ok(())
    }

    /// 插件这次拉起没成、标成了不可用（宿主的 [`Incoming::Unavailable`]
    /// 触发）：记一笔日志，然后把账对回现实——它名下拉起中的记录会在
    /// 对账时收口（[`Core::reconcile`]）。
    pub async fn on_unavailable(&self, plugin: &str) -> Result<(), Error> {
        tracing::info!(plugin = %plugin, "插件不可用，对一遍账");
        self.reconcile().await
    }

    /// 对账（设计第 10.4 节「对外动作之前先记账」的逆操作——把账对回现实）。
    /// 常驻进程启动时、每个插件重启之后和插件标成不可用时调。
    ///
    /// 对每个就绪的插件，把它名下没标 gone 的实例（含没有运行时 ID 的
    /// 拉起中）一次性交给 `probe`；回来说不在的走 [`flow::instance_gone`]
    /// （原因「实例不在了」），还在而账上缺运行时 ID 的补上、停在拉起中的
    /// 转空闲。配置里已经没有的插件，名下实例一律标 gone（原因「插件已
    /// 移除」）；插件不可用的，它名下拉起中的记录标 gone（原因「插件不可
    /// 用，拉起没有完成」）。最后给每个活实例跑一遍 [`Core::pump`]，把
    /// 没送到的话补上。probe 只读不记账，回来统一在写锁里落账。
    pub async fn reconcile(&self) -> Result<(), Error> {
        let s = self.store.snapshot().await?;
        let mut probed: Vec<(String, ProbeOk)> = Vec::new();
        for name in self.config.plugin.keys() {
            if self.plugins.state(name) != PluginState::Ready {
                continue;
            }
            let instances: Vec<ProbeItem> = s
                .agents
                .values()
                .filter(|a| a.state != AgentState::Gone && a.runtime == *name)
                .map(|a| ProbeItem {
                    instance: agent_addr(a.id),
                    runtime_id: a.runtime_id.clone(),
                })
                .collect();
            if instances.is_empty() {
                continue;
            }
            let params = serde_json::to_value(ProbeParams { instances })
                .map_err(|error| Error::Io(format!("probe 的参数编不出来：{error}")))?;
            match self.plugins.call(name, "probe", params).await {
                Ok(reply) => match serde_json::from_value::<ProbeOk>(reply) {
                    Ok(ok) => probed.push((name.clone(), ok)),
                    Err(error) => tracing::warn!(
                        plugin = %name,
                        error = %error,
                        "probe 的回答形状不对，这个插件这轮不对账"
                    ),
                },
                Err(error) => tracing::warn!(
                    plugin = %name,
                    error = %error,
                    "probe 调不上，这个插件这轮不对账"
                ),
            }
        }
        {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await?;
            let now = now_ms();
            let mut changes: Vec<Change> = Vec::new();
            // 配置里已经没有的插件：名下活着的实例一律标 gone。
            for a in s.agents.values().filter(|a| {
                a.state != AgentState::Gone && !self.config.plugin.contains_key(&a.runtime)
            }) {
                changes.extend(flow::instance_gone(&s, a.id, "插件已移除", now));
            }
            // 不可用的插件：它名下拉起中的记录收口——拉起没有完成，标 gone；
            // 实例若其实起来了，标 gone 后进不了 probe 名单，本程序内不会
            // 重新认领——用户按 `hc ls --all --label task-bus=<编号>` 手动
            // 核对和清理（见 SKILL.md）。
            for a in s.agents.values().filter(|a| {
                a.state == AgentState::Starting
                    && self.plugins.state(&a.runtime) == PluginState::Unavailable
            }) {
                changes.extend(flow::instance_gone(
                    &s,
                    a.id,
                    "插件不可用，拉起没有完成",
                    now,
                ));
            }
            for (plugin, ok) in &probed {
                for instance in &ok.gone {
                    let Ok(id) = parse_agent_addr(instance) else {
                        continue;
                    };
                    let Some(a) = s.agents.get(&id) else {
                        continue;
                    };
                    if a.state == AgentState::Gone || a.runtime != *plugin {
                        continue;
                    }
                    changes.extend(flow::instance_gone(&s, id, "实例不在了", now));
                }
                for alive in &ok.alive {
                    let Ok(id) = parse_agent_addr(&alive.instance) else {
                        continue;
                    };
                    let Some(a) = s.agents.get(&id) else {
                        continue;
                    };
                    if a.state == AgentState::Gone || a.runtime != *plugin {
                        continue;
                    }
                    // 还在而账上缺运行时 ID 的补上；停在拉起中的转空闲。
                    let missing_id = a.runtime_id.is_none() && !alive.runtime_id.is_empty();
                    if missing_id || a.state == AgentState::Starting {
                        let mut na = a.clone();
                        if missing_id {
                            na.runtime_id = Some(alive.runtime_id.clone());
                        }
                        na.state = AgentState::Idle;
                        na.update_time = now;
                        changes.push(Change::Agent(na));
                    }
                }
            }
            if !changes.is_empty() {
                self.store.apply(&changes).await?;
            }
        }
        // 对过账了，给每个活实例跑一遍 pump，把没送到的话补送出去。
        let s = self.store.snapshot().await?;
        for a in s.agents.values().filter(|a| {
            a.state != AgentState::Gone
                && self.config.plugin.contains_key(&a.runtime)
                && self.plugins.state(&a.runtime) == PluginState::Ready
        }) {
            self.pump(a.id);
        }
        Ok(())
    }

    /// 通知循环（设计 2026-12-15 第 6 节）：账本一变或者到了点就看一遍有没有
    /// 要送的通知，送出去并记账；送不过去的按退避重试。常驻进程起步时挂一个。
    pub fn start_notifier(self: &Arc<Self>) {
        let core = Arc::clone(self);
        tokio::spawn(async move { core.notifier().await });
    }

    async fn notifier(&self) {
        loop {
            // 先登记再查账：登记之后账上的变化一定会叫醒下一轮。
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            self.notify_once().await;
            self.pump_queued().await;
            tokio::select! {
                _ = tokio::time::sleep(notify_tick()) => {}
                _ = &mut notified => {}
            }
        }
    }

    /// 看一遍账：算出要送的通知，逐条送；送到了记任务上的时间列，送不到
    /// 记下退避时刻。静默到期的不直接通知：先探活，实例还在就只记一次
    /// 检查，探不出死活才算异常（2026-12-15 补）。
    async fn notify_once(&self) {
        let Ok(s) = self.store.snapshot().await else {
            return;
        };
        let mut facts = BTreeMap::new();
        for t in s.tasks.values() {
            if let Some(holder) = t.assignee_id
                && matches!(t.state, TaskState::Running | TaskState::Blocked)
            {
                facts.insert(
                    t.id,
                    Facts {
                        last_report_ms: self
                            .store
                            .last_report_ms(t.id, holder)
                            .await
                            .ok()
                            .flatten(),
                        last_note_ms: self.store.last_note_ms(t.id, holder).await.ok().flatten(),
                    },
                );
            }
        }
        let limits = Limits {
            renotify_ms: self.config.renotify_ms(),
            silent_default_ms: self.config.silent_default_ms(),
        };
        let plan = notify::plan(&s, &facts, now_ms(), &limits);
        let mut notices = plan.notices;
        for (check, outcome) in self.probe_checks(&plan.checks, &s).await {
            match outcome {
                CheckOutcome::Alive => self.record_check(check.task).await,
                CheckOutcome::Gone => {
                    if let Some(a) = s.agents.get(&check.agent) {
                        self.on_gone(&a.runtime.clone(), &agent_addr(check.agent), "实例不在了")
                            .await
                            .ok();
                    }
                }
                CheckOutcome::Unknown => {
                    // 上级是操作者或已经不在了就没处说，这一期只记检查——
                    // 不然每个节拍都要再问一次插件（真 `hc` 是要拉子进程的）。
                    let Some(t) = s.tasks.get(&check.task) else {
                        continue;
                    };
                    let Some(to) = notify::superior_to_notify(&s, t) else {
                        self.record_check(check.task).await;
                        continue;
                    };
                    notices.push(Notice {
                        agent: to,
                        task: check.task,
                        kind: NoticeKind::Silent,
                        text: notice::silent(
                            &task_addr(check.task),
                            &t.title,
                            check.minutes,
                            &agent_addr(check.agent),
                        ),
                    });
                }
            }
        }
        for n in notices {
            if !self.retry_due(n.agent) {
                continue;
            }
            // 附注通知只按真写进账本的新附注发：先占住这条任务，送成前后
            // 重扫账本不会把同一条附注再发一次。
            if n.kind == NoticeKind::Notes
                && !self
                    .notes_inflight
                    .lock()
                    .expect("附注在途表的锁没被毒")
                    .insert(n.task)
            {
                continue;
            }
            let Some((plugin, runtime_id)) = s
                .agents
                .get(&n.agent)
                .filter(|a| a.state != AgentState::Gone)
                .map(|a| (a.runtime.clone(), a.runtime_id.clone().unwrap_or_default()))
            else {
                if n.kind == NoticeKind::Notes {
                    self.notes_inflight
                        .lock()
                        .expect("附注在途表的锁没被毒")
                        .remove(&n.task);
                }
                continue;
            };
            let Ok(params) = serde_json::to_value(DeliverParams {
                instance: agent_addr(n.agent),
                runtime_id,
                text: n.text.clone(),
            }) else {
                if n.kind == NoticeKind::Notes {
                    self.notes_inflight
                        .lock()
                        .expect("附注在途表的锁没被毒")
                        .remove(&n.task);
                }
                continue;
            };
            match self.plugins.call(&plugin, "deliver", params).await {
                Ok(_) => {
                    self.retry
                        .lock()
                        .expect("退避表的锁没被毒")
                        .remove(&n.agent);
                    self.record_notice(&n, facts.get(&n.task).and_then(|f| f.last_note_ms))
                        .await;
                }
                Err(error) => {
                    tracing::warn!(
                        agent = %agent_addr(n.agent),
                        task = %task_addr(n.task),
                        kind = ?n.kind,
                        error = %error,
                        "通知送不过去，稍后再试"
                    );
                    self.retry_backoff(n.agent);
                }
            }
            if n.kind == NoticeKind::Notes {
                self.notes_inflight
                    .lock()
                    .expect("附注在途表的锁没被毒")
                    .remove(&n.task);
            }
        }
    }

    /// 探活：把静默到期的实例按插件分组交给 `probe`，看谁还在。
    /// 插件没就绪、调不上、答不成形的，这些实例算「不知道」——只有这种
    /// 情况才惊动上级（2026-12-15 补）。
    async fn probe_checks(
        &self,
        checks: &[notify::Check],
        s: &Snapshot,
    ) -> Vec<(notify::Check, CheckOutcome)> {
        let mut groups: BTreeMap<String, Vec<notify::Check>> = BTreeMap::new();
        for c in checks {
            if let Some(a) = s.agents.get(&c.agent) {
                groups.entry(a.runtime.clone()).or_default().push(*c);
            }
        }
        let mut out = Vec::new();
        for (plugin, group) in groups {
            let unknown = || group.iter().map(|c| (*c, CheckOutcome::Unknown));
            if self.plugins.state(&plugin) != PluginState::Ready {
                out.extend(unknown());
                continue;
            }
            let items: Vec<ProbeItem> = group
                .iter()
                .filter_map(|c| {
                    let a = s.agents.get(&c.agent)?;
                    Some(ProbeItem {
                        instance: agent_addr(a.id),
                        runtime_id: a.runtime_id.clone(),
                    })
                })
                .collect();
            let Ok(params) = serde_json::to_value(ProbeParams { instances: items }) else {
                out.extend(unknown());
                continue;
            };
            match self.plugins.call(&plugin, "probe", params).await {
                Ok(reply) => match serde_json::from_value::<ProbeOk>(reply) {
                    Ok(ok) => {
                        for c in group {
                            let instance = agent_addr(c.agent);
                            let outcome = if ok.alive.iter().any(|a| a.instance == instance) {
                                CheckOutcome::Alive
                            } else if ok.gone.contains(&instance) {
                                CheckOutcome::Gone
                            } else {
                                CheckOutcome::Unknown
                            };
                            out.push((c, outcome));
                        }
                    }
                    Err(error) => {
                        tracing::warn!(plugin = %plugin, error = %error, "probe 的回答形状不对");
                        out.extend(unknown());
                    }
                },
                Err(error) => {
                    tracing::warn!(plugin = %plugin, error = %error, "probe 调不上");
                    out.extend(unknown());
                }
            }
        }
        out
    }

    /// 探到实例还在：这一期就算检查过了，不通知任何人。
    async fn record_check(&self, task_id: Id) {
        let _write = self.write_lock.lock().await;
        let Ok(s) = self.store.snapshot().await else {
            return;
        };
        let Some(t) = s.tasks.get(&task_id) else {
            return;
        };
        let mut fresh = t.clone();
        fresh.silent_checked_time = Some(now_ms());
        if let Err(cause) = self.store.apply(&[Change::Task(fresh, None)]).await {
            tracing::warn!(task = %task_addr(task_id), cause = %cause, "检查时间记不进账本");
        }
    }

    /// 这条通知记住了没有：结果通知记送达时间，静默提醒记这一期已处理，
    /// 附注通知记「这条附注已经告诉过调度 Agent」。
    async fn record_notice(&self, n: &Notice, note_time: Option<i64>) {
        let _write = self.write_lock.lock().await;
        let Ok(s) = self.store.snapshot().await else {
            return;
        };
        let Some(t) = s.tasks.get(&n.task) else {
            return;
        };
        let mut fresh = t.clone();
        let now = now_ms();
        match n.kind {
            NoticeKind::Result => fresh.result_notified_time = Some(now),
            NoticeKind::Silent => fresh.silent_checked_time = Some(now),
            NoticeKind::Notes => fresh.notes_notified_time = Some(note_time.unwrap_or(now)),
        }
        if let Err(cause) = self.store.apply(&[Change::Task(fresh, None)]).await {
            tracing::warn!(task = %task_addr(n.task), cause = %cause, "通知记录记不进账本");
        }
    }

    /// 这个实例的退避时间到了没有。
    fn retry_due(&self, agent: Id) -> bool {
        self.retry
            .lock()
            .expect("退避表的锁没被毒")
            .get(&agent)
            .is_none_or(|(at, _)| Instant::now() >= *at)
    }

    /// 送不过去：从 1 秒起每次翻倍，最长 60 秒。
    fn retry_backoff(&self, agent: Id) {
        let mut table = self.retry.lock().expect("退避表的锁没被毒");
        let failed = table.get(&agent).map_or(0, |(_, n)| *n + 1);
        let secs = RETRY_MIN_SECS.saturating_mul(1u64 << failed.min(6));
        table.insert(agent, (Instant::now() + Duration::from_secs(secs), failed));
    }

    /// 给一个实例把它该收的通知送过去。立刻返回，送达在后台进行
    /// （[`Core::deliver_pending`]）；派发用它触发（申报在后面的任务里
    /// 也走它），命令不等它。
    pub fn pump(&self, agent_id: Id) {
        let Some(core) = self.self_ref.upgrade() else {
            return; // 常驻进程正在收摊
        };
        tokio::spawn(async move { core.deliver_pending(agent_id).await });
    }

    /// 前置刚齐的任务可能在别人名下排着队：扫一遍账本，把有可送任务的
    /// 实例都推一遍。一条任务结束之后调（2026-12-15 补：j1 完成，
    /// 早先派给别人的 j2 才会被送出去）。
    async fn pump_queued(&self) {
        let Ok(s) = self.store.snapshot().await else {
            return;
        };
        let agents: BTreeSet<Id> = s
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Queued)
            .filter_map(|t| t.assignee_id)
            .filter(|id| flow::next_delivery(&s, *id).is_some())
            .collect();
        for id in agents {
            self.pump(id);
        }
    }

    /// 给一个实例发一条即时通知（附注的通知）：在后台送，不记账、不占
    /// 送达登记——它和排队任务的通知是两回事，实例忙不忙都送。送不出去
    /// 只记一条日志（它不在账上，没法重试）。实例已经不在了就什么都不做。
    pub fn tell(&self, agent_id: Id, text: String) {
        let Some(core) = self.self_ref.upgrade() else {
            return; // 常驻进程正在收摊
        };
        tokio::spawn(async move { core.deliver_now(agent_id, text).await });
    }

    /// 即时通知的正文：看一眼实例还活着，把话交给插件送出去。
    async fn deliver_now(&self, agent_id: Id, text: String) {
        let (plugin, instance, runtime_id) = {
            let Ok(s) = self.store.snapshot().await else {
                return;
            };
            let Some(a) = s.agents.get(&agent_id) else {
                return;
            };
            if a.state == AgentState::Gone {
                return;
            }
            (
                a.runtime.clone(),
                agent_addr(a.id),
                a.runtime_id.clone().unwrap_or_default(),
            )
        };
        let Ok(params) = serde_json::to_value(DeliverParams {
            instance,
            runtime_id,
            text,
        }) else {
            return;
        };
        if let Err(error) = self.plugins.call(&plugin, "deliver", params).await {
            tracing::warn!(
                agent = %agent_addr(agent_id),
                error = %error,
                "即时通知送不过去"
            );
        }
    }

    /// 送通知的循环（在后台任务里跑）：一条送完记账，再看下一条，
    /// 直到没有可送的。
    async fn deliver_pending(&self, agent_id: Id) {
        while let Some(job) = self.next_notice(agent_id).await {
            let params = serde_json::to_value(DeliverParams {
                instance: job.instance,
                runtime_id: job.runtime_id,
                text: job.text,
            });
            let error = match params {
                Ok(params) => match self.plugins.call(&job.plugin, "deliver", params).await {
                    Ok(_) => None,
                    Err(error) => {
                        tracing::warn!(
                            agent = %agent_addr(agent_id),
                            task = %task_addr(job.task_id),
                            error = %error,
                            "通知送不过去"
                        );
                        Some(error.to_string())
                    }
                },
                Err(error) => Some(error.to_string()),
            };
            self.record_delivery(agent_id, job.task_id, error.as_deref())
                .await;
            if error.is_some() {
                // 送不过去不等谁来重新派发：退避一会儿再试，直到任务不再排队。
                self.retry_backoff(agent_id);
                let wait = self
                    .retry
                    .lock()
                    .expect("退避表的锁没被毒")
                    .get(&agent_id)
                    .map(|(at, _)| at.saturating_duration_since(Instant::now()))
                    .unwrap_or_default();
                tokio::time::sleep(wait).await;
                let still_queued = self.store.snapshot().await.is_ok_and(|s| {
                    s.tasks.get(&job.task_id).is_some_and(|t| {
                        t.state == TaskState::Queued && t.assignee_id == Some(agent_id)
                    })
                });
                if !still_queued {
                    return;
                }
            }
        }
    }

    /// 写锁里判定该不该送：实例活着且空闲、有排头的通知，而且这个实例
    /// 没有别的在途送达。都满足就登记在途，把要送的东西拿出来。
    async fn next_notice(&self, agent_id: Id) -> Option<Delivery> {
        let _write = self.write_lock.lock().await;
        let s = self.store.snapshot().await.ok()?;
        let agent = s.agents.get(&agent_id)?;
        if agent.state != AgentState::Idle {
            return None;
        }
        let task_id = flow::next_delivery(&s, agent_id)?;
        let t = s.tasks.get(&task_id)?;
        let job = Delivery {
            task_id,
            plugin: agent.runtime.clone(),
            instance: agent_addr(agent_id),
            runtime_id: agent.runtime_id.clone().unwrap_or_default(),
            text: notice::task(&task_addr(task_id), &t.title, &t.summary),
        };
        let mut delivering = self.delivering.lock().expect("送达登记的锁没被毒");
        if !delivering.insert(agent_id) {
            return None; // 已有一条在途，那个循环会接着送
        }
        Some(job)
    }

    /// 通知有了结果：写锁里记一笔 [`flow::delivery_result`]（任务还在排队的
    /// 时候才记，等在途的这几秒里它可能已经被取消了），注销登记，叫醒等待者。
    async fn record_delivery(&self, agent_id: Id, task_id: Id, error: Option<&str>) {
        {
            let _write = self.write_lock.lock().await;
            let s = self.store.snapshot().await;
            if let Ok(s) = s
                && let Some(t) = s.tasks.get(&task_id)
                && t.state == TaskState::Queued
                && t.assignee_id == Some(agent_id)
            {
                let change = flow::delivery_result(&s, task_id, error, now_ms());
                if let Err(cause) = self.store.apply(&[change]).await {
                    tracing::warn!(
                        task = %task_addr(task_id),
                        cause = %cause,
                        "送达结果记不进账本"
                    );
                }
            }
            self.delivering
                .lock()
                .expect("送达登记的锁没被毒")
                .remove(&agent_id);
        }
        self.wake.notify_waiters();
    }

    /// 找种类：先在指定的插件（`--plugin`，缺省调用方所在运行时）里找，
    /// 找不到而别的插件有且只有一个同名的就用它；都不行回 `not_found`。
    fn resolve_kind(&self, preferred: Option<&str>, kind: &str) -> Result<(String, Kind), Error> {
        if let Some(name) = preferred {
            for k in self.plugins.kinds(name) {
                if k.name == kind {
                    return Ok((name.to_owned(), k));
                }
            }
        }
        let mut others: Vec<(String, Kind)> = Vec::new();
        for name in self.config.plugin.keys() {
            if Some(name.as_str()) == preferred {
                continue;
            }
            for k in self.plugins.kinds(name) {
                if k.name == kind {
                    others.push((name.clone(), k));
                }
            }
        }
        match others.as_slice() {
            [(name, k)] => Ok((name.clone(), k.clone())),
            [] => Err(Error::NotFound(format!("种类 {kind} 不存在"))),
            _ => Err(Error::NotFound(format!(
                "种类 {kind} 在几个插件里都有，用 --plugin 挑一个"
            ))),
        }
    }
}

/// 谁能停这个 Agent（设计第 6 节的表）：创建它的人、它自己、操作者，
/// 以及它所在任务子树的经手人。
fn can_stop(s: &Snapshot, by: &Caller, a: &Agent) -> bool {
    let Some(me) = by.0 else {
        return true; // 操作者
    };
    if a.owner_id == Some(me) || a.id == me {
        return true;
    }
    // 它挂在哪个任务下（建在之下，或者正干着），那个任务的经手人能停它。
    let attached = a
        .under_task_id
        .or_else(|| rules::held_task(s, a.id).map(|t| t.id));
    attached.is_some_and(|u| rules::manager_of(s, u) == *by)
}

/// 一条正要送出去的通知：送给谁、走哪个插件、说什么。
struct Delivery {
    task_id: Id,
    plugin: String,
    instance: String,
    runtime_id: String,
    text: String,
}

/// 一条 `Conflict` 错误。
fn conflict(kind: &'static str, message: impl Into<String>, hint: impl Into<String>) -> Error {
    Error::Conflict {
        kind,
        message: message.into(),
        hint: hint.into(),
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{Caller, TaskState};
    use crate::runtime::flow::{agent, task};
    use crate::store::Snapshot;

    use super::*;

    /// `r1` 主控；`j5` 归它建、派给 `r3` 进行中；`r2`、`r4` 都建在 `j5` 之下，
    /// `r2` 是 `r1` 建的，`r4` 是 `r2` 建的。
    fn fixture() -> Snapshot {
        let mut s = Snapshot::default();
        s.agents
            .insert(1, agent(1, AgentOrigin::Joined, None, None));
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), Some(5)));
        s.agents
            .insert(3, agent(3, AgentOrigin::Joined, None, None));
        s.agents
            .insert(4, agent(4, AgentOrigin::Created, Some(2), Some(5)));
        s.tasks
            .insert(5, task(5, None, Some(1), Some(3), TaskState::Running));
        s
    }

    #[test]
    fn stop_permissions_follow_the_design_table() {
        let s = fixture();
        let can = |by: Caller, id: Id| can_stop(&s, &by, &s.agents[&id]);
        assert!(can(Caller(Some(1)), 2), "创建者能停");
        assert!(can(Caller(Some(2)), 2), "自己能停");
        assert!(can(Caller(None), 2), "操作者能停");
        assert!(
            can(Caller(Some(3)), 4),
            "任务子树的经手人能停子树里的 Agent"
        );
        assert!(can(Caller(Some(2)), 4), "创建它的人也能停");
        assert!(!can(Caller(Some(4)), 2), "外人不能停");
        assert!(
            !can(Caller(Some(1)), 4),
            "任务的创建者不在表里，不能停别人建的 Agent"
        );
    }

    #[test]
    fn the_manager_of_a_task_can_stop_the_agent_holding_it() {
        let mut s = Snapshot::default();
        s.agents
            .insert(2, agent(2, AgentOrigin::Joined, None, None));
        s.agents
            .insert(3, agent(3, AgentOrigin::Joined, None, None));
        s.tasks
            .insert(5, task(5, None, None, Some(2), TaskState::Running));
        s.tasks
            .insert(7, task(7, Some(5), None, Some(3), TaskState::Running));
        // r3 没建在哪个任务下，正干着 j7；j5 被 r2 持有，j7 的经手人是 r2。
        assert!(
            can_stop(&s, &Caller(Some(2)), &s.agents[&3]),
            "经手人能停正干着它任务的 Agent"
        );
        assert!(!can_stop(&s, &Caller(Some(3)), &s.agents[&2]));
    }
}
