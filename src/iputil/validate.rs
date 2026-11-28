use std::net::{IpAddr, Ipv4Addr};

/// 解析 IP 并把 IPv4 映射地址 (`::ffff:a.b.c.d`) 规范化为 IPv4
pub(super) fn parse_canonical(s: &str) -> Option<IpAddr> {
    s.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// 判断字符串是否为合法 IP 地址 (IPv4 或 IPv6, 不去空白)
pub fn is_valid_ip(ip: &str) -> bool {
    ip.parse::<IpAddr>().is_ok()
}

/// 判断是否为私有 IPv4 地址: `10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16`
/// 与 loopback `127.0.0.0/8` (含 IPv4 映射形式); IPv6 地址一律返回 `false`
pub fn is_private_ip(ip: &str) -> bool {
    match parse_canonical(ip) {
        Some(IpAddr::V4(v4)) => is_private_v4(v4),
        _ => false,
    }
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) || a == 127
}

/// 判断是否为合法 IPv4 地址 (去首尾空白; IPv4 映射形式也算 IPv4)
pub fn is_ipv4(ip: &str) -> bool {
    matches!(parse_canonical(ip.trim()), Some(IpAddr::V4(_)))
}

/// 判断是否为合法 IPv6 地址 (去首尾空白; IPv4 映射形式不算)
pub fn is_ipv6(ip: &str) -> bool {
    matches!(parse_canonical(ip.trim()), Some(IpAddr::V6(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_ip() {
        for (s, want) in [
            ("192.168.1.1", true),
            ("::1", true),
            ("2001:db8::1", true),
            ("::ffff:1.2.3.4", true),
            ("256.1.1.1", false),
            ("", false),
            (" 1.1.1.1", false),
            ("abc", false),
        ] {
            assert_eq!(is_valid_ip(s), want, "{s}");
        }
    }

    #[test]
    fn private_ip() {
        for (s, want) in [
            ("10.1.2.3", true),
            ("172.16.0.1", true),
            ("172.31.255.255", true),
            ("172.32.0.1", false),
            ("192.168.0.1", true),
            ("127.0.0.1", true),
            ("::ffff:10.0.0.1", true),
            ("8.8.8.8", false),
            ("::1", false),
            ("invalid", false),
        ] {
            assert_eq!(is_private_ip(s), want, "{s}");
        }
    }

    #[test]
    fn ip_families() {
        assert!(is_ipv4(" 1.2.3.4 "));
        assert!(is_ipv4("::ffff:1.2.3.4"));
        assert!(!is_ipv4("::1"));
        assert!(is_ipv6("2001:db8::1"));
        assert!(!is_ipv6("::ffff:1.2.3.4"));
        assert!(!is_ipv6("1.2.3.4"));
        assert!(!is_ipv6("nope"));
    }
}
