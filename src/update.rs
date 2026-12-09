use sha2::{Digest, Sha256};
use std::{
    cell::UnsafeCell,
    ffi::c_void,
    fs,
    io::{self, Read, Write},
    mem::size_of,
    path::Path,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Mutex,
    },
    time::Duration,
};
use windows::{
    core::{w, Error, HRESULT, PCWSTR, PWSTR},
    Win32::Networking::WinHttp::*,
};

pub const API_URL: &str = "https://api.github.com/repos/kaelus707/tapamori/releases/latest";
pub const RELEASES_PREFIX: &str = "https://github.com/kaelus707/tapamori/releases/";
pub const LATEST_PAGE: &str = "https://github.com/kaelus707/tapamori/releases/latest";
pub const MAX_BODY: usize = 256 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    stable: bool,
    // shortcut: only the last prerelease identifier counts, as a number (rc.1 < rc.2), enough for -rc.N tags.
    pre: u64,
}

pub fn parse_version(tag: &str) -> Option<Version> {
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let tag = tag.split_once('+').map_or(tag, |(version, _)| version);
    let (core, stable, pre) = match tag.split_once('-') {
        Some((_, "")) => return None,
        Some((core, pre)) => (core, false, pre.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap_or(0)),
        None => (tag, true, 0),
    };

    let mut parts = core.split('.').map(|part| {
        if part.bytes().all(|byte| byte.is_ascii_digit()) {
            part.parse::<u64>().ok()
        } else {
            None
        }
    });
    let major = parts.next()??;
    let minor = parts.next()??;
    let patch = parts.next()??;
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
        stable,
        pre,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: Version,
    pub name: String,
    pub url: String,
    pub assets: Vec<Asset>,
}

pub fn parse_release(body: &[u8]) -> Option<Release> {
    let reply: serde_json::Value = serde_json::from_slice(body).ok()?;
    let tag = reply.get("tag_name")?.as_str()?;
    Some(Release {
        version: parse_version(tag)?,
        name: tag.strip_prefix('v').unwrap_or(tag).into(),
        url: reply
            .get("html_url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .into(),
        assets: reply
            .get("assets")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|asset| {
                Some(Asset {
                    name: asset.get("name")?.as_str()?.into(),
                    url: asset.get("browser_download_url")?.as_str()?.into(),
                })
            })
            .collect(),
    })
}

const EXE_ASSET: &str = "tapamori.exe";
const SHA_ASSET: &str = "tapamori.exe.sha256";
const NEW_FILE: &str = "tapamori.exe.new";
const OLD_FILE: &str = "tapamori.exe.old";
const MAX_SHA: usize = 1024;
const MAX_EXE: usize = 64 * 1024 * 1024;
const DAMAGED: &str = "The download was damaged. Nothing was changed.";
const NOT_DOWNLOADED: &str = "Could not download the update.";
const NOT_REPLACED: &str = "Could not replace tapamori.exe. Nothing was changed.";
const NOT_RESTORED: &str = "Could not replace tapamori.exe. Rename tapamori.exe.old back to tapamori.exe.";
const NO_WRITE: &str = "Tapamori cannot write to its folder. Move tapamori.exe to a folder you can write to.";

/// The EXE and `.sha256` URLs, when the release has both under the download prefix (or loopback in debug).
pub fn installable(release: &Release) -> Option<(String, String)> {
    let url = |name| {
        release
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .map(|asset| asset.url.clone())
            .filter(|url| {
                release_asset(url)
                    || (cfg!(any(test, debug_assertions))
                        && url.strip_prefix("http://127.0.0.1:").is_some_and(safe_path))
            })
    };
    Some((url(EXE_ASSET)?, url(SHA_ASSET)?))
}

/// One line `<64 hex>  tapamori.exe`, as `sha256sum` writes it; blank lines are ignored.
pub fn parse_sha_line(text: &str) -> Option<[u8; 32]> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let (line, None) = (lines.next()?, lines.next()) else {
        return None;
    };
    let mut tokens = line.split_whitespace();
    // `sha256sum` marks binary mode with a `*` before the name.
    let (hex, Some(name), None) = (tokens.next()?, tokens.next(), tokens.next()) else {
        return None;
    };
    if name.strip_prefix('*').unwrap_or(name) != EXE_ASSET {
        return None;
    }
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut hash = [0; 32];
    for (index, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(hash)
}

#[derive(Debug, Clone, PartialEq)]
pub enum InstallState {
    Idle,
    Installing,
    Failed(String),
}

static INSTALL: Mutex<InstallState> = Mutex::new(InstallState::Idle);

/// The release the last check found newer, for the app's Install button.
static LAST: Mutex<Option<Release>> = Mutex::new(None);

pub fn remember(outcome: &Outcome) {
    *LAST.lock().unwrap() = match outcome {
        Outcome::Newer { release, .. } => Some(release.clone()),
        _ => None,
    };
}

/// The remembered release, when it can be installed in place.
pub fn last_installable() -> Option<Release> {
    LAST.lock().unwrap().clone().filter(|release| installable(release).is_some())
}

/// For a caller that queues `install`, so a poll in between cannot read the previous failure.
pub fn mark_installing() {
    *INSTALL.lock().unwrap() = InstallState::Installing;
}

pub fn install_state() -> InstallState {
    INSTALL.lock().unwrap().clone()
}

/// Downloads, verifies and swaps in `release`, then starts it with `spawn`. The caller exits on Ok.
pub fn install(
    release: &Release,
    exe: &Path,
    spawn: &dyn Fn(&Path) -> io::Result<()>,
) -> Result<(), String> {
    *INSTALL.lock().unwrap() = InstallState::Installing;
    let result = download_and_swap(release, exe, spawn);
    if let Err(error) = &result {
        *INSTALL.lock().unwrap() = InstallState::Failed(error.clone());
    }
    result
}

fn download_and_swap(
    release: &Release,
    exe: &Path,
    spawn: &dyn Fn(&Path) -> io::Result<()>,
) -> Result<(), String> {
    let current = parse_version(env!("CARGO_PKG_VERSION")).ok_or("invalid current version")?;
    if release.version <= current {
        return Err("Tapamori is already up to date.".into());
    }
    let (exe_url, sha_url) =
        installable(release).ok_or("This release cannot be installed in place.")?;
    let failed = |error: String| {
        logln!("[update] {error}");
        NOT_DOWNLOADED.to_owned()
    };
    let mut sha = Vec::new();
    get(&sha_url, MAX_SHA, &mut sha).map_err(failed)?;
    let expected = std::str::from_utf8(&sha)
        .ok()
        .and_then(parse_sha_line)
        .ok_or_else(|| failed("unreadable .sha256".into()))?;
    let new = exe.with_file_name(NEW_FILE);
    download(&exe_url, &new, MAX_EXE)
        .map_err(|error| if error == NO_WRITE { error } else { failed(error) })?;
    if !verified(&new, &expected) {
        let _ = fs::remove_file(&new);
        return Err(DAMAGED.into());
    }
    swap_and_restart(exe, &new, spawn)
}

