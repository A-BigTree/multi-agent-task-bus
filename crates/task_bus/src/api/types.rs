//! 方法表里进出的类型。参数结构都嵌着 [`CallerEnv`]：客户端握手后把身份变量
//! 的取值填进 `caller`，随请求带上；这个字段只在线上有，schema 和 CLI 里都
//! 不出现。

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
