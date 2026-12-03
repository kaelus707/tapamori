use crate::config::valid_image_name;
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::RwLock,
    time::UNIX_EPOCH,
};

pub const MAX_IMAGE_BYTES: usize = 1_048_576;
const MAX_STEM_LEN: usize = 40;
/// Hand-placed files may exceed the upload cap; above this nothing is served.
const MAX_SERVE_BYTES: usize = 8 * 1_048_576;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

// ponytail: one process-wide lock prevents reads during writes. Use per-directory locks if needed.
static IMAGE_FILES: RwLock<()> = RwLock::new(());

pub fn sniff(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(PNG_SIGNATURE) {
        Some(("png", "image/png"))
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(("jpg", "image/jpeg"))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(("webp", "image/webp"))
    } else {
        None
    }
}

pub fn sanitize_stem(original: &str) -> String {
    let basename = original.rsplit(['/', '\\']).next().unwrap_or_default();
    let stem = basename.rsplit_once('.').map_or(basename, |(stem, _)| stem);
    let mut clean = String::with_capacity(stem.len().min(MAX_STEM_LEN));
    for byte in stem.bytes().map(|b| b.to_ascii_lowercase()) {
        let ch = match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'_' => char::from(byte),
            _ => '-',
        };
        if ch == '-' && (clean.is_empty() || clean.ends_with('-')) {
            continue;
        }
        clean.push(ch);
        if clean.len() == MAX_STEM_LEN {
            break;
        }
    }
    if clean.ends_with('-') {
        clean.pop();
    }
    if clean.is_empty() {
        clean.push_str("image");
    }
    clean
}

#[derive(Debug)]
pub enum StoreError {
    TooLarge,
    Unsupported,
    Io(io::Error),
}

pub fn store(dir: &Path, original: &str, bytes: &[u8]) -> Result<String, StoreError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(StoreError::TooLarge);
    }
    let (ext, _) = sniff(bytes).ok_or(StoreError::Unsupported)?;
    let stem = sanitize_stem(original);
    let _guard = IMAGE_FILES.write().unwrap();
    fs::create_dir_all(dir).map_err(StoreError::Io)?;
    let dir = &fs::canonicalize(dir).map_err(StoreError::Io)?;

    'candidate: for index in 1..=999 {
        let name = if index == 1 {
            if windows_device_stem(&stem) {
                continue;
            }
            format!("{stem}.{ext}")
        } else {
            let suffix = format!("-{index}");
            let len = stem.len().min(MAX_STEM_LEN - suffix.len());
            format!("{}{suffix}.{ext}", &stem[..len])
        };
        let path = dir.join(&name);
        loop {
            match fs::symlink_metadata(&path) {
                Ok(meta)
                    if meta.is_file()
                        && meta.len() == bytes.len() as u64
                        && contained_file(dir, &name).is_some() =>
                {
                    match fs::read(&path) {
                        Ok(existing) if existing == bytes => return Ok(name),
                        Ok(_) => continue 'candidate,
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        Err(error) => return Err(StoreError::Io(error)),
                    }
                }
                Ok(_) => continue 'candidate,
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(StoreError::Io(error)),
            }

            let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(StoreError::Io(error)),
            };
            if let Err(error) = file.write_all(bytes) {
                drop(file);
                let _ = fs::remove_file(&path);
                return Err(StoreError::Io(error));
            }
            return Ok(name);
        }
    }

    Err(StoreError::Io(io::Error::new(
        ErrorKind::AlreadyExists,
        "no available image filename",
    )))
}

pub fn list(dir: &Path) -> Vec<String> {
    let _guard = IMAGE_FILES.read().unwrap();
    let Ok(dir) = fs::canonicalize(dir) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| image_file(&dir, name).is_some())
        .collect();
    names.sort_unstable();
    names
}

pub fn read(dir: &Path, name: &str) -> Option<(Vec<u8>, &'static str)> {
    let _guard = IMAGE_FILES.read().unwrap();
    let (path, _) = image_file(&fs::canonicalize(dir).ok()?, name)?;
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_SERVE_BYTES as u64 {
        return None;
    }
    // Sniff the first 12 bytes before reading the rest; `take` also caps a file that grows meanwhile.
    let mut file = file.take(MAX_SERVE_BYTES as u64);
    let mut bytes = Vec::new();
    (&mut file).take(12).read_to_end(&mut bytes).ok()?;
    let (_, mime) = sniff(&bytes)?;
    file.read_to_end(&mut bytes).ok()?;
    Some((bytes, mime))
}

