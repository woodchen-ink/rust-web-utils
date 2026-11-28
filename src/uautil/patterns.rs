use std::borrow::Cow;
use std::sync::{LazyLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use http::HeaderMap;
use http::header::USER_AGENT;

/// 常见机器人特征
const DEFAULT_BOT: &[&str] = &[
    // 爬虫框架与 HTTP 库
    "python-requests",
    "python-urllib",
    "curl",
    "wget",
    "java/",
    "okhttp",
    "go-http-client",
    "apache-httpclient",
    // 自动化 / 无头浏览器
    "scrapy",
    "selenium",
    "phantomjs",
    "headless",
    // 扫描器
    "nmap",
    "masscan",
    "nikto",
    "sqlmap",
    "nessus",
    "openvas",
    "acunetix",
    // 通用可疑关键词
    "bot",
    "crawler",
    "spider",
    "scraper",
];

/// 合法搜索引擎与链接预览爬虫
const DEFAULT_LEGITIMATE: &[&str] = &[
    "googlebot",
    "bingbot",
    "slurp",       // Yahoo
    "duckduckbot", // DuckDuckGo
    "baiduspider", // Baidu
    "yandexbot",   // Yandex
    "facebookexternalhit",
    "twitterbot",
    "linkedinbot",
    "slackbot",
    "discordbot",
    "telegrambot",
];

/// 常见浏览器特征
#[rustfmt::skip]
const DEFAULT_BROWSER: &[&str] = &[
    "mozilla/", // 几乎所有现代浏览器都带 Mozilla
    "chrome/",
    "safari/",
    "firefox/",
    "edge/",
    "edg/",     // Edge Chromium
    "opera/",
    "opr/",     // Opera Chromium
    "brave/",
    "vivaldi/",
];

/// 特征列表种类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Bot,
    Legitimate,
    Browser,
}

pub(super) struct Patterns {
    pub(super) bot: Vec<String>,
    pub(super) legitimate: Vec<String>,
    pub(super) browser: Vec<String>,
}

impl Patterns {
    fn list_mut(&mut self, kind: Kind) -> &mut Vec<String> {
        match kind {
            Kind::Bot => &mut self.bot,
            Kind::Legitimate => &mut self.legitimate,
            Kind::Browser => &mut self.browser,
        }
    }

    pub(super) fn list(&self, kind: Kind) -> &[String] {
        match kind {
            Kind::Bot => &self.bot,
            Kind::Legitimate => &self.legitimate,
            Kind::Browser => &self.browser,
        }
    }
}

fn owned(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

static PATTERNS: LazyLock<RwLock<Patterns>> = LazyLock::new(|| {
    RwLock::new(Patterns {
        bot: owned(DEFAULT_BOT),
        legitimate: owned(DEFAULT_LEGITIMATE),
        browser: owned(DEFAULT_BROWSER),
    })
});

// 列表只做追加 / 删除, 写入中途 panic 也不会留下半成品, 中毒后继续使用
pub(super) fn read() -> RwLockReadGuard<'static, Patterns> {
    PATTERNS.read().unwrap_or_else(PoisonError::into_inner)
}

fn write() -> RwLockWriteGuard<'static, Patterns> {
    PATTERNS.write().unwrap_or_else(PoisonError::into_inner)
}

/// 追加特征 (转小写), 返回对应的移除句柄
pub(super) fn add(kind: Kind, pattern: &str) -> PatternRemover {
    let pattern = pattern.to_lowercase();
    write().list_mut(kind).push(pattern.clone());
    PatternRemover { kind, pattern }
}

/// 返回特征列表副本
pub(super) fn snapshot(kind: Kind) -> Vec<String> {
    read().list(kind).to_vec()
}

/// 取请求的 User-Agent; 非 UTF-8 字节按有损转换处理, 缺失时为空串
pub(super) fn user_agent(headers: &HeaderMap) -> Cow<'_, str> {
    headers
        .get(USER_AGENT)
        .map(|v| String::from_utf8_lossy(v.as_bytes()))
        .unwrap_or(Cow::Borrowed(""))
}

/// `add_*` 返回的移除句柄; 调用 [`PatternRemover::remove`] 移除该特征,
/// 直接丢弃句柄则特征一直保留
#[derive(Debug, Clone)]
pub struct PatternRemover {
    kind: Kind,
    pattern: String,
}

impl PatternRemover {
    /// 移除添加时的特征 (同值多次添加时只移除一条); 可与检测函数并发调用
    pub fn remove(self) {
        let mut patterns = write();
        let list = patterns.list_mut(self.kind);
        if let Some(i) = list.iter().position(|p| *p == self.pattern) {
            list.remove(i);
        }
    }
}
