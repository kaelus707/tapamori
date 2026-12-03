#[macro_use]
mod log;
mod actions;
mod audio;
mod autostart;
mod config;
mod console;
mod keys;
mod pairing;
mod server;
mod tray;

use std::{
    fs,
    io::{ErrorKind, IsTerminal},
    net::SocketAddr,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};

use config::{parse, Deck, DEFAULT_TOML};
use console::{lan_urls, qr_text, read_key, wait_for_enter};
use pairing::Pairing;
use server::{router, AppState};
use tokio::net::TcpListener;
use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;

#[tokio::main]
async fn main() -> ExitCode {
    let (dir, _instance_lock) = match locate_and_lock() {
        Ok(instance) => instance,
        Err(error) => return startup_failed(&error),
    };
    log::init(&dir.join("tapamori.log"));
    if let Err(error) = start(&dir).await {
        logln!("[startup] {error}");
        return startup_failed(&error);
    }
    ExitCode::SUCCESS
}

fn startup_failed(error: &str) -> ExitCode {
    eprintln!("{error}");
    wait_for_enter();
    ExitCode::FAILURE
}

fn locate_and_lock() -> Result<(PathBuf, fs::File), String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("Could not locate tapamori.exe: {error}"))?;
    let dir = exe
        .parent()
        .ok_or("Could not locate the folder containing tapamori.exe.")?;
    let lock = open_instance_lock(dir)?;
    Ok((dir.to_path_buf(), lock))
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

async fn start(dir: &Path) -> Result<(), String> {
    let config_path = dir.join("tapamori.toml");

    let source = match fs::read_to_string(&config_path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            fs::write(&config_path, DEFAULT_TOML).map_err(|_| {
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
            (
                Deck {
                    port: 7878,
                    columns: 5,
                    buttons: Vec::new(),
                },
                Some(error),
            )
        }
    };

    let port = deck.port;
    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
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

    // Sender stays alive for the server's lifetime; Task 8 hands it to the audio poller.
    let (_live_tx, live_rx) = tokio::sync::watch::channel(audio::LiveState::default());
    let state = Arc::new(AppState {
        config_path,
        deck: Mutex::new(deck),
        pairing: Mutex::new(pairing),
        runner: Arc::new(actions::run),
        last_error: Mutex::new(last_error),
        port,
        live: live_rx,
    });

    println!("Tapamori v{}", env!("CARGO_PKG_VERSION"));
    let urls = lan_urls(port);
    for url in &urls {
        println!("{url}");
    }
    if let Some(url) = urls.first() {
        println!("{}", qr_text(url));
    } else {
        println!("No network found. Connect this PC to your local network.");
    }
    println!("Pairing code: {}", state.pairing.lock().unwrap().code());
    println!("Press N for a new pairing code");

    if std::io::stdin().is_terminal() {
        let keyboard_state = Arc::clone(&state);
        std::thread::spawn(move || pairing_keys(&keyboard_state));
    }

    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|error| format!("Could not serve Tapamori: {error}"))
}

fn pairing_keys(state: &AppState) {
    loop {
        match read_key() {
            'n' | 'N' => {}
            '\0' => return,
            _ => continue,
        }

        println!("Generate a new code and unpair all devices? (Y/N)");
        match read_key() {
            'y' | 'Y' => {}
            '\0' => return,
            _ => {
                println!("Cancelled");
                continue;
            }
        }

        let mut pairing = state.pairing.lock().unwrap();
        match pairing.new_code() {
            Ok(()) => println!("Pairing code: {}", pairing.code()),
            Err(error) => logln!("Could not generate a new pairing code: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