pub fn version(dir: &Path, name: &str) -> Option<String> {
    let _guard = IMAGE_FILES.read().unwrap();
    let (_, metadata) = image_file(&fs::canonicalize(dir).ok()?, name)?;
    let len = metadata.len();
    let mtime_ms = match metadata.modified().ok()?.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i128,
        Err(before_epoch) => -(before_epoch.duration().as_millis() as i128),
    };
    Some(format!("{len:x}-{mtime_ms:x}"))
}

/// Deletes an image file; `Ok(false)` when `name` is not a usable image file in `dir`.
pub fn remove(dir: &Path, name: &str) -> io::Result<bool> {
    let _guard = IMAGE_FILES.write().unwrap();
    let Some((path, _)) = fs::canonicalize(dir).ok().and_then(|real_dir| image_file(&real_dir, name)) else {
        return Ok(false);
    };
    fs::remove_file(path).map(|()| true)
}

/// `real_dir` is the canonical images dir; a junction as the images folder itself is the user's choice.
fn image_file(real_dir: &Path, name: &str) -> Option<(PathBuf, Metadata)> {
    if !usable_image_name(name) {
        return None;
    }
    contained_file(real_dir, name)
}

/// A plain file directly in `real_dir`: never a symlink or reparse point, never resolving elsewhere.
fn contained_file(real_dir: &Path, name: &str) -> Option<(PathBuf, Metadata)> {
    let path = real_dir.join(name);
    let metadata = fs::symlink_metadata(&path).ok()?;
    let plain = metadata.is_file() && !metadata.file_type().is_symlink();
    (plain && real_parent_is(real_dir, &path)).then_some((path, metadata))
}

/// Containment: `path` resolves to a file whose parent is `real_dir`, the canonical images dir.
fn real_parent_is(real_dir: &Path, path: &Path) -> bool {
    fs::canonicalize(path).is_ok_and(|real| real.parent() == Some(real_dir))
}

fn usable_image_name(name: &str) -> bool {
    valid_image_name(name) && !windows_device_stem(name.split('.').next().unwrap_or_default())
}

