//! rrstatic 端到端用例; 夹具按 react-router 8.5.3 (`ssr: false`,
//! `prerender: ["/", "/about", "/docs/intro"]`, 另有未预渲染的 `/orders/:orderId`) 的实测产物结构搭建
#![cfg(feature = "rrstatic")]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::BodyExt;
use rust_web_utils::rrstatic::{Body, Config, DATA_CACHE_CONTROL, DATA_CONTENT_TYPE, HTML_NO_STORE, RRStatic};
use tempfile::TempDir;

const TREE: &[(&str, &str)] = &[
    ("index.html", "<html><head>__SEO_TITLE__</head><body>home</body></html>"),
    ("about/index.html", "<html>about</html>"),
    ("docs/intro/index.html", "<html>intro</html>"),
    ("docs/intro.data", "[{\"loader\":1}]"),
    (
        "__spa-fallback.html",
        "<html><head>__SEO_TITLE__</head><body>shell</body></html>",
    ),
    ("assets/root-BxQ1a2.js", "console.log(1)"),
    ("assets/root-C9d8e7.css", "body{}"),
    ("assets/logo-D1f2.svg", "<svg/>"),
    ("favicon.ico", "ico"),
    ("robots.txt", "User-agent: *"),
    ("sitemap.xml", "<urlset/>"),
    ("manifest.webmanifest", "{}"),
    ("sw.js", "self.addEventListener('fetch',()=>{})"),
];

fn write(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

fn tree() -> TempDir {
    let dir = TempDir::new().unwrap();
    for (rel, content) in TREE {
        write(dir.path(), rel, content);
    }
    dir
}

/// "/" 未预渲染时的产物: 没有 __spa-fallback.html, 根 index.html 就是兜底壳
fn tree_without_spa_fallback() -> TempDir {
    let dir = TempDir::new().unwrap();
    for (rel, content) in TREE.iter().filter(|(rel, _)| *rel != "__spa-fallback.html") {
        let content = if *rel == "index.html" {
            "<html>root-shell</html>"
        } else {
            content
        };
        write(dir.path(), rel, content);
    }
    dir
}

fn handler(cfg: Config) -> RRStatic {
    RRStatic::new(cfg).unwrap()
}

fn with_routes(dir: &TempDir, routes: &[&str]) -> RRStatic {
    handler(Config {
        dynamic_routes: routes.iter().map(|r| (*r).to_owned()).collect(),
        ..Config::new(dir.path())
    })
}

struct Got {
    status: StatusCode,
    headers: http::HeaderMap,
    body: String,
}

impl Got {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map(|v| v.to_str().unwrap()).unwrap_or("")
    }
}

async fn collect(resp: Response<Body>) -> Got {
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    Got {
        status: parts.status,
        headers: parts.headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

async fn request(h: &RRStatic, method: &str, uri: &str) -> Got {
    collect(
        h.handle(Request::builder().method(method).uri(uri).body(()).unwrap())
            .await,
    )
    .await
}

async fn get(h: &RRStatic, uri: &str) -> Got {
    request(h, "GET", uri).await
}

#[test]
fn new_validates_root_and_routes() {
    assert!(RRStatic::new(Config::new("/not/exist/dir")).is_err());
    let dir = tree();
    assert!(RRStatic::new(Config::new(dir.path().join("index.html"))).is_err());
    for bad in ["orders/:id", "/:lang?/about", "/a/*/b"] {
        let err = RRStatic::new(Config {
            dynamic_routes: vec![bad.to_owned()],
            ..Config::new(dir.path())
        })
        .unwrap_err();
        assert!(err.to_string().contains(bad), "{err}");
    }
}

#[tokio::test]
async fn prerendered_pages() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));

    let r = get(&h, "/").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("home"));
    assert_eq!(r.header("content-type"), "text/html; charset=utf-8");
    assert_eq!(r.header("cache-control"), HTML_NO_STORE);

    let r = get(&h, "/about").await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "<html>about</html>"));
    assert_eq!(r.header("cache-control"), HTML_NO_STORE);

    let r = get(&h, "/docs/intro").await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "<html>intro</html>"));

    // HEAD 不带响应体
    let r = request(&h, "HEAD", "/about").await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, ""));
    assert_eq!(r.header("content-length"), "18");

    // 直接请求 .html 也走 HTML 通道
    let r = get(&h, "/about/index.html").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("cache-control"), HTML_NO_STORE);
}

