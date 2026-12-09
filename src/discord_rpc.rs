//! Discord local RPC over the `discord-ipc-N` pipe: login, voice state, mute and deafen.

use std::{
    fmt,
    io::{self, Write as _},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, WriteHalf},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time,
};
use windows::Win32::{Foundation::HANDLE, System::Pipes::GetNamedPipeServerProcessId};

pub const PIPE_PREFIX: &str = r"\\.\pipe\discord-ipc-";
const RETRY: Duration = Duration::from_secs(5);
/// While connected, a token the disk refused is saved again this often until it works.
const SAVE_RETRY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 60_000 });
const AUTHORIZE_WAIT: Duration = Duration::from_secs(120);
const REPLY_WAIT: Duration = Duration::from_secs(3);
const MAX_FRAME: usize = 64 * 1024;
const SCOPES: [&str; 3] = ["rpc", "rpc.voice.read", "rpc.voice.write"];
const BAD_CREDENTIALS: &str = "Discord did not accept the client ID or secret";
const NO_ANSWER: &str = "Discord did not answer";
const NOT_SET_UP: &str = "Discord is not set up";
const NOT_CONNECTED: &str = "Discord is not connected";

#[derive(Clone, PartialEq, Eq)]
pub struct DiscordSettings {
    pub client_id: String,
    pub client_secret: String,
}

impl fmt::Debug for DiscordSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscordSettings")
            .field("client_id", &self.client_id)
            .field("client_secret", &"***")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub client_id: String,
    pub access_token: String,
    pub refresh_token: String,
    /// Unix seconds.
    pub expires_at: u64,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("client_id", &self.client_id)
            .field("access_token", &"***")
            .field("refresh_token", &"***")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice {
    pub mute: bool,
    pub deaf: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordStatus {
    Off,
    NeedsConnect,
    NotRunning,
    Connected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordState {
    pub status: DiscordStatus,
    /// Some only while connected.
    pub voice: Option<Voice>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// None for a missing or broken file, or one that belongs to another client ID.
pub fn load_tokens(path: &Path, client_id: &str) -> Option<Tokens> {
    let tokens: Tokens = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (tokens.client_id == client_id).then_some(tokens)
}

pub fn save_tokens(path: &Path, tokens: &Tokens) -> io::Result<()> {
    // Write to a temp file and rename so a crash never leaves a half-written login.
    let contents = serde_json::to_vec_pretty(tokens)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = crate::acl::create(&tmp)?;
    let result = file.write_all(&contents).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

pub fn encode_frame(op: u32, json: &Value) -> Vec<u8> {
    let body = json.to_string().into_bytes();
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend(body);
    frame
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<(u32, Value)> {
    let mut header = [0; 8];
    r.read_exact(&mut header).await?;
    let op = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Discord frame larger than 64 KiB"));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    let value = serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok((op, value))
}

pub trait TokenApi: Send + Sync {
    fn exchange(&self, client_id: &str, secret: &str, code: &str) -> Result<Tokens, String>;
    fn refresh(&self, client_id: &str, secret: &str, refresh: &str) -> Result<Tokens, String>;
}

/// The token endpoint at discord.com, through WinHTTP.
pub struct HttpTokenApi {
    url: String,
}

impl HttpTokenApi {
    pub fn new() -> Self {
        Self { url: crate::update::discord_token_url() }
    }

    fn post(&self, client_id: &str, form: &[(&str, &str)]) -> Result<Tokens, String> {
        let body = form
            .iter()
            .map(|(name, value)| format!("{name}={}", form_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        let headers = [
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Accept", "application/json"),
        ];
        let reply = crate::update::request("POST", &self.url, &headers, Some(body.as_bytes()), MAX_FRAME, crate::update::TIMEOUT);
        match reply {
            Ok((200..=299, body)) => parse_tokens(client_id, &body).ok_or_else(|| BAD_CREDENTIALS.into()),
            Ok((status, _)) => Err(exchange_error(status).into()),
            Err(error) if error == "timeout" => Err(NO_ANSWER.into()),
            Err(_) => Err("Could not reach discord.com".into()),
        }
    }
}

/// Only 400 and 401 mean the client ID or secret is wrong; anything else may pass.
fn exchange_error(status: u16) -> &'static str {
    if matches!(status, 400 | 401) { BAD_CREDENTIALS } else { "Could not reach discord.com" }
}

impl TokenApi for HttpTokenApi {
    fn exchange(&self, client_id: &str, secret: &str, code: &str) -> Result<Tokens, String> {
        self.post(
            client_id,
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", client_id),
                ("client_secret", secret),
                ("redirect_uri", "http://localhost"),
            ],
        )
    }

    fn refresh(&self, client_id: &str, secret: &str, refresh: &str) -> Result<Tokens, String> {
        self.post(
            client_id,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh),
                ("client_id", client_id),
                ("client_secret", secret),
                ("redirect_uri", "http://localhost"),
            ],
        )
    }
}

fn form_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn parse_tokens(client_id: &str, body: &[u8]) -> Option<Tokens> {
    let reply: Value = serde_json::from_slice(body).ok()?;
    Some(Tokens {
        client_id: client_id.into(),
        access_token: reply["access_token"].as_str().filter(|t| !t.is_empty())?.into(),
        refresh_token: reply["refresh_token"].as_str().filter(|t| !t.is_empty())?.into(),
        expires_at: now().saturating_add(reply["expires_in"].as_u64()?),
    })
}

pub(crate) type Reply<T> = oneshot::Sender<Result<T, String>>;

pub(crate) enum Command {
    Connect(Reply<()>),
    Set {
        mute: Option<bool>,
        deaf: Option<bool>,
        reply: Reply<Voice>,
    },
}

#[derive(Clone)]
pub struct DiscordHandle {
    settings: watch::Sender<Option<DiscordSettings>>,
    state: watch::Receiver<DiscordState>,
    commands: mpsc::Sender<Command>,
}

impl DiscordHandle {
    pub fn configure(&self, settings: Option<DiscordSettings>) {
        self.settings.send_if_modified(|current| {
            let changed = *current != settings;
            *current = settings;
            changed
        });
    }

    pub fn current(&self) -> Option<Voice> {
        self.state.borrow().voice
    }

    pub fn status(&self) -> DiscordStatus {
        self.state.borrow().status
    }

    pub fn subscribe(&self) -> watch::Receiver<DiscordState> {
        self.state.clone()
    }

    /// Asks Discord for approval (up to 120 s), stores the tokens and logs in.
    pub async fn connect(&self) -> Result<(), String> {
        if self.settings.borrow().is_none() {
            return Err(NOT_SET_UP.into());
        }
        self.ask(Command::Connect).await
    }

    pub async fn set(&self, mute: Option<bool>, deaf: Option<bool>) -> Result<Voice, String> {
        self.ask(|reply| Command::Set { mute, deaf, reply }).await
    }

    async fn ask<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, String> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).await.map_err(|_| NOT_CONNECTED.to_owned())?;
        answer.await.map_err(|_| NOT_CONNECTED.to_owned())?
    }
}

/// The command side of a handle with no worker, for server tests.
#[cfg(test)]
pub struct TestDiscord {
    pub commands: mpsc::Receiver<Command>,
    pub state: watch::Sender<DiscordState>,
    pub settings: watch::Receiver<Option<DiscordSettings>>,
}

#[cfg(test)]
pub fn test_handle() -> (DiscordHandle, TestDiscord) {
    let (settings_tx, settings) = watch::channel(None);
    let (state, state_rx) = watch::channel(DiscordState { status: DiscordStatus::Off, voice: None });
    let (commands_tx, commands) = mpsc::channel(8);
    (DiscordHandle { settings: settings_tx, state: state_rx, commands: commands_tx }, TestDiscord { commands, state, settings })
}

/// Decides from the pipe server's PID whether it may receive the login.
pub type Verify = Arc<dyn Fn(u32) -> bool + Send + Sync>;

/// The server is a Discord executable running as this Windows account. Another account (a second session)
/// could create `discord-ipc-N` first and would otherwise receive the access token.
pub fn is_discord_pipe_server(pid: u32) -> bool {
    crate::audio::exe_of_pid(pid).is_some_and(|exe| crate::discord::is_discord_exe(&exe))
        && crate::acl::same_user(pid)
}

fn server_pid(pipe: &NamedPipeClient) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: the pipe handle stays open for this call.
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }.ok()?;
    Some(pid)
}

