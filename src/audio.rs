//! Live audio/media state shown on the deck.

use std::{
    fmt,
    mem::size_of,
    process, ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::watch;
use windows::{
    core::{Error, Result as WindowsResult, PWSTR},
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as MediaSession,
        GlobalSystemMediaTransportControlsSessionManager as SessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    },
    Win32::{
        Foundation::{CloseHandle, FILETIME, RPC_E_CHANGED_MODE},
        Media::Audio::{
            eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
            MMDeviceEnumerator,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
            },
            SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{
                GetSystemTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
            WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

#[derive(Clone, PartialEq, Default)]
pub struct Media {
    pub title: Option<String>,
    pub artist: Option<String>,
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
}

#[derive(Default)]
pub struct Wants {
    pub media: AtomicBool,
    pub cpu: AtomicBool,
    pub ram: AtomicBool,
    pub clock: AtomicBool,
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

pub fn clean_media_text(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|&ch| !ch.is_control() && !matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .collect();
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

fn read_media(session: WindowsResult<MediaSession>) -> Option<Media> {
    const ASYNC_STARTED: i32 = 0;
    let operation = session.ok()?.TryGetMediaPropertiesAsync().ok()?;
    wait_for_media_properties(
        Duration::from_secs(3),
        || operation.Status().map(|status| status.0 == ASYNC_STARTED),
        || {
            let _ = operation.Cancel();
        },
    )?;
    let properties = operation.GetResults().ok()?;
    let title = clean_media_text(&properties.Title().ok()?.to_string_lossy());
    let artist = clean_media_text(&properties.Artist().ok()?.to_string_lossy());
    (title.is_some() || artist.is_some()).then_some(Media { title, artist })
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

            let session = current_manager.GetCurrentSession();
            if matches!(&session, Err(error) if *error != Error::empty()) {
                manager = None;
            }
            Ok(read_media(session))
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
    while !tx.is_closed() {
        if !wants.media.load(Ordering::Relaxed) {
            tx.send_if_modified(|media| media.take().is_some());
        } else if Instant::now() >= retry_at {
            // The WinRT request may block. Do it before acquiring the watch channel's write lock.
            let media = match read() {
                Ok(media) => media,
                Err(_) => {
                    retry_at = Instant::now() + Duration::from_secs(30);
                    None
                }
            };
            let media = if wants.media.load(Ordering::Relaxed) {
                media
            } else {
                None
            };
            tx.send_replace(media);
        }
        thread::sleep(Duration::from_secs(1));
    }
}

fn file_time_ticks(time: FILETIME) -> u64 {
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

fn exe_of_pid(pid: u32) -> Option<String> {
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

    let path = String::from_utf16(path.get(..len as usize)?).ok()?;
    exe_file_name(&path)
}

fn exe_file_name(path: &str) -> Option<String> {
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

    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if com != RPC_E_CHANGED_MODE {
        com.ok()
            .map_err(|error| format!("could not initialize COM for audio: {error}"))?;
    }

    let result = default_endpoint().and_then(|endpoint| unsafe {
        endpoint.SetMasterVolumeLevelScalar(f32::from(level) / 100.0, ptr::null())
    });
    // Both S_OK and S_FALSE need a matching CoUninitialize.
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
    result.map_err(|error| format!("could not set volume: {error}"))
}

pub fn spawn_poller(tx: watch::Sender<LiveState>, wants: Arc<Wants>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let apartment = MediaApartment::initialize();
        let mut playback_manager = None;
        let mut src = WinSources {
            media: spawn_media_worker(wants.clone()),
        };
        let mut extras = Extras::default();
        while !tx.is_closed() {
            let mut next = if apartment.is_ok() {
                read_live_state_in_apartment(&mut playback_manager)
            } else {
                LiveState::default()
            };
            next.foreground = foreground_exe();
            (next.media, next.stats) = extras.poll(&wants, &mut src);
            let changed = *tx.borrow() != next;
            if changed {
                tx.send_if_modified(|current| {
                    if *current == next {
                        return false;
                    }
                    *current = next;
                    true
                });
            }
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
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)?
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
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
        // windows-core maps a successful call with a null session to an empty error.
        Err(error) if error == Error::empty() => Ok(None),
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
                artist: None,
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
        let mut found = false;
        for sample in &mut samples {
            let start = Instant::now();
            found |= read_media(manager.GetCurrentSession()).is_some();
            *sample = start.elapsed();
        }
        if !found {
            match manager.GetCurrentSession() {
                Err(error) if error == Error::empty() => {
                    println!("no session, not measured");
                    return;
                }
                Err(error) => panic!("could not determine whether a media session exists: {error}"),
                Ok(_) => {}
            }
        }
        samples.sort_unstable();
        let median = (samples[9].as_secs_f64() + samples[10].as_secs_f64()) * 500.0;
        let max = samples[19].as_secs_f64() * 1000.0;
        println!("media median: {median:.3} ms, max: {max:.3} ms, value present: {found}");
    }

    #[test]
    fn no_media_session_is_distinct_from_a_query_failure() {
        assert_eq!(session_playback(Err(Error::empty())), Ok(None));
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
