//! 等待：`bus wait` 看什么（[`Watch`]、[`watch_ids`]）、什么算「需要你
//! 处理」（[`Extra`]、[`action_of`]），和等完回话的形状（[`WaitResult`]）。
//!
//! 这里都是吃 [`Snapshot`] 吐答案的纯函数，时间由调用方给；
//! [`crate::runtime::Core::wait`] 每次醒来都拿它们重算一遍。

use std::collections::BTreeMap;
use std::sync::OnceLock;

use schemars::JsonSchema;
use serde::Serialize;

use crate::model::{Caller, Id, Task, TaskState};
use crate::runtime::flow::UNCLAIMED_MS;
use crate::runtime::rules;
use crate::store::Snapshot;
use crate::view::TaskView;

/// 等待的范围：点名的几条、某个任务的子树（不含它自己），或者自己这一层
/// （缺省）。
#[derive(Debug, Clone)]
pub enum Watch {
    /// 点名的这几条；结束了、结果被取走了的也一直看着。
    Ids(Vec<Id>),
    /// 这个任务的子树，不含它自己。
    Under(Id),
    /// 自己这一层：自己建的任务；操作者看整本账。
    MyLayer,
}

/// 等待要看的目标：没结束的任务，加上结束了但结果还没被取走的；点名的
/// （[`Watch::Ids`]）哪怕取走了也报。按编号升序。
pub fn watch_ids(s: &Snapshot, by: Caller, watch: &Watch) -> Vec<Id> {
    let named = matches!(watch, Watch::Ids(_));
    let mut ids: Vec<Id> = match watch {
        Watch::Ids(ids) => ids.clone(),
        Watch::Under(root) => s
            .tasks
            .values()
            .filter(|t| t.id != *root && rules::in_subtree(s, *root, t.id))
            .map(|t| t.id)
            .collect(),
        Watch::MyLayer => s
            .tasks
            .values()
            .filter(|t| by.0.is_none_or(|me| t.owner_id == Some(me)))
            .map(|t| t.id)
            .collect(),
    };
    ids.retain(|&id| {
        s.tasks
            .get(&id)
            .is_some_and(|t| named || !t.state.is_end() || t.collected_time.is_none())
    });
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// 等待判断的辅助信息：最近一次进入阻塞的时刻，和上级在那之后答复过没有。
#[derive(Debug, Clone, Copy)]
pub struct Extra {
    /// 最近一次进入 `blocked` 的时刻；没阻塞过就是 `None`。
    pub blocked_since: Option<i64>,
    /// 进入阻塞之后，上级写过附注没有。
    pub answered: bool,
}

/// 一条任务眼下算不算「需要你处理」：`ready`、`blocked`、`stuck`、
/// `undelivered`、`unclaimed`、`ended` 之一，或者不算事（`None`）。
/// 一个任务命中几种时取一，先后就是下面各条的顺序：进行中的、刚排上队
/// 还没送达的、前置还没结束的，都不算事；取消是有人处理掉了，不再提醒。
pub fn action_of(s: &Snapshot, t: &Task, extra: &Extra, now: i64) -> Option<&'static str> {
    match t.state {
        // 可派了，等主控派出去。
        TaskState::Ready => Some("ready"),
        // 卡住了：上级答复过就不再算事。
        TaskState::Blocked => (!extra.answered).then_some("blocked"),
        // 卡在没做成的前置后面。
        TaskState::Waiting
            if t.after_ids.iter().any(|id| {
                s.tasks.get(id).is_some_and(|p| {
                    matches!(
                        p.state,
                        TaskState::Failed | TaskState::Lost | TaskState::Cancelled
                    )
                })
            }) =>
        {
            Some("stuck")
        }
        // 通知没送出去，等主控重新派。
        TaskState::Queued if t.delivery_error.is_some() => Some("undelivered"),
        // 送到了却一直没人领。
        TaskState::Queued
            if t.delivered_time
                .is_some_and(|at| now - at >= unclaimed_ms()) =>
        {
            Some("unclaimed")
        }
        // 结束了：完成、失败、丢失，上级该看一眼结果，或者安排重派。
        TaskState::Done | TaskState::Failed | TaskState::Lost => Some("ended"),
        _ => None,
    }
}

/// 没人领取的宽限：环境变量 `BUS_UNCLAIMED_MS` 给了就用它，缺省是
/// flow 的 [`UNCLAIMED_MS`]；进程里读一次。
fn unclaimed_ms() -> i64 {
    static MS: OnceLock<i64> = OnceLock::new();
    *MS.get_or_init(|| {
        std::env::var("BUS_UNCLAIMED_MS")
            .ok()
            .and_then(|text| text.parse::<i64>().ok())
            .filter(|ms| *ms >= 0)
            .unwrap_or(UNCLAIMED_MS)
    })
}

