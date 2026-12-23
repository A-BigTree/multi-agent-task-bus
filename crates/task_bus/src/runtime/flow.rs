//! 流转规则：任务状态机、派发、领取、申报这些纯函数（任务 6 落地）。
//!
//! 全部吃 [`Snapshot`]、吐 [`Change`]，时间由调用方给，不碰账本；
//! 任务 8 起的常驻进程把它们和插件接起来。

use std::collections::VecDeque;

use crate::model::{
    AgentState, Caller, Error, Event, Id, Note, Task, TaskState, TaskType, agent_addr, task_addr,
};
use crate::runtime::rules::{self, Target};
use crate::store::{Change, Snapshot};

#[cfg(test)]
use crate::model::{Agent, AgentOrigin};

/// 简述最多 50 个字。
pub const SUMMARY_MAX: usize = 50;
/// 标题最多 100 个字。
pub const TITLE_MAX: usize = 100;
/// 任务的全文最多 1 MiB。
pub const TEXT_MAX: usize = 1 << 20;
/// 附注最多 64 KiB。
pub const NOTE_MAX: usize = 64 << 10;
/// 自由格式的其余信息最多 64 KiB。
pub const EXTRA_MAX: usize = 64 << 10;

/// 必填的一段文字：不能为空，按字符数计，最多 `max` 个字。
pub fn check_len(what: &'static str, text: &str, max: usize) -> Result<(), Error> {
    let n = text.chars().count();
    if n == 0 {
        return Err(Error::InvalidParams(format!("{what} 不能为空")));
    }
    if n > max {
        return Err(Error::InvalidParams(format!(
            "{what} 最多 {max} 个字，现在有 {n} 个"
        )));
    }
    Ok(())
}

/// 新任务的初始状态：前置全部完成就是 `ready`，否则停在 `waiting`。
/// 前置里有 `failed`、`lost`、`cancelled` 的也算没完成，后继卡在 `waiting`（设计第 7 节「前置失败」）。
pub fn initial_state(s: &Snapshot, after: &[Id]) -> TaskState {
    if all_done(s, after) {
        TaskState::Ready
    } else {
        TaskState::Waiting
    }
}

/// 前置是不是全完了：`after_ids` 里每条都是 `done`。没有前置算齐。
/// 派出去的排队任务也靠它决定能不能送（2026-12-15 补：等前置不挡送达）。
pub fn prereqs_done(s: &Snapshot, t: &Task) -> bool {
    all_done(s, &t.after_ids)
}

fn all_done(s: &Snapshot, after: &[Id]) -> bool {
    after
        .iter()
        .all(|id| s.tasks.get(id).is_some_and(|t| t.state == TaskState::Done))
}

/// 派发：把 `task_id` 派给 Agent `to`。也是重派和改派。
///
/// 只有经手人能派，目标得在派的人的范围里，而且活着、不是拉起中。
/// 允许的起点是 `waiting`、`ready`、`failed`、`lost`、`cancelled`，以及没被持有、
/// 前置齐了、还没结束的容器（设计第 7 节）。`waiting` 的起点是「提前派给
/// 某人，只等前置」：派出去就记成 `queued`，前置齐了总线再送（2026-12-15 补）。
/// 重派（中间三种）算新的一次尝试：
/// `attempt` 加一，上一次的结果转存进事件的 `detail`，交付痕迹全部清空。
pub fn dispatch(
    s: &Snapshot,
    task_id: Id,
    to: Id,
    by: Caller,
    silent_timeout: Option<i64>,
    now: i64,
) -> Result<Vec<Change>, Error> {
    let t = s
        .tasks
        .get(&task_id)
        .ok_or_else(|| Error::NotFound(task_addr(task_id)))?;
    if !rules::visible(s, by.clone(), Target::Task(task_id)) {
        return Err(Error::NotFound(task_addr(task_id)));
    }
    if rules::manager_of(s, task_id) != by {
        return Err(Error::NotFound(task_addr(task_id)));
    }
    let target = s
        .agents
        .get(&to)
        .ok_or_else(|| Error::NotFound(agent_addr(to)))?;
    if !rules::visible(s, by.clone(), Target::Agent(to)) {
        return Err(Error::NotFound(agent_addr(to)));
    }
    match target.state {
        AgentState::Gone => {
            return Err(conflict(
                "gone",
                format!("{} 已经不在了", agent_addr(to)),
                "换一个还活着的 Agent，或者重建一个",
            ));
        }
        AgentState::Starting => {
            return Err(conflict(
                "not_dispatchable",
                format!("{} 还在拉起中", agent_addr(to)),
                "等它空闲之后再派",
            ));
        }
        AgentState::Idle => {}
    }
    let redispatch = matches!(
        t.state,
        TaskState::Failed | TaskState::Lost | TaskState::Cancelled
    );
    let unheld_container = !held(t)
        && has_children(s, task_id)
        && !t.state.is_end()
        && initial_state(s, &t.after_ids) == TaskState::Ready;
    if !redispatch && !matches!(t.state, TaskState::Ready | TaskState::Waiting) && !unheld_container
    {
        return Err(conflict(
            "not_dispatchable",
            format!("{} 现在是{}，不能派", task_addr(task_id), t.state.label()),
            "能派的是待前置、可派、失败、丢失、已取消，还有没被持有的容器",
        ));
    }
    let mut nt = t.clone();
    nt.state = TaskState::Queued;
    nt.assignee_id = Some(to);
    let detail = if redispatch {
        nt.attempt += 1;
        nt.result = None;
        nt.ended_time = None;
        nt.collected_time = None;
        nt.delivered_time = None;
        nt.delivery_error = None;
        nt.result_notified_time = None;
        nt.silent_checked_time = None;
        nt.notes_notified_time = None;
        format!(
            "重派给 {}（第 {} 次尝试），上一次的结果：{}",
            agent_addr(to),
            nt.attempt,
            t.result.as_deref().unwrap_or("")
        )
    } else {
        format!("派发给 {}", agent_addr(to))
    };
    nt.silent_timeout = silent_timeout;
    nt.update_time = now;
    let event = Event {
        id: 0,
        task_id,
        from_state: Some(t.state),
        to_state: TaskState::Queued,
        actor_id: by.0,
        detail,
        create_time: now,
    };
    Ok(vec![Change::Task(nt, Some(event))])
}

