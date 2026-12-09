use crate::keys::parse_keys;
use crate::layout::{self, Cell, Size};
use crate::obs::ObsRename;
use crate::symbols::is_symbol;
use serde::{de::IgnoredAny, Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use toml::Spanned;

pub const DEFAULT_TOML: &str = include_str!("default.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StatKind {
    Cpu,
    Ram,
    Clock,
}

impl StatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            StatKind::Cpu => "cpu",
            StatKind::Ram => "ram",
            StatKind::Clock => "clock",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayerLayout {
    #[default]
    Compact,
    Cover,
}

impl PlayerLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Cover => "cover",
        }
    }
}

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
    /// The playing app's volume; made by the server from a player's `volume` command, never parsed from the TOML.
    AppVolume {
        level: u8,
        /// `Media::target` of the app the slider gesture started on.
        target: u64,
    },
    ObsScene {
        scene: String,
    },
    ObsRecord,
    ObsStream,
    ObsMute {
        input: String,
    },
    /// Slider for one audio input; `level` (0 to 100 on OBS's fader) is filled in by the server from the press, never from the TOML.
    ObsVolume {
        input: String,
        level: Option<u8>,
    },
    /// Shows or hides `source` in `scene`.
    ObsSource {
        scene: String,
        source: String,
    },
    /// Turns the `filter` of a source or scene on or off.
    ObsFilter {
        source: String,
        filter: String,
    },
    ObsReplay,
    ObsReplaySave,
    ObsVirtualCam,
    ObsStudio,
    ObsTransition,
    ObsRecordPause,
    ObsScreenshot,
    /// Discord's Toggle Mute and Toggle Deafen keybinds, pressed like a hotkey.
    DiscordMute {
        keys: Vec<u16>,
    },
    DiscordDeafen {
        keys: Vec<u16>,
    },
    /// The Windows mute of Discord's voice audio session.
    DiscordSound,
    /// The Windows mute of the default microphone, for every app.
    MicMute,
    /// Makes the playback device with this friendly name the Windows default.
    AudioOutput {
        device: String,
    },
    /// Typed on the PC like a keyboard.
    Text {
        text: String,
    },
    /// Opened in the default browser.
    Url {
        url: String,
    },
    Multi {
        steps: Vec<Step>,
    },
    /// Display button: shows the current title and acts as play/pause.
    NowPlaying,
    Player {
        layout: PlayerLayout,
    },
    /// Volume mixer card: one slider and mute per playing app.
    Mixer,
    /// One mixer row's volume; made by the server from a mixer press, never parsed from the TOML.
    MixerVolume {
        target: u64,
        level: u8,
    },
    /// One mixer row's mute toggle; made by the server, never parsed from the TOML.
    MixerMute {
        target: u64,
    },
    /// Display tile: shows a live value, does nothing when pressed.
    Stat {
        stat: StatKind,
    },
}

impl Action {
    pub fn obs_kind(&self) -> Option<&'static str> {
        Some(match self {
            Self::ObsScene { .. } => "obs_scene",
            Self::ObsRecord => "obs_record",
            Self::ObsStream => "obs_stream",
            Self::ObsMute { .. } => "obs_mute",
            Self::ObsVolume { .. } => "obs_volume",
            Self::ObsSource { .. } => "obs_source",
            Self::ObsFilter { .. } => "obs_filter",
            Self::ObsReplay => "obs_replay",
            Self::ObsReplaySave => "obs_replay_save",
            Self::ObsVirtualCam => "obs_virtualcam",
            Self::ObsStudio => "obs_studio",
            Self::ObsTransition => "obs_transition",
            Self::ObsRecordPause => "obs_record_pause",
            Self::ObsScreenshot => "obs_screenshot",
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Wait(std::time::Duration),
    Run(Action),
}

/// Discord's default keybinds; `keys` is optional for these two actions.
pub fn discord_default_keys(action: &str) -> Option<&'static str> {
    match action {
        "discord_mute" => Some("Ctrl+Shift+F13"),
        "discord_deafen" => Some("Ctrl+Shift+F14"),
        _ => None,
    }
}

/// Clears `keys` that equal the action's default, so the file stays as short as the editor shows it.
fn drop_default_keys(action: Option<&str>, keys: &mut Option<String>) {
    let default = action.and_then(discord_default_keys);
    if default.is_some_and(|d| keys.as_deref().is_some_and(|k| parse_keys(k) == parse_keys(d))) {
        *keys = None;
    }
}

pub const MAX_TEXT_CHARS: usize = 500;
pub const MAX_LINK_CHARS: usize = 2048;
pub const MAX_STEPS: usize = 20;
pub const MAX_WAIT_MS: i64 = 10_000;

/// Normalizes `\r\n` and checks a `text` value; messages never contain it.
fn check_text(raw: &str) -> Result<String, &'static str> {
    let text = raw.replace("\r\n", "\n");
    if !(1..=MAX_TEXT_CHARS).contains(&text.chars().count()) {
        return Err("`text` must be 1 to 500 characters");
    }
    if text.chars().any(|c| (c < ' ' && c != '\t' && c != '\n') || c == '\u{7f}') {
        return Err("`text` may only contain tab and line break as control characters");
    }
    Ok(text)
}

/// The host of a link without its scheme: `https://user@[::1]:443/x` gives `::1`, `https://:443` gives "".
fn link_host(rest: &str) -> &str {
    // Browsers end the authority at `\` too for http(s).
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    match host_port.strip_prefix('[') {
        Some(v6) => v6.split_once(']').map_or("", |(h, _)| h),
        None => host_port.split(':').next().unwrap_or(""),
    }
}

fn check_link(link: &str) -> Result<(), &'static str> {
    let rest = ["http://", "https://"].iter().find_map(|p| {
        link.get(..p.len())
            .filter(|head| head.eq_ignore_ascii_case(p))
            .map(|_| &link[p.len()..])
    });
    if rest.is_none_or(|r| link_host(r).is_empty()) {
        return Err("`url` needs an http:// or https:// link");
    }
    if link.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("`url` link must not contain spaces or control characters");
    }
    if link.chars().count() > MAX_LINK_CHARS {
        return Err("`url` link must be at most 2048 characters");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub label: String,
    pub symbol: Option<String>,
    pub image: Option<String>,
    pub color: Option<String>,
    pub action: Action,
    pub repeat: bool,
    /// A `hotkey` whose keys stay down while the deck key is held (push-to-talk).
    pub hold: bool,
    pub pos: Option<(u32, u32)>,
    pub size: Option<Size>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub name: String,
    pub columns: u32,
    pub apps: Vec<String>,
    pub buttons: Vec<Button>,
    /// Resolved by the config loader, in the same order as `buttons`.
    pub cells: Vec<Cell>,
}

#[derive(Clone, PartialEq)]
pub struct ObsConfig {
    pub url: String,
    pub password: Option<String>,
}

fn hidden(password: &Option<String>) -> Option<&'static str> {
    password.as_ref().map(|_| "***")
}

impl fmt::Debug for ObsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObsConfig")
            .field("url", &self.url)
            .field("password", &hidden(&self.password))
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub struct DiscordConfig {
    /// Raw from the TOML; `None` until the user has entered it.
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
}

impl fmt::Debug for DiscordConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscordConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &hidden(&self.client_secret))
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    /// The iPad look with plain icons in the button's color; 0.21 merged ipad and control into it.
    #[default]
    Default,
    Matte,
    Neon,
    /// Station signs: plates with a pictogram square, pages as stops on a route line.
    Transit,
    /// A technical drawing: parts in line on a dot grid, on hatched.
    Draft,
    /// Flat blocks of colour, no lines, large light type.
    Block,
}

impl Theme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Matte => "matte",
            Self::Neon => "neon",
            Self::Transit => "transit",
            Self::Draft => "draft",
            Self::Block => "block",
        }
    }
}

/// The app icon (tray, window, favicon, home-screen icon).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppIcon {
    Leaf,
    Flower,
    #[default]
    Gate,
    Tap,
    Seal,
}

impl AppIcon {
    pub const ALL: [AppIcon; 5] = [Self::Leaf, Self::Flower, Self::Gate, Self::Tap, Self::Seal];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Leaf => "leaf",
            Self::Flower => "flower",
            Self::Gate => "gate",
            Self::Tap => "tap",
            Self::Seal => "seal",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<AppIcon> {
        Self::ALL.into_iter().find(|i| i.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    System,
    Dark,
    Light,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Deck {
    pub port: u16,
    /// TLS on the same port too; plain HTTP from the LAN then only reaches the setup page.
    pub https: bool,
    pub theme: Theme,
    pub icon: AppIcon,
    pub mode: Mode,
    pub pages: Vec<Page>,
    pub obs: Option<ObsConfig>,
    pub discord: Option<DiscordConfig>,
}

impl Deck {
    pub fn empty() -> Deck {
        Deck {
            port: 7878,
            https: false,
            theme: Theme::default(),
            icon: AppIcon::default(),
            mode: Mode::default(),
            pages: vec![Page {
                name: "Main".into(),
                columns: 5,
                apps: Vec::new(),
                buttons: Vec::new(),
                cells: Vec::new(),
            }],
            obs: None,
            discord: None,
        }
    }

    /// The `input` of every `obs_mute` button, sorted and without duplicates.
    pub fn obs_inputs(&self) -> Vec<String> {
        self.names(|action| match action {
            Action::ObsMute { input } => Some(input),
            _ => None,
        })
    }

    /// The `input` of every `obs_volume` button, sorted and without duplicates.
    pub fn obs_volumes(&self) -> Vec<String> {
        self.names(|action| match action {
            Action::ObsVolume { input, .. } => Some(input),
            _ => None,
        })
    }

    /// The `scene` of every `obs_scene` button, sorted and without duplicates.
    pub fn obs_scenes(&self) -> Vec<String> {
        self.names(|action| match action {
            Action::ObsScene { scene } => Some(scene),
            _ => None,
        })
    }

    /// The (scene, source) of every `obs_source` button, sorted and without duplicates.
    pub fn obs_items(&self) -> Vec<(String, String)> {
        self.pairs(|action| match action {
            Action::ObsSource { scene, source } => Some((scene, source)),
            _ => None,
        })
    }

    /// The (source, filter) of every `obs_filter` button, sorted and without duplicates.
    pub fn obs_filters(&self) -> Vec<(String, String)> {
        self.pairs(|action| match action {
            Action::ObsFilter { source, filter } => Some((source, filter)),
            _ => None,
        })
    }

    fn pairs<'a>(&'a self, pair: impl Fn(&'a Action) -> Option<(&'a String, &'a String)>) -> Vec<(String, String)> {
        let mut pairs: Vec<_> = self.buttons().filter_map(|b| pair(&b.action)).map(|(a, b)| (a.clone(), b.clone())).collect();
        pairs.sort();
        pairs.dedup();
        pairs
    }

    /// True if any button (not a macro step) is `mic_mute`.
    pub fn shows_mic_mute(&self) -> bool {
        self.buttons().any(|b| b.action == Action::MicMute)
    }

    /// True if any button (not a macro step) is `discord_mute` or `discord_deafen`.
    pub fn shows_discord_voice(&self) -> bool {
        self.buttons().any(|b| matches!(b.action, Action::DiscordMute { .. } | Action::DiscordDeafen { .. }))
    }

    /// True if any button (not a macro step) is `audio_output`.
    pub fn shows_audio_output(&self) -> bool {
        self.buttons().any(|b| matches!(b.action, Action::AudioOutput { .. }))
    }

    /// True if any button (not a macro step) has this action.
    pub fn has_button(&self, action: Action) -> bool {
        self.buttons().any(|b| b.action == action)
    }

    /// True if any button (not a macro step) is `discord_sound`.
    pub fn shows_discord_sound(&self) -> bool {
        self.buttons().any(|b| b.action == Action::DiscordSound)
    }

    /// True if any button is `now_playing` or `player`.
    pub fn shows_media(&self) -> bool {
        self.buttons()
            .any(|b| matches!(b.action, Action::NowPlaying | Action::Player { .. }))
    }

    /// True if any top-level button is `mixer`.
    pub fn shows_mixer(&self) -> bool {
        self.buttons().any(|b| b.action == Action::Mixer)
    }

    /// The `stat` of every `stat` tile, sorted and without duplicates.
    pub fn stat_kinds(&self) -> Vec<StatKind> {
        let mut kinds: Vec<StatKind> = self
            .buttons()
            .filter_map(|b| match b.action {
                Action::Stat { stat } => Some(stat),
                _ => None,
            })
            .collect();
        kinds.sort();
        kinds.dedup();
        kinds
    }

    fn names(&self, name: impl Fn(&Action) -> Option<&String>) -> Vec<String> {
        let mut names: Vec<String> = self
            .buttons()
            .filter_map(|b| name(&b.action))
            .cloned()
            .collect();
        names.sort();
        names.dedup();
        names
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditConfig {
    pub port: u16,
    pub columns: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub https: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub pages: Vec<EditPage>,
    #[serde(default)]
    pub obs: Option<EditObs>,
    #[serde(default)]
    pub discord: Option<EditDiscord>,
}

/// `[discord]` as the editor sees it; `client_secret` is write-only exactly like the OBS password.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditDiscord {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub secret_set: bool,
    #[serde(default)]
    pub clear_secret: bool,
}

impl fmt::Debug for EditDiscord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditDiscord")
            .field("client_id", &self.client_id)
            .field("client_secret", &hidden(&self.client_secret))
            .field("secret_set", &self.secret_set)
            .field("clear_secret", &self.clear_secret)
            .finish()
    }
}

/// `[obs]` as the editor sees it. `password` is write-only: `GET` sends `null` plus `password_set`,
/// and on `PUT` a blank one means unchanged (`keep_secrets`). The flags never reach the TOML.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditObs {
    /// Raw from the TOML: `None` when unset (the deck then uses the default).
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub password_set: bool,
    #[serde(default)]
    pub clear_password: bool,
}

// By hand, like ObsConfig: an EditConfig in a log or a failed assert must not show a password.
impl fmt::Debug for EditObs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditObs")
            .field("url", &self.url)
            .field("password", &hidden(&self.password))
            .field("password_set", &self.password_set)
            .field("clear_password", &self.clear_password)
            .finish()
    }
}

/// For `GET /api/editor/config`: passwords never leave the server, only whether one is set.
pub fn redact_secrets(c: &mut EditConfig) {
    let redact = |password: &mut Option<String>, set: &mut bool| {
        *set = password.is_some();
        *password = None;
    };
    if let Some(o) = &mut c.obs {
        redact(&mut o.password, &mut o.password_set);
    }
    if let Some(d) = &mut c.discord {
        redact(&mut d.client_secret, &mut d.secret_set);
    }
}

