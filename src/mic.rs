//! Microphone mute: the Windows mute of the default capture device, so it silences every app at once.

use crate::audio::with_com;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

pub const NO_MIC: &str = "No microphone found";

pub trait MicAudio: Send + Sync {
    /// Whether the default microphone is muted; `None` without one.
    fn mic_muted(&self) -> Option<bool>;
    /// Flips the mute and returns the new state.
    fn toggle_mic(&self) -> Result<bool, String>;
}

pub struct WasapiMic;

fn endpoint() -> Option<IAudioEndpointVolume> {
    let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }.ok()?;
    unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }.ok()
}

impl MicAudio for WasapiMic {
    fn mic_muted(&self) -> Option<bool> {
        with_com(|| Ok::<_, String>(endpoint().and_then(|e| unsafe { e.GetMute() }.ok()).map(|m| m.as_bool())))
            .ok()
            .flatten()
    }

    fn toggle_mic(&self) -> Result<bool, String> {
        with_com(|| {
            let volume = endpoint().ok_or(NO_MIC)?;
            let next = !unsafe { volume.GetMute() }.map_err(|_| NO_MIC)?.as_bool();
            unsafe { volume.SetMute(next, std::ptr::null()) }.map_err(|e| format!("could not set the microphone mute: {e}"))?;
            Ok(next)
        })
    }
}

#[cfg(test)]
pub struct FakeMic(pub std::sync::Mutex<Option<bool>>);

#[cfg(test)]
impl MicAudio for FakeMic {
    fn mic_muted(&self) -> Option<bool> {
        *self.0.lock().unwrap()
    }

    fn toggle_mic(&self) -> Result<bool, String> {
        let mut muted = self.0.lock().unwrap();
        let next = !muted.ok_or(NO_MIC)?;
        *muted = Some(next);
        Ok(next)
    }
}
