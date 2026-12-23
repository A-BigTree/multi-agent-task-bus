//! 范围规则：按映射认人、忙闲、经手人、上级，还有谁看得到什么。
//!
//! 全部是吃 [`Snapshot`] 吐答案的纯函数，不碰账本；任务 6 的流转规则和
//! 后面的命令都建在它们上面。

use crate::model::{Agent, AgentState, Caller, Id, Task, TaskState, TaskType};
use crate::store::Snapshot;

/// 范围检查的目标：一条任务，或一个 Agent。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Task(Id),
    Agent(Id),
}

/// 按运行时映射认人：对上「哪种运行时、运行时里的 ID」，给一条活着的记录。
///
/// 「活着」是还没标成 [`AgentState::Gone`]；同一个映射对上多条时，取编号最小的。
pub fn live_agent_by_mapping<'a>(
    s: &'a Snapshot,
    runtime: &str,
    runtime_id: &str,
) -> Option<&'a Agent> {
    s.agents.values().find(|a| {
        a.state != AgentState::Gone
            && a.runtime == runtime
            && a.runtime_id.as_deref() == Some(runtime_id)
    })
}

/// 派给它、还在进行中或阻塞的任务；同一时刻有多条时，取编号最小的。
pub fn held_task(s: &Snapshot, agent_id: Id) -> Option<&Task> {
    s.tasks
        .values()
        .find(|t| t.assignee_id == Some(agent_id) && is_held(t))
}

/// 手上有没有正在干的活：[`held_task`] 有结果就算忙。
pub fn busy(s: &Snapshot, agent_id: Id) -> bool {
    held_task(s, agent_id).is_some()
}

/// 经手人：这个任务的子树眼下归谁管。
///
/// 根任务从自己往上找，子任务从父任务往上找——任务派出去就归领的人干，
/// 但它归上面的持有者管，父任务换人时整棵子树跟着走；第一个被持有的任务
/// （链上的判定见 [`chain_held`]：重派过的排队任务在派发时就把子树交出去，
/// 首派仍等领取），它的持有者就是经手人；一路没人持有就是创建者；
/// 都没有就是操作者。找到的 Agent 已经不在，也当操作者。
///
/// 需求任务对经手人透明（2026-12-21）：调度 Agent 领取需求只是当监控代理，
/// 不接管子树，创建者仍经手需求下的任务。
pub fn manager_of(s: &Snapshot, task_id: Id) -> Caller {
    let task = s.tasks.get(&task_id);
    let start = task.and_then(|t| t.parent_id).unwrap_or(task_id);
    answer_of(s, held_holder_upward(s, start, true), task)
}

/// 上级：把任务派出去的那一方。
///
/// 从这个任务的父任务往上找，第一个被持有的任务，它的持有者就是上级；
/// 一路没人持有就是创建者；都没有就是操作者。找到的 Agent 已经不在，也当操作者。
pub fn superior_of(s: &Snapshot, task_id: Id) -> Caller {
    let task = s.tasks.get(&task_id);
    let held = task
        .and_then(|t| t.parent_id)
        .and_then(|parent| held_holder_upward(s, parent, false));
    answer_of(s, held, task)
}

/// 任务所属的需求：沿 `parent_id` 走到根，根是需求（[`TaskType::Req`]）就是它；
/// 走到环或者根不是需求，就没有。需求自己属于它自己。
pub fn requirement_of(s: &Snapshot, task_id: Id) -> Option<Id> {
    let mut seen = Vec::new();
    let mut cur = task_id;
    loop {
        if seen.contains(&cur) {
            return None; // 环，停
        }
        seen.push(cur);
        let t = s.tasks.get(&cur)?;
        match t.parent_id {
            Some(parent) => cur = parent,
            None => return (t.task_type == TaskType::Req).then_some(cur),
        }
    }
}

/// 需求的调度 Agent：需求正被持有时它的持有者；还没领、结束了，就不是。
pub fn scheduler_of(s: &Snapshot, requirement: Id) -> Option<Id> {
    let req = s.tasks.get(&requirement)?;
    (req.task_type == TaskType::Req && chain_held(req))
        .then_some(req.assignee_id)
        .flatten()
}

