use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    sync::Arc,
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{
    net::TcpStream,
    sync::{broadcast, mpsc, oneshot, watch},
    time::{self, Instant, MissedTickBehavior},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error as WebSocketError, Message},
    MaybeTlsStream, WebSocketStream,
};

#[derive(Clone, PartialEq)]
pub struct ObsSettings {
    pub url: String,
    pub password: Option<String>,
    pub inputs: Vec<String>,
    /// The (scene, source) pairs of the deck's `obs_source` buttons.
    pub items: Vec<(String, String)>,
    /// The (source, filter) pairs of the deck's `obs_filter` buttons.
    pub filters: Vec<(String, String)>,
    /// The inputs of the deck's volume sliders.
    pub volumes: Vec<String>,
}

/// Same server and login. The lists only drive the state queries, so a button edit keeps the connection.
pub fn same_connection(a: Option<&ObsSettings>, b: Option<&ObsSettings>) -> bool {
    a.map(|s| (&s.url, &s.password)) == b.map(|s| (&s.url, &s.password))
}

impl fmt::Debug for ObsSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObsSettings")
            .field("url", &self.url)
            .field("password", &"***")
            .field("inputs", &self.inputs)
            .field("items", &self.items)
            .field("filters", &self.filters)
            .field("volumes", &self.volumes)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ObsState {
    pub scene: Option<String>,
    pub recording: bool,
    pub streaming: bool,
    pub replay: Option<bool>,
    pub virtualcam: Option<bool>,
    pub studio: Option<bool>,
    pub record_paused: Option<bool>,
    /// Elapsed output time in ms and when it was read; `None` while the output is off.
    pub record_ms: Option<(u64, Instant)>,
    pub stream_ms: Option<(u64, Instant)>,
    pub inputs_muted: BTreeMap<String, bool>,
    /// (scene, source) to whether the scene item is shown.
    pub items: BTreeMap<(String, String), bool>,
    /// (source, filter) to whether the filter is on.
    pub filters: BTreeMap<(String, String), bool>,
    /// Input name to its volume in dB (-inf is -100, as OBS reports it).
    pub volumes: BTreeMap<String, f64>,
}

const FADER_OFFSET: f64 = 6.0;
const FADER_RANGE: f64 = 96.0;

/// OBS's own log fader: slider position 0..=1 to dB.
pub fn def_to_db(def: f64) -> f64 {
    if def >= 1.0 {
        0.0
    } else if def <= 0.0 {
        f64::NEG_INFINITY
    } else {
        let span = FADER_RANGE + FADER_OFFSET;
        -span * (span / FADER_OFFSET).powf(-def) + FADER_OFFSET
    }
}

/// The inverse of `def_to_db`.
#[cfg(test)]
pub fn db_to_def(db: f64) -> f64 {
    if db >= 0.0 {
        1.0
    } else if db <= -FADER_RANGE {
        0.0
    } else {
        let span = FADER_RANGE + FADER_OFFSET;
        (-(-db + FADER_OFFSET).log10() + span.log10()) / (-FADER_OFFSET.log10() + span.log10())
    }
}

