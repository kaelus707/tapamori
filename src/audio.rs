//! Live audio/media state shown on the deck.

use std::{
    fmt,
    mem::size_of,
    process, ptr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use windows::{
    core::{Error, Interface, Result as WindowsResult, PWSTR},
    Foundation::TimeSpan,
    Media::{
        Control::{
            GlobalSystemMediaTransportControlsSession as MediaSession,
            GlobalSystemMediaTransportControlsSessionManager as SessionManager,
            GlobalSystemMediaTransportControlsSessionMediaProperties as MediaProperties,
            GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
        },
        MediaPlaybackAutoRepeatMode,
    },
    Storage::Streams::DataReader,
    Win32::{
        Foundation::{CloseHandle, FILETIME, RPC_E_CHANGED_MODE, S_OK},
        Media::Audio::{
            eMultimedia, eRender, AudioSessionStateExpired, Endpoints::IAudioEndpointVolume,
            IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
            MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
        },
        Storage::Packaging::Appx::GetPackageFamilyName,
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
            },
            StationsAndDesktops::{CloseDesktop, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_SWITCHDESKTOP},
            SystemInformation::{GetLocalTime, GetSystemTimeAsFileTime, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{
                GetSystemTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
            WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerCmd {
    PlayPause,
    Next,
    Previous,
    Seek(u64),
    Shuffle,
    Repeat,
    /// The playing app's own mixer volume, 0..=100, for the app whose `Media::target` the gesture started on.
    AppVolume { level: u8, target: u64 },
}

pub trait MediaControl: Send + Sync {
    /// `deadline` is the press's one deadline: a command still queued then is dropped.
    fn run(&self, cmd: PlayerCmd, deadline: Instant) -> Result<(), String>;
}

pub const MEDIA_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
pub const MEDIA_COMMAND_TIMED_OUT: &str = "Media command timed out";
const MEDIA_COMMAND_UNAVAILABLE: &str = "Media command worker is unavailable";
const MEDIA_SESSION_FAILED: &str = "Could not query the media session";
const MEDIA_COMMAND_FAILED: &str = "Could not run the media command";
const MEDIA_COMMAND_UNSUPPORTED: &str = "not supported by the player";
pub const PLAYER_CHANGED: &str = "the player changed, try again";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    Off,
    List,
    Track,
}

impl Repeat {
    pub fn as_str(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::List => "list",
            Repeat::Track => "track",
        }
    }
}

pub const MAX_COVER_BYTES: usize = 2 * 1_048_576;

pub struct Cover {
    /// 16 hex of a SHA-256 of the bytes, so the URL can be cached for good.
    pub rev: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Cover {
    pub fn new(bytes: Vec<u8>) -> Option<Self> {
        let mime = sniff_cover(&bytes)?;
        let rev = Sha256::digest(&bytes)[..8].iter().map(|b| format!("{b:02x}")).collect();
        Some(Self { rev, mime, bytes })
    }
}

/// JPEG or PNG by magic bytes, at most `MAX_COVER_BYTES`; anything else is no cover.
pub fn sniff_cover(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() > MAX_COVER_BYTES {
        return None;
    }
    crate::images::sniff(bytes)
        .map(|(_, mime)| mime)
        .filter(|&mime| mime != "image/webp")
}

#[derive(Clone, Default)]
pub struct Media {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub can_seek: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub shuffle: Option<bool>,
    pub repeat: Option<Repeat>,
    pub cover: Option<Arc<Cover>>,
    pub spotify: bool,
    /// The playing app's mixer volume (first matching audio session); None without one.
    pub app_volume: Option<u8>,
    /// `app_target` of the session's app: a volume gesture names it, so it never moves to another app.
    pub target: u64,
    /// Bumped on a seek and every 5 s while playing, so the position is pushed then.
    pub anchor: u32,
    /// When `position_ms` was measured; the live message advances it to the moment of sending.
    pub read_at: Option<Instant>,
    /// Session that supplied this sample, used to target the app still shown on the deck.
    pub(crate) session: Option<Arc<MediaSession>>,
}

impl Media {
    /// `position_ms` advanced from `read_at` to `now`, while playing and never past the duration.
    pub fn position_at(&self, now: Instant) -> u64 {
        let ago = self.read_at.map_or(0, |at| now.saturating_duration_since(at).as_millis() as u64);
        position_now(self.position_ms, ago, self.playing, self.duration_ms)
    }
}

type Track = (Option<String>, Option<String>, Option<String>);

/// The current track's cover. A thumbnail can arrive after the title, so after a track change it is
/// read again on the next 3 polls, until one differs from the previous track's cover.
#[derive(Default)]
struct CoverTracker {
    track: Option<Track>,
    cover: Option<Arc<Cover>>,
    previous: Option<String>,
    reads_left: u8,
}

impl CoverTracker {
    fn update(&mut self, track: Track, read: impl FnOnce() -> Option<Arc<Cover>>) -> Option<Arc<Cover>> {
        if self.track.as_ref() != Some(&track) {
            self.track = Some(track);
            self.previous = self.cover.as_ref().map(|c| c.rev.clone());
            self.reads_left = 4;
        }
        if self.reads_left > 0 {
            self.reads_left -= 1;
            self.cover = read();
            if self.cover.as_ref().is_some_and(|c| Some(&c.rev) != self.previous.as_ref()) {
                self.reads_left = 0;
            }
        }
        self.cover.clone()
    }
}

/// The position runs on by itself; only `anchor` decides when it is worth a push.
impl PartialEq for Media {
    fn eq(&self, other: &Self) -> bool {
        fn key(m: &Media) -> impl PartialEq + '_ {
            (
                (&m.title, &m.artist, &m.album, m.playing, m.duration_ms, m.can_seek),
                (m.can_prev, m.can_next, m.shuffle, m.repeat, m.cover.as_ref().map(|c| &c.rev), m.spotify, m.anchor, m.app_volume, m.target),
            )
        }
        key(self) == key(other)
    }
}

pub struct SessionInfo {
    pub aumid: String,
    pub status: PlaybackStatus,
    pub current: bool,
}

/// An opaque id of a media session's app (its AppUserModelId), so the deck never sees the id itself.
pub fn app_target(aumid: &str) -> u64 {
    let hash = Sha256::digest(aumid.as_bytes());
    u64::from_be_bytes(hash[..8].try_into().expect("8 bytes"))
}

/// Spotify's installer and Store builds.
pub fn is_spotify(aumid: &str) -> bool {
    aumid.eq_ignore_ascii_case("Spotify.exe") || aumid.starts_with("SpotifyAB.SpotifyMusic")
}

/// Playing Spotify, then playing (Windows' current first), then paused Spotify, then current.
/// Only Paused counts as paused: a stopped, closed or changing Spotify ranks below Windows' current session.
pub fn choose_session(c: &[SessionInfo]) -> Option<usize> {
    let find = |rule: &dyn Fn(&SessionInfo) -> bool| c.iter().position(rule);
    let playing = |s: &SessionInfo| s.status == PlaybackStatus::Playing;
    find(&|s| playing(s) && is_spotify(&s.aumid))
        .or_else(|| find(&|s| playing(s) && s.current))
        .or_else(|| find(&playing))
        .or_else(|| find(&|s| s.status == PlaybackStatus::Paused && is_spotify(&s.aumid)))
        .or_else(|| find(&|s| s.current))
}

/// The position now, from one measured `updated_ms_ago`; never past the duration.
pub fn position_now(pos_ms: u64, updated_ms_ago: u64, playing: bool, duration_ms: Option<u64>) -> u64 {
    let pos = if playing { pos_ms.saturating_add(updated_ms_ago) } else { pos_ms };
    duration_ms.map_or(pos, |d| pos.min(d))
}

/// Gives `Media::anchor`: a new value after a seek or 5 s of playing.
#[derive(Default)]
struct AnchorClock {
    anchor: u32,
    bumped: Option<Instant>,
    last: Option<(u64, bool, Instant)>,
}

impl AnchorClock {
    fn stamp(&mut self, media: &mut Option<Media>, now: Instant) {
        let Some(m) = media else {
            self.last = None;
            return;
        };
        let jumped = self.last.is_some_and(|(pos, playing, at)| {
            let ago = now.saturating_duration_since(at).as_millis() as u64;
            position_now(pos, ago, playing, m.duration_ms).abs_diff(m.position_ms) > 1500
        });
        let due = m.playing && self.bumped.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(5));
        if jumped || due {
            self.anchor = self.anchor.wrapping_add(1);
            self.bumped = Some(now);
        }
        self.last = Some((m.position_ms, m.playing, now));
        m.anchor = self.anchor;
    }
}

impl fmt::Debug for Media {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Media { .. }")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Stats {
    pub cpu: Option<u8>,
    pub ram: Option<u8>,
    pub clock: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct LiveState {
    pub volume: Option<u8>,
    pub muted: Option<bool>,
    pub playing: Option<bool>,
    #[serde(skip)]
    pub foreground: Option<String>,
    #[serde(skip)]
    pub media: Option<Media>,
    #[serde(skip)]
    pub stats: Stats,
    /// Muted, unmuted, or no Discord session; sent only to a deck with a `discord_sound` key.
    #[serde(skip)]
    pub discord_sound: Option<bool>,
    /// Muted, unmuted, or no microphone; sent only to a deck with a `mic_mute` key.
    #[serde(skip)]
    pub mic_muted: Option<bool>,
    /// Friendly name of the default playback device; sent only to a deck with an `audio_output` key.
    #[serde(skip)]
    pub output: Option<String>,
    /// The volume mixer's apps; sent only to a deck with a `mixer` card.
    #[serde(skip)]
    pub mixer: Option<Vec<crate::mixer::MixerApp>>,
    /// The PC is locked (or on the secure desktop); the deck sleeps. Sent as `locked` in the live message.
    #[serde(skip)]
    pub locked: Option<bool>,
}

#[derive(Default)]
pub struct Wants {
    pub media: AtomicBool,
    pub cpu: AtomicBool,
    pub ram: AtomicBool,
    pub clock: AtomicBool,
    pub discord: AtomicBool,
    pub mic: AtomicBool,
    pub output: AtomicBool,
    pub mixer: AtomicBool,
    /// Open live sockets; Discord is only read while one is connected.
    pub decks: AtomicUsize,
}

/// A source's state (Discord's, the microphone's) about once a second (every 4th tick) while the deck has the key and a deck is connected;
/// in between the last published value, so a press's fresh state is kept; otherwise `None`.
fn live_poll<T>(tick: u64, wanted: &AtomicBool, wants: &Wants, last: Option<T>, read: impl FnOnce() -> Option<T>) -> Option<T> {
    if !wanted.load(Ordering::Relaxed) || wants.decks.load(Ordering::Relaxed) == 0 {
        None
    } else if tick % 4 == 0 {
        read()
    } else {
        last
    }
}

impl Wants {
    pub fn set(&self, media: bool, cpu: bool, ram: bool, clock: bool) {
        self.media.store(media, Ordering::Relaxed);
        self.cpu.store(cpu, Ordering::Relaxed);
        self.ram.store(ram, Ordering::Relaxed);
        self.clock.store(clock, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CpuTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

pub fn cpu_percent(prev: CpuTimes, now: CpuTimes) -> Option<u8> {
    let idle = u128::from(now.idle.checked_sub(prev.idle)?);
    let kernel = u128::from(now.kernel.checked_sub(prev.kernel)?);
    let user = u128::from(now.user.checked_sub(prev.user)?);
    // Windows includes idle time in the kernel counter.
    let total = kernel + user;
    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(idle);
    Some(((busy * 100 + total / 2) / total) as u8)
}

/// A character other apps' text may show on the deck: no control characters and no bidi overrides or isolates,
/// which could make a name read as another app's.
pub(crate) fn shown_char(ch: char) -> bool {
    !ch.is_control() && !matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

pub fn clean_media_text(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|&ch| shown_char(ch)).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let text = match trimmed.char_indices().nth(100) {
        Some((end, _)) => format!("{}…", &trimmed[..end]),
        None => trimmed.to_owned(),
    };
    Some(text)
}

pub trait Sources {
    fn media(&mut self) -> Option<Media>;
    fn cpu_times(&mut self) -> Option<CpuTimes>;
    fn memory_load(&mut self) -> Option<u8>;
    fn minute_of_day(&mut self) -> u16;
}

#[derive(Default)]
pub struct Extras {
    tick: u64,
    prev_cpu: Option<CpuTimes>,
    media: Option<Media>,
    stats: Stats,
}

impl Extras {
    pub fn poll(&mut self, wants: &Wants, src: &mut dyn Sources) -> (Option<Media>, Stats) {
        if !wants.media.load(Ordering::Relaxed) {
            self.media = None;
        } else if self.tick % 4 == 0 {
            self.media = src.media();
        }

        let stats_tick = self.tick % 8 == 0;
        if !wants.cpu.load(Ordering::Relaxed) {
            self.prev_cpu = None;
            self.stats.cpu = None;
        } else if stats_tick {
            let now = src.cpu_times();
            self.stats.cpu = self
                .prev_cpu
                .zip(now)
                .and_then(|(prev, now)| cpu_percent(prev, now));
            self.prev_cpu = now;
        }
        if !wants.ram.load(Ordering::Relaxed) {
            self.stats.ram = None;
        } else if stats_tick {
            self.stats.ram = src.memory_load();
        }
        self.stats.clock = wants
            .clock
            .load(Ordering::Relaxed)
            .then(|| src.minute_of_day());

        self.tick = self.tick.wrapping_add(1);
        (self.media.clone(), self.stats)
    }
}

struct WinSources {
    media: watch::Receiver<Option<Media>>,
}

impl Sources for WinSources {
    fn media(&mut self) -> Option<Media> {
        self.media.borrow().clone()
    }

    fn cpu_times(&mut self) -> Option<CpuTimes> {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // shortcut: GetSystemTimes covers only the primary processor group (<= 64 logical CPUs); use a system-wide counter if >64-CPU hosts matter.
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        Some(CpuTimes {
            idle: file_time_ticks(idle),
            kernel: file_time_ticks(kernel),
            user: file_time_ticks(user),
        })
    }

    fn memory_load(&mut self) -> Option<u8> {
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe { GlobalMemoryStatusEx(&mut memory) }.ok()?;
        Some(memory.dwMemoryLoad as u8)
    }

    fn minute_of_day(&mut self) -> u16 {
        let local = unsafe { GetLocalTime() };
        local.wHour * 60 + local.wMinute
    }
}

/// Waits for a WinRT async operation and cancels it on timeout (3 s by default).
// A macro because the operation type (windows-future) is not re-exported by the windows crate.
macro_rules! wait_async {
    ($operation:expr) => {
        wait_async!($operation, Duration::from_secs(3))
    };
    ($operation:expr, $timeout:expr) => {{
        const ASYNC_STARTED: i32 = 0;
        let operation = $operation;
        wait_for_media_properties(
            $timeout,
            || operation.Status().map(|status| status.0 == ASYNC_STARTED),
            || {
                let _ = operation.Cancel();
            },
        )
        .and_then(|()| operation.GetResults().ok())
    }};
}

/// Windows' sessions in the order of `choose_session`; a failed listing means a stale manager.
fn chosen_session(manager: &SessionManager) -> WindowsResult<Option<MediaSession>> {
    select_media_session(manager, None)
}

/// With a displayed session: that session, or None once it is gone (never another app, Ruling V).
/// Without one: the choice of `choose_session`.
fn select_media_session(
    manager: &SessionManager,
    displayed: Option<&MediaSession>,
) -> WindowsResult<Option<MediaSession>> {
    let aumid = |s: &MediaSession| s.SourceAppUserModelId().map(|a| a.to_string_lossy()).unwrap_or_default();
    let mut sessions: Vec<MediaSession> = manager.GetSessions()?.into_iter().collect();
    if let Some(displayed) = displayed {
        // `==` on WinRT objects is COM identity.
        if let Some(session) = sessions.iter().find(|&session| session == displayed) {
            return Ok(Some(session.clone()));
        }
        // The polling and command managers can return different objects for one session: rank its app's sessions only.
        let id = aumid(displayed);
        sessions.retain(|session| !id.is_empty() && aumid(session) == id);
    }
    let current = manager.GetCurrentSession().ok();
    // Windows' current session by identity; by app id only when no listed object is the same one.
    let same_object = current.as_ref().is_some_and(|c| sessions.contains(c));
    let current_id = current.as_ref().map(aumid);
    let infos: Vec<SessionInfo> = sessions
        .iter()
        .map(|s| {
            let aumid = aumid(s);
            SessionInfo {
                status: s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).unwrap_or(PlaybackStatus::Closed),
                current: if same_object { current.as_ref() == Some(s) } else { current_id.as_ref() == Some(&aumid) },
                aumid,
            }
        })
        .collect();
    // The displayed app is still there but none of its sessions ranks: take its first.
    let fallback = displayed.and(Some(0)).filter(|_| !sessions.is_empty());
    Ok(choose_session(&infos).or(fallback).map(|i| sessions[i].clone()))
}

struct MediaRequest {
    cmd: PlayerCmd,
    /// The session the deck showed when the press arrived.
    displayed: Option<Arc<MediaSession>>,
    deadline: Instant,
    reply: mpsc::Sender<Result<(), String>>,
}

struct WindowsMediaControl {
    tx: mpsc::SyncSender<MediaRequest>,
    live: watch::Receiver<LiveState>,
}

impl MediaControl for WindowsMediaControl {
    fn run(&self, cmd: PlayerCmd, deadline: Instant) -> Result<(), String> {
        let displayed = self.live.borrow().media.as_ref().and_then(|media| media.session.clone());
        let (reply, result) = mpsc::channel();
        match self.tx.try_send(MediaRequest { cmd, displayed, deadline, reply }) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => return Err("Media command worker is busy".to_owned()),
            // The worker never started (no apartment) or has died: the command did not run.
            Err(mpsc::TrySendError::Disconnected(_)) => {
                route::<()>(cmd, false, Err(MEDIA_COMMAND_UNAVAILABLE))?;
                return run_without_media_session(cmd, crate::actions::run);
            }
        }
        result.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|error| {
            match error {
                mpsc::RecvTimeoutError::Timeout => MEDIA_COMMAND_TIMED_OUT.to_owned(),
                mpsc::RecvTimeoutError::Disconnected => MEDIA_COMMAND_UNAVAILABLE.to_owned(),
            }
        })?
    }
}

pub fn spawn_media_control(live: watch::Receiver<LiveState>) -> Arc<dyn MediaControl> {
    let (tx, rx) = mpsc::sync_channel::<MediaRequest>(16);
    thread::spawn(move || {
        let Ok(_apartment) = MediaApartment::initialize() else {
            return;
        };
        let mut manager = None;
        for MediaRequest { cmd, displayed, deadline, reply } in rx {
            let result = run_media_command(&mut manager, displayed.as_deref(), cmd, deadline);
            let _ = reply.send(result);
        }
    });
    Arc::new(WindowsMediaControl { tx, live })
}

fn media_command_time_left(deadline: Instant) -> Result<Duration, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(MEDIA_COMMAND_TIMED_OUT.into());
    }
    Ok(remaining)
}

