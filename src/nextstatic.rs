//! Next.js 静态导出产物 (`output: 'export'`) 托管, 兼容 Next.js 15 与 16 两代导出结构。
//!
//! 由 Rust 服务统一提供 `/api` 与 Next.js 静态页面时, 通用静态目录服务 (如 tower-http
//! `ServeDir`) 处理不了下列细节, 本模块把它们收敛为一个 tower `Service`:
//!
//! - RSC payload (`.txt`) 的 `Content-Type` 必须是 `text/x-component; charset=utf-8`, 否则
//!   Next 16 客户端路由回退硬导航, 页面上直接出现一片 RSC 文本; Next 15 每目录 `index.txt` 同样按 RSC 处理
//! - RSC `.txt` 带 `Vary: RSC, Next-Router-State-Tree, Next-Router-Prefetch`, 防 CDN 把 HTML 与 RSC 串台
//! - `robots.txt` 等普通文本保持 `text/plain`, 与 RSC `.txt` 明确区分
//! - Next 16 route group 的点号 RSC 路径还原为磁盘目录结构后查找
//! - 动态路由回退: `/voddetail/123/` 回退占位符目录 `/voddetail/_/index.html`, RSC 数据文件同路回退;
//!   另支持"逐级父目录 `index.html`"形态的动态详情页
//! - `trailing_slash: true` 时无扩展名页面请求先 308 补斜杠 (只下发相对 `Location`)
//! - `/_next/static` 长期缓存 + immutable; HTML 硬化 no-store; RSC 短缓存; `sw.js` 强制 no-cache
//!   且缺失时绝不回退 HTML
//! - 未命中防软 404: 带扩展名的资源直接 404; 页面默认返回 `404.html` + 404 状态码, 不兜底根首页
//!   (兜底首页会让 Next 客户端 router 在错误 URL 上发起 RSC fetch 造成死循环); 纯 SPA 开 `spa_fallback`
//! - 未注册的 API 前缀返回 JSON 404, 防止接口路径被页面兜底吞掉
//! - HTML 写出前可经 `seo_inject` 钩子注入 `__SEO_*__` 占位符内容
//!
//! 直接请求 `.html` 文件 (如 `/about.html`) 与页面请求一样走 HTML 通道 (SEO 注入 + no-store),
//! 不按普通静态文件伺服。
//!
//! ```no_run
//! use std::sync::Arc;
//! use rust_web_utils::nextstatic::{Config, NextStatic};
//!
//! let web = NextStatic::new(Config {
//!     trailing_slash: true,
//!     seo_inject: Some(Arc::new(|_req, html| html)), // 按 req.uri 渲染占位符, 返回新内容
//!     ..Config::new("./web/out")
//! })
//! .expect("load web/out");
//!
//! // Axum: 先注册 /api 与 sitemap 等特殊路由, 其余交给 web
//! // let app = Router::new().nest("/api", api).fallback_service(web);
//! ```
//!
//! # 缓存
//!
//! [`NextStatic::new`] 遍历一次导出目录建立文件索引, 之后路径解析只查内存; HTML 与不超过 1MB 的静态文件
//! 首次读盘后留在内存 (两者共用总量上限 `html_cache_max_bytes`, 单文件上限用
//! [`NextStatic::with_max_cached_file_bytes`] 调整), 命中后不再访问磁盘。更大的文件、带 `Range` 的请求
//! 与总量满了之后的文件每次读盘流式输出。运行期替换导出目录后调用 [`NextStatic::reload`] 或重启;
//! 本地开发边构建边看效果时设 `disable_cache`。索引区分大小写 (各操作系统一致), 不展开符号链接目录。
//!
//! # 限制
//!
//! 动态段占位符回退只处理单级动态段 (最后一级目录替换为 `_`); 多级嵌套动态段应在外层路由先行改写。
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs/nextstatic>

mod paths;

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::request::Parts;
use http::{Request, Response, StatusCode};
use tower_service::Service;

