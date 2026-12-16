//! 方法表：`hello`、`server.status`、`server.stop`、`rpc.discover`，和 OpenRPC 文档。

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use serde_json::{Value, json};

use crate::config::Config;
use crate::methods;
use crate::model::{Error, TaskState, parse_agent_addr, parse_task_addr};

/// 分钟换成毫秒；给了就得是正数。
fn minutes_to_ms(minutes: Option<i64>) -> Result<Option<i64>, RpcError> {
    minutes
        .map(|m| {
            if m <= 0 {
                Err(RpcError::invalid_params(format!(
                    "静默时限得是正的分钟数，收到 {m}"
                )))
            } else {
                Ok(m * 60_000)
            }
        })
        .transpose()
}
use crate::paths::Paths;
use crate::plugin::Host;
use crate::plugin_proto::PROTOCOL;
use crate::rpc::{self, RpcError};
use crate::runtime::Core;
use crate::view::{AgentView, KindView, NoteView, ReqView, TaskDetailView, TaskView};

pub mod types;

use types::{
    AgentClaimParams, AgentCreateParams, AgentKindsParams, AgentListParams, AgentStopParams,
    DiscoverParams, HelloParams, HelloResult, PluginStatus, ReqInitParams, ReqInitResult,
    ReqListParams, StatusParams, StatusResult, StopParams, TaskAddParams, TaskCancelParams,
    TaskDispatchParams, TaskGetParams, TaskListParams, TaskNextParams, TaskNoteParams,
    TaskNotesParams, TaskReportParams,
};

/// 调用方上下文：一条方法调用能碰到的东西。
pub struct Call<'a> {
    pub paths: &'a Paths,
    pub config: &'a Config,
    pub plugins: &'a Host,
    /// 常驻进程的核心；任务 10 起的方法都从它走。
    pub core: &'a Arc<Core>,
}

/// 常驻进程自己的启动时刻，`server.status` 报运行时长用；只有 serve 会记。
static STARTED_AT: OnceLock<Instant> = OnceLock::new();

/// 常驻进程记下启动时刻。
pub(crate) fn mark_started() {
    let _ = STARTED_AT.set(Instant::now());
}

/// `hello`：协议版本、插件声明要看的身份变量、总线认的方法名。
async fn hello(call: &Call<'_>, _: HelloParams) -> Result<HelloResult, RpcError> {
    let mut identity_env = BTreeSet::new();
    for (_, detect) in call.plugins.identity_vars() {
        identity_env.insert(detect.id_env);
        identity_env.extend(detect.env);
    }
    Ok(HelloResult {
        protocol: PROTOCOL,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        identity_env: identity_env.into_iter().collect(),
        methods: METHOD_NAMES.iter().map(|name| (*name).to_owned()).collect(),
    })
}

/// `server.status`：常驻进程和各插件的状态。
async fn status(call: &Call<'_>, _: StatusParams) -> Result<StatusResult, RpcError> {
    let plugins = call
        .config
        .plugin
        .keys()
        .map(|name| PluginStatus {
            name: name.clone(),
            state: call.plugins.state(name).label().to_owned(),
        })
        .collect();
    Ok(StatusResult {
        pid: std::process::id(),
        uptime_ms: STARTED_AT
            .get()
            .map_or(0, |started| started.elapsed().as_millis() as u64),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        plugins,
    })
}

/// `server.stop`：回个确认。收摊本身由连接层做——回完这条，常驻进程就退。
async fn stop(_: &Call<'_>, _: StopParams) -> Result<Value, RpcError> {
    Ok(json!({"stopped": true}))
}

/// `rpc.discover`：整份 OpenRPC 文档。
async fn document(_: &Call<'_>, _: DiscoverParams) -> Result<Value, RpcError> {
    Ok(openrpc())
}

/// `agent.create`：认人，建 Agent。
async fn agent_create(call: &Call<'_>, p: AgentCreateParams) -> Result<AgentView, RpcError> {
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.agent_create(by, &p).await.map_err(Error::rpc)
}