/// `bus wait` 的回答：为什么回、范围里的任务都在什么状态、哪些需要
/// 调用方处理。
#[derive(Debug, Serialize, JsonSchema)]
pub struct WaitResult {
    /// `news` 是有要处理的；`settled` 是范围里没有还开着的任务了；
    /// `timeout` 是等到了点，算一次签到，不是失败。
    pub reason: String,
    /// 范围里的任务，按编号升序。
    pub tasks: Vec<TaskView>,
    /// 需要调用方处理的：任务地址 → [`action_of`] 给的原因。
    pub actions: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use crate::model::{AgentOrigin, Caller, TaskState};
    use crate::runtime::flow::{UNCLAIMED_MS, agent, task};
    use crate::store::Snapshot;

    use super::*;

    #[test]
    fn what_counts_as_needing_action() {
        let mut s = Snapshot::default();
        let mut t = task(1, None, Some(1), None, TaskState::Ready);
        let open = Extra {
            blocked_since: None,
            answered: false,
        };
        assert_eq!(action_of(&s, &t, &open, 1), Some("ready"));
        t.state = TaskState::Done;
        assert_eq!(action_of(&s, &t, &open, 1), Some("ended"));
        t.state = TaskState::Blocked;
        assert_eq!(
            action_of(
                &s,
                &t,
                &Extra {
                    blocked_since: Some(1),
                    answered: false
                },
                2
            ),
            Some("blocked")
        );
        assert_eq!(
            action_of(
                &s,
                &t,
                &Extra {
                    blocked_since: Some(1),
                    answered: true
                },
                2
            ),
            None,
            "答复过就不算"
        );
        t.state = TaskState::Queued;
        t.delivery_error = Some("blocked".into());
        assert_eq!(action_of(&s, &t, &open, 2), Some("undelivered"));
        t.delivery_error = None;
        t.delivered_time = Some(0);
        assert_eq!(action_of(&s, &t, &open, UNCLAIMED_MS - 1), None);
        assert_eq!(action_of(&s, &t, &open, UNCLAIMED_MS), Some("unclaimed"));
        t.delivered_time = None;
        assert_eq!(action_of(&s, &t, &open, 2), None, "刚排上队不算事");
        t.state = TaskState::Waiting;
        t.after_ids = vec![7];
        assert_eq!(action_of(&s, &t, &open, 2), None, "前置还没结束，不算事");
        s.tasks
            .insert(7, task(7, None, Some(1), None, TaskState::Failed));
        assert_eq!(action_of(&s, &t, &open, 2), Some("stuck"));
        t.state = TaskState::Running;
        assert_eq!(action_of(&s, &t, &open, 2), None);
    }

    #[test]
    fn the_default_watch_is_my_layer_and_keeps_uncollected_results() {
        let mut s = Snapshot::default();
        s.agents
            .insert(1, agent(1, AgentOrigin::Joined, None, None));
        s.agents
            .insert(2, agent(2, AgentOrigin::Created, Some(1), None));
        s.tasks
            .insert(1, task(1, None, Some(1), None, TaskState::Ready));
        s.tasks
            .insert(5, task(5, None, Some(1), Some(2), TaskState::Running));
        s.tasks
            .insert(6, task(6, Some(5), Some(2), None, TaskState::Ready));
        let mut j9 = task(9, None, Some(1), None, TaskState::Done);
        j9.ended_time = Some(1);
        s.tasks.insert(9, j9.clone());
        assert_eq!(watch_ids(&s, Caller(Some(1)), &Watch::MyLayer), [1, 5, 9]);
        assert_eq!(
            watch_ids(&s, Caller(Some(2)), &Watch::MyLayer),
            [6],
            "r2 的上一级是 r1，j5 不在它这一层"
        );
        assert_eq!(
            watch_ids(&s, Caller(None), &Watch::MyLayer),
            [1, 5, 6, 9],
            "操作者看整本账"
        );
        j9.collected_time = Some(2);
        s.tasks.insert(9, j9);
        assert_eq!(
            watch_ids(&s, Caller(Some(1)), &Watch::MyLayer),
            [1, 5],
            "取走的结果不再出现"
        );
        assert_eq!(watch_ids(&s, Caller(Some(1)), &Watch::Under(5)), [6]);
        assert_eq!(
            watch_ids(&s, Caller(Some(1)), &Watch::Ids(vec![6, 9])),
            [6, 9],
            "点名的任务哪怕取走了也报"
        );
    }
}