use crate::statichost::{self, Precheck, Store, full_body, text};
pub use crate::statichost::{Body, SeoInject};
pub use paths::{HTML_NO_STORE, RSC_CACHE_CONTROL, RSC_VARY, is_rsc_payload, set_headers};

/// 自定义 404 处理器; 设置后未命中请求 (资源与页面) 全部交给它
pub type NotFoundHandler = Arc<dyn Fn(&Parts) -> Response<Bytes> + Send + Sync>;

/// 构造错误
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Root 不存在或不可读
    #[error("nextstatic: root {0:?}: {1}")]
    Root(PathBuf, #[source] io::Error),
    /// Root 不是目录
    #[error("nextstatic: root {0:?} is not a directory")]
    NotDir(PathBuf),
    /// 遍历建立文件索引失败
    #[error("nextstatic: index root {0:?}: {1}")]
    Index(PathBuf, #[source] io::Error),
}

/// 托管配置; 用 [`Config::new`] 指定导出目录, 其余按需覆盖
#[derive(Clone, Default)]
pub struct Config {
    /// Next.js export 产物目录 (`out/`), 必填
    pub root: PathBuf,
    /// 与 next.config 的 `trailingSlash: true` 对齐; 开启后无扩展名页面请求先 308 补斜杠
    pub trailing_slash: bool,
    /// 可选的 HTML 注入钩子, 写出任何 HTML 前调用 (含动态路由占位模板与 404 页)
    pub seo_inject: Option<SeoInject>,
    /// 命中这些前缀的请求返回 JSON 404, 不落页面兜底; `None` 默认 `["/api/"]`, `Some(vec![])` 关闭
    pub api_prefixes: Option<Vec<String>>,
    /// 页面未命中时兜底根 `index.html` 并返回 200 (纯 SPA 形态); 默认返回 `404.html` + 404
    pub spa_fallback: bool,
    /// 自定义 404 处理器, 替代默认的 `404.html` 逻辑
    pub not_found: Option<NotFoundHandler>,
    /// 关闭文件索引与内容缓存, 每次请求读盘; 只用于本地开发
    pub disable_cache: bool,
    /// 内容缓存 (HTML 与小静态文件共用) 的总量上限, 字节; 零默认 64MB, 负值关闭内容缓存
    /// (文件索引仍生效)。达到上限后未进缓存的文件每次读盘, 不做淘汰。
    /// 字段名沿用 0.1.3 及之前只缓存 HTML 时的叫法
    pub html_cache_max_bytes: i64,
}

impl Config {
    /// 以导出目录创建默认配置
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
            .field("trailing_slash", &self.trailing_slash)
            .field("seo_inject", &self.seo_inject.is_some())
            .field("api_prefixes", &self.api_prefixes)
            .field("spa_fallback", &self.spa_fallback)
            .field("not_found", &self.not_found.is_some())
            .field("disable_cache", &self.disable_cache)
            .field("html_cache_max_bytes", &self.html_cache_max_bytes)
            .finish()
    }
}

struct Inner {
    cfg: Config,
    api_prefixes: Vec<String>,
    store: Store,
}

/// Next.js 静态导出托管服务; `Clone` 共享同一份索引与缓存。
/// 实现 tower `Service<Request<B>>`, 也可直接调用 [`NextStatic::handle`]
#[derive(Clone)]
pub struct NextStatic {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for NextStatic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NextStatic")
            .field("cfg", &self.inner.cfg)
            .finish_non_exhaustive()
    }
}

const ROOT_INDEX: &str = "/index.html";