#[tokio::test]
async fn trailing_slash_redirects_to_canonical() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));

    let r = get(&h, "/about/").await;
    assert_eq!(r.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(r.header("location"), "/about");

    let r = get(&h, "/docs/intro/?tab=1&x=2").await;
    assert_eq!(r.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(r.header("location"), "/docs/intro?tab=1&x=2");

    // 将走兜底的页面同样规范化
    let r = get(&h, "/orders/123/").await;
    assert_eq!(r.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(r.header("location"), "/orders/123");

    // 根路径不重定向
    assert_eq!(get(&h, "/").await.status, 200);

    // absolute-form 请求携带外部 Host, Location 必须为相对路径
    let r = get(&h, "http://evil.example/about/").await;
    assert_eq!(r.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(r.header("location"), "/about");

    // 解码后的重复斜杠不能变成协议相对地址
    let r = get(&h, "/%2F%2Fevil/").await;
    assert_eq!(r.header("location"), "/evil");

    // 非 ASCII 路径转义
    let r = get(&h, "/%E4%B8%AD%E6%96%87/").await;
    assert_eq!(r.header("location"), "/%E4%B8%AD%E6%96%87");

    // 没有页面也没有兜底壳时不重定向, 直接 404
    let bare = TempDir::new().unwrap();
    write(bare.path(), "about/index.html", "<html>about</html>");
    let h = handler(Config::new(bare.path()));
    assert_eq!(get(&h, "/about/").await.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(get(&h, "/missing/").await.status, 404);
}

#[tokio::test]
async fn data_hit_and_miss() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));

    let r = get(&h, "/docs/intro.data").await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "[{\"loader\":1}]"));
    assert_eq!(r.header("content-type"), DATA_CONTENT_TYPE);
    assert_eq!(r.header("content-type"), "text/x-script");
    assert_eq!(r.header("cache-control"), DATA_CACHE_CONTROL);
    assert_eq!(
        r.header("cache-control"),
        "public, max-age=60, stale-while-revalidate=300"
    );

    // 未预渲染路径的 .data 必须是真 404, 不能回兜底 HTML (dynamic_routes 为空的 SPA 形态也一样)
    for h in [handler(Config::new(dir.path())), with_routes(&dir, &["/docs/*"])] {
        let r = get(&h, "/docs/other.data").await;
        assert_eq!(r.status, 404);
        assert!(!r.body.contains("<html>"));
        assert_eq!(r.header("cache-control"), "no-store");
    }
}

#[tokio::test]
async fn other_extensions_miss_404() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));
    for uri in ["/assets/gone-XXXX.js", "/missing.png", "/wp-login.php", "/sw2.js"] {
        let r = get(&h, uri).await;
        assert_eq!(r.status, 404, "{uri}");
        assert!(!r.body.contains("<html>"), "{uri}");
    }
}

#[tokio::test]
async fn spa_fallback_file_not_directly_served() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));
    for uri in ["/__spa-fallback.html", "/__SPA-FALLBACK.HTML"] {
        let r = get(&h, uri).await;
        assert_eq!(r.status, 404, "{uri}");
        assert!(!r.body.contains("shell"), "{uri}");
    }
}

#[tokio::test]
async fn fallback_with_empty_dynamic_routes() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));
    for uri in ["/orders/123", "/anything", "/deep/nested/path"] {
        let r = get(&h, uri).await;
        assert_eq!(r.status, 200, "{uri}");
        assert!(r.body.contains("shell"), "{uri}");
        assert_eq!(r.header("cache-control"), HTML_NO_STORE);
    }
}

#[tokio::test]
async fn fallback_with_dynamic_routes() {
    let dir = tree();
    let h = with_routes(&dir, &["/orders/:orderId", "/files/*"]);

    for uri in ["/orders/123", "/ORDERS/abc", "/files", "/files/a/b"] {
        let r = get(&h, uri).await;
        assert_eq!(r.status, 200, "{uri}");
        assert!(r.body.contains("shell"), "{uri}");
    }

    // 未匹配: 同一份兜底壳, 状态码 404 (客户端仍渲染自己的 404 界面)
    for uri in ["/orders", "/orders/1/items", "/nope"] {
        let r = get(&h, uri).await;
        assert_eq!(r.status, 404, "{uri}");
        assert!(r.body.contains("shell"), "{uri}");
        assert_eq!(r.header("cache-control"), HTML_NO_STORE);
    }

    // 预渲染页不受 dynamic_routes 影响
    assert_eq!(get(&h, "/about").await.status, 200);
}

