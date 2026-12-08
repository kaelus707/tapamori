//! Volume mixer: every app with a Windows audio session, grouped per app, with its volume and mute.

use crate::audio::{
    app_target, each_audio_session_with_system, exe_file_name, image_path, package_family, shown_char, volume_percent,
    with_com,
};
use crate::discord::discord_muted;
use std::{ptr, sync::Arc};
#[cfg(test)]
use std::{collections::HashMap, sync::Mutex};
use windows::{
    core::{Interface, Result as WindowsResult, HSTRING},
    Win32::{
        Media::Audio::{IAudioSessionControl2, ISimpleAudioVolume},
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::Com::CoTaskMemFree,
        UI::Shell::SHLoadIndirectString,
    },
};

pub const MIXER_APP_GONE: &str = "That app has no audio session any more";
pub const MAX_APPS: usize = 32;
const SYSTEM_KEY: &str = "system-sounds";

#[derive(Debug, Clone, PartialEq)]
pub struct MixerApp {
    pub target: u64,
    pub name: String,
    pub volume: u8,
    pub muted: bool,
    /// The 16-hex rev of the app's icon PNG.
    pub icon: Option<String>,
    pub system: bool,
}

/// An app's icon as PNG.
pub struct AppIcon {
    pub rev: String,
    pub bytes: Vec<u8>,
}

pub trait MixerAudio: Send + Sync {
    /// Every app with an audio session, sorted, system sounds last; `None` when Windows could not be read.
    fn read(&self) -> Option<Vec<MixerApp>>;
    fn set_volume(&self, target: u64, level: u8) -> Result<(), String>;
    /// Mutes every session of the app, or unmutes them all when all are muted, and returns the new state.
    fn toggle_mute(&self, target: u64) -> Result<bool, String>;
    fn icon(&self, rev: &str) -> Option<Arc<AppIcon>>;
}

/// One audio session as read from Windows, before grouping.
pub struct SessionRow {
    pub key: String,
    pub name: String,
    pub volume: u8,
    pub muted: bool,
    pub icon: Option<String>,
    pub system: bool,
}

/// One app per key: the loudest session's volume, muted only when every session is; sorted by name,
/// system sounds last, at most `MAX_APPS` (system sounds kept).
pub fn group(mut rows: Vec<SessionRow>) -> Vec<MixerApp> {
    // Windows lists sessions in no fixed order; sorting first keeps the chosen name and icon stable.
    rows.sort_by(|a, b| (&a.key, &a.name, &a.icon).cmp(&(&b.key, &b.name, &b.icon)));
    let mut apps: Vec<MixerApp> = Vec::new();
    let mut last_key: Option<String> = None;
    for row in rows {
        if last_key.as_deref() == Some(row.key.as_str()) {
            let app = apps.last_mut().expect("a group per key");
            app.volume = app.volume.max(row.volume);
            app.muted &= row.muted;
            if app.name.is_empty() {
                app.name = row.name;
            }
            app.icon = app.icon.take().or(row.icon);
            continue;
        }
        apps.push(MixerApp {
            target: app_target(&row.key),
            name: row.name,
            volume: row.volume,
            muted: row.muted,
            icon: row.icon,
            system: row.system,
        });
        last_key = Some(row.key);
    }
    apps.sort_by(|a, b| (a.system, a.name.to_lowercase(), a.target).cmp(&(b.system, b.name.to_lowercase(), b.target)));
    if apps.len() > MAX_APPS {
        let system = apps.pop_if(|a| a.system);
        apps.truncate(MAX_APPS - usize::from(system.is_some()));
        apps.extend(system);
    }
    apps
}

/// The package family of a packaged app, else the lower-cased exe name.
pub fn app_key(exe: &str, family: Option<&str>) -> String {
    family.map_or_else(|| exe.to_lowercase(), str::to_owned)
}

