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

/// Interfaces whose addresses Dashledge on another machine can't use, or shouldn't: loopback,
/// VPN tunnels, VM and container bridges. Their traffic rides a physical interface anyway.
const VIRTUAL: &[&str] = &[
    "lo",
    "loopback",
    "utun",
    "tun",
    "tap",
    "wg",
    "tailscale",
    "zt",
    "awdl",
    "llw",
    "anpi",
    "ap",
    "bridge",
    "gif",
    "stf",
    "pktap",
    "nan",
    "vmenet",
    "vmnet",
    "veth",
    "docker",
    "br-",
    "virbr",
    "vnet",
    "cni",
    "flannel",
    "cali",
    "kube",
    "vethernet",
    "isatap",
    "teredo",
];

pub fn is_virtual(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    VIRTUAL.iter().any(|prefix| {
        name.strip_prefix(prefix).is_some_and(|rest| {
            // `ap1` and `nan0` are Apple's, but `apple…` or `nano…` aren't.
            !matches!(*prefix, "ap" | "nan" | "lo")
                || rest.is_empty()
                || rest.chars().all(|c| c.is_ascii_digit())
        })
    })
}

/// The addresses to offer when pairing, best first: private IPv4 on physical interfaces.
/// Wired and Wi-Fi names come first, then home ranges (192.168/16, then 10/8, then
/// 172.16/12, which Docker and VMs often take), so the order never depends on how the OS
/// lists them.
pub fn pairing_addresses(interfaces: &[(String, IpAddr)]) -> Vec<IpAddr> {
    let mut found: Vec<(u8, u8, &str, IpAddr)> = interfaces
        .iter()
        .filter(|(name, _)| !is_virtual(name))
        .filter_map(|(name, ip)| match ip {
            IpAddr::V4(v4) if v4.is_private() => {
                let lower = name.to_ascii_lowercase();
                let physical = ["en", "eth", "wl", "wi-fi", "wifi", "ethernet"]
                    .iter()
                    .any(|p| lower.starts_with(p));
                let range = match v4.octets() {
                    [192, 168, ..] => 0,
                    [10, ..] => 1,
                    _ => 2,
                };
                Some((u8::from(!physical), range, name.as_str(), *ip))
            }
            _ => None,
        })
        .collect();
    found.sort();
    let mut out: Vec<IpAddr> = Vec::new();
    for (.., ip) in found {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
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

    #[test]
    fn pairing_prefers_the_lan_over_vm_bridges_and_tunnels() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        // This Mac, as listed: Parallels bridges and a VPN tunnel beside two LAN interfaces.
        let mac = [
            ("bridge100", "10.211.55.2"),
            ("utun11", "10.2.0.2"),
            ("en7", "192.168.1.102"),
            ("bridge101", "10.37.129.2"),
            ("lo0", "127.0.0.1"),
            ("en0", "192.168.1.119"),
        ]
        .map(|(n, a)| (n.to_string(), ip(a)));
        assert_eq!(
            pairing_addresses(&mac),
            vec![ip("192.168.1.119"), ip("192.168.1.102")]
        );
        let linux = [
            ("docker0", "172.17.0.1"),
            ("enp0s5", "10.211.55.13"),
            ("virbr0", "192.168.122.1"),
            ("tailscale0", "100.64.0.3"),
        ]
        .map(|(n, a)| (n.to_string(), ip(a)));
        assert_eq!(pairing_addresses(&linux), vec![ip("10.211.55.13")]);
        let windows = [("vEthernet (WSL)", "172.20.0.1"), ("Wi-Fi", "192.168.0.20")]
            .map(|(n, a)| (n.to_string(), ip(a)));
        assert_eq!(pairing_addresses(&windows), vec![ip("192.168.0.20")]);
        // An unusual name still counts when nothing better is there.
        let odd = [("br0", "192.168.1.5")].map(|(n, a)| (n.to_string(), ip(a)));
        assert_eq!(pairing_addresses(&odd), vec![ip("192.168.1.5")]);
        assert!(
            !is_virtual("apple0") && is_virtual("ap1") && is_virtual("lo") && !is_virtual("local0")
        );
    }
}
