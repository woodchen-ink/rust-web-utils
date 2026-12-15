//! React Router 框架模式静态产物 (`ssr: false` + `prerender`, 目录 `build/client`) 托管。
//!
//! 由 Rust 服务统一提供 `/api` 与 React Router 页面时, 通用静态目录服务处理不了下列细节,
//! 本模块把它们收敛为一个 tower `Service`:
//!
//! - `/x` 与 `/x/` 都映射到 `x/index.html`; 规范地址不带尾斜杠 (与 `<Link>` 生成的地址一致),
//!   带尾斜杠的页面请求 308 到去斜杠地址 (保留查询串, 只下发相对 `Location`)
//! - 预渲染页 loader 数据 `<路径>.data` 的 `Content-Type` 为 `text/x-script`, 短缓存; 未命中返回纯 404,
//!   绝不回兜底 HTML (客户端拿到 HTML 会解析失败, 拿到真 404 才进错误边界)
//! - 页面未命中回兜底壳: 有 `__spa-fallback.html` 用它 (`/` 被预渲染时才生成), 否则用根 `index.html`;
//!   兜底壳由客户端按 URL 渲染。直接请求 `/__spa-fallback.html` 返回 404
//! - 防软 404: `dynamic_routes` 列出未预渲染的动态路由 (React Router 路由模式), 匹配到的兜底回 200,
//!   未匹配的回同一份兜底壳但状态码 404; 为空时所有页面兜底都回 200 (纯后台 SPA)
//! - 其它带扩展名的路径未命中一律 404; 未注册的 API 前缀返回 JSON 404
//! - `/assets` 长期缓存 + immutable; HTML 硬化 no-store; `sw.js` 强制 no-cache 且缺失时绝不回退 HTML
//! - HTML (预渲染页与兜底壳) 写出前可经 `seo_inject` 钩子注入 `__SEO_*__` 占位符内容
//!
//! 直接请求 `.html` 文件 (如 `/about/index.html`) 与页面请求一样走 HTML 通道 (SEO 注入 + no-store)。
//!
//! ```no_run
//! use std::sync::Arc;
//! use rust_web_utils::rrstatic::{Config, RRStatic};
//!
//! let web = RRStatic::new(Config {
//!     dynamic_routes: vec!["/orders/:orderId".into(), "/files/*".into()],
//!     seo_inject: Some(Arc::new(|_req, html| html)), // 按 req.uri 渲染占位符, 返回新内容
//!     ..Config::new("./web/build/client")
//! })
//! .expect("load web/build/client");
//!
//! // Axum: 先注册 /api 与 sitemap 等特殊路由, 其余交给 web
//! // let app = Router::new().nest("/api", api).fallback_service(web);
//! ```
//!
//! # 路由模式
//!
//! `dynamic_routes` 的写法同 React Router: 静态段大小写不敏感, `:param` 匹配任意一个非空段,
//! 末尾 `*` 匹配其后零到多段 (`/files/*` 也匹配 `/files`)。不支持可选段 (`:lang?`), 写了在
//! [`RRStatic::new`] 返回错误; 需要时把有无该段的两种写法都列出。
//!
//! # 缓存
//!
//! [`RRStatic::new`] 遍历一次产物目录建立文件索引, 之后路径解析只查内存; HTML 与不超过 1MB 的静态文件
//! 首次读盘后留在内存 (两者共用总量上限 `html_cache_max_bytes`, 单文件上限用
//! [`RRStatic::with_max_cached_file_bytes`] 调整), 命中后不再访问磁盘。更大的文件、带 `Range` 的请求
//! 与总量满了之后的文件每次读盘流式输出。运行期替换产物目录后调用 [`RRStatic::reload`] 或重启;
//! 本地开发边构建边看效果时设 `disable_cache`。索引区分大小写 (各操作系统一致), 不展开符号链接目录。
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs/rrstatic>

mod paths;
mod routes;

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use http::request::Parts;
use http::{Request, Response, StatusCode};
use tower_service::Service;

use crate::statichost::{self, Precheck, Store, text};
pub use crate::statichost::{Body, SeoInject};
pub use paths::{DATA_CACHE_CONTROL, DATA_CONTENT_TYPE, HTML_NO_STORE, set_headers};
use routes::Pattern;