/// 刚结束的需求（完成或失败）派出的调度 Agent：需求关闭后，它的子任务结束
/// 仍归它管（2026-12-23 裁定）。还没结束、被取消或没派过的没有。
pub fn closed_scheduler_of(s: &Snapshot, requirement: Id) -> Option<Id> {
    let req = s.tasks.get(&requirement)?;
    (req.task_type == TaskType::Req && matches!(req.state, TaskState::Done | TaskState::Failed))
        .then_some(req.assignee_id)
        .flatten()
}

/// 谁看得到什么。操作者看整本账；Agent 的范围是五条：
///
/// 1. 它自己；
/// 2. 它创建的每个 Agent；
/// 3. 它创建的每条任务，只这条本身；
/// 4. 它经手——是经手人或持有者——的每条任务，连同整棵子树
///    （沿 `parent_id` 展开，走过的编号记下来，遇到环就停）；
/// 5. 持有上述任务的 Agent，以及在这些任务的子树里建出来的 Agent
///    （2026-12-11 裁定：前半去掉「创建了」——创建者只看得到自己建的那
///    一条，视线向下；创建者看执行者靠「持有」半边）。
pub fn visible(s: &Snapshot, viewer: Caller, target: Target) -> bool {
    let Caller(me) = viewer;
    let Some(me) = me else {
        return true; // 操作者看得到整本账
    };
    // 第 3 条：我创建的任务，只这条本身。
    let created: Vec<Id> = s
        .tasks
        .values()
        .filter(|t| t.owner_id == Some(me))
        .map(|t| t.id)
        .collect();
    // 第 4 条：我经手的任务，子树从这里展开。需求关闭后（完成或失败）调度
    // Agent 不再持有它，但它仍看得到这棵子树——刚发出去的子任务结束通知要能取。
    let roots: Vec<Id> = s
        .tasks
        .values()
        .filter(|t| {
            manager_of(s, t.id) == Caller(Some(me))
                || (t.assignee_id == Some(me) && is_held(t))
                || closed_scheduler_of(s, t.id) == Some(me)
        })
        .map(|t| t.id)
        .collect();
    match target {
        Target::Task(id) => created.contains(&id) || in_any_subtree(s, &roots, id),
        Target::Agent(id) => visible_agent(s, me, id, &created, &roots),
    }
}

/// 「被持有」：派给了人，而且还在进行中或阻塞。
/// `held_task`/`busy` 和送达节奏用的就是它，判定从严。
fn is_held(t: &Task) -> bool {
    t.assignee_id.is_some() && matches!(t.state, TaskState::Running | TaskState::Blocked)
}

/// 经手人、上级链上的「被持有」（2026-12-11 裁定）：在 [`is_held`] 之上，
/// 重派过的排队任务也算——派给了人、`queued`、`attempt > 1`。重派等于把
/// 整棵子树交出去，新的持有者接着等（设计第 6 节）；首派（attempt 1）
/// 仍是领取时交。
fn chain_held(t: &Task) -> bool {
    t.assignee_id.is_some()
        && match t.state {
            TaskState::Running | TaskState::Blocked => true,
            TaskState::Queued => t.attempt > 1,
            _ => false,
        }
}

/// 从 `start` 沿 `parent_id` 往上找第一个被持有的任务，返回它的持有者
/// （链上的「被持有」见 [`chain_held`]）；走过的编号记下来，遇到环就停。
/// `skip_req` 为真时跳过需求任务——经手人的推导用，上级的推导不跳过。
fn held_holder_upward(s: &Snapshot, start: Id, skip_req: bool) -> Option<Id> {
    let mut seen = Vec::new();
    let mut cur = Some(start);
    while let Some(id) = cur {
        if seen.contains(&id) {
            return None; // 环，停
        }
        seen.push(id);
        let Some(t) = s.tasks.get(&id) else { break };
        if chain_held(t) && !(skip_req && t.task_type == TaskType::Req) {
            return t.assignee_id;
        }
        cur = t.parent_id;
    }
    None
}

