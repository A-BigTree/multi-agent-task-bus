//! 插件协议的第二实现：`tbus-plugin-herdr` 和总线在线上交换的消息类型，
//! 一行一条 JSON 的编解码。
//!
//! 形状和核心 crate 的 [`plugin_proto`] 声明一致，但两边互不依赖：这里是
//! 插件侧自己的声明，只用得上「总线到插件的请求」和「插件发出去的回复、
//! 通知」两类。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 协议版本。握手里插件报的就是这个数，总线认不认由总线判断。
pub const PROTOCOL: u32 = 1;

/// 插件自报的名字，也是它在总线配置里的配置段名。
pub const RUNTIME: &str = "herdr-core";

/// 运行时里的 ID 所在的环境变量，握手的 `detect` 里报给总线。
pub const ID_ENV: &str = "HC_TERMINAL_ID";

/// 回复里的 `error` 对象：`kind` 是插件定的短词，`message` 是给人看的
/// 一句话，`hint` 是下一步可以试的命令。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Failure {
    pub kind: String,
    pub message: String,
    #[serde(default)]
    pub hint: String,
}

impl Failure {
    /// 起一个错误：`kind` 是短词，消息和提示都是给人看的。
    pub fn new(kind: &str, message: impl Into<String>, hint: impl Into<String>) -> Failure {
        Failure {
            kind: kind.to_owned(),
            message: message.into(),
            hint: hint.into(),
        }
    }
}

/// 总线到插件的请求。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// 插件对请求的回答：`ok` 和 `error` 恰好有一个，是 `None` 的那个
/// 不序列化——插件只发其中之一，不该输出 `null` 字段。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

/// 插件到总线的通知，没有 `id`，没有回答。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// `hello` 的参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloParams {
    pub protocol: u32,
    /// 总线自己的版本，只是给插件看的。
    pub bus: String,
    /// 插件在配置里的名字。
    pub plugin: String,
    /// 总线的根目录。
    pub root: String,
    /// 这个插件自己的设置。
    #[serde(default)]
    pub config: Value,
}

/// `hello` 的回答。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloOk {
    pub protocol: u32,
    /// 插件自报的名字，总线只记录不校验。
    #[serde(default)]
    pub plugin: String,
    /// 插件自报的版本。
    #[serde(default)]
    pub version: String,
    pub detect: Detect,
}

/// 插件声明的认领规则：`id_env` 是运行时里的 ID 所在的环境变量，
/// `env` 是认领时还要看的其他变量。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Detect {
    pub id_env: String,
    #[serde(default)]
    pub env: Vec<String>,
}

/// `identify` 的参数：调用方环境里 `detect` 声明的那几个变量的取值。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentifyParams {
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// `identify` 的回答。不是自己的终端就没有认领字段，
/// 所以每个字段都可以缺，认不认领看 [`IdentifyOk::runtime_id`] 是不是空的。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentifyOk {
    #[serde(default)]
    pub runtime_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cwd: String,
    /// 插件自己定义的扩展信息，总线不解读。
    #[serde(default)]
    pub extra: Value,
}

/// `start` 的参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartParams {
    pub instance: String,
    pub kind: String,
    pub name: String,
    pub cwd: String,
    /// 创建时给的参数，接在种类命令后面。
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// `start` 的回答。`extra` 是插件自己定义的扩展信息，总线不解读，
/// 不是 `null` 就原样记进 Agent 记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartOk {
    pub runtime_id: String,
    #[serde(default)]
    pub extra: Value,
}

/// `deliver` 的参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverParams {
    pub instance: String,
    pub runtime_id: String,
    pub text: String,
}

/// `stop` 的参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StopParams {
    pub instance: String,
    pub runtime_id: String,
}

/// `probe` 的参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeParams {
    pub instances: Vec<ProbeItem>,
}

/// `probe` 问的一个实例：`runtime_id` 可以没有，表示只有实例编号。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeItem {
    pub instance: String,
    pub runtime_id: Option<String>,
}

/// `probe` 的回答。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeOk {
    #[serde(default)]
    pub alive: Vec<Alive>,
    #[serde(default)]
    pub gone: Vec<String>,
}

/// `probe` 报的还活着的一个实例。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alive {
    pub instance: String,
    pub runtime_id: String,
}

