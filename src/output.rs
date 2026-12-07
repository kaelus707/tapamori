//! Audio output switch: makes a named playback device the Windows default for every role.

use crate::audio::with_com;
#[cfg(test)]
use std::sync::Mutex;
use windows::core::{GUID, HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    eCommunications, eConsole, eMultimedia, eRender, ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};

pub const SWITCH_FAILED: &str = "Windows did not switch the audio output";

pub trait OutputSwitch: Send + Sync {
    /// The friendly names of the active playback devices.
    fn outputs(&self) -> Result<Vec<String>, String>;
    /// The friendly name of the default (multimedia) playback device.
    fn current(&self) -> Option<String>;
    /// Makes the device with this exact friendly name the default for every role.
    fn set(&self, name: &str) -> Result<(), String>;
}

/// The name in `names` that equals `wanted`, ignoring case.
pub fn find<'a>(names: &'a [String], wanted: &str) -> Option<&'a String> {
    names.iter().find(|name| name.to_lowercase() == wanted.to_lowercase())
}

/// Switches to the device called `wanted`; returns its real name.
pub fn switch(out: &dyn OutputSwitch, wanted: &str) -> Result<String, String> {
    let names = out.outputs()?;
    let name = find(&names, wanted).ok_or_else(|| format!("No audio output named {wanted}"))?;
    out.set(name)?;
    Ok(name.clone())
}

/// Undocumented Windows interface behind the Sound settings; only `SetDefaultEndpoint` is called.
/// The other methods stand in for their vtable slots, so the order must stay.
#[allow(dead_code, non_snake_case)]
mod policy {
    use std::ffi::c_void;
    use windows::core::{HRESULT, PCWSTR};
    use windows::Win32::Media::Audio::ERole;

    #[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: windows::core::IUnknown {
        unsafe fn GetMixFormat(&self, name: PCWSTR, format: *mut c_void) -> HRESULT;
        unsafe fn GetDeviceFormat(&self, name: PCWSTR, default: i32, format: *mut c_void) -> HRESULT;
        unsafe fn ResetDeviceFormat(&self, name: PCWSTR) -> HRESULT;
        unsafe fn SetDeviceFormat(&self, name: PCWSTR, endpoint: *mut c_void, mix: *mut c_void) -> HRESULT;
        unsafe fn GetProcessingPeriod(&self, name: PCWSTR, default: i32, default_period: *mut c_void, min_period: *mut c_void) -> HRESULT;
        unsafe fn SetProcessingPeriod(&self, name: PCWSTR, period: *mut c_void) -> HRESULT;
        unsafe fn GetShareMode(&self, name: PCWSTR, mode: *mut c_void) -> HRESULT;
        unsafe fn SetShareMode(&self, name: PCWSTR, mode: *mut c_void) -> HRESULT;
        unsafe fn GetPropertyValue(&self, name: PCWSTR, fx: i32, key: *const c_void, value: *mut c_void) -> HRESULT;
        unsafe fn SetPropertyValue(&self, name: PCWSTR, fx: i32, key: *const c_void, value: *mut c_void) -> HRESULT;
        pub unsafe fn SetDefaultEndpoint(&self, name: PCWSTR, role: ERole) -> HRESULT;
        unsafe fn SetEndpointVisibility(&self, name: PCWSTR, visible: i32) -> HRESULT;
    }
}

pub struct WasapiOutput;

fn text(device: &IMMDevice, id: bool) -> Option<String> {
    if id {
        let raw = unsafe { device.GetId() }.ok()?;
        let text = unsafe { raw.to_string() }.ok();
        unsafe { CoTaskMemFree(Some(raw.0 as *const _)) };
        return text;
    }
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    let value = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }.ok()?;
    let raw = unsafe { PropVariantToStringAlloc(&value) }.ok()?;
    let text = unsafe { raw.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(raw.0 as *const _)) };
    text
}

/// (id, friendly name) of each active playback device; COM must be initialized.
fn devices() -> Result<Vec<(String, String)>, String> {
    let list = |e: windows::core::Error| format!("could not list the audio outputs: {e}");
    let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(list)?;
    let all = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }.map_err(list)?;
    let count = unsafe { all.GetCount() }.map_err(list)?;
    Ok((0..count)
        .filter_map(|i| unsafe { all.Item(i) }.ok())
        .filter_map(|device| Some((text(&device, true)?, text(&device, false)?)))
        .collect())
}

impl OutputSwitch for WasapiOutput {
    fn outputs(&self) -> Result<Vec<String>, String> {
        with_com(|| Ok(devices()?.into_iter().map(|(_, name)| name).collect()))
    }

    fn current(&self) -> Option<String> {
        with_com(|| {
            let enumerator: IMMDeviceEnumerator =
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| e.to_string())?;
            let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }.map_err(|e| e.to_string())?;
            text(&device, false).ok_or_else(|| "no name".to_string())
        })
        .ok()
    }

    fn set(&self, name: &str) -> Result<(), String> {
        with_com(|| {
            let (id, _) = devices()?
                .into_iter()
                .find(|(_, n)| n == name)
                .ok_or_else(|| format!("No audio output named {name}"))?;
            let clsid = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
            let policy: policy::IPolicyConfig = unsafe { CoCreateInstance(&clsid, None, CLSCTX_ALL) }.map_err(|_| SWITCH_FAILED.to_string())?;
            let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
            [eConsole, eMultimedia, eCommunications]
                .into_iter()
                .try_for_each(|role: ERole| {
                    let result: HRESULT = unsafe { policy.SetDefaultEndpoint(PCWSTR(wide.as_ptr()), role) };
                    result.ok().map_err(|_| SWITCH_FAILED.to_string())
                })
        })
    }
}

/// The active devices and the default one; `set` records the names it was called with and moves the default.
#[cfg(test)]
pub struct FakeOutput {
    pub outputs: Vec<String>,
    pub current: Mutex<Option<String>>,
    pub sets: Mutex<Vec<String>>,
}

#[cfg(test)]
impl FakeOutput {
    pub fn new(outputs: &[&str]) -> Self {
        FakeOutput { outputs: outputs.iter().map(|s| s.to_string()).collect(), current: Mutex::new(None), sets: Mutex::new(Vec::new()) }
    }
}

#[cfg(test)]
impl OutputSwitch for FakeOutput {
    fn outputs(&self) -> Result<Vec<String>, String> {
        Ok(self.outputs.clone())
    }

    fn current(&self) -> Option<String> {
        self.current.lock().unwrap().clone()
    }

    fn set(&self, name: &str) -> Result<(), String> {
        self.sets.lock().unwrap().push(name.to_owned());
        *self.current.lock().unwrap() = Some(name.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_matches_case_insensitive_exact() {
        let names = vec!["Speakers (Realtek)".to_string()];
        assert_eq!(find(&names, "speakers (realtek)"), Some(&names[0]));
        assert_eq!(find(&names, "Speakers"), None);
    }
}
