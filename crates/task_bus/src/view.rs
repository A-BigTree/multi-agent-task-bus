//! 账本记录换线上的视图：只有转换，没有逻辑。
//!
//! 编号在账里是行号，出去是 `r1`、`j1` 这样的地址；多余的时间字段不带。

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::model::{Agent, AgentOrigin, AgentState, agent_addr, task_addr};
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
        origin: origin_word(a.origin),
        owner: a.owner_id.map(agent_addr),
        under_task: a.under_task_id.map(task_addr),
        cwd: a.cwd.clone(),
        extra: a.extra_info.clone().unwrap_or_else(|| json!({})),
        busy: rules::busy(s, a.id),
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

/// 来历的线上用词。
fn origin_word(origin: AgentOrigin) -> String {
    match origin {
        AgentOrigin::Joined => "joined".into(),
        AgentOrigin::Created => "created".into(),
    }
}
