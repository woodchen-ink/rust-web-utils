use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use http::{HeaderMap, HeaderName, Request};

use super::client::{header_str, remote_ip, strip_viewer_address_port};
use super::edge::{Builder, EdgeSet};
use super::validate::parse_canonical;

/// [`TrustedProxies::new`] 与 [`Builder::build`] 的构造错误
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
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
    /// 边缘头或回落头写成了 `X-Forwarded-For`: 边缘对端本身就是从它推出来的, 不能再当作客户端 IP 头
    #[error("iputil: {0:?} cannot be used as an edge or fallback header; use TrustedProxies::new for X-Forwarded-For")]
    ForwardedForNotAllowed(String),
    /// 边缘既没有网段也没有回源密钥头: 没有判据的边缘等于无条件信任它的头
    #[error("iputil: edge {0:?} needs CIDRs and/or a secret header")]
    EdgeWithoutCriteria(String),
    /// 同一个头被用了两次 (两个边缘同名、边缘与回落头同名、密钥头与客户端 IP 头同名)
    #[error("iputil: header {0:?} is used more than once")]
    DuplicateHeader(String),
    /// 回源密钥为空或过短; 只带密钥头的头名, 不带密钥内容
    #[error("iputil: secret for header {0:?} must have at least one value of {min}+ bytes", min = super::edge::SECRET_MIN_LEN)]
    InvalidSecret(String),
}

/// 一个 IP 网段; 地址已按前缀长度掩码
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct IpNet {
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
    pub(super) fn contains(&self, ip: IpAddr) -> bool {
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

/// 解析网段清单: CIDR 或单个 IP (按 `/32`、`/128`), 空白条目忽略, 任一条目非法即报错
pub(super) fn parse_nets<I, S>(cidrs: I) -> Result<Vec<IpNet>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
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
    Ok(nets)
}

/// 一个承载客户端 IP 的请求头
#[derive(Debug, Clone)]
pub(super) struct ClientHeader {
    pub(super) name: HeaderName,
    /// 头值恒带端口 (`CloudFront-Viewer-Address`)
    has_port: bool,
}

impl ClientHeader {
    pub(super) fn new(raw: &str) -> Result<Self, Error> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(Error::MissingHeader);
        }
        let name = HeaderName::from_bytes(raw.as_bytes()).map_err(|_| Error::InvalidHeader(raw.to_owned()))?;
        let has_port = name == "cloudfront-viewer-address";
        Ok(Self { name, has_port })
    }

    pub(super) fn is_xff(&self) -> bool {
        self.name == "x-forwarded-for"
    }

    /// 头值 → 规范化的 IP; 不是合法 IP 时为 `None`
    fn parse(&self, raw: &str) -> Option<IpAddr> {
        let v = raw.trim();
        if self.has_port {
            // CloudFront 恒为 IP:port, 端口由客户端决定, 必须先去端口 (2a02:cf40::1:443 整体也是合法 IPv6)
            parse_canonical(strip_viewer_address_port(v))
        } else {
            // 其它头不带端口: 先整体解析, 纯 IPv6 (如 2001:db8::1:2) 直接去端口会被截掉最后一组
            parse_canonical(v).or_else(|| parse_canonical(strip_viewer_address_port(v)))
        }
    }

    /// [`TrustedProxies::new`] 的取法: 同名头出现多次时取第一个非空值
    fn first(&self, headers: &HeaderMap) -> Option<IpAddr> {
        header_str(headers, self.name.as_str()).and_then(|raw| self.parse(&raw))
    }

    /// [`Builder`] 的取法: 同名头必须恰好出现一次。边缘会把这个头覆盖成唯一的一个值,
    /// 出现多次说明链路上有人追加而不是覆盖, 分不清哪个是边缘写的, 整个头作废
    pub(super) fn single(&self, headers: &HeaderMap) -> Option<IpAddr> {
        let mut values = headers.get_all(&self.name).iter();
        let value = values.next()?;
        if values.next().is_some() {
            return None;
        }
        self.parse(&String::from_utf8_lossy(value.as_bytes()))
    }
}

/// 取客户端 IP 的两种方式
#[derive(Debug, Clone)]
enum Mode {
    /// [`TrustedProxies::new`]: 一个头, 直连在可信网段内就读它
    Single(ClientHeader),
    /// [`Builder`]: 先定边缘对端, 再按边缘的判据决定读哪个头
    Edges(EdgeSet),
}

