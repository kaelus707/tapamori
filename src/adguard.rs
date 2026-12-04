use std::{fmt, sync::Arc, time::Duration};

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use tokio::{
    sync::{watch, Mutex},
    task,
    time::{self, MissedTickBehavior},
};
use ureq::http::{header, Response, StatusCode};

#[derive(Clone, PartialEq)]
pub struct AdguardSettings {
    pub base: String,
    pub auth: Option<String>,
}

impl fmt::Debug for AdguardSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdguardSettings")
            .field("base", &self.base)
            .field("auth", &"***")
            .finish()
    }
}

pub fn auth_header(username: Option<&str>, password: Option<&str>) -> Option<String> {
    if username.is_none() && password.is_none() {
        return None;
    }
    let credentials = format!("{}:{}", username.unwrap_or(""), password.unwrap_or(""));
    Some(format!("Basic {}", STANDARD.encode(credentials)))
}

#[derive(Debug, Clone, PartialEq)]
pub enum AdguardError {
    Unreachable(String),
    Timeout,
    /// The settings differ from the ones the caller approved; nothing was sent.
    Changed,
}

impl fmt::Display for AdguardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(reason) => f.write_str(reason),
            Self::Timeout => f.write_str("HTTP request timed out"),
            Self::Changed => f.write_str("AdGuard settings changed"),
        }
    }
}

pub struct Timing {
    pub poll: Duration,
    pub timeout: Duration,
    pub connect: Duration,
}

impl Timing {
    pub const REAL: Self = Self {
        poll: Duration::from_secs(5),
        timeout: Duration::from_secs(3),
        connect: Duration::from_secs(1),
    };

    #[cfg(test)]
    pub const FAST: Self = Self {
        poll: Duration::from_millis(200),
        timeout: Duration::from_millis(300),
        connect: Duration::from_millis(100),
    };
}

#[derive(Clone)]
pub struct AdguardHandle {
    settings: watch::Sender<Option<Arc<Session>>>,
    state: watch::Sender<Option<bool>>,
    agent: ureq::Agent,
    timeout: Duration,
}

struct Session {
    settings: AdguardSettings,
    // Keep a poll from publishing a status read before an overlapping toggle.
    io: Arc<Mutex<()>>,
}

impl AdguardHandle {
    pub fn configure(&self, mut settings: Option<AdguardSettings>) {
        if let Some(settings) = &mut settings {
            settings
                .base
                .truncate(settings.base.trim_end_matches('/').len());
        }
        self.settings.send_if_modified(|current| {
            if current.as_ref().map(|session| &session.settings) == settings.as_ref() {
                return false;
            }
            *current = settings.map(|settings| {
                Arc::new(Session {
                    settings,
                    io: Arc::default(),
                })
            });
            set_state(&self.state, None);
            true
        });
    }

    pub fn current(&self) -> Option<bool> {
        *self.state.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<Option<bool>> {
        self.state.subscribe()
    }

    pub fn settings(&self) -> Option<AdguardSettings> {
        self.settings.borrow().as_ref().map(|session| session.settings.clone())
    }

    /// With `approved`, answers `Changed` instead of toggling a server with other settings.
    pub async fn toggle(&self, approved: Option<&AdguardSettings>) -> Result<bool, AdguardError> {
        let changed = |configured: &Option<Arc<Session>>| {
            approved.is_some_and(|a| configured.as_ref().map(|s| &s.settings) != Some(a))
        };
        let session = {
            let configured = self.settings.borrow();
            if changed(&configured) {
                return Err(AdguardError::Changed);
            }
            configured.clone().ok_or_else(|| {
                AdguardError::Unreachable("AdGuard Home is not configured".into())
            })?
        };
        let deadline = std::time::Instant::now() + self.timeout;
        let result = time::timeout(self.timeout, async {
            let io = session.io.clone().lock_owned().await;
            let known = {
                let configured = self.settings.borrow();
                if changed(&configured) {
                    return Err(AdguardError::Changed);
                }
                if !is_active(&configured, &session) {
                    return Err(AdguardError::Unreachable("AdGuard settings changed".into()));
                }
                self.current()
            };
            let handle = self.clone();
            let target = session.clone();
            let job = task::spawn_blocking(move || {
                let result = toggle_blocking(&handle.agent, &target.settings, known, deadline);
                // Published here, under `io`: a caller that stops waiting (a macro deadline)
                // must not leave the state from before the POST cached for the next toggle.
                handle.publish(&target, result.as_ref().ok().copied());
                (Some(io), result)
            });
            let (_io, result) = job.await.unwrap_or_else(|_| {
                self.publish(&session, None);
                let failed = AdguardError::Unreachable("AdGuard request task failed".into());
                (None, Err(failed))
            });
            result
        })
        .await;

        match result {
            Ok(result) => result,
            Err(_) => {
                self.publish(&session, None);
                Err(AdguardError::Timeout)
            }
        }
    }

    fn publish(&self, session: &Arc<Session>, value: Option<bool>) {
        let configured = self.settings.borrow();
        if is_active(&configured, session) {
            set_state(&self.state, value);
        }
    }
}

pub fn spawn_with(t: Timing) -> AdguardHandle {
    let (settings, settings_rx) = watch::channel(None);
    let (state, _) = watch::channel(None);
    let agent = agent(&t);
    tokio::spawn(poll(settings_rx, state.clone(), agent.clone(), t.poll));
    AdguardHandle {
        settings,
        state,
        agent,
        timeout: t.timeout,
    }
}

pub fn spawn() -> AdguardHandle {
    spawn_with(Timing::REAL)
}

fn is_active(settings: &Option<Arc<Session>>, session: &Arc<Session>) -> bool {
    settings
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, session))
}