/// The file starts with `MZ` and hashes to `expected`.
fn verified(path: &Path, expected: &[u8; 32]) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0; 2];
    if file.read_exact(&mut magic).is_err() || &magic != b"MZ" {
        return false;
    }
    let mut hasher = Sha256::new();
    hasher.update(magic);
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return hasher.finalize()[..] == expected[..],
            Ok(size) => hasher.update(&buffer[..size]),
            Err(_) => return false,
        }
    }
}

/// Links the running EXE as `.old`, then renames `new` over it in one step, so `tapamori.exe` always exists.
/// Without hard links, for a read-only EXE or when that step fails, it renames the EXE away first. Starts the new EXE; undoes the swap on failure.
pub fn swap_and_restart(
    exe: &Path,
    new: &Path,
    spawn: &dyn Fn(&Path) -> io::Result<()>,
) -> Result<(), String> {
    swap_with(exe, new, spawn, &|from, to| fs::rename(from, to), &|from, to| fs::hard_link(from, to))
}

/// `swap_and_restart` with rename and link injectable, so tests can make them fail.
fn swap_with(
    exe: &Path,
    new: &Path,
    spawn: &dyn Fn(&Path) -> io::Result<()>,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
    link: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), String> {
    let old = exe.with_file_name(OLD_FILE);
    // A hard link needs a free name; a stale `.old` is deletable once its process has exited.
    let _ = fs::remove_file(&old);
    // A read-only EXE can be moved but not replaced, so it takes the two renames.
    let linked_in = if fs::metadata(exe).is_ok_and(|meta| meta.permissions().readonly()) {
        logln!("[update] tapamori.exe is read-only; renaming instead");
        false
    } else {
        match link(exe, &old) {
            Ok(()) => match rename(new, exe) {
                Ok(()) => true,
                Err(error) => {
                    if fs::remove_file(&old).is_err() {
                        logln!("[update] could not move the new EXE in: {error}");
                        let _ = fs::remove_file(new);
                        return Err(NOT_REPLACED.into());
                    }
                    logln!("[update] could not replace in one step ({error}); renaming instead");
                    false
                }
            },
            Err(error) => {
                logln!("[update] no hard link ({error}); renaming instead");
                false
            }
        }
    };
    // Windows lets a running EXE be renamed, not deleted.
    if !linked_in {
        if let Err(error) = rename(exe, &old) {
            logln!("[update] could not rename {}: {error}", exe.display());
            let _ = fs::remove_file(new);
            return Err(NOT_REPLACED.into());
        }
    }
    let undo = |error: String, message: &str| -> Result<(), String> {
        logln!("[update] {error}");
        // Replaces the new EXE, if it was already moved in.
        if let Err(error) = rename(&old, exe) {
            // Keep both files: `.old` is the only copy of the working EXE.
            logln!("[update] could not restore {}: {error}", exe.display());
            return Err(NOT_RESTORED.into());
        }
        let _ = fs::remove_file(new);
        Err(message.into())
    };
    if !linked_in {
        if let Err(error) = rename(new, exe) {
            return undo(format!("could not move the new EXE in: {error}"), NOT_REPLACED);
        }
    }
    if let Err(error) = spawn(exe) {
        return undo(
            format!("could not start the new EXE: {error}"),
            "Could not start the new version. Nothing was changed.",
        );
    }
    Ok(())
}

/// Deletes the EXE an update left behind; true once it is gone.
pub fn cleanup_old(exe: &Path) -> bool {
    match fs::remove_file(exe.with_file_name(OLD_FILE)) {
        Ok(()) => true,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

pub fn download_url(html_url: &str) -> &str {
    if html_url.strip_prefix(RELEASES_PREFIX).is_some_and(|suffix| {
        let path = suffix.split(['?', '#']).next().unwrap_or_default();
        !path.split('/').any(|segment| matches!(segment, "." | ".."))
    })
        && !html_url
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        html_url
    } else {
        LATEST_PAGE
    }
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Newer { latest: String, url: String, release: Release },
    Current,
    NoRelease,
    Failed(String),
}

pub fn outcome(response: Result<(u16, Vec<u8>), String>, current: &str) -> Outcome {
    let body = match response {
        Err(error) => return Outcome::Failed(error),
        Ok((404, _)) => return Outcome::NoRelease,
        Ok((200, body)) => body,
        Ok((status, _)) => return Outcome::Failed(format!("GitHub answered {status}. Try again later.")),
    };
    let Some(release) = parse_release(&body) else {
        return Outcome::Failed("unreadable reply".into());
    };
    let Some(current) = parse_version(current) else {
        return Outcome::Failed("invalid current version".into());
    };
    if release.version > current {
        Outcome::Newer {
            latest: release.name.clone(),
            url: download_url(&release.url).into(),
            release,
        }
    } else {
        Outcome::Current
    }
}

#[derive(Debug, PartialEq)]
pub enum Ask {
    YesNo,
    /// Yes installs, No opens the download page.
    YesNoCancel,
    Info,
    Error,
}

pub fn prompt(outcome: &Outcome, current: &str) -> (String, Ask) {
    match outcome {
        Outcome::Newer { latest, release, .. } if installable(release).is_some() => (
            format!(
                "Tapamori {latest} is available. You have {current}.\n\nYes installs it and restarts Tapamori. No opens the download page."
            ),
            Ask::YesNoCancel,
        ),
        Outcome::Newer { latest, .. } => (
            format!("Tapamori {latest} is available. You have {current}. Open the download page?"),
            Ask::YesNo,
        ),
        Outcome::Current => (
            format!("You have the latest version ({current})."),
            Ask::Info,
        ),
        Outcome::NoRelease => ("No release has been published yet.".into(), Ask::Info),
        Outcome::Failed(reason) if reason.starts_with("GitHub answered") => (reason.clone(), Ask::Error),
        Outcome::Failed(_) => (
            "Could not check for updates. Check the internet connection and try again.".into(),
            Ask::Error,
        ),
    }
}

pub fn api_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("TAPAMORI_UPDATE_URL") {
        return url;
    }
    API_URL.into()
}

pub const DISCORD_TOKEN_URL: &str = "https://discord.com/api/oauth2/token";
pub const DOWNLOAD_PREFIX: &str = "https://github.com/kaelus707/tapamori/releases/download/";

pub(crate) fn discord_token_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("TAPAMORI_DISCORD_TOKEN_URL") {
        return url;
    }
    DISCORD_TOKEN_URL.into()
}

/// The only non-loopback URLs `request` may reach.
fn allowed(url: &str) -> bool {
    url == API_URL
        || url == DISCORD_TOKEN_URL
        || release_asset(url)
}

fn release_asset(url: &str) -> bool {
    url.strip_prefix(DOWNLOAD_PREFIX).is_some_and(safe_path)
}

/// No `..`, no percent-encoding (which could hide `%2e%2e`), no whitespace or control characters.
fn safe_path(rest: &str) -> bool {
    !rest.contains("..")
        && !rest.contains('%')
        && !rest.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}

