//! JSON-RPC 2.0 信封：错误和退出码、参数解析、应答、方法表宏 `methods!` 和 OpenRPC 文档。

use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

/// 一次调用失败的方式。`kind` 是稳定的标识，调用方按它分流；
/// `hint` 是写给 Agent 的下一步建议。
#[derive(Debug, Clone)]
pub struct RpcError {
    /// JSON-RPC 错误码：协议层错误用规范预留的码，其余一律 `-32000`。
    pub code: i64,
    /// 稳定的错误种类，比如 `not_found`、`state_conflict`、`invalid_params`。
    pub kind: String,
    /// 给人看的一句话说明。
    pub message: String,
    /// 给 Agent 的下一步建议，没有就是空串。
    pub hint: String,
}

impl RpcError {
    /// 应用层错误，`code` 固定 `-32000`。
    pub fn new(kind: &str, message: impl Into<String>, hint: impl Into<String>) -> RpcError {
        RpcError {
            code: -32000,
            kind: kind.to_owned(),
            message: message.into(),
            hint: hint.into(),
        }
    }

    /// 协议层错误：`code` 用 JSON-RPC 2.0 预留的码，没有 `hint`。
    pub fn protocol(code: i64, kind: &str, message: impl Into<String>) -> RpcError {
        RpcError {
            code,
            kind: kind.to_owned(),
            message: message.into(),
            hint: String::new(),
        }
    }

    /// 请求不是合法的 JSON（`-32700`）。
    pub fn parse_error(message: impl Into<String>) -> RpcError {
        Self::protocol(-32700, "parse_error", message)
    }

    /// 请求不是合法的 JSON-RPC 请求对象（`-32600`）。
    pub fn invalid_request(message: impl Into<String>) -> RpcError {
        Self::protocol(-32600, "invalid_request", message)
    }

    /// 方法不存在（`-32601`）。
    pub fn unknown_method(message: impl Into<String>) -> RpcError {
        Self::protocol(-32601, "unknown_method", message)
    }

    /// 参数不合法定义的结构（`-32602`）。
    pub fn invalid_params(message: impl Into<String>) -> RpcError {
        Self::protocol(-32602, "invalid_params", message)
    }

    /// 服务端内部错误（`-32603`）。
    pub fn internal(message: impl Into<String>) -> RpcError {
        Self::protocol(-32603, "internal", message)
    }

    /// `kind` 对应的代表错误，用在 OpenRPC 文档的 `errors` 里：
    /// 协议层的 `kind` 带自己的码，消息就是 `kind` 本身。
    pub fn for_kind(kind: &str) -> RpcError {
        match kind {
            "parse_error" => Self::parse_error(kind),
            "invalid_request" => Self::invalid_request(kind),
            "unknown_method" => Self::unknown_method(kind),
            "invalid_params" => Self::invalid_params(kind),
            "internal" => Self::internal(kind),
            _ => Self::new(kind, kind, ""),
        }
    }

    /// `tbus` 的进程退出码，只由 `kind` 决定。
    pub fn exit_code(&self) -> i32 {
        match self.kind.as_str() {
            "usage" => 2,
            "not_found" => 3,
            "unavailable" => 5,
            "invalid_params" => 6,
            "state_conflict"
            | "children_pending"
            | "has_running_children"
            | "not_dispatchable"
            | "held"
            | "gone"
            | "not_open"
            | "prereqs_pending"
            | "ambiguous_runtime"
            | "not_claimable" => 9,
            _ => 1,
        }
    }

    /// 线上的错误对象：`{"code","message","data":{"kind","hint"}}`。
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "message": self.message,
            "data": {"kind": self.kind, "hint": self.hint},
        })
    }

    /// 从线上（或 `to_json` 的结果）读回错误对象；缺的字段当空值，不会 panic。
    pub fn from_json(error: &Value) -> RpcError {
        RpcError {
            code: error["code"].as_i64().unwrap_or_default(),
            message: error["message"].as_str().unwrap_or_default().to_owned(),
            kind: error["data"]["kind"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            hint: error["data"]["hint"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        }
    }
}

/// 把 `params` 解析成方法要的结构；`null` 当空对象，解析不了就是 `invalid_params`。
pub fn parse_params<P: DeserializeOwned>(params: Value) -> Result<P, RpcError> {
    let params = if params.is_null() { json!({}) } else { params };
    serde_json::from_value(params).map_err(|e| RpcError::invalid_params(e.to_string()))
}

/// JSON-RPC 2.0 应答：成功带 `result`，失败带 `error`。
pub fn response(id: Value, result: Result<Value, RpcError>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error.to_json()}),
    }
}

/// 把方法表和类型定义拼成 OpenRPC 文档。
/// schemars 生成的引用指向 `#/$defs/`，这里统一改指到 `#/components/schemas/`。
pub fn openrpc(methods: Vec<Value>, defs: Map<String, Value>, version: &str) -> Value {
    let mut doc = json!({
        "openrpc": "1.3.2",
        "info": {"title": "task-bus", "version": version},
        "methods": methods,
        "components": {"schemas": defs},
    });
    rewrite_refs(&mut doc);
    doc
}

