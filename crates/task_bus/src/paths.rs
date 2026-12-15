//! 总线的目录布局。

use std::env;
use std::io;
use std::path::PathBuf;

use crate::model::Error;
use crate::platform::unix::{MAX_SOCKET_PATH, private_dir};

/// 根目录下各处的固定路径。
#[derive(Debug, Clone)]
pub struct Paths {
    /// 根目录，`TASK_BUS_HOME` 或 `$HOME/.task-bus`。
    pub root: PathBuf,
    /// 对外的 Unix 套接字。
    pub socket: PathBuf,
    /// 单实例的锁文件。
    pub lock: PathBuf,
    /// 账本文件。
    pub db: PathBuf,
    /// 配置文件。
    pub config: PathBuf,
    /// 插件日志目录。
    pub logs: PathBuf,
}

impl Paths {
    /// 从根目录推出全部固定路径。
    pub fn from_root(root: PathBuf) -> Paths {
        let run = root.join("run");
        Paths {
            socket: run.join("tbus.sock"),
            lock: run.join("tbus.lock"),
            db: root.join("db").join("ledger.db"),
            config: root.join("config").join("config.toml"),
            logs: root.join("logs"),
            root,
        }
    }

    /// 从环境取根目录：`TASK_BUS_HOME` 非空才用，否则 `$HOME/.task-bus`。
    ///
    /// 套接字路径超过 [`MAX_SOCKET_PATH`] 字节时拒绝，Unix 套接字地址放不下。
    pub fn from_env() -> Result<Paths, Error> {
        let root = match env::var_os("TASK_BUS_HOME") {
            Some(home) if !home.is_empty() => PathBuf::from(home),
            _ => {
                let home = env::var_os("HOME")
                    .filter(|home| !home.is_empty())
                    .ok_or_else(|| {
                        Error::InvalidParams(
                            "HOME 没设置，定位不了根目录；也可以用 TASK_BUS_HOME 指定".into(),
                        )
                    })?;
                PathBuf::from(home).join(".task-bus")
            }
        };
        let paths = Paths::from_root(root);
        let bytes = paths.socket.as_os_str().len();
        if bytes > MAX_SOCKET_PATH {
            return Err(Error::InvalidParams(format!(
                "套接字路径 {} 有 {bytes} 字节，超过上限 {MAX_SOCKET_PATH}；把 TASK_BUS_HOME 指到更短的地方",
                paths.socket.display()
            )));
        }
        Ok(paths)
    }

    /// 建根目录和 `db`、`logs`、`run`、`config` 四个子目录，全部只有本机当前用户可进。
    pub fn create_dirs(&self) -> io::Result<()> {
        for dir in [
            self.root.clone(),
            self.root.join("db"),
            self.root.join("logs"),
            self.root.join("run"),
            self.root.join("config"),
        ] {
            private_dir(&dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use super::*;

    #[test]
    fn the_root_holds_config_db_logs_and_run() {
        let p = Paths::from_root(PathBuf::from("/x/task-bus"));
        assert_eq!(p.socket, Path::new("/x/task-bus/run/tbus.sock"));
        assert_eq!(p.lock, Path::new("/x/task-bus/run/tbus.lock"));
        assert_eq!(p.db, Path::new("/x/task-bus/db/ledger.db"));
        assert_eq!(p.config, Path::new("/x/task-bus/config/config.toml"));
        assert_eq!(p.logs, Path::new("/x/task-bus/logs"));
    }

    #[test]
    fn created_dirs_are_private_to_the_user() {
        let dir = std::env::temp_dir().join(format!("bus-paths-{}", std::process::id()));
        let paths = Paths::from_root(dir.clone());
        paths.create_dirs().unwrap();
        for d in ["db", "logs", "run", "config"] {
            let mode = std::fs::metadata(dir.join(d)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{d}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
