//! 文件句柄软上限提到硬上限。
//!
//! systemd 默认 1024 (软) / 524288 (硬), containerd 2.x 起容器也继承这一默认;
//! Go 运行时启动时自动提升软上限, Rust 标准库与 tokio 都不做, 连接多时报
//! `Too many open files`。macOS 额外受 `kern.maxfilesperproc` 限制, 由 rlimit 处理。

use super::Outcome;

#[cfg(unix)]
pub(super) fn apply() -> Outcome {
    use rlimit::Resource;

    let (soft, hard) = match Resource::NOFILE.get() {
        Ok(v) => v,
        Err(e) => return Outcome::Failed(format!("getrlimit: {e}")),
    };
    if soft >= hard {
        return Outcome::Unchanged(format!("soft={soft} hard={hard}"));
    }
    match rlimit::increase_nofile_limit(u64::MAX) {
        Ok(after) if after > soft => Outcome::Applied(format!("{soft} -> {after} (hard={hard})")),
        Ok(after) => Outcome::Unchanged(format!("soft={after} hard={hard}")),
        Err(e) => Outcome::Failed(format!("setrlimit: {e}")),
    }
}

#[cfg(not(unix))]
pub(super) fn apply() -> Outcome {
    Outcome::Skipped("unsupported platform".into())
}
