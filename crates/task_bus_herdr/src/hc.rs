//! 跑 `hc` 的那一层：拼命令行、起进程、把退出状态和输出变成 JSON 或
//! [`Failure`]。
//!
//! 命令行的次序是固定的：程序、子命令和固定开关、配置里这个功能的原生
//! 参数、最后才是本次调用的参数——原生参数永远落在 `--` 之前，不会插进
//! 调用方给的参数中间。

use std::collections::BTreeMap;
use std::process::{ExitStatus, Stdio};

use serde::Deserialize;
use serde_json::Value;
use tokio::process::{Child, ChildStdout, Command};

use crate::proto::Failure;

/// `hc` 提供的六个功能。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Feature {
    /// `hc get --json <终端>`：看一个终端的记录。
    Identify,
    /// `hc run --bg --json …`：拉起一个终端。
    Start,
    /// `hc send --json -- <终端> <正文>`：往终端送正文。
    Deliver,
    /// `hc kill --json <终端>`：停掉一个终端。
    Stop,
    /// `hc ls --all --json --label …`：列出我们的终端。
    Probe,
    /// `hc events --json --terminal <终端>`：跟一个终端的事件流。
    Events,
}

/// `hc` 的入口和每个功能的原生参数。
#[derive(Debug, Clone)]
pub struct Hc {
    /// `hc` 的可执行文件，来自设置里的 `hc`。
    pub program: String,
    /// 每个功能要透传的原生参数，键是功能的小写名。
    pub params: BTreeMap<String, Vec<String>>,
}

impl Feature {
    /// 配置里 `params` 表的键：功能的小写名。
    fn key(self) -> &'static str {
        match self {
            Feature::Identify => "identify",
            Feature::Start => "start",
            Feature::Deliver => "deliver",
            Feature::Stop => "stop",
            Feature::Probe => "probe",
            Feature::Events => "events",
        }
    }

    /// 子命令和固定开关。
    fn fixed(self) -> &'static [&'static str] {
        match self {
            Feature::Identify => &["get", "--json"],
            Feature::Start => &["run", "--bg", "--json"],
            Feature::Deliver => &["send", "--json"],
            Feature::Stop => &["kill", "--json"],
            Feature::Probe => &["ls", "--all", "--json"],
            Feature::Events => &["events", "--json"],
        }
    }
}

impl Hc {
    /// 这个功能在配置 `params` 表里的原生参数，没配就是空切片。
    pub fn params_of(&self, feature: Feature) -> &[String] {
        self.params
            .get(feature.key())
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// 完整命令行：程序、子命令和固定开关、原生参数、本次调用的参数。
    pub fn argv(&self, feature: Feature, args: &[&str]) -> Vec<String> {
        let mut argv = vec![self.program.clone()];
        argv.extend(feature.fixed().iter().map(|piece| (*piece).to_owned()));
        argv.extend(self.params_of(feature).iter().cloned());
        argv.extend(args.iter().map(|piece| (*piece).to_owned()));
        argv
    }

    /// 拿一条现成的命令：环境原样继承，不清理也不增删。
    pub fn command(&self, feature: Feature, args: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.argv(feature, args)[1..]);
        command
    }

    /// 跑一条出 JSON 的命令，把输出解成 [`Value`]。`feature` 给 `None`
    /// 表示这条命令没有原生参数的概念（`rm`），`args` 自带子命令和参数。
    pub async fn run_json(
        &self,
        feature: Option<Feature>,
        args: &[&str],
    ) -> Result<Value, Failure> {
        let argv = match feature {
            Some(feature) => self.argv(feature, args),
            // 没有原生参数概念的命令：直接程序加参数。
            None => std::iter::once(self.program.clone())
                .chain(args.iter().map(|piece| (*piece).to_owned()))
                .collect(),
        };
        let outcome = tokio::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .await;
        let output = match outcome {
            Ok(output) => output,
            Err(error) => {
                eprintln!("herdr：{:?} → 跑不起来：{}", argv, error);
                return Err(Failure::new(
                    "hc_missing",
                    format!("跑不起来 `hc`（{}）：{}", self.program, error),
                    "把插件配置里的 hc 指到 hc 的可执行文件",
                ));
            }
        };
        // 每跑一条记一行日志：调了什么、回来什么。
        eprintln!("herdr：{:?} → {}", argv, output.status);
        interpret(output.status, &output.stdout, &output.stderr)
    }

    /// 跟一个终端的事件流：进程和它的标准输出。进程带着 `kill_on_drop`，
    /// 调用方把 [`Child`] 一丢，`hc events` 就跟着被杀掉。
    // 签名保持 async 是给调用方的约定统一（后面调用方一律 `.await`）。
    #[allow(clippy::unused_async)]
    pub async fn events(&self, address: &str) -> Result<(Child, ChildStdout), Failure> {
        let mut command = self.command(Feature::Events, &["--terminal", address]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                eprintln!(
                    "herdr：hc events --terminal {} → 跑不起来：{}",
                    address, error
                );
                return Err(Failure::new(
                    "hc_missing",
                    format!("跑不起来 `hc`（{}）：{}", self.program, error),
                    "把插件配置里的 hc 指到 hc 的可执行文件",
                ));
            }
        };
        let stdout = child
            .stdout
            .take()
            .expect("标准输出已声明成 piped，句柄一定在");
        Ok((child, stdout))
    }
}

/// `hc` 的错误形状：标准错误一行 `{"error":{"kind","message","hint"}}`。
#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

/// 缺字段用空串。
#[derive(Deserialize)]
struct ErrorDetail {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    hint: String,
}

