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
const MAX_MESSAGE_CHARS: usize = 1_000;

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

pub fn path() -> Option<PathBuf> {
    slot().lock().ok()?.as_ref().map(|s| s.path.clone())
}

/// Writes one line with CR/LF escaped. A line that would exceed `limit` is replaced by a final notice.
fn emit(w: &mut impl Write, written: &mut u64, limit: u64, t: (u16, u16, u16), text: &str) {
    if *written == u64::MAX {
        return; // notice already written
    }
    // Reserve the last character for the ellipsis when the message exceeds the limit.
    let mut chars = text.char_indices().skip(MAX_MESSAGE_CHARS - 1);
    let (text, suffix) = match (chars.next(), chars.next()) {
        (Some((end, _)), Some(_)) => (&text[..end], "…"),
        _ => (text, ""),
    };
    let text = text.replace('\r', "\\r").replace('\n', "\\n");
    let mut line = format!("{:02}:{:02}:{:02} {text}{suffix}\n", t.0, t.1, t.2);
    let line_len = line.len() as u64;
    let full = line_len > limit.saturating_sub(*written);
    if full {
        line = format!("{:02}:{:02}:{:02} {FULL}\n", t.0, t.1, t.2);
    }
    let _ = w.write_all(line.as_bytes());
    let _ = w.flush();
    *written = if full { u64::MAX } else { *written + line_len };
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
    fn long_messages_are_truncated_at_a_character_boundary_before_escaping() {
        let prefix = format!("{}é", "é\n".repeat(499));
        let escaped = format!("{}é", "é\\n".repeat(499));
        let exact = format!("{prefix}🦀");
        assert_eq!(run(10_000, &[&exact]), format!("01:02:03 {escaped}🦀\n"));
        let long = format!("{exact} extra text");
        assert_eq!(run(10_000, &[&long]), format!("01:02:03 {escaped}…\n"));
    }

    #[test]
    fn size_cap_writes_one_notice_then_drops() {
        // The first line is 11 bytes and the second is 14 bytes after escaping.
        let lines = ["x", "é\n", "z", "w"];
        let notice = format!("01:02:03 {}\n", super::FULL);
        assert_eq!(run(24, &lines), format!("01:02:03 x\n{notice}"));
        assert_eq!(run(25, &lines), format!("01:02:03 x\n01:02:03 é\\n\n{notice}"));
    }
}