fn set_state(state: &watch::Sender<Option<bool>>, value: Option<bool>) {
    state.send_if_modified(|current| {
        if *current == value {
            return false;
        }
        *current = value;
        true
    });
}

async fn poll(
    mut settings: watch::Receiver<Option<Arc<Session>>>,
    state: watch::Sender<Option<bool>>,
    agent: ureq::Agent,
    period: Duration,
) {
    let mut ticks = time::interval(period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut previous: Option<(Arc<Session>, bool)> = None;
    loop {
        tokio::select! {
            biased;
            changed = settings.changed() => {
                if changed.is_err() {
                    return;
                }
                ticks.reset();
            }
            _ = ticks.tick() => {}
        }
        let session = settings.borrow_and_update().clone();
        let Some(session) = session else {
            previous = None;
            continue;
        };
        // Leave the notification pending for the next iteration when a new target arrives.
        let mut changes = settings.clone();
        let (_io, result) = tokio::select! {
            biased;
            _ = changes.changed() => continue,
            response = async {
                let io = session.io.clone().lock_owned().await;
                let target = session.clone();
                let agent = agent.clone();
                task::spawn_blocking(move || {
                    let result = status(&agent, &target.settings).map_err(|e| e.to_string());
                    (Some(io), result)
                })
                .await
                .unwrap_or_else(|_| (None, Err("AdGuard request task failed".into())))
            } => response,
        };
        let configured = settings.borrow();
        if is_active(&configured, &session) {
            let was_ok = previous
                .as_ref()
                .filter(|(target, _)| Arc::ptr_eq(target, &session))
                .map(|(_, ok)| *ok);
            set_state(&state, result.as_ref().ok().copied());
            if let Some(line) = outage_line(was_ok, &result) {
                crate::logln!("{line}");
            }
            previous = Some((session, result.is_ok()));
        }
    }
}

fn parse_status(body: &str) -> Result<bool, String> {
    let json: Value = serde_json::from_str(body).map_err(|_| "invalid status JSON".to_owned())?;
    json["protection_enabled"]
        .as_bool()
        .ok_or_else(|| "status is missing boolean protection_enabled".into())
}

fn protection_body(enabled: bool) -> String {
    format!(r#"{{"enabled":{enabled}}}"#)
}

fn outage_line(was_ok: Option<bool>, now: &Result<bool, String>) -> Option<String> {
    match (was_ok, now) {
        (None | Some(true), Err(error)) => Some(format!("[adguard] not reachable: {error}")),
        (Some(false), Ok(_)) => Some("[adguard] reachable again".into()),
        _ => None,
    }
}

fn agent(t: &Timing) -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(t.timeout))
            // Windows retries a refused connect for ~2 s; without its own limit the global deadline wins.
            .timeout_connect(Some(t.connect))
            .max_redirects(0)
            .proxy(None)
            .http_status_as_error(false)
            .build(),
    )
}

