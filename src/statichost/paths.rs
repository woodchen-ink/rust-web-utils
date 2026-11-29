//! 路径规范化与通用响应头分类; 纯函数, 不碰磁盘

use http::HeaderMap;
use http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};

/// HTML 的硬化禁缓存头; 普通 no-cache 会被部分 CDN (如 Cloudflare 默认规则) 忽略
pub const HTML_NO_STORE: &str = "no-store, no-cache, must-revalidate, max-age=0";

/// 与 Go `path.Clean` 一致地规范化以 `/` 开头的路径: 合并重复斜杠, 消除 `.` 与 `..`
/// (不越过根), 去掉末尾斜杠; 结果至少为 `/`
pub(crate) fn clean(p: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    let mut out = String::with_capacity(p.len() + 1);
    for s in &segs {
        out.push('/');
        out.push_str(s);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// 最后一级路径段的扩展名 (含点), 无扩展名时为空串; 同 Go `path.Ext`
pub(crate) fn ext(p: &str) -> &str {
    let base = &p[p.rfind('/').map_or(0, |i| i + 1)..];
    base.rfind('.').map_or("", |i| &base[i..])
}

/// `dir` 下的 `name`; `dir` 为 `/` 时不重复斜杠
pub(crate) fn join(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

pub(crate) fn set(headers: &mut HeaderMap, name: http::HeaderName, value: &'static str) {
    headers.insert(name, HeaderValue::from_static(value));
}

/// nextstatic / rrstatic 共有的响应头分类 (`lower` 为小写请求路径, 覆盖已有值):
/// `sw.js` / manifest / robots + sitemap / `immutable_prefix` 下的 hash 产物 / 普通 `.txt` / 图片字体;
/// 其余保持文件服务按扩展名推断的类型
pub(crate) fn set_common_headers(headers: &mut HeaderMap, lower: &str, immutable_prefix: &str) {
    if lower == "/sw.js" {
        // Service Worker 必须实时更新, 且作用域头允许挂根
        set(headers, CONTENT_TYPE, "application/javascript; charset=utf-8");
        set(headers, CACHE_CONTROL, "no-cache");
        headers.insert("service-worker-allowed", HeaderValue::from_static("/"));
    } else if lower == "/manifest.json" || lower.ends_with(".webmanifest") {
        set(headers, CONTENT_TYPE, "application/manifest+json; charset=utf-8");
        set(headers, CACHE_CONTROL, "public, max-age=300");
    } else if lower == "/robots.txt" || lower == "/sitemap.xml" {
        set(headers, CACHE_CONTROL, "public, max-age=3600");
        if lower.ends_with(".txt") {
            set(headers, CONTENT_TYPE, "text/plain; charset=utf-8");
        }
    } else if lower.starts_with(immutable_prefix) {
        set(headers, CACHE_CONTROL, "public, max-age=31536000, immutable");
    } else if lower.ends_with(".txt") {
        set(headers, CONTENT_TYPE, "text/plain; charset=utf-8");
    } else if [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".svg", ".ico", ".woff", ".woff2", ".ttf", ".otf",
    ]
    .iter()
    .any(|s| lower.ends_with(s))
    {
        set(headers, CACHE_CONTROL, "public, max-age=86400");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_paths() {
        for (input, want) in [
            ("/", "/"),
            ("//", "/"),
            ("/a/b/", "/a/b"),
            ("/a//b/./c", "/a/b/c"),
            ("/../../etc/passwd", "/etc/passwd"),
            ("/a/../../b", "/b"),
            ("/a/..", "/"),
            ("//evil.com", "/evil.com"),
        ] {
            assert_eq!(clean(input), want, "{input}");
        }
    }

    #[test]
    fn ext_and_join() {
        assert_eq!(ext("/a/b.js"), ".js");
        assert_eq!(ext("/v1.2/foo"), "");
        assert_eq!(ext("/foo."), ".");
        assert_eq!(ext("/"), "");
        assert_eq!(join("/", "x"), "/x");
        assert_eq!(join("/a", "x"), "/a/x");
    }
}
