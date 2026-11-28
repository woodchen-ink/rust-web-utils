//! 带安全默认值的认证 Cookie 与 CSRF double-submit 防护。
//!
//! 安全基线:
//!
//! - 认证 Cookie 强制 `HttpOnly`, 前端脚本不可读, 防 XSS 窃取
//! - 生产环境设 `secure: true`, 仅走 HTTPS
//! - `SameSite` 默认 `Lax`, 跨站场景显式指定
//! - CSRF 用 double-submit: 随机 token 同时写入可读 Cookie `csrf_token` 与请求头
//!   `X-CSRF-Token`, 服务端恒定时间比较两者
//!
//! 函数直接写 `http::HeaderMap` (追加 `Set-Cookie`), Axum 里可与响应体组成元组返回:
//!
//! ```
//! use std::time::Duration;
//! use http::HeaderMap;
//! use rust_web_utils::cookieutil::{self, Options};
//!
//! let opts = Options { secure: true, max_age: Some(Duration::from_secs(7 * 86400)), ..Default::default() };
//! let mut headers = HeaderMap::new();
//! cookieutil::set_auth(&mut headers, "session_id", "s3cr3t", &opts).unwrap();
//!
//! let token = cookieutil::new_csrf_token().unwrap();
//! cookieutil::set_csrf(&mut headers, &token, &opts).unwrap();
//! assert_eq!(headers.get_all("set-cookie").iter().count(), 2);
//! ```
//!
//! 完整文档: <https://rust-web-utils.czl.net/docs/cookieutil>

use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http::HeaderMap;
use http::header::{COOKIE, HeaderValue, SET_COOKIE};
use subtle::ConstantTimeEq;

/// CSRF token 的默认 Cookie 名
pub const DEFAULT_CSRF_COOKIE: &str = "csrf_token";

/// CSRF token 的默认请求头名
pub const DEFAULT_CSRF_HEADER: &str = "X-CSRF-Token";

/// Cookie 错误
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Cookie 名不是合法 token
    #[error("cookieutil: invalid cookie name {0:?}")]
    InvalidName(String),
    /// Domain / Path 含非法字符
    #[error("cookieutil: invalid cookie attribute {0:?}")]
    InvalidAttribute(String),
    /// 系统随机数源不可用
    #[error("cookieutil: generate csrf token: {0}")]
    Random(String),
}

/// `SameSite` 属性
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SameSite {
    /// `SameSite=Lax` (默认)
    #[default]
    Lax,
    /// `SameSite=Strict`
    Strict,
    /// `SameSite=None`; 浏览器要求同时 `secure: true`
    None,
}

impl SameSite {
    fn as_str(self) -> &'static str {
        match self {
            SameSite::Lax => "Lax",
            SameSite::Strict => "Strict",
            SameSite::None => "None",
        }
    }
}

/// Cookie 下发选项; `Default` 即 `Path=/`、`SameSite=Lax`、会话级有效期
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// `Domain`; 空串不写
    pub domain: String,
    /// `Path`; 空串默认 `/`
    pub path: String,
    /// `Secure`; 生产环境必须为 `true`
    pub secure: bool,
    /// `SameSite`
    pub same_site: SameSite,
    /// 有效期 (按整秒截断); `None` 或不足 1 秒为会话 Cookie (随浏览器关闭失效)
    pub max_age: Option<Duration>,
}

/// 下发认证 Cookie, 强制 `HttpOnly` (调用方无法关闭), 用于 session id / 登录凭证等敏感值
pub fn set_auth(headers: &mut HeaderMap, name: &str, value: &str, opts: &Options) -> Result<(), Error> {
    append(
        headers,
        name,
        value,
        opts,
        true,
        opts.max_age.filter(|d| d.as_secs() > 0).map(Expiry::After),
    )
}

/// 清除 Cookie (`Max-Age=0` + 过期时间置于 1970); `domain` / `path` 必须与下发时一致才能生效
pub fn clear(headers: &mut HeaderMap, name: &str, opts: &Options) -> Result<(), Error> {
    append(headers, name, "", opts, true, Some(Expiry::Expired))
}

