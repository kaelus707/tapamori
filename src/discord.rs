//! Discord sound: the Windows mute of all of Discord's audio sessions on every active render device, as the volume
//! mixer's Discord mute does.

use crate::audio::{each_audio_session, exe_of_pid, with_com};
use std::ptr;
use windows::{
    core::{Interface, Result as WindowsResult},
    Win32::Media::Audio::ISimpleAudioVolume,
};

pub const NOT_PLAYING: &str = "Discord is not playing audio";

pub trait DiscordAudio: Send + Sync {
    /// Whether Discord sound reads as muted (`discord_muted`); `None` without a session.
    fn muted(&self) -> Option<bool>;
    /// Mutes every session, or unmutes them all when all are muted, and returns the new state.
    fn toggle(&self) -> Result<bool, String>;
}

/// Muted once every session is; one unmuted session still plays, so a press mutes it. `None` without a session.
pub fn discord_muted(muted: &[bool]) -> Option<bool> {
    (!muted.is_empty()).then(|| muted.iter().all(|&m| m))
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
            .and_then(|found| discord_muted(&states(&found)))
    }

    fn toggle(&self) -> Result<bool, String> {
        with_com(|| {
            let found = sessions().map_err(|e| format!("could not read Discord's audio: {e}"))?;
            let next = !discord_muted(&states(&found)).ok_or(NOT_PLAYING)?;
            // Every session gets its write: one that vanished mid-loop must not leave a call on another device audible.
            let mut failed = None;
            for (muted, volume) in &found {
                if *muted != next {
                    if let Err(e) = unsafe { volume.SetMute(next, ptr::null()) } {
                        failed.get_or_insert(format!("could not set Discord's mute: {e}"));
                    }
                }
            }
            failed.map_or(Ok(next), Err)
        })
    }
}

fn states(found: &[(bool, ISimpleAudioVolume)]) -> Vec<bool> {
    found.iter().map(|(muted, _)| *muted).collect()
}

/// Discord's sessions on every active render device with their mute; other apps' sessions are skipped unread.
fn sessions() -> WindowsResult<Vec<(bool, ISimpleAudioVolume)>> {
    let mut found = Vec::new();
    each_audio_session(|control| {
        let Ok(pid) = (unsafe { control.GetProcessId() }) else {
            return;
        };
        if !exe_of_pid(pid).is_some_and(|exe| is_discord_exe(&exe)) {
            return;
        }
        let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
            return;
        };
        if let Ok(muted) = unsafe { volume.GetMute() } {
            found.push((muted.as_bool(), volume));
        }
    })?;
    Ok(found)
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

    #[test]
    fn muted_only_when_every_session_is() {
        assert_eq!(discord_muted(&[]), None);
        assert_eq!(discord_muted(&[false]), Some(false));
        assert_eq!(discord_muted(&[true]), Some(true));
        assert_eq!(discord_muted(&[true, false]), Some(false), "one session still plays");
        assert_eq!(discord_muted(&[true, true]), Some(true));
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

    /// Lists Discord's sessions without changing them: their mute only, never another app's name.
    #[test]
    #[ignore]
    fn probe_lists_discord_sessions() {
        let listed = with_com(|| sessions().map(|found| states(&found)).map_err(|e| e.to_string())).unwrap();
        println!("Discord sessions (muted): {listed:?}, reads as {:?}", discord_muted(&listed));
    }
}