/// 把文档里每一处 `#/$defs/` 开头的引用改写成指向 `#/components/schemas/`。
fn rewrite_refs(value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Some(name) = text.strip_prefix("#/$defs/") {
                *text = format!("#/components/schemas/{name}");
            }
        }
        Value::Array(items) => items.iter_mut().for_each(rewrite_refs),
        Value::Object(fields) => fields.values_mut().for_each(rewrite_refs),
        _ => {}
    }
}

/// 方法表。每一条是
/// `"方法名" => 处理函数, 参数类型 => 结果类型, "描述", errors ["可能出现的 kind", ...];`。
///
/// 第一段是上下文类型 `Ctx`，`dispatch` 原样把它传给每个处理函数：
/// `async fn 处理函数(ctx: Ctx, p: 参数类型) -> Result<结果类型, RpcError>`。
///
/// 展开出三样东西，定义在调用处：
/// - `METHOD_NAMES: &[&str]`
/// - `discover() -> (Vec<Value>, Map<String, Value>)`：OpenRPC 方法列表和它引用的类型定义
/// - `async fn dispatch(ctx, method, params) -> Result<Value, RpcError>`
///
/// 用之前先 `use task_bus::methods;`（crate 内是 `crate::methods`）。
#[macro_export]
macro_rules! methods {
    ($ctx:ty; $($method:literal => $handler:path, $params:ty => $result:ty, $description:literal, errors [$($kind:literal),* $(,)?]);* $(;)?) => {
        /// 方法名，顺序和声明一致。
        pub const METHOD_NAMES: &[&str] = &[$($method),*];

        /// OpenRPC 方法列表，以及它们引用的类型定义（键是类型名）。
        pub fn discover() -> (::std::vec::Vec<::serde_json::Value>, ::serde_json::Map<::std::string::String, ::serde_json::Value>) {
            let mut generator = ::schemars::SchemaGenerator::default();
            let methods = ::std::vec![
                $({
                    let params = generator.subschema_for::<$params>().to_value();
                    let result = generator.subschema_for::<$result>().to_value();
                    ::serde_json::json!({
                        "name": $method,
                        "description": $description,
                        "params": [{"name": "params", "schema": params, "required": true}],
                        "result": {"name": "result", "schema": result},
                        "errors": [$($crate::rpc::RpcError::for_kind($kind).to_json()),*],
                    })
                }),*
            ];
            (methods, generator.take_definitions(true))
        }

        /// 按方法名把调用交给处理函数；方法不存在时返回 `unknown_method`。
        pub async fn dispatch(ctx: $ctx, method: &str, params: ::serde_json::Value) -> Result<::serde_json::Value, $crate::rpc::RpcError> {
            match method {
                $($method => {
                    let params = $crate::rpc::parse_params::<$params>(params)?;
                    let result = $handler(ctx, params).await?;
                    ::serde_json::to_value(result)
                        .map_err(|e| $crate::rpc::RpcError::internal(e.to_string()))
                })*
                _ => Err($crate::rpc::RpcError::unknown_method(format!("no such method: {method}"))),
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    #[test]
    fn exit_codes_follow_the_error_kind() {
        for (kind, code) in [
            ("usage", 2),
            ("not_found", 3),
            ("unavailable", 5),
            ("invalid_params", 6),
            ("state_conflict", 9),
            ("children_pending", 9),
            ("held", 9),
            ("prereqs_pending", 9),
            ("internal", 1),
            ("other", 1),
        ] {
            assert_eq!(RpcError::new(kind, "m", "").exit_code(), code, "{kind}");
        }
    }

    #[test]
    fn a_reply_carries_the_error_kind_and_hint() {
        let reply = response(
            json!(7),
            Err(RpcError::new(
                "not_found",
                "no task j9",
                "see `tbus task ls`",
            )),
        );
        assert_eq!(
            reply,
            json!({"jsonrpc":"2.0","id":7,
            "error":{"code":-32000,"message":"no task j9","data":{"kind":"not_found","hint":"see `tbus task ls`"}}})
        );
        assert_eq!(
            RpcError::from_json(&reply["error"]).hint,
            "see `tbus task ls`"
        );
    }

    #[test]
    fn null_params_are_an_empty_object() {
        assert_eq!(
            parse_params::<BTreeMap<String, String>>(Value::Null).unwrap(),
            BTreeMap::new()
        );
        assert_eq!(
            parse_params::<BTreeMap<String, String>>(json!("x"))
                .unwrap_err()
                .kind,
            "invalid_params"
        );
    }

    #[derive(Deserialize, JsonSchema)]
    struct Ping {
        n: u32,
    }
    #[derive(Serialize, JsonSchema)]
    struct Pong {
        n: u32,
    }
    async fn ping(_: &(), p: Ping) -> Result<Pong, RpcError> {
        Ok(Pong { n: p.n })
    }
    methods! { &();
        "ping" => ping, Ping => Pong, "回声", errors ["invalid_params"];
    }

    #[tokio::test]
    async fn the_method_table_dispatches_and_lists_itself() {
        assert_eq!(METHOD_NAMES, &["ping"]);
        assert_eq!(
            dispatch(&(), "ping", json!({"n": 3})).await.unwrap(),
            json!({"n":3})
        );
        assert_eq!(
            dispatch(&(), "nope", json!({})).await.unwrap_err().kind,
            "unknown_method"
        );
        let (methods, defs) = discover();
        assert_eq!(methods[0]["name"], "ping");
        assert_eq!(defs["Ping"]["type"], "object");
    }
}
