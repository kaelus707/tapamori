//! Log file: `HH:MM:SS <text>` lines in local time, flushed per line.
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use windows::Win32::System::SystemInformation::GetLocalTime;

static LOG: OnceLock<Mutex<Option<(File, PathBuf)>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<(File, PathBuf)>> {
    LOG.get_or_init(|| Mutex::new(None))
}

/// Truncates or creates the file. Errors are ignored: `logln!` then writes nowhere.
pub fn init(path: &Path) {
    *slot().lock().unwrap_or_else(|e| e.into_inner()) =
        File::create(path).ok().map(|f| (f, path.to_path_buf()));
}

#[allow(dead_code)]
pub fn path() -> Option<PathBuf> {
    slot().lock().ok()?.as_ref().map(|(_, p)| p.clone())
}

pub fn write_line(text: &str) {
    let t = unsafe { GetLocalTime() };
    if let Some((file, _)) = slot().lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = writeln!(file, "{:02}:{:02}:{:02} {text}", t.wHour, t.wMinute, t.wSecond);
        let _ = file.flush();
    }
}

#[macro_export]
macro_rules! logln {
    ($($arg:tt)*) => { $crate::log::write_line(&format!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    #[test]
    fn log_lines_have_time_prefix() {
        let path = std::env::temp_dir().join(format!("tapamori-log-test-{}.log", std::process::id()));
        super::init(&path);
        crate::logln!("[press] {}", "Mute");
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let b = text.as_bytes();
        assert_eq!(b.len(), 9 + "[press] Mute\n".len(), "{text:?}");
        assert!(b[..8].iter().enumerate().all(|(i, c)| if i % 3 == 2 { *c == b':' } else { c.is_ascii_digit() }));
        assert_eq!(&text[8..], " [press] Mute\n");
    }
}
