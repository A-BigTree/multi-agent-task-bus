//! 总线的 TOML 配置。

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::model::Error;

/// 任务多久没有上报就算静默的默认分钟数。
const DEFAULT_SILENT_TIMEOUT_MIN: u64 = 30;
/// 结果通知送达后，上级多久没取走就再通知一次的默认分钟数。
const DEFAULT_RENOTIFY_TIMEOUT_MIN: u64 = 5;

/// `[tbus]` 段：总线自己的设置。
#[derive(Debug, Default, Clone, Deserialize)]
pub struct BusConfig {
    /// 任务多久没有上报就提醒上级的默认分钟数，缺省 30；任务可以自己覆盖。
    silent_timeout: Option<u64>,
    /// 结果通知送达后，上级多久没取走就再通知一次的分钟数，缺省 5。
    renotify_timeout: Option<u64>,
}

/// `[plugin.<名字>]` 段：一个插件怎么拉起、带什么设置。
#[derive(Debug, Clone, Deserialize)]
pub struct PluginConfig {
    /// 拉起命令，可带参数。
    pub command: Vec<String>,
    /// 总线在握手之前就要认的 ID 环境变量；是总线自己读的，不交给插件。
    /// 还没握手的插件认人时用它顶上，握过手以插件 `hello` 报的为准。
    #[serde(default)]
    pub detect: Option<String>,
    /// 其余键原样留给插件。
    #[serde(flatten)]
    pub rest: BTreeMap<String, toml::Value>,
}

impl PluginConfig {
    /// 交给插件的设置：`rest` 转成 JSON；`command` 和 `detect` 是总线自己
    /// 读的，不在这里。
    pub fn settings_json(&self) -> Value {
        Value::Object(
            self.rest
                .iter()
                .map(|(key, value)| (key.clone(), to_json(value)))
                .collect(),
        )
    }
}

/// toml 值转成 JSON 值。datetime 没有对应的 JSON 形态，转成它原来的字符串，
/// 键留着不丢——插件可能还认识这个值。
fn to_json(value: &toml::Value) -> Value {
    match value {
        toml::Value::String(text) => Value::String(text.clone()),
        toml::Value::Integer(number) => Value::Number((*number).into()),
        toml::Value::Float(number) => {
            serde_json::Number::from_f64(*number).map_or(Value::Null, Value::Number)
        }
        toml::Value::Boolean(flag) => Value::Bool(*flag),
        toml::Value::Datetime(datetime) => Value::String(datetime.to_string()),
        toml::Value::Array(items) => Value::Array(items.iter().map(to_json).collect()),
        toml::Value::Table(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), to_json(item)))
                .collect(),
        ),
    }
}

/// 总线配置：`[tbus]` 一段，`[plugin.<名字>]` 每个插件一段。
#[derive(Debug, Default, Clone, Deserialize)]
pub struct Config {
    /// 总线自己的设置，没有就是默认。
    #[serde(default)]
    pub tbus: BusConfig,
    /// 各插件的段，名字是键。
    #[serde(default)]
    pub plugin: BTreeMap<String, PluginConfig>,
}

/// 配置里的分钟数换成毫秒；没配就用默认值。
fn minutes_ms(minutes: Option<u64>, default: u64) -> i64 {
    minutes.unwrap_or(default) as i64 * 60_000
}

impl Config {
    /// 读配置文件；文件不存在就是默认配置（没有插件、默认超时）。
    pub fn load(path: &Path) -> Result<Config, Error> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Config::default()),
            Err(error) => {
                return Err(Error::Io(format!(
                    "配置文件 {} 读不了：{error}",
                    path.display()
                )));
            }
        };
        Self::load_text(&text).map_err(|error| match error {
            Error::InvalidParams(message) => {
                Error::InvalidParams(format!("配置文件 {} 解析失败：{message}", path.display()))
            }
            other => other,
        })
    }

    /// 从文本解析配置。
    pub fn load_text(text: &str) -> Result<Config, Error> {
        toml::from_str(text).map_err(|error| Error::InvalidParams(error.to_string()))
    }

    /// 静默时限的默认值，毫秒。
    pub fn silent_default_ms(&self) -> i64 {
        minutes_ms(self.tbus.silent_timeout, DEFAULT_SILENT_TIMEOUT_MIN)
    }

    /// 结果通知的再通知间隔，毫秒。
    pub fn renotify_ms(&self) -> i64 {
        minutes_ms(self.tbus.renotify_timeout, DEFAULT_RENOTIFY_TIMEOUT_MIN)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;

    #[test]
    fn a_missing_config_file_means_no_plugins_and_the_default_timeout() {
        let c = Config::load(Path::new("/nonexistent/config.toml")).unwrap();
        assert!(c.plugin.is_empty());
        assert_eq!(
            (c.silent_default_ms(), c.renotify_ms()),
            (30 * 60_000, 5 * 60_000)
        );
    }

    #[test]
    fn each_plugin_section_keeps_its_own_settings() {
        let text = r#"
[tbus]
silent_timeout = 90
renotify_timeout = 2

[plugin.fake]
command = ["/bin/fake", "--mode", "ok"]
hc = "hc"

[plugin.fake.params]
start = ["--no-notify"]

[plugin.fake.agent.mf-glm]
command = ["mf"]
"#;
        let c = Config::load_text(text).unwrap();
        assert_eq!(
            (c.silent_default_ms(), c.renotify_ms()),
            (90 * 60_000, 2 * 60_000)
        );
        let p = &c.plugin["fake"];
        assert_eq!(p.command, ["/bin/fake", "--mode", "ok"]);
        assert_eq!(
            p.settings_json()["params"]["start"],
            serde_json::json!(["--no-notify"])
        );
        assert_eq!(
            p.settings_json()["agent"]["mf-glm"]["command"],
            serde_json::json!(["mf"])
        );
        assert!(
            p.settings_json().get("command").is_none(),
            "command 是总线自己读的，不交给插件"
        );
    }

    #[test]
    fn a_datetime_in_plugin_settings_stays_a_string() {
        let c =
            Config::load_text("[plugin.fake]\ncommand = [\"x\"]\nwhen = 2026-12-11T00:00:00Z\n")
                .unwrap();
        let p = &c.plugin["fake"];
        assert_eq!(
            p.settings_json()["when"],
            serde_json::json!("2026-12-11T00:00:00Z")
        );
    }

    #[test]
    fn a_plugin_without_a_command_is_a_config_error() {
        let e = Config::load_text("[plugin.fake]\nhc = \"hc\"\n").unwrap_err();
        assert!(matches!(e, Error::InvalidParams(_)));
    }

    #[test]
    fn detect_is_read_by_the_bus_and_not_handed_to_the_plugin() {
        let c = Config::load_text(
            "[plugin.fake]\ncommand = [\"x\"]\ndetect = \"HC_TERMINAL_ID\"\nkeep = 1\n",
        )
        .unwrap();
        assert_eq!(c.plugin["fake"].detect.as_deref(), Some("HC_TERMINAL_ID"));
        assert_eq!(c.plugin["fake"].settings_json(), json!({"keep": 1}));
    }
}
