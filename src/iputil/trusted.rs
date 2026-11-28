use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use http::{HeaderMap, HeaderName, Request};

use super::client::{header_str, remote_ip, strip_viewer_address_port};
use super::validate::parse_canonical;

/// [`TrustedProxies::new`] 的构造错误
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// 未声明部署边缘覆盖的客户端 IP 头
    #[error("iputil: trusted header is required (e.g. \"CF-Connecting-IP\", \"X-Forwarded-For\")")]
    MissingHeader,
    /// 头名不是合法的 HTTP 头名
    #[error("iputil: invalid header name {0:?}")]
    InvalidHeader(String),
    /// 单个 IP 条目非法
    #[error("iputil: invalid IP {0:?}")]
    InvalidIp(String),
    /// CIDR 条目非法
    #[error("iputil: invalid CIDR {0:?}")]
    InvalidCidr(String),
    /// 没有任何可信网段
    #[error("iputil: at least one trusted CIDR is required")]
    NoCidrs,
}

/// 一个 IP 网段; 地址已按前缀长度掩码
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

impl IpNet {
    /// 解析 `addr/prefix`; IPv4 映射前缀 (`::ffff:a.b.c.d/≥96`) 归一化为 IPv4 网段
    fn parse_cidr(s: &str) -> Option<Self> {
        let (addr, prefix) = s.split_once('/')?;
        if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let prefix: u8 = prefix.parse().ok()?;
        let addr: IpAddr = addr.parse().ok()?;
        let (addr, prefix) = match addr {
            IpAddr::V6(v6) if prefix >= 96 => match v6.to_ipv4_mapped() {
                Some(v4) => (IpAddr::V4(v4), prefix - 96),
                None => (addr, prefix),
            },
            _ => (addr, prefix),
        };
        Self::new(addr, prefix)
    }

    fn new(addr: IpAddr, prefix: u8) -> Option<Self> {
        let addr = match addr {
            IpAddr::V4(v4) if prefix <= 32 => IpAddr::V4(Ipv4Addr::from(mask_v4(v4, prefix))),
            IpAddr::V6(v6) if prefix <= 128 => IpAddr::V6(Ipv6Addr::from(mask_v6(v6, prefix))),
            _ => return None,
        };
        Some(Self { addr, prefix })
    }

    /// `ip` 需已规范化 (IPv4 映射地址转为 IPv4)
    fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => mask_v4(ip, self.prefix) == u32::from(net),
            (IpAddr::V6(net), IpAddr::V6(ip)) => mask_v6(ip, self.prefix) == u128::from(net),
            _ => false,
        }
    }
}

fn mask_v4(ip: Ipv4Addr, prefix: u8) -> u32 {
    let bits = u32::from(ip);
    if prefix == 0 {
        0
    } else {
        bits & (u32::MAX << (32 - u32::from(prefix)))
    }
}

fn mask_v6(ip: Ipv6Addr, prefix: u8) -> u128 {
    let bits = u128::from(ip);
    if prefix == 0 {
        0
    } else {
        bits & (u128::MAX << (128 - u32::from(prefix)))
    }
}

/// "可信代理网段 + 该边缘设置的客户端 IP 头"组合, 供鉴权、限流、封禁等安全决策取客户端 IP。
///
/// 构造时必须显式声明部署边缘会强制覆盖的头 (Cloudflare 的 `CF-Connecting-IP`、
/// EdgeOne 的 `EO-Client-IP`、自建 nginx 明确 set 的 `X-Real-IP`, 或 `X-Forwarded-For`)。
/// 不提供"来源可信就信任所有厂商头"的模式: 代理 / CDN 会透传客户端伪造的其它厂商头。
///
/// 启动时构建一次, 之后可在多线程间共享 (`Send + Sync`)。
#[derive(Debug, Clone)]
pub struct TrustedProxies {
    nets: Vec<IpNet>,
    header: HeaderName,
    header_is_xff: bool,
    /// 头值恒带端口 (`CloudFront-Viewer-Address`)
    header_has_port: bool,
}

impl TrustedProxies {
    /// 构建可信代理集合。
    ///
    /// `trusted_header` 为部署边缘强制覆盖的客户端 IP 头, 不能为空;
    /// `cidrs` 支持 CIDR (如 `10.0.0.0/8`) 或单个 IP (按 `/32`、`/128` 处理),
    /// 空白条目忽略, 任一条目非法即返回错误, 不静默跳过; 至少要有一个网段。
    pub fn new<I, S>(trusted_header: &str, cidrs: I) -> Result<Self, Error>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let trusted_header = trusted_header.trim();
        if trusted_header.is_empty() {
            return Err(Error::MissingHeader);
        }
        let header = HeaderName::from_bytes(trusted_header.as_bytes())
            .map_err(|_| Error::InvalidHeader(trusted_header.to_owned()))?;

