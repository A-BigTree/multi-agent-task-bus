//! 行结构和模型记录的互转；`after_ids`、`extra_info` 在这里和 JSON 文字互转。

use serde_json::Value;
use sqlx::FromRow;

use crate::model::{Agent, AgentOrigin, AgentState, Error, Id, Task, TaskState, TaskType};

/// `agents` 表的一行，JSON 字段还是文字。
#[derive(Debug, FromRow)]
pub struct AgentRow {
    pub id: Id,
    pub runtime: String,
    pub runtime_id: Option<String>,
    pub name: String,
    pub origin: AgentOrigin,
    pub owner_id: Option<Id>,
    pub under_task_id: Option<Id>,
    pub state: AgentState,
    pub gone_reason: Option<String>,
    pub cwd: String,
    pub extra_info: Option<String>,
    pub create_time: i64,
    pub update_time: i64,
}

impl TryFrom<AgentRow> for Agent {
    type Error = Error;

    fn try_from(row: AgentRow) -> Result<Self, Self::Error> {
        Ok(Agent {
            id: row.id,
            runtime: row.runtime,
            runtime_id: row.runtime_id,
            name: row.name,
            origin: row.origin,
            owner_id: row.owner_id,
            under_task_id: row.under_task_id,
            state: row.state,
            gone_reason: row.gone_reason,
            cwd: row.cwd,
            extra_info: parse_json(row.extra_info)?,
            create_time: row.create_time,
            update_time: row.update_time,
        })
    }
}

impl From<&Agent> for AgentRow {
    fn from(agent: &Agent) -> Self {
        Self {
            id: agent.id,
            runtime: agent.runtime.clone(),
            runtime_id: agent.runtime_id.clone(),
            name: agent.name.clone(),
            origin: agent.origin,
            owner_id: agent.owner_id,
            under_task_id: agent.under_task_id,
            state: agent.state,
            gone_reason: agent.gone_reason.clone(),
            cwd: agent.cwd.clone(),
            extra_info: agent.extra_info.as_ref().map(|value| value.to_string()),
            create_time: agent.create_time,
            update_time: agent.update_time,
        }
    }
}

/// `tasks` 表的一行，`after_ids` 还是 JSON 文字。
#[derive(Debug, FromRow)]
pub struct TaskRow {
    pub id: Id,
    pub title: String,
    pub summary: String,
    pub description: Option<String>,
    pub parent_id: Option<Id>,
    pub after_ids: String,
    pub owner_id: Option<Id>,
    pub assignee_id: Option<Id>,
    pub state: TaskState,
    pub attempt: i64,
    pub delivered_time: Option<i64>,
    pub delivery_error: Option<String>,
    pub result: Option<String>,
    pub create_time: i64,
    pub update_time: i64,
    pub ended_time: Option<i64>,
    pub collected_time: Option<i64>,
    #[sqlx(rename = "type")]
    pub task_type: TaskType,
    pub silent_timeout: Option<i64>,
    pub result_notified_time: Option<i64>,
    pub silent_notified_time: Option<i64>,
    pub notes_notified_time: Option<i64>,
}

impl TryFrom<TaskRow> for Task {
    type Error = Error;

    fn try_from(row: TaskRow) -> Result<Self, Self::Error> {
        let after_ids: Vec<Id> = serde_json::from_str(&row.after_ids)
            .map_err(|error| Error::Store(format!("after_ids 不是合法的 JSON 数组：{error}")))?;
        Ok(Task {
            id: row.id,
            title: row.title,
            summary: row.summary,
            description: row.description,
            parent_id: row.parent_id,
            after_ids,
            owner_id: row.owner_id,
            assignee_id: row.assignee_id,
            state: row.state,
            attempt: row.attempt,
            delivered_time: row.delivered_time,
            delivery_error: row.delivery_error,
            result: row.result,
            create_time: row.create_time,
            update_time: row.update_time,
            ended_time: row.ended_time,
            collected_time: row.collected_time,
            task_type: row.task_type,
            silent_timeout: row.silent_timeout,
            result_notified_time: row.result_notified_time,
            silent_notified_time: row.silent_notified_time,
            notes_notified_time: row.notes_notified_time,
        })
    }
}

impl From<&Task> for TaskRow {
    fn from(task: &Task) -> Self {
        Self {
            id: task.id,
            title: task.title.clone(),
            summary: task.summary.clone(),
            description: task.description.clone(),
            parent_id: task.parent_id,
            after_ids: serde_json::to_string(&task.after_ids).expect("Id 数组一定能序列化成 JSON"),
            owner_id: task.owner_id,
            assignee_id: task.assignee_id,
            state: task.state,
            attempt: task.attempt,
            delivered_time: task.delivered_time,
            delivery_error: task.delivery_error.clone(),
            result: task.result.clone(),
            create_time: task.create_time,
            update_time: task.update_time,
            ended_time: task.ended_time,
            collected_time: task.collected_time,
            task_type: task.task_type,
            silent_timeout: task.silent_timeout,
            result_notified_time: task.result_notified_time,
            silent_notified_time: task.silent_notified_time,
            notes_notified_time: task.notes_notified_time,
        }
    }
}

/// JSON 文字换回值；坏了算账本损坏。
fn parse_json(text: Option<String>) -> Result<Option<Value>, Error> {
    text.map(|text| {
        serde_json::from_str(&text).map_err(|error| Error::Store(format!("JSON 字段坏了：{error}")))
    })
    .transpose()
}
