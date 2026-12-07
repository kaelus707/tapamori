use std::{
    cell::UnsafeCell,
    ffi::c_void,
    mem::size_of,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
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

#[derive(Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    pub name: String,
    pub url: String,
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
    })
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
    Newer { latest: String, url: String },
    Current,
    NoRelease,
    Failed(String),
}

pub fn outcome(response: Result<(u16, Vec<u8>), String>, current: &str) -> Outcome {
    let body = match response {
        Err(error) => return Outcome::Failed(error),
        Ok((404, _)) => return Outcome::NoRelease,
        Ok((200, body)) => body,
        Ok((status, _)) => return Outcome::Failed(format!("HTTP {status}")),
    };
    let Some(release) = parse_release(&body) else {
        return Outcome::Failed("unreadable reply".into());
    };
    let Some(current) = parse_version(current) else {
        return Outcome::Failed("invalid current version".into());
    };
    if release.version > current {
        Outcome::Newer {
            latest: release.name,
            url: download_url(&release.url).into(),
        }
    } else {
        Outcome::Current
    }
}

#[derive(Debug, PartialEq)]
pub enum Ask {
    YesNo,
    Info,
    Error,
}

pub fn prompt(outcome: &Outcome, current: &str) -> (String, Ask) {
    match outcome {
        Outcome::Newer { latest, .. } => (
            format!("Tapamori {latest} is available. You have {current}. Open the download page?"),
            Ask::YesNo,
        ),
        Outcome::Current => (
            format!("You have the latest version ({current})."),
            Ask::Info,
        ),
        Outcome::NoRelease => ("No release has been published yet.".into(), Ask::Info),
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

// Task 6 reaches it through discord_rpc::spawn; drop this allow then.
#[allow(dead_code)]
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
        || url.strip_prefix(DOWNLOAD_PREFIX).is_some_and(|rest| {
            !rest.contains("..") && !rest.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        })
}

static CHECKING: AtomicBool = AtomicBool::new(false);

// Route tests and the update unit test share the process-wide gate.
#[cfg(test)]
pub(crate) static CHECK_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )
        .map_err(winhttp_error)?;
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

        let mut body = Vec::new();
        let buffer = (*context).buffer.get();
        loop {
            // Read one byte past the limit to distinguish EOF at the limit from an oversized reply.
            let limit = (max - body.len() + 1).min(READ_CHUNK);
            WinHttpReadData(request.0, buffer.cast(), limit as u32, null_mut())
                .map_err(winhttp_error)?;
            let size = wait_for_completion(&completed, phase_timeout)?;
            if size == 0 {
                return Ok((status, body));
            }
            if body.len() + size > max {
                return Err(format!("reply larger than {} KiB", max.div_ceil(1024)));
            }
            // The read callback has completed, so the buffer can be read until the next call.
            body.extend_from_slice(&(&*buffer)[..size]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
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
        assert_eq!(
            outcome(reply("v0.9.0", RELEASE_URL), current),
            Outcome::Newer {
                latest: "0.9.0".into(),
                url: RELEASE_URL.into()
            }
        );
        for tag in ["v0.8.0", "v0.7.2"] {
            assert_eq!(outcome(reply(tag, RELEASE_URL), current), Outcome::Current);
        }
        assert_eq!(
            outcome(reply("v0.8.0", ""), "0.8.0-rc.1"),
            Outcome::Newer {
                latest: "0.8.0".into(),
                url: FALLBACK_URL.into()
            }
        );
        assert_eq!(outcome(Ok((404, vec![])), current), Outcome::NoRelease);
        for (status, error) in [(500, "HTTP 500"), (302, "HTTP 302")] {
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

    #[test]
    fn prompt_texts() {
        let cases = [
            (
                Outcome::Newer {
                    latest: "0.9.0".into(),
                    url: RELEASE_URL.into(),
                },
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
