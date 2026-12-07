//! bootutil 会修改进程级状态 (rlimit、panic hook、rustls provider), 放在独立测试二进制里。
#![cfg(feature = "bootutil")]

use rust_web_utils::bootutil::{Boot, NOFILE, Outcome, PANIC_HOOK};

// 只有一个测试函数: 各项都是进程级状态, 并行测试会互相干扰
#[test]
fn apply_twice_is_idempotent() {
    let first = Boot::new().apply();
    assert!(!first.has_failure(), "{first}");

    #[cfg(unix)]
    assert!(matches!(
        first.get(NOFILE),
        Some(Outcome::Applied(_) | Outcome::Unchanged(_))
    ));
    #[cfg(not(unix))]
    assert!(matches!(first.get(NOFILE), Some(Outcome::Skipped(_))));
    assert!(matches!(first.get(PANIC_HOOK), Some(Outcome::Applied(_))));

    // 第二次: 句柄上限已到硬上限, rustls 已安装
    let second = Boot::new().panic_hook(false).apply();
    #[cfg(unix)]
    assert!(matches!(second.get(NOFILE), Some(Outcome::Unchanged(_))), "{second}");
    assert_eq!(second.get(PANIC_HOOK), Some(&Outcome::Skipped("disabled".into())));
    #[cfg(feature = "bootutil-rustls")]
    {
        use rust_web_utils::bootutil::RUSTLS;
        assert_eq!(first.get(RUSTLS), Some(&Outcome::Applied("aws-lc-rs".into())));
        assert!(matches!(second.get(RUSTLS), Some(Outcome::Unchanged(_))));
    }

    // 无全局 subscriber 时 hook 回退原 hook, panic 仍可被捕获, hook 内不会二次 panic
    let r = std::panic::catch_unwind(|| panic!("boom"));
    assert!(r.is_err());
}
