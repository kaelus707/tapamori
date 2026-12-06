//! Discord sound: the Windows mute of Discord's voice audio session, on whichever active render device it plays.

use crate::audio::{exe_of_pid, file_time_ticks, with_com};
use std::ptr;
use windows::{
    core::{Interface, Result as WindowsResult},
    Win32::{
        Foundation::{CloseHandle, FILETIME, S_OK},
        System::Com::{CoCreateInstance, CLSCTX_ALL},
        Media::Audio::{
            eRender, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
            IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
            DEVICE_STATE_ACTIVE,
        },
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

pub const NOT_PLAYING: &str = "Discord is not playing audio";

pub trait DiscordAudio: Send + Sync {
    /// Whether Discord sound reads as muted (`discord_muted`); `None` without a session.
    fn muted(&self) -> Option<bool>;
    /// Runs `plan_toggle` and returns the new state.
    fn toggle(&self) -> Result<bool, String>;
}

/// One Discord audio session: whether it is Active, when its process started (FILETIME ticks), and its mute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionInfo {
    pub active: bool,
    pub created: u64,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Toggle {
    /// Mute only the chosen voice session.
    Mute(usize),
    /// Unmute every Discord session, so no mute stays stuck on a session that went Inactive.
    UnmuteAll,
}

/// An unmuted chosen session gets muted; otherwise any muted session means unmute all; else nothing to toggle.
pub fn plan_toggle(sessions: &[SessionInfo]) -> Option<Toggle> {
    match choose_discord_session(sessions) {
        Some(i) if !sessions[i].muted => Some(Toggle::Mute(i)),
        _ => sessions.iter().any(|s| s.muted).then_some(Toggle::UnmuteAll),
    }
}

/// Lit while a press would unmute, so a mute left on an Inactive session still shows.
pub fn discord_muted(sessions: &[SessionInfo]) -> Option<bool> {
    plan_toggle(sessions).map(|t| t == Toggle::UnmuteAll)
}

/// The only session; among several, the newest Active one; otherwise none.
pub fn choose_discord_session(sessions: &[SessionInfo]) -> Option<usize> {
    if sessions.len() == 1 {
        return Some(0);
    }
    sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| s.active)
        .max_by_key(|(_, s)| s.created)
        .map(|(i, _)| i)
}

/// Stable, PTB and Canary.
pub fn is_discord_exe(name: &str) -> bool {
    ["discord.exe", "discordptb.exe", "discordcanary.exe"]
        .iter()
        .any(|exe| name.eq_ignore_ascii_case(exe))
}

pub struct WasapiDiscord;

impl DiscordAudio for WasapiDiscord {
    fn muted(&self) -> Option<bool> {
        with_com(|| sessions().map_err(|e| e.to_string()))
            .ok()
            .and_then(|found| discord_muted(&infos(&found)))
    }

    fn toggle(&self) -> Result<bool, String> {
        with_com(|| {
            let found = sessions().map_err(|e| format!("could not read Discord's audio: {e}"))?;
            let set = |volume: &ISimpleAudioVolume, muted| {
                unsafe { volume.SetMute(muted, ptr::null()) }
                    .map_err(|e| format!("could not set Discord's mute: {e}"))
            };
            match plan_toggle(&infos(&found)).ok_or(NOT_PLAYING)? {
                Toggle::Mute(i) => set(&found[i].1, true).map(|()| true),
                Toggle::UnmuteAll => found
                    .iter()
                    .filter(|(info, _)| info.muted)
                    .try_for_each(|(_, volume)| set(volume, false))
                    .map(|()| false),
            }
        })
    }
}

fn infos(found: &[(SessionInfo, ISimpleAudioVolume)]) -> Vec<SessionInfo> {
    found.iter().map(|(info, _)| *info).collect()
}

/// Discord's sessions on every active render device; other apps' sessions are skipped unread.
fn sessions() -> WindowsResult<Vec<(SessionInfo, ISimpleAudioVolume)>> {
    let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }?;
    let devices = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }?;
    let mut found = Vec::new();
    for d in 0..unsafe { devices.GetCount() }? {
        // One device that will not open must not hide Discord on the others.
        let manager = unsafe { devices.Item(d) }
            .and_then(|device| unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) });
        if let Ok(manager) = manager {
            let _ = device_sessions(&manager, &mut found);
        }
    }
    Ok(found)
}

