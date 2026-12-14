//! herdr 插件自己的设置解析：hello 握手带来的 `config` 对象。
//!
//! 插件不读总线的配置文件，它的设置就这一份，和别的插件的互不相干。
//! 不认识的键一律忽略。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::proto::Failure;

/// 一种能拉起的 Agent：给人看的摘要，加上拉起它的命令。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kind {
    /// 给人看的摘要，总线原样展示。
    #[serde(default)]
    pub summary: String,
    /// 拉起这种 Agent 的命令，没写就当没有（这种种类成不了）。
    #[serde(default)]
    pub command: Vec<String>,
}

/// herdr 插件的设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// herdr 运行时的命令行入口，缺省 `hc`。
    #[serde(default = "default_hc")]
    pub hc: String,
    /// 这个插件能提供的种类，键是种类名。
    #[serde(default)]
    pub agent: BTreeMap<String, Kind>,
    /// 每个方法要透传给运行时的额外参数，键是方法名。
    #[serde(default)]
    pub params: BTreeMap<String, Vec<String>>,
    /// 拉起之后等 Agent 就绪的秒数，缺省 30。
    #[serde(default = "default_ready_timeout")]
    pub ready_timeout: u64,
}

fn default_hc() -> String {
    "hc".to_owned()
}

fn default_ready_timeout() -> u64 {
    30
}

impl Settings {
    /// 从 hello 带来的 `config` 里解出设置。`hc` 是空的、或者有种类
    /// 没有 `command`，都算 `invalid_config`；不认识的键忽略。
    pub fn parse(config: &Value) -> Result<Settings, Failure> {
        let settings: Settings = serde_json::from_value(config.clone()).map_err(|error| {
            Failure::new(
                "invalid_config",
                format!("设置解不出来：{error}"),
                "检查总线配置里 herdr 插件那一段的形状",
            )
        })?;
        if settings.hc.is_empty() {
            return Err(Failure::new(
                "invalid_config",
                "hc 不能是空串",
                "在设置里给出 herdr 运行时的命令行入口",
            ));
        }
        for (name, kind) in &settings.agent {
            if kind.command.is_empty() {
                return Err(Failure::new(
                    "invalid_config",
                    format!("种类 {name} 没有 command"),
                    format!("在 agent.{name} 里补上拉起它的命令"),
                ));
            }
        }
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn settings_have_defaults_and_refuse_a_kind_without_a_command() {
        let s = Settings::parse(&json!({})).unwrap();
        assert_eq!((s.hc.as_str(), s.ready_timeout), ("hc", 30));
        assert_eq!(
            Settings::parse(&json!({"hc":"hc","agent":{"echo":{"summary":"x"}}}))
                .unwrap_err()
                .kind,
            "invalid_config"
        );
        assert_eq!(
            Settings::parse(&json!({"hc":""})).unwrap_err().kind,
            "invalid_config"
        );
    }
}
