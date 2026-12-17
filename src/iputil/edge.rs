use std::fmt;
use std::net::IpAddr;

use http::{HeaderMap, HeaderName};
use subtle::{Choice, ConstantTimeEq};

use super::trusted::{ClientHeader, Error, IpNet, TrustedProxies, parse_nets};

/// Cloudflare 公开的节点网段 (IPv4 + IPv6), 回源请求的 TCP 对端落在这些网段里。
///
/// 取自 <https://www.cloudflare.com/ips-v4> 与 <https://www.cloudflare.com/ips-v6>,
/// 2026-12-18 核对 (与 `https://api.cloudflare.com/client/v4/ips` 一致, 15 + 7 段)。
/// 这份清单不会在运行时联网更新: Cloudflare 增删网段时 (多年才有一次, 会提前公告)
/// 升级本库, 或在应用里改用自己的清单传给 [`Edge::cidrs`]。清单滞后的后果是从新网段
/// 回源的请求不再被认作 Cloudflare, 客户端 IP 落成节点地址 —— 偏保守, 不会被人利用。
pub const CLOUDFLARE_CIDRS: &[&str] = &[
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

/// 回源密钥的最短长度 (字节)
pub const SECRET_MIN_LEN: usize = 16;

/// 一家边缘 (CDN): 它写客户端 IP 的头, 加上"这个请求确实是它送来的"的判据。
///
/// 判据有两种, 至少给一种, 都给时须同时满足:
///
/// - 回源网段 [`Edge::cidrs`] —— 边缘对端落在这些网段内 (厂商公开了回源网段时用, 如 [`CLOUDFLARE_CIDRS`])
/// - 回源密钥头 [`Edge::secret`] —— 请求带着只有我们与该 CDN 知道的固定头 (厂商不公开回源网段,
///   或要挡住"落在同一网段里的别人"时用)
///
/// `Debug` 输出不含密钥内容。
#[derive(Clone)]
pub struct Edge {
    header: String,
    cidrs: Vec<String>,
    secret: Option<(String, Vec<String>)>,
}

impl Edge {
    /// `header` 为该边缘强制覆盖的客户端 IP 头 (不能是 `X-Forwarded-For`)
    pub fn new(header: impl Into<String>) -> Self {
        Self {
            header: header.into(),
            cidrs: Vec::new(),
            secret: None,
        }
    }

    /// Cloudflare: `CF-Connecting-IP` + [`CLOUDFLARE_CIDRS`]
    pub fn cloudflare() -> Self {
        Self::new("CF-Connecting-IP").cidrs(CLOUDFLARE_CIDRS)
    }

    /// 该边缘的回源网段 (CIDR 或单个 IP); 多次调用累加
    pub fn cidrs<I, S>(mut self, cidrs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.cidrs.extend(cidrs.into_iter().map(|c| c.as_ref().to_owned()));
        self
    }

    /// 回源密钥头: 请求里 `header` 的值与 `values` 中任一个逐字节相等才算这家边缘送来的。
    ///
    /// `values` 可以同时给两个 (或更多) 以便轮换: 先把新值加进来发版, 再去 CDN 上换成新值,
    /// 最后去掉旧值。每个值至少 [`SECRET_MIN_LEN`] 字节, 首尾空白去掉, 空白条目忽略。
    /// 比较耗时与内容无关 (长度不同会立即判不等, 所以密钥长度不保密); 请求里该头出现多次时不匹配。
    /// 再次调用覆盖前一次。
    pub fn secret<I, S>(mut self, header: impl Into<String>, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let values = values.into_iter().map(|v| v.as_ref().to_owned()).collect();
        self.secret = Some((header.into(), values));
        self
    }
}

impl fmt::Debug for Edge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Edge")
            .field("header", &self.header)
            .field("cidrs", &self.cidrs)
            .field(
                "secret",
                &self.secret.as_ref().map(|(header, values)| Redacted {
                    header,
                    values: values.len(),
                }),
            )
            .finish()
    }
}

/// 密钥在 `Debug` 里的样子: 只有头名与个数
struct Redacted<'a> {
    header: &'a str,
    values: usize,
}

impl fmt::Debug for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: <{} redacted>", self.header, self.values)
    }
}