static CHECKING: AtomicBool = AtomicBool::new(false);

// Route tests and the update unit test share the process-wide gate.
#[cfg(test)]
pub(crate) static CHECK_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// Installs share the process-wide install state.
#[cfg(test)]
pub(crate) static INSTALL_TEST_LOCK: Mutex<()> = Mutex::new(());

pub struct Busy;

impl Drop for Busy {
    fn drop(&mut self) {
        CHECKING.store(false, Ordering::Release);
    }
}

pub fn try_begin() -> Option<Busy> {
    if CHECKING.swap(true, Ordering::Acquire) {
        None
    } else {
        Some(Busy)
    }
}

struct InternetHandle(*mut c_void);

impl InternetHandle {
    fn new(raw: *mut c_void) -> Result<Self, String> {
        if raw.is_null() {
            Err(winhttp_error(Error::from_thread()))
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for InternetHandle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns one valid WinHTTP handle.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn winhttp_error(error: Error) -> String {
    if error.code() == HRESULT::from_win32(ERROR_WINHTTP_TIMEOUT) {
        return "timeout".into();
    }
    format!("WinHTTP error {}", error.code())
}

const READ_CHUNK: usize = 8192;
type Completion = Result<usize, String>;

struct RequestContext {
    completed: Sender<Completion>,
    buffer: UnsafeCell<[u8; READ_CHUNK]>,
    /// The request body; WinHTTP may read it until the closing callback, even after a timeout.
    body: Vec<u8>,
}

fn request_notifications(
    request: &InternetHandle,
    body: Vec<u8>,
) -> Result<(Receiver<Completion>, *mut RequestContext), String> {
    let (completed, receiver) = mpsc::channel();
    let context = Box::into_raw(Box::new(RequestContext {
        completed,
        buffer: UnsafeCell::new([0; READ_CHUNK]),
        body,
    }));
    let context_value = (context as usize).to_ne_bytes();
    // SAFETY: the request is valid. The callback owns the context after registration succeeds.
    let registered = unsafe {
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_CONTEXT_VALUE,
            Some(&context_value),
        )
        .and_then(|()| {
            let previous = WinHttpSetStatusCallback(
                request.0,
                Some(request_status),
                WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE
                    | WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE
                    | WINHTTP_CALLBACK_FLAG_READ_COMPLETE
                    | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR
                    | WINHTTP_CALLBACK_STATUS_HANDLE_CREATED
                    | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING,
                0,
            );
            // WinHTTP reports callback registration failure with a function pointer of -1.
            if previous.is_some_and(|callback| callback as usize == usize::MAX) {
                Err(Error::from_thread())
            } else {
                Ok(())
            }
        })
    };
    if let Err(error) = registered {
        // SAFETY: registration failed, so only this thread owns the allocation.
        unsafe { drop(Box::from_raw(context)) };
        return Err(winhttp_error(error));
    }
    Ok((receiver, context))
}

unsafe extern "system" fn request_status(
    _handle: *mut c_void,
    context: usize,
    status: u32,
    info: *mut c_void,
    length: u32,
) {
    let context = context as *mut RequestContext;
    if context.is_null() {
        return;
    }
    let result = match status {
        WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING => {
            // SAFETY: WinHTTP guarantees this notification is last, with all operations complete.
            unsafe { drop(Box::from_raw(context)) };
            return;
        }
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            // SAFETY: this notification supplies a WINHTTP_ASYNC_RESULT in info.
            let error = unsafe { (*info.cast::<WINHTTP_ASYNC_RESULT>()).dwError };
            Err(winhttp_error(Error::from_hresult(HRESULT::from_win32(
                error,
            ))))
        }
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE
        | WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => Ok(0),
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => Ok(length as usize),
        _ => return,
    };
    // SAFETY: the context is alive until the closing callback.
    let _ = unsafe { (*context).completed.send(result) };
}

fn wait_for_completion(completed: &Receiver<Completion>, timeout: Duration) -> Completion {
    // WinHTTP can deliver completion late on an idle socket. Returning here closes
    // the async request and cancels pending I/O. The closing callback releases its buffer.
    match completed.recv_timeout(timeout) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => Err("timeout".into()),
        Err(RecvTimeoutError::Disconnected) => Err("WinHTTP request closed".into()),
    }
}

pub fn fetch(url: &str, timeout: Duration) -> Result<(u16, Vec<u8>), String> {
    request(
        "GET",
        url,
        &[("Accept", "application/vnd.github+json")],
        None,
        MAX_BODY,
        timeout,
    )
}

/// One WinHTTP request without redirects, cookies or credentials; the reply body is capped at `max` bytes.
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    max: usize,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), String> {
    let mut reply = Vec::new();
    let status = send(method, url, headers, body, max, timeout, false, &mut reply)?;
    Ok((status, reply))
}

/// Streams a release asset to a new owner-only `dest`, which is removed again on any failure.
pub fn download(url: &str, dest: &Path, max: usize) -> Result<(), String> {
    let result = crate::acl::create(dest)
        .map_err(|error| {
            logln!("[update] could not create {}: {error}", dest.display());
            NO_WRITE.to_owned()
        })
        .and_then(|mut file| get(url, max, &mut file));
    if result.is_err() {
        let _ = fs::remove_file(dest);
    }
    result
}

/// A GET that wants 200 and follows up to 5 redirects, https to https only.
fn get(url: &str, max: usize, sink: &mut dyn Write) -> Result<(), String> {
    match send("GET", url, &[], None, max, TIMEOUT, true, sink)? {
        200 => Ok(()),
        status => Err(format!("HTTP {status}")),
    }
}