/// Trimmed, without control characters, at most 64 characters; `None` when nothing is left.
pub fn clean_name(raw: &str) -> Option<String> {
    let kept: String = raw.chars().filter(|&ch| shown_char(ch)).collect();
    let name: String = kept.trim().chars().take(64).collect();
    let name = name.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The session's display name, else the exe's description, else the exe name without `.exe`.
pub fn pick_name(display: Option<&str>, description: Option<&str>, exe: &str) -> String {
    let stem = exe
        .len()
        .checked_sub(4)
        .filter(|&i| exe.get(i..).is_some_and(|ext| ext.eq_ignore_ascii_case(".exe")))
        .map_or(exe, |i| &exe[..i]);
    display
        .and_then(clean_name)
        .or_else(|| description.and_then(clean_name))
        .or_else(|| clean_name(stem))
        .unwrap_or_default()
}

#[derive(Default)]
pub struct WasapiMixer;

impl MixerAudio for WasapiMixer {
    fn read(&self) -> Option<Vec<MixerApp>> {
        with_com(|| rows().map_err(|e| e.to_string())).ok().map(group)
    }

    fn set_volume(&self, target: u64, level: u8) -> Result<(), String> {
        let level = f32::from(level.min(100)) / 100.0;
        each_write(target, |_, volume| unsafe { volume.SetMasterVolume(level, ptr::null()) })
    }

    fn toggle_mute(&self, target: u64) -> Result<bool, String> {
        let mut next = false;
        each_write(target, |all_muted, volume| {
            next = !all_muted;
            unsafe { volume.SetMute(next, ptr::null()) }
        })?;
        Ok(next)
    }

    // shortcut: no icons until the icon task fills `icon` and this cache.
    fn icon(&self, _rev: &str) -> Option<Arc<AppIcon>> {
        None
    }
}

/// Runs `write` on every session of the app with whether all of them are muted; every session gets its write
/// even after one fails, and the first failure is returned.
fn each_write(target: u64, mut write: impl FnMut(bool, &ISimpleAudioVolume) -> WindowsResult<()>) -> Result<(), String> {
    with_com(|| {
        let found = sessions_of(target).map_err(|e| format!("Could not read the app's audio: {e}"))?;
        let muted: Vec<bool> = found.iter().map(|(muted, _)| *muted).collect();
        let all_muted = discord_muted(&muted).ok_or(MIXER_APP_GONE)?;
        let mut failed = None;
        for (_, volume) in &found {
            if let Err(e) = write(all_muted, volume) {
                failed.get_or_insert(format!("Could not set the app's audio: {e}"));
            }
        }
        failed.map_or(Ok(()), Err)
    })
}

/// The app's sessions on every active render device, with their mute.
fn sessions_of(target: u64) -> WindowsResult<Vec<(bool, ISimpleAudioVolume)>> {
    let mut found = Vec::new();
    each_audio_session_with_system(|control, system| {
        if session_app(&control, system).is_none_or(|(key, _)| app_target(&key) != target) {
            return;
        }
        let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { return };
        if let Ok(muted) = unsafe { volume.GetMute() } {
            found.push((muted.as_bool(), volume));
        }
    })?;
    Ok(found)
}

/// Every session as a row; a session whose process cannot be resolved (Tapamori's own too) is skipped.
fn rows() -> WindowsResult<Vec<SessionRow>> {
    let mut rows = Vec::new();
    each_audio_session_with_system(|control, system| {
        let Some((key, path)) = session_app(&control, system) else { return };
        let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { return };
        let (Ok(level), Ok(muted)) = (unsafe { volume.GetMasterVolume() }, unsafe { volume.GetMute() }) else { return };
        let name = match &path {
            None => "System sounds".to_owned(),
            Some(path) => pick_name(
                display_name(&control).as_deref(),
                file_description(path).as_deref(),
                &exe_file_name(path).unwrap_or_default(),
            ),
        };
        rows.push(SessionRow { key, name, volume: volume_percent(level), muted: muted.as_bool(), icon: None, system });
    })?;
    Ok(rows)
}

/// The session's app key and, for an app, its exe path; `None` when the process cannot be resolved.
fn session_app(control: &IAudioSessionControl2, system: bool) -> Option<(String, Option<String>)> {
    if system {
        return Some((SYSTEM_KEY.to_owned(), None));
    }
    let pid = unsafe { control.GetProcessId() }.ok()?;
    let path = image_path(pid)?;
    let key = app_key(&exe_file_name(&path)?, package_family(pid).as_deref());
    Some((key, Some(path)))
}

/// Whether an indirect name is safe to resolve: a DLL under the Windows folder or a package resource. Any app can
/// set its display name, and a UNC path (or a drive mapped to a share) would make Tapamori load a remote DLL and
/// leak NTLM credentials; any other DLL name falls back to the exe's description.
fn resolvable_indirect(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('@') else { return false };
    if let Some(package) = rest.strip_prefix('{') {
        let end = if package.contains('?') { '?' } else { '}' };
        let name = package.split(end).next().unwrap_or_default();
        let name_ok = name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        return !name.is_empty() && name_ok && package.contains('}');
    }
    let lower = rest.to_ascii_lowercase();
    lower.starts_with("%systemroot%\\") || lower.starts_with("%windir%\\")
}

/// The session's display name, with a safe indirect `@dll,-id` string resolved; other indirect strings give `None`.
fn display_name(control: &IAudioSessionControl2) -> Option<String> {
    let raw = unsafe { control.GetDisplayName() }.ok()?;
    if raw.is_null() {
        return None;
    }
    let text = unsafe { raw.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(raw.0 as *const _)) };
    let text = text?;
    if !text.starts_with('@') {
        return Some(text);
    }
    if !resolvable_indirect(&text) {
        return None;
    }
    let mut buf = [0u16; 512];
    unsafe { SHLoadIndirectString(&HSTRING::from(text), &mut buf, None) }.ok()?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16(&buf[..len]).ok()
}

