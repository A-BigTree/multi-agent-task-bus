//! 流转规则：任务状态机、派发、领取、申报这些纯函数（任务 6 落地）。
//!
//! 本任务先放任务 5、6 测试共用的两个构造函数。

#[cfg(test)]
use crate::model::{Agent, AgentOrigin, AgentState, Id, Task, TaskState};

/// 测试用的 Agent 记录：空闲、文字和目录留空，归属照给。
#[cfg(test)]
pub(crate) fn agent(
    id: Id,
    origin: AgentOrigin,
    owner: Option<Id>,
    under_task: Option<Id>,
) -> Agent {
    Agent {
        id,
        runtime: String::new(),
        runtime_id: None,
        name: String::new(),
        origin,
        owner_id: owner,
        under_task_id: under_task,
        state: AgentState::Idle,
        gone_reason: None,
        cwd: String::new(),
        extra_info: None,
        create_time: 0,
        update_time: 0,
    }
}

/// 测试用的任务记录：第一稿、可派，前置和交付痕迹留空，归属照给。
#[cfg(test)]
pub(crate) fn task(
    id: Id,
    parent: Option<Id>,
    owner: Option<Id>,
    assignee: Option<Id>,
    state: TaskState,
) -> Task {
    Task {
        id,
        title: String::new(),
        summary: String::new(),
        description: None,
        parent_id: parent,
        after_ids: Vec::new(),
        owner_id: owner,
        assignee_id: assignee,
        state,
        attempt: 1,
        delivered_time: None,
        delivery_error: None,
        result: None,
        create_time: 0,
        update_time: 0,
        ended_time: None,
        collected_time: None,
    }
}