#[allow(clippy::too_many_arguments)]
fn send(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    max: usize,
    timeout: Duration,
    follow: bool,
    sink: &mut dyn Write,
) -> Result<u16, String> {
    if url.is_empty() || url.contains('\0') || method.contains('\0') {
        return Err("invalid update URL".into());
    }
    if headers
        .iter()
        .any(|(name, value)| format!("{name}{value}").contains(['\r', '\n', '\0']))
    {
        return Err("invalid header".into());
    }

    let wide_url: Vec<u16> = url.encode_utf16().collect();
    let mut host = [0; 256];
    let mut path = vec![0; wide_url.len() + 1];
    let mut parts = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host.as_mut_ptr()),
        dwHostNameLength: host.len() as u32,
        lpszUrlPath: PWSTR(path.as_mut_ptr()),
        dwUrlPathLength: path.len() as u32,
        ..Default::default()
    };
    // SAFETY: the URL slice and the writable component buffers outlive this call.
    unsafe { WinHttpCrackUrl(&wide_url, 0, &mut parts) }.map_err(winhttp_error)?;

    let loopback = cfg!(any(test, debug_assertions))
        && parts.nScheme == WINHTTP_INTERNET_SCHEME_HTTP
        && host[..parts.dwHostNameLength as usize]
            .iter()
            .copied()
            .eq("127.0.0.1".encode_utf16());
    if !loopback && (cfg!(test) || !allowed(url)) {
        return Err("update URL is not allowed".into());
    }
    // Keep fake-server requests on loopback even when a system proxy is configured.
    let access = if loopback {
        WINHTTP_ACCESS_TYPE_NO_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    };
    let flags = if parts.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    // WinHTTP interprets zero as unlimited.
    let millis = timeout.as_millis().clamp(1, i32::MAX as u128) as i32;
    let phase_timeout = Duration::from_millis(millis as u64);
    let agent: Vec<u16> = concat!("Tapamori/", env!("CARGO_PKG_VERSION"))
        .encode_utf16()
        .chain([0])
        .collect();
    let header_text: Vec<u16> = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect::<String>()
        .encode_utf16()
        .collect();
    let verb: Vec<u16> = method.encode_utf16().chain([0]).collect();
    let body = body.unwrap_or_default().to_vec();
    let body_len = u32::try_from(body.len()).map_err(|_| "request body too large".to_owned())?;

    // SAFETY: successful handles are owned and dropped in request/connection/session order.
    // Strings are NUL-terminated or passed with a length, and the request context remains
    // valid until WinHTTP's closing notification, including when a read is cancelled.
    unsafe {
        let session = InternetHandle::new(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            access,
            PCWSTR::null(),
            PCWSTR::null(),
            WINHTTP_FLAG_ASYNC,
        ))?;
        let connection = InternetHandle::new(WinHttpConnect(
            session.0,
            PCWSTR(host.as_ptr()),
            parts.nPort,
            0,
        ))?;
        let object = if parts.dwUrlPathLength == 0 {
            w!("/")
        } else {
            PCWSTR(path.as_ptr())
        };
        let request = InternetHandle::new(WinHttpOpenRequest(
            connection.0,
            PCWSTR(verb.as_ptr()),
            object,
            PCWSTR::null(),
            PCWSTR::null(),
            null(),
            flags,
        ))?;
        // shortcut: per-phase, not a total deadline
        WinHttpSetTimeouts(request.0, millis, millis, millis, millis).map_err(winhttp_error)?;
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&(WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION).to_ne_bytes()),
        )
        .map_err(winhttp_error)?;
        // Loopback (debug and tests) never follows: a plain-http start could otherwise hop to any http host.
        let policy = if follow && !loopback {
            WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
        } else {
            WINHTTP_OPTION_REDIRECT_POLICY_NEVER
        };
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        )
        .map_err(winhttp_error)?;
        if policy != WINHTTP_OPTION_REDIRECT_POLICY_NEVER {
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS,
                Some(&5u32.to_ne_bytes()),
            )
            .map_err(winhttp_error)?;
        }
        let (completed, context) = request_notifications(&request, body)?;
        let optional = (body_len > 0).then(|| (*context).body.as_ptr().cast());
        let header_text = (!header_text.is_empty()).then_some(&header_text[..]);
        WinHttpSendRequest(request.0, header_text, optional, body_len, body_len, context as usize)
            .map_err(winhttp_error)?;
        // The send completion covers DNS resolution, connection and sending the request.
        wait_for_completion(&completed, phase_timeout * 3)?;
        WinHttpReceiveResponse(request.0, null_mut()).map_err(winhttp_error)?;
        wait_for_completion(&completed, phase_timeout)?;

        let mut status = 0u32;
        let mut status_size = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut status_size,
            null_mut(),
        )
        .map_err(winhttp_error)?;
        let status = u16::try_from(status).map_err(|_| "invalid HTTP status".to_owned())?;

        let mut written = 0;
        let buffer = (*context).buffer.get();
        loop {
            // Read one byte past the limit to distinguish EOF at the limit from an oversized reply.
            let limit = (max - written + 1).min(READ_CHUNK);
            WinHttpReadData(request.0, buffer.cast(), limit as u32, null_mut())
                .map_err(winhttp_error)?;
            let size = wait_for_completion(&completed, phase_timeout)?;
            if size == 0 {
                return Ok(status);
            }
            if written + size > max {
                return Err(format!("reply larger than {} KiB", max.div_ceil(1024)));
            }
            // The read callback has completed, so the buffer can be read until the next call.
            sink.write_all(&(&*buffer)[..size])
                .map_err(|error| format!("could not save the reply: {error}"))?;
            written += size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
        os::windows::fs::OpenOptionsExt,
        path::{Path, PathBuf},
        sync::mpsc,
        thread::{self, JoinHandle},
        time::Instant,
    };

    const RELEASE_URL: &str = "https://github.com/kaelus707/tapamori/releases/tag/v0.9.0";
    const FALLBACK_URL: &str = "https://github.com/kaelus707/tapamori/releases/latest";

    #[test]
    fn parse_version_rules() {
        for (newer, older) in [
            ("0.10.0", "0.9.0"),
            ("0.8.0", "0.8.0-rc.1"),
            ("0.8.0-rc.2", "0.8.0-rc.1"),
            ("0.9.0-rc.1", "0.8.0"),
            ("1.0.0", "0.99.99"),
            ("0.8.1", "0.8.0"),
        ] {
            assert!(parse_version(newer).unwrap() > parse_version(older).unwrap());
        }
        let version = parse_version("0.8.0").unwrap();
        assert_eq!(parse_version("v0.8.0"), Some(version));
        assert_eq!(parse_version("0.8.0+build.5"), Some(version));
        assert_eq!(parse_version("0.8.0-rc.2"), parse_version("0.8.0-beta.2"), "only the trailing number counts");
        for invalid in [
            "",
            "v",
            "vv0.8.0",
            "0.9",
            "0.9.x",
            "1.2.3.4",
            "0.9.0-",
            "latest",
            " 0.9.0",
            "-1.0.0",
            "0..0",
            "0.９.0",
            "18446744073709551616.0.0",
        ] {
            assert_eq!(parse_version(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn parse_release_reads_only_two_fields() {
        let body = br#"{
            "url":"https://api.github.com/repos/kaelus707/tapamori/releases/123",
            "html_url":"https://github.com/kaelus707/tapamori/releases/tag/v0.9.0",
            "id":123,"tag_name":"v0.9.0","target_commitish":"main",
            "name":"Tapamori v0.9.0","draft":false,"prerelease":false,
            "author":{"login":"kaelus707"},"assets":[],"body":"Release notes"
        }"#;
        assert_eq!(
            parse_release(body),
            Some(Release {
                version: parse_version("0.9.0").unwrap(),
                name: "0.9.0".into(),
                url: RELEASE_URL.into(),
                assets: vec![],
            })
        );
        for body in [
            r#"{"tag_name":"v0.9.0"}"#,
            r#"{"tag_name":"v0.9.0","html_url":7}"#,
        ] {
            assert_eq!(parse_release(body.as_bytes()).unwrap().url, "");
        }
        for body in [
            r#"{"name":"v0.9.0"}"#,
            r#"{"tag_name":5}"#,
            "[]",
            "not JSON",
        ] {
            assert_eq!(parse_release(body.as_bytes()), None);
        }
    }

    #[test]
    fn download_url_rules() {
        assert_eq!(download_url(RELEASE_URL), RELEASE_URL);
        for url in [
            "",
            "http://github.com/kaelus707/tapamori/releases/x",
            "https://github.com/kaelus707/tapamori/releasesX",
            "https://github.com.evil.example/kaelus707/tapamori/releases/",
            "https://github.com/kaelus707/other/releases/",
            "https://github.com/kaelus707/tapamori/releases/tag/v1 x",
            "https://github.com/kaelus707/tapamori/releases/\n",
            "https://github.com/kaelus707/tapamori/releases/\u{7f}",
            "https://github.com/kaelus707/Tapamori/releases/",
            "https://github.com/kaelus707/tapamori/releases/../../x/y",
            "https://github.com/kaelus707/tapamori/releases/tag/./v1",
        ] {
            assert_eq!(download_url(url), FALLBACK_URL, "{url:?}");
        }
    }

    #[test]
    fn outcome_rules() {
        let current = "0.8.0";
        let reply = |tag, url| {
            let body = serde_json::json!({ "tag_name": tag, "html_url": url });
            Ok((200, serde_json::to_vec(&body).unwrap()))
        };
        let release = |name: &str, url: &str| Release {
            version: parse_version(name).unwrap(),
            name: name.into(),
            url: url.into(),
            assets: vec![],
        };
        assert_eq!(
            outcome(reply("v0.9.0", RELEASE_URL), current),
            Outcome::Newer {
                latest: "0.9.0".into(),
                url: RELEASE_URL.into(),
                release: release("0.9.0", RELEASE_URL),
            }
        );
        for tag in ["v0.8.0", "v0.7.2"] {
            assert_eq!(outcome(reply(tag, RELEASE_URL), current), Outcome::Current);
        }
        assert_eq!(
            outcome(reply("v0.8.0", ""), "0.8.0-rc.1"),
            Outcome::Newer {
                latest: "0.8.0".into(),
                url: FALLBACK_URL.into(),
                release: release("0.8.0", ""),
            }
        );
        assert_eq!(outcome(Ok((404, vec![])), current), Outcome::NoRelease);
        for (status, error) in [(500, "GitHub answered 500. Try again later."), (302, "GitHub answered 302. Try again later.")] {
            assert_eq!(
                outcome(Ok((status, vec![])), current),
                Outcome::Failed(error.into())
            );
        }
        assert_eq!(
            outcome(reply("MARK-77", RELEASE_URL), current),
            Outcome::Failed("unreadable reply".into())
        );
        assert_eq!(
            outcome(Ok((200, b"not JSON".to_vec())), current),
            Outcome::Failed("unreadable reply".into())
        );
        assert_eq!(
            outcome(reply("v0.9.0", RELEASE_URL), "invalid"),
            Outcome::Failed("invalid current version".into())
        );
        assert_eq!(
            outcome(Err("timeout".into()), current),
            Outcome::Failed("timeout".into())
        );
    }

    /// A 0.9.0 outcome whose release has `assets`.
    fn newer(assets: Vec<Asset>) -> Outcome {
        Outcome::Newer {
            latest: "0.9.0".into(),
            url: RELEASE_URL.into(),
            release: Release {
                version: parse_version("0.9.0").unwrap(),
                name: "0.9.0".into(),
                url: RELEASE_URL.into(),
                assets,
            },
        }
    }

    #[test]
    fn prompt_offers_install_when_installable() {
        let base = format!("{DOWNLOAD_PREFIX}v0.9.0");
        let assets = release_at(&base).assets;
        assert_eq!(
            prompt(&newer(assets), "0.8.0"),
            (
                "Tapamori 0.9.0 is available. You have 0.8.0.\n\nYes installs it and restarts Tapamori. No opens the download page.".into(),
                Ask::YesNoCancel
            )
        );
    }

    #[test]
    fn update_error_names_http_status() {
        let failed = outcome(Ok((403, vec![])), "0.8.0");
        let (message, ask) = prompt(&failed, "0.8.0");
        assert!(message.contains("GitHub answered 403"), "{message}");
        assert!(!message.contains("internet"), "{message}");
        assert_eq!(ask, Ask::Error);
    }

    #[test]
    fn prompt_texts() {
        let cases = [
            (
                newer(vec![]),
                "Tapamori 0.9.0 is available. You have 0.8.0. Open the download page?",
                Ask::YesNo,
            ),
            (
                Outcome::Current,
                "You have the latest version (0.8.0).",
                Ask::Info,
            ),
            (
                Outcome::NoRelease,
                "No release has been published yet.",
                Ask::Info,
            ),
            (
                Outcome::Failed("timeout".into()),
                "Could not check for updates. Check the internet connection and try again.",
                Ask::Error,
            ),
        ];
        for (outcome, message, ask) in cases {
            assert_eq!(prompt(&outcome, "0.8.0"), (message.into(), ask));
        }
    }

    #[test]
    fn only_one_check_at_a_time() {
        let _guard = CHECK_TEST_LOCK.blocking_lock();
        let busy = try_begin().unwrap();
        assert!(try_begin().is_none());
        drop(busy);
        assert!(try_begin().is_some());
    }

    fn loopback_listener() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").unwrap()
    }

    fn fake_server(
        respond: impl FnOnce(TcpStream) + Send + 'static,
    ) -> (String, JoinHandle<String>) {
        let listener = loopback_listener();
        let url = format!("http://{}/repos/x", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            loop {
                let mut line = String::new();
                assert_ne!(
                    reader.read_line(&mut line).unwrap(),
                    0,
                    "incomplete request"
                );
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            respond(reader.into_inner());
            request
        });
        (url, server)
    }

    #[test]
    fn http_fetch_reads_status_body_and_sends_only_two_headers() {
        let (url, server) = fake_server(|mut stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
        });
        assert_eq!(fetch(&url, TIMEOUT), Ok((200, b"{}".to_vec())));
        let request = server.join().unwrap();
        let mut lines = request.lines();
        assert_eq!(lines.next(), Some("GET /repos/x HTTP/1.1"));
        let mut headers = Vec::new();
        for line in lines.take_while(|line| !line.is_empty()) {
            let (name, value) = line.split_once(':').unwrap();
            let name = name.to_ascii_lowercase();
            assert!(name != "cookie" && name != "authorization", "{name}");
            headers.push((name, value.trim()));
        }
        assert!(headers.contains(&(
            "user-agent".into(),
            concat!("Tapamori/", env!("CARGO_PKG_VERSION"))
        )));
        assert!(headers.contains(&("accept".into(), "application/vnd.github+json")));
    }

    #[test]
    fn http_fetch_reports_404() {
        let (url, server) = fake_server(|mut stream| {
            stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });
        assert_eq!(fetch(&url, TIMEOUT), Ok((404, vec![])));
        server.join().unwrap();
    }

    #[test]
    fn http_fetch_rejects_oversized_body() {
        let (url, server) = fake_server(|mut stream| {
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 307200\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            // The client may close the connection before the write completes.
            let _ = stream.write_all(&vec![b'x'; 300 * 1024]);
        });
        assert_eq!(
            fetch(&url, TIMEOUT),
            Err("reply larger than 256 KiB".into())
        );
        server.join().unwrap();
    }

    #[test]
    fn http_fetch_times_out() {
        let (release, wait) = mpsc::channel();
        let (request_seen, seen) = mpsc::channel();
        let (url, server) = fake_server(move |_stream| {
            request_seen.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(4));
        });
        let start = Instant::now();
        let result = fetch(&url, Duration::from_millis(300));
        let elapsed = start.elapsed();
        let _ = release.send(());
        assert_eq!(result, Err("timeout".into()));
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}: {result:?}");
        seen.recv_timeout(Duration::from_secs(1)).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn request_rejects_unlisted_urls() {
        for url in ["https://example.com", "https://example.com/x", DISCORD_TOKEN_URL] {
            assert_eq!(
                request("GET", url, &[], None, MAX_BODY, TIMEOUT),
                Err("update URL is not allowed".into()),
                "{url}"
            );
        }
    }

    #[test]
    fn request_posts_body_and_headers() {
        let (url, server) = fake_server(|mut stream| {
            // Drain the body (unless the header reader already buffered it) so close does not reset.
            stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
            let _ = std::io::Read::read(&mut stream, &mut [0; 16]);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });
        assert_eq!(
            request("POST", &url, &[("Content-Type", "text/plain")], Some(b"a=1"), 2, TIMEOUT),
            Ok((200, b"ok".to_vec()))
        );
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /repos/x HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("Content-Type: text/plain\r\n"), "{request}");
        assert!(request.contains("Content-Length: 3\r\n"), "{request}");
        assert!(!request.to_ascii_lowercase().contains("accept:"), "{request}");
    }

    #[test]
    fn allow_list_rules() {
        assert!(allowed(API_URL));
        assert!(allowed(DISCORD_TOKEN_URL));
        assert!(allowed("https://github.com/kaelus707/tapamori/releases/download/v1.0.0/tapamori.exe"));
        for url in [
            "https://example.com",
            "https://discord.com/api/oauth2/token/x",
            "https://github.com/kaelus707/tapamori/releases/download/../../x",
            "https://github.com/kaelus707/tapamori/releases/download/%2e%2e/%2e%2e/x",
            "https://github.com/kaelus707/tapamori/releases/download/v1/a b",
            "https://github.com/kaelus707/tapamori/releases/tag/v1",
        ] {
            assert!(!allowed(url), "{url}");
        }
    }

    #[test]
    fn http_fetch_refused() {
        let listener = loopback_listener();
        let address = listener.local_addr().unwrap();
        drop(listener);
        assert!(fetch(&format!("http://{address}/"), TIMEOUT).is_err());
    }

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tapamori-update-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    /// Serves `files` by path on loopback, one request per connection, until the test binary ends.
    fn file_server(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let listener = loopback_listener();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                }
                let _ = match files.iter().find(|(name, _)| *name == path) {
                    Some((_, body)) => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .and_then(|()| stream.write_all(body)),
                    None => stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    ),
                };
            }
        });
        base
    }

    fn sha_line(bytes: &[u8]) -> Vec<u8> {
        let hex: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        format!("{hex}  tapamori.exe\n").into_bytes()
    }

    fn release_at(base: &str) -> Release {
        Release {
            version: parse_version("99.0.0").unwrap(),
            name: "99.0.0".into(),
            url: String::new(),
            assets: vec![
                Asset { name: "tapamori.exe".into(), url: format!("{base}/tapamori.exe") },
                Asset { name: "tapamori.exe.sha256".into(), url: format!("{base}/tapamori.exe.sha256") },
            ],
        }
    }


    fn no_spawn(_: &Path) -> std::io::Result<()> {
        panic!("spawned")
    }

    fn assert_untouched(dir: &Path, exe: &Path) {
        assert_eq!(fs::read(exe).unwrap(), b"MZold");
        assert!(!dir.join("tapamori.exe.new").exists());
        assert!(!dir.join("tapamori.exe.old").exists());
    }

    #[test]
    fn parse_release_reads_assets() {
        let body = br#"{"tag_name":"v0.22.0","assets":[
            {"name":"tapamori.exe","browser_download_url":"https://github.com/kaelus707/tapamori/releases/download/v0.22.0/tapamori.exe"},
            {"name":"no-url"},
            {"name":"tapamori.exe.sha256","browser_download_url":"https://github.com/kaelus707/tapamori/releases/download/v0.22.0/tapamori.exe.sha256"}
        ]}"#;
        let release = parse_release(body).unwrap();
        assert_eq!(
            release.assets,
            vec![
                Asset {
                    name: "tapamori.exe".into(),
                    url: format!("{DOWNLOAD_PREFIX}v0.22.0/tapamori.exe")
                },
                Asset {
                    name: "tapamori.exe.sha256".into(),
                    url: format!("{DOWNLOAD_PREFIX}v0.22.0/tapamori.exe.sha256")
                },
            ]
        );
        assert_eq!(parse_release(br#"{"tag_name":"v1.0.0","assets":7}"#).unwrap().assets, vec![]);
    }

    #[test]
    fn installable_needs_both_assets_and_allowed_prefix() {
        let github = format!("{DOWNLOAD_PREFIX}v0.22.0");
        assert_eq!(
            installable(&release_at(&github)),
            Some((format!("{github}/tapamori.exe"), format!("{github}/tapamori.exe.sha256")))
        );
        assert!(installable(&release_at("http://127.0.0.1:1")).is_some(), "loopback in test builds");
        let mut missing = release_at(&github);
        missing.assets.pop();
        assert_eq!(installable(&missing), None);
        for base in [
            "https://example.com",
            "http://github.com/kaelus707/tapamori/releases/download/v1",
            "https://github.com/kaelus707/other/releases/download/v1",
            "https://github.com/kaelus707/tapamori/releases/download/..",
            "https://github.com/kaelus707/tapamori/releases/download/%2e%2e/%2E%2E",
            "https://github.com/kaelus707/tapamori/releases/download/v1 x",
            "http://127.0.0.2:1",
        ] {
            assert_eq!(installable(&release_at(base)), None, "{base}");
        }
    }

    #[test]
    fn parse_sha_line_accepts_hash_two_spaces_name() {
        let hex = "0123456789abcdef".repeat(4);
        let expected: [u8; 32] = std::array::from_fn(|i| [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef][i % 8]);
        assert_eq!(parse_sha_line(&format!("{hex}  tapamori.exe\n")), Some(expected));
        assert_eq!(parse_sha_line(&format!("{}  tapamori.exe\r\n", hex.to_uppercase())), Some(expected));
        assert_eq!(parse_sha_line(&format!("\n{hex}  tapamori.exe\n\n")), Some(expected));
        assert_eq!(parse_sha_line(&format!("{hex} *tapamori.exe\n")), Some(expected), "binary-mode marker");
        assert_eq!(parse_sha_line(&format!("{hex} **tapamori.exe\n")), None);
        assert_eq!(parse_sha_line(&format!("{hex} *other.exe\n")), None);
        for line in [
            String::new(),
            "abc  tapamori.exe".into(),
            format!("{}  tapamori.exe", &hex[..62]),
            format!("{}g  tapamori.exe", &hex[..63]),
            format!("+{}  tapamori.exe", &hex[..63]),
            format!("{hex}0  tapamori.exe"),
            hex.clone(),
            format!("{hex}  other.exe"),
            format!("{hex}  tapamori.exe extra"),
            format!("{hex}  tapamori.exe\n{hex}  tapamori.exe\n"),
        ] {
            assert_eq!(parse_sha_line(&line), None, "{line:?}");
        }
    }

    #[test]
    fn download_caps_size_and_writes_file() {
        let dir = temp_dir();
        let base = file_server(vec![("/a", b"0123456789".to_vec())]);
        let dest = dir.join("a");
        assert_eq!(download(&format!("{base}/a"), &dest, 10), Ok(()));
        assert_eq!(fs::read(&dest).unwrap(), b"0123456789");
        crate::acl::assert_private(&dest);

        let small = dir.join("small");
        assert!(download(&format!("{base}/a"), &small, 9).is_err());
        assert!(!small.exists(), "a capped download leaves no file");
        let missing = dir.join("missing");
        assert_eq!(download(&format!("{base}/nope"), &missing, 10), Err("HTTP 404".into()));
        assert!(!missing.exists());
        assert_eq!(
            download("https://example.com/x", &dir.join("x"), 10),
            Err("update URL is not allowed".into())
        );
        assert_eq!(
            download(&format!("{base}/a"), &dir.join("no-such-folder").join("a"), 10),
            Err(NO_WRITE.into())
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_reports_an_unwritable_folder() {
        let _guard = INSTALL_TEST_LOCK.lock().unwrap();
        let dir = temp_dir();
        let base = file_server(vec![
            ("/tapamori.exe", b"MZnew".to_vec()),
            ("/tapamori.exe.sha256", sha_line(b"MZnew")),
        ]);
        assert_eq!(
            install(&release_at(&base), &dir.join("gone").join("tapamori.exe"), &no_spawn),
            Err("Tapamori cannot write to its folder. Move tapamori.exe to a folder you can write to.".into())
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `fs::rename`, except for the listed (from, to) pairs, which fail.
    fn rename_failing(fail: Vec<(PathBuf, PathBuf)>) -> impl Fn(&Path, &Path) -> std::io::Result<()> {
        move |from, to| {
            if fail.iter().any(|(f, t)| f == from && t == to) {
                Err(std::io::Error::other("injected"))
            } else {
                fs::rename(from, to)
            }
        }
    }

    fn no_link(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("no links"))
    }

    fn real_link(from: &Path, to: &Path) -> std::io::Result<()> {
        fs::hard_link(from, to)
    }

    fn swap_dir() -> (PathBuf, PathBuf, PathBuf) {
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        let new = dir.join("tapamori.exe.new");
        fs::write(&exe, b"MZold").unwrap();
        fs::write(&new, b"MZnew").unwrap();
        (dir, exe, new)
    }

    #[test]
    fn swap_with_link_never_removes_the_exe_name() {
        let (dir, exe, new) = swap_dir();
        let seen = std::cell::RefCell::new(Vec::new());
        let rename = |from: &Path, to: &Path| {
            let result = fs::rename(from, to);
            seen.borrow_mut().push(exe.exists());
            result
        };
        let spawn = |_: &Path| Ok(());
        assert_eq!(swap_with(&exe, &new, &spawn, &rename, &real_link), Ok(()));
        assert!(!seen.borrow().is_empty() && seen.borrow().iter().all(|&present| present));
        assert_eq!(fs::read(&exe).unwrap(), b"MZnew");
        assert_eq!(fs::read(dir.join("tapamori.exe.old")).unwrap(), b"MZold");
        assert!(!new.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_with_link_falls_back_when_moving_in_fails() {
        let (dir, exe, new) = swap_dir();
        let failed = std::cell::Cell::new(false);
        // Only the first new→exe rename, the one after the link, fails.
        let rename = |from: &Path, to: &Path| {
            if from == new && to == exe && !failed.replace(true) {
                return Err(std::io::Error::other("injected"));
            }
            fs::rename(from, to)
        };
        let spawn = |_: &Path| Ok(());
        assert_eq!(swap_with(&exe, &new, &spawn, &rename, &real_link), Ok(()));
        assert!(failed.get());
        assert_eq!(fs::read(&exe).unwrap(), b"MZnew");
        assert_eq!(fs::read(dir.join("tapamori.exe.old")).unwrap(), b"MZold");
        assert!(!new.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_skips_the_link_for_a_read_only_exe() {
        let (dir, exe, new) = swap_dir();
        let set_read_only = |path: &Path, on: bool| {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(on);
            fs::set_permissions(path, permissions).unwrap();
        };
        set_read_only(&exe, true);
        let linked = std::cell::Cell::new(false);
        let link = |from: &Path, to: &Path| {
            linked.set(true);
            fs::hard_link(from, to)
        };
        let spawn = |_: &Path| Ok(());
        let result = swap_with(&exe, &new, &spawn, &|a, b| fs::rename(a, b), &link);
        let old = dir.join("tapamori.exe.old");
        if old.exists() {
            set_read_only(&old, false);
        }
        assert_eq!(result, Ok(()));
        assert!(!linked.get());
        assert_eq!(fs::read(&exe).unwrap(), b"MZnew");
        assert_eq!(fs::read(&old).unwrap(), b"MZold");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_with_link_rolls_back_when_spawn_fails() {
        let (dir, exe, new) = swap_dir();
        let spawn = |_: &Path| Err(std::io::Error::other("no"));
        assert_eq!(
            swap_with(&exe, &new, &spawn, &|a, b| fs::rename(a, b), &real_link),
            Err("Could not start the new version. Nothing was changed.".into())
        );
        assert_untouched(&dir, &exe);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_with_link_replaces_a_stale_old() {
        let (dir, exe, new) = swap_dir();
        fs::write(dir.join("tapamori.exe.old"), b"MZstale").unwrap();
        let spawn = |_: &Path| Ok(());
        assert_eq!(swap_with(&exe, &new, &spawn, &|a, b| fs::rename(a, b), &real_link), Ok(()));
        assert_eq!(fs::read(dir.join("tapamori.exe.old")).unwrap(), b"MZold");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_keeps_old_and_new_when_the_restore_fails() {
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        let new = dir.join("tapamori.exe.new");
        let old = dir.join("tapamori.exe.old");
        fs::write(&exe, b"MZold").unwrap();
        fs::write(&new, b"MZnew").unwrap();
        let rename = rename_failing(vec![(new.clone(), exe.clone()), (old.clone(), exe.clone())]);
        assert_eq!(
            swap_with(&exe, &new, &no_spawn, &rename, &no_link),
            Err("Could not replace tapamori.exe. Rename tapamori.exe.old back to tapamori.exe.".into())
        );
        assert_eq!(fs::read(&old).unwrap(), b"MZold");
        assert_eq!(fs::read(&new).unwrap(), b"MZnew");
        assert!(!exe.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_restores_when_moving_in_fails() {
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        let new = dir.join("tapamori.exe.new");
        fs::write(&exe, b"MZold").unwrap();
        fs::write(&new, b"MZnew").unwrap();
        let rename = rename_failing(vec![(new.clone(), exe.clone())]);
        assert_eq!(
            swap_with(&exe, &new, &no_spawn, &rename, &no_link),
            Err("Could not replace tapamori.exe. Nothing was changed.".into())
        );
        assert_untouched(&dir, &exe);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn spawn_failure_with_a_failed_restore_says_so() {
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        let new = dir.join("tapamori.exe.new");
        let old = dir.join("tapamori.exe.old");
        fs::write(&exe, b"MZold").unwrap();
        fs::write(&new, b"MZnew").unwrap();
        let rename = rename_failing(vec![(old.clone(), exe.clone())]);
        let spawn = |_: &Path| Err(std::io::Error::other("no"));
        assert_eq!(
            swap_with(&exe, &new, &spawn, &rename, &no_link),
            Err("Could not replace tapamori.exe. Rename tapamori.exe.old back to tapamori.exe.".into())
        );
        assert_eq!(fs::read(&old).unwrap(), b"MZold");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hash_mismatch_deletes_new_and_changes_nothing() {
        let _guard = INSTALL_TEST_LOCK.lock().unwrap();
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        fs::write(&exe, b"MZold").unwrap();
        let base = file_server(vec![
            ("/tapamori.exe", b"MZnew".to_vec()),
            ("/tapamori.exe.sha256", sha_line(b"MZother")),
        ]);
        assert_eq!(
            install(&release_at(&base), &exe, &no_spawn),
            Err("The download was damaged. Nothing was changed.".into())
        );
        assert_untouched(&dir, &exe);
        assert_eq!(
            install_state(),
            InstallState::Failed("The download was damaged. Nothing was changed.".into())
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn not_mz_is_rejected() {
        let _guard = INSTALL_TEST_LOCK.lock().unwrap();
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        fs::write(&exe, b"MZold").unwrap();
        let base = file_server(vec![
            ("/tapamori.exe", b"XXnew".to_vec()),
            ("/tapamori.exe.sha256", sha_line(b"XXnew")),
        ]);
        assert_eq!(
            install(&release_at(&base), &exe, &no_spawn),
            Err("The download was damaged. Nothing was changed.".into())
        );
        assert_untouched(&dir, &exe);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_refuses_same_or_older_and_failed_downloads() {
        let _guard = INSTALL_TEST_LOCK.lock().unwrap();
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        fs::write(&exe, b"MZold").unwrap();
        let base = file_server(vec![("/tapamori.exe", b"MZnew".to_vec())]);
        let mut release = release_at(&base);
        release.version = parse_version(env!("CARGO_PKG_VERSION")).unwrap();
        assert_eq!(install(&release, &exe, &no_spawn), Err("Tapamori is already up to date.".into()));
        // No .sha256 on the server.
        assert_eq!(
            install(&release_at(&base), &exe, &no_spawn),
            Err("Could not download the update.".into())
        );
        assert_untouched(&dir, &exe);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_downloads_verifies_and_restarts() {
        let _guard = INSTALL_TEST_LOCK.lock().unwrap();
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        fs::write(&exe, b"MZold").unwrap();
        let base = file_server(vec![
            ("/tapamori.exe", b"MZnew".to_vec()),
            ("/tapamori.exe.sha256", sha_line(b"MZnew")),
        ]);
        let spawned = std::cell::RefCell::new(Vec::new());
        let spawn = |path: &Path| {
            spawned.borrow_mut().push(path.to_owned());
            Ok(())
        };
        assert_eq!(install(&release_at(&base), &exe, &spawn), Ok(()));
        assert_eq!(fs::read(&exe).unwrap(), b"MZnew");
        assert_eq!(fs::read(dir.join("tapamori.exe.old")).unwrap(), b"MZold");
        assert!(!dir.join("tapamori.exe.new").exists());
        assert_eq!(*spawned.borrow(), vec![exe.clone()]);
        assert_eq!(install_state(), InstallState::Installing);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_renames_and_spawns_new() {
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        let new = dir.join("tapamori.exe.new");
        fs::write(&exe, b"MZold").unwrap();
        fs::write(&new, b"MZnew").unwrap();
        fs::write(dir.join("tapamori.exe.old"), b"stale").unwrap();
        let spawned = std::cell::RefCell::new(Vec::new());
        let spawn = |path: &Path| {
            spawned.borrow_mut().push(path.to_owned());
            Ok(())
        };
        assert_eq!(swap_with(&exe, &new, &spawn, &|a, b| fs::rename(a, b), &no_link), Ok(()));
        assert_eq!(fs::read(&exe).unwrap(), b"MZnew");
        assert_eq!(fs::read(dir.join("tapamori.exe.old")).unwrap(), b"MZold");
        assert!(!new.exists());
        assert_eq!(*spawned.borrow(), vec![exe.clone()]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_rolls_back_when_spawn_fails() {
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        let new = dir.join("tapamori.exe.new");
        fs::write(&exe, b"MZold").unwrap();
        fs::write(&new, b"MZnew").unwrap();
        let spawn = |_: &Path| Err(std::io::Error::other("no"));
        assert_eq!(
            swap_with(&exe, &new, &spawn, &|a, b| fs::rename(a, b), &no_link),
            Err("Could not start the new version. Nothing was changed.".into())
        );
        assert_untouched(&dir, &exe);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cleanup_old_removes_old_file() {
        let dir = temp_dir();
        let exe = dir.join("tapamori.exe");
        let old = dir.join("tapamori.exe.old");
        fs::write(&old, b"MZold").unwrap();
        assert!(cleanup_old(&exe));
        assert!(!old.exists());
        assert!(cleanup_old(&exe), "nothing to delete counts as done");
        fs::write(&old, b"MZold").unwrap();
        // Without delete sharing the file cannot go, as while the old process still runs.
        let locked = fs::OpenOptions::new().read(true).share_mode(1).open(&old).unwrap();
        assert!(!cleanup_old(&exe));
        drop(locked);
        assert!(cleanup_old(&exe));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn http_fetch_does_not_follow_redirects() {
        let redirect_target = loopback_listener();
        redirect_target.set_nonblocking(true).unwrap();
        let target_address = redirect_target.local_addr().unwrap();
        let (url, server) = fake_server(move |mut stream| {
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://{target_address}/redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).unwrap();
        });
        assert_eq!(fetch(&url, TIMEOUT), Ok((302, vec![])));
        server.join().unwrap();
        assert_eq!(
            redirect_target.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