        let mut nets = Vec::new();
        for c in cidrs {
            let c = c.as_ref().trim();
            if c.is_empty() {
                continue;
            }
            let net = if c.contains('/') {
                IpNet::parse_cidr(c).ok_or_else(|| Error::InvalidCidr(c.to_owned()))?
            } else {
                let ip = parse_canonical(c).ok_or_else(|| Error::InvalidIp(c.to_owned()))?;
                let prefix = if ip.is_ipv4() { 32 } else { 128 };
                IpNet::new(ip, prefix).ok_or_else(|| Error::InvalidIp(c.to_owned()))?
            };
            nets.push(net);
        }
        if nets.is_empty() {
            // 空网段集合会让可信头永远不生效, 是"以为配置了却没配置"的静默陷阱
            return Err(Error::NoCidrs);
        }

        let header_is_xff = header == "x-forwarded-for";
        let header_has_port = header == "cloudfront-viewer-address";
        Ok(Self {
            nets,
            header,
            header_is_xff,
            header_has_port,
        })
    }

    /// 判断 IP 字符串是否落在可信网段内 (去首尾空白); IP 非法时返回 `false`
    pub fn contains(&self, ip: &str) -> bool {
        parse_canonical(ip.trim()).is_some_and(|ip| self.contains_ip(ip))
    }

    /// 判断 IP 是否落在可信网段内 (IPv4 映射地址按 IPv4 判断)
    pub fn contains_ip(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.nets.iter().any(|n| n.contains(ip))
    }

    /// 带信任边界校验地获取客户端 IP; 结果已规范化 (IPv4 映射地址转为 IPv4),
    /// 可直接作为限流 / 封禁的键:
    ///
    /// - 直连来源不在可信网段: 忽略一切转发头, 返回直连 IP
    /// - 可信头为 `X-Forwarded-For`: 从右往左跳过可信网段条目, 返回第一个不可信的合法 IP;
    ///   链上全部可信时返回最左侧合法 IP (内部设施互调), 无合法条目时返回直连 IP
    /// - 其它可信头: 返回该头的值 (自动去端口), 缺失或不是合法 IP 时返回直连 IP
    pub fn client_ip(&self, headers: &HeaderMap, remote: IpAddr) -> IpAddr {
        let remote = remote.to_canonical();
        if !self.contains_ip(remote) {
            return remote;
        }
        if self.header_is_xff {
            return self.client_ip_from_xff(headers).unwrap_or(remote);
        }
        let Some(raw) = header_str(headers, self.header.as_str()) else {
            return remote;
        };
        let v = raw.trim();
        let parsed = if self.header_has_port {
            // CloudFront 恒为 IP:port, 端口由客户端决定, 必须先去端口 (2a02:cf40::1:443 整体也是合法 IPv6)
            parse_canonical(strip_viewer_address_port(v))
        } else {
            // 其它头不带端口: 先整体解析, 纯 IPv6 (如 2001:db8::1:2) 直接去端口会被截掉最后一组
            parse_canonical(v).or_else(|| parse_canonical(strip_viewer_address_port(v)))
        };
        parsed.unwrap_or(remote)
    }

    /// [`TrustedProxies::client_ip`] 的请求版: 直连地址从请求扩展读取
    /// (见 [`remote_ip`](super::remote_ip)); 读不到直连地址时返回 `None`
    pub fn client_ip_from_request<B>(&self, req: &Request<B>) -> Option<IpAddr> {
        remote_ip(req).map(|remote| self.client_ip(req.headers(), remote))
    }

    /// 按"从右往左取第一个不可信 IP"解析全部 `X-Forwarded-For` 头;
    /// 右侧条目由可信代理逐跳追加, 不可被客户端伪造
    fn client_ip_from_xff(&self, headers: &HeaderMap) -> Option<IpAddr> {
        // 按字节切分: 某一段含非 UTF-8 / 非 ASCII 字节时只丢该段, 不丢整行
        let chain: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .flat_map(|v| v.as_bytes().split(|b| *b == b','))
            .filter_map(|seg| std::str::from_utf8(seg).ok())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();

        let mut leftmost_valid = None;
        for entry in chain.iter().rev() {
            let Some(ip) = parse_canonical(entry) else {
                continue; // 非法条目跳过, 不作为结果
            };
            leftmost_valid = Some(ip);
            if !self.contains_ip(ip) {
                return Some(ip);
            }
        }
        leftmost_valid
    }
}

