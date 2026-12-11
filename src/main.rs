#![cfg_attr(not(test), windows_subsystem = "windows")]

#[macro_use]
mod log;
mod acl;
mod actions;
mod app_icons;
mod audio;
mod autostart;
mod config;
mod discord;
mod discord_rpc;
mod mic;
mod mixer;
mod images;
mod keys;
mod lan;
mod layout;
mod listener;
mod obs;
mod output;
mod pairing;
mod peer_user;
mod server;
mod symbols;
mod system;
mod tls;
mod tray;
mod update;

use std::{
    fs,
    io::{ErrorKind, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use config::{parse, Deck, DEFAULT_TOML};
use lan::lan_urls;
use pairing::Pairing;
use server::{router, AppState};
use listener::TapListener;
use system::WinSystem;
use tray::Command;
use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;

/// Files that can hold the pairing code, tokens or credentials, including temp, backup and rotated copies.
const DATA_FILES: [&str; 14] = [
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
    "tapamori-discord.json",
    "tapamori-discord.json.tmp",
    "tapamori-ca.crt",
    "tapamori-ca.key",
];

fn main() -> ExitCode {
    let after_update = std::env::args().skip(1).any(|arg| arg == "--after-update");
    let (exe, dir, _instance_lock) = match locate_and_lock(after_update) {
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
    // The previous EXE may still be exiting after an update.
    let old_exe = exe.clone();
    std::thread::spawn(move || {
        for _ in 0..5 {
            if update::cleanup_old(&old_exe) {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        logln!("[update] could not delete tapamori.exe.old");
    });
    if let Err(error) = start(&exe, &dir, after_update) {
        logln!("[startup] {error}");
        tray::error_box(&error);
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Returns the uncanonicalized exe path (canonicalize would put a `\\?\` path in the Run key).
fn locate_and_lock(after_update: bool) -> Result<(PathBuf, PathBuf, fs::File), String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("Could not locate tapamori.exe: {error}"))?;
    let dir = exe
        .parent()
        .ok_or("Could not locate the folder containing tapamori.exe.")?
        .to_path_buf();
    // After an update the old process still holds the lock until it has quit.
    let wait = if after_update { Duration::from_secs(15) } else { Duration::ZERO };
    let lock = open_instance_lock(&dir, wait)?;
    Ok((exe, dir, lock))
}

fn open_instance_lock(dir: &Path, wait: Duration) -> Result<fs::File, String> {
    let path = dir.join("tapamori.lock");
    let start = Instant::now();
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(&path)
        {
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => {
                if start.elapsed() >= wait {
                    return Err("Tapamori is already running from this folder.".to_owned());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            result => {
                return result.map_err(|error| format!("Could not open {}: {error}", path.display()))
            }
        }
    }
}

/// Starts the server and runs the tray until Quit.
fn start(exe: &Path, dir: &Path, after_update: bool) -> Result<(), String> {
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

    let source_text = source.as_ref().ok().cloned();
    let (deck, last_error) = match source
        .map_err(|error| format!("could not read {}: {error}", config_path.display()))
        .and_then(|source| parse(&source))
    {
        Ok(deck) => (deck, None),
        Err(error) => {
            logln!("[config] {error}");
            let mut deck = Deck::empty();
            deck.https = source_text.as_deref().is_some_and(config::sniff_https);
            (deck, Some(error))
        }
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Could not start the async runtime: {error}"))?;
    let port = deck.port;
    let config_port = deck.port;
    let start_https = deck.https;
    let start_icon = deck.icon;
    let (https_tx, https_rx) = tokio::sync::watch::channel(false);
    let certs = listener::Certs::default();
    let listener = runtime
        .block_on(TapListener::bind(("0.0.0.0", port), https_rx, certs.clone()))
        .map_err(|error| match error.kind() {
            ErrorKind::AddrInUse => format!(
                "Port {port} is already in use. Is Tapamori already running? You can change \"port\" in tapamori.toml."
            ),
            _ => format!("Cannot listen on port {port}: {error}"),
        })?;
    let port = axum::serve::Listener::local_addr(&listener)
        .map_err(|error| format!("Could not read the listening address: {error}"))?
        .addr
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
    let output: Arc<dyn output::OutputSwitch> = Arc::new(output::WasapiOutput);
    let mixer: Arc<dyn mixer::MixerAudio> = Arc::new(mixer::WasapiMixer::default());
    audio::spawn_poller(live_tx.clone(), wants.clone(), discord.clone(), mic.clone(), output.clone(), mixer.clone());
    // Scoped: the guard borrows the runtime, which `shutdown_background` consumes at the end.
    let obs = {
        let _rt = runtime.enter();
        obs::spawn()
    };
    let discord_rpc = {
        let _rt = runtime.enter();
        discord_rpc::spawn(dir.join("tapamori-discord.json"))
    };
    // Cyclic: the system's quit fallback flushes the pairing that lives in the same state.
    let state = Arc::new_cyclic(|weak: &std::sync::Weak<AppState>| AppState {
        config_path,
        deck: Mutex::new(deck),
        pairing: Mutex::new(pairing),
        runner: Arc::new(actions::run),
        media_control: audio::spawn_media_control(live_tx.subscribe()),
        last_error: Mutex::new(last_error),
        port,
        config_port,
        live: live_tx,
        editor_secret: Mutex::new(editor_secret()),
        images_dir: dir.join("images"),
        obs,
        discord_rpc,
        discord_connect: Default::default(),
        macro_lock: Default::default(),
        wants,
        discord,
        mic,
        output,
        mixer,
        system: Arc::new(WinSystem {
            exe: exe.to_owned(),
            dir: dir.to_owned(),
            flush: {
                let weak = weak.clone();
                Arc::new(move || {
                    if let Some(state) = weak.upgrade() {
                        before_exit(&state);
                    }
                })
            },
        }),
        https: https_tx,
        icon: tokio::sync::watch::channel(start_icon).0,
        certs,
        https_error: Default::default(),
        keys: Arc::new(|vks: &[u16], down: bool| if down { actions::press_keys(vks) } else { actions::release_keys(vks) }),
        held: Default::default(),
        pending_release: Default::default(),
        quitting: Default::default(),
        skip_same_user: Default::default(),
    });
    server::sync_integrations(&state, &state.deck.lock().unwrap());
    // A CA that cannot be made (the key's ACL) keeps HTTPS on without TLS: the LAN gets only the setup page,
    // and the editor's Overview shows the error until a save makes the certificate.
    if start_https {
        if let Err(error) = server::set_https(&state, true) {
            logln!("[https] {error}");
        }
    }

    let mut renames = state.obs.renames();
    let rename_state = Arc::clone(&state);
    runtime.spawn(async move {
        loop {
            match renames.recv().await {
                Ok((url, rename)) => server::apply_obs_rename(&rename_state, &url, &rename),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => logln!("[obs] missed {n} renames"),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let sweep_state = Arc::clone(&state);
    runtime.spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tick.tick().await;
            server::sweep_held(&sweep_state, tokio::time::Instant::now());
        }
    });

    let app = router(Arc::clone(&state));
    runtime.spawn(async move {
        if let Err(error) = listener::serve(listener, app).await {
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
    let open_editor = |view: Option<&str>| {
        let url = editor_url(port, &state.editor_secret(), view);
        if !tray::open(&url) {
            // The secret is shown only in the local dialog, never logged.
            logln!("[open] Could not open the editor in the browser");
            tray::error_box(&editor_open_failed(&url));
        }
    };
    if after_update {
        open_editor(Some("overview&updated=1"));
    } else if !state.pairing.lock().unwrap().has_devices() {
        open_editor(Some("connect"));
    }

    let tooltip = match lan_urls(port, "http").first() {
        Some(url) => format!("Tapamori – {url}"),
        None => "Tapamori".to_owned(),
    };
    let mut icon_rx = state.icon.subscribe();
    let start_icon = *icon_rx.borrow_and_update();
    runtime.spawn(async move {
        while icon_rx.changed().await.is_ok() {
            tray::set_icon(*icon_rx.borrow());
        }
    });
    let result = tray::run(&tooltip, start_icon, &|| state.system.autostart(), &mut |command| {
        match command {
            Command::OpenApp => open_editor(None),
            Command::ShowConnect => open_editor(Some("connect")),
            Command::NewCode => {
                if !tray::confirm("Generate a new code and unpair all devices?") {
                    return;
                }
                let result = state.pairing.lock().unwrap().new_code();
                match result {
                    Ok(()) => {
                        server::release_all_held(&state);
                        open_editor(Some("connect"))
                    }
                    Err(error) => {
                        let error = format!("Could not generate a new pairing code: {error}");
                        logln!("[pairing] {error}");
                        tray::error_box(&error);
                    }
                }
            }
            Command::EditButtons => open_editor(Some("buttons")),
            Command::EditToml => {
                let path = &state.config_path;
                if state.system.open_file(path, true).is_err() {
                    open_failed(&path.to_string_lossy());
                }
            }
            Command::OpenLog => {
                let path = state.system.log_path();
                if state.system.open_file(&path, false).is_err() {
                    open_failed(&path.to_string_lossy());
                }
            }
            Command::ToggleAutostart => {
                let on = !state.system.autostart();
                if let Err(error) = state.system.set_autostart(on) {
                    logln!("[autostart] {error}");
                    tray::error_box(&error);
                }
            }
            Command::CheckUpdates => {
                // The network call stays off the tray thread; `busy` keeps a second click out.
                if let Some(busy) = update::try_begin() {
                    let system = state.system.clone();
                    std::thread::spawn(move || {
                        let _busy = busy;
                        let current = env!("CARGO_PKG_VERSION");
                        let outcome = system.check_update();
                        if let update::Outcome::Failed(reason) = &outcome {
                            logln!("[update] {reason}");
                        }
                        let (text, ask) = update::prompt(&outcome, current);
                        if let update::Outcome::Newer { url, release, .. } = &outcome {
                            match ask {
                                update::Ask::YesNo => {
                                    if tray::confirm(&text) {
                                        open_url(url);
                                    }
                                }
                                update::Ask::YesNoCancel => match tray::confirm_cancel(&text) {
                                    Some(true) => {
                                        if let Err(error) = system.install_update(release) {
                                            logln!("[update] {error}");
                                            tray::error_box(&error);
                                        }
                                    }
                                    Some(false) => open_url(url),
                                    None => {}
                                },
                                _ => {}
                            }
                            return;
                        }
                        match ask {
                            update::Ask::YesNo | update::Ask::YesNoCancel => {}
                            update::Ask::Info => tray::info_box(&text),
                            update::Ask::Error => tray::error_box(&text),
                        }
                    });
                }
            }
            Command::Quit => before_exit(&state),
        }
    });
    // Exit without waiting for in-flight connections or key presses.
    runtime.shutdown_background();
    result.map_err(|error| format!("Could not start the Tapamori tray icon: {error}"))
}

fn before_exit(state: &AppState) {
    // First: a chord in flight sends its key-ups, and no new one starts after the final release below.
    actions::stop_keys();
    server::stop_holding(state);
    // A poisoned lock must not stop the update quit fallback from flushing and exiting.
    if let Err(error) = state.pairing.lock().unwrap_or_else(std::sync::PoisonError::into_inner).flush() {
        logln!("[pairing] could not save last seen: {error}");
    }
}

/// Debug builds take `TAPAMORI_EDITOR_SECRET` so browser tests can open the editor; release builds ignore it.
/// Sign out other browsers replaces it like any other secret.
fn editor_secret() -> String {
    #[cfg(debug_assertions)]
    if let Ok(secret) = std::env::var("TAPAMORI_EDITOR_SECRET") {
        return secret;
    }
    pairing::random_hex()
}

/// The secret rides in the fragment: browsers never send it, and it stays out of the log.
fn editor_url(port: u16, secret: &str, view: Option<&str>) -> String {
    match view {
        Some(view) => format!("http://127.0.0.1:{port}/edit?view={view}#{secret}"),
        None => format!("http://127.0.0.1:{port}/edit#{secret}"),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_url_carries_the_secret_only_in_the_fragment() {
        let message = editor_open_failed(&editor_url(7878, "ab12", None));
        assert!(message.ends_with("
http://127.0.0.1:7878/edit#ab12"), "{message}");
    }

    #[test]
    fn editor_url_with_view() {
        assert_eq!(
            editor_url(7878, "ab12", Some("connect")),
            "http://127.0.0.1:7878/edit?view=connect#ab12",
        );
        assert_eq!(
            editor_url(7878, "ab12", Some("buttons")),
            "http://127.0.0.1:7878/edit?view=buttons#ab12",
        );
        assert_eq!(
            editor_url(7878, "ab12", None),
            "http://127.0.0.1:7878/edit#ab12"
        );
    }

    #[test]
    fn instance_lock_excludes_a_second_open_until_released() {
        let dir = std::env::temp_dir().join(format!("tapamori-lock-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let lock = open_instance_lock(&dir, Duration::ZERO).unwrap();

        assert_eq!(
            open_instance_lock(&dir, Duration::ZERO).unwrap_err(),
            "Tapamori is already running from this folder."
        );
        drop(lock);

        let reopened = open_instance_lock(&dir, Duration::ZERO).unwrap();
        drop(reopened);
        fs::remove_file(dir.join("tapamori.lock")).unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn instance_lock_waits_for_the_old_process() {
        let dir = std::env::temp_dir().join(format!("tapamori-lock-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        let lock = open_instance_lock(&dir, Duration::ZERO).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(lock);
        });
        let waited = open_instance_lock(&dir, Duration::from_secs(10)).unwrap();
        release.join().unwrap();
        drop(waited);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn instance_lock_reports_other_io_errors() {
        let dir = std::env::temp_dir().join(format!("tapamori-lock-{}", rand::random::<u64>()));
        let path = dir.join("tapamori.lock");
        let io_error = fs::File::create(&path).unwrap_err();
        assert_eq!(
            open_instance_lock(&dir, Duration::ZERO).unwrap_err(),
            format!("Could not open {}: {io_error}", path.display())
        );
    }
}
