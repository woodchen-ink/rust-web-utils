//! 单个静态文件: 一次读盘取回内容与修改时间, 之后由内存直接出响应

use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::SystemTime;

use bytes::Bytes;
use http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_TYPE, ETAG, HeaderValue, LAST_MODIFIED};
use http::request::Parts;
use http::{Method, Response, StatusCode};
use httpdate::HttpDate;

use super::conditional::{self, Verdict};
use super::{Body, empty_body, full_body};

/// 读进内存的文件, 连同出响应要用的头; `Clone` 只增加引用计数
#[derive(Clone)]
pub(super) struct CachedFile {
    body: Bytes,
    content_type: HeaderValue,
    last_modified: Option<(HttpDate, HeaderValue)>,
    etag: Option<HeaderValue>,
}

/// [`read`] 的结果
pub(super) enum Loaded {
    File(CachedFile),
    /// 文件超过单文件上限, 未读取内容; 携带文件大小
    TooLarge(u64),
}

/// 在阻塞线程池里一次完成 open + fstat + 读全文 (一次线程池往返); 文件大于 `max_len` 时只返回大小
pub(super) async fn read(full: PathBuf, max_len: Option<u64>) -> io::Result<Loaded> {
    tokio::task::spawn_blocking(move || {
        let mut file = File::open(&full)?;
        let meta = file.metadata()?;
        if max_len.is_some_and(|max| meta.len() > max) {
            return Ok(Loaded::TooLarge(meta.len()));
        }
        let mut body = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
        file.read_to_end(&mut body)?;
        Ok(Loaded::File(CachedFile::new(
            &full,
            body,
            meta.len(),
            meta.modified().ok(),
        )))
    })
    .await
    .map_err(io::Error::other)?
}

impl CachedFile {
    /// `Content-Type`、`Last-Modified`、`ETag` 的取值与 tower-http `ServeFile` 相同: 类型按扩展名推断
    /// (未知为 `application/octet-stream`), ETag 由修改时间 (纳秒) 与文件大小拼出; 该格式跟随
    /// tower-http 0.7, 升级 tower-http 时由 tests/ 里两条路径的响应头比对用例把关
    fn new(full: &std::path::Path, body: Vec<u8>, len: u64, modified: Option<SystemTime>) -> Self {
        let content_type = mime_guess::from_path(full).first_raw().map_or(
            HeaderValue::from_static("application/octet-stream"),
            HeaderValue::from_static,
        );
        let last_modified = modified.and_then(|t| {
            let date = HttpDate::from(t);
            Some((date, HeaderValue::from_str(&date.to_string()).ok()?))
        });
        let etag = modified
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .and_then(|d| {
                HeaderValue::from_str(&format!("\"{:x}.{:08x}-{:x}\"", d.as_secs(), d.subsec_nanos(), len)).ok()
            });
        Self {
            body: Bytes::from(body),
            content_type,
            last_modified,
            etag,
        }
    }

    pub(super) fn body(&self) -> Bytes {
        self.body.clone()
    }

    pub(super) fn len(&self) -> usize {
        self.body.len()
    }

    /// 不带 `Range` 的 GET / HEAD 响应: 200 (HEAD 无正文)、304 或 412, 响应头与 `ServeFile` 一致
    pub(super) fn respond(&self, parts: &Parts) -> Response<Body> {
        let last_modified = self.last_modified.as_ref().map(|(date, _)| *date);
        let status = match conditional::check(&parts.headers, self.etag.as_ref(), last_modified) {
            Verdict::Proceed => StatusCode::OK,
            Verdict::NotModified => StatusCode::NOT_MODIFIED,
            Verdict::PreconditionFailed => StatusCode::PRECONDITION_FAILED,
        };
        let mut resp = Response::new(if status == StatusCode::OK && parts.method != Method::HEAD {
            full_body(self.body.clone())
        } else {
            empty_body()
        });
        *resp.status_mut() = status;
        let h = resp.headers_mut();
        if status == StatusCode::OK {
            h.insert(CONTENT_TYPE, self.content_type.clone());
            h.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            h.insert(CONTENT_LENGTH, HeaderValue::from(self.body.len()));
        }
        if status != StatusCode::PRECONDITION_FAILED {
            if let Some((_, value)) = &self.last_modified {
                h.insert(LAST_MODIFIED, value.clone());
            }
            if let Some(etag) = &self.etag {
                h.insert(ETAG, etag.clone());
            }
        }
        resp
    }
}