/// `agent.list`：认人，列范围里的 Agent。
async fn agent_list(call: &Call<'_>, p: AgentListParams) -> Result<Vec<AgentView>, RpcError> {
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.agent_list(by).await.map_err(Error::rpc)
}

/// `agent.kinds`：认人，列能建的种类。
async fn agent_kinds(call: &Call<'_>, p: AgentKindsParams) -> Result<Vec<KindView>, RpcError> {
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.agent_kinds(by).await.map_err(Error::rpc)
}

/// `agent.stop`：认人，停掉一个实例。地址先验，免得认了人又用不上。
async fn agent_stop(call: &Call<'_>, p: AgentStopParams) -> Result<AgentView, RpcError> {
    let id = parse_agent_addr(&p.id).map_err(Error::rpc)?;
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.agent_stop(by, id).await.map_err(Error::rpc)
}

/// `agent.claim`：认人，把一个 Agent 认领到这个终端。
async fn agent_claim(call: &Call<'_>, p: AgentClaimParams) -> Result<AgentView, RpcError> {
    let id = parse_agent_addr(&p.id).map_err(Error::rpc)?;
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.agent_claim(by, id).await.map_err(Error::rpc)
}

/// `task.add`：认人，建一条任务；带 `to` 的建好就派出去。
async fn task_add(call: &Call<'_>, p: TaskAddParams) -> Result<TaskView, RpcError> {
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.task_add(by, &p).await.map_err(Error::rpc)
}

/// `task.dispatch`：认人，把任务派给一个 Agent。地址先验，免得认了人又用不上。
async fn task_dispatch(call: &Call<'_>, p: TaskDispatchParams) -> Result<TaskView, RpcError> {
    let id = parse_task_addr(&p.id).map_err(Error::rpc)?;
    let to = parse_agent_addr(&p.to).map_err(Error::rpc)?;
    let silent = minutes_to_ms(p.silent_timeout)?;
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core
        .task_dispatch(by, id, to, silent)
        .await
        .map_err(Error::rpc)
}

/// `task.cancel`：认人，取消一条任务（连同没结束的后代）。地址先验。
async fn task_cancel(call: &Call<'_>, p: TaskCancelParams) -> Result<TaskView, RpcError> {
    let id = parse_task_addr(&p.id).map_err(Error::rpc)?;
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.task_cancel(by, id).await.map_err(Error::rpc)
}

/// `task.list`：认人，列范围内的任务。
async fn task_list(call: &Call<'_>, p: TaskListParams) -> Result<Vec<TaskView>, RpcError> {
    let under = p
        .under
        .as_deref()
        .map(parse_task_addr)
        .transpose()
        .map_err(Error::rpc)?;
    let req = p
        .req
        .as_deref()
        .map(parse_task_addr)
        .transpose()
        .map_err(Error::rpc)?;
    let assignee = p
        .assignee
        .as_deref()
        .map(parse_agent_addr)
        .transpose()
        .map_err(Error::rpc)?;
    let states = p
        .states
        .iter()
        .map(|s| s.parse::<TaskState>().map_err(Error::rpc))
        .collect::<Result<Vec<_>, _>>()?;
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core
        .task_list(by, under, p.all, req, &states, assignee)
        .await
        .map_err(Error::rpc)
}

/// `task.get`：认人，看一条任务的详情。地址先验。
async fn task_get(call: &Call<'_>, p: TaskGetParams) -> Result<TaskDetailView, RpcError> {
    let id = parse_task_addr(&p.id).map_err(Error::rpc)?;
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core
        .task_get(by, id, p.description, p.events)
        .await
        .map_err(Error::rpc)
}

/// `task.next`：认人，领取派给调用方的下一条任务。
async fn task_next(call: &Call<'_>, p: TaskNextParams) -> Result<Option<TaskDetailView>, RpcError> {
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.task_next(by).await.map_err(Error::rpc)
}