pub fn spawn(tokens_path: PathBuf) -> DiscordHandle {
    spawn_with(
        PIPE_PREFIX.into(),
        tokens_path,
        Arc::new(HttpTokenApi::new()),
        Arc::new(is_discord_pipe_server),
    )
}

/// Tries the pipes `<pipe_prefix>0` to `<pipe_prefix>9`, skipping servers `verify` refuses.
pub fn spawn_with(
    pipe_prefix: String,
    tokens_path: PathBuf,
    api: Arc<dyn TokenApi>,
    verify: Verify,
) -> DiscordHandle {
    spawn_with_retry(pipe_prefix, tokens_path, api, verify, RETRY)
}

pub(crate) fn spawn_with_retry(
    pipe_prefix: String,
    tokens_path: PathBuf,
    api: Arc<dyn TokenApi>,
    verify: Verify,
    retry: Duration,
) -> DiscordHandle {
    let (settings_tx, settings) = watch::channel(None);
    let (state_tx, state) = watch::channel(DiscordState { status: DiscordStatus::Off, voice: None });
    let (commands_tx, commands) = mpsc::channel(8);
    let worker = Worker {
        settings,
        commands,
        retry,
        ctx: Ctx { prefix: pipe_prefix, path: tokens_path, api, verify, state: state_tx, pending_save: Mutex::default() },
    };
    tokio::spawn(worker.run());
    DiscordHandle { settings: settings_tx, state, commands: commands_tx }
}

enum Fail {
    NotRunning,
    /// Needs a new Connect: a refusal or a login Discord no longer accepts.
    Rejected(String),
    /// Worth a retry.
    Lost(String),
}

impl Fail {
    fn message(&self) -> String {
        match self {
            Self::NotRunning => "Discord is not running".into(),
            Self::Rejected(message) | Self::Lost(message) => message.clone(),
        }
    }
}

fn closed() -> Fail {
    Fail::Lost("Discord closed the connection".into())
}

/// Updates the fields Discord sent; true if something changed.
fn apply(voice: &mut Voice, data: &Value) -> bool {
    let new = Voice {
        mute: data["mute"].as_bool().unwrap_or(voice.mute),
        deaf: data["deaf"].as_bool().unwrap_or(voice.deaf),
    };
    std::mem::replace(voice, new) != new
}