/// 多边缘 [`TrustedProxies`] 的构建器: 几家 CDN 回源到同一个源站时, 按"请求是哪家送来的"决定读哪个头。
///
/// ```
/// use std::net::IpAddr;
/// use http::HeaderMap;
/// use rust_web_utils::iputil::{Edge, TrustedProxies};
///
/// let tp = TrustedProxies::builder()
///     .internal(["10.0.0.0/8"])          // 自己的代理 (Traefik / nginx / 网关)
///     .edge(Edge::cloudflare())          // 对端在 Cloudflare 网段 → 只读 CF-Connecting-IP
///     .fallback_header("EO-Client-IP")   // 其余 → 读 EO-Client-IP
///     .build()
///     .unwrap();
///
/// let traefik: IpAddr = "10.0.0.2".parse().unwrap();
/// let mut headers = HeaderMap::new();
/// // Traefik 把真实 TCP 对端 (Cloudflare 节点) 追加在 X-Forwarded-For 最右边
/// headers.insert("x-forwarded-for", "203.0.113.7, 173.245.48.9".parse().unwrap());
/// headers.insert("cf-connecting-ip", "203.0.113.7".parse().unwrap());
/// headers.insert("eo-client-ip", "1.2.3.4".parse().unwrap()); // 访客伪造, 不看
/// assert_eq!(tp.client_ip(&headers, traefik).to_string(), "203.0.113.7");
/// ```
///
/// # 判定
///
/// 1. 直连来源不在 `internal` 网段: 忽略一切头, 返回直连 IP。
/// 2. 否则先定**边缘对端** ([`TrustedProxies::edge_peer`]): 沿 `X-Forwarded-For` 从右往左跳过
///    `internal` 网段条目与非法条目, 取第一个不在 `internal` 内的合法 IP; 没有则用直连 IP。
///    自己的代理有几跳都一样 (每一跳往右追加一段, 都被跳过), 前提是**最外层那一跳会把真实 TCP
///    对端追加到 `X-Forwarded-For` 最右边** (Traefik、nginx `$proxy_add_x_forwarded_for`、
///    Caddy 缺省都是; 它保留还是丢弃访客自带的左侧条目无所谓, 那些不看)。
/// 3. 按 [`Builder::edge`] 的登记顺序找第一家判据全部满足的边缘, 读它的头:
///    是合法 IP 就返回, 缺失 / 非法 / 出现多次则返回边缘对端。**命中后不再看别家的头**。
/// 4. 没有任何边缘命中: 配了 [`Builder::fallback_header`] 就读它 (同样要求合法且只出现一次),
///    否则 (或读不到) 返回边缘对端。
///
/// 头值的处理与 [`TrustedProxies::new`] 相同 (去首尾空白, 带端口的去端口, IPv4 映射地址
/// 归一为 IPv4), 区别只在同名头出现多次时: `new` 取第一个, 这里整个头作废 —— 边缘是把头覆盖成
/// 唯一的一个值, 出现多次说明链路上有人追加而不是覆盖, 分不清哪个是边缘写的。网段比较前
/// 边缘对端同样先归一 (`::ffff:173.245.48.9` 按 `173.245.48.9` 比)。
///
/// # 回落头的残余风险
///
/// 回落头没有判据: 只要直连来源是自己的代理、请求又不是从有判据的边缘来的, 它的值就被采信。
/// 这等同于 [`TrustedProxies::new`] 对那个头的信任程度, 所以有两个缺口 (`new` 同样有):
///
/// - **绕过 CDN 直连源站**: 知道源站地址的人直接连过来并自带这个头, 值会被采信。
///   要堵上得让源站只接受 CDN 的回源 (防火墙按回源网段放行), 或给那家 CDN 配回源密钥头并把它
///   改成有判据的边缘 (`Edge::new(头).secret(…)`, 不再设回落头)。
/// - **那家 CDN 是否覆盖访客自带的同名头**取决于厂商: 只在"没有时才写"的 CDN 上, 访客自带的值
///   会原样到达。用之前要在那家 CDN 上实测。
///
/// 网段判据也只说明"对端是那家厂商的地址", 不说明"是我们在那家的站点转过来的": 出口在同一网段
/// 的别人 (例如 Cloudflare WARP 的出口地址就在 [`CLOUDFLARE_CIDRS`] 里) 直连源站时可以自带
/// `CF-Connecting-IP`。要连这一点也堵上, 给该边缘再加 [`Edge::secret`]。
#[derive(Debug, Clone, Default)]
pub struct Builder {
    internal: Vec<String>,
    edges: Vec<Edge>,
    fallback: Option<String>,
}

