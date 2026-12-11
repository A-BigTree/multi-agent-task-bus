//! macOS 和 Linux 的目录权限、文件锁和拉起脱离进程。

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// Unix 域套接字路径的字节上限：`sun_path` 按 104 字节留，再留点余量。
pub const MAX_SOCKET_PATH: usize = 100;

/// 建只有本机当前用户可进的目录（`0o700`），带父目录递归建。
pub fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// 尝试给文件上互斥锁；别人锁着就回 `Ok(false)`，不出错。
pub fn try_lock(file: &File) -> io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// 拉起脱离总线进程的子进程：自己的进程组、标准输入接空、
/// 标准输出和错误都追加到日志文件；不等待子进程。
pub fn spawn_detached(cmd: &mut Command, log: &Path) -> io::Result<()> {
    let log_file = OpenOptions::new().create(true).append(true).open(log)?;
    cmd.process_group(0);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::from(log_file.try_clone()?));
    cmd.stderr(Stdio::from(log_file));
    cmd.spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::*;

    #[test]
    fn a_second_lock_on_the_same_file_is_refused_until_the_first_is_dropped() {
        let path = std::env::temp_dir().join(format!("bus-lock-{}", std::process::id()));
        let first = File::create(&path).unwrap();
        assert!(try_lock(&first).unwrap());
        let second = File::open(&path).unwrap();
        assert!(!try_lock(&second).unwrap());
        drop(first);
        assert!(try_lock(&second).unwrap());
        std::fs::remove_file(path).unwrap();
    }
}
