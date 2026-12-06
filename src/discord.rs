//! Discord sound: the Windows mute of Discord's voice audio session on the default render device.

use crate::audio::{default_render, exe_of_pid, file_time_ticks, with_com};
use std::ptr;
use windows::{
    core::{Interface, Result as WindowsResult},
    Win32::{
        Foundation::{CloseHandle, FILETIME, S_OK},
        Media::Audio::{
            AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
            IAudioSessionManager2, ISimpleAudioVolume,
        },
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

pub const NOT_PLAYING: &str = "Discord is not playing audio";

pub trait DiscordAudio: Send + Sync {
    /// Whether the chosen Discord session is muted; `None` without one.
    fn muted(&self) -> Option<bool>;
    /// Flips its mute and returns the new state.
    fn toggle(&self) -> Result<bool, String>;
}

/// One Discord audio session: whether it is Active, and when its process started (FILETIME ticks).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionInfo {
    pub active: bool,
    pub created: u64,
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
        with_com(|| {
            let volume = chosen().map_err(|e| e.to_string())?;
            Ok(volume.and_then(|v| unsafe { v.GetMute() }.ok()).map(|m| m.as_bool()))
        })
        .ok()
        .flatten()
    }

    fn toggle(&self) -> Result<bool, String> {
        with_com(|| {
            let volume = chosen()
                .map_err(|e| format!("could not read Discord's audio: {e}"))?
                .ok_or(NOT_PLAYING)?;
            let muted = !unsafe { volume.GetMute() }
                .map_err(|e| format!("could not read Discord's mute: {e}"))?
                .as_bool();
            unsafe { volume.SetMute(muted, ptr::null()) }
                .map_err(|e| format!("could not set Discord's mute: {e}"))?;
            Ok(muted)
        })
    }
}

fn chosen() -> WindowsResult<Option<ISimpleAudioVolume>> {
    let mut found = sessions()?;
    let infos: Vec<_> = found.iter().map(|(info, _)| *info).collect();
    Ok(choose_discord_session(&infos).map(|i| found.swap_remove(i).1))
}

/// Discord's sessions on the default render device; other apps' sessions are skipped unread.
fn sessions() -> WindowsResult<Vec<(SessionInfo, ISimpleAudioVolume)>> {
    let manager: IAudioSessionManager2 = default_render()?;
    let list = unsafe { manager.GetSessionEnumerator() }?;
    let mut found = Vec::new();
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
        found.push((SessionInfo { active: state == AudioSessionStateActive, created }, volume));
    }
    Ok(found)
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
        SessionInfo { active, created }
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
        let listed = with_com(|| {
            let found = sessions().map_err(|e| e.to_string())?;
            let infos: Vec<_> = found.iter().map(|(info, _)| *info).collect();
            let muted: Vec<_> = found.iter().map(|(_, v)| unsafe { v.GetMute() }.ok().map(|m| m.as_bool())).collect();
            Ok((infos, muted))
        })
        .unwrap();
        println!("Discord sessions: {}", listed.0.len());
        for (i, (info, muted)) in listed.0.iter().zip(&listed.1).enumerate() {
            println!("  {i}: active={} created={} muted={muted:?}", info.active, info.created);
        }
        println!("chosen: {:?}", choose_discord_session(&listed.0));
    }
}
