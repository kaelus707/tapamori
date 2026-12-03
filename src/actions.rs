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
                    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_MEDIA_NEXT_TRACK,
                    VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_VOLUME_DOWN, VK_VOLUME_MUTE,
                    VK_VOLUME_UP,
                },
                Shell::ShellExecuteW,
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
    },
};

pub fn key_events(vks: &[u16]) -> Vec<(u16, bool)> {
    vks.iter()
        .copied()
        .map(|vk| (vk, true))
        .chain(vks.iter().rev().copied().map(|vk| (vk, false)))
        .collect()
}

#[cfg(windows)]
pub fn run(action: &Action) -> Result<(), String> {
    match action {
        Action::Launch { target, args } => launch(target, args.as_deref()),
        Action::Hotkey { keys } => {
            let inputs: Vec<_> = key_events(keys)
                .into_iter()
                .map(|(vk, down)| keyboard_input(VIRTUAL_KEY(vk), down, is_extended(vk)))
                .collect();
            send_inputs(&inputs)
        }
        Action::VolumeUp => tap_media_key(VK_VOLUME_UP),
        Action::VolumeDown => tap_media_key(VK_VOLUME_DOWN),
        Action::Mute => tap_media_key(VK_VOLUME_MUTE),
        Action::PlayPause => tap_media_key(VK_MEDIA_PLAY_PAUSE),
        Action::Next => tap_media_key(VK_MEDIA_NEXT_TRACK),
        Action::Previous => tap_media_key(VK_MEDIA_PREV_TRACK),
        Action::Volume { level: Some(level) } => audio::set_volume(*level),
        Action::Volume { level: None } => Err("Volume needs a value".into()),
        Action::Page { .. } => Err("page buttons are handled by the client".into()),
        Action::ObsScene { .. }
        | Action::ObsRecord
        | Action::ObsStream
        | Action::ObsMute { .. }
        | Action::AdguardProtection => Err("integration buttons are handled by the server".into()),
        Action::Text { .. } | Action::Url { .. } => Err("not supported yet".into()),
        Action::Multi { .. } => Err("macros are run by the server".into()),
        Action::Lock => unsafe { LockWorkStation() }
            .map_err(|error| format!("could not lock workstation: {error}")),
    }
}

#[cfg(windows)]
fn launch(target: &str, args: Option<&str>) -> Result<(), String> {
    if target.contains('\0') || args.is_some_and(|args| args.contains('\0')) {
        return Err(format!(
            "could not launch {target} (embedded NUL in target or arguments)"
        ));
    }

    let wide = |value: &str| value.encode_utf16().chain([0]).collect::<Vec<_>>();
    let target_wide = wide(target);
    let args_wide = args.map(wide);
    let parameters = args_wide
        .as_ref()
        .map_or(PCWSTR::null(), |args| PCWSTR(args.as_ptr()));

    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if com != RPC_E_CHANGED_MODE {
        com.ok()
            .map_err(|error| format!("could not initialize COM for {target}: {error}"))?;
    }

    // Both UTF-16 buffers remain alive for the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(target_wide.as_ptr()),
            parameters,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // S_FALSE also adds a COM initialization that we must balance.
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }

    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!("could not launch {target} (code {code})"));
    }
    Ok(())
}

#[cfg(windows)]
fn tap_media_key(vk: VIRTUAL_KEY) -> Result<(), String> {
    send_inputs(&[
        keyboard_input(vk, true, true),
        keyboard_input(vk, false, true),
    ])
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
    use super::key_events;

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
}
