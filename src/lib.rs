//! rust-web-utils: CZL Web 服务的公共工具库, 与 Go 版
//! [go-web-utils](https://github.com/woodchen-ink/go-web-utils) 语义对齐。
//!
//! 基于 [`http`] crate 的通用类型 (`HeaderMap` / `Request` / `Response`) 实现,
//! 不绑定具体框架; 开启 `axum` feature 后提供 Axum 集成, `tower` feature 提供
//! tower 中间件。
//!
//! | 模块 | 用途 | feature |
//! |------|------|---------|
//! | [`iputil`] | 客户端真实 IP、可信代理、IP 校验与 CIDR | `iputil` |
//! | [`uautil`] | 机器人 / 浏览器识别与拦截中间件 | `uautil` (`tower` 开中间件) |
//! | [`resputil`] | 统一 JSON 响应 `{ code, data, msg }` | `resputil` |
//! | [`timex`] | 业务时区初始化与自然日 / 周 / 月边界 | `timex` |
//! | [`cookieutil`] | 安全默认值的认证 Cookie 与 CSRF double-submit | `cookieutil` |
//! | [`cronutil`] | 空轮退避、防重叠、去抖聚合队列 | `cronutil` |
//! | [`nextstatic`] | Next.js 15/16 静态导出托管 | `nextstatic` |
//! | [`rrstatic`] | React Router 框架模式 (`ssr: false` + `prerender`) 产物托管 | `rrstatic` |
//! | [`mdutil`] | 中文友好的 Markdown 渲染 (GFM、脚注、保留中文的标题 id) | `mdutil` |
//! | [`bootutil`] | 启动默认调优: 句柄上限、panic 日志、rustls 加密后端 | `bootutil` (`bootutil-rustls` 开 rustls 项) |
//!
//! 默认开启全部模块 (不含 `axum` / `tower`)。按需裁剪:
//!
//! ```toml
//! [dependencies]
//! rust-web-utils = { version = "0.1", default-features = false, features = ["iputil", "resputil", "axum"] }
//! ```
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs>
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(feature = "bootutil")]
pub mod bootutil;
#[cfg(feature = "cookieutil")]
pub mod cookieutil;
#[cfg(feature = "cronutil")]
pub mod cronutil;
#[cfg(feature = "iputil")]
pub mod iputil;
#[cfg(feature = "mdutil")]
pub mod mdutil;
#[cfg(feature = "nextstatic")]
pub mod nextstatic;
#[cfg(feature = "resputil")]
pub mod resputil;
#[cfg(feature = "rrstatic")]
pub mod rrstatic;
#[cfg(any(feature = "nextstatic", feature = "rrstatic"))]
mod statichost;
#[cfg(feature = "timex")]
pub mod timex;
#[cfg(feature = "uautil")]
pub mod uautil;