#[tokio::test]
async fn fallback_to_root_index_without_spa_fallback_file() {
    let dir = tree_without_spa_fallback();
    let h = with_routes(&dir, &["/orders/:orderId"]);

    let r = get(&h, "/orders/9").await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "<html>root-shell</html>"));

    let r = get(&h, "/nope").await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::NOT_FOUND, "<html>root-shell</html>")
    );

    // 根 index.html 本身照常 200
    assert_eq!(get(&h, "/").await.status, 200);

    // 两种兜底壳都没有时纯 404
    let bare = TempDir::new().unwrap();
    let h = handler(Config::new(bare.path()));
    let r = get(&h, "/orders/9").await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (StatusCode::NOT_FOUND, "404 page not found\n")
    );
    assert_eq!(get(&h, "/").await.status, 404);
}

#[tokio::test]
async fn asset_and_static_headers() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));

    for uri in [
        "/assets/root-BxQ1a2.js",
        "/assets/root-C9d8e7.css",
        "/assets/logo-D1f2.svg",
    ] {
        let r = get(&h, uri).await;
        assert_eq!(r.status, 200, "{uri}");
        assert_eq!(
            r.header("cache-control"),
            "public, max-age=31536000, immutable",
            "{uri}"
        );
    }
    assert!(
        get(&h, "/assets/root-C9d8e7.css")
            .await
            .header("content-type")
            .starts_with("text/css")
    );

    assert_eq!(
        get(&h, "/favicon.ico").await.header("cache-control"),
        "public, max-age=86400"
    );
    let r = get(&h, "/robots.txt").await;
    assert_eq!(r.header("cache-control"), "public, max-age=3600");
    assert!(r.header("content-type").starts_with("text/plain"));
    assert_eq!(
        get(&h, "/sitemap.xml").await.header("cache-control"),
        "public, max-age=3600"
    );
    assert_eq!(
        get(&h, "/manifest.webmanifest").await.header("content-type"),
        "application/manifest+json; charset=utf-8"
    );

    let r = get(&h, "/sw.js").await;
    assert_eq!(r.header("cache-control"), "no-cache");
    assert_eq!(r.header("service-worker-allowed"), "/");

    // sw.js 缺失时必须 404, 绝不回退 HTML
    let empty = TempDir::new().unwrap();
    write(empty.path(), "index.html", "<html>x</html>");
    let h = handler(Config::new(empty.path()));
    let r = get(&h, "/sw.js").await;
    assert_eq!(r.status, 404);
    assert!(!r.body.contains("<html>"));
}

#[tokio::test]
async fn range_and_conditional() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));
    let req = Request::builder()
        .uri("/assets/root-BxQ1a2.js")
        .header("range", "bytes=0-6")
        .body(())
        .unwrap();
    let r = collect(h.handle(req).await).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::PARTIAL_CONTENT, "console"));
    assert!(r.header("cache-control").contains("immutable"));

    let last_modified = get(&h, "/docs/intro.data").await.header("last-modified").to_owned();
    let req = Request::builder()
        .uri("/docs/intro.data")
        .header("if-modified-since", &last_modified)
        .body(())
        .unwrap();
    assert_eq!(collect(h.handle(req).await).await.status, StatusCode::NOT_MODIFIED);
}

fn title_injector(seen: Arc<Mutex<Vec<String>>>) -> rust_web_utils::rrstatic::SeoInject {
    Arc::new(move |parts, html| {
        seen.lock().unwrap().push(parts.uri.path().to_owned());
        Bytes::from(String::from_utf8_lossy(&html).replace("__SEO_TITLE__", "<title>注入标题</title>"))
    })
}

#[tokio::test]
async fn seo_inject_on_all_html() {
    let dir = tree();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let h = handler(Config {
        seo_inject: Some(title_injector(seen.clone())),
        dynamic_routes: vec!["/orders/:orderId".into()],
        ..Config::new(dir.path())
    });

    // 预渲染页
    assert!(get(&h, "/").await.body.contains("<title>注入标题</title>"));
    // 兜底壳 (200 与 404 两种状态)
    let r = get(&h, "/orders/42").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("<title>注入标题</title>"));
    let r = get(&h, "/nope").await;
    assert_eq!(r.status, 404);
    assert!(r.body.contains("<title>注入标题</title>"));

    // 钩子拿到的是请求路径, 不是兜底壳文件路径; 非 HTML 不经过钩子
    get(&h, "/docs/intro.data").await;
    assert_eq!(*seen.lock().unwrap(), ["/", "/orders/42", "/nope"]);

    // 缓存不被注入结果污染
    assert!(get(&h, "/orders/43").await.body.contains("<title>注入标题</title>"));
}

