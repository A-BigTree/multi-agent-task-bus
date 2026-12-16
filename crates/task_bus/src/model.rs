//! 账本的记录类型、`j1`/`r1` 编号和错误。

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::rpc::RpcError;

/// 账本行的主键，`INTEGER PRIMARY KEY AUTOINCREMENT` 的行号。
pub type Id = i64;

/// 当前时刻，毫秒。
pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// 任务的地址：`j<十进制行号>`，比如 `j12`。
pub fn task_addr(id: Id) -> String {
    format!("j{id}")
}

/// Agent 的地址：`r<十进制行号>`，比如 `r3`。
pub fn agent_addr(id: Id) -> String {
    format!("r{id}")
}

/// 解析任务的地址 `j<n>`，`n` 必须是正的十进制整数。
pub fn parse_task_addr(s: &str) -> Result<Id, Error> {
    parse_addr('j', s)
}

/// 解析 Agent 的地址 `r<n>`，`n` 必须是正的十进制整数。
pub fn parse_agent_addr(s: &str) -> Result<Id, Error> {
    parse_addr('r', s)
}

fn parse_addr(prefix: char, s: &str) -> Result<Id, Error> {
    let bad = || Error::InvalidParams(format!("地址 `{s}` 不合法，应为 `{prefix}<正十进制整数>`"));
    let body = s.strip_prefix(prefix).ok_or_else(bad)?;
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let id: Id = body.parse().map_err(|_| bad())?;
    if id <= 0 {
        return Err(bad());
    }
    Ok(id)
}

/// 任务的生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum TaskState {
    /// 有未完成的父子任务，还不能派。
    Waiting,
    /// 前置齐了，可派。
    Ready,
    /// 已派给 Agent，排队中。
    Queued,
    /// Agent 正在做。
    Running,
    /// 中途停下，等通知。
    Blocked,
    /// 成功结束。
    Done,
    /// 失败结束。
    Failed,
    /// Agent 不在了，任务丢失。
    Lost,
    /// 被人取消。
    Cancelled,
}

impl TaskState {
    /// 给人看的中文名。
    pub fn label(self) -> &'static str {
        match self {
            TaskState::Waiting => "待前置",
            TaskState::Ready => "可派",
            TaskState::Queued => "排队中",
            TaskState::Running => "进行中",
            TaskState::Blocked => "阻塞",
            TaskState::Done => "完成",
            TaskState::Failed => "失败",
            TaskState::Lost => "丢失",
            TaskState::Cancelled => "已取消",
        }
    }

    /// 是否已到终态：终态之后状态不再变。
    pub fn is_end(self) -> bool {
        matches!(
            self,
            TaskState::Done | TaskState::Failed | TaskState::Lost | TaskState::Cancelled
        )
    }
}

impl FromStr for TaskState {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "waiting" => Ok(TaskState::Waiting),
            "ready" => Ok(TaskState::Ready),
            "queued" => Ok(TaskState::Queued),
            "running" => Ok(TaskState::Running),
            "blocked" => Ok(TaskState::Blocked),
            "done" => Ok(TaskState::Done),
            "failed" => Ok(TaskState::Failed),
            "lost" => Ok(TaskState::Lost),
            "cancelled" => Ok(TaskState::Cancelled),
            _ => Err(Error::InvalidParams(format!("未知任务状态：{s}"))),
        }
    }
}

/// 任务的种类：普通任务，还是需求（调度模式的根）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum TaskType {
    /// 普通任务。
    Task,
    /// 需求：一条根任务，它的持有者是调度 Agent。
    Req,
}

/// Agent 的生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum AgentState {
    /// 拉起中，还没空闲。
    Starting,
    /// 空闲，可以接任务。
    Idle,
    /// 不在了。
    Gone,
}

/// Agent 是谁带来的：外部加入，还是本总线拉起。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum AgentOrigin {
    /// 外部 Agent 自己加进来。
    Joined,
    /// 本总线拉起的。
    Created,
}

/// 一条 Agent 记录。
#[derive(Debug, Clone)]
pub struct Agent {
    pub id: Id,
    /// 运行时的种类，比如 `codex`。
    pub runtime: String,
    /// 运行时那边的标识，拉起后才有。
    pub runtime_id: Option<String>,
    /// 给人看的名字。
    pub name: String,
    pub origin: AgentOrigin,
    /// 谁创建的；发起者（自己加进来的）为空。
    pub owner_id: Option<Id>,
    /// 正在跟哪个任务干活。
    pub under_task_id: Option<Id>,
    pub state: AgentState,
    /// `Gone` 时的原因，比如“进程退出”。
    pub gone_reason: Option<String>,
    /// 工作目录。
    pub cwd: String,
    /// 其余信息，自由格式。
    pub extra_info: Option<Value>,
    pub create_time: i64,
    pub update_time: i64,
}

