#[cfg(windows)]
use {
    crate::{audio, config::Action, keys::is_extended},
    std::mem::size_of,
    windows::{
        core::{w, PCWSTR},
        Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::{
                Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
                Shutdown::LockWorkStation,
            },
            UI::{
                Input::KeyboardAndMouse::{
                    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
                    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
                    VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_VOLUME_DOWN,
                    VK_VOLUME_MUTE, VK_VOLUME_UP,
                },
                Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW},
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
    },
};

use std::sync::{Mutex, PoisonError};

#[cfg(test)]
pub fn key_events(vks: &[u16]) -> Vec<(u16, bool)> {
    vks.iter()
        .copied()
        .map(|vk| (vk, true))
        .chain(vks.iter().rev().copied().map(|vk| (vk, false)))
        .collect()
}

pub fn split_key_events(vks: &[u16]) -> (Vec<(u16, bool)>, Vec<(u16, bool)>) {
    let downs = vks.iter().map(|&vk| (vk, true)).collect();
    let ups = vks.iter().rev().map(|&vk| (vk, false)).collect();
    (downs, ups)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextKey {
    Vk(u16),
    Unit(u16),
}

pub fn text_events(text: &str) -> Vec<(TextKey, bool)> {
    text.encode_utf16()
        .flat_map(|unit| {
            let key = match unit {
                0x0A => TextKey::Vk(0x0D),
                0x09 => TextKey::Vk(0x09),
                _ => TextKey::Unit(unit),
            };
            [(key, true), (key, false)]
        })
        .collect()
}

#[cfg(windows)]
pub fn run(action: &Action) -> Result<(), String> {
    match action {
        Action::Launch { target, args } => shell_open(target, args.as_deref())
            .map_err(|reason| format!("Could not launch the target ({reason})")),
        Action::Hotkey { keys } | Action::DiscordMute { keys } | Action::DiscordDeafen { keys } => {
            send_keys(keys)
        }
        Action::VolumeUp => tap_media_key(VK_VOLUME_UP),
        Action::VolumeDown => tap_media_key(VK_VOLUME_DOWN),
        Action::Mute => tap_media_key(VK_VOLUME_MUTE),
        Action::PlayPause | Action::NowPlaying => tap_media_key(VK_MEDIA_PLAY_PAUSE),
        Action::Next => tap_media_key(VK_MEDIA_NEXT_TRACK),
        Action::Previous => tap_media_key(VK_MEDIA_PREV_TRACK),
        Action::Volume { level: Some(level) } => audio::set_volume(*level),
        Action::Volume { level: None } => Err("Volume needs a value".into()),
        Action::AppVolume { .. } => Err("the player's volume is handled by the media worker".into()),
        Action::Page { .. } => Err("page buttons are handled by the client".into()),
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
        | Action::ObsScreenshot => Err("integration buttons are handled by the server".into()),
        Action::Text { text } => {
            let inputs: Vec<_> = text_events(text)
                .into_iter()
                .map(|(key, down)| match key {
                    TextKey::Vk(vk) => keyboard_input(VIRTUAL_KEY(vk), down, false),
                    TextKey::Unit(unit) => {
                        let mut flags = KEYEVENTF_UNICODE;
                        if !down {
                            flags |= KEYEVENTF_KEYUP;
                        }
                        INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wScan: unit,
                                    dwFlags: flags,
                                    ..Default::default()
                                },
                            },
                        }
                    }
                })
                .collect();
            gated(&KEYBOARD, true, || send_inputs(&inputs)).map_err(|e| format!("Could not type the text: {e}"))
        }
        Action::Url { url } => shell_open(url, None)
            .map_err(|reason| format!("Could not open the link ({reason})")),
        Action::Multi { .. } => Err("macros are run by the server".into()),
        Action::MicMute => Err("The microphone mute is handled by the server".into()),
        Action::AudioOutput { .. } => Err("The audio output is switched by the server".into()),
        Action::DiscordSound =>Err("Discord sound is handled by the server".into()),
        Action::Player { .. } => Err("player buttons need a player command".into()),
        Action::Mixer => Err("mixer buttons need a mixer command".into()),
        Action::MixerVolume { .. } | Action::MixerMute { .. } => Err("The volume mixer is handled by the server".into()),
        Action::Stat { .. } => Err("Display tiles do nothing".into()),
        Action::Lock => unsafe { LockWorkStation() }
            .map_err(|error| format!("could not lock workstation: {error}")),
    }
}