impl Builder {
    /// 自己的代理所在的网段 (CIDR 或单个 IP); 多次调用累加, 至少要有一个
    pub fn internal<I, S>(mut self, cidrs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.internal.extend(cidrs.into_iter().map(|c| c.as_ref().to_owned()));
        self
    }

    /// 登记一家有判据的边缘; 判定时按登记顺序取第一家命中的
    pub fn edge(mut self, edge: Edge) -> Self {
        self.edges.push(edge);
        self
    }

    /// 没有任何边缘命中时读的头 (不能是 `X-Forwarded-For`, 不能与某家边缘的头同名)。
    /// 不设 = 这种情况下直接用边缘对端。残余风险见 [`Builder`] 文档
    pub fn fallback_header(mut self, header: impl Into<String>) -> Self {
        self.fallback = Some(header.into());
        self
    }

    /// 校验并构建。任一头名 / 网段 / 密钥非法即返回错误, 不静默跳过
    pub fn build(self) -> Result<TrustedProxies, Error> {
        let nets = parse_nets(&self.internal)?;
        if nets.is_empty() {
            return Err(Error::NoCidrs);
        }

        let mut client_headers: Vec<HeaderName> = Vec::new();
        let mut claim = |header: &ClientHeader| -> Result<(), Error> {
            if header.is_xff() {
                return Err(Error::ForwardedForNotAllowed(header.name.to_string()));
            }
            if client_headers.contains(&header.name) {
                return Err(Error::DuplicateHeader(header.name.to_string()));
            }
            client_headers.push(header.name.clone());
            Ok(())
        };

        let mut edges = Vec::with_capacity(self.edges.len());
        for edge in &self.edges {
            let header = ClientHeader::new(&edge.header)?;
            claim(&header)?;
            let nets = parse_nets(&edge.cidrs)?;
            let secret = edge
                .secret
                .as_ref()
                .map(|(name, values)| Secret::new(name, values))
                .transpose()?;
            if nets.is_empty() && secret.is_none() {
                return Err(Error::EdgeWithoutCriteria(header.name.to_string()));
            }
            edges.push(EdgeRule { header, nets, secret });
        }
        let fallback = self
            .fallback
            .as_deref()
            .map(|raw| {
                let header = ClientHeader::new(raw)?;
                claim(&header)?;
                Ok(header)
            })
            .transpose()?;

        // 密钥头可以几家共用同一个名字, 但不能与客户端 IP 头或 X-Forwarded-For 撞名
        let mut all = client_headers;
        let client_count = all.len();
        for secret in edges.iter().filter_map(|e| e.secret.as_ref()) {
            if secret.header == "x-forwarded-for" {
                return Err(Error::ForwardedForNotAllowed(secret.header.to_string()));
            }
            if all[..client_count].contains(&secret.header) {
                return Err(Error::DuplicateHeader(secret.header.to_string()));
            }
            if !all.contains(&secret.header) {
                all.push(secret.header.clone());
            }
        }
        Ok(TrustedProxies::from_edges(nets, EdgeSet { edges, fallback }, all))
    }
}

/// 构建好的边缘集合
#[derive(Debug, Clone)]
pub(super) struct EdgeSet {
    edges: Vec<EdgeRule>,
    fallback: Option<ClientHeader>,
}

impl EdgeSet {
    /// `peer` 为已规范化的边缘对端
    pub(super) fn resolve(&self, headers: &HeaderMap, peer: IpAddr) -> IpAddr {
        let header = match self.edges.iter().find(|edge| edge.matches(headers, peer)) {
            Some(edge) => Some(&edge.header),
            None => self.fallback.as_ref(),
        };
        header.and_then(|h| h.single(headers)).unwrap_or(peer)
    }
}

