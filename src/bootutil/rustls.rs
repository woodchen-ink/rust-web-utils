//! 安装 rustls 进程级加密后端 aws-lc-rs。
//!
//! 依赖图里同时出现 aws-lc-rs 与 ring (如 reqwest 0.13 用前者、某些 WebSocket 库用后者) 时,
//! rustls 无法自动选择, 首次建 TLS 连接即 panic。启动时显式安装一个即可;
//! 已有其它代码先装过则保持不动。

use rustls::crypto::{CryptoProvider, aws_lc_rs};

use super::Outcome;

pub(super) fn apply() -> Outcome {
    if CryptoProvider::get_default().is_some() {
        return Outcome::Unchanged("already installed".into());
    }
    match aws_lc_rs::default_provider().install_default() {
        Ok(()) => Outcome::Applied("aws-lc-rs".into()),
        // 与其它线程并发安装时对方先完成
        Err(_) => Outcome::Unchanged("already installed".into()),
    }
}
