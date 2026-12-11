//! 方法表：`hello`、`server.status`、`server.stop`、`rpc.discover`，和 OpenRPC 文档。

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use serde_json::{Value, json};

use crate::config::Config;
use crate::methods;
use crate::model::{Error, parse_agent_addr};
use crate::paths::Paths;
use crate::plugin::Host;
use crate::plugin_proto::PROTOCOL;
use crate::rpc::{self, RpcError};
use crate::runtime::Core;
use crate::view::{AgentView, KindView};

pub mod types;

use types::{
    AgentClaimParams, AgentCreateParams, AgentKindsParams, AgentListParams, AgentStopParams,
    DiscoverParams, HelloParams, HelloResult, PluginStatus, StatusParams, StatusResult, StopParams,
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
    "agent.create" => agent_create, AgentCreateParams => AgentView, "建一个 Agent：插件拉起实例，账本记下映射。", errors ["invalid_params", "not_found", "unavailable"];
    "agent.list" => agent_list, AgentListParams => Vec<AgentView>, "自己范围里的 Agent；操作者看整本账。", errors ["invalid_params", "unavailable"];
    "agent.kinds" => agent_kinds, AgentKindsParams => Vec<KindView>, "现在能建的种类。", errors ["invalid_params", "unavailable"];
    "agent.stop" => agent_stop, AgentStopParams => AgentView, "让插件停掉一个实例，账本记成 gone。", errors ["invalid_params", "not_found", "unavailable", "gone"];
    "agent.claim" => agent_claim, AgentClaimParams => AgentView, "把一个 Agent 的映射换到调用方现在的终端。", errors ["invalid_params", "not_found", "unavailable", "gone", "not_claimable"];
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
                "agent.claim"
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
    }
}