fn run_media_command(
    manager: &mut Option<SessionManager>,
    displayed: Option<&MediaSession>,
    cmd: PlayerCmd,
    deadline: Instant,
) -> Result<(), String> {
    media_command_time_left(deadline)?;
    let session = find_media_session(manager, displayed, deadline);
    media_command_time_left(deadline)?;
    match route(cmd, displayed.is_some(), session)? {
        Some(session) => run_session_command(&session, cmd, deadline),
        None => run_without_media_session(cmd, crate::actions::run),
    }
}

fn find_media_session(
    manager: &mut Option<SessionManager>,
    displayed: Option<&MediaSession>,
    deadline: Instant,
) -> Result<Option<MediaSession>, &'static str> {
    let current_manager = match &mut *manager {
        Some(manager) => manager,
        slot @ None => {
            let request = SessionManager::RequestAsync().map_err(|_| MEDIA_SESSION_FAILED)?;
            // At most 3 s, so a hung request still leaves time for the media key.
            let wait = deadline.saturating_duration_since(Instant::now()).min(Duration::from_secs(3));
            slot.insert(wait_async!(request, wait).ok_or(MEDIA_SESSION_FAILED)?)
        }
    };
    select_media_session(current_manager, displayed).map_err(|_| {
        *manager = None;
        MEDIA_SESSION_FAILED
    })
}

