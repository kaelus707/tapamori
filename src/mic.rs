//! Microphone mute: the Windows mute of the default capture devices, so it silences every app at once.
//! Windows has a default microphone for apps (console) and one for calls (communications); the key covers both.

use crate::audio::with_com;
use std::sync::{Mutex, PoisonError};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, Endpoints::IAudioEndpointVolume, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};

pub const NO_MIC: &str = "No microphone found";

pub trait MicAudio: Send + Sync {
    /// The mute of each default microphone (console, then communications; once when they are one device). Empty without one.
    fn mutes(&self) -> Vec<bool>;
    /// Sets the mute of each default microphone.
    fn set_mute(&self, muted: bool) -> Result<(), String>;
}

/// Muted only when every default microphone is; `None` without one.
pub fn muted(mic: &dyn MicAudio) -> Option<bool> {
    let mutes = mic.mutes();
    (!mutes.is_empty()).then(|| mutes.iter().all(|&m| m))
}

/// One read-modify-write at a time: a press and a macro step on two threads never lose a toggle.
static TOGGLE: Mutex<()> = Mutex::new(());

/// Mutes every default microphone unless all already are, then unmutes them all. `publish` gets the new state
/// while the next toggle still waits, so the live state ends on the last one.
pub fn toggle(mic: &dyn MicAudio, publish: impl FnOnce(bool)) -> Result<bool, String> {
    let _one = TOGGLE.lock().unwrap_or_else(PoisonError::into_inner);
    let next = !muted(mic).ok_or(NO_MIC)?;
    mic.set_mute(next)?;
    publish(next);
    Ok(next)
}

pub struct WasapiMic;

fn device_id(device: &IMMDevice) -> Option<String> {
    let id = unsafe { device.GetId() }.ok()?;
    let text = unsafe { id.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(id.0 as *const _)) };
    text
}

/// The default console and communications microphones, each device once.
fn endpoints() -> Vec<IAudioEndpointVolume> {
    let Ok(enumerator) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) }) else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    [eConsole, eCommunications]
        .into_iter()
        .filter_map(|role| {
            let device = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, role) }.ok()?;
            let id = device_id(&device)?;
            if seen.contains(&id) {
                return None;
            }
            seen.push(id);
            unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }.ok()
        })
        .collect()
}

impl MicAudio for WasapiMic {
    fn mutes(&self) -> Vec<bool> {
        with_com(|| Ok(endpoints().iter().filter_map(|e| unsafe { e.GetMute() }.ok()).map(|m| m.as_bool()).collect()))
            .unwrap_or_default()
    }

    fn set_mute(&self, muted: bool) -> Result<(), String> {
        with_com(|| {
            let found = endpoints();
            if found.is_empty() {
                return Err(NO_MIC.into());
            }
            found.iter().try_for_each(|volume| {
                unsafe { volume.SetMute(muted, std::ptr::null()) }.map_err(|e| format!("could not set the microphone mute: {e}"))
            })
        })
    }
}

/// One mute per default microphone; empty is no microphone. Read and write lock separately, as two WASAPI calls would.
#[cfg(test)]
pub struct FakeMic(pub Mutex<Vec<bool>>);

#[cfg(test)]
impl MicAudio for FakeMic {
    fn mutes(&self) -> Vec<bool> {
        self.0.lock().unwrap().clone()
    }

    fn set_mute(&self, muted: bool) -> Result<(), String> {
        let mut mutes = self.0.lock().unwrap();
        if mutes.is_empty() {
            return Err(NO_MIC.into());
        }
        mutes.iter_mut().for_each(|m| *m = muted);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, thread, time::Duration};

    #[test]
    fn both_microphones_follow_one_state() {
        let mic = FakeMic(vec![false, false].into());
        assert_eq!(muted(&mic), Some(false));
        assert_eq!(toggle(&mic, |_| {}), Ok(true));
        assert_eq!(*mic.0.lock().unwrap(), [true, true]);
        assert_eq!(toggle(&mic, |_| {}), Ok(false));
        assert_eq!(*mic.0.lock().unwrap(), [false, false]);
        // Only one muted (the other set in Windows): not lit, and a press mutes both.
        *mic.0.lock().unwrap() = vec![true, false];
        assert_eq!(muted(&mic), Some(false));
        assert_eq!(toggle(&mic, |_| {}), Ok(true));
        assert_eq!(*mic.0.lock().unwrap(), [true, true]);
        assert_eq!(muted(&FakeMic(vec![true].into())), Some(true), "one device for both roles");
    }

    #[test]
    fn no_microphone() {
        let mic = FakeMic(Vec::new().into());
        assert_eq!(muted(&mic), None);
        let mut published = None;
        assert_eq!(toggle(&mic, |m| published = Some(m)), Err(NO_MIC.into()));
        assert_eq!(published, None);
    }

    /// A slow read gives a second press every chance to read the same state before the first one writes.
    struct SlowMic(FakeMic);

    impl MicAudio for SlowMic {
        fn mutes(&self) -> Vec<bool> {
            let mutes = self.0.mutes();
            thread::sleep(Duration::from_millis(20));
            mutes
        }

        fn set_mute(&self, muted: bool) -> Result<(), String> {
            self.0.set_mute(muted)
        }
    }

    #[test]
    fn overlapping_presses_both_toggle() {
        let mic = Arc::new(SlowMic(FakeMic(vec![false, false].into())));
        let published = Arc::new(Mutex::new(Vec::new()));
        let presses: Vec<_> = (0..2)
            .map(|_| {
                let (mic, published) = (mic.clone(), published.clone());
                thread::spawn(move || toggle(&*mic, |m| published.lock().unwrap().push(m)).unwrap())
            })
            .collect();
        let mut results: Vec<bool> = presses.into_iter().map(|p| p.join().unwrap()).collect();
        results.sort();
        assert_eq!(results, [false, true], "one press muted, the other unmuted");
        assert_eq!(*mic.0 .0.lock().unwrap(), [false, false]);
        assert_eq!(*published.lock().unwrap(), [true, false], "the live state ends on the last toggle");
    }
}