/// `task.report`：认人，申报一条任务的进度。地址先验。
async fn task_report(call: &Call<'_>, p: TaskReportParams) -> Result<TaskDetailView, RpcError> {
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.task_report(by, &p).await.map_err(Error::rpc)
}

/// `task.note`：认人，在一条任务上写附注。地址先验。
async fn task_note(call: &Call<'_>, p: TaskNoteParams) -> Result<TaskDetailView, RpcError> {
    let id = parse_task_addr(&p.id).map_err(Error::rpc)?;
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core
        .task_note(by, id, &p.text)
        .await
        .map_err(Error::rpc)
}

/// `task.notes`：认人，看一条任务的附注。地址先验。
async fn task_notes(call: &Call<'_>, p: TaskNotesParams) -> Result<Vec<NoteView>, RpcError> {
    let id = parse_task_addr(&p.id).map_err(Error::rpc)?;
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.task_notes(by, id).await.map_err(Error::rpc)
}

/// `req.init`：认人，建一条需求并指定它的调度 Agent。
async fn req_init(call: &Call<'_>, p: ReqInitParams) -> Result<ReqInitResult, RpcError> {
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.req_init(by, &p).await.map_err(Error::rpc)
}

/// `req.list`：认人，列范围内的需求。
async fn req_list(call: &Call<'_>, p: ReqListParams) -> Result<Vec<ReqView>, RpcError> {
    let by = call
        .core
        .identify(&p.caller.caller)
        .await
        .map_err(Error::rpc)?;
    call.core.req_list(by).await.map_err(Error::rpc)
}

/// 总线的 OpenRPC 文档。
pub fn openrpc() -> Value {
    let (methods, defs) = discover();
    rpc::openrpc(methods, defs, env!("CARGO_PKG_VERSION"))
}

