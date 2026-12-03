use qrcode::{
    render::{svg, unicode::Dense1x2},
    QrCode,
};
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr},
};

pub fn lan_urls(port: u16) -> Vec<String> {
    let interfaces = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => {
                Some((ip, interface.name))
            }
            _ => None,
        })
        .collect();
    ranked_lan_urls(interfaces, port)
}

fn ranked_lan_urls(mut interfaces: Vec<(Ipv4Addr, String)>, port: u16) -> Vec<String> {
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
        .map(|(ip, _)| format!("http://{ip}:{port}"))
        .collect()
}

pub fn qr_text(url: &str) -> String {
    QrCode::new(url)
        .expect("LAN URL fits in a QR code")
        .render::<Dense1x2>()
        // Use the light console foreground for the quiet zone.
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .build()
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

#[cfg(windows)]
pub fn read_key() -> char {
    extern "C" {
        fn _getch() -> i32;
    }

    // _getch reads one console keystroke without waiting for Enter or echoing it.
    match unsafe { _getch() } {
        -1 => '\0',
        0 | 0xe0 => {
            // Extended keys have a second scan-code byte.
            unsafe { _getch() };
            char::REPLACEMENT_CHARACTER
        }
        key => char::from(key as u8),
    }
}

pub fn wait_for_enter() {
    println!("Press Enter to exit.");
    let _ = std::io::stdin().read_line(&mut String::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_text_is_square_block_art() {
        let q = qr_text("http://192.168.1.20:7878");
        assert!(q.lines().count() > 10);
        assert!(q.contains('\u{2588}') || q.contains('\u{2580}') || q.contains('\u{2584}'));
    }

    #[test]
    fn qr_svg_is_inline_svg() {
        let svg = qr_svg("http://192.168.1.20:7878");
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
    }

    #[test]
    fn lan_urls_have_port_and_no_loopback() {
        for u in lan_urls(7878) {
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
            ranked_lan_urls(interfaces.into(), 7878),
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
            ranked_lan_urls(interfaces.into(), 8080),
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