/// Where a command goes (Ruling V): `Ok(Some)` to that session, `Ok(None)` to the media key.
/// A displayed session that is gone is an error; a failed query or worker sends play/next/previous as media keys.
fn route<S>(cmd: PlayerCmd, displayed: bool, session: Result<Option<S>, &'static str>) -> Result<Option<S>, &'static str> {
    match session {
        Ok(None) if displayed => Err(PLAYER_CHANGED),
        Err(_) if matches!(cmd, PlayerCmd::PlayPause | PlayerCmd::Next | PlayerCmd::Previous) => Ok(None),
        other => other,
    }
}

/// Ruling X: the offset counts from the timeline's StartTime and stops at its EndTime, in 100 ns ticks.
fn seek_ticks(ms: u64, start: i64, end: Option<i64>) -> Option<i64> {
    let target = i64::try_from(ms).ok()?.checked_mul(10_000)?.checked_add(start)?;
    Some(end.filter(|&end| end > start).map_or(target, |end| target.min(end)))
}

pub(crate) fn run_without_media_session(
    cmd: PlayerCmd,
    run: impl FnOnce(&crate::config::Action) -> Result<(), String>,
) -> Result<(), String> {
    use crate::config::Action;
    let action = match cmd {
        PlayerCmd::PlayPause => Action::PlayPause,
        PlayerCmd::Next => Action::Next,
        PlayerCmd::Previous => Action::Previous,
        PlayerCmd::Seek(_) | PlayerCmd::Shuffle | PlayerCmd::Repeat | PlayerCmd::AppVolume { .. } => {
            return Err(MEDIA_COMMAND_UNSUPPORTED.into());
        }
    };
    run(&action)
}

fn run_session_command(session: &MediaSession, cmd: PlayerCmd, deadline: Instant) -> Result<(), String> {
    if let PlayerCmd::AppVolume { level, target } = cmd {
        return set_app_volume(session, level, target);
    }
    let failed = |_| MEDIA_COMMAND_FAILED;
    let info = session.GetPlaybackInfo().map_err(failed)?;
    let controls = info.Controls().map_err(failed)?;
    let enabled = match cmd {
        PlayerCmd::PlayPause => controls.IsPlayPauseToggleEnabled(),
        PlayerCmd::Next => controls.IsNextEnabled(),
        PlayerCmd::Previous => controls.IsPreviousEnabled(),
        PlayerCmd::Seek(_) => controls.IsPlaybackPositionEnabled(),
        PlayerCmd::Shuffle => controls.IsShuffleEnabled(),
        PlayerCmd::Repeat => controls.IsRepeatEnabled(),
        PlayerCmd::AppVolume { .. } => unreachable!("handled before"),
    };
    if !enabled.map_err(failed)? {
        return Err(MEDIA_COMMAND_UNSUPPORTED.into());
    }

    media_command_time_left(deadline)?;
    let operation = match cmd {
        PlayerCmd::PlayPause => session.TryTogglePlayPauseAsync(),
        PlayerCmd::Next => session.TrySkipNextAsync(),
        PlayerCmd::Previous => session.TrySkipPreviousAsync(),
        PlayerCmd::Seek(ms) => {
            let timeline = session.GetTimelineProperties().ok();
            let start = timeline.as_ref().and_then(|t| t.StartTime().ok()).map_or(0, |t| t.Duration);
            let end = timeline.as_ref().and_then(|t| t.EndTime().ok()).map(|t| t.Duration);
            let target = seek_ticks(ms, start, end).ok_or("Seek position is out of range")?;
            session.TryChangePlaybackPositionAsync(target)
        }
        PlayerCmd::Shuffle => {
            let current = info.IsShuffleActive().and_then(|value| value.Value())
                .map_err(|_| MEDIA_COMMAND_UNSUPPORTED)?;
            media_command_time_left(deadline)?;
            session.TryChangeShuffleActiveAsync(!current)
        }
        PlayerCmd::Repeat => {
            use windows::Media::MediaPlaybackAutoRepeatMode as Mode;
            let current = info.AutoRepeatMode().and_then(|value| value.Value())
                .map_err(|_| MEDIA_COMMAND_UNSUPPORTED)?;
            let next = match current {
                Mode::None => Mode::List,
                Mode::List => Mode::Track,
                Mode::Track => Mode::None,
                _ => return Err(MEDIA_COMMAND_UNSUPPORTED.into()),
            };
            media_command_time_left(deadline)?;
            session.TryChangeAutoRepeatModeAsync(next)
        }
        PlayerCmd::AppVolume { .. } => unreachable!("handled before"),
    }.map_err(failed)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    match wait_async!(operation, remaining) {
        Some(true) => Ok(()),
        Some(false) => Err(MEDIA_COMMAND_UNSUPPORTED.into()),
        None if Instant::now() >= deadline => Err(MEDIA_COMMAND_TIMED_OUT.into()),
        None => Err(MEDIA_COMMAND_FAILED.into()),
    }
}

/// Lives on the media worker thread and keeps the chosen session between polls.
#[derive(Default)]
struct MediaReader {
    session: Option<MediaSession>,
    covers: CoverTracker,
}

impl MediaReader {
    fn read(&mut self, session: Option<MediaSession>) -> Option<Media> {
        let Some(session) = session else {
            // Only the current track's cover is kept.
            *self = Self::default();
            return None;
        };
        let aumid = session.SourceAppUserModelId().map(|a| a.to_string_lossy()).unwrap_or_default();
        let spotify = is_spotify(&aumid);
        let session = &*self.session.insert(session);
        let properties = wait_async!(session.TryGetMediaPropertiesAsync().ok()?)?;
        let text = |value: WindowsResult<windows::core::HSTRING>| value.ok().and_then(|v| clean_media_text(&v.to_string_lossy()));
        let (title, artist) = (text(properties.Title()), text(properties.Artist()));
        if title.is_none() && artist.is_none() {
            return None;
        }
        let album = text(properties.AlbumTitle());
        let cover = self.covers.update((title.clone(), artist.clone(), album.clone()), || read_cover(&properties));

        let info = session.GetPlaybackInfo().ok();
        let playing = info.as_ref().and_then(|i| i.PlaybackStatus().ok()) == Some(PlaybackStatus::Playing);
        let controls = info.as_ref().and_then(|i| i.Controls().ok());
        let allowed = |flag: fn(&_) -> WindowsResult<bool>| controls.as_ref().is_some_and(|c| flag(c).unwrap_or(false));
        let shuffle = allowed(|c| c.IsShuffleEnabled())
            .then(|| info.as_ref()?.IsShuffleActive().ok()?.Value().ok())
            .flatten();
        let repeat = allowed(|c| c.IsRepeatEnabled())
            .then(|| match info.as_ref()?.AutoRepeatMode().ok()?.Value().ok()? {
                MediaPlaybackAutoRepeatMode::Track => Some(Repeat::Track),
                MediaPlaybackAutoRepeatMode::List => Some(Repeat::List),
                _ => Some(Repeat::Off),
            })
            .flatten();

        let (mut position_ms, mut duration_ms) = (0, None);
        if let Ok(timeline) = session.GetTimelineProperties() {
            let ms = |t: WindowsResult<TimeSpan>| t.map_or(0, |t| t.Duration / 10_000);
            let start = ms(timeline.StartTime());
            duration_ms = u64::try_from(ms(timeline.EndTime()) - start).ok().filter(|&d| d > 0);
            let position = u64::try_from(ms(timeline.Position()) - start).unwrap_or(0);
            let now = file_time_ticks(unsafe { GetSystemTimeAsFileTime() });
            let ago = timeline
                .LastUpdatedTime()
                .ok()
                .and_then(|t| u64::try_from(t.UniversalTime).ok())
                .filter(|&t| t > 0)
                .map_or(0, |t| now.saturating_sub(t) / 10_000);
            position_ms = position_now(position, ago, playing, duration_ms);
        }

        Some(Media {
            title,
            artist,
            album,
            playing,
            position_ms,
            duration_ms,
            can_seek: allowed(|c| c.IsPlaybackPositionEnabled()),
            can_prev: allowed(|c| c.IsPreviousEnabled()),
            can_next: allowed(|c| c.IsNextEnabled()),
            shuffle,
            repeat,
            cover,
            spotify,
            app_volume: app_sessions(&aumid).first().and_then(|v| unsafe { v.GetMasterVolume() }.ok()).map(volume_percent),
            target: app_target(&aumid),
            anchor: 0,
            read_at: Some(Instant::now()),
            session: Some(Arc::new(session.clone())),
        })
    }
}

/// The session's thumbnail if it is a JPEG or PNG of at most `MAX_COVER_BYTES`.
fn read_cover(properties: &MediaProperties) -> Option<Arc<Cover>> {
    let stream = wait_async!(properties.Thumbnail().ok()?.OpenReadAsync().ok()?)?;
    let size = stream.Size().ok().filter(|&n| n > 0 && n <= MAX_COVER_BYTES as u64)? as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    let loaded = wait_async!(reader.LoadAsync(size).ok()?)?;
    let mut bytes = vec![0; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Cover::new(bytes).map(Arc::new)
}

fn wait_for_media_properties(
    timeout: Duration,
    mut is_pending: impl FnMut() -> WindowsResult<bool>,
    cancel: impl FnOnce(),
) -> Option<()> {
    let started = Instant::now();
    while is_pending().ok()? {
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            cancel();
            return None;
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
    Some(())
}

fn request_session_manager() -> WindowsResult<SessionManager> {
    SessionManager::RequestAsync()?.join()
}

fn spawn_media_worker(wants: Arc<Wants>) -> watch::Receiver<Option<Media>> {
    let (tx, media) = watch::channel(None);
    thread::spawn(move || {
        let mut apartment = None;
        let mut manager = None;
        let mut reader = MediaReader::default();
        run_media_worker(&wants, tx, || {
            if apartment.is_none() {
                apartment = Some(MediaApartment::initialize()?);
            }
            let current_manager = match &mut manager {
                Some(manager) => manager,
                slot @ None => slot.insert(request_session_manager()?),
            };
            if !wants.media.load(Ordering::Relaxed) {
                return Ok(None);
            }

            let session = chosen_session(current_manager).unwrap_or_else(|_| {
                manager = None;
                None
            });
            Ok(reader.read(session))
        });
    });
    media
}

fn run_media_worker(
    wants: &Wants,
    tx: watch::Sender<Option<Media>>,
    mut read: impl FnMut() -> WindowsResult<Option<Media>>,
) {
    let mut retry_at = Instant::now();
    let mut clock = AnchorClock::default();
    while !tx.is_closed() {
        if !wants.media.load(Ordering::Relaxed) {
            tx.send_if_modified(|media| media.take().is_some());
        } else if idle(wants) {
            // No deck: no WinRT read; the last value stays until one connects.
        } else if Instant::now() >= retry_at {
            // The WinRT request may block. Do it before acquiring the watch channel's write lock.
            let media = match read() {
                Ok(media) => media,
                Err(_) => {
                    retry_at = Instant::now() + Duration::from_secs(30);
                    None
                }
            };
            let mut media = if wants.media.load(Ordering::Relaxed) {
                media
            } else {
                None
            };
            clock.stamp(&mut media, Instant::now());
            tx.send_replace(media);
        }
        thread::sleep(Duration::from_secs(1));
    }
}

pub(crate) fn file_time_ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

pub fn foreground_exe() -> Option<String> {
    let window = unsafe { GetForegroundWindow() };
    if window.is_invalid() {
        return None;
    }

    let mut pid = 0;
    if unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) } == 0 {
        return None;
    }
    exe_of_pid(pid)
}

/// The PC is locked when the input desktop cannot be opened (secure desktop) or LockApp is in front.
pub fn pc_locked() -> bool {
    match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCHDESKTOP) } {
        Ok(desktop) => {
            let _ = unsafe { CloseDesktop(desktop) };
            foreground_exe().as_deref() == Some("lockapp.exe")
        }
        Err(_) => true,
    }
}