/// 判断 IP 是否落在任一 CIDR 网段内; 每次调用都会解析 `cidrs`, 高频场景用
/// [`TrustedProxies`] 预编译。非法网段 (含不带 `/` 的单个 IP) 跳过; IP 非法时返回 `false`
pub fn is_ip_in_cidrs<S: AsRef<str>>(ip: &str, cidrs: &[S]) -> bool {
    let Some(ip) = parse_canonical(ip.trim()) else {
        return false;
    };
    cidrs
        .iter()
        .filter_map(|c| IpNet::parse_cidr(c.as_ref().trim()))
        .any(|n| n.contains(ip))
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

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn new_validation() {
        assert_eq!(
            TrustedProxies::new("", ["10.0.0.0/8"]).unwrap_err(),
            Error::MissingHeader
        );
        assert_eq!(
            TrustedProxies::new("  ", ["10.0.0.0/8"]).unwrap_err(),
            Error::MissingHeader
        );
        assert!(matches!(
            TrustedProxies::new("bad header", ["10.0.0.0/8"]),
            Err(Error::InvalidHeader(_))
        ));
        assert!(matches!(
            TrustedProxies::new("X-Real-IP", ["10.0.0.0/33"]),
            Err(Error::InvalidCidr(_))
        ));
        assert!(matches!(
            TrustedProxies::new("X-Real-IP", ["10.0.0.0/"]),
            Err(Error::InvalidCidr(_))
        ));
        assert!(matches!(
            TrustedProxies::new("X-Real-IP", ["not-ip"]),
            Err(Error::InvalidIp(_))
        ));
        assert_eq!(
            TrustedProxies::new("X-Real-IP", Vec::<&str>::new()).unwrap_err(),
            Error::NoCidrs
        );
        assert_eq!(TrustedProxies::new("X-Real-IP", ["", " "]).unwrap_err(), Error::NoCidrs);
        assert!(TrustedProxies::new("X-Real-IP", ["10.0.0.0/8", "192.168.1.1", "::1", " fd00::/8 "]).is_ok());
    }

    #[test]
    fn contains() {
        let tp = TrustedProxies::new(
            "X-Real-IP",
            ["10.0.0.0/8", "192.168.1.1", "fd00::/8", "::ffff:172.16.0.0/108"],
        )
        .unwrap();
        for (s, want) in [
            ("10.255.0.1", true),
            ("11.0.0.1", false),
            ("192.168.1.1", true),
            ("192.168.1.2", false),
            ("fd12::1", true),
            ("fe80::1", false),
            ("::ffff:10.0.0.1", true),
            ("172.16.5.5", true),
            (" 10.0.0.1 ", true),
            ("garbage", false),
        ] {
            assert_eq!(tp.contains(s), want, "{s}");
        }
    }

    #[test]
    fn vendor_header() {
        let tp = TrustedProxies::new("CF-Connecting-IP", ["173.245.48.0/20"]).unwrap();
        let cf = ip("173.245.48.10");

        // 可信来源: 取可信头
        let h = headers(&[("CF-Connecting-IP", "203.0.113.1")]);
        assert_eq!(tp.client_ip(&h, cf), ip("203.0.113.1"));

        // 不可信来源: 忽略伪造头
        assert_eq!(tp.client_ip(&h, ip("198.51.100.9")), ip("198.51.100.9"));

        // 只信声明的头, 其它厂商头不生效
        let forged = headers(&[("EO-Client-IP", "1.1.1.1"), ("X-Real-IP", "2.2.2.2")]);
        assert_eq!(tp.client_ip(&forged, cf), cf);

        // 非法值回退直连
        let bad = headers(&[("CF-Connecting-IP", "<script>")]);
        assert_eq!(tp.client_ip(&bad, cf), cf);

        // 带端口与映射地址规范化
        let port = headers(&[("CF-Connecting-IP", " [2001:db8::5]:443 ")]);
        assert_eq!(tp.client_ip(&port, cf), ip("2001:db8::5"));
        let mut garbage = HeaderMap::new();
        garbage.append(
            "cf-connecting-ip",
            http::HeaderValue::from_bytes(b"1.2.3.4\xff").unwrap(),
        );
        assert_eq!(tp.client_ip(&garbage, cf), cf);
        let v6 = headers(&[("CF-Connecting-IP", "2001:db8::1:2")]);
        assert_eq!(tp.client_ip(&v6, cf), ip("2001:db8::1:2"));
        let mapped = headers(&[("CF-Connecting-IP", "::ffff:203.0.113.2")]);
        assert_eq!(tp.client_ip(&mapped, cf), ip("203.0.113.2"));
        assert_eq!(tp.client_ip(&HeaderMap::new(), ip("::ffff:173.245.48.10")), cf);
    }

    #[test]
    fn xff_rightmost_untrusted() {
        let tp = TrustedProxies::new("X-Forwarded-For", ["10.0.0.0/8"]).unwrap();
        let proxy = ip("10.0.0.1");
        type Headers = &'static [(&'static str, &'static str)];
        let cases: &[(&str, Headers, &str)] = &[
            ("single", &[("X-Forwarded-For", "203.0.113.1")], "203.0.113.1"),
            (
                "forged left",
                &[("X-Forwarded-For", "1.1.1.1, 203.0.113.1, 10.0.0.2")],
                "203.0.113.1",
            ),
            (
                "multi header",
                &[
                    ("X-Forwarded-For", "1.1.1.1"),
                    ("X-Forwarded-For", "203.0.113.1, 10.0.0.2"),
                ],
                "203.0.113.1",
            ),
            ("all trusted", &[("X-Forwarded-For", "10.0.0.3, 10.0.0.2")], "10.0.0.3"),
            (
                "invalid skipped",
                &[("X-Forwarded-For", "203.0.113.1, junk, 10.0.0.2")],
                "203.0.113.1",
            ),
            ("all invalid", &[("X-Forwarded-For", "junk, , x")], "10.0.0.1"),
            ("missing", &[], "10.0.0.1"),
        ];
        for (name, hs, want) in cases {
            assert_eq!(tp.client_ip(&headers(hs), proxy), ip(want), "{name}");
        }
        // 客户端脏值与真实 IP 拼在同一行: 只丢脏段
        let mut dirty = HeaderMap::new();
        dirty.append(
            "x-forwarded-for",
            http::HeaderValue::from_bytes(b"evil\xff, 203.0.113.9").unwrap(),
        );
        assert_eq!(tp.client_ip(&dirty, proxy), ip("203.0.113.9"));
        // 不可信直连忽略 XFF
        let h = headers(&[("X-Forwarded-For", "203.0.113.1")]);
        assert_eq!(tp.client_ip(&h, ip("8.8.8.8")), ip("8.8.8.8"));
    }

    #[test]
    fn cloudfront_strips_port_first() {
        let tp = TrustedProxies::new("CloudFront-Viewer-Address", ["10.0.0.0/8"]).unwrap();
        let proxy = ip("10.0.0.1");
        for (v, want) in [
            ("2a02:cf40::1:443", "2a02:cf40::1"),
            ("2a02:cf40::1:41300", "2a02:cf40::1"),
            ("203.0.113.5:443", "203.0.113.5"),
            ("[2001:db8::7]:443", "2001:db8::7"),
        ] {
            let mut h = HeaderMap::new();
            h.insert("cloudfront-viewer-address", v.parse().unwrap());
            assert_eq!(tp.client_ip(&h, proxy), ip(want), "{v}");
        }
    }

    #[test]
    fn from_request() {
        let tp = TrustedProxies::new("X-Real-IP", ["127.0.0.1"]).unwrap();
        let mut req = Request::builder().header("x-real-ip", "203.0.113.4").body(()).unwrap();
        assert_eq!(tp.client_ip_from_request(&req), None);
        req.extensions_mut().insert(ip("127.0.0.1"));
        assert_eq!(tp.client_ip_from_request(&req), Some(ip("203.0.113.4")));
    }

    #[test]
    fn cidr_helper() {
        assert!(is_ip_in_cidrs("10.1.1.1", &["192.168.0.0/16", "10.0.0.0/8"]));
        assert!(!is_ip_in_cidrs("10.1.1.1", &["10.1.1.1"])); // 单 IP 不是 CIDR, 跳过
        assert!(!is_ip_in_cidrs("bad", &["0.0.0.0/0"]));
        assert!(is_ip_in_cidrs("8.8.8.8", &["junk", "0.0.0.0/0"]));
        assert!(is_ip_in_cidrs("2001:db8::1", &["2001:db8::/32"]));
        assert!(!is_ip_in_cidrs("2001:db8::1", &["0.0.0.0/0"]));
    }
}