struct Conn {
    writer: WriteHalf<NamedPipeClient>,
    /// Read by a task so that waiting on a frame can be cancelled without losing bytes.
    frames: mpsc::Receiver<io::Result<(u32, Value)>>,
    reader: JoinHandle<()>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Conn {
    fn open(prefix: &str, verify: &Verify) -> Result<Self, Fail> {
        // Default security QoS (identification only): the server cannot impersonate this process.
        let pipe = (0..=9)
            .find_map(|n| {
                let pipe = ClientOptions::new().open(format!("{prefix}{n}")).ok()?;
                // Checked before a byte is written; a refused pipe is closed when dropped here.
                server_pid(&pipe).is_some_and(|pid| verify(pid)).then_some(pipe)
            })
            .ok_or(Fail::NotRunning)?;
        let (mut read, writer) = tokio::io::split(pipe);
        let (frame_tx, frames) = mpsc::channel(16);
        let reader = tokio::spawn(async move {
            loop {
                let frame = read_frame(&mut read).await;
                let end = frame.is_err();
                if frame_tx.send(frame).await.is_err() || end {
                    break;
                }
            }
        });
        Ok(Self { writer, frames, reader })
    }

    async fn send(&mut self, op: u32, value: &Value) -> Result<(), Fail> {
        self.writer.write_all(&encode_frame(op, value)).await.map_err(|_| closed())
    }

    /// Answers pings and applies voice events; returns any other frame.
    async fn handle(
        &mut self,
        frame: Option<io::Result<(u32, Value)>>,
        state: &watch::Sender<DiscordState>,
    ) -> Result<Option<Value>, Fail> {
        match frame {
            Some(Ok((1, value))) if value["cmd"] == "DISPATCH" && value["evt"] == "VOICE_SETTINGS_UPDATE" => {
                state.send_if_modified(|s| s.voice.as_mut().is_some_and(|voice| apply(voice, &value["data"])));
                Ok(None)
            }
            Some(Ok((1, value))) => Ok(Some(value)),
            Some(Ok((3, value))) => self.send(4, &value).await.map(|()| None),
            Some(Ok((2, _)) | Err(_)) | None => Err(closed()),
            Some(Ok(_)) => Ok(None),
        }
    }

    async fn next(&mut self, state: &watch::Sender<DiscordState>) -> Result<Value, Fail> {
        loop {
            let frame = self.frames.recv().await;
            if let Some(value) = self.handle(frame, state).await? {
                return Ok(value);
            }
        }
    }

    /// Sends a command and waits for its reply. The inner error is Discord's refusal.
    async fn call(
        &mut self,
        cmd: &str,
        args: Value,
        evt: Option<&str>,
        wait: Duration,
        state: &watch::Sender<DiscordState>,
    ) -> Result<Result<Value, String>, Fail> {
        let nonce = format!("{:032x}", rand::random::<u128>());
        let mut message = json!({"cmd": cmd, "args": args, "nonce": nonce});
        if let Some(evt) = evt {
            message["evt"] = json!(evt);
        }
        self.send(1, &message).await?;
        let reply = time::timeout(wait, async {
            loop {
                let reply = self.next(state).await?;
                if reply["nonce"] == nonce.as_str() {
                    return Ok::<_, Fail>(reply);
                }
            }
        })
        .await
        .map_err(|_| Fail::Lost(NO_ANSWER.into()))??;
        Ok(if reply["evt"] == "ERROR" {
            Err(reply["data"]["message"].as_str().unwrap_or("error").to_owned())
        } else {
            Ok(reply["data"].clone())
        })
    }
}

struct Ctx {
    prefix: String,
    path: PathBuf,
    api: Arc<dyn TokenApi>,
    verify: Verify,
    state: watch::Sender<DiscordState>,
    /// A rotated token the disk refused; retried on each attempt and every `SAVE_RETRY` while connected, as the old
    /// one is now void.
    pending_save: Mutex<Option<Tokens>>,
}

impl Ctx {
    fn publish(&self, status: DiscordStatus, voice: Option<Voice>) {
        let new = DiscordState { status, voice };
        self.state.send_if_modified(|current| {
            let changed = *current != new;
            *current = new;
            changed
        });
    }

    /// A failed save is not fatal: the login works now, so keep the tokens and retry later.
    fn save(&self, tokens: &Tokens) {
        let failed = save_tokens(&self.path, tokens).err();
        if let Some(error) = &failed {
            logln!("[discord] could not save the new token: {error}");
        }
        *self.pending_save.lock().unwrap() = failed.map(|_| tokens.clone());
    }

    fn retry_save(&self, client_id: &str) {
        let mut slot = self.pending_save.lock().unwrap();
        if slot.as_ref().is_some_and(|t| t.client_id == client_id) {
            let tokens = slot.take().unwrap();
            drop(slot);
            self.save(&tokens);
        }
    }

    /// A login is saved on disk or waiting in memory for a save to succeed.
    fn has_login(&self, client_id: &str) -> bool {
        load_tokens(&self.path, client_id).is_some()
            || self.pending_save.lock().unwrap().as_ref().is_some_and(|t| t.client_id == client_id)
    }

    async fn token_call(
        &self,
        call: impl FnOnce(&dyn TokenApi) -> Result<Tokens, String> + Send + 'static,
    ) -> Result<Tokens, Fail> {
        let api = self.api.clone();
        let tokens = tokio::task::spawn_blocking(move || call(&*api))
            .await
            .map_err(|_| Fail::Lost("The Discord login failed".into()))?
            .map_err(|error| if error == BAD_CREDENTIALS { Fail::Rejected(error) } else { Fail::Lost(error) })?;
        self.save(&tokens);
        Ok(tokens)
    }