/// Whether an audio session's process belongs to the media session's app: `aumid` is an exe name
/// (`Spotify.exe`, `chrome`) or a packaged `<family>!<app>`, matched by the process's package family.
pub fn app_matches(aumid: &str, exe: &str, package_family: Option<&str>) -> bool {
    if let Some((family, _)) = aumid.split_once('!') {
        return package_family.is_some_and(|f| f.eq_ignore_ascii_case(family));
    }
    let bare = |s: &str| s.to_lowercase().trim_end_matches(".exe").to_owned();
    !aumid.is_empty() && bare(aumid) == bare(exe)
}

pub(crate) fn volume_percent(level: f32) -> u8 {
    (level.clamp(0.0, 1.0) * 100.0).round() as u8
}

pub(crate) fn package_family(pid: u32) -> Option<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 128];
    let mut len = buf.len() as u32;
    let rc = unsafe { GetPackageFamilyName(process, &mut len, Some(PWSTR(buf.as_mut_ptr()))) };
    let _ = unsafe { CloseHandle(process) };
    // `len` counts the terminating nul; an unpackaged process is an error, so None.
    (rc.0 == 0).then(|| String::from_utf16(buf.get(..(len as usize).checked_sub(1)?)?).ok()).flatten()
}

/// Whether a live session is the system-sounds one (S_OK; S_FALSE: an app's); `None` for an expired, dead session.
fn session_kind(is_system_sounds: windows::core::HRESULT, expired: bool) -> Option<bool> {
    (!expired).then_some(is_system_sounds == S_OK)
}

/// Every live, non-system audio session on every active render device; COM must be initialized.
pub(crate) fn each_audio_session(mut f: impl FnMut(IAudioSessionControl2)) -> WindowsResult<()> {
    each_audio_session_with_system(|control, system| {
        if !system {
            f(control);
        }
    })
}

/// Every live audio session on every active render device, flagged when it is system sounds; COM must be initialized.
pub(crate) fn each_audio_session_with_system(mut f: impl FnMut(IAudioSessionControl2, bool)) -> WindowsResult<()> {
    let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }?;
    let devices = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }?;
    for d in 0..unsafe { devices.GetCount() }? {
        // One device that will not open must not hide the others.
        let manager = unsafe { devices.Item(d) }
            .and_then(|device| unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) });
        let Ok(list) = manager.and_then(|m| unsafe { m.GetSessionEnumerator() }) else { continue };
        for i in 0..unsafe { list.GetCount() }.unwrap_or(0) {
            let Ok(control) = (unsafe { list.GetSession(i) }).and_then(|c| c.cast::<IAudioSessionControl2>()) else {
                continue;
            };
            let expired = unsafe { control.GetState() }.is_ok_and(|s| s == AudioSessionStateExpired);
            let Some(system) = session_kind(unsafe { control.IsSystemSoundsSession() }, expired) else {
                continue;
            };
            f(control, system);
        }
    }
    Ok(())
}

/// The mixer volumes of the audio sessions of the app behind `aumid`.
fn app_sessions(aumid: &str) -> Vec<ISimpleAudioVolume> {
    let packaged = aumid.contains('!');
    let mut found = Vec::new();
    let _ = each_audio_session(|control| {
        let Ok(pid) = (unsafe { control.GetProcessId() }) else { return };
        let Some(exe) = exe_of_pid(pid) else { return };
        let family = packaged.then(|| package_family(pid)).flatten();
        if app_matches(aumid, &exe, family.as_deref()) {
            found.extend(control.cast::<ISimpleAudioVolume>());
        }
    });
    found
}

fn set_app_volume(session: &MediaSession, level: u8, target: u64) -> Result<(), String> {
    let aumid = session.SourceAppUserModelId().map(|a| a.to_string_lossy()).unwrap_or_default();
    // Another app took the player since the gesture started: leave every mixer volume alone.
    if app_target(&aumid) != target {
        return Err(PLAYER_CHANGED.into());
    }
    let sessions = app_sessions(&aumid);
    if sessions.is_empty() {
        return Err("The player has no audio session to set".into());
    }
    for volume in &sessions {
        unsafe { volume.SetMasterVolume(f32::from(level) / 100.0, ptr::null()) }
            .map_err(|_| "Could not set the player's volume".to_owned())?;
    }
    Ok(())
}