fn ok_response(
    response: Result<Response<ureq::Body>, ureq::Error>,
) -> Result<Response<ureq::Body>, AdguardError> {
    // Avoid exposing request details or server-supplied response text.
    let response = response.map_err(|error| match error {
        ureq::Error::Timeout(ureq::Timeout::Connect | ureq::Timeout::Resolve)
        | ureq::Error::ConnectionFailed
        | ureq::Error::HostNotFound => AdguardError::Unreachable("HTTP connect failed".into()),
        ureq::Error::Timeout(_) => AdguardError::Timeout,
        ureq::Error::Io(error) => {
            AdguardError::Unreachable(format!("HTTP I/O error ({:?})", error.kind()))
        }
        _ => AdguardError::Unreachable("HTTP request failed".into()),
    })?;
    if response.status() != StatusCode::OK {
        let status = response.status().as_u16();
        return Err(AdguardError::Unreachable(format!("HTTP {status}")));
    }
    Ok(response)
}

fn status(agent: &ureq::Agent, s: &AdguardSettings) -> Result<bool, AdguardError> {
    let unreachable = |reason: &str| AdguardError::Unreachable(reason.into());
    let mut req = agent.get(format!("{}/control/status", s.base));
    if let Some(auth) = &s.auth {
        req = req.header(header::AUTHORIZATION, auth.as_str());
    }
    let body = ok_response(req.call())?
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_to_string()
        .map_err(|_| unreachable("could not read status body (64 KiB limit)"))?;
    parse_status(&body).map_err(|reason| unreachable(&reason))
}

