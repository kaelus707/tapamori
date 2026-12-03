//! Per-user Windows autostart registration.

use std::{
    io,
    path::{Path, PathBuf},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
            RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
            REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_BINARY,
            RRF_RT_REG_SZ, REG_ROUTINE_FLAGS,
        },
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Run,
    Approved,
}

impl Key {
    fn path(self) -> PCWSTR {
        match self {
            Key::Run => w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            Key::Approved => {
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run")
            }
        }
    }
}

pub trait Registry {
    fn read_string(&self, key: Key) -> Option<String>;
    fn read_binary(&self, key: Key) -> Option<Vec<u8>>;
    fn write_string(&mut self, key: Key, value: &str) -> Result<(), String>;
    /// A missing key or value counts as deleted.
    fn delete(&mut self, key: Key) -> Result<(), String>;
}

pub fn run_value(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

pub fn matches(existing: &str, exe: &Path) -> bool {
    let existing = existing
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .unwrap_or(existing);
    exe.to_str()
        .is_some_and(|exe| existing.to_lowercase() == exe.to_lowercase())
}

/// Windows' startup-apps switch stores a disabled entry as an odd first byte.
pub fn approved(data: Option<&[u8]>) -> bool {
    data.and_then(|d| d.first()).is_none_or(|b| b % 2 == 0)
}

pub fn is_enabled_in(reg: &dyn Registry, exe: &Path) -> bool {
    reg.read_string(Key::Run)
        .is_some_and(|existing| matches(&existing, exe))
        && approved(reg.read_binary(Key::Approved).as_deref())
}

pub fn set_enabled_in(reg: &mut dyn Registry, exe: &Path, on: bool) -> Result<(), String> {
    if !on {
        return reg.delete(Key::Run);
    }
    if exe.to_str().is_none() {
        return Err("could not register autostart: the executable path is not valid Unicode".into());
    }
    reg.write_string(Key::Run, &run_value(exe))?;
    reg.delete(Key::Approved)
}

pub fn is_enabled(exe: &Path) -> bool {
    is_enabled_in(&WinRegistry::new("Tapamori"), exe)
}

pub fn set_enabled(exe: &Path, on: bool) -> Result<(), String> {
    set_enabled_in(&mut WinRegistry::new("Tapamori"), exe, on)
}

pub struct WinRegistry {
    /// Value name, NUL-terminated UTF-16.
    name: Vec<u16>,
}

impl WinRegistry {
    pub fn new(value_name: &str) -> Self {
        Self {
            name: value_name.encode_utf16().chain([0]).collect(),
        }
    }

    fn name(&self) -> PCWSTR {
        PCWSTR(self.name.as_ptr())
    }

    fn read_raw(&self, key: Key, flags: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
        let key = RegKey::open(key, KEY_QUERY_VALUE).ok()?;
        let flags = flags | RRF_NOEXPAND;
        let mut bytes = 0;
        unsafe { RegGetValueW(key.0, PCWSTR::null(), self.name(), flags, None, None, Some(&mut bytes)) }
            .ok()
            .ok()?;
        let mut buffer = vec![0u8; bytes as usize];
        unsafe {
            RegGetValueW(
                key.0,
                PCWSTR::null(),
                self.name(),
                flags,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;
        buffer.truncate(bytes as usize);
        Some(buffer)
    }
}

impl Registry for WinRegistry {
    fn read_string(&self, key: Key) -> Option<String> {
        let raw = self.read_raw(key, RRF_RT_REG_SZ)?;
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(units.strip_suffix(&[0])?).ok()
    }

    fn read_binary(&self, key: Key) -> Option<Vec<u8>> {
        self.read_raw(key, RRF_RT_REG_BINARY)
    }

    fn write_string(&mut self, key: Key, value: &str) -> Result<(), String> {
        let data: Vec<u8> = value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let key = RegKey::create(key).map_err(|status| registry_error("open or create", status))?;
        let status = unsafe { RegSetValueExW(key.0, self.name(), None, REG_SZ, Some(&data)) };
        if status != ERROR_SUCCESS {
            return Err(registry_error("write", status));
        }
        Ok(())
    }

    fn delete(&mut self, key: Key) -> Result<(), String> {
        let key = match RegKey::open(key, KEY_SET_VALUE) {
            Ok(key) => key,
            Err(ERROR_FILE_NOT_FOUND) => return Ok(()),
            Err(status) => return Err(registry_error("open", status)),
        };
        let status = unsafe { RegDeleteValueW(key.0, self.name()) };
        if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
            return Err(registry_error("delete", status));
        }
        Ok(())
    }
}

struct RegKey(HKEY);

impl RegKey {
    fn create(key: Key) -> Result<Self, WIN32_ERROR> {
        let mut handle = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key.path(),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut handle,
                None,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(Self(handle))
        } else {
            Err(status)
        }
    }

    fn open(key: Key, access: REG_SAM_FLAGS) -> Result<Self, WIN32_ERROR> {
        let mut handle = HKEY::default();
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key.path(), None, access, &mut handle) };
        if status == ERROR_SUCCESS {
            Ok(Self(handle))
        } else {
            Err(status)
        }
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn registry_error(action: &str, status: WIN32_ERROR) -> String {
    let error = io::Error::from_raw_os_error(status.0 as i32);
    format!("could not {action} the Tapamori autostart entry: {error}")
}

/// The per-user Startup folder, where the v0.1 README told users to put a shortcut.
pub fn startup_folder() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|appdata| PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
}