pub(crate) fn exe_of_pid(pid: u32) -> Option<String> {
    exe_file_name(&image_path(pid)?)
}

/// The full path of a process's exe; `None` for pid 0 and Tapamori itself.
pub(crate) fn image_path(pid: u32) -> Option<String> {
    if pid == 0 || pid == process::id() {
        return None;
    }

    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let query = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
    };
    // Close the process handle even when the image query failed.
    unsafe { CloseHandle(process) }.ok()?;
    query.ok()?;

    String::from_utf16(path.get(..len as usize)?).ok()
}

pub(crate) fn exe_file_name(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?;
    (!name.is_empty()).then(|| name.to_lowercase())
}

#[allow(dead_code)]
pub fn read_live_state() -> LiveState {
    match MediaApartment::initialize() {
        Ok(_apartment) => {
            let mut session_manager = None;
            read_live_state_in_apartment(&mut session_manager)
        }
        Err(_) => LiveState::default(),
    }
}

pub fn set_volume(level: u8) -> Result<(), String> {
    if level > 100 {
        return Err("Volume must be between 0 and 100".into());
    }

    with_com(|| {
        default_endpoint()
            .and_then(|endpoint| unsafe {
                endpoint.SetMasterVolumeLevelScalar(f32::from(level) / 100.0, ptr::null())
            })
            .map_err(|error| format!("could not set volume: {error}"))
    })
}

/// Runs `f` with COM initialized on this thread, balancing what this call added.
pub(crate) fn with_com<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if com != RPC_E_CHANGED_MODE {
        com.ok()
            .map_err(|error| format!("could not initialize COM for audio: {error}"))?;
    }
    let result = f();
    // Both S_OK and S_FALSE need a matching CoUninitialize.
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
    result
}

/// No deck is connected: the poller reads nothing and keeps the last published state.
fn idle(wants: &Wants) -> bool {
    wants.decks.load(Ordering::Relaxed) == 0
}

/// True once, on the first round after an idle stretch.
fn leave_idle(was_idle: &mut bool) -> bool {
    std::mem::take(was_idle)
}

pub fn spawn_poller(
    tx: watch::Sender<LiveState>,
    wants: Arc<Wants>,
    discord: Arc<dyn crate::discord::DiscordAudio>,
    mic: Arc<dyn crate::mic::MicAudio>,
    output: Arc<dyn crate::output::OutputSwitch>,
    mixer: Arc<dyn crate::mixer::MixerAudio>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let apartment = MediaApartment::initialize();
        let mut playback_manager = None;
        let mut src = WinSources {
            media: spawn_media_worker(wants.clone()),
        };
        let mut extras = Extras::default();
        let mut tick = 0u64;
        let mut was_idle = false;
        while !tx.is_closed() {
            if idle(&wants) {
                was_idle = true;
                thread::sleep(Duration::from_secs(1));
                continue;
            }
            if leave_idle(&mut was_idle) {
                // Both tick counters restart so this first round reads everything.
                tick = 0;
                extras = Extras::default();
            }
            let mut next = if apartment.is_ok() {
                read_live_state_in_apartment(&mut playback_manager)
            } else {
                LiveState::default()
            };
            next.foreground = foreground_exe();
            next.locked = Some(pc_locked());
            // Top-level `playing` stays Windows' current session, which the play_pause media key acts on (Ruling W).
            (next.media, next.stats) = extras.poll(&wants, &mut src);
            let (last_discord, last_mic, last_output, last_mixer) = {
                let live = tx.borrow();
                (live.discord_sound, live.mic_muted, live.output.clone(), live.mixer.clone())
            };
            next.discord_sound = live_poll(tick, &wants.discord, &wants, last_discord, || discord.muted());
            next.mic_muted = live_poll(tick, &wants.mic, &wants, last_mic, || crate::mic::muted(&*mic));
            next.output = live_poll(tick, &wants.output, &wants, last_output, || output.current());
            next.mixer = live_poll(tick, &wants.mixer, &wants, last_mixer, || mixer.read());
            tick = tick.wrapping_add(1);
            // Always stored, so a deck that connects gets a fresh media position; only a change notifies.
            tx.send_if_modified(|current| {
                let changed = *current != next;
                *current = next;
                changed
            });
            thread::sleep(Duration::from_millis(250));
        }
    })
}

struct MediaApartment;

impl MediaApartment {
    fn initialize() -> WindowsResult<Self> {
        // RoInitialize initializes both COM and the Windows Runtime on this thread.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
        Ok(Self)
    }
}

impl Drop for MediaApartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

fn default_endpoint() -> WindowsResult<IAudioEndpointVolume> {
    default_render()
}

/// An interface of the default render device; COM must be initialized.
pub(crate) fn default_render<T: windows::core::Interface>() -> WindowsResult<T> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)?
            .Activate::<T>(CLSCTX_ALL, None)
    }
}

fn read_audio_state() -> LiveState {
    let mut state = LiveState::default();
    if let Ok(endpoint) = default_endpoint() {
        state.volume = unsafe { endpoint.GetMasterVolumeLevelScalar() }
            .ok()
            .filter(|level| level.is_finite())
            .map(|level| (level.clamp(0.0, 1.0) * 100.0).round() as u8);
        state.muted = unsafe { endpoint.GetMute() }
            .ok()
            .map(|muted| muted.as_bool());
    }
    state
}

fn read_live_state_in_apartment(session_manager: &mut Option<SessionManager>) -> LiveState {
    let mut state = read_audio_state();
    if session_manager.is_none() {
        *session_manager = request_session_manager().ok();
    }
    if let Some(manager) = session_manager.as_ref() {
        match session_playback(manager.GetCurrentSession()) {
            Ok(playing) => state.playing = playing,
            Err(_) => *session_manager = None,
        }
    }
    state
}

