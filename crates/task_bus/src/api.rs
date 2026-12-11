//! 方法表：`hello`、`server.status`、`server.stop`、`rpc.discover`，和 OpenRPC 文档。

use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::time::Instant;

use serde_json::{Value, json};

use crate::config::Config;
use crate::methods;
use crate::paths::Paths;
use crate::plugin::Host;
use crate::plugin_proto::PROTOCOL;
use crate::rpc::{self, RpcError};

pub mod types;

use types::{
    DiscoverParams, HelloParams, HelloResult, PluginStatus, StatusParams, StatusResult, StopParams,
};

/// 调用方上下文：一条方法调用能碰到的东西。
pub struct Call<'a> {
    pub paths: &'a Paths,
    pub config: &'a Config,
    pub plugins: &'a Host,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_four_methods_are_the_server_ones() {
        assert_eq!(
            METHOD_NAMES,
            &["hello", "server.status", "server.stop", "rpc.discover"]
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
            names,
            ["hello", "server.status", "server.stop", "rpc.discover"]
        );
        assert_eq!(
            doc["components"]["schemas"]["HelloResult"]["type"],
            "object"
        );
        assert!(doc["components"]["schemas"]["StatusResult"]["properties"]["plugins"].is_object());
    }
}