/// The exe's version-info `FileDescription`, in its first listed language.
fn file_description(path: &str) -> Option<String> {
    let path = HSTRING::from(path);
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    if size == 0 {
        return None;
    }
    // u16 elements keep the block aligned for the UTF-16 values read out of it.
    let mut data = vec![0u16; (size as usize).div_ceil(2)];
    unsafe { GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()) }.ok()?;
    let value = |sub: &str| {
        let (mut ptr, mut len) = (ptr::null_mut(), 0u32);
        let found = unsafe { VerQueryValueW(data.as_ptr().cast(), &HSTRING::from(sub), &mut ptr, &mut len) }.as_bool();
        (found && !ptr.is_null() && len > 0).then_some((ptr.cast::<u16>().cast_const(), len as usize))
    };
    let (translation, bytes) = value("\\VarFileInfo\\Translation")?;
    if bytes < 4 {
        return None;
    }
    let (lang, codepage) = unsafe { (*translation, *translation.add(1)) };
    let (text, chars) = value(&format!("\\StringFileInfo\\{lang:04x}{codepage:04x}\\FileDescription"))?;
    // `chars` counts UTF-16 units and may include the nul, which `clean_name` drops.
    String::from_utf16(unsafe { std::slice::from_raw_parts(text, chars) }).ok()
}

#[cfg(test)]
#[derive(Default)]
pub struct FakeMixer {
    pub apps: Mutex<Option<Vec<MixerApp>>>,
    pub calls: Mutex<Vec<String>>,
    pub icons: Mutex<HashMap<String, Arc<AppIcon>>>,
    pub fail: Mutex<Option<String>>,
}

