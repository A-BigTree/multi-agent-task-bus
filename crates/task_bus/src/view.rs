//! 账本记录换线上的视图：只有转换，没有逻辑。
//!
//! 编号在账里是行号，出去是 `r1`、`j1` 这样的地址；多余的时间字段不带。

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::model::{
    Agent, AgentOrigin, AgentState, Event, Note, Task, TaskState, agent_addr, task_addr,
};
use crate::runtime::rules;
use crate::store::Snapshot;

/// 一条 Agent 记录的线上形状。
#[derive(Debug, Serialize, JsonSchema)]
pub struct AgentView {
    /// `r1` 这样的地址。
    pub id: String,
    pub name: String,
    /// 运行时标识，就是插件名。
    pub runtime: String,
    /// 运行时那边的标识，拉起后才有。
    pub runtime_id: Option<String>,
    /// `starting`、`idle`、`gone`。
    pub state: String,
    /// 不在了的原因，活着的时候是没有的。
    pub gone_reason: Option<String>,
    /// `joined`（自己加进来的）或 `created`（总线拉起的）。
    pub origin: String,
    /// 创建者的地址，操作者建的就是没有。
    pub owner: Option<String>,
    /// 建在哪个任务之下，`j1` 这样的地址。
    pub under_task: Option<String>,
    pub cwd: String,
    /// 插件报的扩展信息，没有就是空对象。
    pub extra: Value,
    /// 手上有没有正在干的活。
    pub busy: bool,
}

/// 一类可拉起种类的线上形状。
#[derive(Debug, Serialize, JsonSchema)]
pub struct KindView {
    pub name: String,
    /// 哪个插件（运行时）能建它。
    pub runtime: String,
    pub summary: String,
    /// 拉起命令，插件可以不报。
    pub command: Vec<String>,
}

/// 一条 Agent 记录换成视图。
pub fn agent(a: &Agent, s: &Snapshot) -> AgentView {
    AgentView {
        id: agent_addr(a.id),
        name: a.name.clone(),
        runtime: a.runtime.clone(),
        runtime_id: a.runtime_id.clone(),
        state: state_word(a.state),
        gone_reason: a.gone_reason.clone(),
        origin: origin_word(a.origin),
        owner: a.owner_id.map(agent_addr),
        under_task: a.under_task_id.map(task_addr),
        cwd: a.cwd.clone(),
        extra: a.extra_info.clone().unwrap_or_else(|| json!({})),
        busy: rules::busy(s, a.id),
    }
}

/// 一条任务记录的线上形状。
#[derive(Debug, Serialize, JsonSchema)]
pub struct TaskView {
    /// `j1` 这样的地址。
    pub id: String,
    pub title: String,
    /// 给 Agent 看的简述。
    pub summary: String,
    /// `waiting`、`ready`、`queued`、`running`、`blocked`、`done`、`failed`、
    /// `lost`、`cancelled`。
    pub state: String,
    /// 父任务的地址，根任务没有。
    pub parent: Option<String>,
    /// 前置任务的地址。
    pub after: Vec<String>,
    /// 创建者的地址，操作者建的就是没有。
    pub owner: Option<String>,
    /// 派给了哪个 Agent，还没派就是没有。
    pub assignee: Option<String>,
    /// 第几次派工，从 1 起。
    pub attempt: i64,
    /// 通知送到了没有。
    pub delivered: bool,
    /// 通知送不过去的原因。
    pub delivery_error: Option<String>,
    /// 到没到终态。
    pub ended: bool,
    /// 结果被上级取走了没有。
    pub collected: bool,
}

/// 一条前置任务现在的状态。
#[derive(Debug, Serialize, JsonSchema)]
pub struct BlockedBy {
    /// `j1` 这样的地址。
    pub id: String,
    pub state: String,
}

/// 任务下的一条附注。
#[derive(Debug, Serialize, JsonSchema)]
pub struct NoteView {
    pub id: i64,
    /// 谁写的，`r1` 这样的地址，人写的就是没有。
    pub author: Option<String>,
    pub text: String,
    /// 记下的时刻，毫秒。
    pub create_time: i64,
}

