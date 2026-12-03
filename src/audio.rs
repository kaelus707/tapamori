//! Live audio/media state shown on the deck.

use std::{process, ptr, thread, time::Duration};
use tokio::sync::watch;
use windows::{
    core::{Error, Result as WindowsResult, PWSTR},
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as MediaSession,
        GlobalSystemMediaTransportControlsSessionManager as SessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    },
    Win32::{
        Foundation::{CloseHandle, RPC_E_CHANGED_MODE},
        Media::Audio::{
            eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
            MMDeviceEnumerator,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
            },
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
            WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct LiveState {
    pub volume: Option<u8>,
    pub muted: Option<bool>,
    pub playing: Option<bool>,
    #[serde(skip)]
    pub foreground: Option<String>,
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

pub fn spawn_poller(tx: watch::Sender<LiveState>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let apartment = MediaApartment::initialize();
        let mut session_manager = None;
        while !tx.is_closed() {
            let mut next = if apartment.is_ok() {
                read_live_state_in_apartment(&mut session_manager)
            } else {
                LiveState::default()
            };
            next.foreground = foreground_exe();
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

fn read_live_state_in_apartment(session_manager: &mut Option<SessionManager>) -> LiveState {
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
    if session_manager.is_none() {
        *session_manager = SessionManager::RequestAsync()
            .and_then(|request| request.join())
            .ok();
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
    use windows::Win32::Foundation::E_FAIL;

    #[test]
    fn no_media_session_is_distinct_from_a_query_failure() {
        assert_eq!(session_playback(Err(Error::empty())), Ok(None));
        let error = Error::from_hresult(E_FAIL);
        assert_eq!(session_playback(Err(error.clone())), Err(error));
    }

    #[test]
    fn read_live_state_never_panics() {
        if let Some(volume) = read_live_state().volume {
            assert!(volume <= 100);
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