fn toggle_blocking(
    agent: &ureq::Agent,
    s: &AdguardSettings,
    known: Option<bool>,
    deadline: std::time::Instant,
) -> Result<bool, AdguardError> {
    let current = match known {
        Some(value) => value,
        None => status(agent, s)?,
    };
    // The press has already failed on the paired device past its deadline: never toggle then.
    let remaining = deadline
        .checked_duration_since(std::time::Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or(AdguardError::Timeout)?;
    let mut req = agent
        .post(format!("{}/control/protection", s.base))
        .config()
        .timeout_global(Some(remaining))
        .build()
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(auth) = &s.auth {
        req = req.header(header::AUTHORIZATION, auth.as_str());
    }
    ok_response(req.send(protection_body(!current)))?;
    status(agent, s)
}

#[cfg(test)]
pub mod fake {
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    use axum::{
        body,
        extract::{Request, State},
        http::{header, Method, StatusCode},
        response::{IntoResponse, Response},
        routing::{get, post},
        Json, Router,
    };
    use serde_json::{json, Value};
    use tokio::{net::TcpListener, task::JoinHandle, time};

    type Seen = (String, String, Option<String>, String);

    struct Shared {
        expected_auth: Option<String>,
        requests: Vec<(Seen, Option<String>)>,
        protection: bool,
        delay: Duration,
        redirect: bool,
    }

    pub struct FakeAdguard {
        pub url: String,
        shared: Arc<Mutex<Shared>>,
        listener: JoinHandle<()>,
    }

    pub async fn start(addr: &str, login: Option<(&str, &str)>) -> FakeAdguard {
        let listener = TcpListener::bind(addr).await.expect("bind fake AdGuard");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Mutex::new(Shared {
            expected_auth: login
                .map(|(user, pass)| super::auth_header(Some(user), Some(pass)).unwrap()),
            requests: Vec::new(),
            protection: true,
            delay: Duration::ZERO,
            redirect: false,
        }));
        let app = Router::new()
            .route("/control/status", get(handle))
            .route("/control/protection", post(handle))
            .route("/agh/control/status", get(handle))
            .route("/agh/control/protection", post(handle))
            .route("/elsewhere", get(handle))
            .with_state(shared.clone());
        let listener = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("serve fake AdGuard");
        });
        FakeAdguard {
            url,
            shared,
            listener,
        }
    }

    impl FakeAdguard {
        pub fn seen(&self) -> Vec<Seen> {
            self.shared
                .lock()
                .unwrap()
                .requests
                .iter()
                .map(|(seen, _)| seen.clone())
                .collect()
        }

        pub fn auth_seen(&self) -> Vec<Option<String>> {
            self.shared
                .lock()
                .unwrap()
                .requests
                .iter()
                .map(|(_, auth)| auth.clone())
                .collect()
        }

        pub fn set_delay(&self, delay: Duration) {
            self.shared.lock().unwrap().delay = delay;
        }

        pub fn set_redirect(&self, redirect: bool) {
            self.shared.lock().unwrap().redirect = redirect;
        }

        pub fn protection(&self) -> bool {
            self.shared.lock().unwrap().protection
        }
    }

    impl Drop for FakeAdguard {
        fn drop(&mut self) {
            self.listener.abort();
        }
    }

    async fn handle(State(shared): State<Arc<Mutex<Shared>>>, req: Request) -> Response {
        let (parts, body) = req.into_parts();
        let Ok(body) = body::to_bytes(body, 64 * 1024).await else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let auth = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let content_type = parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let path = parts.uri.path();
        let delay = {
            let mut shared = shared.lock().unwrap();
            shared.requests.push((
                (
                    parts.method.to_string(),
                    path.into(),
                    content_type,
                    String::from_utf8_lossy(&body).into_owned(),
                ),
                auth.clone(),
            ));
            shared.delay
        };
        if !delay.is_zero() {
            time::sleep(delay).await;
        }
        let mut shared = shared.lock().unwrap();
        if shared.expected_auth.is_some() && shared.expected_auth != auth {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if parts.method == Method::POST {
            if let Some(enabled) = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|json| json["enabled"].as_bool())
            {
                shared.protection = enabled;
                return StatusCode::OK.into_response();
            }
            return StatusCode::BAD_REQUEST.into_response();
        }
        if path != "/elsewhere" && shared.redirect {
            return (StatusCode::FOUND, [(header::LOCATION, "/elsewhere")]).into_response();
        }
        Json(json!({"protection_enabled": shared.protection, "running": true})).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{net::TcpListener, task, time};

    #[test]
    fn auth_header_is_basic_base64() {
        for (username, password, expected) in [
            (Some("admin"), Some("pa:ss"), Some("Basic YWRtaW46cGE6c3M=")),
            (Some("admin"), None, Some("Basic YWRtaW46")),
            (None, Some("x"), Some("Basic Ong=")),
            (Some("admin"), Some("ünï"), Some("Basic YWRtaW46w7xuw68=")),
            (None, None, None),
        ] {
            assert_eq!(auth_header(username, password).as_deref(), expected);
        }
    }

    #[test]
    fn parse_status_reads_protection() {
        assert_eq!(
            parse_status(r#"{"protection_enabled":true,"running":true}"#),
            Ok(true)
        );
        assert_eq!(
            parse_status(r#"{"protection_enabled":false,"running":true}"#),
            Ok(false)
        );
        for invalid in ["{}", r#"{"protection_enabled":"yes"}"#, "not json"] {
            assert!(parse_status(invalid).is_err());
        }
    }

    #[test]
    fn protection_body_is_exact() {
        assert_eq!(protection_body(false), r#"{"enabled":false}"#);
    }

    #[test]
    fn outage_is_logged_once() {
        let err = Err("HTTP 401".into());
        for previous in [None, Some(true)] {
            assert!(outage_line(previous, &err)
                .unwrap()
                .starts_with("[adguard] not reachable: "));
        }
        assert_eq!(outage_line(Some(false), &err), None);
        assert_eq!(
            outage_line(Some(false), &Ok(false)).as_deref(),
            Some("[adguard] reachable again")
        );
        assert_eq!(outage_line(None, &Ok(true)), None);
        assert_eq!(outage_line(Some(true), &Ok(true)), None);
    }

    #[test]
    fn settings_debug_hides_auth() {
        let auth = "Basic YWRtaW46cHc=";
        let settings = AdguardSettings {
            base: "http://127.0.0.1:3000".into(),
            auth: Some(auth.into()),
        };
        let debug = format!("{settings:?}");
        assert!(!debug.contains(auth));
        assert!(debug.contains(r#"auth: "***""#));
    }

    #[tokio::test]
    async fn toggle_without_settings_is_unreachable() {
        assert!(matches!(
            spawn_with(Timing::FAST).toggle(None).await,
            Err(AdguardError::Unreachable(_))
        ));
    }

    // FAST polling with a roomy outer deadline: for tests of ordering or of the connect limit alone.
    fn roomy() -> Timing {
        Timing {
            timeout: Duration::from_secs(5),
            ..Timing::FAST
        }
    }

    fn settings(base: &str, password: &str) -> AdguardSettings {
        AdguardSettings {
            base: base.into(),
            auth: auth_header(Some("admin"), Some(password)),
        }
    }

    async fn start_fake() -> fake::FakeAdguard {
        fake::start("127.0.0.1:0", Some(("admin", "pw"))).await
    }

    async fn wait_for_protection(handle: &AdguardHandle, expected: bool) {
        let mut state = handle.subscribe();
        time::timeout(
            Duration::from_secs(2),
            state.wait_for(|v| *v == Some(expected)),
        )
        .await
        .expect("AdGuard protection state update")
        .expect("AdGuard state channel");
    }

    #[tokio::test]
    async fn poll_reads_status_with_basic_auth() {
        let fake = start_fake().await;
        let handle = spawn_with(Timing::FAST);
        handle.configure(Some(settings(&fake.url, "pw")));
        wait_for_protection(&handle, true).await;
        assert_eq!(handle.current(), Some(true));
        let auth = fake.auth_seen();
        assert!(!auth.is_empty());
        assert!(auth
            .iter()
            .all(|value| value.as_deref() == Some("Basic YWRtaW46cHc=")));
    }

    #[tokio::test]
    async fn wrong_login_gives_none() {
        let fake = start_fake().await;
        let handle = spawn_with(Timing::FAST);
        handle.configure(Some(settings(&fake.url, "wrong")));
        let mut state = handle.subscribe();
        assert!(
            time::timeout(Duration::from_millis(500), state.wait_for(Option::is_some))
                .await
                .is_err()
        );
        assert_eq!(handle.current(), None);
        assert!(!fake.seen().is_empty());
        assert_eq!(
            handle.toggle(None).await,
            Err(AdguardError::Unreachable("HTTP 401".into()))
        );
    }

    #[tokio::test]
    async fn toggle_posts_opposite_and_repolls() {
        let fake = start_fake().await;
        let handle = spawn_with(Timing::FAST);
        handle.configure(Some(settings(&fake.url, "pw")));
        wait_for_protection(&handle, true).await;
        assert_eq!(handle.toggle(None).await, Ok(false));
        assert_eq!(handle.current(), Some(false));
        assert!(!fake.protection());

        let seen = fake.seen();
        let post = seen
            .iter()
            .position(|(method, path, _, _)| method == "POST" && path == "/control/protection")
            .expect("protection request");
        assert_eq!(seen[post].2.as_deref(), Some("application/json"));
        assert_eq!(seen[post].3, r#"{"enabled":false}"#);
        assert!(seen[post + 1..]
            .iter()
            .any(|(method, path, _, _)| { method == "GET" && path == "/control/status" }));
    }

    #[tokio::test]
    async fn toggle_with_unknown_state_queries_first() {
        let fake = start_fake().await;
        let settings = settings(&fake.url, "pw");
        let result =
            task::spawn_blocking(move || toggle_blocking(
                &agent(&Timing::FAST),
                &settings,
                None,
                std::time::Instant::now() + Duration::from_secs(5),
            ))
                .await
                .unwrap();
        assert_eq!(result, Ok(false));
        let seen = fake.seen();
        assert_eq!(
            seen.iter()
                .map(|(method, path, _, _)| (method.as_str(), path.as_str()))
                .collect::<Vec<_>>(),
            [
                ("GET", "/control/status"),
                ("POST", "/control/protection"),
                ("GET", "/control/status"),
            ]
        );
    }

    #[tokio::test]
    async fn unreachable_is_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let accept = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                drop(socket);
            }
        });
        let handle = spawn_with(roomy());
        handle.configure(Some(settings(&base, "pw")));
        let result = handle.toggle(None).await;
        accept.abort();
        assert!(matches!(result, Err(AdguardError::Unreachable(_))), "{result:?}");
        assert_eq!(handle.current(), None);
    }

    #[tokio::test]
    async fn refused_connect_is_unreachable() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let handle = spawn_with(roomy());
        handle.configure(Some(settings(&base, "pw")));
        let start = std::time::Instant::now();
        let result = handle.toggle(None).await;
        assert!(matches!(result, Err(AdguardError::Unreachable(_))), "{result:?}");
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn slow_server_times_out() {
        let fake = start_fake().await;
        let handle = spawn_with(Timing::FAST);
        handle.configure(Some(settings(&fake.url, "pw")));
        wait_for_protection(&handle, true).await;
        fake.set_delay(Duration::from_secs(2));
        let result = time::timeout(Duration::from_secs(1), handle.toggle(None))
            .await
            .unwrap();
        assert_eq!(result, Err(AdguardError::Timeout));
        assert_eq!(handle.current(), None);
    }

    #[tokio::test]
    async fn no_toggle_is_sent_after_the_press_deadline() {
        let fake = start_fake().await;
        fake.set_delay(Duration::from_millis(150));
        let settings = settings(&fake.url, "pw");
        // The status GET ends after the deadline, as after a long wait for a poll.
        let deadline = std::time::Instant::now() + Duration::from_millis(100);
        let result = task::spawn_blocking(move || {
            toggle_blocking(&agent(&Timing::FAST), &settings, None, deadline)
        })
        .await
        .unwrap();
        assert_eq!(result, Err(AdguardError::Timeout));
        time::sleep(Duration::from_millis(300)).await;
        assert!(fake.seen().iter().all(|(method, ..)| method != "POST"));
        assert!(fake.protection());
    }

    #[tokio::test]
    async fn cancelled_toggle_still_publishes_the_new_state() {
        let fake = start_fake().await;
        // No poll after the first, so only the toggle itself can correct the cached state.
        let handle = spawn_with(Timing {
            poll: Duration::from_secs(60),
            timeout: Duration::from_secs(2),
            connect: Duration::from_millis(100),
        });
        handle.configure(Some(settings(&fake.url, "pw")));
        wait_for_protection(&handle, true).await;
        fake.set_delay(Duration::from_millis(200));
        // A macro deadline drops the toggle while its POST is on the wire.
        assert!(time::timeout(Duration::from_millis(50), handle.toggle(None))
            .await
            .is_err());
        assert_eq!(handle.toggle(None).await, Ok(true), "the second press reverses the first");
        assert!(fake.protection());
    }

    #[tokio::test]
    async fn post_past_the_press_budget_is_a_timeout() {
        let fake = start_fake().await;
        fake.set_delay(Duration::from_millis(250));
        let settings = settings(&fake.url, "pw");
        // Less budget is left than the agent timeout: the POST hits the press deadline first.
        let deadline = std::time::Instant::now() + Duration::from_millis(100);
        let result = task::spawn_blocking(move || {
            toggle_blocking(&agent(&Timing::FAST), &settings, Some(true), deadline)
        })
        .await
        .unwrap();
        assert_eq!(result, Err(AdguardError::Timeout));
    }

    #[tokio::test]
    async fn approved_toggle_never_reaches_new_settings() {
        let (old, new) = (start_fake().await, start_fake().await);
        let handle = spawn_with(roomy());
        handle.configure(Some(settings(&old.url, "pw")));
        wait_for_protection(&handle, true).await;
        let approved = handle.settings().expect("settings");

        // Changed before the toggle snapshots its session.
        handle.configure(Some(settings(&new.url, "pw")));
        assert_eq!(handle.toggle(Some(&approved)).await, Err(AdguardError::Changed));

        // Changed after the snapshot, while the toggle waits for the I/O lock.
        handle.configure(Some(approved.clone()));
        let session = handle.settings.borrow().clone().expect("session");
        let io = session.io.clone().lock_owned().await;
        let toggle = tokio::spawn({
            let (handle, approved) = (handle.clone(), approved.clone());
            async move { handle.toggle(Some(&approved)).await }
        });
        task::yield_now().await;
        handle.configure(Some(settings(&new.url, "pw")));
        drop(io);
        assert_eq!(toggle.await.unwrap(), Err(AdguardError::Changed));

        for fake in [&old, &new] {
            assert!(fake.seen().iter().all(|(method, ..)| method != "POST"), "{:?}", fake.seen());
        }
        handle.configure(Some(approved.clone()));
        assert_eq!(handle.toggle(Some(&approved)).await, Ok(false));
    }

    #[tokio::test]
    async fn redirect_is_not_followed() {
        let fake = start_fake().await;
        fake.set_redirect(true);
        let handle = spawn_with(Timing::FAST);
        handle.configure(Some(settings(&fake.url, "pw")));
        assert_eq!(
            handle.toggle(None).await,
            Err(AdguardError::Unreachable("HTTP 302".into()))
        );
        assert_eq!(handle.current(), None);
        let seen = fake.seen();
        assert!(seen.iter().any(|(_, path, _, _)| path == "/control/status"));
        assert!(seen.iter().all(|(_, path, _, _)| path != "/elsewhere"));
    }

    #[tokio::test]
    async fn trailing_slash_and_path_prefix() {
        let fake = start_fake().await;
        let handle = spawn_with(Timing::FAST);
        handle.configure(Some(settings(&format!("{}/agh", fake.url), "pw")));
        wait_for_protection(&handle, true).await;
        assert_eq!(handle.current(), Some(true));
        handle.configure(Some(settings(&format!("{}/agh/", fake.url), "pw")));
        assert_eq!(handle.toggle(None).await, Ok(false));
        assert!(fake
            .seen()
            .iter()
            .all(|(_, path, _, _)| path.starts_with("/agh/control/")));
    }
}