/// For `PUT`: `clear_password` deletes, a blank or missing password keeps the one in `old`
/// (same section), anything else replaces it. Afterwards both flags are `false`.
pub fn keep_secrets(new: &mut EditConfig, old: Option<&EditConfig>) {
    let settle = |password: &mut Option<String>, set: &mut bool, clear: &mut bool, old: Option<&String>| {
        *password = if *clear {
            None
        } else {
            password.take().filter(|p| !p.is_empty()).or_else(|| old.cloned())
        };
        *set = false;
        *clear = false;
    };
    if let Some(o) = &mut new.obs {
        let old = old.and_then(|c| c.obs.as_ref()).and_then(|o| o.password.as_ref());
        settle(&mut o.password, &mut o.password_set, &mut o.clear_password, old);
    }
    if let Some(d) = &mut new.discord {
        let old = old.and_then(|c| c.discord.as_ref()).and_then(|d| d.client_secret.as_ref());
        settle(&mut d.client_secret, &mut d.secret_set, &mut d.clear_secret, old);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditPage {
    pub name: String,
    #[serde(default)]
    pub columns: Option<u32>,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub buttons: Vec<EditButton>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditButton {
    pub label: String,
    /// An empty name from the editor means none.
    #[serde(default, deserialize_with = "none_if_empty")]
    pub symbol: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    pub action: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub args: Option<String>,
    #[serde(default)]
    pub keys: Option<String>,
    #[serde(default)]
    pub repeat: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<bool>,
    /// Raw, as in the file.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub stat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    /// An empty name from the editor means none.
    #[serde(default, deserialize_with = "none_if_empty", skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(default, deserialize_with = "none_if_empty", skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub col: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    /// The editor sends back the full GET payload. Only the server sets the resolved cell.
    #[serde(default, deserialize_with = "ignore_cell", skip_serializing_if = "Option::is_none")]
    pub cell: Option<Cell>,
    /// Last: the TOML writer emits sub-tables after the plain values.
    #[serde(default)]
    pub steps: Option<Vec<EditStep>>,
}

fn ignore_cell<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Cell>, D::Error> {
    IgnoredAny::deserialize(d)?;
    Ok(None)
}

fn none_if_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.filter(|s| !s.is_empty()))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, deserialize_with = "none_if_empty", skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(default, deserialize_with = "none_if_empty", skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeck {
    port: Option<u16>,
    https: Option<bool>,
    columns: Option<Spanned<u32>>,
    theme: Option<Spanned<String>>,
    icon: Option<Spanned<String>>,
    mode: Option<Spanned<String>>,
    #[serde(default)]
    button: Vec<Spanned<RawButton>>,
    #[serde(default)]
    page: Vec<Spanned<RawPage>>,
    obs: Option<Spanned<RawObs>>,
    discord: Option<Spanned<RawDiscord>>,
    /// Pre-0.12 files may still have `[adguard]`; it is ignored and dropped on save.
    #[allow(dead_code)]
    adguard: Option<toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawObs {
    url: RawField,
    password: RawField,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDiscord {
    client_id: RawField,
    client_secret: RawField,
}

/// Untyped, so a toml type error cannot quote the value (it may be a secret); see `section_str`.
type RawField = Option<Spanned<toml::Value>>;

fn section_str(
    src: &str,
    field: RawField,
    section: &str,
) -> Result<Option<Spanned<String>>, String> {
    field
        .map(|field| {
            let span = field.span();
            match field.into_inner() {
                toml::Value::String(value) => Ok(Spanned::new(span, value)),
                _ => Err(line_error(src, span, format!("invalid value in [{section}]"))),
            }
        })
        .transpose()
}

/// What a button may refer to: page names and the integration sections.
struct Ctx<'a> {
    pages: &'a HashMap<String, usize>,
    obs: bool,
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
    /// Removed in 0.21 (symbols and images replaced it): still accepted in any form, ignored and dropped on save.
    #[allow(dead_code)]
    icon: RawField,
    symbol: Option<Spanned<String>>,
    image: Option<Spanned<String>>,
    color: Option<Spanned<String>>,
    action: Option<Spanned<String>>,
    // Untyped: a toml type error would quote the value (a text, link, launch target or its arguments).
    target: RawField,
    args: RawField,
    keys: Option<Spanned<String>>,
    repeat: Option<bool>,
    hold: Option<bool>,
    text: RawField,
    // Untyped, so an invalid stat or layout gets the same error regardless of type.
    stat: RawField,
    layout: RawField,
    scene: RawField,
    filter: RawField,
    row: RawField,
    col: RawField,
    size: RawField,
    // Untyped, so a wrong type is reported with its step number (toml would only give a line).
    wait: RawField,
    steps: Option<Vec<Spanned<RawButton>>>,
}

fn raw_string(
    src: &str,
    span: &Range<usize>,
    field: &RawField,
    name: &str,
    prefix: &str,
) -> Result<Option<String>, String> {
    match field.as_ref().map(|f| f.get_ref()) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(line_error(
            src,
            span.clone(),
            format!("{prefix}`{name}` must be a string"),
        )),
    }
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

pub fn valid_image_name(name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else {
        return false;
    };
    (1..=40).contains(&stem.len())
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && ["png", "jpg", "jpeg", "webp"]
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

/// Checks a section `url`. Messages never contain the value: config errors reach paired devices.
fn check_url(
    src: &str,
    url: &Spanned<String>,
    prefix: &str,
    wrong_prefix: &str,
) -> Result<(), String> {
    let value = url.get_ref();
    // Only the authority can hold a login; `@` in a path or query is allowed.
    let after_scheme = value.split_once("://").map_or(value.as_str(), |(_, rest)| rest);
    if after_scheme.split(['/', '?', '#']).next().is_some_and(|authority| authority.contains('@')) {
        return Err(line_error(
            src,
            url.span(),
            "url must not contain a user name or password; use username and password".into(),
        ));
    }
    // Trimmed so a bare `ws://` or `http://` without a host is rejected too.
    if !value.trim_end_matches('/').starts_with(prefix) {
        return Err(line_error(src, url.span(), wrong_prefix.into()));
    }
    Ok(())
}

#[derive(Deserialize)]
struct SectionSpans {
    obs: Option<Spanned<IgnoredAny>>,
    discord: Option<Spanned<IgnoredAny>>,
}

/// The integration section a toml error lies in, for a section that is not a table
/// (`obs = "..."`): toml would quote the value, which may be a secret.
fn error_section(src: &str, at: usize) -> Option<&'static str> {
    let spans: SectionSpans = toml::from_str(src).ok()?;
    [("obs", spans.obs), ("discord", spans.discord)]
        .into_iter()
        .find(|(_, span)| span.as_ref().is_some_and(|s| s.span().contains(&at)))
        .map(|(name, _)| name)
}

/// Best-effort read of the top-level `https` key from a toml that does not parse, so a typo cannot silently drop TLS.
pub fn sniff_https(source: &str) -> bool {
    for line in source.lines().map(str::trim_start) {
        if line.starts_with('[') {
            break;
        }
        let key = ["https", "\"https\"", "'https'"].into_iter().find_map(|key| line.strip_prefix(key));
        if let Some(rest) = key {
            if let Some(value) = rest.trim_start().strip_prefix('=') {
                return !value.trim().starts_with("false");
            }
        }
    }
    false
}

pub fn parse(src: &str) -> Result<Deck, String> {
    parse_models(src).map(|(deck, _)| deck)
}

pub fn parse_edit(src: &str) -> Result<EditConfig, String> {
    parse_models(src).map(|(_, edit)| edit)
}

pub(crate) fn parse_models(src: &str) -> Result<(Deck, EditConfig), String> {
    let raw: RawDeck = toml::from_str(src).map_err(|e| {
        let span = e.span().unwrap_or(0..0);
        let line = line_of(src, span.clone());
        match error_section(src, span.start) {
            Some(section) => format!("line {line}: invalid value in [{section}]"),
            None => format!("line {line}: {}", e.message()),
        }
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
    deck.https = raw.https.unwrap_or(false);
    if let Some(theme) = &raw.theme {
        deck.theme = match theme.get_ref().as_str() {
            // ipad and control (before 0.21) became default.
            "default" | "ipad" | "control" => Theme::Default,
            "matte" => Theme::Matte,
            "neon" => Theme::Neon,
            "transit" => Theme::Transit,
            "draft" => Theme::Draft,
            "block" => Theme::Block,
            _ => {
                return Err(err(
                    theme.span(),
                    "`theme` must be one of default, matte, neon, transit, draft, block".into(),
                ));
            }
        };
    }
    if let Some(icon) = &raw.icon {
        deck.icon = AppIcon::from_str_opt(icon.get_ref()).ok_or_else(|| {
            err(icon.span(), "`icon` must be one of leaf, flower, gate, tap, seal".into())
        })?;
    }
    if let Some(mode) = &raw.mode {
        deck.mode = match mode.get_ref().as_str() {
            "system" => Mode::System,
            "dark" => Mode::Dark,
            "light" => Mode::Light,
            _ => return Err(err(mode.span(), "`mode` must be one of system, dark, light".into())),
        };
    }
    let mut edit_obs = None;
    if let Some(obs) = raw.obs {
        let obs = obs.into_inner();
        let password = section_str(src, obs.password, "obs")?.map(Spanned::into_inner);
        let raw_url = section_str(src, obs.url, "obs")?;
        if let Some(url) = &raw_url {
            check_url(src, url, "ws://", "[obs] url must start with ws://")?;
        }
        let raw_url = raw_url.map(Spanned::into_inner);
        edit_obs = Some(EditObs {
            url: raw_url.clone(),
            password: password.clone(),
            password_set: password.is_some(),
            clear_password: false,
        });
        let url = raw_url.unwrap_or_else(|| "ws://127.0.0.1:4455".into());
        deck.obs = Some(ObsConfig { url, password });
    }
    let mut edit_discord = None;
    if let Some(discord) = raw.discord {
        let discord = discord.into_inner();
        let client_secret = section_str(src, discord.client_secret, "discord")?.map(Spanned::into_inner);
        let client_id = section_str(src, discord.client_id, "discord")?;
        if let Some(id) = &client_id {
            let value = id.get_ref();
            if !(17..=20).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(line_error(src, id.span(), "`client_id` must be the application's numeric ID".into()));
            }
        }
        let client_id = client_id.map(Spanned::into_inner);
        edit_discord = Some(EditDiscord {
            client_id: client_id.clone(),
            client_secret: client_secret.clone(),
            secret_set: client_secret.is_some(),
            clear_secret: false,
        });
        deck.discord = Some(DiscordConfig { client_id, client_secret });
    }
    let columns = parse_columns(src, raw.columns.as_ref(), deck.pages[0].columns)?;
    let mut edit = EditConfig {
        port: deck.port,
        columns,
        https: deck.https,
        theme: Some(deck.theme.as_str().to_owned()).filter(|t| *t != Theme::Default.as_str()),
        icon: Some(deck.icon.as_str().to_owned()).filter(|i| *i != AppIcon::Gate.as_str()),
        mode: raw.mode.map(Spanned::into_inner),
        pages: Vec::new(),
        obs: edit_obs,
        discord: edit_discord,
    };
    let mut page_indices = HashMap::new();
    let obs = deck.obs.is_some();
    let parse_buttons = |raw: Vec<Spanned<RawButton>>, pages: &HashMap<String, usize>, columns| {
        let ctx = Ctx {
            pages,
            obs,
        };
        let mut buttons = Vec::with_capacity(raw.len());
        let mut edit_buttons = Vec::with_capacity(raw.len());
        let mut spans = Vec::with_capacity(raw.len());
        for raw_button in raw {
            spans.push(raw_button.span());
            let (button, edit_button) = parse_button(src, raw_button, &ctx)?;
            buttons.push(button);
            edit_buttons.push(edit_button);
        }
        let cells = layout::place(columns, &buttons).map_err(|(index, message)| {
            let label = &buttons[index].label;
            err(spans[index].clone(), format!("{label:?}: {message}"))
        })?;
        Ok::<_, String>((buttons, edit_buttons, cells))
    };

    if raw.page.is_empty() {
        let main = &mut deck.pages[0];
        page_indices.insert(main.name.to_lowercase(), 0);
        main.columns = columns;
        let (buttons, edit_buttons, cells) = parse_buttons(raw.button, &page_indices, columns)?;
        main.buttons = buttons;
        main.cells = cells;
        edit.pages.push(EditPage {
            name: main.name.clone(),
            columns: None,
            apps: Vec::new(),
            buttons: edit_buttons,
        });
        return Ok((deck, edit));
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
        edit.pages.push(EditPage {
            name: name.into(),
            columns: page.columns.as_ref().map(|value| *value.get_ref()),
            apps: apps.clone(),
            buttons: Vec::new(),
        });
        deck.pages.push(Page {
            name: name.into(),
            columns,
            apps,
            buttons: Vec::new(),
            cells: Vec::new(),
        });
    }

    for ((page, edit_page), raw_page) in deck.pages.iter_mut().zip(&mut edit.pages).zip(raw.page) {
        (page.buttons, edit_page.buttons, page.cells) =
            parse_buttons(raw_page.into_inner().button, &page_indices, page.columns)?;
    }
    Ok((deck, edit))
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

/// One action of a button (or macro step); every message is `line N: {prefix}{message}`.
/// `repeat` is checked by the caller, because steps forbid it altogether.
fn parse_action(
    src: &str,
    span: Range<usize>,
    b: &RawButton,
    ctx: &Ctx,
    prefix: &str,
) -> Result<Action, String> {
    let err = |span, message: String| line_error(src, span, format!("{prefix}{message}"));
    let act = b.action.as_ref().ok_or_else(|| err(span.clone(), "button is missing `action`".into()))?;
    let target = raw_string(src, &span, &b.target, "target", prefix)?;
    Ok(match act.get_ref().as_str() {
        "launch" => Action::Launch {
            target: target
                .clone()
                .ok_or_else(|| err(span.clone(), "`launch` needs `target`".into()))?,
            args: raw_string(src, &span, &b.args, "args", prefix)?,
        },
        "hotkey" => {
            let k = b
                .keys
                .as_ref()
                .ok_or_else(|| err(span.clone(), "`hotkey` needs `keys`".into()))?;
            Action::Hotkey {
                keys: parse_keys(k.get_ref()).map_err(|m| err(k.span(), m))?,
            }
        }
        name @ ("discord_mute" | "discord_deafen") => {
            let keys = match &b.keys {
                Some(k) => parse_keys(k.get_ref()).map_err(|m| err(k.span(), m))?,
                None => parse_keys(discord_default_keys(name).unwrap()).expect("default keys parse"),
            };
            if name == "discord_mute" {
                Action::DiscordMute { keys }
            } else {
                Action::DiscordDeafen { keys }
            }
        }
        "discord_sound" => Action::DiscordSound,
        "mic_mute" => Action::MicMute,
        "audio_output" => Action::AudioOutput {
            device: target
                .clone()
                .filter(|target| !target.is_empty())
                .ok_or_else(|| err(span.clone(), "`audio_output` needs `target`".into()))?,
        },
        "volume_up" => Action::VolumeUp,
        "volume_down" => Action::VolumeDown,
        "mute" => Action::Mute,
        "play_pause" => Action::PlayPause,
        "next" => Action::Next,
        "previous" => Action::Previous,
        "lock" => Action::Lock,
        "volume" => {
            Action::Volume { level: None }
        }
        "page" => {
            let target = target
                .as_deref()
                .ok_or_else(|| err(span.clone(), "`page` needs `target`".into()))?;
            let page = ctx
                .pages
                .get(&target.to_lowercase())
                .copied()
                .ok_or_else(|| err(span.clone(), format!("unknown page `{target}`")))?;
            Action::Page { page }
        }
        name @ ("obs_scene" | "obs_mute" | "obs_volume" | "obs_source" | "obs_filter" | "obs_record" | "obs_stream" | "obs_replay"
        | "obs_replay_save" | "obs_virtualcam" | "obs_studio" | "obs_transition"
        | "obs_record_pause" | "obs_screenshot") => {
            if !ctx.obs {
                return Err(err(
                    span.clone(),
                    format!("`{name}` needs an [obs] section"),
                ));
            }
            let target = || {
                target
                    .filter(|target| !target.is_empty())
                    .ok_or_else(|| err(span.clone(), format!("`{name}` needs `target`")))
            };
            let named = |field: &str, raw: &RawField| {
                raw_string(src, &span, raw, field, prefix)?
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| err(span.clone(), format!("`{name}` needs `{field}`")))
            };
            match name {
                "obs_scene" => Action::ObsScene { scene: target()? },
                "obs_mute" => Action::ObsMute { input: target()? },
                "obs_volume" => Action::ObsVolume { input: target()?, level: None },
                "obs_source" => Action::ObsSource {
                    scene: named("scene", &b.scene)?,
                    source: target()?,
                },
                "obs_filter" => Action::ObsFilter {
                    source: target()?,
                    filter: named("filter", &b.filter)?,
                },
                "obs_record" => Action::ObsRecord,
                "obs_stream" => Action::ObsStream,
                "obs_replay" => Action::ObsReplay,
                "obs_replay_save" => Action::ObsReplaySave,
                "obs_virtualcam" => Action::ObsVirtualCam,
                "obs_studio" => Action::ObsStudio,
                "obs_transition" => Action::ObsTransition,
                "obs_record_pause" => Action::ObsRecordPause,
                "obs_screenshot" => Action::ObsScreenshot,
                _ => unreachable!("only matched OBS actions"),
            }
        }
        "text" => {
            let text = raw_string(src, &span, &b.text, "text", prefix)?
                .ok_or_else(|| err(span.clone(), "`text` needs `text`".into()))?;
            Action::Text { text: check_text(&text).map_err(|m| err(span.clone(), m.into()))? }
        }
        "url" => {
            let url = target.ok_or_else(|| err(span.clone(), "`url` needs `target`".into()))?;
            check_link(&url).map_err(|m| err(span.clone(), m.into()))?;
            Action::Url { url }
        }
        "now_playing" => Action::NowPlaying,
        "player" => {
            if b.image.is_some() {
                return Err(err(span, "`player` does not take `image`".into()));
            }
            let layout = match &b.layout {
                None => PlayerLayout::default(),
                Some(field) => match field.get_ref().as_str() {
                    Some("compact") => PlayerLayout::Compact,
                    Some("cover") => PlayerLayout::Cover,
                    _ => {
                        return Err(err(
                            field.span(),
                            "`layout` must be one of compact, cover".into(),
                        ));
                    }
                },
            };
            Action::Player { layout }
        }
        "mixer" => {
            if b.image.is_some() {
                return Err(err(span, "`mixer` does not take `image`".into()));
            }
            Action::Mixer
        }
        "stat" => {
            let stat = match b.stat.as_ref().map(|f| f.get_ref()) {
                Some(toml::Value::String(v)) if v == "cpu" => StatKind::Cpu,
                Some(toml::Value::String(v)) if v == "ram" => StatKind::Ram,
                Some(toml::Value::String(v)) if v == "clock" => StatKind::Clock,
                _ => return Err(err(span, "`stat` must be cpu, ram or clock".into())),
            };
            Action::Stat { stat }
        }
        "adguard_protection" => {
            return Err(err(act.span(), "`adguard_protection` was removed in 0.12; delete this button".into()))
        }
        other => return Err(err(act.span(), format!("unknown action `{other}`"))),
    })
}

fn parse_step(
    src: &str,
    step: Spanned<RawButton>,
    k: usize,
    ctx: &Ctx,
) -> Result<(Step, EditStep), String> {
    let span = step.span();
    let s = step.into_inner();
    let prefix = format!("step {k}: ");
    let err = |message: String| line_error(src, span.clone(), format!("{prefix}{message}"));
    let forbidden = [
        ("label", s.label.is_some()),
        ("symbol", s.symbol.is_some()),
        ("image", s.image.is_some()),
        ("color", s.color.is_some()),
        ("repeat", s.repeat.is_some()),
        ("hold", s.hold.is_some()),
        ("row", s.row.is_some()),
        ("col", s.col.is_some()),
        ("size", s.size.is_some()),
        ("steps", s.steps.is_some()),
        // A stat, player or mixer step says `cannot be a step` below instead.
        ("stat", s.stat.is_some() && s.action.as_ref().is_none_or(|a| a.get_ref() != "stat")),
        ("layout", s.layout.is_some() && s.action.as_ref().is_none_or(|a| a.get_ref() != "player")),
        ("scene", s.scene.is_some() && s.action.as_ref().is_none_or(|a| a.get_ref() != "obs_source")),
        ("filter", s.filter.is_some() && s.action.as_ref().is_none_or(|a| a.get_ref() != "obs_filter")),
    ];
    if let Some((name, _)) = forbidden.iter().find(|(_, present)| *present) {
        return Err(err(format!("steps do not take `{name}`")));
    }
    let edit = |action: Option<String>, wait: Option<u64>| -> Result<EditStep, String> {
        Ok(EditStep {
            action,
            wait,
            target: raw_string(src, &span, &s.target, "target", &prefix)?,
            args: raw_string(src, &span, &s.args, "args", &prefix)?,
            keys: s.keys.as_ref().map(|k| k.get_ref().clone()),
            text: raw_string(src, &span, &s.text, "text", &prefix)?,
            scene: raw_string(src, &span, &s.scene, "scene", &prefix)?,
            filter: raw_string(src, &span, &s.filter, "filter", &prefix)?,
        })
    };
    match (&s.action, &s.wait) {
        (Some(_), Some(_)) => Err(err("use either `wait` or `action`".into())),
        (None, None) => Err(err("needs `action` or `wait`".into())),
        (None, Some(wait)) => {
            let ms = wait
                .get_ref()
                .as_integer()
                .filter(|ms| (1..=MAX_WAIT_MS).contains(ms))
                .ok_or_else(|| err("`wait` must be 1 to 10000 ms".into()))?;
            if s.target.is_some() || s.args.is_some() || s.keys.is_some() || s.text.is_some() || s.scene.is_some() || s.filter.is_some() {
                return Err(err("`wait` takes no other fields".into()));
            }
            let step = Step::Wait(std::time::Duration::from_millis(ms as u64));
            Ok((step, edit(None, Some(ms as u64))?))
        }
        (Some(act), None) => {
            let name = act.get_ref();
            if matches!(
                name.as_str(),
                "multi" | "page" | "volume" | "obs_volume" | "now_playing" | "stat" | "player" | "mixer"
            ) {
                return Err(err(format!("`{name}` cannot be a step")));
            }
            let action = parse_action(src, span.clone(), &s, ctx, &prefix)?;
            Ok((Step::Run(action), edit(Some(name.clone()), None)?))
        }
    }
}

fn parse_button(
    src: &str,
    button: Spanned<RawButton>,
    ctx: &Ctx,
) -> Result<(Button, EditButton), String> {
    let err = |span, message| line_error(src, span, message);
    let span = button.span();
    let mut b = button.into_inner();
    let label = b
        .label
        .clone()
        .ok_or_else(|| err(span.clone(), "button is missing `label`".into()))?;
    let act = b
        .action
        .clone()
        .ok_or_else(|| err(span.clone(), "button is missing `action`".into()))?;
    let raw_steps = b.steps.take();
    let multi = act.get_ref() == "multi";
    if multi {
        if !raw_steps.as_ref().is_some_and(|s| (1..=MAX_STEPS).contains(&s.len())) {
            return Err(err(span, "`multi` needs 1 to 20 steps".into()));
        }
    } else if raw_steps.is_some() {
        return Err(err(span, "only `multi` takes `steps`".into()));
    }
    if b.wait.is_some() {
        return Err(err(span, "only a step takes `wait`".into()));
    }
    if b.stat.is_some() && act.get_ref() != "stat" {
        return Err(err(span, "only `stat` takes `stat`".into()));
    }
    if b.layout.is_some() && act.get_ref() != "player" {
        return Err(err(span, "only `player` takes `layout`".into()));
    }
    if b.scene.is_some() && act.get_ref() != "obs_source" {
        return Err(err(span, "only `obs_source` takes `scene`".into()));
    }
    if b.filter.is_some() && act.get_ref() != "obs_filter" {
        return Err(err(span, "only `obs_filter` takes `filter`".into()));
    }
    if multi && b.repeat.is_some() {
        return Err(err(span, "`multi` does not take `repeat`".into()));
    }
    let mut edit_steps = None;
    let action = match raw_steps {
        Some(raw_steps) => {
            let n = raw_steps.len();
            let (mut steps, mut edits, mut total) = (Vec::with_capacity(n), Vec::with_capacity(n), 0);
            for (i, raw_step) in raw_steps.into_iter().enumerate() {
                let (k, step_span) = (i + 1, raw_step.span());
                let step_err = |m: &str| line_error(src, step_span.clone(), format!("step {k}: {m}"));
                let (step, edit) = parse_step(src, raw_step, k, ctx)?;
                match &step {
                    Step::Run(Action::Lock) if k < n => {
                        return Err(step_err("`lock` must be the last step"))
                    }
                    Step::Wait(d) => {
                        total += d.as_millis() as i64;
                        if total > MAX_WAIT_MS {
                            return Err(step_err("waits add up to more than 10000 ms"));
                        }
                    }
                    _ => {}
                }
                steps.push(step);
                edits.push(edit);
            }
            edit_steps = Some(edits);
            Action::Multi { steps }
        }
        None => parse_action(src, span.clone(), &b, ctx, "")?,
    };
    let target = raw_string(src, &span, &b.target, "target", "")?;
    if let Some(symbol) = &b.symbol {
        let name = symbol.get_ref();
        if !is_symbol(name) {
            // Echo only a plain name: bidi or control characters could reorder the deck's error banner.
            let plain = (1..=40).contains(&name.len())
                && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
            let msg = if plain { format!("unknown symbol `{name}`") } else { "unknown symbol".to_owned() };
            return Err(err(symbol.span(), msg));
        }
    }
    if let Some(c) = &b.color {
        if !is_hex_color(c.get_ref()) {
            return Err(err(
                c.span(),
                format!("color must be #rgb or #rrggbb, got `{}`", c.get_ref()),
            ));
        }
    }
    if let Some(image) = &b.image {
        if !valid_image_name(image.get_ref()) {
            return Err(err(
                image.span(),
                format!(
                    "image must be 1 to 40 letters, digits, _ or - followed by .png, .jpg, .jpeg or .webp, got `{}`",
                    image.get_ref()
                ),
            ));
        }
    }
    if b.repeat.is_some()
        && (action.obs_kind().is_some() || matches!(
            action,
            Action::Volume { .. }
                | Action::Page { .. }
                | Action::Text { .. }
                | Action::Url { .. }
                | Action::NowPlaying
                | Action::Player { .. }
                | Action::Mixer
                | Action::Stat { .. }
                | Action::DiscordMute { .. }
                | Action::DiscordDeafen { .. }
                | Action::DiscordSound
                | Action::MicMute
                | Action::AudioOutput { .. }
        ))
    {
        return Err(err(span, format!("`{}` does not take `repeat`", act.get_ref())));
    }
    if b.hold.is_some() && !matches!(action, Action::Hotkey { .. }) {
        return Err(err(span, format!("`{}` does not take `hold`", act.get_ref())));
    }
    let hold = b.hold == Some(true);
    if hold && b.repeat == Some(true) {
        return Err(err(span, "`hold` and `repeat` cannot both be set".into()));
    }
    let repeat = b
        .repeat
        .unwrap_or(matches!(action, Action::VolumeUp | Action::VolumeDown));
    let coordinate = |raw: RawField, name: &str| {
        raw.map(|field| {
            field.get_ref().as_integer().and_then(|value| u32::try_from(value).ok()).ok_or_else(|| {
                err(span.clone(), format!("`{name}` must be a nonnegative integer"))
            })
        })
        .transpose()
    };
    let row = coordinate(b.row, "row")?;
    let col = coordinate(b.col, "col")?;
    if row.is_some() != col.is_some() {
        return Err(err(span, "`row` and `col` must be set together".into()));
    }
    let raw_size = raw_string(src, &span, &b.size, "size", "")?;
    let size = raw_size
        .as_deref()
        .map(|value| Size::parse(value, &action).map_err(|message| err(span.clone(), message.into())))
        .transpose()?;
    let edit = EditButton {
        label,
        symbol: b.symbol.map(Spanned::into_inner),
        image: b.image.map(Spanned::into_inner),
        color: b.color.map(Spanned::into_inner),
        action: act.into_inner(),
        target,
        args: raw_string(src, &span, &b.args, "args", "")?,
        keys: b.keys.map(Spanned::into_inner),
        repeat: b.repeat,
        hold: b.hold,
        text: raw_string(src, &span, &b.text, "text", "")?,
        stat: raw_string(src, &span, &b.stat, "stat", "")?,
        layout: raw_string(src, &span, &b.layout, "layout", "")?,
        scene: raw_string(src, &span, &b.scene, "scene", "")?,
        filter: raw_string(src, &span, &b.filter, "filter", "")?,
        row,
        col,
        size: raw_size,
        cell: None,
        steps: edit_steps,
    };
    let button = Button {
        label: edit.label.clone(),
        symbol: edit.symbol.clone(),
        image: edit.image.clone(),
        color: edit.color.clone(),
        action,
        repeat,
        hold,
        pos: row.zip(col),
        size,
    };
    Ok((button, edit))
}

pub const EDITOR_HEADER: &str = "\
# Tapamori buttons, saved by the editor (tray menu: Edit buttons).\n\
# You can still edit this file by hand. The editor rewrites it on save and\n\
# does not keep comments; the previous file is kept as tapamori.toml.bak.\n\
# Field reference: README, sections \"Editing tapamori.toml by hand\" and \"Actions\".\n\n";

#[derive(Serialize)]
struct TomlOut<'a> {
    port: u16,
    columns: u32,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    https: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    theme: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<&'a str>,
    obs: Option<TomlObs<'a>>,
    discord: Option<TomlDiscord<'a>>,
    page: Vec<TomlPage<'a>>,
}

/// `[obs]` without the editor-only flags.
#[derive(Serialize)]
struct TomlObs<'a> {
    url: Option<&'a str>,
    password: Option<&'a str>,
}

/// `[discord]` without the editor-only flags.
#[derive(Serialize)]
struct TomlDiscord<'a> {
    client_id: Option<&'a str>,
    client_secret: Option<&'a str>,
}

#[derive(Serialize)]
struct TomlPage<'a> {
    name: &'a str,
    columns: Option<u32>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    apps: &'a [String],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    button: Vec<EditButton>,
}

/// Follows an OBS rename in every button and macro step; true if anything changed.
pub fn rename_obs(edit: &mut EditConfig, rename: &ObsRename) -> bool {
    let mut changed = false;
    for button in edit.pages.iter_mut().flat_map(|p| p.buttons.iter_mut()) {
        changed |= rename_fields(&button.action, &mut button.target, &mut button.scene, &mut button.filter, rename);
        for step in button.steps.iter_mut().flatten() {
            let action = step.action.clone().unwrap_or_default();
            changed |= rename_fields(&action, &mut step.target, &mut step.scene, &mut step.filter, rename);
        }
    }
    changed
}

fn rename_fields(
    action: &str,
    target: &mut Option<String>,
    scene: &mut Option<String>,
    filter: &mut Option<String>,
    r: &ObsRename,
) -> bool {
    fn set(field: &mut Option<String>, old: &str, new: &str) -> bool {
        if field.as_deref() != Some(old) {
            return false;
        }
        *field = Some(new.to_owned());
        true
    }
    match r {
        ObsRename::Scene { old, new } => match action {
            "obs_scene" | "obs_filter" => set(target, old, new),
            // A scene can also be nested in another scene as a source.
            "obs_source" => set(scene, old, new) | set(target, old, new),
            _ => false,
        },
        ObsRename::Input { old, new } => match action {
            "obs_mute" | "obs_volume" | "obs_source" | "obs_filter" => set(target, old, new),
            _ => false,
        },
        ObsRename::Filter { source, old, new } => {
            action == "obs_filter" && target.as_deref() == Some(source) && set(filter, old, new)
        }
    }
}

pub fn to_toml(c: &EditConfig) -> Result<String, String> {
    let out = TomlOut {
        port: c.port,
        columns: c.columns,
        https: c.https,
        theme: c.theme.as_deref().filter(|theme| *theme != Theme::Default.as_str()),
        icon: c.icon.as_deref().filter(|icon| *icon != AppIcon::Gate.as_str()),
        mode: c.mode.as_deref().filter(|mode| *mode != Mode::System.as_str()),
        obs: c.obs.as_ref().map(|o| TomlObs {
            url: o.url.as_deref(),
            password: o.password.as_deref(),
        }),
        discord: c.discord.as_ref().map(|d| TomlDiscord {
            client_id: d.client_id.as_deref(),
            client_secret: d.client_secret.as_deref(),
        }),
        page: c
            .pages
            .iter()
            .map(|page| TomlPage {
                name: &page.name,
                columns: page.columns,
                apps: &page.apps,
                button: page
                    .buttons
                    .iter()
                    .cloned()
                    .map(|mut button| {
                        button.cell = None;
                        // Keep invalid fields so the editor PUT's parse can report them.
                        if button.action == "player"
                            && button.layout.as_deref() == Some(PlayerLayout::Compact.as_str())
                        {
                            button.layout = None;
                        }
                        drop_default_keys(Some(&button.action), &mut button.keys);
                        for step in button.steps.iter_mut().flatten() {
                            drop_default_keys(step.action.as_deref(), &mut step.keys);
                        }
                        button
                    })
                    .collect(),
            })
            .collect(),
    };
    let body = toml::to_string(&out).map_err(|e| e.to_string())?;
    Ok(format!("{EDITOR_HEADER}{body}"))
}

#[derive(Debug, PartialEq)]
pub enum Saved {
    Done,
    /// The file on disk is missing or not the one the caller checked against; nothing was written.
    Conflict,
    /// Saved, but `.bak` could not be replaced; the previous file is kept at this path instead.
    BackupAt(PathBuf),
}

/// Saves only if the file exists and `unchanged` accepts its bytes, checked after staging so a hand edit made
/// meanwhile is a conflict. The checked bytes are staged apart and become `.bak` (or `.bak.new` if `.bak`
/// cannot be replaced) only once the save succeeded, so a failed save never touches a recovery file.
pub fn save_with_backup(path: &Path, contents: &str, unchanged: impl FnOnce(&[u8]) -> bool) -> io::Result<Saved> {
    let temp = path.with_extension("toml.tmp");
    let staged_bak = path.with_extension("toml.bak.tmp");
    let mut staged = false;
    let result = (|| {
        let mut file = crate::acl::create(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        let current = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Saved::Conflict),
            Err(e) => return Err(e),
        };
        if !unchanged(&current) {
            return Ok(Saved::Conflict);
        }
        // shortcut: only a hand edit outside Tapamori between this check and the rename is lost; every Tapamori write holds the deck lock.
        staged = true;
        crate::acl::create(&staged_bak)?.write_all(&current)?;
        fs::rename(&temp, path)?;
        if fs::rename(&staged_bak, path.with_extension("toml.bak")).is_ok() {
            return Ok(Saved::Done);
        }
        let kept = path.with_extension("toml.bak.new");
        // shortcut: if even this rename fails, the staged file itself is the recovery copy and the next save reuses its name.
        Ok(Saved::BackupAt(if fs::rename(&staged_bak, &kept).is_ok() { kept } else { staged_bak.clone() }))
    })();
    let _ = fs::remove_file(&temp);
    // Only a copy this call wrote, and never the one it hands back.
    if staged && !matches!(&result, Ok(Saved::BackupAt(kept)) if *kept == staged_bak) {
        let _ = fs::remove_file(&staged_bak);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_https_reads_top_level_only_and_fails_closed() {
        assert!(sniff_https("port = 7878
https = true
columns = 
"));
        assert!(sniff_https("https=true # on
"));
        assert!(sniff_https("  https = \"yes\"
"));
        assert!(sniff_https("https = tru
"));
        assert!(!sniff_https("https = false
"));
        assert!(!sniff_https("# https = true
port = 1
"));
        assert!(!sniff_https("[obs]
https = true
"));
        assert!(!sniff_https("httpsx = true
"));
        assert!(!sniff_https(""));
        assert!(sniff_https("\"https\" = true\n"));
        assert!(sniff_https("'https'=true\n"));
        assert!(!sniff_https("\"https\" = false\n"));
        assert!(!sniff_https("\"httpsx\" = true\n"));
    }

    #[test]
    fn overlap_is_line_error() {
        let src = "columns = 5\n\
            [[button]]\nlabel='First'\naction='mute'\nrow=1\ncol=2\nsize='2x2'\n\
            [[button]]\nlabel='Later'\naction='mute'\nrow=2\ncol=3\n";
        let error = parse(src).unwrap_err();
        assert!(error.starts_with("line 8:") && error.contains("overlap"), "{error}");
    }

    #[test]
    fn sticks_out_is_line_error() {
        let src = "columns=5\n[[page]]\nname='Small'\ncolumns=3\n\
            [[page.button]]\nlabel='Wide'\naction='mute'\nrow=1\ncol=3\nsize='2x2'\n";
        let error = parse(src).unwrap_err();
        assert!(error.starts_with("line 5:") && error.contains("columns"), "{error}");
    }

    #[test]
    fn below_min_is_line_error() {
        for fields in [
            "action='volume'\nsize='1x1'",
        ] {
            let error = parse(&format!("[[button]]\nlabel='Small'\n{fields}\n")).unwrap_err();
            assert!(error.starts_with("line 1:") && error.contains("minimum"), "{error}");
        }
    }

    #[test]
    fn row_without_col_is_line_error() {
        for field in ["row", "col"] {
            let src = format!("[[button]]\nlabel='Half pinned'\naction='mute'\n{field}=1\n");
            let error = parse(&src).unwrap_err();
            assert!(error.starts_with("line 1:") && error.contains("`row`") && error.contains("`col`"), "{error}");
        }
    }

    #[test]
    fn invalid_grid_fields_are_line_errors() {
        for (fields, field) in [
            ("row=0\ncol=1", "row"),
            ("row=-1\ncol=1", "row"),
            ("row=101\ncol=1", "row"),
            ("row=1\ncol=0", "col"),
            ("row=1\ncol=6", "col"),
            ("row=1\ncol='1'", "col"),
            ("size=1", "size"),
            ("size=' 1x1'", "size"),
            ("size='1X1'", "size"),
            ("size='1x0'", "size"),
            ("size='fullx7'", "size"),
            ("size='6x1'", "size"),
        ] {
            let src = format!("[[button]]\nlabel='Invalid'\naction='mute'\n{fields}\n");
            let error = parse(&src).unwrap_err();
            assert!(error.starts_with("line 1:") && error.contains(&format!("`{field}`")), "{error}");
        }
        let error = parse("[[button]]\nlabel='Volume'\naction='volume'\nsize='fullx2'\n").unwrap_err();
        assert!(error.starts_with("line 1:") && error.contains("height"), "{error}");
    }

    #[test]
    fn size_in_step_is_error() {
        for (field, value) in [("row", "1"), ("col", "1"), ("size", "'full'")] {
            let src = format!("[[button]]\nlabel='Macro'\naction='multi'\n\
                [[button.steps]]\naction='mute'\n{field}={value}\n");
            assert_eq!(parse(&src).unwrap_err(), format!("line 4: step 1: steps do not take `{field}`"));
        }
    }

    #[test]
    fn pinned_fields_round_trip() {
        for (size, height) in [("full", 2), ("fullx3", 3)] {
            let src = format!("[[button]]\nlabel='Music'\naction='player'\nrow=4\ncol=1\nsize='{size}'\n");
            let edit = parse_edit(&src).unwrap();
            let written = to_toml(&edit).unwrap();
            for field in ["row = 4".into(), "col = 1".into(), format!("size = {size:?}")] {
                assert!(written.lines().any(|line| line == field.as_str()), "{written}");
            }
            assert_eq!(parse_edit(&written).unwrap(), edit);
            let widened = written.replace("columns = 5", "columns = 6");
            let deck = parse(&widened).unwrap();
            assert_eq!(deck.pages[0].cells, [Cell { row: 4, col: 1, w: 6, h: height }]);
        }
    }

    #[test] fn theme_defaults_to_default() { assert_eq!(parse("[[button]]\nlabel='x'\naction='lock'\n").unwrap().theme, Theme::Default); }
    #[test] fn theme_parses_all_and_maps_the_old_apple_designs() { for (t, want) in [("default","default"),("matte","matte"),("neon","neon"),("transit","transit"),("draft","draft"),("block","block"),("ipad","default"),("control","default")] { assert_eq!(parse(&format!("theme = '{t}'\n[[button]]\nlabel='x'\naction='lock'\n")).unwrap().theme.as_str(), want); } }
    #[test] fn theme_unknown_has_line() { let e = parse("columns = 4\ntheme = 'pink'\n[[button]]\nlabel='x'\naction='lock'\n").unwrap_err(); assert_eq!(e, "line 2: `theme` must be one of default, matte, neon, transit, draft, block"); }
    #[test] fn mode_defaults_to_system() { assert_eq!(parse("[[button]]\nlabel='x'\naction='lock'\n").unwrap().mode, Mode::System); }
    #[test] fn mode_parses_all_three() { for m in ["system","dark","light"] { assert_eq!(parse(&format!("mode = '{m}'\n[[button]]\nlabel='x'\naction='lock'\n")).unwrap().mode.as_str(), m); } }
    #[test] fn mode_unknown_has_line() { let e = parse("columns = 4\nmode = 'dim'\n[[button]]\nlabel='x'\naction='lock'\n").unwrap_err(); assert_eq!(e, "line 2: `mode` must be one of system, dark, light"); }
    #[test] fn mode_system_not_written() {
        let mut c = parse_edit("mode = 'system'\n[[button]]\nlabel='x'\naction='lock'\n").unwrap();
        assert_eq!(c.mode.as_deref(), Some("system"));
        assert!(!to_toml(&c).unwrap().contains("mode"));
        c.mode = None; assert!(!to_toml(&c).unwrap().contains("mode"));
        c.mode = Some("light".into()); let t = to_toml(&c).unwrap(); assert!(t.contains("mode = \"light\"")); assert_eq!(parse(&t).unwrap().mode, Mode::Light);
        let src = parse_edit("mode = 'dark'\n[[button]]\nlabel='x'\naction='lock'\n").unwrap();
        assert_eq!(serde_json::from_value::<EditConfig>(serde_json::to_value(&src).unwrap()).unwrap().mode.as_deref(), Some("dark"));
    }
    #[test] fn symbol_parses_and_unknown_has_line() {
        assert_eq!(parse("[[button]]\nlabel='x'\nsymbol='folder'\naction='lock'\n").unwrap().pages[0].buttons[0].symbol.as_deref(), Some("folder"));
        let e = parse("[[button]]\nlabel='x'\nsymbol='nope'\naction='lock'\n").unwrap_err();
        assert!(e.starts_with("line 3:") && e.contains("unknown symbol `nope`"), "{e}");
    }
    #[test]
    fn symbol_errors_never_echo_values() {
        let long = format!("sekr3t{}", "x".repeat(40));
        let cases = [
            ("symbol=\"sekr3t\\u202e\"\n".to_owned(), "sekr3t"),
            ("symbol=\"sekr3t\\u0007\"\n".to_owned(), "sekr3t"),
            ("symbol='Sekr3t'\n".to_owned(), "Sekr3t"),
            ("symbol='sekr3t x'\n".to_owned(), "sekr3t"),
            (format!("symbol='{long}'\n"), "sekr3t"),
        ];
        for (field, value) in cases {
            let e = parse(&format!("[[button]]\nlabel='x'\naction='lock'\n{field}")).unwrap_err();
            assert_eq!(e, "line 4: unknown symbol", "value leaked: {e} ({value})");
        }
    }
    #[test] fn edit_button_reads_an_empty_symbol_as_none() {
        let b: EditButton = serde_json::from_str(r#"{"label":"x","symbol":"","action":"lock"}"#).unwrap();
        assert_eq!(b.symbol, None);
    }
    #[test] fn symbol_not_allowed_on_steps() { assert!(parse("[[button]]\nlabel='m'\naction='multi'\n[[button.steps]]\naction='lock'\nsymbol='folder'\n").is_err()); }
    #[test] fn to_toml_writes_theme_only_when_not_default() {
        let mut c = parse_edit("[[button]]\nlabel='x'\naction='lock'\n").unwrap();
        assert!(!to_toml(&c).unwrap().contains("theme"));
        c.theme = Some("default".into()); assert!(!to_toml(&c).unwrap().contains("theme"));
        c.theme = Some("matte".into()); let t = to_toml(&c).unwrap(); assert!(t.contains("theme = \"matte\"")); assert_eq!(parse(&t).unwrap().theme, Theme::Matte);
    }
    const ICON_BTN: &str = "[[button]]\nlabel='x'\naction='lock'\n";
    #[test] fn icon_defaults_to_gate() { assert_eq!(parse(ICON_BTN).unwrap().icon, AppIcon::Gate); }
    #[test] fn icon_parses_all() {
        for (s, want) in [("leaf", AppIcon::Leaf), ("flower", AppIcon::Flower), ("gate", AppIcon::Gate), ("tap", AppIcon::Tap), ("seal", AppIcon::Seal)] {
            let i = parse(&format!("icon = '{s}'\n{ICON_BTN}")).unwrap().icon;
            assert_eq!(i, want); assert_eq!(i.as_str(), s); assert_eq!(AppIcon::from_str_opt(s), Some(want));
        }
        assert_eq!(AppIcon::ALL.map(AppIcon::as_str), ["leaf", "flower", "gate", "tap", "seal"]);
        assert_eq!(AppIcon::from_str_opt("pink"), None);
    }
    #[test] fn icon_unknown_has_line() { let e = parse(&format!("columns = 4\nicon = 'pink'\n{ICON_BTN}")).unwrap_err(); assert_eq!(e, "line 2: `icon` must be one of leaf, flower, gate, tap, seal"); }
    #[test] fn to_toml_writes_icon_only_when_not_gate() {
        let mut c = parse_edit(ICON_BTN).unwrap();
        assert!(!to_toml(&c).unwrap().contains("icon"));
        c.icon = Some("gate".into()); assert!(!to_toml(&c).unwrap().contains("icon"));
        c.icon = Some("tap".into()); let t = to_toml(&c).unwrap(); assert!(t.contains("icon = \"tap\"")); assert_eq!(parse(&t).unwrap().icon, AppIcon::Tap);
    }
    #[test] fn edit_round_trips_icon() {
        assert_eq!(parse_edit(&format!("icon = 'leaf'\n{ICON_BTN}")).unwrap().icon.as_deref(), Some("leaf"));
        assert_eq!(parse_edit(&format!("icon = 'gate'\n{ICON_BTN}")).unwrap().icon, None);
    }
    #[test] fn https_flag_round_trips_and_is_not_written_when_false() {
        let mut c = parse_edit("[[button]]\nlabel='x'\naction='lock'\n").unwrap();
        assert!(!c.https);
        assert!(!parse("[[button]]\nlabel='x'\naction='lock'\n").unwrap().https);
        assert!(!to_toml(&c).unwrap().contains("https"));
        c.https = true;
        let t = to_toml(&c).unwrap();
        assert!(t.contains("\nhttps = true\n"), "{t}");
        assert!(parse(&t).unwrap().https);
        assert!(parse_edit(&t).unwrap().https);
        let from_editor: EditConfig = serde_json::from_str(r#"{"port":7878,"columns":5,"https":true,"pages":[]}"#).unwrap();
        assert!(from_editor.https);
        assert!(parse("https = 'yes'\n").is_err());
    }
    #[test] fn edit_drops_the_old_apple_theme_names() {
        for t in ["ipad", "control", "default"] {
            let c = parse_edit(&format!("theme = '{t}'\n[[button]]\nlabel='x'\naction='lock'\n")).unwrap();
            assert_eq!(c.theme, None, "{t}");
            assert!(!to_toml(&c).unwrap().contains("theme"));
        }
        assert_eq!(parse_edit("theme = 'neon'\n[[button]]\nlabel='x'\naction='lock'\n").unwrap().theme.as_deref(), Some("neon"));
    }
    #[test] fn edit_round_trip_keeps_symbol() { let c = parse_edit("[[button]]\nlabel='x'\nsymbol='cpu'\naction='stat'\nstat='cpu'\n").unwrap(); assert_eq!(c.pages[0].buttons[0].symbol.as_deref(), Some("cpu")); assert!(to_toml(&c).unwrap().contains("symbol = \"cpu\"")); }

    #[test]
    fn player_parses_layouts() {
        for (fields, layout) in [
            ("", PlayerLayout::Compact),
            ("layout='compact'\n", PlayerLayout::Compact),
            ("layout='cover'\n", PlayerLayout::Cover),
        ] {
            let deck = parse(&format!(
                "[[button]]\nlabel='Music'\naction='player'\nsymbol='folder'\ncolor='#38bdf8'\n{fields}"
            ))
            .unwrap();
            let button = deck.button(0).unwrap();
            assert_eq!(button.action, Action::Player { layout });
            assert_eq!(button.label, "Music");
            assert_eq!(button.symbol.as_deref(), Some("folder"));
            assert_eq!(button.color.as_deref(), Some("#38bdf8"));
            assert!(!button.repeat);
        }
    }

    #[test]
    fn player_layout_error() {
        for value in ["'big'", "1"] {
            let src = format!("[[button]]\nlabel='Music'\naction='player'\nlayout={value}\n");
            assert_eq!(
                parse(&src).unwrap_err(),
                "line 4: `layout` must be one of compact, cover"
            );
        }
    }

    #[test]
    fn layout_only_on_player() {
        let src = "[[button]]\nlabel='Mute'\naction='mute'\nlayout='compact'\n";
        assert_eq!(parse(src).unwrap_err(), "line 1: only `player` takes `layout`");
    }

    #[test]
    fn player_rejects_fields() {
        for (field, message) in [
            ("image='cover.png'", "`player` does not take `image`"),
            ("repeat=true", "`player` does not take `repeat`"),
            ("repeat=false", "`player` does not take `repeat`"),
            ("steps=[{ action='mute' }]", "only `multi` takes `steps`"),
        ] {
            let src = format!("[[button]]\nlabel='Music'\naction='player'\n{field}\n");
            let error = parse(&src).unwrap_err();
            assert!(error.ends_with(message), "{error}");
        }
    }

    #[test]
    fn player_not_a_step() {
        let head = "[[button]]\nlabel='Macro'\naction='multi'\n[[button.steps]]\n";
        for fields in ["action='player'\n", "action='player'\nlayout='cover'\n"] {
            let error = parse(&format!("{head}{fields}")).unwrap_err();
            assert!(error.ends_with("step 1: `player` cannot be a step"), "{error}");
        }
        let error = parse(&format!("{head}action='mute'\nlayout='compact'\n")).unwrap_err();
        assert!(error.ends_with("step 1: steps do not take `layout`"), "{error}");
    }

    #[test]
    fn player_round_trip() {
        for layout in [None, Some("compact"), Some("cover")] {
            let mut src = "[[button]]\nlabel='Music'\naction='player'\n".to_owned();
            if let Some(value) = layout {
                src.push_str(&format!("layout='{value}'\n"));
            }
            let edit = parse_edit(&src).unwrap();
            let button = serde_json::to_value(&edit.pages[0].buttons[0]).unwrap();
            assert_eq!(
                button.get("layout").and_then(serde_json::Value::as_str),
                layout
            );
            assert_eq!(button.get("layout").is_some(), layout.is_some());

            let written = to_toml(&edit).unwrap();
            let layouts: Vec<_> = written
                .lines()
                .filter(|line| line.starts_with("layout"))
                .collect();
            if layout == Some("cover") {
                assert_eq!(layouts, ["layout = \"cover\""]);
            } else {
                assert!(layouts.is_empty(), "{written}");
            }
            assert_eq!(parse(&written).unwrap(), parse(&src).unwrap());
        }
    }

    #[test]
    fn mixer_parses() {
        let deck = parse("[[button]]
label='Mix'
action='mixer'
").unwrap();
        assert_eq!(deck.pages[0].buttons[0].action, Action::Mixer);
        assert!(deck.shows_mixer());
        assert!(!parse("[[button]]
label='M'
action='mute'
").unwrap().shows_mixer());
    }

    #[test]
    fn mixer_rejects_fields() {
        for (field, message) in [
            ("image='a.png'", "`mixer` does not take `image`"),
            ("repeat=true", "`mixer` does not take `repeat`"),
            ("layout='cover'", "only `player` takes `layout`"),
        ] {
            let error = parse(&format!("[[button]]
label='Mix'
action='mixer'
{field}
")).unwrap_err();
            assert!(error.ends_with(message), "{error}");
        }
    }

    #[test]
    fn mixer_not_a_step() {
        let src = "[[button]]
label='Macro'
action='multi'
[[button.steps]]
action='mixer'
";
        assert!(parse(src).unwrap_err().ends_with("step 1: `mixer` cannot be a step"));
    }

    #[test]
    fn mixer_round_trip() {
        let src = "[[button]]
label='Mix'
action='mixer'
";
        let written = to_toml(&parse_edit(src).unwrap()).unwrap();
        assert_eq!(parse(&written).unwrap(), parse(src).unwrap());
    }

    #[test]
    fn v09_file_round_trips_byte_equal() {
        let src = concat!(
            "# Tapamori buttons, saved by the editor (tray menu: Edit buttons).\n",
            "# You can still edit this file by hand. The editor rewrites it on save and\n",
            "# does not keep comments; the previous file is kept as tapamori.toml.bak.\n",
            "# Field reference: README, sections \"Editing tapamori.toml by hand\" and \"Actions\".\n\n",
            r##"port = 7878
columns = 4

[obs]
url = "ws://127.0.0.1:4455"

[[page]]
name = "Main"

[[page.button]]
label = "Calculator"
icon = "🧮"
image = "calculator.png"
color = "#305080"
action = "launch"
target = "calc.exe"

[[page.button]]
label = "Screenshot"
action = "hotkey"
keys = "Win + Shift + S"

[[page]]
name = "Tools"

[[page.button]]
label = "Copy and wait"
action = "multi"

[[page.button.steps]]
action = "hotkey"
keys = "ctrl+c"

[[page.button.steps]]
wait = 100

[[page.button]]
label = "CPU"
action = "stat"
stat = "cpu"
"##,
        );
        // Byte-equal apart from `icon`, which 0.21 ignores and drops on save.
        assert_eq!(to_toml(&parse_edit(src).unwrap()).unwrap(), src.replace("icon = \"🧮\"\n", ""));
    }

    #[test]
    fn bom_toml_loads() {
        let with_bom = format!("\u{feff}{DEFAULT_TOML}");
        assert_eq!(parse(&with_bom).unwrap(), parse(DEFAULT_TOML).unwrap());
        assert_eq!(
            parse_edit(&with_bom).unwrap(),
            parse_edit(DEFAULT_TOML).unwrap()
        );
    }

    #[test]
    fn image_field_parses() {
        let src = "[[button]]\nlabel='x'\naction='lock'\n";
        let deck = parse(&format!("{src}image = \"Logo_1.PNG\"\n")).unwrap();
        assert_eq!(deck.button(0).unwrap().image.as_deref(), Some("Logo_1.PNG"));
        assert_eq!(parse(src).unwrap().button(0).unwrap().image, None);
    }

    #[test]
    fn image_field_rejects_bad_names() {
        let long_name = format!("{}.png", "a".repeat(41));
        for name in ["../a.png", "a b.png", "a.gif", "a.png.exe", "", &long_name] {
            let src = format!("[[button]]\nlabel='x'\naction='lock'\nimage = '{name}'\n");
            assert_eq!(
                parse(&src).unwrap_err(),
                format!("line 4: image must be 1 to 40 letters, digits, _ or - followed by .png, .jpg, .jpeg or .webp, got `{name}`")
            );
        }
    }

    #[test]
    fn valid_image_name_rules() {
        let longest_name = format!("{}.png", "a".repeat(40));
        for name in ["a.png", "A_b-9.JPEG", "x.webp", "y.jpg", &longest_name] {
            assert!(valid_image_name(name), "{name}");
        }

        let long_name = format!("{}.png", "a".repeat(41));
        for name in [
            ".png", "a..png", "ä.png", "a.png ", r"a\b.png", "a/b.png", &long_name,
        ] {
            assert!(!valid_image_name(name), "{name}");
        }
    }

    #[test]
    fn rename_obs_follows_scene_input_and_filter() {
        let src = "[obs]\n\
            [[button]]\nlabel='S'\naction='obs_scene'\ntarget='Game'\n\
            [[button]]\nlabel='C'\naction='obs_source'\ntarget='Cam'\nscene='Game'\n\
            [[button]]\nlabel='F'\naction='obs_filter'\ntarget='Mic'\nfilter='Gate'\n\
            [[button]]\nlabel='M'\naction='obs_mute'\ntarget='Mic'\n\
            [[button]]\nlabel='V'\naction='obs_volume'\ntarget='Mic'\n\
            [[button]]\nlabel='L'\naction='launch'\ntarget='Game'\n\
            [[button]]\nlabel='N'\naction='obs_source'\ntarget='Game'\nscene='Main'\n\
            [[button]]\nlabel='X'\naction='multi'\n[[button.steps]]\naction='obs_scene'\ntarget='Game'\n";
        let mut e = parse_edit(src).unwrap();
        let t = |e: &EditConfig, i: usize| e.pages[0].buttons[i].target.clone().unwrap();

        let scene = ObsRename::Scene { old: "Game".into(), new: "Play".into() };
        assert!(rename_obs(&mut e, &scene));
        assert_eq!(t(&e, 0), "Play");
        assert_eq!(e.pages[0].buttons[1].scene.as_deref(), Some("Play"));
        assert_eq!(e.pages[0].buttons[7].steps.as_ref().unwrap()[0].target.as_deref(), Some("Play"));
        assert_eq!(t(&e, 5), "Game");
        // A scene nested in another scene is a source with the scene's name.
        assert_eq!((t(&e, 6), e.pages[0].buttons[6].scene.as_deref()), ("Play".into(), Some("Main")));

        let input = ObsRename::Input { old: "Mic".into(), new: "Mic 2".into() };
        assert!(rename_obs(&mut e, &input));
        assert_eq!((t(&e, 2), t(&e, 3), t(&e, 4)), ("Mic 2".into(), "Mic 2".into(), "Mic 2".into()));

        let other = ObsRename::Filter { source: "Other".into(), old: "Gate".into(), new: "x".into() };
        assert!(!rename_obs(&mut e, &other));
        let filter = ObsRename::Filter { source: "Mic 2".into(), old: "Gate".into(), new: "Noise gate".into() };
        assert!(rename_obs(&mut e, &filter));
        assert_eq!(e.pages[0].buttons[2].filter.as_deref(), Some("Noise gate"));

        let case = ObsRename::Input { old: "mic".into(), new: "x".into() };
        assert!(!rename_obs(&mut e, &case));
        parse(&to_toml(&e).unwrap()).unwrap();
    }

    #[test]
    fn parse_edit_keeps_original_strings() {
        let edit = parse_edit(
            r#"
[[page]]
name = " Media "
apps = ["OBS64.EXE"]

[[page.button]]
label = "Task Manager"
action = "hotkey"
keys = "Ctrl+Shift+Esc"

[[page.button]]
label = "Media"
action = "page"
target = "media"
"#,
        )
        .unwrap();
        let page = &edit.pages[0];
        assert_eq!(page.name, "Media");
        assert_eq!(page.apps, ["obs64.exe"]);
        assert_eq!(page.buttons[0].keys.as_deref(), Some("Ctrl+Shift+Esc"));
        assert_eq!(page.buttons[1].target.as_deref(), Some("media"));
        assert_eq!(page.buttons[0].repeat, None);
        assert_eq!(page.buttons[1].repeat, None);
    }

    #[test]
    fn parse_edit_top_level_buttons_become_main() {
        let edit = parse_edit("columns = 3\n[[button]]\nlabel='x'\naction='lock'\n").unwrap();
        assert_eq!(edit.columns, 3);
        assert_eq!(edit.pages.len(), 1);
        assert_eq!(edit.pages[0].name, "Main");
        assert_eq!(edit.pages[0].columns, None);
        assert!(edit.pages[0].apps.is_empty());
        assert_eq!(edit.pages[0].buttons[0].label, "x");
    }

    #[test]
    fn parse_edit_reports_parse_errors() {
        for src in [
            "port = 7878\ncolumns = \n",
            "[[button]]\nlabel='x'\naction='hotkey'\nkeys='ctrl+nope'\n",
        ] {
            assert_eq!(parse_edit(src).unwrap_err(), parse(src).unwrap_err());
        }
    }

    #[test]
    fn edit_round_trip_keeps_every_deck() {
        let legacy = "columns = 3\n[[button]]\nlabel='x'\naction='lock'\n";
        let all_fields = r##"
port = 7979
columns = 6

[obs]
password = "p\"w#1"

[[page]]
name = "Main"
columns = 4

[[page.button]]
label = "Scene"
action = "obs_scene"
target = "Übersicht \"Live\""

[[page.button]]
label = "Mic"
action = "obs_mute"
target = "Mic/Aux 2"

[[page.button]]
label = "Rec"
action = "obs_record"

[[page.button]]
label = "Live"
action = "obs_stream"

[[page.button]]
label = "A # ''' 🎵"
icon = "📁"
color = "#38bdf8"
image = "logo.png"
action = "launch"
target = 'C:\Program Files\App\app.exe'
args = "--name \"a b\"\n--x"

[[page.button]]
label = "Task Manager"
action = "hotkey"
keys = "Ctrl+Shift+Esc"

[[page.button]]
label = "Typed"
action = "text"
text = "Grüße,\n\t\"Max\" 😀 # kein Kommentar"

[[page.button]]
label = "Link"
action = "url"
target = "https://example.com/a?b=1&c=%20#d"

[[page.button]]
label = "Mute"
action = "mute"
repeat = true

[[page.button]]
label = "Volume Up"
action = "volume_up"
repeat = false

[[page.button]]
label = "Music"
icon = "🎵"
action = "now_playing"

[[page.button]]
label = "CPU"
action = "stat"
stat = "cpu"

[[page.button]]
label = "RAM"
action = "stat"
stat = "ram"

[[page.button]]
label = "Time"
action = "stat"
stat = "clock"

[[page.button]]
label = "Übersicht"
action = "page"
target = "übersicht"

[[page.button]]
label = "Macro"
action = "multi"

[[page.button.steps]]
action = "launch"
target = 'C:\x\a.exe'
args = "--q"

[[page.button.steps]]
action = "hotkey"
keys = "ctrl+c"

[[page.button.steps]]
wait = 250

[[page.button.steps]]
action = "text"
text = "a\nb # c"

[[page.button.steps]]
action = "url"
target = "https://example.com"

[[page.button.steps]]
action = "volume_up"

[[page.button.steps]]
action = "volume_down"

[[page.button.steps]]
action = "mute"

[[page.button.steps]]
action = "play_pause"

[[page.button.steps]]
action = "next"

[[page.button.steps]]
action = "previous"

[[page.button.steps]]
action = "obs_scene"
target = "S"

[[page.button.steps]]
action = "obs_record"

[[page.button.steps]]
action = "obs_stream"

[[page.button.steps]]
action = "obs_mute"
target = "Mic"

[[page.button.steps]]
action = "lock"

[[page]]
name = "Empty"

[[page]]
name = "Übersicht"
apps = ["obs64.exe"]
"##;
        // A bare `[obs]` must survive as a section, or its buttons break.
        let bare_obs = "[obs]
[[button]]
label='r'
action='obs_record'
";
        for src in [DEFAULT_TOML, legacy, all_fields, bare_obs] {
            let edit = parse_edit(src).unwrap();
            let written = to_toml(&edit).unwrap();
            assert_eq!(parse(&written).unwrap(), parse(src).unwrap());
            assert_eq!(parse_edit(&written).unwrap(), edit);
            assert_eq!(written.contains("[[page.button.steps]]"), src == all_fields);
        }
        let json = serde_json::to_string(&parse_edit(all_fields).unwrap()).unwrap();
        assert!(json.contains(r#""action":"stat","target":null,"args":null,"keys":null,"repeat":null,"text":null,"stat":"cpu""#), "{json}");
        assert!(json.contains(r#""stat":null"#), "{json}");
    }

    #[test]
    fn to_toml_starts_with_header_and_uses_page_tables() {
        let edit = parse_edit(
            "[[page]]\nname='Main'\n[[page.button]]\nlabel='x'\naction='lock'\n[[page]]\nname='Empty'\n",
        )
        .unwrap();
        let written = to_toml(&edit).unwrap();
        assert!(written.starts_with(EDITOR_HEADER));
        assert!(written.contains("[[page]]"));
        assert!(written.contains("[[page.button]]"));
        assert!(!written.contains("= null"));
        assert!(!written.contains("button = []"));
    }

    const SECRETS_TOML: &str = "[obs]
url = 'ws://127.0.0.1:4455'
password = 'o-pw'
";

    #[test]
    fn parse_edit_marks_password_set() {
        let with = parse_edit(SECRETS_TOML).unwrap();
        let obs = with.obs.unwrap();
        assert!(obs.password_set && !obs.clear_password);
        let obs = parse_edit("[obs]\n").unwrap().obs.unwrap();
        assert!(!obs.password_set);
        assert_eq!(obs.url, None, "obs.url stays raw: unset is None");
        assert_eq!(parse_edit("").unwrap().obs, None);
    }

    #[test]
    fn redact_and_keep_secrets() {
        let section = |pw: Option<&str>| {
            let mut c = parse_edit(SECRETS_TOML).unwrap();
            c.obs.as_mut().unwrap().password = pw.map(Into::into);
            c
        };
        let cases: [(Option<&str>, Option<&str>, bool, Option<&str>); 5] = [
            (Some("a"), None, false, Some("a")),
            (Some("a"), Some(""), false, Some("a")),
            (Some("a"), Some("b"), false, Some("b")),
            (Some("a"), None, true, None),
            (None, None, false, None),
        ];
        for (old, new_pw, clear, want) in cases {
            let old = section(old);
            let mut new = section(new_pw);
            new.obs.as_mut().unwrap().clear_password = clear;
            keep_secrets(&mut new, Some(&old));
            let obs = new.obs.unwrap();
            assert_eq!(obs.password.as_deref(), want, "obs {old:?} {new_pw:?} {clear}");
            assert!(!obs.password_set && !obs.clear_password);
        }
        // The section did not exist before: the new password stands.
        let old = parse_edit("").unwrap();
        let mut new = section(Some("b"));
        keep_secrets(&mut new, Some(&old));
        assert_eq!(new.obs.unwrap().password.as_deref(), Some("b"));
        let mut new = section(None);
        keep_secrets(&mut new, None);
        assert_eq!(new.obs.unwrap().password, None);

        let mut c = section(Some("secret"));
        redact_secrets(&mut c);
        let obs = c.obs.unwrap();
        assert_eq!((obs.password, obs.password_set), (None, true));
    }

    #[test]
    fn to_toml_never_writes_editor_flags() {
        let mut c = parse_edit(SECRETS_TOML).unwrap();
        c.obs.as_mut().unwrap().clear_password = true;
        let written = to_toml(&c).unwrap();
        assert!(!written.contains("password_set") && !written.contains("clear_password"), "{written}");
        assert!(written.contains("[obs]"), "{written}");
        assert!(!format!("{c:?}").contains("o-pw"), "Debug hides passwords");
    }

    const DISCORD_SECTION: &str = "[discord]
client_id = '123456789012345678'
client_secret = 'd-secret'
";

    #[test]
    fn discord_section_parses_redacts_and_keeps_secret() {
        let deck = parse(DISCORD_SECTION).unwrap();
        let d = deck.discord.unwrap();
        assert_eq!((d.client_id.as_deref(), d.client_secret.as_deref()), (Some("123456789012345678"), Some("d-secret")));
        assert!(!format!("{d:?}").contains("d-secret"), "Debug hides the secret");
        assert_eq!(parse("").unwrap().discord, None);

        let mut c = parse_edit(DISCORD_SECTION).unwrap();
        assert!(c.discord.as_ref().unwrap().secret_set);
        assert!(!format!("{c:?}").contains("d-secret"));
        let old = c.clone();
        redact_secrets(&mut c);
        let d = c.discord.clone().unwrap();
        assert_eq!((d.client_secret, d.secret_set), (None, true));
        assert_eq!(d.client_id.as_deref(), Some("123456789012345678"));

        // An empty secret keeps the old one; a new one replaces it; clear removes it.
        for (new, clear, want) in [(None, false, Some("d-secret")), (Some(""), false, Some("d-secret")), (Some("n"), false, Some("n")), (None, true, None)] {
            let mut put = old.clone();
            let d = put.discord.as_mut().unwrap();
            d.client_secret = new.map(Into::into);
            d.clear_secret = clear;
            keep_secrets(&mut put, Some(&old));
            let d = put.discord.unwrap();
            assert_eq!(d.client_secret.as_deref(), want, "{new:?} {clear}");
            assert!(!d.secret_set && !d.clear_secret);
        }
        let written = to_toml(&old).unwrap();
        assert!(written.contains("[discord]") && written.contains("d-secret"), "{written}");
        assert!(!written.contains("secret_set") && !written.contains("clear_secret"), "{written}");
    }

    #[test]
    fn discord_client_id_must_be_numeric() {
        for id in ["12345678901234567", "12345678901234567890"] {
            parse(&format!("[discord]\nclient_id = '{id}'\n")).unwrap();
        }
        for id in ["1234567890123456", "123456789012345678901", "12345678901234567x", "", " 123456789012345678", "-12345678901234567"] {
            let e = parse(&format!("[discord]\nclient_id = '{id}'\nclient_secret = 'hush'\n")).unwrap_err();
            assert!(e.contains("`client_id` must be the application's numeric ID"), "{id:?}: {e}");
            assert!(!e.contains("hush"), "{e}");
        }
        let e = parse("discord = 'hush-secret'\n").unwrap_err();
        assert!(!e.contains("hush-secret"), "{e}");
        let e = parse("[discord]\nclient_secret = 5\n").unwrap_err();
        assert!(e.contains("[discord]"), "{e}");
    }

    #[test]
    fn edit_config_json_shape() {
        let valid = r#"{"port":7878,"columns":5,"pages":[{"name":"A","buttons":[{"label":"x","action":"lock"}]}]}"#;
        let invalid = r#"{"port":7878,"columns":5,"pages":[{"name":"A","buttons":[{"label":"x","action":"lock","evil":1}]}]}"#;
        assert!(serde_json::from_str::<EditConfig>(valid).is_ok());
        assert!(serde_json::from_str::<EditConfig>(invalid).is_err());
    }

    fn save_test_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tapamori-save-{}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[cfg(windows)]
    #[test]
    fn save_writes_owner_only_files() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        std::fs::write(&path, "a").unwrap();
        assert_eq!(save_with_backup(&path, "b", |_| true).unwrap(), Saved::Done);
        crate::acl::assert_private(&path);
        crate::acl::assert_private(&dir.join("tapamori.toml.bak"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_keeps_backup_and_replaces() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        std::fs::write(&path, "a").unwrap();
        assert_eq!(save_with_backup(&path, "b", |_| true).unwrap(), Saved::Done);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b");
        assert_eq!(
            std::fs::read_to_string(dir.join("tapamori.toml.bak")).unwrap(),
            "a"
        );
        assert!(!dir.join("tapamori.toml.tmp").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_refuses_a_missing_file() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        assert_eq!(save_with_backup(&path, "b", |_| true).unwrap(), Saved::Conflict);
        assert!(!path.exists());
        assert!(!dir.join("tapamori.toml.bak").exists());
        assert!(!dir.join("tapamori.toml.tmp").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_keeps_the_previous_file_when_bak_cannot_be_replaced() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        std::fs::write(&path, "a").unwrap();
        std::fs::create_dir(dir.join("tapamori.toml.bak")).unwrap();
        let kept = dir.join("tapamori.toml.bak.new");
        assert_eq!(save_with_backup(&path, "b", |_| true).unwrap(), Saved::BackupAt(kept.clone()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "a");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_failure_leaves_a_kept_backup_alone() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        std::fs::write(&path, "a").unwrap();
        std::fs::write(dir.join("tapamori.toml.bak.new"), "kept").unwrap();
        // A read-only target makes the final rename of tapamori.toml fail, after the backup was staged.
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms.clone()).unwrap();
        let result = save_with_backup(&path, "b", |_| true);
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&path, perms).unwrap();
        assert!(result.is_err(), "{result:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(dir.join("tapamori.toml.bak.new")).unwrap(), "kept");
        assert!(!dir.join("tapamori.toml.bak").exists());
        assert!(!dir.join("tapamori.toml.bak.tmp").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_conflict_leaves_a_kept_backup_alone() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        std::fs::write(&path, "a").unwrap();
        std::fs::write(dir.join("tapamori.toml.bak.new"), "kept").unwrap();
        assert_eq!(save_with_backup(&path, "b", |_| false).unwrap(), Saved::Conflict);
        assert_eq!(std::fs::read_to_string(dir.join("tapamori.toml.bak.new")).unwrap(), "kept");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_failure_leaves_original() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        let temp = dir.join("tapamori.toml.tmp");
        std::fs::write(&path, "a").unwrap();
        std::fs::create_dir(&temp).unwrap();
        assert!(save_with_backup(&path, "b", |_| true).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_failure_keeps_old_backup() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        std::fs::write(&path, "a").unwrap();
        std::fs::write(dir.join("tapamori.toml.bak"), "older").unwrap();
        std::fs::create_dir(dir.join("tapamori.toml.tmp")).unwrap();
        assert!(save_with_backup(&path, "b", |_| true).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("tapamori.toml.bak")).unwrap(), "older");
        assert!(!dir.join("tapamori.toml.bak.new").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_checks_the_file_after_staging() {
        let dir = save_test_dir();
        let path = dir.join("tapamori.toml");
        std::fs::write(&path, "a").unwrap();
        let saved = save_with_backup(&path, "b", |current| {
            assert_eq!(std::fs::read_to_string(dir.join("tapamori.toml.tmp")).unwrap(), "b", "staged before the check");
            assert_eq!(current, b"a");
            false
        });
        assert_eq!(saved.unwrap(), Saved::Conflict);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a");
        assert!(!dir.join("tapamori.toml.bak").exists());
        assert!(!dir.join("tapamori.toml.tmp").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn default_integration_samples_parse_when_uncommented() {
        let mut on = false;
        let src: String = DEFAULT_TOML
            .lines()
            .map(|line| {
                on = line == "# [obs]" || (on && line.starts_with('#'));
                let line = if on { line.trim_start_matches('#').trim_start() } else { line };
                format!("{line}
")
            })
            .collect();
        let d = parse(&src).unwrap();
        assert_eq!((d.port, d.pages.len()), (7878, 2));
        assert!(d.obs.is_some());
    }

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
                ("Show desktop", hot("win+d")),
                ("Screenshot", hot("win+shift+s")),
                ("Lock", Action::Lock),
                ("Settings", launch("ms-settings:")),
                ("Media", Action::Page { page: 1 }),
            ]
        );
        assert_eq!(
            buttons(media),
            [
                ("Volume down", Action::VolumeDown),
                ("Volume up", Action::VolumeUp),
                ("Mute", Action::Mute),
                ("Previous", Action::Previous),
                ("Play/Pause", Action::PlayPause),
                ("Next", Action::Next),
                ("Main", Action::Page { page: 0 }),
                ("Volume", Action::Volume { level: None }),
            ]
        );
        assert_eq!(main.buttons.last().unwrap().symbol.as_deref(), Some("music-note"));
        assert_eq!(media.buttons[6].symbol.as_deref(), Some("home-simple"));
        // Line symbols from one set: every example key shows a known symbol.
        for b in d.buttons() {
            assert!(b.symbol.as_deref().is_some_and(crate::symbols::is_symbol), "{} has no known symbol", b.label);
        }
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
    #[test] fn default_deck_has_volume_slider() { let d = parse(DEFAULT_TOML).unwrap(); let b = d.buttons().last().unwrap(); assert_eq!((b.label.as_str(), b.symbol.as_deref()), ("Volume", Some("sound-high"))); assert_eq!(b.action, Action::Volume { level: None }); }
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
    fn adguard_section_is_ignored() {
        let d = parse("[adguard]
url = 'http://x'
password = 'pw'
[[button]]
label='L'
action='lock'
").unwrap();
        assert_eq!(d.buttons().count(), 1);
    }

    #[test]
    fn adguard_section_dropped_on_save() {
        let e = parse_edit("[adguard]
url = 'http://x'
[[button]]
label='L'
action='lock'
").unwrap();
        assert!(!to_toml(&e).unwrap().contains("adguard"));
    }

    #[test]
    fn adguard_button_is_line_error() {
        let e = parse("[[button]]
label='L'
action='lock'
[[button]]
label='A'
action = \"adguard_protection\"
").unwrap_err();
        let msg = "line 6: `adguard_protection` was removed in 0.12; delete this button";
        assert_eq!(e, msg);
        let e = parse_edit("[[button]]
label='A'
action = \"adguard_protection\"
").unwrap_err();
        assert_eq!(e, "line 3: `adguard_protection` was removed in 0.12; delete this button");
    }

    const SECTIONS: &str = "[obs]\n";

    #[test]
    fn no_sections_means_none() {
        for d in [parse(DEFAULT_TOML).unwrap(), Deck::empty()] {
            assert_eq!(d.obs, None);
        }
    }

    #[test]
    fn obs_section_defaults() {
        assert_eq!(
            parse("[obs]\n").unwrap().obs,
            Some(ObsConfig {
                url: "ws://127.0.0.1:4455".into(),
                password: None
            })
        );
        assert_eq!(
            parse("[obs]\nurl = \"ws://192.168.1.9:4455\"\npassword = \"pw\"\n")
                .unwrap()
                .obs,
            Some(ObsConfig {
                url: "ws://192.168.1.9:4455".into(),
                password: Some("pw".into())
            })
        );
        let e = parse("[obs]\nfoo = 1\n").unwrap_err();
        assert!(e.starts_with("line "), "{e}");
    }

    #[test]
    fn url_rules() {
        let cases = [
            ("obs", "wss://x:4455", "ws://"),
            ("obs", "http://x", "ws://"),
            ("obs", "", "ws://"),
            ("obs", "ws://", "ws://"),
            ("obs", "ws://user:geheim@host:1", "user name or password"),
            ("obs", "wss://user:geheim@host:1/x", "user name or password"),
        ];
        for (section, url, needle) in cases {
            let e = parse(&format!("port = 7878\n\n[{section}]\nurl = \"{url}\"\n")).unwrap_err();
            assert!(e.starts_with("line 4: "), "{e}");
            assert!(e.contains(needle), "{e}");
            assert!(!e.contains("geheim"), "password leaked: {e}");
        }
        // `@` outside the authority is part of a path or query, not a login.
        for (section, url) in [
            ("obs", "ws://host:4455/x@y"),
            ("obs", "ws://host:4455/?u=a@b"),
        ] {
            parse(&format!("[{section}]\nurl = \"{url}\"\n")).unwrap();
        }
    }

    #[test]
    fn integration_errors_never_echo_values() {
        let cases = [
            ("[obs]\nurl = \"wss://sekr3t:1\"\n", "sekr3t"),
            ("[obs]\nurl = \"http://sekr3t\"\n", "sekr3t"),
            ("[obs]\nurl = \"sekr3t\"\n", "sekr3t"),
            ("[obs]\nurl = \"ws://sekr3t@host/x\"\n", "sekr3t"),
            ("[obs]\nurl = \"wss://user:sekr3t@host\"\n", "sekr3t"),
            // Deserialization errors inside the sections.
            ("[obs]\npassword = 987654\n", "987654"),
            ("[obs]\nurl = [\"sekr3t\"]\n", "sekr3t"),
                        ("obs = \"ws://user:sekr3t@host\"\n", "sekr3t"),
            ("obs.password = [\"sekr3t\"]\n", "sekr3t"),
            // Syntax errors.
            ("[obs]\npassword = sekr3t\n", "sekr3t"),
        ];
        for (src, value) in cases {
            let e = parse(src).unwrap_err();
            assert!(e.starts_with("line "), "{e}");
            assert!(!e.contains(value), "value leaked: {e}");
        }
        assert_eq!(
            parse("port = 7878\n[obs]\npassword = 987654\n").unwrap_err(),
            "line 3: invalid value in [obs]"
        );
    }

    fn one_button(fields: &str) -> Result<Deck, String> {
        parse(&format!("{SECTIONS}[[button]]\nlabel='x'\n{fields}"))
    }

    #[test]
    fn text_action_parses() {
        let d = one_button("action='text'\ntext='max@example.com'\n").unwrap();
        let b = d.button(0).unwrap();
        assert_eq!(b.action, Action::Text { text: "max@example.com".into() });
        assert!(!b.repeat);
        let d = one_button("action='text'\ntext = \"a\\r\\nb\\tc\"\n").unwrap();
        assert_eq!(d.button(0).unwrap().action, Action::Text { text: "a\nb\tc".into() });
    }

    #[test]
    fn text_rules() {
        let text = |t: &str| one_button(&format!("action='text'\ntext = \"{t}\"\n"));
        assert!(text(&"ä".repeat(500)).is_ok());
        assert!(text(&"😀".repeat(500)).is_ok());
        let long = "`text` must be 1 to 500 characters";
        for t in ["ä".repeat(501), String::new()] {
            let e = text(&t).unwrap_err();
            assert!(e.starts_with("line ") && e.ends_with(long), "{e}");
        }
        let e = one_button("action='text'\n").unwrap_err();
        assert!(e.ends_with("`text` needs `text`"), "{e}");
        for t in ["a\\u0007", "a\\u001b", "a\\u007f", "a\\rb"] {
            let e = text(t).unwrap_err();
            assert!(e.ends_with("`text` may only contain tab and line break as control characters"), "{e}");
        }
        let e = one_button("action='text'\ntext = 4711\n").unwrap_err();
        assert!(e.starts_with("line ") && e.ends_with("`text` must be a string"), "{e}");
    }

    #[test]
    fn url_rules_for_links() {
        let url = |u: &str| one_button(&format!("action='url'\ntarget = \"{u}\"\n"));
        for ok in ["https://docs.rs", "HTTP://EXAMPLE.com/x?y=1#z", "http://host:8080", "https://user@host/x", "http://[::1]:8080/", &format!("https://{}", "a".repeat(2040))] {
            assert_eq!(url(ok).unwrap().button(0).unwrap().action, Action::Url { url: ok.into() });
        }
        let too_long = format!("https://{}", "a".repeat(2041));
        let cases = [
            ("`url` needs an http:// or https:// link", vec!["ftp://x", "javascript:alert(1)", "file:///C:/x", "https://", "http:///pfad", "https://?q=1", "docs.rs", "https://:443/path", "https://user@/x", "https://[]:80", "https://\\\\x"]),
            ("`url` link must not contain spaces or control characters", vec!["https://a b", "https://a\\tb"]),
            ("`url` link must be at most 2048 characters", vec![too_long.as_str()]),
        ];
        for (msg, links) in cases {
            for l in links {
                let e = url(l).unwrap_err();
                assert!(e.starts_with("line ") && e.ends_with(msg), "{e}");
            }
        }
        let e = one_button("action='url'\n").unwrap_err();
        assert!(e.ends_with("`url` needs `target`"), "{e}");
    }

    #[test]
    fn text_url_take_no_repeat() {
        for repeat in ["true", "false"] {
            let e = one_button(&format!("action='text'\ntext='x'\nrepeat={repeat}\n")).unwrap_err();
            assert!(e.ends_with("`text` does not take `repeat`"), "{e}");
            let e = one_button(&format!("action='url'\ntarget='https://x'\nrepeat={repeat}\n")).unwrap_err();
            assert!(e.ends_with("`url` does not take `repeat`"), "{e}");
        }
    }

    #[test]
    fn text_url_errors_never_echo_values() {
        let long_text = format!("sekr3t{}", "x".repeat(500));
        let long_link = format!("https://sekr3t{}", "a".repeat(2048));
        let cases = [
            (format!("action='text'\ntext='{long_text}'\n"), "sekr3t"),
            ("action='text'\ntext=\"sekr3t\\u0007\"\n".to_owned(), "sekr3t"),
            ("action='text'\ntext=\"sekr3t\\r\"\n".to_owned(), "sekr3t"),
            ("action='text'\ntext = 987654\n".to_owned(), "987654"),
            ("action='text'\ntext = [\"sekr3t\"]\n".to_owned(), "sekr3t"),
            ("action='url'\ntarget='ftp://sekr3t'\n".to_owned(), "sekr3t"),
            ("action='url'\ntarget='javascript:sekr3t'\n".to_owned(), "sekr3t"),
            ("action='url'\ntarget='https://sekr3t x'\n".to_owned(), "sekr3t"),
            (format!("action='url'\ntarget='{long_link}'\n"), "sekr3t"),
            ("action='url'\ntarget='https://?sekr3t'\n".to_owned(), "sekr3t"),
            // Ruling K: a toml type error must not quote a non-string target.
            ("action='url'\ntarget = 1234\n".to_owned(), "1234"),
            ("action='launch'\ntarget = 1234\n".to_owned(), "1234"),
        ];
        for (fields, value) in cases {
            let e = one_button(&fields).unwrap_err();
            assert!(e.starts_with("line "), "{e}");
            assert!(!e.contains(value), "value leaked: {e}");
        }
        let e = one_button("action='launch'\ntarget='a.exe'\nargs = 1234\n").unwrap_err();
        assert!(e.ends_with("`args` must be a string"), "{e}");
    }

    #[test]
    fn integration_actions_parse() {
        let cases = [
            ("action='obs_scene'\ntarget='Spiel'\n", Action::ObsScene { scene: "Spiel".into() }),
            ("action='obs_record'\n", Action::ObsRecord),
            ("action='obs_stream'\n", Action::ObsStream),
            ("action='obs_mute'\ntarget='Mic'\n", Action::ObsMute { input: "Mic".into() }),
        ];
        for (fields, action) in cases {
            let d = one_button(fields).unwrap();
            let b = d.button(0).unwrap();
            assert_eq!(b.action, action);
            assert!(!b.repeat);
        }
    }

    #[test]
    fn obs_source_and_filter_parse_and_round_trip() {
        let src = "[obs]\n[[button]]\nlabel='Cam'\naction='obs_source'\ntarget='Cam'\nscene='Game'\n\
                   [[button]]\nlabel='Blur'\naction='obs_filter'\ntarget='Cam'\nfilter='Blur'\n";
        let deck = parse(src).unwrap();
        assert_eq!(deck.button(0).unwrap().action, Action::ObsSource { scene: "Game".into(), source: "Cam".into() });
        assert_eq!(deck.button(1).unwrap().action, Action::ObsFilter { source: "Cam".into(), filter: "Blur".into() });
        let edit = parse_edit(src).unwrap();
        let toml = to_toml(&edit).unwrap();
        assert!(toml.contains("scene = \"Game\"") && toml.contains("filter = \"Blur\""), "{toml}");
        assert_eq!(parse_edit(&toml).unwrap(), edit);
        assert_eq!(parse(&toml).unwrap().pages, deck.pages);
        assert_eq!(deck.obs_items(), [("Game".to_owned(), "Cam".to_owned())]);
        assert_eq!(deck.obs_filters(), [("Cam".to_owned(), "Blur".to_owned())]);
    }

    #[test]
    fn obs_volume_is_not_a_step_and_has_volume_size_rules() {
        let slider = |fields: &str| one_button(&format!("action='obs_volume'\ntarget='Mic/Aux'\n{fields}"));
        let d = slider("").unwrap();
        let action = Action::ObsVolume { input: "Mic/Aux".into(), level: None };
        assert_eq!(d.button(0).unwrap().action, action);
        assert_eq!(action.obs_kind(), Some("obs_volume"));
        assert_eq!(d.obs_volumes(), ["Mic/Aux"]);
        let page = &d.pages[0];
        assert_eq!((page.cells[0].w, page.cells[0].h), (page.columns, 1));
        assert!(slider("size='1x1'\n").unwrap_err().contains("below the minimum of 2x1"));
        assert!(slider("size='fullx2'\n").unwrap_err().contains("volume `size` height must be 1 row"));
        assert!(slider("size='2x1'\n").is_ok());
        assert!(slider("repeat=true\n").unwrap_err().ends_with("`obs_volume` does not take `repeat`"));
        assert!(one_button("action='obs_volume'\n").unwrap_err().contains("`obs_volume` needs `target`"));
        let e = steps_deck("{action='obs_volume', target='Mic'}").unwrap_err();
        assert!(e.ends_with("step 1: `obs_volume` cannot be a step"), "{e}");
        let edit = parse_edit(&format!("{SECTIONS}[[button]]\nlabel='x'\naction='obs_volume'\ntarget='Mic/Aux'\n")).unwrap();
        assert_eq!(parse(&to_toml(&edit).unwrap()).unwrap().pages, d.pages);
    }

    #[test]
    fn scene_and_filter_fields_only_on_their_action() {
        let e = one_button("action='obs_scene'\ntarget='A'\nfilter='x'\n").unwrap_err();
        assert!(e.contains("`filter`"), "{e}");
        let e = one_button("action='obs_filter'\ntarget='A'\nfilter='x'\nscene='y'\n").unwrap_err();
        assert!(e.contains("`scene`"), "{e}");
        let e = one_button("action='obs_source'\ntarget='Cam'\n").unwrap_err();
        assert!(e.contains("`scene`"), "{e}");
        let e = one_button("action='obs_filter'\ntarget='Cam'\n").unwrap_err();
        assert!(e.contains("`filter`"), "{e}");
        let e = one_button("action='obs_source'\nscene='Game'\n").unwrap_err();
        assert!(e.contains("`obs_source` needs `target`"), "{e}");
        let e = steps_deck("{action='obs_scene', target='A', scene='x'}").unwrap_err();
        assert!(e.contains("step 1: steps do not take `scene`"), "{e}");
    }

    #[test]
    fn discord_actions_parse_with_default_or_own_keys() {
        let d = parse(
            "[[button]]\nlabel='m'\naction='discord_mute'\n\
             [[button]]\nlabel='d'\naction='discord_deafen'\nkeys='ctrl+alt+d'\n\
             [[button]]\nlabel='s'\naction='discord_sound'\n\
             [[button]]\nlabel='x'\naction='multi'\n\
             steps=[{action='discord_mute'},{action='discord_deafen'},{action='discord_sound'}]\n",
        )
        .unwrap();
        let k = |s: &str| parse_keys(s).unwrap();
        assert_eq!(d.button(0).unwrap().action, Action::DiscordMute { keys: k("ctrl+shift+f13") });
        assert_eq!(d.button(1).unwrap().action, Action::DiscordDeafen { keys: k("ctrl+alt+d") });
        assert_eq!(d.button(2).unwrap().action, Action::DiscordSound);
        assert_eq!(
            d.button(3).unwrap().action,
            Action::Multi {
                steps: vec![
                    Step::Run(Action::DiscordMute { keys: k("ctrl+shift+f13") }),
                    Step::Run(Action::DiscordDeafen { keys: k("ctrl+shift+f14") }),
                    Step::Run(Action::DiscordSound),
                ]
            }
        );
        assert!(d.shows_discord_sound());
        assert!(!parse("[[button]]\nlabel='x'\naction='multi'\nsteps=[{action='discord_sound'}]\n").unwrap().shows_discord_sound());
        let e = parse("[[button]]\nlabel='m'\naction='discord_mute'\nkeys='ctrl+banana'\n").unwrap_err();
        assert!(e.starts_with("line 4: ") && e.contains("banana"), "{e}");
        let e = parse("[[button]]\nlabel='x'\naction='multi'\nsteps=[{action='discord_deafen', keys='nope'}]\n").unwrap_err();
        assert!(e.starts_with("line 4: step 1: ") && e.contains("nope"), "{e}");
    }

    #[test]
    fn discord_actions_reject_repeat() {
        for name in ["discord_mute", "discord_deafen", "discord_sound"] {
            let e = parse(&format!("[[button]]
label='x'
action='{name}'
repeat=false
")).unwrap_err();
            assert_eq!(e, format!("line 1: `{name}` does not take `repeat`"));
        }
    }

    #[test]
    fn discord_defaults_are_f13_f14() {
        let src = "[[button]]\nlabel='m'\naction='discord_mute'\n[[button]]\nlabel='d'\naction='discord_deafen'\n";
        let d = parse(src).unwrap();
        assert_eq!(d.button(0).unwrap().action, Action::DiscordMute { keys: parse_keys("ctrl+shift+f13").unwrap() });
        assert_eq!(d.button(1).unwrap().action, Action::DiscordDeafen { keys: parse_keys("ctrl+shift+f14").unwrap() });
        assert!(!to_toml(&parse_edit(src).unwrap()).unwrap().contains("keys"));
    }

    #[test]
    fn v012_explicit_ctrl_shift_m_kept() {
        let src = "[[button]]\nlabel = \"m\"\naction = \"discord_mute\"\nkeys = \"ctrl+shift+m\"\n";
        let t = to_toml(&parse_edit(src).unwrap()).unwrap();
        assert!(t.contains("keys = \"ctrl+shift+m\""), "{t}");
        assert_eq!(parse(&t).unwrap().pages, parse(src).unwrap().pages);
    }

    #[test]
    fn mic_mute_parses_and_rejects_repeat() {
        let d = parse("[[button]]\nlabel='m'\naction='mic_mute'\n[[button]]\nlabel='x'\naction='multi'\nsteps=[{action='mic_mute'}]\n").unwrap();
        assert_eq!(d.button(0).unwrap().action, Action::MicMute);
        assert_eq!(d.button(1).unwrap().action, Action::Multi { steps: vec![Step::Run(Action::MicMute)] });
        assert!(d.shows_mic_mute());
        assert!(!parse("[[button]]\nlabel='x'\naction='multi'\nsteps=[{action='mic_mute'}]\n").unwrap().shows_mic_mute());
        let e = parse("[[button]]\nlabel='x'\naction='mic_mute'\nrepeat=true\n").unwrap_err();
        assert_eq!(e, "line 1: `mic_mute` does not take `repeat`");
    }

    #[test]
    fn audio_output_parses_needs_target_and_round_trips() {
        let src = "[[button]]\nlabel='H'\naction='audio_output'\ntarget='Headphones (USB)'\n\
                   [[button]]\nlabel='x'\naction='multi'\nsteps=[{action='audio_output', target='Speakers'}]\n";
        let d = parse(src).unwrap();
        let action = Action::AudioOutput { device: "Headphones (USB)".into() };
        assert_eq!(d.button(0).unwrap().action, action);
        assert_eq!(d.button(1).unwrap().action, Action::Multi { steps: vec![Step::Run(Action::AudioOutput { device: "Speakers".into() })] });
        assert!(d.shows_audio_output());
        assert!(!parse(&src.replace("[[button]]\nlabel='H'\naction='audio_output'\ntarget='Headphones (USB)'\n", "")).unwrap().shows_audio_output());
        assert!(one_button("action='audio_output'\n").unwrap_err().contains("`audio_output` needs `target`"));
        assert!(one_button("action='audio_output'\ntarget=''\n").unwrap_err().contains("`audio_output` needs `target`"));
        assert!(one_button("action='audio_output'\ntarget='A'\nrepeat=true\n").unwrap_err().ends_with("`audio_output` does not take `repeat`"));
        let toml = to_toml(&parse_edit(src).unwrap()).unwrap();
        assert_eq!(parse(&toml).unwrap().pages, d.pages);
    }

    #[test]
    fn to_toml_omits_default_discord_keys() {
        let src = "[[button]]\nlabel='m'\naction='discord_mute'\nkeys='Ctrl+Shift+F13'\n\
                   [[button]]\nlabel='d'\naction='discord_deafen'\nkeys='ctrl + SHIFT + f14'\n\
                   [[button]]\nlabel='o'\naction='discord_mute'\nkeys='ctrl+alt+m'\n\
                   [[button]]\nlabel='x'\naction='multi'\nsteps=[{action='discord_deafen', keys='Ctrl+Shift+F14'}]\n\
                   [[button]]\nlabel='h'\naction='hotkey'\nkeys='Ctrl+Shift+F13'\n";
        let t = to_toml(&parse_edit(src).unwrap()).unwrap();
        assert_eq!(t.matches("keys = ").count(), 2, "{t}");
        assert!(t.contains("keys = \"ctrl+alt+m\"") && t.contains("keys = \"Ctrl+Shift+F13\""), "{t}");
        assert_eq!(parse(&t).unwrap().pages, parse(src).unwrap().pages);
    }

    #[test]
    fn integration_action_needs_section() {
        for (action, section, other) in [
            ("obs_scene", "obs", "[[button]]\nlabel='z'\naction='lock'\n"),
            ("obs_record", "obs", "[[button]]\nlabel='z'\naction='lock'\n"),
            ("obs_stream", "obs", "[[button]]\nlabel='z'\naction='lock'\n"),
            ("obs_mute", "obs", "[[button]]\nlabel='z'\naction='lock'\n"),
            ("obs_source", "obs", "[[button]]\nlabel='z'\naction='lock'\n"),
            ("obs_filter", "obs", "[[button]]\nlabel='z'\naction='lock'\n"),
        ] {
            let e = parse(&format!(
                "columns = 4\n\n[[button]]\nlabel='x'\naction='{action}'\ntarget='T'\n\n{other}"
            ))
            .unwrap_err();
            assert_eq!(e, format!("line 3: `{action}` needs an [{section}] section"));
        }
    }

    #[test]
    fn new_obs_actions_round_trip_as_buttons_and_macro_steps() {
        for (name, fields, action) in [
            ("obs_source", "target='Cam', scene='Game'", Action::ObsSource { scene: "Game".into(), source: "Cam".into() }),
            ("obs_filter", "target='Cam', filter='Blur'", Action::ObsFilter { source: "Cam".into(), filter: "Blur".into() }),
            ("obs_replay", "", Action::ObsReplay),
            ("obs_replay_save", "", Action::ObsReplaySave),
            ("obs_virtualcam", "", Action::ObsVirtualCam),
            ("obs_studio", "", Action::ObsStudio),
            ("obs_transition", "", Action::ObsTransition),
            ("obs_record_pause", "", Action::ObsRecordPause),
            ("obs_screenshot", "", Action::ObsScreenshot),
        ] {
            let lines = fields.replace(", ", "\n");
            let step = if fields.is_empty() { String::new() } else { format!(", {fields}") };
            let src = format!(
                "[[button]]\nlabel='OBS'\naction='{name}'\n{lines}\n\
                 [[button]]\nlabel='Macro'\naction='multi'\nsteps=[{{action='{name}'{step}}}]\n"
            );
            assert!(parse(&src)
                .unwrap_err()
                .ends_with(&format!("`{name}` needs an [obs] section")));
            let src = format!("[obs]\n{src}");
            let edit = parse_edit(&src).unwrap();
            let deck = parse(&to_toml(&edit).unwrap()).unwrap();
            assert_eq!(deck.button(0).unwrap().action, action);
            assert!(!deck.button(0).unwrap().repeat);
            assert_eq!(
                deck.button(1).unwrap().action,
                Action::Multi {
                    steps: vec![Step::Run(action)]
                }
            );
            let repeat = format!("[obs]\n[[button]]\nlabel='OBS'\naction='{name}'\n{lines}\nrepeat=true");
            assert!(parse(&repeat)
                .unwrap_err()
                .ends_with(&format!("`{name}` does not take `repeat`")));
        }
    }

    #[test]
    fn integration_target_and_repeat_rules() {
        for action in ["obs_scene", "obs_mute"] {
            for target in ["", "target=''\n"] {
                let e = one_button(&format!("action='{action}'\n{target}")).unwrap_err();
                assert!(e.contains(&format!("`{action}` needs `target`")), "{e}");
            }
        }
        for action in ["obs_scene", "obs_record", "obs_stream", "obs_mute"] {
            for repeat in ["true", "false"] {
                let e = one_button(&format!("action='{action}'\ntarget='T'\nrepeat={repeat}\n"))
                    .unwrap_err();
                assert!(e.contains(&format!("`{action}` does not take `repeat`")), "{e}");
            }
        }
    }

    #[test]
    fn obs_scenes_and_inputs_are_sorted_unique() {
        let mut src = SECTIONS.to_owned();
        for (action, target) in [
            ("obs_mute", "Mic"),
            ("obs_mute", "Desk"),
            ("obs_mute", "Mic"),
            ("obs_scene", "B"),
            ("obs_scene", "A"),
            ("obs_scene", "B"),
        ] {
            src.push_str(&format!("[[button]]\nlabel='x'\naction='{action}'\ntarget='{target}'\n"));
        }
        let d = parse(&src).unwrap();
        assert_eq!(d.obs_inputs(), ["Desk", "Mic"]);
        assert_eq!(d.obs_scenes(), ["A", "B"]);
    }

    #[test]
    fn integration_debug_hides_passwords() {
        let d = parse(
            "[obs]\nurl='ws://10.0.0.5:4455'\npassword='hunter2-obs'\n",
        )
        .unwrap();
        let s = format!("{d:?}");
        assert!(!s.contains("hunter2"), "{s}");
        assert!(s.contains("***"), "{s}");
        assert!(s.contains("ws://10.0.0.5:4455"), "{s}");
    }

    #[test]
    fn page_for_app_matches_case_insensitively() {
        let d = parse("[[page]]\nname='OBS'\napps=['obs64.exe']").unwrap();
        assert_eq!(d.page_for_app("obs64.exe"), Some("OBS"));
        assert_eq!(d.page_for_app("OBS64.EXE"), Some("OBS"));
        assert_eq!(d.page_for_app("notepad.exe"), None);
    }

    fn steps_deck(steps: &str) -> Result<Deck, String> {
        parse(&format!("{SECTIONS}[[button]]\nlabel='G'\naction='multi'\nsteps = [{steps}]\n"))
    }

    fn go_live(rest: &str) -> String {
        format!("[obs]\n{rest}")
    }

    #[test]
    fn multi_parses_both_forms() {
        use std::time::Duration;
        let want = Action::Multi { steps: vec![
            Step::Run(Action::ObsScene { scene: "Starting".into() }),
            Step::Wait(Duration::from_millis(1500)),
            Step::Run(Action::ObsStream),
            Step::Run(Action::Text { text: "We are live!\n".into() }),
        ] };
        let table = go_live("\n[[page]]\nname='Main'\n[[page.button]]\nlabel='Go live'\naction='multi'\n\
            [[page.button.steps]]\naction='obs_scene'\ntarget='Starting'\n[[page.button.steps]]\nwait=1500\n\
            [[page.button.steps]]\naction='obs_stream'\n[[page.button.steps]]\naction='text'\ntext=\"We are live!\\n\"\n");
        let inline = go_live("\n[[page]]\nname='Main'\n[[page.button]]\nlabel='Go live'\naction='multi'\nsteps = [ { action = 'obs_scene', target = 'Starting' }, { wait = 1500 }, { action = 'obs_stream' }, { action = 'text', text = \"We are live!\\n\" } ]\n");
        let flat = go_live("\n[[button]]\nlabel='Go live'\naction='multi'\n\
            [[button.steps]]\naction='obs_scene'\ntarget='Starting'\n[[button.steps]]\nwait=1500\n\
            [[button.steps]]\naction='obs_stream'\n[[button.steps]]\naction='text'\ntext=\"We are live!\\n\"\n");
        let d = parse(&table).unwrap();
        let b = &d.pages[0].buttons[0];
        assert_eq!((&b.action, b.repeat), (&want, false));
        assert_eq!(parse(&inline).unwrap(), d);
        assert_eq!(parse(&flat).unwrap().pages[0].buttons[0].action, want);
    }

    #[test]
    fn multi_step_count() {
        let mute = "{action='mute'},".repeat(20);
        assert!(steps_deck(&mute).is_ok());
        let msg = "`multi` needs 1 to 20 steps";
        let e = steps_deck(&"{action='mute'},".repeat(21)).unwrap_err();
        assert!(e.starts_with("line ") && e.ends_with(msg), "{e}");
        assert!(steps_deck("").unwrap_err().ends_with(msg));
        let e = parse(&format!("{SECTIONS}\n[[button]]\nlabel='G'\naction='multi'\n")).unwrap_err();
        assert!(e.ends_with(msg), "{e}");
    }

    #[test]
    fn readme_examples_parse() {
        let docs = [
            ("README.md", include_str!("../README.md")),
            ("docs/actions.md", include_str!("../docs/actions.md")),
            ("docs/configuration.md", include_str!("../docs/configuration.md")),
            ("docs/integrations.md", include_str!("../docs/integrations.md")),
        ];
        let mut count = 0;
        for (name, text) in docs {
            let text = text.replace("\r\n", "\n");
            for (i, block) in text.split("```toml\n").skip(1).map(|b| b.split("```").next().unwrap()).enumerate() {
                count += 1;
                if let Err(e) = parse(block) {
                    panic!("{name} TOML block {} does not parse: {e}\n{block}", i + 1);
                }
            }
        }
        assert!(count >= 8, "only {count} TOML blocks in the docs");
    }

    #[test]
    fn readme_macro_example_parses() {
        let readme = include_str!("../docs/actions.md").replace("\r\n", "\n");
        let section = readme.split("## Text, links and macros\n").nth(1).expect("docs/actions.md section");
        let block = section.split("```toml\n").nth(1).expect("docs/actions.md example");
        let d = parse(block.split("```").next().unwrap()).unwrap();
        let Action::Multi { steps } = &d.button(2).unwrap().action else { panic!("Go live is a macro") };
        assert_eq!(steps.last(), Some(&Step::Run(Action::Text { text: "We are live!\n".into() })));
    }

    #[test]
    fn wait_rules() {
        assert!(steps_deck("{wait=10000}").is_ok());
        for w in ["0", "10001", "-1", "'1500'", "1.5"] {
            let e = steps_deck(&format!("{{wait={w}}}")).unwrap_err();
            assert!(e.ends_with("step 1: `wait` must be 1 to 10000 ms"), "{e}");
        }
        assert!(steps_deck("{wait=5000},{wait=5000}").is_ok());
        let e = parse(&format!("{SECTIONS}[[button]]\nlabel='G'\naction='multi'\n[[button.steps]]\nwait=6000\n[[button.steps]]\nwait=4001\n")).unwrap_err();
        let line = format!("{SECTIONS}[[button]]\nlabel='G'\naction='multi'\n[[button.steps]]\nwait=6000\n").matches('\n').count() + 1;
        assert_eq!(e, format!("line {line}: step 2: waits add up to more than 10000 ms"));
        let e = steps_deck("{action='mute'},{wait='1500'}").unwrap_err();
        assert!(e.ends_with("step 2: `wait` must be 1 to 10000 ms"), "{e}");
    }

    #[test]
    fn now_playing_and_stat_parse() {
        let d = parse(&format!("{SECTIONS}[[button]]
label='Music'
action='now_playing'
[[button]]
label='CPU'
action='stat'
stat='cpu'
[[button]]
label='Time'
action='stat'
stat='clock'
")).unwrap();
        let got: Vec<_> = d.buttons().map(|b| (b.action.clone(), b.repeat)).collect();
        assert_eq!(got, [
            (Action::NowPlaying, false),
            (Action::Stat { stat: StatKind::Cpu }, false),
            (Action::Stat { stat: StatKind::Clock }, false),
        ]);
        assert_eq!(one_button("action='stat'
stat='ram'
").unwrap().button(0).unwrap().action, Action::Stat { stat: StatKind::Ram });
        assert!(one_button("action='now_playing'
icon='🎵'
image='cover.png'
").is_ok());
        let two = parse(&format!("{SECTIONS}[[button]]
label='a'
action='stat'
stat='cpu'
[[button]]
label='b'
action='stat'
stat='cpu'
")).unwrap();
        assert_eq!(two.stat_kinds(), [StatKind::Cpu]);
    }

    #[test]
    fn stat_rules() {
        let line = format!("{SECTIONS}[[button]]
").matches('\n').count();
        for f in ["", "stat='gpu'
", "stat='CPU'
", "stat=5
", "stat=['cpu']
"] {
            let e = one_button(&format!("action='stat'
{f}")).unwrap_err();
            assert_eq!(e, format!("line {line}: `stat` must be cpu, ram or clock"), "{f}");
        }
        let e = one_button("action='mute'
stat='cpu'
").unwrap_err();
        assert_eq!(e, format!("line {line}: only `stat` takes `stat`"));
    }

    #[test]
    fn tiles_take_no_repeat() {
        let line = format!("{SECTIONS}[[button]]
").matches('\n').count();
        let e = one_button("action='now_playing'
repeat=true
").unwrap_err();
        assert_eq!(e, format!("line {line}: `now_playing` does not take `repeat`"));
        let e = one_button("action='stat'
stat='cpu'
repeat=false
").unwrap_err();
        assert_eq!(e, format!("line {line}: `stat` does not take `repeat`"));
    }

    #[test]
    fn tiles_are_not_steps() {
        let head = format!("{SECTIONS}[[button]]
label='G'
action='multi'
steps = [
");
        let line = head.matches('\n').count() + 1;
        for step in ["{ action='now_playing' }", "{ action='stat', stat='cpu' }"] {
            let name = if step.contains("stat") { "stat" } else { "now_playing" };
            let e = parse(&format!("{head}{step}]
")).unwrap_err();
            assert_eq!(e, format!("line {line}: step 1: `{name}` cannot be a step"));
        }
        let e = parse(&format!("{head}{{ action='mute', stat='cpu' }}]
")).unwrap_err();
        assert_eq!(e, format!("line {line}: step 1: steps do not take `stat`"));
    }

    #[test]
    fn deck_shows_media_and_stat_kinds() {
        let tiles = |extra: &str| parse(&format!("{SECTIONS}[[page]]
name='A'
{}
{extra}", ["clock", "cpu", "clock"].map(|k| format!("[[page.button]]
label='t'
action='stat'
stat='{k}'
")).concat())).unwrap();
        let d = tiles("");
        assert!(!d.shows_media());
        assert_eq!(d.stat_kinds(), [StatKind::Cpu, StatKind::Clock]);
        assert_eq!(StatKind::Ram.as_str(), "ram");
        let d = tiles("[[page]]
name='B'
[[page.button]]
label='m'
action='now_playing'
");
        assert!(d.shows_media());
    }

    #[test]
    fn forbidden_and_lock_steps() {
        for name in ["multi", "volume", "page"] {
            let e = parse(&format!("[[page]]\nname='Main'\n[[page.button]]\nlabel='G'\naction='multi'\nsteps = [\n{{ action='{name}', target='main' }}]\n")).unwrap_err();
            assert_eq!(e, format!("line 7: step 1: `{name}` cannot be a step"));
        }
        let e = steps_deck("{action='lock'},{action='mute'}").unwrap_err();
        assert!(e.ends_with("step 1: `lock` must be the last step"), "{e}");
        assert!(steps_deck("{action='mute'},{action='lock'}").is_ok());
    }

    #[test]
    fn step_field_rules() {
        for f in ["repeat=true", "label='x'", "image='a.png'", "color='#fff'", "steps=[]"] {
            let e = steps_deck(&format!("{{action='mute',{f}}}")).unwrap_err();
            let name = f.split('=').next().unwrap();
            assert!(e.ends_with(&format!("step 1: steps do not take `{name}`")), "{e}");
        }
        let multi = |extra: &str| parse(&format!("[[button]]\nlabel='x'\n{extra}")).unwrap_err();
        assert!(multi("action='multi'\nrepeat=true\nsteps=[{action='mute'}]\n").ends_with("`multi` does not take `repeat`"));
        assert!(multi("action='mute'\nsteps=[{action='mute'}]\n").ends_with("only `multi` takes `steps`"));
        assert!(multi("action='mute'\nwait=5\n").ends_with("only a step takes `wait`"));
        assert!(steps_deck("{wait=5,action='mute'}").unwrap_err().contains("use either"));
        assert!(steps_deck("{target='x'}").unwrap_err().contains("needs `action` or `wait`"));
        assert!(steps_deck("{wait=5,target='x'}").unwrap_err().contains("takes no other fields"));
    }

    #[test]
    fn step_actions_follow_button_rules() {
        let e = steps_deck("{action='hotkey'}").unwrap_err();
        assert!(e.ends_with("step 1: `hotkey` needs `keys`"), "{e}");
        let e = parse("[[button]]\nlabel='G'\naction='multi'\nsteps=[{action='obs_record'}]\n").unwrap_err();
        assert!(e.ends_with("step 1: `obs_record` needs an [obs] section"), "{e}");
        let e = steps_deck("{action='url',target='ftp://x'}").unwrap_err();
        assert!(e.ends_with("step 1: `url` needs an http:// or https:// link"), "{e}");
        let e = steps_deck(&format!("{{action='text',text='{}'}}", "a".repeat(501))).unwrap_err();
        assert!(e.ends_with("step 1: `text` must be 1 to 500 characters"), "{e}");
        let d = steps_deck("{action='volume_up'}").unwrap();
        assert_eq!(d.button(0).unwrap().action, Action::Multi { steps: vec![Step::Run(Action::VolumeUp)] });
    }

    #[test]
    fn macro_errors_never_echo_values() {
        let long_text = format!("sekr3t{}", "x".repeat(500));
        let long_link = format!("https://sekr3t{}", "a".repeat(2048));
        let bad = [
            format!("{{action='text',text='{long_text}'}}"),
            "{action='text',text=\"sekr3t\\u0007\"}".to_owned(),
            "{action='text',text=987654}".to_owned(),
            "{action='text',text=['sekr3t']}".to_owned(),
            "{action='url',target='ftp://sekr3t'}".to_owned(),
            format!("{{action='url',target='{long_link}'}}"),
            "{action='url',target=987654}".to_owned(),
            "{action='launch',target=987654}".to_owned(),
        ];
        for step in bad {
            let e = steps_deck(&format!("{{action='mute'}},{step}")).unwrap_err();
            assert!(e.contains("step 2: "), "{e}");
            assert!(!e.contains("sekr3t") && !e.contains("987654"), "value leaked: {e}");
        }
        assert!(steps_deck("{action='launch',target='sekr3t'}").is_ok());
    }

    #[test]
    fn edit_step_json_shape() {
        for ok in [r#"{"wait":100}"#, r#"{"action":"mute"}"#] {
            serde_json::from_str::<EditStep>(ok).unwrap();
        }
        assert!(serde_json::from_str::<EditStep>(r#"{"action":"mute","evil":1}"#).is_err());
        let wait = EditStep { action: None, wait: Some(100), target: None, args: None, keys: None, text: None, scene: None, filter: None };
        assert_eq!(serde_json::to_string(&wait).unwrap(), r#"{"wait":100}"#);
    }

    #[test]
    fn hold_parses_on_hotkey_only() {
        let d = one_button("action='hotkey'\nkeys='F13'\nhold=true\n").unwrap();
        assert!(d.pages[0].buttons[0].hold);
        assert!(!one_button("action='hotkey'\nkeys='F13'\n").unwrap().pages[0].buttons[0].hold);
        let e = one_button("action='hotkey'\nkeys='F13'\nhold=true\nrepeat=true\n").unwrap_err();
        assert!(e.ends_with("`hold` and `repeat` cannot both be set"), "{e}");
        let e = one_button("action='launch'\ntarget='notepad.exe'\nhold=true\n").unwrap_err();
        assert!(e.ends_with("`launch` does not take `hold`"), "{e}");
        let e = one_button("action='mute'\nhold=false\n").unwrap_err();
        assert!(e.ends_with("`mute` does not take `hold`"), "{e}");
        let e = steps_deck("{action='hotkey',keys='F13',hold=true}").unwrap_err();
        assert!(e.ends_with("step 1: steps do not take `hold`"), "{e}");
        let e = parse("[[button]]\nlabel='M'\naction='multi'\nhold=true\nsteps=[{action='mute'}]\n").unwrap_err();
        assert!(e.ends_with("`multi` does not take `hold`"), "{e}");
    }

    #[test]
    fn hold_round_trips() {
        let edit = parse_edit("[[button]]\nlabel='Talk'\naction='hotkey'\nkeys='F13'\nhold=true\n").unwrap();
        assert_eq!(edit.pages[0].buttons[0].hold, Some(true));
        let written = to_toml(&edit).unwrap();
        assert!(written.lines().any(|line| line == "hold = true"), "{written}");
        assert!(parse(&written).unwrap().pages[0].buttons[0].hold);
        assert_eq!(parse_edit(&written).unwrap(), edit);
    }
}
