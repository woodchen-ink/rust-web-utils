//! 静态托管吞吐基准: 临时目录里生成固定大小的文件, 用 Axum 起本机服务, 再用内置的
//! HTTP/1.1 keep-alive 客户端并发压测, 输出每个文件的每秒请求数。
//!
//! ```text
//! cargo run --release --example static_bench
//! cargo run --release --example static_bench -- --secs 10 --conns 64 --workers 2
//! cargo run --release --example static_bench -- --only big.bin   # 只压路径含该子串的文件
//! ```
//!
//! 客户端与服务端同进程、共用 CPU, 数字只用于同一台机器上改动前后的相对比较。
//! Linux 下用 glibc 环境跑 (musl 自带分配器慢, 会掩盖读盘路径的差异)。

use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::serve::ListenerExt;
use rust_web_utils::nextstatic::{Config, NextStatic};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// (请求路径, 磁盘相对路径, 字节数)
const TARGETS: &[(&str, &str, usize)] = &[
    ("/", "index.html", 20 << 10),
    ("/news/index.txt", "news/index.txt", 50 << 10),
    ("/_next/static/chunks/app.js", "_next/static/chunks/app.js", 230 << 10),
    ("/download/big.bin", "download/big.bin", 4 << 20),
];

struct Args {
    secs: u64,
    conns: usize,
    workers: usize,
    only: Option<String>,
}

fn parse_args() -> Args {
    let mut args = Args {
        secs: 5,
        conns: 64,
        workers: std::thread::available_parallelism().map_or(2, usize::from),
        only: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut num = || -> u64 {
            it.next()
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("{flag} needs a number"))
        };
        match flag.as_str() {
            "--secs" => args.secs = num(),
            "--conns" => args.conns = num() as usize,
            "--workers" => args.workers = num() as usize,
            "--only" => args.only = Some(it.next().expect("--only needs a value")),
            other => panic!("unknown flag {other}"),
        }
    }
    args
}

fn write_tree(root: &Path) {
    for (_, rel, size) in TARGETS {
        let full = root.join(rel);
        fs::create_dir_all(full.parent().expect("parent")).expect("mkdir");
        // 可打印字符填充, 内容本身不影响结果
        let body: Vec<u8> = (0..*size).map(|i| b'a' + (i % 26) as u8).collect();
        fs::write(full, body).expect("write");
    }
}

/// 一条 keep-alive 连接上循环请求, 直到 `stop`; 每完成一个响应计数加一
async fn client(addr: SocketAddr, path: &'static str, stop: Arc<AtomicBool>, done: Arc<AtomicU64>) {
    let mut conn = TcpStream::connect(addr).await.expect("connect");
    conn.set_nodelay(true).expect("nodelay");
    let req = format!("GET {path} HTTP/1.1\r\nHost: bench\r\n\r\n");
    let mut buf = vec![0u8; 256 << 10];
    while !stop.load(Ordering::Relaxed) {
        conn.write_all(req.as_bytes()).await.expect("write");
        // 读到头部结束, 取 Content-Length, 再把响应体读完
        let mut filled = 0;
        let (head_end, body_len) = loop {
            let n = conn.read(&mut buf[filled..]).await.expect("read");
            assert!(n > 0, "connection closed");
            filled += n;
            if let Some(pos) = buf[..filled].windows(4).position(|w| w == b"\r\n\r\n") {
                let head = std::str::from_utf8(&buf[..pos]).expect("utf8 head");
                assert!(head.starts_with("HTTP/1.1 200"), "{head}");
                let len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())?
                    })
                    .expect("content-length");
                break (pos + 4, len);
            }
        };
        let mut remaining = body_len - (filled - head_end);
        while remaining > 0 {
            let want = remaining.min(buf.len());
            let n = conn.read(&mut buf[..want]).await.expect("read body");
            assert!(n > 0, "connection closed");
            remaining -= n;
        }
        done.fetch_add(1, Ordering::Relaxed);
    }
}

async fn run(args: &Args, addr: SocketAddr) {
    println!("{:<32} {:>9} {:>12} {:>10}", "path", "bytes", "req/s", "MB/s");
    for (path, _, size) in TARGETS {
        if args.only.as_ref().is_some_and(|only| !path.contains(only.as_str())) {
            continue;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicU64::new(0));
        let tasks: Vec<_> = (0..args.conns)
            .map(|_| tokio::spawn(client(addr, path, stop.clone(), done.clone())))
            .collect();
        tokio::time::sleep(Duration::from_secs(1)).await; // 预热: 建连 + 首次读盘
        let (t0, n0) = (Instant::now(), done.load(Ordering::Relaxed));
        tokio::time::sleep(Duration::from_secs(args.secs)).await;
        let rps = (done.load(Ordering::Relaxed) - n0) as f64 / t0.elapsed().as_secs_f64();
        stop.store(true, Ordering::Relaxed);
        for t in tasks {
            t.await.expect("client task");
        }
        println!(
            "{path:<32} {size:>9} {rps:>12.0} {:>10.1}",
            rps * *size as f64 / 1048576.0
        );
    }
}

fn main() {
    let args = parse_args();
    let dir = tempfile::TempDir::new().expect("tempdir");
    write_tree(dir.path());
    let web = NextStatic::new(Config::new(dir.path())).expect("load tree");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(args.workers)
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        // 流式响应是头与正文分两次写出; 不开 TCP_NODELAY 时第二次写会等对端的延迟 ACK (约 40ms),
        // 吞吐被压在 "连接数 / 0.04 秒" 上, 测到的就不是读盘路径了
        let listener = listener.tap_io(|tcp| {
            let _ = tcp.set_nodelay(true);
        });
        tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback_service(web))
                .await
                .expect("serve");
        });
        println!("workers={} conns={} secs={}", args.workers, args.conns, args.secs);
        run(&args, addr).await;
    });
}