#[cfg(windows)]
fn shell_open(target: &str, args: Option<&str>) -> Result<(), String> {
    if target.contains('\0') || args.is_some_and(|args| args.contains('\0')) {
        return Err("embedded NUL".into());
    }

    let wide = |value: &str| value.encode_utf16().chain([0]).collect::<Vec<_>>();
    let target_wide = wide(target);
    let args_wide = args.map(wide);
    let parameters = args_wide
        .as_ref()
        .map_or(PCWSTR::null(), |args| PCWSTR(args.as_ptr()));

    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if com.is_err() && com != RPC_E_CHANGED_MODE {
        let error = windows::core::Error::from_hresult(com);
        return Err(format!("COM: {error}"));
    }

    let mut execute = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The worker thread has no Windows message loop.
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: w!("open"),
        lpFile: PCWSTR(target_wide.as_ptr()),
        lpParameters: parameters,
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // Both UTF-16 buffers remain alive for the call.
    let result = unsafe { ShellExecuteExW(&mut execute) };
    // S_FALSE also adds a COM initialization that we must balance.
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }

    result.map_err(|error| {
        // The binding wraps the Win32 error in an HRESULT.
        let code = error.code().0 & 0xFFFF;
        format!("code {code}")
    })
}

#[cfg(windows)]
fn tap_media_key(vk: VIRTUAL_KEY) -> Result<(), String> {
    send_inputs(&[
        keyboard_input(vk, true, true),
        keyboard_input(vk, false, true),
    ])
}

#[cfg(windows)]
fn key_inputs(events: Vec<(u16, bool)>) -> Vec<INPUT> {
    events
        .into_iter()
        .map(|(vk, down)| keyboard_input(VIRTUAL_KEY(vk), down, is_extended(vk)))
        .collect()
}

/// One key sequence at a time, so another request's keys never land in a chord's 30 ms gap
/// (Alt+Tab while Ctrl is down would be Ctrl+Alt+Tab). `true` once Tapamori is quitting.
#[cfg(windows)]
static KEYBOARD: Mutex<bool> = Mutex::new(false);

/// Runs `send` alone under `gate`. A press is refused once quitting; a release never is, so no key stays down.
fn gated<T>(gate: &Mutex<bool>, press: bool, send: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let quitting = gate.lock().unwrap_or_else(PoisonError::into_inner);
    if press && *quitting {
        return Err("Tapamori is quitting".into());
    }
    send()
}

/// Waits for the sequence in flight to send its key-ups, then refuses every later press.
fn stop(gate: &Mutex<bool>) {
    *gate.lock().unwrap_or_else(PoisonError::into_inner) = true;
}

/// On quit: an in-flight chord finishes, and no new one starts.
#[cfg(windows)]
pub fn stop_keys() {
    stop(&KEYBOARD);
}

#[cfg(windows)]
pub(crate) fn press_keys(vks: &[u16]) -> Result<(), String> {
    gated(&KEYBOARD, true, || send_inputs(&key_inputs(split_key_events(vks).0)))
}

#[cfg(windows)]
pub(crate) fn release_keys(vks: &[u16]) -> Result<(), String> {
    gated(&KEYBOARD, false, || send_inputs(&key_inputs(split_key_events(vks).1)))
}

/// Press, hold 30 ms so games and remote apps see the keys, then release (always attempted).
#[cfg(windows)]
pub(crate) fn send_keys(vks: &[u16]) -> Result<(), String> {
    gated(&KEYBOARD, true, || {
        let (downs, ups) = split_key_events(vks);
        let pressed = send_inputs(&key_inputs(downs));
        std::thread::sleep(std::time::Duration::from_millis(30));
        let released = send_inputs(&key_inputs(ups));
        pressed.and(released)
    })
}

