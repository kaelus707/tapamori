use crate::{autostart, log, tray, update};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub trait System: Send + Sync {
    fn autostart(&self) -> bool;
    fn set_autostart(&self, on: bool) -> Result<(), String>;
    /// Opens with the default program; `notepad_fallback` retries with notepad.exe.
    fn open_file(&self, path: &Path, notepad_fallback: bool) -> Result<(), String>;
    fn log_path(&self) -> PathBuf;
    /// Blocking: fetch + update::outcome against env!("CARGO_PKG_VERSION").
    fn check_update(&self) -> crate::update::Outcome;
    /// Blocking: update::install, then quits as the tray's Quit does so the new process gets the lock.
    fn install_update(&self, release: &update::Release) -> Result<(), String>;
}

pub struct WinSystem {
    pub exe: PathBuf,
    pub dir: PathBuf,
    /// Saves pairing as the tray's Quit does, for an exit that cannot go through the tray.
    pub flush: Arc<dyn Fn() + Send + Sync>,
}

/// Under the new process's 15 s lock wait.
const QUIT_FALLBACK: Duration = Duration::from_secs(5);

/// The last resort when the tray never quits (a modal loop left open): flush, then exit.
fn quit_fallback(wait: Duration, flush: &dyn Fn(), exit: &dyn Fn()) {
    std::thread::sleep(wait);
    flush();
    exit();
}

impl System for WinSystem {
    fn autostart(&self) -> bool {
        autostart::is_enabled(&self.exe)
    }

    fn set_autostart(&self, on: bool) -> Result<(), String> {
        autostart::set_enabled(&self.exe, on)?;
        if on {
            warn_legacy_startup_shortcut();
        }
        Ok(())
    }

    fn open_file(&self, path: &Path, notepad_fallback: bool) -> Result<(), String> {
        let target = path.to_string_lossy();
        if tray::open(&target) || (notepad_fallback && tray::open_with("notepad.exe", &target)) {
            Ok(())
        } else {
            Err("Windows could not launch an associated program".into())
        }
    }

    fn log_path(&self) -> PathBuf {
        log::path().unwrap_or_else(|| self.dir.join("tapamori.log"))
    }

    fn check_update(&self) -> update::Outcome {
        update::outcome(
            update::fetch(&update::api_url(), update::TIMEOUT),
            env!("CARGO_PKG_VERSION"),
        )
    }

    fn install_update(&self, release: &update::Release) -> Result<(), String> {
        tray::set_updating(Some(&release.name));
        let result = update::install(release, &self.exe, &|exe| {
            std::process::Command::new(exe).arg("--after-update").spawn().map(drop)
        });
        if result.is_err() {
            tray::set_updating(None);
        }
        result?;
        // The tray's Quit flushes pairing; exiting then frees the lock and the port for the new process.
        tray::request_quit();
        let flush = self.flush.clone();
        std::thread::spawn(move || quit_fallback(QUIT_FALLBACK, &*flush, &|| std::process::exit(0)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Mutex, time::Instant};

    #[test]
    fn quit_fallback_waits_then_flushes_then_exits() {
        let calls = Mutex::new(Vec::new());
        let start = Instant::now();
        quit_fallback(
            Duration::from_millis(50),
            &|| calls.lock().unwrap().push("flush"),
            &|| calls.lock().unwrap().push("exit"),
        );
        assert!(start.elapsed() >= Duration::from_millis(50));
        assert_eq!(*calls.lock().unwrap(), ["flush", "exit"]);
    }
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
