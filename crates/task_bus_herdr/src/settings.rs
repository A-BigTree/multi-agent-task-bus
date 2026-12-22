//! herdr 插件自己的设置解析：hello 握手带来的 `config` 对象。
//!
//! 插件不读总线的配置文件，它的设置就这一份，和别的插件的互不相干。
//! 不认识的键一律忽略。

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;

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
    ///
    /// 种类的命令按插件自己的 PATH 解析一次：herdr 的 core 进程常常
    /// 是从 launchd 起来的，PATH 里没有用户 shell 的那些目录，裸程序名
    /// 交给 `hc run` 会报找不到。解析后的命令同时用于 `register` 上报
    /// 和 `start` 拉起，两边保持一致，认终端时才不会错位。
    pub fn parse(config: &Value) -> Result<Settings, Failure> {
        Settings::parse_with_path(config, std::env::var_os("PATH").as_deref())
    }

    /// [`Settings::parse`] 的本体，PATH 由调用方给，测试好喂假 PATH。
    fn parse_with_path(config: &Value, path: Option<&OsStr>) -> Result<Settings, Failure> {
        let mut settings: Settings = serde_json::from_value(config.clone()).map_err(|error| {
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
        for (name, kind) in &mut settings.agent {
            if kind.command.is_empty() {
                return Err(Failure::new(
                    "invalid_config",
                    format!("种类 {name} 没有 command"),
                    format!("在 agent.{name} 里补上拉起它的命令"),
                ));
            }
            resolve_program(&mut kind.command, path);
        }
        Ok(settings)
    }
}

/// 命令第一个词是裸程序名（不带路径分隔符）时，按 `path` 找到可执行
/// 文件就换成绝对路径；带路径的、找不到的、没有 PATH 的都原样留着。
fn resolve_program(command: &mut [String], path: Option<&OsStr>) {
    let Some(program) = command.first() else {
        return;
    };
    if program.contains('/') {
        return;
    }
    let Some(path) = path else {
        return;
    };
    for dir in std::env::split_paths(path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(program);
        if is_executable(&candidate) {
            command[0] = candidate.to_string_lossy().into_owned();
            return;
        }
    }
}

/// 普通文件（含软链指向的文件）且有执行位。
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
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

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tbus-settings-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn executable(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_bare_program_is_resolved_against_path_so_herdr_can_find_it() {
        let dir = temp_dir("resolve");
        let mf = dir.join("mf");
        executable(&mf);
        let plain = dir.join("plain");
        std::fs::write(&plain, "x").unwrap();
        let path = std::env::join_paths([dir.as_path()]).unwrap();

        let mut command = vec!["mf".to_owned(), "-m".to_owned(), "glm".to_owned()];
        resolve_program(&mut command, Some(&path));
        assert_eq!(
            command,
            vec![
                mf.to_string_lossy().into_owned(),
                "-m".to_owned(),
                "glm".to_owned()
            ]
        );

        let mut plain_command = vec!["plain".to_owned()];
        resolve_program(&mut plain_command, Some(&path));
        assert_eq!(
            plain_command,
            vec!["plain".to_owned()],
            "不可执行的文件不算找到"
        );

        let mut missing = vec!["no-such-program".to_owned()];
        resolve_program(&mut missing, Some(&path));
        assert_eq!(
            missing,
            vec!["no-such-program".to_owned()],
            "找不到就原样留着"
        );

        let mut absolute = vec!["/bin/sh".to_owned(), "-c".to_owned(), "true".to_owned()];
        let before = absolute.clone();
        resolve_program(&mut absolute, Some(&path));
        assert_eq!(absolute, before, "带路径的命令不改");

        let mut bare = vec!["mf".to_owned()];
        resolve_program(&mut bare, None);
        assert_eq!(bare, vec!["mf".to_owned()], "没有 PATH 就原样留着");

        let empty = std::env::join_paths(std::iter::empty::<&str>()).unwrap();
        let mut second = vec!["mf".to_owned()];
        resolve_program(&mut second, Some(&empty));
        assert_eq!(second, vec!["mf".to_owned()], "空 PATH 找不到");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parse_resolves_every_kind_command_once() {
        let dir = temp_dir("parse");
        let mf = dir.join("mf");
        executable(&mf);
        let path = std::env::join_paths([dir.as_path()]).unwrap();
        let settings = Settings::parse_with_path(
            &json!({
                "agent": {
                    "myflicker": {"summary": "x", "command": ["mf", "-m", "glm"]},
                    "shell": {"summary": "y", "command": ["/bin/sh", "-c", "true"]}
                }
            }),
            Some(&path),
        )
        .unwrap();
        assert_eq!(
            settings.agent["myflicker"].command,
            vec![
                mf.to_string_lossy().into_owned(),
                "-m".to_owned(),
                "glm".to_owned()
            ]
        );
        assert_eq!(
            settings.agent["shell"].command,
            vec!["/bin/sh".to_owned(), "-c".to_owned(), "true".to_owned()]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