/// 构造错误
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Root 不存在或不可读
    #[error("rrstatic: root {0:?}: {1}")]
    Root(PathBuf, #[source] io::Error),
    /// Root 不是目录
    #[error("rrstatic: root {0:?} is not a directory")]
    NotDir(PathBuf),
    /// 遍历建立文件索引失败
    #[error("rrstatic: index root {0:?}: {1}")]
    Index(PathBuf, #[source] io::Error),
    /// `dynamic_routes` 中的路由模式不合法
    #[error("rrstatic: dynamic route {0:?}: {1}")]
    DynamicRoute(String, &'static str),
}

/// 托管配置; 用 [`Config::new`] 指定产物目录, 其余按需覆盖
#[derive(Clone, Default)]
pub struct Config {
    /// React Router 构建产物的客户端目录 (`build/client`), 必填
    pub root: PathBuf,
    /// 可选的 HTML 注入钩子, 写出任何 HTML 前调用 (含兜底壳), 入参为本次请求
    pub seo_inject: Option<SeoInject>,
    /// 命中这些前缀的请求返回 JSON 404, 不落页面兜底; `None` 默认 `["/api/"]`, `Some(vec![])` 关闭
    pub api_prefixes: Option<Vec<String>>,
    /// 未预渲染的动态路由 (React Router 路由模式, 如 `/orders/:orderId`、`/files/*`)。
    /// 为空时页面未命中一律回兜底壳 + 200; 非空时匹配到的回 200, 其余回兜底壳 + 404
    pub dynamic_routes: Vec<String>,
    /// 关闭文件索引与内容缓存, 每次请求读盘; 只用于本地开发
    pub disable_cache: bool,
    /// 内容缓存 (HTML 与小静态文件共用) 的总量上限, 字节; 零默认 64MB, 负值关闭内容缓存
    /// (文件索引仍生效)。达到上限后未进缓存的文件每次读盘, 不做淘汰。
    /// 字段名沿用 0.1.3 及之前只缓存 HTML 时的叫法
    pub html_cache_max_bytes: i64,
}

impl Config {
    /// 以产物目录创建默认配置
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            ..Self::default()
        }
    }
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("root", &self.root)
            .field("seo_inject", &self.seo_inject.is_some())
            .field("api_prefixes", &self.api_prefixes)
            .field("dynamic_routes", &self.dynamic_routes)
            .field("disable_cache", &self.disable_cache)
            .field("html_cache_max_bytes", &self.html_cache_max_bytes)
            .finish()
    }
}

struct Inner {
    cfg: Config,
    api_prefixes: Vec<String>,
    dynamic_routes: Vec<Pattern>,
    store: Store,
}

/// React Router 静态产物托管服务; `Clone` 共享同一份索引与缓存。
/// 实现 tower `Service<Request<B>>`, 也可直接调用 [`RRStatic::handle`]
#[derive(Clone)]
pub struct RRStatic {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for RRStatic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RRStatic")
            .field("cfg", &self.inner.cfg)
            .finish_non_exhaustive()
    }
}

const ROOT_INDEX: &str = "/index.html";
const SPA_FALLBACK: &str = "/__spa-fallback.html";

impl RRStatic {
    /// 创建托管服务; Root 不存在、不是目录或 `dynamic_routes` 含非法模式时返回错误
    pub fn new(cfg: Config) -> Result<Self, Error> {
        let meta = std::fs::metadata(&cfg.root).map_err(|e| Error::Root(cfg.root.clone(), e))?;
        if !meta.is_dir() {
            return Err(Error::NotDir(cfg.root.clone()));
        }
        let dynamic_routes = cfg
            .dynamic_routes
            .iter()
            .map(|raw| Pattern::parse(raw).map_err(|why| Error::DynamicRoute(raw.clone(), why)))
            .collect::<Result<Vec<_>, _>>()?;
        let api_prefixes = statichost::api_prefixes(cfg.api_prefixes.as_ref());
        let store = Store::new(cfg.root.clone(), cfg.disable_cache, cfg.html_cache_max_bytes);
        let this = Self {
            inner: Arc::new(Inner {
                cfg,
                api_prefixes,
                dynamic_routes,
                store,
            }),
        };
        this.reload()?;
        Ok(this)
    }

    /// 设置非 HTML 文件进内存缓存的单文件上限 (字节), 默认 1MB; 超过的文件每次读盘 (流式输出,
    /// 不占缓存)。传 `0` 只缓存 HTML。HTML 不受此上限约束。
    ///
    /// 紧跟构造调用; 所有 `Clone` 共享同一设置, 已进缓存的文件到下次 `reload` 才受新值影响
    #[must_use]
    pub fn with_max_cached_file_bytes(self, max: u64) -> Self {
        self.inner.store.set_max_cached_file_bytes(max);
        self
    }