/// `register` 的参数：种类表，新表整体替换旧表。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterParams {
    #[serde(default)]
    pub kinds: Vec<Kind>,
}

/// 插件能提供的一种 Agent：名字、给人看的摘要、拉起的命令。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kind {
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub command: Vec<String>,
}

/// `gone` 的参数：插件报告一个实例没了。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoneParams {
    pub instance: String,
    #[serde(default)]
    pub reason: String,
}

/// 把消息变成一行 JSON，不带换行。插件自己的类型都能序列化成功，
/// 失败只可能是程序写错了，当场 panic 才能早点暴露。
pub fn encode<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("插件自己的消息类型总能序列化")
}

/// 把一行文本解成总线到插件的请求。插件只收请求：带 `method` 的通知、
/// 带 `ok`/`error` 的回复出现在这边都算形状不对，调用方记一条日志丢掉。
pub fn decode(line: &str) -> Result<Request, Failure> {
    let value: Value = serde_json::from_str(line).map_err(|error| {
        Failure::new("invalid_request", format!("这行不是合法 JSON：{error}"), "")
    })?;
    let object = value
        .as_object()
        .ok_or_else(|| Failure::new("invalid_request", "消息得是 JSON 对象", ""))?;
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| Failure::new("invalid_request", "请求得带字符串的 method 字段", ""))?;
    let id = object
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| Failure::new("invalid_request", "请求得带非负整数的 id 字段", ""))?;
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    Ok(Request {
        id,
        method: method.to_owned(),
        params,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn the_protocol_document_includes_the_paper_check_for_both_hypothetical_plugins() {
        let doc = include_str!("../../../docs/references/plugin-protocol.md");
        let tail = doc
            .split("## 纸面检验")
            .nth(1)
            .expect("缺少「纸面检验」一节");
        for needle in [
            "本地命令",
            "Herdr Desktop",
            "identify",
            "start",
            "deliver",
            "stop",
            "probe",
            "register",
            "gone",
        ] {
            assert!(tail.contains(needle), "纸面检验缺少 {needle}");
        }
    }

    #[test]
    fn every_example_in_the_protocol_document_parses_with_this_implementation() {
        let doc = include_str!("../../../docs/references/plugin-protocol.md");
        let mut seen = BTreeSet::new();
        for line in doc.lines().filter(|l| l.starts_with('{')) {
            let value: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
            match decode(line) {
                Ok(req) => {
                    match req.method.as_str() {
                        "hello" => {
                            serde_json::from_value::<HelloParams>(req.params).unwrap();
                        }
                        "identify" => {
                            serde_json::from_value::<IdentifyParams>(req.params).unwrap();
                        }
                        "start" => {
                            serde_json::from_value::<StartParams>(req.params).unwrap();
                        }
                        "deliver" => {
                            serde_json::from_value::<DeliverParams>(req.params).unwrap();
                        }
                        "stop" => {
                            serde_json::from_value::<StopParams>(req.params).unwrap();
                        }
                        "probe" => {
                            serde_json::from_value::<ProbeParams>(req.params).unwrap();
                        }
                        other => panic!("文档里出现了这个插件不认识的请求 {other}"),
                    }
                    seen.insert(req.method);
                }
                // 回复和通知是这边发出去的：文档里的示例要能读回这边的类型。
                Err(_) if value.get("method").is_some() => {
                    let n: Notification = serde_json::from_value(value).unwrap();
                    assert!(matches!(n.method.as_str(), "register" | "gone"), "{line}");
                }
                Err(_) => {
                    let reply: Reply = serde_json::from_value(value).unwrap();
                    assert!(reply.ok.is_some() != reply.error.is_some(), "{line}");
                    match reply.id {
                        1 => {
                            serde_json::from_value::<HelloOk>(reply.ok.unwrap()).unwrap();
                        }
                        5 => {
                            serde_json::from_value::<IdentifyOk>(reply.ok.unwrap()).unwrap();
                        }
                        6 => {
                            serde_json::from_value::<ProbeOk>(reply.ok.unwrap()).unwrap();
                        }
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(
            seen,
            ["hello", "identify", "start", "deliver", "stop", "probe"]
                .map(String::from)
                .into()
        );
    }
}
