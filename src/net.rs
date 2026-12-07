//! Which peers may connect. Loopback, private, link-local and Tailscale ranges by default, plus
//! any networks the config allows. Everyone else is refused before the token is looked at.
use std::net::IpAddr;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl Cidr {
    pub fn parse(text: &str) -> Option<Cidr> {
        let (addr, prefix) = text.split_once('/')?;
        let addr: IpAddr = addr.trim().parse().ok()?;
        let prefix: u8 = prefix.trim().parse().ok()?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        (prefix <= max).then_some(Cidr { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, normalize(ip)) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - self.prefix)
                };
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - self.prefix)
                };
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// An IPv4 peer on a dual-stack socket arrives as `::ffff:a.b.c.d`.
pub fn normalize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

const DEFAULT_RANGES: &[&str] = &[
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "100.64.0.0/10", // carrier-grade NAT, which Tailscale uses
    "::1/128",
    "fc00::/7", // unique local, including Tailscale's fd7a:115c:a1e0::/48
    "fe80::/10",
];

pub fn allowed(ip: IpAddr, extra: &[Cidr]) -> bool {
    DEFAULT_RANGES
        .iter()
        .filter_map(|r| Cidr::parse(r))
        .chain(extra.iter().copied())
        .any(|c| c.contains(ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_networks_are_allowed_and_the_internet_is_not() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.20.0.1",
            "192.168.1.8",
            "100.101.102.103",
            "::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "::ffff:192.168.1.8",
        ] {
            assert!(allowed(ip.parse().unwrap(), &[]), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "172.32.0.1",
            "2001:db8::1",
            "::ffff:8.8.8.8",
            "100.128.0.1",
        ] {
            assert!(!allowed(ip.parse().unwrap(), &[]), "{ip}");
        }
    }

    #[test]
    fn the_config_can_allow_another_network() {
        let extra = [Cidr::parse("203.0.113.0/24").unwrap()];
        assert!(allowed("203.0.113.9".parse().unwrap(), &extra));
        assert!(!allowed("203.0.114.9".parse().unwrap(), &extra));
        assert!(Cidr::parse("10.0.0.0/33").is_none());
        assert!(Cidr::parse("10.0.0.0").is_none());
    }
}