    /// 重新遍历产物目录, 整体替换文件索引并清空内容缓存; 运行期替换产物后调用。
    /// 同步遍历磁盘, 在异步上下文里调用时放进 `spawn_blocking`; 可与请求处理并发, 失败时保留旧快照。
    /// `disable_cache` 模式下是空操作
    pub fn reload(&self) -> Result<(), Error> {
        self.inner
            .store
            .reload()
            .map_err(|e| Error::Index(self.inner.cfg.root.clone(), e))
    }

    /// 处理一个请求。解析顺序: API 前缀 JSON 404 → 带扩展名: 直接文件 (未命中 404) →
    /// 页面: 尾斜杠 308 → `x/index.html` → 兜底壳 (`dynamic_routes` 决定 200 / 404)
    pub async fn handle<B>(&self, req: Request<B>) -> Response<Body> {
        let (parts, body) = req.into_parts();
        drop(body); // 静态托管不读请求体; 立即释放, 返回的 future 不受请求体类型影响
        let (p, trailing_slash) = match statichost::precheck(&parts, &self.inner.api_prefixes) {
            Precheck::Path { path, trailing_slash } => (path, trailing_slash),
            Precheck::Respond(resp) => return resp,
        };
        if !statichost::ext(&p).is_empty() {
            return self.serve_asset(&parts, &p).await;
        }
        self.serve_page(&parts, &p, trailing_slash).await
    }

    /// 带扩展名的路径: 只做直接文件命中, 未命中硬 404 (含 `.data`), 绝不回退 HTML
    async fn serve_asset(&self, parts: &Parts, p: &str) -> Response<Body> {
        // 兜底壳只经页面兜底输出, 不作为独立地址暴露 (防重复内容被收录)
        if p.eq_ignore_ascii_case(SPA_FALLBACK) {
            return not_found();
        }
        let store = &self.inner.store;
        if statichost::ext(p).eq_ignore_ascii_case(".html") && store.exists(p).await {
            return self.serve_html(parts, p, StatusCode::OK).await;
        }
        match store.serve_file(parts, p, |h| set_headers(h, p)).await {
            Some(resp) => resp,
            None => not_found(),
        }
    }

    /// 无扩展名的页面: 尾斜杠 308 → `x/index.html` → 兜底壳
    async fn serve_page(&self, parts: &Parts, p: &str, has_trailing_slash: bool) -> Response<Body> {
        let index = statichost::join(p, "index.html");
        let page = self.inner.store.exists(&index).await;
        if has_trailing_slash && p != "/" {
            if page || self.fallback_shell().await.is_some() {
                return statichost::redirect(parts, p);
            }
            return not_found();
        }
        if page {
            return self.serve_html(parts, &index, StatusCode::OK).await;
        }
        let Some(shell) = self.fallback_shell().await else {
            return not_found();
        };
        let status = if self.is_dynamic_route(p) {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        };
        self.serve_html(parts, shell, status).await
    }

    /// 兜底壳: `__spa-fallback.html` 优先, 否则根 `index.html`; 都缺失时为 `None`
    async fn fallback_shell(&self) -> Option<&'static str> {
        for shell in [SPA_FALLBACK, ROOT_INDEX] {
            if self.inner.store.exists(shell).await {
                return Some(shell);
            }
        }
        None
    }

    /// `dynamic_routes` 为空时所有页面都视为客户端路由
    fn is_dynamic_route(&self, p: &str) -> bool {
        let routes = &self.inner.dynamic_routes;
        routes.is_empty() || routes.iter().any(|r| r.matches(p))
    }

    /// 输出 HTML 页面, 应用 SEO 钩子与硬化禁缓存
    async fn serve_html(&self, parts: &Parts, fs_path: &str, status: StatusCode) -> Response<Body> {
        let Ok(mut body) = self.inner.store.read_html(fs_path).await else {
            return not_found();
        };
        if let Some(inject) = &self.inner.cfg.seo_inject {
            body = inject(parts, body);
        }
        statichost::html_response(parts, body, status)
    }

    /// 产物目录
    pub fn root(&self) -> &Path {
        self.inner.store.root()
    }
}

/// 纯 404, 带 no-store
fn not_found() -> Response<Body> {
    statichost::no_store(text(StatusCode::NOT_FOUND, "404 page not found"))
}

impl<B: Send + 'static> Service<Request<B>> for RRStatic {
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<B>) -> Self::Future {
        let this = self.clone();
        Box::pin(async move { Ok(this.handle(req).await) })
    }
}
