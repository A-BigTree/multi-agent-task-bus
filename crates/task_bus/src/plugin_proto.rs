//! 插件协议的线上的类型，一行一条 JSON 的编解码。
//!
//! 这一层只认识消息：什么形状算请求、什么形状算回复、什么形状算通知，
//! 以及一行文本怎么变成消息。连接和进程不在这里，见 [`crate::plugin`]。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Error, Kind};

/// 协议版本。插件在握手里报的版本不是这个数，握手就算失败。
pub const PROTOCOL: u32 = 1;

/// 总线到插件的请求。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// 插件对请求的回答：`ok` 和 `error` 恰好有一个。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub id: u64,
    pub ok: Option<Value>,
    pub error: Option<PluginError>,
}

/// 插件到总线的通知，没有 `id`，没有回答。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// 一行文本解出来的东西。
#[derive(Debug)]
pub enum Wire {
    Request(Request),
    Reply(Reply),
    Notification(Notification),
}

/// 回复里的 `error` 对象：`kind` 是插件定的短词，`hint` 是下一步可以试的命令。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginError {
    pub kind: String,
    pub message: String,
    #[serde(default)]
    pub hint: String,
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
/// 所以每个字段都可以缺，认不认领看 [`IdentifyOk::claimed`]。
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

impl IdentifyOk {
    /// 是不是认领了：认领的话 `runtime_id` 不会是空的。
    pub fn claimed(&self) -> bool {
        !self.runtime_id.is_empty()
    }
}

/// `start` 的参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartParams {
    pub instance: String,
    pub kind: String,
    pub name: String,
    pub cwd: String,
    /// 创建时给的参数，插件接在种类命令后面。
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

/// `gone` 的参数：插件报告一个实例没了。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoneParams {
    pub instance: String,
    #[serde(default)]
    pub reason: String,
}

/// 把消息变成一行 JSON，不带换行。
pub fn encode<T: Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|error| Error::Io(format!("消息编码失败：{error}")))
}

/// 把一行文本解成消息。不认识的形状都算参数不合法，调用方丢掉就行。
pub fn decode_line(line: &str) -> Result<Wire, Error> {
    let value: Value = serde_json::from_str(line)
        .map_err(|error| Error::InvalidParams(format!("这行不是合法 JSON：{error}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| Error::InvalidParams("消息得是 JSON 对象".into()))?;
    if let Some(method) = object.get("method") {
        let method: String = serde_json::from_value(method.clone())
            .map_err(|error| Error::InvalidParams(format!("method 得是字符串：{error}")))?;
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        return match object.get("id") {
            Some(id) => {
                let id = id
                    .as_u64()
                    .ok_or_else(|| Error::InvalidParams("请求的 id 得是非负整数".into()))?;
                Ok(Wire::Request(Request { id, method, params }))
            }
            None => Ok(Wire::Notification(Notification { method, params })),
        };
    }
    if let Some(id) = object.get("id") {
        let _ = id
            .as_u64()
            .ok_or_else(|| Error::InvalidParams("回复的 id 得是非负整数".into()))?;
        let reply: Reply = serde_json::from_value(value)
            .map_err(|error| Error::InvalidParams(format!("回复的形状不对：{error}")))?;
        if reply.ok.is_some() == reply.error.is_some() {
            return Err(Error::InvalidParams(
                "回复要么带 ok 要么带 error，只能选一个".into(),
            ));
        }
        return Ok(Wire::Reply(reply));
    }
    Err(Error::InvalidParams("消息既没有 method 也没有 id".into()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_example_in_the_protocol_document_parses() {
        let doc = include_str!("../../../docs/references/plugin-protocol.md");
        let mut requests = BTreeSet::new();
        for line in doc.lines().filter(|l| l.starts_with('{')) {
            match decode_line(line).unwrap_or_else(|e| panic!("{line}: {e}")) {
                Wire::Request(r) => {
                    let p = r.params;
                    match r.method.as_str() {
                        "hello" => {
                            serde_json::from_value::<HelloParams>(p).unwrap();
                        }
                        "identify" => {
                            serde_json::from_value::<IdentifyParams>(p).unwrap();
                        }
                        "start" => {
                            serde_json::from_value::<StartParams>(p).unwrap();
                        }
                        "deliver" => {
                            serde_json::from_value::<DeliverParams>(p).unwrap();
                        }
                        "stop" => {
                            serde_json::from_value::<StopParams>(p).unwrap();
                        }
                        "probe" => {
                            serde_json::from_value::<ProbeParams>(p).unwrap();
                        }
                        other => panic!("文档里出现了未定义的请求 {other}"),
                    }
                    requests.insert(r.method);
                }
                Wire::Reply(r) => assert!(
                    r.ok.is_some() != r.error.is_some(),
                    "回复要么 ok 要么 error：{line}"
                ),
                Wire::Notification(n) => {
                    assert!(matches!(n.method.as_str(), "register" | "gone"), "{line}")
                }
            }
        }
        let want: BTreeSet<String> = ["hello", "identify", "start", "deliver", "stop", "probe"]
            .map(String::from)
            .into();
        assert_eq!(requests, want, "六种请求都要有示例");
    }
}
