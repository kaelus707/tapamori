//! Log file: `HH:MM:SS <text>` lines in local time, flushed per line.
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use windows::Win32::System::SystemInformation::GetLocalTime;

const LIMIT: u64 = 1_048_576;
const FULL: &str = "log size limit reached; restart Tapamori to clear it";

struct Sink {
    file: File,
    path: PathBuf,
    written: u64,
}

static LOG: OnceLock<Mutex<Option<Sink>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Sink>> {
    LOG.get_or_init(|| Mutex::new(None))
}

/// Truncates or creates the file. Errors are ignored: `logln!` then writes nowhere.
pub fn init(path: &Path) {
    *slot().lock().unwrap_or_else(|e| e.into_inner()) = File::create(path)
        .ok()
        .map(|file| Sink { file, path: path.to_path_buf(), written: 0 });
}

#[allow(dead_code)]
pub fn path() -> Option<PathBuf> {
    slot().lock().ok()?.as_ref().map(|s| s.path.clone())
}

/// Writes one line with CR/LF escaped. Once `limit` bytes are written, writes a final notice, then nothing.
fn emit(w: &mut impl Write, written: &mut u64, limit: u64, t: (u16, u16, u16), text: &str) {
    if *written == u64::MAX {
        return; // notice already written
    }
    let full = *written >= limit;
    let text = if full { FULL.to_owned() } else { text.replace('\r', "\\r").replace('\n', "\\n") };
    let line = format!("{:02}:{:02}:{:02} {text}\n", t.0, t.1, t.2);
    let _ = w.write_all(line.as_bytes());
    let _ = w.flush();
    *written = if full { u64::MAX } else { *written + line.len() as u64 };
}

pub fn write_line(text: &str) {
    let t = unsafe { GetLocalTime() };
    if let Some(s) = slot().lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        emit(&mut s.file, &mut s.written, LIMIT, (t.wHour, t.wMinute, t.wSecond), text);
    }
}

#[macro_export]
macro_rules! logln {
    ($($arg:tt)*) => { $crate::log::write_line(&format!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    use super::emit;

    fn run(limit: u64, lines: &[&str]) -> String {
        let (mut buf, mut n) = (Vec::new(), 0);
        for l in lines {
            emit(&mut buf, &mut n, limit, (1, 2, 3), l);
        }
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn log_lines_have_time_prefix() {
        assert_eq!(run(1000, &["[press] Mute"]), "01:02:03 [press] Mute\n");
    }

    #[test]
    fn line_breaks_are_escaped() {
        assert_eq!(run(1000, &["a\r\nb"]), "01:02:03 a\\r\\nb\n");
    }

    #[test]
    fn size_cap_writes_one_notice_then_drops() {
        // each line is 11 bytes; the second line crosses the limit of 15
        let out = run(15, &["x", "y", "z", "w"]);
        assert_eq!(out, format!("01:02:03 x\n01:02:03 y\n01:02:03 {}\n", super::FULL));
    }
}