impl NextStatic {
    /// 创建托管服务; Root 不存在或不是目录时返回错误
    pub fn new(cfg: Config) -> Result<Self, Error> {
        let meta = std::fs::metadata(&cfg.root).map_err(|e| Error::Root(cfg.root.clone(), e))?;
        if !meta.is_dir() {
            return Err(Error::NotDir(cfg.root.clone()));
        }
        let api_prefixes = statichost::api_prefixes(cfg.api_prefixes.as_ref());
        let store = Store::new(cfg.root.clone(), cfg.disable_cache, cfg.html_cache_max_bytes);
        let this = Self {
            inner: Arc::new(Inner {
                cfg,
                api_prefixes,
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

    /// 重新遍历导出目录, 整体替换文件索引并清空内容缓存; 运行期替换导出产物后调用。
    /// 同步遍历磁盘, 在异步上下文里调用时放进 `spawn_blocking`; 可与请求处理并发, 失败时保留旧快照。
    /// `disable_cache` 模式下是空操作
    pub fn reload(&self) -> Result<(), Error> {
        self.inner
            .store
            .reload()
            .map_err(|e| Error::Index(self.inner.cfg.root.clone(), e))
    }

    async fn exists(&self, fs_path: &str) -> bool {
        self.inner.store.exists(fs_path).await
    }

    /// 处理一个请求。解析顺序: API 前缀 JSON 404 → 直接静态文件 → RSC 点号路径还原 →
    /// RSC 占位符回退 → trailing slash 规范化 → 目录 `index.html` → `<path>.html` →
    /// 动态路由占位符 HTML → 逐级父目录 `index.html` → 404 (或 SPA 兜底)
    pub async fn handle<B>(&self, req: Request<B>) -> Response<Body> {
        let (parts, body) = req.into_parts();
        drop(body); // 静态托管不读请求体; 立即释放, 返回的 future 不受请求体类型影响
        let (p, trailing_slash) = match statichost::precheck(&parts, &self.inner.api_prefixes) {
            Precheck::Path { path, trailing_slash } => (path, trailing_slash),
            Precheck::Respond(resp) => return resp,
        };

        if p == "/" {
            return self.serve_html(&parts, ROOT_INDEX, StatusCode::OK).await;
        }
        if !statichost::ext(&p).is_empty() {
            return self.serve_asset(&parts, &p).await;
        }
        self.serve_page(&parts, &p, trailing_slash).await
    }

    /// 带扩展名的资源: 直接文件 → RSC 点号路径还原 → RSC 占位符回退; 未命中硬 404,
    /// 绝不回退 HTML (防软 404, 也防 index.html 被当成 sw.js 注册)
    async fn serve_asset(&self, parts: &Parts, p: &str) -> Response<Body> {
        if statichost::ext(p).eq_ignore_ascii_case(".html") && self.exists(p).await {
            return self.serve_html(parts, p, StatusCode::OK).await;
        }
        if let Some(resp) = self.try_serve_file(parts, p, p).await {
            return resp;
        }
        if let Some(restored) = paths::restore_rsc_dot_path(p)
            && let Some(resp) = self.try_serve_file(parts, &restored, p).await
        {
            return resp;
        }
        if is_rsc_payload(p) {
            // 动态路由 RSC 数据文件: 真实 ID 目录映射回占位符目录
            if let Some(alt) = paths::placeholder_path(p) {
                if let Some(resp) = self.try_serve_file(parts, &alt, p).await {
                    return resp;
                }
                if let Some(restored) = paths::restore_rsc_dot_path(&alt)
                    && let Some(resp) = self.try_serve_file(parts, &restored, p).await
                {
                    return resp;
                }
            }
            // 父目录形态: /app/12345/index.txt -> /app/index.txt
            if let Some(parent) = paths::drop_last_dir(p)
                && let Some(resp) = self.try_serve_file(parts, &parent, p).await
            {
                return resp;
            }
        }
        self.not_found_asset(parts)
    }

    /// 无扩展名的页面: trailing slash 规范化 → 目录 index.html → `<path>.html` →
    /// 动态路由占位符 → 逐级父目录 → 404 / SPA 兜底
    async fn serve_page(&self, parts: &Parts, p: &str, has_trailing_slash: bool) -> Response<Body> {
        if self.inner.cfg.trailing_slash && !has_trailing_slash {
            return statichost::redirect(parts, &format!("{p}/"));
        }

        let index = statichost::join(p, "index.html");
        if let Some(resp) = self.try_serve_html(parts, &index).await {
            return resp;
        }
        // trailingSlash: false 导出形态: /about -> about.html
        if let Some(resp) = self.try_serve_html(parts, &format!("{p}.html")).await {
            return resp;
        }
        // 动态路由占位符目录: /voddetail/123/ -> /voddetail/_/index.html
        if let Some(alt) = paths::placeholder_path(&index)
            && let Some(resp) = self.try_serve_html(parts, &alt).await
        {
            return resp;
        }
        // 逐级父目录回退: /app/12345 -> /app/index.html; 不含根目录, 根首页兜底由 spa_fallback 控制
        let mut dir = paths::dir(p);
        while dir != "/" {
            if let Some(resp) = self.try_serve_html(parts, &statichost::join(dir, "index.html")).await {
                return resp;
            }
            dir = paths::dir(dir);
        }
        self.not_found_page(parts).await
    }

    /// 按静态文件伺服 `fs_path` (支持 Range 与条件请求); `header_path` 用于响应头分类 (原始请求路径)
    async fn try_serve_file(&self, parts: &Parts, fs_path: &str, header_path: &str) -> Option<Response<Body>> {
        self.inner
            .store
            .serve_file(parts, fs_path, |h| set_headers(h, header_path))
            .await
    }

    async fn try_serve_html(&self, parts: &Parts, fs_path: &str) -> Option<Response<Body>> {
        if !self.exists(fs_path).await {
            return None;
        }
        Some(self.serve_html(parts, fs_path, StatusCode::OK).await)
    }

    /// 输出 HTML 页面, 应用 SEO 钩子与硬化禁缓存
    async fn serve_html(&self, parts: &Parts, fs_path: &str, status: StatusCode) -> Response<Body> {
        let Ok(mut body) = self.inner.store.read_html(fs_path).await else {
            return self.not_found_asset(parts);
        };
        if let Some(inject) = &self.inner.cfg.seo_inject {
            body = inject(parts, body);
        }
        statichost::html_response(parts, body, status)
    }

    fn custom_not_found(&self, parts: &Parts) -> Option<Response<Body>> {
        self.inner.cfg.not_found.as_ref().map(|f| f(parts).map(full_body))
    }

    /// 资源类未命中: 自定义处理器或纯 404, 不回退 HTML; 带 no-store, 避免 CDN 缓存
    /// 部署切换期间的 404
    fn not_found_asset(&self, parts: &Parts) -> Response<Body> {
        statichost::no_store(
            self.custom_not_found(parts)
                .unwrap_or_else(|| text(StatusCode::NOT_FOUND, "404 page not found")),
        )
    }

    /// 页面类未命中: spa_fallback 时回退根 index.html (200); 否则按 404.html → 根 index.html
    /// 的顺序以 404 状态输出, 都缺失时纯 404
    async fn not_found_page(&self, parts: &Parts) -> Response<Body> {
        if let Some(resp) = self.custom_not_found(parts) {
            return resp;
        }
        if self.inner.cfg.spa_fallback && self.exists(ROOT_INDEX).await {
            return self.serve_html(parts, ROOT_INDEX, StatusCode::OK).await;
        }
        if self.exists("/404.html").await {
            return self.serve_html(parts, "/404.html", StatusCode::NOT_FOUND).await;
        }
        if self.exists(ROOT_INDEX).await {
            return self.serve_html(parts, ROOT_INDEX, StatusCode::NOT_FOUND).await;
        }
        text(StatusCode::NOT_FOUND, "404 page not found")
    }

    /// 导出目录
    pub fn root(&self) -> &Path {
        self.inner.store.root()
    }
}

impl<B: Send + 'static> Service<Request<B>> for NextStatic {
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