#[derive(Debug, Clone)]
struct EdgeRule {
    header: ClientHeader,
    /// 空 = 不按网段判
    nets: Vec<IpNet>,
    secret: Option<Secret>,
}

impl EdgeRule {
    fn matches(&self, headers: &HeaderMap, peer: IpAddr) -> bool {
        let in_nets = self.nets.is_empty() || self.nets.iter().any(|n| n.contains(peer));
        // 网段不符时不必再比密钥 (这一步的耗时差异只透露对端地址属不属于该网段, 那是公开信息)
        in_nets && self.secret.as_ref().is_none_or(|s| s.matches(headers))
    }
}

/// 回源密钥头与它可接受的值
#[derive(Clone)]
struct Secret {
    header: HeaderName,
    values: Vec<Box<[u8]>>,
}

impl Secret {
    fn new(name: &str, values: &[String]) -> Result<Self, Error> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::MissingHeader);
        }
        let header = HeaderName::from_bytes(name.as_bytes()).map_err(|_| Error::InvalidHeader(name.to_owned()))?;
        let values: Vec<Box<[u8]>> = values
            .iter()
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .map(|v| v.as_bytes().into())
            .collect();
        if values.is_empty() || values.iter().any(|v| v.len() < SECRET_MIN_LEN) {
            return Err(Error::InvalidSecret(header.to_string()));
        }
        Ok(Self { header, values })
    }

    fn matches(&self, headers: &HeaderMap) -> bool {
        let mut given = headers.get_all(&self.header).iter();
        let (Some(value), None) = (given.next(), given.next()) else {
            return false;
        };
        let value = value.as_bytes();
        // 每个候选都比完再合并, 不因为先比中哪一个而提前返回
        let mut ok = Choice::from(0);
        for expected in &self.values {
            ok |= value.ct_eq(expected);
        }
        ok.into()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Redacted {
            header: self.header.as_str(),
            values: self.values.len(),
        }
        .fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAEFIK: &str = "10.0.0.2";
    const CF_NODE: &str = "173.245.48.9";
    const CF_NODE_V6: &str = "2606:4700:10::6816:1";
    const EO_NODE: &str = "43.174.50.20";
    const SECRET_A: &str = "origin-secret-aaaaaaaaaaaaaaaa";
    const SECRET_B: &str = "origin-secret-bbbbbbbbbbbbbbbb";

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(*k, v.parse().unwrap());
        }
        h
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// 两家 CDN 并存的零配置形态: Cloudflare 按网段, 其余读 EO-Client-IP
    fn two_cdns() -> TrustedProxies {
        TrustedProxies::builder()
            .internal(["10.0.0.0/8", "172.16.0.0/12", "127.0.0.1"])
            .edge(Edge::cloudflare())
            .fallback_header("EO-Client-IP")
            .build()
            .unwrap()
    }

    #[test]
    fn cloudflare_list_parses() {
        let nets = parse_nets(CLOUDFLARE_CIDRS).unwrap();
        assert_eq!(nets.len(), 22);
        assert_eq!(CLOUDFLARE_CIDRS.iter().filter(|c| c.contains(':')).count(), 7);
        assert!(CLOUDFLARE_CIDRS.iter().all(|c| c.contains('/')));
    }

    #[test]
    fn via_cloudflare_reads_only_cf_header() {
        let tp = two_cdns();
        let h = headers(&[("X-Forwarded-For", CF_NODE), ("CF-Connecting-IP", "203.0.113.7")]);
        assert_eq!(tp.client_ip(&h, ip(TRAEFIK)), ip("203.0.113.7"));
        assert_eq!(tp.edge_peer(&h, ip(TRAEFIK)), ip(CF_NODE));

        // 经 Cloudflare 自带伪造的 EO-Client-IP: 不看
        let forged = headers(&[
            ("X-Forwarded-For", CF_NODE),
            ("CF-Connecting-IP", "203.0.113.7"),
            ("EO-Client-IP", "1.2.3.4"),
        ]);
        assert_eq!(tp.client_ip(&forged, ip(TRAEFIK)), ip("203.0.113.7"));

        // CF 头缺失 / 非法: 回落到边缘对端 (节点地址), 仍不看 EO-Client-IP
        let missing = headers(&[("X-Forwarded-For", CF_NODE), ("EO-Client-IP", "1.2.3.4")]);
        assert_eq!(tp.client_ip(&missing, ip(TRAEFIK)), ip(CF_NODE));
        let bad = headers(&[
            ("X-Forwarded-For", CF_NODE),
            ("CF-Connecting-IP", "nope"),
            ("EO-Client-IP", "1.2.3.4"),
        ]);
        assert_eq!(tp.client_ip(&bad, ip(TRAEFIK)), ip(CF_NODE));
    }

    #[test]
    fn via_other_cdn_reads_fallback_and_never_cf_header() {
        let tp = two_cdns();
        let h = headers(&[("X-Forwarded-For", EO_NODE), ("EO-Client-IP", "198.51.100.8")]);
        assert_eq!(tp.client_ip(&h, ip(TRAEFIK)), ip("198.51.100.8"));

        // 非 Cloudflare 对端自带 CF-Connecting-IP: 不信
        let forged = headers(&[
            ("X-Forwarded-For", EO_NODE),
            ("EO-Client-IP", "198.51.100.8"),
            ("CF-Connecting-IP", "1.2.3.4"),
        ]);
        assert_eq!(tp.client_ip(&forged, ip(TRAEFIK)), ip("198.51.100.8"));
        let only_cf = headers(&[("X-Forwarded-For", EO_NODE), ("CF-Connecting-IP", "1.2.3.4")]);
        assert_eq!(tp.client_ip(&only_cf, ip(TRAEFIK)), ip(EO_NODE));

        // 回落头非法 / 带端口 / IPv4 映射
        let bad = headers(&[("X-Forwarded-For", EO_NODE), ("EO-Client-IP", "1.2.3.4, 5.6.7.8")]);
        assert_eq!(tp.client_ip(&bad, ip(TRAEFIK)), ip(EO_NODE));
        let port = headers(&[("X-Forwarded-For", EO_NODE), ("EO-Client-IP", "198.51.100.8:4411")]);
        assert_eq!(tp.client_ip(&port, ip(TRAEFIK)), ip("198.51.100.8"));
        let mapped = headers(&[("X-Forwarded-For", EO_NODE), ("EO-Client-IP", "::ffff:198.51.100.8")]);
        assert_eq!(tp.client_ip(&mapped, ip(TRAEFIK)), ip("198.51.100.8"));
    }

    #[test]
    fn direct_peer_outside_internal_reads_nothing() {
        let tp = two_cdns();
        let h = headers(&[
            ("X-Forwarded-For", CF_NODE),
            ("CF-Connecting-IP", "1.2.3.4"),
            ("EO-Client-IP", "5.6.7.8"),
        ]);
        // 访客直连: 什么头都不读
        assert_eq!(tp.client_ip(&h, ip("198.51.100.9")), ip("198.51.100.9"));
        // Cloudflare 节点直连 (中间没有自己的代理): 同样不读 —— 边缘判据只在直连是自己的代理时才用
        assert_eq!(tp.client_ip(&h, ip(CF_NODE)), ip(CF_NODE));
        assert_eq!(tp.edge_peer(&h, ip("198.51.100.9")), ip("198.51.100.9"));
    }

    #[test]
    fn edge_peer_skips_every_internal_hop_and_ignores_the_left() {
        let tp = two_cdns();
        // 访客自带的左侧条目 (含一个 Cloudflare 地址) 不看; Traefik 与门卫各追加一跳
        let h = headers(&[
            ("X-Forwarded-For", "173.245.48.1, 9.9.9.9"),
            ("X-Forwarded-For", "43.174.50.20, 10.0.0.2, junk, 172.18.0.5"),
            ("CF-Connecting-IP", "1.2.3.4"),
            ("EO-Client-IP", "198.51.100.8"),
        ]);
        assert_eq!(tp.edge_peer(&h, ip("172.18.0.6")), ip(EO_NODE));
        assert_eq!(tp.client_ip(&h, ip("172.18.0.6")), ip("198.51.100.8"));

        // X-Forwarded-For 缺失 / 全是内部段 / 全非法: 边缘对端回落到直连地址, 回落头照读 (与 new 的单头语义一致)
        for xff in [None, Some("10.0.0.3, 172.16.0.9"), Some("junk, ,")] {
            let mut h = headers(&[("EO-Client-IP", "198.51.100.8"), ("CF-Connecting-IP", "1.2.3.4")]);
            if let Some(xff) = xff {
                h.insert("x-forwarded-for", xff.parse().unwrap());
            }
            assert_eq!(tp.edge_peer(&h, ip(TRAEFIK)), ip(TRAEFIK), "{xff:?}");
            assert_eq!(tp.client_ip(&h, ip(TRAEFIK)), ip("198.51.100.8"), "{xff:?}");
            assert_eq!(tp.client_ip(&HeaderMap::new(), ip(TRAEFIK)), ip(TRAEFIK));
        }
    }

    #[test]
    fn ipv6_and_mapped_edge_peers() {
        let tp = two_cdns();
        let h = headers(&[("X-Forwarded-For", CF_NODE_V6), ("CF-Connecting-IP", "2001:db8::7")]);
        assert_eq!(tp.client_ip(&h, ip(TRAEFIK)), ip("2001:db8::7"));
        // IPv6 的非 Cloudflare 对端
        let other = headers(&[
            ("X-Forwarded-For", "2001:db8:ffff::1"),
            ("CF-Connecting-IP", "1.2.3.4"),
            ("EO-Client-IP", "2001:db8::8"),
        ]);
        assert_eq!(tp.client_ip(&other, ip(TRAEFIK)), ip("2001:db8::8"));
        // IPv4 映射写法的节点地址与直连地址: 归一后再比网段
        let mapped = headers(&[
            ("X-Forwarded-For", "::ffff:173.245.48.9"),
            ("CF-Connecting-IP", "203.0.113.7"),
            ("EO-Client-IP", "1.2.3.4"),
        ]);
        assert_eq!(tp.client_ip(&mapped, ip("::ffff:10.0.0.2")), ip("203.0.113.7"));
        assert_eq!(tp.edge_peer(&mapped, ip("::ffff:10.0.0.2")), ip(CF_NODE));
    }

    #[test]
    fn repeated_client_header_is_void() {
        let tp = two_cdns();
        let cf = headers(&[
            ("X-Forwarded-For", CF_NODE),
            ("CF-Connecting-IP", "1.2.3.4"),
            ("CF-Connecting-IP", "203.0.113.7"),
        ]);
        assert_eq!(tp.client_ip(&cf, ip(TRAEFIK)), ip(CF_NODE));
        let eo = headers(&[
            ("X-Forwarded-For", EO_NODE),
            ("EO-Client-IP", "198.51.100.8"),
            ("EO-Client-IP", "1.2.3.4"),
        ]);
        assert_eq!(tp.client_ip(&eo, ip(TRAEFIK)), ip(EO_NODE));
    }

    #[test]
    fn without_fallback_unmatched_peers_get_the_edge_peer() {
        let tp = TrustedProxies::builder()
            .internal(["10.0.0.0/8"])
            .edge(Edge::cloudflare())
            .build()
            .unwrap();
        let h = headers(&[("X-Forwarded-For", EO_NODE), ("EO-Client-IP", "1.2.3.4")]);
        assert_eq!(tp.client_ip(&h, ip(TRAEFIK)), ip(EO_NODE));
        let cf = headers(&[("X-Forwarded-For", CF_NODE), ("CF-Connecting-IP", "203.0.113.7")]);
        assert_eq!(tp.client_ip(&cf, ip(TRAEFIK)), ip("203.0.113.7"));
    }

    #[test]
    fn secret_only_edge() {
        let tp = TrustedProxies::builder()
            .internal(["10.0.0.0/8"])
            .edge(Edge::cloudflare())
            .edge(Edge::new("EO-Client-IP").secret("X-Origin-Key", [SECRET_A, SECRET_B]))
            .build()
            .unwrap();
        let with = |key: &[&str]| {
            let mut h = headers(&[("X-Forwarded-For", EO_NODE), ("EO-Client-IP", "198.51.100.8")]);
            for k in key {
                h.append("x-origin-key", k.parse().unwrap());
            }
            tp.client_ip(&h, ip(TRAEFIK))
        };
        // 对: 两个轮换值都认
        assert_eq!(with(&[SECRET_A]), ip("198.51.100.8"));
        assert_eq!(with(&[SECRET_B]), ip("198.51.100.8"));
        // 错 / 缺 / 前缀 / 多一位 / 大小写不同 / 出现两次: 不信 EO-Client-IP
        assert_eq!(with(&["origin-secret-cccccccccccccccc"]), ip(EO_NODE));
        assert_eq!(with(&[]), ip(EO_NODE));
        assert_eq!(with(&[&SECRET_A[..SECRET_A.len() - 1]]), ip(EO_NODE));
        assert_eq!(with(&["origin-secret-aaaaaaaaaaaaaaaaa"]), ip(EO_NODE));
        assert_eq!(with(&["ORIGIN-SECRET-AAAAAAAAAAAAAAAA"]), ip(EO_NODE));
        assert_eq!(with(&[SECRET_A, SECRET_A]), ip(EO_NODE));
        assert_eq!(with(&[SECRET_A, "x"]), ip(EO_NODE));
    }

    #[test]
    fn cidrs_and_secret_must_both_hold() {
        let tp = TrustedProxies::builder()
            .internal(["10.0.0.0/8"])
            .edge(Edge::cloudflare().secret("X-Origin-Key", [SECRET_A]))
            .fallback_header("EO-Client-IP")
            .build()
            .unwrap();
        let run = |peer: &str, key: Option<&str>| {
            let mut h = headers(&[
                ("X-Forwarded-For", peer),
                ("CF-Connecting-IP", "203.0.113.7"),
                ("EO-Client-IP", "198.51.100.8"),
            ]);
            if let Some(key) = key {
                h.insert("x-origin-key", key.parse().unwrap());
            }
            tp.client_ip(&h, ip(TRAEFIK))
        };
        assert_eq!(run(CF_NODE, Some(SECRET_A)), ip("203.0.113.7"));
        // 网段对、密钥缺或错 (如 WARP 出口直连源站): 这家边缘不成立, 落到回落头
        assert_eq!(run(CF_NODE, None), ip("198.51.100.8"));
        assert_eq!(run(CF_NODE, Some(SECRET_B)), ip("198.51.100.8"));
        // 密钥对、网段不对
        assert_eq!(run(EO_NODE, Some(SECRET_A)), ip("198.51.100.8"));
    }

    #[test]
    fn first_matching_edge_wins() {
        let tp = TrustedProxies::builder()
            .internal(["10.0.0.0/8"])
            .edge(Edge::new("X-Edge-A").cidrs(["198.51.100.0/24"]))
            .edge(Edge::new("X-Edge-B").cidrs(["198.51.0.0/16"]))
            .build()
            .unwrap();
        let h = |peer: &str| {
            headers(&[
                ("X-Forwarded-For", peer),
                ("X-Edge-A", "203.0.113.1"),
                ("X-Edge-B", "203.0.113.2"),
            ])
        };
        assert_eq!(tp.client_ip(&h("198.51.100.5"), ip(TRAEFIK)), ip("203.0.113.1"));
        assert_eq!(tp.client_ip(&h("198.51.7.5"), ip(TRAEFIK)), ip("203.0.113.2"));
        assert_eq!(tp.client_ip(&h("192.0.2.5"), ip(TRAEFIK)), ip("192.0.2.5"));
    }

    #[test]
    fn edge_headers_lists_everything_read() {
        let tp = TrustedProxies::builder()
            .internal(["10.0.0.0/8"])
            .edge(Edge::cloudflare().secret("X-Origin-Key", [SECRET_A]))
            .edge(Edge::new("X-Other-IP").secret("x-origin-key", [SECRET_B]))
            .fallback_header("EO-Client-IP")
            .build()
            .unwrap();
        let names: Vec<&str> = tp.edge_headers().iter().map(HeaderName::as_str).collect();
        assert_eq!(
            names,
            ["cf-connecting-ip", "x-other-ip", "eo-client-ip", "x-origin-key"]
        );

        let single = TrustedProxies::new("EO-Client-IP", ["10.0.0.0/8"]).unwrap();
        assert_eq!(single.edge_headers(), ["eo-client-ip"]);
        assert!(tp.contains_ip(ip("10.1.1.1")) && !tp.contains_ip(ip(CF_NODE)));
    }

    #[test]
    fn build_validation() {
        let base = || TrustedProxies::builder().internal(["10.0.0.0/8"]);
        assert_eq!(
            TrustedProxies::builder().edge(Edge::cloudflare()).build().unwrap_err(),
            Error::NoCidrs
        );
        assert!(matches!(
            TrustedProxies::builder().internal(["10.0.0.0/40"]).build(),
            Err(Error::InvalidCidr(_))
        ));
        assert_eq!(
            base().edge(Edge::new("X-Edge")).build().unwrap_err(),
            Error::EdgeWithoutCriteria("x-edge".to_owned())
        );
        assert_eq!(
            base().edge(Edge::new("X-Edge").cidrs(["", " "])).build().unwrap_err(),
            Error::EdgeWithoutCriteria("x-edge".to_owned())
        );
        assert!(matches!(
            base().edge(Edge::new("X-Edge").cidrs(["nope"])).build(),
            Err(Error::InvalidIp(_))
        ));
        assert_eq!(
            base().edge(Edge::new(" ").cidrs(["1.1.1.1"])).build().unwrap_err(),
            Error::MissingHeader
        );
        assert!(matches!(
            base().edge(Edge::new("bad header").cidrs(["1.1.1.1"])).build(),
            Err(Error::InvalidHeader(_))
        ));
        for b in [
            base().edge(Edge::new("X-Forwarded-For").cidrs(["1.1.1.1"])),
            base().fallback_header("x-forwarded-for"),
            base().edge(Edge::new("X-Edge").secret("X-Forwarded-For", [SECRET_A])),
        ] {
            assert_eq!(
                b.build().unwrap_err(),
                Error::ForwardedForNotAllowed("x-forwarded-for".to_owned())
            );
        }
        for b in [
            base().edge(Edge::cloudflare()).edge(Edge::cloudflare()),
            base().edge(Edge::cloudflare()).fallback_header("cf-connecting-ip"),
        ] {
            assert_eq!(
                b.build().unwrap_err(),
                Error::DuplicateHeader("cf-connecting-ip".to_owned())
            );
        }
        // 密钥头与任何一个客户端 IP 头撞名 (含后登记的回落头)
        assert_eq!(
            base()
                .edge(Edge::new("X-Edge").secret("EO-Client-IP", [SECRET_A]))
                .fallback_header("EO-Client-IP")
                .build()
                .unwrap_err(),
            Error::DuplicateHeader("eo-client-ip".to_owned())
        );
        for values in [vec![], vec![" "], vec!["too-short"], vec![SECRET_A, "short"]] {
            assert_eq!(
                base()
                    .edge(Edge::new("X-Edge").secret("X-Origin-Key", values))
                    .build()
                    .unwrap_err(),
                Error::InvalidSecret("x-origin-key".to_owned())
            );
        }
        // 没有边缘也没有回落头: 合法, 结果恒为边缘对端
        let bare = base().build().unwrap();
        let h = headers(&[("X-Forwarded-For", "203.0.113.5"), ("EO-Client-IP", "1.2.3.4")]);
        assert_eq!(bare.client_ip(&h, ip(TRAEFIK)), ip("203.0.113.5"));
        assert!(bare.edge_headers().is_empty());
    }

    #[test]
    fn secrets_never_reach_debug_or_errors() {
        let edge = Edge::cloudflare().secret("X-Origin-Key", [SECRET_A, SECRET_B]);
        let builder = TrustedProxies::builder().internal(["10.0.0.0/8"]).edge(edge.clone());
        let built = builder.clone().build().unwrap();
        for text in [format!("{edge:?}"), format!("{builder:?}"), format!("{built:?}")] {
            assert!(!text.contains("origin-secret"), "{text}");
            assert!(text.contains("x-origin-key: <2 redacted>") || text.contains("X-Origin-Key: <2 redacted>"));
        }
        let err = TrustedProxies::builder()
            .internal(["10.0.0.0/8"])
            .edge(Edge::new("X-Edge").secret("X-Origin-Key", ["short-secret"]))
            .build()
            .unwrap_err();
        assert!(!format!("{err} {err:?}").contains("short-secret"));
    }
}