/// A rename OBS reported; the deck follows it in `tapamori.toml`.
#[derive(Debug, Clone, PartialEq)]
pub enum ObsRename {
    Scene { old: String, new: String },
    Input { old: String, new: String },
    Filter { source: String, old: String, new: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ObsCommand {
    SetScene(String),
    ToggleRecord,
    ToggleStream,
    ToggleMute(String),
    SetVolume { input: String, db: f64 },
    ToggleReplay,
    SaveReplay,
    ToggleVirtualCam,
    ToggleStudio,
    Transition,
    ToggleRecordPause,
    Screenshot,
    ListScenes,
    ListInputs,
    ToggleSource { scene: String, source: String },
    ToggleFilter { source: String, filter: String },
    ListItems { scene: String },
    ListSources,
    ListFilters { source: String },
}

#[derive(Debug, PartialEq, Eq)]
pub enum ObsReply {
    Done,
    Names(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ObsError {
    NotConnected,
    Failed(String),
    /// A local precondition failed. The message contains no OBS-supplied values.
    Unavailable(&'static str),
    Timeout,
    /// The settings differ from the ones the caller approved; nothing was sent.
    Changed,
}

pub struct Timing {
    pub connect: Duration,
    pub request: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    pub auth_retry: Duration,
    pub ping_every: Duration,
    pub dead_after: Duration,
}

impl Timing {
    pub const REAL: Self = Self {
        connect: Duration::from_secs(5),
        request: Duration::from_secs(3),
        backoff_min: Duration::from_secs(2),
        backoff_max: Duration::from_secs(30),
        auth_retry: Duration::from_secs(30),
        ping_every: Duration::from_secs(10),
        dead_after: Duration::from_secs(25),
    };

    #[cfg(test)]
    pub const FAST: Self = Self {
        connect: Duration::from_secs(1),
        request: Duration::from_millis(300),
        backoff_min: Duration::from_millis(50),
        backoff_max: Duration::from_millis(200),
        auth_retry: Duration::from_secs(1),
        ping_every: Duration::from_millis(100),
        dead_after: Duration::from_millis(600),
    };
}

type Response = oneshot::Sender<Result<ObsReply, ObsError>>;
/// The middle field is the settings the caller approved, if any; another session must not run it.
type Command = (ObsCommand, Option<ObsSettings>, Response);

#[derive(Clone)]
pub struct ObsHandle {
    settings: watch::Sender<Option<ObsSettings>>,
    state: watch::Receiver<Option<ObsState>>,
    commands: mpsc::Sender<Command>,
    request_timeout: Duration,
    studio_toggle: Arc<tokio::sync::Mutex<()>>,
    renames: broadcast::Sender<(String, ObsRename)>,
}

impl ObsHandle {
    pub fn configure(&self, settings: Option<ObsSettings>) {
        self.settings
            .send_if_modified(|current| replace_if_changed(current, settings));
    }

    pub fn current(&self) -> Option<ObsState> {
        self.state.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Option<ObsState>> {
        self.state.clone()
    }

    pub fn settings(&self) -> Option<ObsSettings> {
        self.settings.borrow().clone()
    }

    pub fn renames(&self) -> broadcast::Receiver<(String, ObsRename)> {
        self.renames.subscribe()
    }

    /// With `approved`, the worker answers `Changed` instead of sending `cmd` on a session with other settings.
    pub async fn request(
        &self,
        cmd: ObsCommand,
        approved: Option<&ObsSettings>,
    ) -> Result<ObsReply, ObsError> {
        let approved = approved.cloned();
        time::timeout(self.request_timeout, async {
            // A second toggle must read OBS after the first setter completes.
            let _studio = if matches!(&cmd, ObsCommand::ToggleStudio) {
                Some(self.studio_toggle.lock().await)
            } else {
                None
            };
            let (response, receiver) = oneshot::channel();
            self.commands
                .send((cmd, approved, response))
                .await
                .map_err(|_| ObsError::NotConnected)?;
            receiver.await.map_err(|_| ObsError::NotConnected)?
        })
        .await
        .map_err(|_| ObsError::Timeout)?
    }
}

pub fn spawn_with(timing: Timing) -> ObsHandle {
    let (handle, worker) = channels(timing);
    tokio::spawn(worker.run());
    handle
}

pub fn spawn() -> ObsHandle {
    spawn_with(Timing::REAL)
}

#[cfg(test)]
pub struct TestObs {
    pub commands: mpsc::Receiver<Command>,
    pub state: watch::Sender<Option<ObsState>>,
    pub settings: watch::Receiver<Option<ObsSettings>>,
}

#[cfg(test)]
pub fn test_handle() -> (ObsHandle, TestObs) {
    let (handle, worker) = channels(Timing::FAST);
    (
        handle,
        TestObs {
            commands: worker.commands,
            state: worker.state,
            settings: worker.settings,
        },
    )
}

fn channels(timing: Timing) -> (ObsHandle, Worker) {
    let (settings_tx, settings) = watch::channel(None);
    let (state, state_rx) = watch::channel(None);
    let (command_tx, commands) = mpsc::channel(32);
    let (renames, _) = broadcast::channel(16);
    (
        ObsHandle {
            settings: settings_tx,
            state: state_rx,
            commands: command_tx,
            request_timeout: timing.request,
            studio_toggle: Default::default(),
            renames: renames.clone(),
        },
        Worker {
            settings,
            state,
            commands,
            timing,
            renames,
        },
    )
}

pub fn auth_string(password: &str, salt: &str, challenge: &str) -> String {
    let secret = STANDARD.encode(Sha256::digest(format!("{password}{salt}")));
    STANDARD.encode(Sha256::digest(format!("{secret}{challenge}")))
}

fn identify(hello: &Value, password: Option<&str>) -> Result<String, &'static str> {
    // General, Scenes, Inputs, Outputs, Filters, SceneItems and Ui (studio mode).
    let mut message =
        json!({"op": 1, "d": {"rpcVersion": 1, "eventSubscriptions": 77 | 32 | 128 | (1 << 10)}});
    if let Some(auth) = hello["d"].get("authentication") {
        let password = password.ok_or("OBS requires a password; set it in [obs]")?;
        let salt = auth["salt"]
            .as_str()
            .ok_or("OBS Hello is missing an authentication salt")?;
        let challenge = auth["challenge"]
            .as_str()
            .ok_or("OBS Hello is missing an authentication challenge")?;
        message["d"]["authentication"] = json!(auth_string(password, salt, challenge));
    }
    Ok(message.to_string())
}

fn command_request(cmd: &ObsCommand) -> (&'static str, Option<Value>, FollowUp) {
    match cmd {
        ObsCommand::SetScene(name) => (
            "SetCurrentProgramScene",
            Some(json!({"sceneName": name})),
            FollowUp::Done,
        ),
        ObsCommand::ToggleRecord => ("ToggleRecord", None, FollowUp::Done),
        ObsCommand::ToggleStream => ("ToggleStream", None, FollowUp::Done),
        ObsCommand::ToggleMute(name) => (
            "ToggleInputMute",
            Some(json!({"inputName": name})),
            FollowUp::Done,
        ),
        ObsCommand::SetVolume { input, db } => (
            "SetInputVolume",
            Some(json!({"inputName": input, "inputVolumeDb": db})),
            FollowUp::Done,
        ),
        ObsCommand::ToggleReplay => ("ToggleReplayBuffer", None, FollowUp::Done),
        ObsCommand::SaveReplay => (
            "GetReplayBufferStatus",
            None,
            FollowUp::CheckActive {
                field: "outputActive",
                request: "SaveReplayBuffer",
                inactive: "OBS replay buffer is inactive",
            },
        ),
        ObsCommand::ToggleVirtualCam => ("ToggleVirtualCam", None, FollowUp::Done),
        ObsCommand::ToggleStudio => ("GetStudioModeEnabled", None, FollowUp::ToggleStudio),
        ObsCommand::Transition => (
            "GetStudioModeEnabled",
            None,
            FollowUp::CheckActive {
                field: "studioModeEnabled",
                request: "TriggerStudioModeTransition",
                inactive: "OBS studio mode is off",
            },
        ),
        ObsCommand::ToggleRecordPause => (
            "GetRecordStatus",
            None,
            FollowUp::CheckActive {
                field: "outputActive",
                request: "ToggleRecordPause",
                inactive: "OBS is not recording",
            },
        ),
        ObsCommand::Screenshot => ("GetRecordDirectory", None, FollowUp::ScreenshotDirectory),
        ObsCommand::ListScenes => ("GetSceneList", None, FollowUp::ListScenes),
        ObsCommand::ListInputs => ("GetInputList", None, FollowUp::ListInputs),
        ObsCommand::ToggleSource { scene, source } => (
            "GetSceneItemId",
            Some(json!({"sceneName": scene, "sourceName": source})),
            FollowUp::SourceItemId(scene.clone()),
        ),
        ObsCommand::ToggleFilter { source, filter } => (
            "GetSourceFilter",
            Some(json!({"sourceName": source, "filterName": filter})),
            FollowUp::FilterGet(source.clone(), filter.clone()),
        ),
        ObsCommand::ListItems { scene } => (
            "GetSceneItemList",
            Some(json!({"sceneName": scene})),
            FollowUp::ListItems,
        ),
        ObsCommand::ListSources => ("GetInputList", None, FollowUp::ListSourceInputs),
        ObsCommand::ListFilters { source } => (
            "GetSourceFilterList",
            Some(json!({"sourceName": source})),
            FollowUp::ListFilters,
        ),
    }
}

enum Query {
    Scene,
    Record,
    Stream,
    Replay,
    VirtualCam,
    Studio,
    InputMute(String),
    InputVolume(String),
    /// (scene, source): reads the item id, then asks ItemEnabled.
    ItemId(String, String),
    ItemEnabled(String, String, i64),
    /// (source, filter)
    Filter(String, String),
}

impl Query {
    fn request(&self) -> (&'static str, Option<Value>) {
        match self {
            Self::Scene => ("GetCurrentProgramScene", None),
            Self::Record => ("GetRecordStatus", None),
            Self::Stream => ("GetStreamStatus", None),
            Self::Replay => ("GetReplayBufferStatus", None),
            Self::VirtualCam => ("GetVirtualCamStatus", None),
            Self::Studio => ("GetStudioModeEnabled", None),
            Self::InputMute(name) => ("GetInputMute", Some(json!({"inputName": name}))),
            Self::InputVolume(name) => ("GetInputVolume", Some(json!({"inputName": name}))),
            Self::ItemId(scene, source) => (
                "GetSceneItemId",
                Some(json!({"sceneName": scene, "sourceName": source})),
            ),
            Self::ItemEnabled(scene, _, id) => (
                "GetSceneItemEnabled",
                Some(json!({"sceneName": scene, "sceneItemId": id})),
            ),
            Self::Filter(source, filter) => (
                "GetSourceFilter",
                Some(json!({"sourceName": source, "filterName": filter})),
            ),
        }
    }

    /// Which map and key a scene item or filter query fills: `(is_item, (scene or source, source or filter))`.
    fn pair(&self) -> Option<(bool, (&str, &str))> {
        match self {
            Self::ItemId(a, b) | Self::ItemEnabled(a, b, _) => Some((true, (a, b))),
            Self::Filter(a, b) => Some((false, (a, b))),
            _ => None,
        }
    }

    fn superseded_by(&self, event: &Value) -> bool {
        let data = &event["eventData"];
        match (self, event["eventType"].as_str()) {
            (Self::Replay, Some("ReplayBufferStateChanged"))
            | (Self::VirtualCam, Some("VirtualcamStateChanged")) => {
                data["outputActive"].is_boolean()
            }
            (Self::Studio, Some("StudioModeStateChanged")) => {
                data["studioModeEnabled"].is_boolean()
            }
            (Self::Record, Some("RecordStateChanged")) => match data["outputState"].as_str() {
                Some("OBS_WEBSOCKET_OUTPUT_PAUSED" | "OBS_WEBSOCKET_OUTPUT_RESUMED") => true,
                Some("OBS_WEBSOCKET_OUTPUT_STARTED" | "OBS_WEBSOCKET_OUTPUT_STOPPED") => {
                    data["outputActive"].is_boolean()
                }
                _ => false,
            },
            _ => false,
        }
    }
}

fn apply_query(state: &mut ObsState, q: &Query, response_data: &Value) {
    match q {
        Query::Scene => {
            if let Some(name) = response_data["currentProgramSceneName"].as_str() {
                state.scene = Some(name.to_owned());
            }
        }
        Query::Record => {
            if let Some(active) = response_data["outputActive"].as_bool() {
                state.recording = active;
                state.record_ms = timer_from(active, response_data);
            }
            if let Some(paused) = response_data["outputPaused"].as_bool() {
                state.record_paused = Some(paused);
            }
        }
        Query::Stream => {
            if let Some(active) = response_data["outputActive"].as_bool() {
                state.streaming = active;
                state.stream_ms = timer_from(active, response_data);
            }
        }
        Query::Replay => state.replay = response_data["outputActive"].as_bool(),
        Query::VirtualCam => state.virtualcam = response_data["outputActive"].as_bool(),
        Query::Studio => state.studio = response_data["studioModeEnabled"].as_bool(),
        Query::InputMute(name) => {
            if let Some(muted) = response_data["inputMuted"].as_bool() {
                state.inputs_muted.insert(name.clone(), muted);
            }
        }
        Query::InputVolume(name) => {
            if let Some(db) = response_data["inputVolumeDb"].as_f64() {
                state.volumes.insert(name.clone(), db);
            }
        }
        Query::ItemId(..) => {}
        Query::ItemEnabled(scene, source, _) => {
            if let Some(on) = response_data["sceneItemEnabled"].as_bool() {
                state.items.insert((scene.clone(), source.clone()), on);
            }
        }
        Query::Filter(source, filter) => {
            if let Some(on) = response_data["filterEnabled"].as_bool() {
                state.filters.insert((source.clone(), filter.clone()), on);
            }
        }
    }
}

fn timer_from(active: bool, status: &Value) -> Option<(u64, Instant)> {
    status["outputDuration"].as_u64().filter(|_| active).map(|ms| (ms, Instant::now()))
}

/// A pause or resume before the recording is known: the elapsed time is only in GetRecordStatus.
fn record_requery(recording_before: bool, d: &Value) -> bool {
    !recording_before
        && d["eventType"] == "RecordStateChanged"
        && matches!(
            d["eventData"]["outputState"].as_str(),
            Some("OBS_WEBSOCKET_OUTPUT_PAUSED" | "OBS_WEBSOCKET_OUTPUT_RESUMED")
        )
}

fn replace_if_changed<T: PartialEq>(current: &mut T, new: T) -> bool {
    if *current == new {
        return false;
    }
    *current = new;
    true
}

fn apply_event(state: &mut ObsState, d: &Value) -> bool {
    let data = &d["eventData"];
    match d["eventType"].as_str() {
        Some("CurrentProgramSceneChanged") => data["sceneName"]
            .as_str()
            .is_some_and(|name| replace_if_changed(&mut state.scene, Some(name.to_owned()))),
        Some("SceneNameChanged") => {
            let (Some(old), Some(new)) = (data["oldSceneName"].as_str(), data["sceneName"].as_str()) else {
                return false;
            };
            state.scene.as_deref() == Some(old) && replace_if_changed(&mut state.scene, Some(new.to_owned()))
        }
        Some("RecordStateChanged") => {
            let (active, paused) = match data["outputState"].as_str() {
                // A pause event can report outputActive false while the recording still exists.
                Some("OBS_WEBSOCKET_OUTPUT_PAUSED") => (Some(true), Some(true)),
                Some("OBS_WEBSOCKET_OUTPUT_RESUMED") => (Some(true), Some(false)),
                Some("OBS_WEBSOCKET_OUTPUT_STARTED" | "OBS_WEBSOCKET_OUTPUT_STOPPED") => {
                    (data["outputActive"].as_bool(), Some(false))
                }
                _ => (data["outputActive"].as_bool(), None),
            };
            let recording_changed =
                active.is_some_and(|active| replace_if_changed(&mut state.recording, active));
            let pause_changed = paused
                .is_some_and(|paused| replace_if_changed(&mut state.record_paused, Some(paused)));
            let now = Instant::now();
            if !state.recording {
                state.record_ms = None;
            } else if recording_changed {
                state.record_ms = Some((0, now));
            }
            // Pause freezes the time, resume counts on from it.
            if pause_changed {
                let paused = state.record_paused == Some(true);
                state.record_ms = state.record_ms.map(|(ms, at)| (if paused { ms + at.elapsed().as_millis() as u64 } else { ms }, now));
            }
            recording_changed || pause_changed
        }
        Some("StreamStateChanged") => match data["outputState"].as_str() {
            // OBS reports outputActive false while it reconnects; the stream is still live.
            Some("OBS_WEBSOCKET_OUTPUT_RECONNECTING" | "OBS_WEBSOCKET_OUTPUT_RECONNECTED") => Some(true),
            _ => data["outputActive"].as_bool(),
        }
        .is_some_and(|active| {
            let changed = replace_if_changed(&mut state.streaming, active);
            if changed {
                state.stream_ms = active.then(|| (0, Instant::now()));
            }
            changed
        }),
        Some("ReplayBufferStateChanged") => data["outputActive"]
            .as_bool()
            .is_some_and(|active| replace_if_changed(&mut state.replay, Some(active))),
        Some("VirtualcamStateChanged") => data["outputActive"]
            .as_bool()
            .is_some_and(|active| replace_if_changed(&mut state.virtualcam, Some(active))),
        Some("StudioModeStateChanged") => data["studioModeEnabled"]
            .as_bool()
            .is_some_and(|enabled| replace_if_changed(&mut state.studio, Some(enabled))),
        Some("InputMuteStateChanged") => {
            let (Some(name), Some(muted)) =
                (data["inputName"].as_str(), data["inputMuted"].as_bool())
            else {
                return false;
            };
            state.inputs_muted.insert(name.to_owned(), muted) != Some(muted)
        }
        Some("InputVolumeChanged") => {
            let (Some(name), Some(db)) = (data["inputName"].as_str(), data["inputVolumeDb"].as_f64())
            else {
                return false;
            };
            state.volumes.insert(name.to_owned(), db) != Some(db)
        }
        // A new name that is configured is queried again by `serve`.
        Some("InputRemoved") => data["inputName"]
            .as_str()
            .is_some_and(|name| state.inputs_muted.remove(name).is_some() | state.volumes.remove(name).is_some()),
        Some("InputNameChanged") => data["oldInputName"]
            .as_str()
            .is_some_and(|name| state.inputs_muted.remove(name).is_some() | state.volumes.remove(name).is_some()),
        _ => false,
    }
}

fn request_error(d: &Value) -> Option<String> {
    let status = &d["requestStatus"];
    if status["result"].as_bool() == Some(true) {
        return None;
    }
    Some(
        match (status["comment"].as_str(), status["code"].as_i64()) {
            (Some(comment), _) => comment.to_owned(),
            (None, Some(code)) => format!("OBS error {code}"),
            (None, None) => "OBS error unknown".to_owned(),
        },
    )
}

/// OBS's own words can name a scene or source; known codes get fixed text, the rest keeps the (redacted) comment for the log.
fn refusal(d: &Value, comment: &str, secrets: &[String]) -> ObsError {
    let kind = d["requestType"].as_str().unwrap_or_default();
    match d["requestStatus"]["code"].as_i64() {
        Some(600) => ObsError::Unavailable("OBS has no scene or source with that name"),
        Some(504 | 604) if kind.contains("VirtualCam") => ObsError::Unavailable("OBS virtual camera is not available"),
        Some(504 | 604) if kind.contains("ReplayBuffer") => ObsError::Unavailable("Turn on the replay buffer in OBS settings"),
        _ => ObsError::Failed(redact(comment, secrets).to_owned()),
    }
}

fn next_backoff(delay: Duration, timing: &Timing) -> Duration {
    delay.saturating_mul(2).min(timing.backoff_max)
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

enum SessionEnd {
    ConfigChanged,
    AuthFailed(&'static str),
    Lost(String),
}

impl SessionEnd {
    fn reason(&self) -> &str {
        match self {
            Self::ConfigChanged => "settings changed",
            Self::AuthFailed(reason) => reason,
            Self::Lost(reason) => reason,
        }
    }
}

struct Worker {
    settings: watch::Receiver<Option<ObsSettings>>,
    state: watch::Sender<Option<ObsState>>,
    commands: mpsc::Receiver<Command>,
    timing: Timing,
    renames: broadcast::Sender<(String, ObsRename)>,
}

impl Worker {
    async fn run(mut self) {
        let mut backoff = self.timing.backoff_min;
        let mut logged_failure = false;
        let mut last_auth_log: Option<Instant> = None;
        while self.settings.has_changed().is_ok() {
            let settings = self.settings.borrow_and_update().clone();
            let Some(settings) = settings else {
                reject_until_settings_change(&mut self.settings, &mut self.commands).await;
                continue;
            };
            let attempt = tokio::select! {
                biased;
                _ = reject_until_settings_change(&mut self.settings, &mut self.commands) => continue,
                result = time::timeout(self.timing.connect, connect(&settings)) => result,
            };
            let was_connected = matches!(&attempt, Ok(Ok(_)));
            let end = match attempt {
                Ok(Ok((mut socket, secrets))) => {
                    backoff = self.timing.backoff_min;
                    logged_failure = false;
                    logln!("[obs] connected to {}", settings.url);
                    self.state.send_replace(Some(ObsState::default()));
                    let result = tokio::select! {
                        biased;
                        _ = self.settings.changed() => Err(SessionEnd::ConfigChanged),
                        result = serve(&mut socket, &settings, &mut self.commands, &self.state, &self.renames, &self.timing, &secrets) => result,
                    };
                    self.state.send_replace(None);
                    match result {
                        Err(end) => {
                            logln!("[obs] disconnected: {}", end.reason());
                            end
                        }
                        Ok(()) => return,
                    }
                }
                Ok(Err(end)) => end,
                Err(_) => SessionEnd::Lost("connection timed out".into()),
            };
            let delay = match end {
                SessionEnd::ConfigChanged => continue,
                SessionEnd::AuthFailed(reason) => {
                    let now = Instant::now();
                    if last_auth_log.is_none_or(|last| now - last >= Timing::REAL.auth_retry) {
                        logln!("[obs] {reason}");
                        last_auth_log = Some(now);
                    }
                    self.timing.auth_retry
                }
                SessionEnd::Lost(reason) => {
                    if !logged_failure && !was_connected {
                        logln!("[obs] cannot connect: {reason}");
                        logged_failure = true;
                    }
                    let delay = backoff;
                    backoff = next_backoff(backoff, &self.timing);
                    delay
                }
            };
            tokio::select! {
                _ = reject_until_settings_change(&mut self.settings, &mut self.commands) => {}
                _ = time::sleep(delay) => {}
            }
        }
    }
}

async fn reject_until_settings_change(
    settings: &mut watch::Receiver<Option<ObsSettings>>,
    commands: &mut mpsc::Receiver<Command>,
) {
    loop {
        tokio::select! {
            biased;
            _ = settings.changed() => return,
            command = commands.recv() => match command {
                Some((_, approved, response)) => {
                    let changed = approved.is_some_and(|a| !same_connection(Some(&a), settings.borrow().as_ref()));
                    let _ = response.send(Err(if changed { ObsError::Changed } else { ObsError::NotConnected }));
                }
                None => return,
            },
        }
    }
}

async fn connect(settings: &ObsSettings) -> Result<(Socket, Vec<String>), SessionEnd> {
    let Some(address) = settings.url.strip_prefix("ws://") else {
        return Err(SessionEnd::Lost("OBS URL must start with ws://".into()));
    };
    if address
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|host| host.contains('@'))
    {
        return Err(SessionEnd::Lost(
            "OBS URL must not contain credentials".into(),
        ));
    }
    let (mut socket, _) = connect_async(settings.url.as_str())
        .await
        .map_err(socket_error)?;
    let hello = handshake_message(&mut socket, 0).await?;
    let identify_text =
        identify(&hello, settings.password.as_deref()).map_err(SessionEnd::AuthFailed)?;

    // OBS may put arbitrary text in a request error comment. Keep authentication
    // values out of the log even if the server echoes them there.
    let auth = &hello["d"]["authentication"];
    let identify_message: Value = serde_json::from_str(&identify_text).expect("Identify is JSON");
    let secrets = [
        settings.password.as_deref(),
        auth["salt"].as_str(),
        auth["challenge"].as_str(),
        identify_message["d"]["authentication"].as_str(),
    ]
    .into_iter()
    .flatten()
    .filter(|value| !value.is_empty())
    .map(str::to_owned)
    .collect();
    socket
        .send(Message::text(identify_text))
        .await
        .map_err(socket_error)?;
    handshake_message(&mut socket, 2).await?;
    Ok((socket, secrets))
}

fn redact<'a>(text: &'a str, secrets: &[String]) -> &'a str {
    if secrets.iter().any(|secret| text.contains(secret.as_str())) {
        "***"
    } else {
        text
    }
}

async fn handshake_message(socket: &mut Socket, op: u64) -> Result<Value, SessionEnd> {
    loop {
        match read_frame(socket.next().await)? {
            Message::Text(text) => {
                let message: Value = serde_json::from_str(&text)
                    .map_err(|_| SessionEnd::Lost("invalid OBS handshake JSON".into()))?;
                return if message["op"].as_u64() == Some(op) {
                    Ok(message)
                } else {
                    Err(SessionEnd::Lost(format!("expected OBS handshake op {op}")))
                };
            }
            Message::Ping(_) => socket.flush().await.map_err(socket_error)?,
            Message::Pong(_) => {}
            _ => return Err(SessionEnd::Lost("expected OBS handshake text".into())),
        }
    }
}

fn read_frame(frame: Option<Result<Message, WebSocketError>>) -> Result<Message, SessionEnd> {
    match frame {
        Some(Ok(Message::Close(Some(frame)))) if u16::from(frame.code) == 4009 => Err(
            SessionEnd::AuthFailed("authentication failed; check password in [obs]"),
        ),
        Some(Ok(Message::Close(frame))) => {
            let reason = match frame {
                Some(frame) => format!("OBS closed the WebSocket (code {})", u16::from(frame.code)),
                None => "OBS closed the WebSocket".into(),
            };
            Err(SessionEnd::Lost(reason))
        }
        Some(Ok(message)) => Ok(message),
        Some(Err(error)) => Err(socket_error(error)),
        None => Err(SessionEnd::Lost("end of WebSocket stream".into())),
    }
}

fn socket_error(error: WebSocketError) -> SessionEnd {
    // WebSocket errors may embed the URL or text from the server.
    let reason = match error {
        WebSocketError::Io(error) => format!("WebSocket I/O error: {error}"),
        WebSocketError::ConnectionClosed | WebSocketError::AlreadyClosed => {
            "WebSocket closed".into()
        }
        WebSocketError::Http(response) => {
            format!("WebSocket upgrade returned HTTP {}", response.status())
        }
        _ => "WebSocket protocol or connection error".into(),
    };
    SessionEnd::Lost(reason)
}

enum Pending {
    Query(Query),
    Command(Response, FollowUp),
}

enum FollowUp {
    Done,
    CheckActive {
        field: &'static str,
        request: &'static str,
        inactive: &'static str,
    },
    ToggleStudio,
    ScreenshotDirectory,
    ScreenshotScene(String),
    ListScenes,
    ListInputs,
    AudioProbes(Vec<String>),
    /// Holds the scene while the item id is read.
    SourceItemId(String),
    SourceEnabled(String, i64),
    FilterGet(String, String),
    ListItems,
    ListSourceInputs,
    ListSourceScenes(Vec<String>),
    ListFilters,
}

impl FollowUp {
    fn advance(self, d: &Value) -> Result<ReplyStep, ObsError> {
        let data = &d["responseData"];
        let invalid = || ObsError::Failed("OBS returned an incomplete response".into());
        Ok(match self {
            Self::Done => ReplyStep::Reply(ObsReply::Done),
            Self::CheckActive {
                field,
                request,
                inactive,
            } => {
                if !data[field].as_bool().ok_or_else(invalid)? {
                    return Err(ObsError::Unavailable(inactive));
                }
                ReplyStep::Request(request, None, Self::Done)
            }
            Self::ToggleStudio => {
                let enabled = data["studioModeEnabled"].as_bool().ok_or_else(invalid)?;
                ReplyStep::Request(
                    "SetStudioModeEnabled",
                    Some(json!({"studioModeEnabled": !enabled})),
                    Self::Done,
                )
            }
            Self::ScreenshotDirectory => {
                let directory = data["recordDirectory"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(invalid)?;
                ReplyStep::Request(
                    "GetCurrentProgramScene",
                    None,
                    Self::ScreenshotScene(directory.into()),
                )
            }
            Self::ScreenshotScene(directory) => {
                let scene = data["currentProgramSceneName"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(invalid)?;
                // OBS opens this path on its host. Keep Unix paths usable for remote OBS.
                let separator = if directory.ends_with('/')
                    || (directory.ends_with('\\') && !directory.starts_with('/'))
                {
                    ""
                } else if directory.contains('\\') && !directory.starts_with('/') {
                    "\\"
                } else {
                    "/"
                };
                let path = format!("{directory}{separator}{}", screenshot_filename());
                ReplyStep::Request(
                    "SaveSourceScreenshot",
                    Some(json!({
                        "sourceName": scene, "imageFormat": "png", "imageFilePath": path,
                    })),
                    Self::Done,
                )
            }
            Self::ListScenes => {
                let mut scenes: Vec<_> = data["scenes"]
                    .as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .collect();
                // OBS assigns the highest sceneIndex to the top of its Scenes list.
                scenes.sort_by_key(|scene| std::cmp::Reverse(scene["sceneIndex"].as_u64()));
                let names = scenes
                    .into_iter()
                    .map(|scene| scene["sceneName"].as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(invalid)?;
                ReplyStep::Reply(ObsReply::Names(names))
            }
            Self::ListInputs => {
                let names = data["inputs"]
                    .as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .map(|input| input["inputName"].as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(invalid)?;
                if names.is_empty() {
                    ReplyStep::Reply(ObsReply::Names(names))
                } else {
                    ReplyStep::ProbeAudio(names)
                }
            }
            Self::SourceItemId(scene) => {
                let id = data["sceneItemId"].as_i64().ok_or_else(invalid)?;
                ReplyStep::Request(
                    "GetSceneItemEnabled",
                    Some(json!({"sceneName": scene, "sceneItemId": id})),
                    Self::SourceEnabled(scene, id),
                )
            }
            Self::SourceEnabled(scene, id) => {
                let on = data["sceneItemEnabled"].as_bool().ok_or_else(invalid)?;
                ReplyStep::Request(
                    "SetSceneItemEnabled",
                    Some(json!({"sceneName": scene, "sceneItemId": id, "sceneItemEnabled": !on})),
                    Self::Done,
                )
            }
            Self::FilterGet(source, filter) => {
                let on = data["filterEnabled"].as_bool().ok_or_else(invalid)?;
                ReplyStep::Request(
                    "SetSourceFilterEnabled",
                    Some(json!({"sourceName": source, "filterName": filter, "filterEnabled": !on})),
                    Self::Done,
                )
            }
            Self::ListItems => ReplyStep::Reply(ObsReply::Names(names_of(&data["sceneItems"], "sourceName").ok_or_else(invalid)?)),
            Self::ListFilters => ReplyStep::Reply(ObsReply::Names(names_of(&data["filters"], "filterName").ok_or_else(invalid)?)),
            Self::ListSourceInputs => {
                let names = names_of(&data["inputs"], "inputName").ok_or_else(invalid)?;
                ReplyStep::Request("GetSceneList", None, Self::ListSourceScenes(names))
            }
            Self::ListSourceScenes(mut names) => {
                names.extend(names_of(&data["scenes"], "sceneName").ok_or_else(invalid)?);
                names.sort();
                names.dedup();
                ReplyStep::Reply(ObsReply::Names(names))
            }
            Self::AudioProbes(names) => {
                let results = d["results"]
                    .as_array()
                    .filter(|r| r.len() == names.len())
                    .ok_or_else(invalid)?;
                let audio = names
                    .into_iter()
                    .zip(results)
                    .filter(|(_, result)| result["requestStatus"]["result"].as_bool() == Some(true))
                    .map(|(name, _)| name)
                    .collect();
                ReplyStep::Reply(ObsReply::Names(audio))
            }
        })
    }
}

/// The string ield of every entry of a JSON array, in order; None if it is not an array of such objects.
fn names_of(list: &Value, field: &str) -> Option<Vec<String>> {
    list.as_array()?.iter().map(|entry| entry[field].as_str().map(str::to_owned)).collect()
}

enum ReplyStep {
    Reply(ObsReply),
    Request(&'static str, Option<Value>, FollowUp),
    ProbeAudio(Vec<String>),
}

fn screenshot_filename() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    format!(
        "Tapamori {:04}-{:02}-{:02} {:02}-{:02}-{:02}.png",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

#[derive(Default)]
struct Requests {
    next_id: u64,
    pending: HashMap<String, Pending>,
    /// (scene, sceneItemId) to the configured source, so an item event can be mapped back.
    ids: HashMap<(String, i64), String>,
}

impl Requests {
    fn next_id(&mut self, pending: Pending) -> String {
        let id = self.next_id.to_string();
        self.next_id += 1;
        self.pending.insert(id.clone(), pending);
        id
    }

    fn message(&mut self, kind: &str, data: Option<Value>, pending: Pending) -> Message {
        let id = self.next_id(pending);
        let mut message = json!({"op": 6, "d": {"requestType": kind, "requestId": id}});
        if let Some(data) = data {
            message["d"]["requestData"] = data;
        }
        Message::text(message.to_string())
    }

    fn audio_probes(&mut self, names: Vec<String>, response: Response) -> Message {
        let requests: Vec<_> = names
            .iter()
            .map(|name| {
                json!({
                    "requestType": "GetInputMute", "requestData": {"inputName": name}
                })
            })
            .collect();
        let id = self.next_id(Pending::Command(response, FollowUp::AudioProbes(names)));
        Message::text(json!({"op": 8, "d": {"requestId": id, "requests": requests}}).to_string())
    }

    fn respond(
        &mut self,
        op: u64,
        d: &Value,
        state: &watch::Sender<Option<ObsState>>,
        secrets: &[String],
    ) -> Option<Message> {
        let pending = self.pending.remove(d["requestId"].as_str()?)?;
        match pending {
            Pending::Command(response, next) => {
                if response.is_closed() {
                    return None;
                }
                let is_batch = matches!(&next, FollowUp::AudioProbes(_));
                let result = match (op, is_batch) {
                    (9, true) => next.advance(d),
                    (7, false) => match request_error(d) {
                        Some(comment) => Err(refusal(d, &comment, secrets)),
                        None => next.advance(d),
                    },
                    _ => Err(ObsError::Failed(
                        "OBS returned an unexpected response".into(),
                    )),
                };
                match result {
                    Ok(ReplyStep::Request(kind, data, next)) => {
                        return Some(self.message(kind, data, Pending::Command(response, next)));
                    }
                    Ok(ReplyStep::ProbeAudio(names)) => {
                        return Some(self.audio_probes(names, response))
                    }
                    Ok(ReplyStep::Reply(reply)) => {
                        let _ = response.send(Ok(reply));
                    }
                    Err(error) => {
                        let _ = response.send(Err(error));
                    }
                }
            }
            Pending::Query(query) => {
                if let Some(comment) = request_error(d) {
                    if let Query::InputMute(name) = &query {
                        let detail = format!("`{name}`: {comment}");
                        logln!("[obs] input {}", redact(&detail, secrets));
                    }
                    // The scene item or filter is gone (code 600): it must stop lighting its button.
                    if let Some((is_item, (a, b))) = query.pair() {
                        if is_item {
                            self.ids.retain(|(scene, _), source| !(scene == a && source == b));
                        }
                        state.send_if_modified(|current| {
                            current.as_mut().is_some_and(|current| {
                                let map = if is_item { &mut current.items } else { &mut current.filters };
                                map.remove(&(a.to_owned(), b.to_owned())).is_some()
                            })
                        });
                    }
                    return None;
                }
                if let Query::ItemId(scene, source) = &query {
                    let id = d["responseData"]["sceneItemId"].as_i64()?;
                    self.ids.insert((scene.clone(), id), source.clone());
                    let next = Query::ItemEnabled(scene.clone(), source.clone(), id);
                    let (kind, data) = next.request();
                    return Some(self.message(kind, data, Pending::Query(next)));
                }
                state.send_if_modified(|current| {
                    let Some(current) = current.as_mut() else {
                        return false;
                    };
                    let mut updated = current.clone();
                    apply_query(&mut updated, &query, &d["responseData"]);
                    replace_if_changed(current, updated)
                });
            }
        }
        None
    }
}

async fn serve(
    socket: &mut Socket,
    session: &ObsSettings,
    commands: &mut mpsc::Receiver<Command>,
    state: &watch::Sender<Option<ObsState>>,
    renames: &broadcast::Sender<(String, ObsRename)>,
    timing: &Timing,
    secrets: &[String],
) -> Result<(), SessionEnd> {
    let now = Instant::now();
    let mut deadline = now + timing.dead_after;
    let mut ping = time::interval_at(now + timing.ping_every, timing.ping_every);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut requests = Requests::default();
    let mut inputs = HashSet::new();
    let input_queries = session
        .inputs
        .iter()
        .filter(|name| inputs.insert(name.as_str()))
        .map(|name| Query::InputMute(name.clone()));
    let volumes: HashSet<&str> = session.volumes.iter().map(String::as_str).collect();
    let volume_queries = volumes.iter().map(|name| Query::InputVolume((*name).to_owned()));
    let item_queries = session.items.iter().map(|(scene, source)| Query::ItemId(scene.clone(), source.clone()));
    let filter_queries = session.filters.iter().map(|(source, filter)| Query::Filter(source.clone(), filter.clone()));
    for query in [Query::Scene, Query::Record, Query::Stream, Query::Replay, Query::VirtualCam, Query::Studio]
        .into_iter()
        .chain(input_queries)
        .chain(volume_queries)
        .chain(item_queries)
        .chain(filter_queries)
    {
        send_query(socket, &mut requests, deadline, query).await?;
    }

    loop {
        tokio::select! {
            frame = socket.next() => {
                let frame = read_frame(frame)?;
                deadline = Instant::now() + timing.dead_after;
                match frame {
                    Message::Text(text) => {
                        let Ok(message) = serde_json::from_str::<Value>(&text) else { continue };
                        let d = &message["d"];
                        match message["op"].as_u64() {
                            Some(op @ (7 | 9)) => {
                                if let Some(message) = requests.respond(op, d, state, secrets) {
                                    before_deadline(deadline, socket.send(message)).await?;
                                }
                            }
                            Some(5) => {
                                let kind = d["eventType"].as_str();
                                // Published first: a failed re-query below ends the session, and a reconnect reads no renames.
                                if let Some(rename) = rename_of(d) {
                                    // No receiver is fine: nothing follows renames then.
                                    let _ = renames.send((session.url.clone(), rename));
                                }
                                let mut record_dropped = false;
                                // A mute reply OBS read before this event is stale: drop its request.
                                if matches!(kind, Some("InputMuteStateChanged" | "InputCreated" | "InputRemoved" | "InputNameChanged")) {
                                    let touched = [&d["eventData"]["inputName"], &d["eventData"]["oldInputName"]].map(Value::as_str);
                                    requests.pending.retain(|_, pending| {
                                        !matches!(pending, Pending::Query(Query::InputMute(name)) if touched.contains(&Some(name.as_str())))
                                    });
                                } else if matches!(kind, Some("ReplayBufferStateChanged" | "VirtualcamStateChanged" | "StudioModeStateChanged" | "RecordStateChanged")) {
                                    requests.pending.retain(|_, pending| {
                                        let stale = matches!(pending, Pending::Query(query) if query.superseded_by(d));
                                        record_dropped |= stale && matches!(pending, Pending::Query(Query::Record));
                                        !stale
                                    });
                                }
                                let data = &d["eventData"];
                                if let Some((is_item, key, on)) = watched_change(d, &requests.ids, &session.filters) {
                                    // A reply OBS read before this event is stale.
                                    requests.pending.retain(|_, pending| !matches!(pending,
                                        Pending::Query(q @ (Query::ItemEnabled(..) | Query::Filter(..))) if q.pair() == Some((is_item, (key.0.as_str(), key.1.as_str())))));
                                    state.send_if_modified(|current| {
                                        current.as_mut().is_some_and(|current| {
                                            let map = if is_item { &mut current.items } else { &mut current.filters };
                                            map.insert(key, on) != Some(on)
                                        })
                                    });
                                    continue;
                                }
                                // A created, removed or renamed item or filter: read the configured pairs it may concern again.
                                let touched: Vec<Query> = match kind {
                                    Some("SceneItemCreated" | "SceneItemRemoved") => session.items.iter()
                                        .filter(|(scene, _)| data["sceneName"].as_str() == Some(scene.as_str()))
                                        .map(|(scene, source)| Query::ItemId(scene.clone(), source.clone()))
                                        .collect(),
                                    Some("SourceFilterCreated" | "SourceFilterRemoved" | "SourceFilterNameChanged") => session.filters.iter()
                                        .filter(|(source, filter)| {
                                            data["sourceName"].as_str() == Some(source.as_str())
                                                && [&data["filterName"], &data["oldFilterName"]].iter().any(|name| name.as_str() == Some(filter.as_str()))
                                        })
                                        .map(|(source, filter)| Query::Filter(source.clone(), filter.clone()))
                                        .collect(),
                                    _ => Vec::new(),
                                };
                                for query in touched {
                                    requests.pending.retain(|_, pending| !matches!(pending, Pending::Query(q) if q.pair() == query.pair()));
                                    send_query(socket, &mut requests, deadline, query).await?;
                                }
                                // A volume reply OBS read before this event is stale; a configured name that appears is read again.
                                if matches!(kind, Some("InputVolumeChanged" | "InputCreated" | "InputRemoved" | "InputNameChanged")) {
                                    let named = [&data["inputName"], &data["oldInputName"]].map(Value::as_str);
                                    requests.pending.retain(|_, pending| {
                                        !matches!(pending, Pending::Query(Query::InputVolume(name)) if named.contains(&Some(name.as_str())))
                                    });
                                    match (kind, named[0].filter(|name| volumes.contains(name))) {
                                        (Some("InputVolumeChanged"), None) => continue,
                                        (Some("InputCreated" | "InputNameChanged"), Some(name)) => {
                                            send_query(socket, &mut requests, deadline, Query::InputVolume(name.to_owned())).await?;
                                        }
                                        _ => {}
                                    }
                                }
                                let configured = d["eventData"]["inputName"].as_str().filter(|name| inputs.contains(name));
                                match (kind, configured) {
                                    (Some("InputMuteStateChanged"), None) => continue,
                                    // A source that now carries a configured name: read its mute state.
                                    (Some("InputCreated" | "InputNameChanged"), Some(name)) => {
                                        let query = Query::InputMute(name.to_owned());
                                        let (kind, data) = query.request();
                                        let message = requests.message(kind, data, Pending::Query(query));
                                        before_deadline(deadline, socket.send(message)).await?;
                                    }
                                    _ => {}
                                }
                                let recording_before = state.borrow().as_ref().is_some_and(|s| s.recording);
                                state.send_if_modified(|current| {
                                    current.as_mut().is_some_and(|current| apply_event(current, d))
                                });
                                // A dropped status query is read again: only its reply has the elapsed time.
                                if record_dropped || record_requery(recording_before, d) {
                                    send_query(socket, &mut requests, deadline, Query::Record).await?;
                                }
                            }
                            _ => {}
                        }
                    }
                    Message::Ping(_) => before_deadline(deadline, socket.flush()).await?,
                    _ => {}
                }
            }
            command = commands.recv() => {
                let Some((command, approved, response)) = command else { return Ok(()) };
                if response.is_closed() {
                    continue;
                }
                if approved.is_some_and(|a| !same_connection(Some(&a), Some(session))) {
                    let _ = response.send(Err(ObsError::Changed));
                    continue;
                }
                let (kind, data, next) = command_request(&command);
                let message = requests.message(kind, data, Pending::Command(response, next));
                before_deadline(deadline, socket.send(message)).await?;
            }
            _ = ping.tick() => {
                requests.pending.retain(|_, pending| {
                    !matches!(pending, Pending::Command(response, _) if response.is_closed())
                });
                before_deadline(deadline, socket.send(Message::Ping(Default::default()))).await?;
            }
            _ = time::sleep_until(deadline) => return Err(missing_frame()),
        }
    }
}

async fn send_query(
    socket: &mut Socket,
    requests: &mut Requests,
    deadline: Instant,
    query: Query,
) -> Result<(), SessionEnd> {
    let (kind, data) = query.request();
    let message = requests.message(kind, data, Pending::Query(query));
    before_deadline(deadline, socket.send(message)).await
}

/// The rename a scene, input or filter name event reports; `None` if a field is missing.
fn rename_of(d: &Value) -> Option<ObsRename> {
    let data = &d["eventData"];
    let name = |key: &str| data[key].as_str().map(str::to_owned);
    Some(match d["eventType"].as_str()? {
        "SceneNameChanged" => ObsRename::Scene { old: name("oldSceneName")?, new: name("sceneName")? },
        "InputNameChanged" => ObsRename::Input { old: name("oldInputName")?, new: name("inputName")? },
        "SourceFilterNameChanged" => ObsRename::Filter {
            source: name("sourceName")?,
            old: name("oldFilterName")?,
            new: name("filterName")?,
        },
        _ => return None,
    })
}

/// The new state a scene item or filter event reports for a configured pair: `(is_item, key, on)`.
fn watched_change(
    d: &Value,
    ids: &HashMap<(String, i64), String>,
    filters: &[(String, String)],
) -> Option<(bool, (String, String), bool)> {
    let data = &d["eventData"];
    match d["eventType"].as_str()? {
        "SceneItemEnableStateChanged" => {
            let scene = data["sceneName"].as_str()?;
            let source = ids.get(&(scene.to_owned(), data["sceneItemId"].as_i64()?))?;
            Some((true, (scene.to_owned(), source.clone()), data["sceneItemEnabled"].as_bool()?))
        }
        "SourceFilterEnableStateChanged" => {
            let key = (data["sourceName"].as_str()?.to_owned(), data["filterName"].as_str()?.to_owned());
            filters.contains(&key).then_some((false, key, data["filterEnabled"].as_bool()?))
        }
        _ => None,
    }
}

async fn before_deadline(
    deadline: Instant,
    send: impl std::future::Future<Output = Result<(), WebSocketError>>,
) -> Result<(), SessionEnd> {
    time::timeout_at(deadline, send)
        .await
        .map_err(|_| missing_frame())?
        .map_err(socket_error)
}

fn missing_frame() -> SessionEnd {
    SessionEnd::Lost("no WebSocket frames received".into())
}

#[cfg(test)]
pub mod fake {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    };
    use tokio::{
        net::TcpListener,
        sync::broadcast,
        task::{JoinHandle, JoinSet},
    };
    use tokio_tungstenite::{
        accept_async,
        tungstenite::protocol::{frame::coding::CloseCode, CloseFrame},
    };

    pub struct FakeObs {
        pub url: String,
        shared: Arc<Mutex<Shared>>,
        drops: watch::Sender<()>,
        refuse: Arc<AtomicBool>,
        silent: watch::Sender<bool>,
        events: broadcast::Sender<Value>,
        listener: JoinHandle<()>,
    }

    struct Shared {
        connections: usize,
        identifies: Vec<Value>,
        requests: Vec<Value>,
        state: ObsState,
        record_directory: PathBuf,
        hold_mute_replies: bool,
        /// Holds the next reply to a request of this type until after the next event.
        hold_next: Option<String>,
        /// Refuses the next request of this type with this code and comment.
        fail_next: Option<(String, i64, String)>,
        /// Closes the connection, unanswered, on the next request of this type.
        drop_on: Option<String>,
    }

    pub async fn start(addr: &str, password: Option<&str>) -> FakeObs {
        let listener = TcpListener::bind(addr).await.expect("bind fake OBS");
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Mutex::new(Shared {
            connections: 0,
            identifies: Vec::new(),
            requests: Vec::new(),
            record_directory: std::env::temp_dir()
                .join(format!("tapamori-fake-records-{}", rand::random::<u64>())),
            hold_mute_replies: false,
            hold_next: None,
            fail_next: None,
            drop_on: None,
            state: ObsState {
                scene: Some("Szene A".into()),
                inputs_muted: BTreeMap::from([("Mic".into(), true)]),
                ..ObsState::default()
            },
        }));
        let (drops, _) = watch::channel(());
        let (silent, silent_rx) = watch::channel(false);
        let refuse = Arc::new(AtomicBool::new(false));
        let (events, _) = broadcast::channel(16);
        let expected_auth = password.map(|p| auth_string(p, "salt", "challenge"));
        let listener = tokio::spawn({
            let shared = shared.clone();
            let drops = drops.clone();
            let refuse = refuse.clone();
            let events = events.clone();
            async move {
                let mut sessions = JoinSet::new();
                loop {
                    tokio::select! {
                        accepted = listener.accept() => {
                            let (stream, _) = accepted.expect("accept fake OBS connection");
                            shared.lock().unwrap().connections += 1;
                            if refuse.load(Ordering::Relaxed) {
                                continue;
                            }
                            let shared = shared.clone();
                            let mut dropped = drops.subscribe();
                            let silent = silent_rx.clone();
                            let expected_auth = expected_auth.clone();
                            let events = events.subscribe();
                            sessions.spawn(async move {
                                tokio::select! {
                                    biased;
                                    _ = dropped.changed() => {}
                                    _ = session(stream, shared, expected_auth, silent, events) => {}
                                }
                            });
                        }
                        _ = sessions.join_next(), if !sessions.is_empty() => {}
                    }
                }
            }
        });
        FakeObs {
            url,
            shared,
            drops,
            refuse,
            silent,
            events,
            listener,
        }
    }

    impl FakeObs {
        pub fn connections(&self) -> usize {
            self.shared.lock().unwrap().connections
        }

        pub fn identifies(&self) -> Vec<Value> {
            self.shared.lock().unwrap().identifies.clone()
        }

        pub fn requests(&self) -> Vec<Value> {
            self.shared.lock().unwrap().requests.clone()
        }

        pub fn record_directory(&self) -> PathBuf {
            self.shared.lock().unwrap().record_directory.clone()
        }

        pub fn set_status(&self, replay: bool, virtualcam: bool, studio: bool, paused: bool) {
            let state = &mut self.shared.lock().unwrap().state;
            state.replay = Some(replay);
            state.virtualcam = Some(virtualcam);
            state.studio = Some(studio);
            state.recording = paused;
            state.record_paused = Some(paused);
        }

        /// Sets what GetRecordStatus reports: recording, paused and the elapsed time.
        pub fn set_record(&self, active: bool, paused: bool, ms: u64) {
            let state = &mut self.shared.lock().unwrap().state;
            state.recording = active;
            state.record_paused = Some(paused);
            state.record_ms = Some((ms, Instant::now()));
        }

        pub fn fail_next(&self, request_type: &str, code: i64, comment: &str) {
            self.shared.lock().unwrap().fail_next = Some((request_type.into(), code, comment.into()));
        }

        pub fn drop_on(&self, request_type: &str) {
            self.shared.lock().unwrap().drop_on = Some(request_type.into());
        }

        pub fn drop_all(&self) {
            self.drops.send_replace(());
        }

        pub fn set_refuse(&self, refuse: bool) {
            self.refuse.store(refuse, Ordering::Relaxed);
        }

        pub fn set_silent(&self, silent: bool) {
            self.silent.send_replace(silent);
        }

        /// Adds (`Some(muted)`) or removes (`None`) an input in the fake's OBS.
        pub fn set_input(&self, name: &str, muted: Option<bool>) {
            let inputs = &mut self.shared.lock().unwrap().state.inputs_muted;
            match muted {
                Some(muted) => inputs.insert(name.into(), muted),
                None => inputs.remove(name),
            };
        }

        /// Sets (`Some(db)`) or removes (`None`) an input's volume in the fake's OBS.
        pub fn set_volume(&self, name: &str, db: Option<f64>) {
            let volumes = &mut self.shared.lock().unwrap().state.volumes;
            match db {
                Some(db) => volumes.insert(name.into(), db),
                None => volumes.remove(name),
            };
        }

        /// Adds (`Some(shown)`) or removes (`None`) a scene item. Its id is 7 plus its place in (scene, source) order.
        pub fn set_item(&self, scene: &str, source: &str, shown: Option<bool>) {
            let items = &mut self.shared.lock().unwrap().state.items;
            let key = (scene.to_owned(), source.to_owned());
            match shown {
                Some(shown) => items.insert(key, shown),
                None => items.remove(&key),
            };
        }

        /// Adds (`Some(on)`) or removes (`None`) a filter.
        pub fn set_filter(&self, source: &str, filter: &str, on: Option<bool>) {
            let filters = &mut self.shared.lock().unwrap().state.filters;
            let key = (source.to_owned(), filter.to_owned());
            match on {
                Some(on) => filters.insert(key, on),
                None => filters.remove(&key),
            };
        }

        /// Sends an event to every identified session.
        pub fn event(&self, kind: &str, data: Value) {
            let _ = self.events.send(event(8, kind, data));
        }

        /// Holds the next GetInputMute reply, read now, until after the next event.
        pub fn hold_mute_replies(&self, hold: bool) {
            self.shared.lock().unwrap().hold_mute_replies = hold;
        }

        /// Holds the next reply to a request of this type until after the next event.
        pub fn hold_next(&self, request_type: &str) {
            self.shared.lock().unwrap().hold_next = Some(request_type.into());
        }
    }

    impl Drop for FakeObs {
        fn drop(&mut self) {
            self.listener.abort();
        }
    }

    async fn session(
        stream: TcpStream,
        shared: Arc<Mutex<Shared>>,
        expected_auth: Option<String>,
        mut silent: watch::Receiver<bool>,
        mut events: broadcast::Receiver<Value>,
    ) -> Option<()> {
        wait_until_resumed(&mut silent).await?;
        let mut socket = accept_async(stream).await.ok()?;
        let mut hello = json!({"op": 0, "d": {"obsWebSocketVersion": "5.0.0", "rpcVersion": 1}});
        if expected_auth.is_some() {
            hello["d"]["authentication"] = json!({"salt": "salt", "challenge": "challenge"});
        }
        socket.send(Message::text(hello.to_string())).await.ok()?;
        let identify = next_text(&mut socket, &mut silent).await?;
        if identify["op"] != 1 {
            return None;
        }
        let authenticated = expected_auth
            .as_deref()
            .is_none_or(|expected| identify["d"]["authentication"].as_str() == Some(expected));
        shared.lock().unwrap().identifies.push(identify);
        if !authenticated {
            let close = CloseFrame {
                code: CloseCode::from(4009),
                reason: "Authentication failed".into(),
            };
            return socket.send(Message::Close(Some(close))).await.ok();
        }
        let identified = json!({"op": 2, "d": {"negotiatedRpcVersion": 1}});
        socket
            .send(Message::text(identified.to_string()))
            .await
            .ok()?;

        let mut held: Option<Value> = None;
        loop {
            let message = tokio::select! {
                biased;
                Ok(event) = events.recv() => {
                    socket.send(Message::text(event.to_string())).await.ok()?;
                    if let Some(reply) = held.take() {
                        socket.send(Message::text(reply.to_string())).await.ok()?;
                    }
                    continue;
                }
                message = next_text(&mut socket, &mut silent) => message?,
            };
            let request = &message["d"];
            if message["op"] == 8 {
                let results: Vec<_> = {
                    let mut shared = shared.lock().unwrap();
                    request["requests"].as_array()?.iter().map(|probe| {
                        shared.requests.push(probe.clone());
                        let name = probe["requestData"]["inputName"].as_str().unwrap_or_default();
                        let muted = shared.state.inputs_muted.get(name);
                        json!({
                            "requestType": "GetInputMute",
                            "requestStatus": {"result": muted.is_some(), "code": if muted.is_some() { 100 } else { 604 }},
                            "responseData": {"inputMuted": muted}
                        })
                    }).collect()
                };
                let response =
                    json!({"op": 9, "d": {"requestId": request["requestId"], "results": results}});
                socket
                    .send(Message::text(response.to_string()))
                    .await
                    .ok()?;
                continue;
            }
            if message["op"] != 6 {
                continue;
            }
            let (result, hold, forced) = {
                let mut shared = shared.lock().unwrap();
                shared.requests.push(request.clone());
                if shared.drop_on.take_if(|kind| request["requestType"] == kind.as_str()).is_some() {
                    return None;
                }
                let forced = shared.fail_next.take_if(|(kind, ..)| request["requestType"] == kind.as_str());
                let hold = (shared.hold_mute_replies && request["requestType"] == "GetInputMute")
                    || shared.hold_next.take_if(|kind| request["requestType"] == kind.as_str()).is_some();
                let Shared {
                    state,
                    record_directory,
                    ..
                } = &mut *shared;
                (fake_request(state, record_directory, request), hold, forced)
            };
            let mut response = json!({"op": 7, "d": {
                "requestType": request["requestType"],
                "requestId": request["requestId"],
                "requestStatus": {"result": true, "code": 100}
            }});
            let event = match result {
                Ok((data, event)) => {
                    response["d"]["responseData"] = data;
                    event
                }
                Err(name) => {
                    response["d"]["requestStatus"] = json!({
                        "result": false,
                        "code": 600,
                        "comment": format!("No source was found by the name of `{name}`.")
                    });
                    None
                }
            };
            let event = if let Some((_, code, comment)) = forced {
                response["d"]["requestStatus"] = json!({"result": false, "code": code, "comment": comment});
                None
            } else {
                event
            };
            if hold {
                held = Some(response);
                continue;
            }
            wait_until_resumed(&mut silent).await?;
            socket
                .send(Message::text(response.to_string()))
                .await
                .ok()?;
            if let Some(event) = event {
                socket.send(Message::text(event.to_string())).await.ok()?;
            }
        }
    }

    async fn wait_until_resumed(silent: &mut watch::Receiver<bool>) -> Option<()> {
        while *silent.borrow_and_update() {
            silent.changed().await.ok()?;
        }
        Some(())
    }

    async fn next_text(
        socket: &mut WebSocketStream<TcpStream>,
        silent: &mut watch::Receiver<bool>,
    ) -> Option<Value> {
        loop {
            wait_until_resumed(silent).await?;
            let frame = tokio::select! {
                biased;
                _ = silent.changed() => continue,
                frame = socket.next() => frame?.ok()?,
            };
            match frame {
                Message::Text(text) => return serde_json::from_str(&text).ok(),
                Message::Ping(_) => socket.flush().await.ok()?,
                Message::Close(_) => return None,
                _ => {}
            }
        }
    }

    fn fake_request<'a>(
        state: &mut ObsState,
        record_directory: &Path,
        request: &'a Value,
    ) -> Result<(Value, Option<Value>), &'a str> {
        let kind = request["requestType"].as_str().unwrap_or_default();
        let data = &request["requestData"];
        match kind {
            "GetCurrentProgramScene" => Ok((json!({"currentProgramSceneName": state.scene}), None)),
            "GetRecordStatus" => Ok((
                json!({"outputActive": state.recording, "outputPaused": state.record_paused.unwrap_or(false), "outputDuration": state.record_ms.map(|(ms, _)| ms)}),
                None,
            )),
            "GetStreamStatus" => Ok((json!({"outputActive": state.streaming}), None)),
            "GetReplayBufferStatus" => {
                Ok((json!({"outputActive": state.replay.unwrap_or(false)}), None))
            }
            "GetVirtualCamStatus" => Ok((
                json!({"outputActive": state.virtualcam.unwrap_or(false)}),
                None,
            )),
            "GetStudioModeEnabled" => Ok((
                json!({"studioModeEnabled": state.studio.unwrap_or(false)}),
                None,
            )),
            "GetRecordDirectory" => Ok((json!({"recordDirectory": record_directory}), None)),
            "GetSceneList" => Ok((
                // OBS returns the bottom of the UI list first, at sceneIndex 0.
                json!({"scenes": [
                    {"sceneName": "Szene A", "sceneIndex": 0},
                    {"sceneName": "Szene B", "sceneIndex": 1}
                ]}),
                None,
            )),
            "GetInputList" => {
                let inputs: Vec<_> = state
                    .inputs_muted
                    .keys()
                    .map(String::as_str)
                    .chain(["Camera"])
                    .map(|name| json!({"inputName": name}))
                    .collect();
                Ok((json!({"inputs": inputs}), None))
            }
            "GetInputMute" | "ToggleInputMute" => {
                let name = data["inputName"].as_str().unwrap_or_default();
                let muted = state.inputs_muted.get_mut(name).ok_or(name)?;
                if kind == "GetInputMute" {
                    return Ok((json!({"inputMuted": muted}), None));
                }
                *muted = !*muted;
                Ok((
                    json!({"inputMuted": muted}),
                    Some(event(
                        8,
                        "InputMuteStateChanged",
                        json!({"inputName": name, "inputMuted": muted}),
                    )),
                ))
            }
            "GetInputVolume" | "SetInputVolume" => {
                let name = data["inputName"].as_str().unwrap_or_default();
                let db = state.volumes.get_mut(name).ok_or(name)?;
                if kind == "SetInputVolume" {
                    *db = data["inputVolumeDb"].as_f64().unwrap_or_default();
                    let change = json!({"inputName": name, "inputVolumeDb": db, "inputVolumeMul": db_to_def(*db)});
                    return Ok((json!({}), Some(event(8, "InputVolumeChanged", change))));
                }
                Ok((json!({"inputVolumeDb": db}), None))
            }
            "GetSceneItemId" | "GetSceneItemEnabled" | "SetSceneItemEnabled" => {
                let scene = data["sceneName"].as_str().unwrap_or_default();
                let place = |source: Option<&str>, id: Option<i64>| {
                    state.items.keys().enumerate().find(|(index, (s, name))| {
                        s.as_str() == scene && (source.is_some_and(|source| source == name.as_str()) || id == Some(7 + *index as i64))
                    }).map(|(index, key)| (7 + index as i64, key.clone()))
                };
                let found = place(data["sourceName"].as_str(), data["sceneItemId"].as_i64());
                let Some((id, key)) = found else { return Err(scene) };
                match kind {
                    "GetSceneItemId" => Ok((json!({"sceneItemId": id}), None)),
                    "GetSceneItemEnabled" => Ok((json!({"sceneItemEnabled": state.items[&key]}), None)),
                    _ => {
                        let on = data["sceneItemEnabled"].as_bool().unwrap_or_default();
                        state.items.insert(key, on);
                        Ok((
                            json!({}),
                            Some(event(
                                128,
                                "SceneItemEnableStateChanged",
                                json!({"sceneName": scene, "sceneItemId": id, "sceneItemEnabled": on}),
                            )),
                        ))
                    }
                }
            }
            "GetSceneItemList" => {
                let scene = data["sceneName"].as_str().unwrap_or_default();
                let items: Vec<_> = state.items.keys().filter(|(s, _)| s.as_str() == scene).map(|(_, source)| json!({"sourceName": source})).collect();
                Ok((json!({"sceneItems": items}), None))
            }
            "GetSourceFilter" | "SetSourceFilterEnabled" => {
                let source = data["sourceName"].as_str().unwrap_or_default();
                let key = (source.to_owned(), data["filterName"].as_str().unwrap_or_default().to_owned());
                let on = state.filters.get_mut(&key).ok_or(source)?;
                if kind == "GetSourceFilter" {
                    return Ok((json!({"filterEnabled": on}), None));
                }
                *on = data["filterEnabled"].as_bool().unwrap_or_default();
                let change = json!({"sourceName": key.0, "filterName": key.1, "filterEnabled": on});
                Ok((json!({}), Some(event(32, "SourceFilterEnableStateChanged", change))))
            }
            "GetSourceFilterList" => {
                let source = data["sourceName"].as_str().unwrap_or_default();
                let filters: Vec<_> = state.filters.keys().filter(|(s, _)| s.as_str() == source).map(|(_, filter)| json!({"filterName": filter})).collect();
                Ok((json!({"filters": filters}), None))
            }
            "SetCurrentProgramScene" => {
                let name = data["sceneName"].as_str().unwrap_or_default();
                if !matches!(name, "Szene A" | "Szene B") {
                    return Err(name);
                }
                state.scene = Some(name.to_owned());
                Ok((
                    json!({}),
                    Some(event(
                        4,
                        "CurrentProgramSceneChanged",
                        json!({"sceneName": name}),
                    )),
                ))
            }
            "ToggleRecord" => {
                state.recording = !state.recording;
                state.record_paused = Some(false);
                let output_state = if state.recording {
                    "OBS_WEBSOCKET_OUTPUT_STARTED"
                } else {
                    "OBS_WEBSOCKET_OUTPUT_STOPPED"
                };
                let data = json!({"outputActive": state.recording, "outputState": output_state});
                Ok((data.clone(), Some(event(64, "RecordStateChanged", data))))
            }
            "ToggleStream" => {
                state.streaming = !state.streaming;
                let data = json!({"outputActive": state.streaming});
                Ok((data.clone(), Some(event(64, "StreamStateChanged", data))))
            }
            "ToggleReplayBuffer" | "ToggleVirtualCam" => {
                let (active, name) = if kind == "ToggleReplayBuffer" {
                    (&mut state.replay, "ReplayBufferStateChanged")
                } else {
                    (&mut state.virtualcam, "VirtualcamStateChanged")
                };
                let next = !active.unwrap_or(false);
                *active = Some(next);
                let data = json!({"outputActive": next});
                Ok((data.clone(), Some(event(64, name, data))))
            }
            "SetStudioModeEnabled" => {
                state.studio = data["studioModeEnabled"].as_bool();
                Ok((
                    json!({}),
                    Some(event(1 << 10, "StudioModeStateChanged", data.clone())),
                ))
            }
            "ToggleRecordPause" if state.recording => {
                let paused = !state.record_paused.unwrap_or(false);
                state.record_paused = Some(paused);
                let phase = if paused {
                    "OBS_WEBSOCKET_OUTPUT_PAUSED"
                } else {
                    "OBS_WEBSOCKET_OUTPUT_RESUMED"
                };
                Ok((
                    json!({}),
                    Some(event(
                        64,
                        "RecordStateChanged",
                        json!({
                            "outputActive": !paused, "outputState": phase
                        }),
                    )),
                ))
            }
            "SaveReplayBuffer" if state.replay == Some(true) => Ok((json!({}), None)),
            "TriggerStudioModeTransition" if state.studio == Some(true) => Ok((json!({}), None)),
            "SaveSourceScreenshot" => Ok((json!({}), None)),
            _ => Err(kind),
        }
    }

    fn event(intent: u64, kind: &str, data: Value) -> Value {
        json!({"op": 5, "d": {"eventType": kind, "eventIntent": intent, "eventData": data}})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::time::{sleep, timeout, Instant};

    #[test]
    fn auth_string_matches_reference() {
        assert_eq!(
            auth_string(
                "supersecretpassword",
                "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
                "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=",
            ),
            "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4="
        );
        assert_eq!(
            auth_string("e2e-secret", "salt", "challenge"),
            "kccDK3fgtE/YRVIm243hSprzheLTrR5791LFTQE04qc="
        );
    }

    #[test]
    fn identify_with_and_without_auth() {
        let parse = |text: String| serde_json::from_str::<Value>(&text).unwrap();
        let hello = json!({"op": 0, "d": {"rpcVersion": 1}});
        assert_eq!(
            parse(identify(&hello, Some("x")).unwrap()),
            json!({"op": 1, "d": {"rpcVersion": 1, "eventSubscriptions": 1261}})
        );
        let hello = json!({"op": 0, "d": {"authentication": {"challenge": "c", "salt": "s"}}});
        assert_eq!(
            parse(identify(&hello, Some("pw")).unwrap())["d"]["authentication"],
            auth_string("pw", "s", "c")
        );
        assert!(identify(&hello, None).unwrap_err().contains("password"));
    }

    #[test]
    fn identify_subscribes_filters_and_scene_items() {
        let hello = json!({"op": 0, "d": {"rpcVersion": 1}});
        let message: Value = serde_json::from_str(&identify(&hello, None).unwrap()).unwrap();
        let subscriptions = message["d"]["eventSubscriptions"].as_u64().unwrap();
        assert_eq!(subscriptions & (32 | 128), 32 | 128);
    }

    #[test]
    fn commands_map_to_request_types() {
        fn request(command: &ObsCommand) -> (&'static str, Option<Value>) {
            let (kind, data, _) = command_request(command);
            (kind, data)
        }
        assert_eq!(
            request(&ObsCommand::SetScene("Spiel".into())),
            (
                "SetCurrentProgramScene",
                Some(json!({"sceneName": "Spiel"}))
            )
        );
        assert_eq!(
            request(&ObsCommand::ToggleRecord),
            ("ToggleRecord", None)
        );
        assert_eq!(
            request(&ObsCommand::ToggleStream),
            ("ToggleStream", None)
        );
        assert_eq!(
            request(&ObsCommand::ToggleMute("Mic".into())),
            ("ToggleInputMute", Some(json!({"inputName": "Mic"})))
        );
    }

    #[test]
    fn fader_matches_obs_log_curve() {
        assert_eq!(db_to_def(0.0), 1.0);
        assert_eq!(db_to_def(-96.0), 0.0);
        assert_eq!(db_to_def(f64::NEG_INFINITY), 0.0);
        assert_eq!(def_to_db(1.0), 0.0);
        assert_eq!(def_to_db(0.0), f64::NEG_INFINITY);
        // -(102) * 17^(-0.5) + 6
        assert!((def_to_db(0.5) - (-18.739)).abs() < 0.01, "{}", def_to_db(0.5));
        assert!((db_to_def(def_to_db(0.3)) - 0.3).abs() < 1e-9);
    }

    #[test]
    fn set_volume_maps_to_set_input_volume() {
        let (kind, data, _) = command_request(&ObsCommand::SetVolume { input: "Mic/Aux".into(), db: -8.5 });
        assert_eq!((kind, data), ("SetInputVolume", Some(json!({"inputName": "Mic/Aux", "inputVolumeDb": -8.5}))));
    }

    #[test]
    fn input_volume_event_updates_state() {
        let mut state = ObsState::default();
        let event = |db: f64| json!({"eventType": "InputVolumeChanged", "eventData": {"inputName": "Mic/Aux", "inputVolumeDb": db, "inputVolumeMul": 0.4}});
        assert!(apply_event(&mut state, &event(-8.5)));
        assert_eq!(state.volumes.get("Mic/Aux"), Some(&-8.5));
        assert!(!apply_event(&mut state, &event(-8.5)));
        apply_query(&mut state, &Query::InputVolume("Desk".into()), &json!({"inputVolumeDb": -100.0}));
        assert_eq!(state.volumes.get("Desk"), Some(&-100.0));
        assert!(apply_event(&mut state, &json!({"eventType": "InputRemoved", "eventData": {"inputName": "Mic/Aux"}})));
        assert_eq!(state.volumes.get("Mic/Aux"), None);
    }

    #[test]
    fn queries_update_state() {
        let mut state = ObsState::default();
        let cases = [
            (Query::Scene, json!({"currentProgramSceneName": "A"})),
            (Query::Record, json!({"outputActive": true})),
            (Query::Stream, json!({"outputActive": true})),
            (Query::InputMute("Mic".into()), json!({"inputMuted": true})),
        ];
        for (query, data) in &cases {
            apply_query(&mut state, query, data);
        }
        assert_eq!(
            state,
            ObsState {
                scene: Some("A".into()),
                recording: true,
                streaming: true,
                inputs_muted: BTreeMap::from([("Mic".into(), true)]),
                ..ObsState::default()
            }
        );
        let populated = state.clone();
        for (query, _) in &cases {
            apply_query(&mut state, query, &json!({}));
        }
        assert_eq!(state, populated);
    }

    #[test]
    fn events_update_state() {
        let mut state = ObsState::default();
        for (event_type, event_data) in [
            ("CurrentProgramSceneChanged", json!({"sceneName": "B"})),
            ("RecordStateChanged", json!({"outputActive": true})),
            ("StreamStateChanged", json!({"outputActive": true})),
            (
                "InputMuteStateChanged",
                json!({"inputName": "Mic", "inputMuted": true}),
            ),
        ] {
            let event = json!({"eventType": event_type, "eventData": event_data});
            assert!(apply_event(&mut state, &event));
            assert!(!apply_event(&mut state, &event));
        }
        assert_eq!(
            state,
            ObsState {
                scene: Some("B".into()),
                recording: true,
                streaming: true,
                record_ms: state.record_ms,
                stream_ms: state.stream_ms,
                inputs_muted: BTreeMap::from([("Mic".into(), true)]),
                ..ObsState::default()
            }
        );
        assert!(!apply_event(
            &mut state,
            &json!({"eventType": "ExitStarted"})
        ));
    }

    #[test]
    fn record_time_from_status_and_frozen_while_paused() {
        let record = |output_state: &str| {
            json!({"eventType": "RecordStateChanged",
                   "eventData": {"outputActive": output_state != "OBS_WEBSOCKET_OUTPUT_STOPPED", "outputState": output_state}})
        };
        let mut state = ObsState::default();
        apply_query(&mut state, &Query::Record, &json!({"outputActive": true, "outputPaused": false, "outputDuration": 5000}));
        assert_eq!(state.record_ms.map(|t| t.0), Some(5000));
        assert!(apply_event(&mut state, &record("OBS_WEBSOCKET_OUTPUT_PAUSED")));
        let frozen = state.record_ms.unwrap();
        assert!(frozen.0 >= 5000);
        // Paused: the stored time does not move, whatever the clock does.
        assert_eq!(state.record_ms, Some(frozen));
        assert!(apply_event(&mut state, &record("OBS_WEBSOCKET_OUTPUT_RESUMED")));
        assert_eq!(state.record_ms.map(|t| t.0), Some(frozen.0));
        assert!(apply_event(&mut state, &record("OBS_WEBSOCKET_OUTPUT_STOPPED")));
        assert_eq!(state.record_ms, None);
        apply_query(&mut state, &Query::Stream, &json!({"outputActive": true, "outputDuration": 90000}));
        assert_eq!(state.stream_ms.map(|t| t.0), Some(90000));
        apply_query(&mut state, &Query::Stream, &json!({"outputActive": false}));
        assert_eq!(state.stream_ms, None);
    }

    fn stream_event(active: bool, output_state: &str) -> Value {
        json!({"eventType": "StreamStateChanged",
               "eventData": {"outputActive": active, "outputState": output_state}})
    }

    #[test]
    fn stream_reconnecting_stays_live_and_keeps_timer() {
        let mut state = ObsState::default();
        assert!(apply_event(&mut state, &stream_event(true, "OBS_WEBSOCKET_OUTPUT_STARTED")));
        let timer = state.stream_ms;
        assert!(timer.is_some());
        assert!(!apply_event(&mut state, &stream_event(false, "OBS_WEBSOCKET_OUTPUT_RECONNECTING")));
        assert!(state.streaming);
        assert_eq!(state.stream_ms, timer);
    }

    #[test]
    fn stream_reconnected_after_reconnecting_keeps_timer() {
        let mut state = ObsState::default();
        apply_event(&mut state, &stream_event(true, "OBS_WEBSOCKET_OUTPUT_STARTED"));
        apply_event(&mut state, &stream_event(false, "OBS_WEBSOCKET_OUTPUT_RECONNECTING"));
        let timer = state.stream_ms;
        apply_event(&mut state, &stream_event(true, "OBS_WEBSOCKET_OUTPUT_RECONNECTED"));
        assert!(state.streaming);
        assert_eq!(state.stream_ms, timer);
    }

    #[test]
    fn stream_stopped_clears() {
        let mut state = ObsState::default();
        apply_event(&mut state, &stream_event(true, "OBS_WEBSOCKET_OUTPUT_STARTED"));
        assert!(apply_event(&mut state, &stream_event(false, "OBS_WEBSOCKET_OUTPUT_STOPPED")));
        assert!(!state.streaming);
        assert_eq!(state.stream_ms, None);
    }

    #[test]
    fn paused_recording_stays_on() {
        let record = |active: bool, output_state: &str| {
            json!({"eventType": "RecordStateChanged",
                   "eventData": {"outputActive": active, "outputState": output_state}})
        };
        let mut state = ObsState::default();
        assert!(apply_event(&mut state, &record(true, "OBS_WEBSOCKET_OUTPUT_STARTED")));
        // OBS reports outputActive false while paused, but ToggleRecord still stops it.
        assert!(apply_event(
            &mut state,
            &record(false, "OBS_WEBSOCKET_OUTPUT_PAUSED")
        ));
        assert!(state.recording);
        assert_eq!(state.record_paused, Some(true));
        assert!(apply_event(
            &mut state,
            &record(false, "OBS_WEBSOCKET_OUTPUT_RESUMED")
        ));
        assert!(state.recording);
        assert_eq!(state.record_paused, Some(false));
        assert!(apply_event(&mut state, &record(false, "OBS_WEBSOCKET_OUTPUT_STOPPED")));
        assert!(!state.recording);
    }

    #[test]
    fn removed_or_renamed_inputs_leave_the_mute_cache() {
        let mut state = ObsState {
            inputs_muted: BTreeMap::from([("Mic".into(), true), ("Desk".into(), true)]),
            ..ObsState::default()
        };
        let renamed = json!({"eventType": "InputNameChanged",
            "eventData": {"oldInputName": "Mic", "inputName": "Mic 2"}});
        assert!(apply_event(&mut state, &renamed));
        assert!(!apply_event(&mut state, &renamed));
        let removed = json!({"eventType": "InputRemoved", "eventData": {"inputName": "Desk"}});
        assert!(apply_event(&mut state, &removed));
        assert!(state.inputs_muted.is_empty());
    }

    #[test]
    fn request_error_reads_comment() {
        assert_eq!(
            request_error(
                &json!({"requestStatus": {"result": false, "code": 600, "comment": "No scene"}})
            ),
            Some("No scene".into())
        );
        assert_eq!(
            request_error(&json!({"requestStatus": {"result": false, "code": 600}})),
            Some("OBS error 600".into())
        );
        assert_eq!(
            request_error(&json!({"requestStatus": {"result": true}})),
            None
        );
    }

    #[test]
    fn backoff_doubles_to_max() {
        let mut backoff = Timing::REAL.backoff_min;
        for seconds in [4, 8, 16, 30, 30] {
            backoff = next_backoff(backoff, &Timing::REAL);
            assert_eq!(backoff, Duration::from_secs(seconds));
        }
    }

    #[test]
    fn settings_debug_hides_password() {
        let settings = ObsSettings {
            url: "ws://127.0.0.1:4455".into(),
            password: Some("hunter2".into()),
            inputs: Vec::new(),
            items: Vec::new(),
            filters: Vec::new(),
            volumes: Vec::new(),
        };
        let debug = format!("{settings:?}");
        assert!(debug.contains(r#"password: "***""#));
        assert!(!debug.contains("hunter2"));
    }

    #[tokio::test]
    async fn request_without_settings_is_not_connected() {
        let obs = spawn_with(Timing::FAST);
        assert_not_connected_promptly(&obs).await;
    }

    async fn assert_not_connected_promptly(obs: &ObsHandle) {
        assert_eq!(
            timeout(
                Duration::from_millis(100),
                obs.request(ObsCommand::ToggleRecord, None)
            )
            .await
            .expect("disconnected command took 100 ms or more"),
            Err(ObsError::NotConnected)
        );
    }

    mod socket {
        use super::*;

        fn settings(fake: &fake::FakeObs, password: Option<&str>, inputs: &[&str]) -> ObsSettings {
            ObsSettings {
                url: fake.url.clone(),
                password: password.map(str::to_owned),
                inputs: inputs.iter().map(|name| (*name).to_owned()).collect(),
                items: Vec::new(),
                filters: Vec::new(),
                volumes: Vec::new(),
            }
        }

        async fn wait_state(obs: &ObsHandle, predicate: impl Fn(Option<&ObsState>) -> bool) {
            let mut state = obs.subscribe();
            timeout(Duration::from_secs(2), async {
                loop {
                    if predicate(state.borrow_and_update().as_ref()) {
                        break;
                    }
                    state.changed().await.unwrap();
                }
            })
            .await
            .unwrap_or_else(|_| panic!("expected state within 2 s, got {:?}", obs.current()));
        }

        async fn connected() -> (fake::FakeObs, ObsHandle) {
            let fake = fake::start("127.0.0.1:0", None).await;
            let obs = spawn_with(Timing::FAST);
            obs.configure(Some(settings(&fake, None, &["Mic"])));
            wait_state(&obs, |state| {
                state.is_some_and(|s| s.inputs_muted.get("Mic") == Some(&true))
            })
            .await;
            (fake, obs)
        }

        #[tokio::test]
        async fn extended_actions_use_obs_requests_and_current_scene() {
            let (fake, obs) = connected().await;
            obs.request(ObsCommand::SetScene("Szene B".into()), None)
                .await
                .unwrap();
            for (command, request_type) in [
                (ObsCommand::ToggleReplay, "ToggleReplayBuffer"),
                (ObsCommand::SaveReplay, "SaveReplayBuffer"),
                (ObsCommand::ToggleVirtualCam, "ToggleVirtualCam"),
                (ObsCommand::ToggleStudio, "SetStudioModeEnabled"),
                (ObsCommand::Transition, "TriggerStudioModeTransition"),
                (ObsCommand::ToggleRecord, "ToggleRecord"),
                (ObsCommand::ToggleRecordPause, "ToggleRecordPause"),
                (ObsCommand::Screenshot, "SaveSourceScreenshot"),
                (ObsCommand::ToggleStudio, "SetStudioModeEnabled"),
            ] {
                assert_eq!(obs.request(command, None).await, Ok(ObsReply::Done));
                assert!(
                    fake.requests()
                        .iter()
                        .any(|r| r["requestType"] == request_type),
                    "{request_type}"
                );
            }
            let requests = fake.requests();
            let studio: Vec<_> = requests
                .iter()
                .filter(|r| r["requestType"] == "SetStudioModeEnabled")
                .map(|r| r["requestData"]["studioModeEnabled"].as_bool().unwrap())
                .collect();
            assert_eq!(studio, [true, false]);
            assert!(requests
                .iter()
                .any(|r| r["requestType"] == "GetRecordDirectory"));
            let data = &requests
                .iter()
                .find(|r| r["requestType"] == "SaveSourceScreenshot")
                .unwrap()["requestData"];
            assert_eq!(data["sourceName"], "Szene B");
            assert_eq!(data["imageFormat"], "png");
            let image = std::path::Path::new(data["imageFilePath"].as_str().unwrap());
            assert_eq!(image.parent(), Some(fake.record_directory().as_path()));
            let name = image.file_name().unwrap().to_str().unwrap();
            assert_eq!(
                name.chars()
                    .map(|c| if c.is_ascii_digit() { '0' } else { c })
                    .collect::<String>(),
                "Tapamori 0000-00-00 00-00-00.png"
            );
        }

        #[tokio::test]
        async fn extended_status_replies_events_and_disconnect() {
            let fake = fake::start("127.0.0.1:0", None).await;
            fake.set_status(true, true, true, true);
            let obs = spawn_with(Timing::FAST);
            obs.configure(Some(settings(&fake, None, &[])));
            wait_state(&obs, |s| {
                s.is_some_and(|s| {
                    s.replay == Some(true)
                        && s.virtualcam == Some(true)
                        && s.studio == Some(true)
                        && s.recording
                        && s.record_paused == Some(true)
                })
            })
            .await;
            for (event, data) in [
                ("ReplayBufferStateChanged", json!({"outputActive": false})),
                ("VirtualcamStateChanged", json!({"outputActive": false})),
                (
                    "StudioModeStateChanged",
                    json!({"studioModeEnabled": false}),
                ),
                (
                    "RecordStateChanged",
                    json!({"outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_RESUMED"}),
                ),
            ] {
                fake.event(event, data);
            }
            wait_state(&obs, |s| {
                s.is_some_and(|s| {
                    s.replay == Some(false)
                        && s.virtualcam == Some(false)
                        && s.studio == Some(false)
                        && s.recording
                        && s.record_paused == Some(false)
                })
            })
            .await;
            fake.event(
                "RecordStateChanged",
                json!({
                    "outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_PAUSED"
                }),
            );
            wait_state(&obs, |s| {
                s.is_some_and(|s| s.recording && s.record_paused == Some(true))
            })
            .await;
            fake.set_refuse(true);
            fake.drop_all();
            wait_state(&obs, |s| s.is_none()).await;
        }

        #[tokio::test]
        async fn inactive_actions_report_clear_errors_without_sending_requests() {
            let (fake, obs) = connected().await;
            for (command, request_type, message) in [
                (
                    ObsCommand::SaveReplay,
                    "SaveReplayBuffer",
                    "OBS replay buffer is inactive",
                ),
                (
                    ObsCommand::Transition,
                    "TriggerStudioModeTransition",
                    "OBS studio mode is off",
                ),
                (
                    ObsCommand::ToggleRecordPause,
                    "ToggleRecordPause",
                    "OBS is not recording",
                ),
            ] {
                assert_eq!(
                    obs.request(command, None).await,
                    Err(ObsError::Unavailable(message))
                );
                assert!(!fake
                    .requests()
                    .iter()
                    .any(|r| r["requestType"] == request_type));
            }
        }

        #[tokio::test]
        async fn connects_identifies_and_reads_initial_state() {
            let fake = fake::start("127.0.0.1:0", Some("secret")).await;
            let obs = spawn_with(Timing::FAST);
            obs.configure(Some(settings(&fake, Some("secret"), &["Mic", "Nope"])));
            let expected = ObsState {
                scene: Some("Szene A".into()),
                recording: false,
                streaming: false,
                replay: Some(false),
                virtualcam: Some(false),
                studio: Some(false),
                record_paused: Some(false),
                inputs_muted: BTreeMap::from([("Mic".into(), true)]),
                ..ObsState::default()
            };
            wait_state(&obs, |state| state == Some(&expected)).await;
            // A response to a later request confirms the fake processed all initial queries.
            assert!(matches!(
                obs.request(ObsCommand::SetScene("Gibt es nicht".into()), None)
                    .await,
                Err(ObsError::Unavailable(_))
            ));
            assert_eq!(obs.current(), Some(expected));
            let identifies = fake.identifies();
            assert_eq!(identifies.len(), 1);
            assert_eq!(identifies[0]["d"]["rpcVersion"], 1);
            assert_eq!(identifies[0]["d"]["eventSubscriptions"], 1261);
            assert_eq!(
                identifies[0]["d"]["authentication"],
                auth_string("secret", "salt", "challenge")
            );
            assert!(fake.requests().iter().any(|request| {
                request["requestType"] == "GetInputMute"
                    && request["requestData"]["inputName"] == "Nope"
            }));
        }

        #[tokio::test]
        async fn commands_map_to_requests_and_events_update_state() {
            let (_fake, obs) = connected().await;
            assert_eq!(
                obs.request(ObsCommand::SetScene("Szene B".into()), None).await,
                Ok(ObsReply::Done)
            );
            wait_state(&obs, |s| {
                s.and_then(|s| s.scene.as_deref()) == Some("Szene B")
            })
            .await;
            assert_eq!(
                obs.request(ObsCommand::ToggleRecord, None).await,
                Ok(ObsReply::Done)
            );
            wait_state(&obs, |s| s.is_some_and(|s| s.recording)).await;
            assert_eq!(
                obs.request(ObsCommand::ToggleStream, None).await,
                Ok(ObsReply::Done)
            );
            wait_state(&obs, |s| s.is_some_and(|s| s.streaming)).await;
            assert_eq!(
                obs.request(ObsCommand::ToggleMute("Mic".into()), None).await,
                Ok(ObsReply::Done)
            );
            wait_state(&obs, |s| {
                s.and_then(|s| s.inputs_muted.get("Mic")) == Some(&false)
            })
            .await;
        }

        #[tokio::test]
        async fn obs_error_comment_is_returned() {
            let (_fake, obs) = connected().await;
            let result = obs
                .request(ObsCommand::SetScene("Gibt es nicht".into()), None)
                .await;
            // Code 600 never echoes the name OBS put in its comment.
            assert_eq!(result, Err(ObsError::Unavailable("OBS has no scene or source with that name")));
        }

        #[tokio::test]
        async fn obs_error_codes_map_to_fixed_messages() {
            let (fake, obs) = connected().await;
            for (command, request, code, expected) in [
                (ObsCommand::ToggleVirtualCam, "ToggleVirtualCam", 504, ObsError::Unavailable("OBS virtual camera is not available")),
                // Real OBS 33 answers 604 when the output does not exist.
                (ObsCommand::ToggleVirtualCam, "ToggleVirtualCam", 604, ObsError::Unavailable("OBS virtual camera is not available")),
                (ObsCommand::ToggleReplay, "ToggleReplayBuffer", 604, ObsError::Unavailable("Turn on the replay buffer in OBS settings")),
                (ObsCommand::ToggleReplay, "ToggleReplayBuffer", 504, ObsError::Unavailable("Turn on the replay buffer in OBS settings")),
                (ObsCommand::SaveReplay, "SaveReplayBuffer", 504, ObsError::Unavailable("Turn on the replay buffer in OBS settings")),
                (ObsCommand::ToggleStream, "ToggleStream", 504, ObsError::Failed("secret scene".into())),
                (ObsCommand::ToggleStream, "ToggleStream", 500, ObsError::Failed("secret scene".into())),
                (ObsCommand::SetScene("Szene A".into()), "SetCurrentProgramScene", 600, ObsError::Unavailable("OBS has no scene or source with that name")),
            ] {
                // SaveReplay reads the replay state first, so keep it on.
                fake.set_status(true, false, false, false);
                fake.fail_next(request, code, "secret scene");
                assert_eq!(obs.request(command, None).await, Err(expected), "{request} {code}");
            }
        }

        #[tokio::test]
        async fn obs_error_comment_never_echoes_auth_values() {
            let fake = fake::start("127.0.0.1:0", Some("secret")).await;
            let obs = spawn_with(Timing::FAST);
            obs.configure(Some(settings(&fake, Some("secret"), &[])));
            wait_state(&obs, |s| s.is_some()).await;
            let echo = format!("x {} y", auth_string("secret", "salt", "challenge"));
            for scene in ["a secret b", "salt", "challenge", echo.as_str()] {
                fake.fail_next("SetCurrentProgramScene", 500, scene);
                let result = obs.request(ObsCommand::SetScene("Szene A".into()), None).await;
                assert_eq!(result, Err(ObsError::Failed("***".into())), "{scene}");
            }
        }

        #[tokio::test]
        async fn input_lifecycle_refreshes_mute_state() {
            let (fake, obs) = connected().await;
            fake.set_input("Mic", None);
            fake.set_input("Mic 2", Some(true));
            fake.event("InputNameChanged", json!({"oldInputName": "Mic", "inputName": "Mic 2"}));
            wait_state(&obs, |s| s.is_some_and(|s| !s.inputs_muted.contains_key("Mic"))).await;

            fake.set_input("Mic", Some(false));
            fake.event("InputCreated", json!({"inputName": "Mic"}));
            wait_state(&obs, |s| s.is_some_and(|s| s.inputs_muted.get("Mic") == Some(&false))).await;

            fake.set_input("Mic", None);
            fake.event("InputRemoved", json!({"inputName": "Mic"}));
            wait_state(&obs, |s| s.is_some_and(|s| !s.inputs_muted.contains_key("Mic"))).await;

            // A muted source renamed onto the configured name lights it again.
            fake.set_input("Mic 2", None);
            fake.set_input("Mic", Some(true));
            fake.event("InputNameChanged", json!({"oldInputName": "Mic 2", "inputName": "Mic"}));
            wait_state(&obs, |s| s.is_some_and(|s| s.inputs_muted.get("Mic") == Some(&true))).await;
            // Names nobody configured are never queried.
            assert!(!fake.requests().iter().any(|r| r["requestData"]["inputName"] == "Mic 2"));
        }

        #[tokio::test]
        async fn mute_reply_older_than_an_input_event_is_ignored() {
            let (fake, obs) = connected().await;
            let mute_queries = || {
                let requests = fake.requests();
                requests.iter().filter(|r| r["requestType"] == "GetInputMute").count()
            };
            fake.hold_mute_replies(true);
            fake.event("InputCreated", json!({"inputName": "Mic"}));
            timeout(Duration::from_secs(2), async {
                while mute_queries() < 2 {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("no second GetInputMute for Mic");
            // OBS read Mic as muted, then removed it before the reply went out.
            fake.set_input("Mic", None);
            fake.event("InputRemoved", json!({"inputName": "Mic"}));
            wait_state(&obs, |s| s.is_some_and(|s| !s.inputs_muted.contains_key("Mic"))).await;
            // A later reply proves the held one was handled.
            assert_eq!(
                obs.request(ObsCommand::SetScene("Szene B".into()), None)
                    .await,
                Ok(ObsReply::Done)
            );
            assert_eq!(obs.current().unwrap().inputs_muted.get("Mic"), None);
        }

        /// Requests of these types, as `(type, data)`, in the order the fake received them.
        fn requests_of(fake: &fake::FakeObs, kinds: &[&str]) -> Vec<(String, Value)> {
            fake.requests()
                .iter()
                .filter(|r| kinds.contains(&r["requestType"].as_str().unwrap_or_default()))
                .map(|r| (r["requestType"].as_str().unwrap().to_owned(), r["requestData"].clone()))
                .collect()
        }

        #[test]
        fn record_requery_only_when_the_recording_was_unknown() {
            let event = |state: &str| json!({"eventType": "RecordStateChanged", "eventData": {"outputState": state}});
            let (paused, resumed, started) = (
                event("OBS_WEBSOCKET_OUTPUT_PAUSED"),
                event("OBS_WEBSOCKET_OUTPUT_RESUMED"),
                event("OBS_WEBSOCKET_OUTPUT_STARTED"),
            );
            assert!(record_requery(false, &paused) && record_requery(false, &resumed));
            assert!(!record_requery(true, &paused) && !record_requery(true, &resumed));
            assert!(!record_requery(false, &started));
        }

        #[tokio::test]
        async fn early_pause_reads_the_record_status_again() {
            let (fake, obs) = connected().await;
            fake.set_record(true, true, 600_000);
            fake.event("RecordStateChanged", json!({"outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_PAUSED"}));
            wait_state(&obs, |s| {
                s.is_some_and(|s| s.record_ms.is_some_and(|(ms, _)| ms >= 600_000) && s.record_paused == Some(true))
            })
            .await;
            assert_eq!(requests_of(&fake, &["GetRecordStatus"]).len(), 2);
        }

        #[tokio::test]
        async fn pause_and_resume_before_the_record_reply_read_the_status_again() {
            let (fake, obs) = connected().await;
            fake.set_record(true, false, 600_000);
            fake.hold_next("GetRecordStatus");
            fake.event("RecordStateChanged", json!({"outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_PAUSED"}));
            timeout(Duration::from_secs(2), async {
                while requests_of(&fake, &["GetRecordStatus"]).len() < 2 {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("no second GetRecordStatus");
            // RESUMED reaches Tapamori before the held reply to the pause's query.
            fake.event("RecordStateChanged", json!({"outputActive": true, "outputState": "OBS_WEBSOCKET_OUTPUT_RESUMED"}));
            wait_state(&obs, |s| {
                s.is_some_and(|s| s.record_ms.is_some_and(|(ms, _)| ms >= 600_000) && s.record_paused == Some(false))
            })
            .await;
            assert_eq!(requests_of(&fake, &["GetRecordStatus"]).len(), 3);
        }

        #[tokio::test]
        async fn active_scene_rename_keeps_the_scene() {
            let (fake, obs) = connected().await;
            fake.event("SceneNameChanged", json!({"oldSceneName": "Other", "sceneName": "X"}));
            fake.event("SceneNameChanged", json!({"oldSceneName": "Szene A", "sceneName": "Play"}));
            wait_state(&obs, |s| s.is_some_and(|s| s.scene.as_deref() == Some("Play"))).await;
        }

        #[tokio::test]
        async fn pause_while_recording_known_sends_no_query() {
            let fake = fake::start("127.0.0.1:0", None).await;
            fake.set_record(true, false, 1_000);
            let obs = spawn_with(Timing::FAST);
            obs.configure(Some(settings(&fake, None, &["Mic"])));
            wait_state(&obs, |s| s.is_some_and(|s| s.recording && s.inputs_muted.contains_key("Mic"))).await;
            fake.event("RecordStateChanged", json!({"outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_PAUSED"}));
            wait_state(&obs, |s| s.is_some_and(|s| s.record_paused == Some(true))).await;
            assert_eq!(requests_of(&fake, &["GetRecordStatus"]).len(), 1);
        }

        #[tokio::test]
        async fn toggle_source_sends_get_id_get_enabled_then_set_opposite() {
            let (fake, obs) = connected().await;
            fake.set_item("Game", "Cam", Some(true));
            let command = ObsCommand::ToggleSource { scene: "Game".into(), source: "Cam".into() };
            assert_eq!(obs.request(command, None).await, Ok(ObsReply::Done));
            assert_eq!(
                requests_of(&fake, &["GetSceneItemId", "GetSceneItemEnabled", "SetSceneItemEnabled"]),
                [
                    ("GetSceneItemId".to_owned(), json!({"sceneName": "Game", "sourceName": "Cam"})),
                    ("GetSceneItemEnabled".to_owned(), json!({"sceneName": "Game", "sceneItemId": 7})),
                    ("SetSceneItemEnabled".to_owned(), json!({"sceneName": "Game", "sceneItemId": 7, "sceneItemEnabled": false})),
                ]
            );
            let missing = ObsCommand::ToggleSource { scene: "Game".into(), source: "Nope".into() };
            assert_eq!(
                obs.request(missing, None).await,
                Err(ObsError::Unavailable("OBS has no scene or source with that name"))
            );
        }

        #[tokio::test]
        async fn toggle_filter_sends_get_then_set_opposite() {
            let (fake, obs) = connected().await;
            fake.set_filter("Cam", "Blur", Some(false));
            let command = ObsCommand::ToggleFilter { source: "Cam".into(), filter: "Blur".into() };
            assert_eq!(obs.request(command, None).await, Ok(ObsReply::Done));
            assert_eq!(
                requests_of(&fake, &["GetSourceFilter", "SetSourceFilterEnabled"]),
                [
                    ("GetSourceFilter".to_owned(), json!({"sourceName": "Cam", "filterName": "Blur"})),
                    ("SetSourceFilterEnabled".to_owned(), json!({"sourceName": "Cam", "filterName": "Blur", "filterEnabled": true})),
                ]
            );
        }

        #[tokio::test]
        async fn lists_items_sources_and_filters() {
            let (fake, obs) = connected().await;
            fake.set_item("Game", "Cam", Some(true));
            fake.set_item("Game", "Logo", Some(false));
            fake.set_item("Other", "Hidden", Some(true));
            fake.set_filter("Cam", "Blur", Some(true));
            let names = |reply: Result<ObsReply, ObsError>| match reply {
                Ok(ObsReply::Names(names)) => names,
                other => panic!("{other:?}"),
            };
            assert_eq!(names(obs.request(ObsCommand::ListItems { scene: "Game".into() }, None).await), ["Cam", "Logo"]);
            assert_eq!(names(obs.request(ObsCommand::ListFilters { source: "Cam".into() }, None).await), ["Blur"]);
            // Every input (audio or not) and every scene, sorted.
            assert_eq!(names(obs.request(ObsCommand::ListSources, None).await), ["Camera", "Mic", "Szene A", "Szene B"]);
        }

        #[tokio::test]
        async fn item_and_filter_state_from_query_and_events() {
            let fake = fake::start("127.0.0.1:0", None).await;
            fake.set_item("Game", "Cam", Some(true));
            fake.set_filter("Cam", "Blur", Some(false));
            let obs = spawn_with(Timing::FAST);
            let mut configured = settings(&fake, None, &[]);
            configured.items = vec![("Game".into(), "Cam".into())];
            configured.filters = vec![("Cam".into(), "Blur".into())];
            obs.configure(Some(configured));
            let item = || ("Game".to_owned(), "Cam".to_owned());
            let filter = || ("Cam".to_owned(), "Blur".to_owned());
            wait_state(&obs, |s| {
                s.is_some_and(|s| s.items.get(&item()) == Some(&true) && s.filters.get(&filter()) == Some(&false))
            })
            .await;
            fake.event("SceneItemEnableStateChanged", json!({"sceneName": "Game", "sceneItemId": 7, "sceneItemEnabled": false}));
            fake.event("SourceFilterEnableStateChanged", json!({"sourceName": "Cam", "filterName": "Blur", "filterEnabled": true}));
            wait_state(&obs, |s| {
                s.is_some_and(|s| s.items.get(&item()) == Some(&false) && s.filters.get(&filter()) == Some(&true))
            })
            .await;
            // Another scene's item with the same id, or an unconfigured filter, is not kept.
            fake.event("SceneItemEnableStateChanged", json!({"sceneName": "Other", "sceneItemId": 7, "sceneItemEnabled": true}));
            fake.event("SourceFilterEnableStateChanged", json!({"sourceName": "Cam", "filterName": "Other", "filterEnabled": true}));
            // A later event proves the earlier ones were handled.
            fake.event("SceneItemEnableStateChanged", json!({"sceneName": "Game", "sceneItemId": 7, "sceneItemEnabled": true}));
            wait_state(&obs, |s| s.is_some_and(|s| s.items.get(&item()) == Some(&true))).await;
            let state = obs.current().unwrap();
            assert_eq!((state.items.len(), state.filters.len()), (1, 1));
        }

        #[tokio::test]
        async fn item_removed_event_requeries_and_clears_state() {
            let fake = fake::start("127.0.0.1:0", None).await;
            fake.set_item("Game", "Cam", Some(true));
            let obs = spawn_with(Timing::FAST);
            let mut configured = settings(&fake, None, &[]);
            configured.items = vec![("Game".into(), "Cam".into())];
            obs.configure(Some(configured));
            let item = || ("Game".to_owned(), "Cam".to_owned());
            wait_state(&obs, |s| s.is_some_and(|s| s.items.get(&item()) == Some(&true))).await;
            let id_queries = || requests_of(&fake, &["GetSceneItemId"]).len();
            assert_eq!(id_queries(), 1);
            fake.set_item("Game", "Cam", None);
            fake.event("SceneItemRemoved", json!({"sceneName": "Game", "sceneItemId": 7, "sourceName": "Cam"}));
            wait_state(&obs, |s| s.is_some_and(|s| s.items.is_empty())).await;
            assert_eq!(id_queries(), 2);
            // Another scene is no concern of the configured pair.
            fake.event("SceneItemRemoved", json!({"sceneName": "Other", "sceneItemId": 1, "sourceName": "X"}));
            fake.set_item("Game", "Cam", Some(false));
            fake.event("SceneItemCreated", json!({"sceneName": "Game", "sceneItemId": 7, "sourceName": "Cam"}));
            wait_state(&obs, |s| s.is_some_and(|s| s.items.get(&item()) == Some(&false))).await;
            assert_eq!(id_queries(), 3);
        }

        #[tokio::test]
        async fn volume_state_from_query_set_and_events() {
            let fake = fake::start("127.0.0.1:0", None).await;
            fake.set_volume("Mic", Some(-12.0));
            fake.set_volume("Other", Some(-3.0));
            let obs = spawn_with(Timing::FAST);
            let mut configured = settings(&fake, None, &[]);
            configured.volumes = vec!["Mic".into()];
            obs.configure(Some(configured));
            wait_state(&obs, |s| s.is_some_and(|s| s.volumes.get("Mic") == Some(&-12.0))).await;
            let set = ObsCommand::SetVolume { input: "Mic".into(), db: -20.0 };
            assert_eq!(obs.request(set, None).await, Ok(ObsReply::Done));
            wait_state(&obs, |s| s.is_some_and(|s| s.volumes.get("Mic") == Some(&-20.0))).await;
            // Only the configured input is kept.
            fake.event("InputVolumeChanged", json!({"inputName": "Other", "inputVolumeDb": -1.0, "inputVolumeMul": 0.9}));
            fake.event("InputVolumeChanged", json!({"inputName": "Mic", "inputVolumeDb": -5.0, "inputVolumeMul": 0.5}));
            wait_state(&obs, |s| s.is_some_and(|s| s.volumes.get("Mic") == Some(&-5.0))).await;
            assert_eq!(obs.current().unwrap().volumes.len(), 1);
        }

        #[tokio::test]
        async fn filter_removed_event_requeries_and_clears_state() {
            let fake = fake::start("127.0.0.1:0", None).await;
            fake.set_filter("Cam", "Blur", Some(true));
            let obs = spawn_with(Timing::FAST);
            let mut configured = settings(&fake, None, &[]);
            configured.filters = vec![("Cam".into(), "Blur".into())];
            obs.configure(Some(configured));
            wait_state(&obs, |s| s.is_some_and(|s| s.filters.len() == 1)).await;
            fake.set_filter("Cam", "Blur", None);
            fake.event("SourceFilterRemoved", json!({"sourceName": "Cam", "filterName": "Blur"}));
            wait_state(&obs, |s| s.is_some_and(|s| s.filters.is_empty())).await;
        }

        #[tokio::test]
        async fn rename_events_are_published() {
            let (fake, obs) = connected().await;
            let mut renames = obs.renames();
            // An event that lacks a field yields nothing.
            fake.event("SceneNameChanged", json!({"sceneName": "B"}));
            fake.event("SceneNameChanged", json!({"oldSceneName": "A", "sceneName": "B"}));
            fake.event("InputNameChanged", json!({"oldInputName": "Mic", "inputName": "Mic 2"}));
            fake.event("SourceFilterNameChanged", json!({"sourceName": "Mic 2", "oldFilterName": "G", "filterName": "H"}));
            let mut got = Vec::new();
            for _ in 0..3 {
                let (url, rename) = time::timeout(Duration::from_secs(2), renames.recv()).await.unwrap().unwrap();
                assert_eq!(url, fake.url);
                got.push(rename);
            }
            assert_eq!(
                got,
                [
                    ObsRename::Scene { old: "A".into(), new: "B".into() },
                    ObsRename::Input { old: "Mic".into(), new: "Mic 2".into() },
                    ObsRename::Filter { source: "Mic 2".into(), old: "G".into(), new: "H".into() },
                ]
            );
        }

        #[tokio::test]
        async fn request_while_disconnected_answers_at_once() {
            let (fake, obs) = connected().await;
            fake.set_refuse(true);
            fake.drop_all();
            wait_state(&obs, |s| s.is_none()).await;
            assert_not_connected_promptly(&obs).await;
        }

        #[tokio::test]
        async fn drop_between_the_steps_of_a_command_fails_it_and_keeps_no_new_value() {
            let (fake, obs) = connected().await;
            fake.set_status(true, false, false, false);
            for (command, second_step) in [
                (ObsCommand::SaveReplay, "SaveReplayBuffer"),
                (ObsCommand::ToggleStudio, "SetStudioModeEnabled"),
            ] {
                fake.drop_on(second_step);
                let result = obs.request(command, None).await;
                assert!(
                    matches!(result, Err(ObsError::NotConnected | ObsError::Timeout)),
                    "{second_step}: {result:?}"
                );
                wait_state(&obs, |s| s.is_none()).await;
                // The re-read state is OBS's, never the toggled value.
                wait_state(&obs, |s| s.is_some_and(|s| s.studio == Some(false) && s.replay == Some(true))).await;
            }
        }

        #[tokio::test]
        async fn reconnect_does_not_keep_the_old_sessions_output_state() {
            let (fake, obs) = connected().await;
            fake.event("ReplayBufferStateChanged", json!({"outputActive": true}));
            fake.event("VirtualcamStateChanged", json!({"outputActive": true}));
            fake.event("StudioModeStateChanged", json!({"studioModeEnabled": true}));
            fake.event("RecordStateChanged", json!({"outputActive": true, "outputState": "OBS_WEBSOCKET_OUTPUT_PAUSED"}));
            wait_state(&obs, |s| {
                s.is_some_and(|s| s.replay == Some(true) && s.virtualcam == Some(true) && s.studio == Some(true) && s.record_paused == Some(true))
            })
            .await;
            // OBS now says all off.
            fake.set_status(false, false, false, false);
            fake.drop_all();
            wait_state(&obs, |s| s.is_none()).await;
            // Every state seen after the reconnect is unread (None) or re-read (false), never the old true.
            wait_state(&obs, |s| {
                s.is_some_and(|s| {
                    assert_ne!(s.replay, Some(true));
                    assert_ne!(s.virtualcam, Some(true));
                    assert_ne!(s.studio, Some(true));
                    assert_ne!(s.record_paused, Some(true));
                    s.replay == Some(false) && s.virtualcam == Some(false) && s.studio == Some(false) && s.record_paused == Some(false)
                })
            })
            .await;
        }

        #[tokio::test]
        async fn reconnects_after_drop() {
            let (fake, obs) = connected().await;
            fake.drop_all();
            wait_state(&obs, |s| s.is_none()).await;
            wait_state(&obs, |s| s.is_some()).await;
            assert_eq!(fake.connections(), 2);
        }

        #[tokio::test]
        async fn wrong_password_waits_auth_retry() {
            let fake = fake::start("127.0.0.1:0", Some("secret")).await;
            let obs = spawn_with(Timing::FAST);
            obs.configure(Some(settings(&fake, Some("nope"), &[])));
            sleep(Duration::from_millis(600)).await;
            assert_eq!(obs.current(), None);
            assert_eq!(fake.connections(), 1);
        }

        #[tokio::test]
        async fn settings_change_reconnects_with_new_inputs() {
            let (fake, obs) = connected().await;
            let new_settings = settings(&fake, None, &["Mic", "Desk"]);
            obs.configure(Some(new_settings.clone()));
            wait_state(&obs, |s| {
                s.is_some_and(|s| s.inputs_muted.contains_key("Mic")) && fake.connections() == 2
            })
            .await;
            timeout(Duration::from_secs(2), async {
                while !fake.requests().iter().any(|request| {
                    request["requestType"] == "GetInputMute"
                        && request["requestData"]["inputName"] == "Desk"
                }) {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("no GetInputMute request for Desk");
            obs.configure(Some(new_settings));
            sleep(Duration::from_millis(500)).await;
            assert_eq!(fake.connections(), 2);
        }

        #[tokio::test]
        async fn approved_command_never_reaches_new_settings() {
            let (old, obs) = connected().await;
            let approved = obs.settings().expect("settings");
            // The settings change after the caller approved them but before the worker takes the command.
            let new = fake::start("127.0.0.1:0", None).await;
            obs.configure(Some(settings(&new, None, &["Mic"])));
            assert_eq!(obs.request(ObsCommand::ToggleRecord, Some(&approved)).await, Err(ObsError::Changed));
            wait_state(&obs, |s| s.is_some_and(|s| s.inputs_muted.contains_key("Mic")) && new.connections() == 1).await;
            assert_eq!(obs.request(ObsCommand::ToggleRecord, Some(&approved)).await, Err(ObsError::Changed));
            for fake in [&old, &new] {
                assert!(fake.requests().iter().all(|r| r["requestType"] != "ToggleRecord"), "{:?}", fake.requests());
            }
            let current = obs.settings().expect("settings");
            assert_eq!(
                obs.request(ObsCommand::ToggleRecord, Some(&current)).await,
                Ok(ObsReply::Done)
            );
        }

        #[tokio::test]
        async fn approved_command_survives_an_input_change() {
            let (fake, obs) = connected().await;
            let approved = obs.settings().expect("settings");
            obs.configure(Some(settings(&fake, None, &["Mic", "Desk"])));
            wait_state(&obs, |s| s.is_some_and(|s| s.inputs_muted.contains_key("Mic")) && fake.connections() == 2).await;
            assert_eq!(obs.request(ObsCommand::ToggleRecord, Some(&approved)).await, Ok(ObsReply::Done));
        }

        #[tokio::test]
        async fn configure_none_disconnects() {
            let (fake, obs) = connected().await;
            obs.configure(None);
            wait_state(&obs, |s| s.is_none()).await;
            let connections = fake.connections();
            sleep(Duration::from_millis(500)).await;
            assert_eq!(fake.connections(), connections);
        }

        #[tokio::test]
        async fn no_answer_times_out() {
            let (fake, obs) = connected().await;
            fake.set_silent(true);
            let started = Instant::now();
            assert_eq!(
                obs.request(ObsCommand::ToggleStream, None).await,
                Err(ObsError::Timeout)
            );
            assert!(
                (Duration::from_millis(250)..=Duration::from_secs(1)).contains(&started.elapsed())
            );
        }

        #[tokio::test]
        async fn silent_server_goes_offline() {
            let (fake, obs) = connected().await;
            fake.set_silent(true);
            timeout(Duration::from_secs(1), wait_state(&obs, |s| s.is_none()))
                .await
                .expect("silent server stayed online for more than 1 s");
        }
    }
}
