use std::borrow::Cow;
use std::net::{IpAddr, SocketAddr};

use http::{HeaderMap, Request};

/// 按优先级排列的单值客户端 IP 头 (小写头名, 是否附带端口);
/// `X-Forwarded-For` 与直连地址排在其后, 由 [`client_ip`] 单独处理。
///
/// 只收 CDN 厂商自己的头。`X-Real-IP` 不在其中 (0.2.0 移除): 它不属于任何一家 CDN,
/// CDN 不会覆盖访客自带的值, 放在清单里等于让访客直接指定结果; 自建 nginx 明确 set 了它的部署用
/// `TrustedProxies::new("X-Real-IP", …)`
const CLIENT_IP_HEADERS: [(&str, bool); 10] = [
    ("cf-connecting-ip", false),         // Cloudflare
    ("eo-client-ip", false),             // 腾讯云 EdgeOne
    ("ali-cdn-real-ip", false),          // 阿里云 CDN
    ("x-hw-real-ip", false),             // 华为云 CDN
    ("baidu-real-ip", false),            // 百度云 CDN
    ("x-qiniu-cdn-real-ip", false),      // 七牛云 CDN
    ("cdn-real-ip", false),              // 网宿 CDN
    ("fastly-client-ip", false),         // Fastly
    ("cloudfront-viewer-address", true), // AWS CloudFront, 值为 "IP:port"
    ("x-azure-clientip", false),         // Azure Front Door
];

/// 取头的首个值; 缺失或为空时返回 `None`。非 UTF-8 字节按有损转换处理, 不丢弃整个头:
/// 代理会把客户端伪造的脏值与真实 IP 拼在同一行 (如 nginx `$proxy_add_x_forwarded_for`)
pub(super) fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<Cow<'a, str>> {
    headers
        .get(name)
        .filter(|v| !v.is_empty())
        .map(|v| String::from_utf8_lossy(v.as_bytes()))
}

/// 获取客户端真实 IP, 支持各家 CDN 与代理场景, 按模块文档所列优先级取值。
///
/// `remote` 为直连地址 (如 Axum `ConnectInfo<SocketAddr>` 的 `ip()`), 所有头都缺失时兜底;
/// 仍无法确定时返回空串。头值原样返回 (`CloudFront-Viewer-Address` 去端口, XFF 取首段并去空白),
/// 不做 IP 合法性校验。
///
/// 结果仅用于日志 / 展示 / 地域识别, 安全决策用 [`TrustedProxies::client_ip`](super::TrustedProxies::client_ip)。
pub fn client_ip(headers: &HeaderMap, remote: Option<IpAddr>) -> String {
    for (name, strip_port) in CLIENT_IP_HEADERS {
        if let Some(v) = header_str(headers, name) {
            return if strip_port {
                strip_viewer_address_port(&v).to_owned()
            } else {
                v.into_owned()
            };
        }
    }

    // 标准代理链: 取第一个 IP (原始客户端)
    if let Some(xff) = header_str(headers, "x-forwarded-for") {
        let first = xff.split(',').next().unwrap_or_default();
        return first.trim().to_owned();
    }

    remote.map(|ip| ip.to_string()).unwrap_or_default()
}

/// [`client_ip`] 的请求版: 直连地址从请求扩展读取, 见 [`remote_ip`]
pub fn client_ip_from_request<B>(req: &Request<B>) -> String {
    client_ip(req.headers(), remote_ip(req))
}

/// 从请求扩展读取直连地址: 依次查找 `SocketAddr`、`IpAddr` 扩展,
/// 开启 `axum` feature 时还会查找 `axum::extract::ConnectInfo<SocketAddr>`
/// (需用 `into_make_service_with_connect_info::<SocketAddr>()` 启动服务)
pub fn remote_ip<B>(req: &Request<B>) -> Option<IpAddr> {
    let ext = req.extensions();
    #[cfg(feature = "axum")]
    if let Some(info) = ext.get::<axum::extract::ConnectInfo<SocketAddr>>() {
        return Some(info.0.ip());
    }
    if let Some(addr) = ext.get::<SocketAddr>() {
        return Some(addr.ip());
    }
    ext.get::<IpAddr>().copied()
}

/// 去掉 `CloudFront-Viewer-Address` 附带的端口。该头格式为 `IP:port`,
/// IPv6 不带方括号 (如 `2a02:cf40::1:41300`), 需按最后一个冒号切分并校验 IP
pub(super) fn strip_viewer_address_port(addr: &str) -> &str {
    if let Some(host) = split_host_port(addr) {
        return host;
    }
    // 无方括号的 IPv6:port
    if let Some(i) = addr.rfind(':')
        && i > 0
        && addr[..i].parse::<IpAddr>().is_ok()
    {
        return &addr[..i];
    }
    addr
}

