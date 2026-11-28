//! 业务时区管理与时间边界计算。
//!
//! 容器内默认时区为 UTC, 依赖运行环境本地时区 (`Local::now()`) 会导致"在我机器上是对的"问题。
//! 本模块要求在程序入口显式初始化业务时区, 之后全项目通过 [`loc`] / [`now`] 使用统一时区。
//! 时区数据由 `chrono-tz` 编译进二进制, 镜像无需安装 tzdata。
//!
//! ```
//! use rust_web_utils::timex;
//!
//! // main 入口: 加载失败直接 panic, 不静默回退 UTC
//! timex::must_init("Asia/Shanghai");
//!
//! let today = timex::start_of_day(&timex::now());
//! let s = timex::format_rfc3339(&today);
//! assert!(s.ends_with("T00:00:00+08:00"));
//! ```
//!
//! 存储层约定: 数据库时间字段一律存 UTC (`timestamptz`), 只在接口出口换算业务时区。
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs/timex>

use std::sync::{PoisonError, RwLock};

use chrono::{
    DateTime, Datelike, Duration, FixedOffset, LocalResult, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc,
};
use chrono_tz::Tz;

/// 时区加载错误
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("timex: load location {0:?}: unknown IANA time zone")]
pub struct Error(pub String);

static APP_LOC: RwLock<Option<Tz>> = RwLock::new(None);

/// 加载并设置全局业务时区 (IANA 名称, 如 `Asia/Shanghai`), 应在程序入口调用一次;
/// 失败时调用方应视为致命错误退出, 不要静默回退 UTC
pub fn init(name: &str) -> Result<(), Error> {
    let tz: Tz = name.parse().map_err(|_| Error(name.to_owned()))?;
    *APP_LOC.write().unwrap_or_else(PoisonError::into_inner) = Some(tz);
    Ok(())
}

/// 同 [`init`], 失败时 panic; 用于程序入口的快捷初始化
pub fn must_init(name: &str) {
    if let Err(e) = init(name) {
        panic!("{e}");
    }
}

/// 返回全局业务时区; 未调用 [`init`] / [`must_init`] 时 panic,
/// 强制暴露初始化遗漏而不是静默用错时区
pub fn loc() -> Tz {
    APP_LOC
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .expect("timex: not initialized, call timex::init or timex::must_init at startup")
}

/// 业务时区下的当前时间
pub fn now() -> DateTime<Tz> {
    Utc::now().with_timezone(&loc())
}

/// 把任意时区的时间换算到业务时区
pub fn in_loc<T: TimeZone>(t: &DateTime<T>) -> DateTime<Tz> {
    t.with_timezone(&loc())
}

/// 把业务时区的本地时刻落成绝对时间; 夏令时重叠取较早者, 跳空时向后顺延到首个存在的时刻
fn resolve(tz: Tz, local: NaiveDateTime) -> DateTime<Tz> {
    let mut candidate = local;
    // 跳空最长不超过数小时, 逐分钟顺延足够且有上界
    for _ in 0..(24 * 60) {
        match tz.from_local_datetime(&candidate) {
            LocalResult::Single(t) => return t,
            LocalResult::Ambiguous(earliest, _) => return earliest,
            LocalResult::None => candidate += Duration::minutes(1),
        }
    }
    // 不可达: IANA 时区不存在整天跳空; 兜底按 UTC 偏移解释
    tz.from_utc_datetime(&local)
}

fn midnight(tz: Tz, date: NaiveDate) -> DateTime<Tz> {
    resolve(tz, date.and_time(chrono::NaiveTime::MIN))
}

/// `t` 所在自然日的起点 (业务时区 00:00:00)
pub fn start_of_day<T: TimeZone>(t: &DateTime<T>) -> DateTime<Tz> {
    let tz = loc(); // 只读一次, 避免运行期切换时区时换算与构造用了不同时区
    midnight(tz, t.with_timezone(&tz).date_naive())
}

