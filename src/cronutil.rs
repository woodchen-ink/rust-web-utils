//! 定时任务与后台作业的三个性能防护组件。
//!
//! - [`IdleBackoff`]: 空轮指数退避闸门。"每秒 tick → 扫描待办"型任务在待办清空后仍每 tick
//!   全量扫描会空转打满 CPU; 退避判断放在查库之前
//! - [`TickGuard`]: 单实例防重叠。上一轮未结束时下一轮直接跳过, 不排队
//! - [`Debounced`]: 去抖聚合队列。攒到阈值条数或时间窗口才刷一次, 把"每批一提交"合并为
//!   "跨批攒一提交"; 基于 Tokio
//!
//! ```
//! use std::time::Duration;
//! use rust_web_utils::cronutil::{IdleBackoff, TickGuard};
//!
//! let backoff = IdleBackoff::new(Duration::from_secs(2), Duration::from_secs(60));
//! let guard = TickGuard::new();
//!
//! // 每秒 tick
//! if backoff.should_run() {
//!     guard.try_run(|| {
//!         let items: Vec<u32> = vec![]; // load_pending()
//!         if items.is_empty() {
//!             backoff.miss();
//!             return;
//!         }
//!         backoff.hit();
//!         // process(items)
//!     });
//! }
//! ```
//!
//! 内存队列重启会丢数据, 使用 [`Debounced`] 时需配合定期全量 / 增量同步兜底。
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs/cronutil>

mod backoff;
mod debounced;
mod guard;

pub use backoff::IdleBackoff;
pub use debounced::Debounced;
pub use guard::{TickGuard, TickPermit};
