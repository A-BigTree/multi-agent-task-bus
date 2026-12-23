//! 通知的判定：账本变化或者到了点，哪些事要通知谁。
//!
//! 全部是吃 [`Snapshot`] 吐 [`Plan`] 的纯函数，不碰账本；每条任务的
//! 「最近一次上报」由调用方查好了放在 [`Facts`] 里。三类通知（设计
//! 2026-12-15 第 6 节）：任务结束通知上级、长时间没有上报提醒上级、
//! 调度模式下执行方的附注通知调度 Agent。
//!
//! 长时间没有上报的那一类不直接发通知：先产出一条 [`Check`]，由调用方
//! 探活之后决定——实例还在就只记一次检查，探不出死活才算异常、才通知
//! （2026-12-15 补）。

use std::collections::BTreeMap;

use crate::model::{AgentState, Id, Task, TaskState, TaskType, task_addr};
use crate::notice;
use crate::runtime::rules;
use crate::store::Snapshot;

/// 通知的种类，也决定了送达后记任务上的哪一列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// 任务结束，请上级取结果。
    Result,
    /// 静默到期又探不出实例死活，请上级看一眼。
    Silent,
    /// 调度模式下执行方写了附注，请调度 Agent 读。
    Notes,
}

/// 一条要送的通知：送给谁、关于哪条任务、正文。
#[derive(Debug, Clone)]
pub struct Notice {
    pub agent: Id,
    pub task: Id,
    pub kind: NoticeKind,
    pub text: String,
}

/// 静默到期、需要先看一眼实例还在不在的任务。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Check {
    pub task: Id,
    /// 执行方实例。
    pub agent: Id,
    /// 这条任务的静默时限（分钟），提醒的正文要用。
    pub minutes: i64,
}

/// 这一轮算出来的东西：要送的通知，和要先探活的任务。
#[derive(Debug, Default)]
pub struct Plan {
    pub notices: Vec<Notice>,
    pub checks: Vec<Check>,
}

/// 判定要用的时间参数。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// 结果通知送进运行时之后，上级隔多久还没 `task get` 就再通知一次。
    pub renotify_ms: i64,
    /// 任务没有自己指定静默时限时用的默认值。
    pub silent_default_ms: i64,
}

/// 一条任务的上报痕迹：持有者的申报、持有者写的附注，各取最晚的一次。
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts {
    pub last_report_ms: Option<i64>,
    pub last_note_ms: Option<i64>,
}

