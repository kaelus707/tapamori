pub const SYMBOLS: &[&str] = &[
    "folder",
    "calculator",
    "page-edit",
    "design-pencil",
    "activity",
    "settings",
    "app-window",
    "terminal",
    "terminal-tag",
    "screenshot",
    "copy",
    "paste-clipboard",
    "scissor",
    "undo",
    "redo",
    "select-window",
    "computer",
    "multi-window",
    "clipboard-check",
    "xmark-square",
    "play",
    "skip-next",
    "skip-prev",
    "sound-off",
    "sound-high",
    "sound-low",
    "sound-min",
    "lock",
    "link",
    "globe",
    "text",
    "flash",
    "list",
    "video-camera",
    "antenna-signal",
    "shield-check",
    "cpu",
    "database",
    "clock",
    "music-note",
    "microphone",
    "microphone-mute",
    "home-simple",
    "star",
    "heart",
    "bell",
    "chat-bubble",
    "mail",
    "camera",
    "gamepad",
    "light-bulb",
    "log-out",
    "pause",
    "shuffle",
    "repeat",
    "repeat-once",
    "music-double-note",
    "headset-warning",
    "clock-rotate-right",
    "floppy-disk",
    "view-columns-2",
    "fast-arrow-right",
    "eye",
];

pub fn is_symbol(name: &str) -> bool {
    SYMBOLS.contains(&name)
}

#[cfg(test)]
pub fn sprite() -> String {
    use std::fmt::Write as _;

    // Iconoir's MIT notice travels inside the EXE with the icons.
    let license = std::fs::read_to_string("web/icons/LICENSE").unwrap().replace("\r\n", "\n");
    assert!(!license.contains("--"), "an XML comment cannot hold --");
    let mut sprite = format!("<!-- Icons: Iconoir, https://iconoir.com\n\n{}\n-->\n", license.trim_end());
    sprite.push_str("<svg xmlns=\"http://www.w3.org/2000/svg\" style=\"display:none\">\n");
    for name in SYMBOLS {
        let path = format!("web/icons/{name}.svg");
        let svg = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"))
            .replace("\r\n", "\n");
        let (inner, _) = svg
            .split_once('>')
            .and_then(|(_, body)| body.rsplit_once("</svg>"))
            .unwrap_or_else(|| panic!("{path}: missing SVG wrapper"));
        let inner = inner.trim().replace('\n', " ");
        writeln!(
            sprite,
            "<symbol id=\"{name}\" viewBox=\"0 0 24 24\" fill=\"none\" stroke-width=\"1.5\">{inner}</symbol>"
        )
        .unwrap();
    }
    sprite.push_str("</svg>\n");
    sprite
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn every_symbol_has_a_file() { for n in SYMBOLS { assert!(std::path::Path::new(&format!("web/icons/{n}.svg")).exists(), "{n}"); } }
    #[test] fn sprite_is_current() {
        let want = sprite();
        if std::env::var_os("TAPAMORI_BLESS").is_some() { std::fs::write("web/icons.svg", &want).unwrap(); }
        assert_eq!(std::fs::read_to_string("web/icons.svg").unwrap().replace("\r\n", "\n"), want, "run with TAPAMORI_BLESS=1");
    }
    #[test] fn sprite_has_one_symbol_per_name() { let s = sprite(); for n in SYMBOLS { assert_eq!(s.matches(&format!("<symbol id=\"{n}\"")).count(), 1, "{n}"); } assert!(!s.contains("<script")); }
    #[test] fn sprite_carries_the_iconoir_notice() {
        let s = sprite();
        let (comment, rest) = s.strip_prefix("<!--").and_then(|s| s.split_once("-->")).unwrap();
        assert!(comment.contains("Copyright (c) 2021 Luca Burgio") && comment.contains("Permission is hereby granted"));
        assert!(!comment.contains("--") && rest.starts_with("\n<svg"));
    }
}
