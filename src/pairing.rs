//! Pairing code, device tokens, brute-force lockout and the state file.
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct State {
    pub code: String,
    pub tokens: Vec<String>,
    #[serde(default)]
    pub devices: Vec<Device>,
    /// The PC editor's long-lived secret, sent in the `x-tapamori-editor` header. Survives `new_code`, `rotate` and `remove`.
    #[serde(default)]
    pub editor_token: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub token: String,
    pub label: String,
    pub paired_at: Option<u64>,
    pub last_seen: Option<u64>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct DeviceView {
    pub id: String,
    pub label: String,
    pub paired_at: Option<u64>,
    pub last_seen: Option<u64>,
    pub online: bool,
}

#[derive(Debug, PartialEq)]
pub enum Change {
    Done,
    NotFound,
    SaveFailed(String),
}

#[derive(PartialEq)]
pub enum PairResult {
    Ok(String),
    WrongCode,
    SaveFailed(String),
    Locked { retry_after_secs: u64 },
}

// Tokens never appear in Debug output.
impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("code", &self.code)
            .field("tokens", &vec!["<redacted>"; self.tokens.len()])
            .field("devices", &self.devices)
            .field("editor_token", &"<redacted>")
            .finish()
    }
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device")
            .field("id", &self.id)
            .field("token", &"<redacted>")
            .field("label", &self.label)
            .field("paired_at", &self.paired_at)
            .field("last_seen", &self.last_seen)
            .finish()
    }
}

impl std::fmt::Debug for PairResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ok(_) => f.debug_tuple("Ok").field(&"<redacted>").finish(),
            Self::WrongCode => f.write_str("WrongCode"),
            Self::SaveFailed(e) => f.debug_tuple("SaveFailed").field(e).finish(),
            Self::Locked { retry_after_secs } => f.debug_struct("Locked").field("retry_after_secs", retry_after_secs).finish(),
        }
    }
}

pub struct Pairing {
    state: State,
    path: PathBuf,
    /// Wrong-code state per `source_key`, at most `MAX_SOURCES` entries.
    sources: HashMap<IpAddr, Source>,
    /// Global backoff: counted wrong codes since the global lock last engaged, its round and its end.
    misses: u32,
    round: u32,
    locked_until: Option<Instant>,
    /// Socket ids per token, oldest first.
    live_sockets: HashMap<String, VecDeque<u64>>,
    next_socket: u64,
    changes: watch::Sender<u64>,
    last_flush: Option<u64>,
    last_seen_dirty: bool,
}

/// Wrong-code state of one peer address.
struct Source {
    failures: u32,
    round: u32,
    locked_until: Option<Instant>,
    last_seen: Instant,
    /// Misses counted toward the current global round, at most `MAX_FAILURES`.
    global_contrib: u32,
}

const MAX_FAILURES: u32 = 5;
const MAX_SOURCES: usize = 256;
/// Counted wrong codes from all sources that engage the global lock and rotate the code.
const GLOBAL_FAILURES: u32 = 10;
/// A fifth live socket for one device closes its oldest one.
pub const MAX_LIVE_PER_DEVICE: usize = 4;

/// Constant time for equal lengths; the length itself is not secret.
pub fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
const DEFAULT_LABEL: &str = "Device";

/// Whole seconds until `until`, rounded up; 0 once it has passed.
fn secs_left(until: Instant, now: Instant) -> u64 {
    let rem = until.saturating_duration_since(now);
    rem.as_secs() + u64::from(rem.subsec_nanos() > 0)
}

/// 60 s doubling per round, capped at an hour.
fn lock_secs(round: u32) -> u64 {
    (60u64 << round.min(10)).min(3600)
}

/// The IPv4 address, or the /64 prefix of an IPv6 one; an IPv4-mapped address counts as IPv4.
fn source_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        },
        v4 => v4,
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub fn flush_due(last_flush: Option<u64>, now: u64) -> bool {
    last_flush.is_none_or(|last| now.abs_diff(last) >= 600)
}

pub fn device_label(device: Option<&str>, standalone: bool) -> &'static str {
    match (device, standalone) {
        (Some("ipad"), false) => "iPad",
        (Some("ipad"), true) => "iPad (Home Screen)",
        (Some("iphone"), false) => "iPhone",
        (Some("iphone"), true) => "iPhone (Home Screen)",
        (Some("android"), false) => "Android",
        (Some("android"), true) => "Android (Home Screen)",
        (Some("desktop"), false) => "Computer",
        (Some("desktop"), true) => "Computer (Home Screen)",
        _ => DEFAULT_LABEL,
    }
}

pub fn clean_label(raw: &str) -> Option<String> {
    let label = raw.trim();
    if !(1..=32).contains(&label.chars().count()) || label.chars().any(char::is_control) {
        return None;
    }
    Some(label.to_owned())
}

fn os_bytes<const N: usize>() -> [u8; N] {
    use rand::TryRng;
    let mut b = [0u8; N];
    rand::rngs::SysRng.try_fill_bytes(&mut b).expect("OS RNG unavailable");
    b
}

/// 32 bytes from the OS RNG as 64 lowercase hex characters.
pub fn random_hex() -> String {
    hex::<32>()
}

fn hex<const N: usize>() -> String {
    os_bytes::<N>().iter().map(|b| format!("{b:02x}")).collect()
}