/// 生成 32 字节加密随机 CSRF token (base64url 无填充编码)
pub fn new_csrf_token() -> Result<String, Error> {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).map_err(|e| Error::Random(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

/// 下发 CSRF Cookie (名为 [`DEFAULT_CSRF_COOKIE`]); 特意不设 `HttpOnly`,
/// 前端读取它并在写操作请求时放入 [`DEFAULT_CSRF_HEADER`] 请求头
pub fn set_csrf(headers: &mut HeaderMap, token: &str, opts: &Options) -> Result<(), Error> {
    append(
        headers,
        DEFAULT_CSRF_COOKIE,
        token,
        opts,
        false,
        opts.max_age.filter(|d| d.as_secs() > 0).map(Expiry::After),
    )
}

/// 按默认 Cookie 名与请求头名做 double-submit 校验
pub fn validate_csrf(headers: &HeaderMap) -> bool {
    validate_csrf_names(headers, DEFAULT_CSRF_COOKIE, DEFAULT_CSRF_HEADER)
}

/// 校验 CSRF token: Cookie 与请求头都存在、非空且恒定时间比较一致时通过; 任一缺失即失败
pub fn validate_csrf_names(headers: &HeaderMap, cookie_name: &str, header_name: &str) -> bool {
    let Some(cookie) = cookie_value(headers, cookie_name).filter(|v| !v.is_empty()) else {
        return false;
    };
    let Some(header) = headers
        .get(header_name)
        .map(HeaderValue::as_bytes)
        .filter(|v| !v.is_empty())
    else {
        return false;
    };
    cookie.as_bytes().ct_eq(header).into()
}

/// 读取请求 `Cookie` 头中名为 `name` 的首个值 (去掉一层双引号); 缺失时返回 `None`
pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v))
}

enum Expiry {
    After(Duration),
    Expired,
}

fn append(
    headers: &mut HeaderMap,
    name: &str,
    value: &str,
    opts: &Options,
    http_only: bool,
    expiry: Option<Expiry>,
) -> Result<(), Error> {
    if name.is_empty() || !name.bytes().all(is_token_byte) {
        return Err(Error::InvalidName(name.to_owned()));
    }
    let path = if opts.path.is_empty() { "/" } else { opts.path.as_str() };
    for attr in [path, opts.domain.as_str()] {
        if attr.bytes().any(|b| b == b';' || !(0x20..0x7f).contains(&b)) {
            return Err(Error::InvalidAttribute(attr.to_owned()));
        }
    }

    let mut s = format!("{name}={}", sanitize_value(value));
    let _ = write!(s, "; Path={path}");
    if !opts.domain.is_empty() {
        let _ = write!(s, "; Domain={}", opts.domain.trim_start_matches('.'));
    }
    match expiry {
        Some(Expiry::After(d)) => {
            let expires = SystemTime::now() + d;
            let _ = write!(
                s,
                "; Expires={}; Max-Age={}",
                httpdate::fmt_http_date(expires),
                d.as_secs()
            );
        }
        Some(Expiry::Expired) => {
            let _ = write!(
                s,
                "; Expires={}; Max-Age=0",
                httpdate::fmt_http_date(SystemTime::UNIX_EPOCH)
            );
        }
        None => {}
    }
    if http_only {
        s.push_str("; HttpOnly");
    }
    if opts.secure {
        s.push_str("; Secure");
    }
    let _ = write!(s, "; SameSite={}", opts.same_site.as_str());

    let value = HeaderValue::from_str(&s).map_err(|_| Error::InvalidAttribute(s.clone()))?;
    headers.append(SET_COOKIE, value);
    Ok(())
}