/// File names in `dir` that contain "tapamori", ignoring case, sorted.
pub fn legacy_startup_entries(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.to_lowercase().contains("tapamori"))
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashMap;

    #[derive(Default)]
    struct FakeRegistry {
        strings: HashMap<Key, String>,
        binaries: HashMap<Key, Vec<u8>>,
        fail_delete: Option<Key>,
    }

    impl Registry for FakeRegistry {
        fn read_string(&self, key: Key) -> Option<String> {
            self.strings.get(&key).cloned()
        }
        fn read_binary(&self, key: Key) -> Option<Vec<u8>> {
            self.binaries.get(&key).cloned()
        }
        fn write_string(&mut self, key: Key, value: &str) -> Result<(), String> {
            self.strings.insert(key, value.into());
            Ok(())
        }
        fn delete(&mut self, key: Key) -> Result<(), String> {
            if self.fail_delete == Some(key) {
                return Err("could not delete the Tapamori autostart entry: fake".into());
            }
            self.strings.remove(&key);
            self.binaries.remove(&key);
            Ok(())
        }
    }

    const EXE: &str = r"C:\Tools\tapamori.exe";

    fn fake(run: Option<&str>, approved: Option<&[u8]>) -> FakeRegistry {
        let mut reg = FakeRegistry::default();
        if let Some(run) = run {
            reg.strings.insert(Key::Run, run.into());
        }
        if let Some(a) = approved {
            reg.binaries.insert(Key::Approved, a.to_vec());
        }
        reg
    }

    #[test]
    fn approved_reads_first_byte() {
        for data in [None, Some(&[][..]), Some(&[0x00][..]), Some(&[0x02, 9][..]), Some(&[0x06][..])] {
            assert!(approved(data), "{data:?}");
        }
        for data in [&[0x01][..], &[0x03, 9][..], &[0x07][..]] {
            assert!(!approved(Some(data)), "{data:?}");
        }
    }

    #[test]
    fn checked_needs_run_and_approval() {
        let exe = Path::new(EXE);
        let mine = run_value(exe);
        assert!(is_enabled_in(&fake(Some(&mine), None), exe));
        assert!(is_enabled_in(&fake(Some(&mine), Some(&[0x02])), exe));
        assert!(!is_enabled_in(&fake(Some(&mine), Some(&[0x03])), exe));
        assert!(!is_enabled_in(&fake(Some(r#""C:\Old\tapamori.exe""#), Some(&[0x02])), exe));
    }

    #[test]
    fn enabling_writes_run_and_clears_disapproval() {
        let exe = Path::new(EXE);
        let mut reg = fake(None, Some(&[0x03]));
        set_enabled_in(&mut reg, exe, true).unwrap();
        assert_eq!(reg.strings.get(&Key::Run), Some(&run_value(exe)));
        assert!(!reg.binaries.contains_key(&Key::Approved));
        assert!(is_enabled_in(&reg, exe));
    }

    #[test]
    fn disabling_deletes_only_run() {
        let exe = Path::new(EXE);
        let mut reg = fake(Some(&run_value(exe)), Some(&[0x02]));
        set_enabled_in(&mut reg, exe, false).unwrap();
        assert!(!reg.strings.contains_key(&Key::Run));
        assert_eq!(reg.binaries.get(&Key::Approved), Some(&vec![0x02]));
    }

    #[test]
    fn enabling_reports_failed_approval_delete() {
        let mut reg = fake(None, Some(&[0x03]));
        reg.fail_delete = Some(Key::Approved);
        let err = set_enabled_in(&mut reg, Path::new(EXE), true).unwrap_err();
        assert!(err.contains("autostart entry"), "{err}");
    }

    #[test]
    #[ignore = "writes a throwaway HKCU value; run by hand"]
    fn real_registry_round_trip_on_throwaway_value() {
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = WinRegistry::new(&self.0).delete(Key::Run);
            }
        }
        let name = format!("TapamoriTest-{:016x}", rand::random::<u64>());
        let _cleanup = Cleanup(name.clone());
        let mut reg = WinRegistry::new(&name);
        reg.write_string(Key::Run, r#""C:\Tools\x.exe""#).unwrap();
        assert_eq!(reg.read_string(Key::Run).as_deref(), Some(r#""C:\Tools\x.exe""#));
        reg.delete(Key::Run).unwrap();
        assert_eq!(reg.read_string(Key::Run), None);
        reg.delete(Key::Approved).unwrap();
    }

    #[test]
    fn run_value_quotes_path() {
        assert_eq!(
            run_value(Path::new(r"C:\Tools\Tapa mori\tapamori.exe")),
            r#""C:\Tools\Tapa mori\tapamori.exe""#
        );
    }

    #[test]
    fn run_value_matches_only_same_exe() {
        let exe = Path::new(r"C:\Tools\tapamori.exe");
        assert!(matches(r#""c:\tools\tapamori.exe""#, exe));
        assert!(matches(r"c:\tools\tapamori.exe", exe));
        assert!(!matches(r#""C:\Old\tapamori.exe""#, exe));
        assert!(!matches(r#""C:\Tools\tapamori.exe" --other"#, exe));
        let unicode_exe = Path::new("C:\\\u{00d6}ffentlich\\tapamori.exe");
        assert!(matches("c:\\\u{00f6}ffentlich\\tapamori.exe", unicode_exe));
    }

    #[test]
    fn legacy_startup_entries_find_tapamori_files_only() {
        let dir = std::env::temp_dir().join(format!("tapamori-startup-{}", rand::random::<u64>()));
        assert!(legacy_startup_entries(&dir).is_empty());
        std::fs::create_dir(&dir).unwrap();
        for name in ["TAPAMORI.lnk", "my tapamori v0.1.lnk", "Other.lnk", "desktop.ini"] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        assert_eq!(
            legacy_startup_entries(&dir),
            ["TAPAMORI.lnk", "my tapamori v0.1.lnk"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
