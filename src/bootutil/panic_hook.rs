//! panic 改走 `tracing::error!`。
//!
//! 默认 hook 往 stderr 写纯文本, 与 JSON 日志不在同一结构里, 日志平台按字段检索时漏掉。
//! 这里记 `thread` / `location` 字段, 设置了 `RUST_BACKTRACE` 时附 `backtrace`。
//! 还没有全局 tracing subscriber 时回退到原 hook, 保证 panic 信息不丢。

use std::any::Any;
use std::backtrace::{Backtrace, BacktraceStatus};
use std::panic;

use super::Outcome;

pub(super) fn apply() -> Outcome {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if !tracing::dispatcher::has_been_set() {
            previous(info);
            return;
        }
        let message = payload_str(info.payload());
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_default();
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("<unnamed>");
        let backtrace = Backtrace::capture();
        if backtrace.status() == BacktraceStatus::Captured {
            tracing::error!(target: "panic", thread, location, backtrace = %backtrace, "panicked: {message}");
        } else {
            tracing::error!(target: "panic", thread, location, "panicked: {message}");
        }
    }));
    Outcome::Applied("tracing".into())
}

fn payload_str(payload: &(dyn Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s
    } else {
        "Box<dyn Any>"
    }
}

#[cfg(test)]
mod tests {
    use super::payload_str;

    #[test]
    fn payload_kinds() {
        let a: Box<dyn std::any::Any + Send> = Box::new("static");
        let b: Box<dyn std::any::Any + Send> = Box::new(String::from("owned"));
        let c: Box<dyn std::any::Any + Send> = Box::new(42_u8);
        assert_eq!(payload_str(a.as_ref()), "static");
        assert_eq!(payload_str(b.as_ref()), "owned");
        assert_eq!(payload_str(c.as_ref()), "Box<dyn Any>");
    }
}
