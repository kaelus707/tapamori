use qrcode::{render::svg, QrCode};
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr},
};

/// `scheme` is `http` or `https`; the QR code and the tray always use `http`, which leads to the setup page.
pub fn lan_urls(port: u16, scheme: &str) -> Vec<String> {
    ranked_lan_urls(interfaces(), port, scheme)
}

/// The addresses the server certificate covers.
pub fn lan_ips() -> Vec<Ipv4Addr> {
    interfaces().into_iter().map(|(ip, _)| ip).collect()
}

fn interfaces() -> Vec<(Ipv4Addr, String)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => {
                Some((ip, interface.name))
            }
            _ => None,
        })
        .collect()
}

fn ranked_lan_urls(mut interfaces: Vec<(Ipv4Addr, String)>, port: u16, scheme: &str) -> Vec<String> {
    interfaces.sort_by_cached_key(|(ip, name)| {
        let subnet_rank = match ip.octets() {
            [192, 168, ..] => 0,
            [10, ..] => 1,
            [172, 16..=31, ..] => 2,
            [100, 64..=127, ..] => 4,
            _ => 3,
        };
        let name = name.to_ascii_lowercase();
        let is_virtual = [
            "vethernet",
            "wsl",
            "hyper-v",
            "vmware",
            "virtualbox",
            "tailscale",
            "zerotier",
            "docker",
            "wireguard",
            "openvpn",
            "tap-",
            "wintun",
            "vpn",
        ]
        .iter()
        .any(|marker| name.contains(marker))
            || name.starts_with("wg");

        (is_virtual, subnet_rank)
    });

    let mut seen = HashSet::new();
    interfaces
        .into_iter()
        .filter(|(ip, _)| seen.insert(*ip))
        .map(|(ip, _)| format!("{scheme}://{ip}:{port}"))
        .collect()
}

/// Inline SVG (no XML prolog) with black modules on white for reliable scanning.
pub fn qr_svg(url: &str) -> String {
    let svg = QrCode::new(url)
        .expect("LAN URL fits in a QR code")
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .build();
    svg[svg.find("<svg").unwrap_or(0)..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_svg_is_inline_svg() {
        let svg = qr_svg("http://192.168.1.20:7878");
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
    }

    #[test]
    fn lan_urls_have_port_and_no_loopback() {
        for u in lan_urls(7878, "http") {
            assert!(u.starts_with("http://") && u.ends_with(":7878"));
            assert!(!u.contains("127.0.0.1") && !u.contains("169.254."));
        }
    }

    #[test]
    fn ranked_lan_urls_prefer_wifi_over_hyper_v_and_tailscale() {
        let interfaces = [
            ([100, 117, 62, 37], "Tailscale"),
            ([172, 17, 64, 1], "vEthernet (Hyper-V)"),
            ([192, 168, 2, 112], "Wi-Fi"),
        ]
        .map(|(octets, name)| (Ipv4Addr::from(octets), name.to_owned()));

        assert_eq!(
            ranked_lan_urls(interfaces.into(), 7878, "http"),
            [
                "http://192.168.2.112:7878",
                "http://172.17.64.1:7878",
                "http://100.117.62.37:7878",
            ]
        );
    }

    #[test]
    fn ranked_lan_urls_prefer_physical_adapters_then_subnet_and_remove_duplicates() {
        let interfaces = [
            ([100, 64, 0, 1], "Ethernet"),
            ([172, 32, 0, 1], "Ethernet"),
            ([172, 31, 0, 1], "Ethernet"),
            ([10, 0, 0, 5], "Ethernet"),
            ([192, 168, 56, 1], "VirtualBox Host-Only Network"),
            ([192, 168, 2, 113], "WSL"),
            ([192, 168, 2, 115], "wg0"),
            ([192, 168, 2, 114], "vEtHeRnEt"),
            ([192, 168, 2, 112], "Wi-Fi"),
            ([192, 168, 2, 114], "Ethernet"),
            ([100, 127, 255, 254], "Ethernet"),
            ([100, 128, 0, 1], "Ethernet"),
        ]
        .map(|(octets, name)| (Ipv4Addr::from(octets), name.to_owned()));

        assert_eq!(
            ranked_lan_urls(interfaces.into(), 8080, "http"),
            [
                "http://192.168.2.112:8080",
                "http://192.168.2.114:8080",
                "http://10.0.0.5:8080",
                "http://172.31.0.1:8080",
                "http://172.32.0.1:8080",
                "http://100.128.0.1:8080",
                "http://100.64.0.1:8080",
                "http://100.127.255.254:8080",
                "http://192.168.56.1:8080",
                "http://192.168.2.113:8080",
                "http://192.168.2.115:8080",
            ]
        );
    }
}