#[cfg(test)]
impl FakeMixer {
    /// Records the call, then runs `f` on the app, or gives the set failure or `MIXER_APP_GONE`.
    fn with_app<T>(&self, call: String, target: u64, f: impl FnOnce(&mut MixerApp) -> T) -> Result<T, String> {
        self.calls.lock().unwrap().push(call);
        if let Some(e) = self.fail.lock().unwrap().clone() {
            return Err(e);
        }
        let mut apps = self.apps.lock().unwrap();
        let app = apps.iter_mut().flatten().find(|a| a.target == target).ok_or(MIXER_APP_GONE)?;
        Ok(f(app))
    }
}

#[cfg(test)]
impl MixerAudio for FakeMixer {
    fn read(&self) -> Option<Vec<MixerApp>> {
        self.apps.lock().unwrap().clone()
    }

    fn set_volume(&self, target: u64, level: u8) -> Result<(), String> {
        self.with_app(format!("volume {target:016x} {level}"), target, |app| app.volume = level)
    }

    fn toggle_mute(&self, target: u64) -> Result<bool, String> {
        self.with_app(format!("mute {target:016x}"), target, |app| {
            app.muted = !app.muted;
            app.muted
        })
    }

    fn icon(&self, rev: &str) -> Option<Arc<AppIcon>> {
        self.icons.lock().unwrap().get(rev).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, name: &str, volume: u8, muted: bool) -> SessionRow {
        SessionRow { key: key.into(), name: name.into(), volume, muted, icon: None, system: false }
    }

    fn system_row() -> SessionRow {
        SessionRow { system: true, ..row("system-sounds", "System sounds", 50, false) }
    }

    #[test]
    fn group_merges_by_key() {
        let apps = group(vec![row("chrome.exe", "Google Chrome", 40, true), row("chrome.exe", "Google Chrome", 70, false)]);
        assert_eq!(
            apps,
            vec![MixerApp {
                target: app_target("chrome.exe"),
                name: "Google Chrome".into(),
                volume: 70,
                muted: false,
                icon: None,
                system: false
            }]
        );
    }

    #[test]
    fn group_muted_only_if_all() {
        let apps = group(vec![row("a.exe", "A", 40, true), row("a.exe", "A", 70, true)]);
        assert!(apps[0].muted);
    }

    #[test]
    fn group_takes_name_and_icon_from_a_row_that_has_them() {
        let mut with_icon = row("a.exe", "", 10, false);
        with_icon.icon = Some("00112233aabbccdd".into());
        let apps = group(vec![with_icon, row("a.exe", "Alpha", 10, false)]);
        assert_eq!(apps[0].name, "Alpha");
        assert_eq!(apps[0].icon.as_deref(), Some("00112233aabbccdd"));
    }

    #[test]
    fn group_sorts_by_name_system_last() {
        let apps = group(vec![
            row("zoom.exe", "zoom", 1, false),
            row("discord.exe", "Discord", 1, false),
            system_row(),
            row("spotify.exe", "spotify", 1, false),
        ]);
        let names: Vec<_> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Discord", "spotify", "zoom", "System sounds"]);
        assert!(apps[3].system && !apps[0].system);
    }

    #[test]
    fn group_is_deterministic() {
        let rows = || {
            vec![
                row("b.exe", "Same", 1, false),
                row("a.exe", "Same", 2, false),
                row("c.exe", "Two names", 3, false),
                row("c.exe", "Other name", 4, true),
                system_row(),
            ]
        };
        let mut reversed = rows();
        reversed.reverse();
        assert_eq!(group(rows()), group(reversed));
    }

    #[test]
    fn group_caps_at_32() {
        let mut rows: Vec<_> = (0..40).map(|i| row(&format!("app{i:02}.exe"), &format!("App {i:02}"), 1, false)).collect();
        rows.insert(3, system_row());
        let apps = group(rows);
        assert_eq!(apps.len(), MAX_APPS);
        assert!(apps[MAX_APPS - 1].system);
        assert_eq!(apps[MAX_APPS - 2].name, "App 30");
    }

    #[test]
    fn app_key_prefers_family() {
        let family = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0";
        assert_eq!(app_key("Spotify.exe", Some(family)), family);
        assert_eq!(app_key("Spotify.EXE", None), "spotify.exe");
    }

