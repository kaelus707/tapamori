use qrcode::{render::unicode::Dense1x2, QrCode};
use std::net::IpAddr;

pub fn lan_urls(port: u16) -> Vec<String> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => {
                Some(format!("http://{ip}:{port}"))
            }
            _ => None,
        })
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
    fn lan_urls_have_port_and_no_loopback() {
        for u in lan_urls(7878) {
            assert!(u.starts_with("http://") && u.ends_with(":7878"));
            assert!(!u.contains("127.0.0.1") && !u.contains("169.254."));
        }
    }
}
