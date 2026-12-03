use crate::keys::parse_keys;
use serde::Deserialize;
use std::ops::Range;
use toml::Spanned;

pub const DEFAULT_TOML: &str = include_str!("default.toml");

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Launch { target: String, args: Option<String> },
    Hotkey { keys: Vec<u16> },
    VolumeUp,
    VolumeDown,
    Mute,
    PlayPause,
    Next,
    Previous,
    Lock,
    /// Slider; `level` is filled in by the server from the press, never from the TOML.
    Volume { level: Option<u8> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub label: String,
    pub icon: String,
    pub color: Option<String>,
    pub action: Action,
    pub repeat: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Deck {
    pub port: u16,
    pub columns: u32,
    pub buttons: Vec<Button>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeck {
    port: Option<u16>,
    columns: Option<Spanned<u32>>,
    #[serde(default)]
    button: Vec<Spanned<RawButton>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawButton {
    label: Option<String>,
    icon: Option<String>,
    color: Option<Spanned<String>>,
    action: Option<Spanned<String>>,
    target: Option<String>,
    args: Option<String>,
    keys: Option<Spanned<String>>,
    repeat: Option<bool>,
}

fn line_of(src: &str, span: Range<usize>) -> usize {
    src[..span.start.min(src.len())].matches('\n').count() + 1
}

fn is_hex_color(c: &str) -> bool {
    let h = c.strip_prefix('#').unwrap_or("");
    matches!(h.len(), 3 | 6) && h.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn parse(src: &str) -> Result<Deck, String> {
    let raw: RawDeck = toml::from_str(src).map_err(|e| {
        let line = e.span().map_or(1, |s| line_of(src, s));
        format!("line {line}: {}", e.message())
    })?;
    let err = |span: Range<usize>, msg: String| format!("line {}: {msg}", line_of(src, span));

    let columns = match raw.columns {
        None => 5,
        Some(c) if (1..=12).contains(c.get_ref()) => *c.get_ref(),
        Some(c) => return Err(err(c.span(), format!("columns must be 1 to 12, got {}", c.get_ref()))),
    };

    let mut buttons = Vec::new();
    for sb in raw.button {
        let span = sb.span();
        let b = sb.into_inner();
        let label = b.label.ok_or_else(|| err(span.clone(), "button is missing `label`".into()))?;
        let act = b.action.ok_or_else(|| err(span.clone(), "button is missing `action`".into()))?;
        let aspan = act.span();
        let action = match act.get_ref().as_str() {
            "launch" => Action::Launch {
                target: b.target.ok_or_else(|| err(span.clone(), "`launch` needs `target`".into()))?,
                args: b.args,
            },
            "hotkey" => {
                let k = b.keys.ok_or_else(|| err(span.clone(), "`hotkey` needs `keys`".into()))?;
                Action::Hotkey { keys: parse_keys(k.get_ref()).map_err(|m| err(k.span(), m))? }
            }
            "volume_up" => Action::VolumeUp,
            "volume_down" => Action::VolumeDown,
            "mute" => Action::Mute,
            "play_pause" => Action::PlayPause,
            "next" => Action::Next,
            "previous" => Action::Previous,
            "lock" => Action::Lock,
            "volume" => {
                if b.repeat.is_some() {
                    return Err(err(span.clone(), "`volume` does not take `repeat`".into()));
                }
                Action::Volume { level: None }
            }
            other => return Err(err(aspan, format!("unknown action `{other}`"))),
        };
        if let Some(c) = &b.color {
            if !is_hex_color(c.get_ref()) {
                return Err(err(c.span(), format!("color must be #rgb or #rrggbb, got `{}`", c.get_ref())));
            }
        }
        let repeat = b.repeat.unwrap_or(matches!(action, Action::VolumeUp | Action::VolumeDown));
        buttons.push(Button {
            label,
            icon: b.icon.unwrap_or_default(),
            color: b.color.map(Spanned::into_inner),
            action,
            repeat,
        });
    }
    Ok(Deck { port: raw.port.unwrap_or(7878), columns, buttons })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn default_deck_parses() {
        let d = parse(DEFAULT_TOML).unwrap();
        assert_eq!(d.columns, 5);
        assert_eq!(d.port, 7878);
        let launch = |t: &str| Action::Launch { target: t.into(), args: None };
        let hot = |k: &str| Action::Hotkey { keys: parse_keys(k).unwrap() };
        let want = [
            ("Explorer", launch("explorer.exe")),
            ("Calculator", launch("calc.exe")),
            ("Notepad", launch("notepad.exe")),
            ("Browser", launch("https://github.com")),
            ("Task Manager", hot("ctrl+shift+esc")),
            ("Show Desktop", hot("win+d")),
            ("Screenshot", hot("win+shift+s")),
            ("Volume Down", Action::VolumeDown),
            ("Volume Up", Action::VolumeUp),
            ("Mute", Action::Mute),
            ("Previous", Action::Previous),
            ("Play/Pause", Action::PlayPause),
            ("Next", Action::Next),
            ("Lock", Action::Lock),
            ("Settings", launch("ms-settings:")),
            ("Volume", Action::Volume { level: None }),
        ];
        let got: Vec<_> = d.buttons.iter().map(|b| (b.label.as_str(), b.action.clone())).collect();
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want.iter()) { assert_eq!(g.0, w.0); assert_eq!(g.1, w.1); }
    }
    #[test] fn volume_action_parses() { let d = parse("[[button]]
label='v'
action='volume'
").unwrap(); assert_eq!(d.buttons[0].action, Action::Volume { level: None }); assert!(!d.buttons[0].repeat); }
    #[test] fn volume_rejects_repeat() { for r in ["true", "false"] { let e = parse(&format!("[[button]]
label='v'
action='volume'
repeat={r}
")).unwrap_err(); assert!(e.starts_with("line 1:"), "{e}"); } }
    #[test] fn default_deck_has_volume_slider() { let d = parse(DEFAULT_TOML).unwrap(); let b = d.buttons.last().unwrap(); assert_eq!((b.label.as_str(), b.icon.as_str()), ("Volume", "🔊")); assert_eq!(b.action, Action::Volume { level: None }); }
    #[test] fn repeat_defaults() { let d = parse(DEFAULT_TOML).unwrap(); for b in &d.buttons { assert_eq!(b.repeat, matches!(b.action, Action::VolumeUp | Action::VolumeDown)); } }
    #[test] fn repeat_override() { let d = parse("[[button]]\nlabel='x'\naction='mute'\nrepeat=true\n").unwrap(); assert!(d.buttons[0].repeat); }
    #[test] fn unknown_action_has_line() { let e = parse("columns = 4\n\n[[button]]\nlabel='x'\naction='explode'\n").unwrap_err(); assert!(e.starts_with("line 5:"), "{e}"); assert!(e.contains("explode")); }
    #[test] fn unknown_key_has_line() { let e = parse("[[button]]\nlabel='x'\naction='hotkey'\nkeys='ctrl+nope'\n").unwrap_err(); assert!(e.starts_with("line 4:"), "{e}"); }
    #[test] fn syntax_error_has_line() { let e = parse("port = 7878\ncolumns = \n").unwrap_err(); assert!(e.starts_with("line 2:"), "{e}"); }
    #[test] fn rejects_bad_color() { assert!(parse("[[button]]\nlabel='x'\naction='lock'\ncolor='red; background:url(x)'\n").is_err()); assert!(parse("[[button]]\nlabel='x'\naction='lock'\ncolor='#38bdf8'\n").is_ok()); }
    #[test] fn launch_needs_target() { let e = parse("columns = 4\n\n[[button]]\nlabel='x'\naction='launch'\n").unwrap_err(); assert!(e.starts_with("line 3:"), "{e}"); assert!(e.contains("target")); }
    #[test] fn hotkey_needs_keys() { let e = parse("columns = 4\n\n[[button]]\nlabel='x'\naction='hotkey'\n").unwrap_err(); assert!(e.starts_with("line 3:"), "{e}"); assert!(e.contains("keys")); }
    #[test] fn rejects_unknown_field() { assert!(parse("[[button]]\nlabel='x'\naction='lock'\nlabl='y'\n").is_err()); }
    #[test] fn empty_deck_ok() { assert_eq!(parse("").unwrap().buttons.len(), 0); }
    #[test] fn columns_range() { assert!(parse("columns = 0").is_err()); assert!(parse("columns = 13").is_err()); assert!(parse("columns = 12").is_ok()); }
}