/// 与 Go `net.SplitHostPort` 一致地取 host: `host:port` 或 `[ipv6]:port`;
/// 不带端口或冒号数量不对时返回 `None`
fn split_host_port(addr: &str) -> Option<&str> {
    if let Some(rest) = addr.strip_prefix('[') {
        let end = rest.find(']')?;
        let after = &rest[end + 1..];
        let port = after.strip_prefix(':')?;
        if port.contains(':') {
            return None;
        }
        return Some(&rest[..end]);
    }
    let (host, port) = addr.split_once(':')?;
    if port.contains(':') || host.contains('[') || host.contains(']') {
        return None;
    }
    Some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(*k, v.parse().unwrap());
        }
        h
    }

    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().unwrap())
    }

    type Headers = &'static [(&'static str, &'static str)];

    #[test]
    fn client_ip_priority() {
        let cases: &[(&str, Headers, Option<IpAddr>, &str)] = &[
            (
                "cloudflare",
                &[("CF-Connecting-IP", "1.1.1.1"), ("X-Real-IP", "2.2.2.2")],
                None,
                "1.1.1.1",
            ),
            (
                "edgeone over real-ip",
                &[("EO-Client-IP", "3.3.3.3"), ("X-Real-IP", "2.2.2.2")],
                None,
                "3.3.3.3",
            ),
            (
                "cf over edgeone",
                &[("EO-Client-IP", "3.3.3.3"), ("CF-Connecting-IP", "1.1.1.1")],
                None,
                "1.1.1.1",
            ),
            ("ali", &[("Ali-CDN-Real-IP", "4.4.4.4")], None, "4.4.4.4"),
            ("huawei", &[("X-HW-Real-IP", "5.5.5.5")], None, "5.5.5.5"),
            ("baidu", &[("Baidu-Real-IP", "6.6.6.6")], None, "6.6.6.6"),
            ("qiniu", &[("X-Qiniu-CDN-Real-IP", "7.7.7.7")], None, "7.7.7.7"),
            ("wangsu", &[("Cdn-Real-Ip", "8.8.8.8")], None, "8.8.8.8"),
            ("fastly", &[("Fastly-Client-IP", "9.9.9.9")], None, "9.9.9.9"),
            (
                "cloudfront v4",
                &[("CloudFront-Viewer-Address", "10.1.1.1:443")],
                None,
                "10.1.1.1",
            ),
            (
                "cloudfront v6",
                &[("CloudFront-Viewer-Address", "2a02:cf40::1:41300")],
                None,
                "2a02:cf40::1",
            ),
            ("azure", &[("X-Azure-ClientIP", "11.1.1.1")], None, "11.1.1.1"),
            // X-Real-IP 不在清单里 (0.2.0 起): 落到 XFF, 再落到直连地址
            (
                "real ip ignored",
                &[("X-Real-IP", "12.1.1.1")],
                ip("127.0.0.1"),
                "127.0.0.1",
            ),
            (
                "real ip ignored, xff used",
                &[("X-Real-IP", "12.1.1.1"), ("X-Forwarded-For", "13.1.1.1")],
                ip("127.0.0.1"),
                "13.1.1.1",
            ),
            ("real ip ignored, nothing else", &[("X-Real-IP", "12.1.1.1")], None, ""),
            (
                "xff first",
                &[("X-Forwarded-For", " 13.1.1.1 , 10.0.0.1")],
                None,
                "13.1.1.1",
            ),
            ("remote v4", &[], ip("14.1.1.1"), "14.1.1.1"),
            ("remote v6", &[], ip("::1"), "::1"),
            ("nothing", &[], None, ""),
        ];
        for (name, hs, remote, want) in cases {
            assert_eq!(client_ip(&headers(hs), *remote), *want, "{name}");
        }
    }

    #[test]
    fn empty_header_is_skipped() {
        let h = headers(&[("CF-Connecting-IP", ""), ("EO-Client-IP", "2.2.2.2")]);
        assert_eq!(client_ip(&h, None), "2.2.2.2");
    }

    #[test]
    fn strip_port_variants() {
        let cases = [
            ("1.2.3.4:80", "1.2.3.4"),
            ("[2001:db8::1]:443", "2001:db8::1"),
            ("2001:db8::1:443", "2001:db8::1"),
            ("1.2.3.4", "1.2.3.4"),
            ("garbage", "garbage"),
        ];
        for (input, want) in cases {
            assert_eq!(strip_viewer_address_port(input), want, "{input}");
        }
    }

    #[test]
    fn remote_from_extensions() {
        let mut req = Request::new(());
        assert_eq!(remote_ip(&req), None);
        req.extensions_mut()
            .insert("198.51.100.1:5000".parse::<SocketAddr>().unwrap());
        assert_eq!(client_ip_from_request(&req), "198.51.100.1");
    }
}
