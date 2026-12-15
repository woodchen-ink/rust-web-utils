//! 静态文件内存缓存 (nextstatic / rrstatic 共用底座): 内存直出与 `ServeFile` 读盘两条路径的响应
//! 必须逐项一致, 以及各种不进缓存的情形
#![cfg(all(feature = "nextstatic", feature = "rrstatic"))]

use std::fs;
use std::path::Path;

use http::{HeaderMap, Request, Response, StatusCode};
use http_body_util::BodyExt;
use rust_web_utils::nextstatic::{Body, Config, NextStatic};
use rust_web_utils::rrstatic::{self, RRStatic};
use tempfile::TempDir;

const APP_JS: &str = "console.log(1)"; // 14 字节
const SW_JS: &str = "self.addEventListener('fetch',()=>{})"; // 37 字节

const TREE: &[(&str, &str)] = &[
    ("index.html", "<html>home</html>"),
    ("about/index.html", "<html>about</html>"), // 18 字节
    ("about/__next._index.txt", "rsc:about"),
    ("robots.txt", "User-agent: *"),
    ("sw.js", SW_JS),
    ("manifest.json", "{}"),
    ("logo.png", "not-really-a-png"),
    ("blob.unknownext", "opaque"),
    ("_next/static/chunks/app.js", APP_JS),
    ("about.data", "[1]"),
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

#[derive(Debug, PartialEq)]
struct Got {
    status: StatusCode,
    headers: HeaderMap,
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

fn request(method: &str, uri: &str, headers: &[(&str, &str)]) -> Request<()> {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    req.body(()).unwrap()
}

async fn send(h: &NextStatic, method: &str, uri: &str, headers: &[(&str, &str)]) -> Got {
    collect(h.handle(request(method, uri, headers)).await).await
}

async fn get(h: &NextStatic, uri: &str) -> Got {
    send(h, "GET", uri, &[]).await
}

/// 默认配置 (内存直出) 与只缓存 HTML (全部走 `ServeFile`) 的一对服务, 指向同一目录
fn pair(dir: &TempDir) -> (NextStatic, NextStatic) {
    let mem = NextStatic::new(Config::new(dir.path())).unwrap();
    let disk = NextStatic::new(Config::new(dir.path()))
        .unwrap()
        .with_max_cached_file_bytes(0);
    (mem, disk)
}

const ASSETS: &[&str] = &[
    "/about/__next._index.txt",
    "/robots.txt",
    "/sw.js",
    "/manifest.json",
    "/logo.png",
    "/blob.unknownext",
    "/_next/static/chunks/app.js",
];

#[tokio::test]
async fn memory_and_disk_responses_match() {
    let dir = tree();
    let (mem, disk) = pair(&dir);
    const OLD: &str = "Thu, 01 Jan 1970 00:00:01 GMT";
    const FUTURE: &str = "Fri, 01 Jan 2100 00:00:00 GMT";

    for uri in ASSETS {
        let plain = get(&disk, uri).await;
        assert_eq!(plain.status, StatusCode::OK, "{uri}");
        let (etag, modified) = (
            plain.header("etag").to_owned(),
            plain.header("last-modified").to_owned(),
        );
        for name in [
            "content-type",
            "content-length",
            "accept-ranges",
            "etag",
            "last-modified",
        ] {
            assert!(!plain.header(name).is_empty(), "{uri}: {name}");
        }
        let weak = format!("W/{etag}");
        let list = format!("\"nope\", {etag}");

        let cases: &[&[(&str, &str)]] = &[
            &[],
            &[("if-none-match", &etag)],
            &[("if-none-match", &weak)],
            &[("if-none-match", &list)],
            &[("if-none-match", "*")],
            &[("if-none-match", "\"nope\"")],
            &[("if-none-match", "\"nope\""), ("if-modified-since", FUTURE)],
            &[("if-modified-since", &modified)],
            &[("if-modified-since", FUTURE)],
            &[("if-modified-since", OLD)],
            &[("if-modified-since", "garbage")],
            &[("if-match", &etag)],
            &[("if-match", "*")],
            &[("if-match", &weak)],
            &[("if-match", "\"nope\"")],
            &[("if-unmodified-since", OLD)],
            &[("if-unmodified-since", FUTURE)],
            &[("if-match", "\"nope\""), ("if-none-match", &etag)],
        ];
        for method in ["GET", "HEAD"] {
            for headers in cases {
                let want = send(&disk, method, uri, headers).await;
                // 第一次是读盘入缓存后直出, 第二次是缓存命中
                for round in 0..2 {
                    let got = send(&mem, method, uri, headers).await;
                    assert_eq!(got, want, "{method} {uri} {headers:?} round={round}");
                }
            }
        }
    }
}

#[tokio::test]
async fn expected_statuses_from_memory() {
    let dir = tree();
    let (mem, _) = pair(&dir);
    let first = get(&mem, "/sw.js").await;
    assert_eq!((first.status, first.body.as_str()), (StatusCode::OK, SW_JS));
    assert_eq!(first.header("content-length"), "37");
    assert_eq!(first.header("accept-ranges"), "bytes");
    assert_eq!(first.header("content-type"), "application/javascript; charset=utf-8");
    assert_eq!(first.header("cache-control"), "no-cache"); // 分类回调照常执行

    let head = send(&mem, "HEAD", "/sw.js", &[]).await;
    assert_eq!((head.status, head.body.as_str()), (StatusCode::OK, ""));
    assert_eq!(head.header("content-length"), "37");

    for cond in [
        ("if-none-match", first.header("etag")),
        ("if-modified-since", first.header("last-modified")),
    ] {
        let r = send(&mem, "GET", "/sw.js", &[cond]).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NOT_MODIFIED, ""), "{cond:?}");
        assert_eq!(r.header("etag"), first.header("etag"));
        assert_eq!(r.header("content-length"), "");
        assert_eq!(r.header("cache-control"), "no-cache");
    }
    let r = send(&mem, "GET", "/sw.js", &[("if-match", "\"nope\"")]).await;
    assert_eq!(r.status, StatusCode::PRECONDITION_FAILED);
}