/// 一条任务记录。
#[derive(Debug, Clone)]
pub struct Task {
    pub id: Id,
    /// 一句话标题。
    pub title: String,
    /// 给 Agent 看的简述。
    pub summary: String,
    /// 可选的完整说明。
    pub description: Option<String>,
    /// 父任务，根任务是 `None`。
    pub parent_id: Option<Id>,
    /// 必须先完成的前置任务。
    pub after_ids: Vec<Id>,
    /// 谁创建的；操作者建的为空。
    pub owner_id: Option<Id>,
    /// 派给了哪个 Agent。
    pub assignee_id: Option<Id>,
    pub state: TaskState,
    /// 第几次派工，从 1 起。
    pub attempt: i64,
    /// 最近一次派出去的时间。
    pub delivered_time: Option<i64>,
    /// 派发失败的原因。
    pub delivery_error: Option<String>,
    /// Agent 交回来的结果。
    pub result: Option<String>,
    pub create_time: i64,
    pub update_time: i64,
    /// 到终态的时间。
    pub ended_time: Option<i64>,
    /// 归属任务收走结果的时间；也是「结果已通知到上级」的回执。
    pub collected_time: Option<i64>,
    /// 普通任务还是需求。
    pub task_type: TaskType,
    /// 这条任务的静默时限（毫秒）；空表示用配置的默认值。
    pub silent_timeout: Option<i64>,
    /// 结果通知最近一次送进运行时的时间。
    pub result_notified_time: Option<i64>,
    /// 静默到期最近一次处理的时间：探到实例还在就记检查，探不出死活就
    /// 记提醒。每一期只处理一次。
    pub silent_checked_time: Option<i64>,
    /// 调度模式下，已通知给调度 Agent 的附注里最晚一条的时间。
    pub notes_notified_time: Option<i64>,
}

/// 任务下的一条备注。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Note {
    pub id: Id,
    pub task_id: Id,
    /// 谁写的，`None` 是人。
    pub author_id: Option<Id>,
    pub text: String,
    pub create_time: i64,
}

/// 任务状态机上的一条流转记录。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Event {
    pub id: Id,
    pub task_id: Id,
    /// 原状态，新建时没有。
    pub from_state: Option<TaskState>,
    pub to_state: TaskState,
    /// 触发者，`None` 是人。
    pub actor_id: Option<Id>,
    pub detail: String,
    pub create_time: i64,
}

/// 一类可拉起的 Agent 模板。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kind {
    pub name: String,
    pub summary: String,
    /// 拉起命令，可带参数。插件登记时可以不带。
    #[serde(default)]
    pub command: Vec<String>,
}

/// 调用方：`Some(id)` 是某个 Agent 代发，`None` 是操作者本人。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller(pub Option<Id>);

/// 账本层的错误；`rpc()` 把它换成线上的 [`RpcError`]。
#[derive(Debug, Error)]
pub enum Error {
    #[error("没找到：{0}")]
    NotFound(String),
    #[error("参数不合法：{0}")]
    InvalidParams(String),
    #[error("用法不对：{0}")]
    Usage(String),
    #[error("{message}")]
    Conflict {
        kind: &'static str,
        message: String,
        hint: String,
    },
    #[error("不可用：{0}")]
    Unavailable(String),
    #[error("{message}")]
    Plugin {
        kind: String,
        message: String,
        hint: String,
    },
    #[error("账本坏了：{0}")]
    Store(String),
    #[error("IO 出错：{0}")]
    Io(String),
}

impl Error {
    /// 换成线上的错误对象。`kind` 按变体固定，`Conflict` 和 `Plugin` 用自带的 `kind`；
    /// 只有这两种带 `hint`。
    pub fn rpc(self) -> RpcError {
        match self {
            Error::NotFound(message) => RpcError::new("not_found", message, ""),
            Error::InvalidParams(message) => RpcError::new("invalid_params", message, ""),
            Error::Usage(message) => RpcError::new("usage", message, ""),
            Error::Conflict {
                kind,
                message,
                hint,
            } => RpcError::new(kind, message, hint),
            Error::Unavailable(message) => RpcError::new("unavailable", message, ""),
            Error::Plugin {
                kind,
                message,
                hint,
            } => RpcError::new(&kind, message, hint),
            Error::Store(message) | Error::Io(message) => RpcError::new("internal", message, ""),
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        match error {
            sqlx::Error::RowNotFound => Error::NotFound("账本里没有这一行".into()),
            other => Error::Store(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_states_round_trip_as_snake_case_words() {
        assert_eq!(
            serde_json::to_string(&TaskState::Running).unwrap(),
            "\"running\""
        );
        assert_eq!("running".parse::<TaskState>().unwrap(), TaskState::Running);
        assert_eq!(TaskState::Running.label(), "进行中");
        assert!(TaskState::Lost.is_end() && !TaskState::Blocked.is_end());
    }

    #[test]
    fn addresses_are_j_and_r_with_decimal_numbers() {
        assert_eq!((task_addr(12), agent_addr(3)), ("j12".into(), "r3".into()));
        assert_eq!(parse_task_addr("j12").unwrap(), 12);
        for bad in ["t12", "j0", "jx", "r1", "-1", ""] {
            assert!(parse_task_addr(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn errors_carry_a_stable_kind() {
        assert_eq!(Error::NotFound("x".into()).rpc().kind, "not_found");
        let c = Error::Conflict {
            kind: "children_pending",
            message: "m".into(),
            hint: String::new(),
        };
        assert_eq!(c.rpc().kind, "children_pending");
        assert!(matches!(
            sqlx::Error::RowNotFound.into(),
            Error::NotFound(_)
        ));
    }
}
