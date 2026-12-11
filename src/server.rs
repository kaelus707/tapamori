//! HTTP API: pairing, deck and press with bearer auth, plus the embedded web UI.
use crate::audio::{LiveState, MediaControl, PlayerCmd, Repeat, MEDIA_COMMAND_TIMED_OUT, MEDIA_COMMAND_TIMEOUT, PLAYER_CHANGED};
use crate::mixer::{MixerAudio, MIXER_APP_GONE};
use crate::app_icons::tile_png;
use crate::config::{self, Action, AppIcon, Deck, EditConfig, StatKind, Step};
use crate::images::{self, StoreError, MAX_IMAGE_BYTES};
use crate::lan::{lan_urls, lan_urls_with_local, qr_svg};
use crate::listener::{Certs, Peer};
use crate::obs::{self, ObsCommand, ObsError, ObsReply};
use crate::pairing::{self, same_secret, Change, PairResult, Pairing};
use crate::{system::System, tls, update};
use axum::{
    body::Bytes,
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        rejection::{BytesRejection, JsonRejection},
        ConnectInfo, DefaultBodyLimit, FromRequest, Path as UrlPath, Query, Request, State,
    },
    http::{header, HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
    Extension, Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, PoisonError,
    },
    time::{Duration, Instant},
};

pub type Runner = Arc<dyn Fn(&Action) -> Result<(), String> + Send + Sync>;

pub struct AppState {
    pub config_path: PathBuf,
    pub deck: Mutex<Deck>,
    pub pairing: Mutex<Pairing>,
    pub runner: Runner,
    pub media_control: Arc<dyn MediaControl>,
    /// Last config error printed, so reloads do not repeat the same console line.
    pub last_error: Mutex<Option<String>>,
    /// Listening port used by the local editor host check.
    pub port: u16,
    /// `port` from the TOML at startup; differs from `port` when it is 0 and the OS picked one.
    pub config_port: u16,
    pub live: tokio::sync::watch::Sender<crate::audio::LiveState>,
    /// New at every start and at every Sign out other browsers; only the tray's `/edit` link carries it.
    /// Lock order: `pairing` first, then this.
    pub editor_secret: Mutex<String>,
    pub images_dir: PathBuf,
    pub obs: obs::ObsHandle,
    /// Discord's own RPC: mute and deafen through it while connected, the hotkeys otherwise.
    pub discord_rpc: crate::discord_rpc::DiscordHandle,
    /// Held while Connect Discord waits for approval; a second request gets 409.
    pub discord_connect: Arc<tokio::sync::Mutex<()>>,
    /// Held while a macro runs; a second macro press gets 429 instead of waiting.
    pub macro_lock: Arc<tokio::sync::Mutex<()>>,
    /// What the poller reads; set from the deck so nothing is queried for tiles that are not shown.
    pub wants: Arc<crate::audio::Wants>,
    pub discord: Arc<dyn crate::discord::DiscordAudio>,
    pub mic: Arc<dyn crate::mic::MicAudio>,
    pub output: Arc<dyn crate::output::OutputSwitch>,
    pub mixer: Arc<dyn crate::mixer::MixerAudio>,
    pub system: Arc<dyn System>,
    /// HTTPS on now; the listener reads it for every TLS connection.
    pub https: tokio::sync::watch::Sender<bool>,
    /// The deck's app icon; the tray follows it.
    pub icon: tokio::sync::watch::Sender<AppIcon>,
    /// The server certificate, made when HTTPS is first turned on (the CA lives next to tapamori.toml).
    pub certs: Certs,
    /// Why HTTPS is on without a certificate (startup could not make it); shown in the editor's status.
    pub https_error: Mutex<Option<String>>,
    /// Presses (`true`) or releases (`false`) keys; a seam so tests record instead of calling SendInput.
    pub keys: Arc<dyn Fn(&[u16], bool) -> Result<(), String> + Send + Sync>,
    /// Hold keys that are down, by button id, with the time of their last `down` and that gesture's `hold` token.
    pub held: Mutex<HashMap<usize, (Vec<u16>, tokio::time::Instant, Option<String>)>>,
    /// Releases that failed (a UAC prompt, the lock screen); `sweep_held` retries them until they succeed.
    pub pending_release: Mutex<Vec<Vec<u16>>>,
    /// Set on quit: a `down` after the final release would leave its keys down.
    pub quitting: AtomicBool,
    /// Tests only, for fake peers that have no TCP row; other builds always run the same-user check.
    pub skip_same_user: AtomicBool,
}

impl AppState {
    /// The current per-launch secret, for the tray's editor link.
    pub fn editor_secret(&self) -> String {
        self.editor_secret.lock().unwrap().clone()
    }
}

/// Turns HTTPS on or off at once. On needs the CA and the server certificate; if they cannot be made
/// (the key's ACL, a full disk), HTTPS stays on without them: fail closed, the LAN gets only the setup page and
/// TLS handshakes are dropped until an editor save makes the certificate. The error is returned and kept.
pub fn set_https(st: &AppState, on: bool) -> Result<(), String> {
    let error = if on { ensure_certs(st).err().map(|e| format!("HTTPS could not start: {e}")) } else { None };
    st.https.send_replace(on);
    *st.https_error.lock().unwrap() = error.clone();
    error.map_or(Ok(()), Err)
}

fn ensure_certs(st: &AppState) -> Result<(), String> {
    let mut certs = st.certs.lock().unwrap();
    if certs.is_none() {
        let dir = st.config_path.parent().unwrap_or(Path::new("."));
        let cache = crate::tls::cert_cache(dir)?;
        *certs = Some(Arc::new(cache));
    }
    Ok(())
}

/// Hands the deck's `[obs]` to its handle; equal settings keep the connection,
/// so a password change reconnects even though the deck `rev` ignores it.
pub fn sync_integrations(st: &AppState, deck: &Deck) {
    st.obs.configure(deck.obs.as_ref().map(|o| obs::ObsSettings {
        url: o.url.clone(),
        password: o.password.clone(),
        inputs: deck.obs_inputs(),
        items: deck.obs_items(),
        filters: deck.obs_filters(),
        volumes: deck.obs_volumes(),
    }));
    st.discord_rpc.configure(deck.discord.as_ref().and_then(|d| {
        let secret = d.client_secret.clone().filter(|s| !s.is_empty())?;
        Some(crate::discord_rpc::DiscordSettings { client_id: d.client_id.clone()?, client_secret: secret })
    }));
    let kinds = deck.stat_kinds();
    st.wants.set(
        deck.shows_media(),
        kinds.contains(&StatKind::Cpu),
        kinds.contains(&StatKind::Ram),
        kinds.contains(&StatKind::Clock),
    );
    st.wants.discord.store(deck.shows_discord_sound(), std::sync::atomic::Ordering::Relaxed);
    st.wants.mic.store(deck.shows_mic_mute(), std::sync::atomic::Ordering::Relaxed);
    st.wants.output.store(deck.shows_audio_output(), std::sync::atomic::Ordering::Relaxed);
    st.wants.mixer.store(deck.shows_mixer(), std::sync::atomic::Ordering::Relaxed);
}

type Shared = Arc<AppState>;

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn token_ok(state: &AppState, t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) && state.pairing.lock().unwrap().seen(t, pairing::unix_now())
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
}

fn authorized(state: &Shared, headers: &HeaderMap) -> bool {
    bearer(headers).is_some_and(|t| token_ok(state, t))
}

fn asset(ct: &'static str, body: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

/// One `bytes=a-b` or `bytes=a-` range. `Err` means unsatisfiable (416); anything else
/// unsupported (several ranges, suffix, `a > b`, other units) falls back to the whole file.
fn byte_range(header: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((a, b)) = header.and_then(|h| h.strip_prefix("bytes=")).and_then(|r| r.split_once('-')) else {
        return Ok(None);
    };
    let Ok(a) = a.parse::<u64>() else { return Ok(None) };
    let b = match b {
        "" => u64::MAX,
        b => match b.parse::<u64>() {
            Ok(b) => b,
            Err(_) => return Ok(None),
        },
    };
    if a >= len {
        return Err(());
    }
    if a > b {
        return Ok(None);
    }
    Ok(Some((a, b.min(len - 1))))
}

/// Safari on iOS only plays a `<video>` from a server that answers `Range`.
async fn keepawake(headers: HeaderMap) -> Response {
    const VIDEO: &[u8] = include_bytes!("../web/keepawake.mp4");
    let len = VIDEO.len() as u64;
    let base = [(header::CONTENT_TYPE, "video/mp4".to_string()), (header::ACCEPT_RANGES, "bytes".to_string()), (header::CACHE_CONTROL, "no-cache".to_string())];
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    match byte_range(range, len) {
        Ok(None) => (base, VIDEO).into_response(),
        Ok(Some((a, b))) => (
            StatusCode::PARTIAL_CONTENT,
            base,
            [(header::CONTENT_RANGE, format!("bytes {a}-{b}/{len}"))],
            &VIDEO[a as usize..=b as usize],
        )
            .into_response(),
        Err(()) => (StatusCode::RANGE_NOT_SATISFIABLE, base, [(header::CONTENT_RANGE, format!("bytes */{len}"))]).into_response(),
    }
}

#[derive(Deserialize)]
struct PairReq {
    code: String,
    /// Only picks a label from a fixed list; any other value or type gives `Device`, never an error.
    #[serde(default)]
    device: Option<serde_json::Value>,
    #[serde(default)]
    standalone: Option<serde_json::Value>,
}

async fn pair(State(st): State<Shared>, ConnectInfo(Peer { addr, .. }): ConnectInfo<Peer>, request: Request) -> Response {
    // A body that trickles in would hold the connection; the limit layer bounds only its size.
    let req = match tokio::time::timeout(PRE_AUTH_TIMEOUT, Json::<PairReq>::from_request(request, &st)).await {
        Ok(Ok(Json(req))) => req,
        Ok(Err(error)) => return error.into_response(),
        Err(_) => return err(StatusCode::REQUEST_TIMEOUT, "Request timed out"),
    };
    let label = pairing::device_label(
        req.device.as_ref().and_then(|d| d.as_str()),
        req.standalone.as_ref().and_then(|s| s.as_bool()) == Some(true),
    );
    let result = st.pairing.lock().unwrap().try_pair(&req.code, addr.ip(), Instant::now(), label, pairing::unix_now());
    match result {
        PairResult::Ok(token) => Json(json!({ "token": token })).into_response(),
        PairResult::WrongCode => {
            logln!("[pair] wrong code from {}", addr.ip());
            err(StatusCode::UNAUTHORIZED, "Wrong code")
        }
        PairResult::SaveFailed(error) => {
            let message = format!("Could not save pairing: {error}");
            logln!("[pair] {message} (from {})", addr.ip());
            err(StatusCode::INTERNAL_SERVER_ERROR, &message)
        }
        PairResult::Locked { retry_after_secs } => {
            (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": "Too many attempts", "retry_after": retry_after_secs }))).into_response()
        }
    }
}

/// SipHash with a key new at every start, as 16 hex characters: hidden values in the hashed
/// deck or TOML cannot be checked offline against it.
fn rev_hex(bytes: &[u8]) -> String {
    static KEY: std::sync::OnceLock<std::collections::hash_map::RandomState> = std::sync::OnceLock::new();
    format!("{:016x}", std::hash::BuildHasher::hash_one(KEY.get_or_init(Default::default), bytes))
}

/// `name?v=version` for an image file that exists; the version makes a replaced file load anew.
fn image_ref(images_dir: &Path, name: &str) -> Option<String> {
    images::version(images_dir, name).map(|v| format!("{name}?v={v}"))
}

/// One `image_ref` per button in id order: a single snapshot of the image versions.
fn image_refs(deck: &Deck, images_dir: &Path) -> Vec<Option<String>> {
    deck.buttons().map(|b| image_ref(images_dir, b.image.as_deref()?)).collect()
}

/// Covers the image versions too, so a press against a deck showing an old picture is rejected.
/// Takes the refs the response sends, so a file replaced mid-request cannot split URL and rev.
fn revision_with(deck: &Deck, refs: &[Option<String>]) -> String {
    let mut text = format!("{deck:?}");
    for image in refs.iter().flatten() {
        text.push_str(image);
    }
    rev_hex(text.as_bytes())
}

fn deck_revision(deck: &Deck, images_dir: &Path) -> String {
    revision_with(deck, &image_refs(deck, images_dir))
}

/// Publishes a reloaded deck; a changed one also wakes the live sockets so they resend the profile page.
fn replace_deck(st: &AppState, deck: &mut Deck, new: Deck) {
    let changed = *deck != new;
    *deck = new;
    let icon = deck.icon;
    st.icon.send_if_modified(|current| std::mem::replace(current, icon) != icon);
    sync_integrations(st, deck);
    if changed {
        // Button ids may now name other keys.
        release_all_held(st);
        st.live.send_modify(|_| {});
    }
}

/// A hold key lets go this long after its last `down`: a lifted finger, lost Wi-Fi or closed tab ends it.
pub const HOLD_TIMEOUT: Duration = Duration::from_secs(3);

/// A failed release is queued for `sweep_held`, which retries it until it succeeds: a key must never stay down.
fn release_held(st: &AppState, keys: Vec<u16>) -> Result<(), String> {
    let result = (st.keys)(&keys, false);
    if let Err(e) = &result {
        logln!("[hold] could not release keys, retrying: {e}");
        st.pending_release.lock().unwrap_or_else(PoisonError::into_inner).push(keys);
    }
    result
}

/// On quit: releases every hold key, gives each failed release one last try, and any later `down` is refused.
pub fn stop_holding(st: &AppState) {
    st.quitting.store(true, Ordering::SeqCst);
    release_all_held(st);
    // The sweeper stops with the process.
    let pending = std::mem::take(&mut *st.pending_release.lock().unwrap_or_else(PoisonError::into_inner));
    for keys in pending {
        if let Err(e) = (st.keys)(&keys, false) {
            logln!("[hold] could not release keys {keys:?} on quit: {e}");
        }
    }
}

/// Releases every hold key that is down: on deck change, unpair, a new pairing code and quit.
pub fn release_all_held(st: &AppState) {
    let held = std::mem::take(&mut *st.held.lock().unwrap_or_else(PoisonError::into_inner));
    for (keys, ..) in held.into_values() {
        let _ = release_held(st, keys);
    }
}

/// Retries failed releases, then releases the hold keys whose last `down` is `HOLD_TIMEOUT` old or older.
pub fn sweep_held(st: &AppState, now: tokio::time::Instant) {
    // Logged once, when it first failed.
    st.pending_release.lock().unwrap_or_else(PoisonError::into_inner).retain(|keys| (st.keys)(keys, false).is_err());
    st.held.lock().unwrap_or_else(PoisonError::into_inner).retain(|_, (keys, at, _)| {
        let alive = now.saturating_duration_since(*at) < HOLD_TIMEOUT;
        if !alive {
            let _ = release_held(st, std::mem::take(keys));
        }
        alive
    });
}

/// `down` presses the keys, or only refreshes the timer if they are down already. The latest `down`'s token
/// owns the hold: only its gesture's `up` releases it.
fn hold_down(st: &AppState, id: usize, keys: &[u16], label: &str, token: Option<&str>) -> Result<(), Failure> {
    let now = tokio::time::Instant::now();
    let mut held = st.held.lock().unwrap_or_else(PoisonError::into_inner);
    // Checked under the lock `stop_holding` empties, so no press lands after the final release.
    if st.quitting.load(Ordering::SeqCst) {
        return Err(Failure::new(StatusCode::SERVICE_UNAVAILABLE, "Tapamori is quitting"));
    }
    if let Some((_, at, owner)) = held.get_mut(&id) {
        *at = now;
        *owner = token.map(str::to_owned);
        return Ok(());
    }
    if let Err(e) = (st.keys)(keys, true) {
        // A partly sent press must not leave a key down.
        let _ = release_held(st, keys.to_vec());
        return Err(Failure::new(StatusCode::INTERNAL_SERVER_ERROR, &e));
    }
    // These keys are down again on purpose; their new `up` releases them, an old retry must not.
    st.pending_release.lock().unwrap_or_else(PoisonError::into_inner).retain(|pending| pending != keys);
    logln!("[press] {label} down");
    held.insert(id, (keys.to_vec(), now, token.map(str::to_owned)));
    Ok(())
}

/// `up` releases the keys; a key that is not down, or that a newer gesture holds, is a no-op.
/// An `up` without a token (an older deck) releases whatever is held at `id`.
fn hold_up(st: &AppState, id: usize, token: Option<&str>) -> Result<(), Failure> {
    let removed = {
        let mut held = st.held.lock().unwrap_or_else(PoisonError::into_inner);
        let owned = held.get(&id).is_some_and(|(.., owner)| token.is_none() || owner.as_deref() == token);
        if owned { held.remove(&id) } else { None }
    };
    let Some((keys, ..)) = removed else {
        return Ok(());
    };
    logln!("[press] hold {id} up");
    release_held(st, keys).map_err(|e| Failure::new(StatusCode::INTERNAL_SERVER_ERROR, &e))
}

/// The deck's current icon as a home-screen tile.
fn home_icon(st: &AppState, size: u32) -> Response {
    asset("image/png", tile_png(st.deck.lock().unwrap().icon, size))
}

/// `/app-icons/<value>.png`: the editor's picker previews, whatever the deck uses now.
async fn app_icon_preview(UrlPath(name): UrlPath<String>) -> Response {
    match name.strip_suffix(".png").and_then(AppIcon::from_str_opt) {
        Some(icon) => asset("image/png", tile_png(icon, 180)),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The Transit, Draft and Block designs' typefaces (SIL OFL 1.1, web/fonts), so the deck needs no internet.
async fn font(UrlPath(name): UrlPath<String>) -> Response {
    let body: &'static [u8] = match name.as_str() {
        "overpass.woff2" => include_bytes!("../web/fonts/overpass.woff2"),
        "onest.woff2" => include_bytes!("../web/fonts/onest.woff2"),
        "barlow-300.woff2" => include_bytes!("../web/fonts/barlow-300.woff2"),
        "barlow-400.woff2" => include_bytes!("../web/fonts/barlow-400.woff2"),
        "barlow-600.woff2" => include_bytes!("../web/fonts/barlow-600.woff2"),
        "barlow-700.woff2" => include_bytes!("../web/fonts/barlow-700.woff2"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    asset("font/woff2", body)
}

/// Colour family of a button's action (data-cat on the key); no `_` arm, so a new action must pick one.
fn category(a: &Action) -> &'static str {
    match a {
        Action::PlayPause
        | Action::Next
        | Action::Previous
        | Action::Mute
        | Action::VolumeUp
        | Action::VolumeDown
        | Action::Volume { .. }
        | Action::AppVolume { .. }
        | Action::NowPlaying
        | Action::Player { .. }
        | Action::Mixer
        | Action::MixerVolume { .. }
        | Action::MixerMute { .. }
        | Action::DiscordMute { .. }
        | Action::DiscordDeafen { .. }
        | Action::DiscordSound
        | Action::MicMute => "media",
        Action::Launch { .. } | Action::Url { .. } => "app",
        Action::Hotkey { .. } | Action::Text { .. } | Action::Multi { .. } => "key",
        Action::Lock | Action::Page { .. } | Action::AudioOutput { .. } => "system",
        Action::Stat { .. } => "tile",
        Action::ObsScene { .. }
        | Action::ObsRecord
        | Action::ObsStream
        | Action::ObsMute { .. }
        | Action::ObsVolume { .. }
        | Action::ObsSource { .. }
        | Action::ObsFilter { .. }
        | Action::ObsReplay
        | Action::ObsReplaySave
        | Action::ObsVirtualCam
        | Action::ObsStudio
        | Action::ObsTransition
        | Action::ObsRecordPause
        | Action::ObsScreenshot => "plugin",
    }
}

/// Read, parse and publish tapamori.toml under the caller's deck lock so overlapping reloads cannot interleave.
/// Returns the parse error, if any; the previous deck stays live then.
fn reload_config(st: &Shared, deck: &mut Deck) -> Option<String> {
    let loaded = std::fs::read_to_string(&st.config_path)
        .map_err(|e| format!("could not read {}: {e}", st.config_path.display()))
        .and_then(|src| config::parse(&src));
    match loaded {
        Ok(new) => {
            replace_deck(st, deck, new);
            *st.last_error.lock().unwrap() = None;
            None
        }
        Err(e) => {
            let mut last = st.last_error.lock().unwrap();
            if last.as_deref() != Some(&e) {
                logln!("[config] {e}");
                *last = Some(e.clone());
            }
            Some(e)
        }
    }
}

/// Rewrites tapamori.toml so keys follow a name OBS changed, then publishes the deck as `reload_config` does.
pub fn apply_obs_rename(st: &AppState, url: &str, rename: &obs::ObsRename) {
    let (old, new) = match rename {
        obs::ObsRename::Scene { old, new } | obs::ObsRename::Input { old, new } | obs::ObsRename::Filter { old, new, .. } => (old, new),
    };
    // The deck lock also serializes saves; save_with_backup uses fixed temp names.
    let mut deck = st.deck.lock().unwrap();
    let rewritten = std::fs::read(&st.config_path)
        .map_err(|e| e.to_string())
        .and_then(|current| {
            let (file, mut edit) = config::parse_models(std::str::from_utf8(&current).map_err(|e| e.to_string())?)?;
            // Queued before a switch of OBS server: the names belong to the other OBS.
            if file.obs.as_ref().map(|o| o.url.as_str()) != Some(url) {
                logln!("[obs] rename from a previous OBS connection skipped");
                return Ok(None);
            }
            if !config::rename_obs(&mut edit, rename) {
                return Ok(None);
            }
            let toml = config::to_toml(&edit)?;
            // Parsed before the save, so a file the deck cannot load is never written.
            let parsed = config::parse(&toml)?;
            let saved = config::save_with_backup(&st.config_path, &toml, |disk| disk == current.as_slice())
                .map_err(|e| e.to_string())?;
            Ok(Some((parsed, saved)))
        });
    match rewritten {
        Ok(None) => {}
        Ok(Some((_, config::Saved::Conflict))) => {
            logln!("[obs] tapamori.toml changed on disk; rename \"{old}\" skipped");
        }
        Ok(Some((parsed, saved))) => {
            if let config::Saved::BackupAt(kept) = saved {
                logln!(
                    "[obs] could not replace tapamori.toml.bak; the previous file is kept as {}",
                    kept.file_name().unwrap_or_default().to_string_lossy()
                );
            }
            logln!("[obs] renamed \"{old}\" to \"{new}\" in tapamori.toml");
            replace_deck(st, &mut deck, parsed);
            *st.last_error.lock().unwrap() = None;
        }
        Err(e) => logln!("[obs] could not apply rename: {e}"),
    }
}

async fn get_deck(State(st): State<Shared>, headers: HeaderMap) -> Response {
    if !authorized(&st, &headers) {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    }
    let mut deck = st.deck.lock().unwrap();
    let error = reload_config(&st, &mut deck);
    let refs = image_refs(&deck, &st.images_dir);
    let mut id = 0;
    let pages: Vec<_> = deck
        .pages
        .iter()
        .map(|page| {
            let buttons: Vec<_> = page
                .buttons
                .iter()
                .zip(&page.cells)
                .map(|(b, cell)| {
                    // Only the actions the UI draws state for; the action itself never leaves the PC.
                    let kind = match b.action {
                        Action::Mute => Some("mute"),
                        Action::PlayPause => Some("play_pause"),
                        Action::VolumeUp => Some("volume_up"),
                        Action::VolumeDown => Some("volume_down"),
                        Action::Volume { .. } => Some("volume"),
                        Action::Page { .. } => Some("page"),
                        Action::Multi { .. } => Some("multi"),
                        Action::NowPlaying => Some("now_playing"),
                        Action::Player { .. } => Some("player"),
                        Action::Mixer => Some("mixer"),
                        Action::Stat { .. } => Some("stat"),
                        Action::DiscordSound => Some("discord_sound"),
                        Action::MicMute => Some("mic_mute"),
                        Action::DiscordMute { .. } => Some("discord_mute"),
                        Action::DiscordDeafen { .. } => Some("discord_deafen"),
                        Action::AudioOutput { .. } => Some("audio_output"),
                        _ => b.action.obs_kind(),
                    };
                    // "icon": "" only for decks still open from before 0.21, whose check requires a string icon.
                    let mut button = json!({ "id": id, "label": b.label, "icon": "", "symbol": b.symbol, "cat": category(&b.action), "image": refs[id], "color": b.color, "repeat": b.repeat, "hold": b.hold, "kind": kind });
                    button["row"] = json!(cell.row);
                    button["col"] = json!(cell.col);
                    button["w"] = json!(cell.w);
                    button["h"] = json!(cell.h);
                    match &b.action {
                        Action::Page { page } => button["page"] = json!(page),
                        Action::Player { layout } => button["layout"] = json!(layout.as_str()),
                        Action::Stat { stat } => button["stat"] = json!(stat.as_str()),
                        Action::AudioOutput { device } => button["target"] = json!(device),
                        // The UI lights these by name from the live state.
                        Action::ObsScene { scene: target } | Action::ObsMute { input: target } | Action::ObsVolume { input: target, .. } => button["target"] = json!(target),
                        Action::ObsSource { scene, source } => {
                            button["target"] = json!(source);
                            button["scene"] = json!(scene);
                        }
                        Action::ObsFilter { source, filter } => {
                            button["target"] = json!(source);
                            button["filter"] = json!(filter);
                        }
                        _ => {}
                    }
                    id += 1;
                    button
                })
                .collect();
            // `apps` stays on the PC. `free`: a key has its own row and col, so the deck keeps every column, empty ones too.
            let free = page.buttons.iter().any(|b| b.pos.is_some());
            json!({ "name": page.name, "columns": page.columns, "free": free, "buttons": buttons })
        })
        .collect();
    Json(json!({
        "theme": deck.theme.as_str(),
        "mode": deck.mode.as_str(),
        "pages": pages,
        "error": error,
        "rev": revision_with(&deck, &refs),
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct PressReq {
    id: usize,
    #[serde(default, deserialize_with = "present_cmd")]
    cmd: Option<String>,
    /// An integer for volume or seek.
    /// `None` = omitted; an explicit `null` is `Some(Null)`, so it is rejected like any other bad value.
    #[serde(default, deserialize_with = "present")]
    value: Option<serde_json::Value>,
    /// A player's `volume`: the live `media.target` the slider gesture started on.
    #[serde(default)]
    target: Option<String>,
    /// A hold key's gesture id: an `up` releases only the hold its own gesture pressed.
    #[serde(default)]
    hold: Option<String>,
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(d).map(Some)
}

fn present_cmd<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    // Keep an invalid, supplied command distinguishable from an omitted one.
    let value = serde_json::Value::deserialize(d)?;
    Ok(Some(value.as_str().unwrap_or_default().to_owned()))
}

async fn press(State(st): State<Shared>, headers: HeaderMap, request: Request) -> Response {
    if !authorized(&st, &headers) {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    }
    let Json(req) = match Json::<PressReq>::from_request(request, &st).await {
        Ok(body) => body,
        Err(error) => return error.into_response(),
    };
    // The body read can outlast a pairing reset (N, Y); recheck so a revoked token never fires.
    if !authorized(&st, &headers) {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    }
    if req.hold.as_ref().is_some_and(|h| h.len() > 64) {
        return err(StatusCode::BAD_REQUEST, "Invalid hold");
    }
    let token = req.hold.as_deref();
    // Before the rev check: an image-only change moves the rev but keeps the key down. Every real deck
    // change empties `held`, so an entry is what this id pressed; the token tells whose gesture it is.
    if req.cmd.as_deref() == Some("up") && st.held.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&req.id) {
        return press_result("hold key", hold_up(&st, req.id, token));
    }

    let (label, action, approved) = {
        let deck = st.deck.lock().unwrap();
        let rev_matches = headers
            .get("x-deck-rev")
            .and_then(|rev| rev.to_str().ok())
            .is_some_and(|rev| rev == deck_revision(&deck, &st.images_dir));
        if !rev_matches {
            logln!("[press] rejected: deck changed");
            return err(StatusCode::CONFLICT, "Deck changed");
        }
        let Some(button) = deck.button(req.id) else {
            logln!("[press] rejected: unknown button {}", req.id);
            return err(StatusCode::NOT_FOUND, "Unknown button");
        };
        if matches!(button.action, Action::Page { .. }) {
            return err(StatusCode::BAD_REQUEST, "page buttons are handled by the client");
        }
        if matches!(button.action, Action::Stat { .. }) {
            return err(StatusCode::BAD_REQUEST, "Display tiles do nothing");
        }
        // Under the deck lock, so a deck change cannot release all and then see this key pressed.
        if let (true, Action::Hotkey { keys }) = (button.hold, &button.action) {
            let label = button.label.clone();
            let down = req.cmd.as_deref() == Some("down");
            let result = match (req.cmd.as_deref(), &req.value) {
                (Some("down"), None) => hold_down(&st, req.id, keys, &label, token),
                (Some("up"), None) => hold_up(&st, req.id, token),
                _ => {
                    logln!("[press] rejected: {label} needs down or up");
                    return err(StatusCode::BAD_REQUEST, "A hold key takes down or up");
                }
            };
            drop(deck);
            // An unpair or new code between the check above and the press emptied `held` before this key
            // went down, and the revoked deck can send no `up`. Checked without `held` locked: revoking
            // takes the pairing lock, then `held`.
            if down && result.is_ok() && !authorized(&st, &headers) {
                let _ = hold_up(&st, req.id, token);
                return err(StatusCode::UNAUTHORIZED, "Not paired");
            }
            return press_result(&label, result);
        }
        // The handles follow the deck under this lock, so they hold the settings this rev approved.
        (button.label.clone(), button.action.clone(), st.obs.settings())
    };
    let action = match (action, req.cmd.as_deref()) {
        (Action::Player { .. }, Some("volume")) => {
            let level = match parse_level(req.value.as_ref()) {
                Ok(level) => level,
                Err(reason) => {
                    logln!("[press] rejected: invalid value for {label}");
                    return err(StatusCode::BAD_REQUEST, reason);
                }
            };
            let Some(target) = req.target.as_deref().and_then(parse_target) else {
                logln!("[press] rejected: missing target for {label}");
                return err(StatusCode::BAD_REQUEST, "Missing target");
            };
            // The player shows another app than when the gesture started: no mixer change, the deck stops this gesture.
            if st.live.borrow().media.as_ref().map(|m| m.target) != Some(target) {
                logln!("[press] {label}: the player changed");
                return err(StatusCode::PRECONDITION_FAILED, PLAYER_CHANGED);
            }
            Action::AppVolume { level, target }
        }
        (Action::Player { .. }, cmd) => {
            let duration = st.live.borrow().media.as_ref().and_then(|m| m.duration_ms);
            let cmd = match parse_player_command(cmd, req.value.as_ref(), duration) {
                Ok(cmd) => cmd,
                Err(message) => {
                    logln!("[press] rejected: {message} for {label}");
                    return err(StatusCode::BAD_REQUEST, message);
                }
            };
            logln!("[press] {label}");
            return press_result(&label, run_player_command(&st, cmd).await);
        }
        (Action::Mixer, cmd) => {
            let action = match parse_mixer_command(cmd, req.target.as_deref(), req.value.as_ref()) {
                Ok(action) => action,
                Err(message) => {
                    logln!("[press] rejected: {message} for {label}");
                    return err(StatusCode::BAD_REQUEST, message);
                }
            };
            logln!("[press] {label}");
            if let Action::MixerMute { target } = action {
                return match run_mixer_mute(&st, target).await {
                    Ok(muted) => Json(json!({ "ok": true, "muted": muted })).into_response(),
                    Err(f) => press_result(&label, Err(f)),
                };
            }
            return press_result(&label, run_action(&st, action, None).await);
        }
        (_, Some(_)) => {
            logln!("[press] rejected: command for {label}");
            return err(StatusCode::BAD_REQUEST, "This button takes no command");
        }
        (action, None) => action,
    };
    let action = match (action, req.value) {
        (action @ Action::AppVolume { .. }, _) => action,
        (Action::Volume { .. }, Some(value)) => match value.as_u64().filter(|v| *v <= 100) {
            Some(level) => Action::Volume { level: Some(level as u8) },
            None => {
                logln!("[press] rejected: invalid value {value} for {label}");
                return err(StatusCode::BAD_REQUEST, "Value must be a whole number from 0 to 100");
            }
        },
        (Action::ObsVolume { input, .. }, Some(value)) => match value.as_u64().filter(|v| *v <= 100) {
            Some(level) => Action::ObsVolume { input, level: Some(level as u8) },
            None => {
                logln!("[press] rejected: invalid value {value} for {label}");
                return err(StatusCode::BAD_REQUEST, "Value must be a whole number from 0 to 100");
            }
        },
        (Action::Volume { .. } | Action::ObsVolume { .. }, None) => {
            logln!("[press] rejected: missing value for {label}");
            return err(StatusCode::BAD_REQUEST, "Missing value");
        }
        (action, None) => action,
        (_, Some(_)) => {
            logln!("[press] rejected: value for {label}");
            return err(StatusCode::BAD_REQUEST, "This button takes no value");
        }
    };
    if let Action::Multi { steps } = action {
        let token = bearer(&headers).unwrap_or_default().to_owned();
        return press_macro(st, label, steps, approved, token).await;
    }
    logln!("[press] {label}");
    if action == Action::DiscordSound {
        return match run_discord_sound(&st).await {
            Ok(muted) => Json(json!({ "ok": true, "discord_sound": muted })).into_response(),
            Err(f) => press_result(&label, Err(f)),
        };
    }
    if action == Action::MicMute {
        return match run_mic_mute(&st).await {
            Ok(muted) => Json(json!({ "ok": true, "mic_muted": muted })).into_response(),
            Err(f) => press_result(&label, Err(f)),
        };
    }
    let result = if action == Action::NowPlaying {
        run_player_command(&st, PlayerCmd::PlayPause).await
    } else {
        run_action(&st, action, None).await
    };
    press_result(&label, result)
}

/// A volume level: a whole number from 0 to 100.
fn parse_level(value: Option<&serde_json::Value>) -> Result<u8, &'static str> {
    let value = value.ok_or("Missing value")?;
    value.as_u64().filter(|v| *v <= 100).map(|v| v as u8).ok_or("Value must be a whole number from 0 to 100")
}

/// A mixer row's command: `target` is `"windows"` (the Windows row) or an app's 16-hex id.
fn parse_mixer_command(cmd: Option<&str>, target: Option<&str>, value: Option<&serde_json::Value>) -> Result<Action, &'static str> {
    let app = match target {
        Some("windows") => None,
        target => Some(target.and_then(parse_target).ok_or("Missing target")?),
    };
    match cmd {
        Some("volume") => {
            let level = parse_level(value)?;
            Ok(app.map_or(Action::Volume { level: Some(level) }, |target| Action::MixerVolume { target, level }))
        }
        Some("mute") if value.is_some() => Err("This mixer command takes no value"),
        Some("mute") => Ok(app.map_or(Action::Mute, |target| Action::MixerMute { target })),
        _ => Err("Unknown mixer command"),
    }
}

/// A live `media.target`: 16 hex digits.
fn parse_target(text: &str) -> Option<u64> {
    (text.len() == 16 && text.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u64::from_str_radix(text, 16).ok()).flatten()
}

/// `duration_ms`: the latest live track's, if known; a seek past it is refused (Ruling X).
fn parse_player_command(
    cmd: Option<&str>,
    value: Option<&serde_json::Value>,
    duration_ms: Option<u64>,
) -> Result<PlayerCmd, &'static str> {
    let cmd = match cmd {
        None => return Err("Missing player command"),
        Some("seek") => {
            const MAX_SEEK_MS: u64 = 24 * 60 * 60 * 1_000;
            let ms = value.ok_or("Missing value")?.as_u64()
                .filter(|&ms| ms <= MAX_SEEK_MS)
                .ok_or("Value must be a whole number from 0 to 86400000")?;
            if duration_ms.is_some_and(|d| ms > d) {
                return Err("Value is past the end of the track");
            }
            return Ok(PlayerCmd::Seek(ms));
        }
        Some("play_pause") => PlayerCmd::PlayPause,
        Some("next") => PlayerCmd::Next,
        Some("previous") => PlayerCmd::Previous,
        Some("shuffle") => PlayerCmd::Shuffle,
        Some("repeat") => PlayerCmd::Repeat,
        Some(_) => return Err("Unknown player command"),
    };
    if value.is_some() {
        return Err("This player command takes no value");
    }
    Ok(cmd)
}

fn press_result(label: &str, result: Result<(), Failure>) -> Response {
    match result {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(f) => {
            logln!("[press] {label} failed: {}", f.log);
            err(f.status, &f.reply)
        }
    }
}

/// A failed action: `reply` goes to the client, `log` to the console; both are value-free.
struct Failure {
    status: StatusCode,
    reply: String,
    log: String,
}

impl Failure {
    fn new(status: StatusCode, text: &str) -> Self {
        Failure { status, reply: text.to_owned(), log: text.to_owned() }
    }
}

/// One deadline for the whole press: the queue and the WinRT calls get the same one, never a fresh budget.
async fn run_player_command(st: &AppState, cmd: PlayerCmd) -> Result<(), Failure> {
    let control = st.media_control.clone();
    let deadline = Instant::now() + MEDIA_COMMAND_TIMEOUT;
    let mut job = tokio::task::spawn_blocking(move || {
        if Instant::now() >= deadline {
            return Err(MEDIA_COMMAND_TIMED_OUT.into());
        }
        control.run(cmd, deadline)
    });
    let result = match tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), &mut job).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("Media command panicked".into()),
        Err(_) => {
            job.abort();
            Err(MEDIA_COMMAND_TIMED_OUT.into())
        }
    };
    // A volume gesture whose app is gone is refused quietly (412), as in `press`.
    let gone = |message: &str| matches!(cmd, PlayerCmd::AppVolume { .. }) && message == PLAYER_CHANGED;
    result.map_err(|message| Failure::new(if gone(&message) { StatusCode::PRECONDITION_FAILED } else { StatusCode::BAD_GATEWAY }, &message))
}

fn is_integration(action: &Action) -> bool {
    action.obs_kind().is_some()
}

/// The OBS settings a press was accepted against.
type Integrations = Option<obs::ObsSettings>;

/// Runs one action: OBS through its handle, everything else on the runner.
/// With `approved`, the handle, if its settings changed since the press stops with 409.
async fn run_action(st: &AppState, action: Action, approved: Option<&Integrations>) -> Result<(), Failure> {
    if is_integration(&action) {
        return run_integration(st, action, approved).await;
    }
    if action == Action::DiscordSound {
        return run_discord_sound(st).await.map(|_| ());
    }
    let toggle = match action {
        Action::DiscordMute { .. } => st.discord_rpc.current().map(|voice| (Some(!voice.mute), None)),
        Action::DiscordDeafen { .. } => st.discord_rpc.current().map(|voice| (None, Some(!voice.deaf))),
        _ => None,
    };
    if let Some((mute, deaf)) = toggle {
        // The state follows from Discord's reply; a failed one falls back to the hotkey below.
        match st.discord_rpc.set(mute, deaf).await {
            Ok(_) => return Ok(()),
            Err(e) => logln!("[discord] {e}; using the hotkey"),
        }
    }
    if action == Action::MicMute {
        return run_mic_mute(st).await.map(|_| ());
    }
    if let Action::MixerVolume { target, level } = action {
        run_mixer(st, move |mixer| mixer.set_volume(target, level)).await?;
        // Published at once, so the deck's slider does not fall back to the older polled level after the drag.
        st.live.send_modify(|s| {
            if let Some(app) = s.mixer.iter_mut().flatten().find(|app| app.target == target) {
                app.volume = level;
            }
        });
        return Ok(());
    }
    if let Action::MixerMute { target } = action {
        return run_mixer_mute(st, target).await.map(|_| ());
    }
    if let Action::AppVolume { level, target } = action {
        return run_player_command(st, PlayerCmd::AppVolume { level, target }).await;
    }
    if let Action::AudioOutput { device } = action {
        return run_audio_output(st, device).await;
    }
    let runner = st.runner.clone();
    match tokio::task::spawn_blocking(move || runner(&action)).await {
        Ok(result) => result.map_err(|e| Failure::new(StatusCode::INTERNAL_SERVER_ERROR, &e)),
        Err(_) => Err(Failure { status: StatusCode::INTERNAL_SERVER_ERROR, reply: "Action panicked".into(), log: "Action panicked".into() }),
    }
}

/// Toggles Discord's session mute off the async threads and publishes the new state at once.
async fn run_discord_sound(st: &AppState) -> Result<bool, Failure> {
    let discord = st.discord.clone();
    let job = tokio::task::spawn_blocking(move || discord.toggle());
    let muted = match tokio::time::timeout(MEDIA_COMMAND_TIMEOUT, job).await {
        Ok(Ok(result)) => result.map_err(|e| Failure::new(StatusCode::BAD_GATEWAY, &e))?,
        Ok(Err(_)) => return Err(Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "Action panicked")),
        Err(_) => return Err(Failure::new(StatusCode::GATEWAY_TIMEOUT, "Discord did not answer in time")),
    };
    st.live.send_modify(|s| s.discord_sound = Some(muted));
    Ok(muted)
}

/// Runs a mixer write off the async threads; an app without a session any more is refused quietly (412).
async fn run_mixer<T: Send + 'static>(
    st: &AppState,
    job: impl FnOnce(&dyn MixerAudio) -> Result<T, String> + Send + 'static,
) -> Result<T, Failure> {
    let mixer = st.mixer.clone();
    let job = tokio::task::spawn_blocking(move || job(&*mixer));
    match tokio::time::timeout(MEDIA_COMMAND_TIMEOUT, job).await {
        Ok(Ok(result)) => result.map_err(|e| {
            Failure::new(if e == MIXER_APP_GONE { StatusCode::PRECONDITION_FAILED } else { StatusCode::BAD_GATEWAY }, &e)
        }),
        Ok(Err(_)) => Err(Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "Action panicked")),
        Err(_) => Err(Failure::new(StatusCode::GATEWAY_TIMEOUT, "Windows did not set the app's audio in time")),
    }
}

/// One mixer mute toggle at a time: two devices toggling at once would both read the old state and lose one.
static MIXER_MUTE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Toggles an app's mute and lights its row at once, in toggle order.
async fn run_mixer_mute(st: &AppState, target: u64) -> Result<bool, Failure> {
    let live = st.live.clone();
    run_mixer(st, move |mixer| {
        let _one = MIXER_MUTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let muted = mixer.toggle_mute(target)?;
        live.send_modify(|s| {
            if let Some(app) = s.mixer.iter_mut().flatten().find(|app| app.target == target) {
                app.muted = muted;
            }
        });
        Ok(muted)
    })
    .await
}

/// Toggles the default microphones' mute off the async threads and publishes the new state at once, in toggle order.
async fn run_mic_mute(st: &AppState) -> Result<bool, Failure> {
    let (mic, live) = (st.mic.clone(), st.live.clone());
    let job = tokio::task::spawn_blocking(move || crate::mic::toggle(&*mic, |muted| live.send_modify(|s| s.mic_muted = Some(muted))));
    let muted = match tokio::time::timeout(MEDIA_COMMAND_TIMEOUT, job).await {
        Ok(Ok(result)) => result.map_err(|e| Failure::new(StatusCode::BAD_GATEWAY, &e))?,
        Ok(Err(_)) => return Err(Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "Action panicked")),
        Err(_) => return Err(Failure::new(StatusCode::GATEWAY_TIMEOUT, "The microphone did not answer in time")),
    };
    Ok(muted)
}

/// Makes the named device the Windows default off the async threads and publishes it at once.
async fn run_audio_output(st: &AppState, device: String) -> Result<(), Failure> {
    let output = st.output.clone();
    let job = tokio::task::spawn_blocking(move || crate::output::switch(&*output, &device));
    let name = match tokio::time::timeout(MEDIA_COMMAND_TIMEOUT, job).await {
        Ok(Ok(result)) => result.map_err(|e| Failure::new(StatusCode::BAD_GATEWAY, &e))?,
        Ok(Err(_)) => return Err(Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "Action panicked")),
        Err(_) => return Err(Failure::new(StatusCode::GATEWAY_TIMEOUT, "Windows did not switch the audio output in time")),
    };
    st.live.send_modify(|s| s.output = Some(name));
    Ok(())
}

const CONFIG_CHANGED: &str = "The configuration changed; the macro stopped";

/// OBS actions; the handle bounds its own wait, so nothing here adds a timeout.
async fn run_integration(st: &AppState, action: Action, approved: Option<&Integrations>) -> Result<(), Failure> {
    let cmd = match action {
        Action::ObsScene { scene } => ObsCommand::SetScene(scene),
        Action::ObsRecord => ObsCommand::ToggleRecord,
        Action::ObsStream => ObsCommand::ToggleStream,
        Action::ObsMute { input } => ObsCommand::ToggleMute(input),
        Action::ObsVolume { input, level: Some(level) } => {
            ObsCommand::SetVolume { input, db: obs::def_to_db(f64::from(level) / 100.0).max(-100.0) }
        }
        Action::ObsSource { scene, source } => ObsCommand::ToggleSource { scene, source },
        Action::ObsFilter { source, filter } => ObsCommand::ToggleFilter { source, filter },
        Action::ObsReplay => ObsCommand::ToggleReplay,
        Action::ObsReplaySave => ObsCommand::SaveReplay,
        Action::ObsVirtualCam => ObsCommand::ToggleVirtualCam,
        Action::ObsStudio => ObsCommand::ToggleStudio,
        Action::ObsTransition => ObsCommand::Transition,
        Action::ObsRecordPause => ObsCommand::ToggleRecordPause,
        Action::ObsScreenshot => ObsCommand::Screenshot,
        _ => unreachable!("run_action only routes integration actions here"),
    };
    st.obs
        .request(cmd, approved.and_then(|a| a.as_ref()))
        .await
        .map(|_| ())
        .map_err(obs_failure)
}

fn obs_failure(error: ObsError) -> Failure {
    match error {
        ObsError::NotConnected => Failure::new(StatusCode::SERVICE_UNAVAILABLE, "OBS is not connected"),
        // OBS's comment can name the scene or source; replies and the log never carry targets.
        ObsError::Failed(_) => Failure::new(StatusCode::BAD_GATEWAY, "OBS rejected the request"),
        ObsError::Unavailable(message) => Failure::new(StatusCode::BAD_GATEWAY, message),
        ObsError::Timeout => Failure::new(StatusCode::GATEWAY_TIMEOUT, "OBS did not answer in time"),
        ObsError::Changed => Failure::new(StatusCode::CONFLICT, CONFIG_CHANGED),
    }
}

/// A macro never holds the macro lock longer than this.
const MACRO_DEADLINE: Duration = Duration::from_secs(20);

enum MacroError {
    /// `index` counts from 1.
    Step { index: usize, total: usize, failure: Failure },
    TooLong,
}

/// Runs the steps in order and stops at the first failure. Each step gets only the time left until
/// `deadline`; a step cut off there ends the macro, even the last one (its blocking thread may run on).
/// An OBS step fails once its connection differs from `approved`, so a saved change
/// stops the macro; the handles check their own settings again where they take their session.
/// Every action step also needs `token` still paired, so an unpair or a new code stops the macro.
async fn run_steps(st: &AppState, steps: &[Step], approved: &Integrations, token: &str, deadline: Duration) -> Result<(), MacroError> {
    let start = tokio::time::Instant::now();
    for (i, step) in steps.iter().enumerate() {
        let left = deadline.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(MacroError::TooLong);
        }
        let run = async {
            match step {
                Step::Wait(d) => {
                    tokio::time::sleep(*d).await;
                    Ok(())
                }
                Step::Run(action) => {
                    if !st.pairing.lock().unwrap().is_paired(token) {
                        return Err(Failure::new(StatusCode::UNAUTHORIZED, "Not paired"));
                    }
                    if is_integration(action) {
                        if !obs::same_connection(approved.as_ref(), st.obs.settings().as_ref()) {
                            return Err(Failure::new(StatusCode::CONFLICT, CONFIG_CHANGED));
                        }
                    }
                    run_action(st, action.clone(), Some(approved)).await
                }
            }
        };
        match tokio::time::timeout(left, run).await {
            Ok(Ok(())) => {}
            Ok(Err(failure)) => return Err(MacroError::Step { index: i + 1, total: steps.len(), failure }),
            Err(_) => return Err(MacroError::TooLong),
        }
    }
    Ok(())
}

fn macro_reply(e: &MacroError) -> (StatusCode, String) {
    match e {
        MacroError::Step { index, total, failure } => (failure.status, format!("Step {index} of {total} failed: {}", failure.reply)),
        MacroError::TooLong => (StatusCode::GATEWAY_TIMEOUT, "The macro took too long; later steps were skipped".into()),
    }
}

/// One macro at a time across all devices; the run is its own task, so an aborted request does not stop it.
async fn press_macro(st: Shared, label: String, steps: Vec<Step>, approved: Integrations, token: String) -> Response {
    let Ok(guard) = st.macro_lock.clone().try_lock_owned() else {
        logln!("[press] {label} rejected: a macro is still running");
        return err(StatusCode::TOO_MANY_REQUESTS, "A macro is still running");
    };
    logln!("[press] {label}");
    let name = label.clone();
    let task = tokio::spawn(async move {
        let _guard = guard;
        let result = run_steps(&st, &steps, &approved, &token, MACRO_DEADLINE).await;
        match &result {
            Err(MacroError::Step { index, failure, .. }) => logln!("[press] {name} failed at step {index}: {}", failure.log),
            Err(MacroError::TooLong) => logln!("[press] {name} failed: the macro took too long"),
            Ok(()) => {}
        }
        result.map_err(|e| macro_reply(&e))
    });
    match task.await {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err((status, reply))) => err(status, &reply),
        Err(_) => {
            logln!("[press] {label} failed: Action panicked");
            err(StatusCode::INTERNAL_SERVER_ERROR, "Action panicked")
        }
    }
}

/// Upgrades still waiting for their token, across all clients and from one peer IP; more get 503.
const MAX_PENDING_LIVE: usize = 64;
const MAX_PENDING_LIVE_PER_IP: usize = 4;
/// How long a live client has to send its token, and a pairing request its body.
#[cfg(not(test))]
const PRE_AUTH_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(test)]
const PRE_AUTH_TIMEOUT: Duration = Duration::from_millis(200);
/// A live socket rechecks its token at least this often, so a new pairing code closes idle sockets too.
/// Also bounds each write, so a client that stops reading cannot hold a revoked socket open.
const LIVE_RECHECK: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct TokenMsg {
    token: String,
}

/// Pending live upgrades per peer IP; only IPs with a pending upgrade are in it, so it stays small.
type PendingLive = Arc<Mutex<HashMap<IpAddr, usize>>>;

/// One pending live upgrade; dropping it gives the slot back.
struct PendingSlot {
    pending: PendingLive,
    ip: IpAddr,
}

impl PendingSlot {
    fn take(pending: &PendingLive, ip: IpAddr) -> Option<Self> {
        let mut map = pending.lock().unwrap();
        if map.values().sum::<usize>() >= MAX_PENDING_LIVE || map.get(&ip).is_some_and(|&n| n >= MAX_PENDING_LIVE_PER_IP) {
            return None;
        }
        *map.entry(ip).or_default() += 1;
        Some(PendingSlot { pending: pending.clone(), ip })
    }
}

impl Drop for PendingSlot {
    fn drop(&mut self) {
        if let Ok(mut map) = self.pending.lock() {
            if let Some(n) = map.get_mut(&self.ip) {
                *n -= 1;
                if *n == 0 {
                    map.remove(&self.ip);
                }
            }
        }
    }
}

/// Refuses a foreign page's socket (403) and a socket not yet authenticated over the pending caps (503).
async fn live(
    State(st): State<Shared>,
    Extension(pending): Extension<PendingLive>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers, peer.tls) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(slot) = PendingSlot::take(&pending, peer.addr.ip()) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // The token message is ~80 bytes and nothing larger ever comes in; cap before auth.
    // The read buffer is allocated up front (128 KiB by default), so keep it small too.
    ws.read_buffer_size(4096).max_frame_size(256).max_message_size(256).on_upgrade(move |socket| live_socket(st, socket, slot, peer))
}

/// Live state push: first message is `{"token"}`, then the state now and on every change while the token stays valid.
/// `slot` counts the socket as pending until its token message or the deadline. A plain socket from the LAN ends
/// once HTTPS is on (4003), as the gate refuses its upgrade from then on.
async fn live_socket(st: Shared, mut socket: WebSocket, slot: PendingSlot, peer: Peer) {
    let token = match tokio::time::timeout(PRE_AUTH_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) => serde_json::from_str::<TokenMsg>(&text).ok().map(|m| m.token),
        _ => None,
    };
    drop(slot);
    let Some(token) = token.filter(|t| token_ok(&st, t)) else {
        return not_paired(socket).await;
    };
    let Some(id) = st.pairing.lock().unwrap().connected(&token, pairing::unix_now()) else {
        return not_paired(socket).await;
    };
    st.wants.decks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _online = Online { st: st.clone(), token: token.clone(), id };
    // Before the first check in the loop, so an unpair right after auth still wakes it.
    let mut paired = st.pairing.lock().unwrap().subscribe();
    let mut paired_alive = true;
    let mut live = st.live.subscribe();
    let mut obs = st.obs.subscribe();
    let mut discord_rx = st.discord_rpc.subscribe();
    let mut discord_alive = true;
    // A closed integration channel only switches its branch off; the socket keeps serving the rest.
    let mut obs_alive = true;
    let plain_lan = !peer.tls && !peer.addr.ip().is_loopback();
    let mut https = st.https.subscribe();
    let mut recheck = tokio::time::interval(LIVE_RECHECK);
    let mut send_state = true;
    let mut last_sent = String::new();
    loop {
        if !token_ok(&st, &token) {
            return not_paired(socket).await;
        }
        if !st.pairing.lock().unwrap().live_ok(&token, id) {
            let close = CloseFrame { code: 4002, reason: "Too many connections".into() };
            send_bounded(&mut socket, Message::Close(Some(close))).await;
            return;
        }
        if plain_lan && *https.borrow_and_update() {
            let close = CloseFrame { code: 4003, reason: "Use the secure connection".into() };
            send_bounded(&mut socket, Message::Close(Some(close))).await;
            return;
        }
        if send_state {
            let state = live.borrow_and_update().clone();
            let text = live_message(&st, &state);
            // Foreground switches that map to no page change nothing the client sees.
            if text != last_sent {
                if !send_bounded(&mut socket, Message::Text(text.clone().into())).await {
                    return;
                }
                last_sent = text;
            }
        }
        tokio::select! {
            changed = live.changed() => {
                if changed.is_err() {
                    return; // poller gone; the client reconnects
                }
                send_state = true;
            }
            changed = obs.changed(), if obs_alive => {
                obs_alive = changed.is_ok();
                send_state = obs_alive;
            }
            changed = discord_rx.changed(), if discord_alive => {
                discord_alive = changed.is_ok();
                send_state = discord_alive;
            }
            // An unpair or a new code: the check at the top of the loop closes the socket.
            changed = paired.changed(), if paired_alive => {
                paired_alive = changed.is_ok();
                send_state = false;
            }
            // HTTPS turned on: the check at the top of the loop closes a plain LAN socket. The sender lives in `st`.
            Ok(()) = https.changed(), if plain_lan => send_state = false,
            _ = recheck.tick() => send_state = false,
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => send_state = false,
            },
        }
    }
}

/// Counts a live socket as online until it ends, however it ends.
struct Online {
    st: Shared,
    token: String,
    id: u64,
}

impl Drop for Online {
    fn drop(&mut self) {
        self.st.wants.decks.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut p) = self.st.pairing.lock() {
            p.disconnected(&self.token, self.id, pairing::unix_now());
        }
    }
}

/// Live JSON: the state, the page for the foreground app, and OBS state.
/// The app name and any OBS scene or input no button names never leave the PC.
fn live_message(st: &AppState, s: &LiveState) -> String {
    let deck = st.deck.lock().unwrap();
    let page = s.foreground.as_deref().and_then(|exe| deck.page_for_app(exe).map(str::to_owned));
    let obs = deck.obs.as_ref().and(st.obs.current()).map(|o| {
        let (scenes, inputs) = (deck.obs_scenes(), deck.obs_inputs());
        let muted: serde_json::Map<_, _> =
            o.inputs_muted.into_iter().filter(|(name, _)| inputs.contains(name)).map(|(name, m)| (name, json!(m))).collect();
        let (item_pairs, filter_pairs) = (deck.obs_items(), deck.obs_filters());
        let items: Vec<_> = o.items.into_iter().filter(|(pair, _)| item_pairs.contains(pair)).map(|((scene, source), on)| json!({ "scene": scene, "source": source, "on": on })).collect();
        let filters: Vec<_> = o.filters.into_iter().filter(|(pair, _)| filter_pairs.contains(pair)).map(|((source, filter), on)| json!({ "source": source, "filter": filter, "on": on })).collect();
        // JSON has no -inf: OBS's own floor of -100 stands for it.
        let volume_inputs = deck.obs_volumes();
        let volumes: serde_json::Map<_, _> =
            o.volumes.into_iter().filter(|(name, _)| volume_inputs.contains(name)).map(|(name, db)| (name, json!(db.max(-100.0)))).collect();
        let mut obs = json!({
            "scene": o.scene.filter(|scene| scenes.contains(scene)),
            "recording": o.recording,
            "streaming": o.streaming,
            "replay": o.replay,
            "virtualcam": o.virtualcam,
            "studio": o.studio,
            "record_paused": o.record_paused,
            "inputs_muted": muted,
            "items": items,
            "filters": filters,
            "volumes": volumes,
        });
        // The elapsed time at send time; the deck counts on from it (a paused recording is already frozen).
        let paused = o.record_paused == Some(true);
        for (key, time, action) in [("record_ms", o.record_ms, Action::ObsRecord), ("stream_ms", o.stream_ms, Action::ObsStream)] {
            if let Some((ms, at)) = time.filter(|_| deck.has_button(action.clone())) {
                let counting = !(key == "record_ms" && paused);
                obs[key] = json!(if counting { ms + at.elapsed().as_millis() as u64 } else { ms });
            }
        }
        obs
    });
    let kinds = deck.stat_kinds();
    let media = s.media.as_ref().filter(|_| deck.shows_media()).map(|m| {
        json!({
            "title": m.title,
            "artist": m.artist,
            "album": m.album,
            "playing": m.playing,
            "position_ms": m.position_at(Instant::now()),
            "duration_ms": m.duration_ms,
            "can_seek": m.can_seek,
            "can_prev": m.can_prev,
            "can_next": m.can_next,
            "shuffle": m.shuffle,
            "repeat": m.repeat.map(Repeat::as_str),
            "cover": m.cover.as_ref().map(|c| &c.rev),
            "app": if m.spotify { "spotify" } else { "other" },
            "app_volume": m.app_volume,
            "target": format!("{:016x}", m.target),
        })
    });
    let stats = (!kinds.is_empty()).then(|| {
        let mut o = serde_json::Map::new();
        for kind in kinds {
            let v = match kind {
                StatKind::Cpu => s.stats.cpu.map(u64::from),
                StatKind::Ram => s.stats.ram.map(u64::from),
                StatKind::Clock => s.stats.clock.map(u64::from),
            };
            o.insert(kind.as_str().to_owned(), json!(v));
        }
        serde_json::Value::Object(o)
    });
    let mut message = json!(s);
    message["media"] = json!(media);
    message["stats"] = json!(stats);
    message["page"] = json!(page);
    message["rev"] = json!(deck_revision(&deck, &st.images_dir));
    message["locked"] = json!(s.locked == Some(true));
    message["obs"] = json!(obs);
    if deck.shows_discord_sound() {
        message["discord_sound"] = json!(s.discord_sound);
    }
    if deck.shows_discord_voice() {
        if let Some(voice) = st.discord_rpc.current() {
            message["discord_voice"] = json!({ "mute": voice.mute, "deaf": voice.deaf });
        }
    }
    if deck.shows_mic_mute() {
        message["mic_muted"] = json!(s.mic_muted);
    }
    if deck.shows_audio_output() {
        message["output"] = json!(s.output);
    }
    if deck.shows_mixer() {
        message["mixer"] = json!(s.mixer.as_ref().map(|apps| {
            apps.iter()
                .map(|a| json!({ "id": format!("{:016x}", a.target), "name": a.name, "volume": a.volume, "muted": a.muted, "icon": a.icon, "system": a.system }))
                .collect::<Vec<_>>()
        }));
    }
    message.to_string()
}

async fn not_paired(mut socket: WebSocket) {
    send_bounded(&mut socket, Message::Close(Some(CloseFrame { code: 4001, reason: "Not paired".into() }))).await;
}

/// False on error or timeout; the caller then drops the socket.
async fn send_bounded(socket: &mut WebSocket, msg: Message) -> bool {
    matches!(tokio::time::timeout(LIVE_RECHECK, socket.send(msg)).await, Ok(Ok(())))
}

/// No `Origin`, or the one this `Host` serves over this connection's scheme: a page from elsewhere (the plain
/// HTTP page included, once on TLS) cannot use the browser's access.
fn same_origin(headers: &HeaderMap, tls: bool) -> bool {
    let scheme = if tls { "https" } else { "http" };
    headers.get(header::ORIGIN).is_none_or(|origin| {
        headers.get(header::HOST).and_then(|h| h.to_str().ok()).is_some_and(|host| origin.as_bytes() == format!("{scheme}://{host}").as_bytes())
    })
}

const HTTPS_ONLY: &str = "Tapamori uses a secure connection now. Open the address again to set it up.";
/// What plain HTTP from the LAN may still load while HTTPS is on: the setup page's files and the certificate.
const SETUP_PATHS: [&str; 8] =
    ["/secure.js", "/secure-core.js", "/app.css", "/icon.png", "/icon-192.png", "/icon-512.png", "/icons.svg", "/tapamori-ca.crt"];

/// While HTTPS is on, plain HTTP from another device gets the setup page at `/` and 403 for the deck and its API.
/// This PC (the editor) keeps plain HTTP.
async fn https_gate(State(st): State<Shared>, ConnectInfo(peer): ConnectInfo<Peer>, request: Request, next: Next) -> Response {
    if peer.tls || peer.addr.ip().is_loopback() || !*st.https.borrow() {
        return next.run(request).await;
    }
    let path = request.uri().path();
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        if path == "/" {
            return (
                [(header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'")],
                asset("text/html; charset=utf-8", include_bytes!("../web/secure.html")),
            )
                .into_response();
        }
        if SETUP_PATHS.contains(&path) {
            return next.run(request).await;
        }
    }
    err(StatusCode::FORBIDDEN, HTTPS_ONLY)
}

/// DER, which iOS offers to install as a profile.
async fn ca_certificate(State(st): State<Shared>) -> Response {
    let certs = st.certs.lock().unwrap().clone();
    match certs {
        Some(certs) => ([(header::CONTENT_TYPE, "application/x-x509-ca-cert")], certs.ca_der().to_vec()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// A new token for this device, over TLS only: one handed over from the plain address went over the network
/// in clear. The old token stops working; 401 for an unknown one, as on every authed route.
async fn rotate_token(State(st): State<Shared>, ConnectInfo(peer): ConnectInfo<Peer>, headers: HeaderMap) -> Response {
    if !peer.tls {
        return err(StatusCode::FORBIDDEN, "Use the secure connection");
    }
    let Some(old) = bearer(&headers).filter(|t| token_ok(&st, t)) else {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    };
    let result = st.pairing.lock().unwrap().rotate(old);
    match result {
        Ok(Some(token)) => ([(header::CACHE_CONTROL, "no-store")], Json(json!({ "token": token }))).into_response(),
        Ok(None) => err(StatusCode::UNAUTHORIZED, "Not paired"),
        Err(e) => {
            let message = format!("Could not save the new key: {e}");
            logln!("[pair] {message}");
            err(StatusCode::INTERNAL_SERVER_ERROR, &message)
        }
    }
}

/// Answers only over TLS, and to the setup page on the plain address: a success means the iPad trusts the CA.
async fn tls_check(ConnectInfo(peer): ConnectInfo<Peer>, headers: HeaderMap) -> Response {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    match host.filter(|_| peer.tls) {
        Some(host) => (StatusCode::NO_CONTENT, [(header::ACCESS_CONTROL_ALLOW_ORIGIN, format!("http://{host}"))]).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Only this PC: loopback peer and a loopback `Host` with our port (blocks DNS rebinding).
fn local_request(port: u16, addr: &SocketAddr, headers: &HeaderMap) -> bool {
    let host_ok = headers.get(header::HOST).and_then(|h| h.to_str().ok()).is_some_and(|h| {
        let host = h.strip_suffix(&format!(":{port}")).or((port == 80).then_some(h));
        host.is_some_and(|host| {
            ["127.0.0.1", "localhost", "[::1]"].iter().any(|allowed| host.eq_ignore_ascii_case(allowed))
        })
    });
    addr.ip().is_loopback() && host_ok
}

async fn editor_connect(State(st): State<Shared>) -> Response {
    let code = st.pairing.lock().unwrap().code().to_owned();
    let https = *st.https.borrow();
    let urls = if https { lan_urls(st.port, "http") } else { lan_urls_with_local(st.port, "http") };
    ([(header::CACHE_CONTROL, "no-store")], Json(connect_info(&urls, https, &code))).into_response()
}

fn scheme(st: &AppState) -> &'static str {
    if *st.https.borrow() { "https" } else { "http" }
}

/// Pure so tests do not depend on the machine having a LAN address. `urls` are `http://`; with HTTPS the list
/// shows them as `https://`, while the QR code keeps `http://`, which leads a new iPad to the setup page.
fn connect_info(urls: &[String], https: bool, code: &str) -> serde_json::Value {
    let qr = urls.first().map(|first| format!("data:image/svg+xml;base64,{}", STANDARD.encode(qr_svg(first))));
    let listed: Vec<String> =
        urls.iter().map(|u| if https { u.replacen("http://", "https://", 1) } else { u.clone() }).collect();
    json!({ "code": code, "urls": listed, "qr": qr, "version": env!("CARGO_PKG_VERSION") })
}

fn discord_status(st: &AppState) -> &'static str {
    use crate::discord_rpc::DiscordStatus;
    match st.discord_rpc.status() {
        DiscordStatus::Off => "off",
        DiscordStatus::NeedsConnect => "needs_connect",
        DiscordStatus::NotRunning => "not_running",
        DiscordStatus::Connected => "connected",
    }
}

async fn editor_status(State(st): State<Shared>) -> Response {
    let devices = st.pairing.lock().unwrap().devices();
    let online = devices.iter().filter(|device| device.online).count();
    let obs = if st.obs.settings().is_none() {
        "off"
    } else if st.obs.current().is_some() {
        "connected"
    } else {
        "disconnected"
    };
    // Same side effects as an iPad poll, so a hand-edited tapamori.toml shows without a deck open.
    let error = reload_config(&st, &mut st.deck.lock().unwrap()).or_else(|| st.https_error.lock().unwrap().clone());
    let status = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "port": st.port,
        "urls": lan_urls_with_local(st.port, scheme(&st)),
        "devices": { "total": devices.len(), "online": online },
        "obs": obs,
        "discord": discord_status(&st),
        "error": error,
        "autostart": st.system.autostart(),
        "ca_fingerprint": st.certs.lock().unwrap().as_ref().map(|c| tls::fingerprint(c.ca_der())),
    });
    ([(header::CACHE_CONTROL, "no-store")], Json(status)).into_response()
}

/// Asks Discord to approve Tapamori; one at a time, since the dialog waits for the user.
async fn editor_discord_connect(State(st): State<Shared>) -> Response {
    let Ok(_running) = st.discord_connect.try_lock() else {
        return err(StatusCode::CONFLICT, "Discord is already waiting for approval");
    };
    if let Err(e) = st.discord_rpc.connect().await {
        logln!("[discord] connect failed: {e}");
        return err(StatusCode::BAD_GATEWAY, &e);
    }
    Json(json!({ "status": discord_status(&st) })).into_response()
}

async fn editor_set_autostart(
    State(st): State<Shared>,
    body: Result<Json<serde_json::Value>, JsonRejection>,
) -> Response {
    let Some(on) = body.ok().and_then(|Json(value)| value.get("on")?.as_bool()) else {
        return err(StatusCode::BAD_REQUEST, "Expected 'on' to be a boolean");
    };
    let result = tokio::task::spawn_blocking(move || -> Result<bool, String> {
        st.system.set_autostart(on)?;
        Ok(st.system.autostart())
    })
    .await;
    match result {
        Ok(Ok(autostart)) => Json(json!({ "autostart": autostart })).into_response(),
        Ok(Err(error)) => err(StatusCode::INTERNAL_SERVER_ERROR, &error),
        Err(error) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Could not set autostart: {error}"),
        ),
    }
}

async fn editor_new_pairing_code(State(st): State<Shared>) -> Response {
    let mut pairing = st.pairing.lock().unwrap();
    match pairing.new_code() {
        Ok(()) => {
            release_all_held(&st);
            ([(header::CACHE_CONTROL, "no-store")], Json(json!({ "code": pairing.code() }))).into_response()
        }
        Err(error) => {
            let message = format!("Could not generate a new pairing code: {error}");
            logln!("[pairing] {message}");
            err(StatusCode::INTERNAL_SERVER_ERROR, &message)
        }
    }
}

async fn editor_open_log(State(st): State<Shared>) -> Response {
    let path = st.system.log_path();
    editor_open_file(st, path, false).await
}

async fn editor_open_toml(State(st): State<Shared>) -> Response {
    let path = st.config_path.clone();
    editor_open_file(st, path, true).await
}

async fn editor_open_file(st: Shared, path: PathBuf, notepad_fallback: bool) -> Response {
    let result = tokio::task::spawn_blocking(move || {
        st.system
            .open_file(&path, notepad_fallback)
            .map_err(|error| format!("Could not open {}: {error}", path.display()))
    })
    .await;
    match result {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(error)) => err(StatusCode::INTERNAL_SERVER_ERROR, &error),
        Err(error) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Could not open file: {error}"),
        ),
    }
}

async fn editor_check_update(State(st): State<Shared>) -> Response {
    let Some(busy) = update::try_begin() else {
        return err(StatusCode::CONFLICT, "A check is already running");
    };
    let outcome = tokio::task::spawn_blocking(move || {
        let _busy = busy;
        let outcome = st.system.check_update();
        // Before `_busy` drops, so an install request cannot read the previous check.
        update::remember(&outcome);
        outcome
    })
    .await
    .unwrap_or_else(|error| update::Outcome::Failed(error.to_string()));
    let result = match outcome {
        update::Outcome::Newer { latest, url, release } => {
            let installable = update::installable(&release).is_some();
            json!({ "status": "newer", "latest": latest, "url": url, "installable": installable })
        }
        update::Outcome::Current | update::Outcome::NoRelease => json!({ "status": "current" }),
        update::Outcome::Failed(error) => {
            logln!("[update] {error}");
            json!({ "status": "failed", "error": error })
        }
    };
    Json(result).into_response()
}

/// Starts the install of the release the last check found; the answer does not wait for it.
async fn editor_install_update(State(st): State<Shared>) -> Response {
    let Some(busy) = update::try_begin() else {
        return err(StatusCode::CONFLICT, "A check or install is already running");
    };
    let Some(release) = update::last_installable() else {
        return err(StatusCode::BAD_REQUEST, "This release cannot be installed automatically");
    };
    update::mark_installing();
    tokio::task::spawn_blocking(move || {
        let _busy = busy;
        // A failure is kept in update::install_state for the page to poll.
        if let Err(error) = st.system.install_update(&release) {
            logln!("[update] {error}");
        }
    });
    StatusCode::ACCEPTED.into_response()
}

async fn editor_update_state() -> Response {
    Json(match update::install_state() {
        update::InstallState::Idle => json!({ "state": "idle" }),
        update::InstallState::Installing => json!({ "state": "installing" }),
        update::InstallState::Failed(error) => json!({ "state": "failed", "error": error }),
    })
    .into_response()
}

/// Editor page: only for this PC, never cached, never framed. It never carries the secret;
/// loopback means this machine, not this user, so the tray hands it over in the URL fragment.
async fn edit_page(State(st): State<Shared>, ConnectInfo(Peer { addr, .. }): ConnectInfo<Peer>, headers: HeaderMap) -> Response {
    if !local_request(st.port, &addr, &headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'"),
        ],
        include_bytes!("../web/editor.html"),
    )
        .into_response()
}

/// All of `/api/editor/*`: local request from this Windows account, the secret, and for writes a same-origin `Origin` if sent.
/// Runs before any body is read; every failure is a bare 404.
async fn editor_guard(State(st): State<Shared>, ConnectInfo(peer): ConnectInfo<Peer>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    if !local_request(st.port, &peer.addr, headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let skip = cfg!(test) && st.skip_same_user.load(Ordering::Relaxed);
    if !skip && !crate::peer_user::same_user(peer.addr, st.port) {
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        if once_a_minute(&LAST, Instant::now()) {
            logln!("[editor] refused a request from a program of another Windows account or an unknown program");
        }
        return StatusCode::NOT_FOUND.into_response();
    }
    let authed = editor_credential(&st, &st.pairing.lock().unwrap(), headers);
    let writes = matches!(*request.method(), Method::PUT | Method::POST | Method::PATCH | Method::DELETE);
    if !authed || (writes && !same_origin(headers, peer.tls)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}

/// The per-launch secret or the editor token, both compared in constant time. The caller holds the pairing lock.
fn editor_credential(st: &AppState, pairing: &Pairing, headers: &HeaderMap) -> bool {
    headers.get("x-tapamori-editor").is_some_and(|v| {
        let v = v.as_bytes();
        same_secret(v, st.editor_secret.lock().unwrap().as_bytes()) | std::str::from_utf8(v).is_ok_and(|v| pairing.is_editor_token(v))
    })
}

/// True at most once a minute, for a log line any local program could repeat.
fn once_a_minute(last: &Mutex<Option<Instant>>, now: Instant) -> bool {
    let mut last = last.lock().unwrap();
    if last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(60)) {
        return false;
    }
    *last = Some(now);
    true
}

fn session_response(token: &str) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(json!({ "token": token }))).into_response()
}

// Both session handlers check the credential again under the pairing lock: a sign-out may have landed after
// the guard ran, and a revoked credential must neither read the new token nor rotate it again.
async fn editor_get_session(State(st): State<Shared>, headers: HeaderMap) -> Response {
    let pairing = st.pairing.lock().unwrap();
    if !editor_credential(&st, &pairing, &headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    session_response(pairing.editor_token())
}

async fn editor_new_session(State(st): State<Shared>, headers: HeaderMap) -> Response {
    let mut pairing = st.pairing.lock().unwrap();
    if !editor_credential(&st, &pairing, &headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match pairing.new_editor_token() {
        Ok(token) => {
            // Tray links already opened stop working too; the tray builds its next link from the new secret.
            *st.editor_secret.lock().unwrap() = pairing::random_hex();
            session_response(&token)
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not save the editor token: {e}")),
    }
}

async fn editor_get_config(State(st): State<Shared>) -> Response {
    let bytes = match std::fs::read(&st.config_path) {
        Ok(bytes) => bytes,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not read tapamori.toml: {e}")),
    };
    let parsed = std::str::from_utf8(&bytes).map_err(|e| e.to_string()).and_then(config::parse_models);
    match parsed {
        Ok((deck, mut config)) => {
            config::redact_secrets(&mut config);
            for (page, edit_page) in deck.pages.iter().zip(&mut config.pages) {
                for (cell, button) in page.cells.iter().zip(&mut edit_page.buttons) {
                    button.cell = Some(*cell);
                }
            }
            Json(json!({ "rev": rev_hex(&bytes), "config": config, "symbols": crate::symbols::SYMBOLS })).into_response()
        }
        Err(e) => err(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("tapamori.toml has an error: {e}. Fix it by hand, then reload the editor."),
        ),
    }
}

#[derive(Deserialize)]
struct SaveReq {
    rev: String,
    config: EditConfig,
}

/// The `line N: ` prefix points into the generated TOML, which the editor user never sees.
fn without_line(e: &str) -> &str {
    e.strip_prefix("line ")
        .and_then(|rest| rest.split_once(": "))
        .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .map_or(e, |(_, message)| message)
}

async fn editor_put_config(State(st): State<Shared>, body: Result<Json<SaveReq>, JsonRejection>) -> Response {
    let req = match body {
        Ok(Json(req)) => req,
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return err(StatusCode::PAYLOAD_TOO_LARGE, "The configuration can be at most 1 MB")
        }
        Err(e) => return err(StatusCode::BAD_REQUEST, &e.body_text()),
    };
    let mut edit = req.config;
    if edit.pages.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Add at least one page");
    }
    // The deck lock also serializes saves; save_with_backup uses fixed temp names. No await below.
    let mut deck = st.deck.lock().unwrap();
    // The file is read here for the passwords it keeps, and checked again by save_with_backup after staging.
    let current = match std::fs::read(&st.config_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return err(StatusCode::CONFLICT, "tapamori.toml changed on disk; reload the editor")
        }
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not read tapamori.toml: {e}")),
    };
    if rev_hex(&current) != req.rev {
        return err(StatusCode::CONFLICT, "tapamori.toml changed on disk; reload the editor");
    }
    // The editor never sees passwords; a blank one means "keep what the file has".
    let old = std::str::from_utf8(&current).ok().and_then(|src| config::parse_edit(src).ok());
    config::keep_secrets(&mut edit, old.as_ref());
    let checked = config::to_toml(&edit).and_then(|toml| config::parse(&toml).map(|new| (toml, new)));
    let (toml, new) = match checked {
        Ok(checked) => checked,
        Err(e) => return err(StatusCode::BAD_REQUEST, without_line(&e)),
    };
    // The certificate first: if it cannot be made, nothing is saved and HTTPS stays as it was.
    if new.https {
        if let Err(e) = ensure_certs(&st) {
            let e = format!("Could not set up HTTPS: {e}");
            logln!("[editor] {e}");
            return err(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    // Same rev as the read above, so the passwords kept from it are still the file's.
    let warning = match config::save_with_backup(&st.config_path, &toml, |current| rev_hex(current) == req.rev) {
        Ok(config::Saved::Done) => None,
        Ok(config::Saved::BackupAt(kept)) => {
            let kept = kept.file_name().unwrap_or_default().to_string_lossy().into_owned();
            logln!("[editor] could not replace tapamori.toml.bak; the previous file is kept as {kept}");
            Some(format!("Saved, but tapamori.toml.bak could not be replaced. The previous file is kept as {kept}."))
        }
        Ok(config::Saved::Conflict) => return err(StatusCode::CONFLICT, "tapamori.toml changed on disk; reload the editor"),
        Err(e) => {
            let message = format!("Could not save tapamori.toml: {e}");
            logln!("[editor] {message}");
            return err(StatusCode::INTERNAL_SERVER_ERROR, &message);
        }
    };
    let restart = new.port != st.config_port;
    st.https.send_replace(new.https);
    // On means the certificate exists now (made above); off needs none.
    *st.https_error.lock().unwrap() = None;
    replace_deck(&st, &mut deck, new);
    *st.last_error.lock().unwrap() = None;
    logln!("[editor] saved tapamori.toml");
    Json(json!({ "rev": rev_hex(toml.as_bytes()), "restart": restart, "warning": warning })).into_response()
}

async fn editor_audio_outputs(State(st): State<Shared>) -> Response {
    let output = st.output.clone();
    match tokio::task::spawn_blocking(move || output.outputs()).await {
        Ok(Ok(mut names)) => {
            names.sort();
            Json(json!({ "names": names })).into_response()
        }
        Ok(Err(e)) => err(StatusCode::BAD_GATEWAY, &e),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Action panicked"),
    }
}

async fn editor_obs_names(st: Shared, command: ObsCommand) -> Response {
    match st.obs.request(command, None).await {
        Ok(ObsReply::Names(names)) => Json(json!({ "names": names })).into_response(),
        Ok(ObsReply::Done) => err(StatusCode::BAD_GATEWAY, "OBS did not return a list"),
        Err(error) => {
            let failure = obs_failure(error);
            err(failure.status, &failure.reply)
        }
    }
}

/// A list that depends on one query parameter; a missing or empty one is a 400.
async fn editor_obs_param(st: Shared, mut query: std::collections::HashMap<String, String>, name: &str, command: fn(String) -> ObsCommand) -> Response {
    match query.remove(name).filter(|value| !value.is_empty()) {
        Some(value) => editor_obs_names(st, command(value)).await,
        None => err(StatusCode::BAD_REQUEST, &format!("Needs the `{name}` parameter")),
    }
}

const OBS_CONFIG_RELATIVE_PATH: &str = "obs-studio/plugin_config/obs-websocket/config.json";
const OBS_CONFIG_MISSING: &str = "OBS is not installed on this PC or has never started. For OBS on another PC, enter its address and password by hand.";
const OBS_AUTH_WARNING: &str = "OBS accepts connections without a password. Turn on authentication in OBS: Tools > WebSocket Server Settings.";

#[derive(Deserialize)]
#[serde(default)]
struct LocalObsConfig {
    server_enabled: bool,
    server_port: u16,
    auth_required: bool,
    server_password: Option<String>,
}

impl Default for LocalObsConfig {
    fn default() -> Self {
        Self {
            server_enabled: false,
            server_port: 4455,
            auth_required: true,
            server_password: None,
        }
    }
}

fn obs_password() -> Result<String, rand::rngs::SysError> {
    use rand::TryRng;
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut password = String::with_capacity(16);
    let mut rng = rand::rngs::SysRng;
    while password.len() < 16 {
        let mut bytes = [0; 16];
        rng.try_fill_bytes(&mut bytes)?;
        for byte in bytes {
            // 248 is divisible by 62, so every character is equally likely.
            if byte < 248 {
                password.push(ALPHABET[usize::from(byte) % ALPHABET.len()] as char);
                if password.len() == 16 {
                    break;
                }
            }
        }
    }
    Ok(password)
}

/// Stage the OBS file next to the original and check that OBS has not rewritten it in the meantime.
fn save_obs_config(path: &Path, original: &[u8], contents: &[u8]) -> std::io::Result<bool> {
    use std::{fs, io::Write};
    let temp = path.with_extension(format!("json.tapamori-{}.tmp", rand::random::<u64>()));
    let result = (|| {
        let mut file = crate::acl::create(&temp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        match fs::read(path) {
            Ok(current) if current.as_slice() == original => fs::rename(&temp, path).map(|()| true),
            Ok(_) => Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    })();
    let _ = fs::remove_file(temp);
    result
}

async fn editor_obs_setup(
    State(st): State<Shared>,
    Extension(appdata): Extension<Option<PathBuf>>,
) -> Response {
    use std::{fs, io::ErrorKind};
    let Some(path) = appdata.map(|base| base.join(OBS_CONFIG_RELATIVE_PATH)) else {
        return err(StatusCode::NOT_FOUND, OBS_CONFIG_MISSING);
    };
    // The editor and setup share the deck lock for reading, saving and publishing Tapamori's config.
    let mut deck = st.deck.lock().unwrap();
    let original = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return err(StatusCode::NOT_FOUND, OBS_CONFIG_MISSING)
        }
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read the OBS WebSocket configuration",
            )
        }
    };
    let mut obs_json: serde_json::Value = match serde_json::from_slice(original.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&original)) {
        Ok(value) => value,
        Err(_) => {
            return err(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid OBS WebSocket configuration",
            )
        }
    };
    let local = match LocalObsConfig::deserialize(&obs_json) {
        Ok(local) if obs_json.is_object() && local.server_port != 0 => local,
        _ => {
            return err(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid OBS WebSocket configuration",
            )
        }
    };
    let enabled_server = !local.server_enabled;
    let auth_required = enabled_server || local.auth_required;
    let mut password = local.server_password.unwrap_or_default();
    let generated_password = auth_required && password.is_empty();
    if enabled_server {
        obs_json["server_enabled"] = json!(true);
        obs_json["auth_required"] = json!(true);
    }
    if generated_password {
        password = match obs_password() {
            Ok(password) => password,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not generate an OBS password",
                )
            }
        };
        obs_json["server_password"] = json!(password);
    }
    let url = format!("ws://127.0.0.1:{}", local.server_port);
    let password = auth_required.then_some(password);
    let warning = (!auth_required).then_some(OBS_AUTH_WARNING);
    let current = match fs::read(&st.config_path) {
        Ok(bytes) => bytes,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read tapamori.toml",
            )
        }
    };
    let prepared = std::str::from_utf8(&current)
        .ok()
        .and_then(|src| config::parse_edit(src).ok().map(|edit| (src, edit)));
    let Some((source, mut edit)) = prepared else {
        return err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Fix tapamori.toml before setting up OBS",
        );
    };
    let updated = config::EditObs {
        url: Some(url.clone()),
        password,
        password_set: false,
        clear_password: false,
    };
    let changed = edit
        .obs
        .as_ref()
        .is_none_or(|old| old.url != updated.url || old.password != updated.password);
    let rewritten = if changed {
        edit.obs = Some(updated);
        match config::to_toml(&edit) {
            Ok(toml) => Some(toml),
            Err(_) => {
                return err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Could not prepare tapamori.toml for OBS",
                )
            }
        }
    } else {
        None
    };
    let new = match config::parse(rewritten.as_deref().unwrap_or(source)) {
        Ok(deck) => deck,
        Err(_) => {
            return err(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Could not prepare tapamori.toml for OBS",
            )
        }
    };
    let restart_obs = enabled_server || generated_password;
    if restart_obs {
        // The default pretty formatter uses the OBS writer's two-space indent.
        let Ok(contents) = serde_json::to_vec_pretty(&obs_json) else {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not serialize the OBS WebSocket configuration",
            );
        };
        match save_obs_config(&path, &original, &contents) {
            Ok(true) => {}
            Ok(false) => {
                return err(
                    StatusCode::CONFLICT,
                    "The OBS WebSocket configuration changed on disk; retry setup",
                )
            }
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not save the OBS WebSocket configuration",
                )
            }
        }
    }
    if let Some(toml) = rewritten {
        let failed = |status, message| {
            if restart_obs {
                err(
                    status,
                    &format!(
                        "{message}. OBS settings were saved. Restart OBS after retrying setup."
                    ),
                )
            } else {
                err(status, message)
            }
        };
        match config::save_with_backup(&st.config_path, &toml, |disk| disk == current.as_slice()) {
            Ok(config::Saved::Done) => {}
            Ok(config::Saved::BackupAt(kept)) => {
                logln!(
                    "[editor] could not replace tapamori.toml.bak; the previous file is kept as {}",
                    kept.file_name().unwrap_or_default().to_string_lossy()
                );
            }
            Ok(config::Saved::Conflict) => {
                return failed(
                    StatusCode::CONFLICT,
                    "tapamori.toml changed on disk; retry setup",
                )
            }
            Err(_) => {
                return failed(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not save tapamori.toml",
                )
            }
        }
    }
    replace_deck(&st, &mut deck, new);
    *st.last_error.lock().unwrap() = None;
    if changed || restart_obs {
        logln!("[editor] saved OBS setup");
    }
    Json(json!({
        "enabled_server": enabled_server, "generated_password": generated_password,
        "url": url, "restart_obs": restart_obs, "warning": warning
    }))
    .into_response()
}

/// Image bytes typed from their first bytes, never by name, and never sniffed by the browser.
fn image_response(dir: &Path, name: &str, cache: &'static str) -> Response {
    match images::read(dir, name) {
        Some((bytes, mime)) => (
            [(header::CONTENT_TYPE, mime), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"), (header::CACHE_CONTROL, cache)],
            bytes,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// For paired devices; the `?v=` the deck adds only busts the cache.
async fn get_image(State(st): State<Shared>, UrlPath(name): UrlPath<String>, headers: HeaderMap) -> Response {
    if !authorized(&st, &headers) {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    }
    image_response(&st.images_dir, &name, "private, max-age=31536000")
}

/// Only the current cover, for paired devices; an older revision is gone, so 404.
async fn get_cover(State(st): State<Shared>, UrlPath(rev): UrlPath<String>, headers: HeaderMap) -> Response {
    if !authorized(&st, &headers) {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    }
    let cover = st.live.borrow().media.as_ref().and_then(|m| m.cover.clone()).filter(|c| c.rev == rev);
    match cover {
        Some(c) => (
            [
                (header::CONTENT_TYPE, c.mime),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "private, max-age=31536000, immutable"),
            ],
            c.bytes.clone(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// An app's icon in the volume mixer, for paired devices while a deck shows a mixer; a rev the mixer has not read is 404.
async fn get_app_icon(State(st): State<Shared>, UrlPath(rev): UrlPath<String>, headers: HeaderMap) -> Response {
    if !authorized(&st, &headers) {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    }
    // Served only while a deck shows a mixer.
    if !st.wants.mixer.load(std::sync::atomic::Ordering::Relaxed) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match st.mixer.icon(&rev) {
        Some(icon) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "private, max-age=31536000, immutable"),
            ],
            icon.bytes.clone(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn editor_list_images(State(st): State<Shared>) -> Response {
    Json(json!({ "images": images::list(&st.images_dir) })).into_response()
}

async fn editor_get_image(State(st): State<Shared>, UrlPath(name): UrlPath<String>) -> Response {
    image_response(&st.images_dir, &name, "no-store")
}

async fn editor_upload_image(State(st): State<Shared>, headers: HeaderMap, body: Result<Bytes, BytesRejection>) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => return err(StatusCode::PAYLOAD_TOO_LARGE, "Use an image of at most 1 MB"),
        Err(e) => return err(StatusCode::BAD_REQUEST, &e.body_text()),
    };
    let original = headers.get("x-file-name").and_then(|v| v.to_str().ok()).unwrap_or("image");
    // Under the deck lock, so a delete cannot race a save that starts using the image.
    let _deck = st.deck.lock().unwrap();
    match images::store(&st.images_dir, original, &body) {
        Ok(name) => Json(json!({ "name": name })).into_response(),
        Err(StoreError::TooLarge) => err(StatusCode::PAYLOAD_TOO_LARGE, "Use an image of at most 1 MB"),
        Err(StoreError::Unsupported) => err(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Use a PNG, JPEG or WebP image"),
        Err(StoreError::Io(e)) => {
            let message = format!("Could not save image: {e}");
            logln!("[editor] {message}");
            err(StatusCode::INTERNAL_SERVER_ERROR, &message)
        }
    }
}

/// Only unused images: the TOML on disk decides, or the deck in memory if that does not parse.
async fn editor_delete_image(State(st): State<Shared>, UrlPath(name): UrlPath<String>) -> Response {
    let deck = st.deck.lock().unwrap();
    let on_disk = std::fs::read_to_string(&st.config_path).ok().and_then(|src| config::parse(&src).ok());
    let used = |d: &Deck| d.buttons().any(|b| b.image.as_deref().is_some_and(|i| i.eq_ignore_ascii_case(&name)));
    if on_disk.as_ref().map_or_else(|| used(&deck), used) {
        return err(StatusCode::CONFLICT, "This image is used by a button");
    }
    match images::remove(&st.images_dir, &name) {
        Ok(true) => {
            logln!("[editor] deleted image {name}");
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not delete image: {e}")),
    }
}

async fn editor_list_devices(State(st): State<Shared>) -> Response {
    Json(st.pairing.lock().unwrap().devices()).into_response()
}

#[derive(Deserialize)]
struct LabelReq {
    label: serde_json::Value,
}

fn change_response(change: Change) -> Response {
    match change {
        Change::Done => StatusCode::NO_CONTENT.into_response(),
        Change::NotFound => err(StatusCode::NOT_FOUND, "This device is no longer paired"),
        Change::SaveFailed(e) => {
            let message = format!("Could not save: {e}");
            logln!("[editor] {message}");
            err(StatusCode::INTERNAL_SERVER_ERROR, &message)
        }
    }
}

async fn editor_rename_device(State(st): State<Shared>, UrlPath(id): UrlPath<String>, body: Result<Json<LabelReq>, JsonRejection>) -> Response {
    let label = body.ok().and_then(|Json(req)| req.label.as_str().and_then(pairing::clean_label));
    let Some(label) = label else {
        return err(StatusCode::BAD_REQUEST, "Use 1 to 32 characters without control characters.");
    };
    let mut p = st.pairing.lock().unwrap();
    match p.rename(&id, label) {
        Change::Done => match p.devices().into_iter().find(|d| d.id == id) {
            Some(device) => Json(device).into_response(),
            None => change_response(Change::NotFound),
        },
        failed => change_response(failed),
    }
}

async fn editor_unpair_device(State(st): State<Shared>, UrlPath(id): UrlPath<String>) -> Response {
    let mut pairing = st.pairing.lock().unwrap();
    let label = pairing.devices().into_iter().find(|d| d.id == id).map(|d| d.label);
    let change = pairing.remove(&id);
    if change == Change::Done {
        logln!("[editor] unpaired {}", label.unwrap_or_default());
        release_all_held(&st);
    }
    change_response(change)
}

pub fn router(state: Arc<AppState>) -> Router {
    router_with_obs_config(state, std::env::var_os("APPDATA").map(PathBuf::from))
}

fn router_with_obs_config(state: Arc<AppState>, obs_appdata: Option<PathBuf>) -> Router {
    let editor_api = Router::new()
        .route("/config", get(editor_get_config).put(editor_put_config).layer(DefaultBodyLimit::max(1_048_576)))
        .route("/images", get(editor_list_images))
        .route("/image", post(editor_upload_image).layer(DefaultBodyLimit::max(MAX_IMAGE_BYTES)))
        .route("/image/{name}", get(editor_get_image).delete(editor_delete_image))
        .route("/devices", get(editor_list_devices))
        .route("/connect", get(editor_connect))
        .route("/session", get(editor_get_session).post(editor_new_session))
        .route("/status", get(editor_status))
        .route("/autostart", put(editor_set_autostart))
        .route("/pairing/new", post(editor_new_pairing_code))
        .route("/open/log", post(editor_open_log))
        .route("/open/toml", post(editor_open_toml))
        .route("/update/check", post(editor_check_update))
        .route("/update/install", post(editor_install_update))
        .route("/update/state", get(editor_update_state))
        .route("/devices/{id}", patch(editor_rename_device).delete(editor_unpair_device))
        .route("/audio/outputs", get(editor_audio_outputs))
        .route("/obs/scenes", get(|State(st)| editor_obs_names(st, ObsCommand::ListScenes)))
        .route("/obs/inputs", get(|State(st)| editor_obs_names(st, ObsCommand::ListInputs)))
        .route("/obs/sources", get(|State(st)| editor_obs_names(st, ObsCommand::ListSources)))
        .route("/obs/items", get(|State(st), Query(q)| editor_obs_param(st, q, "scene", |scene| ObsCommand::ListItems { scene })))
        .route("/obs/filters", get(|State(st), Query(q)| editor_obs_param(st, q, "source", |source| ObsCommand::ListFilters { source })))
        .route("/discord/connect", post(editor_discord_connect))
.route("/obs/setup", post(editor_obs_setup).layer(Extension(obs_appdata)))
        .method_not_allowed_fallback(|| async { StatusCode::NOT_FOUND })
        .route_layer(middleware::from_fn_with_state(state.clone(), editor_guard));
    Router::new()
        .route(
            "/",
            get(|| async {
                ([(header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'")], asset("text/html; charset=utf-8", include_bytes!("../web/index.html")))
            }),
        )
        .route("/app.css", get(|| async { asset("text/css; charset=utf-8", include_bytes!("../web/app.css")) }))
        // The deck compares this with `version` in /api/deck and reloads when they differ (a page open across an update).
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", concat!(include_str!("../web/app.js"), "\nPC_BUILD = '", env!("CARGO_PKG_VERSION"), "';\n").as_bytes()) }))
        .route("/icon.png", get(|State(st): State<Shared>| async move { home_icon(&st, 180) }))
        .route("/app-icons/{name}", get(app_icon_preview))
        .route("/manifest.webmanifest", get(|| async { asset("application/manifest+json", include_bytes!("../web/manifest.webmanifest")) }))
        .route("/icon-192.png", get(|State(st): State<Shared>| async move { home_icon(&st, 192) }))
        .route("/icon-512.png", get(|State(st): State<Shared>| async move { home_icon(&st, 512) }))
        .route("/icons.svg", get(|| async { asset("image/svg+xml", include_bytes!("../web/icons.svg")) }))
        .route("/fonts/{name}", get(font))
        .route("/presets.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/presets.js")) }))
        .route("/player-core.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/player-core.js")) }))
        .route("/grid-core.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/grid-core.js")) }))
        .route("/obs-core.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/obs-core.js")) }))
        .route("/keepawake.mp4", get(keepawake))
        .route("/editor.css", get(|| async { asset("text/css; charset=utf-8", include_bytes!("../web/editor.css")) }))
        .route("/editor.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/editor.js")) }))
        .route("/edit", get(edit_page))
        .nest("/api/editor", editor_api)
        .route("/api/pair", post(pair).layer(DefaultBodyLimit::max(4096)))
        .route("/api/deck", get(get_deck))
        .route("/api/press", post(press).layer(DefaultBodyLimit::max(4096)))
        .route("/api/image/{name}", get(get_image))
        .route("/api/cover/{rev}", get(get_cover))
        .route("/api/app-icon/{rev}", get(get_app_icon))
        .route("/api/live", get(live).layer(Extension(PendingLive::default())))
        .route("/secure.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/secure.js")) }))
        .route("/secure-core.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/secure-core.js")) }))
        .route("/tapamori-ca.crt", get(ca_certificate))
        .route("/api/tls-check", get(tls_check))
        .route("/api/token/rotate", post(rotate_token))
        .layer(middleware::from_fn_with_state(state.clone(), https_gate))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        extract::connect_info::MockConnectInfo,
        http::{Request, Response},
    };
    use http_body_util::BodyExt;
    use serde_json::Value;
    use std::collections::VecDeque;
    use tower::ServiceExt;

    #[derive(Debug, PartialEq)]
    enum SystemCall {
        SetAutostart(bool),
        OpenFile(PathBuf, bool),
        CheckUpdate,
        InstallUpdate(String),
    }

    #[derive(Default)]
    struct FakeSystem {
        autostart: Mutex<bool>,
        autostart_error: Mutex<Option<String>>,
        open_error: Mutex<Option<String>>,
        updates: Mutex<VecDeque<update::Outcome>>,
        install_error: Mutex<Option<String>>,
        calls: Mutex<Vec<SystemCall>>,
        log_path: PathBuf,
    }

    impl System for FakeSystem {
        fn autostart(&self) -> bool {
            *self.autostart.lock().unwrap()
        }

        fn set_autostart(&self, on: bool) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap()
                .push(SystemCall::SetAutostart(on));
            if let Some(error) = self.autostart_error.lock().unwrap().clone() {
                return Err(error);
            }
            *self.autostart.lock().unwrap() = on;
            Ok(())
        }

        fn open_file(&self, path: &Path, notepad_fallback: bool) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap()
                .push(SystemCall::OpenFile(path.to_owned(), notepad_fallback));
            self.open_error.lock().unwrap().clone().map_or(Ok(()), Err)
        }

        fn log_path(&self) -> PathBuf {
            self.log_path.clone()
        }

        fn check_update(&self) -> update::Outcome {
            self.calls.lock().unwrap().push(SystemCall::CheckUpdate);
            self.updates
                .lock()
                .unwrap()
                .pop_front()
                .expect("scripted update result")
        }

        fn install_update(&self, release: &update::Release) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap()
                .push(SystemCall::InstallUpdate(release.name.clone()));
            self.install_error.lock().unwrap().clone().map_or(Ok(()), Err)
        }
    }

    struct RecordingMedia {
        calls: Mutex<Vec<PlayerCmd>>,
        deadlines: Mutex<Vec<Instant>>,
        // None models the worker finding no session.
        outcome: Mutex<Option<Result<(), String>>>,
        runner: Runner,
    }

    impl MediaControl for RecordingMedia {
        fn run(&self, cmd: PlayerCmd, deadline: Instant) -> Result<(), String> {
            self.calls.lock().unwrap().push(cmd);
            self.deadlines.lock().unwrap().push(deadline);
            if let PlayerCmd::AppVolume { level, target } = cmd {
                return (self.runner)(&Action::AppVolume { level, target });
            }
            let outcome = self.outcome.lock().unwrap().clone();
            match outcome {
                Some(result) => result,
                None => crate::audio::run_without_media_session(cmd, |action| (self.runner)(action)),
            }
        }
    }

    struct Fx {
        app: Router,
        state: Arc<AppState>,
        calls: Arc<Mutex<Vec<Action>>>,
        media_control: Arc<RecordingMedia>,
        cfg: PathBuf,
        discord: Arc<crate::discord::FakeDiscord>,
        mic: Arc<crate::mic::FakeMic>,
        output: Arc<crate::output::FakeOutput>,
        mixer: Arc<crate::mixer::FakeMixer>,
        live_tx: tokio::sync::watch::Sender<crate::audio::LiveState>,
        // Keeps `send` working before any socket subscribes.
        _live_rx: tokio::sync::watch::Receiver<crate::audio::LiveState>,
        obs: obs::TestObs,
        rpc: crate::discord_rpc::TestDiscord,
        system: Arc<FakeSystem>,
        /// Every hold key press (`true`) and release (`false`).
        keys: Arc<Mutex<Vec<(Vec<u16>, bool)>>>,
        /// The results of the next key calls, in order; `Ok` once empty.
        key_outcomes: Arc<Mutex<VecDeque<Result<(), String>>>>,
        /// Runs once, inside the next key call.
        key_hook: Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>,
    }

    fn fx_with(toml: &str, deck: Deck) -> Fx {
        fx_runner(toml, deck, Arc::new(|_| Ok(())))
    }

    /// `calls` records every action; `outcome` then decides its result.
    fn fx_runner(toml: &str, deck: Deck, outcome: Runner) -> Fx {
        let dir = std::env::temp_dir().join(format!("tapamori-srv-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("tapamori.toml");
        std::fs::write(&cfg, toml).unwrap();
        let (pairing, _) = Pairing::load_or_create(&dir.join("state.json")).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let keys = Arc::new(Mutex::new(Vec::new()));
        let key_outcomes = Arc::new(Mutex::new(VecDeque::new()));
        let key_hook: Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>> = Arc::default();
        let rec = calls.clone();
        let runner: Runner = Arc::new(move |a| {
            rec.lock().unwrap().push(a.clone());
            outcome(a)
        });
        let media_control = Arc::new(RecordingMedia {
            calls: Mutex::new(Vec::new()),
            deadlines: Mutex::new(Vec::new()),
            outcome: Mutex::new(Some(Ok(()))),
            runner: runner.clone(),
        });
        let (live_tx, live_rx) = tokio::sync::watch::channel(crate::audio::LiveState::default());
        let (obs, test_obs) = obs::test_handle();
        let (discord_rpc, test_rpc) = crate::discord_rpc::test_handle();
        let discord = Arc::new(crate::discord::FakeDiscord(Mutex::new(Some(false))));
        let mic = Arc::new(crate::mic::FakeMic(Mutex::new(vec![false, false])));
        let output = Arc::new(crate::output::FakeOutput::new(&["B", "A"]));
        let mixer = Arc::new(crate::mixer::FakeMixer::default());
        let system = Arc::new(FakeSystem {
            log_path: dir.join("fake.log"),
            ..Default::default()
        });
        let state = Arc::new(AppState {
            config_path: cfg.clone(),
            // `port = 0` lets the OS pick; model that with a fixed bound port.
            port: if deck.port == 0 { 54321 } else { deck.port },
            config_port: deck.port,
            deck: Mutex::new(deck),
            pairing: Mutex::new(pairing),
            runner,
            media_control: media_control.clone(),
            last_error: Mutex::new(None),
            live: live_tx.clone(),
            editor_secret: Mutex::new(crate::pairing::random_hex()),
            images_dir: dir.join("images"),
            obs,
            discord_rpc,
            discord_connect: Default::default(),
            macro_lock: Default::default(),
            wants: Default::default(),
            discord: discord.clone(),
            mic: mic.clone(),
            output: output.clone(),
            mixer: mixer.clone(),
            system: system.clone(),
            https: tokio::sync::watch::channel(false).0,
            icon: tokio::sync::watch::channel(AppIcon::default()).0,
            certs: Default::default(),
            https_error: Default::default(),
            keys: {
                let (keys, outcomes, hook) = (keys.clone(), key_outcomes.clone(), key_hook.clone());
                Arc::new(move |vks: &[u16], down: bool| {
                    keys.lock().unwrap().push((vks.to_vec(), down));
                    if let Some(hook) = hook.lock().unwrap().take() {
                        hook();
                    }
                    outcomes.lock().unwrap().pop_front().unwrap_or(Ok(()))
                })
            },
            held: Default::default(),
            pending_release: Default::default(),
            quitting: Default::default(),
            skip_same_user: true.into(),
        });
        sync_integrations(&state, &state.deck.lock().unwrap());
        let app =
            router(state.clone()).layer(MockConnectInfo(plain(LOCAL)));
        Fx {
            app,
            state,
            calls,
            media_control,
            cfg,
            discord,
            mic,
            output,
            mixer,
            live_tx,
            _live_rx: live_rx,
            obs: test_obs,
            rpc: test_rpc,
            system,
            keys,
            key_outcomes,
            key_hook,
        }
    }

    fn fx() -> Fx {
        fx_with(config::DEFAULT_TOML, config::parse(config::DEFAULT_TOML).unwrap())
    }

    async fn call(f: &Fx, method: &str, uri: &str, token: Option<&str>, body: Option<&str>) -> (StatusCode, Value, Response<Body>) {
        call_with_revision(f, method, uri, token, body, None).await
    }

    async fn call_with_revision(
        f: &Fx,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Option<&str>,
        rev: Option<&str>,
    ) -> (StatusCode, Value, Response<Body>) {
        let mut b = Request::builder().method(method).uri(uri);
        if let Some(rev) = rev {
            b = b.header("x-deck-rev", rev);
        }
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        if body.is_some() {
            b = b.header("content-type", "application/json");
        }
        let res = f.app.clone().oneshot(b.body(Body::from(body.unwrap_or("").to_string())).unwrap()).await.unwrap();
        let status = res.status();
        let (parts, body) = res.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v, Response::from_parts(parts, Body::empty()))
    }

    async fn deck_rev(f: &Fx, token: &str) -> String {
        let (status, deck, _) = call(f, "GET", "/api/deck", Some(token), None).await;
        assert_eq!(status, StatusCode::OK);
        deck["rev"].as_str().expect("deck revision").to_owned()
    }

    async fn press_with_revision(
        f: &Fx,
        token: Option<&str>,
        body: &str,
        rev: &str,
    ) -> (StatusCode, Value, Response<Body>) {
        call_with_revision(f, "POST", "/api/press", token, Some(body), Some(rev)).await
    }

    async fn pair(f: &Fx) -> String {
        let code = f.state.pairing.lock().unwrap().code().to_string();
        let (s, v, _) = call(f, "POST", "/api/pair", None, Some(&json!({ "code": code }).to_string())).await;
        assert_eq!(s, StatusCode::OK);
        v["token"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn deck_json_has_cells() {
        let src = "columns=5\n[[page]]\nname='Main'\ncolumns=3\n\
            [[page.button]]\nlabel='Auto'\naction='mute'\n\
            [[page.button]]\nlabel='Pinned'\naction='mute'\nrow=1\ncol=1\nsize='2x2'\n\
            [[page]]\nname='Music'\n[[page.button]]\nlabel='Player'\naction='player'\n";
        let f = fx_with(src, config::parse(src).unwrap());
        let token = pair(&f).await;
        let (status, deck, _) = call(&f, "GET", "/api/deck", Some(&token), None).await;
        assert_eq!(status, StatusCode::OK);
        let editor = get_config(&f).await;
        for (p, b, id, row, col, w, h) in [
            (0usize, 0usize, 0, 1, 3, 1, 1),
            (0, 1, 1, 1, 1, 2, 2),
            (1, 0, 2, 1, 1, 5, 2),
        ] {
            let button = &deck["pages"][p]["buttons"][b];
            assert_eq!(button["id"], id);
            let cell = json!({"row": row, "col": col, "w": w, "h": h});
            for field in ["row", "col", "w", "h"] {
                assert_eq!(button[field], cell[field]);
            }
            assert_eq!(editor["config"]["pages"][p]["buttons"][b]["cell"], cell);
        }
        let buttons = &editor["config"]["pages"][0]["buttons"];
        assert!(buttons[0].get("row").is_none());
        assert_eq!(buttons[1]["row"], 1);
        assert_eq!(buttons[1]["size"], "2x2");
        // A page with a pinned key keeps its empty columns on the deck; a page that only flows trims them as in v0.12.
        assert_eq!((&deck["pages"][0]["free"], &deck["pages"][1]["free"]), (&json!(true), &json!(false)));
    }

    #[tokio::test]
    async fn editor_put_resolves_grid_and_ignores_cell() {
        let f = fx_with(PLAIN_TOML, config::parse(PLAIN_TOML).unwrap());
        let loaded = get_config(&f).await;
        let mut config = loaded["config"].clone();
        let button = &mut config["pages"][0]["buttons"][0];
        button["row"] = json!(2);
        button["col"] = json!(1);
        button["size"] = json!("fullx2");
        button["cell"] = json!("stale preview");
        let (status, saved) = put_config(&f, &loaded["rev"], &config).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let after = get_config(&f).await;
        let button = &after["config"]["pages"][0]["buttons"][0];
        let columns = after["config"]["columns"].as_u64().unwrap();
        assert_eq!(button["cell"], json!({"row": 2, "col": 1, "w": columns, "h": 2}));
        assert_eq!(button["size"], "fullx2");
        let written = std::fs::read_to_string(&f.cfg).unwrap();
        assert!(!written.contains("cell"), "{written}");

        config["pages"][0]["buttons"][0]["col"] = json!(2);
        let (status, rejected) = put_config(&f, &saved["rev"], &config).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
        assert!(rejected["error"].as_str().unwrap().contains(button["label"].as_str().unwrap()));
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), written);
    }

    #[tokio::test]
    async fn v012_file_saves_byte_equal_with_layout() {
        let legacy = config::parse_edit(config::DEFAULT_TOML).unwrap();
        let canonical = config::to_toml(&legacy).unwrap();
        let f = fx_with(&canonical, config::parse(&canonical).unwrap());
        let loaded = get_config(&f).await;
        let (status, saved) = put_config(&f, &loaded["rev"], &loaded["config"]).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["rev"], loaded["rev"]);
        assert_eq!(std::fs::read(&f.cfg).unwrap(), canonical.as_bytes());
        assert_eq!(std::fs::read(bak(&f)).unwrap(), canonical.as_bytes());
    }

    #[tokio::test]
    async fn deck_without_token_is_401() {
        let f = fx();
        let (s, v, _) = call(&f, "GET", "/api/deck", None, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert_eq!(v["error"], "Not paired");
        let (s, _, _) = call(&f, "GET", "/api/deck", Some("bogus"), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn malformed_authorization_is_401() {
        let f = fx();
        for h in ["", "Bearer", "Bearer ", "Basic abc", "bearer abc", "Bearer ABCDEF"] {
            for (m, u, b) in [("GET", "/api/deck", ""), ("POST", "/api/press", r#"{"id":0}"#)] {
                let req = Request::builder().method(m).uri(u).header("authorization", h).header("content-type", "application/json").body(Body::from(b)).unwrap();
                let res = f.app.clone().oneshot(req).await.unwrap();
                assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{m} {u} {h:?}");
            }
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failing_runner_gives_500_with_message() {
        let mut f = fx();
        let runner: Runner = Arc::new(|_| Err("boom".to_string()));
        let st = Arc::new(AppState {
            config_path: f.cfg.clone(),
            deck: Mutex::new(config::parse(config::DEFAULT_TOML).unwrap()),
            pairing: Mutex::new(Pairing::load_or_create(&f.cfg.with_file_name("s2.json")).unwrap().0),
            runner,
            media_control: f.media_control.clone(),
            last_error: Mutex::new(None),
            port: 7878,
            config_port: 7878,
            live: tokio::sync::watch::channel(crate::audio::LiveState::default()).0,
            editor_secret: Mutex::new(crate::pairing::random_hex()),
            images_dir: f.cfg.with_file_name("images"),
            obs: f.state.obs.clone(),
            discord_rpc: f.state.discord_rpc.clone(),
            discord_connect: Default::default(),
            macro_lock: Default::default(),
            wants: Default::default(),
            discord: f.state.discord.clone(),
            mic: f.state.mic.clone(),
            output: f.state.output.clone(),
            mixer: f.state.mixer.clone(),
            system: f.system.clone(),
            https: tokio::sync::watch::channel(false).0,
            icon: tokio::sync::watch::channel(AppIcon::default()).0,
            certs: Default::default(),
            https_error: Default::default(),
            keys: Arc::new(|_: &[u16], _: bool| Ok(())),
            held: Default::default(),
            pending_release: Default::default(),
            quitting: Default::default(),
            skip_same_user: true.into(),
        });
        f.app = router(st.clone()).layer(MockConnectInfo(plain(LOCAL)));
        f.state = st;
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (s, v, _) = press_with_revision(&f, Some(&t), r#"{"id":0}"#, &rev).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(v["error"], "boom");
    }

    #[tokio::test]
    async fn malformed_body_without_token_is_401() {
        let f = fx();
        for t in [None, Some("bogus")] {
            for body in ["not json", r#"{"id":"x"}"#, ""] {
                let (s, v, _) = call(&f, "POST", "/api/press", t, Some(body)).await;
                assert_eq!(s, StatusCode::UNAUTHORIZED, "{body}");
                assert_eq!(v["error"], "Not paired");
            }
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn press_without_token_is_401_and_runs_nothing() {
        let f = fx();
        let (s, _, _) = call(&f, "POST", "/api/press", None, Some(r#"{"id":0}"#)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pair_then_deck_and_press() {
        let f = fx();
        let t = pair(&f).await;
        let (s, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(all_buttons(&v).len(), 18);
        assert_eq!(v["pages"][0]["buttons"][0]["id"], 0);
        assert!(v["error"].is_null());
        assert!(v.get("columns").is_none() && v.get("buttons").is_none());
        assert!(!v.to_string().contains("action"));
        let rev = v["rev"].as_str().expect("deck revision");
        assert_eq!(rev.len(), 16);
        assert!(rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        let (s, v, _) = press_with_revision(&f, Some(&t), r#"{"id":0}"#, rev).await;
        assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(true)));
        let calls = f.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(matches!(&calls[0], Action::Launch { target, .. } if target == "explorer.exe"));
    }

    fn all_buttons(deck: &Value) -> Vec<Value> {
        deck["pages"].as_array().unwrap().iter().flat_map(|p| p["buttons"].as_array().unwrap().clone()).collect()
    }

    #[tokio::test]
    async fn deck_lists_pages_with_flat_ids() {
        let f = fx();
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(v["pages"][0]["name"], "Main");
        assert_eq!(v["pages"][1]["name"], "Media");
        assert_eq!(v["pages"][1]["columns"], 4);
        let buttons = all_buttons(&v);
        let ids: Vec<_> = buttons.iter().map(|b| b["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, (0..18).collect::<Vec<_>>());
        let media = buttons.iter().find(|b| b["label"] == "Media").unwrap();
        assert_eq!((&media["kind"], &media["page"]), (&json!("page"), &json!(1)));
        for b in buttons.iter().filter(|b| b["kind"] != "page") {
            assert!(b.get("page").is_none(), "{b}");
        }
    }

    const OBS_TOML: &str = "[[page]]\nname='Main'\n[[page.button]]\nlabel='Mute'\nicon='M'\naction='mute'\n[[page]]\nname='Streaming'\napps=['obs64.exe']\n";

    fn fx_obs() -> Fx {
        fx_with(OBS_TOML, config::parse(OBS_TOML).unwrap())
    }

    #[tokio::test]
    async fn deck_never_sends_apps() {
        let f = fx_obs();
        let t = pair(&f).await;
        let (s, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["pages"][1]["name"], "Streaming");
        let body = v.to_string();
        assert!(!body.contains("obs64") && !body.contains("apps"), "{body}");
    }

    #[tokio::test]
    async fn rev_covers_apps() {
        let f = fx_obs();
        let t = pair(&f).await;
        let old = deck_rev(&f, &t).await;
        std::fs::write(&f.cfg, OBS_TOML.replace("obs64.exe", "vlc.exe")).unwrap();
        assert_ne!(deck_rev(&f, &t).await, old);
        let (s, v, _) = press_with_revision(&f, Some(&t), r#"{"id":0}"#, &old).await;
        assert_eq!((s, v), (StatusCode::CONFLICT, json!({ "error": "Deck changed" })));
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn press_page_button_is_400_and_runs_nothing() {
        let f = fx();
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let id = button_id(&f, &Action::Page { page: 1 });
        let (s, v, _) = press_with_revision(&f, Some(&t), &json!({ "id": id }).to_string(), &rev).await;
        assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({ "error": "page buttons are handled by the client" })));
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn deck_reports_kind() {
        let f = fx();
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let buttons = all_buttons(&v);
        let kind = |label: &str| buttons.iter().find(|b| b["label"] == label).unwrap()["kind"].clone();
        assert_eq!(kind("Mute"), json!("mute"));
        assert_eq!(kind("Play/Pause"), json!("play_pause"));
        assert_eq!(kind("Volume up"), json!("volume_up"));
        assert_eq!(kind("Volume down"), json!("volume_down"));
        assert_eq!(kind("Volume"), json!("volume"));
        assert_eq!(kind("Explorer"), Value::Null);
        assert_eq!(kind("Next"), Value::Null);
        assert_eq!(buttons.last().unwrap()["kind"], "volume");
    }

    #[tokio::test]
    async fn press_with_stale_revision_rejects_an_action_only_change() {
        let f = fx();
        let t = pair(&f).await;
        let (_, before, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let changed = config::DEFAULT_TOML.replace("explorer.exe", "notepad.exe");
        std::fs::write(&f.cfg, changed).unwrap();
        let (_, after, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(before["pages"], after["pages"]);
        let stale_rev = before["rev"].as_str().expect("deck revision");
        assert_ne!(before["rev"], after["rev"]);

        let (s, v, _) = press_with_revision(&f, Some(&t), r#"{"id":0}"#, stale_rev).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(v, json!({ "error": "Deck changed" }));
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn press_without_revision_is_409() {
        let f = fx();
        let t = pair(&f).await;
        let (s, v, _) = call(&f, "POST", "/api/press", Some(&t), Some(r#"{"id":0}"#)).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(v, json!({ "error": "Deck changed" }));
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn press_checks_auth_and_body_before_revision() {
        let f = fx();
        let t = pair(&f).await;
        let stale_rev = "0000000000000000";
        for body in [r#"{"id":0}"#, "not json"] {
            let (s, v, _) = press_with_revision(&f, None, body, stale_rev).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            assert_eq!(v, json!({ "error": "Not paired" }));
        }
        let (s, _, _) = press_with_revision(&f, Some(&t), "not json", stale_rev).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wrong_code_is_401_and_lockout_is_429() {
        let f = fx();
        for _ in 0..5 {
            let (s, v, _) = call(&f, "POST", "/api/pair", None, Some(r#"{"code":"xxxxxx"}"#)).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            assert_eq!(v["error"], "Wrong code");
        }
        let (s, v, _) = call(&f, "POST", "/api/pair", None, Some(r#"{"code":"xxxxxx"}"#)).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(v["error"], "Too many attempts");
        assert!(v["retry_after"].as_u64().unwrap() > 0);
    }

    #[tokio::test]
    async fn pair_body_that_never_ends_is_408() {
        let f = fx();
        let chunks = futures_util::stream::once(async { Ok::<_, std::io::Error>(Bytes::from_static(b"{\"code\":")) })
            .chain(futures_util::stream::pending());
        let req = Request::post("/api/pair").header("content-type", "application/json").body(Body::from_stream(chunks)).unwrap();
        let res = tokio::time::timeout(Duration::from_secs(3), f.app.clone().oneshot(req)).await.expect("no answer in time").unwrap();
        assert_eq!(res.status(), StatusCode::REQUEST_TIMEOUT);
    }

    #[tokio::test]
    async fn pair_save_failure_is_500_and_can_be_retried() {
        let f = fx();
        let token = pair(&f).await;
        let state_path = f.cfg.with_file_name("state.json");
        let saved = std::fs::read(&state_path).unwrap();
        let blocked = state_path.with_extension("json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        let io_error = std::fs::File::create(&blocked).unwrap_err();
        let code = f.state.pairing.lock().unwrap().code().to_owned();
        let body = json!({ "code": code }).to_string();
        let (s, v, _) = call(&f, "POST", "/api/pair", None, Some(&body)).await;
        std::fs::remove_dir(&blocked).unwrap();
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            v,
            json!({ "error": format!("Could not save pairing: {io_error}") })
        );
        assert_eq!(std::fs::read(&state_path).unwrap(), saved);
        assert!(f.state.pairing.lock().unwrap().is_valid(&token));

        let new_token = pair(&f).await;
        let persisted = std::fs::read(&state_path).unwrap();
        let persisted: crate::pairing::State = serde_json::from_slice(&persisted).unwrap();
        assert_eq!(persisted.tokens, [token, new_token]);
    }

    const RENAME_TOML: &str = "[obs]\n[[button]]\nlabel='Scene'\naction='obs_scene'\ntarget='Game'\n";

    const OBS_URL: &str = "ws://127.0.0.1:4455";

    #[tokio::test]
    async fn obs_rename_from_another_connection_writes_nothing() {
        let f = fx_with(RENAME_TOML, config::parse(RENAME_TOML).unwrap());
        apply_obs_rename(&f.state, "ws://other:4455", &scene_rename());
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), RENAME_TOML);
        assert!(!f.cfg.with_extension("toml.bak").exists());
    }

    fn scene_rename() -> obs::ObsRename {
        obs::ObsRename::Scene { old: "Game".into(), new: "Play".into() }
    }

    #[tokio::test]
    async fn obs_rename_rewrites_the_toml_and_reloads() {
        let f = fx_with(RENAME_TOML, config::parse(RENAME_TOML).unwrap());
        apply_obs_rename(&f.state, OBS_URL, &scene_rename());
        let saved = config::parse(&std::fs::read_to_string(&f.cfg).unwrap()).unwrap();
        let play = Action::ObsScene { scene: "Play".into() };
        assert_eq!(saved.pages[0].buttons[0].action, play);
        assert_eq!(f.state.deck.lock().unwrap().pages[0].buttons[0].action, play);
        assert_eq!(std::fs::read_to_string(f.cfg.with_extension("toml.bak")).unwrap(), RENAME_TOML);
    }

    #[tokio::test]
    async fn obs_rename_without_a_match_writes_nothing() {
        let f = fx_with(RENAME_TOML, config::parse(RENAME_TOML).unwrap());
        let mtime = || std::fs::metadata(&f.cfg).unwrap().modified().unwrap();
        let before = mtime();
        apply_obs_rename(&f.state, OBS_URL, &obs::ObsRename::Scene { old: "Other".into(), new: "Play".into() });
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), RENAME_TOML);
        assert_eq!(mtime(), before);
        assert!(!f.cfg.with_extension("toml.bak").exists());
    }

    #[tokio::test]
    async fn obs_rename_skips_a_broken_toml() {
        let f = fx_with(RENAME_TOML, config::parse(RENAME_TOML).unwrap());
        std::fs::write(&f.cfg, "columns = \n").unwrap();
        apply_obs_rename(&f.state, OBS_URL, &scene_rename());
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), "columns = \n");
        let game = Action::ObsScene { scene: "Game".into() };
        assert_eq!(f.state.deck.lock().unwrap().pages[0].buttons[0].action, game);
    }

    #[tokio::test]
    async fn broken_toml_keeps_last_valid_deck() {
        let f = fx();
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(all_buttons(&v).len(), 18);
        let rev = v["rev"].as_str().expect("deck revision");
        std::fs::write(&f.cfg, "columns = \n").unwrap();
        let (s, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(all_buttons(&v).len(), 18);
        assert!(v["error"].as_str().unwrap().starts_with("line "));
        assert_eq!(v["rev"], rev);
        let (s, _, _) = press_with_revision(&f, Some(&t), r#"{"id":0}"#, rev).await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn broken_toml_at_start_gives_empty_deck() {
        let f = fx_with("columns = \n", Deck::empty());
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(all_buttons(&v).len(), 0);
        assert!(v["error"].as_str().unwrap().starts_with("line "));
        assert_eq!(v["rev"], deck_revision(&Deck::empty(), &f.state.images_dir));
    }

    #[tokio::test]
    async fn press_unknown_id_is_404() {
        let f = fx();
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (s, v, _) = press_with_revision(&f, Some(&t), r#"{"id":99}"#, &rev).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(v["error"], "Unknown button");
        for body in [r#"{"id":-1}"#, r#"{"id":"x"}"#] {
            let (s, _, _) = press_with_revision(&f, Some(&t), body, &rev).await;
            assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn new_code_invalidates_token() {
        let f = fx();
        let t = pair(&f).await;
        f.state.pairing.lock().unwrap().new_code().unwrap();
        let (s, _, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    fn button_id(f: &Fx, action: &Action) -> usize {
        f.state.deck.lock().unwrap().buttons().position(|b| &b.action == action).unwrap()
    }

    #[tokio::test]
    async fn press_volume_with_value_runs_runner_with_level() {
        let f = fx();
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let id = button_id(&f, &Action::Volume { level: None });
        let (s, v, _) = press_with_revision(&f, Some(&t), &json!({ "id": id, "value": 42 }).to_string(), &rev).await;
        assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(true)));
        assert_eq!(*f.calls.lock().unwrap(), [Action::Volume { level: Some(42) }]);
    }

    #[tokio::test]
    async fn press_value_rules_give_400() {
        let f = fx();
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let volume = button_id(&f, &Action::Volume { level: None });
        let mute = button_id(&f, &Action::Mute);
        let bodies = [
            json!({ "id": volume }),
            json!({ "id": volume, "value": 101 }),
            json!({ "id": volume, "value": -1 }),
            json!({ "id": volume, "value": 4.5 }),
            json!({ "id": volume, "value": "42" }),
            json!({ "id": volume, "value": null }),
            json!({ "id": mute, "value": 42 }),
            json!({ "id": mute, "value": null }),
        ];
        for body in bodies {
            let (s, v, _) = press_with_revision(&f, Some(&t), &body.to_string(), &rev).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
            assert!(v["error"].is_string(), "{body}");
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn connect_page_is_gone() {
        let f = fx();
        let req = editor_req(&f, "GET", "/connect", None);
        let (status, _, _, body) = send(&f, LOCAL, req).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.is_empty());
    }

    #[test]
    fn connect_info_has_qr_urls_and_code() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let urls = ["http://192.168.2.112:7878".to_owned(), "http://10.0.0.5:7878".to_owned()];
        let info = connect_info(&urls, false, "482913");
        assert_eq!(info["code"], "482913");
        assert_eq!(info["urls"], json!(urls));
        assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
        let qr = info["qr"].as_str().unwrap();
        let svg = STANDARD.decode(qr.strip_prefix("data:image/svg+xml;base64,").expect(qr)).unwrap();
        assert!(svg.starts_with(b"<svg"));
        // With HTTPS the list shows the secure addresses; the QR code keeps http, which leads to the setup page.
        let secure = connect_info(&urls, true, "482913");
        assert_eq!(secure["urls"], json!(["https://192.168.2.112:7878", "https://10.0.0.5:7878"]));
        assert_eq!(secure["qr"], info["qr"]);
    }

    #[test]
    fn connect_info_without_network() {
        let info = connect_info(&[], false, "482913");
        assert_eq!(info["urls"], json!([]));
        assert_eq!(info["qr"], Value::Null);
        assert_eq!(info["code"], "482913");
    }

    #[tokio::test]
    async fn connect_api_requires_editor_checks() {
        let f = fx();
        let port = f.state.port;
        let uri = "/api/editor/connect";
        let code = f.state.pairing.lock().unwrap().code().to_owned();
        let secret = f.state.editor_secret();
        let flipped = format!("{}{}", &secret[..63], if secret.ends_with('0') { '1' } else { '0' });
        let with = |name: &str, value: &str| {
            let mut r = editor_req(&f, "GET", uri, None);
            r.headers_mut().insert(axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(), value.parse().unwrap());
            r
        };
        let mut no_secret = editor_req(&f, "GET", uri, None);
        no_secret.headers_mut().remove("x-tapamori-editor");
        let cases = [
            ("no secret", LOCAL, no_secret),
            ("wrong secret", LOCAL, with("x-tapamori-editor", &flipped)),
            ("remote peer", REMOTE, editor_req(&f, "GET", uri, None)),
            ("foreign host", LOCAL, with("host", &format!("evil.com:{port}"))),
            ("options", LOCAL, editor_req(&f, "OPTIONS", uri, None)),
        ];
        for (name, peer, req) in cases {
            let (s, _, _, body) = send(&f, peer, req).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{name}");
            assert!(body.is_empty(), "{name}");
        }
        let (s, v, h, _) = send(&f, LOCAL, editor_req(&f, "GET", uri, None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h["cache-control"], "no-store");
        assert_eq!(v["code"], code);
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        assert!(v["urls"].is_array());
    }

    #[tokio::test]
    async fn serves_index_and_assets() {
        let f = fx();
        let (s, _, r) = call(&f, "GET", "/", None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/html"));
        assert_eq!(r.headers()["cache-control"], "no-cache");
        // A framed deck could be clickjacked into pressing keys with the stored token.
        assert_eq!(r.headers()["content-security-policy"], "frame-ancestors 'none'");
        let (s, _, r) = call(&f, "GET", "/app.css", None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/css"));
        let (_, _, r) = call(&f, "GET", "/icon.png", None, None).await;
        assert_eq!(r.headers()["content-type"], "image/png");
        let (_, _, r) = call(&f, "GET", "/app.js", None, None).await;
        assert!(r.headers()["content-type"].to_str().unwrap().contains("javascript"));
        let (_, _, _, body) = send(&f, LOCAL, lan_get("/app.js")).await;
        assert!(body.ends_with(&format!("\nPC_BUILD = '{}';\n", env!("CARGO_PKG_VERSION"))), "app.js carries the version the deck compares");
        let (s, _, r) = call(&f, "GET", "/editor.js", None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(r.headers()["content-type"].to_str().unwrap().contains("javascript"));
        let (s, _, r) = call(&f, "GET", "/editor.css", None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/css"));
        let (_, _, body) = get_raw(&f, "/", None).await;
        let html = String::from_utf8(body).unwrap();
        assert!(html.contains(r#"<link rel="manifest" href="/manifest.webmanifest">"#));
        assert!(html.contains("apple-touch-icon"));
    }

    async fn get_raw(f: &Fx, uri: &str, range: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut b = Request::builder().uri(uri);
        if let Some(r) = range {
            b = b.header("range", r);
        }
        let res = f.app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
        let (parts, body) = res.into_parts();
        (parts.status, parts.headers, body.collect().await.unwrap().to_bytes().to_vec())
    }

    #[tokio::test]
    async fn serves_manifest_without_token() {
        let f = fx();
        let (s, h, body) = get_raw(&f, "/manifest.webmanifest", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h["content-type"], "application/manifest+json");
        let want = json!({ "name": "Tapamori", "short_name": "Tapamori", "start_url": "/", "scope": "/",
            "display": "standalone", "background_color": "#0b0c0e", "theme_color": "#0b0c0e",
            "icons": [ { "src": "/icon-192.png", "sizes": "192x192", "type": "image/png", "purpose": "any" },
                       { "src": "/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any" } ] });
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), want);
    }

    const HOME_ICONS: [(&str, u32); 3] = [("/icon.png", 180), ("/icon-192.png", 192), ("/icon-512.png", 512)];

    async fn assert_home_icons(f: &Fx, icon: AppIcon) {
        for (uri, size) in HOME_ICONS {
            let (s, h, body) = get_raw(f, uri, None).await;
            assert_eq!(s, StatusCode::OK, "{uri}");
            assert_eq!(h["content-type"], "image/png", "{uri}");
            assert_eq!(h["cache-control"], "no-cache", "{uri}");
            assert_eq!(body, tile_png(icon, size), "{uri}");
        }
    }

    #[tokio::test]
    async fn home_screen_icons_follow_the_deck() {
        let f = fx();
        assert_home_icons(&f, AppIcon::Gate).await;
        let loaded = get_config(&f).await;
        let mut config = loaded["config"].clone();
        config["icon"] = json!("tap");
        let (status, saved) = put_config(&f, &loaded["rev"], &config).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_home_icons(&f, AppIcon::Tap).await;
    }

    #[tokio::test]
    async fn app_icon_previews() {
        let f = fx();
        for icon in AppIcon::ALL {
            let (s, h, body) = get_raw(&f, &format!("/app-icons/{}.png", icon.as_str()), None).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(h["content-type"], "image/png");
            assert_eq!(h["cache-control"], "no-cache");
            assert_eq!(body, tile_png(icon, 180));
        }
        for uri in ["/app-icons/pink.png", "/app-icons/leaf", "/app-icons/.png"] {
            assert_eq!(get_raw(&f, uri, None).await.0, StatusCode::NOT_FOUND, "{uri}");
        }
    }

    #[tokio::test]
    async fn fonts_are_served_and_others_are_not() {
        let f = fx();
        // Every font the stylesheets name is served.
        let css = [include_str!("../web/app.css"), include_str!("../web/editor.css")].concat();
        let named: Vec<&str> = css.split("url(\"/fonts/").skip(1).map(|s| &s[..s.find('"').unwrap()]).collect();
        assert!(named.len() >= 6);
        for name in named {
            let (s, h, body) = get_raw(&f, &format!("/fonts/{name}"), None).await;
            assert_eq!(s, StatusCode::OK, "{name}");
            assert_eq!(h["content-type"], "font/woff2");
            assert_eq!(&body[..4], b"wOF2", "{name}");
        }
        for uri in ["/fonts/arial.woff2", "/fonts/../app.css", "/fonts/"] {
            assert_ne!(get_raw(&f, uri, None).await.0, StatusCode::OK, "{uri}");
        }
    }

    #[tokio::test]
    async fn save_publishes_the_icon() {
        let f = fx();
        let mut rx = f.state.icon.subscribe();
        let loaded = get_config(&f).await;
        let mut config = loaded["config"].clone();
        config["icon"] = json!("tap");
        let (status, saved) = put_config(&f, &loaded["rev"], &config).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert!(rx.has_changed().unwrap());
        assert_eq!(*rx.borrow_and_update(), AppIcon::Tap);
    }

    #[tokio::test]
    async fn bad_icon_reload_keeps_the_icon() {
        let f = fx();
        let t = pair(&f).await;
        std::fs::write(&f.cfg, format!("icon = 'tap'\n{}", config::DEFAULT_TOML)).unwrap();
        call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(*f.state.icon.borrow(), AppIcon::Tap);
        std::fs::write(&f.cfg, format!("icon = 'pink'\n{}", config::DEFAULT_TOML)).unwrap();
        let (s, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(v["error"].as_str().unwrap().contains("`icon` must be one of"), "{v}");
        assert_eq!(*f.state.icon.borrow(), AppIcon::Tap);
        assert_home_icons(&f, AppIcon::Tap).await;
    }

    #[tokio::test]
    async fn keepawake_video_is_tiny_mp4() {
        let v = include_bytes!("../web/keepawake.mp4");
        assert!(v.len() < 10_240);
        assert_eq!(&v[4..8], b"ftyp");
    }

    #[tokio::test]
    async fn keepawake_answers_ranges() {
        let f = fx();
        let all = include_bytes!("../web/keepawake.mp4");
        let len = all.len();
        let (s, h, body) = get_raw(&f, "/keepawake.mp4", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h["accept-ranges"], "bytes");
        assert_eq!(h["content-type"], "video/mp4");
        assert_eq!(h["cache-control"], "no-cache");
        assert_eq!(body, all);

        let (s, h, body) = get_raw(&f, "/keepawake.mp4", Some("bytes=0-1")).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        assert_eq!(h["content-range"], format!("bytes 0-1/{len}").as_str());
        assert_eq!(h["accept-ranges"], "bytes");
        assert_eq!(body, &all[..2]);

        let (s, _, body) = get_raw(&f, "/keepawake.mp4", Some("bytes=2-")).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        assert_eq!(body, &all[2..]);

        let (s, h, body) = get_raw(&f, "/keepawake.mp4", Some("bytes=0-99999")).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        assert_eq!(h["content-range"], format!("bytes 0-{}/{len}", len - 1).as_str());
        assert_eq!(body, all);

        let (s, h, _) = get_raw(&f, "/keepawake.mp4", Some(&format!("bytes={len}-"))).await;
        assert_eq!(s, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(h["content-range"], format!("bytes */{len}").as_str());

        for r in ["bytes=0-1,4-5", "items=0-1", "bytes=-4", "bytes=5-2"] {
            let (s, _, body) = get_raw(&f, "/keepawake.mp4", Some(r)).await;
            assert_eq!(s, StatusCode::OK, "{r}");
            assert_eq!(body, all, "{r}");
        }
    }

    const LOCAL: [u8; 4] = [127, 0, 0, 1];
    const REMOTE: [u8; 4] = [192, 168, 1, 5];

    /// A request as the editor page sends it: loopback `Host` and the secret. Tests remove or change headers.
    fn editor_req(f: &Fx, method: &str, uri: &str, body: Option<&str>) -> Request<Body> {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", format!("127.0.0.1:{}", f.state.port))
            .header("x-tapamori-editor", f.state.editor_secret());
        if body.is_some() {
            b = b.header("content-type", "application/json");
        }
        b.body(Body::from(body.unwrap_or("").to_owned())).unwrap()
    }

    fn token_req(f: &Fx, method: &str, uri: &str, token: &str) -> Request<Body> {
        let mut req = editor_req(f, method, uri, None);
        req.headers_mut().insert("x-tapamori-editor", token.parse().unwrap());
        req
    }

    fn editor_token(f: &Fx) -> String {
        f.state.pairing.lock().unwrap().editor_token().to_string()
    }

    #[tokio::test]
    async fn editor_refuses_a_peer_that_is_not_this_windows_user() {
        let f = fx();
        let peer = Peer { addr: SocketAddr::from((LOCAL, 1)), tls: false };
        let (status, _, _) = send_peer(&f, peer, editor_req(&f, "GET", "/api/editor/config", None)).await;
        assert_eq!(status, StatusCode::OK, "control: the fixture skips the check for fake peers");
        f.state.skip_same_user.store(false, Ordering::Relaxed);
        let (status, _, body) = send_peer(&f, peer, editor_req(&f, "GET", "/api/editor/config", None)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "no TCP row for 127.0.0.1:1, so the same-user check refuses");
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn editor_token_header_is_accepted() {
        let f = fx();
        let (s, _, _) = send_raw(&f, LOCAL, token_req(&f, "GET", "/api/editor/config", &editor_token(&f))).await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn editor_session_get_returns_the_token() {
        let f = fx();
        let (s, h, body) = send_raw(&f, LOCAL, editor_req(&f, "GET", "/api/editor/session", None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h.get("cache-control").unwrap(), "no-store");
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v, json!({ "token": editor_token(&f) }));
    }

    #[tokio::test]
    async fn editor_session_post_rotates() {
        let f = fx();
        let old = editor_token(&f);
        let (s, h, body) = send_raw(&f, LOCAL, token_req(&f, "POST", "/api/editor/session", &old)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h.get("cache-control").unwrap(), "no-store");
        let new = serde_json::from_slice::<Value>(&body).unwrap()["token"].as_str().unwrap().to_string();
        assert_ne!(new, old);
        let (s, _, _) = send_raw(&f, LOCAL, token_req(&f, "GET", "/api/editor/config", &new)).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, _) = send_raw(&f, LOCAL, token_req(&f, "GET", "/api/editor/config", &old)).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn editor_sign_out_revokes_the_tray_secret() {
        let f = fx();
        let old = f.state.editor_secret();
        let (s, _, _) = send_raw(&f, LOCAL, token_req(&f, "POST", "/api/editor/session", &editor_token(&f))).await;
        assert_eq!(s, StatusCode::OK);
        let new = f.state.editor_secret();
        assert_ne!(new, old, "the tray link is built from this, so it carries the new secret");
        for uri in ["/api/editor/session", "/api/editor/config"] {
            let (s, _, body) = send_raw(&f, LOCAL, token_req(&f, "GET", uri, &old)).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
            assert!(body.is_empty(), "{uri}");
            let (s, _, _) = send_raw(&f, LOCAL, token_req(&f, "GET", uri, &new)).await;
            assert_eq!(s, StatusCode::OK, "{uri}");
        }
    }

    /// A request the guard admitted just before a sign-out must not get the new token or rotate again.
    #[tokio::test]
    async fn editor_session_handlers_recheck_the_credential() {
        let f = fx();
        let stale = editor_token(&f);
        let stale_secret = f.state.editor_secret();
        f.state.pairing.lock().unwrap().new_editor_token().unwrap();
        *f.state.editor_secret.lock().unwrap() = crate::pairing::random_hex();
        let current = editor_token(&f);
        for sent in [&stale, &stale_secret] {
            let mut headers = HeaderMap::new();
            headers.insert("x-tapamori-editor", sent.parse().unwrap());
            for res in [editor_get_session(State(f.state.clone()), headers.clone()).await, editor_new_session(State(f.state.clone()), headers).await] {
                assert_eq!(res.status(), StatusCode::NOT_FOUND);
                assert!(res.into_body().collect().await.unwrap().to_bytes().is_empty());
            }
        }
        assert_eq!(editor_token(&f), current, "a stale POST must not rotate");
    }

    #[test]
    fn refusal_log_at_most_once_a_minute() {
        let last = Mutex::new(None);
        let t = std::time::Instant::now();
        assert!(once_a_minute(&last, t));
        assert!(!once_a_minute(&last, t + Duration::from_secs(59)));
        assert!(once_a_minute(&last, t + Duration::from_secs(60)));
        assert!(!once_a_minute(&last, t + Duration::from_secs(61)));
    }

    #[tokio::test]
    async fn editor_session_needs_auth() {
        let f = fx();
        for method in ["GET", "POST"] {
            let mut none = editor_req(&f, method, "/api/editor/session", None);
            none.headers_mut().remove("x-tapamori-editor");
            for req in [none, token_req(&f, method, "/api/editor/session", &"0".repeat(64))] {
                let (s, _, body) = send_raw(&f, LOCAL, req).await;
                assert_eq!(s, StatusCode::NOT_FOUND, "{method}");
                assert!(body.is_empty(), "{method}");
            }
        }
    }

    #[tokio::test]
    async fn editor_token_needs_a_local_host() {
        let f = fx();
        let mut req = token_req(&f, "GET", "/api/editor/config", &editor_token(&f));
        req.headers_mut().insert("host", format!("evil.example:{}", f.state.port).parse().unwrap());
        let (s, _, _) = send_raw(&f, LOCAL, req).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn editor_token_write_needs_same_origin() {
        let f = fx();
        let mut req = token_req(&f, "PUT", "/api/editor/config", &editor_token(&f));
        req.headers_mut().insert("origin", "http://evil.example".parse().unwrap());
        let (s, _, _) = send_raw(&f, LOCAL, req).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn editor_session_write_needs_same_origin() {
        let f = fx();
        let mut req = token_req(&f, "POST", "/api/editor/session", &editor_token(&f));
        req.headers_mut().insert("origin", "http://evil.example".parse().unwrap());
        let (s, _, body) = send_raw(&f, LOCAL, req).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn edit_page_never_contains_the_token() {
        let f = fx();
        let req = Request::builder().uri("/edit").header("host", format!("127.0.0.1:{}", f.state.port)).body(Body::empty()).unwrap();
        let (s, _, body) = send_raw(&f, LOCAL, req).await;
        assert_eq!(s, StatusCode::OK);
        assert!(!String::from_utf8_lossy(&body).contains(&editor_token(&f)));
    }

    #[tokio::test]
    async fn no_editor_response_sets_a_cookie() {
        let f = fx();
        for uri in ["/api/editor/config", "/api/editor/session"] {
            let (s, h, _) = send_raw(&f, LOCAL, editor_req(&f, "GET", uri, None)).await;
            assert_eq!(s, StatusCode::OK, "{uri}");
            assert!(h.get("set-cookie").is_none(), "{uri}");
        }
    }

    /// Sends from the given peer; returns status, headers and the body bytes.
    async fn send_raw(f: &Fx, peer: [u8; 4], req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
        send_peer(f, plain(peer), req).await
    }

    fn plain(ip: [u8; 4]) -> Peer {
        Peer { addr: SocketAddr::from((ip, 5555)), tls: false }
    }

    async fn send_peer(f: &Fx, peer: Peer, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let app = router(f.state.clone()).layer(MockConnectInfo(peer));
        let res = app.oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        (parts.status, parts.headers, body.collect().await.unwrap().to_bytes().to_vec())
    }

    /// Sends from the given peer; returns status, JSON (or Null), headers and the raw body.
    async fn send(f: &Fx, peer: [u8; 4], req: Request<Body>) -> (StatusCode, Value, HeaderMap, String) {
        let (status, headers, bytes) = send_raw(f, peer, req).await;
        let text = String::from_utf8(bytes).unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null), headers, text)
    }

    #[tokio::test]
    async fn status_reports_running_port_devices_obs_error_autostart() {
        let toml = "port = 0";
        let f = fx_with(toml, config::parse(toml).unwrap());
        *f.system.autostart.lock().unwrap() = true;
        let token = pair(&f).await;
        pair(&f).await;
        assert!(f
            .state
            .pairing
            .lock()
            .unwrap()
            .connected(&token, 1)
            .is_some());

        let uri = "/api/editor/status";
        let (status, value, _, _) = send(&f, LOCAL, editor_req(&f, "GET", uri, None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            value,
            json!({
                "version": env!("CARGO_PKG_VERSION"),
                "port": 54321,
                "urls": lan_urls_with_local(54321, "http"),
                "devices": { "total": 2, "online": 1 },
                "obs": "off",
                "discord": "off",
                "error": null,
                "autostart": true,
                "ca_fingerprint": null,
            }),
        );
        std::fs::write(&f.state.config_path, "port = [").unwrap();
        let (status, value, _, _) = send(&f, LOCAL, editor_req(&f, "GET", uri, None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(value["error"].is_string());
        std::fs::write(&f.state.config_path, "port = 0").unwrap();
        let (_, value, _, _) = send(&f, LOCAL, editor_req(&f, "GET", uri, None)).await;
        assert!(value["error"].is_null());

        let toml = "port = 0\n[obs]\n";
        let configured = fx_with(toml, config::parse(toml).unwrap());
        let (status, value, _, _) = send(
            &configured,
            LOCAL,
            editor_req(&configured, "GET", uri, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["obs"], "disconnected");
        configured
            .obs
            .state
            .send_replace(Some(obs::ObsState::default()));
        let (status, value, _, _) = send(
            &configured,
            LOCAL,
            editor_req(&configured, "GET", uri, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["obs"], "connected");
    }

    #[tokio::test]
    async fn autostart_put_sets_and_returns_state() {
        let f = fx();
        let req = editor_req(&f, "PUT", "/api/editor/autostart", Some(r#"{"on":true}"#));
        let (status, value, _, _) = send(&f, LOCAL, req).await;
        assert_eq!(
            (status, value),
            (StatusCode::OK, json!({ "autostart": true }))
        );
        assert_eq!(
            *f.system.calls.lock().unwrap(),
            [SystemCall::SetAutostart(true)]
        );
    }

    #[tokio::test]
    async fn autostart_failure_is_500_with_text() {
        let f = fx();
        *f.system.autostart_error.lock().unwrap() = Some("denied".into());
        let req = editor_req(&f, "PUT", "/api/editor/autostart", Some(r#"{"on":true}"#));
        let (status, value, _, _) = send(&f, LOCAL, req).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(value["error"].as_str().unwrap().contains("denied"));
    }

    #[tokio::test]
    async fn autostart_put_rejects_non_bool() {
        let f = fx();
        for body in [r#"{"on":"yes"}"#, "{}", "[true]"] {
            let req = editor_req(&f, "PUT", "/api/editor/autostart", Some(body));
            let (status, _, _, _) = send(&f, LOCAL, req).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }
        assert!(f.system.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pairing_new_unpairs_all_and_returns_code() {
        let f = fx();
        let token = pair(&f).await;
        let old_code = f.state.pairing.lock().unwrap().code().to_owned();
        assert_eq!(list_devices(&f).await.0.as_array().unwrap().len(), 1);
        let req = editor_req(&f, "POST", "/api/editor/pairing/new", None);
        let (status, value, _, _) = send(&f, LOCAL, req).await;
        assert_eq!(status, StatusCode::OK);
        let code = value["code"].as_str().unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|byte| byte.is_ascii_digit()));
        assert_ne!(code, old_code.as_str());
        assert_eq!(code, f.state.pairing.lock().unwrap().code());
        assert_eq!(list_devices(&f).await.0, json!([]));
        assert_eq!(
            call(&f, "GET", "/api/deck", Some(&token), None).await.0,
            StatusCode::UNAUTHORIZED,
        );
    }

    #[tokio::test]
    async fn pairing_new_save_failure_keeps_devices() {
        let f = fx();
        pair(&f).await;
        let old_code = f.state.pairing.lock().unwrap().code().to_owned();
        let state_path = f.cfg.with_file_name("state.json");
        std::fs::remove_file(&state_path).unwrap();
        std::fs::create_dir(&state_path).unwrap();

        let req = editor_req(&f, "POST", "/api/editor/pairing/new", None);
        let (status, value, _, _) = send(&f, LOCAL, req).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(value["error"]
            .as_str()
            .unwrap()
            .starts_with("Could not generate a new pairing code: "));
        assert_eq!(f.state.pairing.lock().unwrap().code(), old_code.as_str());
        assert_eq!(list_devices(&f).await.0.as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn open_log_and_toml_call_system() {
        let f = fx();
        let routes = ["/api/editor/open/log", "/api/editor/open/toml"];
        for uri in routes {
            let (status, _, _, body) = send(&f, LOCAL, editor_req(&f, "POST", uri, None)).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{uri}");
            assert!(body.is_empty());
        }
        assert_eq!(
            *f.system.calls.lock().unwrap(),
            [
                SystemCall::OpenFile(f.system.log_path.clone(), false),
                SystemCall::OpenFile(f.cfg.clone(), true),
            ],
        );
        *f.system.open_error.lock().unwrap() = Some("denied".into());
        for uri in routes {
            let (status, value, _, _) = send(&f, LOCAL, editor_req(&f, "POST", uri, None)).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
            assert!(value["error"]
                .as_str()
                .unwrap()
                .starts_with("Could not open "));
        }
    }

    /// A newer outcome; `installable` gives it the two assets (loopback URLs pass in tests).
    fn newer_outcome(installable: bool) -> update::Outcome {
        let asset = |name: &str| update::Asset {
            name: name.into(),
            url: format!("http://127.0.0.1:1/{name}"),
        };
        update::Outcome::Newer {
            latest: "v0.16.0".into(),
            url: "https://example.invalid/tapamori".into(),
            release: update::Release {
                version: update::parse_version("0.16.0").unwrap(),
                name: "v0.16.0".into(),
                url: String::new(),
                assets: if installable {
                    vec![asset("tapamori.exe"), asset("tapamori.exe.sha256")]
                } else {
                    vec![]
                },
            },
        }
    }

    async fn post_update(f: &Fx, route: &str) -> (StatusCode, Value) {
        let req = editor_req(f, "POST", route, None);
        let (status, value, _, _) = send(f, LOCAL, req).await;
        (status, value)
    }

    #[tokio::test]
    async fn check_reports_installable() {
        let _guard = update::CHECK_TEST_LOCK.lock().await;
        let f = fx();
        f.system
            .updates
            .lock()
            .unwrap()
            .extend([newer_outcome(true), newer_outcome(false)]);
        for installable in [true, false] {
            let (status, value) = post_update(&f, "/api/editor/update/check").await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(value["installable"], json!(installable));
        }
    }

    #[tokio::test]
    async fn editor_install_returns_202_and_calls_system() {
        let _guard = update::CHECK_TEST_LOCK.lock().await;
        let f = fx();
        f.system.updates.lock().unwrap().push_back(newer_outcome(true));
        post_update(&f, "/api/editor/update/check").await;
        let (status, _) = post_update(&f, "/api/editor/update/install").await;
        assert_eq!(status, StatusCode::ACCEPTED);
        // The install runs on a blocking thread after the answer.
        for _ in 0..100 {
            let called = f.system.calls.lock().unwrap().contains(&SystemCall::InstallUpdate("v0.16.0".into()));
            // The gate frees when the blocking task ends; the next test needs it free.
            if called && update::try_begin().is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("install_update was not called or never finished");
    }

    #[tokio::test]
    async fn editor_install_409_while_busy() {
        let _guard = update::CHECK_TEST_LOCK.lock().await;
        let _busy = update::try_begin().unwrap();
        let f = fx();
        let (status, _) = post_update(&f, "/api/editor/update/install").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(f.system.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn editor_install_400_when_not_installable() {
        let _guard = update::CHECK_TEST_LOCK.lock().await;
        let f = fx();
        f.system.updates.lock().unwrap().extend([newer_outcome(false), update::Outcome::Current]);
        // A newer but not installable release, then no newer release at all.
        for _ in 0..2 {
            post_update(&f, "/api/editor/update/check").await;
            let (status, value) = post_update(&f, "/api/editor/update/install").await;
            assert_eq!(
                (status, value),
                (
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "This release cannot be installed automatically" })
                )
            );
        }
        assert!(!f.system.calls.lock().unwrap().iter().any(|c| matches!(c, SystemCall::InstallUpdate(_))));
        assert!(update::try_begin().is_some(), "a refused install frees the gate");
    }

    #[tokio::test]
    async fn update_state_route_reports_a_real_failure_then_installing() {
        let _guard = update::CHECK_TEST_LOCK.lock().await;
        let _install = update::INSTALL_TEST_LOCK.lock().unwrap();
        let f = fx();
        // A real install against a loopback port nobody listens on fails at the download.
        let release = match newer_outcome(true) {
            update::Outcome::Newer { mut release, .. } => {
                release.version = update::parse_version("99.0.0").unwrap();
                release
            }
            _ => unreachable!(),
        };
        let exe = std::env::temp_dir().join(format!("tapamori-srv-{}.exe", rand::random::<u64>()));
        let spawn = |_: &Path| -> std::io::Result<()> { panic!("spawned") };
        assert!(update::install(&release, &exe, &spawn).is_err());
        let state = || async {
            let req = editor_req(&f, "GET", "/api/editor/update/state", None);
            let (status, value, _, _) = send(&f, LOCAL, req).await;
            assert_eq!(status, StatusCode::OK);
            value
        };
        assert_eq!(
            state().await,
            json!({ "state": "failed", "error": "Could not download the update." })
        );
        update::mark_installing();
        assert_eq!(state().await, json!({ "state": "installing" }));
    }

    #[tokio::test]
    async fn update_check_maps_outcomes() {
        let _guard = update::CHECK_TEST_LOCK.lock().await;
        let f = fx();
        let url = "https://example.invalid/tapamori";
        f.system.updates.lock().unwrap().extend([
            newer_outcome(false),
            update::Outcome::Current,
            update::Outcome::NoRelease,
            update::Outcome::Failed("timeout".into()),
        ]);
        for expected in [
            json!({ "status": "newer", "latest": "v0.16.0", "url": url, "installable": false }),
            json!({ "status": "current" }),
            json!({ "status": "current" }),
            json!({ "status": "failed", "error": "timeout" }),
        ] {
            let req = editor_req(&f, "POST", "/api/editor/update/check", None);
            let (status, value, _, _) = send(&f, LOCAL, req).await;
            assert_eq!((status, value), (StatusCode::OK, expected));
        }
    }

    #[tokio::test]
    async fn update_check_busy_is_409() {
        let _guard = update::CHECK_TEST_LOCK.lock().await;
        let _busy = update::try_begin().unwrap();
        let f = fx();
        let req = editor_req(&f, "POST", "/api/editor/update/check", None);
        let (status, value, _, _) = send(&f, LOCAL, req).await;
        assert_eq!(
            (status, value),
            (
                StatusCode::CONFLICT,
                json!({ "error": "A check is already running" })
            ),
        );
        assert!(f.system.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn editor_system_routes_need_secret() {
        let f = fx();
        for (method, uri, body) in [
            ("GET", "/api/editor/status", None),
            ("PUT", "/api/editor/autostart", Some(r#"{"on":true}"#)),
            ("POST", "/api/editor/pairing/new", None),
            ("POST", "/api/editor/open/log", None),
            ("POST", "/api/editor/open/toml", None),
            ("POST", "/api/editor/update/check", None),
        ] {
            let mut req = editor_req(&f, method, uri, body);
            req.headers_mut().remove("x-tapamori-editor");
            let (status, _, _, text) = send(&f, LOCAL, req).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
            assert!(text.is_empty());

            if method != "GET" {
                let mut req = editor_req(&f, method, uri, body);
                req.headers_mut()
                    .insert(header::ORIGIN, "http://example.invalid".parse().unwrap());
                let (status, _, _, text) = send(&f, LOCAL, req).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "cross-origin {method} {uri}");
                assert!(text.is_empty());
            }
        }
        assert!(f.system.calls.lock().unwrap().is_empty());
    }

    async fn get_config(f: &Fx) -> Value {
        let (s, v, _, _) = send(f, LOCAL, editor_req(f, "GET", "/api/editor/config", None)).await;
        assert_eq!(s, StatusCode::OK);
        v
    }

    async fn put_config(f: &Fx, rev: &Value, config: &Value) -> (StatusCode, Value) {
        let body = json!({ "rev": rev, "config": config }).to_string();
        let (s, v, _, _) = send(f, LOCAL, editor_req(f, "PUT", "/api/editor/config", Some(&body))).await;
        (s, v)
    }

    fn bak(f: &Fx) -> PathBuf {
        f.cfg.with_extension("toml.bak")
    }

    #[tokio::test]
    async fn edit_page_only_for_loopback() {
        let f = fx();
        let port = f.state.port;
        let secret = f.state.editor_secret();
        let page = |host: String| Request::builder().uri("/edit").header("host", host).body(Body::empty()).unwrap();
        let (s, _, h, body) = send(&f, LOCAL, page(format!("127.0.0.1:{port}"))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("/editor.js"));
        assert!(!body.contains(&secret), "the secret only travels in the tray's URL fragment");
        assert_eq!(h["cache-control"], "no-store");
        assert_eq!(h["content-security-policy"], "frame-ancestors 'none'");
        for host in [format!("LOCALHOST:{port}"), format!("[::1]:{port}")] {
            let (s, _, _, _) = send(&f, LOCAL, page(host.clone())).await;
            assert_eq!(s, StatusCode::OK, "{host}");
        }
        for (peer, host) in [
            (LOCAL, format!("evil.com:{port}")),
            (REMOTE, format!("127.0.0.1:{port}")),
            (LOCAL, "localhost:1".to_owned()),
        ] {
            let (s, _, _, body) = send(&f, peer, page(host.clone())).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{host}");
            assert!(!body.contains(&secret), "{host}");
        }
    }

    #[tokio::test]
    async fn edit_accepts_bare_loopback_hosts_only_on_port_80() {
        let toml = "port = 80";
        let default_http = fx_with(toml, config::parse(toml).unwrap());
        let non_default = fx();
        for host in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "[::1]",
            "localhost:80",
        ] {
            for (f, expected) in [
                (&default_http, StatusCode::OK),
                (&non_default, StatusCode::NOT_FOUND),
            ] {
                let req = Request::builder()
                    .uri("/edit")
                    .header("host", host)
                    .body(Body::empty())
                    .unwrap();
                assert_eq!(send(f, LOCAL, req).await.0, expected, "{host}");
            }
        }
    }

    #[tokio::test]
    async fn editor_api_requires_all_four_checks() {
        let f = fx();
        let port = f.state.port;
        let token = pair(&f).await;
        let uri = "/api/editor/config";
        let (s, _, h, _) = send(&f, LOCAL, editor_req(&f, "GET", uri, None)).await;
        assert_eq!(s, StatusCode::OK);
        assert!(h.get("access-control-allow-origin").is_none());

        let secret = f.state.editor_secret();
        let flipped = format!("{}{}", &secret[..63], if secret.ends_with('0') { '1' } else { '0' });
        let with = |name: &str, value: &str| {
            let mut r = editor_req(&f, "GET", uri, None);
            r.headers_mut().insert(axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(), value.parse().unwrap());
            r
        };
        let without = |name: &str| {
            let mut r = editor_req(&f, "GET", uri, None);
            r.headers_mut().remove(name);
            r
        };
        let mut bearer_only = without("x-tapamori-editor");
        bearer_only.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
        let cases = [
            ("no secret", LOCAL, without("x-tapamori-editor")),
            ("no host", LOCAL, without("host")),
            ("wrong secret", LOCAL, with("x-tapamori-editor", &flipped)),
            ("longer secret", LOCAL, with("x-tapamori-editor", &format!("{secret}0"))),
            ("foreign host", LOCAL, with("host", &format!("evil.com:{port}"))),
            ("remote peer", REMOTE, editor_req(&f, "GET", uri, None)),
            ("bearer only", LOCAL, bearer_only),
        ];
        for (name, peer, req) in cases {
            let (s, _, h, body) = send(&f, peer, req).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{name}");
            assert!(body.is_empty(), "{name}");
            assert!(h.get("access-control-allow-origin").is_none(), "{name}");
        }

        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][0]["label"] = json!("Files");
        let body = json!({ "rev": v["rev"], "config": config }).to_string();
        let put = |origin: Option<&str>| {
            let mut r = editor_req(&f, "PUT", uri, Some(&body));
            if let Some(origin) = origin {
                r.headers_mut().insert("origin", origin.parse().unwrap());
            }
            r
        };
        let (s, _, h, _) = send(&f, LOCAL, put(Some("http://evil.com"))).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert!(h.get("access-control-allow-origin").is_none());
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), config::DEFAULT_TOML);
        let (s, saved, h, _) = send(&f, LOCAL, put(Some(&format!("http://127.0.0.1:{port}")))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(h.get("access-control-allow-origin").is_none());
        let body = json!({ "rev": saved["rev"], "config": config }).to_string();
        let (s, _, h, _) = send(&f, LOCAL, editor_req(&f, "PUT", uri, Some(&body))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(h.get("access-control-allow-origin").is_none());
    }

    #[tokio::test]
    async fn editor_get_config_returns_rev_and_full_config() {
        let f = fx();
        let v = get_config(&f).await;
        assert_eq!(v["rev"], rev_hex(config::DEFAULT_TOML.as_bytes()));
        assert_eq!(v["config"]["port"], 7878);
        assert_eq!(v["config"]["pages"][0]["buttons"][0]["target"], "explorer.exe");
    }

    /// Unkeyed FNV-1a, as v0.8 sent it: anyone could check a guessed hidden value against it.
    fn unkeyed_fnv(bytes: &[u8]) -> String {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    #[tokio::test]
    async fn revisions_are_keyed_per_process() {
        let f = fx();
        let editor_rev = get_config(&f).await["rev"].clone();
        assert_ne!(editor_rev, unkeyed_fnv(config::DEFAULT_TOML.as_bytes()));
        let t = pair(&f).await;
        let deck = f.state.deck.lock().unwrap().clone();
        let images: String = image_refs(&deck, &f.state.images_dir).into_iter().flatten().collect();
        assert_ne!(deck_rev(&f, &t).await, unkeyed_fnv(format!("{deck:?}{images}").as_bytes()));
        // Stable within the process, so the stale-write checks still match.
        assert_eq!(get_config(&f).await["rev"], editor_rev);
    }

    const CAT_TOML: &str = "theme='ipad'\n[[button]]\nlabel='a'\naction='play_pause'\nsymbol='folder'\n[[button]]\nlabel='b'\naction='launch'\ntarget='x.exe'\n[[button]]\nlabel='c'\naction='text'\ntext='hi'\n[[button]]\nlabel='d'\naction='lock'\n[[button]]\nlabel='e'\naction='stat'\nstat='cpu'\n[obs]\nurl='ws://127.0.0.1:4455'\n[[button]]\nlabel='f'\naction='obs_record'\n";

    #[tokio::test]
    async fn deck_json_has_theme_symbol_and_cat() {
        let f = fx_tiles(CAT_TOML);
        let t = pair(&f).await;
        let (s, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["theme"], "default"); // ipad (before 0.21) is default now
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION")); // a page from another version reloads
        let b = &v["pages"][0]["buttons"];
        let cats: Vec<_> = (0..6).map(|i| b[i]["cat"].as_str().unwrap().to_owned()).collect();
        assert_eq!(cats, ["media", "app", "key", "system", "tile", "plugin"]);
        assert_eq!(b[0]["symbol"], "folder");
        assert_eq!(b[0]["icon"], ""); // a deck still open from 0.20 requires a string icon
        assert!(b[1]["symbol"].is_null());
    }

    #[tokio::test]
    async fn deck_json_carries_mode() {
        let f = fx_tiles(CAT_TOML);
        let t = pair(&f).await;
        assert_eq!(call(&f, "GET", "/api/deck", Some(&t), None).await.1["mode"], "system");
        let f = fx_tiles(&format!("mode='light'\n{CAT_TOML}"));
        let t = pair(&f).await;
        assert_eq!(call(&f, "GET", "/api/deck", Some(&t), None).await.1["mode"], "light");
    }

    #[tokio::test]
    async fn theme_change_changes_rev() {
        let a = fx_tiles(CAT_TOML);
        let b = fx_tiles(&CAT_TOML.replace("theme='ipad'", "theme='neon'"));
        let ra = a.state.deck.lock().unwrap().clone();
        let rb = b.state.deck.lock().unwrap().clone();
        assert_ne!(revision_with(&ra, &[]), revision_with(&rb, &[]));
    }

    #[tokio::test]
    async fn mode_change_changes_rev() {
        let a = fx_tiles(CAT_TOML);
        let b = fx_tiles(&format!("mode='light'\n{CAT_TOML}"));
        let ra = a.state.deck.lock().unwrap().clone();
        let rb = b.state.deck.lock().unwrap().clone();
        assert_ne!(revision_with(&ra, &[]), revision_with(&rb, &[]));
    }

    #[tokio::test]
    async fn icons_svg_and_presets_js_are_served() {
        let f = fx();
        let (s, h, body) = send_raw(&f, LOCAL, Request::builder().uri("/icons.svg").body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "image/svg+xml");
        assert_eq!(h[header::CACHE_CONTROL], "no-cache");
        assert!(String::from_utf8(body).unwrap().contains("<symbol id=\"folder\""));
        let (s, h, _) = send_raw(&f, LOCAL, Request::builder().uri("/presets.js").body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
    }

    #[tokio::test]
    async fn player_core_js_is_served() {
        let f = fx();
        let (s, h, body) = send_raw(&f, LOCAL, Request::builder().uri("/player-core.js").body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
        assert_eq!(h[header::CACHE_CONTROL], "no-cache");
        assert!(String::from_utf8(body).unwrap().contains("var TapamoriPlayer"));
    }

    #[tokio::test]
    async fn grid_core_js_is_served() {
        let f = fx();
        let (s, h, body) = send_raw(&f, LOCAL, Request::builder().uri("/grid-core.js").body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
        assert_eq!(h[header::CACHE_CONTROL], "no-cache");
        assert!(String::from_utf8(body).unwrap().contains("var TapamoriGrid"));
    }

    #[tokio::test]
    async fn editor_config_lists_symbols() {
        let f = fx();
        assert_eq!(get_config(&f).await["symbols"], json!(crate::symbols::SYMBOLS));
    }

    #[tokio::test]
    async fn editor_put_rejects_unknown_symbol() {
        let f = fx();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][0]["symbol"] = json!("nope");
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(r["error"].as_str().unwrap().contains("unknown symbol"), "{r}");
    }

    #[tokio::test]
    async fn editor_put_rejects_invalid_player_layout() {
        let f = fx_tiles(PLAIN_TOML);
        let v = get_config(&f).await;
        for (action, layout, message) in [
            ("player", "big", "`layout` must be one of compact, cover"),
            ("mute", "compact", "only `player` takes `layout`"),
            ("mute", "cover", "only `player` takes `layout`"),
        ] {
            let mut config = v["config"].clone();
            let button = &mut config["pages"][0]["buttons"][0];
            button["action"] = json!(action);
            button["layout"] = json!(layout);
            let (status, response) = put_config(&f, &v["rev"], &config).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
            assert_eq!(response["error"], message);
        }
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), PLAIN_TOML);
    }

    #[tokio::test]
    async fn editor_put_saves_an_empty_symbol_as_none() {
        let f = fx();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][0]["symbol"] = json!("");
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        let saved = crate::config::parse(&std::fs::read_to_string(&f.cfg).unwrap()).unwrap();
        assert_eq!(saved.pages[0].buttons[0].symbol, None);
    }

    #[test]
    fn category_covers_every_action() {
        assert_eq!(category(&Action::Lock), "system");
    }

    #[tokio::test]
    async fn editor_get_config_broken_toml_is_422() {
        let f = fx();
        std::fs::write(&f.cfg, "columns = \n").unwrap();
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/config", None)).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let error = v["error"].as_str().unwrap();
        assert!(error.starts_with("tapamori.toml has an error: line "), "{error}");
        assert!(error.ends_with(". Fix it by hand, then reload the editor."), "{error}");
    }

    #[tokio::test]
    async fn editor_put_saves_backup_and_deck() {
        let f = fx();
        let token = pair(&f).await;
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][0]["label"] = json!("Files");
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK);
        let saved = std::fs::read_to_string(&f.cfg).unwrap();
        assert_ne!(r["rev"], v["rev"]);
        assert_eq!(r["rev"], rev_hex(saved.as_bytes()));
        assert!(saved.starts_with(config::EDITOR_HEADER));
        assert_eq!(std::fs::read_to_string(bak(&f)).unwrap(), config::DEFAULT_TOML);
        assert_eq!(r["restart"], false);
        assert_eq!(f.state.deck.lock().unwrap().button(0).unwrap().label, "Files");
        let (_, deck, _) = call(&f, "GET", "/api/deck", Some(&token), None).await;
        assert_eq!(deck["pages"][0]["buttons"][0]["label"], "Files");
    }

    #[tokio::test]
    async fn editor_put_stale_rev_is_409() {
        let f = fx();
        let v = get_config(&f).await;
        let by_hand = config::DEFAULT_TOML.replace("explorer.exe", "notepad.exe");
        std::fs::write(&f.cfg, &by_hand).unwrap();
        let (s, r) = put_config(&f, &v["rev"], &v["config"]).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(r, json!({ "error": "tapamori.toml changed on disk; reload the editor" }));
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), by_hand);
        assert!(!bak(&f).exists());
    }

    #[tokio::test]
    async fn editor_put_after_the_file_was_deleted_is_409() {
        let f = fx();
        let config = get_config(&f).await["config"].clone();
        std::fs::write(&f.cfg, "").unwrap();
        let empty = get_config(&f).await;
        std::fs::remove_file(&f.cfg).unwrap();
        let (s, r) = put_config(&f, &empty["rev"], &config).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(r, json!({ "error": "tapamori.toml changed on disk; reload the editor" }));
        assert!(!f.cfg.exists());
    }

    #[tokio::test]
    async fn editor_put_keeps_the_previous_file_when_the_backup_cannot_be_replaced() {
        let f = fx();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][0]["label"] = json!("Files");
        std::fs::create_dir(bak(&f)).unwrap();
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK);
        let warning = r["warning"].as_str().unwrap();
        assert!(warning.contains("tapamori.toml.bak.new"), "{warning}");
        assert!(std::fs::read_to_string(&f.cfg).unwrap().contains("Files"));
        assert_eq!(std::fs::read_to_string(f.cfg.with_extension("toml.bak.new")).unwrap(), config::DEFAULT_TOML);
    }

    #[tokio::test]
    async fn editor_put_invalid_is_400_and_writes_nothing() {
        let f = fx();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][0]["target"] = Value::Null;
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let error = r["error"].as_str().unwrap();
        assert!(error.contains("target") && !error.starts_with("line "), "{error}");

        let mut config = v["config"].clone();
        config["pages"] = json!([]);
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(r["error"].is_string());

        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), config::DEFAULT_TOML);
        assert!(!bak(&f).exists());
    }

    #[tokio::test]
    async fn editor_put_port_change_says_restart() {
        let f = fx();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["port"] = json!(7979);
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(r["restart"], true);
        assert!(std::fs::read_to_string(&f.cfg).unwrap().contains("port = 7979"));
    }

    #[tokio::test]
    async fn editor_put_with_port_zero_needs_no_restart() {
        let toml = config::DEFAULT_TOML.replace("port = 7878", "port = 0");
        let f = fx_with(&toml, config::parse(&toml).unwrap());
        let v = get_config(&f).await;
        assert_eq!(v["config"]["port"], 0);
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][0]["label"] = json!("Files");
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(r["restart"], false);
    }

    #[tokio::test]
    async fn editor_put_write_failure_is_500_and_keeps_file() {
        let f = fx();
        let token = pair(&f).await;
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][0]["label"] = json!("Files");
        std::fs::create_dir(f.cfg.with_extension("toml.tmp")).unwrap();
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        let error = r["error"].as_str().unwrap();
        assert!(error.starts_with("Could not save tapamori.toml: "), "{error}");
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), config::DEFAULT_TOML);
        let (_, deck, _) = call(&f, "GET", "/api/deck", Some(&token), None).await;
        assert_eq!(deck["pages"][0]["buttons"][0]["label"], "Explorer");
    }

    fn png(fill: &[u8]) -> Vec<u8> {
        [b"\x89PNG\r\n\x1a\n".as_slice(), fill].concat()
    }

    fn upload_req(f: &Fx, file_name: &str, bytes: Vec<u8>) -> Request<Body> {
        let mut r = editor_req(f, "POST", "/api/editor/image", None);
        r.headers_mut().insert("x-file-name", file_name.parse().unwrap());
        *r.body_mut() = Body::from(bytes);
        r
    }

    fn file_count(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir).map_or(0, Iterator::count)
    }

    fn put_image(f: &Fx, name: &str, bytes: &[u8]) {
        std::fs::create_dir_all(&f.state.images_dir).unwrap();
        std::fs::write(f.state.images_dir.join(name), bytes).unwrap();
    }

    const IMAGE_TOML: &str = "[[page]]\nname='Main'\n\
        [[page.button]]\nlabel='Logo'\nicon='L'\nimage='logo.png'\naction='mute'\n\
        [[page.button]]\nlabel='Gone'\nicon='G'\nimage='gone.png'\naction='mute'\n\
        [[page.button]]\nlabel='Plain'\nicon='P'\naction='mute'\n";

    fn fx_images() -> Fx {
        let f = fx_with(IMAGE_TOML, config::parse(IMAGE_TOML).unwrap());
        put_image(&f, "logo.png", &png(b"logo"));
        f
    }

    #[tokio::test]
    async fn upload_stores_and_lists_image() {
        let f = fx();
        let bytes = png(b"my logo");
        let (s, v, _, _) = send(&f, LOCAL, upload_req(&f, "My Logo.png", bytes.clone())).await;
        assert_eq!((s, v), (StatusCode::OK, json!({ "name": "my-logo.png" })));
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/images", None)).await;
        assert_eq!((s, v), (StatusCode::OK, json!({ "images": ["my-logo.png"] })));
        let (s, h, body) = send_raw(&f, LOCAL, editor_req(&f, "GET", "/api/editor/image/my-logo.png", None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, bytes);
        assert_eq!(h["content-type"], "image/png");
        assert_eq!(h["x-content-type-options"], "nosniff");
        assert_eq!(h["cache-control"], "no-store");
        let (s, _, _) = send_raw(&f, LOCAL, editor_req(&f, "GET", "/api/editor/image/nope.png", None)).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn upload_without_file_name_is_named_image() {
        let f = fx();
        let mut req = upload_req(&f, "x", png(b"a"));
        req.headers_mut().remove("x-file-name");
        let (s, v, _, _) = send(&f, LOCAL, req).await;
        assert_eq!((s, v), (StatusCode::OK, json!({ "name": "image.png" })));
    }

    #[tokio::test]
    async fn upload_rejects_large_and_unknown() {
        let f = fx();
        let mut large = png(b"");
        large.resize(crate::images::MAX_IMAGE_BYTES + 1, 0);
        let (s, _, _) = send_raw(&f, LOCAL, upload_req(&f, "big.png", large)).await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
        let (s, v, _, _) = send(&f, LOCAL, upload_req(&f, "anim.gif", b"GIF89a....".to_vec())).await;
        assert_eq!((s, v), (StatusCode::UNSUPPORTED_MEDIA_TYPE, json!({ "error": "Use a PNG, JPEG or WebP image" })));
        assert_eq!(file_count(&f.state.images_dir), 0);
    }

    #[tokio::test]
    async fn upload_requires_editor_checks() {
        let f = fx();
        let mut no_secret = upload_req(&f, "a.png", png(b"a"));
        no_secret.headers_mut().remove("x-tapamori-editor");
        let mut foreign_origin = upload_req(&f, "a.png", png(b"a"));
        foreign_origin.headers_mut().insert("origin", "http://evil.com".parse().unwrap());
        for (name, peer, req) in [
            ("no secret", LOCAL, no_secret),
            ("foreign origin", LOCAL, foreign_origin),
            ("remote peer", REMOTE, upload_req(&f, "a.png", png(b"a"))),
        ] {
            let (s, _, body) = send_raw(&f, peer, req).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{name}");
            assert!(body.is_empty(), "{name}");
        }
        assert_eq!(file_count(&f.state.images_dir), 0);
    }

    #[tokio::test]
    async fn delete_image_rules() {
        let toml = IMAGE_TOML.replace("logo.png", "LOGO.png");
        let f = fx_with(&toml, config::parse(&toml).unwrap());
        put_image(&f, "logo.png", &png(b"logo"));
        put_image(&f, "other.png", &png(b"other"));
        let dir = f.state.images_dir.clone();

        let (s, _, _) = send_raw(&f, LOCAL, editor_req(&f, "DELETE", "/api/editor/image/other.png", None)).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert!(!dir.join("other.png").exists());

        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "DELETE", "/api/editor/image/logo.png", None)).await;
        assert_eq!((s, v), (StatusCode::CONFLICT, json!({ "error": "This image is used by a button" })));
        assert!(dir.join("logo.png").exists());

        for uri in ["/api/editor/image/..%5Ctapamori.toml", "/api/editor/image/missing.png"] {
            let (s, _, _) = send_raw(&f, LOCAL, editor_req(&f, "DELETE", uri, None)).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
        }
        assert!(f.cfg.exists());
    }

    #[tokio::test]
    async fn delete_image_falls_back_to_deck_when_toml_is_broken() {
        let f = fx_images();
        std::fs::write(&f.cfg, "columns = \n").unwrap();
        let (s, _, _) = send_raw(&f, LOCAL, editor_req(&f, "DELETE", "/api/editor/image/logo.png", None)).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(f.state.images_dir.join("logo.png").exists());
    }

    #[tokio::test]
    async fn deck_sends_image_with_version() {
        let f = fx_images();
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let buttons = all_buttons(&v);
        let logo = buttons[0]["image"].as_str().expect("image for button 0");
        let (name, version) = logo.split_once("?v=").unwrap();
        assert_eq!(name, "logo.png");
        let (len, mtime) = version.split_once('-').unwrap();
        for part in [len, mtime] {
            assert!(!part.is_empty() && part.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{logo}");
        }
        assert_eq!(buttons[1]["image"], Value::Null);
        assert_eq!(buttons[2]["image"], Value::Null);
    }

    #[tokio::test]
    async fn deck_rev_matches_the_image_urls_it_sends() {
        let f = fx_images();
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let sent: Vec<Option<String>> = all_buttons(&v).iter().map(|b| b["image"].as_str().map(str::to_owned)).collect();
        let deck = f.state.deck.lock().unwrap().clone();
        assert_eq!(v["rev"], revision_with(&deck, &sent));
        assert_eq!(revision_with(&deck, &sent), deck_revision(&deck, &f.state.images_dir));
        let other: Vec<_> = sent.iter().map(|r| r.as_ref().map(|r| format!("{r}0"))).collect();
        assert_ne!(revision_with(&deck, &other), revision_with(&deck, &sent));
    }

    #[tokio::test]
    async fn rev_changes_when_image_file_changes() {
        let f = fx_images();
        let t = pair(&f).await;
        let old = deck_rev(&f, &t).await;
        put_image(&f, "logo.png", &png(b"a longer logo"));
        assert_ne!(deck_rev(&f, &t).await, old);
        let (s, v, _) = press_with_revision(&f, Some(&t), r#"{"id":2}"#, &old).await;
        assert_eq!((s, v), (StatusCode::CONFLICT, json!({ "error": "Deck changed" })));
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn image_route_requires_token_and_valid_name() {
        let f = fx_images();
        let t = pair(&f).await;
        put_image(&f, "fake.png", b"<html><script>alert(1)</script></html>");
        let get = |uri: &str, token: Option<&str>| {
            let mut b = Request::builder().uri(uri).header("host", "192.168.1.2:7878");
            if let Some(token) = token {
                b = b.header("authorization", format!("Bearer {token}"));
            }
            b.body(Body::empty()).unwrap()
        };
        let (s, _, _) = send_raw(&f, REMOTE, get("/api/image/logo.png", None)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, h, body) = send_raw(&f, REMOTE, get("/api/image/logo.png?v=1", Some(&t))).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, png(b"logo"));
        assert_eq!(h["content-type"], "image/png");
        assert_eq!(h["x-content-type-options"], "nosniff");
        assert_eq!(h["cache-control"], "private, max-age=31536000");
        for uri in ["/api/image/..%5Ctapamori.toml", "/api/image/fake.png", "/api/image/missing.png"] {
            let (s, _, body) = send_raw(&f, REMOTE, get(uri, Some(&t))).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
            assert!(!String::from_utf8_lossy(&body).contains("<html>"), "{uri}");
        }
        let (s, _, _) = send_raw(&f, LOCAL, editor_req(&f, "GET", "/api/image/logo.png", None)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMsg;

    async fn live_server(f: &Fx) -> SocketAddr {
        serve(router(f.state.clone())).await
    }

    async fn serve(app: Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = app.into_make_service_with_connect_info::<Peer>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    async fn live_connect(addr: SocketAddr, token: Option<&str>) -> Ws {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/live")).await.unwrap();
        if let Some(t) = token {
            ws.send(WsMsg::text(json!({ "token": t }).to_string())).await.unwrap();
        }
        ws
    }

    async fn next_msg(ws: &mut Ws) -> WsMsg {
        tokio::time::timeout(std::time::Duration::from_secs(3), ws.next()).await.expect("no message in time").expect("stream ended").expect("ws error")
    }

    fn assert_not_paired(msg: WsMsg) {
        match msg {
            WsMsg::Close(Some(frame)) => {
                assert_eq!(u16::from(frame.code), 4001);
                assert_eq!(frame.reason.as_str(), "Not paired");
            }
            other => panic!("expected close 4001, got {other:?}"),
        }
    }

    fn live_json(msg: WsMsg) -> Value {
        match msg {
            WsMsg::Text(t) => serde_json::from_str(&t).unwrap(),
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn live_rejects_bad_token_with_4001() {
        let f = fx();
        let _ = pair(&f).await;
        let addr = live_server(&f).await;
        for bad in ["0".repeat(64), "bogus".to_owned(), "A".repeat(64)] {
            let mut ws = live_connect(addr, Some(&bad)).await;
            assert_not_paired(next_msg(&mut ws).await);
        }
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/live")).await.unwrap();
        ws.send(WsMsg::text("not json")).await.unwrap();
        assert_not_paired(next_msg(&mut ws).await);
    }

    #[tokio::test]
    async fn live_sends_state_after_token() {
        let f = fx();
        let t = pair(&f).await;
        let first = crate::audio::LiveState {
            volume: Some(30),
            muted: Some(false),
            ..Default::default()
        };
        f.live_tx.send(first).unwrap();
        let rev = deck_revision(&f.state.deck.lock().unwrap(), &f.state.images_dir);
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        assert_eq!(live_json(next_msg(&mut ws).await), json!({ "rev": rev, "volume": 30, "muted": false, "playing": null, "media": null, "stats": null, "page": null, "obs": null, "locked": false }));
        f.live_tx
            .send(crate::audio::LiveState {
                volume: Some(42),
                muted: Some(true),
                playing: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(live_json(next_msg(&mut ws).await), json!({ "rev": rev, "volume": 42, "muted": true, "playing": true, "media": null, "stats": null, "page": null, "obs": null, "locked": false }));
    }

    fn live_text(msg: WsMsg) -> String {
        match msg {
            WsMsg::Text(t) => t.to_string(),
            other => panic!("expected text, got {other:?}"),
        }
    }

    fn foreground(exe: Option<&str>) -> crate::audio::LiveState {
        crate::audio::LiveState { foreground: exe.map(str::to_owned), ..Default::default() }
    }

    #[tokio::test]
    async fn live_sends_page_for_foreground_app() {
        let f = fx_obs();
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        let mut texts = vec![live_text(next_msg(&mut ws).await)];
        f.live_tx.send(foreground(Some("obs64.exe"))).unwrap();
        texts.push(live_text(next_msg(&mut ws).await));
        assert_eq!(serde_json::from_str::<Value>(&texts[1]).unwrap()["page"], "Streaming");
        f.live_tx.send(foreground(None)).unwrap();
        texts.push(live_text(next_msg(&mut ws).await));
        assert_eq!(serde_json::from_str::<Value>(&texts[2]).unwrap()["page"], Value::Null);
        assert!(texts.iter().all(|t| !t.contains("obs64") && !t.contains("foreground")), "{texts:?}");
    }

    #[tokio::test]
    async fn live_hides_foreground_switches_that_map_to_no_page() {
        let f = fx_obs();
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut ws).await);
        f.live_tx.send(foreground(Some("notepad.exe"))).unwrap();
        // Let the socket see the notepad state on its own before the volume change.
        tokio::time::sleep(Duration::from_millis(100)).await;
        f.live_tx.send(crate::audio::LiveState { volume: Some(37), ..foreground(Some("notepad.exe")) }).unwrap();
        assert_eq!(live_json(next_msg(&mut ws).await)["volume"], 37);
    }

    #[tokio::test]
    async fn live_closes_all_sockets_after_new_code() {
        let f = fx();
        let t1 = pair(&f).await;
        let t2 = pair(&f).await;
        let addr = live_server(&f).await;
        let mut a = live_connect(addr, Some(&t1)).await;
        let mut b = live_connect(addr, Some(&t2)).await;
        live_json(next_msg(&mut a).await);
        live_json(next_msg(&mut b).await);
        f.state.pairing.lock().unwrap().new_code().unwrap();
        // No live state event: the pairing channel alone must close both.
        assert_not_paired(msg_within_a_second(&mut a).await);
        assert_not_paired(msg_within_a_second(&mut b).await);
    }

    /// Real clock on purpose: a paused clock would run the 5 s recheck at once and hide a missing wake-up.
    async fn msg_within_a_second(ws: &mut Ws) -> WsMsg {
        tokio::time::timeout(Duration::from_secs(1), ws.next()).await.expect("no message within 1 s").expect("stream ended").expect("ws error")
    }

    async fn pair_as(f: &Fx, extra: Value) -> String {
        let mut body = extra;
        body["code"] = json!(f.state.pairing.lock().unwrap().code());
        let (s, v, _) = call(f, "POST", "/api/pair", None, Some(&body.to_string())).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["token"].as_str().unwrap().to_owned()
    }

    /// The editor's device list as JSON and as raw text.
    async fn list_devices(f: &Fx) -> (Value, String) {
        let (s, v, _, text) = send(f, LOCAL, editor_req(f, "GET", "/api/editor/devices", None)).await;
        assert_eq!(s, StatusCode::OK);
        (v, text)
    }

    async fn device_id(f: &Fx, label: &str) -> String {
        let (list, _) = list_devices(f).await;
        let device = list.as_array().unwrap().iter().find(|d| d["label"] == label).expect("device listed");
        device["id"].as_str().unwrap().to_owned()
    }

    const UNPAIRED: &str = "This device is no longer paired";
    const BAD_LABEL: &str = "Use 1 to 32 characters without control characters.";

    #[tokio::test]
    async fn pair_labels_from_fixed_list_only() {
        for (extra, label) in [
            (json!({ "device": "ipad", "standalone": true }), "iPad (Home Screen)"),
            (json!({ "device": "desktop" }), "Computer"),
            (json!({}), "Device"),
            (json!({ "device": 5, "standalone": "yes" }), "Device"),
            (json!({ "device": "<b>iPad</b>" }), "Device"),
            (json!({ "device": "x".repeat(4_000) }), "Device"),
        ] {
            let f = fx();
            pair_as(&f, extra.clone()).await;
            let (list, text) = list_devices(&f).await;
            assert_eq!(list.as_array().unwrap().len(), 1);
            assert_eq!(list[0]["label"], label, "{extra}");
            assert!(!text.contains("<b>"), "{text}");
        }
    }

    #[tokio::test]
    async fn device_list_has_no_tokens() {
        let f = fx();
        let tokens = [pair_as(&f, json!({ "device": "ipad" })).await, pair(&f).await];
        let (list, text) = list_devices(&f).await;
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 2);
        for device in list {
            let mut keys: Vec<_> = device.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, ["id", "label", "last_seen", "online", "paired_at"]);
        }
        for token in &tokens {
            assert!(!text.contains(token.as_str()));
        }
    }

    #[tokio::test]
    async fn device_list_shows_online_while_socket_open() {
        let f = fx();
        let t = pair(&f).await;
        assert_eq!(list_devices(&f).await.0[0]["online"], false);
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut ws).await);
        assert_eq!(list_devices(&f).await.0[0]["online"], true);
        assert!(f.state.pairing.lock().unwrap().seen(&t, 0));
        ws.close(None).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let (list, _) = list_devices(&f).await;
            if list[0]["online"] == false {
                assert!(list[0]["last_seen"].as_u64().unwrap() > 0, "closing sets last seen");
                break;
            }
            assert!(Instant::now() < deadline, "still online 1 s after closing");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn fifth_live_socket_closes_the_oldest() {
        let f = fx();
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut sockets = Vec::new();
        for _ in 0..5 {
            let mut ws = live_connect(addr, Some(&t)).await;
            live_json(next_msg(&mut ws).await);
            sockets.push(ws);
        }
        let first = tokio::time::timeout(Duration::from_secs(1), sockets[0].next()).await.expect("no close within 1 s");
        match first.expect("stream ended").expect("ws error") {
            WsMsg::Close(Some(frame)) => {
                assert_eq!(u16::from(frame.code), 4002);
                assert_eq!(frame.reason.as_str(), "Too many connections");
            }
            other => panic!("expected close 4002, got {other:?}"),
        }
        f.live_tx.send(crate::audio::LiveState { volume: Some(11), ..Default::default() }).unwrap();
        for ws in &mut sockets[1..] {
            assert_eq!(live_json(next_msg(ws).await)["volume"], 11);
        }
        assert_eq!(list_devices(&f).await.0[0]["online"], true);
    }

    /// `head` padded with spaces to exactly `len` bytes of valid JSON (whitespace before the closing brace).
    fn padded(head: &str, len: usize) -> String {
        let body = head.strip_suffix('}').unwrap();
        format!("{body}{}}}", " ".repeat(len - body.len() - 1))
    }

    #[tokio::test]
    async fn body_limits() {
        let f = fx();
        let code = f.state.pairing.lock().unwrap().code().to_owned();
        let pair_body = padded(&json!({ "code": code, "device": "iPad" }).to_string(), 4097);
        let (s, _, _) = call(&f, "POST", "/api/pair", None, Some(&pair_body)).await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(!f.state.pairing.lock().unwrap().has_devices());

        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (s, _, _) = press_with_revision(&f, Some(&t), &padded(r#"{"id":0}"#, 4097), &rev).await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(f.calls.lock().unwrap().is_empty());
        let (s, _, _) = press_with_revision(&f, Some(&t), &padded(r#"{"id":0}"#, 4096), &rev).await;
        assert_eq!(s, StatusCode::OK);

        let before = std::fs::read(&f.cfg).unwrap();
        let got = get_config(&f).await;
        let mut config = got["config"].clone();
        config["pages"][0]["name"] = json!("Renamed");
        let save = padded(&json!({ "rev": got["rev"], "config": config }).to_string(), 1_048_577);
        let (s, v, _, text) = send(&f, LOCAL, editor_req(&f, "PUT", "/api/editor/config", Some(&save))).await;
        assert_eq!((s, v), (StatusCode::PAYLOAD_TOO_LARGE, json!({ "error": "The configuration can be at most 1 MB" })));
        assert_eq!(text, r#"{"error":"The configuration can be at most 1 MB"}"#);
        assert_eq!(std::fs::read(&f.cfg).unwrap(), before);
    }

    #[tokio::test]
    async fn big_valid_config_still_saves() {
        let f = fx();
        let got = get_config(&f).await;
        let mut config = got["config"].clone();
        let text = "ü".repeat(config::MAX_TEXT_CHARS);
        let buttons: Vec<Value> = (0..40).map(|i| json!({ "label": format!("T{i}"), "action": "text", "text": text })).collect();
        config["pages"] = (1..=20).map(|n| json!({ "name": format!("P{n}"), "buttons": buttons })).collect();
        let save = json!({ "rev": got["rev"], "config": config }).to_string();
        assert!((800_000..=1_048_576).contains(&save.len()), "{} bytes", save.len());
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "PUT", "/api/editor/config", Some(&save))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(f.state.deck.lock().unwrap().pages.len(), 20);
    }

    #[tokio::test]
    async fn rename_device_rules() {
        let f = fx();
        pair(&f).await;
        let id = device_id(&f, "Device").await;
        let uri = format!("/api/editor/devices/{id}");
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "PATCH", &uri, Some(r#"{"label":"  Küche  "}"#))).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!((&v["id"], &v["label"], &v["online"]), (&json!(id), &json!("Küche"), &json!(false)));
        assert_eq!(list_devices(&f).await.0[0], v);

        let bodies = [
            Some(json!({ "label": "" }).to_string()),
            Some(json!({ "label": "a".repeat(33) }).to_string()),
            Some(json!({ "label": "a\nb" }).to_string()),
            Some(r#"{"label":5}"#.to_owned()),
            Some("{}".to_owned()),
            Some("not json".to_owned()),
            None,
        ];
        for body in bodies {
            let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "PATCH", &uri, body.as_deref())).await;
            assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({ "error": BAD_LABEL })), "{body:?}");
        }
        assert_eq!(list_devices(&f).await.0[0]["label"], "Küche");

        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "PATCH", "/api/editor/devices/0000000000000000", Some(r#"{"label":"Kitchen"}"#))).await;
        assert_eq!((s, v), (StatusCode::NOT_FOUND, json!({ "error": UNPAIRED })));
    }

    #[tokio::test]
    async fn unpair_closes_only_that_socket_within_a_second() {
        let f = fx();
        let ta = pair_as(&f, json!({ "device": "ipad" })).await;
        let tb = pair_as(&f, json!({ "device": "desktop" })).await;
        let id = device_id(&f, "iPad").await;
        let addr = live_server(&f).await;
        let mut a = live_connect(addr, Some(&ta)).await;
        let mut b = live_connect(addr, Some(&tb)).await;
        live_json(next_msg(&mut a).await);
        live_json(next_msg(&mut b).await);

        let (s, _, _, body) = send(&f, LOCAL, editor_req(&f, "DELETE", &format!("/api/editor/devices/{id}"), None)).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert!(body.is_empty());
        // No live state event: the pairing channel alone must close A.
        assert_not_paired(msg_within_a_second(&mut a).await);
        f.live_tx.send(crate::audio::LiveState { volume: Some(9), ..Default::default() }).unwrap();
        assert_eq!(live_json(next_msg(&mut b).await)["volume"], 9);
    }

    #[tokio::test]
    async fn unpaired_token_presses_401() {
        let f = fx();
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let id = device_id(&f, "Device").await;
        let (s, _, _, _) = send(&f, LOCAL, editor_req(&f, "DELETE", &format!("/api/editor/devices/{id}"), None)).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, _, _) = press_with_revision(&f, Some(&t), r#"{"id":0}"#, &rev).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert!(f.calls.lock().unwrap().is_empty());
        assert!(list_devices(&f).await.0.as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn unpair_unknown_is_404_and_save_failure_is_500() {
        let f = fx();
        let t = pair(&f).await;
        let id = device_id(&f, "Device").await;
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "DELETE", "/api/editor/devices/0000000000000000", None)).await;
        assert_eq!((s, v), (StatusCode::NOT_FOUND, json!({ "error": UNPAIRED })));

        let state_path = f.cfg.with_file_name("state.json");
        std::fs::remove_file(&state_path).unwrap();
        std::fs::create_dir(&state_path).unwrap();
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "DELETE", &format!("/api/editor/devices/{id}"), None)).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(v["error"].as_str().unwrap().starts_with("Could not save: "), "{v}");
        let (s, _, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(list_devices(&f).await.0[0]["id"], id);
    }

    #[tokio::test]
    async fn device_routes_require_editor_checks() {
        let f = fx();
        pair(&f).await;
        let id = device_id(&f, "Device").await;
        let item = format!("/api/editor/devices/{id}");
        let port = f.state.port;
        let secret = f.state.editor_secret();
        let flipped = format!("{}{}", &secret[..63], if secret.ends_with('0') { '1' } else { '0' });
        let label = Some(r#"{"label":"Hacked"}"#);
        let routes = [("GET", "/api/editor/devices", None), ("PATCH", item.as_str(), label), ("DELETE", item.as_str(), None)];
        let before = list_devices(&f).await.0;
        let with = |method: &str, uri: &str, body: Option<&str>, name: &str, value: Option<String>| {
            let mut r = editor_req(&f, method, uri, body);
            match value {
                Some(value) => r.headers_mut().insert(axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(), value.parse().unwrap()),
                None => r.headers_mut().remove(name),
            };
            r
        };
        for (method, uri, body) in routes {
            let mut cases = vec![
                ("no secret", LOCAL, with(method, uri, body, "x-tapamori-editor", None)),
                ("wrong secret", LOCAL, with(method, uri, body, "x-tapamori-editor", Some(flipped.clone()))),
                ("remote peer", REMOTE, editor_req(&f, method, uri, body)),
                ("foreign host", LOCAL, with(method, uri, body, "host", Some(format!("evil.com:{port}")))),
            ];
            if method != "GET" {
                cases.push(("foreign origin", LOCAL, with(method, uri, body, "origin", Some("http://evil.example".to_owned()))));
            }
            for (name, peer, req) in cases {
                let (s, _, _, text) = send(&f, peer, req).await;
                assert_eq!(s, StatusCode::NOT_FOUND, "{method} {name}");
                assert!(text.is_empty(), "{method} {name}");
                assert_eq!(list_devices(&f).await.0, before, "{method} {name}");
            }
        }
        let origin = Some(format!("http://127.0.0.1:{port}"));
        for ((method, uri, body), status) in routes.into_iter().zip([StatusCode::OK, StatusCode::OK, StatusCode::NO_CONTENT]) {
            let (s, _, _, _) = send(&f, LOCAL, with(method, uri, body, "origin", origin.clone())).await;
            assert_eq!(s, status, "{method}");
        }
    }

    #[tokio::test]
    async fn last_seen_follows_requests() {
        let f = fx();
        let t = pair(&f).await;
        assert!(f.state.pairing.lock().unwrap().seen(&t, 0));
        assert_eq!(list_devices(&f).await.0[0]["last_seen"], 0);
        let (s, _, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(list_devices(&f).await.0[0]["last_seen"].as_u64().unwrap() > 0);
    }

    #[tokio::test]
    async fn live_rejects_oversized_first_message() {
        let f = fx();
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/live")).await.unwrap();
        // A valid token padded past 256 bytes: only the size cap stops it from being served.
        let _ = ws.send(WsMsg::text(json!({ "token": t, "pad": "x".repeat(200) }).to_string())).await;
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(3), ws.next()).await.expect("socket stayed open") {
                Some(Ok(WsMsg::Text(text))) => panic!("served state: {text}"),
                Some(Ok(WsMsg::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            }
        }
    }

    #[tokio::test]
    async fn live_times_out_without_token() {
        let f = fx();
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, None).await;
        assert_not_paired(next_msg(&mut ws).await);
    }

    /// The socket from source address `from`, or the HTTP status that refused the upgrade.
    async fn live_upgrade(addr: SocketAddr, from: [u8; 4], origin: Option<&str>) -> Result<Ws, StatusCode> {
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Error};
        let mut req = format!("ws://{addr}/api/live").into_client_request().unwrap();
        if let Some(origin) = origin {
            req.headers_mut().insert("origin", origin.parse().unwrap());
        }
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::from((from, 0))).unwrap();
        let stream = socket.connect(addr).await.unwrap();
        match tokio_tungstenite::client_async(req, tokio_tungstenite::MaybeTlsStream::Plain(stream)).await {
            Ok((ws, _)) => Ok(ws),
            Err(Error::Http(res)) => Err(StatusCode::from_u16(res.status().as_u16()).unwrap()),
            Err(e) => panic!("{e}"),
        }
    }

    async fn pending_from(addr: SocketAddr, from: [u8; 4], n: usize) -> Vec<Ws> {
        let all = futures_util::future::join_all((0..n).map(|_| live_upgrade(addr, from, None))).await;
        all.into_iter().map(|ws| ws.expect("a pending slot")).collect()
    }

    #[tokio::test]
    async fn live_caps_pending_upgrades_per_peer() {
        let f = fx();
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        // An authenticated socket gives its slot back.
        let mut paired = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut paired).await);
        let pending = pending_from(addr, LOCAL, MAX_PENDING_LIVE_PER_IP).await;
        assert_eq!(live_upgrade(addr, LOCAL, None).await.err(), Some(StatusCode::SERVICE_UNAVAILABLE));
        // One busy peer leaves the others room.
        let mut other = live_upgrade(addr, [127, 0, 0, 2], None).await.expect("a second peer");
        other.send(WsMsg::text(json!({ "token": t }).to_string())).await.unwrap();
        live_json(next_msg(&mut other).await);
        // The token deadline frees the slots.
        for mut ws in pending {
            assert_not_paired(next_msg(&mut ws).await);
        }
        let mut ws = live_upgrade(addr, LOCAL, None).await.expect("a slot again");
        ws.send(WsMsg::text(json!({ "token": t }).to_string())).await.unwrap();
        live_json(next_msg(&mut ws).await);
    }

    #[tokio::test]
    async fn live_caps_pending_upgrades_globally() {
        let f = fx();
        // The slots are held here, not by sockets that would race the token deadline on a slow runner.
        let pending = PendingLive::default();
        let _held: Vec<PendingSlot> = (0..MAX_PENDING_LIVE)
            .map(|i| PendingSlot::take(&pending, IpAddr::from([127, 0, 1, (i / MAX_PENDING_LIVE_PER_IP) as u8 + 1])).expect("a free slot"))
            .collect();
        let addr = serve(Router::new().route("/api/live", get(live).layer(Extension(pending))).with_state(f.state.clone())).await;
        assert_eq!(live_upgrade(addr, [127, 0, 2, 1], None).await.err(), Some(StatusCode::SERVICE_UNAVAILABLE));
    }

    #[tokio::test]
    async fn live_rejects_a_foreign_origin() {
        let f = fx();
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        for origin in ["http://evil.example", "null", &format!("https://{addr}")] {
            assert_eq!(live_upgrade(addr, LOCAL, Some(origin)).await.err(), Some(StatusCode::FORBIDDEN), "{origin}");
        }
        let mut ws = live_upgrade(addr, LOCAL, Some(&format!("http://{addr}"))).await.expect("own origin");
        ws.send(WsMsg::text(json!({ "token": t }).to_string())).await.unwrap();
        live_json(next_msg(&mut ws).await);
    }

    const LAN: [u8; 4] = [192, 168, 1, 9];
    const HTTPS_ONLY: &str = "Tapamori uses a secure connection now. Open the address again to set it up.";

    fn lan_get(uri: &str) -> Request<Body> {
        Request::builder().uri(uri).header("host", "192.168.1.2:7995").body(Body::empty()).unwrap()
    }

    fn ws_get(uri: &str) -> Request<Body> {
        Request::builder()
            .uri(uri)
            .header("host", "192.168.1.2:7995")
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn plain_http_lan_gets_only_setup_routes_when_https_on() {
        let f = fx();
        set_https(&f.state, true).unwrap();
        let (s, _, _, body) = send(&f, LAN, lan_get("/")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("data-tapamori-setup"), "{body}");
        for uri in ["/secure.js", "/secure-core.js", "/app.css", "/icon.png", "/icon-192.png", "/icon-512.png", "/icons.svg"] {
            let (s, _, _) = send_raw(&f, LAN, lan_get(uri)).await;
            assert_eq!(s, StatusCode::OK, "{uri}");
        }
        let (s, h, der) = send_raw(&f, LAN, lan_get("/tapamori-ca.crt")).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h["content-type"], "application/x-x509-ca-cert");
        let (_, ca) = x509_parser::parse_x509_certificate(&der).unwrap();
        assert!(ca.is_ca());
        for uri in ["/api/deck", "/app.js", "/manifest.webmanifest", "/edit", "/api/editor/status", "/api/tls-check"] {
            let (s, v, _, _) = send(&f, LAN, lan_get(uri)).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{uri}");
            assert_eq!(v["error"], HTTPS_ONLY, "{uri}");
        }
        let pair = Request::builder().method("POST").uri("/api/pair").header("content-type", "application/json").body(Body::from(r#"{"code":"000000"}"#)).unwrap();
        assert_eq!(send(&f, LAN, pair).await.0, StatusCode::FORBIDDEN);
        let (s, v, _, _) = send(&f, LAN, ws_get("/api/live")).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        assert_eq!(v["error"], HTTPS_ONLY);
    }

    #[tokio::test]
    async fn loopback_plain_http_unchanged_when_https_on() {
        let f = fx();
        f.state.https.send_replace(true);
        let port = f.state.port;
        let page = Request::builder().uri("/edit").header("host", format!("127.0.0.1:{port}")).body(Body::empty()).unwrap();
        let (s, _, _, body) = send(&f, LOCAL, page).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("/editor.js"));
        let (s, _, _, body) = send(&f, LOCAL, lan_get("/")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("/app.js") && !body.contains("data-tapamori-setup"));
        assert_eq!(send(&f, LOCAL, lan_get("/api/deck")).await.0, StatusCode::UNAUTHORIZED);
        let (s, _, _, _) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/status", None)).await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn editor_status_shows_the_ca_fingerprint_once_https_made_it() {
        let f = fx();
        let (_, v, _, _) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/status", None)).await;
        assert!(v["ca_fingerprint"].is_null(), "{v}");
        set_https(&f.state, true).unwrap();
        let der = f.state.certs.lock().unwrap().as_ref().unwrap().ca_der().to_vec();
        let (_, v, _, _) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/status", None)).await;
        assert_eq!(v["ca_fingerprint"], tls::fingerprint(&der));
    }

    #[tokio::test]
    async fn tls_peer_gets_everything_and_tls_check_has_cors() {
        let f = fx();
        f.state.https.send_replace(true);
        let tls = Peer { addr: SocketAddr::from(([192, 168, 1, 2], 5555)), tls: true };
        let (s, h, body) = send_peer(&f, tls, lan_get("/api/tls-check")).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(h["access-control-allow-origin"], "http://192.168.1.2:7995");
        assert!(body.is_empty());
        let (s, _, body) = send_peer(&f, tls, lan_get("/")).await;
        assert_eq!(s, StatusCode::OK);
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains("/app.js") && body.contains("/secure-core.js") && !body.contains("data-tapamori-setup"));
        assert_eq!(send_peer(&f, tls, lan_get("/app.js")).await.0, StatusCode::OK);
        assert_eq!(send_peer(&f, tls, lan_get("/api/deck")).await.0, StatusCode::UNAUTHORIZED);
        // Plain HTTP never answers the check, so the setup page only sees it through a trusted certificate.
        assert_eq!(send(&f, LOCAL, lan_get("/api/tls-check")).await.0, StatusCode::NOT_FOUND);
    }

    fn authed(method: &str, uri: &str, token: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "192.168.1.2:7995")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn rotate_issues_new_token_keeps_device_and_revokes_old() {
        let f = fx();
        f.state.https.send_replace(true);
        let old = pair(&f).await;
        let before = f.state.pairing.lock().unwrap().devices();
        let tls = Peer { addr: SocketAddr::from(([192, 168, 1, 2], 5555)), tls: true };
        let (s, _, body) = send_peer(&f, tls, authed("POST", "/api/token/rotate", &old)).await;
        assert_eq!(s, StatusCode::OK);
        let new = serde_json::from_slice::<Value>(&body).unwrap()["token"].as_str().unwrap().to_owned();
        assert!(new.len() == 64 && new.bytes().all(|b| b.is_ascii_hexdigit()) && new != old);
        assert_eq!(send_peer(&f, tls, authed("GET", "/api/deck", &old)).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(send_peer(&f, tls, authed("GET", "/api/deck", &new)).await.0, StatusCode::OK);
        let after = f.state.pairing.lock().unwrap().devices();
        assert_eq!(after.len(), 1);
        assert_eq!((&after[0].id, &after[0].label, after[0].paired_at), (&before[0].id, &before[0].label, before[0].paired_at));
        // Saved: a restart keeps the new token and not the old one.
        let (reloaded, _) = Pairing::load_or_create(&f.cfg.with_file_name("state.json")).unwrap();
        assert!(reloaded.is_paired(&new) && !reloaded.is_paired(&old));
        // The old token is unknown now: 401, like every authed route.
        assert_eq!(send_peer(&f, tls, authed("POST", "/api/token/rotate", &old)).await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn rotate_refused_over_plain_http() {
        let f = fx();
        let t = pair(&f).await;
        for https in [false, true] {
            f.state.https.send_replace(https);
            for peer in [LOCAL, LAN] {
                assert_eq!(send(&f, peer, authed("POST", "/api/token/rotate", &t)).await.0, StatusCode::FORBIDDEN, "{peer:?} https={https}");
            }
        }
        assert!(f.state.pairing.lock().unwrap().is_paired(&t));
    }

    #[test]
    fn same_origin_uses_connection_scheme() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "192.168.1.2:7995".parse().unwrap());
        assert!(same_origin(&h, true) && same_origin(&h, false), "no Origin");
        h.insert(header::ORIGIN, "http://192.168.1.2:7995".parse().unwrap());
        assert!(!same_origin(&h, true));
        assert!(same_origin(&h, false));
        h.insert(header::ORIGIN, "https://192.168.1.2:7995".parse().unwrap());
        assert!(same_origin(&h, true));
        assert!(!same_origin(&h, false));
    }

    #[tokio::test]
    async fn https_off_behaves_like_before() {
        let f = fx();
        assert!(!*f.state.https.borrow());
        let (s, _, _, body) = send(&f, LAN, lan_get("/")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("/app.js") && !body.contains("data-tapamori-setup"));
        assert_eq!(send(&f, LAN, lan_get("/api/deck")).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(send(&f, LAN, lan_get("/app.js")).await.0, StatusCode::OK);
        assert_eq!(send(&f, LAN, lan_get("/api/tls-check")).await.0, StatusCode::NOT_FOUND);
        // No certificate yet: nothing to download.
        assert_eq!(send(&f, LAN, lan_get("/tapamori-ca.crt")).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn editor_save_turns_https_on_and_off_live() {
        let f = fx();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["https"] = json!(true);
        let (s, saved) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK, "{saved}");
        assert_eq!(saved["restart"], false);
        assert!(*f.state.https.borrow());
        assert!(f.state.certs.lock().unwrap().is_some());
        assert!(f.cfg.with_file_name("tapamori-ca.crt").exists());
        assert!(std::fs::read_to_string(&f.cfg).unwrap().contains("https = true"));
        assert_eq!(get_config(&f).await["config"]["https"], true);
        config["https"] = json!(false);
        let (s, _) = put_config(&f, &saved["rev"], &config).await;
        assert_eq!(s, StatusCode::OK);
        assert!(!*f.state.https.borrow());
    }

    #[tokio::test]
    async fn editor_save_keeps_https_off_when_the_certificate_fails() {
        let f = fx();
        // A folder where the key file goes: the CA cannot be written.
        std::fs::create_dir(f.cfg.with_file_name("tapamori-ca.key")).unwrap();
        let before = std::fs::read(&f.cfg).unwrap();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["https"] = json!(true);
        let (s, body) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(body["error"].as_str().unwrap().starts_with("Could not set up HTTPS"), "{body}");
        assert!(!*f.state.https.borrow());
        assert_eq!(std::fs::read(&f.cfg).unwrap(), before);
    }

    #[tokio::test]
    async fn turning_https_on_closes_plain_lan_live_sockets() {
        let f = fx();
        let t = pair(&f).await;
        // A real socket whose router sees a LAN peer over plain HTTP.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let lan_addr = listener.local_addr().unwrap();
        let app = router(f.state.clone()).layer(MockConnectInfo(plain(LAN)));
        tokio::spawn(async move { axum::serve(listener, app.into_make_service()).await.unwrap() });
        let mut lan = live_connect(lan_addr, Some(&t)).await;
        live_json(next_msg(&mut lan).await);
        let mut local = live_connect(live_server(&f).await, Some(&t)).await;
        live_json(next_msg(&mut local).await);
        f.state.https.send_replace(true);
        match next_msg(&mut lan).await {
            WsMsg::Close(Some(frame)) => assert_eq!(u16::from(frame.code), 4003),
            other => panic!("expected close 4003, got {other:?}"),
        }
        // This PC's plain socket keeps its live state.
        f.live_tx.send(crate::audio::LiveState { volume: Some(12), ..Default::default() }).unwrap();
        assert_eq!(live_json(next_msg(&mut local).await)["volume"], 12);
    }

    #[tokio::test]
    async fn https_on_without_certificate_fails_closed() {
        let f = fx();
        let key = f.cfg.with_file_name("tapamori-ca.key");
        std::fs::create_dir(&key).unwrap();
        let error = set_https(&f.state, true).unwrap_err();
        assert!(error.starts_with("HTTPS could not start: "), "{error}");
        assert!(*f.state.https.borrow() && f.state.certs.lock().unwrap().is_none());
        // The LAN gets the setup page and nothing else.
        let (s, _, _, body) = send(&f, LAN, lan_get("/")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("data-tapamori-setup"), "{body}");
        for uri in ["/api/deck", "/app.js", "/api/editor/status"] {
            let (s, v, _, _) = send(&f, LAN, lan_get(uri)).await;
            assert_eq!((s, &v["error"]), (StatusCode::FORBIDDEN, &json!(HTTPS_ONLY)), "{uri}");
        }
        let pair = Request::builder().method("POST").uri("/api/pair").header("content-type", "application/json").body(Body::from(r#"{"code":"000000"}"#)).unwrap();
        assert_eq!(send(&f, LAN, pair).await.0, StatusCode::FORBIDDEN);
        assert_eq!(send(&f, LAN, ws_get("/api/live")).await.0, StatusCode::FORBIDDEN);
        // This PC's editor still works and shows why.
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/status", None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["error"], json!(error));
        // A save that can make the certificate turns TLS on and clears the error.
        std::fs::remove_dir(&key).unwrap();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["https"] = json!(true);
        let (s, saved) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK, "{saved}");
        assert!(f.state.certs.lock().unwrap().is_some());
        let (_, v, _, _) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/status", None)).await;
        assert!(v["error"].is_null(), "{v}");
    }

    const INTEGRATION_TOML: &str = "[obs]\npassword = 'hunter2-obs'\n\
        [[page]]\nname='Main'\n\
        [[page.button]]\nlabel='Scene'\nicon='S'\naction='obs_scene'\ntarget='Spiel'\n\
        [[page.button]]\nlabel='Record'\nicon='R'\naction='obs_record'\n\
        [[page.button]]\nlabel='Stream'\nicon='T'\naction='obs_stream'\n\
        [[page.button]]\nlabel='Mic'\nicon='M'\naction='obs_mute'\ntarget='Mic'\n\
        [[page.button]]\nlabel='Mute'\nicon='V'\naction='mute'\n";
    fn fx_integration() -> Fx {
        fx_with(INTEGRATION_TOML, config::parse(INTEGRATION_TOML).unwrap())
    }

    #[tokio::test]
    async fn editor_get_hides_passwords() {
        let f = fx_integration();
        let (s, v, _, body) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/config", None)).await;
        assert_eq!(s, StatusCode::OK);
        assert!(!body.contains("hunter2"), "{body}");
        let c = &v["config"];
        assert_eq!(c["obs"]["password"], Value::Null);
        assert_eq!(c["obs"]["password_set"], true);
        assert!(c.get("adguard").is_none(), "{c}");
    }

    #[tokio::test]
    async fn editor_put_keeps_unchanged_password() {
        let f = fx_integration();
        let saved = || std::fs::read_to_string(&f.cfg).unwrap();
        let no_secret = |r: &Value| assert!(!r.to_string().contains("hunter2") && !r.to_string().contains("neu-pw"), "{r}");

        let v = get_config(&f).await;
        let (s, r) = put_config(&f, &v["rev"], &v["config"]).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        no_secret(&r);
        assert!(saved().contains("password = \"hunter2-obs\""), "{}", saved());

        let v = get_config(&f).await;
        no_secret(&v);
        let mut config = v["config"].clone();
        config["obs"]["clear_password"] = json!(true);
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        no_secret(&r);
        assert!(!saved().contains("hunter2-obs"), "{}", saved());

        let v = get_config(&f).await;
        assert_eq!(v["config"]["obs"]["password_set"], false);
        let mut config = v["config"].clone();
        config["obs"]["password"] = json!("neu-pw");
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        no_secret(&r);
        assert!(saved().contains("password = \"neu-pw\""), "{}", saved());
        no_secret(&get_config(&f).await);
    }

    #[tokio::test]
    async fn editor_put_reconfigures_integrations() {
        let f = fx_integration();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["obs"]["url"] = json!("ws://127.0.0.1:4999");
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        assert_eq!(r["restart"], false);
        let settings = f.obs.settings.borrow().clone().expect("obs configured");
        assert_eq!(settings.url, "ws://127.0.0.1:4999");
        assert_eq!(settings.password.as_deref(), Some("hunter2-obs"), "an unchanged password survives the save");
    }

    #[tokio::test]
    async fn editor_put_rejects_action_without_section() {
        let f = fx_integration();
        let before = std::fs::read_to_string(&f.cfg).unwrap();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["obs"] = Value::Null;
        config["pages"][0]["buttons"] = json!([{ "label": "Rec", "action": "obs_record" }]);
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(r["error"], "`obs_record` needs an [obs] section");
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), before);
        assert!(!bak(&f).exists());
    }

    async fn obs_editor_call(
        f: &Fx,
        method: &str,
        path: &str,
        authorized: bool,
    ) -> (StatusCode, Value, String) {
        let mut req = editor_req(f, method, path, None);
        if !authorized {
            req.headers_mut().remove("x-tapamori-editor");
        }
        let app = router_with_obs_config(f.state.clone(), Some(f.cfg.with_file_name("appdata")))
            .layer(MockConnectInfo(plain(LOCAL)));
        let response = app.oneshot(req).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        let text = std::str::from_utf8(&bytes).unwrap().to_owned();
        (
            parts.status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            text,
        )
    }

    fn obs_editor_fixture() -> Fx {
        let src = "port = 0\n[[button]]\nlabel='Mute'\naction='mute'\n";
        fx_with(src, config::parse(src).unwrap())
    }

    #[tokio::test]
    async fn editor_obs_pickers_use_fake_and_reject_disconnected_or_unauthorized_requests() {
        let fake = obs::fake::start("127.0.0.1:0", None).await;
        fake.set_input("Desk audio", Some(false));
        let mut f = obs_editor_fixture();
        let state = Arc::get_mut({
            f.app = Router::new();
            &mut f.state
        })
        .expect("fixture owns the state");
        state.obs = obs::spawn_with(obs::Timing::FAST);
        let paths = [
            (
                "/api/editor/obs/scenes",
                json!({"names": ["Szene B", "Szene A"]}),
            ),
            (
                "/api/editor/obs/inputs",
                json!({"names": ["Desk audio", "Mic"]}),
            ),
        ];
        for (path, _) in &paths {
            assert_eq!(
                obs_editor_call(&f, "GET", path, false).await.0,
                StatusCode::NOT_FOUND
            );
            let (status, data, _) = obs_editor_call(&f, "GET", path, true).await;
            assert_eq!(
                (status, data),
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({"error": "OBS is not connected"})
                )
            );
        }
        let mut state_rx = f.state.obs.subscribe();
        f.state.obs.configure(Some(obs::ObsSettings {
            url: fake.url.clone(),
            password: None,
            inputs: vec![],
            items: vec![],
            filters: vec![],
            volumes: vec![],
        }));
        let _ = tokio::time::timeout(Duration::from_secs(2), state_rx.wait_for(|s| s.is_some()))
            .await
            .unwrap()
            .unwrap();
        for (path, expected) in paths {
            let (status, data, _) = obs_editor_call(&f, "GET", path, true).await;
            assert_eq!((status, data), (StatusCode::OK, expected));
        }
        assert!(fake.requests().iter().any(
            |r| r["requestType"] == "GetInputMute" && r["requestData"]["inputName"] == "Camera"
        ));
    }

    #[tokio::test]
    async fn editor_obs_setup_enables_server_saves_credentials_and_keeps_unknown_keys() {
        let (_log, log) = log_capture();
        let f = obs_editor_fixture();
        let path = f
            .cfg
            .with_file_name("appdata")
            .join(OBS_CONFIG_RELATIVE_PATH);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = json!({
            "server_enabled": false, "server_port": 4466, "auth_required": false,
            "server_password": "", "other": {"items": [true, "keep"]}
        });
        std::fs::write(&path, original.to_string()).unwrap();
        let tapamori_before = std::fs::read(&f.cfg).unwrap();
        let req = "/api/editor/obs/setup";
        assert_eq!(
            obs_editor_call(&f, "POST", req, false).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(),
            original
        );

        let (status, data, text) = obs_editor_call(&f, "POST", req, true).await;
        assert_eq!(status, StatusCode::OK, "{data}");
        assert_eq!(
            data,
            json!({
                "enabled_server": true, "generated_password": true,
                "url": "ws://127.0.0.1:4466", "restart_obs": true, "warning": null
            })
        );
        let obs_contents = std::fs::read_to_string(&path).unwrap();
        assert!(obs_contents.starts_with("{\n  \"auth_required\": true,\n"));
        assert!(obs_contents.contains("\n  \"other\": {\n    \"items\": [\n      true,"));
        assert!(obs_contents.ends_with("\n}"));
        let obs_json: Value = serde_json::from_str(&obs_contents).unwrap();
        let password = obs_json["server_password"].as_str().unwrap();
        assert_eq!(password.len(), 16);
        assert!(password.bytes().all(|b| b.is_ascii_alphanumeric()));
        assert!(!text.contains(password));
        let mut expected = original;
        expected["server_enabled"] = json!(true);
        expected["auth_required"] = json!(true);
        expected["server_password"] = json!(password);
        assert_eq!(obs_json, expected);
        let tapamori = std::fs::read_to_string(&f.cfg).unwrap();
        let saved = config::parse(&tapamori).unwrap().obs.unwrap();
        assert_eq!(saved.url, "ws://127.0.0.1:4466");
        assert!(saved.password.as_deref() == Some(password));
        assert_eq!(std::fs::read(bak(&f)).unwrap(), tapamori_before);
        assert!(f
            .obs
            .settings
            .borrow()
            .as_ref()
            .is_some_and(|s| s.password.as_deref() == Some(password)));
        assert!(!get_config(&f).await.to_string().contains(password));

        let (status, data, text) = obs_editor_call(&f, "POST", req, true).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            data,
            json!({
                "enabled_server": false, "generated_password": false,
                "url": "ws://127.0.0.1:4466", "restart_obs": false, "warning": null
            })
        );
        assert!(!text.contains(password));
        assert!(std::fs::read_to_string(&path).unwrap() == obs_contents);
        assert_eq!(std::fs::read_to_string(&f.cfg).unwrap(), tapamori);
        assert_eq!(std::fs::read(bak(&f)).unwrap(), tapamori_before);
        let log = std::fs::read_to_string(log).unwrap();
        assert!(log.contains("[editor] saved OBS setup"));
        assert!(!log.contains(password));
    }

    #[tokio::test]
    async fn editor_obs_setup_rejects_missing_or_malformed_file_without_writes() {
        let f = obs_editor_fixture();
        let path = f
            .cfg
            .with_file_name("appdata")
            .join(OBS_CONFIG_RELATIVE_PATH);
        let original = std::fs::read(&f.cfg).unwrap();
        let req = "/api/editor/obs/setup";
        let (status, data, _) = obs_editor_call(&f, "POST", req, true).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(data["error"], "OBS is not installed on this PC or has never started. For OBS on another PC, enter its address and password by hand.");
        assert!(!path.exists());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for malformed in [
            "{malformed",
            "[]",
            r#"{"server_port": 65536}"#,
            r#"{"server_password": 123}"#,
        ] {
            std::fs::write(&path, malformed).unwrap();
            assert_eq!(
                obs_editor_call(&f, "POST", req, true).await.0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), malformed);
            assert_eq!(std::fs::read(&f.cfg).unwrap(), original);
            assert!(!bak(&f).exists());
        }
    }

    #[tokio::test]
    async fn editor_obs_setup_warns_when_already_enabled_without_authentication() {
        let src = "port = 0\n[obs]\nurl='ws://127.0.0.1:4466'\npassword='old'\n";
        let f = fx_with(src, config::parse(src).unwrap());
        let path = f
            .cfg
            .with_file_name("appdata")
            .join(OBS_CONFIG_RELATIVE_PATH);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original =
            r#"{"server_enabled":true,"auth_required":false,"server_password":"unused"}"#;
        std::fs::write(&path, original).unwrap();
        let (status, data, text) = obs_editor_call(&f, "POST", "/api/editor/obs/setup", true).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            data,
            json!({
                "enabled_server": false, "generated_password": false,
                "url": "ws://127.0.0.1:4455", "restart_obs": false,
                "warning": "OBS accepts connections without a password. Turn on authentication in OBS: Tools > WebSocket Server Settings."
            })
        );
        assert!(!text.contains("unused"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let saved = config::parse(&std::fs::read_to_string(&f.cfg).unwrap())
            .unwrap()
            .obs
            .unwrap();
        assert_eq!(saved.url, "ws://127.0.0.1:4455");
        assert!(saved.password.is_none());
    }

    #[tokio::test]
    async fn editor_obs_setup_treats_null_password_as_missing() {
        let f = obs_editor_fixture();
        let path = f
            .cfg
            .with_file_name("appdata")
            .join(OBS_CONFIG_RELATIVE_PATH);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"server_enabled":true,"auth_required":true,"server_password":null}"#,
        )
        .unwrap();
        let (status, data, text) = obs_editor_call(&f, "POST", "/api/editor/obs/setup", true).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            data,
            json!({
                "enabled_server": false, "generated_password": true, "restart_obs": true,
                "url": "ws://127.0.0.1:4455", "warning": null
            })
        );
        let obs_json: Value = serde_json::from_reader(std::fs::File::open(&path).unwrap()).unwrap();
        let password = obs_json["server_password"].as_str().unwrap();
        assert_eq!(password.len(), 16);
        assert!(password.bytes().all(|b| b.is_ascii_alphanumeric()));
        assert!(!text.contains(password));
        let saved = config::parse(&std::fs::read_to_string(&f.cfg).unwrap())
            .unwrap()
            .obs
            .unwrap();
        assert!(saved.password.as_deref() == Some(password));
    }

    #[tokio::test]
    async fn editor_obs_setup_accepts_crlf_and_bom_and_keeps_unknown_keys() {
        for raw in [
            "{\r\n  \"server_enabled\": false,\r\n  \"other\": [1]\r\n}".to_owned(),
            "\u{feff}{\"server_enabled\": false, \"other\": [1]}".to_owned(),
        ] {
            let f = obs_editor_fixture();
            let path = f.cfg.with_file_name("appdata").join(OBS_CONFIG_RELATIVE_PATH);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, raw).unwrap();
            let (status, data, _) = obs_editor_call(&f, "POST", "/api/editor/obs/setup", true).await;
            assert_eq!(status, StatusCode::OK, "{data}");
            let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["other"], json!([1]));
            assert_eq!(saved["server_enabled"], json!(true));
        }
    }

    #[tokio::test]
    async fn editor_obs_setup_reuses_stored_password_when_enabling_authentication() {
        let f = obs_editor_fixture();
        let path = f
            .cfg
            .with_file_name("appdata")
            .join(OBS_CONFIG_RELATIVE_PATH);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let password = "obs-existing-password";
        std::fs::write(
            &path,
            json!({
                "server_enabled": false, "auth_required": false, "server_password": password
            })
            .to_string(),
        )
        .unwrap();
        let (status, data, text) = obs_editor_call(&f, "POST", "/api/editor/obs/setup", true).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            data,
            json!({
                "enabled_server": true, "generated_password": false, "restart_obs": true,
                "url": "ws://127.0.0.1:4455", "warning": null
            })
        );
        let obs_json: Value = serde_json::from_reader(std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(obs_json["auth_required"], true);
        assert_eq!(obs_json["server_enabled"], true);
        assert!(obs_json["server_password"] == password);
        assert!(!text.contains(password));
        let saved = config::parse(&std::fs::read_to_string(&f.cfg).unwrap())
            .unwrap()
            .obs
            .unwrap();
        assert!(saved.password.as_deref() == Some(password));
    }

    #[tokio::test]
    async fn editor_obs_setup_retry_reuses_password_after_tapamori_save_fails() {
        let f = obs_editor_fixture();
        let path = f
            .cfg
            .with_file_name("appdata")
            .join(OBS_CONFIG_RELATIVE_PATH);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"server_enabled":false,"auth_required":true}"#).unwrap();
        let before = std::fs::read(&f.cfg).unwrap();
        let blocked = f.cfg.with_extension("toml.tmp");
        std::fs::create_dir(&blocked).unwrap();

        let req = "/api/editor/obs/setup";
        let (status, data, _) = obs_editor_call(&f, "POST", req, true).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(data["error"]
            .as_str()
            .unwrap()
            .contains("Restart OBS after retrying setup"));
        assert_eq!(std::fs::read(&f.cfg).unwrap(), before);
        assert!(!bak(&f).exists());
        let prepared = std::fs::read(&path).unwrap();
        let file: Value = serde_json::from_slice(&prepared).unwrap();
        let password = file["server_password"].as_str().unwrap();
        assert!(!data.to_string().contains(password));

        std::fs::remove_dir(&blocked).unwrap();
        let (status, _, _) = obs_editor_call(&f, "POST", req, true).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(std::fs::read(&path).unwrap(), prepared);
        let saved = config::parse(&std::fs::read_to_string(&f.cfg).unwrap())
            .unwrap()
            .obs
            .unwrap();
        assert!(saved.password.as_deref() == Some(password));
    }

    type ObsAnswer = tokio::sync::oneshot::Sender<Result<ObsReply, ObsError>>;

    /// Moves the command side out of `f`, so a test can answer while a press still borrows `f`.
    fn take_commands(f: &mut Fx) -> tokio::sync::mpsc::Receiver<(ObsCommand, Option<obs::ObsSettings>, ObsAnswer)> {
        std::mem::replace(&mut f.obs.commands, tokio::sync::mpsc::channel(1).1)
    }

    /// Presses button `id` while OBS answers its single command with `answer`.
    async fn press_obs(
        f: &Fx,
        commands: &mut tokio::sync::mpsc::Receiver<(ObsCommand, Option<obs::ObsSettings>, ObsAnswer)>,
        t: &str,
        rev: &str,
        id: usize,
        answer: Result<(), ObsError>,
    ) -> (StatusCode, Value, ObsCommand) {
        let body = json!({ "id": id }).to_string();
        let ((s, v, _), cmd) = tokio::join!(press_with_revision(f, Some(t), &body, rev), async {
            let (cmd, _, reply) = tokio::time::timeout(Duration::from_secs(2), commands.recv()).await.expect("press reached OBS").expect("command");
            let _ = reply.send(answer.map(|()| ObsReply::Done));
            cmd
        });
        (s, v, cmd)
    }

    #[tokio::test]
    async fn deck_reports_integration_kind_and_target() {
        let f = fx_integration();
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let buttons = all_buttons(&v);
        let kinds: Vec<_> = buttons.iter().map(|b| b["kind"].clone()).collect();
        assert_eq!(kinds, [json!("obs_scene"), json!("obs_record"), json!("obs_stream"), json!("obs_mute"), json!("mute")]);
        assert_eq!(buttons[0]["target"], "Spiel");
        assert_eq!(buttons[3]["target"], "Mic");
        for b in [&buttons[1], &buttons[2], &buttons[4]] {
            assert!(b.get("target").is_none(), "{b}");
        }
        let body = call(&f, "GET", "/api/deck", Some(&t), None).await.1.to_string();
        for secret in ["hunter2", "password", "username"] {
            assert!(!body.contains(secret), "{secret} in {body}");
        }
    }

    #[tokio::test]
    async fn standard_buttons_have_no_target() {
        let f = fx();
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        for b in all_buttons(&v) {
            assert!(b.get("target").is_none(), "{b}");
        }
    }

    #[tokio::test]
    async fn press_obs_maps_to_commands() {
        let mut f = fx_integration();
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let expected = [
            ObsCommand::SetScene("Spiel".into()),
            ObsCommand::ToggleRecord,
            ObsCommand::ToggleStream,
            ObsCommand::ToggleMute("Mic".into()),
        ];
        for (id, want) in expected.into_iter().enumerate() {
            let (s, v, cmd) = press_obs(&f, &mut commands, &t, &rev, id, Ok(())).await;
            assert_eq!((s, v), (StatusCode::OK, json!({ "ok": true })));
            assert_eq!(cmd, want);
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn extended_obs_button_kinds_and_presses_use_the_obs_actor() {
        let cases = [
            ("obs_replay", ObsCommand::ToggleReplay, None),
            (
                "obs_replay_save",
                ObsCommand::SaveReplay,
                Some("OBS replay buffer is inactive"),
            ),
            ("obs_virtualcam", ObsCommand::ToggleVirtualCam, None),
            ("obs_studio", ObsCommand::ToggleStudio, None),
            (
                "obs_transition",
                ObsCommand::Transition,
                Some("OBS studio mode is off"),
            ),
            (
                "obs_record_pause",
                ObsCommand::ToggleRecordPause,
                Some("OBS is not recording"),
            ),
            ("obs_screenshot", ObsCommand::Screenshot, None),
        ];
        let mut src = String::from("port = 0\n[obs]\n");
        for (kind, _, _) in &cases {
            src.push_str(&format!("[[button]]\nlabel='{kind}'\naction='{kind}'\n"));
        }
        let mut f = fx_with(&src, config::parse(&src).unwrap());
        let t = pair(&f).await;
        let mut commands = take_commands(&mut f);
        let (_, deck, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let buttons = all_buttons(&deck);
        let rev = deck["rev"].as_str().unwrap();
        for (id, (kind, command, inactive)) in cases.into_iter().enumerate() {
            assert_eq!(buttons[id]["kind"], kind);
            assert_eq!(buttons[id]["cat"], "plugin");
            let answer = inactive.map_or(Ok(()), |message| Err(ObsError::Unavailable(message)));
            let (status, body, sent) = press_obs(&f, &mut commands, &t, rev, id, answer).await;
            assert_eq!(sent, command);
            if let Some(message) = inactive {
                assert_eq!(
                    (status, body),
                    (StatusCode::BAD_GATEWAY, json!({"error": message}))
                );
            } else {
                assert_eq!((status, body), (StatusCode::OK, json!({"ok": true})));
            }
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn press_obs_not_connected_is_503() {
        let mut f = fx_integration();
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (s, v, _) = press_obs(&f, &mut commands, &t, &rev, 1, Err(ObsError::NotConnected)).await;
        assert_eq!((s, v), (StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "OBS is not connected" })));
    }

    #[tokio::test]
    async fn press_obs_error_is_502_without_comment() {
        let mut f = fx_integration();
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let comment = "No source was found by the name of `Spiel`.";
        let (s, v, _) = press_obs(&f, &mut commands, &t, &rev, 0, Err(ObsError::Failed(comment.into()))).await;
        // OBS comments can name the scene or source, a target the deck never sends.
        assert_eq!((s, v), (StatusCode::BAD_GATEWAY, json!({ "error": "OBS rejected the request" })));
    }

    #[tokio::test]
    async fn press_obs_no_answer_is_504() {
        let mut f = fx_integration();
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let mut held = None;
        let ((s, v, _), ()) = tokio::join!(press_with_revision(&f, Some(&t), r#"{"id":2}"#, &rev), async {
            held = tokio::time::timeout(Duration::from_secs(2), commands.recv()).await.ok().flatten();
        });
        assert!(held.is_some());
        assert_eq!((s, v), (StatusCode::GATEWAY_TIMEOUT, json!({ "error": "OBS did not answer in time" })));
    }

    fn obs_state(scene: &str) -> Option<obs::ObsState> {
        Some(obs::ObsState {
            scene: Some(scene.into()),
            recording: true,
            streaming: false,
            replay: Some(true),
            virtualcam: Some(false),
            studio: None,
            record_paused: Some(true),
            inputs_muted: [("Mic".to_owned(), true), ("Other".to_owned(), false)].into(),
            ..obs::ObsState::default()
        })
    }

    #[tokio::test]
    async fn live_sends_obs() {
        let f = fx();
        let t = pair(&f).await;
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!(v["obs"], Value::Null);
        assert!(v.get("adguard").is_none(), "{v}");

        let f = fx_integration();
        let t = pair(&f).await;
        f.obs.state.send(obs_state("Spiel")).unwrap();
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        let mut texts = vec![live_text(next_msg(&mut ws).await)];
        let v: Value = serde_json::from_str(&texts[0]).unwrap();
        assert_eq!(
            v["obs"],
            json!({
                "scene": "Spiel", "recording": true, "streaming": false, "inputs_muted": { "Mic": true },
                "replay": true, "virtualcam": false, "studio": null, "record_paused": true,
                "items": [], "filters": [], "volumes": {}
            })
        );

        f.obs.state.send(obs_state("Geheim")).unwrap();
        texts.push(live_text(next_msg(&mut ws).await));
        let v: Value = serde_json::from_str(&texts[1]).unwrap();
        assert_eq!(v["obs"]["scene"], Value::Null);
        assert_eq!(v["obs"]["recording"], true);

        f.obs.state.send(None).unwrap();
        texts.push(live_text(next_msg(&mut ws).await));
        let v: Value = serde_json::from_str(&texts[2]).unwrap();
        assert_eq!(v["obs"], Value::Null);
        assert!(texts.iter().all(|t| !t.contains("Geheim") && !t.contains("Other")), "{texts:?}");
    }

    const ITEM_TOML: &str = "port = 0\n[obs]\n\
        [[button]]\nlabel='Cam'\naction='obs_source'\ntarget='Cam'\nscene='Game'\n\
        [[button]]\nlabel='Blur'\naction='obs_filter'\ntarget='Cam'\nfilter='Blur'\n";

    #[tokio::test]
    async fn deck_json_carries_scene_and_filter() {
        let f = fx_with(ITEM_TOML, config::parse(ITEM_TOML).unwrap());
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let buttons = all_buttons(&v);
        assert_eq!((buttons[0]["kind"].clone(), buttons[1]["kind"].clone()), (json!("obs_source"), json!("obs_filter")));
        assert_eq!((buttons[0]["target"].clone(), buttons[0]["scene"].clone()), (json!("Cam"), json!("Game")));
        assert_eq!((buttons[1]["target"].clone(), buttons[1]["filter"].clone()), (json!("Cam"), json!("Blur")));
        assert!(buttons[0].get("filter").is_none() && buttons[1].get("scene").is_none());
        assert_eq!(buttons[0]["cat"], "plugin");
    }

    #[test]
    fn live_message_carries_deck_rev() {
        let f = fx();
        let v: Value = serde_json::from_str(&live_message(&f.state, &LiveState::default())).unwrap();
        let rev = deck_revision(&f.state.deck.lock().unwrap(), &f.state.images_dir);
        assert_eq!(v["rev"], rev);
    }

    #[test]
    fn live_message_carries_locked() {
        let f = fx();
        let locked = |s: &LiveState| serde_json::from_str::<Value>(&live_message(&f.state, s)).unwrap()["locked"].clone();
        assert_eq!(locked(&LiveState { locked: Some(true), ..LiveState::default() }), json!(true));
        assert_eq!(locked(&LiveState::default()), json!(false));
    }

    #[tokio::test]
    async fn live_message_lists_only_deck_items_and_filters() {
        let f = fx_with(ITEM_TOML, config::parse(ITEM_TOML).unwrap());
        let t = pair(&f).await;
        let pair_of = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        f.obs.state.send(Some(obs::ObsState {
            items: [(pair_of("Game", "Cam"), true), (pair_of("Game", "Geheim"), true)].into(),
            filters: [(pair_of("Cam", "Blur"), false), (pair_of("Cam", "Geheim"), true)].into(),
            ..obs::ObsState::default()
        })).unwrap();
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        let text = live_text(next_msg(&mut ws).await);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["obs"]["items"], json!([{ "scene": "Game", "source": "Cam", "on": true }]));
        assert_eq!(v["obs"]["filters"], json!([{ "source": "Cam", "filter": "Blur", "on": false }]));
        assert!(!text.contains("Geheim"), "{text}");
    }

    #[tokio::test]
    async fn press_obs_source_and_filter_map_to_commands() {
        let mut f = fx_with(ITEM_TOML, config::parse(ITEM_TOML).unwrap());
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        for (id, want) in [
            ObsCommand::ToggleSource { scene: "Game".into(), source: "Cam".into() },
            ObsCommand::ToggleFilter { source: "Cam".into(), filter: "Blur".into() },
        ].into_iter().enumerate() {
            let (s, v, cmd) = press_obs(&f, &mut commands, &t, &rev, id, Ok(())).await;
            assert_eq!((s, v), (StatusCode::OK, json!({ "ok": true })));
            assert_eq!(cmd, want);
        }
    }

    const VOLUME_TOML: &str = "port = 0\n[obs]\n[[button]]\nlabel='Mic'\naction='obs_volume'\ntarget='Mic/Aux'\n";

    #[tokio::test]
    async fn obs_volume_press_sets_input_volume_db() {
        let mut f = fx_with(VOLUME_TOML, config::parse(VOLUME_TOML).unwrap());
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let button = &all_buttons(&v)[0];
        assert_eq!((button["kind"].clone(), button["target"].clone(), button["cat"].clone()), (json!("obs_volume"), json!("Mic/Aux"), json!("plugin")));
        assert_eq!((button["w"].clone(), button["h"].clone()), (v["pages"][0]["columns"].clone(), json!(1)));
        for (value, db) in [(100, 0.0), (0, -100.0), (50, -18.739)] {
            let body = json!({ "id": 0, "value": value }).to_string();
            let ((s, v, _), cmd) = tokio::join!(press_with_revision(&f, Some(&t), &body, &rev), async {
                let (cmd, _, reply) = tokio::time::timeout(Duration::from_secs(2), commands.recv()).await.expect("press reached OBS").expect("command");
                let _ = reply.send(Ok(ObsReply::Done));
                cmd
            });
            assert_eq!((s, v), (StatusCode::OK, json!({ "ok": true })));
            let ObsCommand::SetVolume { input, db: sent } = cmd else { panic!("{cmd:?}") };
            assert_eq!(input, "Mic/Aux");
            assert!((sent - db).abs() < 0.01, "{value}: {sent}");
        }
        for body in [json!({ "id": 0 }), json!({ "id": 0, "value": 101 }), json!({ "id": 0, "value": -1 }), json!({ "id": 0, "value": 4.5 }), json!({ "id": 0, "value": "5" }), json!({ "id": 0, "value": null })] {
            let (s, v, _) = press_with_revision(&f, Some(&t), &body.to_string(), &rev).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
            assert!(v["error"].is_string(), "{body}");
        }
    }

    #[tokio::test]
    async fn live_message_lists_only_deck_volumes() {
        let f = fx_with(VOLUME_TOML, config::parse(VOLUME_TOML).unwrap());
        let t = pair(&f).await;
        f.obs.state.send(Some(obs::ObsState {
            volumes: [("Mic/Aux".to_owned(), -8.4), ("Geheim".to_owned(), -1.0), ("Quiet".to_owned(), f64::NEG_INFINITY)].into(),
            ..obs::ObsState::default()
        })).unwrap();
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        let text = live_text(next_msg(&mut ws).await);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["obs"]["volumes"], json!({ "Mic/Aux": -8.4 }));
        assert!(!text.contains("Geheim"), "{text}");
    }

    const RECORD_TOML: &str = "port = 0\n[obs]\n[[button]]\nlabel='Rec'\naction='obs_record'\n";

    #[tokio::test]
    async fn live_message_sends_record_ms_only_while_recording() {
        let f = fx_with(RECORD_TOML, config::parse(RECORD_TOML).unwrap());
        let t = pair(&f).await;
        let at = tokio::time::Instant::now();
        f.obs.state.send(Some(obs::ObsState { recording: true, record_ms: Some((5000, at)), stream_ms: Some((7000, at)), ..obs::ObsState::default() })).unwrap();
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        let v: Value = serde_json::from_str(&live_text(next_msg(&mut ws).await)).unwrap();
        let ms = v["obs"]["record_ms"].as_u64().expect("record_ms");
        assert!((5000..8000).contains(&ms), "{ms}");
        // No stream button: no stream time.
        assert!(v["obs"].get("stream_ms").is_none(), "{v}");
        // Paused: the frozen value as stored.
        f.obs.state.send(Some(obs::ObsState { recording: true, record_paused: Some(true), record_ms: Some((5000, at)), ..obs::ObsState::default() })).unwrap();
        // A message for the running time (it changes the text) may still be in flight: read until the paused one.
        let mut v = Value::Null;
        for _ in 0..5 {
            v = serde_json::from_str(&live_text(next_msg(&mut ws).await)).unwrap();
            if v["obs"]["record_paused"] == true { break; }
        }
        assert_eq!(v["obs"]["record_ms"], 5000);
        f.obs.state.send(Some(obs::ObsState::default())).unwrap();
        for _ in 0..5 {
            v = serde_json::from_str(&live_text(next_msg(&mut ws).await)).unwrap();
            if v["obs"]["recording"] == false { break; }
        }
        assert!(v["obs"].get("record_ms").is_none(), "{v}");
    }

    #[tokio::test]
    async fn sync_hands_volumes_to_obs_and_obs_core_js_is_served() {
        let f = fx_with(VOLUME_TOML, config::parse(VOLUME_TOML).unwrap());
        assert_eq!(f.obs.settings.borrow().clone().expect("OBS settings").volumes, ["Mic/Aux"]);
        let (s, h, body) = send_raw(&f, LOCAL, Request::builder().uri("/obs-core.js").body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
        assert!(String::from_utf8(body).unwrap().contains("var ObsCore"));
    }

    #[tokio::test]
    async fn sync_hands_items_and_filters_to_obs() {
        let f = fx_with(ITEM_TOML, config::parse(ITEM_TOML).unwrap());
        let settings = f.obs.settings.borrow().clone().expect("OBS settings");
        assert_eq!(settings.items, [("Game".to_owned(), "Cam".to_owned())]);
        assert_eq!(settings.filters, [("Cam".to_owned(), "Blur".to_owned())]);
    }

    #[tokio::test]
    async fn editor_obs_items_needs_scene_param() {
        let f = obs_editor_fixture();
        for path in ["/api/editor/obs/items", "/api/editor/obs/items?scene=", "/api/editor/obs/filters", "/api/editor/obs/filters?other=x"] {
            let (status, data, _) = obs_editor_call(&f, "GET", path, true).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {data}");
            assert!(data["error"].is_string(), "{data}");
        }
        assert_eq!(obs_editor_call(&f, "GET", "/api/editor/obs/items", false).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn editor_obs_lists_items_sources_and_filters_from_fake() {
        let fake = obs::fake::start("127.0.0.1:0", None).await;
        fake.set_item("Game", "Cam", Some(true));
        fake.set_filter("Cam", "Blur", Some(true));
        let mut f = obs_editor_fixture();
        let state = Arc::get_mut({
            f.app = Router::new();
            &mut f.state
        })
        .expect("fixture owns the state");
        state.obs = obs::spawn_with(obs::Timing::FAST);
        let mut state_rx = f.state.obs.subscribe();
        f.state.obs.configure(Some(obs::ObsSettings {
            url: fake.url.clone(),
            password: None,
            inputs: vec![],
            items: vec![],
            filters: vec![],
            volumes: vec![],
        }));
        let _ = tokio::time::timeout(Duration::from_secs(2), state_rx.wait_for(|s| s.is_some())).await.unwrap().unwrap();
        for (path, names) in [
            ("/api/editor/obs/items?scene=Game", json!(["Cam"])),
            ("/api/editor/obs/filters?source=Cam", json!(["Blur"])),
            ("/api/editor/obs/sources", json!(["Camera", "Mic", "Szene A", "Szene B"])),
        ] {
            let (status, data, _) = obs_editor_call(&f, "GET", path, true).await;
            assert_eq!((status, data), (StatusCode::OK, json!({ "names": names })), "{path}");
        }
    }

    #[tokio::test]
    async fn deck_reload_reconfigures_integrations() {
        let f = fx_integration();
        let t = pair(&f).await;
        let settings = || f.obs.settings.borrow().clone();
        let start = settings().expect("OBS settings at start");
        assert_eq!(start.url, "ws://127.0.0.1:4455");
        assert_eq!(start.inputs, ["Mic"]);

        let desk = INTEGRATION_TOML.to_owned() + "[[page.button]]\nlabel='Desk'\nicon='D'\naction='obs_mute'\ntarget='Desk'\n";
        std::fs::write(&f.cfg, &desk).unwrap();
        deck_rev(&f, &t).await;
        assert_eq!(settings().unwrap().inputs, ["Desk", "Mic"]);

        std::fs::write(&f.cfg, "columns = \n").unwrap();
        deck_rev(&f, &t).await;
        assert_eq!(settings().unwrap().inputs, ["Desk", "Mic"]);

        let without_obs = "[[page]]\nname='Main'\n[[page.button]]\nlabel='Mute'\nicon='V'\naction='mute'\n";
        std::fs::write(&f.cfg, without_obs).unwrap();
        deck_rev(&f, &t).await;
        assert_eq!(settings(), None);
    }

    #[tokio::test]
    async fn passwords_never_leave_the_pc() {
        let f = fx_integration();
        let t = pair(&f).await;
        let mut texts = vec![call(&f, "GET", "/api/deck", Some(&t), None).await.1.to_string()];
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        texts.push(live_text(next_msg(&mut ws).await));
        f.obs.state.send(obs_state("Spiel")).unwrap();
        texts.push(live_text(next_msg(&mut ws).await));
        for text in &texts {
            for secret in ["hunter2", "4455", "Basic "] {
                assert!(!text.contains(secret), "{secret} in {text}");
            }
        }
    }
    const TILES_TOML: &str = "[[page]]\nname='Main'\n\
[[page.button]]\nlabel='Music'\nicon='M'\naction='now_playing'\n\
[[page.button]]\nlabel='CPU'\nicon='C'\naction='stat'\nstat='cpu'\n\
[[page.button]]\nlabel='Time'\nicon='T'\naction='stat'\nstat='clock'\n\
[[page.button]]\nlabel='Plain'\nicon='P'\naction='mute'\n";
    const PLAIN_TOML: &str = "[[page]]\nname='Main'\n[[page.button]]\nlabel='Plain'\nicon='P'\naction='mute'\n";
    const PLAYER_TOML: &str = "[[button]]\nlabel='Music'\naction='player'\nlayout='cover'\n";
    const MARK: &str = "Mark-Title-7Q";
    const MARK_ARTIST: &str = "Mark-Artist-7Q";

    fn fx_tiles(toml: &str) -> Fx {
        fx_with(toml, config::parse(toml).unwrap())
    }

    fn mark_state() -> crate::audio::LiveState {
        crate::audio::LiveState {
            media: Some(crate::audio::Media { title: Some(MARK.into()), artist: Some(MARK_ARTIST.into()), ..Default::default() }),
            stats: crate::audio::Stats { cpu: Some(37), ram: Some(50), clock: Some(605) },
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn deck_reports_now_playing_and_stat() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let b = &v["pages"][0]["buttons"];
        let kinds: Vec<_> = (0..4).map(|i| b[i]["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["now_playing", "stat", "stat", "mute"]);
        assert_eq!((b[1]["stat"].as_str(), b[2]["stat"].as_str()), (Some("cpu"), Some("clock")));
        assert!(b[0].get("stat").is_none() && b[3].get("stat").is_none());
    }

    #[tokio::test]
    async fn deck_reports_player() {
        let src = format!("{PLAYER_TOML}[[button]]\nlabel='Compact'\naction='player'\n[[button]]\nlabel='Mute'\naction='mute'\n");
        let f = fx_tiles(&src);
        let t = pair(&f).await;
        let (status, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(status, StatusCode::OK);
        let buttons = &v["pages"][0]["buttons"];
        for (index, layout) in [(0, "cover"), (1, "compact")] {
            assert_eq!(buttons[index]["kind"], "player");
            assert_eq!(buttons[index]["layout"], layout);
            assert_eq!(buttons[index]["cat"], "media");
        }
        assert!(buttons[2].get("layout").is_none());
    }

    #[tokio::test]
    async fn press_stat_is_400_and_runs_nothing() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        for body in [r#"{"id":1}"#, r#"{"id":1,"value":5}"#] {
            let (s, v, _) = press_with_revision(&f, Some(&t), body, &rev).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
            assert_eq!(v, json!({ "error": "Display tiles do nothing" }));
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn press_now_playing_runs_play_pause() {
        let f = fx_tiles(TILES_TOML);
        *f.media_control.outcome.lock().unwrap() = None;
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (s, v, _) = press_with_revision(&f, Some(&t), r#"{"id":0}"#, &rev).await;
        assert_eq!((s, v), (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(*f.calls.lock().unwrap(), [Action::PlayPause]);
    }

    #[tokio::test]
    async fn press_now_playing_controls_the_media_session() {
        let f = fx_tiles(TILES_TOML);
        f.live_tx.send(mark_state()).unwrap();
        assert_eq!(
            press_player_body(&f, json!({ "id": 0 })).await,
            (StatusCode::OK, json!({ "ok": true })),
        );
        assert_eq!(*f.media_control.calls.lock().unwrap(), [PlayerCmd::PlayPause]);
        assert!(f.calls.lock().unwrap().is_empty());
    }

    async fn press_player_body(f: &Fx, body: Value) -> (StatusCode, Value) {
        let token = pair(f).await;
        let rev = deck_rev(f, &token).await;
        let (status, reply, _) = press_with_revision(f, Some(&token), &body.to_string(), &rev).await;
        (status, reply)
    }

    async fn assert_player_command(cmd: &str, expected: PlayerCmd) {
        let f = fx_tiles(PLAYER_TOML);
        let (status, reply) = press_player_body(&f, json!({ "id": 0, "cmd": cmd })).await;
        assert_eq!((status, reply), (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(*f.media_control.calls.lock().unwrap(), [expected]);
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn player_cmd_play_pause() {
        assert_player_command("play_pause", PlayerCmd::PlayPause).await;
    }

    #[tokio::test]
    async fn player_cmd_next() {
        assert_player_command("next", PlayerCmd::Next).await;
    }

    #[tokio::test]
    async fn player_cmd_previous() {
        assert_player_command("previous", PlayerCmd::Previous).await;
    }

    #[tokio::test]
    async fn player_cmd_shuffle_and_repeat() {
        assert_player_command("shuffle", PlayerCmd::Shuffle).await;
        assert_player_command("repeat", PlayerCmd::Repeat).await;
    }

    #[tokio::test]
    async fn player_cmd_seek_value() {
        let f = fx_tiles(PLAYER_TOML);
        for value in [61_000, 0, 86_400_000] {
            let body = json!({ "id": 0, "cmd": "seek", "value": value });
            assert_eq!(press_player_body(&f, body).await.0, StatusCode::OK);
        }
        let missing = json!({ "id": 0, "cmd": "seek" });
        assert_eq!(press_player_body(&f, missing).await.0, StatusCode::BAD_REQUEST);
        for value in [json!(-1), json!(1.5), json!(86_400_001), json!(null), json!("61000")] {
            let body = json!({ "id": 0, "cmd": "seek", "value": value });
            assert_eq!(press_player_body(&f, body).await.0, StatusCode::BAD_REQUEST);
        }
        assert_eq!(*f.media_control.calls.lock().unwrap(), [
            PlayerCmd::Seek(61_000), PlayerCmd::Seek(0), PlayerCmd::Seek(86_400_000),
        ]);
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn seek_past_the_known_duration_is_400() {
        let f = fx_tiles(PLAYER_TOML);
        let media = crate::audio::Media { title: Some(MARK.into()), duration_ms: Some(215_000), ..Default::default() };
        f.live_tx.send(crate::audio::LiveState { media: Some(media), ..Default::default() }).unwrap();
        for value in [0, 215_000] {
            let body = json!({ "id": 0, "cmd": "seek", "value": value });
            assert_eq!(press_player_body(&f, body).await.0, StatusCode::OK);
        }
        let body = json!({ "id": 0, "cmd": "seek", "value": 215_001 });
        assert_eq!(press_player_body(&f, body).await,
            (StatusCode::BAD_REQUEST, json!({ "error": "Value is past the end of the track" })));
        assert_eq!(*f.media_control.calls.lock().unwrap(), [PlayerCmd::Seek(0), PlayerCmd::Seek(215_000)]);
    }

    #[test]
    fn parse_player_command_checks_seek_against_duration() {
        let v = |n: u64| json!(n);
        assert_eq!(parse_player_command(Some("seek"), Some(&v(9_000)), Some(10_000)), Ok(PlayerCmd::Seek(9_000)));
        assert_eq!(parse_player_command(Some("seek"), Some(&v(10_001)), Some(10_000)), Err("Value is past the end of the track"));
        // Unknown duration: only the 24 h cap.
        assert_eq!(parse_player_command(Some("seek"), Some(&v(86_400_000)), None), Ok(PlayerCmd::Seek(86_400_000)));
        assert_eq!(parse_player_command(Some("next"), None, Some(0)), Ok(PlayerCmd::Next));
    }

    #[tokio::test]
    async fn player_command_gets_the_handlers_one_deadline() {
        let f = fx_tiles(PLAYER_TOML);
        let token = pair(&f).await;
        let rev = deck_rev(&f, &token).await;
        let before = Instant::now();
        let (status, _, _) = press_with_revision(&f, Some(&token), &json!({ "id": 0, "cmd": "next" }).to_string(), &rev).await;
        let after = Instant::now();
        assert_eq!(status, StatusCode::OK);
        let deadline = f.media_control.deadlines.lock().unwrap()[0];
        assert!(deadline >= before + MEDIA_COMMAND_TIMEOUT && deadline <= after + MEDIA_COMMAND_TIMEOUT);
    }

    const TARGET: u64 = 0x5eed_0000_0000_0001;

    /// The live player shows the app with `target`.
    fn show_player(f: &Fx, target: u64) {
        let media = crate::audio::Media { title: Some(MARK.into()), app_volume: Some(50), target, ..Default::default() };
        f.live_tx.send(crate::audio::LiveState { media: Some(media), ..Default::default() }).unwrap();
    }

    #[tokio::test]
    async fn player_cmd_volume() {
        let f = fx_tiles(PLAYER_TOML);
        show_player(&f, TARGET);
        for value in [0, 42, 100] {
            let body = json!({ "id": 0, "cmd": "volume", "value": value, "target": "5eed000000000001" });
            assert_eq!(press_player_body(&f, body).await.0, StatusCode::OK);
        }
        let missing = json!({ "id": 0, "cmd": "volume", "target": "5eed000000000001" });
        assert_eq!(press_player_body(&f, missing).await.0, StatusCode::BAD_REQUEST);
        for value in [json!(-1), json!(101), json!(1.5), json!(null), json!("42")] {
            let body = json!({ "id": 0, "cmd": "volume", "value": value, "target": "5eed000000000001" });
            assert_eq!(press_player_body(&f, body).await.0, StatusCode::BAD_REQUEST);
        }
        let number = json!({ "id": 0, "cmd": "volume", "value": 40, "target": 5 });
        assert!(press_player_body(&f, number).await.0.is_client_error());
        for target in [json!(null), json!("5eed00000000001"), json!("5eed00000000000g")] {
            let body = json!({ "id": 0, "cmd": "volume", "value": 40, "target": target });
            assert_eq!(press_player_body(&f, body).await, (StatusCode::BAD_REQUEST, json!({ "error": "Missing target" })), "{target}");
        }
        assert_eq!(press_player_body(&f, json!({ "id": 0, "cmd": "volume", "value": 40 })).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(*f.calls.lock().unwrap(), [
            Action::AppVolume { level: 0, target: TARGET },
            Action::AppVolume { level: 42, target: TARGET },
            Action::AppVolume { level: 100, target: TARGET },
        ]);
    }

    #[tokio::test]
    async fn player_volume_routes_to_app_volume() {
        let f = fx_tiles(PLAYER_TOML);
        show_player(&f, TARGET);
        let body = json!({ "id": 0, "cmd": "volume", "value": 40, "target": "5eed000000000001" });
        assert_eq!(press_player_body(&f, body).await.0, StatusCode::OK);
        assert_eq!(*f.calls.lock().unwrap(), [Action::AppVolume { level: 40, target: TARGET }]);
        assert_eq!(*f.media_control.calls.lock().unwrap(), [PlayerCmd::AppVolume { level: 40, target: TARGET }]);
    }

    #[tokio::test]
    async fn player_volume_for_another_app_changes_nothing() {
        let f = fx_tiles(PLAYER_TOML);
        let body = json!({ "id": 0, "cmd": "volume", "value": 0, "target": "5eed000000000001" });
        // No player, then another app: refused before the media worker, so no mixer volume changes.
        assert_eq!(press_player_body(&f, body.clone()).await, (StatusCode::PRECONDITION_FAILED, json!({ "error": PLAYER_CHANGED })));
        show_player(&f, TARGET + 1);
        assert_eq!(press_player_body(&f, body.clone()).await, (StatusCode::PRECONDITION_FAILED, json!({ "error": PLAYER_CHANGED })));
        assert!(f.media_control.calls.lock().unwrap().is_empty());
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn player_volume_target_gone_on_the_worker_is_412() {
        // The worker finds another app than the gesture's (it switched after the press arrived).
        let f = fx_runner(PLAYER_TOML, config::parse(PLAYER_TOML).unwrap(), Arc::new(|_| Err(PLAYER_CHANGED.into())));
        show_player(&f, TARGET);
        let body = json!({ "id": 0, "cmd": "volume", "value": 40, "target": "5eed000000000001" });
        assert_eq!(press_player_body(&f, body).await, (StatusCode::PRECONDITION_FAILED, json!({ "error": PLAYER_CHANGED })));
    }

    #[tokio::test]
    async fn volume_key_still_system_volume() {
        let f = fx();
        let id = button_id(&f, &Action::Volume { level: None });
        assert_eq!(press_player_body(&f, json!({ "id": id, "value": 40 })).await.0, StatusCode::OK);
        assert_eq!(*f.calls.lock().unwrap(), [Action::Volume { level: Some(40) }]);
        assert!(f.media_control.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn app_volume_null_without_session() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut ws).await);
        f.live_tx.send(crate::audio::LiveState { media: Some(crate::audio::Media::default()), ..Default::default() }).unwrap();
        assert_eq!(live_json(next_msg(&mut ws).await)["media"]["app_volume"], json!(null));
        f.live_tx.send(crate::audio::LiveState { media: Some(crate::audio::Media { app_volume: Some(55), ..Default::default() }), ..Default::default() }).unwrap();
        assert_eq!(live_json(next_msg(&mut ws).await)["media"]["app_volume"], json!(55));
    }

    async fn assert_press_rejected(toml: &str, body: Value) {
        let f = fx_tiles(toml);
        let (status, _) = press_player_body(&f, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(f.media_control.calls.lock().unwrap().is_empty());
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn player_cmd_unknown_is_400() {
        assert_press_rejected(PLAYER_TOML, json!({ "id": 0, "cmd": "stop" })).await;
        assert_press_rejected(PLAYER_TOML, json!({ "id": 0, "cmd": 123 })).await;
    }

    #[tokio::test]
    async fn cmd_on_non_player_is_400() {
        assert_press_rejected(PLAIN_TOML, json!({ "id": 0, "cmd": "play_pause" })).await;
        assert_press_rejected(PLAIN_TOML, json!({ "id": 0, "cmd": null })).await;
    }

    #[tokio::test]
    async fn player_without_cmd_is_400() {
        assert_press_rejected(PLAYER_TOML, json!({ "id": 0 })).await;
    }

    #[tokio::test]
    async fn player_cmd_without_value_rejects_extra_value() {
        assert_press_rejected(PLAYER_TOML, json!({ "id": 0, "cmd": "next", "value": null })).await;
    }

    #[tokio::test]
    async fn command_unsupported_is_error() {
        let f = fx_tiles(PLAYER_TOML);
        let message = "not supported by the player";
        *f.media_control.outcome.lock().unwrap() = Some(Err(message.into()));
        let body = json!({ "id": 0, "cmd": "shuffle" });
        assert_eq!(press_player_body(&f, body).await, (StatusCode::BAD_GATEWAY, json!({ "error": message })));
        assert_eq!(*f.media_control.calls.lock().unwrap(), [PlayerCmd::Shuffle]);
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn player_commands_without_a_session_use_only_transport_keys() {
        let f = fx_tiles(PLAYER_TOML);
        *f.media_control.outcome.lock().unwrap() = None;
        for cmd in ["play_pause", "next", "previous"] {
            let body = json!({ "id": 0, "cmd": cmd });
            assert_eq!(press_player_body(&f, body).await.0, StatusCode::OK);
        }
        for body in [
            json!({ "id": 0, "cmd": "seek", "value": 61_000 }),
            json!({ "id": 0, "cmd": "shuffle" }),
            json!({ "id": 0, "cmd": "repeat" }),
        ] {
            assert_eq!(press_player_body(&f, body).await,
                (StatusCode::BAD_GATEWAY, json!({ "error": "not supported by the player" })));
        }
        assert_eq!(*f.calls.lock().unwrap(), [Action::PlayPause, Action::Next, Action::Previous]);
    }

    #[tokio::test]
    async fn sync_sets_wants_from_deck() {
        use std::sync::atomic::Ordering::Relaxed;
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let w = &f.state.wants;
        let now = || (w.media.load(Relaxed), w.cpu.load(Relaxed), w.ram.load(Relaxed), w.clock.load(Relaxed));
        assert_eq!(now(), (true, true, false, true));
        std::fs::write(&f.cfg, PLAIN_TOML).unwrap();
        deck_rev(&f, &t).await;
        assert_eq!(now(), (false, false, false, false));
    }

    #[tokio::test]
    async fn live_sends_media_and_only_deck_stats() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut ws).await);
        f.live_tx.send(mark_state()).unwrap();
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!((&v["media"]["title"], &v["media"]["artist"]), (&json!(MARK), &json!(MARK_ARTIST)));
        assert_eq!(v["stats"], json!({ "cpu": 37, "clock": 605 }));
    }

    const COVER_PNG: &[u8] = b"\x89PNG\r\n\x1a\ncover";

    fn cover_state() -> crate::audio::LiveState {
        let media = crate::audio::Media {
            title: Some(MARK.into()),
            artist: Some(MARK_ARTIST.into()),
            album: Some("Album".into()),
            playing: true,
            position_ms: 42_000,
            duration_ms: Some(215_000),
            can_seek: true,
            can_prev: false,
            can_next: true,
            shuffle: Some(false),
            repeat: Some(Repeat::List),
            cover: crate::audio::Cover::new(COVER_PNG.to_vec()).map(Arc::new),
            spotify: true,
            anchor: 3,
            target: 0x0123_4567_89ab_cdef,
            ..Default::default()
        };
        crate::audio::LiveState { media: Some(media), ..Default::default() }
    }

    #[tokio::test]
    async fn live_media_object_shape() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut ws).await);
        let state = cover_state();
        let rev = state.media.as_ref().unwrap().cover.as_ref().unwrap().rev.clone();
        f.live_tx.send(state).unwrap();
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!(
            v["media"],
            json!({
                "title": MARK, "artist": MARK_ARTIST, "album": "Album", "playing": true,
                "position_ms": 42_000, "duration_ms": 215_000, "can_seek": true, "can_prev": false, "can_next": true,
                "shuffle": false, "repeat": "list", "cover": rev, "app": "spotify", "app_volume": null,
                "target": "0123456789abcdef",
            })
        );
        f.live_tx.send(crate::audio::LiveState { media: Some(crate::audio::Media::default()), ..Default::default() }).unwrap();
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!(
            v["media"],
            json!({
                "title": null, "artist": null, "album": null, "playing": false,
                "position_ms": 0, "duration_ms": null, "can_seek": false, "can_prev": false, "can_next": false,
                "shuffle": null, "repeat": null, "cover": null, "app": "other", "app_volume": null,
                "target": "0000000000000000",
            })
        );
    }

    #[tokio::test]
    async fn live_position_is_advanced_to_send_time() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut ws).await);
        let read_at = Some(Instant::now() - Duration::from_secs(2));
        let media = |playing: bool, duration_ms: u64| crate::audio::Media {
            title: Some(MARK.into()),
            playing,
            position_ms: 10_000,
            duration_ms: Some(duration_ms),
            read_at,
            ..Default::default()
        };
        // Playing: about 2 s on; paused: unchanged; never past the duration.
        for (m, expected) in [(media(true, 600_000), 12_000..17_000), (media(false, 600_000), 10_000..10_001), (media(true, 11_000), 11_000..11_001)] {
            f.live_tx.send(crate::audio::LiveState { media: Some(m), ..Default::default() }).unwrap();
            let position = live_json(next_msg(&mut ws).await)["media"]["position_ms"].as_u64().unwrap();
            assert!(expected.contains(&position), "{position} not in {expected:?}");
        }
    }

    fn cover_req(uri: &str, token: Option<&str>) -> Request<Body> {
        let mut b = Request::builder().uri(uri).header("host", "192.168.1.2:7878");
        if let Some(token) = token {
            b = b.header("authorization", format!("Bearer {token}"));
        }
        b.body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn cover_route_auth_and_rev() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let state = cover_state();
        let uri = format!("/api/cover/{}", state.media.as_ref().unwrap().cover.as_ref().unwrap().rev);
        f.live_tx.send(state).unwrap();
        let (s, _, _) = send_raw(&f, REMOTE, cover_req(&uri, None)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _, _) = send_raw(&f, REMOTE, cover_req(&uri, Some(&"0".repeat(64)))).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        for wrong in ["/api/cover/0123456789abcdef", "/api/cover/..%5Ctapamori.toml"] {
            let (s, _, _) = send_raw(&f, REMOTE, cover_req(wrong, Some(&t))).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{wrong}");
        }
        let (s, h, body) = send_raw(&f, REMOTE, cover_req(&uri, Some(&t))).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, COVER_PNG);
        assert_eq!(h["content-type"], "image/png");
        assert_eq!(h["x-content-type-options"], "nosniff");
        assert_eq!(h["cache-control"], "private, max-age=31536000, immutable");
    }

    #[tokio::test]
    async fn cover_route_404_without_cover() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let state = cover_state();
        let uri = format!("/api/cover/{}", state.media.as_ref().unwrap().cover.as_ref().unwrap().rev);
        let (s, _, _) = send_raw(&f, REMOTE, cover_req(&uri, Some(&t))).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        f.live_tx.send(crate::audio::LiveState { media: Some(crate::audio::Media::default()), ..Default::default() }).unwrap();
        let (s, _, _) = send_raw(&f, REMOTE, cover_req(&uri, Some(&t))).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn live_carries_media_for_player() {
        let f = fx_tiles(PLAYER_TOML);
        let t = pair(&f).await;
        f.live_tx.send(mark_state()).unwrap();
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!((&v["media"]["title"], &v["media"]["artist"]), (&json!(MARK), &json!(MARK_ARTIST)));
    }

    #[tokio::test]
    async fn live_hides_media_without_now_playing_key() {
        let f = fx_tiles(PLAIN_TOML);
        let t = pair(&f).await;
        f.live_tx.send(mark_state()).unwrap();
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        let text = live_text(next_msg(&mut ws).await);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!((&v["media"], &v["stats"]), (&Value::Null, &Value::Null));
        assert!(!text.contains("Mark"), "{text}");
    }

    #[tokio::test]
    async fn live_drops_media_when_key_removed() {
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        f.live_tx.send(mark_state()).unwrap();
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        assert!(live_json(next_msg(&mut ws).await)["media"].is_object());
        let without = "[[page]]\nname='Main'\n\
[[page.button]]\nlabel='Time'\nicon='T'\naction='stat'\nstat='clock'\n\
[[page.button]]\nlabel='Plain'\nicon='P'\naction='mute'\n";
        std::fs::write(&f.cfg, without).unwrap();
        deck_rev(&f, &t).await;
        f.live_tx.send(crate::audio::LiveState { volume: Some(1), ..mark_state() }).unwrap();
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!(v["media"], Value::Null);
        assert_eq!(v["stats"], json!({ "clock": 605 }));
    }

    #[tokio::test]
    async fn live_rejects_bad_token_without_media() {
        let f = fx_tiles(TILES_TOML);
        let _ = pair(&f).await;
        f.live_tx.send(mark_state()).unwrap();
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&"0".repeat(64))).await;
        assert_not_paired(next_msg(&mut ws).await);
    }

    static LOG_TEST: Mutex<()> = Mutex::new(());

    /// The log is global: hold the guard for the whole test so no other log test re-points it.
    fn log_capture() -> (std::sync::MutexGuard<'static, ()>, PathBuf) {
        let guard = LOG_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let path = std::env::temp_dir().join(format!("tapamori-log-{}.log", rand::random::<u64>()));
        crate::log::init(&path);
        (guard, path)
    }

    #[tokio::test]
    async fn media_title_never_reaches_log() {
        let (_log, log) = log_capture();
        let f = fx_tiles(TILES_TOML);
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut ws).await);
        f.live_tx.send(mark_state()).unwrap();
        assert!(live_text(next_msg(&mut ws).await).contains(MARK));
        let rev = deck_rev(&f, &t).await;
        press_with_revision(&f, Some(&t), r#"{"id":0}"#, &rev).await;
        press_with_revision(&f, Some(&t), r#"{"id":1}"#, &rev).await;
        deck_rev(&f, &t).await;
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("[press] Music") && !text.contains("Mark-"), "{text}");
    }

    /// Every marker is `MK-…` or a number from 7731001 to 7731099.
    fn has_marker(text: &str) -> bool {
        text.contains("MK-") || (7_731_001..7_731_100).any(|n| text.contains(&n.to_string()))
    }

    const MARKED_TOML: &str = "[obs]\npassword = 'MK-obspw-7731'\n\
        [[page]]\nname = 'Main'\n\
        [[page.button]]\nlabel = 'Launch'\naction = 'launch'\ntarget = 'MK-launch-7731'\nargs = 'MK-args-7731'\n\
        [[page.button]]\nlabel = 'Link'\naction = 'url'\ntarget = 'https://MK-url-7731.example/'\n\
        [[page.button]]\nlabel = 'Type'\naction = 'text'\ntext = 'MK-text-7731'\n\
        [[page.button]]\nlabel = 'Scene'\naction = 'obs_scene'\ntarget = 'Spiel'\n\
        [[page.button]]\nlabel = 'Macro'\naction = 'multi'\nsteps = [ { action = 'launch', target = 'MK-step-launch-7731', args = 'MK-step-args-7731' }, \
        { action = 'text', text = 'MK-step-text-7731' }, { action = 'url', target = 'https://MK-step-url-7731.example/' } ]\n\
        [[page.button]]\nlabel = 'Scenes'\naction = 'multi'\nsteps = [ { action = 'obs_scene', target = 'Spiel' } ]\n\
        [[page.button]]\nlabel = 'Mic'\naction = 'obs_mute'\ntarget = 'Mic'\n";

    /// Config files that each fail one check with a marker in a value-bearing field.
    fn marked_config_errors() -> Vec<String> {
        const SECTIONS: &str = "[obs]\n";
        let long_link = format!("https://MK-url-7731{}", "a".repeat(2048));
        let long_text = format!("MK-text-7731{}", "x".repeat(500));
        // `key = value` pairs, for a button and for a macro step alike.
        let actions = [
            "action = 'launch', target = 7731001".to_owned(),
            "action = 'launch', target = 'a.exe', args = 7731002".into(),
            "action = 'url', target = 7731003".into(),
            "action = 'url', target = 'https://:443/MK-url-7731'".into(),
            "action = 'url', target = 'ftp://MK-url-7731'".into(),
            "action = 'url', target = 'https://MK-url-7731 x'".into(),
            "action = 'url', target = \"https://MK-url-7731\\u0007\"".into(),
            format!("action = 'url', target = '{long_link}'"),
            "action = 'obs_scene', target = 7731004".into(),
            "action = 'obs_mute', target = 7731005".into(),
            "action = 'text', text = 7731006".into(),
            format!("action = 'text', text = '{long_text}'"),
            "action = 'text', text = \"MK-text-7731\\u0007\"".into(),
            "action = 'text', text = 'MK-text-7731".into(),
        ];
        let without_sections = ["action = 'obs_scene', target = 'MK-scene-7731'", "action = 'obs_mute', target = 'MK-input-7731'"];
        let wait_steps = ["wait = 100, target = 'MK-launch-7731'", "wait = 100, args = 'MK-args-7731'", "wait = 100, args = 7731007", "wait = 100, text = 'MK-text-7731'"];
        let button = |head: &str, fields: &str| format!("{head}[[button]]\nlabel = 'x'\n{}\n", fields.replace(", ", "\n"));
        let step = |head: &str, fields: &str| format!("{head}[[button]]\nlabel = 'G'\naction = 'multi'\nsteps = [ {{ {fields} }} ]\n");
        let mut files = Vec::new();
        for fields in &actions {
            files.push(button(SECTIONS, fields));
            files.push(step(SECTIONS, fields));
        }
        for fields in without_sections {
            files.push(button("", fields));
            files.push(step("", fields));
        }
        files.extend(wait_steps.map(|fields| step(SECTIONS, fields)));
        files.extend(
            [
                "[obs]\npassword = 7731021\n",
                "[obs]\nurl = 7731022\n",
                "[obs]\nurl = 'http://MK-obsurl-7731'\n",
                "[obs]\nurl = 'ws://MK-obspw-7731@127.0.0.1:4455'\n",
                "obs = 'MK-obspw-7731'\n",
                "obs = 7731023\n",
                "[obs]\npassword = 'MK-obspw-7731'\n[[button]]\nlabel = 'x'\naction = 'nope'\n",
            ]
            .map(str::to_owned),
        );
        files
    }

    #[tokio::test]
    async fn no_config_value_reaches_any_channel() {
        let (_log, log) = log_capture();
        let toml = MARKED_TOML;
        // The fake runner fails every action as the real one would, without touching the system.
        let mut f = fx_runner(toml, config::parse(toml).unwrap(), Arc::new(|_| Err("code 2".into())));
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;

        let (s, deck, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!((s, &deck["error"]), (StatusCode::OK, &Value::Null));
        assert!(!has_marker(&deck.to_string()), "{deck}");
        let rev = deck["rev"].as_str().unwrap().to_owned();

        // Press replies.
        let failed = |name: &str| Err(ObsError::Failed(format!("No source was found by the name of `{name}`.")));
        let mut replies = Vec::new();
        for id in [0, 1, 2, 4] {
            let (s, v) = press_id(&f, &t, &rev, id).await;
            assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
            replies.push(v);
        }
        for (id, name) in [(3, "MK-scene-7731"), (5, "MK-scene-7731"), (6, "MK-input-7731")] {
            let (s, v, _) = press_obs(&f, &mut commands, &t, &rev, id, failed(name)).await;
            assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
            replies.push(v);
        }
        assert_eq!(replies[3], json!({ "error": "Step 1 of 3 failed: code 2" }));
        for reply in &replies {
            assert!(!has_marker(&reply.to_string()), "{reply}");
        }

        // Live JSON: a scene and an input no button names, and an app no page names.
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        let mut texts = vec![live_text(next_msg(&mut ws).await)];
        f.live_tx.send(foreground(Some("MK-app-7731.exe"))).unwrap();
        f.obs.state.send(Some(obs::ObsState {
            scene: Some("MK-scene-7731".into()),
            recording: true,
            streaming: false,
            inputs_muted: [("MK-input-7731".to_owned(), true), ("Mic".to_owned(), false)].into(),
            ..obs::ObsState::default()
        })).unwrap();
        texts.push(live_text(next_msg(&mut ws).await));
        while let Ok(msg) = tokio::time::timeout(Duration::from_millis(300), next_msg(&mut ws)).await {
            texts.push(live_text(msg));
        }
        assert!(texts.iter().any(|t| t.contains(r#""inputs_muted":{"Mic":false}"#)), "{texts:?}");
        assert!(texts.iter().all(|t| !has_marker(t)), "{texts:?}");

        let (s, _, _, body) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/config", None)).await;
        assert_eq!(s, StatusCode::OK);
        assert!(!body.contains("MK-obspw"), "{body}");

        // Config errors: the deck keeps the last good config and reports the error without the value.
        for file in marked_config_errors() {
            std::fs::write(&f.cfg, &file).unwrap();
            let (s, deck, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
            assert_eq!(s, StatusCode::OK);
            assert!(deck["error"].is_string(), "no error for:\n{file}");
            assert!(!has_marker(&deck.to_string()), "{}\nfor:\n{file}", deck["error"]);
        }

        // Spec no. 2 keeps OBS comments, so scene and input names may be logged; nothing else may.
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("[config] ") && text.contains("[press] Launch failed: code 2"), "{text}");
        let rest = text.replace("MK-scene-7731", "").replace("MK-input-7731", "");
        assert!(!has_marker(&rest), "{text}");
    }

    #[tokio::test]
    #[ignore = "E2E helper: fake OBS on 127.0.0.1:4456 for 15 minutes"]
    async fn e2e_fakes() {
        let obs = obs::fake::start("127.0.0.1:4456", Some("e2e-secret")).await;
        for _ in 0..900 {
            println!("OBS requests: {:?}", obs.requests());
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }

    const MACRO_TOML: &str = "[obs]\n[[page]]\nname='Main'\n\
        [[page.button]]\nlabel='Go'\naction='multi'\nsteps = [ { action = 'volume_up' }, { wait = 1500 }, { action = 'mute' } ]\n\
        [[page.button]]\nlabel='Other'\naction='multi'\nsteps = [ { action = 'next' } ]\n\
        [[page.button]]\nlabel='Plain'\naction='mute'\n\
        [[page.button]]\nlabel='Rec'\naction='multi'\nsteps = [ { action = 'obs_record' }, { action = 'next' } ]\n";
    const GO: usize = 0;
    const OTHER: usize = 1;
    const PLAIN: usize = 2;
    const REC: usize = 3;

    fn fx_macro() -> Fx {
        fx_with(MACRO_TOML, config::parse(MACRO_TOML).unwrap())
    }

    /// Presses `id` on its own task, like a request the client may give up on.
    fn spawn_press(f: &Arc<Fx>, t: &str, rev: &str, id: usize) -> tokio::task::JoinHandle<(StatusCode, Value)> {
        let (f, t, rev) = (f.clone(), t.to_owned(), rev.to_owned());
        tokio::spawn(async move {
            let (s, v, _) = press_with_revision(&f, Some(&t), &json!({ "id": id }).to_string(), &rev).await;
            (s, v)
        })
    }

    async fn press_id(f: &Fx, t: &str, rev: &str, id: usize) -> (StatusCode, Value) {
        let (s, v, _) = press_with_revision(f, Some(t), &json!({ "id": id }).to_string(), rev).await;
        (s, v)
    }

    /// Yields until `cond` holds; never moves paused time, so it also works while a blocking runner holds it.
    async fn until(cond: impl Fn() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(start.elapsed() < Duration::from_secs(5), "condition never held");
            tokio::task::yield_now().await;
        }
    }

    fn calls(f: &Fx) -> Vec<Action> {
        f.calls.lock().unwrap().clone()
    }

    #[tokio::test(start_paused = true)]
    async fn macro_runs_steps_in_order_with_waits() {
        let f = Arc::new(fx_macro());
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let start = tokio::time::Instant::now();
        let press = spawn_press(&f, &t, &rev, GO);
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert_eq!(calls(&f), [Action::VolumeUp]);
        assert_eq!(press.await.unwrap(), (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(calls(&f), [Action::VolumeUp, Action::Mute]);
        assert!(start.elapsed() >= Duration::from_millis(1500));
    }

    #[tokio::test]
    async fn macro_stops_at_first_error() {
        let toml = "[[button]]\nlabel='Bad'\naction='multi'\nsteps = [ { action = 'volume_up' }, { action = 'mute' }, { action = 'next' } ]\n";
        let outcome: Runner = Arc::new(|a| if *a == Action::Mute { Err("boom".into()) } else { Ok(()) });
        let f = fx_runner(toml, config::parse(toml).unwrap(), outcome);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (s, v) = press_id(&f, &t, &rev, 0).await;
        assert_eq!((s, v), (StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "Step 2 of 3 failed: boom" })));
        assert_eq!(calls(&f), [Action::VolumeUp, Action::Mute]);
    }

    #[tokio::test]
    async fn macro_passes_step_status_through() {
        let mut f = fx_macro();
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (s, v, cmd) = press_obs(&f, &mut commands, &t, &rev, REC, Err(ObsError::NotConnected)).await;
        assert_eq!((s, v), (StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "Step 1 of 2 failed: OBS is not connected" })));
        assert_eq!(cmd, ObsCommand::ToggleRecord);
        assert!(calls(&f).is_empty(), "Next never ran");
    }

    const REC_MACRO: &str = "[obs]\n[[button]]\nlabel='Rec'\naction='multi'\nsteps = [ { wait = 200 }, { action = 'obs_record' } ]\n";

    #[tokio::test]
    async fn obs_step_stops_when_obs_settings_change() {
        let mut f = fx_with(REC_MACRO, config::parse(REC_MACRO).unwrap());
        let mut commands = take_commands(&mut f);
        let f = Arc::new(f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let rec = spawn_press(&f, &t, &rev, 0);
        until(|| f.state.macro_lock.try_lock().is_err()).await;
        f.state.obs.configure(Some(obs::ObsSettings { url: "ws://127.0.0.1:2".into(), password: None, inputs: vec![], items: vec![], filters: vec![], volumes: vec![] }));
        let stopped = (StatusCode::CONFLICT, json!({ "error": "Step 2 of 2 failed: The configuration changed; the macro stopped" }));
        assert_eq!(rec.await.unwrap(), stopped);
        assert!(commands.try_recv().is_err(), "obs_record never reached OBS");
    }

    #[tokio::test]
    async fn button_edit_keeps_a_running_macro() {
        let mut f = fx_with(REC_MACRO, config::parse(REC_MACRO).unwrap());
        let mut commands = take_commands(&mut f);
        let f = Arc::new(f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let rec = spawn_press(&f, &t, &rev, 0);
        until(|| f.state.macro_lock.try_lock().is_err()).await;
        // A new obs_mute button changes the OBS input list, not the connection.
        std::fs::write(&f.cfg, format!("{REC_MACRO}[[button]]\nlabel='Desk'\naction='obs_mute'\ntarget='Desk'\n")).unwrap();
        deck_rev(&f, &t).await;
        assert_eq!(f.obs.settings.borrow().as_ref().unwrap().inputs, ["Desk"]);
        let (cmd, _, reply) = tokio::time::timeout(Duration::from_secs(2), commands.recv()).await.expect("step reached OBS").unwrap();
        assert_eq!(cmd, ObsCommand::ToggleRecord);
        reply.send(Ok(ObsReply::Done)).unwrap();
        assert_eq!(rec.await.unwrap(), (StatusCode::OK, json!({ "ok": true })));
    }

    #[tokio::test]
    async fn unpair_stops_a_running_macro() {
        let toml = "[[button]]\nlabel='M'\naction='multi'\nsteps = [ { wait = 200 }, { action = 'mute' } ]\n";
        let f = Arc::new(fx_with(toml, config::parse(toml).unwrap()));
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let id = device_id(&f, "Device").await;
        let press = spawn_press(&f, &t, &rev, 0);
        until(|| f.state.macro_lock.try_lock().is_err()).await;
        let (s, _, _, _) = send(&f, LOCAL, editor_req(&f, "DELETE", &format!("/api/editor/devices/{id}"), None)).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(press.await.unwrap(), (StatusCode::UNAUTHORIZED, json!({ "error": "Step 2 of 2 failed: Not paired" })));
        assert!(calls(&f).is_empty(), "mute never ran");
    }

    #[tokio::test]
    async fn macro_obs_error_hides_the_step_target() {
        let mut f = fx_macro();
        let mut commands = take_commands(&mut f);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let comment = "No source was found by the name of 'Gibt es nicht'.";
        let (s, v, _) = press_obs(&f, &mut commands, &t, &rev, REC, Err(ObsError::Failed(comment.into()))).await;
        assert_eq!((s, v), (StatusCode::BAD_GATEWAY, json!({ "error": "Step 1 of 2 failed: OBS rejected the request" })));
    }

    #[tokio::test(start_paused = true)]
    async fn second_macro_press_is_429() {
        let f = Arc::new(fx_macro());
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let go = spawn_press(&f, &t, &rev, GO);
        until(|| f.state.macro_lock.try_lock().is_err()).await;
        let busy = (StatusCode::TOO_MANY_REQUESTS, json!({ "error": "A macro is still running" }));
        assert_eq!(press_id(&f, &t, &rev, GO).await, busy);
        assert_eq!(press_id(&f, &t, &rev, OTHER).await, busy);
        assert_eq!(press_id(&f, &t, &rev, PLAIN).await.0, StatusCode::OK);
        assert_eq!(go.await.unwrap().0, StatusCode::OK);
        let calls = calls(&f);
        assert!(!calls.contains(&Action::Next), "{calls:?}");
        assert_eq!(calls.iter().filter(|a| **a == Action::Mute).count(), 2, "{calls:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn aborted_request_finishes_macro() {
        let f = Arc::new(fx_macro());
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let go = spawn_press(&f, &t, &rev, GO);
        until(|| calls(&f) == [Action::VolumeUp]).await;
        go.abort();
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(calls(&f), [Action::VolumeUp, Action::Mute]);
        assert!(f.state.macro_lock.try_lock().is_ok());
        assert_eq!(press_id(&f, &t, &rev, OTHER).await.0, StatusCode::OK);
    }

    #[tokio::test(start_paused = true)]
    async fn macro_deadline_skips_later_steps() {
        let f = fx_macro();
        let t = pair(&f).await;
        let wait = || Step::Wait(Duration::from_millis(800));
        let steps = [wait(), wait(), Step::Run(Action::Mute)];
        let e = run_steps(&f.state, &steps, &None, &t, Duration::from_secs(1)).await.err().expect("too long");
        assert!(matches!(e, MacroError::TooLong));
        assert!(calls(&f).is_empty());
        assert_eq!(macro_reply(&e), (StatusCode::GATEWAY_TIMEOUT, "The macro took too long; later steps were skipped".to_owned()));
        assert!(run_steps(&f.state, &steps, &None, &t, Duration::from_secs(2)).await.is_ok());
        // The last step is cut off at the deadline too, so the macro did not finish.
        let start = tokio::time::Instant::now();
        let e = run_steps(&f.state, &[wait(), wait()], &None, &t, Duration::from_secs(1)).await.err().expect("too long");
        assert!(matches!(e, MacroError::TooLong));
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn stuck_step_frees_the_lock_at_the_deadline() {
        let toml = "[[button]]\nlabel='Slow'\naction='multi'\nsteps = [ { action = 'volume_up' }, { action = 'mute' } ]\n";
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let outcome: Runner = Arc::new(move |a| {
            if *a == Action::Mute {
                let _ = gate.lock().unwrap().recv();
            }
            Ok(())
        });
        let f = Arc::new(fx_runner(toml, config::parse(toml).unwrap(), outcome));
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let slow = spawn_press(&f, &t, &rev, 0);
        until(|| calls(&f) == [Action::VolumeUp, Action::Mute]).await;
        // A running blocking task stops auto-advance, so move the clock by hand.
        tokio::time::advance(MACRO_DEADLINE - Duration::from_millis(1)).await;
        assert!(!slow.is_finished() && f.state.macro_lock.try_lock().is_err());
        tokio::time::advance(Duration::from_millis(1)).await;
        let reply = slow.await.unwrap();
        assert_eq!(reply, (StatusCode::GATEWAY_TIMEOUT, json!({ "error": "The macro took too long; later steps were skipped" })));
        assert!(f.state.macro_lock.try_lock().is_ok(), "the lock is free while the runner thread still blocks");
        release.send(()).unwrap();
    }

    #[tokio::test]
    async fn deck_hides_text_link_and_steps() {
        let toml = "[[page]]\nname='Main'\n\
            [[page.button]]\nlabel='T'\naction='text'\ntext='MARK-1'\n\
            [[page.button]]\nlabel='U'\naction='url'\ntarget='https://MARK-2.example/?t=MARK-3'\n\
            [[page.button]]\nlabel='M'\naction='multi'\nsteps = [ { action = 'text', text = 'MARK-4' }, { action = 'launch', target = 'MARK-5' } ]\n";
        let f = fx_with(toml, config::parse(toml).unwrap());
        let t = pair(&f).await;
        let (s, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(!v.to_string().contains("MARK"), "{v}");
        let buttons = all_buttons(&v);
        let kinds: Vec<_> = buttons.iter().map(|b| b["kind"].clone()).collect();
        assert_eq!(kinds, [Value::Null, Value::Null, json!("multi")]);
        for b in &buttons {
            for key in ["target", "text", "steps"] {
                assert!(b.get(key).is_none(), "{key} in {b}");
            }
        }
    }

    #[tokio::test]
    async fn rev_covers_steps() {
        let f = fx_macro();
        let t = pair(&f).await;
        let old = deck_rev(&f, &t).await;
        std::fs::write(&f.cfg, MACRO_TOML.replace("wait = 1500", "wait = 1600")).unwrap();
        assert_ne!(deck_rev(&f, &t).await, old);
    }

    #[tokio::test]
    async fn editor_put_round_trips_macro() {
        let f = fx_macro();
        let v = get_config(&f).await;
        let mut config = v["config"].clone();
        config["pages"][0]["buttons"][GO]["steps"].as_array_mut().expect("steps").push(json!({ "text": "Hi\n", "action": "text" }));
        let (s, r) = put_config(&f, &v["rev"], &config).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        let saved = std::fs::read_to_string(&f.cfg).unwrap();
        assert!(saved.contains("[[page.button.steps]]"), "{saved}");
        let again = get_config(&f).await;
        assert_eq!(again["config"]["pages"][0]["buttons"][GO]["steps"], config["pages"][0]["buttons"][GO]["steps"]);
    }

    #[tokio::test]
    async fn editor_api_unknown_method_is_404() {
        let f = fx();
        for (m, uri) in [("OPTIONS", "/api/editor/config"), ("PATCH", "/api/editor/config"), ("POST", "/api/editor/devices")] {
            let (s, _, body) = send_raw(&f, LOCAL, editor_req(&f, m, uri, None)).await;
            assert_eq!((s, body.len()), (StatusCode::NOT_FOUND, 0), "{m} {uri}");
            let mut bare = editor_req(&f, m, uri, None);
            bare.headers_mut().remove("x-tapamori-editor");
            let (s, _, body) = send_raw(&f, LOCAL, bare).await;
            assert_eq!((s, body.len()), (StatusCode::NOT_FOUND, 0), "{m} {uri} without secret");
        }
        let (s, _, body) = send_raw(&f, LOCAL, editor_req(&f, "HEAD", "/api/editor/config", None)).await;
        assert_eq!((s, body.len()), (StatusCode::OK, 0));
    }

    #[tokio::test]
    async fn image_too_large_is_json() {
        let f = fx();
        let (s, _, body) = send_raw(&f, LOCAL, upload_req(&f, "big.png", vec![0; crate::images::MAX_IMAGE_BYTES + 1])).await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(String::from_utf8(body).unwrap(), r#"{"error":"Use an image of at most 1 MB"}"#);
    }

    #[tokio::test]
    async fn image_save_failure_is_500() {
        let f = fx();
        std::fs::write(&f.state.images_dir, b"file").unwrap();
        let (s, v, _, _) = send(&f, LOCAL, upload_req(&f, "a.png", png(b"a"))).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(v["error"].as_str().unwrap().starts_with("Could not save image: "), "{v}");
    }

    #[tokio::test]
    async fn deck_change_resends_profile_page() {
        let f = fx();
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        live_json(next_msg(&mut ws).await);
        f.live_tx.send(foreground(Some("game.exe"))).unwrap();
        // The socket takes in the foreground change; no page maps to it, so nothing is sent.
        assert!(tokio::time::timeout(std::time::Duration::from_millis(200), next_msg(&mut ws)).await.is_err(), "page stays null, so nothing is sent");
        let got = get_config(&f).await;
        let mut config = got["config"].clone();
        let pages = config["pages"].as_array().unwrap();
        assert!(pages.len() >= 2, "default deck needs a second page");
        let name = pages[1]["name"].clone();
        config["pages"][1]["apps"] = json!(["game.exe"]);
        let (s, v) = put_config(&f, &got["rev"], &config).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let msg = tokio::time::timeout(std::time::Duration::from_secs(1), next_msg(&mut ws)).await.expect("no resend after deck change");
        assert_eq!(live_json(msg)["page"], name);
    }

    #[tokio::test]
    async fn rename_save_failure_is_500() {
        let f = fx();
        pair(&f).await;
        let id = device_id(&f, "Device").await;
        let state_file = f.cfg.with_file_name("state.json");
        std::fs::remove_file(&state_file).unwrap();
        std::fs::create_dir(&state_file).unwrap();
        let uri = format!("/api/editor/devices/{id}");
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "PATCH", &uri, Some(r#"{"label":"New"}"#))).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(v["error"].as_str().unwrap().starts_with("Could not save: "), "{v}");
        assert_eq!(list_devices(&f).await.0[0]["label"], "Device");
    }

    #[test]
    fn byte_range_rejects_malformed() {
        for h in ["bytes=a-b", "bytes=", "bytes=-", "bytes=99999999999999999999-", ""] {
            assert_eq!(byte_range(Some(h), 100), Ok(None), "{h:?}");
        }
        assert_eq!(byte_range(Some("bytes=0-"), 0), Err(()));
    }

    const DISCORD_TOML: &str = "[[button]]\nlabel='M'\naction='discord_mute'\n\
        [[button]]\nlabel='D'\naction='discord_deafen'\nkeys='ctrl+alt+d'\n\
        [[button]]\nlabel='S'\naction='discord_sound'\n\
        [[button]]\nlabel='X'\naction='multi'\nsteps=[{action='discord_sound'},{action='discord_mute'}]\n";

    #[tokio::test]
    async fn discord_shortcuts_run_the_hotkey_with_default_or_own_keys() {
        let f = fx_tiles(DISCORD_TOML);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        assert_eq!(press_id(&f, &t, &rev, 0).await, (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(press_id(&f, &t, &rev, 1).await, (StatusCode::OK, json!({ "ok": true })));
        let k = |s: &str| crate::keys::parse_keys(s).unwrap();
        assert_eq!(calls(&f), [Action::DiscordMute { keys: k("ctrl+shift+f13") }, Action::DiscordDeafen { keys: k("ctrl+alt+d") }]);
    }

    #[tokio::test]
    async fn discord_sound_toggles_and_returns_state() {
        let f = fx_tiles(DISCORD_TOML);
        let t = pair(&f).await;
        let (_, deck, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let b = &deck["pages"][0]["buttons"];
        assert_eq!((&b[2]["kind"], &b[2]["cat"]), (&json!("discord_sound"), &json!("media")));
        assert_eq!((&b[0]["kind"], &b[0]["cat"]), (&json!("discord_mute"), &json!("media")));
        let rev = deck_rev(&f, &t).await;
        assert_eq!(press_id(&f, &t, &rev, 2).await, (StatusCode::OK, json!({ "ok": true, "discord_sound": true })));
        assert_eq!(f.state.live.borrow().discord_sound, Some(true));
        assert_eq!(press_id(&f, &t, &rev, 2).await, (StatusCode::OK, json!({ "ok": true, "discord_sound": false })));
        assert!(calls(&f).is_empty(), "the hotkey runner never sees discord_sound");
        assert_eq!(press_id(&f, &t, &rev, 3).await, (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(*f.discord.0.lock().unwrap(), Some(true));
        assert_eq!(calls(&f), [Action::DiscordMute { keys: crate::keys::parse_keys("ctrl+shift+f13").unwrap() }]);
    }

    const RPC_TOML: &str = "[discord]\nclient_id='123456789012345678'\nclient_secret='d-secret'\n";

    fn fx_rpc() -> Fx {
        let toml = format!("{RPC_TOML}{DISCORD_TOML}");
        fx_tiles(&toml)
    }

    fn voice_state(mute: bool, deaf: bool) -> crate::discord_rpc::DiscordState {
        use crate::discord_rpc::{DiscordState, DiscordStatus, Voice};
        DiscordState { status: DiscordStatus::Connected, voice: Some(Voice { mute, deaf }) }
    }

    /// Presses `id`, answering the one RPC command it sends with `reply`; returns the press and what was sent.
    async fn press_rpc(f: &mut Fx, id: usize, reply: Result<crate::discord_rpc::Voice, String>) -> ((StatusCode, Value), (Option<bool>, Option<bool>)) {
        let mut commands = std::mem::replace(&mut f.rpc.commands, tokio::sync::mpsc::channel(1).1);
        let t = pair(f).await;
        let rev = deck_rev(f, &t).await;
        let (press, sent) = tokio::join!(press_id(f, &t, &rev, id), async {
            match tokio::time::timeout(Duration::from_secs(2), commands.recv()).await {
                Ok(Some(crate::discord_rpc::Command::Set { mute, deaf, reply: tx })) => {
                    let _ = tx.send(reply);
                    (mute, deaf)
                }
                _ => panic!("the press did not reach Discord"),
            }
        });
        f.rpc.commands = commands;
        (press, sent)
    }

    #[tokio::test]
    async fn press_uses_rpc_when_connected() {
        use crate::discord_rpc::Voice;
        let mut f = fx_rpc();
        f.rpc.state.send(voice_state(false, true)).unwrap();
        let (press, sent) = press_rpc(&mut f, 0, Ok(Voice { mute: true, deaf: true })).await;
        assert_eq!(press, (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(sent, (Some(true), None));
        let (_, sent) = press_rpc(&mut f, 1, Ok(Voice { mute: true, deaf: false })).await;
        assert_eq!(sent, (None, Some(false)), "deafen flips deaf");
        assert!(calls(&f).is_empty(), "no hotkey while RPC works");
    }

    #[tokio::test]
    async fn press_falls_back_to_hotkeys_when_rpc_down() {
        let f = fx_rpc();
        for status in [crate::discord_rpc::DiscordStatus::NotRunning, crate::discord_rpc::DiscordStatus::NeedsConnect] {
            f.rpc.state.send(crate::discord_rpc::DiscordState { status, voice: None }).unwrap();
            let t = pair(&f).await;
            let rev = deck_rev(&f, &t).await;
            assert_eq!(press_id(&f, &t, &rev, 0).await, (StatusCode::OK, json!({ "ok": true })));
        }
        assert_eq!(calls(&f).len(), 2);
        assert!(matches!(calls(&f)[0], Action::DiscordMute { .. }));
    }

    #[tokio::test]
    async fn press_falls_back_to_hotkeys_when_rpc_set_fails() {
        let mut f = fx_rpc();
        f.rpc.state.send(voice_state(false, false)).unwrap();
        let (press, _) = press_rpc(&mut f, 0, Err("Discord is not connected".into())).await;
        assert_eq!(press, (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(calls(&f).len(), 1);
    }

    #[tokio::test]
    async fn live_has_discord_voice_only_when_connected_and_on_deck() {
        let f = fx_rpc();
        let t = pair(&f).await;
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        assert!(live_json(next_msg(&mut ws).await).get("discord_voice").is_none(), "not connected");
        f.rpc.state.send(voice_state(true, false)).unwrap();
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!(v["discord_voice"], json!({ "mute": true, "deaf": false }));
        f.rpc.state.send(voice_state(true, true)).unwrap();
        assert_eq!(live_json(next_msg(&mut ws).await)["discord_voice"], json!({ "mute": true, "deaf": true }));

        let toml = format!("{RPC_TOML}[[button]]\nlabel='S'\naction='discord_sound'\n");
        let f = fx_tiles(&toml);
        f.rpc.state.send(voice_state(true, false)).unwrap();
        let t = pair(&f).await;
        let mut ws = live_connect(live_server(&f).await, Some(&t)).await;
        assert!(live_json(next_msg(&mut ws).await).get("discord_voice").is_none(), "no such button");
    }

    async fn status_json(f: &Fx) -> Value {
        send(f, LOCAL, editor_req(f, "GET", "/api/editor/status", None)).await.1
    }

    async fn post_connect(f: &Fx) -> (StatusCode, Value) {
        let (s, v, _, _) = send(f, LOCAL, editor_req(f, "POST", "/api/editor/discord/connect", None)).await;
        (s, v)
    }

    async fn answer_connect(commands: &mut tokio::sync::mpsc::Receiver<crate::discord_rpc::Command>, result: Result<(), String>) {
        match tokio::time::timeout(Duration::from_secs(2), commands.recv()).await {
            Ok(Some(crate::discord_rpc::Command::Connect(tx))) => tx.send(result).unwrap(),
            _ => panic!("no connect command"),
        }
    }

    #[tokio::test]
    async fn status_reports_discord_state() {
        use crate::discord_rpc::{DiscordState, DiscordStatus};
        let f = fx();
        assert_eq!(status_json(&f).await["discord"], "off");
        let f = fx_rpc();
        for (status, text) in [
            (DiscordStatus::Off, "off"),
            (DiscordStatus::NeedsConnect, "needs_connect"),
            (DiscordStatus::NotRunning, "not_running"),
            (DiscordStatus::Connected, "connected"),
        ] {
            f.rpc.state.send(DiscordState { status, voice: None }).unwrap();
            assert_eq!(status_json(&f).await["discord"], text);
        }
        assert_eq!(f.rpc.settings.borrow().as_ref().map(|s| s.client_id.as_str()), Some("123456789012345678"));
    }

    #[tokio::test]
    async fn editor_get_config_never_returns_client_secret() {
        let f = fx_rpc();
        let (s, v, _, text) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/config", None)).await;
        assert_eq!(s, StatusCode::OK);
        assert!(!text.contains("d-secret"), "{text}");
        assert_eq!(v["config"]["discord"]["secret_set"], true);
        assert_eq!(v["config"]["discord"]["client_id"], "123456789012345678");
        let (_, _, _, status) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/status", None)).await;
        assert!(!status.contains("d-secret"));
    }

    #[tokio::test]
    async fn discord_connect_endpoint_maps_results() {
        let mut f = fx_rpc();
        let mut commands = std::mem::replace(&mut f.rpc.commands, tokio::sync::mpsc::channel(1).1);
        let (res, ()) = tokio::join!(post_connect(&f), answer_connect(&mut commands, Ok(())));
        assert_eq!(res, (StatusCode::OK, json!({ "status": "off" })), "status of the handle after connect");
        let (res, ()) = tokio::join!(post_connect(&f), answer_connect(&mut commands, Err("Discord is not running".into())));
        assert_eq!(res, (StatusCode::BAD_GATEWAY, json!({ "error": "Discord is not running" })));
        // A second request while one waits for approval.
        let (first, second, ()) = tokio::join!(post_connect(&f), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            post_connect(&f).await
        }, async {
            let tx = match commands.recv().await {
                Some(crate::discord_rpc::Command::Connect(tx)) => tx,
                _ => panic!("no connect command"),
            };
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _ = tx.send(Ok(()));
        });
        assert_eq!(second.0, StatusCode::CONFLICT);
        assert_eq!(first.0, StatusCode::OK);
        let plain = fx();
        assert_eq!(post_connect(&plain).await.0, StatusCode::BAD_GATEWAY, "without [discord] the handle says it is not set up");
    }

    #[tokio::test]
    async fn discord_sound_without_session_is_502() {
        let f = fx_tiles(DISCORD_TOML);
        *f.discord.0.lock().unwrap() = None;
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        assert_eq!(press_id(&f, &t, &rev, 2).await, (StatusCode::BAD_GATEWAY, json!({ "error": "Discord is not playing audio" })));
        assert_eq!(
            press_id(&f, &t, &rev, 3).await,
            (StatusCode::BAD_GATEWAY, json!({ "error": "Step 1 of 2 failed: Discord is not playing audio" }))
        );
    }

    const MIC_TOML: &str = "[[button]]\nlabel='M'\naction='mic_mute'\n\
        [[button]]\nlabel='X'\naction='multi'\nsteps=[{action='mic_mute'}]\n";

    #[tokio::test]
    async fn mic_mute_toggles_and_without_microphone_is_502() {
        let f = fx_tiles(MIC_TOML);
        let t = pair(&f).await;
        let (_, deck, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let b = &deck["pages"][0]["buttons"];
        assert_eq!((&b[0]["kind"], &b[0]["cat"]), (&json!("mic_mute"), &json!("media")));
        let rev = deck_rev(&f, &t).await;
        assert_eq!(press_id(&f, &t, &rev, 0).await, (StatusCode::OK, json!({ "ok": true, "mic_muted": true })));
        assert_eq!(f.state.live.borrow().mic_muted, Some(true));
        assert_eq!(press_id(&f, &t, &rev, 1).await, (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(*f.mic.0.lock().unwrap(), [false, false]);
        assert!(calls(&f).is_empty(), "the hotkey runner never sees mic_mute");
        // Console and communications microphones disagree: the press mutes both.
        *f.mic.0.lock().unwrap() = vec![false, true];
        assert_eq!(press_id(&f, &t, &rev, 0).await, (StatusCode::OK, json!({ "ok": true, "mic_muted": true })));
        assert_eq!(*f.mic.0.lock().unwrap(), [true, true]);
        *f.mic.0.lock().unwrap() = Vec::new();
        assert_eq!(press_id(&f, &t, &rev, 0).await, (StatusCode::BAD_GATEWAY, json!({ "error": "No microphone found" })));
    }

    #[tokio::test]
    async fn live_sends_mic_muted_only_with_its_key() {
        use std::sync::atomic::Ordering::Relaxed;
        let state = crate::audio::LiveState { mic_muted: Some(true), ..Default::default() };
        for (toml, shown) in [(MIC_TOML, true), (PLAIN_TOML, false)] {
            let f = fx_tiles(toml);
            assert_eq!(f.state.wants.mic.load(Relaxed), shown, "{toml}");
            let t = pair(&f).await;
            f.live_tx.send(state.clone()).unwrap();
            let addr = live_server(&f).await;
            let mut ws = live_connect(addr, Some(&t)).await;
            let v = live_json(next_msg(&mut ws).await);
            assert_eq!(v.get("mic_muted"), shown.then_some(&json!(true)), "{toml}");
        }
    }

    const OUTPUT_TOML: &str = "[[button]]\nlabel='A'\naction='audio_output'\ntarget='a'\n\
        [[button]]\nlabel='G'\naction='audio_output'\ntarget='Gone'\n\
        [[button]]\nlabel='X'\naction='multi'\nsteps=[{action='audio_output', target='B'}]\n";

    #[tokio::test]
    async fn missing_output_device_errors() {
        let f = fx_tiles(OUTPUT_TOML);
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        let (s, v) = press_id(&f, &t, &rev, 1).await;
        assert_eq!(s, StatusCode::BAD_GATEWAY);
        assert!(v["error"].as_str().unwrap().contains("No audio output named Gone"), "{v}");
        assert!(f.output.sets.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn press_sets_device_and_live_lights_it() {
        let f = fx_tiles(OUTPUT_TOML);
        let t = pair(&f).await;
        let (_, deck, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        let b = &deck["pages"][0]["buttons"];
        assert_eq!((&b[0]["kind"], &b[0]["cat"], &b[0]["target"]), (&json!("audio_output"), &json!("system"), &json!("a")));
        let rev = deck_rev(&f, &t).await;
        // The case of the config does not matter; the device's own name is used.
        assert_eq!(press_id(&f, &t, &rev, 0).await, (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(*f.output.sets.lock().unwrap(), ["A"]);
        assert_eq!(f.state.live.borrow().output.as_deref(), Some("A"));
        assert!(calls(&f).is_empty(), "the runner never sees audio_output");
        assert_eq!(press_id(&f, &t, &rev, 2).await, (StatusCode::OK, json!({ "ok": true })));
        assert_eq!(*f.output.sets.lock().unwrap(), ["A", "B"]);
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        assert_eq!(live_json(next_msg(&mut ws).await).get("output"), Some(&json!("B")));
        let plain = fx_tiles(PLAIN_TOML);
        assert!(!plain.state.wants.output.load(std::sync::atomic::Ordering::Relaxed));
        assert!(f.state.wants.output.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[tokio::test]
    async fn editor_lists_outputs_sorted() {
        let f = fx();
        let (s, v, _, _) = send(&f, LOCAL, editor_req(&f, "GET", "/api/editor/audio/outputs", None)).await;
        assert_eq!((s, v), (StatusCode::OK, json!({ "names": ["A", "B"] })));
    }

    #[tokio::test]
    async fn live_sends_discord_sound_only_with_its_key() {
        use std::sync::atomic::Ordering::Relaxed;
        let state = crate::audio::LiveState { discord_sound: Some(true), ..Default::default() };
        for (toml, shown) in [(DISCORD_TOML, true), (PLAIN_TOML, false), ("[[button]]\nlabel='X'\naction='multi'\nsteps=[{action='discord_sound'}]\n", false)] {
            let f = fx_tiles(toml);
            assert_eq!(f.state.wants.discord.load(Relaxed), shown, "{toml}");
            let t = pair(&f).await;
            f.live_tx.send(state.clone()).unwrap();
            let addr = live_server(&f).await;
            let mut ws = live_connect(addr, Some(&t)).await;
            let v = live_json(next_msg(&mut ws).await);
            assert_eq!(v.get("discord_sound"), shown.then_some(&json!(true)), "{toml}");
        }
        let f = fx_tiles(DISCORD_TOML);
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        assert_eq!(live_json(next_msg(&mut ws).await).get("discord_sound"), Some(&Value::Null), "no session reads null");
        assert_eq!(f.state.wants.decks.load(Relaxed), 1, "the poller reads Discord only while a deck is connected");
    }

    const MIXER_TOML: &str = "[[button]]\nlabel='Mix'\naction='mixer'\n";
    const SPOTIFY: &str = "0123456789abcdef";

    fn mixer_apps() -> Vec<crate::mixer::MixerApp> {
        use crate::mixer::MixerApp;
        vec![
            MixerApp { target: 0x0123456789abcdef, name: "Spotify".into(), volume: 45, muted: false, icon: Some("00112233aabbccdd".into()), system: false },
            MixerApp { target: 0xfedcba9876543210, name: "System sounds".into(), volume: 50, muted: false, icon: None, system: true },
        ]
    }

    /// A mixer deck whose fake and live state both list `mixer_apps`, paired, with its revision.
    async fn mixer_fx() -> (Fx, String, String) {
        let f = fx_tiles(MIXER_TOML);
        *f.mixer.apps.lock().unwrap() = Some(mixer_apps());
        f.live_tx.send(crate::audio::LiveState { mixer: Some(mixer_apps()), ..Default::default() }).unwrap();
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        (f, t, rev)
    }

    async fn mixer_press(f: &Fx, t: &str, rev: &str, body: Value) -> (StatusCode, Value) {
        let (s, v, _) = press_with_revision(f, Some(t), &body.to_string(), rev).await;
        (s, v)
    }

    #[tokio::test]
    async fn sync_sets_wants_mixer() {
        use std::sync::atomic::Ordering::Relaxed;
        let f = fx_tiles(MIXER_TOML);
        let t = pair(&f).await;
        assert!(f.state.wants.mixer.load(Relaxed));
        std::fs::write(&f.cfg, PLAIN_TOML).unwrap();
        deck_rev(&f, &t).await;
        assert!(!f.state.wants.mixer.load(Relaxed));
    }

    #[tokio::test]
    async fn live_sends_mixer_only_with_its_key() {
        use std::sync::atomic::Ordering::Relaxed;
        let state = crate::audio::LiveState { mixer: Some(mixer_apps()), ..Default::default() };
        let expected = json!([
            {"id": SPOTIFY, "name": "Spotify", "volume": 45, "muted": false, "icon": "00112233aabbccdd", "system": false},
            {"id": "fedcba9876543210", "name": "System sounds", "volume": 50, "muted": false, "icon": null, "system": true},
        ]);
        for (toml, shown) in [(MIXER_TOML, true), (PLAIN_TOML, false)] {
            let f = fx_tiles(toml);
            assert_eq!(f.state.wants.mixer.load(Relaxed), shown, "{toml}");
            let t = pair(&f).await;
            f.live_tx.send(state.clone()).unwrap();
            let addr = live_server(&f).await;
            let mut ws = live_connect(addr, Some(&t)).await;
            let v = live_json(next_msg(&mut ws).await);
            assert_eq!(v.get("mixer"), shown.then_some(&expected), "{toml}");
        }
    }

    #[tokio::test]
    async fn live_mixer_null_without_read() {
        let f = fx_tiles(MIXER_TOML);
        let t = pair(&f).await;
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        assert_eq!(live_json(next_msg(&mut ws).await).get("mixer"), Some(&Value::Null));
    }

    #[tokio::test]
    async fn mixer_volume_routes() {
        let (f, t, rev) = mixer_fx().await;
        let ok = (StatusCode::OK, json!({ "ok": true }));
        assert_eq!(mixer_press(&f, &t, &rev, json!({ "id": 0, "cmd": "volume", "target": SPOTIFY, "value": 70 })).await, ok);
        assert_eq!(*f.mixer.calls.lock().unwrap(), [format!("volume {SPOTIFY} 70")]);
        assert!(f.calls.lock().unwrap().is_empty());
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!((&v["mixer"][0]["volume"], &v["mixer"][1]["volume"]), (&json!(70), &json!(50)), "published at once");
        assert_eq!(mixer_press(&f, &t, &rev, json!({ "id": 0, "cmd": "volume", "target": "windows", "value": 30 })).await, ok);
        assert_eq!(mixer_press(&f, &t, &rev, json!({ "id": 0, "cmd": "mute", "target": "windows" })).await, ok);
        assert_eq!(*f.calls.lock().unwrap(), [Action::Volume { level: Some(30) }, Action::Mute]);
        assert_eq!(f.mixer.calls.lock().unwrap().len(), 1, "the Windows row never touches an app");
    }

    #[tokio::test]
    async fn mixer_mute_toggles_and_lights_row() {
        let (f, t, rev) = mixer_fx().await;
        let reply = mixer_press(&f, &t, &rev, json!({ "id": 0, "cmd": "mute", "target": SPOTIFY })).await;
        assert_eq!(reply, (StatusCode::OK, json!({ "ok": true, "muted": true })));
        assert_eq!(*f.mixer.calls.lock().unwrap(), [format!("mute {SPOTIFY}")]);
        assert!(f.calls.lock().unwrap().is_empty());
        let addr = live_server(&f).await;
        let mut ws = live_connect(addr, Some(&t)).await;
        let v = live_json(next_msg(&mut ws).await);
        assert_eq!((&v["mixer"][0]["muted"], &v["mixer"][1]["muted"]), (&json!(true), &json!(false)));
    }

    #[tokio::test]
    async fn mixer_mutes_at_once_are_serialized() {
        let (f, t, rev) = mixer_fx().await;
        let body = json!({ "id": 0, "cmd": "mute", "target": SPOTIFY });
        // The fake reads, waits, then writes, as Windows does: unserialized, both would read unmuted.
        let (a, b) = tokio::join!(mixer_press(&f, &t, &rev, body.clone()), mixer_press(&f, &t, &rev, body.clone()));
        let mut muted = [a.1["muted"].clone(), b.1["muted"].clone()];
        muted.sort_by_key(|m| m.as_bool());
        assert_eq!(muted, [json!(false), json!(true)], "{a:?} {b:?}");
        assert!(!f.mixer.read().unwrap()[0].muted, "toggled twice");
        assert!(!f.state.live.borrow().mixer.as_ref().unwrap()[0].muted, "published in toggle order");
    }

    #[tokio::test]
    async fn mixer_bad_bodies_are_400() {
        let (f, t, rev) = mixer_fx().await;
        for body in [
            json!({ "id": 0, "cmd": "volume", "target": SPOTIFY, "value": 101 }),
            json!({ "id": 0, "cmd": "volume", "target": SPOTIFY, "value": -1 }),
            json!({ "id": 0, "cmd": "volume", "target": "windows", "value": "50" }),
            json!({ "id": 0, "cmd": "volume", "target": SPOTIFY }),
            json!({ "id": 0, "cmd": "volume", "target": "zz", "value": 5 }),
            json!({ "id": 0, "cmd": "volume", "value": 5 }),
            json!({ "id": 0, "cmd": "seek", "target": SPOTIFY, "value": 5 }),
            json!({ "id": 0, "cmd": "mute", "target": SPOTIFY, "value": 1 }),
            json!({ "id": 0, "target": SPOTIFY }),
            json!({ "id": 0 }),
        ] {
            let (s, v) = mixer_press(&f, &t, &rev, body.clone()).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body} {v}");
        }
        let (_, v) = mixer_press(&f, &t, &rev, json!({ "id": 0, "cmd": "volume", "target": "zz", "value": 5 })).await;
        assert_eq!(v, json!({ "error": "Missing target" }));
        assert!(f.calls.lock().unwrap().is_empty());
        assert!(f.mixer.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn mixer_app_gone_is_412() {
        let (f, t, rev) = mixer_fx().await;
        let gone = (StatusCode::PRECONDITION_FAILED, json!({ "error": crate::mixer::MIXER_APP_GONE }));
        for cmd in [json!({ "id": 0, "cmd": "mute", "target": "1111111111111111" }), json!({ "id": 0, "cmd": "volume", "target": "1111111111111111", "value": 5 })] {
            assert_eq!(mixer_press(&f, &t, &rev, cmd).await, gone);
        }
        *f.mixer.fail.lock().unwrap() = Some("could not".into());
        let reply = mixer_press(&f, &t, &rev, json!({ "id": 0, "cmd": "mute", "target": SPOTIFY })).await;
        assert_eq!(reply, (StatusCode::BAD_GATEWAY, json!({ "error": "could not" })));
        assert!(!f.state.live.borrow().mixer.as_ref().unwrap()[0].muted, "a failed toggle lights nothing");
    }

    #[tokio::test]
    async fn app_icon_route_auth_and_rev() {
        let f = fx_tiles(MIXER_TOML);
        let t = pair(&f).await;
        let rev = "00112233aabbccdd";
        let icon = Arc::new(crate::mixer::AppIcon { rev: rev.into(), bytes: COVER_PNG.to_vec() });
        f.mixer.icons.lock().unwrap().insert(rev.into(), icon);
        let uri = format!("/api/app-icon/{rev}");
        let (s, _, _) = send_raw(&f, REMOTE, cover_req(&uri, None)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        for wrong in ["/api/app-icon/0123456789abcdef", "/api/app-icon/..%5Ctapamori.toml"] {
            let (s, _, _) = send_raw(&f, REMOTE, cover_req(wrong, Some(&t))).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{wrong}");
        }
        let (s, h, body) = send_raw(&f, REMOTE, cover_req(&uri, Some(&t))).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, COVER_PNG);
        assert_eq!(h["content-type"], "image/png");
        assert_eq!(h["x-content-type-options"], "nosniff");
        assert_eq!(h["cache-control"], "private, max-age=31536000, immutable");
        std::fs::write(&f.cfg, PLAIN_TOML).unwrap();
        deck_rev(&f, &t).await;
        let (s, _, _) = send_raw(&f, REMOTE, cover_req(&uri, Some(&t))).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "no deck shows a mixer");
    }

    const HOLD_TOML: &str = "[[button]]\nlabel='Talk'\naction='hotkey'\nkeys='F13'\nhold=true\n[[button]]\nlabel='Copy'\naction='hotkey'\nkeys='Ctrl+C'\n";
    const F13: u16 = 0x7C;

    async fn hold_fx() -> (Fx, String, String) {
        let f = fx_with(HOLD_TOML, config::parse(HOLD_TOML).unwrap());
        let t = pair(&f).await;
        let rev = deck_rev(&f, &t).await;
        (f, t, rev)
    }

    async fn hold_cmd(f: &Fx, t: &str, rev: &str, id: usize, cmd: &str) -> StatusCode {
        press_with_revision(f, Some(t), &json!({ "id": id, "cmd": cmd }).to_string(), rev).await.0
    }

    async fn hold_gesture(f: &Fx, t: &str, rev: &str, cmd: &str, hold: &str) -> StatusCode {
        press_with_revision(f, Some(t), &json!({ "id": 0, "cmd": cmd, "hold": hold }).to_string(), rev).await.0
    }

    fn key_log(f: &Fx) -> Vec<(Vec<u16>, bool)> {
        f.keys.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn deck_json_carries_hold() {
        let (f, t, _) = hold_fx().await;
        let (_, deck, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(deck["pages"][0]["buttons"][0]["hold"], true);
        assert_eq!(deck["pages"][0]["buttons"][1]["hold"], false);
    }

    #[tokio::test(start_paused = true)]
    async fn hold_down_presses_once_and_refreshes() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        let first = f.state.held.lock().unwrap()[&0].1;
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        assert_eq!(key_log(&f), [(vec![F13], true)]);
        assert_eq!(f.state.held.lock().unwrap()[&0].1, first + Duration::from_secs(1));
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn hold_up_releases() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "up").await, StatusCode::OK);
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        assert!(f.state.held.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn hold_up_without_down_is_ok_noop() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "up").await, StatusCode::OK);
        assert!(key_log(&f).is_empty());
    }

    #[tokio::test]
    async fn plain_press_on_hold_button_is_400() {
        let (f, t, rev) = hold_fx().await;
        for body in [r#"{"id":0}"#, r#"{"id":0,"cmd":"toggle"}"#, r#"{"id":0,"cmd":"down","value":1}"#] {
            let (s, _, _) = press_with_revision(&f, Some(&t), body, &rev).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        }
        assert!(key_log(&f).is_empty());
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn down_on_non_hold_button_is_400() {
        let (f, t, rev) = hold_fx().await;
        for cmd in ["down", "up"] {
            assert_eq!(hold_cmd(&f, &t, &rev, 1, cmd).await, StatusCode::BAD_REQUEST, "{cmd}");
        }
        assert!(key_log(&f).is_empty());
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn hold_down_with_stale_rev_is_409() {
        let (f, t, _) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, "stale", 0, "down").await, StatusCode::CONFLICT);
        assert!(key_log(&f).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn sweep_releases_after_3s() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        let at = f.state.held.lock().unwrap()[&0].1;
        sweep_held(&f.state, at + Duration::from_millis(2900));
        assert_eq!(key_log(&f).len(), 1, "still held");
        sweep_held(&f.state, at + Duration::from_millis(3100));
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        assert!(f.state.held.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn deck_change_releases_held() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        // An unchanged reload keeps the key down.
        deck_rev(&f, &t).await;
        assert_eq!(key_log(&f).len(), 1);
        std::fs::write(&f.cfg, HOLD_TOML.replace("Talk", "Speak")).unwrap();
        deck_rev(&f, &t).await;
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        assert!(f.state.held.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn unpair_releases_held() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        let id = device_id(&f, "Device").await;
        let (s, _, _, _) = send(&f, LOCAL, editor_req(&f, "DELETE", &format!("/api/editor/devices/{id}"), None)).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        assert!(f.state.held.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn new_pairing_code_releases_held() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        let (s, _, _, _) = send(&f, LOCAL, editor_req(&f, "POST", "/api/editor/pairing/new", None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
    }

    #[tokio::test]
    async fn failed_release_is_retried_by_the_sweeper() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        f.key_outcomes.lock().unwrap().push_back(Err("blocked".into()));
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "up").await, StatusCode::INTERNAL_SERVER_ERROR);
        // The id is free again: a new down presses, and its own up releases.
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "up").await, StatusCode::OK);
        assert_eq!(key_log(&f).len(), 4);
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        f.key_outcomes.lock().unwrap().extend([Err("blocked".into()), Err("still blocked".into())]);
        release_all_held(&f.state);
        sweep_held(&f.state, tokio::time::Instant::now());
        assert_eq!(key_log(&f).len(), 7, "one retry per sweep");
        sweep_held(&f.state, tokio::time::Instant::now());
        sweep_held(&f.state, tokio::time::Instant::now());
        let log = key_log(&f);
        assert_eq!(log.len(), 8, "{log:?}");
        assert_eq!(log[7], (vec![F13], false));
        assert!(f.state.pending_release.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn sweep_retries_a_failed_timeout_release() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        let at = f.state.held.lock().unwrap()[&0].1;
        f.key_outcomes.lock().unwrap().push_back(Err("blocked".into()));
        sweep_held(&f.state, at + HOLD_TIMEOUT);
        assert!(f.state.held.lock().unwrap().is_empty());
        sweep_held(&f.state, at + HOLD_TIMEOUT);
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false), (vec![F13], false)]);
        sweep_held(&f.state, at + HOLD_TIMEOUT);
        assert_eq!(key_log(&f).len(), 3);
    }

    #[tokio::test]
    async fn up_with_a_stale_rev_still_releases() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        assert_eq!(hold_cmd(&f, &t, "stale", 0, "up").await, StatusCode::OK);
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        // Nothing held: a stale rev is a 409 as before.
        assert_eq!(hold_cmd(&f, &t, "stale", 0, "up").await, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn down_after_quit_is_refused() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        stop_holding(&f.state);
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        assert!(f.state.held.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_press_releases_and_keeps_nothing() {
        let (f, t, rev) = hold_fx().await;
        f.key_outcomes.lock().unwrap().push_back(Err("blocked".into()));
        let (s, v, _) = press_with_revision(&f, Some(&t), r#"{"id":0,"cmd":"down"}"#, &rev).await;
        assert_eq!((s, v), (StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": "blocked" })));
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        assert!(f.state.held.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn deck_change_releases_the_old_keys() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        std::fs::write(&f.cfg, HOLD_TOML.replace("F13", "F14")).unwrap();
        let new_rev = deck_rev(&f, &t).await;
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        assert_eq!(hold_cmd(&f, &t, &new_rev, 0, "down").await, StatusCode::OK);
        assert_eq!(key_log(&f)[2], (vec![0x7D], true));
    }

    #[tokio::test]
    async fn stop_holding_gives_failed_releases_one_last_try() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::OK);
        f.key_outcomes.lock().unwrap().push_back(Err("blocked".into()));
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "up").await, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(f.state.pending_release.lock().unwrap().len(), 1);
        stop_holding(&f.state);
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false), (vec![F13], false)]);
        assert!(f.state.pending_release.lock().unwrap().is_empty());
        // One attempt only: a release that still fails is logged, not retried.
        assert_eq!(hold_cmd(&f, &t, &rev, 0, "down").await, StatusCode::SERVICE_UNAVAILABLE);
        f.state.pending_release.lock().unwrap().push(vec![F13]);
        f.key_outcomes.lock().unwrap().push_back(Err("blocked".into()));
        stop_holding(&f.state);
        assert_eq!(key_log(&f).len(), 4);
        assert!(f.state.pending_release.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn up_releases_only_its_own_gestures_hold() {
        let (f, t, rev) = hold_fx().await;
        assert_eq!(hold_gesture(&f, &t, &rev, "down", "aaaa").await, StatusCode::OK);
        // A save releases the old hold; another tab presses the same id on the new deck.
        std::fs::write(&f.cfg, HOLD_TOML.replace("Talk", "Speak")).unwrap();
        let new_rev = deck_rev(&f, &t).await;
        assert_eq!(hold_gesture(&f, &t, &new_rev, "down", "bbbb").await, StatusCode::OK);
        assert_eq!(key_log(&f).len(), 3);
        // The old deck's late up, stale rev or not, leaves the newer hold down.
        assert_eq!(hold_gesture(&f, &t, &rev, "up", "aaaa").await, StatusCode::OK);
        assert_eq!(hold_gesture(&f, &t, &new_rev, "up", "aaaa").await, StatusCode::OK);
        assert_eq!(key_log(&f).len(), 3);
        assert!(f.state.held.lock().unwrap().contains_key(&0));
        assert_eq!(hold_gesture(&f, &t, &rev, "up", "bbbb").await, StatusCode::OK);
        assert_eq!(key_log(&f)[3], (vec![F13], false));
        assert!(f.state.held.lock().unwrap().is_empty());
        // Without a token (an older deck), up releases as before.
        assert_eq!(hold_gesture(&f, &t, &new_rev, "down", "cccc").await, StatusCode::OK);
        assert_eq!(hold_cmd(&f, &t, &new_rev, 0, "up").await, StatusCode::OK);
        assert!(f.state.held.lock().unwrap().is_empty());
        assert_eq!(hold_gesture(&f, &t, &new_rev, "down", &"a".repeat(65)).await, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn down_revoked_mid_press_is_released_at_once() {
        let (f, t, rev) = hold_fx().await;
        // A new code lands after the auth check, while the key goes down.
        let state = Arc::downgrade(&f.state);
        *f.key_hook.lock().unwrap() = Some(Box::new(move || {
            state.upgrade().unwrap().pairing.lock().unwrap().new_code().unwrap();
        }));
        assert_eq!(hold_gesture(&f, &t, &rev, "down", "aaaa").await, StatusCode::UNAUTHORIZED);
        assert_eq!(key_log(&f), [(vec![F13], true), (vec![F13], false)]);
        assert!(f.state.held.lock().unwrap().is_empty());
    }
}