fn windows_device_stem(stem: &str) -> bool {
    matches!(
        stem.to_ascii_uppercase().as_bytes(),
        b"CON"
            | b"PRN"
            | b"AUX"
            | b"NUL"
            | [b'C', b'O', b'M', b'1'..=b'9']
            | [b'L', b'P', b'T', b'1'..=b'9']
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::valid_image_name;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("tapamori-images-{}", rand::random::<u64>()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sniff_detects_by_magic_bytes() {
        assert_eq!(sniff(PNG), Some(("png", "image/png")));
        assert_eq!(sniff(b"\xff\xd8\xff\xe0"), Some(("jpg", "image/jpeg")));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(("webp", "image/webp")));
        for bytes in [
            b"GIF89a".as_slice(),
            b"<svg",
            b"<html>",
            b"",
            b"RIFF\0\0\0\0WAVE",
            &PNG[..7],
        ] {
            assert_eq!(sniff(bytes), None, "{bytes:?}");
        }
    }

    #[test]
    fn sanitize_stem_rules() {
        for (original, expected) in [
            ("My Icon.PNG", "my-icon"),
            (r"C:\Users\x\Spotify Logo.webp", "spotify-logo"),
            ("../../etc/passwd", "passwd"),
            ("a  _b", "a-_b"),
            ("über.png", "ber"),
            ("", "image"),
            ("....png", "image"),
            ("%%%.png", "image"),
        ] {
            assert_eq!(sanitize_stem(original), expected, "{original:?}");
        }
        assert_eq!(sanitize_stem(&"a".repeat(60)), "a".repeat(40));
        assert_eq!(
            sanitize_stem(&format!("{}-b", "a".repeat(39))),
            "a".repeat(39)
        );
    }

    #[test]
    fn store_writes_named_file_and_reuses_same_content() {
        let temp = TempDir::new();
        let dir = &temp.0;
        let a = [PNG, b"A"].concat();
        let b = [PNG, b"B"].concat();
        let c = [PNG, b"C"].concat();

        assert_eq!(store(dir, "Logo.png", &a).unwrap(), "logo.png");
        assert_eq!(fs::read(dir.join("logo.png")).unwrap(), a);
        assert_eq!(store(dir, "Logo.png", &a).unwrap(), "logo.png");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        assert_eq!(store(dir, "Logo.png", &b).unwrap(), "logo-2.png");
        assert_eq!(store(dir, "Logo.png", &c).unwrap(), "logo-3.png");
        assert_eq!(store(dir, "Logo.png", &b).unwrap(), "logo-2.png");
        assert_eq!(fs::read(dir.join("logo-2.png")).unwrap(), b);
        assert_eq!(fs::read(dir.join("logo-3.png")).unwrap(), c);
    }

    #[test]
    fn store_uses_real_extension() {
        let temp = TempDir::new();
        assert_eq!(
            store(&temp.0, "photo.png", b"\xff\xd8\xff\xe0").unwrap(),
            "photo.jpg"
        );
    }

    #[test]
    fn store_rejects_large_and_unknown() {
        let temp = TempDir::new();
        let dir = &temp.0;
        let mut bytes = vec![0; MAX_IMAGE_BYTES + 1];
        bytes[..PNG.len()].copy_from_slice(PNG);

        assert!(matches!(
            store(dir, "big.png", &bytes),
            Err(StoreError::TooLarge)
        ));
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        bytes.pop();
        assert!(store(dir, "max.png", &bytes).is_ok());
        assert!(matches!(
            store(dir, "unknown.gif", b"GIF89a"),
            Err(StoreError::Unsupported)
        ));
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    }

    #[test]
    fn store_long_name_collision_stays_valid() {
        let temp = TempDir::new();
        let filename = format!("{}.png", "a".repeat(40));
        assert_eq!(store(&temp.0, &filename, PNG).unwrap(), filename);
        let name = store(&temp.0, &filename, &[PNG, b"B"].concat()).unwrap();
        assert_eq!(name, format!("{}-2.png", "a".repeat(38)));
        assert!(valid_image_name(&name));
    }

    #[test]
    fn store_creates_missing_dir() {
        let temp = TempDir::new();
        let dir = temp.0.join("nested").join("images");
        assert!(!dir.exists());
        assert_eq!(store(&dir, "logo.png", PNG).unwrap(), "logo.png");
        assert_eq!(fs::read(dir.join("logo.png")).unwrap(), PNG);
    }

    #[test]
    fn store_reports_a_blocked_directory() {
        let temp = TempDir::new();
        let dir = temp.0.join("images");
        fs::write(&dir, b"keep me").unwrap();
        let Err(StoreError::Io(error)) = store(&dir, "logo.png", PNG) else {
            panic!("expected a filesystem error");
        };
        assert_eq!(
            error.raw_os_error(),
            fs::create_dir_all(&dir).unwrap_err().raw_os_error()
        );
        assert_eq!(fs::read(dir).unwrap(), b"keep me");
    }

    #[test]
    fn store_skips_windows_device_names() {
        let temp = TempDir::new();
        assert_eq!(store(&temp.0, "NUL.png", PNG).unwrap(), "nul-2.png");
        assert_eq!(fs::read(temp.0.join("nul-2.png")).unwrap(), PNG);
    }

    #[test]
    fn concurrent_stores_reuse_same_content() {
        use std::{sync::Barrier, thread};

        let temp = TempDir::new();
        let barrier = Barrier::new(4);
        let mut bytes = vec![0; MAX_IMAGE_BYTES];
        bytes[..PNG.len()].copy_from_slice(PNG);

        thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        store(&temp.0, "logo.png", &bytes).unwrap()
                    })
                })
                .collect();
            for worker in workers {
                assert_eq!(worker.join().unwrap(), "logo.png");
            }
        });
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 1);
        assert_eq!(fs::read(temp.0.join("logo.png")).unwrap(), bytes);
    }

    #[test]
    fn list_returns_valid_names_sorted() {
        let temp = TempDir::new();
        let dir = &temp.0;
        for name in ["b.png", "a.webp", "notes.txt", "bad name.png"] {
            fs::write(dir.join(name), []).unwrap();
        }
        fs::create_dir(dir.join("x.png")).unwrap();
        assert_eq!(list(dir), ["a.webp", "b.png"]);
        assert!(list(&dir.join("missing")).is_empty());
    }

    #[test]
    fn read_checks_name_and_content() {
        let temp = TempDir::new();
        let dir = temp.0.join("images");
        fs::create_dir(&dir).unwrap();
        fs::write(temp.0.join("tapamori.toml"), PNG).unwrap();
        fs::write(dir.join("fake.png"), b"<html>").unwrap();
        fs::write(dir.join("real.png"), PNG).unwrap();
        assert_eq!(read(&dir, "../tapamori.toml"), None);
        assert_eq!(read(&dir, "fake.png"), None);
        assert_eq!(read(&dir, "real.png"), Some((PNG.to_vec(), "image/png")));
    }

    #[test]
    fn read_serves_nothing_above_the_serve_cap() {
        let temp = TempDir::new();
        let mut bytes = vec![0; MAX_SERVE_BYTES];
        bytes[..PNG.len()].copy_from_slice(PNG);
        fs::write(temp.0.join("max.png"), &bytes).unwrap();
        assert_eq!(read(&temp.0, "max.png"), Some((bytes.clone(), "image/png")));
        bytes.resize(9 * 1_048_576, 0);
        fs::write(temp.0.join("big.png"), &bytes).unwrap();
        assert_eq!(read(&temp.0, "big.png"), None);
    }

    /// `mklink /J` needs no admin rights, unlike a file symlink.
    fn junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn links_inside_images_are_never_used() {
        let temp = TempDir::new();
        let dir = temp.0.join("images");
        let outside = temp.0.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(outside.join("secret.png"), PNG).unwrap();
        junction(&dir.join("folder.png"), &outside);
        let file_link = std::os::windows::fs::symlink_file(outside.join("secret.png"), dir.join("link.png")).is_ok();

        assert!(list(&dir).is_empty());
        for name in ["folder.png", "link.png"] {
            assert_eq!(read(&dir, name), None, "{name}");
            assert_eq!(version(&dir, name), None, "{name}");
        }
        if file_link {
            assert_eq!(store(&dir, "link.png", PNG).unwrap(), "link-2.png");
        } else {
            eprintln!("file symlinks need Developer Mode or admin here; checked the junction only");
        }
    }

    #[test]
    fn images_dir_itself_may_be_a_junction() {
        let temp = TempDir::new();
        let real = temp.0.join("real");
        fs::create_dir(&real).unwrap();
        let dir = temp.0.join("images");
        junction(&dir, &real);
        assert_eq!(store(&dir, "logo.png", PNG).unwrap(), "logo.png");
        assert_eq!(fs::read(real.join("logo.png")).unwrap(), PNG);
        assert_eq!(list(&dir), ["logo.png"]);
        assert_eq!(read(&dir, "logo.png"), Some((PNG.to_vec(), "image/png")));
        assert!(version(&dir, "logo.png").is_some());
        let canonical = |path: &Path| fs::canonicalize(path).unwrap();
        assert!(real_parent_is(&canonical(&real), &dir.join("logo.png")));
        assert!(!real_parent_is(&canonical(&temp.0), &dir.join("logo.png")));
    }

    #[test]
    fn version_changes_with_content() {
        let temp = TempDir::new();
        let dir = &temp.0;
        let path = dir.join("logo.png");
        fs::write(&path, PNG).unwrap();
        let before = version(dir, "logo.png").unwrap();
        let (len, mtime_ms) = before.split_once('-').unwrap();
        for part in [len, mtime_ms] {
            assert!(!part.is_empty());
            assert!(part
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        }
        fs::write(path, [PNG, b"updated"].concat()).unwrap();
        assert_ne!(version(dir, "logo.png").unwrap(), before);
        assert_eq!(version(dir, "missing.png"), None);
    }

    #[test]
    fn version_distinguishes_pre_epoch_timestamps() {
        use std::time::Duration;

        let temp = TempDir::new();
        let mut file = fs::File::create(temp.0.join("logo.png")).unwrap();
        file.write_all(PNG).unwrap();
        file.set_modified(UNIX_EPOCH - Duration::from_secs(2))
            .unwrap();
        let before = version(&temp.0, "logo.png").unwrap();
        file.set_modified(UNIX_EPOCH - Duration::from_secs(1))
            .unwrap();
        assert_ne!(version(&temp.0, "logo.png").unwrap(), before);
    }
}