    /// Opens the pipe and logs in: with AUTHORIZE when `authorize`, else with the saved tokens.
    async fn attempt(&self, settings: &DiscordSettings, authorize: bool) -> Result<(Conn, Voice), Fail> {
        let state = &self.state;
        self.retry_save(&settings.client_id);
        let mut conn = Conn::open(&self.prefix, &self.verify)?;
        conn.send(0, &json!({"v": 1, "client_id": settings.client_id})).await?;
        let handshake = async {
            loop {
                match conn.frames.recv().await {
                    Some(Ok((1, ready))) if ready["evt"] == "READY" => return Ok(()),
                    Some(Ok((3, ping))) => conn.send(4, &ping).await?,
                    // Discord closes the handshake of an unknown client ID.
                    Some(Ok((2, _))) => return Err(Fail::Rejected(BAD_CREDENTIALS.into())),
                    _ => return Err(closed()),
                }
            }
        };
        time::timeout(REPLY_WAIT, handshake).await.map_err(|_| Fail::Lost(NO_ANSWER.into()))??;
        let (id, secret) = (settings.client_id.clone(), settings.client_secret.clone());
        let tokens = if authorize {
            let args = json!({"client_id": settings.client_id, "scopes": SCOPES});
            let data = conn
                .call("AUTHORIZE", args, None, AUTHORIZE_WAIT, state)
                .await?
                .map_err(|_| Fail::Rejected("You declined in Discord".into()))?;
            let code = data["code"]
                .as_str()
                .ok_or_else(|| Fail::Lost("Discord sent no login code".into()))?
                .to_owned();
            self.token_call(move |api| api.exchange(&id, &secret, &code)).await?
        } else {
            let pending = self.pending_save.lock().unwrap().clone().filter(|t| t.client_id == settings.client_id);
            let tokens = pending
                .or_else(|| load_tokens(&self.path, &settings.client_id))
                .ok_or_else(|| Fail::Rejected(NOT_CONNECTED.into()))?;
            // A minute early, so the token cannot expire between here and AUTHENTICATE.
            if tokens.expires_at > now() + 60 {
                tokens
            } else {
                let refresh = tokens.refresh_token;
                self.token_call(move |api| api.refresh(&id, &secret, &refresh)).await?
            }
        };
        conn.call("AUTHENTICATE", json!({"access_token": tokens.access_token}), None, REPLY_WAIT, state)
            .await?
            .map_err(|_| Fail::Rejected("Discord did not accept the saved login".into()))?;
        let data = conn
            .call("GET_VOICE_SETTINGS", json!({}), None, REPLY_WAIT, state)
            .await?
            .map_err(|_| Fail::Rejected("Discord did not share the voice settings".into()))?;
        let (Some(mute), Some(deaf)) = (data["mute"].as_bool(), data["deaf"].as_bool()) else {
            return Err(Fail::Lost("Discord sent unreadable voice settings".into()));
        };
        conn.call("SUBSCRIBE", json!({}), Some("VOICE_SETTINGS_UPDATE"), REPLY_WAIT, state)
            .await?
            .map_err(|_| Fail::Rejected("Discord did not share the voice settings".into()))?;
        Ok((conn, Voice { mute, deaf }))
    }
}

enum Wake {
    Settings,
    Connect(Reply<()>),
    Retry,
    Shutdown,
}

struct Worker {
    settings: watch::Receiver<Option<DiscordSettings>>,
    commands: mpsc::Receiver<Command>,
    retry: Duration,
    ctx: Ctx,
}

impl Worker {
    async fn run(mut self) {
        let mut pending: Option<Reply<()>> = None;
        let mut idle: Option<(DiscordStatus, Option<Duration>)> = None;
        let mut last_log = None;
        loop {
            if let Some((status, retry)) = idle.take() {
                self.ctx.publish(status, None);
                let off = status == DiscordStatus::Off;
                match wait(&mut self.settings, &mut self.commands, off, retry).await {
                    Wake::Shutdown => return,
                    Wake::Connect(reply) => pending = Some(reply),
                    Wake::Settings | Wake::Retry => {}
                }
            }
            let Some(settings) = self.settings.borrow_and_update().clone() else {
                if let Some(reply) = pending.take() {
                    let _ = reply.send(Err(NOT_SET_UP.into()));
                }
                idle = Some((DiscordStatus::Off, None));
                continue;
            };
            let authorize = pending.is_some();
            let has_tokens = || self.ctx.has_login(&settings.client_id);
            if !authorize && !has_tokens() {
                idle = Some((DiscordStatus::NeedsConnect, None));
                continue;
            }
            let attempt = tokio::select! {
                biased;
                changed = self.settings.changed() => {
                    if let Some(reply) = pending.take() {
                        let _ = reply.send(Err("Discord settings changed".into()));
                    }
                    if changed.is_err() {
                        return;
                    }
                    continue;
                }
                () = reject(&mut self.commands) => return,
                attempt = self.ctx.attempt(&settings, authorize) => attempt,
            };
            match attempt {
                Ok((mut conn, voice)) => {
                    logln!("[discord] connected");
                    last_log = None;
                    self.ctx.publish(DiscordStatus::Connected, Some(voice));
                    if let Some(reply) = pending.take() {
                        let _ = reply.send(Ok(()));
                    }
                    let end = serve(&mut self.settings, &mut self.commands, &mut conn, &self.ctx, &settings.client_id).await;
                    drop(conn);
                    self.ctx.publish(DiscordStatus::NotRunning, None);
                    match end {
                        End::Shutdown => return,
                        End::Settings => {}
                        End::Lost(fail) => logln!("[discord] disconnected: {}", fail.message()),
                    }
                }
                Err(fail) => {
                    let message = fail.message();
                    if let Some(reply) = pending.take() {
                        let _ = reply.send(Err(message.clone()));
                    }
                    // Once per kind of failure, not every retry.
                    if last_log.as_ref() != Some(&message) {
                        logln!("[discord] {message}");
                        last_log = Some(message);
                    }
                    idle = match fail {
                        Fail::NotRunning | Fail::Lost(_) if has_tokens() => Some((DiscordStatus::NotRunning, Some(self.retry))),
                        // A refused Connect leaves the saved login, which may still work.
                        _ if authorize && has_tokens() => None,
                        _ => Some((DiscordStatus::NeedsConnect, None)),
                    };
                }
            }
        }
    }
}

/// Idles until the settings change, a Connect arrives or `retry` passes.
async fn wait(
    settings: &mut watch::Receiver<Option<DiscordSettings>>,
    commands: &mut mpsc::Receiver<Command>,
    off: bool,
    retry: Option<Duration>,
) -> Wake {
    let sleep = async {
        match retry {
            Some(delay) => time::sleep(delay).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            biased;
            changed = settings.changed() => return if changed.is_ok() { Wake::Settings } else { Wake::Shutdown },
            command = commands.recv() => match command {
                None => return Wake::Shutdown,
                Some(Command::Connect(reply)) if !off => return Wake::Connect(reply),
                Some(Command::Connect(reply)) => {
                    let _ = reply.send(Err(NOT_SET_UP.into()));
                }
                Some(Command::Set { reply, .. }) => {
                    let _ = reply.send(Err(NOT_CONNECTED.into()));
                }
            },
            () = &mut sleep => return Wake::Retry,
        }
    }
}

/// Answers commands while a connection attempt runs; returns when the handle is gone.
async fn reject(commands: &mut mpsc::Receiver<Command>) {
    while let Some(command) = commands.recv().await {
        match command {
            Command::Connect(reply) => {
                let _ = reply.send(Err("Discord is still connecting".into()));
            }
            Command::Set { reply, .. } => {
                let _ = reply.send(Err(NOT_CONNECTED.into()));
            }
        }
    }
}

enum End {
    Settings,
    Shutdown,
    Lost(Fail),
}

async fn serve(
    settings: &mut watch::Receiver<Option<DiscordSettings>>,
    commands: &mut mpsc::Receiver<Command>,
    conn: &mut Conn,
    ctx: &Ctx,
    client_id: &str,
) -> End {
    let state = &ctx.state;
    let mut save_retry = time::interval_at(time::Instant::now() + SAVE_RETRY, SAVE_RETRY);
    save_retry.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            changed = settings.changed() => return if changed.is_ok() { End::Settings } else { End::Shutdown },
            _ = save_retry.tick() => ctx.retry_save(client_id),
            command = commands.recv() => match command {
                None => return End::Shutdown,
                Some(Command::Connect(reply)) => {
                    let _ = reply.send(Ok(()));
                }
                Some(Command::Set { mute, deaf, reply }) => {
                    let mut args = serde_json::Map::new();
                    if let Some(mute) = mute {
                        args.insert("mute".into(), mute.into());
                    }
                    if let Some(deaf) = deaf {
                        args.insert("deaf".into(), deaf.into());
                    }
                    match conn.call("SET_VOICE_SETTINGS", args.into(), None, REPLY_WAIT, state).await {
                        Ok(Ok(data)) => {
                            let mut voice = None;
                            state.send_if_modified(|s| {
                                s.voice.as_mut().is_some_and(|v| {
                                    let changed = apply(v, &data);
                                    voice = Some(*v);
                                    changed
                                })
                            });
                            let _ = reply.send(voice.ok_or_else(|| NOT_CONNECTED.into()));
                        }
                        Ok(Err(_)) => {
                            let _ = reply.send(Err("Discord refused the change".into()));
                        }
                        Err(fail) => {
                            let _ = reply.send(Err(fail.message()));
                            return End::Lost(fail);
                        }
                    }
                }
            },
            frame = conn.frames.recv() => {
                if let Err(fail) = conn.handle(frame, state).await {
                    return End::Lost(fail);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        sync::Mutex,
        thread,
    };
    use tokio::{
        io::AsyncWriteExt,
        net::windows::named_pipe::{NamedPipeServer, ServerOptions},
        time::timeout,
    };

    const ID: &str = "123456789012345678";
    const OTHER: &str = "999999999999999999";
    const WAIT: Duration = Duration::from_secs(5);

    struct FakeTokenApi {
        calls: Mutex<Vec<String>>,
        refresh_fails: bool,
    }

    impl FakeTokenApi {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl TokenApi for FakeTokenApi {
        fn exchange(&self, client_id: &str, secret: &str, code: &str) -> Result<Tokens, String> {
            self.calls.lock().unwrap().push(format!("exchange {client_id} {secret} {code}"));
            Ok(tokens(client_id, "fresh", now() + 3600))
        }

        fn refresh(&self, client_id: &str, secret: &str, refresh: &str) -> Result<Tokens, String> {
            self.calls.lock().unwrap().push(format!("refresh {client_id} {secret} {refresh}"));
            if self.refresh_fails {
                Err("Discord did not accept the client ID or secret".into())
            } else {
                Ok(tokens(client_id, "refreshed", now() + 3600))
            }
        }
    }

    fn tokens(client_id: &str, access: &str, expires_at: u64) -> Tokens {
        Tokens {
            client_id: client_id.into(),
            access_token: access.into(),
            refresh_token: format!("{access}-refresh"),
            expires_at,
        }
    }

    struct Fixture {
        prefix: String,
        path: PathBuf,
        api: Arc<FakeTokenApi>,
    }

    fn fixture(refresh_fails: bool) -> Fixture {
        let id = rand::random::<u64>();
        let dir = std::env::temp_dir().join(format!("tapamori-discord-{id:016x}"));
        std::fs::create_dir_all(&dir).unwrap();
        Fixture {
            prefix: format!(r"\\.\pipe\tapamori-test-{id:016x}-"),
            path: dir.join("tapamori-discord.json"),
            api: Arc::new(FakeTokenApi { calls: Mutex::default(), refresh_fails }),
        }
    }

    impl Fixture {
        fn server(&self) -> NamedPipeServer {
            self.server_at(0)
        }

        fn server_at(&self, n: u32) -> NamedPipeServer {
            ServerOptions::new()
                .first_pipe_instance(true)
                .create(format!("{}{n}", self.prefix))
                .unwrap()
        }

        fn handle(&self) -> DiscordHandle {
            self.handle_verified(Arc::new(|_| true))
        }

        fn handle_verified(&self, verify: Verify) -> DiscordHandle {
            let handle = spawn_with_retry(
                self.prefix.clone(),
                self.path.clone(),
                self.api.clone(),
                verify,
                Duration::from_millis(50),
            );
            handle.configure(Some(DiscordSettings {
                client_id: ID.into(),
                client_secret: "secret".into(),
            }));
            handle
        }

        fn save(&self, client_id: &str, access: &str, expires_at: u64) {
            save_tokens(&self.path, &tokens(client_id, access, expires_at)).unwrap();
        }

        /// A handle connected with saved tokens, and its fake Discord.
        async fn connected(&self) -> (DiscordHandle, NamedPipeServer) {
            self.save(ID, "saved", now() + 3600);
            let mut server = self.server();
            let handle = self.handle();
            ready(&mut server).await;
            authenticated(&mut server, "saved", json!({"mute": true, "deaf": false})).await;
            wait_status(&handle, DiscordStatus::Connected).await;
            (handle, server)
        }
    }

    async fn recv(server: &mut NamedPipeServer) -> (u32, Value) {
        timeout(WAIT, read_frame(server)).await.expect("no frame").unwrap()
    }

    async fn send(server: &mut NamedPipeServer, op: u32, value: Value) {
        server.write_all(&encode_frame(op, &value)).await.unwrap();
    }

    async fn expect_cmd(server: &mut NamedPipeServer, cmd: &str) -> Value {
        let (op, message) = recv(server).await;
        assert_eq!(op, 1, "{message}");
        assert_eq!(message["cmd"], cmd, "{message}");
        assert!(message["nonce"].as_str().is_some_and(|n| n.len() == 32), "{message}");
        message
    }

    async fn answer(server: &mut NamedPipeServer, request: &Value, data: Value) {
        let reply = json!({"cmd": request["cmd"], "evt": request["evt"], "nonce": request["nonce"], "data": data});
        send(server, 1, reply).await;
    }

    async fn ready(server: &mut NamedPipeServer) {
        timeout(WAIT, server.connect()).await.expect("no client").unwrap();
        let (op, hello) = recv(server).await;
        assert_eq!((op, hello), (0, json!({"v": 1, "client_id": ID})));
        send(server, 1, json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}, "nonce": null})).await;
    }