/// 找到的答案：先轮到找到的持有者，没有就用任务的创建者；
/// 轮到的 Agent 已经不在（或查无此人），就当操作者。
fn answer_of(s: &Snapshot, holder: Option<Id>, task: Option<&Task>) -> Caller {
    let candidate = holder.or_else(|| task.and_then(|t| t.owner_id));
    match candidate {
        Some(id)
            if s.agents
                .get(&id)
                .is_some_and(|a| a.state != AgentState::Gone) =>
        {
            Caller(Some(id))
        }
        _ => Caller(None),
    }
}

/// `id` 在不在这棵子树里（`root` 自己也算）；走过的编号记下来，遇到环就停。
pub(crate) fn in_subtree(s: &Snapshot, root: Id, id: Id) -> bool {
    let mut seen = Vec::new();
    let mut cur = Some(id);
    while let Some(x) = cur {
        if x == root {
            return true;
        }
        if seen.contains(&x) {
            return false; // 环，停
        }
        seen.push(x);
        cur = s.tasks.get(&x).and_then(|t| t.parent_id);
    }
    false
}

/// `id` 落不落在这批子树根的任何一棵里。
fn in_any_subtree(s: &Snapshot, roots: &[Id], id: Id) -> bool {
    roots.iter().any(|root| in_subtree(s, *root, id))
}