#[cfg(windows)]
fn keyboard_input(vk: VIRTUAL_KEY, down: bool, extended: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

#[cfg(windows)]
fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if (sent as usize) < inputs.len() {
        let error = std::io::Error::last_os_error();
        return Err(format!(
            "SendInput sent {sent} of {} events (Win32 error: {error}). \
             Windows may block input to an administrator window (UIPI). \
             The input desktop may be locked or secure (lock screen or UAC prompt).",
            inputs.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Discord ignores an injected shortcut that carries any scan code (tested by hand on 2026-12-10 with
    /// Ctrl+Shift+F13), so discord_mute, discord_deafen and push-to-talk hotkeys send none, as up to v0.25.
    #[cfg(windows)]
    #[test]
    fn keys_carry_no_scan_code_so_discord_sees_them() {
        for vk in [0x11, 0x10, 0x7C] {
            let input = super::keyboard_input(super::VIRTUAL_KEY(vk), true, false);
            assert_eq!(unsafe { input.Anonymous.ki.wScan }, 0, "vk {vk:#x}");
        }
    }

    use super::{
        gated, key_events, split_key_events, stop, text_events,
        TextKey::{Unit, Vk},
    };
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Mutex,
        },
        time::Duration,
    };

    #[test]
    fn stop_waits_for_the_chord_in_flight_then_refuses_presses() {
        let gate = Mutex::new(false);
        let released = AtomicBool::new(false);
        let (started, wait) = mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                gated(&gate, true, || {
                    started.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(100));
                    released.store(true, Ordering::SeqCst);
                    Ok(())
                })
                .unwrap();
            });
            wait.recv().unwrap();
            stop(&gate);
            assert!(released.load(Ordering::SeqCst), "quit went ahead before the chord's key-ups");
        });
        let mut ran = false;
        assert_eq!(gated(&gate, true, || { ran = true; Ok(()) }), Err("Tapamori is quitting".into()));
        assert!(!ran, "a press after quit must send nothing");
        assert_eq!(gated(&gate, false, || Ok(7)), Ok(7), "releases still go out");
    }

    #[test]
    fn key_events_press_in_order_release_reversed() {
        assert_eq!(
            key_events(&[0x11, 0x10, 0x1B]),
            vec![
                (0x11, true),
                (0x10, true),
                (0x1B, true),
                (0x1B, false),
                (0x10, false),
                (0x11, false),
            ]
        );
    }

    #[test]
    fn key_split_downs_then_ups_reversed() {
        assert_eq!(
            split_key_events(&[0x11, 0x10, 0x41]),
            (
                vec![(0x11, true), (0x10, true), (0x41, true)],
                vec![(0x41, false), (0x10, false), (0x11, false)]
            )
        );
    }

    #[test]
    fn text_events_ascii() {
        assert_eq!(
            text_events("ab"),
            [
                (Unit(0x61), true),
                (Unit(0x61), false),
                (Unit(0x62), true),
                (Unit(0x62), false),
            ]
        );
    }

    #[test]
    fn text_events_return_and_tab() {
        assert_eq!(
            text_events("a\nb\t"),
            [
                (Unit(0x61), true),
                (Unit(0x61), false),
                (Vk(0x0D), true),
                (Vk(0x0D), false),
                (Unit(0x62), true),
                (Unit(0x62), false),
                (Vk(0x09), true),
                (Vk(0x09), false),
            ]
        );
    }

    #[test]
    fn text_events_umlaut_and_surrogates() {
        assert_eq!(text_events("ä"), [(Unit(0xE4), true), (Unit(0xE4), false)]);
        assert_eq!(
            text_events("😀"),
            [
                (Unit(0xD83D), true),
                (Unit(0xD83D), false),
                (Unit(0xDE00), true),
                (Unit(0xDE00), false),
            ]
        );
    }

    #[test]
    fn text_events_worst_case_size() {
        assert_eq!(text_events(&"😀".repeat(500)).len(), 2000);
    }
}
