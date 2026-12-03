const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_ESCAPE: u16 = 0x1B;
const VK_SPACE: u16 = 0x20;
const VK_PRIOR: u16 = 0x21;
const VK_NEXT: u16 = 0x22;
const VK_END: u16 = 0x23;
const VK_HOME: u16 = 0x24;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
const VK_SNAPSHOT: u16 = 0x2C;
const VK_INSERT: u16 = 0x2D;
const VK_DELETE: u16 = 0x2E;
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;
const VK_F1: u16 = 0x70;
const VK_RCONTROL: u16 = 0xA3;
const VK_RMENU: u16 = 0xA5;

pub fn parse_keys(s: &str) -> Result<Vec<u16>, String> {
    let mut keys = Vec::new();
    for name in s.split('+').map(str::trim) {
        if name.is_empty() {
            return Err("empty key name".to_owned());
        }

        let vk =
            key_code(&name.to_ascii_lowercase()).ok_or_else(|| format!("unknown key {name:?}"))?;
        if keys.contains(&vk) {
            return Err(format!("duplicate key {name:?}"));
        }
        keys.push(vk);
    }
    Ok(keys)
}

fn key_code(name: &str) -> Option<u16> {
    let vk = match name {
        "ctrl" | "control" => VK_CONTROL,
        "shift" => VK_SHIFT,
        "alt" => VK_MENU,
        "win" | "super" => VK_LWIN,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "enter" | "return" => VK_RETURN,
        "esc" | "escape" => VK_ESCAPE,
        "tab" => VK_TAB,
        "space" => VK_SPACE,
        "backspace" => VK_BACK,
        "delete" | "del" => VK_DELETE,
        "insert" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        "printscreen" => VK_SNAPSHOT,
        _ => match name.as_bytes() {
            [key @ (b'a'..=b'z' | b'0'..=b'9')] => u16::from(key.to_ascii_uppercase()),
            [b'f', b'1'..=b'9', ..] => {
                let number = name[1..].parse::<u16>().ok()?;
                if !(1..=24).contains(&number) {
                    return None;
                }
                VK_F1 + number - 1
            }
            _ => return None,
        },
    };
    Some(vk)
}

pub fn is_extended(vk: u16) -> bool {
    matches!(
        vk,
        VK_PRIOR
            | VK_NEXT
            | VK_END
            | VK_HOME
            | VK_LEFT
            | VK_UP
            | VK_RIGHT
            | VK_DOWN
            | VK_SNAPSHOT
            | VK_INSERT
            | VK_DELETE
            | VK_LWIN
            | VK_RWIN
            | VK_RCONTROL
            | VK_RMENU
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_combo() {
        assert_eq!(
            parse_keys("ctrl+shift+esc").unwrap(),
            vec![0x11, 0x10, 0x1B]
        );
    }

    #[test]
    fn parses_win_d_case_insensitive() {
        assert_eq!(parse_keys("Win + D").unwrap(), vec![0x5B, 0x44]);
    }

    #[test]
    fn parses_f24_and_digits() {
        assert_eq!(parse_keys("f24").unwrap(), vec![0x87]);
        assert_eq!(parse_keys("alt+0").unwrap(), vec![0x12, 0x30]);
    }

    #[test]
    fn rejects_unknown() {
        assert!(parse_keys("ctrl+banana").unwrap_err().contains("banana"));
        assert_eq!(parse_keys("foo").unwrap_err(), "unknown key \"foo\"");
    }

    #[test]
    fn rejects_empty_and_duplicates() {
        assert!(parse_keys("").is_err());
        assert!(parse_keys("ctrl++a").is_err());
        assert!(parse_keys("a+a").is_err());
        assert!(parse_keys("Ctrl + CONTROL").is_err());
    }

    #[test]
    fn arrows_are_extended() {
        assert!(is_extended(parse_keys("left").unwrap()[0]));
        assert!(!is_extended(0x41));
    }

    #[test]
    fn parses_aliases_and_named_keys() {
        for (key, vk) in [
            ("control", 0x11),
            ("super", 0x5B),
            ("enter", 0x0D),
            ("return", 0x0D),
            ("escape", 0x1B),
            ("tab", 0x09),
            ("space", 0x20),
            ("backspace", 0x08),
            ("delete", 0x2E),
            ("del", 0x2E),
            ("insert", 0x2D),
            ("home", 0x24),
            ("end", 0x23),
            ("pageup", 0x21),
            ("pagedown", 0x22),
            ("printscreen", 0x2C),
            ("up", 0x26),
            ("down", 0x28),
            ("right", 0x27),
        ] {
            assert_eq!(parse_keys(key).unwrap(), vec![vk], "{key}");
        }
    }

    #[test]
    fn recognizes_only_canonical_function_key_names() {
        assert_eq!(
            parse_keys("F1+f9+f10+f19+f20").unwrap(),
            vec![0x70, 0x78, 0x79, 0x82, 0x83]
        );
        for key in ["f0", "f01", "f25"] {
            assert!(parse_keys(key).is_err(), "accepted {key}");
        }
    }

    #[test]
    fn classifies_navigation_and_modifier_codes() {
        for vk in [
            0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2C, 0x2D, 0x2E, 0x5B, 0x5C, 0xA3,
            0xA5,
        ] {
            assert!(is_extended(vk), "expected extended key {vk:#X}");
        }
        for vk in [0x0D, 0x10, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA4] {
            assert!(!is_extended(vk), "expected standard key {vk:#X}");
        }
    }
}
