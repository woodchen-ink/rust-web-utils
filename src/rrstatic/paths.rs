//! React Router 产物的响应头分类; 纯函数, 不碰磁盘

use http::HeaderMap;
use http::header::{CACHE_CONTROL, CONTENT_TYPE};

use crate::statichost::{set, set_common_headers};

pub use crate::statichost::HTML_NO_STORE;

/// 预渲染页 loader 数据 (`<路径>.data`) 的 `Content-Type`, 与 React Router 服务端一致
pub const DATA_CONTENT_TYPE: &str = "text/x-script";

/// `.data` 的短缓存; 文件名不带 hash, 发版后最多 max-age + stale-while-revalidate 内可能拿到旧数据
pub const DATA_CACHE_CONTROL: &str = "public, max-age=60, stale-while-revalidate=300";

/// 按响应路径分类设置 `Content-Type` 与缓存头 (覆盖已有值)。
/// 分类: `.data` / `sw.js` / manifest / robots + sitemap / `/assets` / 普通 `.txt` / 图片字体;
/// 其余保持文件服务按扩展名推断的类型
pub fn set_headers(headers: &mut HeaderMap, url_path: &str) {
    let lower = url_path.to_ascii_lowercase();
    if lower.ends_with(".data") {
        set(headers, CONTENT_TYPE, DATA_CONTENT_TYPE);
        set(headers, CACHE_CONTROL, DATA_CACHE_CONTROL);
    } else {
        set_common_headers(headers, &lower, "/assets/");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_classes() {
        let check = |p: &str| {
            let mut h = HeaderMap::new();
            set_headers(&mut h, p);
            h
        };
        let h = check("/docs/intro.data");
        assert_eq!(h[CONTENT_TYPE], DATA_CONTENT_TYPE);
        assert_eq!(h[CACHE_CONTROL], DATA_CACHE_CONTROL);

        assert_eq!(
            check("/assets/root-BxQ1.js")[CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            check("/ASSETS/logo-a1.svg")[CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        let h = check("/sw.js");
        assert_eq!(h[CACHE_CONTROL], "no-cache");
        assert_eq!(h["service-worker-allowed"], "/");
        assert_eq!(check("/manifest.json")[CACHE_CONTROL], "public, max-age=300");
        assert_eq!(check("/robots.txt")[CACHE_CONTROL], "public, max-age=3600");
        assert_eq!(check("/sitemap.xml")[CACHE_CONTROL], "public, max-age=3600");
        assert_eq!(check("/favicon.ico")[CACHE_CONTROL], "public, max-age=86400");
        assert_eq!(check("/ads.txt")[CONTENT_TYPE], "text/plain; charset=utf-8");
        // Next 的目录不享受长缓存
        assert!(check("/_next/static/app.js").is_empty());
    }
}