/// 把一次退出的三样东西变成 JSON 或 [`Failure`]：
/// - 退出码 0 且标准输出是 JSON 对象 → 输出本身；
/// - 退出码 0 但输出不成 → `hc_failed`（消息带输出的第一行）；
/// - 非 0 → 标准错误解得出 hc 的错误形状就原样变成 [`Failure`]，解不出
///   → `hc_failed`（消息带标准错误的第一行）。
pub fn interpret(status: ExitStatus, stdout: &[u8], stderr: &[u8]) -> Result<Value, Failure> {
    let stdout = String::from_utf8_lossy(stdout);
    if status.success() {
        let value: Value = serde_json::from_str(stdout.trim()).map_err(|error| {
            Failure::new(
                "hc_failed",
                format!("hc 的输出不是 JSON（{}）：{}", error, first_line(&stdout)),
                "确认命令带了 --json，或检查 hc 的版本",
            )
        })?;
        if !value.is_object() {
            return Err(Failure::new(
                "hc_failed",
                format!("hc 的输出不是 JSON 对象：{}", first_line(&stdout)),
                "确认命令带了 --json，或检查 hc 的版本",
            ));
        }
        Ok(value)
    } else {
        let stderr = String::from_utf8_lossy(stderr);
        match serde_json::from_str::<ErrorBody>(stderr.trim()) {
            // hc 的错误约定：kind/message/hint 原样照搬。
            Ok(body) => Err(Failure {
                kind: body.error.kind,
                message: body.error.message,
                hint: body.error.hint,
            }),
            Err(_) => Err(Failure::new(
                "hc_failed",
                format!("hc 失败（{}）：{}", status, first_line(&stderr)),
                "",
            )),
        }
    }
}

/// 取一段文本的第一行，太长就截断——给人看的错误消息用。
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("");
    const LIMIT: usize = 200;
    if line.chars().count() <= LIMIT {
        line.to_owned()
    } else {
        let mut head: String = line.chars().take(LIMIT).collect();
        head.push('…');
        head
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    #[test]
    fn argv_puts_the_native_flags_before_our_trailing_args() {
        let params = json!({"start": ["--no-notify"], "identify": ["--fake-i"], "probe": ["--fake-p"], "deliver": ["--fake-d"], "events": ["--fake-e"]});
        let hc = Hc {
            program: "hc".into(),
            params: serde_json::from_value(params).unwrap(),
        };
        let own = |args: &[&str]| args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            hc.argv(
                Feature::Start,
                &[
                    "--label",
                    "task-bus=r2",
                    "--cwd",
                    "/repo",
                    "--name",
                    "worker",
                    "--",
                    "mf"
                ]
            ),
            own(&[
                "hc",
                "run",
                "--bg",
                "--json",
                "--no-notify",
                "--label",
                "task-bus=r2",
                "--cwd",
                "/repo",
                "--name",
                "worker",
                "--",
                "mf"
            ])
        );
        assert_eq!(
            hc.argv(Feature::Identify, &["t7"]),
            own(&["hc", "get", "--json", "--fake-i", "t7"])
        );
        assert_eq!(
            hc.argv(Feature::Deliver, &["--", "t7", "正文"]),
            own(&["hc", "send", "--json", "--fake-d", "--", "t7", "正文"])
        );
        assert_eq!(
            hc.argv(Feature::Probe, &["--label", "task-bus=r2"]),
            own(&[
                "hc",
                "ls",
                "--all",
                "--json",
                "--fake-p",
                "--label",
                "task-bus=r2"
            ])
        );
        assert_eq!(
            hc.argv(Feature::Stop, &["t7"]),
            own(&["hc", "kill", "--json", "t7"])
        );
        assert_eq!(
            hc.argv(Feature::Events, &["--terminal", "t7"]),
            own(&["hc", "events", "--json", "--fake-e", "--terminal", "t7"])
        );
    }

    fn sh(script: &str) -> (std::process::ExitStatus, Vec<u8>, Vec<u8>) {
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .output()
            .unwrap();
        (out.status, out.stdout, out.stderr)
    }

    #[test]
    fn hc_errors_keep_their_kind_and_garbage_is_hc_failed() {
        let (status, stdout, stderr) = sh(
            "echo '{\"error\":{\"kind\":\"not_found\",\"message\":\"no terminal t7\",\"hint\":\"see hc ls --all\"}}' >&2; exit 3",
        );
        assert_eq!(
            interpret(status, &stdout, &stderr).unwrap_err().kind,
            "not_found"
        );
        let (status, stdout, stderr) = sh("echo oops >&2; exit 1");
        assert_eq!(
            interpret(status, &stdout, &stderr).unwrap_err().kind,
            "hc_failed"
        );
        let (status, stdout, stderr) = sh("echo not json");
        assert_eq!(
            interpret(status, &stdout, &stderr).unwrap_err().kind,
            "hc_failed"
        );
        let (status, stdout, stderr) = sh("echo '{\"address\":\"t7\"}'");
        assert_eq!(
            interpret(status, &stdout, &stderr).unwrap()["address"],
            "t7"
        );
    }

    #[tokio::test]
    async fn a_missing_hc_is_named() {
        let hc = Hc {
            program: "/nonexistent/hc".into(),
            params: BTreeMap::new(),
        };
        let err = hc
            .run_json(Some(Feature::Identify), &["t7"])
            .await
            .unwrap_err();
        assert_eq!(err.kind, "hc_missing");
        assert!(err.hint.contains("hc"));
    }
}