methods! { &Call<'_>;
    "hello" => hello, HelloParams => HelloResult, "和总线握手：协议版本、要看的身份变量、可用方法。", errors [];
    "server.status" => status, StatusParams => StatusResult, "看常驻进程和各插件的状态。", errors [];
    "server.stop" => stop, StopParams => Value, "让常驻进程回完这条就退出。", errors [];
    "rpc.discover" => document, DiscoverParams => Value, "整份 OpenRPC 文档。", errors [];
    "agent.create" => agent_create, AgentCreateParams => AgentView, "建一个 Agent：插件拉起实例，账本记下映射。", errors ["invalid_params", "not_found", "unavailable", "gone"];
    "agent.list" => agent_list, AgentListParams => Vec<AgentView>, "自己范围里的 Agent；操作者看整本账。", errors ["invalid_params", "unavailable"];
    "agent.kinds" => agent_kinds, AgentKindsParams => Vec<KindView>, "现在能建的种类。", errors ["invalid_params", "unavailable"];
    "agent.stop" => agent_stop, AgentStopParams => AgentView, "让插件停掉一个实例，账本记成 gone。", errors ["invalid_params", "not_found", "unavailable", "gone"];
    "agent.claim" => agent_claim, AgentClaimParams => AgentView, "把一个 Agent 的映射换到调用方现在的终端。", errors ["invalid_params", "not_found", "unavailable", "gone", "not_claimable"];
    "req.init" => req_init, ReqInitParams => ReqInitResult, "建一条需求并指定它的调度 Agent：self 是调用方自己，r<n> 是已有的 Agent，种类名是新拉一个。", errors ["invalid_params", "not_found", "unavailable", "gone", "usage", "not_dispatchable"];
    "req.list" => req_list, ReqListParams => Vec<ReqView>, "范围内的需求，每条带全部后代按状态的计数。", errors ["invalid_params", "unavailable"];
    "task.add" => task_add, TaskAddParams => TaskView, "建一条任务：标题、简述，可选全文、父任务、前置、静默时限；带 to 的建好就派。", errors ["invalid_params", "not_found", "unavailable", "not_dispatchable"];
    "task.dispatch" => task_dispatch, TaskDispatchParams => TaskView, "把任务派给一个 Agent：通知送过去，它领取之后开始干；可以顺便指定静默时限。", errors ["invalid_params", "not_found", "unavailable", "not_dispatchable", "gone"];
    "task.cancel" => task_cancel, TaskCancelParams => TaskView, "取消一条还没被领取的任务，没结束的后代一起取消。", errors ["invalid_params", "not_found", "unavailable", "not_dispatchable", "held", "has_running_children"];
    "task.list" => task_list, TaskListParams => Vec<TaskView>, "自己范围里的任务，默认只列没结束的；可以按所属需求、状态、执行方筛选。", errors ["invalid_params", "not_found", "unavailable"];
    "task.get" => task_get, TaskGetParams => TaskDetailView, "一条任务的详情：状态、前置、附注，可选全文和流转记录。", errors ["invalid_params", "not_found", "unavailable"];
    "task.next" => task_next, TaskNextParams => Option<TaskDetailView>, "领取派给自己的下一条任务：转进行中，回详情、全文和附注；没有就回空。", errors ["unavailable", "usage"];
    "task.report" => task_report, TaskReportParams => TaskDetailView, "申报进度：running、blocked（问题落成附注）、done、failed（带结果）。", errors ["invalid_params", "not_found", "unavailable", "not_open", "children_pending"];
    "task.note" => task_note, TaskNoteParams => TaskDetailView, "在任务上写一条附注：经手人、持有者、上级、操作者都行。", errors ["invalid_params", "not_found", "unavailable"];
    "task.notes" => task_notes, TaskNotesParams => Vec<NoteView>, "一条任务的附注，按先后排。", errors ["invalid_params", "not_found", "unavailable"];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_four_methods_are_the_server_ones() {
        assert_eq!(
            &METHOD_NAMES[..4],
            &["hello", "server.status", "server.stop", "rpc.discover"]
        );
        assert_eq!(
            &METHOD_NAMES[4..],
            &[
                "agent.create",
                "agent.list",
                "agent.kinds",
                "agent.stop",
                "agent.claim",
                "req.init",
                "req.list",
                "task.add",
                "task.dispatch",
                "task.cancel",
                "task.list",
                "task.get",
                "task.next",
                "task.report",
                "task.note",
                "task.notes"
            ]
        );
    }

    #[test]
    fn the_openrpc_document_lists_the_methods_and_their_schemas() {
        let doc = openrpc();
        assert_eq!(doc["openrpc"], "1.3.2");
        let names: Vec<_> = doc["methods"]
            .as_array()
            .unwrap()
            .iter()
            .map(|method| method["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            &names[..4],
            ["hello", "server.status", "server.stop", "rpc.discover"]
        );
        for name in [
            "agent.create",
            "agent.list",
            "agent.kinds",
            "agent.stop",
            "agent.claim",
            "req.init",
            "req.list",
            "task.add",
            "task.dispatch",
            "task.cancel",
            "task.list",
            "task.get",
            "task.next",
            "task.report",
            "task.note",
            "task.notes",
        ] {
            assert!(names.contains(&name), "{name} 不在文档里");
        }
        assert_eq!(
            doc["components"]["schemas"]["HelloResult"]["type"],
            "object"
        );
        assert!(doc["components"]["schemas"]["StatusResult"]["properties"]["plugins"].is_object());
        assert!(doc["components"]["schemas"]["AgentView"]["properties"]["busy"].is_object());
        assert!(doc["components"]["schemas"]["KindView"]["properties"]["command"].is_object());
        assert!(doc["components"]["schemas"]["TaskView"]["properties"]["delivered"].is_object());
        assert!(
            doc["components"]["schemas"]["TaskDetailView"]["properties"]["blocked_by"].is_object()
        );
        assert!(doc["components"]["schemas"]["ReqView"]["properties"]["counts"].is_object());
        assert!(
            doc["components"]["schemas"]["ReqInitResult"]["properties"]["scheduler"].is_object()
        );
    }
}
