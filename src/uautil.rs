//! User-Agent 工具: 机器人 / 浏览器识别、自定义特征、拦截中间件。
//!
//! 匹配规则为小写子串包含; 空 User-Agent 视为机器人、不是浏览器。特征列表是进程级全局状态,
//! 由 `RwLock` 保护, 增删特征可与检测函数并发调用。
//!
//! ```
//! use rust_web_utils::uautil;
//!
//! assert!(uautil::is_bot_user_agent("python-requests/2.31", false));
//! // allow_legitimate = true 时放行搜索引擎爬虫
//! assert!(!uautil::is_bot_user_agent("Mozilla/5.0 (compatible; Googlebot/2.1)", true));
//! assert!(uautil::is_browser_user_agent("Mozilla/5.0 (Windows NT 10.0) Chrome/130.0 Safari/537.36"));
//! ```
//!
//! 开启 `tower` feature 后可用 [`BlockBotLayer`] / [`BrowserOnlyLayer`] 直接挂中间件。
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs/uautil>

mod bot;
mod browser;
#[cfg(feature = "tower")]
mod middleware;
mod patterns;

pub use bot::{
    add_custom_bot_pattern, add_legitimate_bot, bot_patterns, is_bot, is_bot_user_agent, legitimate_patterns,
};
pub use browser::{add_custom_browser_pattern, browser_patterns, is_browser, is_browser_user_agent};
#[cfg(feature = "tower")]
pub use middleware::{BlockBotLayer, BrowserOnlyLayer, UaGuard};
pub use patterns::PatternRemover;