fn session_playback(session: WindowsResult<MediaSession>) -> WindowsResult<Option<bool>> {
    match session {
        Ok(session) => {
            let status = session.GetPlaybackInfo()?.PlaybackStatus()?;
            Ok(Some(status == PlaybackStatus::Playing))
        }
        // windows-core maps a successful call with a null session to an empty error: nothing plays, so Play/Pause reads
        // Play. None stays for a failed read.
        Err(error) if error == Error::empty() => Ok(Some(false)),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, sync::mpsc};
    use windows::Win32::Foundation::E_FAIL;

    #[derive(Default)]
    struct FakeSources {
        calls: [usize; 4],
        media: VecDeque<Option<Media>>,
        cpu: VecDeque<Option<CpuTimes>>,
        ram: VecDeque<Option<u8>>,
        clock: VecDeque<u16>,
    }

    impl Sources for FakeSources {
        fn media(&mut self) -> Option<Media> {
            self.calls[0] += 1;
            self.media.pop_front().flatten()
        }

        fn cpu_times(&mut self) -> Option<CpuTimes> {
            self.calls[1] += 1;
            self.cpu.pop_front().flatten()
        }

        fn memory_load(&mut self) -> Option<u8> {
            self.calls[2] += 1;
            self.ram.pop_front().flatten()
        }

        fn minute_of_day(&mut self) -> u16 {
            self.calls[3] += 1;
            self.clock.pop_front().unwrap_or_default()
        }
    }

    #[test]
    fn app_target_is_stable_and_per_app() {
        assert_eq!(app_target("Spotify.exe"), app_target("Spotify.exe"));
        assert_ne!(app_target("Spotify.exe"), app_target("chrome.exe"));
        assert_ne!(app_target("Spotify.exe"), app_target(""));
        let a = Media { target: app_target("Spotify.exe"), ..Default::default() };
        let b = Media { target: app_target("chrome.exe"), ..Default::default() };
        assert!(a != b, "a new app is pushed to the deck even with the same track");
    }

    #[test]
    fn poller_idle_round_reads_nothing() {
        let wants = Wants::default();
        assert!(idle(&wants));
        wants.decks.fetch_add(1, Ordering::Relaxed);
        assert!(!idle(&wants));
    }

    #[test]
    fn leaving_idle_resets_once() {
        let mut was_idle = false;
        assert!(!leave_idle(&mut was_idle));
        was_idle = true;
        assert!(leave_idle(&mut was_idle));
        assert!(!leave_idle(&mut was_idle));
    }

    #[test]
    fn discord_is_read_once_a_second_only_while_wanted_and_watched() {
        let wants = Wants::default();
        let reads = std::cell::Cell::new(0);
        let read = |v| {
            reads.set(reads.get() + 1);
            v
        };
        assert_eq!(live_poll(0, &wants.discord, &wants, Some(true), || read(Some(true))), None);
        wants.discord.store(true, Ordering::Relaxed);
        assert_eq!(live_poll(0, &wants.discord, &wants, Some(true), || read(Some(true))), None, "no deck connected");
        assert_eq!(reads.get(), 0);
        wants.decks.store(1, Ordering::Relaxed);
        assert_eq!(live_poll(0, &wants.discord, &wants, None, || read(Some(false))), Some(false));
        for tick in 1..4 {
            assert_eq!(live_poll(tick, &wants.discord, &wants, Some(true), || read(None)), Some(true), "keeps a press's value");
        }
        assert_eq!(live_poll(4, &wants.discord, &wants, Some(true), || read(None)), None);
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn mixer_is_read_once_a_second_only_while_wanted_and_watched() {
        let wants = Wants::default();
        let reads = std::cell::Cell::new(0);
        let app = |volume| crate::mixer::MixerApp {
            target: 1,
            name: "A".into(),
            volume,
            muted: false,
            icon: None,
            system: false,
        };
        let read = |v: Option<Vec<crate::mixer::MixerApp>>| {
            reads.set(reads.get() + 1);
            v
        };
        assert_eq!(live_poll(0, &wants.mixer, &wants, Some(vec![app(1)]), || read(Some(vec![]))), None);
        wants.mixer.store(true, Ordering::Relaxed);
        assert_eq!(live_poll(0, &wants.mixer, &wants, Some(vec![app(1)]), || read(Some(vec![]))), None, "no deck connected");
        assert_eq!(reads.get(), 0);
        wants.decks.store(1, Ordering::Relaxed);
        assert_eq!(live_poll(0, &wants.mixer, &wants, None, || read(Some(vec![app(2)]))), Some(vec![app(2)]));
        for tick in 1..4 {
            assert_eq!(live_poll(tick, &wants.mixer, &wants, Some(vec![app(3)]), || read(None)), Some(vec![app(3)]), "keeps a press's value");
        }
        assert_eq!(live_poll(4, &wants.mixer, &wants, Some(vec![app(3)]), || read(None)), None, "a failed read");
        assert_eq!(reads.get(), 2);
    }

    fn cpu_times(idle: u64, kernel: u64, user: u64) -> CpuTimes {
        CpuTimes { idle, kernel, user }
    }

    #[test]
    fn clean_media_text_rules() {
        assert_eq!(clean_media_text("a\u{202E}b\u{2066}c").as_deref(), Some("abc"));
        assert_eq!(
            clean_media_text("  Song\u{7}\n Title  ").as_deref(),
            Some("Song Title")
        );
        assert_eq!(
            clean_media_text("Ünïcødé 😀").as_deref(),
            Some("Ünïcødé 😀")
        );
        let limit = "é".repeat(100);
        assert_eq!(clean_media_text(&limit), Some(limit.clone()));
        assert_eq!(
            clean_media_text(&format!("{limit}é")),
            Some(format!("{limit}…"))
        );
        for empty in ["", "   ", "\u{1}\u{1f}"] {
            assert_eq!(clean_media_text(empty), None);
        }
    }

    #[test]
    fn cpu_percent_rules() {
        let prev = cpu_times(100, 300, 100);
        assert_eq!(cpu_percent(prev, cpu_times(200, 500, 200)), Some(67));
        assert_eq!(cpu_percent(prev, cpu_times(200, 400, 100)), Some(0));
        assert_eq!(cpu_percent(prev, cpu_times(100, 500, 200)), Some(100));
        assert_eq!(cpu_percent(prev, prev), None);
        assert_eq!(cpu_percent(prev, cpu_times(200, 299, 200)), None);
        assert_eq!(cpu_percent(prev, cpu_times(99, 500, 200)), None);
        assert_eq!(cpu_percent(prev, cpu_times(200, 500, 99)), None);
        assert_eq!(cpu_percent(prev, cpu_times(400, 400, 100)), Some(0));
    }

    #[test]
    fn extras_read_nothing_when_unwanted() {
        let mut extras = Extras::default();
        let mut src = FakeSources::default();
        let wants = Wants::default();
        for _ in 0..16 {
            assert_eq!(extras.poll(&wants, &mut src), (None, Stats::default()));
        }
        assert_eq!(src.calls, [0; 4]);
    }

    #[test]
    fn media_is_read_every_fourth_tick() {
        let a = Some(Media {
            title: Some("A".into()),
            ..Default::default()
        });
        let mut src = FakeSources {
            media: [a.clone(), a.clone(), None].into(),
            ..Default::default()
        };
        let mut extras = Extras::default();
        let wants = Wants::default();
        wants.set(true, false, false, false);

        for tick in 0..9 {
            let (media, stats) = extras.poll(&wants, &mut src);
            assert_eq!(src.calls, [tick / 4 + 1, 0, 0, 0], "tick {tick}");
            assert_eq!(media, if tick < 8 { a.clone() } else { None });
            assert_eq!(stats, Stats::default());
        }
    }

    #[tokio::test]
    async fn blocked_media_read_does_not_delay_extras_poll() {
        let expected = Some(Media {
            title: Some("A".into()),
            ..Default::default()
        });
        let mut fake = FakeSources {
            media: [expected.clone()].into(),
            ..Default::default()
        };
        let wants = Arc::new(Wants::default());
        wants.set(true, false, false, false);
        wants.decks.store(1, Ordering::Relaxed);

        let (cache_tx, mut cache) = watch::channel(None);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_wants = wants.clone();
        let worker = thread::spawn(move || {
            run_media_worker(&worker_wants, cache_tx, || {
                started_tx.send(()).ok();
                release_rx.recv().ok();
                let media = fake.media();
                fake.media.push_back(media.clone());
                Ok(media)
            });
        });

        let timeout = Duration::from_secs(5);
        started_rx.recv_timeout(timeout).unwrap();
        let poll_wants = wants.clone();
        let mut src = WinSources {
            media: cache.clone(),
        };
        let (completed_tx, completed_rx) = mpsc::channel();
        let poller = thread::spawn(move || {
            let result = Extras::default().poll(&poll_wants, &mut src);
            completed_tx.send(result).unwrap();
        });
        let while_blocked = completed_rx.recv_timeout(timeout);
        release_tx.send(()).unwrap();
        drop(release_tx);
        assert_eq!(while_blocked.unwrap(), (None, Stats::default()));
        poller.join().unwrap();

        let published = tokio::time::timeout(timeout, cache.wait_for(Option::is_some))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*published, expected);
        drop(published);
        let mut src = WinSources { media: cache };
        assert_eq!(Extras::default().poll(&wants, &mut src).0, expected);
        drop(src);
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn stalled_media_read_clears_the_cache_after_timeout() {
        let cached = Some(Media {
            title: Some("Stale title".into()),
            ..Default::default()
        });
        let (cache_tx, mut cache) = watch::channel(cached);
        let (cancelled_tx, cancelled_rx) = mpsc::channel();
        let limit = Duration::from_millis(20);
        thread::spawn(move || {
            let wants = Wants::default();
            wants.set(true, false, false, false);
            wants.decks.store(1, Ordering::Relaxed);
            run_media_worker(&wants, cache_tx, || {
                let started = Instant::now();
                let ready = wait_for_media_properties(
                    limit,
                    || Ok(started.elapsed() < Duration::from_secs(2)),
                    || {
                        cancelled_tx.send(started.elapsed()).unwrap();
                    },
                );
                Ok(ready.map(|()| Media::default()))
            });
        });

        let cleared = tokio::time::timeout(Duration::from_secs(1), cache.wait_for(Option::is_none))
            .await
            .unwrap()
            .unwrap();
        assert!(cleared.is_none());
        assert!(cancelled_rx.try_recv().unwrap() >= limit);
    }

    #[test]
    fn stats_every_eighth_tick_and_clock_every_tick() {
        let t0 = cpu_times(100, 300, 100);
        let t8 = cpu_times(200, 500, 200);
        let t16 = cpu_times(400, 700, 200);
        let mut src = FakeSources {
            cpu: [Some(t0), Some(t8), Some(t16)].into(),
            ram: [Some(42), Some(43), None].into(),
            clock: (720..737).collect(),
            ..Default::default()
        };
        let mut extras = Extras::default();
        let wants = Wants::default();
        wants.set(false, true, true, true);

        for tick in 0..17 {
            let (media, stats) = extras.poll(&wants, &mut src);
            let reads = tick / 8 + 1;
            assert_eq!(src.calls, [0, reads, reads, tick + 1], "tick {tick}");
            assert_eq!(media, None);
            assert_eq!(
                stats.cpu,
                [None, cpu_percent(t0, t8), cpu_percent(t8, t16)][tick / 8]
            );
            assert_eq!(stats.ram, [Some(42), Some(43), None][tick / 8]);
            assert_eq!(stats.clock, Some(720 + tick as u16));
        }
    }

    #[test]
    fn unwanting_clears_values_at_once() {
        let a = Some(Media {
            title: Some("A".into()),
            ..Default::default()
        });
        let mut src = FakeSources {
            media: [a.clone(), a.clone(), a].into(),
            cpu: [
                Some(cpu_times(100, 300, 100)),
                Some(cpu_times(200, 500, 200)),
                Some(cpu_times(400, 700, 200)),
            ]
            .into(),
            ram: [Some(42), Some(42)].into(),
            ..Default::default()
        };
        let mut extras = Extras::default();
        let wants = Wants::default();
        wants.set(true, true, true, true);
        for _ in 0..8 {
            extras.poll(&wants, &mut src);
        }
        let (media, stats) = extras.poll(&wants, &mut src);
        assert!(
            media.is_some() && stats.cpu.is_some() && stats.ram.is_some() && stats.clock.is_some()
        );

        wants.set(false, false, false, false);
        let calls = src.calls;
        assert_eq!(extras.poll(&wants, &mut src), (None, Stats::default()));
        assert_eq!(src.calls, calls);

        wants.set(true, true, true, true);
        for _ in 10..16 {
            extras.poll(&wants, &mut src);
        }
        assert_eq!(extras.poll(&wants, &mut src).1.cpu, None);
        assert_eq!(src.calls[1], calls[1] + 1);
    }

    #[test]
    fn failed_cpu_read_clears_the_baseline() {
        let mut src = FakeSources {
            cpu: [
                Some(cpu_times(100, 300, 100)),
                Some(cpu_times(200, 500, 200)),
                None,
                Some(cpu_times(400, 700, 200)),
                Some(cpu_times(400, 800, 200)),
            ]
            .into(),
            ..Default::default()
        };
        let mut extras = Extras::default();
        let wants = Wants::default();
        wants.set(false, true, false, false);

        let expected = [None, Some(67), None, None, Some(100)];
        for tick in 0..33 {
            assert_eq!(
                extras.poll(&wants, &mut src).1.cpu,
                expected[tick / 8],
                "tick {tick}"
            );
        }
    }

    #[test]
    fn live_state_json_hides_media_and_stats() {
        let state = LiveState {
            media: Some(Media {
                title: Some("Song".into()),
                ..Default::default()
            }),
            stats: Stats {
                cpu: Some(67),
                ram: Some(42),
                clock: Some(720),
            },
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(state).unwrap(),
            serde_json::json!({"volume":null,"muted":null,"playing":null})
        );
    }

    #[test]
    fn media_debug_hides_content() {
        let state = LiveState {
            media: Some(Media {
                title: Some("MARK".into()),
                artist: Some("ARTIST".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let debug = format!("{state:?}");
        assert!(debug.contains("Media { .. }"));
        assert!(!debug.contains("MARK") && !debug.contains("ARTIST"));
    }

    #[test]
    fn real_stat_sources_never_panic() {
        let (_, media) = watch::channel(None);
        let mut src = WinSources { media };
        let cpu = src.cpu_times().unwrap();
        assert!(cpu.kernel >= cpu.idle);
        assert!(src.memory_load().unwrap() <= 100);
        assert!(src.minute_of_day() < 1440);
    }

    #[test]
    #[ignore = "reads the real media session; run by hand"]
    fn real_media_timing() {
        let _apartment = MediaApartment::initialize().unwrap();
        let manager =
            request_session_manager().expect("could not initialize the media session manager");
        let mut samples = [Duration::ZERO; 20];
        let mut reader = MediaReader::default();
        let mut last = None;
        for sample in &mut samples {
            let start = Instant::now();
            last = reader.read(chosen_session(&manager).expect("could not list the media sessions"));
            *sample = start.elapsed();
        }
        let found = last.is_some();
        match &last {
            None => {
                println!("no session, not measured");
                return;
            }
            // Shape only; titles stay off the console.
            Some(m) => println!(
                "spotify {} playing {} position {} duration {:?} seek/prev/next {}/{}/{} shuffle {:?} repeat {:?} album {} cover {:?}",
                m.spotify,
                m.playing,
                m.position_ms,
                m.duration_ms,
                m.can_seek,
                m.can_prev,
                m.can_next,
                m.shuffle,
                m.repeat,
                m.album.is_some(),
                m.cover.as_ref().map(|c| (c.mime, c.bytes.len(), c.rev.clone())),
            ),
        }
        samples.sort_unstable();
        let median = (samples[9].as_secs_f64() + samples[10].as_secs_f64()) * 500.0;
        let max = samples[19].as_secs_f64() * 1000.0;
        println!("media median: {median:.3} ms, max: {max:.3} ms, value present: {found}");
    }

    const PLAYING: PlaybackStatus = PlaybackStatus::Playing;
    const PAUSED: PlaybackStatus = PlaybackStatus::Paused;
    const STOPPED: PlaybackStatus = PlaybackStatus::Stopped;

    fn session(aumid: &str, status: PlaybackStatus, current: bool) -> SessionInfo {
        SessionInfo { aumid: aumid.into(), status, current }
    }

    #[test]
    fn choose_session_order() {
        const STORE: &str = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
        let cases: [(&[SessionInfo], Option<usize>); 11] = [
            // 1. a playing Spotify session beats a playing current one
            (&[session("chrome", PLAYING, true), session(STORE, PLAYING, false)], Some(1)),
            // 2. playing, Windows' current first
            (&[session("a", PLAYING, false), session("b", PLAYING, true), session("Spotify.exe", PAUSED, false)], Some(1)),
            (&[session("Spotify.exe", PAUSED, true), session("a", PLAYING, false)], Some(1)),
            // two playing sessions of one app: the one that is Windows' current wins
            (&[session("chrome", PLAYING, false), session("chrome", PLAYING, true)], Some(1)),
            // 3. paused Spotify beats a paused current one
            (&[session("chrome", PAUSED, true), session("Spotify.exe", PAUSED, false)], Some(1)),
            (&[session("Spotify.exe", PAUSED, false), session("other", PAUSED, true)], Some(0)),
            // a stopped (or closed, changing) Spotify is not paused: Windows' current one wins
            (&[session("Spotify.exe", STOPPED, false), session("other", PAUSED, true)], Some(1)),
            (&[session("Spotify.exe", PlaybackStatus::Changing, false), session("other", STOPPED, true)], Some(1)),
            // 4. Windows' current one
            (&[session("a", PAUSED, false), session("b", PAUSED, true)], Some(1)),
            (&[session("a", PAUSED, false)], None),
            (&[session("Spotify.exe", PlaybackStatus::Closed, false)], None),
        ];
        for (i, (sessions, expected)) in cases.into_iter().enumerate() {
            assert_eq!(choose_session(sessions), expected, "case {i}");
        }
        assert_eq!(choose_session(&[]), None);
    }

    #[test]
    fn app_matches_desktop_and_packaged() {
        let family = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0";
        assert!(app_matches("Spotify.exe", "Spotify.exe", None));
        assert!(app_matches("chrome", "chrome.exe", None));
        assert!(app_matches(&format!("{family}!Spotify"), "Spotify.exe", Some(family)));
        assert!(!app_matches("Spotify.exe", "chrome.exe", None));
        assert!(!app_matches(&format!("{family}!Spotify"), "Spotify.exe", None));
        assert!(!app_matches("", "chrome.exe", None));
    }

    #[test]
    fn session_kind_flags_system_sounds_and_drops_expired() {
        use windows::Win32::Foundation::S_FALSE;
        assert_eq!(session_kind(S_OK, false), Some(true), "system sounds");
        assert_eq!(session_kind(S_FALSE, false), Some(false), "an app");
        assert_eq!(session_kind(S_FALSE, true), None, "expired");
        assert_eq!(session_kind(S_OK, true), None, "expired system sounds");
    }

    #[test]
    fn is_spotify_ids() {
        assert!(is_spotify("Spotify.exe"));
        assert!(is_spotify("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"));
        for other in ["", "chrome", "Spotify", "MSEdge", "xSpotifyAB.SpotifyMusic", "Spotify.exe.bak"] {
            assert!(!is_spotify(other), "{other}");
        }
    }

    #[test]
    fn position_now_extrapolates_and_clamps() {
        assert_eq!(position_now(1_000, 500, true, Some(10_000)), 1_500);
        assert_eq!(position_now(1_000, 500, false, Some(10_000)), 1_000);
        assert_eq!(position_now(9_000, 5_000, true, Some(10_000)), 10_000);
        assert_eq!(position_now(12_000, 0, false, Some(10_000)), 10_000);
        assert_eq!(position_now(1_000, 5_000, true, None), 6_000);
        assert_eq!(position_now(u64::MAX, 5, true, None), u64::MAX);
    }

    const JPEG: &[u8] = b"\xff\xd8\xff\xe0jpeg";
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\npng";

    #[test]
    fn cover_rejects_big_or_unknown() {
        assert_eq!(sniff_cover(JPEG), Some("image/jpeg"));
        assert_eq!(sniff_cover(PNG), Some("image/png"));
        let mut big = PNG.to_vec();
        big.resize(MAX_COVER_BYTES, 0);
        assert_eq!(sniff_cover(&big), Some("image/png"));
        big.push(0);
        assert_eq!(sniff_cover(&big), None);
        for bad in [&b"GIF89a"[..], b"", b"RIFF\0\0\0\0WEBPVP8 "] {
            assert_eq!(sniff_cover(bad), None);
        }
        let cover = Cover::new(PNG.to_vec()).unwrap();
        assert_eq!((cover.mime, cover.rev.len()), ("image/png", 16));
        assert!(cover.rev.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(Cover::new(JPEG.to_vec()).unwrap().rev, cover.rev);
        assert!(Cover::new(b"GIF89a".to_vec()).is_none());
    }

    #[test]
    fn media_eq_ignores_position() {
        let a = Media {
            title: Some("A".into()),
            playing: true,
            position_ms: 1_000,
            cover: Cover::new(PNG.to_vec()).map(Arc::new),
            ..Default::default()
        };
        assert_eq!(a, Media { position_ms: 99_000, ..a.clone() });
        assert_ne!(a, Media { anchor: 1, ..a.clone() });
        assert_ne!(a, Media { playing: false, ..a.clone() });
        assert_ne!(a, Media { repeat: Some(Repeat::Off), ..a.clone() });
        assert_ne!(a, Media { cover: Cover::new(JPEG.to_vec()).map(Arc::new), ..a.clone() });
        assert_ne!(a, Media { cover: None, ..a.clone() });
        // Same bytes, another Arc: still the same cover.
        assert_eq!(a, Media { cover: Cover::new(PNG.to_vec()).map(Arc::new), ..a.clone() });
    }

    #[test]
    fn media_none_when_session_gone() {
        let a = Some(Media {
            title: Some("A".into()),
            playing: true,
            ..Default::default()
        });
        let mut src = FakeSources {
            media: [a.clone(), None].into(),
            ..Default::default()
        };
        let mut extras = Extras::default();
        let wants = Wants::default();
        wants.set(true, false, false, false);
        let seen: Vec<_> = (0..5).map(|_| extras.poll(&wants, &mut src).0).collect();
        assert_eq!(seen, [a.clone(), a.clone(), a.clone(), a, None]);
    }

    #[test]
    fn anchor_bumps_on_seek_and_every_5s_while_playing() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut clock = AnchorClock::default();
        let mut stamp = |playing: bool, position_ms: u64, now: Instant| {
            let mut media = Some(Media { playing, position_ms, duration_ms: Some(600_000), ..Default::default() });
            clock.stamp(&mut media, now);
            media.unwrap().anchor
        };
        assert_eq!(stamp(true, 0, at(0)), 1);
        assert_eq!(stamp(true, 1_000, at(1_000)), 1);
        assert_eq!(stamp(true, 4_900, at(4_900)), 1);
        assert_eq!(stamp(true, 5_000, at(5_000)), 2);
        // A seek: 60 s instead of the expected 6 s.
        assert_eq!(stamp(true, 60_000, at(6_000)), 3);
        // Within 1.5 s of the expected position is no seek.
        assert_eq!(stamp(true, 62_400, at(7_000)), 3);
        // Paused: no timer, but a seek still counts.
        assert_eq!(stamp(false, 63_400, at(8_000)), 3);
        assert_eq!(stamp(false, 63_400, at(20_000)), 3);
        assert_eq!(stamp(false, 10_000, at(21_000)), 4);
    }

    #[test]
    fn media_position_at_advances_to_send_time() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let m = Media { playing: true, position_ms: 1_000, duration_ms: Some(3_000), read_at: Some(t0), ..Default::default() };
        assert_eq!(m.position_at(at(1_250)), 2_250);
        assert_eq!(m.position_at(at(9_000)), 3_000);
        assert_eq!(Media { playing: false, ..m.clone() }.position_at(at(1_250)), 1_000);
        assert_eq!(Media { read_at: None, ..m.clone() }.position_at(at(1_250)), 1_000);
        // An instant before the read never moves it back.
        assert_eq!(Media { read_at: Some(at(5)), ..m.clone() }.position_at(t0), 1_000);
        assert_eq!(m, Media { read_at: Some(at(500)), ..m.clone() });
    }

    #[test]
    fn route_follows_ruling_v() {
        use PlayerCmd::*;
        let transport = [PlayPause, Next, Previous];
        let others = [Seek(1_000), Shuffle, Repeat];
        for cmd in transport.into_iter().chain(others) {
            // A session found is commanded, shown or not.
            assert_eq!(route(cmd, true, Ok(Some(7))), Ok(Some(7)), "{cmd:?}");
            assert_eq!(route(cmd, false, Ok(Some(7))), Ok(Some(7)), "{cmd:?}");
            // The shown session is gone: never another app.
            assert_eq!(route::<u8>(cmd, true, Ok(None)), Err(PLAYER_CHANGED), "{cmd:?}");
            // Nothing shown and no session: the media key (run_without_media_session refuses the rest).
            assert_eq!(route::<u8>(cmd, false, Ok(None)), Ok(None), "{cmd:?}");
        }
        for failure in [MEDIA_SESSION_FAILED, MEDIA_COMMAND_UNAVAILABLE] {
            for cmd in transport {
                assert_eq!(route::<u8>(cmd, true, Err(failure)), Ok(None), "{cmd:?}");
                assert_eq!(route::<u8>(cmd, false, Err(failure)), Ok(None), "{cmd:?}");
            }
            for cmd in others {
                assert_eq!(route::<u8>(cmd, false, Err(failure)), Err(failure), "{cmd:?}");
            }
        }
    }

    #[test]
    fn seek_counts_from_start_time_and_stops_at_end_time() {
        assert_eq!(seek_ticks(61_000, 0, Some(2_150_000_000)), Some(610_000_000));
        assert_eq!(seek_ticks(1_000, 50_000_000, Some(2_150_000_000)), Some(60_000_000));
        assert_eq!(seek_ticks(300_000, 50_000_000, Some(2_150_000_000)), Some(2_150_000_000));
        // No usable end: no clamp.
        assert_eq!(seek_ticks(300_000, 0, Some(0)), Some(3_000_000_000));
        assert_eq!(seek_ticks(300_000, 0, None), Some(3_000_000_000));
        assert_eq!(seek_ticks(u64::MAX, 0, None), None);
        assert_eq!(seek_ticks(1, i64::MAX, None), None);
    }

    #[test]
    fn cover_reread_after_track_change() {
        use std::cell::Cell;
        let track = |t: &str| (Some(t.to_owned()), None, None);
        let cover = |bytes: &[u8]| Cover::new([PNG, bytes].concat()).map(Arc::new);
        let rev = |c: Option<Arc<Cover>>| c.map(|c| c.rev.clone());
        let (a, b) = (cover(b"a"), cover(b"b"));
        let mut covers = CoverTracker::default();
        let reads = Cell::new(0);
        let mut poll = |t: &str, read: Option<Arc<Cover>>| {
            covers.update(track(t), || {
                reads.set(reads.get() + 1);
                read
            })
        };

        // Track A: its cover at once, then no more reads.
        assert_eq!(rev(poll("A", a.clone())), rev(a.clone()));
        assert_eq!(rev(poll("A", b.clone())), rev(a.clone()));
        assert_eq!(reads.get(), 1);
        // Track B: the old cover, then none, then the new one; reading stops there.
        assert_eq!(rev(poll("B", a.clone())), rev(a.clone()));
        assert_eq!(rev(poll("B", None)), None);
        assert_eq!(rev(poll("B", b.clone())), rev(b.clone()));
        assert_eq!(rev(poll("B", a.clone())), rev(b.clone()));
        assert_eq!(reads.get(), 4);
        // Track C never gets a new cover: one read plus 3 more, then it keeps the last.
        for _ in 0..6 {
            poll("C", b.clone());
        }
        assert_eq!(reads.get(), 8);
        assert_eq!(rev(poll("C", None)), rev(b));
    }

    #[test]
    fn no_media_session_is_distinct_from_a_query_failure() {
        assert_eq!(session_playback(Err(Error::empty())), Ok(Some(false)), "no session: nothing plays");
        let error = Error::from_hresult(E_FAIL);
        assert_eq!(session_playback(Err(error.clone())), Err(error));
    }

    #[test]
    fn read_audio_state_never_panics() {
        if let Ok(_apartment) = MediaApartment::initialize() {
            if let Some(volume) = read_audio_state().volume {
                assert!(volume <= 100);
            }
        }
    }

    #[test]
    fn set_volume_rejects_above_100() {
        assert!(set_volume(101).is_err());
    }

    #[test]
    fn live_state_json_uses_null_for_unknown() {
        assert_eq!(
            serde_json::to_value(LiveState::default()).unwrap(),
            serde_json::json!({"volume":null,"muted":null,"playing":null})
        );
    }

    #[test]
    fn live_state_json_never_contains_foreground() {
        assert_eq!(
            serde_json::to_value(LiveState {
                foreground: Some("obs64.exe".into()),
                ..Default::default()
            })
            .unwrap(),
            serde_json::json!({"volume":null,"muted":null,"playing":null})
        );
    }

    #[test]
    fn exe_file_name_is_lowercase_file_name() {
        assert_eq!(
            exe_file_name(r"C:\Program Files\OBS\bin\64bit\OBS64.EXE"),
            Some("obs64.exe".into())
        );
        assert_eq!(exe_file_name(""), None);
        assert_eq!(exe_file_name(r"C:\dir\"), None);
    }

    #[test]
    fn pc_locked_never_panics() {
        let _ = pc_locked();
    }

    #[test]
    fn foreground_exe_never_panics() {
        if let Some(n) = foreground_exe() {
            assert_eq!(n, n.to_lowercase());
            assert!(!n.contains('\\'));
        }
    }

    #[test]
    fn own_and_idle_process_ids_give_none() {
        assert_eq!(exe_of_pid(0), None);
        assert_eq!(exe_of_pid(std::process::id()), None);
    }
}
