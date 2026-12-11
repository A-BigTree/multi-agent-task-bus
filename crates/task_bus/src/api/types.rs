//! 方法表里进出的类型。参数结构都嵌着 [`CallerEnv`]：客户端握手后把身份变量
//! 的取值填进 `caller`，随请求带上；这个字段只在线上有，schema 和 CLI 里都
//! 不出现。

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::TaskState;

/// 调用方的身份环境变量。schema 里跳过（`#[schemars(skip)]`），CLI 里也跳过
/// （`#[command(skip)]`），只有 serde 线上认识它。
#[derive(Debug, Default, Clone, Deserialize, JsonSchema, clap::Args)]
pub struct CallerEnv {
    /// 身份变量和取值。
    #[serde(default)]
    #[schemars(skip)]
    #[arg(skip)]
    pub caller: BTreeMap<String, String>,
}

/// `hello` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct HelloParams {
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `hello` 的回答。客户端也要把它读回来，所以两个方向都派生。
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct HelloResult {
    pub protocol: u32,
    pub version: String,
    /// 插件声明要看的身份变量，调用方从自己环境里读出来随请求带回。
    pub identity_env: Vec<String>,
    /// 总线认的方法名。
    pub methods: Vec<String>,
}

/// `server.status` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct StatusParams {
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `server.status` 的回答。
#[derive(Debug, Serialize, JsonSchema)]
pub struct StatusResult {
    /// 常驻进程的 pid。
    pub pid: u32,
    /// 常驻进程跑了多久，毫秒。
    pub uptime_ms: u64,
    /// 总线的版本。
    pub version: String,
    /// 各插件现在的处境。
    pub plugins: Vec<PluginStatus>,
}

/// 一个插件现在的处境。
#[derive(Debug, Serialize, JsonSchema)]
pub struct PluginStatus {
    pub name: String,
    pub state: String,
}

/// `server.stop` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct StopParams {
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `rpc.discover` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct DiscoverParams {
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `agent.create` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct AgentCreateParams {
    /// 要建的种类，`bus agent kinds` 里列的。
    pub kind: String,
    /// 工作目录，必须给。
    #[arg(long)]
    pub cwd: String,
    /// 给人看的名字，缺省用种类名。
    #[arg(long)]
    pub name: Option<String>,
    /// 用哪个插件；缺省先在调用方所在运行时的插件里找。
    #[arg(long)]
    pub plugin: Option<String>,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `agent.list` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct AgentListParams {
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `agent.kinds` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct AgentKindsParams {
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `agent.stop` 的参数：`id` 是 `r1` 这样的地址。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct AgentStopParams {
    /// 要停的 Agent，`r1` 这样的地址。
    pub id: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `agent.claim` 的参数：`id` 是 `r1` 这样的地址。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct AgentClaimParams {
    /// 要认领的 Agent，`r1` 这样的地址。
    pub id: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.add` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskAddParams {
    /// 一句话标题。
    pub title: String,
    /// 给 Agent 看的简述。
    #[arg(long)]
    pub summary: String,
    /// 全文从哪个文件读，`-` 是标准输入。命令行把它读好了放进
    /// `description` 送上，线上和 schema 里都不带。
    #[arg(long = "description-file")]
    #[schemars(skip)]
    pub description_file: Option<String>,
    /// 建在哪个任务之下，`j1` 这样的地址。
    #[arg(long)]
    pub under: Option<String>,
    /// 要先完成的前置任务，可以给多条。
    #[arg(long = "after")]
    #[serde(default)]
    pub after: Vec<String>,
    /// 建好就派给这个 Agent，`r2` 这样的地址。
    #[arg(long)]
    pub to: Option<String>,
    /// 任务的全文。命令行从 `--description-file` 读进来送上；
    /// 直接调方法的把文字放这里。
    #[arg(skip)]
    pub description: Option<String>,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.dispatch` 的参数：`id` 是 `j1`、`to` 是 `r2` 这样的地址。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskDispatchParams {
    /// 要派的任务，`j1` 这样的地址。
    pub id: String,
    /// 派给哪个 Agent，`r2` 这样的地址。
    #[arg(long)]
    pub to: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.cancel` 的参数：`id` 是 `j1` 这样的地址。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskCancelParams {
    /// 要取消的任务，`j1` 这样的地址。
    pub id: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.list` 的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskListParams {
    /// 只列这个任务的子树，`j1` 这样的地址。
    #[arg(long)]
    pub under: Option<String>,
    /// 连已经结束的也列上。
    #[arg(long)]
    pub all: bool,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.get` 的参数：`id` 是 `j1` 这样的地址。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskGetParams {
    /// 要看的任务，`j1` 这样的地址。
    pub id: String,
    /// 连全文一起给。
    #[arg(long)]
    pub description: bool,
    /// 连状态流转记录一起给。
    #[arg(long)]
    pub events: bool,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.next` 的参数：领的是调用方自己的活，没有别的参数。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskNextParams {
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// 申报的目标状态：还在干、卡住了、做完了、做不成。
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum ReportState {
    /// 领了在干，或者卡过之后接着干。
    #[default]
    Running,
    /// 卡住了，`--note` 的问题落成一条附注，主控好搭手。
    Blocked,
    /// 做完了，结果随 `--result` 或 `--result-file` 给。
    Done,
    /// 做不成，原因随结果一起给。
    Failed,
}

impl From<ReportState> for TaskState {
    fn from(state: ReportState) -> TaskState {
        match state {
            ReportState::Running => TaskState::Running,
            ReportState::Blocked => TaskState::Blocked,
            ReportState::Done => TaskState::Done,
            ReportState::Failed => TaskState::Failed,
        }
    }
}

/// `task.report` 的参数：`task` 是 `j1` 这样的地址。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskReportParams {
    /// 要申报的任务，`j1` 这样的地址。
    pub task: String,
    /// 申报成什么状态。
    pub state: ReportState,
    /// 阻塞时的问题，写成任务的附注。
    #[arg(long)]
    pub note: Option<String>,
    /// 结束时的结果文字。命令行从 `--result-file` 读进来送上；
    /// 直接调方法的把文字放这里。
    #[arg(long)]
    pub result: Option<String>,
    /// 结果从哪个文件读，`-` 是标准输入。命令行把它读好了放进
    /// `result` 送上，线上和 schema 里都不带。
    #[arg(long = "result-file")]
    #[schemars(skip)]
    pub result_file: Option<String>,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.note` 的参数：`id` 是 `j1` 这样的地址。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskNoteParams {
    /// 要写附注的任务，`j1` 这样的地址。
    pub id: String,
    /// 附注的正文。
    pub text: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.notes` 的参数：`id` 是 `j1` 这样的地址。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskNotesParams {
    /// 要看附注的任务，`j1` 这样的地址。
    pub id: String,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}

/// `task.wait` 的参数：等范围内的任务出现需要调用方处理的事。
#[derive(Debug, Default, Deserialize, JsonSchema, clap::Args)]
pub struct TaskWaitParams {
    /// 只等点名的这几条，`j1` 这样的地址；给了就不管 `--under`。
    #[serde(default)]
    pub tasks: Vec<String>,
    /// 只等这个任务的子树（不含它自己），`j1` 这样的地址。
    #[arg(long)]
    pub under: Option<String>,
    /// 最多等多少秒；不给就读配置（缺省 180）。
    #[arg(long)]
    pub timeout: Option<f64>,
    #[serde(flatten)]
    #[command(flatten)]
    pub caller: CallerEnv,
}