/// `t` 所在自然周的起点 (业务时区周一 00:00:00)
pub fn start_of_week<T: TimeZone>(t: &DateTime<T>) -> DateTime<Tz> {
    let tz = loc();
    let date = t.with_timezone(&tz).date_naive();
    let monday = date - Duration::days(i64::from(date.weekday().num_days_from_monday()));
    midnight(tz, monday)
}

/// `t` 所在自然月的起点 (业务时区 1 号 00:00:00)
pub fn start_of_month<T: TimeZone>(t: &DateTime<T>) -> DateTime<Tz> {
    let tz = loc();
    let date = t.with_timezone(&tz).date_naive();
    let first = date.with_day(1).unwrap_or(date);
    midnight(tz, first)
}

/// 按业务时区输出 RFC3339 字符串 (秒级精度, 零偏移写 `Z`), 用于对外接口的时间字段
pub fn format_rfc3339<T: TimeZone>(t: &DateTime<T>) -> String {
    t.with_timezone(&loc()).to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// 解析 RFC3339 时间字符串 (必须带时区偏移, 允许小数秒), 用于接收接口入参;
/// 不接受省略时区的裸时间字符串
pub fn parse_rfc3339(s: &str) -> Result<DateTime<FixedOffset>, chrono::ParseError> {
    DateTime::parse_from_rfc3339(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 全局时区是进程级状态, 所有用例统一使用 Asia/Shanghai, 避免并行测试互相覆盖
    fn setup() {
        must_init("Asia/Shanghai");
    }

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn init_rejects_unknown() {
        assert_eq!(init("Mars/Olympus").unwrap_err(), Error("Mars/Olympus".into()));
        assert!(init("").is_err());
    }

    #[test]
    fn boundaries() {
        setup();
        // UTC 2024-03-03 18:30 = 上海 2024-03-04 02:30 (周一)
        let t = utc("2024-03-03T18:30:00Z");
        assert_eq!(format_rfc3339(&start_of_day(&t)), "2024-03-04T00:00:00+08:00");
        assert_eq!(format_rfc3339(&start_of_week(&t)), "2024-03-04T00:00:00+08:00");
        assert_eq!(format_rfc3339(&start_of_month(&t)), "2024-03-01T00:00:00+08:00");

        // 周日折算到本周一
        let sunday = utc("2024-03-10T12:00:00Z");
        assert_eq!(format_rfc3339(&start_of_week(&sunday)), "2024-03-04T00:00:00+08:00");
        // 跨月的周
        let fri = utc("2024-03-01T04:00:00Z");
        assert_eq!(format_rfc3339(&start_of_week(&fri)), "2024-02-26T00:00:00+08:00");
    }

    #[test]
    fn dst_gap_resolves_forward() {
        // America/New_York 2024-03-10 02:00 跳到 03:00
        let ny: Tz = "America/New_York".parse().unwrap();
        let gap = NaiveDate::from_ymd_opt(2024, 3, 10)
            .unwrap()
            .and_hms_opt(2, 30, 0)
            .unwrap();
        assert_eq!(resolve(ny, gap).to_rfc3339(), "2024-03-10T03:00:00-04:00");
        // 秋季重叠取较早者
        let overlap = NaiveDate::from_ymd_opt(2024, 11, 3)
            .unwrap()
            .and_hms_opt(1, 30, 0)
            .unwrap();
        assert_eq!(resolve(ny, overlap).to_rfc3339(), "2024-11-03T01:30:00-04:00");
    }

    #[test]
    fn rfc3339() {
        setup();
        assert_eq!(
            format_rfc3339(&utc("2024-01-01T00:00:00Z")),
            "2024-01-01T08:00:00+08:00"
        );
        assert!(format_rfc3339(&now()).ends_with("+08:00"));
        assert_eq!(
            in_loc(&utc("2024-01-01T00:00:00Z")).to_rfc3339(),
            "2024-01-01T08:00:00+08:00"
        );

        let parsed = parse_rfc3339("2024-05-01T10:00:00.123+09:00").unwrap();
        assert_eq!(parsed.with_timezone(&Utc), utc("2024-05-01T01:00:00.123Z"));
        assert!(parse_rfc3339("2024-05-01T10:00:00").is_err());
        assert!(parse_rfc3339("2024-05-01").is_err());
    }
}
