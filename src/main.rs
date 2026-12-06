#![cfg_attr(not(test), windows_subsystem = "windows")]

#[macro_use]
mod log;
mod acl;
mod actions;
mod audio;
mod autostart;
mod config;
mod discord;
mod mic;
mod images;
mod keys;
mod lan;
mod layout;
mod obs;
mod pairing;
mod server;
mod symbols;
mod tray;
mod update;

use std::{
    fs,
    io::{ErrorKind, Write},
    net::SocketAddr,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};

use config::{parse, Deck, DEFAULT_TOML};
use lan::lan_urls;
use pairing::Pairing;
use server::{router, AppState};
use tokio::net::TcpListener;
use tray::Command;
use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;

/// Files that can hold the pairing code, tokens or credentials, including temp, backup and rotated copies.
const DATA_FILES: [&str; 10] = [
    "tapamori.toml",
    "tapamori.toml.tmp",
    "tapamori.toml.bak",
    "tapamori.toml.bak.new",
    "tapamori.toml.bak.tmp",
    "tapamori-state.json",
    "tapamori-state.json.tmp",
    "tapamori-state.json.broken",
    "tapamori.log",
    "tapamori.log.old",
];

fn main() -> ExitCode {
    let (exe, dir, _instance_lock) = match locate_and_lock() {
        Ok(instance) => instance,
        Err(error) => {
            tray::error_box(&error);
            return ExitCode::FAILURE;
        }
    };
    log::init(&dir.join("tapamori.log"));
    // Files written before v0.9 kept the folder's ACL; this also reports an ACL failure on the new log.
    for name in DATA_FILES {
        acl::restrict_existing(&dir.join(name));
    }
    if let Err(error) = start(&exe, &dir) {
        logln!("[startup] {error}");
        tray::error_box(&error);
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Returns the uncanonicalized exe path (canonicalize would put a `\\?\` path in the Run key).
fn locate_and_lock() -> Result<(PathBuf, PathBuf, fs::File), String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("Could not locate tapamori.exe: {error}"))?;
    let dir = exe
        .parent()
        .ok_or("Could not locate the folder containing tapamori.exe.")?
        .to_path_buf();
    let lock = open_instance_lock(&dir)?;
    Ok((exe, dir, lock))
}

fn open_instance_lock(dir: &Path) -> Result<fs::File, String> {
    let path = dir.join("tapamori.lock");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(&path)
        .map_err(|error| {
            if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) {
                "Tapamori is already running from this folder.".to_owned()
            } else {
                format!("Could not open {}: {error}", path.display())
            }
        })
}

/// Starts the server and runs the tray until Quit.
fn start(exe: &Path, dir: &Path) -> Result<(), String> {
    let config_path = dir.join("tapamori.toml");

    let source = match fs::read_to_string(&config_path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            acl::create(&config_path).and_then(|mut file| file.write_all(DEFAULT_TOML.as_bytes())).map_err(|_| {
                format!(
                    "Cannot write to {}. Move tapamori.exe to a writable folder (not Program Files).",
                    dir.display()
                )
            })?;
            Ok(DEFAULT_TOML.to_owned())
        }
        result => result,
    };

    let (deck, last_error) = match source
        .map_err(|error| format!("could not read {}: {error}", config_path.display()))
        .and_then(|source| parse(&source))
    {
        Ok(deck) => (deck, None),
        Err(error) => {
            logln!("[config] {error}");
            (Deck::empty(), Some(error))
        }
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Could not start the async runtime: {error}"))?;
    let port = deck.port;
    let config_port = deck.port;
    let listener = runtime
        .block_on(TcpListener::bind(("0.0.0.0", port)))
        .map_err(|error| match error.kind() {
            ErrorKind::AddrInUse => format!(
                "Port {port} is already in use. Is Tapamori already running? You can change \"port\" in tapamori.toml."
            ),
            _ => format!("Cannot listen on port {port}: {error}"),
        })?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("Could not read the listening address: {error}"))?
        .port();

    let (pairing, warning) = Pairing::load_or_create(&dir.join("tapamori-state.json"))
        .map_err(|error| format!("Could not load or create tapamori-state.json: {error}"))?;
    if let Some(warning) = warning {
        logln!("{warning}");
    }

    // The poller stops when no receiver is left, so main keeps one for its whole run.
    let (live_tx, _live_keepalive) = tokio::sync::watch::channel(audio::LiveState::default());
    let wants = Arc::new(audio::Wants::default());
    let discord: Arc<dyn discord::DiscordAudio> = Arc::new(discord::WasapiDiscord);
    let mic: Arc<dyn mic::MicAudio> = Arc::new(mic::WasapiMic);
    audio::spawn_poller(live_tx.clone(), wants.clone(), discord.clone(), mic.clone());
    // Scoped: the guard borrows the runtime, which `shutdown_background` consumes at the end.
    let obs = {
        let _rt = runtime.enter();
        obs::spawn()
    };
    let state = Arc::new(AppState {
        config_path,
        deck: Mutex::new(deck),
        pairing: Mutex::new(pairing),
        runner: Arc::new(actions::run),
        media_control: audio::spawn_media_control(live_tx.subscribe()),
        last_error: Mutex::new(last_error),
        port,
        config_port,
        live: live_tx,
        editor_secret: editor_secret(),
        images_dir: dir.join("images"),
        obs,
        macro_lock: Default::default(),
        wants,
        discord,
        mic,
    });
    server::sync_integrations(&state, &state.deck.lock().unwrap());

    let app = router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
    runtime.spawn(async move {
        if let Err(error) = axum::serve(listener, app).await {
            let error = format!("Tapamori stopped: {error}");
            logln!("[server] {error}");
            tray::error_box(&error);
            // shortcut: the tray icon lingers until the next hover, since the tray hwnd is not exposed.
            std::process::exit(1);
        }
    });

    let open_url = |url: &str| {
        if !tray::open(url) {
            let error = format!("Open this address in your browser: {url}");
            logln!("[open] {error}");
            tray::error_box(&error);
        }
    };
    let connect = connect_url(port, &state.editor_secret);
    let open_connect = || {
        if !tray::open(&connect) {
            // The secret is shown only in the local dialog, never logged.
            logln!("[open] Could not open the connect page in the browser");
            tray::error_box(&format!("Open this address in your browser: {connect}"));
        }
    };
    if !state.pairing.lock().unwrap().has_devices() {
        open_connect();
    }

    let tooltip = match lan_urls(port).first() {
        Some(url) => format!("Tapamori – {url}"),
        None => "Tapamori".to_owned(),
    };
    let result = tray::run(&tooltip, &|| autostart::is_enabled(exe), &mut |command| {
        match command {
            Command::ShowConnect => open_connect(),
            Command::NewCode => {
                if !tray::confirm("Generate a new code and unpair all devices?") {
                    return;
                }
                let result = state.pairing.lock().unwrap().new_code();
                match result {
                    Ok(()) => open_connect(),
                    Err(error) => {
                        let error = format!("Could not generate a new pairing code: {error}");
                        logln!("[pairing] {error}");
                        tray::error_box(&error);
                    }
                }
            }
            Command::EditButtons => {
                let url = editor_url(port, &state.editor_secret);
                if !tray::open(&url) {
                    // The secret is shown only in the local dialog, never logged.
                    logln!("[open] Could not open the editor in the browser");
                    tray::error_box(&editor_open_failed(&url));
                }
            }
            Command::EditToml => {
                let path = state.config_path.to_string_lossy();
                if !tray::open(&path) && !tray::open_with("notepad.exe", &path) {
                    open_failed(&path);
                }
            }
            Command::OpenLog => {
                let path = log::path().unwrap_or_else(|| dir.join("tapamori.log"));
                let path = path.to_string_lossy();
                if !tray::open(&path) {
                    open_failed(&path);
                }
            }
            Command::ToggleAutostart => {
                let on = !autostart::is_enabled(exe);
                if let Err(error) = autostart::set_enabled(exe, on) {
                    logln!("[autostart] {error}");
                    tray::error_box(&error);
                } else if on {
                    warn_legacy_startup_shortcut();
                }
            }
            Command::CheckUpdates => {
                // The network call stays off the tray thread; `busy` keeps a second click out.
                if let Some(busy) = update::try_begin() {
                    std::thread::spawn(move || {
                        let _busy = busy;
                        let current = env!("CARGO_PKG_VERSION");
                        let outcome = update::outcome(
                            update::fetch(&update::api_url(), update::TIMEOUT),
                            current,
                        );
                        if let update::Outcome::Failed(reason) = &outcome {
                            logln!("[update] {reason}");
                        }
                        let (text, ask) = update::prompt(&outcome, current);
                        match ask {
                            update::Ask::YesNo => {
                                if tray::confirm(&text) {
                                    if let update::Outcome::Newer { url, .. } = &outcome {
                                        open_url(url);
                                    }
                                }
                            }
                            update::Ask::Info => tray::info_box(&text),
                            update::Ask::Error => tray::error_box(&text),
                        }
                    });
                }
            }
            Command::Quit => {
                if let Err(error) = state.pairing.lock().unwrap().flush() {
                    logln!("[pairing] could not save last seen: {error}");
                }
            }
        }
    });
    // Exit without waiting for in-flight connections or key presses.
    runtime.shutdown_background();
    result.map_err(|error| format!("Could not start the Tapamori tray icon: {error}"))
}

/// Debug builds take `TAPAMORI_EDITOR_SECRET` so browser tests can open the editor; release builds ignore it.
fn editor_secret() -> String {
    #[cfg(debug_assertions)]
    if let Ok(secret) = std::env::var("TAPAMORI_EDITOR_SECRET") {
        return secret;
    }
    pairing::random_hex()
}

/// The secret rides in the fragment: browsers never send it, and it stays out of the log.
fn editor_url(port: u16, secret: &str) -> String {
    format!("http://127.0.0.1:{port}/edit#{secret}")
}

/// Same as the editor: the connect page fetches the pairing code with the secret in the fragment.
fn connect_url(port: u16, secret: &str) -> String {
    format!("http://127.0.0.1:{port}/connect#{secret}")
}

/// The full URL with the secret: the bare `/edit` only shows a hint. Ctrl+C copies the dialog text.
fn editor_open_failed(url: &str) -> String {
    format!("Could not open your browser. Open this address in it:
{url}")
}

fn open_failed(path: &str) {
    let error = format!("Could not open {path}");
    logln!("[open] {error}");
    tray::error_box(&error);
}

/// A v0.1 Startup shortcut plus the Run key would start Tapamori twice at sign-in.
fn warn_legacy_startup_shortcut() {
    let Some(folder) = autostart::startup_folder() else {
        return;
    };
    let names = autostart::legacy_startup_entries(&folder);
    if names.is_empty() {
        return;
    }
    let text = format!(
        "A Tapamori shortcut is still in your Startup folder ({}). Delete it, or Tapamori starts twice at sign-in.",
        names.join(", ")
    );
    logln!("[autostart] {text}");
    tray::info_box(&text);
    tray::open(&folder.to_string_lossy());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_url_carries_the_secret_only_in_the_fragment() {
        assert_eq!(editor_url(7878, "ab12"), "http://127.0.0.1:7878/edit#ab12");
        let message = editor_open_failed(&editor_url(7878, "ab12"));
        assert!(message.ends_with("
http://127.0.0.1:7878/edit#ab12"), "{message}");
    }

    #[test]
    fn connect_url_carries_the_secret_only_in_the_fragment() {
        assert_eq!(connect_url(7878, "ab12"), "http://127.0.0.1:7878/connect#ab12");
    }

    #[test]
    fn instance_lock_excludes_a_second_open_until_released() {
        let dir = std::env::temp_dir().join(format!("tapamori-lock-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let lock = open_instance_lock(&dir).unwrap();

        assert_eq!(
            open_instance_lock(&dir).unwrap_err(),
            "Tapamori is already running from this folder."
        );
        drop(lock);

        let reopened = open_instance_lock(&dir).unwrap();
        drop(reopened);
        fs::remove_file(dir.join("tapamori.lock")).unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn instance_lock_reports_other_io_errors() {
        let dir = std::env::temp_dir().join(format!("tapamori-lock-{}", rand::random::<u64>()));
        let path = dir.join("tapamori.lock");
        let io_error = fs::File::create(&path).unwrap_err();
        assert_eq!(
            open_instance_lock(&dir).unwrap_err(),
            format!("Could not open {}: {io_error}", path.display())
        );
    }
}
