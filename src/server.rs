//! HTTP API: pairing, deck and press with bearer auth, plus the embedded web UI.
use crate::config::{self, Action, Deck};
use crate::pairing::{PairResult, Pairing};
use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

pub type Runner = Arc<dyn Fn(&Action) -> Result<(), String> + Send + Sync>;

pub struct AppState {
    pub config_path: PathBuf,
    pub deck: Mutex<Deck>,
    pub pairing: Mutex<Pairing>,
    pub runner: Runner,
    /// Last config error printed, so reloads do not repeat the same console line.
    pub last_error: Mutex<Option<String>>,
}

type Shared = Arc<AppState>;

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn authorized(state: &Shared, headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| {
            t.len() == 64 && t.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) && state.pairing.lock().unwrap().is_valid(t)
        })
}

fn asset(ct: &'static str, body: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

#[derive(Deserialize)]
struct PairReq {
    code: String,
}

async fn pair(State(st): State<Shared>, ConnectInfo(addr): ConnectInfo<SocketAddr>, Json(req): Json<PairReq>) -> Response {
    let result = st.pairing.lock().unwrap().try_pair(&req.code, Instant::now());
    match result {
        PairResult::Ok(token) => Json(json!({ "token": token })).into_response(),
        PairResult::WrongCode => {
            eprintln!("[pair] wrong code from {}", addr.ip());
            err(StatusCode::UNAUTHORIZED, "Wrong code")
        }
        PairResult::Locked { retry_after_secs } => {
            eprintln!("[pair] wrong code from {}", addr.ip());
            (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": "Too many attempts", "retry_after": retry_after_secs }))).into_response()
        }
    }
}

async fn get_deck(State(st): State<Shared>, headers: HeaderMap) -> Response {
    if !authorized(&st, &headers) {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    }
    // Read, parse and publish under the deck lock so overlapping reloads cannot interleave.
    let mut deck = st.deck.lock().unwrap();
    let loaded = std::fs::read_to_string(&st.config_path)
        .map_err(|e| format!("could not read {}: {e}", st.config_path.display()))
        .and_then(|src| config::parse(&src));
    let error = match loaded {
        Ok(new) => {
            *deck = new;
            *st.last_error.lock().unwrap() = None;
            None
        }
        Err(e) => {
            let mut last = st.last_error.lock().unwrap();
            if last.as_deref() != Some(&e) {
                eprintln!("[config] {e}");
                *last = Some(e.clone());
            }
            Some(e)
        }
    };
    let buttons: Vec<_> = deck
        .buttons
        .iter()
        .enumerate()
        .map(|(id, b)| json!({ "id": id, "label": b.label, "icon": b.icon, "color": b.color, "repeat": b.repeat }))
        .collect();
    Json(json!({ "columns": deck.columns, "buttons": buttons, "error": error })).into_response()
}

#[derive(Deserialize)]
struct PressReq {
    id: usize,
}

async fn press(State(st): State<Shared>, headers: HeaderMap, body: Result<Json<PressReq>, JsonRejection>) -> Response {
    // Auth first, so an unauthenticated client never sees body-parse errors.
    if !authorized(&st, &headers) {
        return err(StatusCode::UNAUTHORIZED, "Not paired");
    }
    let Json(req) = match body {
        Ok(j) => j,
        Err(e) => return e.into_response(),
    };
    let found = st.deck.lock().unwrap().buttons.get(req.id).map(|b| (b.label.clone(), b.action.clone()));
    let Some((label, action)) = found else {
        return err(StatusCode::NOT_FOUND, "Unknown button");
    };
    println!("[press] {label}");
    let runner = st.runner.clone();
    match tokio::task::spawn_blocking(move || runner(&action)).await {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(e)) => {
            eprintln!("[press] {label} failed: {e}");
            err(StatusCode::INTERNAL_SERVER_ERROR, &e)
        }
        Err(e) => {
            eprintln!("[press] {label} failed: {e}");
            err(StatusCode::INTERNAL_SERVER_ERROR, "Action panicked")
        }
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(|| async { asset("text/html; charset=utf-8", include_bytes!("../web/index.html")) }))
        .route("/app.css", get(|| async { asset("text/css; charset=utf-8", include_bytes!("../web/app.css")) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", include_bytes!("../web/app.js")) }))
        .route("/icon.png", get(|| async { asset("image/png", include_bytes!("../web/icon.png")) }))
        .route("/api/pair", post(pair))
        .route("/api/deck", get(get_deck))
        .route("/api/press", post(press))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        extract::connect_info::MockConnectInfo,
        http::{Request, Response},
    };
    use http_body_util::BodyExt;
    use serde_json::Value;
    use tower::ServiceExt;

    struct Fx {
        app: Router,
        state: Arc<AppState>,
        calls: Arc<Mutex<Vec<Action>>>,
        cfg: PathBuf,
    }

    fn fx_with(toml: &str, deck: Deck) -> Fx {
        let dir = std::env::temp_dir().join(format!("tapamori-srv-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("tapamori.toml");
        std::fs::write(&cfg, toml).unwrap();
        let (pairing, _) = Pairing::load_or_create(&dir.join("state.json")).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let rec = calls.clone();
        let runner: Runner = Arc::new(move |a| {
            rec.lock().unwrap().push(a.clone());
            Ok(())
        });
        let state = Arc::new(AppState {
            config_path: cfg.clone(),
            deck: Mutex::new(deck),
            pairing: Mutex::new(pairing),
            runner,
            last_error: Mutex::new(None),
        });
        let app = router(state.clone()).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 5555))));
        Fx { app, state, calls, cfg }
    }

    fn fx() -> Fx {
        fx_with(config::DEFAULT_TOML, config::parse(config::DEFAULT_TOML).unwrap())
    }

    async fn call(f: &Fx, method: &str, uri: &str, token: Option<&str>, body: Option<&str>) -> (StatusCode, Value, Response<Body>) {
        let mut b = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        if body.is_some() {
            b = b.header("content-type", "application/json");
        }
        let res = f.app.clone().oneshot(b.body(Body::from(body.unwrap_or("").to_string())).unwrap()).await.unwrap();
        let status = res.status();
        let (parts, body) = res.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v, Response::from_parts(parts, Body::empty()))
    }

    async fn pair(f: &Fx) -> String {
        let code = f.state.pairing.lock().unwrap().code().to_string();
        let (s, v, _) = call(f, "POST", "/api/pair", None, Some(&json!({ "code": code }).to_string())).await;
        assert_eq!(s, StatusCode::OK);
        v["token"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn deck_without_token_is_401() {
        let f = fx();
        let (s, v, _) = call(&f, "GET", "/api/deck", None, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert_eq!(v["error"], "Not paired");
        let (s, _, _) = call(&f, "GET", "/api/deck", Some("bogus"), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn malformed_authorization_is_401() {
        let f = fx();
        for h in ["", "Bearer", "Bearer ", "Basic abc", "bearer abc", "Bearer ABCDEF"] {
            for (m, u, b) in [("GET", "/api/deck", ""), ("POST", "/api/press", r#"{"id":0}"#)] {
                let req = Request::builder().method(m).uri(u).header("authorization", h).header("content-type", "application/json").body(Body::from(b)).unwrap();
                let res = f.app.clone().oneshot(req).await.unwrap();
                assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{m} {u} {h:?}");
            }
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failing_runner_gives_500_with_message() {
        let mut f = fx();
        let runner: Runner = Arc::new(|_| Err("boom".to_string()));
        let st = Arc::new(AppState {
            config_path: f.cfg.clone(),
            deck: Mutex::new(config::parse(config::DEFAULT_TOML).unwrap()),
            pairing: Mutex::new(Pairing::load_or_create(&f.cfg.with_file_name("s2.json")).unwrap().0),
            runner,
            last_error: Mutex::new(None),
        });
        f.app = router(st.clone()).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 5555))));
        f.state = st;
        let t = pair(&f).await;
        let (s, v, _) = call(&f, "POST", "/api/press", Some(&t), Some(r#"{"id":0}"#)).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(v["error"], "boom");
    }

    #[tokio::test]
    async fn malformed_body_without_token_is_401() {
        let f = fx();
        for t in [None, Some("bogus")] {
            for body in ["not json", r#"{"id":"x"}"#, ""] {
                let (s, v, _) = call(&f, "POST", "/api/press", t, Some(body)).await;
                assert_eq!(s, StatusCode::UNAUTHORIZED, "{body}");
                assert_eq!(v["error"], "Not paired");
            }
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn press_without_token_is_401_and_runs_nothing() {
        let f = fx();
        let (s, _, _) = call(&f, "POST", "/api/press", None, Some(r#"{"id":0}"#)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pair_then_deck_and_press() {
        let f = fx();
        let t = pair(&f).await;
        let (s, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["buttons"].as_array().unwrap().len(), 15);
        assert_eq!(v["buttons"][0]["id"], 0);
        assert!(v["error"].is_null());
        assert!(!v.to_string().contains("action"));
        let (s, v, _) = call(&f, "POST", "/api/press", Some(&t), Some(r#"{"id":0}"#)).await;
        assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(true)));
        let calls = f.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(matches!(&calls[0], Action::Launch { target, .. } if target == "explorer.exe"));
    }

    #[tokio::test]
    async fn wrong_code_is_401_and_lockout_is_429() {
        let f = fx();
        for _ in 0..5 {
            let (s, v, _) = call(&f, "POST", "/api/pair", None, Some(r#"{"code":"xxxxxx"}"#)).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
            assert_eq!(v["error"], "Wrong code");
        }
        let (s, v, _) = call(&f, "POST", "/api/pair", None, Some(r#"{"code":"xxxxxx"}"#)).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(v["error"], "Too many attempts");
        assert!(v["retry_after"].as_u64().unwrap() > 0);
    }

    #[tokio::test]
    async fn broken_toml_keeps_last_valid_deck() {
        let f = fx();
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(v["buttons"].as_array().unwrap().len(), 15);
        std::fs::write(&f.cfg, "columns = \n").unwrap();
        let (s, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["buttons"].as_array().unwrap().len(), 15);
        assert!(v["error"].as_str().unwrap().starts_with("line "));
        let (s, _, _) = call(&f, "POST", "/api/press", Some(&t), Some(r#"{"id":0}"#)).await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn broken_toml_at_start_gives_empty_deck() {
        let empty = Deck { port: 7878, columns: 5, buttons: vec![] };
        let f = fx_with("columns = \n", empty);
        let t = pair(&f).await;
        let (_, v, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(v["buttons"].as_array().unwrap().len(), 0);
        assert!(v["error"].as_str().unwrap().starts_with("line "));
    }

    #[tokio::test]
    async fn press_unknown_id_is_404() {
        let f = fx();
        let t = pair(&f).await;
        let (s, v, _) = call(&f, "POST", "/api/press", Some(&t), Some(r#"{"id":99}"#)).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(v["error"], "Unknown button");
        for body in [r#"{"id":-1}"#, r#"{"id":"x"}"#] {
            let (s, _, _) = call(&f, "POST", "/api/press", Some(&t), Some(body)).await;
            assert!(s.is_client_error(), "{body}");
        }
        assert!(f.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn new_code_invalidates_token() {
        let f = fx();
        let t = pair(&f).await;
        f.state.pairing.lock().unwrap().new_code().unwrap();
        let (s, _, _) = call(&f, "GET", "/api/deck", Some(&t), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn serves_index_and_assets() {
        let f = fx();
        let (s, _, r) = call(&f, "GET", "/", None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/html"));
        assert_eq!(r.headers()["cache-control"], "no-cache");
        let (s, _, r) = call(&f, "GET", "/app.css", None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/css"));
        let (_, _, r) = call(&f, "GET", "/icon.png", None, None).await;
        assert_eq!(r.headers()["content-type"], "image/png");
        let (_, _, r) = call(&f, "GET", "/app.js", None, None).await;
        assert!(r.headers()["content-type"].to_str().unwrap().contains("javascript"));
    }
}