    #[test]
    fn clean_name_strips_and_caps() {
        assert_eq!(clean_name("  Spo\u{7}tify \n").as_deref(), Some("Spotify"));
        assert_eq!(clean_name(&"a".repeat(300)).map(|n| n.chars().count()), Some(64));
        assert_eq!(clean_name(&"é".repeat(300)).map(|n| n.chars().count()), Some(64));
        assert_eq!(clean_name("   "), None);
        assert_eq!(clean_name("a\u{202E}b").as_deref(), Some("ab"), "no bidi spoofing");
        assert_eq!(clean_name("\u{2066}exe.yfitopS\u{2069}").as_deref(), Some("exe.yfitopS"));
    }

    #[test]
    fn only_system_and_package_indirect_names_are_resolved() {
        for ok in [
            "@%SystemRoot%\\System32\\AudioSrv.Dll,-202",
            "@%windir%\\system32\\x.dll,-1",
            "@%WINDIR%\\System32\\x.dll,-1",
            "@{Microsoft.Foo_8wekyb3d8bbwe?ms-resource://x}",
            "@{Microsoft.Foo_1.0.0.0_x64__8wekyb3d8bbwe?ms-resource://x}",
        ] {
            assert!(resolvable_indirect(ok), "{ok}");
        }
        for bad in [
            "@\\\\host\\share\\x.dll,-1",
            "@//host/x.dll,-1",
            "@\\\\?\\UNC\\h\\s\\x.dll,-1",
            "@\\\\.\\C:\\x.dll,-1",
            "@relative.dll,-1",
            "@C:x.dll,-1",
            "@C:\\Program Files\\A\\a.dll,-1",
            "@C:/x.dll,-1",
            "@%windir%x.dll,-1",
            "@{\\\\host\\share?ms-resource://x}",
            "@{a:b?x}",
            "@{}",
            "@{abc",
            "@",
            "Spotify",
        ] {
            assert!(!resolvable_indirect(bad), "{bad}");
        }
    }

    #[test]
    fn pick_name_order() {
        assert_eq!(pick_name(Some(""), Some("Google Chrome"), "chrome.exe"), "Google Chrome");
        assert_eq!(pick_name(None, None, "obs64.EXE"), "obs64");
        assert_eq!(pick_name(Some("Teams"), Some("x"), "t.exe"), "Teams");
        assert_eq!(pick_name(None, Some(" \u{1} "), "noext"), "noext");
    }

    #[test]
    fn fake_sets_toggles_and_reports_a_gone_app() {
        let app = group(vec![row("a.exe", "A", 40, false)]).remove(0);
        let target = app.target;
        let fake = FakeMixer { apps: Some(vec![app]).into(), ..Default::default() };
        assert_eq!(fake.set_volume(target, 70), Ok(()));
        assert_eq!(fake.toggle_mute(target), Ok(true));
        let read = fake.read().unwrap();
        assert_eq!((read[0].volume, read[0].muted), (70, true));
        assert_eq!(fake.toggle_mute(target + 1), Err(MIXER_APP_GONE.into()));
        *fake.fail.lock().unwrap() = Some("boom".into());
        assert_eq!(fake.set_volume(target, 1), Err("boom".into()));
        assert_eq!(fake.calls.lock().unwrap().len(), 4);
        assert!(fake.icon("00").is_none());
        let icon = Arc::new(AppIcon { rev: "00".into(), bytes: vec![1] });
        fake.icons.lock().unwrap().insert("00".into(), icon);
        assert_eq!(fake.icon("00").map(|i| (i.rev.clone(), i.bytes.clone())), Some(("00".into(), vec![1])));
    }

    /// Lists the mixer's apps without changing them (run by hand).
    #[test]
    #[ignore]
    fn real_mixer_probe() {
        println!("{:#?}", WasapiMixer::default().read());
    }
}