/// 可信代理网段 + 客户端 IP 头的组合, 供鉴权、限流、封禁等安全决策取客户端 IP。
///
/// 两种构造方式:
///
/// - [`TrustedProxies::new`]: 只有一个边缘。显式声明它会强制覆盖的头 (Cloudflare 的
///   `CF-Connecting-IP`、EdgeOne 的 `EO-Client-IP`、自建 nginx 明确 set 的 `X-Real-IP`,
///   或 `X-Forwarded-For`), 直连来源在可信网段内就读它。
/// - [`TrustedProxies::builder`]: 多家 CDN 回源到同一个源站, 或需要按网段 / 回源密钥头
///   确认"这个请求确实是那家 CDN 送来的"再信它的头, 见 [`Builder`]。
///
/// 不提供"来源可信就信任所有厂商头"的模式: 代理 / CDN 会透传客户端伪造的其它厂商头。
///
/// 启动时构建一次, 之后可在多线程间共享 (`Send + Sync`)。
#[derive(Debug, Clone)]
pub struct TrustedProxies {
    nets: Vec<IpNet>,
    mode: Mode,
    /// 本配置会读的全部头 (客户端 IP 头 + 回源密钥头), 去重
    edge_headers: Vec<HeaderName>,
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
        let header = ClientHeader::new(trusted_header)?;
        let nets = parse_nets(cidrs)?;
        if nets.is_empty() {
            // 空网段集合会让可信头永远不生效, 是"以为配置了却没配置"的静默陷阱
            return Err(Error::NoCidrs);
        }
        Ok(Self {
            nets,
            edge_headers: vec![header.name.clone()],
            mode: Mode::Single(header),
        })
    }

    /// 多边缘配置的构建器, 见 [`Builder`]
    pub fn builder() -> Builder {
        Builder::default()
    }

    /// [`Builder::build`] 的落点
    pub(super) fn from_edges(nets: Vec<IpNet>, edges: EdgeSet, edge_headers: Vec<HeaderName>) -> Self {
        Self {
            nets,
            mode: Mode::Edges(edges),
            edge_headers,
        }
    }

    /// 本配置会读的全部请求头: 客户端 IP 头 (含回落头) 与回源密钥头, 小写、去重。
    ///
    /// 反向代理把请求转给下一跳之前应当把这些头全部去掉, 只留自己判定的结果:
    /// 下一跳不该再见到访客可以自带的客户端 IP 头, 回源密钥更不该往内网深处传。
    pub fn edge_headers(&self) -> &[HeaderName] {
        &self.edge_headers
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
    /// 可直接作为限流 / 封禁的键。
    ///
    /// 直连来源不在可信网段: 忽略一切转发头, 返回直连 IP。在可信网段内时:
    ///
    /// [`TrustedProxies::new`] 构建的:
    ///
    /// - 可信头为 `X-Forwarded-For`: 从右往左跳过可信网段条目, 返回第一个不可信的合法 IP;
    ///   链上全部可信时返回最左侧合法 IP (内部设施互调), 无合法条目时返回直连 IP
    /// - 其它可信头: 返回该头的值 (自动去端口), 缺失或不是合法 IP 时返回直连 IP
    ///
    /// [`Builder`] 构建的: 先得到边缘对端 ([`TrustedProxies::edge_peer`]), 再按边缘的判据
    /// 决定读哪个头, 规则见 [`Builder`]
    pub fn client_ip(&self, headers: &HeaderMap, remote: IpAddr) -> IpAddr {
        let remote = remote.to_canonical();
        if !self.contains_ip(remote) {
            return remote;
        }
        match &self.mode {
            Mode::Single(header) if header.is_xff() => {
                let walk = self.walk_xff(headers);
                walk.untrusted.or(walk.leftmost).unwrap_or(remote)
            }
            Mode::Single(header) => header.first(headers).unwrap_or(remote),
            Mode::Edges(edges) => {
                let peer = self.walk_xff(headers).untrusted.unwrap_or(remote);
                edges.resolve(headers, peer)
            }
        }
    }

    /// 边缘对端: 把请求交给我们自己这一侧的那个地址 —— CDN 的回源节点, 或没经 CDN 的访客本人。
    ///
    /// 直连来源不在可信网段时就是直连地址; 在可信网段内 (直连的是自己的代理) 时沿
    /// `X-Forwarded-For` 从右往左跳过可信网段条目与非法条目, 取第一个不可信的合法 IP ——
    /// 它是我们最外层的代理追加的真实 TCP 对端, 访客改不了; 再往左的条目访客可以随便写, 不看。
    /// `X-Forwarded-For` 缺失、没有合法条目或全部在可信网段内时回落到直连地址。
    ///
    /// 结果已规范化。两种构造方式下都可用, 排查"这个请求是从哪个节点进来的"时有用。
    pub fn edge_peer(&self, headers: &HeaderMap, remote: IpAddr) -> IpAddr {
        let remote = remote.to_canonical();
        if !self.contains_ip(remote) {
            return remote;
        }
        self.walk_xff(headers).untrusted.unwrap_or(remote)
    }

    /// [`TrustedProxies::client_ip`] 的请求版: 直连地址从请求扩展读取
    /// (见 [`remote_ip`](super::remote_ip)); 读不到直连地址时返回 `None`
    pub fn client_ip_from_request<B>(&self, req: &Request<B>) -> Option<IpAddr> {
        remote_ip(req).map(|remote| self.client_ip(req.headers(), remote))
    }

    /// 从右往左走一遍全部 `X-Forwarded-For` 头: 右侧条目由可信代理逐跳追加, 不可被客户端伪造
    fn walk_xff(&self, headers: &HeaderMap) -> XffWalk {
        // 按字节切分: 某一段含非 UTF-8 / 非 ASCII 字节时只丢该段, 不丢整行
        let chain: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .flat_map(|v| v.as_bytes().split(|b| *b == b','))
            .filter_map(|seg| std::str::from_utf8(seg).ok())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();

        let mut walk = XffWalk::default();
        for entry in chain.iter().rev() {
            let Some(ip) = parse_canonical(entry) else {
                continue; // 非法条目跳过, 不作为结果
            };
            walk.leftmost = Some(ip);
            if !self.contains_ip(ip) {
                walk.untrusted = Some(ip);
                break;
            }
        }
        walk
    }
}

#[derive(Default)]
struct XffWalk {
    /// 从右往左第一个不在可信网段内的合法 IP
    untrusted: Option<IpAddr>,
    /// 走到的最左侧合法 IP (全部可信时即链上最左侧的合法条目)
    leftmost: Option<IpAddr>,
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
