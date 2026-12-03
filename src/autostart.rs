//! Per-user Windows autostart registration.

use std::{
    io,
    mem::size_of,
    path::{Path, PathBuf},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
            RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
            REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_SZ,
        },
    },
};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("Tapamori");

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

pub fn is_enabled(exe: &Path) -> bool {
    RunKey::open(KEY_QUERY_VALUE)
        .ok()
        .and_then(|key| key.read_value())
        .is_some_and(|existing| matches(&existing, exe))
}

pub fn set_enabled(exe: &Path, on: bool) -> Result<(), String> {
    if on {
        if exe.to_str().is_none() {
            return Err(
                "could not register autostart: the executable path is not valid Unicode".into(),
            );
        }
        let value: Vec<u8> = run_value(exe)
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let key = RunKey::create().map_err(|status| registry_error("open or create", status))?;
        let status = unsafe { RegSetValueExW(key.0, VALUE_NAME, None, REG_SZ, Some(&value)) };
        if status != ERROR_SUCCESS {
            return Err(registry_error("write", status));
        }
    } else {
        let key = match RunKey::open(KEY_SET_VALUE) {
            Ok(key) => key,
            Err(ERROR_FILE_NOT_FOUND) => return Ok(()),
            Err(status) => return Err(registry_error("open", status)),
        };
        let status = unsafe { RegDeleteValueW(key.0, VALUE_NAME) };
        if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
            return Err(registry_error("delete", status));
        }
    }
    Ok(())
}

struct RunKey(HKEY);

impl RunKey {
    fn create() -> Result<Self, WIN32_ERROR> {
        let mut key = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(Self(key))
        } else {
            Err(status)
        }
    }

    fn open(access: REG_SAM_FLAGS) -> Result<Self, WIN32_ERROR> {
        let mut key = HKEY::default();
        let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, access, &mut key) };
        if status == ERROR_SUCCESS {
            Ok(Self(key))
        } else {
            Err(status)
        }
    }

    fn read_value(&self) -> Option<String> {
        let flags = RRF_RT_REG_SZ | RRF_NOEXPAND;
        let mut bytes = 0;
        unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                VALUE_NAME,
                flags,
                None,
                None,
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;

        let mut buffer = vec![0u16; (bytes as usize).div_ceil(size_of::<u16>())];
        unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                VALUE_NAME,
                flags,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;
        let units = buffer.get(..bytes as usize / size_of::<u16>())?;
        String::from_utf16(units.strip_suffix(&[0])?).ok()
    }
}

impl Drop for RunKey {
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
