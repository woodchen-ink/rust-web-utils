//! nextstatic / rrstatic 共用的静态托管底座: 请求路径解码、导出目录快照 (文件索引 + 文件内容缓存)、
//! 静态文件与 HTML 输出。crate 内部模块, 对外行为由两个托管模块各自定义

mod cache;
mod conditional;
mod file;
mod paths;

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use bytes::Bytes;
use http::header::{
    ALLOW, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue, LOCATION, RANGE, X_CONTENT_TYPE_OPTIONS,
};
use http::request::Parts;
use http::{HeaderMap, Method, Request, Response, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Empty, Full};
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use tower_http::services::ServeFile;

use cache::{Lookup, Snapshot};
use file::Loaded;
pub use paths::HTML_NO_STORE;
pub(crate) use paths::{clean, ext, join, set, set_common_headers};

/// 响应体类型; Axum 的 `fallback_service` 可直接使用
pub type Body = UnsyncBoxBody<Bytes, io::Error>;

/// SEO 注入钩子: 入参为请求头部与 HTML 原文 (所有请求共享的缓存, `Bytes` 不可原地修改),
/// 返回写出的 HTML。注入内容必须由调用方完成 HTML 转义
pub type SeoInject = Arc<dyn Fn(&Parts, Bytes) -> Bytes + Send + Sync>;

/// 拼 `Location` 时需要转义的字符 (非 ASCII 一律转义)
const PATH_ESCAPE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

pub(crate) fn full_body(b: impl Into<Bytes>) -> Body {
    Full::new(b.into()).map_err(|never| match never {}).boxed_unsync()
}

pub(crate) fn empty_body() -> Body {
    Empty::new().map_err(|never| match never {}).boxed_unsync()
}

/// 与 Go `http.Error` 一致的纯文本响应
pub(crate) fn text(status: StatusCode, msg: &str) -> Response<Body> {
    let mut resp = Response::new(full_body(format!("{msg}\n")));
    *resp.status_mut() = status;
    let h = resp.headers_mut();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp
}

/// 请求预检的结果
pub(crate) enum Precheck {
    /// 继续解析: 规范化后的路径, 与原始路径是否以 `/` 结尾
    Path { path: String, trailing_slash: bool },
    /// 直接写出该响应 (405 / 400 / API 前缀 JSON 404)
    Respond(Response<Body>),
}