fn device_sessions(manager: &IAudioSessionManager2, found: &mut Vec<(SessionInfo, ISimpleAudioVolume)>) -> WindowsResult<()> {
    let list = unsafe { manager.GetSessionEnumerator() }?;
    for i in 0..unsafe { list.GetCount() }? {
        let Ok(control) = (unsafe { list.GetSession(i) }).and_then(|c| c.cast::<IAudioSessionControl2>()) else {
            continue;
        };
        if unsafe { control.IsSystemSoundsSession() } == S_OK {
            continue;
        }
        let (Ok(state), Ok(pid)) = (unsafe { control.GetState() }, unsafe { control.GetProcessId() }) else {
            continue;
        };
        if state == AudioSessionStateExpired || !exe_of_pid(pid).is_some_and(|exe| is_discord_exe(&exe)) {
            continue;
        }
        let (Some(created), Ok(volume)) = (process_created(pid), control.cast::<ISimpleAudioVolume>()) else {
            continue;
        };
        let Ok(muted) = (unsafe { volume.GetMute() }) else {
            continue;
        };
        let active = state == AudioSessionStateActive;
        found.push((SessionInfo { active, created, muted: muted.as_bool() }, volume));
    }
    Ok(())
}

fn process_created(pid: u32) -> Option<u64> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    let times = unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
    // Close the handle even when the query failed.
    unsafe { CloseHandle(process) }.ok()?;
    times.ok()?;
    Some(file_time_ticks(created))
}

#[cfg(test)]
pub struct FakeDiscord(pub std::sync::Mutex<Option<bool>>);

#[cfg(test)]
impl DiscordAudio for FakeDiscord {
    fn muted(&self) -> Option<bool> {
        *self.0.lock().unwrap()
    }

    fn toggle(&self) -> Result<bool, String> {
        let mut muted = self.0.lock().unwrap();
        let next = !muted.ok_or(NOT_PLAYING)?;
        *muted = Some(next);
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(active: bool, created: u64) -> SessionInfo {
        SessionInfo { active, created, muted: false }
    }

    fn m(active: bool, created: u64) -> SessionInfo {
        SessionInfo { active, created, muted: true }
    }

    #[test]
    fn toggle_plan_mutes_the_voice_session_and_unmutes_all() {
        use Toggle::{Mute, UnmuteAll};
        assert_eq!(plan_toggle(&[]), None);
        assert_eq!(plan_toggle(&[s(false, 1), s(false, 2)]), None, "nothing chosen, nothing muted");
        assert_eq!(plan_toggle(&[s(false, 9), s(true, 1)]), Some(Mute(1)));
        assert_eq!(plan_toggle(&[s(true, 1)]), Some(Mute(0)));
        // Unmuting covers every session, including Inactive ones still muted from an earlier call.
        assert_eq!(plan_toggle(&[m(false, 9), m(true, 1)]), Some(UnmuteAll));
        // The call ended: several Inactive sessions, one still muted, so the key stays lit and unmutes.
        assert_eq!(plan_toggle(&[s(false, 3), m(false, 7)]), Some(UnmuteAll));
        // An unmuted voice session is muted even if an old session stays muted.
        assert_eq!(plan_toggle(&[m(false, 9), s(true, 1)]), Some(Mute(1)));
        assert_eq!(discord_muted(&[]), None);
        assert_eq!(discord_muted(&[s(false, 3), s(false, 7)]), None);
        assert_eq!(discord_muted(&[s(false, 3), m(false, 7)]), Some(true));
        assert_eq!(discord_muted(&[m(true, 3)]), Some(true));
        assert_eq!(discord_muted(&[m(false, 9), s(true, 1)]), Some(false));
    }

    #[test]
    fn choice_rule() {
        assert_eq!(choose_discord_session(&[]), None);
        assert_eq!(choose_discord_session(&[s(false, 1)]), Some(0), "the only one, even inactive");
        assert_eq!(choose_discord_session(&[s(false, 9), s(true, 1), s(false, 5)]), Some(1));
        assert_eq!(choose_discord_session(&[s(true, 3), s(true, 7), s(false, 9), s(true, 5)]), Some(1));
        assert_eq!(choose_discord_session(&[s(false, 3), s(false, 7)]), None);
    }

    #[test]
    fn discord_exe_names() {
        for name in ["Discord.exe", "discord.exe", "DiscordPTB.exe", "discordcanary.exe"] {
            assert!(is_discord_exe(name), "{name}");
        }
        for name in ["discord", "notdiscord.exe", "Discord.exe.bak", "Update.exe"] {
            assert!(!is_discord_exe(name), "{name}");
        }
    }

    #[test]
    fn fake_toggles_and_fails_without_session() {
        let fake = FakeDiscord(Some(false).into());
        assert_eq!(fake.toggle(), Ok(true));
        assert_eq!(fake.muted(), Some(true));
        let none = FakeDiscord(None.into());
        assert_eq!(none.toggle(), Err(NOT_PLAYING.into()));
    }

    /// Lists Discord's sessions without changing them: counts and states only, never another app's name.
    #[test]
    #[ignore]
    fn probe_lists_discord_sessions() {
        let listed = with_com(|| sessions().map(|found| infos(&found)).map_err(|e| e.to_string())).unwrap();
        println!("Discord sessions: {}", listed.len());
        for (i, info) in listed.iter().enumerate() {
            println!("  {i}: {info:?}");
        }
        println!("chosen: {:?}, plan: {:?}", choose_discord_session(&listed), plan_toggle(&listed));
    }
}
