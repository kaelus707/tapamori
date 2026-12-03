//! Pairing code, device tokens, brute-force lockout and the state file.
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct State {
    pub code: String,
    pub tokens: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum PairResult {
    Ok(String),
    WrongCode,
    SaveFailed(String),
    Locked { retry_after_secs: u64 },
}

pub struct Pairing {
    state: State,
    path: PathBuf,
    failures: u32,
    round: u32,
    locked_until: Option<Instant>,
}

const MAX_FAILURES: u32 = 5;

fn os_bytes<const N: usize>() -> [u8; N] {
    use rand::TryRng;
    let mut b = [0u8; N];
    rand::rngs::SysRng.try_fill_bytes(&mut b).expect("OS RNG unavailable");
    b
}

/// 32 bytes from the OS RNG as 64 lowercase hex characters.
pub fn random_hex() -> String {
    os_bytes::<32>().iter().map(|b| format!("{b:02x}")).collect()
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

fn new_state() -> State {
    State { code: new_code_string(), tokens: Vec::new() }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn write_state(path: &Path, state: &State) -> std::io::Result<()> {
    // Write to a temp file and rename so a crash never leaves a half-written state.
    let tmp = with_suffix(path, ".tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&serde_json::to_vec_pretty(state)?)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

impl Pairing {
    fn fresh(path: &Path, state: State) -> Pairing {
        Pairing { state, path: path.to_path_buf(), failures: 0, round: 0, locked_until: None }
    }

    pub fn load_or_create(path: &Path) -> std::io::Result<(Pairing, Option<String>)> {
        let mut warning = None;
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<State>(&bytes) {
                Ok(state) => return Ok((Pairing::fresh(path, state), None)),
                Err(_) => {
                    std::fs::rename(path, with_suffix(path, ".broken"))?;
                    warning = Some("tapamori-state.json was unreadable and was moved to tapamori-state.json.broken; all devices must pair again".to_string());
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let state = new_state();
        write_state(path, &state)?;
        Ok((Pairing::fresh(path, state), warning))
    }

    pub fn code(&self) -> &str {
        &self.state.code
    }

    /// A token is returned only after it has been saved.
    /// A persistence failure leaves the failed-code counter unchanged.
    pub fn try_pair(&mut self, code: &str, now: Instant) -> PairResult {
        if let Some(until) = self.locked_until {
            if now < until {
                let rem = until - now;
                let secs = rem.as_secs() + u64::from(rem.subsec_nanos() > 0);
                return PairResult::Locked { retry_after_secs: secs };
            }
            self.locked_until = None;
        }
        if code != self.state.code {
            self.failures += 1;
            if self.failures >= MAX_FAILURES {
                let secs = (60u64 << self.round.min(10)).min(3600);
                self.locked_until = Some(now + std::time::Duration::from_secs(secs));
                self.round += 1;
                self.failures = 0;
            }
            return PairResult::WrongCode;
        }
        let token = random_hex();
        self.state.tokens.push(token.clone());
        if let Err(e) = write_state(&self.path, &self.state) {
            self.state.tokens.pop();
            return PairResult::SaveFailed(e.to_string());
        }
        self.failures = 0;
        self.round = 0;
        PairResult::Ok(token)
    }

    pub fn is_valid(&self, token: &str) -> bool {
        self.state.tokens.iter().any(|t| t == token)
    }

    pub fn has_devices(&self) -> bool {
        !self.state.tokens.is_empty()
    }

    pub fn new_code(&mut self) -> std::io::Result<()> {
        let mut state = new_state();
        while state.code == self.state.code {
            state.code = new_code_string();
        }
        write_state(&self.path, &state)?;
        self.state = state;
        self.failures = 0;
        self.round = 0;
        self.locked_until = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn tmp() -> PathBuf {
        std::env::temp_dir().join(format!("tapamori-test-{}", rand::random::<u64>()))
    }

    fn load(p: &Path) -> Pairing {
        Pairing::load_or_create(p).unwrap().0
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
        let PairResult::Ok(t) = pairing.try_pair(&code, Instant::now()) else {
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
        assert_eq!(pairing.try_pair("xxxxxx", Instant::now()), PairResult::WrongCode);
    }

    #[test]
    fn lockout_after_five_and_doubles() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let mut now = Instant::now();
        let mut wait = 60;
        for _ in 0..8 {
            for _ in 0..5 {
                assert_eq!(pairing.try_pair("xxxxxx", now), PairResult::WrongCode);
            }
            assert_eq!(pairing.try_pair(&code, now), PairResult::Locked { retry_after_secs: wait });
            now += Duration::from_secs(wait + 1);
            wait = (wait * 2).min(3600);
        }
        assert_eq!(wait, 3600);
    }

    #[test]
    fn correct_code_during_lock_is_rejected() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", now);
        }
        let r = pairing.try_pair(&code, now + Duration::from_secs(10));
        assert_eq!(r, PairResult::Locked { retry_after_secs: 50 });
    }

    #[test]
    fn success_resets_counter() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        for _ in 0..4 {
            pairing.try_pair("xxxxxx", now);
        }
        assert!(matches!(pairing.try_pair(&code, now), PairResult::Ok(_)));
        for _ in 0..4 {
            assert_eq!(pairing.try_pair("xxxxxx", now), PairResult::WrongCode);
        }
        assert!(matches!(pairing.try_pair(&code, now), PairResult::Ok(_)));
    }

    #[test]
    fn new_code_unpairs_all() {
        let p = tmp();
        let mut pairing = load(&p);
        let now = Instant::now();
        let code = pairing.code().to_string();
        let PairResult::Ok(t1) = pairing.try_pair(&code, now) else { panic!() };
        let PairResult::Ok(t2) = pairing.try_pair(&code, now) else { panic!() };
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
        let code = pairing.code().to_string();
        let now = Instant::now();
        for _ in 0..MAX_FAILURES {
            assert_eq!(pairing.try_pair("xxxxxx", now), PairResult::WrongCode);
        }
        assert_eq!(
            pairing.try_pair(&code, now),
            PairResult::Locked { retry_after_secs: 60 }
        );

        pairing.new_code().unwrap();
        let code = pairing.code().to_string();
        let round = pairing.round;
        let result = pairing.try_pair(&code, now);
        assert!(matches!(result, PairResult::Ok(_)), "{result:?}");
        assert_eq!(round, 0);
    }

    #[test]
    fn has_devices_tracks_tokens() {
        let mut pairing = load(&tmp());
        assert!(!pairing.has_devices());
        let code = pairing.code().to_string();
        assert!(matches!(pairing.try_pair(&code, Instant::now()), PairResult::Ok(_)));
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
            pairing.try_pair("xxxxxx", now);
        }
        let r = pairing.try_pair(&code, now + Duration::from_millis(800));
        assert_eq!(r, PairResult::Locked { retry_after_secs: 60 });
    }

    #[test]
    fn attempt_at_expiry_is_evaluated() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let now = Instant::now();
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", now);
        }
        assert!(matches!(pairing.try_pair(&code, now + Duration::from_secs(60)), PairResult::Ok(_)));
    }

    #[test]
    fn success_in_escalated_round_resets_to_60s() {
        let mut pairing = load(&tmp());
        let code = pairing.code().to_string();
        let mut now = Instant::now();
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", now);
        }
        now += Duration::from_secs(61);
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", now); // round 2: 120 s
        }
        now += Duration::from_secs(121);
        assert!(matches!(pairing.try_pair(&code, now), PairResult::Ok(_)));
        for _ in 0..5 {
            pairing.try_pair("xxxxxx", now);
        }
        assert_eq!(pairing.try_pair(&code, now), PairResult::Locked { retry_after_secs: 60 });
    }
}