#[tokio::test]
async fn served_from_memory_until_reload() {
    let dir = tree();
    let (mem, _) = pair(&dir);
    assert_eq!(get(&mem, "/sw.js").await.body, SW_JS);
    assert_eq!(get(&mem, "/about/__next._index.txt").await.body, "rsc:about");

    write(dir.path(), "sw.js", "// v2");
    write(dir.path(), "about/__next._index.txt", "rsc:v2");
    assert_eq!(get(&mem, "/sw.js").await.body, SW_JS);
    assert_eq!(get(&mem, "/about/__next._index.txt").await.body, "rsc:about");

    mem.reload().unwrap();
    let r = get(&mem, "/sw.js").await;
    assert_eq!((r.body.as_str(), r.header("content-length")), ("// v2", "5"));
    assert_eq!(get(&mem, "/about/__next._index.txt").await.body, "rsc:v2");
}

#[tokio::test]
async fn range_requests_read_disk() {
    let dir = tree();
    let (mem, disk) = pair(&dir);
    assert_eq!(get(&mem, "/sw.js").await.body, SW_JS); // 进缓存

    for range in ["bytes=0-3", "bytes=5-", "bytes=-4", "bytes=100-200", "bytes=0-1,3-4"] {
        for method in ["GET", "HEAD"] {
            let got = send(&mem, method, "/sw.js", &[("range", range)]).await;
            assert_eq!(got, send(&disk, method, "/sw.js", &[("range", range)]).await, "{range}");
        }
    }
    let r = send(&mem, "GET", "/sw.js", &[("range", "bytes=0-3")]).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::PARTIAL_CONTENT, "self"));
    assert_eq!(r.header("content-range"), "bytes 0-3/37");
    assert_eq!(r.header("cache-control"), "no-cache");

    // Range 走读盘: 磁盘上换了内容后, Range 响应是新内容, 整文件响应仍是缓存
    write(dir.path(), "sw.js", "0123456789");
    let r = send(&mem, "GET", "/sw.js", &[("range", "bytes=0-3")]).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::PARTIAL_CONTENT, "0123"));
    assert_eq!(get(&mem, "/sw.js").await.body, SW_JS);
}

#[tokio::test]
async fn oversized_files_read_disk() {
    let dir = tree();
    let (_, disk) = pair(&dir);
    let h = NextStatic::new(Config::new(dir.path()))
        .unwrap()
        .with_max_cached_file_bytes(APP_JS.len() as u64);

    for _ in 0..2 {
        assert_eq!(get(&h, "/sw.js").await, get(&disk, "/sw.js").await);
        let range = [("range", "bytes=0-3")];
        assert_eq!(
            send(&h, "GET", "/sw.js", &range).await,
            send(&disk, "GET", "/sw.js", &range).await
        );
    }
    assert_eq!(get(&h, "/_next/static/chunks/app.js").await.body, APP_JS);

    write(dir.path(), "sw.js", "// v2");
    write(dir.path(), "_next/static/chunks/app.js", "// v2");
    assert_eq!(get(&h, "/sw.js").await.body, "// v2"); // 超限: 每次读盘
    assert_eq!(get(&h, "/_next/static/chunks/app.js").await.body, APP_JS); // 恰好等于上限: 已缓存

    // HTML 不受单文件上限约束
    assert!(get(&h, "/about").await.body.contains("about"));
    write(dir.path(), "about/index.html", "<html>changed</html>");
    assert!(get(&h, "/about").await.body.contains("about"));
}