/// 第 1、2、5 条对 Agent 的范围检查；`created`、`roots` 是 [`visible`] 算好的两份。
fn visible_agent(s: &Snapshot, me: Id, id: Id, created: &[Id], roots: &[Id]) -> bool {
    let Some(a) = s.agents.get(&id) else {
        return false;
    };
    if id == me {
        return true; // 第 1 条：它自己
    }
    if a.owner_id == Some(me) {
        return true; // 第 2 条：它创建的每个 Agent
    }
    // 第 5 条：持有上述任务的 Agent（2026-12-11 裁定去掉「创建了」半边，
    // 创建的那半边只留给第 2 条的 Agent 归属）……
    let in_scope = |t: &Task| created.contains(&t.id) || in_any_subtree(s, roots, t.id);
    if s.tasks
        .values()
        .any(|t| in_scope(t) && t.assignee_id == Some(id))
    {
        return true;
    }
    // ……以及在这些任务的子树里建出来的 Agent。
    match a.under_task_id {
        Some(under) => in_any_subtree(s, roots, under),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{AgentOrigin, AgentState, TaskState, TaskType};
    use crate::runtime::flow::{agent, task};
    use crate::store::Snapshot;

    use super::*;

    /// `r1` 自己来登记；`r2`、`r3` 是 `r1` 拉起的。
    /// `j1`、`j2` 归 `r1` 创建；`j1` 派给 `r2`，进行中；`j2` 可派。
    /// `j5` 归 `r1` 创建，派给 `r2`，进行中。
    /// `j6` 归 `r2` 创建，父任务 `j5`，派给 `r3`，进行中。
    /// `r4` 是 `r2` 建的，建在 `j5` 之下，空闲。
    fn fixture() -> Snapshot {
        let mut s = Snapshot::default();
        s.agents
            .insert(1, agent(1, AgentOrigin::Joined, None, None));
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), None));
        s.agents
            .insert(3, agent(3, AgentOrigin::Created, Some(1), None));
        s.agents
            .insert(4, agent(4, AgentOrigin::Created, Some(2), Some(5)));
        s.tasks
            .insert(1, task(1, None, Some(1), Some(2), TaskState::Running));
        s.tasks
            .insert(2, task(2, None, Some(1), None, TaskState::Ready));
        s.tasks
            .insert(5, task(5, None, Some(1), Some(2), TaskState::Running));
        s.tasks
            .insert(6, task(6, Some(5), Some(2), Some(3), TaskState::Running));
        s
    }

    #[test]
    fn the_holder_takes_over_a_dispatched_task_and_the_creator_becomes_its_superior() {
        let s = fixture();
        assert_eq!(manager_of(&s, 5), Caller(Some(2)));
        assert_eq!(superior_of(&s, 5), Caller(Some(1)));
        assert_eq!(
            superior_of(&s, 6),
            Caller(Some(2)),
            "子任务的上级是父任务的持有者"
        );
        assert_eq!(
            manager_of(&s, 2),
            Caller(Some(1)),
            "没人领的任务，经手人是创建者"
        );
    }

    #[test]
    fn a_master_sees_its_own_layer_and_a_holder_sees_the_whole_subtree() {
        let s = fixture();
        let sees = |v, t| visible(&s, Caller(Some(v)), Target::Task(t));
        assert!(sees(1, 1) && sees(1, 5) && sees(2, 5) && sees(2, 6) && sees(3, 6));
        assert!(!sees(1, 6), "主控看不到下级的下级");
        assert!(!sees(3, 5), "下级看不到父任务之外的东西");
        assert!(
            visible(&s, Caller(Some(2)), Target::Agent(4)),
            "建在子树里的 Agent 跟着子树走"
        );
        assert!(!visible(&s, Caller(Some(1)), Target::Agent(4)));
        assert!(
            visible(&s, Caller(None), Target::Task(6)),
            "操作者看得到整本账"
        );
    }

    #[test]
    fn rehanding_a_parent_moves_its_whole_subtree_to_the_new_holder() {
        let mut s = fixture();
        s.tasks.get_mut(&5).unwrap().assignee_id = Some(9);
        s.agents
            .insert(9, agent(9, AgentOrigin::Created, Some(1), None));
        assert_eq!(manager_of(&s, 6), Caller(Some(9)));
        assert_eq!(superior_of(&s, 5), Caller(Some(1)));
        assert!(visible(&s, Caller(Some(9)), Target::Agent(4)));
        assert!(
            !visible(&s, Caller(Some(9)), Target::Task(1)),
            "接手的人看不到主控的其他任务"
        );
    }

    #[test]
    fn a_gone_creator_leaves_the_task_to_the_operator() {
        let mut s = fixture();
        s.agents.get_mut(&1).unwrap().state = AgentState::Gone;
        assert_eq!(manager_of(&s, 2), Caller(None));
        assert_eq!(superior_of(&s, 5), Caller(None));
    }

    #[test]
    fn busy_means_holding_a_running_or_blocked_task() {
        let mut s = fixture();
        assert!(busy(&s, 2) && busy(&s, 3) && !busy(&s, 1) && !busy(&s, 4));
        s.tasks.get_mut(&1).unwrap().state = TaskState::Queued;
        assert!(busy(&s, 2), "j1 不算持有了，但 j5 还在手上");
    }

    #[test]
    fn a_mapping_finds_only_live_agents() {
        let mut s = Snapshot::default();
        let mut a = agent(1, AgentOrigin::Joined, None, None);
        a.runtime = "fake".into();
        a.runtime_id = Some("t1".into());
        s.agents.insert(1, a.clone());
        assert_eq!(live_agent_by_mapping(&s, "fake", "t1").unwrap().id, 1);
        a.state = AgentState::Gone;
        s.agents.insert(1, a);
        assert!(live_agent_by_mapping(&s, "fake", "t1").is_none());
    }

    #[test]
    fn a_redispatched_parent_hands_its_subtree_over_at_dispatch() {
        let mut s = fixture();
        // j5 丢了以后重派给新的执行者 r9：重派把它记成排队中、第 2 次尝试。
        s.tasks.get_mut(&5).unwrap().state = TaskState::Queued;
        s.tasks.get_mut(&5).unwrap().assignee_id = Some(9);
        s.tasks.get_mut(&5).unwrap().attempt = 2;
        s.agents
            .insert(9, agent(9, AgentOrigin::Created, Some(1), None));
        assert_eq!(
            manager_of(&s, 5),
            Caller(Some(9)),
            "重派在派发时就交出去，不用等领取"
        );
        assert_eq!(manager_of(&s, 6), Caller(Some(9)), "子树跟着新持有者走");
        assert!(visible(&s, Caller(Some(9)), Target::Task(6)));
        assert!(
            !visible(&s, Caller(Some(1)), Target::Task(6)),
            "原来的主控只剩它自己建的那条"
        );
        // 首派的排队任务不交：attempt 1 的 queued 仍归创建者管。
        s.tasks
            .insert(7, task(7, None, Some(1), Some(3), TaskState::Queued));
        assert_eq!(manager_of(&s, 7), Caller(Some(1)));
    }

    #[test]
    fn a_task_belongs_to_the_requirement_at_its_root_and_the_scheduler_is_who_holds_it() {
        let mut s = fixture();
        let mut req = task(10, None, Some(1), Some(2), TaskState::Running);
        req.task_type = TaskType::Req;
        s.tasks.insert(10, req);
        s.tasks
            .insert(11, task(11, Some(10), Some(2), Some(3), TaskState::Running));
        s.tasks
            .insert(12, task(12, Some(11), Some(3), Some(3), TaskState::Running));
        assert_eq!(requirement_of(&s, 10), Some(10), "需求属于它自己");
        assert_eq!(
            requirement_of(&s, 12),
            Some(10),
            "任意深度的后代都属于根上的需求"
        );
        assert_eq!(requirement_of(&s, 1), None, "根不是需求的任务没有所属需求");
        assert_eq!(scheduler_of(&s, 10), Some(2));
        // 需求还没被领取：没有调度 Agent。
        s.tasks.get_mut(&10).unwrap().state = TaskState::Queued;
        assert_eq!(scheduler_of(&s, 10), None);
        // 需求结束了：不再是调度者，但关闭前派出的调度 Agent 仍看得到子树
        // （刚发出去的子任务结束通知要能取结果）。
        s.tasks.get_mut(&10).unwrap().state = TaskState::Done;
        assert_eq!(scheduler_of(&s, 10), None);
        assert_eq!(closed_scheduler_of(&s, 10), Some(2));
        assert!(
            visible(&s, Caller(Some(2)), Target::Task(11)),
            "需求关闭后调度 Agent 仍看得到子树"
        );
        s.tasks
            .insert(13, task(13, None, Some(3), None, TaskState::Ready));
        s.tasks
            .insert(14, task(14, Some(13), Some(3), Some(3), TaskState::Running));
        assert!(
            !visible(&s, Caller(Some(2)), Target::Task(14)),
            "别的需求下的任务不受影响"
        );
        // 没派过的（还没领取）没有关闭后的调度者。
        s.tasks.get_mut(&10).unwrap().state = TaskState::Queued;
        assert_eq!(closed_scheduler_of(&s, 10), None);
    }

    #[test]
    fn a_requirements_scheduler_monitors_it_without_taking_the_subtree() {
        let mut s = fixture();
        // r1 建需求 j10 派给 r2（调度 Agent），r2 领取后持有 j10；r1 在下面建 j11。
        let mut req = task(10, None, Some(1), Some(2), TaskState::Running);
        req.task_type = TaskType::Req;
        s.tasks.insert(10, req);
        s.tasks
            .insert(11, task(11, Some(10), Some(1), Some(3), TaskState::Running));
        assert_eq!(manager_of(&s, 10), Caller(Some(1)), "需求对经手人透明");
        assert_eq!(
            manager_of(&s, 11),
            Caller(Some(1)),
            "创建者仍经手需求下的子任务，能继续拆分、派发"
        );
        assert_eq!(
            superior_of(&s, 10),
            Caller(Some(1)),
            "需求结束通知发给创建者"
        );
        assert_eq!(
            superior_of(&s, 11),
            Caller(Some(2)),
            "子任务结束通知发给调度 Agent"
        );
        assert_eq!(scheduler_of(&s, 10), Some(2));
        assert!(
            visible(&s, Caller(Some(2)), Target::Task(11)),
            "调度 Agent 看得到整棵子树"
        );
        assert!(
            visible(&s, Caller(Some(1)), Target::Task(11)),
            "创建者经手需求，也看得到子树"
        );
    }

    #[test]
    fn a_holder_sees_the_workers_its_scope_but_not_their_creator() {
        let s = fixture();
        assert!(
            visible(&s, Caller(Some(2)), Target::Agent(3)),
            "建了 j6 的 r2 看得到干 j6 的 r3——第 5 条前半的持有半边保留"
        );
        assert!(
            !visible(&s, Caller(Some(2)), Target::Agent(1)),
            "看不到把任务交给它的创建者（2026-12-11 裁定：前半去掉「创建了」）"
        );
        assert!(
            visible(&s, Caller(Some(1)), Target::Agent(2)),
            "第 2 条不动：创建的 Agent 仍然看得到"
        );
    }
}
