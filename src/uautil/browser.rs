use http::HeaderMap;

use super::patterns::{self, Kind, PatternRemover};

/// 检测请求是否来自真实浏览器
pub fn is_browser(headers: &HeaderMap) -> bool {
    is_browser_user_agent(&patterns::user_agent(headers))
}

/// 检测 User-Agent 字符串是否为浏览器: 空串不是; 命中机器人特征不是
/// (合法爬虫同样不算浏览器); 其余命中浏览器特征即是
pub fn is_browser_user_agent(user_agent: &str) -> bool {
    if user_agent.is_empty() {
        return false;
    }
    let ua = user_agent.to_lowercase();
    let p = patterns::read();

    if p.bot.iter().any(|pat| ua.contains(pat.as_str())) {
        return false;
    }
    p.browser.iter().any(|pat| ua.contains(pat.as_str()))
}

/// 添加自定义浏览器特征 (转小写); 返回的句柄可移除该特征
pub fn add_custom_browser_pattern(pattern: &str) -> PatternRemover {
    patterns::add(Kind::Browser, pattern)
}

/// 当前浏览器特征列表 (副本)
pub fn browser_patterns() -> Vec<String> {
    patterns::snapshot(Kind::Browser)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_browsers() {
        let cases = [
            ("", false),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36",
                true,
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 Version/17.0 Safari/605.1.15",
                true,
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:120.0) Gecko/20100101 Firefox/120.0",
                true,
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0) Chrome/130.0 Safari/537.36 Edg/130.0",
                true,
            ),
            ("Opera/9.80 (Windows NT 6.1)", true),
            ("Mozilla/5.0 (compatible; Googlebot/2.1)", false),
            ("Mozilla/5.0 HeadlessChrome/120.0", false),
            ("curl/8.4.0", false),
            ("SomeApp/1.0", false),
        ];
        for (ua, want) in cases {
            assert_eq!(is_browser_user_agent(ua), want, "{ua:?}");
        }
    }

    #[test]
    fn reads_header() {
        let mut h = HeaderMap::new();
        assert!(!is_browser(&h));
        h.insert("user-agent", "Mozilla/5.0 Firefox/120.0".parse().unwrap());
        assert!(is_browser(&h));
    }

    #[test]
    fn custom_pattern() {
        let ua = "CZLDesktopShellABC/3.1";
        assert!(!is_browser_user_agent(ua));
        let remover = add_custom_browser_pattern("CZLDesktopShellABC/");
        assert!(browser_patterns().contains(&"czldesktopshellabc/".to_owned()));
        assert!(is_browser_user_agent(ua));
        remover.remove();
        assert!(!is_browser_user_agent(ua));
    }
}