/// Uniform 6-digit code from the OS RNG (rejection sampling avoids modulo bias).
fn new_code_string() -> String {
    loop {
        let n = u32::from_le_bytes(os_bytes::<4>());
        if n < 4_294_000_000 {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

fn is_hex64(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn new_state() -> State {
    State { code: new_code_string(), tokens: Vec::new(), devices: Vec::new(), editor_token: random_hex() }
}

impl State {
    fn add_device(&mut self, token: String, label: &str, time: Option<u64>) {
        let id = loop {
            let id = hex::<8>();
            if !self.devices.iter().any(|device| device.id == id)
                && !self.tokens.iter().any(|token| token.contains(&id))
            {
                break id;
            }
        };
        self.devices.push(Device {
            id,
            token,
            label: label.to_owned(),
            paired_at: time,
            last_seen: time,
        });
    }

    fn reconcile_devices(&mut self) -> bool {
        let before = self.devices.len();
        let mut represented = HashSet::new();
        self.devices.retain(|device| {
            self.tokens.contains(&device.token) && represented.insert(device.token.clone())
        });
        let missing: Vec<_> = self.tokens.iter()
            .filter(|token| represented.insert((*token).clone()))
            .cloned()
            .collect();
        let changed = self.devices.len() != before || !missing.is_empty();
        for token in missing {
            self.add_device(token, DEFAULT_LABEL, None);
        }
        changed
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn write_state(path: &Path, state: &State) -> std::io::Result<()> {
    // Write to a temp file and rename so a crash never leaves a half-written state.
    let contents = serde_json::to_vec_pretty(state)?;
    let tmp = with_suffix(path, ".tmp");
    let mut f = crate::acl::create(&tmp)?;
    let result = f.write_all(&contents).and_then(|()| f.sync_all());
    drop(f);
    let result = result.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

impl Pairing {
    fn fresh(path: &Path, state: State) -> Pairing {
        Pairing {
            state,
            path: path.to_path_buf(),
            sources: HashMap::new(),
            misses: 0,
            round: 0,
            locked_until: None,
            live_sockets: HashMap::new(),
            next_socket: 0,
            changes: watch::channel(0).0,
            last_flush: None,
            last_seen_dirty: false,
        }
    }

    pub fn load_or_create(path: &Path) -> std::io::Result<(Pairing, Option<String>)> {
        let mut warning = None;
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<State>(&bytes) {
                Ok(state) => {
                    let mut pairing = Pairing::fresh(path, state);
                    let fixed = !is_hex64(&pairing.state.editor_token);
                    if fixed {
                        pairing.state.editor_token = random_hex();
                    }
                    if pairing.state.reconcile_devices() | fixed {
                        if let Err(error) = pairing.save(unix_now()) {
                            pairing.last_seen_dirty = true;
                            logln!("[pairing] could not save reconciled state: {error}");
                        }
                    }
                    return Ok((pairing, None));
                }
                Err(_) => {
                    std::fs::rename(path, with_suffix(path, ".broken"))?;
                    warning = Some("tapamori-state.json was unreadable and was moved to tapamori-state.json.broken; all devices must pair again".to_string());
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mut pairing = Pairing::fresh(path, new_state());
        pairing.save(unix_now())?;
        Ok((pairing, warning))
    }

    pub fn editor_token(&self) -> &str {
        &self.state.editor_token
    }

    /// Replaces the editor token; the old one stops working. A failed save keeps the old one.
    pub fn new_editor_token(&mut self) -> std::io::Result<String> {
        let mut state = self.state.clone();
        state.editor_token = random_hex();
        let token = state.editor_token.clone();
        self.save_changed(state, unix_now())?;
        Ok(token)
    }

    pub fn is_editor_token(&self, token: &str) -> bool {
        !self.state.editor_token.is_empty() && same_secret(token.as_bytes(), self.state.editor_token.as_bytes())
    }

    pub fn code(&self) -> &str {
        &self.state.code
    }

    /// A token is returned only after it has been saved.
    /// A persistence failure leaves the failed-code counters unchanged.
    /// Wrong codes lock out their own source. Every `GLOBAL_FAILURES` of them, with at most
    /// `MAX_FAILURES` counted per source and round, lock out everyone and rotate the code.
    pub fn try_pair(&mut self, code: &str, ip: IpAddr, now: Instant, label: &str, unix: u64) -> PairResult {
        let key = source_key(ip);
        let own = self.sources.get(&key).and_then(|source| source.locked_until);
        let wait = self.locked_until.into_iter().chain(own).map(|until| secs_left(until, now)).max().unwrap_or(0);
        if wait > 0 {
            return PairResult::Locked { retry_after_secs: wait };
        }
        if !same_secret(code.as_bytes(), self.state.code.as_bytes()) {
            let Some(source) = self.source(key, now) else {
                // The table is full of locked sources: an untracked miss would escape the per-source cap.
                let shortest = self.sources.values().filter_map(|s| s.locked_until).map(|until| secs_left(until, now)).min();
                return PairResult::Locked { retry_after_secs: shortest.filter(|&secs| secs > 0).unwrap_or(60) };
            };
            source.last_seen = now;
            source.failures += 1;
            let counts = source.global_contrib < MAX_FAILURES;
            source.global_contrib += u32::from(counts);
            if source.failures >= MAX_FAILURES {
                let secs = lock_secs(source.round);
                source.locked_until = Some(now + Duration::from_secs(secs));
                source.round += 1;
                source.failures = 0;
                logln!("[pair] {ip} is locked out for {secs} s after {MAX_FAILURES} wrong codes");
            }
            self.misses += u32::from(counts);
            if self.misses >= GLOBAL_FAILURES {
                let secs = lock_secs(self.round);
                self.locked_until = Some(now + Duration::from_secs(secs));
                self.round += 1;
                self.misses = 0;
                // Each round needs 10 fresh counted misses from at least two sources; per-source locks stay.
                for source in self.sources.values_mut() {
                    source.global_contrib = 0;
                }
                match self.rotate_code() {
                    Ok(()) => logln!("[pair] too many wrong codes; pairing paused for {secs} s and the code was changed"),
                    Err(error) => logln!("[pair] too many wrong codes; pairing paused for {secs} s, but the new code could not be saved: {error}"),
                }
            }
            return PairResult::WrongCode;
        }
        let token = random_hex();
        let mut state = self.state.clone();
        state.tokens.push(token.clone());
        state.add_device(token.clone(), label, Some(unix));
        if let Err(e) = self.save_changed(state, unix) {
            return PairResult::SaveFailed(e.to_string());
        }
        self.sources.remove(&key);
        self.reset_global();
        PairResult::Ok(token)
    }

    /// The entry for `key`; a full table first drops its least recently seen unlocked entry,
    /// and None means every entry is locked.
    fn source(&mut self, key: IpAddr, now: Instant) -> Option<&mut Source> {
        if !self.sources.contains_key(&key) && self.sources.len() >= MAX_SOURCES {
            let oldest = self.sources.iter()
                .filter(|(_, source)| source.locked_until.is_none_or(|until| until <= now))
                .min_by_key(|(_, source)| source.last_seen)
                .map(|(&ip, _)| ip)?;
            self.sources.remove(&oldest);
        }
        Some(self.sources.entry(key).or_insert(Source { failures: 0, round: 0, locked_until: None, last_seen: now, global_contrib: 0 }))
    }

    #[cfg(test)]
    pub fn is_valid(&self, token: &str) -> bool {
        self.state.tokens.iter().any(|t| t == token)
    }

    /// Whether `token` belongs to a paired device; unlike `seen`, it records nothing.
    pub fn is_paired(&self, token: &str) -> bool {
        self.state.devices.iter().any(|device| same_secret(device.token.as_bytes(), token.as_bytes()))
    }

    pub fn has_devices(&self) -> bool {
        !self.state.tokens.is_empty()
    }

    pub fn seen(&mut self, token: &str, unix: u64) -> bool {
        let Some(device) = self.state.devices.iter_mut().find(|device| same_secret(device.token.as_bytes(), token.as_bytes())) else {
            return false;
        };
        if device.last_seen != Some(unix) {
            device.last_seen = Some(unix);
            self.last_seen_dirty = true;
        }
        if self.last_seen_dirty && flush_due(self.last_flush, unix) {
            // Throttle failed attempts as well, while keeping the pending update.
            self.last_flush = Some(unix);
            if let Err(error) = self.save(unix) {
                logln!("[pairing] could not save last seen: {error}");
            }
        }
        true
    }

    /// A new live socket id; over the cap the oldest id is dropped and subscribers are woken to close it.
    pub fn connected(&mut self, token: &str, unix: u64) -> Option<u64> {
        if !self.seen(token, unix) {
            return None;
        }
        let id = self.next_socket;
        self.next_socket += 1;
        let ids = self.live_sockets.entry(token.to_owned()).or_default();
        ids.push_back(id);
        if ids.len() > MAX_LIVE_PER_DEVICE {
            ids.pop_front();
            self.changes.send_modify(|value| *value = value.wrapping_add(1));
        }
        Some(id)
    }

    pub fn disconnected(&mut self, token: &str, id: u64, unix: u64) {
        if self.seen(token, unix) {
            if let Some(ids) = self.live_sockets.get_mut(token) {
                ids.retain(|&live| live != id);
            }
        }
    }

    pub fn live_ok(&self, token: &str, id: u64) -> bool {
        self.live_sockets.get(token).is_some_and(|ids| ids.contains(&id))
    }

    pub fn devices(&self) -> Vec<DeviceView> {
        let mut devices: Vec<_> = self.state.devices.iter().map(|device| DeviceView {
            id: device.id.clone(),
            label: device.label.clone(),
            paired_at: device.paired_at,
            last_seen: device.last_seen,
            online: self.live_sockets.get(&device.token).is_some_and(|ids| !ids.is_empty()),
        }).collect();
        devices.sort_by_key(|device| Reverse(device.last_seen));
        devices
    }

    pub fn rename(&mut self, id: &str, label: String) -> Change {
        let Some(index) = self.state.devices.iter().position(|device| device.id == id) else {
            return Change::NotFound;
        };
        let mut state = self.state.clone();
        state.devices[index].label = label;
        match self.save_changed(state, unix_now()) {
            Ok(()) => Change::Done,
            Err(error) => Change::SaveFailed(error.to_string()),
        }
    }

    /// A fresh token for the device holding `old`, which stops working; the device record stays as it is.
    /// `Ok(None)` for an unknown token; a failed save keeps the old token. Live sockets opened with the old
    /// token are left alone: its next check fails and they close.
    pub fn rotate(&mut self, old: &str) -> std::io::Result<Option<String>> {
        let Some(index) = self.state.devices.iter().position(|device| same_secret(device.token.as_bytes(), old.as_bytes())) else {
            return Ok(None);
        };
        let token = random_hex();
        let mut state = self.state.clone();
        let previous = std::mem::replace(&mut state.devices[index].token, token.clone());
        for saved in state.tokens.iter_mut().filter(|saved| **saved == previous) {
            *saved = token.clone();
        }
        self.save_changed(state, unix_now())?;
        Ok(Some(token))
    }

    pub fn remove(&mut self, id: &str) -> Change {
        let Some(index) = self.state.devices.iter().position(|device| device.id == id) else {
            return Change::NotFound;
        };
        let mut state = self.state.clone();
        let token = state.devices.remove(index).token;
        state.tokens.retain(|saved| saved != &token);
        if let Err(error) = self.save_changed(state, unix_now()) {
            return Change::SaveFailed(error.to_string());
        }
        self.live_sockets.remove(&token);
        self.changes.send_modify(|value| *value = value.wrapping_add(1));
        Change::Done
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        if self.last_seen_dirty {
            self.save(unix_now())?;
        }
        Ok(())
    }

    fn save(&mut self, unix: u64) -> std::io::Result<()> {
        write_state(&self.path, &self.state)?;
        self.last_flush = Some(unix);
        self.last_seen_dirty = false;
        Ok(())
    }

    fn save_changed(&mut self, state: State, unix: u64) -> std::io::Result<()> {
        let previous = std::mem::replace(&mut self.state, state);
        if let Err(error) = self.save(unix) {
            self.state = previous;
            return Err(error);
        }
        Ok(())
    }

    fn reset_global(&mut self) {
        self.misses = 0;
        self.round = 0;
        self.locked_until = None;
        for source in self.sources.values_mut() {
            source.global_contrib = 0;
        }
    }

    /// A new code with devices kept; the lockout state is left as it is, and a failed save keeps the old code.
    /// The pairing watch is not signalled: its subscribers check live sockets, and none reads the code.
    fn rotate_code(&mut self) -> std::io::Result<()> {
        let mut state = self.state.clone();
        while state.code == self.state.code {
            state.code = new_code_string();
        }
        self.save_changed(state, unix_now())
    }

    pub fn new_code(&mut self) -> std::io::Result<()> {
        let mut state = State { code: new_code_string(), tokens: Vec::new(), devices: Vec::new(), editor_token: self.state.editor_token.clone() };
        while state.code == self.state.code {
            state.code = new_code_string();
        }
        self.save_changed(state, unix_now())?;
        self.sources.clear();
        self.reset_global();
        self.live_sockets.clear();
        self.changes.send_modify(|value| *value = value.wrapping_add(1));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const A: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
    const B: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 11));

    fn tmp() -> PathBuf {
        std::env::temp_dir().join(format!("tapamori-test-{}", rand::random::<u64>()))
    }

    fn load(p: &Path) -> Pairing {
        Pairing::load_or_create(p).unwrap().0
    }

    #[test]
    fn debug_output_never_shows_tokens() {
        let token = "ab".repeat(32);
        let device = Device { id: "1111111111111111".into(), token: token.clone(), label: "iPad".into(), paired_at: None, last_seen: None };
        let state = State { code: "123456".into(), tokens: vec![token.clone()], devices: vec![device.clone()], editor_token: token.clone() };
        for out in [format!("{device:?}"), format!("{state:?}"), format!("{:?}", PairResult::Ok(token.clone()))] {
            assert!(!out.contains(&token), "{out}");
            assert!(out.contains("<redacted>"));
        }
        assert!(format!("{state:?}").contains("iPad"));
    }

    #[test]
    fn new_editor_token_replaces_and_saves() {
        let p = tmp();
        let mut pairing = load(&p);
        let old = pairing.editor_token().to_string();
        let new = pairing.new_editor_token().unwrap();
        assert!(is_hex64(&new));
        assert_ne!(new, old);
        assert!(!pairing.is_editor_token(&old));
        assert!(pairing.is_editor_token(&new));
        assert_eq!(load(&p).editor_token(), new);
    }

    #[test]
    fn editor_token_is_created_for_a_v027_state() {
        let p = tmp();
        std::fs::write(&p, r#"{"code":"123456","tokens":[],"devices":[]}"#).unwrap();
        let token = load(&p).editor_token().to_string();
        assert!(is_hex64(&token), "{token}");
        let on_disk: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(on_disk["editor_token"], token.as_str());
        assert_eq!(load(&p).editor_token(), token);
    }

    #[test]
    fn editor_token_survives_new_code_remove_and_rotate() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pairing.editor_token().to_string();
        let code = pairing.code().to_string();
        let PairResult::Ok(device) = pairing.try_pair(&code, A, Instant::now(), "iPad", 1_000) else { panic!() };
        let id = pairing.devices()[0].id.clone();
        assert!(pairing.rotate(&device).unwrap().is_some());
        assert_eq!(pairing.editor_token(), token);
        assert!(matches!(pairing.remove(&id), Change::Done));
        assert_eq!(pairing.editor_token(), token);
        pairing.new_code().unwrap();
        assert_eq!(pairing.editor_token(), token);
        assert_eq!(load(&p).editor_token(), token);
    }

    #[test]
    fn editor_token_is_not_in_debug() {
        let p = tmp();
        let pairing = load(&p);
        assert!(!format!("{:?}", pairing.state).contains(pairing.editor_token()));
    }

    #[test]
    fn is_editor_token_rejects_wrong_and_empty() {
        let p = tmp();
        let pairing = load(&p);
        let token = pairing.editor_token().to_string();
        let mut flipped = token.clone();
        let last = if flipped.pop() == Some('0') { '1' } else { '0' };
        flipped.push(last);
        assert!(pairing.is_editor_token(&token));
        assert!(!pairing.is_editor_token(""));
        assert!(!pairing.is_editor_token(&flipped));
    }

    #[test]
    fn old_format_gets_devices() {
        let p = tmp();
        let tokens = ["ab".repeat(32), "cd".repeat(32)];
        let old = serde_json::json!({"code": "123456", "tokens": tokens});
        std::fs::write(&p, old.to_string()).unwrap();

        let pairing = load(&p);
        assert!(tokens.iter().all(|token| pairing.is_valid(token)));
        let written = std::fs::read(&p).unwrap();
        let migrated: serde_json::Value = serde_json::from_slice(&written).unwrap();
        assert_eq!(migrated["tokens"], old["tokens"]);
        let devices = migrated["devices"].as_array().expect("devices were not written");
        assert_eq!(devices.len(), 2);
        let mut ids = Vec::new();
        for (device, token) in devices.iter().zip(&tokens) {
            let id = device["id"].as_str().unwrap();
            assert_eq!(id.len(), 16);
            assert!(id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            assert!(tokens.iter().all(|token| !token.contains(id)));
            assert_eq!(*device, serde_json::json!({
                "id": id, "token": token, "label": "Device", "paired_at": null, "last_seen": null,
            }));
            ids.push(id);
        }
        assert_ne!(ids[0], ids[1]);

        load(&p);
        assert_eq!(std::fs::read(&p).unwrap(), written);
    }

    fn write_fixture(path: &Path, tokens: &[String], devices: &[serde_json::Value]) -> String {
        let json = serde_json::json!({"code": "123456", "tokens": tokens, "devices": devices, "editor_token": "ee".repeat(32)});
        let contents = format!("{json}\n");
        std::fs::write(path, &contents).unwrap();
        contents
    }

    #[test]
    fn reconcile_save_failure_is_flushed_later() {
        let path = tmp();
        let tokens = ["ab".repeat(32), "cd".repeat(32)];
        let legacy = serde_json::json!({"code": "123456", "tokens": tokens}).to_string();
        std::fs::write(&path, &legacy).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions.clone()).unwrap();

        let result = Pairing::load_or_create(&path);
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions).unwrap();
        let (mut pairing, _) = result.unwrap();
        let devices = pairing.devices();
        assert_eq!(devices.len(), tokens.len());
        assert!(devices.iter().all(|device| !device.id.is_empty()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);

        pairing.flush().unwrap();
        assert_eq!(load(&path).devices(), devices);
        std::fs::remove_file(path).unwrap();
    }

    fn pair_device(pairing: &mut Pairing, label: &str, unix: u64) -> String {
        let code = pairing.code().to_owned();
        let result = pairing.try_pair(&code, A, Instant::now(), label, unix);
        let PairResult::Ok(token) = result else { panic!("expected token, got {result:?}") };
        token
    }

    #[cfg(windows)]
    #[test]
    fn state_file_is_owner_only() {
        let p = tmp();
        Pairing::load_or_create(&p).unwrap();
        crate::acl::assert_private(&p);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn new_format_loads() {
        let p = tmp();
        let token = "ab".repeat(32);
        let contents = write_fixture(&p, std::slice::from_ref(&token), &[serde_json::json!({
            "id": "9f2c41d07ab35e18", "token": token, "label": "iPad",
            "paired_at": 1764806400, "last_seen": 1764810000,
        })]);

        let pairing = load(&p);
        assert!(pairing.is_valid(&token));
        assert_eq!(pairing.devices(), [DeviceView {
            id: "9f2c41d07ab35e18".into(), label: "iPad".into(), paired_at: Some(1764806400),
            last_seen: Some(1764810000), online: false,
        }]);
        assert_eq!(std::fs::read(&p).unwrap(), contents.as_bytes());
    }

    #[test]
    fn reconcile_rules() {
        let p = tmp();
        let tokens = ["ab".repeat(32), "cd".repeat(32)];
        write_fixture(&p, &tokens, &[
            serde_json::json!({"id": "1111111111111111", "token": tokens[0], "label": "Keep", "paired_at": null, "last_seen": null}),
            serde_json::json!({"id": "2222222222222222", "token": "ef".repeat(32), "label": "Orphan", "paired_at": null, "last_seen": null}),
            serde_json::json!({"id": "3333333333333333", "token": tokens[0], "label": "Duplicate", "paired_at": null, "last_seen": null}),
        ]);

        let pairing = load(&p);
        let devices = pairing.devices();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].id, "1111111111111111");
        assert_eq!(devices[0].label, "Keep");
        assert_eq!(devices[1].label, "Device");
        let persisted: State = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(persisted.tokens, tokens);
        assert_eq!(load(&p).devices(), devices);
    }

    #[test]
    fn v07_reads_written_state() {
        #[derive(Deserialize)]
        struct V07 {
            code: String,
            tokens: Vec<String>,
        }

        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "Device", 1_000);
        let legacy: V07 = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(legacy.code, pairing.code());
        assert_eq!(legacy.tokens, [token]);
    }

    #[test]
    fn pair_records_device() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 5_000);
        let devices = pairing.devices();
        assert_eq!(devices.len(), 1);
        let device = &devices[0];
        assert_eq!(device.label, "iPad");
        assert_eq!(device.paired_at, Some(5_000));
        assert_eq!(device.last_seen, Some(5_000));
        assert!(!device.online);
        assert_eq!(load(&p).devices(), devices);
        let json = serde_json::to_string(&devices).unwrap();
        assert!(!json.contains("\"token\""));
        assert!(!json.contains(&token));
    }

    fn replace_with_directory(path: &Path) {
        std::fs::remove_file(path).unwrap();
        std::fs::create_dir(path).unwrap();
    }

    #[test]
    fn pair_save_failure_keeps_no_device() {
        let p = tmp();
        let mut pairing = load(&p);
        replace_with_directory(&p);
        let code = pairing.code().to_owned();

        assert!(matches!(pairing.try_pair(&code, A, Instant::now(), "iPad", 5_000), PairResult::SaveFailed(_)));
        assert!(pairing.devices().is_empty());
        assert!(!pairing.has_devices());
    }

    #[test]
    fn device_label_table() {
        for (device, label, standalone) in [
            ("ipad", "iPad", "iPad (Home Screen)"),
            ("iphone", "iPhone", "iPhone (Home Screen)"),
            ("android", "Android", "Android (Home Screen)"),
            ("desktop", "Computer", "Computer (Home Screen)"),
        ] {
            assert_eq!(device_label(Some(device), false), label);
            assert_eq!(device_label(Some(device), true), standalone);
        }
        for unknown in [None, Some("iPad"), Some("tablet"), Some(""), Some("ipad ")] {
            assert_eq!(device_label(unknown, false), "Device");
            assert_eq!(device_label(unknown, true), "Device");
        }
    }

    #[test]
    fn clean_label_rules() {
        assert_eq!(clean_label("  Küche  ").as_deref(), Some("Küche"));
        let max = "é".repeat(32);
        assert_eq!(clean_label(&max).as_deref(), Some(max.as_str()));
        assert_eq!(clean_label(&"é".repeat(33)), None);
        for invalid in ["", "   ", "a\nb", "a\u{7}"] {
            assert_eq!(clean_label(invalid), None);
        }
        assert_eq!(clean_label("😀").as_deref(), Some("😀"));
    }

    #[test]
    fn flush_due_rules() {
        assert!(flush_due(None, 1_000));
        assert!(!flush_due(Some(1_000), 1_599));
        assert!(flush_due(Some(1_000), 1_600));
        assert!(flush_due(Some(1_000), 300));
    }

    #[test]
    fn seen_writes_at_most_every_ten_minutes() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 1_000);

        assert!(pairing.seen(&token, 1_100));
        assert_eq!(pairing.devices()[0].last_seen, Some(1_100));
        assert_eq!(load(&p).devices()[0].last_seen, Some(1_000));
        assert!(pairing.seen(&token, 1_600));
        assert_eq!(load(&p).devices()[0].last_seen, Some(1_600));
        assert!(pairing.seen(&token, 1_700));
        assert_eq!(pairing.devices()[0].last_seen, Some(1_700));
        assert_eq!(load(&p).devices()[0].last_seen, Some(1_600));
        pairing.flush().unwrap();
        assert_eq!(load(&p).devices()[0].last_seen, Some(1_700));

        let saved = std::fs::read(&p).unwrap();
        assert!(!pairing.seen("unknown", 3_000));
        assert_eq!(std::fs::read(&p).unwrap(), saved);
        replace_with_directory(&p);
        pairing.flush().unwrap();
    }

    #[test]
    fn failed_seen_write_waits_for_next_interval() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 1_000);
        let saved = std::fs::read(&p).unwrap();
        replace_with_directory(&p);

        assert!(pairing.seen(&token, 1_600));
        assert_eq!(pairing.devices()[0].last_seen, Some(1_600));
        std::fs::remove_dir(&p).unwrap();
        std::fs::write(&p, &saved).unwrap();
        assert!(pairing.seen(&token, 2_199));
        assert_eq!(std::fs::read(&p).unwrap(), saved);
        assert!(pairing.seen(&token, 2_200));
        assert_eq!(load(&p).devices()[0].last_seen, Some(2_200));
    }

    #[test]
    fn is_paired_has_no_side_effects() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 1_000);
        let saved = std::fs::read(&p).unwrap();

        assert!(pairing.is_paired(&token));
        assert!(!pairing.is_paired(&"cd".repeat(32)));
        assert!(!pairing.is_paired(""));
        assert_eq!(pairing.devices()[0].last_seen, Some(1_000));
        assert!(!pairing.last_seen_dirty);
        assert_eq!(std::fs::read(&p).unwrap(), saved);
    }

    #[test]
    fn same_secret_rules() {
        assert!(same_secret(b"482913", b"482913"));
        assert!(!same_secret(b"482913", b"482914"));
        assert!(!same_secret(b"482913", b"48291"));
        assert!(same_secret(b"", b""));
    }

    #[test]
    fn live_sockets_capped_at_four() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 1_000);
        let mut receiver = pairing.subscribe();
        receiver.mark_unchanged();

        let ids: Vec<u64> = (0..5).map(|i| pairing.connected(&token, 1_100 + i).unwrap()).collect();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 5);
        assert!(!pairing.live_ok(&token, ids[0]));
        assert!(ids[1..].iter().all(|&id| pairing.live_ok(&token, id)));
        assert!(receiver.has_changed().unwrap());
        assert!(pairing.devices()[0].online);
        assert!(!load(&p).devices()[0].online);

        pairing.disconnected(&token, ids[0], 1_200);
        assert!(ids[1..].iter().all(|&id| pairing.live_ok(&token, id)));
        assert!(pairing.devices()[0].online);
        for &id in &ids[1..4] {
            pairing.disconnected(&token, id, 1_300);
            assert!(pairing.devices()[0].online);
        }
        pairing.disconnected(&token, ids[4], 1_700);
        assert!(!pairing.devices()[0].online);
        assert_eq!(pairing.devices()[0].last_seen, Some(1_700));

        assert_eq!(pairing.connected("unknown", 3_000), None);
        pairing.disconnected("unknown", 0, 3_001);
        assert_eq!(pairing.devices().len(), 1);
    }

    #[test]
    fn devices_sorted_by_last_seen() {
        let p = tmp();
        let tokens = ["ab".repeat(32), "cd".repeat(32), "ef".repeat(32), "01".repeat(32)];
        write_fixture(&p, &tokens, &[
            serde_json::json!({"id": "1111111111111111", "token": tokens[0], "label": "First", "paired_at": null, "last_seen": 100}),
            serde_json::json!({"id": "2222222222222222", "token": tokens[1], "label": "Legacy", "paired_at": null, "last_seen": null}),
            serde_json::json!({"id": "3333333333333333", "token": tokens[2], "label": "Latest", "paired_at": null, "last_seen": 300}),
            serde_json::json!({"id": "4444444444444444", "token": tokens[3], "label": "Second", "paired_at": null, "last_seen": 100}),
        ]);

        let devices = load(&p).devices();
        let order: Vec<_> = devices.iter().map(|device| device.label.as_str()).collect();
        assert_eq!(order, ["Latest", "First", "Second", "Legacy"]);
    }

    #[test]
    fn rename_and_remove() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 1_000);
        let id = pairing.devices()[0].id.clone();
        let other = pair_device(&mut pairing, "iPhone", 1_001);

        assert_eq!(pairing.rename("unknown", "Kitchen".into()), Change::NotFound);
        assert!(pairing.seen(&token, 1_100));
        assert_eq!(pairing.rename(&id, "Kitchen".into()), Change::Done);
        let devices = load(&p).devices();
        assert_eq!(devices[0].label, "Kitchen");
        assert_eq!(devices[0].last_seen, Some(1_100));
        pairing.connected(&token, unix_now());
        assert_eq!(pairing.remove(&id), Change::Done);
        assert!(!pairing.is_valid(&token));
        assert!(!pairing.seen(&token, 1_101));
        assert!(pairing.is_valid(&other));
        let reloaded = load(&p);
        assert!(!reloaded.is_valid(&token));
        assert!(reloaded.is_valid(&other));
        assert_eq!(reloaded.devices().len(), 1);
        assert_eq!(pairing.remove(&id), Change::NotFound);
    }

    #[test]
    fn remove_save_failure_keeps_device() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 1_000);
        pairing.connected(&token, 1_100);
        let devices = pairing.devices();
        let id = &devices[0].id;
        let receiver = pairing.subscribe();
        replace_with_directory(&p);

        assert!(matches!(pairing.remove(id), Change::SaveFailed(_)));
        assert!(pairing.is_valid(&token));
        assert_eq!(pairing.devices(), devices);
        assert!(!receiver.has_changed().unwrap());
        assert!(matches!(pairing.rename(id, "Kitchen".into()), Change::SaveFailed(_)));
        assert_eq!(pairing.devices(), devices);
    }

    #[test]
    fn changes_bump_the_channel() {
        let mut pairing = load(&tmp());
        let token = pair_device(&mut pairing, "iPad", 1_000);
        let id = pairing.devices()[0].id.clone();
        let mut receiver = pairing.subscribe();
        let initial = *receiver.borrow_and_update();

        assert!(pairing.seen(&token, 1_100));
        assert_eq!(pairing.rename(&id, "Kitchen".into()), Change::Done);
        assert!(!receiver.has_changed().unwrap());
        assert_eq!(pairing.remove(&id), Change::Done);
        assert!(receiver.has_changed().unwrap());
        assert_eq!(*receiver.borrow_and_update(), initial + 1);
        pairing.new_code().unwrap();
        assert!(receiver.has_changed().unwrap());
        assert_eq!(*receiver.borrow_and_update(), initial + 2);
    }

    #[test]
    fn new_code_clears_devices() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 1_000);
        pairing.connected(&token, 1_100);

        pairing.new_code().unwrap();
        assert!(pairing.devices().is_empty());
        assert!(load(&p).devices().is_empty());
    }

    #[test]
    fn random_hex_is_64_lowercase_hex_and_differs() {
        let a = random_hex();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(a, random_hex());
    }

    #[test]
    fn creates_state_with_six_digit_code() {
        let p = tmp();
        let pairing = load(&p);
        assert_eq!(pairing.code().len(), 6);
        assert!(pairing.code().chars().all(|c| c.is_ascii_digit()));
        assert!(p.exists());
    }

    #[test]
    fn code_is_stable_across_reload() {
        let p = tmp();
        let a = load(&p).code().to_string();
        assert_eq!(load(&p).code(), a);
    }

    #[test]
    fn right_code_gives_64_hex_token_and_persists() {
        let p = tmp();
        let mut pairing = load(&p);
        let code = pairing.code().to_string();
        let PairResult::Ok(t) = pairing.try_pair(&code, A, Instant::now(), "Device", 1_000) else {
            panic!("expected Ok")
        };
        assert_eq!(t.len(), 64);
        assert!(t.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert!(pairing.is_valid(&t));
        assert!(load(&p).is_valid(&t));
    }

    #[test]
    fn wrong_code_rejected() {
        let mut pairing = load(&tmp());
        assert_eq!(pairing.try_pair("xxxxxx", A, Instant::now(), "Device", 1_000), PairResult::WrongCode);
    }

    #[test]
    fn lockout_after_five_and_doubles() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let mut now = Instant::now();
        // B's rounds start at 60 s again after A has escalated to the cap. B's second round
        // completes 5 + 5 global misses; that 60 s global lock ends before B's own.
        for ip in [A, B] {
            let mut wait = 60;
            for _ in 0..8 {
                fail(&mut pairing, ip, now, 5);
                assert_eq!(pairing.try_pair(&code, ip, now, "Device", 1_000), PairResult::Locked { retry_after_secs: wait });
                now += Duration::from_secs(wait + 1);
                wait = (wait * 2).min(3600);
            }
            assert_eq!(wait, 3600);
        }
    }

    fn fail(pairing: &mut Pairing, ip: IpAddr, now: Instant, times: usize) {
        for _ in 0..times {
            assert_eq!(pairing.try_pair("xxxxxx", ip, now, "Device", 1_000), PairResult::WrongCode);
        }
    }

    fn ip(n: u32) -> IpAddr {
        IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + n))
    }

    #[test]
    fn locked_source_does_not_lock_others() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        fail(&mut pairing, A, now, 5);
        assert_eq!(pairing.try_pair(&code, A, now, "Device", 1_000), PairResult::Locked { retry_after_secs: 60 });
        fail(&mut pairing, B, now, 4);
        assert!(matches!(pairing.try_pair(&code, B, now, "Device", 1_000), PairResult::Ok(_)));
        // B's success leaves A locked and resets only B.
        assert_eq!(pairing.try_pair(&code, A, now, "Device", 1_000), PairResult::Locked { retry_after_secs: 60 });
        fail(&mut pairing, B, now, 4);
        assert!(matches!(pairing.try_pair(&code, B, now, "Device", 1_000), PairResult::Ok(_)));
    }

    #[test]
    fn source_table_is_bounded_and_evicts_oldest_unlocked() {
        let mut pairing = load(&tmp());
        let now = Instant::now();
        for n in 0..MAX_SOURCES as u32 {
            let last_seen = now + Duration::from_secs(n.into());
            pairing.sources.insert(ip(n), Source { failures: 1, round: 0, locked_until: None, last_seen, global_contrib: 1 });
        }
        pairing.sources.get_mut(&ip(0)).unwrap().locked_until = Some(now + Duration::from_secs(3600));
        pairing.sources.get_mut(&ip(2)).unwrap().locked_until = Some(now + Duration::from_secs(60));
        let later = now + Duration::from_secs(300);

        // ip(0) is oldest but locked; ip(1) is the oldest unlocked one.
        fail(&mut pairing, ip(1000), later, 1);
        assert_eq!(pairing.sources.len(), MAX_SOURCES);
        assert!(pairing.sources.contains_key(&ip(0)));
        assert!(!pairing.sources.contains_key(&ip(1)));
        assert_eq!(pairing.sources[&ip(1000)].failures, 1);
        // An expired lock no longer protects ip(2).
        fail(&mut pairing, ip(1001), later, 1);
        assert!(!pairing.sources.contains_key(&ip(2)));
        assert!(pairing.sources.contains_key(&ip(1001)));

        // All locked: a new source cannot be tracked, so it waits for the shortest lock and never counts globally.
        for source in pairing.sources.values_mut() {
            source.locked_until = Some(later + Duration::from_secs(60));
        }
        pairing.sources.get_mut(&ip(1001)).unwrap().locked_until = Some(later + Duration::from_secs(30));
        let (misses, code) = (pairing.misses, pairing.code().to_string());
        for _ in 0..2 * GLOBAL_FAILURES {
            assert_eq!(pairing.try_pair("xxxxxx", ip(1002), later, "Device", 1_000), locked(30));
        }
        assert_eq!(pairing.sources.len(), MAX_SOURCES);
        assert!(!pairing.sources.contains_key(&ip(1002)));
        assert_eq!((pairing.misses, pairing.code()), (misses, code.as_str()));
        assert!(pairing.locked_until.is_none());
    }

    fn locked(retry_after_secs: u64) -> PairResult {
        PairResult::Locked { retry_after_secs }
    }

    fn try_code(pairing: &mut Pairing, ip: IpAddr, now: Instant) -> PairResult {
        let code = pairing.code().to_string();
        pairing.try_pair(&code, ip, now, "Device", 1_000)
    }

    #[test]
    fn one_source_alone_never_triggers_the_global_lock() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        fail(&mut pairing, A, now, 5);
        for _ in 0..20 {
            assert_eq!(pairing.try_pair("xxxxxx", A, now, "Device", 1_000), locked(60));
        }
        // 15 wrong codes, waiting out each lock: only the first 5 count globally.
        fail(&mut pairing, A, now + Duration::from_secs(60), 5);
        let last = now + Duration::from_secs(180);
        fail(&mut pairing, A, last, 5);
        assert_eq!(try_code(&mut pairing, A, last), locked(240));
        assert_eq!(pairing.misses, 5);
        assert_eq!(pairing.code(), code);
        assert!(matches!(try_code(&mut pairing, B, last), PairResult::Ok(_)));
    }

    #[test]
    fn ten_misses_lock_everyone_and_rotate_the_code() {
        let p = tmp();
        let mut pairing = load(&p);
        let token = pair_device(&mut pairing, "iPad", 1_000);
        let old = pairing.code().to_string();
        let now = Instant::now();
        fail(&mut pairing, A, now, 5);
        fail(&mut pairing, B, now, 5);

        let new = pairing.code().to_string();
        assert_ne!(new, old);
        assert_eq!(load(&p).code(), new);
        assert!(pairing.is_paired(&token));
        assert!(load(&p).is_valid(&token));
        assert_eq!(try_code(&mut pairing, ip(1), now + Duration::from_millis(500)), locked(60));
        let after = now + Duration::from_secs(60);
        assert_eq!(pairing.try_pair(&old, ip(1), after, "Device", 1_000), PairResult::WrongCode);
        assert!(matches!(pairing.try_pair(&new, ip(1), after, "Device", 1_000), PairResult::Ok(_)));
    }

    #[test]
    fn rotations_escalate() {
        let mut pairing = load(&tmp());
        let first = pairing.code().to_string();
        let now = Instant::now();
        fail(&mut pairing, ip(1), now, 5);
        fail(&mut pairing, ip(2), now, 5);
        let second = pairing.code().to_string();
        assert_ne!(second, first);
        let later = now + Duration::from_secs(60);
        fail(&mut pairing, ip(3), later, 5);
        fail(&mut pairing, ip(4), later, 5);
        assert_eq!(try_code(&mut pairing, ip(5), later), locked(120));
        // A rotation only excludes the code it replaces; an earlier one may come back.
        assert_ne!(pairing.code(), second);
    }

    #[test]
    fn capped_sources_count_again_in_the_next_global_round() {
        let mut pairing = load(&tmp());
        let now = Instant::now();
        fail(&mut pairing, A, now, 5);
        fail(&mut pairing, B, now, 5);
        let later = now + Duration::from_secs(60);
        fail(&mut pairing, A, later, 5);
        fail(&mut pairing, B, later, 5);
        assert_eq!(try_code(&mut pairing, ip(1), later), locked(120));
    }

    #[test]
    fn one_source_alone_never_triggers_the_next_global_round() {
        let mut pairing = load(&tmp());
        let now = Instant::now();
        fail(&mut pairing, A, now, 5);
        fail(&mut pairing, B, now, 5);
        let code = pairing.code().to_string();
        // A's locks after the first global round: 120 s, then 240 s.
        for at in [60, 180, 420] {
            fail(&mut pairing, A, now + Duration::from_secs(at), 5);
        }
        assert_eq!(pairing.misses, 5);
        assert_eq!(pairing.code(), code);
        assert!(matches!(try_code(&mut pairing, ip(1), now + Duration::from_secs(420)), PairResult::Ok(_)));
    }

    #[test]
    fn source_lock_survives_a_rotation() {
        let mut pairing = load(&tmp());
        let now = Instant::now();
        fail(&mut pairing, A, now, 5);
        let old = pairing.code().to_string();
        fail(&mut pairing, B, now, 5);
        assert_ne!(pairing.code(), old);
        assert_eq!(pairing.sources[&A].round, 1);
        assert_eq!(pairing.sources[&B].round, 1);
        // A's second round is 120 s, and its 5 misses count toward the next global round.
        let later = now + Duration::from_secs(60);
        fail(&mut pairing, A, later, 5);
        assert_eq!(try_code(&mut pairing, A, later), locked(120));
        assert!(matches!(try_code(&mut pairing, ip(1), later), PairResult::Ok(_)));
    }

    #[test]
    fn ipv6_sources_share_a_64_prefix_and_mapped_ipv4_is_ipv4() {
        let mut pairing = load(&tmp());
        let now = Instant::now();
        let v6 = |s: &str| s.parse::<IpAddr>().unwrap();
        fail(&mut pairing, v6("2001:db8::1"), now, 3);
        fail(&mut pairing, v6("2001:db8::ffff:2"), now, 2);
        assert_eq!(try_code(&mut pairing, v6("2001:db8::abcd"), now), locked(60));
        fail(&mut pairing, A, now, 2);
        fail(&mut pairing, v6("::ffff:192.168.1.10"), now, 2);
        assert_eq!(pairing.sources.len(), 2);
        assert_eq!(pairing.sources[&A].failures, 4);
        assert!(matches!(try_code(&mut pairing, v6("2001:db8:0:1::1"), now), PairResult::Ok(_)));
    }

    #[test]
    fn successful_pair_resets_the_global_state() {
        let mut pairing = load(&tmp());
        let now = Instant::now();
        fail(&mut pairing, ip(1), now, 5);
        fail(&mut pairing, ip(2), now, 4);
        assert!(matches!(try_code(&mut pairing, ip(3), now), PairResult::Ok(_)));
        let code = pairing.code().to_string();
        fail(&mut pairing, ip(4), now, 5);
        fail(&mut pairing, ip(5), now, 4);
        assert_eq!(pairing.code(), code, "nine misses since the success");

        let mut pairing = load(&tmp());
        fail(&mut pairing, ip(1), now, 5);
        fail(&mut pairing, ip(2), now, 5); // global round 1 done
        let later = now + Duration::from_secs(60);
        assert!(matches!(try_code(&mut pairing, ip(3), later), PairResult::Ok(_)));
        // The success also lets ip(1) and ip(2) count again, and the global round starts over.
        fail(&mut pairing, ip(1), later, 5);
        fail(&mut pairing, ip(2), later, 5);
        assert_eq!(try_code(&mut pairing, ip(6), later), locked(60));
    }

    #[test]
    fn rotation_save_failure_keeps_the_old_code() {
        let p = tmp();
        let mut pairing = load(&p);
        let old = pairing.code().to_string();
        let now = Instant::now();
        replace_with_directory(&p);
        fail(&mut pairing, A, now, 5);
        fail(&mut pairing, B, now, 5);
        assert_eq!(pairing.code(), old);
        assert_eq!(pairing.try_pair(&old, ip(1), now, "Device", 1_000), locked(60));
    }

    #[test]
    fn correct_code_during_lock_is_rejected() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", A, now, "Device", 1_000);
        }
        let r = pairing.try_pair(&code, A, now + Duration::from_secs(10), "Device", 1_000);
        assert_eq!(r, PairResult::Locked { retry_after_secs: 50 });
    }

    #[test]
    fn success_resets_counter() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        for _ in 0..4 {
            pairing.try_pair("xxxxxx", A, now, "Device", 1_000);
        }
        assert!(matches!(pairing.try_pair(&code, A, now, "Device", 1_000), PairResult::Ok(_)));
        for _ in 0..4 {
            assert_eq!(pairing.try_pair("xxxxxx", A, now, "Device", 1_000), PairResult::WrongCode);
        }
        assert!(matches!(pairing.try_pair(&code, A, now, "Device", 1_000), PairResult::Ok(_)));
    }

    #[test]
    fn new_code_unpairs_all() {
        let p = tmp();
        let mut pairing = load(&p);
        let now = Instant::now();
        let code = pairing.code().to_string();
        let PairResult::Ok(t1) = pairing.try_pair(&code, A, now, "Device", 1_000) else { panic!() };
        let PairResult::Ok(t2) = pairing.try_pair(&code, A, now, "Device", 1_000) else { panic!() };
        pairing.new_code().unwrap();
        assert_ne!(pairing.code(), code);
        assert!(!pairing.is_valid(&t1) && !pairing.is_valid(&t2));
        let reloaded = load(&p);
        assert!(!reloaded.is_valid(&t1) && !reloaded.is_valid(&t2));
        assert_eq!(reloaded.code(), pairing.code());
    }

    #[test]
    fn new_code_clears_lockout() {
        let mut pairing = load(&tmp());
        let now = Instant::now();
        fail(&mut pairing, A, now, 5);
        fail(&mut pairing, B, now, 5);
        assert_eq!(try_code(&mut pairing, ip(1), now), locked(60));

        pairing.new_code().unwrap();
        assert!(pairing.sources.is_empty());
        assert_eq!(pairing.misses, 0);
        let result = try_code(&mut pairing, A, now);
        assert!(matches!(result, PairResult::Ok(_)), "{result:?}");
        // The global round restarted: the next lock is 60 s again.
        fail(&mut pairing, ip(2), now, 5);
        fail(&mut pairing, ip(3), now, 5);
        assert_eq!(try_code(&mut pairing, ip(4), now), locked(60));
    }

    #[test]
    fn has_devices_tracks_tokens() {
        let mut pairing = load(&tmp());
        assert!(!pairing.has_devices());
        let code = pairing.code().to_string();
        assert!(matches!(pairing.try_pair(&code, A, Instant::now(), "Device", 1_000), PairResult::Ok(_)));
        assert!(pairing.has_devices());
        pairing.new_code().unwrap();
        assert!(!pairing.has_devices());
    }

    #[test]
    fn corrupt_state_is_moved_aside() {
        let p = tmp();
        std::fs::write(&p, "not json").unwrap();
        let (pairing, warning) = Pairing::load_or_create(&p).unwrap();
        assert!(warning.is_some());
        let mut broken = p.clone().into_os_string();
        broken.push(".broken");
        assert!(Path::new(&broken).exists());
        assert_eq!(pairing.code().len(), 6);
        assert_eq!(load(&p).code(), pairing.code());
    }

    #[test]
    fn retry_after_rounds_up_fractions() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", A, now, "Device", 1_000);
        }
        let r = pairing.try_pair(&code, A, now + Duration::from_millis(800), "Device", 1_000);
        assert_eq!(r, PairResult::Locked { retry_after_secs: 60 });
    }

    #[test]
    fn attempt_at_expiry_is_evaluated() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", A, now, "Device", 1_000);
        }
        assert!(matches!(pairing.try_pair(&code, A, now + Duration::from_secs(60), "Device", 1_000), PairResult::Ok(_)));
    }

    #[test]
    fn success_in_escalated_round_resets_to_60s() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let mut now = Instant::now();
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", A, now, "Device", 1_000);
        }
        now += Duration::from_secs(61);
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", A, now, "Device", 1_000); // round 2: 120 s
        }
        now += Duration::from_secs(121);
        assert!(matches!(pairing.try_pair(&code, A, now, "Device", 1_000), PairResult::Ok(_)));
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", A, now, "Device", 1_000);
        }
        assert_eq!(pairing.try_pair(&code, A, now, "Device", 1_000), PairResult::Locked { retry_after_secs: 60 });
    }
}