/// 方法检查 + 百分号解码 + 规范化 + API 前缀拦截
pub(crate) fn precheck(parts: &Parts, api_prefixes: &[String]) -> Precheck {
    if parts.method != Method::GET && parts.method != Method::HEAD {
        let mut resp = text(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        resp.headers_mut().insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
        return Precheck::Respond(resp);
    }
    let Ok(decoded) = percent_decode_str(parts.uri.path()).decode_utf8() else {
        return Precheck::Respond(text(StatusCode::BAD_REQUEST, "invalid path"));
    };
    // clean 已消除 ".." 穿越; 额外拒绝反斜杠与 NUL, 防 Windows 上把 "\" 当分隔符逃逸
    let p = clean(&format!("/{decoded}"));
    if p.contains(['\\', '\0']) {
        return Precheck::Respond(text(StatusCode::BAD_REQUEST, "invalid path"));
    }
    if api_prefixes
        .iter()
        .any(|pre| !pre.is_empty() && p.starts_with(pre.as_str()))
    {
        let mut resp = Response::new(full_body(Bytes::from_static(
            br#"{"code":404,"data":{},"msg":"not found"}"#,
        )));
        *resp.status_mut() = StatusCode::NOT_FOUND;
        resp.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        return Precheck::Respond(resp);
    }
    Precheck::Path {
        path: p,
        trailing_slash: decoded.ends_with('/'),
    }
}

/// `api_prefixes` 配置的默认值 `["/api/"]`
pub(crate) fn api_prefixes(cfg: Option<&Vec<String>>) -> Vec<String> {
    cfg.cloned().unwrap_or_else(|| vec!["/api/".to_owned()])
}

/// 308 到 `path` (保留查询串); 只下发相对 `Location`, absolute-form 请求携带的外部 Host
/// 不会变成开放重定向。`path` 须为规范化路径 (单个前导斜杠), 防协议相对地址 `//host`
pub(crate) fn redirect(parts: &Parts, path: &str) -> Response<Body> {
    let mut loc = utf8_percent_encode(path, PATH_ESCAPE).to_string();
    if let Some(q) = parts.uri.query() {
        loc.push('?');
        loc.push_str(q);
    }
    let mut resp = Response::new(empty_body());
    *resp.status_mut() = StatusCode::PERMANENT_REDIRECT;
    if let Ok(v) = HeaderValue::from_str(&loc) {
        resp.headers_mut().insert(LOCATION, v);
    }
    resp
}

/// 补上 no-store (已有 `Cache-Control` 时保留), 避免 CDN 缓存部署切换期间的 404
pub(crate) fn no_store(mut resp: Response<Body>) -> Response<Body> {
    resp.headers_mut()
        .entry(CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    resp
}

/// 写出 HTML: 硬化禁缓存; HEAD 不带响应体但给出 GET 时的长度
pub(crate) fn html_response(parts: &Parts, body: Bytes, status: StatusCode) -> Response<Body> {
    let len = body.len();
    let mut resp = Response::new(if parts.method == Method::HEAD {
        empty_body()
    } else {
        full_body(body)
    });
    *resp.status_mut() = status;
    let h = resp.headers_mut();
    h.insert(CONTENT_LENGTH, HeaderValue::from(len));
    h.insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(CACHE_CONTROL, HeaderValue::from_static(HTML_NO_STORE));
    resp
}

/// 非 HTML 文件进内存缓存的默认单文件上限
const DEFAULT_MAX_CACHED_FILE_BYTES: u64 = 1 << 20;

/// `ServeFile` 读盘块的默认大小 (tower-http 默认值)
const SERVE_CHUNK_MIN: u64 = 64 << 10;

/// 已知文件大小时 `ServeFile` 读盘块的上限。每块是一次阻塞线程池往返, 也是每个进行中的下载占用的
/// 内存。examples/static_bench 在 2 核 Linux 容器、64 并发下读 4MB 文件: 64KB 约 230 次/秒,
/// 256KB 约 565, 512KB 约 660, 1MB 约 740; 256KB 拿到大部分收益, 再大内存翻倍而收益递减
const SERVE_CHUNK_MAX: u64 = 256 << 10;

/// 导出目录及其快照; `disable_cache` 时快照恒为 `None`, 每次请求读盘
pub(crate) struct Store {
    root: PathBuf,
    disable_cache: bool,
    cache_max_bytes: i64,
    max_cached_file_bytes: AtomicU64,
    snap: RwLock<Option<Arc<Snapshot>>>,
}

impl Store {
    /// 只记录配置, 不遍历磁盘; 调用方随后执行 [`Store::reload`]。`cache_max_bytes` 是 HTML 与
    /// 静态文件共用的内容缓存总量上限 (零取默认值, 负值不缓存内容)
    pub(crate) fn new(root: PathBuf, disable_cache: bool, cache_max_bytes: i64) -> Self {
        Self {
            root,
            disable_cache,
            cache_max_bytes,
            max_cached_file_bytes: AtomicU64::new(DEFAULT_MAX_CACHED_FILE_BYTES),
            snap: RwLock::new(None),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// 非 HTML 文件进内存缓存的单文件上限; 零表示只缓存 HTML
    pub(crate) fn set_max_cached_file_bytes(&self, max: u64) {
        self.max_cached_file_bytes.store(max, Ordering::Relaxed);
    }

    /// 重新遍历导出目录并整体替换快照 (内容缓存随旧快照丢弃); 失败时保留旧快照。
    /// `disable_cache` 时是空操作
    pub(crate) fn reload(&self) -> io::Result<()> {
        if self.disable_cache {
            return Ok(());
        }
        let snap = Snapshot::build(&self.root, self.cache_max_bytes)?;
        *self.snap.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(snap));
        Ok(())
    }

    fn snapshot(&self) -> Option<Arc<Snapshot>> {
        self.snap.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// 把相对导出根的斜杠路径换成磁盘路径; 任一段不是普通文件名 (Windows 盘符 `C:`、
    /// UNC 前缀等会让 `join` 替换掉根目录) 时返回 `None`, 防止逃出导出目录
    fn full_path(&self, fs_path: &str) -> Option<PathBuf> {
        let mut full = self.root.clone();
        for seg in fs_path.split('/').filter(|s| !s.is_empty()) {
            let mut comps = Path::new(seg).components();
            match (comps.next(), comps.next()) {
                (Some(Component::Normal(_)), None) => full.push(seg),
                _ => return None,
            }
        }
        Some(full)
    }

    /// 有快照时只查索引, 不碰磁盘
    pub(crate) async fn exists(&self, fs_path: &str) -> bool {
        match self.snapshot() {
            Some(s) => s.contains(fs_path),
            None => self.is_file(fs_path).await,
        }
    }

    async fn is_file(&self, fs_path: &str) -> bool {
        match self.full_path(fs_path) {
            Some(full) => tokio::fs::metadata(full).await.is_ok_and(|m| m.is_file()),
            None => false,
        }
    }

    /// 读 HTML 原文; 有快照时首次读盘后留在内存 (不受单文件上限约束), 缓存命中不碰磁盘
    pub(crate) async fn read_html(&self, fs_path: &str) -> io::Result<Bytes> {
        let snap = self.snapshot();
        let lookup = snap.as_ref().map(|s| s.lookup(fs_path));
        if let Some(Lookup::Hit(file)) = lookup {
            return Ok(file.body());
        }
        let full = self
            .full_path(fs_path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "path outside export root"))?;
        if let (Some(snap), Some(Lookup::Miss)) = (snap, lookup)
            && let Loaded::File(file) = file::read(full.clone(), None).await?
        {
            return Ok(snap.store(fs_path, file).body());
        }
        tokio::fs::read(&full).await.map(Bytes::from)
    }

    /// 按静态文件伺服 `fs_path` (支持 Range 与条件请求), 再由 `headers` 按请求路径分类改写响应头;
    /// 文件不存在时返回 `None`。
    ///
    /// 有快照时, 不超过单文件上限的文件首次读盘后留在内存, 之后不带 `Range` 的请求由内存直出
    /// (响应头与条件请求规则同 `ServeFile`); 带 `Range` 的请求、超限文件、缓存总量已满后的文件,
    /// 以及无快照 (`disable_cache`) 时, 交给 `ServeFile` 读盘
    pub(crate) async fn serve_file(
        &self,
        parts: &Parts,
        fs_path: &str,
        headers: impl FnOnce(&mut HeaderMap),
    ) -> Option<Response<Body>> {
        let Some(snap) = self.snapshot() else {
            if !self.is_file(fs_path).await {
                return None;
            }
            return serve_from_disk(parts, self.full_path(fs_path)?, None, headers).await;
        };
        if !snap.contains(fs_path) {
            return None;
        }
        let full = self.full_path(fs_path)?;
        let ranged = parts.headers.contains_key(RANGE);
        let max_len = self.max_cached_file_bytes.load(Ordering::Relaxed);
        let cached = match snap.lookup(fs_path) {
            Lookup::Hit(file) => Ok(file),
            Lookup::Bypass(len) => Err(len),
            Lookup::Miss if ranged || max_len == 0 => Err(None),
            Lookup::Miss => match file::read(full.clone(), Some(max_len)).await {
                Ok(Loaded::File(file)) => Ok(snap.store(fs_path, file)),
                Ok(Loaded::TooLarge(len)) => {
                    snap.bypass(fs_path, len);
                    Err(Some(len))
                }
                // 索引之后文件被删等: 交给 ServeFile 按原有规则处理
                Err(_) => Err(None),
            },
        };
        match cached {
            Ok(file) if !ranged => {
                let mut resp = file.respond(parts);
                headers(resp.headers_mut());
                Some(resp)
            }
            Ok(file) => serve_from_disk(parts, full, Some(file.len() as u64), headers).await,
            Err(len) => serve_from_disk(parts, full, len, headers).await,
        }
    }
}

/// 交给 tower-http `ServeFile` 读盘输出; `len` 为已知的文件大小。文件不存在时返回 `None`
async fn serve_from_disk(
    parts: &Parts,
    full: PathBuf,
    len: Option<u64>,
    headers: impl FnOnce(&mut HeaderMap),
) -> Option<Response<Body>> {
    let mut svc = ServeFile::new(full);
    if let Some(len) = len {
        let chunk = len.clamp(SERVE_CHUNK_MIN, SERVE_CHUNK_MAX);
        svc = svc.with_buf_chunk_size(usize::try_from(chunk).unwrap_or(usize::MAX));
    }
    let req = Request::from_parts(parts.clone(), ());
    let mut resp = match svc.try_call(req).await {
        Ok(resp) => resp.map(BodyExt::boxed_unsync),
        // 索引之后文件被删 (ServeFile 以 io 错误而非 404 报告), 继续后续回退
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return None,
        Err(_) => return Some(text(StatusCode::INTERNAL_SERVER_ERROR, "internal error")),
    };
    if resp.status() == StatusCode::NOT_FOUND {
        return None;
    }
    headers(resp.headers_mut());
    Some(resp)
}
