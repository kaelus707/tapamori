//! The five app icons, embedded: PNG tiles for the deck's home screen and the editor, ICOs for the tray.

use crate::config::AppIcon;

macro_rules! tiles {
    ($($name:literal),*) => {
        /// Opaque square tile; `size` is 180, 192 or 512 (callers pass constants).
        pub fn tile_png(icon: AppIcon, size: u32) -> &'static [u8] {
            match (icon.as_str(), size) {
                $(
                    ($name, 180) => include_bytes!(concat!("../web/app-icons/", $name, "-180.png")),
                    ($name, 192) => include_bytes!(concat!("../web/app-icons/", $name, "-192.png")),
                    ($name, 512) => include_bytes!(concat!("../web/app-icons/", $name, "-512.png")),
                )*
                _ => unreachable!("no {size}px app icon tile"),
            }
        }

        /// The tray icon: 16 to 48 px entries.
        #[allow(dead_code)] // the tray picks it up in the next task
        pub fn tray_ico(icon: AppIcon) -> &'static [u8] {
            match icon.as_str() {
                $($name => include_bytes!(concat!("../assets/icons/", $name, ".ico")),)*
                _ => unreachable!(),
            }
        }
    };
}

tiles!("leaf", "flower", "gate", "tap", "seal");

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(ico: &[u8]) -> Vec<u32> {
        assert_eq!(u16::from_le_bytes([ico[2], ico[3]]), 1, "ICONDIR type");
        let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        (0..count).map(|i| if ico[6 + i * 16] == 0 { 256 } else { ico[6 + i * 16] as u32 }).collect()
    }

    #[test]
    fn tiles_are_opaque_pngs_of_the_right_size() {
        for icon in AppIcon::ALL {
            for size in [180, 192, 512] {
                let b = tile_png(icon, size);
                assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
                let n = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
                assert_eq!((n(16), n(20), b[25]), (size, size, 2), "{} {size}", icon.as_str());
            }
        }
    }

    #[test]
    fn tray_icos_have_the_six_sizes() {
        for icon in AppIcon::ALL {
            assert_eq!(sizes(tray_ico(icon)), [16, 20, 24, 32, 40, 48], "{}", icon.as_str());
        }
    }

    #[test]
    fn exe_ico_is_gate_with_nine_sizes() {
        assert_eq!(sizes(include_bytes!("../assets/tapamori.ico")), [16, 20, 24, 32, 40, 48, 64, 128, 256]);
    }
}
