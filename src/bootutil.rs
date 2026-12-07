//! 进程启动时的默认调优: 每个服务在 `main` 开头调用一次, 每项默认开启, 可单独关闭。
//!
//! | 项 | 作用 | 默认 |
//! |----|------|------|
//! | [`NOFILE`] | 把文件句柄软上限提到硬上限 (Go 1.19+ 运行时的同款行为); 非 Unix 跳过 | 开 |
//! | [`PANIC_HOOK`] | panic 改走 `tracing::error!`, 与 JSON 日志同一通道; 未初始化 tracing 时回退默认输出 | 开 |
//! | [`RUSTLS`] | 安装 rustls 进程级加密后端 aws-lc-rs, 避免依赖图同时出现多个后端时 panic | 开 (需 `bootutil-rustls` feature) |
//!
//! 收录标准: 只能 / 必须在进程启动时做、与业务无关、默认值在任何机器上都安全且可重复执行、
//! 失败不阻止启动 (只记入报告, 不 panic)。
//!
//! ```no_run
//! use rust_web_utils::bootutil::Boot;
//!
//! // 先初始化 tracing, 再调用; 报告会自动以 info 级别 (有失败时 warn) 记一条日志
//! let report = Boot::new()
//!     // .panic_hook(false) // 已有自定义 panic hook (如 Sentry) 时关掉
//!     .apply();
//! assert!(!report.has_failure());
//! ```
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs/bootutil>

mod nofile;
mod panic_hook;
mod report;
#[cfg(feature = "bootutil-rustls")]
mod rustls;

pub use report::{Item, Outcome, Report};

/// 调优项名: 文件句柄软上限。
pub const NOFILE: &str = "nofile";
/// 调优项名: panic 日志钩子。
pub const PANIC_HOOK: &str = "panic_hook";
/// 调优项名: rustls 进程级加密后端。
#[cfg(feature = "bootutil-rustls")]
pub const RUSTLS: &str = "rustls";

/// 启动调优构建器。[`Boot::new`] 时所有项开启, 用同名方法单独关闭。
#[derive(Debug, Clone)]
#[must_use = "调用 apply() 才会执行调优"]
pub struct Boot {
    nofile: bool,
    panic_hook: bool,
    #[cfg(feature = "bootutil-rustls")]
    rustls: bool,
}

impl Default for Boot {
    fn default() -> Self {
        Self {
            nofile: true,
            panic_hook: true,
            #[cfg(feature = "bootutil-rustls")]
            rustls: true,
        }
    }
}

impl Boot {
    /// 所有项开启。
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否提升文件句柄软上限。
    pub fn nofile(mut self, enabled: bool) -> Self {
        self.nofile = enabled;
        self
    }

    /// 是否安装 panic 日志钩子。已有自定义 hook (Sentry 等) 时关闭, 否则会被替换。
    pub fn panic_hook(mut self, enabled: bool) -> Self {
        self.panic_hook = enabled;
        self
    }

    /// 是否安装 rustls 进程级加密后端 (aws-lc-rs)。
    #[cfg(feature = "bootutil-rustls")]
    pub fn rustls(mut self, enabled: bool) -> Self {
        self.rustls = enabled;
        self
    }

    /// 按配置依次执行, 返回每项结果, 并通过 `tracing` 记一条汇总日志。
    /// 任何一项失败都不会 panic 或中断后续项。
    pub fn apply(self) -> Report {
        let mut report = Report::default();
        report.push(NOFILE, run(self.nofile, nofile::apply));
        report.push(PANIC_HOOK, run(self.panic_hook, panic_hook::apply));
        #[cfg(feature = "bootutil-rustls")]
        report.push(RUSTLS, run(self.rustls, rustls::apply));
        report.log();
        report
    }
}

fn run(enabled: bool, f: fn() -> Outcome) -> Outcome {
    if enabled {
        f()
    } else {
        Outcome::Skipped("disabled".into())
    }
}