/// 领取：拿派给这个 Agent 的、编号最小的、前置齐了的排队任务，转进行中。
/// 手上有活不影响（通知的节奏才受它管，见设计第 7 节）；没有就回 `None`。
pub fn claim(s: &Snapshot, agent_id: Id, now: i64) -> Option<Vec<Change>> {
    let t = s.tasks.values().find(|t| {
        t.assignee_id == Some(agent_id) && t.state == TaskState::Queued && prereqs_done(s, t)
    })?;
    let mut nt = t.clone();
    nt.state = TaskState::Running;
    nt.update_time = now;
    let event = Event {
        id: 0,
        task_id: t.id,
        from_state: Some(TaskState::Queued),
        to_state: TaskState::Running,
        actor_id: Some(agent_id),
        detail: String::new(),
        create_time: now,
    };
    Some(vec![Change::Task(nt, Some(event))])
}

/// 调度 Agent 自己打开需求：刚建出的需求直接算被它领走——进行中、持有者和
/// 创建者都是它，带一条流转记录。自己加进来的终端领不了任务，所以不走领取。
pub fn req_self_claim(req: &Task, now: i64) -> Change {
    let mut nt = req.clone();
    nt.state = TaskState::Running;
    nt.assignee_id = req.owner_id;
    nt.update_time = now;
    let event = Event {
        id: 0,
        task_id: req.id,
        from_state: None,
        to_state: TaskState::Running,
        actor_id: req.owner_id,
        detail: "需求初始化，调度 Agent 是创建者自己".into(),
        create_time: now,
    };
    Change::Task(nt, Some(event))
}

/// 申报：只有持有者能报，目标状态只有 `running`、`blocked`、`done`、`failed`。
///
/// 任务已经结束，回 `not_open`。`blocked` 时把 `note` 作为它的问题写一条附注。
/// 父任务申报 `done` 之前，子任务必须全部结束，否则回 `children_pending` 并列出编号。
pub fn report(
    s: &Snapshot,
    task_id: Id,
    holder: Id,
    to: TaskState,
    note: Option<String>,
    result: Option<String>,
    now: i64,
) -> Result<Vec<Change>, Error> {
    let t = s
        .tasks
        .get(&task_id)
        .ok_or_else(|| Error::NotFound(task_addr(task_id)))?;
    let scheduler = rules::requirement_of(s, task_id)
        .and_then(|req| rules::scheduler_of(s, req))
        .is_some_and(|who| {
            who == holder
                && s.tasks
                    .get(&task_id)
                    .is_some_and(|t| t.task_type != TaskType::Req)
        });
    if t.assignee_id != Some(holder) && !scheduler {
        return Err(Error::NotFound(task_addr(task_id)));
    }
    if t.task_type == TaskType::Req {
        return Err(conflict(
            "not_dispatchable",
            format!(
                "{} 是需求，状态由子任务推导，不用手工申报",
                task_addr(task_id)
            ),
            "子任务全部结束后需求会自动完成；要中止就取消它",
        ));
    }
    if !matches!(
        to,
        TaskState::Running | TaskState::Blocked | TaskState::Done | TaskState::Failed
    ) {
        return Err(Error::InvalidParams(format!("不能申报成{}", to.label())));
    }
    if t.state.is_end() {
        return Err(conflict(
            "not_open",
            format!("{} 已经结束，不能再申报", task_addr(task_id)),
            "要再做一遍就建新任务",
        ));
    }
    // 提前派出去、还在等前置的排队任务不能开始干：开始干等于越过前置。
    if t.state == TaskState::Queued && !prereqs_done(s, t) {
        return Err(conflict(
            "prereqs_pending",
            format!("{} 的前置还没完成", task_addr(task_id)),
            "等前置完成之后再报；总线会自己把任务送过来",
        ));
    }
    if to == TaskState::Done {
        let open: Vec<Id> = s
            .tasks
            .values()
            .filter(|c| c.parent_id == Some(task_id) && !c.state.is_end())
            .map(|c| c.id)
            .collect();
        if !open.is_empty() {
            let list = open
                .iter()
                .map(|id| task_addr(*id))
                .collect::<Vec<_>>()
                .join("、");
            return Err(conflict(
                "children_pending",
                format!("子任务还没结束：{list}"),
                "先把子任务做完，或者取消它们",
            ));
        }
    }
    let mut changes = Vec::new();
    if to == TaskState::Blocked
        && let Some(text) = note
    {
        changes.push(Change::Note(Note {
            id: 0,
            task_id,
            author_id: Some(holder),
            text,
            create_time: now,
        }));
    }
    let mut nt = t.clone();
    nt.state = to;
    if matches!(to, TaskState::Done | TaskState::Failed) {
        nt.result = result;
        nt.ended_time = Some(now);
    }
    nt.update_time = now;
    let event = Event {
        id: 0,
        task_id,
        from_state: Some(t.state),
        to_state: to,
        actor_id: Some(holder),
        detail: String::new(),
        create_time: now,
    };
    changes.push(Change::Task(nt, Some(event)));
    Ok(changes)
}

/// 实例没了：把它名下标成 `gone`，它名下的进行中、阻塞和排队任务全部转
/// `lost`——排队任务没人送也没人领了，标成丢失才好重派；它创建的任务和
/// Agent 原样留着，不做级联（设计第 6 节）。
pub fn instance_gone(s: &Snapshot, agent_id: Id, reason: &str, now: i64) -> Vec<Change> {
    let mut changes = Vec::new();
    if let Some(a) = s.agents.get(&agent_id) {
        let mut na = a.clone();
        na.state = AgentState::Gone;
        na.gone_reason = Some(reason.to_string());
        na.update_time = now;
        changes.push(Change::Agent(na));
    }
    for t in s.tasks.values().filter(|t| {
        t.assignee_id == Some(agent_id)
            && matches!(
                t.state,
                TaskState::Running | TaskState::Blocked | TaskState::Queued
            )
    }) {
        let mut nt = t.clone();
        nt.state = TaskState::Lost;
        nt.ended_time = Some(now);
        nt.update_time = now;
        let event = Event {
            id: 0,
            task_id: t.id,
            from_state: Some(t.state),
            to_state: TaskState::Lost,
            actor_id: None,
            detail: format!("实例没了：{reason}"),
            create_time: now,
        };
        changes.push(Change::Task(nt, Some(event)));
    }
    changes
}

