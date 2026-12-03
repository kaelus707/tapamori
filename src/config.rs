use crate::keys::parse_keys;
use serde::Deserialize;
use std::collections::HashMap;
use std::ops::Range;
use toml::Spanned;

pub const DEFAULT_TOML: &str = include_str!("default.toml");

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Launch {
        target: String,
        args: Option<String>,
    },
    Hotkey {
        keys: Vec<u16>,
    },
    VolumeUp,
    VolumeDown,
    Mute,
    PlayPause,
    Next,
    Previous,
    Lock,
    Page {
        page: usize,
    },
    /// Slider; `level` is filled in by the server from the press, never from the TOML.
    Volume {
        level: Option<u8>,
    },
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
pub struct Page {
    pub name: String,
    pub columns: u32,
    pub apps: Vec<String>,
    pub buttons: Vec<Button>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Deck {
    pub port: u16,
    pub pages: Vec<Page>,
}

impl Deck {
    pub fn empty() -> Deck {
        Deck {
            port: 7878,
            pages: vec![Page {
                name: "Main".into(),
                columns: 5,
                apps: Vec::new(),
                buttons: Vec::new(),
            }],
        }
    }

    pub fn buttons(&self) -> impl Iterator<Item = &Button> {
        self.pages.iter().flat_map(|page| &page.buttons)
    }

    pub fn button(&self, id: usize) -> Option<&Button> {
        self.buttons().nth(id)
    }

