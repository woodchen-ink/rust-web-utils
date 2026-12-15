//! 条件请求判定 (RFC 9110 §13.2.2), 规则与 tower-http `ServeFile` 一致, 让内存直出与读盘两条路径
//! 对同一请求给出相同的 200 / 304 / 412

use http::HeaderMap;
use http::header::{HeaderValue, IF_MATCH, IF_MODIFIED_SINCE, IF_NONE_MATCH, IF_UNMODIFIED_SINCE};
use httpdate::HttpDate;

/// 条件请求的判定结果
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// 照常输出文件
    Proceed,
    /// 304
    NotModified,
    /// 412
    PreconditionFailed,
}

/// 按 `If-Match` → `If-Unmodified-Since` (无 `If-Match` 时) → `If-None-Match` →
/// `If-Modified-Since` (无 `If-None-Match` 时) 的顺序判定; 空的 ETag 头与解析不了的日期视同未携带
pub(super) fn check(req: &HeaderMap, etag: Option<&HeaderValue>, last_modified: Option<HttpDate>) -> Verdict {
    if let Some(if_match) = non_empty(req, IF_MATCH) {
        // 强比较; 文件没有 ETag 时视为没有当前表示, 条件不成立
        let passes = etag.is_some_and(|etag| if_match == b"*" || any_etag(if_match, |tag| strong_eq(etag, tag)));
        if !passes {
            return Verdict::PreconditionFailed;
        }
    } else if let Some(since) = date(req, IF_UNMODIFIED_SINCE)
        && last_modified.is_some_and(|lm| since < lm)
    {
        return Verdict::PreconditionFailed;
    }

    if let Some(if_none_match) = non_empty(req, IF_NONE_MATCH) {
        // 弱比较; 文件没有 ETag 时条件恒成立, 照常输出
        let matched =
            etag.is_some_and(|etag| if_none_match == b"*" || any_etag(if_none_match, |tag| weak_eq(etag, tag)));
        if matched {
            return Verdict::NotModified;
        }
    } else if let Some(since) = date(req, IF_MODIFIED_SINCE)
        && last_modified.is_some_and(|lm| since >= lm)
    {
        return Verdict::NotModified;
    }
    Verdict::Proceed
}

fn non_empty(req: &HeaderMap, name: http::HeaderName) -> Option<&[u8]> {
    req.get(name).map(HeaderValue::as_bytes).filter(|v| !v.is_empty())
}

fn date(req: &HeaderMap, name: http::HeaderName) -> Option<HttpDate> {
    req.get(name)?.to_str().ok()?.parse().ok()
}

fn strong_eq(etag: &HeaderValue, other: &[u8]) -> bool {
    !other.starts_with(b"W/") && etag.as_bytes() == other
}

fn weak_eq(etag: &HeaderValue, other: &[u8]) -> bool {
    let this = etag.as_bytes();
    this.strip_prefix(b"W/").unwrap_or(this) == other.strip_prefix(b"W/").unwrap_or(other)
}