#[tokio::test]
async fn api_prefix_json_404() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));
    let r = get(&h, "/api/not-registered").await;
    assert_eq!(r.status, 404);
    assert!(r.header("content-type").starts_with("application/json"));
    assert_eq!(r.body, r#"{"code":404,"data":{},"msg":"not found"}"#);

    let h = handler(Config {
        api_prefixes: Some(vec!["/rpc/".into()]),
        ..Config::new(dir.path())
    });
    assert!(
        get(&h, "/rpc/x")
            .await
            .header("content-type")
            .starts_with("application/json")
    );

    let h = handler(Config {
        api_prefixes: Some(vec![]),
        ..Config::new(dir.path())
    });
    let r = get(&h, "/api/not-registered").await;
    assert!(r.body.contains("shell"));
}

#[tokio::test]
async fn path_safety_and_method() {
    let dir = tree();
    let h = handler(Config::new(dir.path()));
    // 规范化为 /etc/passwd 这一页面路径, 只会拿到兜底壳
    assert!(get(&h, "/%2e%2e/%2e%2e/etc/passwd").await.body.contains("shell"));
    assert_eq!(get(&h, "/..%5C..%5Cwindows%5Cwin.ini").await.status, 400);
    assert_eq!(get(&h, "/a%00b").await.status, 400);
    assert_eq!(get(&h, "/%FF").await.status, 400);

    let r = request(&h, "POST", "/").await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(r.header("allow"), "GET, HEAD");

    // 根外文件不可读
    let outside = TempDir::new().unwrap();
    write(outside.path(), "secret.txt", "top-secret");
    let abs = outside.path().join("secret.txt").to_str().unwrap().replace('\\', "/");
    for disable_cache in [false, true] {
        let h = handler(Config {
            disable_cache,
            ..Config::new(dir.path())
        });
        assert!(!get(&h, &format!("/{abs}")).await.body.contains("top-secret"));
    }
}

#[tokio::test]
async fn snapshot_needs_reload() {
    let dir = tree();
    let h = with_routes(&dir, &["/orders/:orderId"]);
    assert!(get(&h, "/about").await.body.contains("about")); // 预热 HTML 缓存

    write(dir.path(), "pricing/index.html", "<html>pricing</html>");
    write(dir.path(), "pricing.data", "[]");
    write(dir.path(), "about/index.html", "<html>changed</html>");

    assert_eq!(get(&h, "/pricing").await.status, 404); // 未进索引, 走兜底壳 + 404
    assert_eq!(get(&h, "/pricing.data").await.status, 404);
    assert!(get(&h, "/about").await.body.contains("about"));

    h.reload().unwrap();
    let r = get(&h, "/pricing").await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "<html>pricing</html>"));
    assert_eq!(get(&h, "/pricing.data").await.status, 200);
    assert!(get(&h, "/about").await.body.contains("changed"));
}

#[tokio::test]
async fn disable_cache_reads_disk() {
    let dir = tree();
    let h = handler(Config {
        disable_cache: true,
        ..Config::new(dir.path())
    });
    get(&h, "/about").await;
    write(dir.path(), "pricing/index.html", "<html>pricing</html>");
    write(dir.path(), "about/index.html", "<html>changed</html>");
    assert!(get(&h, "/pricing").await.body.contains("pricing"));
    assert!(get(&h, "/about").await.body.contains("changed"));

    // 磁盘直读模式下兜底壳切换同样即时生效
    fs::remove_file(dir.path().join("__spa-fallback.html")).unwrap();
    assert!(get(&h, "/orders/1").await.body.contains("home"));
}

#[tokio::test]
async fn html_cache_limit() {
    for (max, want_cached) in [(0, true), (4, false), (-1, false)] {
        let dir = tree();
        let h = handler(Config {
            html_cache_max_bytes: max,
            ..Config::new(dir.path())
        });
        get(&h, "/about").await;
        write(dir.path(), "about/index.html", "<html>changed</html>");
        let cached = !get(&h, "/about").await.body.contains("changed");
        assert_eq!(cached, want_cached, "max={max}");
    }
}

#[tokio::test]
async fn works_as_axum_fallback() {
    use axum::Router;
    use axum::routing::get as route_get;
    use tower::ServiceExt;

    let dir = tree();
    let web = with_routes(&dir, &["/orders/:orderId"]);
    let app: Router = Router::new()
        .route("/api/ping", route_get(|| async { "pong" }))
        .fallback_service(web);

    let call = |uri: &'static str| {
        let app = app.clone();
        async move {
            app.oneshot(Request::get(uri).body(axum::body::Body::empty()).unwrap())
                .await
                .unwrap()
        }
    };
    assert_eq!(
        call("/api/ping").await.into_body().collect().await.unwrap().to_bytes(),
        "pong"
    );
    assert_eq!(call("/about").await.status(), 200);
    assert_eq!(call("/orders/7").await.status(), 200);
    assert_eq!(call("/api/missing").await.status(), 404);
}