#[tokio::test]
async fn total_limit_is_shared_with_html() {
    // 上限 20 字节: app.js (14) 放得下, 之后 sw.js (37) 与 about/index.html (18) 都放不下
    let dir = tree();
    let h = NextStatic::new(Config {
        html_cache_max_bytes: 20,
        ..Config::new(dir.path())
    })
    .unwrap();
    for uri in ["/_next/static/chunks/app.js", "/sw.js", "/about"] {
        assert_eq!(get(&h, uri).await.status, StatusCode::OK, "{uri}");
    }
    write(dir.path(), "_next/static/chunks/app.js", "// v2");
    write(dir.path(), "sw.js", "// v2");
    write(dir.path(), "about/index.html", "<html>changed</html>");
    assert_eq!(get(&h, "/_next/static/chunks/app.js").await.body, APP_JS);
    assert_eq!(get(&h, "/sw.js").await.body, "// v2");
    assert!(get(&h, "/about").await.body.contains("changed"));

    // 反过来 HTML 先占满, 静态文件放不下
    let dir = tree();
    let h = NextStatic::new(Config {
        html_cache_max_bytes: 20,
        ..Config::new(dir.path())
    })
    .unwrap();
    assert!(get(&h, "/about").await.body.contains("about"));
    assert_eq!(get(&h, "/_next/static/chunks/app.js").await.body, APP_JS);
    write(dir.path(), "_next/static/chunks/app.js", "// v2");
    write(dir.path(), "about/index.html", "<html>changed</html>");
    assert_eq!(get(&h, "/_next/static/chunks/app.js").await.body, "// v2");
    assert!(get(&h, "/about").await.body.contains("about"));
}

#[tokio::test]
async fn nothing_cached_when_disabled() {
    let configs: [fn(&Path) -> Config; 2] = [
        |root| Config {
            disable_cache: true,
            ..Config::new(root)
        },
        |root| Config {
            html_cache_max_bytes: -1,
            ..Config::new(root)
        },
    ];
    for (i, cfg) in configs.into_iter().enumerate() {
        let dir = tree();
        let (_, disk) = pair(&dir);
        let h = NextStatic::new(cfg(dir.path())).unwrap();
        for uri in ASSETS {
            assert_eq!(get(&h, uri).await, get(&disk, uri).await, "config {i}: {uri}");
        }
        write(dir.path(), "sw.js", "// v2");
        assert_eq!(get(&h, "/sw.js").await.body, "// v2", "config {i}");
        assert_eq!(get(&h, "/sw.js").await.body, "// v2", "config {i}");
    }
}

#[tokio::test]
async fn file_deleted_after_indexing() {
    let dir = tree();
    let (mem, disk) = pair(&dir);
    fs::remove_file(dir.path().join("logo.png")).unwrap();
    // 已不在磁盘上的文件按未命中处理 (资源类: 纯 404 + no-store), 不报 500
    let want = get(&disk, "/logo.png").await;
    assert_eq!(want.status, StatusCode::NOT_FOUND);
    assert_eq!(want.header("cache-control"), "no-store");
    assert_eq!(get(&mem, "/logo.png").await, want);
    // 删除前已进缓存的文件, 到 reload 之前仍由内存输出
    assert_eq!(get(&mem, "/sw.js").await.status, StatusCode::OK);
    fs::remove_file(dir.path().join("sw.js")).unwrap();
    assert_eq!(get(&mem, "/sw.js").await.body, SW_JS);
    mem.reload().unwrap();
    assert_eq!(get(&mem, "/sw.js").await.status, StatusCode::NOT_FOUND);
}

async fn call(h: &RRStatic, uri: &str) -> Got {
    collect(h.handle(request("GET", uri, &[])).await).await
}

#[tokio::test]
async fn rrstatic_shares_the_cache() {
    let dir = tree();
    let mem = RRStatic::new(rrstatic::Config::new(dir.path())).unwrap();
    let disk = RRStatic::new(rrstatic::Config::new(dir.path()))
        .unwrap()
        .with_max_cached_file_bytes(0);
    for uri in ["/about.data", "/sw.js", "/logo.png"] {
        let want = call(&disk, uri).await;
        assert_eq!(want.status, StatusCode::OK, "{uri}");
        assert_eq!(call(&mem, uri).await, want, "{uri}");
        assert_eq!(call(&mem, uri).await, want, "{uri}");
    }
    assert_eq!(
        call(&mem, "/about.data").await.header("content-type"),
        rrstatic::DATA_CONTENT_TYPE
    );

    write(dir.path(), "about.data", "[2]");
    assert_eq!(call(&mem, "/about.data").await.body, "[1]");
    assert_eq!(call(&disk, "/about.data").await.body, "[2]");
    mem.reload().unwrap();
    assert_eq!(call(&mem, "/about.data").await.body, "[2]");
}