/// 这一轮要送的通知和要探活的任务，按任务编号排。通知的收件人得是还活着、
/// 有运行时 ID 的 Agent；探活只对这样的实例有意义。
pub fn plan(s: &Snapshot, facts: &BTreeMap<Id, Facts>, now: i64, limits: &Limits) -> Plan {
    let mut out = Plan::default();
    for t in s.tasks.values() {
        let f = facts.get(&t.id).copied().unwrap_or_default();
        match t.state {
            TaskState::Done | TaskState::Failed | TaskState::Lost => {
                if t.collected_time.is_none()
                    && due(t.result_notified_time, now, limits.renotify_ms)
                    && let Some(to) = superior_to_notify(s, t)
                {
                    out.notices.push(Notice {
                        agent: to,
                        task: t.id,
                        kind: NoticeKind::Result,
                        text: notice::result(&task_addr(t.id), &t.title, t.state),
                    });
                }
            }
            TaskState::Running | TaskState::Blocked => {
                let last = f.last_report_ms.max(f.last_note_ms);
                let limit = t.silent_timeout.unwrap_or(limits.silent_default_ms);
                // 静默到一个时限、而且这一期还没查过：交给调用方探活，
                // 探到实例还在就什么都不做。
                if let Some(last) = last
                    && now - last >= limit
                    && due(t.silent_checked_time, now, limit)
                    && let Some(who) = reachable(s, t.assignee_id)
                {
                    out.checks.push(Check {
                        task: t.id,
                        agent: who,
                        minutes: limit / 60_000,
                    });
                }
                if let Some(to) = report_recipient(s, t)
                    && let Some(last) = f.last_note_ms
                    && t.notes_notified_time.is_none_or(|at| at < last)
                {
                    out.notices.push(Notice {
                        agent: to,
                        task: t.id,
                        kind: NoticeKind::Notes,
                        text: notice::report(&task_addr(t.id)),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// 上次通知之后隔够 `gap` 了没有；从没通知过就算够。
fn due(last: Option<i64>, now: i64, gap: i64) -> bool {
    last.is_none_or(|at| now - at >= gap)
}

/// 收件人得是活着的、有运行时 ID 的 Agent；操作者（`None`）和不在的都送不到。
pub(crate) fn reachable(s: &Snapshot, agent: Option<Id>) -> Option<Id> {
    let id = agent?;
    let a = s.agents.get(&id)?;
    (a.state != AgentState::Gone && a.runtime_id.as_deref().is_some_and(|x| !x.is_empty()))
        .then_some(id)
}

/// 要通知的上级：能联系上，而且不是执行方自己——任务派给自己时，结束了
/// 不用再通知自己（2026-12-21）。子任务所属需求已经关闭（最后一个子任务
/// 结束时需求同一刻被推导为结束）时，子任务的结束通知仍归调度 Agent
/// （2026-12-23）；调度 Agent 不在了就按原来的上级规则收敛。
pub(crate) fn superior_to_notify(s: &Snapshot, t: &Task) -> Option<Id> {
    if t.task_type != TaskType::Req
        && let Some(scheduler) = rules::requirement_of(s, t.id)
            .and_then(|req| rules::closed_scheduler_of(s, req))
            .and_then(|id| reachable(s, Some(id)))
    {
        return (Some(scheduler) != t.assignee_id).then_some(scheduler);
    }
    let to = reachable(s, rules::superior_of(s, t.id).0)?;
    (Some(to) != t.assignee_id).then_some(to)
}

/// 执行方附注的收件人：任务所属需求的调度 Agent，而且不是执行方自己。
fn report_recipient(s: &Snapshot, t: &Task) -> Option<Id> {
    let scheduler = rules::scheduler_of(s, rules::requirement_of(s, t.id)?)?;
    (Some(scheduler) != t.assignee_id).then_some(scheduler)
}

#[cfg(test)]
mod tests {
    use crate::model::{AgentOrigin, TaskType};
    use crate::runtime::flow::{agent, task};

    use super::*;

    const MIN: i64 = 60_000;

    fn limits() -> Limits {
        Limits {
            renotify_ms: 5 * MIN,
            silent_default_ms: 30 * MIN,
        }
    }

    /// `r1` 是主控，`r2`、`r3` 是它拉起的执行者。
    fn fixture() -> Snapshot {
        let mut s = Snapshot::default();
        for (id, origin, owner) in [
            (1, AgentOrigin::Joined, None),
            (2, AgentOrigin::Created, Some(1)),
            (3, AgentOrigin::Created, Some(1)),
        ] {
            let mut a = agent(id, origin, owner, None);
            a.runtime = "fake".into();
            a.runtime_id = Some(format!("t{id}"));
            s.agents.insert(id, a);
        }
        s
    }

    fn ended(state: TaskState) -> Snapshot {
        let mut s = fixture();
        s.tasks.insert(1, task(1, None, Some(1), Some(2), state));
        s
    }

    #[test]
    fn an_ended_task_is_reported_to_its_superior_until_the_result_is_taken() {
        let mut s = ended(TaskState::Done);
        let plan = |s: &Snapshot| plan(s, &BTreeMap::new(), 10 * MIN, &limits()).notices;
        let notices = plan(&s);
        assert_eq!(
            (notices[0].agent, notices[0].task, notices[0].kind),
            (1, 1, NoticeKind::Result)
        );
        assert!(notices[0].text.contains("tbus task get j1"));
        s.tasks.get_mut(&1).unwrap().collected_time = Some(9 * MIN);
        assert!(plan(&s).is_empty(), "取走之后就不再通知");
        s.tasks.get_mut(&1).unwrap().collected_time = None;
        s.tasks.get_mut(&1).unwrap().result_notified_time = Some(9 * MIN);
        assert!(plan(&s).is_empty(), "刚通知过，等一等");
        s.tasks.get_mut(&1).unwrap().result_notified_time = Some(3 * MIN);
        assert_eq!(plan(&s).len(), 1, "上级一直没取走，隔一段时间再通知");
    }

    #[test]
    fn a_task_assigned_to_itself_does_not_notify_the_assignee() {
        let mut s = fixture();
        // j1 派给 r1，r1 就是它的创建者和上级：结束了不再通知 r1 自己。
        s.tasks
            .insert(1, task(1, None, Some(1), Some(1), TaskState::Done));
        assert!(
            plan(&s, &BTreeMap::new(), 10 * MIN, &limits())
                .notices
                .is_empty()
        );
        // 上级换成别人（r2 建、派给自己 r2），照常不通知 r2。
        s.tasks
            .insert(1, task(1, None, Some(2), Some(2), TaskState::Failed));
        assert!(
            plan(&s, &BTreeMap::new(), 10 * MIN, &limits())
                .notices
                .is_empty()
        );
        // 派给别人时照常通知上级。
        s.tasks
            .insert(1, task(1, None, Some(2), Some(3), TaskState::Done));
        assert_eq!(
            plan(&s, &BTreeMap::new(), 10 * MIN, &limits()).notices[0].agent,
            2
        );
    }

    #[test]
    fn an_ended_task_whose_superior_cannot_be_reached_is_not_sent() {
        let mut s = ended(TaskState::Lost);
        s.agents.get_mut(&1).unwrap().state = AgentState::Gone;
        assert!(
            plan(&s, &BTreeMap::new(), 10 * MIN, &limits())
                .notices
                .is_empty()
        );
        s.agents.get_mut(&1).unwrap().state = AgentState::Idle;
        s.tasks.get_mut(&1).unwrap().owner_id = None;
        assert!(
            plan(&s, &BTreeMap::new(), 10 * MIN, &limits())
                .notices
                .is_empty(),
            "上级是操作者"
        );
    }

    #[test]
    fn a_task_that_stopped_reporting_asks_for_a_liveness_check_once_per_silent_period() {
        let mut s = fixture();
        s.tasks
            .insert(1, task(1, None, Some(1), Some(2), TaskState::Running));
        let facts = |report: i64| {
            BTreeMap::from([(
                1,
                Facts {
                    last_report_ms: Some(report),
                    last_note_ms: None,
                },
            )])
        };
        let now = 40 * MIN;
        let plan =
            |s: &Snapshot, facts: &BTreeMap<Id, Facts>, now: i64| plan(s, facts, now, &limits());
        let idle = plan(&s, &facts(20 * MIN), now);
        assert!(idle.checks.is_empty(), "20 分钟前才报过");
        assert!(idle.notices.is_empty(), "不直接惊动上级");
        let due = plan(&s, &facts(5 * MIN), now);
        assert!(due.notices.is_empty());
        assert_eq!(
            (
                due.checks[0].task,
                due.checks[0].agent,
                due.checks[0].minutes
            ),
            (1, 2, 30),
            "到期先探活，探的是执行方",
        );
        s.tasks.get_mut(&1).unwrap().silent_checked_time = Some(now);
        assert!(
            plan(&s, &facts(5 * MIN), now + MIN).checks.is_empty(),
            "这一期查过了"
        );
        assert!(
            plan(&s, &facts(41 * MIN), 60 * MIN).checks.is_empty(),
            "有新的上报后重新计时"
        );
        assert_eq!(
            plan(&s, &facts(41 * MIN), 72 * MIN).checks.len(),
            1,
            "又静默够久，再查一次"
        );
    }

    #[test]
    fn a_task_may_set_its_own_silent_limit() {
        let mut s = fixture();
        let mut t = task(1, None, Some(1), Some(2), TaskState::Running);
        t.silent_timeout = Some(2 * MIN);
        s.tasks.insert(1, t);
        let facts = BTreeMap::from([(
            1,
            Facts {
                last_report_ms: Some(0),
                last_note_ms: None,
            },
        )]);
        assert!(plan(&s, &facts, MIN, &limits()).checks.is_empty());
        assert_eq!(plan(&s, &facts, 2 * MIN, &limits()).checks.len(), 1);
    }

    #[test]
    fn a_workers_note_reaches_the_scheduler_of_its_requirement_once() {
        let mut s = fixture();
        let mut req = task(10, None, Some(1), Some(2), TaskState::Running);
        req.task_type = TaskType::Req;
        s.tasks.insert(10, req);
        s.tasks
            .insert(11, task(11, Some(10), Some(2), Some(3), TaskState::Running));
        let facts = BTreeMap::from([(
            11,
            Facts {
                last_report_ms: Some(MIN),
                last_note_ms: Some(3 * MIN),
            },
        )]);
        let first = plan(&s, &facts, 4 * MIN, &limits());
        let notes: Vec<_> = first
            .notices
            .iter()
            .filter(|n| n.kind == NoticeKind::Notes)
            .collect();
        assert_eq!(
            (notes[0].agent, notes[0].task),
            (2, 11),
            "调度 Agent 是需求的持有者"
        );
        assert!(notes[0].text.contains("tbus task notes j11"));
        s.tasks.get_mut(&11).unwrap().notes_notified_time = Some(3 * MIN);
        assert!(
            plan(&s, &facts, 4 * MIN, &limits())
                .notices
                .iter()
                .all(|n| n.kind != NoticeKind::Notes),
            "这条附注通知过了"
        );
        // 需求没人持有：没有调度 Agent，附注不通知任何人。
        s.tasks.get_mut(&10).unwrap().state = TaskState::Queued;
        assert!(
            plan(&s, &facts, 4 * MIN, &limits())
                .notices
                .iter()
                .all(|n| n.kind != NoticeKind::Notes)
        );
    }

    #[test]
    fn a_task_claimed_without_any_note_does_not_notify_the_scheduler() {
        let mut s = fixture();
        let mut req = task(10, None, Some(1), Some(2), TaskState::Running);
        req.task_type = TaskType::Req;
        s.tasks.insert(10, req);
        s.tasks
            .insert(11, task(11, Some(10), Some(2), Some(3), TaskState::Running));
        // 领取只留一条 running 的流转记录，没有任何附注。
        let facts = BTreeMap::from([(
            11,
            Facts {
                last_report_ms: Some(MIN),
                last_note_ms: None,
            },
        )]);
        assert!(
            plan(&s, &facts, 2 * MIN, &limits())
                .notices
                .iter()
                .all(|n| n.kind != NoticeKind::Notes),
            "没有附注就不该发「有新的上报」"
        );
    }

    #[test]
    fn an_ended_requirements_subtask_still_reports_to_its_scheduler() {
        let mut s = fixture();
        let mut req = task(10, None, Some(1), Some(2), TaskState::Done);
        req.task_type = TaskType::Req;
        req.ended_time = Some(5 * MIN);
        s.tasks.insert(10, req);
        s.tasks
            .insert(11, task(11, Some(10), Some(2), Some(3), TaskState::Done));
        let notices = plan(&s, &BTreeMap::new(), 10 * MIN, &limits()).notices;
        let to = |task: Id| {
            notices
                .iter()
                .find(|n| n.task == task && n.kind == NoticeKind::Result)
                .map(|n| n.agent)
        };
        assert_eq!(to(10), Some(1), "需求自己的结束通知发给创建者");
        assert_eq!(
            to(11),
            Some(2),
            "子任务结束仍通知调度 Agent，不回落给 owner"
        );
    }

    #[test]
    fn a_subtask_whose_scheduler_is_gone_is_not_sent_to_anyone() {
        let mut s = fixture();
        let mut req = task(10, None, Some(1), Some(2), TaskState::Done);
        req.task_type = TaskType::Req;
        s.tasks.insert(10, req);
        s.tasks
            .insert(11, task(11, Some(10), Some(2), Some(3), TaskState::Done));
        s.agents.get_mut(&2).unwrap().state = AgentState::Gone;
        let notices = plan(&s, &BTreeMap::new(), 10 * MIN, &limits()).notices;
        assert!(
            notices.iter().all(|n| n.task != 11),
            "调度 Agent 不在了，按上级规则收敛成操作者，不送"
        );
    }

    #[test]
    fn a_silent_task_without_any_report_is_left_alone() {
        let mut s = fixture();
        s.tasks
            .insert(1, task(1, None, Some(1), Some(2), TaskState::Blocked));
        let plan = plan(&s, &BTreeMap::new(), 100 * MIN, &limits());
        assert!(plan.notices.is_empty() && plan.checks.is_empty());
    }

    #[test]
    fn a_silent_task_whose_instance_is_not_reachable_is_not_checked() {
        let mut s = fixture();
        s.tasks
            .insert(1, task(1, None, Some(1), Some(2), TaskState::Running));
        s.agents.get_mut(&2).unwrap().runtime_id = None;
        let facts = BTreeMap::from([(
            1,
            Facts {
                last_report_ms: Some(0),
                last_note_ms: None,
            },
        )]);
        assert!(
            plan(&s, &facts, 100 * MIN, &limits()).checks.is_empty(),
            "没有运行时 ID 的实例探不了活"
        );
    }
}