/// 任务状态机上的一条流转记录。
#[derive(Debug, Serialize, JsonSchema)]
pub struct EventView {
    /// 原状态，新建时没有。
    pub from: Option<String>,
    pub to: String,
    /// 触发者的地址，总线自己记的就没有。
    pub actor: Option<String>,
    pub detail: String,
    /// 记下的时刻，毫秒。
    pub time: i64,
}

/// 一条任务的详情：[`TaskView`] 的全部字段，加上全文、结果、前置、附注
/// 和状态流转记录。全文只在调用方要了的时候给（`--description`），
/// 流转记录同（`--events`）。
#[derive(Debug, Serialize, JsonSchema)]
pub struct TaskDetailView {
    #[serde(flatten)]
    pub task: TaskView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Agent 交回来的结果，还没交就是没有。
    pub result: Option<String>,
    /// 各条前置任务现在的状态。
    pub blocked_by: Vec<BlockedBy>,
    /// 任务下的附注。
    pub notes: Vec<NoteView>,
    /// 状态流转记录。
    pub events: Vec<EventView>,
}

/// 一条任务记录换成视图。
pub fn task(t: &Task) -> TaskView {
    TaskView {
        id: task_addr(t.id),
        title: t.title.clone(),
        summary: t.summary.clone(),
        state: task_state_word(t.state),
        parent: t.parent_id.map(task_addr),
        after: t.after_ids.iter().map(|id| task_addr(*id)).collect(),
        owner: t.owner_id.map(agent_addr),
        assignee: t.assignee_id.map(agent_addr),
        attempt: t.attempt,
        delivered: t.delivered_time.is_some(),
        delivery_error: t.delivery_error.clone(),
        ended: t.state.is_end(),
        collected: t.collected_time.is_some(),
    }
}

/// 一批附注换成视图。
pub fn notes(notes: &[Note]) -> Vec<NoteView> {
    notes
        .iter()
        .map(|n| NoteView {
            id: n.id,
            author: n.author_id.map(agent_addr),
            text: n.text.clone(),
            create_time: n.create_time,
        })
        .collect()
}

/// 一条任务换成详情视图。`description` 是调用方要了才带的全文；
/// `task_notes` 和 `events` 是账本里查出来的原文。前置的状态从 `s` 里看。
pub fn task_detail(
    t: &Task,
    s: &Snapshot,
    description: Option<String>,
    task_notes: Vec<Note>,
    events: Vec<Event>,
) -> TaskDetailView {
    TaskDetailView {
        task: task(t),
        description,
        result: t.result.clone(),
        blocked_by: t
            .after_ids
            .iter()
            .filter_map(|id| {
                s.tasks.get(id).map(|after| BlockedBy {
                    id: task_addr(*id),
                    state: task_state_word(after.state),
                })
            })
            .collect(),
        notes: notes(&task_notes),
        events: events
            .iter()
            .map(|e| EventView {
                from: e.from_state.map(task_state_word),
                to: task_state_word(e.to_state),
                actor: e.actor_id.map(agent_addr),
                detail: e.detail.clone(),
                time: e.create_time,
            })
            .collect(),
    }
}

/// 状态的线上用词，和账本里存的 snake_case 一致。
fn state_word(state: AgentState) -> String {
    match state {
        AgentState::Starting => "starting".into(),
        AgentState::Idle => "idle".into(),
        AgentState::Gone => "gone".into(),
    }
}

/// 任务状态的线上用词，和账本里存的 snake_case 一致。
fn task_state_word(state: TaskState) -> String {
    match state {
        TaskState::Waiting => "waiting",
        TaskState::Ready => "ready",
        TaskState::Queued => "queued",
        TaskState::Running => "running",
        TaskState::Blocked => "blocked",
        TaskState::Done => "done",
        TaskState::Failed => "failed",
        TaskState::Lost => "lost",
        TaskState::Cancelled => "cancelled",
    }
    .to_owned()
}

/// 来历的线上用词。
fn origin_word(origin: AgentOrigin) -> String {
    match origin {
        AgentOrigin::Joined => "joined".into(),
        AgentOrigin::Created => "created".into(),
    }
}