/// 取消：经手人和操作者，只能取消 `waiting`、`ready`、`queued`
/// 和没被持有、还没结束的容器；后代里有进行中或阻塞的，拒绝并列出编号。
/// 取消会级联到整棵子树里还没结束的任务。
pub fn cancel(s: &Snapshot, task_id: Id, by: Caller, now: i64) -> Result<Vec<Change>, Error> {
    let t = s
        .tasks
        .get(&task_id)
        .ok_or_else(|| Error::NotFound(task_addr(task_id)))?;
    if !rules::visible(s, by.clone(), Target::Task(task_id)) {
        return Err(Error::NotFound(task_addr(task_id)));
    }
    let manager = rules::manager_of(s, task_id);
    if held(t) && by != manager {
        let holder = t.assignee_id.map(agent_addr).unwrap_or_default();
        return Err(conflict(
            "held",
            format!("{} 正在被 {holder} 干着", task_addr(task_id)),
            "要取消，先停掉对应的实例",
        ));
    }
    if by != manager && by != Caller(None) {
        return Err(Error::NotFound(task_addr(task_id)));
    }
    let unheld_container = !held(t) && has_children(s, task_id) && !t.state.is_end();
    if !matches!(
        t.state,
        TaskState::Waiting | TaskState::Ready | TaskState::Queued
    ) && !unheld_container
    {
        return Err(conflict(
            "not_dispatchable",
            format!("{} 现在是{}，不能取消", task_addr(task_id), t.state.label()),
            "能取消的是待前置、可派、排队中，还有没被持有的容器",
        ));
    }
    let running: Vec<Id> = descendants_of(s, task_id)
        .into_iter()
        .filter(|id| {
            s.tasks
                .get(id)
                .is_some_and(|d| matches!(d.state, TaskState::Running | TaskState::Blocked))
        })
        .collect();
    if !running.is_empty() {
        let list = running
            .iter()
            .map(|id| task_addr(*id))
            .collect::<Vec<_>>()
            .join("、");
        return Err(conflict(
            "has_running_children",
            format!("后代里还有在跑的：{list}"),
            "要取消，先停掉对应的实例",
        ));
    }
    let mut changes = Vec::new();
    for id in std::iter::once(task_id).chain(descendants_of(s, task_id)) {
        let Some(d) = s.tasks.get(&id) else { continue };
        if d.state.is_end() {
            continue;
        }
        let mut nd = d.clone();
        nd.state = TaskState::Cancelled;
        nd.ended_time = Some(now);
        nd.update_time = now;
        let event = Event {
            id: 0,
            task_id: id,
            from_state: Some(d.state),
            to_state: TaskState::Cancelled,
            actor_id: by.0,
            detail: String::new(),
            create_time: now,
        };
        changes.push(Change::Task(nd, Some(event)));
    }
    Ok(changes)
}

/// 写附注：经手人、持有者、上级、操作者都行，范围外的一律当不存在。
pub fn note(
    s: &Snapshot,
    task_id: Id,
    author: Caller,
    text: &str,
    now: i64,
) -> Result<Change, Error> {
    check_len("附注", text, NOTE_MAX)?;
    if !s.tasks.contains_key(&task_id) {
        return Err(Error::NotFound(task_addr(task_id)));
    }
    if !rules::visible(s, author.clone(), Target::Task(task_id)) {
        return Err(Error::NotFound(task_addr(task_id)));
    }
    let holder = s.tasks.get(&task_id).and_then(|t| t.assignee_id);
    let allowed = author == rules::manager_of(s, task_id)
        || author == rules::superior_of(s, task_id)
        || author.0.is_some_and(|id| holder == Some(id))
        || author == Caller(None);
    if !allowed {
        return Err(Error::NotFound(task_addr(task_id)));
    }
    Ok(Change::Note(Note {
        id: 0,
        task_id,
        author_id: author.0,
        text: text.to_string(),
        create_time: now,
    }))
}

/// 通知送达的结果：送到了就记 `delivered_time`，送不过去就记 `delivery_error`。
/// 状态不变（`queued` 到 `queued`），这是总线自己记的，`actor_id` 为空。
pub fn delivery_result(s: &Snapshot, task_id: Id, error: Option<&str>, now: i64) -> Change {
    let t = s
        .tasks
        .get(&task_id)
        .expect("delivery_result：任务应当在账上");
    let detail = match error {
        Some(reason) => format!("通知送不过去：{reason}"),
        None => String::new(),
    };
    let mut nt = t.clone();
    match error {
        Some(reason) => {
            nt.delivery_error = Some(reason.to_string());
            nt.delivered_time = None;
        }
        None => nt.delivered_time = Some(now),
    }
    nt.update_time = now;
    let event = Event {
        id: 0,
        task_id,
        from_state: Some(TaskState::Queued),
        to_state: TaskState::Queued,
        actor_id: None,
        detail,
        create_time: now,
    };
    Change::Task(nt, Some(event))
}

/// 上级取走结果：结束了、结果还没被取走的任务，它的上级来取走，
/// 记下 `collected_time`。操作者只是看，不算取走；没有状态变化，不带事件。
/// 这里的上级是「原始上级」——第一个被持有的祖先任务的持有者，否则创建者——
/// 不做「人不在了就归操作者」的收敛，否则查无此人的创建者会跟操作者混在一起。
pub fn collect(s: &Snapshot, task_id: Id, by: Caller, now: i64) -> Option<Change> {
    let t = s.tasks.get(&task_id)?;
    if by == Caller(None) || by.0 != raw_superior(s, task_id) {
        return None;
    }
    if !t.state.is_end() || t.collected_time.is_some() {
        return None;
    }
    let mut nt = t.clone();
    nt.collected_time = Some(now);
    nt.update_time = now;
    Some(Change::Task(nt, None))
}

