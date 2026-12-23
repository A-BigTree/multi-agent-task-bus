//! herdr 终端记录的解析：`hc get` 的全量记录和 `hc ls` 的裁剪记录都
//! 解成 [`Record`]。herdr 加字段不用改这边——不认识的字段一律忽略。

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::proto::Failure;
use crate::settings::Kind;

/// 一条终端记录。`hc get` 给全量，`hc ls` 只给一小部分；除了终端号和
/// 状态，其他字段都可能缺。
#[derive(Debug, Clone, Deserialize)]
pub struct Record {
    /// 终端号，比如 `t7`。
    pub address: String,
    /// 终端的名字，我们起的时候就给消过毒的那个。
    #[serde(default)]
    pub name: Option<String>,
    /// 终端上的标签，`hc ls` 的裁剪记录没有。
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// 终端里跑着的命令，`hc ls` 的裁剪记录没有。
    #[serde(default)]
    pub argv: Vec<String>,
    /// 终端的工作目录。
    #[serde(default)]
    pub cwd: String,
    /// 生命周期状态：`live`、`finished`……
    pub state: String,
    /// 结束的原因，还活着就是 `None`。
    #[serde(default)]
    pub reason: Option<String>,
    /// 终端里前台程序的状态，字符串是 `hc ls` 裁剪的形状。
    #[serde(default)]
    pub status: Option<Status>,
    /// 派生这个终端的父终端号。
    #[serde(default)]
    pub parent: Option<String>,
    /// 终端当前前台程序的信息。
    #[serde(default)]
    pub foreground: Option<Foreground>,
}

/// 终端里前台程序的状态。两种形状都收：
/// - `hc get` 的对象：`{"state":"working","kind":"permission",…}`；
/// - `hc ls` 裁剪的字符串：`"working"`。
#[derive(Debug, Clone)]
pub struct Status {
    /// 状态词：`working`、`idle`、`blocked`……
    pub state: String,
    /// `blocked` 时是什么在拦：`permission`……
    pub kind: Option<String>,
}

impl<'de> Deserialize<'de> for Status {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Value::deserialize(deserializer)? {
            // `hc ls` 裁剪的字符串形状：只有状态词。
            Value::String(state) => Ok(Status { state, kind: None }),
            // `hc get` 的对象形状：逐字段取，缺的当没有。
            Value::Object(fields) => Ok(Status {
                state: fields
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                kind: fields
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }),
            _ => Err(serde::de::Error::custom("status 得是字符串或对象")),
        }
    }
}

/// 终端当前前台程序的信息，`hc ls` 的裁剪记录没有这一块。
#[derive(Debug, Clone, Deserialize)]
pub struct Foreground {
    /// 前台程序自己的工作目录，可能和终端的不一样。
    #[serde(default)]
    pub cwd: Option<String>,
}

impl Record {
    /// 终端还活着吗。
    pub fn live(&self) -> bool {
        self.state == "live"
    }

    /// 前台程序的状态词，就绪判定用：`working`、`idle`、`blocked`……
    pub fn word(&self) -> Option<&str> {
        self.status.as_ref().map(|status| status.state.as_str())
    }

    /// 该在的工作目录：前台程序有自己的目录就用它的，否则用终端的。
    pub fn workdir(&self) -> &str {
        self.foreground
            .as_ref()
            .and_then(|foreground| foreground.cwd.as_deref())
            .unwrap_or(&self.cwd)
    }

    /// 这个终端跑的是哪一种 Agent：它的 `argv` 和某个种类的 `command`
    /// 逐项相等、或者以它开头，就是那个种类。按名字升序找，取第一个
    /// 命中的；`command` 为空的种类不命中。
    pub fn kind_of<'a>(&self, kinds: &'a BTreeMap<String, Kind>) -> Option<&'a str> {
        kinds
            .iter()
            .find(|(_, kind)| {
                !kind.command.is_empty() && runs_the_command(&self.argv, &kind.command)
            })
            .map(|(name, _)| name.as_str())
    }
}

/// `argv` 和 `command` 逐项相等，或者 `argv` 以 `command` 开头。第一个词
/// 按文件名比：种类命令可能已经解析成绝对路径（插件按自己的 PATH 找的），
/// 而终端里记的 `argv` 可能是裸程序名，或反过来。
fn runs_the_command(argv: &[String], command: &[String]) -> bool {
    if argv.len() < command.len() {
        return false;
    }
    let same_program = |a: &str, b: &str| {
        a == b
            || std::path::Path::new(a)
                .file_name()
                .is_some_and(|name| std::path::Path::new(b).file_name() == Some(name))
    };
    let (Some(first), Some(program)) = (argv.first(), command.first()) else {
        return false;
    };
    same_program(first, program) && argv[1..command.len()] == command[1..]
}