    pub fn page_for_app(&self, exe: &str) -> Option<&str> {
        let exe = exe.to_lowercase();
        self.pages
            .iter()
            .find(|page| page.apps.contains(&exe))
            .map(|page| page.name.as_str())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeck {
    port: Option<u16>,
    columns: Option<Spanned<u32>>,
    #[serde(default)]
    button: Vec<Spanned<RawButton>>,
    #[serde(default)]
    page: Vec<Spanned<RawPage>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPage {
    name: Option<Spanned<String>>,
    columns: Option<Spanned<u32>>,
    apps: Option<Vec<Spanned<String>>>,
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

fn line_error(src: &str, span: Range<usize>, message: String) -> String {
    format!("line {}: {message}", line_of(src, span))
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
    let err = |span, message| line_error(src, span, message);
    if let Some(first) = raw.page.first().filter(|_| !raw.button.is_empty()) {
        return Err(err(
            first.span(),
            "use either top-level [[button]] or [[page]], not both".into(),
        ));
    }
    if let Some(extra) = raw.page.get(20) {
        return Err(err(extra.span(), "at most 20 pages are allowed".into()));
    }

    let mut deck = Deck::empty();
    deck.port = raw.port.unwrap_or(deck.port);
    let columns = parse_columns(src, raw.columns.as_ref(), deck.pages[0].columns)?;
    let mut page_indices = HashMap::new();
    let parse_buttons = |buttons: Vec<Spanned<RawButton>>, indices: &HashMap<String, usize>| {
        buttons
            .into_iter()
            .map(|button| parse_button(src, button, indices))
            .collect::<Result<Vec<_>, _>>()
    };

    if raw.page.is_empty() {
        let main = &mut deck.pages[0];
        page_indices.insert(main.name.to_lowercase(), 0);
        main.columns = columns;
        main.buttons = parse_buttons(raw.button, &page_indices)?;
        return Ok(deck);
    }

    deck.pages.clear();
    let mut app_pages = HashMap::new();
    for (index, spanned_page) in raw.page.iter().enumerate() {
        let page = spanned_page.get_ref();
        let raw_name = page
            .name
            .as_ref()
            .ok_or_else(|| err(spanned_page.span(), "page is missing `name`".into()))?;
        let name = raw_name.get_ref().trim();
        if !(1..=24).contains(&name.chars().count()) {
            return Err(err(
                raw_name.span(),
                "page name must be 1 to 24 characters".into(),
            ));
        }
        if page_indices.insert(name.to_lowercase(), index).is_some() {
            return Err(err(
                spanned_page.span(),
                format!("duplicate page name `{name}`"),
            ));
        }

        let columns = parse_columns(src, page.columns.as_ref(), columns)?;
        let mut apps = Vec::new();
        for raw_app in page.apps.as_deref().unwrap_or_default() {
            let raw = raw_app.get_ref();
            if raw.starts_with(char::is_whitespace) || raw.ends_with(char::is_whitespace) {
                return Err(err(
                    raw_app.span(),
                    "app names must not start or end with spaces".into(),
                ));
            }
            let app = raw.to_lowercase();
            if app.contains(['\\', '/', ':']) || !app.ends_with(".exe") || app == ".exe" {
                // The message omits the value: /api/deck sends it to paired devices.
                return Err(err(
                    raw_app.span(),
                    "app names must be a file name ending in .exe".into(),
                ));
            }
            if *app_pages.entry(app.clone()).or_insert(index) != index {
                return Err(err(
                    raw_app.span(),
                    "an app belongs to more than one page".into(),
                ));
            }
            apps.push(app);
        }
        deck.pages.push(Page {
            name: name.into(),
            columns,
            apps,
            buttons: Vec::new(),
        });
    }

    for (page, raw_page) in deck.pages.iter_mut().zip(raw.page) {
        page.buttons = parse_buttons(raw_page.into_inner().button, &page_indices)?;
    }
    Ok(deck)
}

fn parse_columns(src: &str, columns: Option<&Spanned<u32>>, fallback: u32) -> Result<u32, String> {
    match columns {
        None => Ok(fallback),
        Some(c) if (1..=12).contains(c.get_ref()) => Ok(*c.get_ref()),
        Some(c) => Err(line_error(
            src,
            c.span(),
            format!("columns must be 1 to 12, got {}", c.get_ref()),
        )),
    }
}

fn parse_button(
    src: &str,
    button: Spanned<RawButton>,
    page_indices: &HashMap<String, usize>,
) -> Result<Button, String> {
    let err = |span, message| line_error(src, span, message);
    let span = button.span();
    let b = button.into_inner();
    let label = b
        .label
        .ok_or_else(|| err(span.clone(), "button is missing `label`".into()))?;
    let act = b
        .action
        .ok_or_else(|| err(span.clone(), "button is missing `action`".into()))?;
    let action = match act.get_ref().as_str() {
        "launch" => Action::Launch {
            target: b
                .target
                .ok_or_else(|| err(span.clone(), "`launch` needs `target`".into()))?,
            args: b.args,
        },
        "hotkey" => {
            let k = b
                .keys
                .ok_or_else(|| err(span.clone(), "`hotkey` needs `keys`".into()))?;
            Action::Hotkey {
                keys: parse_keys(k.get_ref()).map_err(|m| err(k.span(), m))?,
            }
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
        "page" => {
            if b.repeat.is_some() {
                return Err(err(span.clone(), "`page` does not take `repeat`".into()));
            }
            let target = b
                .target
                .ok_or_else(|| err(span.clone(), "`page` needs `target`".into()))?;
            let page = page_indices
                .get(&target.to_lowercase())
                .copied()
                .ok_or_else(|| err(span.clone(), format!("unknown page `{target}`")))?;
            Action::Page { page }
        }
        other => return Err(err(act.span(), format!("unknown action `{other}`"))),
    };
    if let Some(c) = &b.color {
        if !is_hex_color(c.get_ref()) {
            return Err(err(
                c.span(),
                format!("color must be #rgb or #rrggbb, got `{}`", c.get_ref()),
            ));
        }
    }
    let repeat = b
        .repeat
        .unwrap_or(matches!(action, Action::VolumeUp | Action::VolumeDown));
    Ok(Button {
        label,
        icon: b.icon.unwrap_or_default(),
        color: b.color.map(Spanned::into_inner),
        action,
        repeat,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_deck_parses() {
        let d = parse(DEFAULT_TOML).unwrap();
        assert_eq!(d.port, 7878);
        assert_eq!(d.pages.len(), 2);
        let main = &d.pages[0];
        let media = &d.pages[1];
        assert_eq!((main.name.as_str(), main.columns), ("Main", 5));
        assert_eq!((media.name.as_str(), media.columns), ("Media", 4));
        assert!(main.apps.is_empty());
        assert!(media.apps.is_empty());

        let launch = |t: &str| Action::Launch {
            target: t.into(),
            args: None,
        };
        let hot = |k: &str| Action::Hotkey {
            keys: parse_keys(k).unwrap(),
        };
        fn buttons(page: &Page) -> Vec<(&str, Action)> {
            page.buttons
                .iter()
                .map(|b| (b.label.as_str(), b.action.clone()))
                .collect()
        }
        assert_eq!(
            buttons(main),
            [
                ("Explorer", launch("explorer.exe")),
                ("Calculator", launch("calc.exe")),
                ("Notepad", launch("notepad.exe")),
                ("Browser", launch("https://github.com")),
                ("Task Manager", hot("ctrl+shift+esc")),
                ("Show Desktop", hot("win+d")),
                ("Screenshot", hot("win+shift+s")),
                ("Lock", Action::Lock),
                ("Settings", launch("ms-settings:")),
                ("Media", Action::Page { page: 1 }),
            ]
        );
        assert_eq!(
            buttons(media),
            [
                ("Volume Down", Action::VolumeDown),
                ("Volume Up", Action::VolumeUp),
                ("Mute", Action::Mute),
                ("Previous", Action::Previous),
                ("Play/Pause", Action::PlayPause),
                ("Next", Action::Next),
                ("Main", Action::Page { page: 0 }),
                ("Volume", Action::Volume { level: None }),
            ]
        );
        assert_eq!(main.buttons.last().unwrap().icon, "🎵");
        assert_eq!(media.buttons[6].icon, "🏠");
    }
    #[test] fn volume_action_parses() { let d = parse("[[button]]
label='v'
action='volume'
").unwrap(); assert_eq!(d.pages[0].buttons[0].action, Action::Volume { level: None }); assert!(!d.pages[0].buttons[0].repeat); }
    #[test] fn volume_rejects_repeat() { for r in ["true", "false"] { let e = parse(&format!("[[button]]
label='v'
action='volume'
repeat={r}
")).unwrap_err(); assert!(e.starts_with("line 1:"), "{e}"); } }
    #[test] fn default_deck_has_volume_slider() { let d = parse(DEFAULT_TOML).unwrap(); let b = d.buttons().last().unwrap(); assert_eq!((b.label.as_str(), b.icon.as_str()), ("Volume", "🔊")); assert_eq!(b.action, Action::Volume { level: None }); }
    #[test] fn repeat_defaults() { let d = parse(DEFAULT_TOML).unwrap(); for b in d.buttons() { assert_eq!(b.repeat, matches!(b.action, Action::VolumeUp | Action::VolumeDown)); } }
    #[test] fn repeat_override() { let d = parse("[[button]]\nlabel='x'\naction='mute'\nrepeat=true\n").unwrap(); assert!(d.pages[0].buttons[0].repeat); }
    #[test] fn unknown_action_has_line() { let e = parse("columns = 4\n\n[[button]]\nlabel='x'\naction='explode'\n").unwrap_err(); assert!(e.starts_with("line 5:"), "{e}"); assert!(e.contains("explode")); }
    #[test] fn unknown_key_has_line() { let e = parse("[[button]]\nlabel='x'\naction='hotkey'\nkeys='ctrl+nope'\n").unwrap_err(); assert!(e.starts_with("line 4:"), "{e}"); }
    #[test] fn syntax_error_has_line() { let e = parse("port = 7878\ncolumns = \n").unwrap_err(); assert!(e.starts_with("line 2:"), "{e}"); }
    #[test] fn rejects_bad_color() { assert!(parse("[[button]]\nlabel='x'\naction='lock'\ncolor='red; background:url(x)'\n").is_err()); assert!(parse("[[button]]\nlabel='x'\naction='lock'\ncolor='#38bdf8'\n").is_ok()); }
    #[test] fn launch_needs_target() { let e = parse("columns = 4\n\n[[button]]\nlabel='x'\naction='launch'\n").unwrap_err(); assert!(e.starts_with("line 3:"), "{e}"); assert!(e.contains("target")); }
    #[test] fn hotkey_needs_keys() { let e = parse("columns = 4\n\n[[button]]\nlabel='x'\naction='hotkey'\n").unwrap_err(); assert!(e.starts_with("line 3:"), "{e}"); assert!(e.contains("keys")); }
    #[test] fn rejects_unknown_field() { assert!(parse("[[button]]\nlabel='x'\naction='lock'\nlabl='y'\n").is_err()); }
    #[test] fn columns_range() { assert!(parse("columns = 0").is_err()); assert!(parse("columns = 13").is_err()); assert!(parse("columns = 12").is_ok()); }

    #[test]
    fn top_level_buttons_form_main_page() {
        let d = parse("columns = 3\n[[button]]\nlabel='x'\naction='lock'\n").unwrap();
        assert_eq!(d.pages.len(), 1);
        assert_eq!(d.pages[0].name, "Main");
        assert_eq!(d.pages[0].columns, 3);
        assert!(d.pages[0].apps.is_empty());
        assert_eq!(d.button(0).unwrap().label, "x");
    }

    #[test]
    fn empty_deck_ok() {
        let empty = Deck::empty();
        assert_eq!(parse("").unwrap(), empty);
        assert_eq!(empty.port, 7878);
        assert_eq!(empty.pages.len(), 1);
        assert_eq!(empty.pages[0].name, "Main");
        assert_eq!(empty.pages[0].columns, 5);
        assert!(empty.pages[0].apps.is_empty());
        assert!(empty.pages[0].buttons.is_empty());
    }

    #[test]
    fn pages_parse_with_columns_and_apps() {
        let d = parse(
            r#"
port = 7878
columns = 5            # Standard für alle Seiten

[[page]]
name = "Main"

[[page.button]]
label = "Explorer"
icon = "📁"
action = "launch"
target = "explorer.exe"

[[page.button]]
label = "Media"
icon = "🎵"
action = "page"
target = "Media"       # Name einer Seite

[[page]]
name = "Media"
columns = 4            # optional, sonst die oberste Ebene
apps = ["spotify.exe", "vlc.exe"]   # optional: Profil
"#,
        )
        .unwrap();
        assert_eq!(d.pages[0].columns, 5);
        assert_eq!(d.pages[1].columns, 4);
        assert_eq!(d.pages[1].apps, ["spotify.exe", "vlc.exe"]);
        assert_eq!(d.pages[1].name, "Media");
        assert!(d.pages[1].buttons.is_empty());
        assert_eq!(d.button(1).unwrap().action, Action::Page { page: 1 });
    }

    #[test]
    fn page_and_top_level_buttons_conflict() {
        let e =
            parse("[[button]]\nlabel='x'\naction='lock'\n\n[[page]]\nname='Main'\n").unwrap_err();
        assert_eq!(
            e,
            "line 5: use either top-level [[button]] or [[page]], not both"
        );
    }

    #[test]
    fn page_name_rules() {
        for src in [
            "[[page]]\n".to_owned(),
            "[[page]]\nname=''\n".to_owned(),
            "[[page]]\nname='   '\n".to_owned(),
            format!("[[page]]\nname='{}'\n", "a".repeat(25)),
        ] {
            let e = parse(&src).unwrap_err();
            assert!(e.starts_with("line "), "{e}");
        }
        let name = "ä".repeat(24);
        assert_eq!(
            parse(&format!("[[page]]\nname='{name}'")).unwrap().pages[0].name,
            name
        );
        assert_eq!(
            parse("[[page]]\nname=' Media '").unwrap().pages[0].name,
            "Media"
        );
        let e = parse("[[page]]\nname='Main'\n\n[[page]]\nname='main'\n").unwrap_err();
        assert!(e.starts_with("line 4:"), "{e}");
    }

    #[test]
    fn page_columns_range() {
        for columns in [0, 13] {
            let e = parse(&format!("[[page]]\nname='Main'\ncolumns={columns}")).unwrap_err();
            assert!(e.starts_with("line 3:"), "{e}");
        }
        let d = parse("[[page]]\nname='Main'\ncolumns=12").unwrap();
        assert_eq!(d.pages[0].columns, 12);
    }

    #[test]
    fn apps_rules() {
        for app in [r"C:\obs\obs64.exe", "bin/obs64.exe", "obs64", ".exe", " .EXE ", " obs64.exe", "obs64.exe ", "C:obs64.exe"] {
            let e = parse(&format!("[[page]]\nname='OBS'\napps=['{app}']")).unwrap_err();
            assert!(e.starts_with("line 3:"), "{e}");
            assert!(!e.to_lowercase().contains("obs"), "value leaked: {e}");
        }
        let d = parse("[[page]]\nname='OBS'\napps=['OBS64.EXE']").unwrap();
        assert_eq!(d.pages[0].apps, ["obs64.exe"]);
        let e = parse(
            "[[page]]\nname='OBS'\napps=['obs64.exe']\n[[page]]\nname='Other'\napps=['OBS64.EXE']",
        )
        .unwrap_err();
        assert!(e.starts_with("line 6:"), "{e}");
        assert!(!e.to_lowercase().contains("obs64"), "value leaked: {e}");
    }

    #[test]
    fn at_most_20_pages() {
        let mut src: String = (1..=20)
            .map(|id| format!("[[page]]\nname='Page {id}'\n"))
            .collect();
        assert_eq!(parse(&src).unwrap().pages.len(), 20);
        src.push_str("[[page]]\nname='Page 21'\n");
        let e = parse(&src).unwrap_err();
        assert!(e.starts_with("line 41:"), "{e}");
    }

    #[test]
    fn page_action_rules() {
        let parse_link = |fields: &str| {
            parse(&format!("[[page]]\nname='Main'\n[[page.button]]\nlabel='Media'\naction='page'\n{fields}[[page]]\nname='Media'\n"))
        };
        for fields in [
            "",
            "target='Nope'\n",
            "target='media'\nrepeat=false\n",
            "target='media'\nrepeat=true\n",
        ] {
            let e = parse_link(fields).unwrap_err();
            assert!(e.starts_with("line 3:"), "{e}");
        }
        let d = parse_link("target='media'\n").unwrap();
        assert_eq!(d.button(0).unwrap().action, Action::Page { page: 1 });
    }

    #[test]
    fn flat_ids_span_pages() {
        let d = parse(
            "
[[page]]
name='A'
[[page.button]]
label='a1'
action='lock'
[[page.button]]
label='a2'
action='lock'
[[page]]
name='B'
[[page.button]]
label='b1'
action='lock'
",
        )
        .unwrap();
        assert_eq!(d.button(2).unwrap().label, "b1");
        assert!(d.button(3).is_none());
        assert_eq!(d.buttons().count(), 3);
    }

    #[test]
    fn page_for_app_matches_case_insensitively() {
        let d = parse("[[page]]\nname='OBS'\napps=['obs64.exe']").unwrap();
        assert_eq!(d.page_for_app("obs64.exe"), Some("OBS"));
        assert_eq!(d.page_for_app("OBS64.EXE"), Some("OBS"));
        assert_eq!(d.page_for_app("notepad.exe"), None);
    }
}