/// 结算是种子任务的后继和祖先的反复推导，直到不再有变化（设计第 7 节）：
/// 前置全部完成的 `waiting` 变 `ready`；没有持有者的容器从子任务推导——
/// 有子任务没结束是 `running`，全部结束且全部完成是 `done`，否则 `failed`，
/// 自己的前置没完成时保持 `waiting`；一条子任务都没有时不动。
pub fn settle(s: &Snapshot, seeds: &[Id], now: i64) -> Vec<Change> {
    let mut current = s.clone();
    let closure = closure_of(s, seeds);
    let mut changes = Vec::new();
    loop {
        let mut changed = false;
        for id in &closure {
            if let Some((nt, detail)) = derive(&current, *id, now) {
                let event = Event {
                    id: 0,
                    task_id: *id,
                    from_state: current.tasks.get(id).map(|t| t.state),
                    to_state: nt.state,
                    actor_id: None,
                    detail,
                    create_time: now,
                };
                current.tasks.insert(*id, nt.clone());
                changes.push(Change::Task(nt, Some(event)));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    changes
}

/// 下一条通知：实例手上没有进行中或阻塞的任务时，把派给它、编号最小的
/// 排队中任务送出去；送过的不再送，送不过去的下一轮再试（总线自己重试）。
/// 前置没齐的排队任务跳过，不挡后面的（2026-12-15 补：提前派出去的任务只等前置）。
pub fn next_delivery(s: &Snapshot, agent_id: Id) -> Option<Id> {
    if rules::busy(s, agent_id) {
        return None;
    }
    let head = s.tasks.values().find(|t| {
        t.assignee_id == Some(agent_id) && t.state == TaskState::Queued && prereqs_done(s, t)
    })?; // BTreeMap：编号最小
    head.delivered_time.is_none().then_some(head.id)
}

/// 原始上级：从父任务往上找第一个被持有的任务的持有者，一路没人持有就是创建者；
/// 不查账、不收敛（[`rules::superior_of`] 会把不在了的人收敛成操作者，取走不这么算）。
/// 走过的编号记下来，遇到环就停。
fn raw_superior(s: &Snapshot, task_id: Id) -> Option<Id> {
    let t = s.tasks.get(&task_id)?;
    let mut seen = Vec::new();
    let mut cur = t.parent_id;
    while let Some(id) = cur {
        if seen.contains(&id) {
            break;
        }
        seen.push(id);
        let parent = s.tasks.get(&id)?;
        if held(parent) {
            return parent.assignee_id;
        }
        // 需求刚关闭（完成或失败）时子任务仍归调度 Agent 取走（2026-12-23）。
        if let Some(scheduler) = rules::closed_scheduler_of(s, id) {
            return Some(scheduler);
        }
        cur = parent.parent_id;
    }
    t.owner_id
}

/// 「被持有」：派给了人，而且还在进行中或阻塞（跟 `rules` 里的判定一致）。
fn held(t: &Task) -> bool {
    t.assignee_id.is_some() && matches!(t.state, TaskState::Running | TaskState::Blocked)
}

/// `id` 有没有子任务。
fn has_children(s: &Snapshot, id: Id) -> bool {
    s.tasks.values().any(|t| t.parent_id == Some(id))
}

/// `root` 的全部后代：先自己的子任务，再往下走；走过的编号记下来，遇到环就停。
fn descendants_of(s: &Snapshot, root: Id) -> Vec<Id> {
    let mut out = Vec::new();
    let mut queue: VecDeque<Id> = s
        .tasks
        .values()
        .filter(|t| t.parent_id == Some(root))
        .map(|t| t.id)
        .collect();
    let mut seen = vec![root];
    while let Some(id) = queue.pop_front() {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        out.push(id);
        for child in s.tasks.values().filter(|t| t.parent_id == Some(id)) {
            queue.push_back(child.id);
        }
    }
    out
}

/// 推导一个任务的下一种状态：变了就给出新记录和事件的说明。
/// 有持有者的任务跟着申报和派发走，这里只推导没被领取的。
fn derive(current: &Snapshot, id: Id, now: i64) -> Option<(Task, String)> {
    let t = current.tasks.get(&id)?;
    // 被持有的任务不推导；需求例外（2026-12-21）：调度 Agent 持有需求只是
    // 监控，需求的状态照常由子任务推导。
    if t.assignee_id.is_some() && t.task_type != TaskType::Req {
        return None;
    }
    let prereqs_done = t.after_ids.iter().all(|p| {
        current
            .tasks
            .get(p)
            .is_some_and(|p| p.state == TaskState::Done)
    });
    let children: Vec<&Task> = current
        .tasks
        .values()
        .filter(|c| c.parent_id == Some(id))
        .collect();
    if !children.is_empty() {
        let (state, detail) = if !prereqs_done {
            (TaskState::Waiting, String::from("自己的前置还没完成"))
        } else if children.iter().any(|c| !c.state.is_end()) {
            (TaskState::Running, String::from("还有子任务没结束"))
        } else if children.iter().all(|c| c.state == TaskState::Done) {
            (TaskState::Done, String::from("子任务全部完成"))
        } else {
            (TaskState::Failed, String::from("子任务里有没做成的"))
        };
        if state == t.state {
            return None;
        }
        let mut nt = t.clone();
        nt.state = state;
        if state.is_end() {
            nt.ended_time = Some(now);
        } else if t.state.is_end() {
            // 从终态被推导复活（重派了没做成的子任务）：账面回到「开着」的样子，
            // 收尾和取走的痕迹清掉，跟 dispatch 重派的清空对齐。
            nt.ended_time = None;
            nt.collected_time = None;
        }
        nt.update_time = now;
        return Some((nt, detail));
    }
    if t.state == TaskState::Waiting && prereqs_done {
        let mut nt = t.clone();
        nt.state = TaskState::Ready;
        nt.update_time = now;
        return Some((nt, String::from("前置任务全部完成")));
    }
    None
}

/// 推导要看的任务集合：种子，连同它们的后继和祖先，一层层展开到不再增加；
/// 走过的编号记下来，遇到环就停。
fn closure_of(s: &Snapshot, seeds: &[Id]) -> Vec<Id> {
    let mut closure = seeds.to_vec();
    let mut i = 0;
    while i < closure.len() {
        let id = closure[i];
        i += 1;
        for succ in s
            .tasks
            .values()
            .filter(|t| t.after_ids.contains(&id))
            .map(|t| t.id)
        {
            if !closure.contains(&succ) {
                closure.push(succ);
            }
        }
        let mut cur = s.tasks.get(&id).and_then(|t| t.parent_id);
        let mut walked = Vec::new();
        while let Some(parent) = cur {
            if walked.contains(&parent) {
                break;
            }
            walked.push(parent);
            if !closure.contains(&parent) {
                closure.push(parent);
            }
            cur = s.tasks.get(&parent).and_then(|t| t.parent_id);
        }
    }
    closure
}

/// 一条 `Conflict` 错误。
fn conflict(kind: &'static str, message: impl Into<String>, hint: impl Into<String>) -> Error {
    Error::Conflict {
        kind,
        message: message.into(),
        hint: hint.into(),
    }
}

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
        task_type: TaskType::Task,
        silent_timeout: None,
        result_notified_time: None,
        silent_checked_time: None,
        notes_notified_time: None,
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{AgentOrigin, AgentState, Caller, Error, Id, TaskState};
    use crate::store::{Change, Snapshot};

    use super::*;

    #[test]
    fn text_limits_count_characters_not_bytes() {
        assert!(check_len("summary", &"需".repeat(50), SUMMARY_MAX).is_ok());
        assert!(check_len("summary", &"需".repeat(51), SUMMARY_MAX).is_err());
        assert!(check_len("title", &"t".repeat(100), TITLE_MAX).is_ok());
        assert!(check_len("title", &"t".repeat(101), TITLE_MAX).is_err());
        assert!(
            check_len("summary", "", SUMMARY_MAX).is_err(),
            "必填的不能是空的"
        );
    }

    #[test]
    fn a_new_task_waits_for_its_prerequisites() {
        let mut s = Snapshot::default();
        s.tasks
            .insert(1, task(1, None, None, None, TaskState::Done));
        s.tasks
            .insert(2, task(2, None, None, None, TaskState::Running));
        assert_eq!(initial_state(&s, &[]), TaskState::Ready);
        assert_eq!(initial_state(&s, &[1]), TaskState::Ready);
        assert_eq!(initial_state(&s, &[1, 2]), TaskState::Waiting);
    }

    #[test]
    fn dispatch_queues_the_task_and_a_retry_is_a_new_attempt() {
        let mut s = Snapshot::default();
        s.agents
            .insert(1, agent(1, AgentOrigin::Joined, None, None));
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), None));
        let mut j1 = task(1, None, Some(1), None, TaskState::Failed);
        j1.result = Some("上次的结果".into());
        s.tasks.insert(1, j1);
        let changes = dispatch(&s, 1, 2, Caller(Some(1)), None, 100).unwrap();
        let (t, ev) = changes
            .iter()
            .find_map(|c| match c {
                Change::Task(t, Some(e)) => Some((t, e)),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (t.state, t.assignee_id, t.attempt),
            (TaskState::Queued, Some(2), 2)
        );
        assert_eq!(
            (t.result.clone(), t.ended_time, t.collected_time),
            (None, None, None)
        );
        assert!(ev.detail.contains("上次的结果"), "上一次的结果转存进事件");
        for st in [
            TaskState::Queued,
            TaskState::Running,
            TaskState::Blocked,
            TaskState::Done,
        ] {
            s.tasks.insert(1, task(1, None, Some(1), None, st));
            assert_eq!(
                dispatch(&s, 1, 2, Caller(Some(1)), None, 100)
                    .unwrap_err()
                    .rpc()
                    .kind,
                "not_dispatchable",
                "{st:?}"
            );
        }
    }

    #[test]
    fn dispatching_a_waiting_task_parks_it_until_its_prerequisites_are_done() {
        let mut s = Snapshot::default();
        s.agents
            .insert(1, agent(1, AgentOrigin::Joined, None, None));
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), None));
        s.tasks
            .insert(1, task(1, None, Some(1), None, TaskState::Ready));
        let mut j2 = task(2, None, Some(1), None, TaskState::Waiting);
        j2.after_ids = vec![1];
        s.tasks.insert(2, j2);
        let changes = dispatch(&s, 2, 2, Caller(Some(1)), None, 10).unwrap();
        let t = changes[0].task().unwrap();
        assert_eq!(
            (t.state, t.assignee_id, t.attempt),
            (TaskState::Queued, Some(2), 1),
            "派出去就记成排队中，前置齐了再送"
        );
        assert!(!prereqs_done(&s, t), "前置还没做完，这时不该送达");
        s.tasks.insert(2, t.clone());
        assert_eq!(next_delivery(&s, 2), None, "前置没齐不送");
        s.tasks.get_mut(&1).unwrap().state = TaskState::Done;
        assert_eq!(next_delivery(&s, 2), Some(2), "前置齐了就该送");
    }

    #[test]
    fn a_queued_task_still_waiting_for_prerequisites_does_not_block_the_queue() {
        let mut s = Snapshot::default();
        s.tasks
            .insert(1, task(1, None, Some(1), None, TaskState::Ready));
        let mut j2 = task(2, None, Some(1), Some(2), TaskState::Queued);
        j2.after_ids = vec![1];
        s.tasks.insert(2, j2);
        let mut j3 = task(3, None, Some(1), Some(2), TaskState::Queued);
        j3.after_ids = Vec::new();
        s.tasks.insert(3, j3);
        assert_eq!(next_delivery(&s, 2), Some(3), "j2 等前置，不挡 j3");
        assert_eq!(claim(&s, 2, 1).unwrap()[0].task().unwrap().id, 3);
        s.tasks.get_mut(&3).unwrap().state = TaskState::Done;
        s.tasks.get_mut(&1).unwrap().state = TaskState::Done;
        assert_eq!(next_delivery(&s, 2), Some(2), "前置齐了轮到 j2");
    }

    #[test]
    fn a_worker_cannot_start_a_task_whose_prerequisites_are_pending() {
        let mut s = Snapshot::default();
        s.tasks
            .insert(1, task(1, None, Some(1), None, TaskState::Running));
        let mut j2 = task(2, None, Some(1), Some(2), TaskState::Queued);
        j2.after_ids = vec![1];
        s.tasks.insert(2, j2);
        let e = report(&s, 2, 2, TaskState::Running, None, None, 1)
            .unwrap_err()
            .rpc();
        assert_eq!(e.kind, "prereqs_pending");
        assert!(e.message.contains("前置"));
        s.tasks.get_mut(&1).unwrap().state = TaskState::Done;
        assert!(report(&s, 2, 2, TaskState::Running, None, None, 1).is_ok());
    }

    #[test]
    fn only_the_manager_dispatches_and_only_to_a_live_agent_in_range() {
        let mut s = Snapshot::default();
        s.agents
            .insert(1, agent(1, AgentOrigin::Joined, None, None));
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), None));
        s.agents
            .insert(3, agent(3, AgentOrigin::Joined, None, None));
        s.tasks
            .insert(1, task(1, Some(0), Some(1), None, TaskState::Ready));
        s.tasks
            .insert(0, task(0, None, Some(1), None, TaskState::Running));
        let by = Caller(Some(1));
        assert_eq!(
            dispatch(&s, 1, 2, Caller(Some(3)), None, 1)
                .unwrap_err()
                .rpc()
                .kind,
            "not_found",
            "外人看不到 j1"
        );
        assert_eq!(
            dispatch(&s, 1, 3, by.clone(), None, 1)
                .unwrap_err()
                .rpc()
                .kind,
            "not_found",
            "r3 不在 r1 的范围里"
        );
        assert_eq!(
            dispatch(&s, 0, 2, by.clone(), None, 1).unwrap()[0]
                .task()
                .unwrap()
                .assignee_id,
            Some(2),
            "没被持有的容器可以派"
        );
        let mut gone = agent(4, AgentOrigin::Created, Some(1), None);
        gone.state = AgentState::Gone;
        s.agents.insert(4, gone);
        assert_eq!(
            dispatch(&s, 1, 4, by, None, 1).unwrap_err().rpc().kind,
            "gone"
        );
    }

    #[test]
    fn a_requirement_opened_by_its_own_scheduler_starts_out_held_by_it() {
        let mut req = task(9, None, Some(2), None, TaskState::Ready);
        req.task_type = TaskType::Req;
        let change = req_self_claim(&req, 5);
        let held = change.task().unwrap();
        assert_eq!(
            (held.state, held.assignee_id),
            (TaskState::Running, Some(2))
        );
        assert_eq!(held.task_type, TaskType::Req);
        let event = match change {
            Change::Task(_, Some(event)) => event,
            _ => panic!("自带一条流转记录"),
        };
        assert_eq!(
            (event.from_state, event.to_state, event.actor_id),
            (None, TaskState::Running, Some(2))
        );
    }

    #[test]
    fn claim_takes_the_lowest_queued_task_once_and_works_while_busy() {
        let mut s = Snapshot::default();
        for (id, st) in [
            (3, TaskState::Running),
            (5, TaskState::Queued),
            (4, TaskState::Queued),
        ] {
            s.tasks.insert(id, task(id, None, Some(1), Some(2), st));
        }
        let first = claim(&s, 2, 10).unwrap();
        assert_eq!(
            (first[0].task().unwrap().id, first[0].task().unwrap().state),
            (4, TaskState::Running)
        );
        let mut after = s.clone();
        after.tasks.insert(4, first[0].task().unwrap().clone());
        assert_eq!(
            claim(&after, 2, 10).unwrap()[0].task().unwrap().id,
            5,
            "手上有活也照样能领下一条"
        );
        after.tasks.get_mut(&5).unwrap().state = TaskState::Running;
        assert!(claim(&after, 2, 10).is_none());
        assert!(claim(&s, 1, 10).is_none(), "没有派给它的任务");
    }

    #[test]
    fn a_parent_cannot_finish_over_unfinished_children() {
        let mut s = Snapshot::default();
        s.tasks
            .insert(5, task(5, None, Some(1), Some(2), TaskState::Running));
        s.tasks
            .insert(6, task(6, Some(5), Some(2), Some(3), TaskState::Running));
        let e = report(&s, 5, 2, TaskState::Done, None, None, 1)
            .unwrap_err()
            .rpc();
        assert_eq!(e.kind, "children_pending");
        assert!(e.message.contains("j6"));
        s.tasks.get_mut(&6).unwrap().state = TaskState::Done;
        assert!(report(&s, 5, 2, TaskState::Done, None, Some("做完了".into()), 1).is_ok());
    }

    #[test]
    fn only_the_holder_reports_and_only_sensible_states() {
        let mut s = Snapshot::default();
        s.tasks
            .insert(1, task(1, None, Some(1), Some(2), TaskState::Running));
        assert_eq!(
            report(&s, 1, 3, TaskState::Done, None, None, 1)
                .unwrap_err()
                .rpc()
                .kind,
            "not_found"
        );
        assert!(matches!(
            report(&s, 1, 2, TaskState::Ready, None, None, 1),
            Err(Error::InvalidParams(_))
        ));
        let changes = report(&s, 1, 2, TaskState::Blocked, Some("缺文档".into()), None, 2).unwrap();
        assert!(
            changes.iter().any(
                |c| matches!(c, Change::Note(n) if n.author_id == Some(2) && n.text == "缺文档")
            ),
            "阻塞时的问题记成附注"
        );
        s.tasks.get_mut(&1).unwrap().state = TaskState::Done;
        assert_eq!(
            report(&s, 1, 2, TaskState::Failed, None, None, 1)
                .unwrap_err()
                .rpc()
                .kind,
            "not_open",
            "结束了就不能再申报"
        );
    }

    #[test]
    fn finishing_a_task_settles_its_successors_and_its_containers() {
        let mut s = Snapshot::default();
        s.tasks
            .insert(0, task(0, None, Some(1), None, TaskState::Running));
        s.tasks
            .insert(1, task(1, Some(0), Some(1), Some(2), TaskState::Running));
        s.tasks
            .insert(2, task(2, Some(0), Some(1), Some(2), TaskState::Done));
        let mut j3 = task(3, None, Some(1), None, TaskState::Waiting);
        j3.after_ids = vec![1];
        s.tasks.insert(3, j3);
        assert!(
            !settle(&s, &[1], 20).iter().any(|c| c.task().is_some()),
            "什么都没变就不产生变更"
        );
        let mut done = s.clone();
        done.tasks.get_mut(&1).unwrap().state = TaskState::Done;
        let changes = settle(&done, &[1], 20);
        let state_of = |id: Id| {
            changes
                .iter()
                .find_map(|c| c.task().filter(|t| t.id == id).map(|t| t.state))
        };
        assert_eq!(
            state_of(3),
            Some(TaskState::Ready),
            "最后一个前置完成，后继变可派"
        );
        assert_eq!(
            state_of(0),
            Some(TaskState::Done),
            "全部子任务完成，容器完成"
        );
    }

    #[test]
    fn a_container_is_running_while_children_are_open_and_fails_if_one_did_not_succeed() {
        let mut s = Snapshot::default();
        s.tasks
            .insert(0, task(0, None, Some(1), None, TaskState::Running));
        s.tasks
            .insert(1, task(1, Some(0), Some(1), Some(2), TaskState::Queued));
        s.tasks
            .insert(2, task(2, Some(0), Some(1), None, TaskState::Running));
        let container = |cs: &[Change]| {
            cs.iter()
                .find_map(|c| c.task().filter(|t| t.id == 0).map(|t| t.state))
        };
        assert_eq!(
            container(&settle(&s, &[2], 1)),
            None,
            "还有没结束的子任务，容器本来就是进行中"
        );
        s.tasks.get_mut(&1).unwrap().state = TaskState::Done;
        s.tasks.get_mut(&2).unwrap().state = TaskState::Failed;
        assert_eq!(container(&settle(&s, &[1, 2], 2)), Some(TaskState::Failed));
        s.tasks.get_mut(&2).unwrap().state = TaskState::Done;
        assert_eq!(container(&settle(&s, &[2], 3)), Some(TaskState::Done));
        assert_eq!(settle(&s, &[], 4).len(), 0);
    }

    #[test]
    fn a_requirement_derives_its_state_from_children_even_when_its_scheduler_holds_it() {
        let mut s = Snapshot::default();
        let mut req = task(0, None, Some(1), Some(2), TaskState::Running);
        req.task_type = TaskType::Req;
        s.tasks.insert(0, req);
        s.tasks
            .insert(1, task(1, Some(0), Some(1), Some(3), TaskState::Done));
        let changes = settle(&s, &[1], 5);
        let done = changes
            .iter()
            .find_map(|c| c.task().filter(|t| t.id == 0))
            .expect("子任务全完成后需求自动推导");
        assert_eq!(
            (done.state, done.ended_time),
            (TaskState::Done, Some(5)),
            "被调度 Agent 持有的需求也照常从子任务推导"
        );
        s.tasks.get_mut(&1).unwrap().state = TaskState::Failed;
        let failed_changes = settle(&s, &[1], 6);
        let failed = failed_changes
            .iter()
            .find_map(|c| c.task().filter(|t| t.id == 0))
            .unwrap();
        assert_eq!(failed.state, TaskState::Failed);
        // 还没有子任务时不动。
        let mut empty = Snapshot::default();
        let mut req = task(0, None, Some(1), Some(2), TaskState::Running);
        req.task_type = TaskType::Req;
        empty.tasks.insert(0, req);
        assert!(settle(&empty, &[0], 7).is_empty());
    }

    #[test]
    fn a_requirement_is_not_reported_by_hand_and_its_scheduler_may_report_its_tasks() {
        let mut s = Snapshot::default();
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), None));
        s.agents
            .insert(3, agent(3, AgentOrigin::Created, Some(1), None));
        let mut req = task(0, None, Some(1), Some(2), TaskState::Running);
        req.task_type = TaskType::Req;
        s.tasks.insert(0, req);
        s.tasks
            .insert(1, task(1, Some(0), Some(1), Some(3), TaskState::Running));
        let err = report(&s, 0, 2, TaskState::Done, None, None, 1).unwrap_err();
        assert_eq!(err.rpc().kind, "not_dispatchable", "需求不能手工结束");
        // 调度 Agent r2 不是 j1 的持有者，但能判定它。
        let changes = report(&s, 1, 2, TaskState::Done, None, Some("过了".into()), 2).unwrap();
        assert!(changes.iter().any(|c| matches!(
            c,
            Change::Task(t, _) if t.id == 1 && t.state == TaskState::Done
        )));
        // 既不是持有者也不是调度 Agent 的，照旧不行。
        assert_eq!(
            report(&s, 1, 9, TaskState::Done, None, None, 3)
                .unwrap_err()
                .rpc()
                .kind,
            "not_found"
        );
    }

    #[test]
    fn a_revived_container_sheds_its_ended_and_collected_marks() {
        let mut s = Snapshot::default();
        s.agents
            .insert(1, agent(1, AgentOrigin::Joined, None, None));
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), None));
        s.tasks
            .insert(0, task(0, None, Some(1), None, TaskState::Running));
        s.tasks
            .insert(1, task(1, Some(0), Some(1), Some(2), TaskState::Done));
        let mut j2 = task(2, Some(0), Some(1), Some(2), TaskState::Failed);
        j2.ended_time = Some(1);
        j2.result = Some("砸了".into());
        s.tasks.insert(2, j2);
        let changes = settle(&s, &[2], 2);
        let failed = changes.iter().find_map(|c| c.task()).unwrap();
        assert_eq!(
            (failed.id, failed.state, failed.ended_time),
            (0, TaskState::Failed, Some(2))
        );
        s.tasks.insert(0, failed.clone());
        let taken = collect(&s, 0, Caller(Some(1)), 3)
            .unwrap()
            .task()
            .unwrap()
            .clone();
        assert_eq!(taken.collected_time, Some(3), "失败的结果上级取得到");
        s.tasks.insert(0, taken);
        // 重派没做成的子任务，整棵子树回到开着的样子
        let changes = dispatch(&s, 2, 2, Caller(Some(1)), None, 4).unwrap();
        s.tasks.insert(2, changes[0].task().unwrap().clone());
        let changes = settle(&s, &[2], 5);
        let revived = changes.iter().find_map(|c| c.task()).unwrap();
        assert_eq!((revived.id, revived.state), (0, TaskState::Running));
        assert_eq!(
            (revived.ended_time, revived.collected_time),
            (None, None),
            "复活就不再带收尾和取走的痕迹"
        );
        s.tasks.insert(0, revived.clone());
        let changes = report(&s, 2, 2, TaskState::Done, None, Some("这回成了".into()), 6).unwrap();
        s.tasks
            .insert(2, changes.iter().find_map(|c| c.task()).unwrap().clone());
        let changes = settle(&s, &[2], 7);
        let done = changes.iter().find_map(|c| c.task()).unwrap();
        assert_eq!(
            (done.id, done.state, done.ended_time),
            (0, TaskState::Done, Some(7))
        );
        s.tasks.insert(0, done.clone());
        let again = collect(&s, 0, Caller(Some(1)), 8).unwrap();
        assert_eq!(
            again.task().unwrap().collected_time,
            Some(8),
            "第二轮的结果照样取得到"
        );
    }

    #[test]
    fn a_lost_instance_loses_the_tasks_it_holds_and_nothing_else() {
        let mut s = Snapshot::default();
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), None));
        s.tasks
            .insert(1, task(1, None, Some(1), Some(2), TaskState::Blocked));
        s.tasks
            .insert(4, task(4, None, Some(2), None, TaskState::Ready));
        let changes = instance_gone(&s, 2, "exited", 5);
        let lost = changes.iter().find_map(|c| c.task()).unwrap();
        assert_eq!(
            (lost.id, lost.state, lost.ended_time),
            (1, TaskState::Lost, Some(5))
        );
        assert!(
            matches!(changes.iter().find(|c| c.agent().is_some()).unwrap(),
            Change::Agent(a) if a.state == AgentState::Gone && a.gone_reason.as_deref() == Some("exited"))
        );
        assert!(
            !changes.iter().any(|c| c.task().is_some_and(|t| t.id == 4)),
            "它创建的任务不动"
        );
    }

    #[test]
    fn cancel_only_reaches_unclaimed_tasks_and_cascades() {
        let mut s = Snapshot::default();
        s.agents
            .insert(1, agent(1, AgentOrigin::Joined, None, None));
        for (id, parent, st) in [
            (0, None, TaskState::Running),
            (1, Some(0), TaskState::Ready),
            (2, Some(0), TaskState::Queued),
            (3, Some(0), TaskState::Running),
        ] {
            s.tasks.insert(id, task(id, parent, Some(1), None, st));
        }
        assert_eq!(
            cancel(&s, 0, Caller(Some(1)), 1).unwrap_err().rpc().kind,
            "has_running_children"
        );
        s.tasks.get_mut(&3).unwrap().state = TaskState::Done;
        let changes = cancel(&s, 0, Caller(Some(1)), 1).unwrap();
        let cancelled = |id: Id| {
            changes.iter().any(|c| {
                c.task()
                    .is_some_and(|t| t.id == id && t.state == TaskState::Cancelled)
            })
        };
        assert!(cancelled(0) && cancelled(1) && cancelled(2));
        assert!(!cancelled(3), "已经结束的不动");
        s.tasks
            .insert(9, task(9, None, Some(1), Some(2), TaskState::Running));
        assert_eq!(
            cancel(&s, 9, Caller(Some(1)), 1).unwrap_err().rpc().kind,
            "held",
            "进行中的要先停实例"
        );
        assert_eq!(
            cancel(&s, 9, Caller(Some(3)), 1).unwrap_err().rpc().kind,
            "not_found",
            "外人看不到"
        );
        assert!(
            cancel(&s, 9, Caller(None), 1).is_err(),
            "操作者也不能取消进行中的"
        );
    }

    #[test]
    fn a_closed_requirements_subtask_is_collected_by_its_scheduler() {
        let mut s = Snapshot::default();
        for id in 1..=3 {
            s.agents
                .insert(id, agent(id, AgentOrigin::Joined, None, None));
        }
        let mut req = task(10, None, Some(1), Some(2), TaskState::Done);
        req.task_type = TaskType::Req;
        req.ended_time = Some(5);
        s.tasks.insert(10, req);
        let mut sub = task(11, Some(10), Some(1), Some(3), TaskState::Done);
        sub.ended_time = Some(5);
        s.tasks.insert(11, sub);
        let taken = collect(&s, 11, Caller(Some(2)), 6)
            .expect("需求关闭后调度 Agent 仍是子任务的上级")
            .task()
            .unwrap()
            .clone();
        assert_eq!(taken.collected_time, Some(6));
        assert!(
            collect(&s, 11, Caller(Some(1)), 6).is_none(),
            "创建者不再替调度 Agent 取走子任务"
        );
    }

    #[test]
    fn notes_come_from_the_holder_the_manager_or_the_superior() {
        let mut s = Snapshot::default();
        for id in 1..=3 {
            s.agents
                .insert(id, agent(id, AgentOrigin::Joined, None, None));
        }
        s.tasks
            .insert(1, task(1, None, Some(1), Some(2), TaskState::Blocked));
        assert!(note(&s, 1, Caller(Some(2)), "卡在哪", 1).is_ok());
        assert!(
            note(&s, 1, Caller(Some(1)), "这样办", 1).is_ok(),
            "被领取之后上级仍能写"
        );
        assert_eq!(
            note(&s, 1, Caller(Some(3)), "多嘴", 1)
                .unwrap_err()
                .rpc()
                .kind,
            "not_found"
        );
    }

    #[test]
    fn one_notice_at_a_time_and_results_are_collected_by_the_superior() {
        let mut s = Snapshot::default();
        s.tasks
            .insert(7, task(7, None, Some(1), Some(2), TaskState::Queued));
        s.tasks
            .insert(6, task(6, None, Some(1), Some(2), TaskState::Queued));
        assert_eq!(next_delivery(&s, 2), Some(6), "先送编号最小的");
        let delivered = delivery_result(&s, 6, None, 10).task().unwrap().clone();
        assert_eq!(delivered.delivered_time, Some(10));
        s.tasks.insert(6, delivered);
        assert_eq!(next_delivery(&s, 2), None, "队头还没被领，不送下一条");
        s.tasks.get_mut(&6).unwrap().state = TaskState::Running;
        assert_eq!(next_delivery(&s, 2), None, "手上有活");
        s.tasks.get_mut(&6).unwrap().state = TaskState::Done;
        assert_eq!(next_delivery(&s, 2), Some(7));
        let failed = delivery_result(&s, 7, Some("blocked"), 11)
            .task()
            .unwrap()
            .clone();
        assert_eq!(
            (failed.delivery_error.as_deref(), failed.delivered_time),
            (Some("blocked"), None),
            "送不过去不算送达"
        );
        s.tasks.insert(7, failed);
        assert_eq!(
            next_delivery(&s, 2),
            Some(7),
            "送不过去的下一轮再送，总线自己重试"
        );

        let mut j5 = task(5, None, Some(1), None, TaskState::Done);
        j5.ended_time = Some(5);
        s.tasks.insert(5, j5.clone());
        assert!(collect(&s, 5, Caller(None), 9).is_none(), "操作者不取走");
        assert!(
            collect(&s, 5, Caller(Some(2)), 9).is_none(),
            "不是上级，不取走"
        );
        assert!(collect(&s, 5, Caller(Some(1)), 9).is_some());
        j5.collected_time = Some(8);
        s.tasks.insert(5, j5);
        assert!(collect(&s, 5, Caller(Some(1)), 9).is_none(), "取过就不再取");
    }
}
