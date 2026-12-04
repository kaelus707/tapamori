//! Log file: `HH:MM:SS <text>` lines in local time, flushed per line.
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use windows::Win32::System::SystemInformation::GetLocalTime;

const LIMIT: u64 = 1_048_576;
const MAX_MESSAGE_CHARS: usize = 1_000;

struct Sink {
    file: Option<File>,
    path: PathBuf,
    written: u64,
}

static LOG: OnceLock<Mutex<Option<Sink>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Sink>> {
    LOG.get_or_init(|| Mutex::new(None))
}

/// Creates the file afresh, owner-only. Errors are ignored: `logln!` then writes nowhere.
pub fn init(path: &Path) {
    *slot().lock().unwrap_or_else(|e| e.into_inner()) =
        create(path).map(|file| Sink { file: Some(file), path: path.to_path_buf(), written: 0 });
}

/// The ACL result is dropped: logging it here would re-enter the log lock. main's startup pass over the data
/// files re-applies it to the log and reports a failure.
fn create(path: &Path) -> Option<File> {
    crate::acl::create_unlogged(path)
        .map(|(file, _)| file)
        // A viewer without delete sharing keeps the old log alive: empty it in place if it is safely ours.
        .or_else(|_| crate::acl::truncate_owned(path))
        // Logging pauses and the next line or rotation tries again; stderr is the only channel left.
        .inspect_err(|error| eprintln!("[log] cannot write the log: {error}"))
        .ok()
}

pub fn path() -> Option<PathBuf> {
    slot().lock().ok()?.as_ref().map(|s| s.path.clone())
}

impl Sink {
    fn rotate(&mut self) {
        drop(self.file.take());
        // The rename keeps the log's owner-only DACL on log.old.
        let _ = std::fs::rename(&self.path, self.path.with_extension("log.old"));
        self.file = create(&self.path);
        self.written = 0;
    }

    fn write(&mut self, limit: u64, t: (u16, u16, u16), text: &str) {
        // Reserve the last character for the ellipsis when the message exceeds the limit.
        let mut chars = text.char_indices().skip(MAX_MESSAGE_CHARS - 1);
        let (text, suffix) = match (chars.next(), chars.next()) {
            (Some((end, _)), Some(_)) => (&text[..end], "…"),
            _ => (text, ""),
        };
        let text = text.replace('\r', "\\r").replace('\n', "\\n");
        let line = format!("{:02}:{:02}:{:02} {text}{suffix}\n", t.0, t.1, t.2);
        let line_len = line.len() as u64;
        if line_len > limit.saturating_sub(self.written) {
            self.rotate();
        } else if self.file.is_none() {
            self.file = create(&self.path);
        }
        if let Some(file) = &mut self.file {
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
            self.written += line_len;
        }
    }
}

pub fn write_line(text: &str) {
    let t = unsafe { GetLocalTime() };
    if let Some(s) = slot().lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        s.write(LIMIT, (t.wHour, t.wMinute, t.wSecond), text);
    }
}

#[macro_export]
macro_rules! logln {
    ($($arg:tt)*) => { $crate::log::write_line(&format!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    use super::{create, Sink};
    use std::fs;

    const TIME: (u16, u16, u16) = (1, 2, 3);

    fn with_sink(test: impl FnOnce(&mut Sink)) {
        let dir = std::env::temp_dir().join(format!("tapamori-log-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("tapamori.log");
        let mut sink = Sink { file: Some(create(&path).unwrap()), path, written: 0 };
        test(&mut sink);
        drop(sink);
        fs::remove_dir_all(dir).unwrap();
    }

    fn run(limit: u64, lines: &[&str]) -> String {
        let mut output = String::new();
        with_sink(|sink| {
            for line in lines {
                sink.write(limit, TIME, line);
            }
            output = fs::read_to_string(&sink.path).unwrap();
        });
        output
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
    fn rotates_past_the_limit() {
        with_sink(|sink| {
            let (first, second) = ("a".repeat(40), "b".repeat(40));
            let old = sink.path.with_extension("log.old");
            sink.write(100, TIME, &first);
            sink.write(100, TIME, &second);
            assert!(!old.exists());
            sink.write(100, TIME, "latest");

            let archived = fs::read_to_string(old).unwrap();
            let current = fs::read_to_string(&sink.path).unwrap();
            assert_eq!(archived, format!("01:02:03 {first}\n01:02:03 {second}\n"));
            assert_eq!(current, "01:02:03 latest\n");
            assert!(archived.len() <= 100 && current.len() <= 100);
            #[cfg(windows)]
            for path in [sink.path.clone(), sink.path.with_extension("log.old")] {
                crate::acl::assert_private(&path);
            }
        });
    }

    #[test]
    fn second_rotation_replaces_old() {
        with_sink(|sink| {
            let old = sink.path.with_extension("log.old");
            let (first, second, current) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
            for message in [&first, &first, &second, &second, &current] {
                sink.write(100, TIME, message);
            }

            assert_eq!(
                fs::read_to_string(old).unwrap(),
                format!("01:02:03 {second}\n01:02:03 {second}\n")
            );
            assert_eq!(fs::read_to_string(&sink.path).unwrap(), format!("01:02:03 {current}\n"));
        });
    }

    #[test]
    fn rotation_failure_truncates() {
        with_sink(|sink| {
            let old = sink.path.with_extension("log.old");
            fs::create_dir(&old).unwrap();
            let message = "a".repeat(40);
            sink.write(100, TIME, &message);
            sink.write(100, TIME, &message);
            sink.write(100, TIME, "latest");

            assert_eq!(fs::read_to_string(&sink.path).unwrap(), "01:02:03 latest\n");
            assert!(sink.written <= 100);
            assert!(old.is_dir());
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_reader_that_blocks_delete_does_not_stop_logging() {
        use std::{io::Write, os::windows::fs::OpenOptionsExt};
        with_sink(|sink| {
            let message = "a".repeat(40);
            sink.write(100, TIME, &message);
            // FILE_SHARE_READ | FILE_SHARE_WRITE without FILE_SHARE_DELETE, like a viewer tailing the log.
            let reader = fs::OpenOptions::new().read(true).share_mode(3).open(&sink.path).unwrap();
            sink.write(100, TIME, &message);
            sink.write(100, TIME, "latest");
            assert_eq!(fs::read_to_string(&sink.path).unwrap(), "01:02:03 latest\n");

            // Startup with the reader still open.
            drop(sink.file.take());
            create(&sink.path).expect("startup must still log").write_all(b"started\n").unwrap();
            assert_eq!(fs::read_to_string(&sink.path).unwrap(), "started\n");
            crate::acl::assert_private(&sink.path);
            drop(reader);
        });
    }
}