/// 逐个取出逗号分隔的 ETag (引号内的逗号不切分, 两端空白去掉), 任一满足 `pred` 即为真
fn any_etag(header: &[u8], mut pred: impl FnMut(&[u8]) -> bool) -> bool {
    let mut start = 0;
    let mut in_quotes = false;
    for (i, b) in header.iter().enumerate() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b',' if !in_quotes => {
                let tag = header[start..i].trim_ascii();
                if !tag.is_empty() && pred(tag) {
                    return true;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tag = header[start..].trim_ascii();
    !tag.is_empty() && pred(tag)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    const ETAG: &str = "\"67a1.00000000-1f\"";

    fn verdict(headers: &[(http::HeaderName, &str)], etag: Option<&str>, lm: Option<HttpDate>) -> Verdict {
        let mut req = HeaderMap::new();
        for (k, v) in headers {
            req.insert(k, HeaderValue::from_str(v).unwrap());
        }
        let etag = etag.map(|e| HeaderValue::from_str(e).unwrap());
        check(&req, etag.as_ref(), lm)
    }

    fn at(secs: u64) -> HttpDate {
        HttpDate::from(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
    }

    #[test]
    fn etag_conditions() {
        let lm = Some(at(1000));
        for (name, value, want) in [
            (IF_NONE_MATCH, ETAG, Verdict::NotModified),
            (IF_NONE_MATCH, "W/\"67a1.00000000-1f\"", Verdict::NotModified),
            (IF_NONE_MATCH, "\"a,b\" ,\t\"67a1.00000000-1f\"", Verdict::NotModified),
            (IF_NONE_MATCH, "*", Verdict::NotModified),
            (IF_NONE_MATCH, "\"other\"", Verdict::Proceed),
            (IF_MATCH, ETAG, Verdict::Proceed),
            (IF_MATCH, "*", Verdict::Proceed),
            (IF_MATCH, "W/\"67a1.00000000-1f\"", Verdict::PreconditionFailed),
            (IF_MATCH, "\"other\"", Verdict::PreconditionFailed),
        ] {
            assert_eq!(
                verdict(&[(name.clone(), value)], Some(ETAG), lm),
                want,
                "{name}: {value}"
            );
        }
        // 文件没有 ETag: If-Match 不成立, If-None-Match 恒成立
        assert_eq!(verdict(&[(IF_MATCH, "*")], None, lm), Verdict::PreconditionFailed);
        assert_eq!(verdict(&[(IF_NONE_MATCH, "*")], None, lm), Verdict::Proceed);
    }

    #[test]
    fn date_conditions() {
        let (before, same, after) = (
            "Thu, 01 Jan 1970 00:16:39 GMT",
            "Thu, 01 Jan 1970 00:16:40 GMT",
            "Thu, 01 Jan 1970 00:16:41 GMT",
        );
        let lm = Some(at(1000));
        for (name, value, want) in [
            (IF_MODIFIED_SINCE, before, Verdict::Proceed),
            (IF_MODIFIED_SINCE, same, Verdict::NotModified),
            (IF_MODIFIED_SINCE, after, Verdict::NotModified),
            (IF_MODIFIED_SINCE, "not a date", Verdict::Proceed),
            (IF_UNMODIFIED_SINCE, before, Verdict::PreconditionFailed),
            (IF_UNMODIFIED_SINCE, same, Verdict::Proceed),
            (IF_UNMODIFIED_SINCE, "not a date", Verdict::Proceed),
        ] {
            assert_eq!(
                verdict(&[(name.clone(), value)], Some(ETAG), lm),
                want,
                "{name}: {value}"
            );
        }
        // 没有修改时间: 两个日期条件都不生效
        assert_eq!(verdict(&[(IF_MODIFIED_SINCE, after)], None, None), Verdict::Proceed);
        assert_eq!(verdict(&[(IF_UNMODIFIED_SINCE, before)], None, None), Verdict::Proceed);
    }

    #[test]
    fn precedence() {
        let lm = Some(at(1000));
        let after = "Thu, 01 Jan 1970 00:16:41 GMT";
        let before = "Thu, 01 Jan 1970 00:16:39 GMT";
        // 带 If-None-Match 时忽略 If-Modified-Since
        let got = verdict(
            &[(IF_NONE_MATCH, "\"other\""), (IF_MODIFIED_SINCE, after)],
            Some(ETAG),
            lm,
        );
        assert_eq!(got, Verdict::Proceed);
        // 带 If-Match 时忽略 If-Unmodified-Since
        let got = verdict(&[(IF_MATCH, ETAG), (IF_UNMODIFIED_SINCE, before)], Some(ETAG), lm);
        assert_eq!(got, Verdict::Proceed);
        // 412 先于 304
        let got = verdict(&[(IF_MATCH, "\"other\""), (IF_NONE_MATCH, ETAG)], Some(ETAG), lm);
        assert_eq!(got, Verdict::PreconditionFailed);
    }
}