/// 把一条 `hc` 给的 JSON 解成 [`Record`]。终端号或状态缺失、不是字符串
/// 都算 `hc_failed`；其余字段缺失用缺省，未知字段忽略。
pub fn parse_record(value: &Value) -> Result<Record, Failure> {
    serde_json::from_value(value.clone()).map_err(|error| {
        Failure::new(
            "hc_failed",
            format!("终端记录解不出来（终端号或状态缺失？）：{error}"),
            "确认 hc 的输出带了 --json",
        )
    })
}

/// 把 `hc ls --all --json` 的输出解成一串 [`Record`]。没有 `terminals`
/// 数组就算 `hc_failed`——真实的 `hc ls` 恒有这个键。
pub fn parse_list(value: &Value) -> Result<Vec<Record>, Failure> {
    let terminals = value
        .get("terminals")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Failure::new(
                "hc_failed",
                "hc ls 的输出里没有 terminals 数组",
                "确认 hc ls 带了 --all --json，或检查 hc 的版本",
            )
        })?;
    terminals.iter().map(parse_record).collect()
}

/// 我们打在终端上的标签：`task-bus=<实例编号>`。
pub fn label(instance: &str) -> String {
    format!("task-bus={instance}")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use crate::settings::Kind;

    use super::*;

    // 夹具是照 herdr-core 的记录类型抄的形状。
    const GET: &str = r#"{"address":"t7","name":"review","labels":{"task-bus":"r2"},"argv":["mf","-m","glm-5.4"],"cwd":"/repo","keep":false,"state":"live","pid":4242,"exit_code":null,"signal":null,"reason":null,"created_ms":1765900000000,"finished_ms":null,"screen":"exact","cols":200,"rows":120,"identity":"ghostty","status":{"state":"working","app":"mf"},"status_ms":1765900000123,"turn":0,"reported":true,"title":"","parent":"t3","notify":false,"die_with_parent":true,"rm":false,"foreground":{"cwd":"/repo/src"}}"#;
    const LIST: &str = r#"{"terminals":[{"address":"t7","name":"review","parent":"t3","state":"live","turn":0,"cwd":"/repo","status":"working","agent":"mf"},{"address":"t8","state":"finished","turn":1,"exit_code":0,"reason":"exited","cwd":"/repo"}],"hidden_finished":0}"#;

    #[test]
    fn get_gives_the_full_record_and_ls_a_trimmed_one() {
        let full = parse_record(&serde_json::from_str(GET).unwrap()).unwrap();
        assert!(full.live() && full.word() == Some("working"));
        assert_eq!(
            (full.workdir(), full.parent.as_deref()),
            ("/repo/src", Some("t3"))
        );
        let rows = parse_list(&serde_json::from_str(LIST).unwrap()).unwrap();
        assert_eq!(
            (rows.len(), rows[1].reason.as_deref(), rows[1].live()),
            (2, Some("exited"), false)
        );
        assert!(
            rows[0].argv.is_empty() && rows[0].labels.is_empty(),
            "hc ls 的记录不带 argv 和 labels"
        );
        assert_eq!(
            parse_record(&json!({"address": "t7"})).unwrap_err().kind,
            "hc_failed"
        );
    }

    #[test]
    fn a_terminal_belongs_to_the_kind_whose_command_it_runs() {
        let kinds: BTreeMap<String, Kind> = serde_json::from_value(
            json!({"mf-glm": {"summary": "", "command": ["mf", "-m", "glm-5.4"]}}),
        )
        .unwrap();
        let runs = |argv: &[&str]| {
            parse_record(&json!({"address": "t7", "state": "live", "argv": argv}))
                .unwrap()
                .kind_of(&kinds)
        };
        assert_eq!(runs(&["mf", "-m", "glm-5.4"]), Some("mf-glm"));
        assert_eq!(
            runs(&["mf", "-m", "glm-5.4", "--yolo"]),
            Some("mf-glm"),
            "种类命令后面还带参数也算"
        );
        assert_eq!(runs(&["/bin/zsh"]), None);
        assert_eq!(label("r2"), "task-bus=r2");
    }

    #[test]
    fn a_resolved_command_still_recognizes_a_bare_program_name() {
        let kinds: BTreeMap<String, Kind> = serde_json::from_value(
            json!({"mf-glm": {"summary": "", "command": ["/Users/me/.myflicker/bin/mf", "-m", "glm-5.4"]}}),
        )
        .unwrap();
        let runs = |argv: &[&str]| {
            parse_record(&json!({"address": "t7", "state": "live", "argv": argv}))
                .unwrap()
                .kind_of(&kinds)
        };
        assert_eq!(runs(&["mf", "-m", "glm-5.4"]), Some("mf-glm"));
        assert_eq!(runs(&["/other/mf", "-m", "glm-5.4"]), Some("mf-glm"));
        assert_eq!(runs(&["/other/tool", "-m", "glm-5.4"]), None);
    }
}