/// RFC 7230 token 字符
fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// 与 Go `http.SetCookie` 一致: 丢弃 cookie-octet 之外的字符; 含空格或逗号时整体加双引号
fn sanitize_value(v: &str) -> String {
    let ok = |c: char| {
        c == ' ' || c == ',' || (c.is_ascii() && (0x21..0x7f).contains(&(c as u8)) && c != '"' && c != ';' && c != '\\')
    };
    let cleaned: String = v.chars().filter(|c| ok(*c)).collect();
    if cleaned.contains(' ') || cleaned.contains(',') {
        format!("\"{cleaned}\"")
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_cookies(h: &HeaderMap) -> Vec<String> {
        h.get_all(SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn auth_cookie_defaults() {
        let mut h = HeaderMap::new();
        set_auth(&mut h, "sid", "abc", &Options::default()).unwrap();
        assert_eq!(set_cookies(&h), ["sid=abc; Path=/; HttpOnly; SameSite=Lax"]);
    }

    #[test]
    fn auth_cookie_full() {
        let mut h = HeaderMap::new();
        let opts = Options {
            domain: ".example.com".into(),
            path: "/app".into(),
            secure: true,
            same_site: SameSite::Strict,
            max_age: Some(Duration::from_secs(3600)),
        };
        set_auth(&mut h, "sid", "abc", &opts).unwrap();
        let c = &set_cookies(&h)[0];
        assert!(c.starts_with("sid=abc; Path=/app; Domain=example.com; Expires="), "{c}");
        assert!(c.ends_with("; Max-Age=3600; HttpOnly; Secure; SameSite=Strict"), "{c}");
    }

    #[test]
    fn sub_second_max_age_is_session() {
        let mut h = HeaderMap::new();
        let opts = Options {
            max_age: Some(Duration::from_millis(500)),
            ..Default::default()
        };
        set_auth(&mut h, "sid", "abc", &opts).unwrap();
        assert_eq!(set_cookies(&h), ["sid=abc; Path=/; HttpOnly; SameSite=Lax"]);
    }

    #[test]
    fn clear_cookie() {
        let mut h = HeaderMap::new();
        clear(
            &mut h,
            "sid",
            &Options {
                secure: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            set_cookies(&h),
            ["sid=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; HttpOnly; Secure; SameSite=Lax"]
        );
    }

    #[test]
    fn csrf_cookie_is_readable() {
        let mut h = HeaderMap::new();
        set_csrf(&mut h, "tok", &Options::default()).unwrap();
        assert_eq!(set_cookies(&h), ["csrf_token=tok; Path=/; SameSite=Lax"]);
    }

    #[test]
    fn rejects_invalid_input() {
        let mut h = HeaderMap::new();
        assert!(matches!(
            set_auth(&mut h, "bad name", "v", &Options::default()),
            Err(Error::InvalidName(_))
        ));
        assert!(matches!(
            set_auth(&mut h, "", "v", &Options::default()),
            Err(Error::InvalidName(_))
        ));
        let bad_path = Options {
            path: "/a;b".into(),
            ..Default::default()
        };
        assert!(matches!(
            set_auth(&mut h, "sid", "v", &bad_path),
            Err(Error::InvalidAttribute(_))
        ));
        assert!(h.is_empty());
    }

    #[test]
    fn sanitizes_values() {
        assert_eq!(sanitize_value("a;b\"c\\d"), "abcd");
        assert_eq!(sanitize_value("a b"), "\"a b\"");
        assert_eq!(sanitize_value("中文x"), "x");
    }

    #[test]
    fn csrf_token_shape() {
        let a = new_csrf_token().unwrap();
        let b = new_csrf_token().unwrap();
        assert_eq!(a.len(), 43);
        assert_ne!(a, b);
        assert!(a.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'));
    }

    fn req(cookie: Option<&str>, header: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(c) = cookie {
            h.insert(COOKIE, c.parse().unwrap());
        }
        if let Some(v) = header {
            h.insert("x-csrf-token", v.parse().unwrap());
        }
        h
    }

    #[test]
    fn validate() {
        let cases = [
            (Some("sid=1; csrf_token=tok"), Some("tok"), true),
            (Some("csrf_token=\"tok\""), Some("tok"), true),
            (Some("csrf_token=tok"), Some("other"), false),
            (Some("csrf_token=tok"), Some("tok2"), false),
            (Some("csrf_token=tok"), None, false),
            (None, Some("tok"), false),
            (Some("csrf_token="), Some(""), false),
            (Some("xcsrf_token=tok"), Some("tok"), false),
            (Some("a=1;  csrf_token = tok "), Some("tok"), true),
        ];
        for (cookie, header, want) in cases {
            assert_eq!(validate_csrf(&req(cookie, header)), want, "{cookie:?} {header:?}");
        }

        let mut h = req(Some("my_csrf=t1"), None);
        h.insert("x-my-csrf", "t1".parse().unwrap());
        assert!(validate_csrf_names(&h, "my_csrf", "X-My-CSRF"));
    }
}