    async fn authenticated(server: &mut NamedPipeServer, access: &str, voice: Value) {
        let auth = expect_cmd(server, "AUTHENTICATE").await;
        assert_eq!(auth["args"], json!({"access_token": access}));
        answer(server, &auth, json!({"user": {"id": "1"}})).await;
        let get = expect_cmd(server, "GET_VOICE_SETTINGS").await;
        answer(server, &get, voice).await;
        let subscribe = expect_cmd(server, "SUBSCRIBE").await;
        assert_eq!(subscribe["evt"], "VOICE_SETTINGS_UPDATE");
        answer(server, &subscribe, json!({"evt": "VOICE_SETTINGS_UPDATE"})).await;
    }

    async fn wait_status(handle: &DiscordHandle, status: DiscordStatus) {
        let mut state = handle.subscribe();
        timeout(WAIT, async {
            while state.borrow_and_update().status != status {
                state.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("status stayed {:?}, wanted {status:?}", handle.status()));
    }

    async fn wait_voice(handle: &DiscordHandle, voice: Voice) {
        let mut state = handle.subscribe();
        timeout(WAIT, async {
            while state.borrow_and_update().voice != Some(voice) {
                state.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("voice stayed {:?}", handle.current()));
    }

    #[test]
    fn token_exchange_429_is_transient() {
        for status in [429, 500, 503, 403] {
            assert_ne!(exchange_error(status), BAD_CREDENTIALS, "{status}");
        }
        for status in [400, 401] {
            assert_eq!(exchange_error(status), BAD_CREDENTIALS, "{status}");
        }
    }

    #[tokio::test]
    async fn handshake_ping_is_answered() {
        let f = fixture(false);
        f.save(ID, "saved", now() + 3600);
        let mut server = f.server();
        let handle = f.handle();
        timeout(WAIT, server.connect()).await.expect("no client").unwrap();
        recv(&mut server).await;
        send(&mut server, 3, json!({"n": 1})).await;
        assert_eq!(recv(&mut server).await, (4, json!({"n": 1})));
        send(&mut server, 1, json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}, "nonce": null})).await;
        authenticated(&mut server, "saved", json!({"mute": true, "deaf": false})).await;
        wait_status(&handle, DiscordStatus::Connected).await;
    }

    #[tokio::test]
    async fn frame_round_trip_and_cap() {
        let value = json!({"cmd": "X", "args": {"a": [1, 2]}, "nonce": "n"});
        let bytes = encode_frame(3, &value);
        assert_eq!(&bytes[..4], &3u32.to_le_bytes());
        assert_eq!(bytes.len(), 8 + serde_json::to_vec(&value).unwrap().len());
        assert_eq!(read_frame(&mut &bytes[..]).await.unwrap(), (3, value));

        let mut over = 1u32.to_le_bytes().to_vec();
        over.extend_from_slice(&(64 * 1024 + 1u32).to_le_bytes());
        over.extend(vec![b' '; 64 * 1024 + 1]);
        assert!(read_frame(&mut &over[..]).await.is_err());
        assert!(read_frame(&mut &b"\x01\0\0\0\x03\0\0\0{x}"[..]).await.is_err(), "not JSON");
        assert!(read_frame(&mut &bytes[..5]).await.is_err(), "short read");
    }

    #[tokio::test]
    async fn connect_authorizes_exchanges_saves_and_authenticates() {
        let f = fixture(false);
        let mut server = f.server();
        let handle = f.handle();
        wait_status(&handle, DiscordStatus::NeedsConnect).await;
        let connect = tokio::spawn({
            let handle = handle.clone();
            async move { handle.connect().await }
        });
        ready(&mut server).await;
        let authorize = expect_cmd(&mut server, "AUTHORIZE").await;
        assert_eq!(
            authorize["args"],
            json!({"client_id": ID, "scopes": ["rpc", "rpc.voice.read", "rpc.voice.write"]})
        );
        answer(&mut server, &authorize, json!({"code": "c"})).await;
        authenticated(&mut server, "fresh", json!({"mute": true, "deaf": false})).await;
        assert_eq!(connect.await.unwrap(), Ok(()));
        assert_eq!(f.api.calls(), [format!("exchange {ID} secret c")]);
        assert!(f.path.exists());
        assert_eq!(load_tokens(&f.path, ID).unwrap().access_token, "fresh");
        assert_eq!(handle.current(), Some(Voice { mute: true, deaf: false }));
        assert_eq!(handle.status(), DiscordStatus::Connected);
        assert_eq!(handle.connect().await, Ok(()), "already connected");
    }

    #[tokio::test]
    async fn unsaved_token_is_used_then_written_once_the_path_works() {
        let f = fixture(false);
        // A directory in the way makes the save fail.
        std::fs::create_dir_all(&f.path).unwrap();
        let mut server = f.server();
        let handle = f.handle();
        wait_status(&handle, DiscordStatus::NeedsConnect).await;
        let connect = tokio::spawn({
            let handle = handle.clone();
            async move { handle.connect().await }
        });
        ready(&mut server).await;
        let authorize = expect_cmd(&mut server, "AUTHORIZE").await;
        answer(&mut server, &authorize, json!({"code": "c"})).await;
        authenticated(&mut server, "fresh", json!({"mute": true, "deaf": false})).await;
        assert_eq!(connect.await.unwrap(), Ok(()));
        assert!(load_tokens(&f.path, ID).is_none());
        // Discord goes away; the in-memory token still counts as a login and is used.
        drop(server);
        wait_status(&handle, DiscordStatus::NotRunning).await;
        let mut server = f.server();
        ready(&mut server).await;
        authenticated(&mut server, "fresh", json!({"mute": true, "deaf": false})).await;
        wait_status(&handle, DiscordStatus::Connected).await;
        assert_eq!(f.api.calls(), [format!("exchange {ID} secret c")]);
        // With the path fixed, the next attempt writes it.
        drop(server);
        wait_status(&handle, DiscordStatus::NotRunning).await;
        std::fs::remove_dir(&f.path).unwrap();
        let mut server = f.server();
        ready(&mut server).await;
        authenticated(&mut server, "fresh", json!({"mute": true, "deaf": false})).await;
        wait_status(&handle, DiscordStatus::Connected).await;
        assert_eq!(load_tokens(&f.path, ID).unwrap().access_token, "fresh");
    }

    #[tokio::test]
    async fn unsaved_token_is_written_while_connected_once_the_path_works() {
        let f = fixture(false);
        std::fs::create_dir_all(&f.path).unwrap();
        let mut server = f.server();
        let handle = f.handle();
        wait_status(&handle, DiscordStatus::NeedsConnect).await;
        let connect = tokio::spawn({
            let handle = handle.clone();
            async move { handle.connect().await }
        });
        ready(&mut server).await;
        let authorize = expect_cmd(&mut server, "AUTHORIZE").await;
        answer(&mut server, &authorize, json!({"code": "c"})).await;
        authenticated(&mut server, "fresh", json!({"mute": true, "deaf": false})).await;
        assert_eq!(connect.await.unwrap(), Ok(()));
        std::fs::remove_dir(&f.path).unwrap();
        // No reconnect: the connected worker retries the save on its own.
        timeout(WAIT, async {
            while load_tokens(&f.path, ID).is_none() {
                time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the token was not saved while connected");
        assert_eq!(load_tokens(&f.path, ID).unwrap().access_token, "fresh");
        assert_eq!(handle.status(), DiscordStatus::Connected);
        drop(server);
    }

    #[tokio::test]
    async fn connect_errors() {
        let f = fixture(false);
        let handle = spawn_with_retry(f.prefix.clone(), f.path.clone(), f.api.clone(), Arc::new(|_| true), Duration::from_millis(50));
        assert_eq!(handle.status(), DiscordStatus::Off);
        assert_eq!(handle.connect().await, Err("Discord is not set up".into()));
        assert_eq!(handle.set(Some(true), None).await, Err("Discord is not connected".into()));

        let handle = f.handle();
        wait_status(&handle, DiscordStatus::NeedsConnect).await;
        assert_eq!(handle.connect().await, Err("Discord is not running".into()));
        assert_eq!(handle.status(), DiscordStatus::NeedsConnect);

        let mut server = f.server();
        let connect = tokio::spawn({
            let handle = handle.clone();
            async move { handle.connect().await }
        });
        ready(&mut server).await;
        let authorize = expect_cmd(&mut server, "AUTHORIZE").await;
        let error = json!({"cmd": "AUTHORIZE", "evt": "ERROR", "nonce": authorize["nonce"], "data": {"code": 5000, "message": "OAuth2 Error: access_denied"}});
        send(&mut server, 1, error).await;
        assert_eq!(connect.await.unwrap(), Err("You declined in Discord".into()));
        assert_eq!(handle.status(), DiscordStatus::NeedsConnect);
        assert_eq!(handle.current(), None);
        assert!(f.api.calls().is_empty());
        assert!(!f.path.exists());
    }

    #[tokio::test]
    async fn voice_update_event_changes_state() {
        let f = fixture(false);
        let (handle, mut server) = f.connected().await;
        assert_eq!(handle.current(), Some(Voice { mute: true, deaf: false }));
        let event = json!({"cmd": "DISPATCH", "evt": "VOICE_SETTINGS_UPDATE", "nonce": null, "data": {"mute": true, "deaf": true, "input": {}}});
        send(&mut server, 1, event).await;
        wait_voice(&handle, Voice { mute: true, deaf: true }).await;
    }

    #[tokio::test]
    async fn set_sends_set_voice_settings_and_applies_reply() {
        let f = fixture(false);
        let (handle, mut server) = f.connected().await;
        let set = tokio::spawn({
            let handle = handle.clone();
            async move { handle.set(Some(false), None).await }
        });
        let request = expect_cmd(&mut server, "SET_VOICE_SETTINGS").await;
        assert_eq!(request["args"], json!({"mute": false}));
        answer(&mut server, &request, json!({"mute": false, "deaf": false, "output": {}})).await;
        let voice = Voice { mute: false, deaf: false };
        assert_eq!(set.await.unwrap(), Ok(voice));
        assert_eq!(handle.current(), Some(voice));

        let set = tokio::spawn({
            let handle = handle.clone();
            async move { handle.set(None, Some(true)).await }
        });
        let request = expect_cmd(&mut server, "SET_VOICE_SETTINGS").await;
        assert_eq!(request["args"], json!({"deaf": true}));
        let error = json!({"cmd": "SET_VOICE_SETTINGS", "evt": "ERROR", "nonce": request["nonce"], "data": {"code": 4000, "message": "no"}});
        send(&mut server, 1, error).await;
        assert_eq!(set.await.unwrap(), Err("Discord refused the change".into()));
        assert_eq!(handle.status(), DiscordStatus::Connected);
    }

    #[tokio::test]
    async fn expired_token_refreshes_then_needs_connect_on_failure() {
        let f = fixture(false);
        f.save(ID, "saved", 1);
        let mut server = f.server();
        let handle = f.handle();
        ready(&mut server).await;
        authenticated(&mut server, "refreshed", json!({"mute": false, "deaf": false})).await;
        wait_status(&handle, DiscordStatus::Connected).await;
        assert_eq!(f.api.calls(), [format!("refresh {ID} secret saved-refresh")]);
        assert_eq!(load_tokens(&f.path, ID).unwrap().access_token, "refreshed");

        let f = fixture(true);
        f.save(ID, "saved", 1);
        let mut server = f.server();
        let handle = f.handle();
        ready(&mut server).await;
        wait_status(&handle, DiscordStatus::NeedsConnect).await;
        assert_eq!(handle.current(), None);
        assert_eq!(f.api.calls(), [format!("refresh {ID} secret saved-refresh")]);
        let after = timeout(WAIT, read_frame(&mut server)).await.unwrap();
        assert!(after.is_err(), "no AUTHENTICATE after a failed refresh: {after:?}");
    }

    #[tokio::test]
    async fn no_pipe_means_not_running_and_retries() {
        let f = fixture(false);
        f.save(ID, "saved", now() + 3600);
        let handle = f.handle();
        wait_status(&handle, DiscordStatus::NotRunning).await;
        assert_eq!(handle.current(), None);
        let mut server = f.server();
        ready(&mut server).await;
        authenticated(&mut server, "saved", json!({"mute": false, "deaf": true})).await;
        wait_status(&handle, DiscordStatus::Connected).await;
        assert_eq!(handle.current(), Some(Voice { mute: false, deaf: true }));

        drop(server);
        wait_status(&handle, DiscordStatus::NotRunning).await;
        assert_eq!(handle.current(), None);
    }

    #[tokio::test]
    async fn unverified_pipe_server_is_skipped() {
        let f = fixture(false);
        f.save(ID, "saved", now() + 3600);
        let mut squatter = f.server_at(0);
        let mut server = f.server_at(1);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let verify: Verify = Arc::new({
            let seen = seen.clone();
            move |pid| {
                let mut seen = seen.lock().unwrap();
                seen.push(pid);
                // Both fakes run in this process, so the order tells the pipes apart: pipe 0 fails.
                seen.len() > 1
            }
        });
        let handle = f.handle_verified(verify);
        ready(&mut server).await;
        authenticated(&mut server, "saved", json!({"mute": false, "deaf": false})).await;
        wait_status(&handle, DiscordStatus::Connected).await;
        assert_eq!(*seen.lock().unwrap(), [std::process::id(); 2], "the server's PID is checked per pipe");
        timeout(WAIT, squatter.connect()).await.unwrap().unwrap();
        let frame = timeout(WAIT, read_frame(&mut squatter)).await.unwrap();
        assert!(frame.is_err(), "pipe 0 must get nothing: {frame:?}");
    }

    #[test]
    fn real_check_rejects_a_process_that_is_not_discord() {
        assert!(crate::acl::same_user(std::process::id()), "the SID check accepts this account");
        assert!(!crate::acl::same_user(4), "System runs as another account");
        assert!(!is_discord_pipe_server(std::process::id()));
        assert!(!is_discord_pipe_server(0));
    }

    #[tokio::test]
    async fn ping_is_answered_with_pong() {
        let f = fixture(false);
        let (handle, mut server) = f.connected().await;
        send(&mut server, 3, json!({"ping": 7})).await;
        assert_eq!(recv(&mut server).await, (4, json!({"ping": 7})));
        assert_eq!(handle.status(), DiscordStatus::Connected);
    }

    #[tokio::test]
    async fn tokens_for_other_client_are_ignored() {
        let f = fixture(false);
        f.save(OTHER, "old", now() + 3600);
        assert!(load_tokens(&f.path, OTHER).is_some());
        assert!(load_tokens(&f.path, ID).is_none());
        let handle = f.handle();
        wait_status(&handle, DiscordStatus::NeedsConnect).await;

        std::fs::write(&f.path, b"{broken").unwrap();
        assert!(load_tokens(&f.path, OTHER).is_none());
        let debug = format!("{:?}", tokens(ID, "access-secret", 5));
        assert!(!debug.contains("access-secret"), "{debug}");
        let debug = format!("{:?}", DiscordSettings { client_id: ID.into(), client_secret: "s3cret".into() });
        assert!(!debug.contains("s3cret"), "{debug}");
    }

    /// One HTTP exchange on loopback; returns the URL and the request head and body.
    fn token_server(reply: &'static str) -> (String, thread::JoinHandle<(String, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/oauth2/token", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .map_or(0, |n| n.parse().unwrap());
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            reader.get_mut().write_all(reply.as_bytes()).unwrap();
            (head, String::from_utf8(body).unwrap())
        });
        (url, server)
    }

    #[test]
    fn http_token_api_posts_the_form() {
        let (url, server) = token_server(
            "HTTP/1.1 200 OK\r\nContent-Length: 57\r\nConnection: close\r\n\r\n{\"access_token\":\"a\",\"refresh_token\":\"r\",\"expires_in\":100}",
        );
        let api = HttpTokenApi { url };
        let got = api.exchange(ID, "s&x", "c/d").unwrap();
        let (head, body) = server.join().unwrap();
        assert!(head.starts_with("POST /api/oauth2/token HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("Content-Type: application/x-www-form-urlencoded\r\n"), "{head}");
        assert_eq!(
            body,
            format!("grant_type=authorization_code&code=c%2Fd&client_id={ID}&client_secret=s%26x&redirect_uri=http%3A%2F%2Flocalhost")
        );
        assert_eq!((got.client_id.as_str(), got.access_token.as_str(), got.refresh_token.as_str()), (ID, "a", "r"));
        assert!((now() + 99..=now() + 100).contains(&got.expires_at), "{}", got.expires_at);

        let (url, server) = token_server("HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let api = HttpTokenApi { url };
        assert_eq!(
            api.refresh(ID, "s", "old"),
            Err("Discord did not accept the client ID or secret".into())
        );
        let (_, body) = server.join().unwrap();
        assert_eq!(body, format!("grant_type=refresh_token&refresh_token=old&client_id={ID}&client_secret=s&redirect_uri=http%3A%2F%2Flocalhost"));

        let (url, server) = token_server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
        assert_eq!(
            HttpTokenApi { url }.exchange(ID, "s", "c"),
            Err("Discord did not accept the client ID or secret".into())
        );
        server.join().unwrap();
    }
}
