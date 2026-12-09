// Tapamori touch UI. Plain ES2018 for iPadOS 13+ Safari (first with Pointer Events); no innerHTML with config data.
'use strict';

var TOKEN_KEY = 'tapamori.token';
var RELOAD_KEY = 'tapamori.reloadedFor'; // sessionStorage: the PC version this tab last reloaded for
var ROTATE_KEY = 'tapamori.rotate';
var REPEAT_MS = 150;
var RECONNECT_MS = 3000;
var HEARTBEAT_MS = 5000; // a stopped PC shows as offline without waiting for a tap
var FETCH_MS = 4000;     // deadline for every request
var MACRO_MS = 25000;    // deadline for a macro key: the PC may run it up to 20 s
var MEDIA_MS = 7000;     // deadline for a media key: the PC answers within its own 5 s
var MIN_KEY_W = 44; // Apple's minimum touch target, in CSS px (= pt)
var KEY_ASPECT = 1.15; // max key height / width, so a few buttons don't stretch into slabs
var LIVE_MIN_MS = 1000, LIVE_MAX_MS = 10000; // live socket reconnect backoff
var SLIDE_MS = 100;  // slider: at most one value per this while dragging
var STEP = 5;        // slider: arrow key and quieter / louder button step
var HOLD_RESEND_MS = 1000; // a hold key resends "down" this often (the PC lets go after 3 s without one)
var HOLD_DELAY_MS = 400; // quieter / louder held: the first repeat after this, then every REPEAT_MS
var SL_BUTTONS_W = 240; // narrowest volume key that keeps its quieter / louder buttons and a usable line
var MX_W = 320;         // mixer: its rows are laid out at least this wide and scaled down onto a narrower card
var MX_BUTTONS_W = 420; // mixer: narrowest row width (at scale 1) that keeps the quieter / louder buttons
var PL_TITLE_W = 176;   // Compact on one row: the title's least width beside the controls (with its margin); five controls' widths are in plShape (app.css .pl-btn)
var OPTIMISTIC_MS = 1000; // slider: a set value nobody confirmed gives way to the live one after this
var DRAG_PX = 8;     // slider: movement that makes a touch a drag (horizontal) or a scroll (vertical)
var PAGE_KEY = 'tapamori.page'; // the page shown last on this device, by name
var THEME_KEY = 'tapamori.theme'; // the deck's last design, so pairing shows in it too
var THEMES = ['default', 'matte', 'neon', 'transit', 'draft', 'block'];
var MODE_KEY = 'tapamori.mode'; // the deck's last mode, likewise
var SVG_NS = 'http://www.w3.org/2000/svg';
var SWIPE_PX = 60;   // horizontal travel that flips the page

var $ = function (id) { return document.getElementById(id); };
var bar = $('bar'), deck = $('deck'), grid = $('grid'), empty = $('empty');
var pagesNav = $('pages'), emptyPage = $('empty-page');
var pairForm = $('pair'), codeInput = $('code'), pairMsg = $('pair-msg'), pairGo = $('pair-go'), pairNote = $('pair-note');
var offline = $('offline'), toastEl = $('toast');

// Storage can be blocked (Safari settings); the token then lives only as long as this page.
function remember(fn) {
  try { return fn(localStorage); } catch (e) { pairNote.hidden = false; return null; }
}

// Unknown or missing (an older PC) is matte; returns the value set.
function setTheme(t) {
  t = THEMES.indexOf(t) >= 0 ? t : 'default';
  document.documentElement.dataset.theme = t;
  paintBar();
  return t;
}
// dark or light is fixed; anything else (system, missing) leaves data-mode off and the CSS follows the iPad's setting.
function setMode(m) {
  m = m === 'dark' || m === 'light' ? m : 'system';
  if (m === 'system') document.documentElement.removeAttribute('data-mode'); else document.documentElement.setAttribute('data-mode', m);
  paintBar();
  return m;
}
// The status bar takes the design's field color, in the mode it shows now.
function paintBar() {
  var meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute('content', getComputedStyle(document.documentElement).getPropertyValue('--bg').trim());
}
// Before anything is drawn; not remember(): blocked storage only costs the remembered design.
try { setTheme(localStorage.getItem(THEME_KEY)); setMode(localStorage.getItem(MODE_KEY)); } catch (e) { setTheme(null); setMode(null); }
// addListener: iPadOS 13 has no addEventListener on a MediaQueryList.
if (window.matchMedia) matchMedia('(prefers-color-scheme: light)').addListener(paintBar);

// The setup page hands this device's token over in the fragment (#t=), so the secure address needs no new pairing.
// It is taken only when none is stored, and the fragment never stays in the address bar or the history.
var handedToken = SecureCore.tokenFromHash(location.hash);
if (location.hash && history.replaceState) history.replaceState(null, '', location.pathname + location.search);
// A handed-over token crossed the network in clear, so it is replaced on the first deck load over https (rotateToken).
var rotateFlag = null; // '1' while that replacement is due; kept under ROTATE_KEY so a failed one is retried
var token = remember(function (s) {
  var t = s.getItem(TOKEN_KEY);
  if (!t && handedToken) { s.setItem(TOKEN_KEY, handedToken); s.setItem(ROTATE_KEY, '1'); t = handedToken; }
  rotateFlag = s.getItem(ROTATE_KEY);
  return t;
});
if (!token && handedToken) { token = handedToken; rotateFlag = '1'; } // blocked storage: for this page only
var rev = '';         // revision of the rendered deck, sent with every press
var beating = false;  // a heartbeat request is pending
var session = 0;      // bumped on every token change; replies to an older session are ignored
var gesture = null;   // the one tracked pointer, owned until its up/cancel: { pointerId, pointerType, btn, b, live, timer }
var inflight = 0;     // presses queued or on the wire; while > 0 repeat ticks are skipped (taps still queue)
var pressQueue = Promise.resolve(); // taps run one after another, in tap order
var pressGen = 0;     // bumped when queued taps must not run any more (offline, timeout)
var deckReq = 0, deckSeen = 0; // deck request ids: last started, newest valid reply accepted
var PC_BUILD = null; // the version this code came with: the PC appends `PC_BUILD = '<version>'` when it serves this file
var pollTimer = 0;    // the one offline reconnect poll; non-zero while scheduled or in flight
var loaded = false;   // a deck has been drawn at least once
var buttonCount = 0, columns = 5, placed = []; // placed: the page's cells from the PC, in button order
var free = false;     // the page has a key with its own row and col: all its columns show, empty ones too
var live = null;      // the current live socket; events from any other (older) socket are ignored
var liveTimer = 0, liveDelay = LIVE_MIN_MS;
var liveState = null; // { volume, muted, playing } from the open socket; null = neutral
var liveRev = null;   // the deck rev the open socket last advertised; null = none
var drag = null;      // the one slider gesture: { sl, pointerId, x0, y0, axis: null|'x'|'y', sid, rev, target, halt: null|'stop'|'deck' }
// The one slider sender. Two targets: the PC volume (volume keys) and the playing app's (player bars). Per target the
// newest value wins; a value waiting for the other target still goes out.
var out = { want: [], cur: null, last: 0, timer: 0, expire: 0 }; // want: [{ g, v }] waiting, one per target; cur: the gesture on the wire
var lastDown = 0, toastTimer = 0;
var pages = [], current = 0; // the deck's pages and the index of the one shown
var returnPage = null, autoPage = null; // page names: where a profile switch came from / which page it chose
var livePending = null; // a live page this deck does not have yet (another client edited it); applied when a deck with it arrives
var livePage;         // last live `page` of this socket; undefined until its first message
var swipe = null;     // the one swipe candidate: { pointerId, x0, y0 }
var imageWait = {};  // key image path -> { ms, until }: backoff after a failed fetch, cleared by a success
var INTEGRATION_KINDS = ['obs_scene', 'obs_record', 'obs_stream', 'obs_mute', 'obs_source', 'obs_filter', 'obs_replay', 'obs_virtualcam', 'obs_studio', 'obs_record_pause'];
// The newer OBS toggles and their live flag; a flag may be null while OBS has not said, or missing from an older PC.
var OBS_FLAGS = { obs_replay: 'replay', obs_virtualcam: 'virtualcam', obs_studio: 'studio', obs_record_pause: 'record_paused' };
var images = {};      // key image path (name?v=version) -> { src: blob URL | null, p: Promise }

function show(view) {
  deck.hidden = view !== 'deck';
  pairForm.hidden = view !== 'pair';
  pagesNav.hidden = view !== 'deck' || pages.length < 2;
  deck.classList.toggle('has-pages', !pagesNav.hidden); // the page strip below takes the bottom safe area
  if (view === 'pair') { bar.hidden = true; codeInput.focus(); }
  keepAwake(view === 'deck');
}

function deviceKind() {
  var ua = navigator.userAgent;
  if (/iPad/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) return 'ipad';
  if (/iPhone|iPod/.test(ua)) return 'iphone';
  if (/Android/.test(ua)) return 'android';
  return 'desktop';
}

function isStandalone() {
  return matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
}

// Keeps the screen on while the deck is shown: Screen Wake Lock where there is one, else a muted looping video.
var wake = null, wakeAsking = false, wakeVideo = null, wakeWanted = false, wakePlayed = false, wakeFailed = false;
// `gesture` marks the call made from a deck gesture; the video never starts before one has played.
function keepAwake(on, gesture) {
  if (pcLocked()) on = false; // the one rule for every caller: a locked PC lets the iPad sleep
  wakeWanted = on;
  if (navigator.wakeLock && !wakeFailed) {
    if (!on) {
      var l = wake;
      wake = null;
      if (l) l.release().catch(function () {});
    } else if (!wake && !wakeAsking) {
      wakeAsking = true;
      navigator.wakeLock.request('screen').then(function (l) {
        wakeAsking = false;
        if (!wakeWanted) { l.release().catch(function () {}); return; } // left the deck while asking
        wake = l;
        // the system drops it (e.g. tab hidden): the next keepAwake(true) asks again
        l.addEventListener('release', function () { if (wake === l) wake = null; });
      }, function () { wakeAsking = false; wakeFailed = true; }); // the video takes over from the next call
    }
    return;
  }
  if (!wakeVideo) {
    if (!on) return;
    var v = wakeVideo = document.createElement('video');
    v.className = 'keepawake';
    v.muted = true;
    v.setAttribute('muted', '');
    v.setAttribute('playsinline', '');
    v.loop = true;
    v.preload = 'none';
    v.setAttribute('aria-hidden', 'true');
    v.tabIndex = -1;
    v.src = '/keepawake.mp4';
    document.body.appendChild(v);
  }
  if (on) {
    if (!wakePlayed && !gesture) return;
    var p = wakeVideo.play();
    if (p && p.then) p.then(function () { wakePlayed = true; }, function (e) { if (!e || e.name !== 'NotAllowedError') wakePlayed = true; }); // only the gesture policy needs a new tap // handled here; the caller still sees the rejection
    return p;
  }
  wakeVideo.pause();
}

// Any new token (paired, replaced, or none) is not a handed-over one, so no replacement is due any more.
function setToken(t) {
  token = t;
  session++;
  rotateFlag = null;
  remember(function (s) { if (t) s.setItem(TOKEN_KEY, t); else s.removeItem(TOKEN_KEY); s.removeItem(ROTATE_KEY); });
  stopPoll(); // a token change means the PC just answered
  liveClose();
}

// Live state socket: only for showing mute / playing / volume; the heartbeat still owns offline detection.
function liveConnect() {
  clearTimeout(liveTimer);
  liveTimer = 0;
  if (live || !token || deck.hidden) return;
  var tok = token, ws;
  try { ws = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/api/live'); } catch (e) { liveRetry(); return; }
  live = ws;
  livePage = undefined;
  livePending = null;
  ws.onopen = function () { if (live === ws) ws.send(JSON.stringify({ token: tok })); };
  ws.onmessage = function (e) {
    if (live !== ws) return;
    var s;
    try { s = JSON.parse(e.data); } catch (x) { return; }
    if (!s || typeof s !== 'object') return;
    liveDelay = LIVE_MIN_MS;
    setLive(s);
    onLivePage(liveState.page);
    // An editor save changed the deck: load it now. Not while a load runs (it loads once more at its end if needed).
    if (typeof s.rev === 'string') liveRev = s.rev;
    if (liveRev && rev && liveRev !== rev && !deckLoading) loadDeck();
  };
  ws.onclose = function (e) {
    if (live !== ws) return;
    live = null;
    liveRev = null;
    if (gesture && gesture.b.hold) stopHold();
    livePending = null; // a deck refresh during the outage must not apply a stale switch
    setLive(null);
    if (e.code === 4001) unpair(); else if (e.code !== 4002) liveRetry(); // 4002: over the socket cap, the next render() reconnects
  };
}

function liveRetry() {
  liveTimer = setTimeout(liveConnect, liveDelay);
  liveDelay = Math.min(liveDelay * 2, LIVE_MAX_MS);
}

function liveClose() {
  clearTimeout(liveTimer);
  liveTimer = 0;
  liveDelay = LIVE_MIN_MS;
  var ws = live;
  livePending = null;
  liveRev = null;
  live = null; // before close(): its close event must not act
  if (gesture && gesture.b.hold) stopHold();
  if (ws) ws.close();
  setLive(null);
}

function pcLocked() { return document.body.classList.contains('pc-locked'); }

// The PC is locked: the deck dims, ignores touches, keys and Switch Control (inert), and stops holding the screen awake.
function setLocked(on) {
  var was = pcLocked();
  if (on && was) { keepAwake(false); return; }
  if (on === was) return;
  document.body.classList.toggle('pc-locked', on);
  deck.inert = on;
  pagesNav.inert = on;
  if (on) {
    // Any gesture in progress ends now: a hold key lets go (the PC retries a release the lock screen refuses),
    // a slider drag stops sending, a swipe is forgotten.
    endGesture();
    var d = drag;
    if (d) { d.halt = 'stop'; out.want = out.want.filter(function (w) { return w.g !== d; }); }
    endDrag();
    swipe = null;
    keepAwake(false);
  } else keepAwake(awakeRule());
}
function awakeRule() { return !document.hidden && !deck.hidden && !pollTimer; }

function setLive(s) {
  var bool = function (v) { return typeof v === 'boolean' ? v : null; };
  liveState = s && {
    volume: Number.isInteger(s.volume) && s.volume >= 0 && s.volume <= 100 ? s.volume : null,
    muted: bool(s.muted),
    discord_sound: bool(s.discord_sound),
    mic_muted: bool(s.mic_muted),
    discord_voice: s.discord_voice && typeof s.discord_voice === 'object' ? { mute: bool(s.discord_voice.mute), deaf: bool(s.discord_voice.deaf) } : null,
    output: typeof s.output === 'string' ? s.output : null,
    playing: bool(s.playing),
    page: typeof s.page === 'string' ? s.page : null,
    obs: liveObs(s.obs),
    media: liveMedia(s.media),
    stats: liveStats(s.stats),
    mixer: liveMixer(s.mixer)
  };
  setLocked(!!s && s.locked === true);
  // Fresh live news: a slider that is no longer being set may show it again.
  releaseSliders();
  repaint();
}

// Every slider on screen, the mixer's rows too.
function releaseSliders() {
  Array.prototype.forEach.call(grid.children, function (el) {
    if (el.sl) el.sl.release = true;
    if (el.mx) Object.keys(el.mx.rows).forEach(function (id) { el.mx.rows[id].sl.release = true; });
  });
}

// The mixer's app rows, or null (not read, not supported, or malformed: one bad row voids the list).
function liveMixer(a) {
  var hex = /^[0-9a-f]{16}$/;
  return Array.isArray(a) && a.length <= 32 && a.every(function (r) {
    return r !== null && typeof r === 'object' && typeof r.id === 'string' && hex.test(r.id) &&
      typeof r.name === 'string' && Array.from(r.name).length <= 64 && // the PC caps at 64 characters, not UTF-16 units
      Number.isInteger(r.volume) && r.volume >= 0 && r.volume <= 100 && typeof r.muted === 'boolean' &&
      (r.icon === null || (typeof r.icon === 'string' && hex.test(r.icon))) && typeof r.system === 'boolean';
  }) ? a : null;
}

function mixApp(id) {
  var a = liveState && liveState.mixer;
  return (a && a.find(function (r) { return r.id === id; })) || null;
}

// The session's state, or null without a title or artist. Strings or null; a malformed value counts as not supported.
// `at`: when it arrived; position_ms was measured at sending, so the deck extrapolates from here.
function liveMedia(m) {
  if (m === null || typeof m !== 'object') return null;
  var str = function (v) { return typeof v === 'string' ? v : null; };
  var ms = function (v) { return typeof v === 'number' && isFinite(v) && v >= 0 ? v : null; };
  var t = str(m.title), a = str(m.artist);
  if (t === null && a === null) return null;
  return {
    title: t, artist: a, album: str(m.album), playing: m.playing === true, at: Date.now(),
    pos: ms(m.position_ms) || 0, dur: ms(m.duration_ms),
    appVolume: Number.isInteger(m.app_volume) && m.app_volume >= 0 && m.app_volume <= 100 ? m.app_volume : null,
    target: typeof m.target === 'string' && /^[0-9a-f]{16}$/.test(m.target) ? m.target : null, // the app a volume gesture names
    canSeek: m.can_seek === true, canPrev: m.can_prev === true, canNext: m.can_next === true,
    shuffle: typeof m.shuffle === 'boolean' ? m.shuffle : null,
    repeat: ['off', 'list', 'track'].indexOf(m.repeat) >= 0 ? m.repeat : null,
    cover: typeof m.cover === 'string' && /^[\w-]{1,128}$/.test(m.cover) ? m.cover : null // it goes into a URL path
  };
}

// Only whole numbers in range survive (cpu/ram 0-100, clock minute of day 0-1439); the rest is null.
function liveStats(o) {
  if (o === null || typeof o !== 'object') return null;
  var n = function (v, max) { return Number.isInteger(v) && v >= 0 && v <= max ? v : null; };
  return { cpu: n(o.cpu, 100), ram: n(o.ram, 100), clock: n(o.clock, 1439) };
}

var clockFmt = {};
function clockText(min, locale) {
  var f = clockFmt[locale] || (clockFmt[locale] = new Intl.DateTimeFormat(locale, { hour: 'numeric', minute: '2-digit' }));
  return f.format(new Date(2000, 0, 1, Math.floor(min / 60), min % 60));
}

// A malformed obs object counts as no connection; non-boolean mute entries are dropped.
function liveObs(o) {
  if (o === null || typeof o !== 'object' || typeof o.recording !== 'boolean' || typeof o.streaming !== 'boolean' ||
      !(o.scene === null || typeof o.scene === 'string') || o.inputs_muted === null || typeof o.inputs_muted !== 'object') return null;
  var muted = Object.create(null); // no prototype: an input may be named __proto__ or constructor
  Object.keys(o.inputs_muted).forEach(function (k) { if (typeof o.inputs_muted[k] === 'boolean') muted[k] = o.inputs_muted[k]; });
  var flag = function (v) { return typeof v === 'boolean' ? v : null; };
  // Entries of an older PC may be missing; a malformed one is dropped.
  var list = function (a, f1, f2) {
    return Array.isArray(a) ? a.filter(function (e) { return e !== null && typeof e === 'object' && typeof e[f1] === 'string' && typeof e[f2] === 'string' && typeof e.on === 'boolean'; }) : [];
  };
  var volumes = Object.create(null); // dB per input; an older PC sends none
  if (o.volumes !== null && typeof o.volumes === 'object') Object.keys(o.volumes).forEach(function (k) { if (typeof o.volumes[k] === 'number' && isFinite(o.volumes[k])) volumes[k] = o.volumes[k]; });
  return { scene: o.scene, recording: o.recording, streaming: o.streaming, inputs_muted: muted, volumes: volumes,
    items: list(o.items, 'scene', 'source'), filters: list(o.filters, 'source', 'filter'),
    replay: flag(o.replay), virtualcam: flag(o.virtualcam), studio: flag(o.studio), record_paused: flag(o.record_paused),
    record_t: elapsedFrom(o.record_ms, o.record_paused === true), stream_t: elapsedFrom(o.stream_ms, false) };
}

// An elapsed output time (ms at sending) with its receive time, so the deck counts on from it; null while the output is off.
// A paused recording is frozen: the PC already sent the frozen value.
function elapsedFrom(ms, frozen) {
  return typeof ms === 'number' && isFinite(ms) && ms >= 0 ? { ms: ms, at: Date.now(), frozen: frozen } : null;
}

function elapsedNow(t) { return t.frozen ? t.ms : t.ms + Math.max(0, Date.now() - t.at); }

// The time on an obs_record / obs_stream key's label while its output runs, else null.
function keyElapsed(el) {
  var o = liveState && liveState.obs, t = o && (el.kind === 'obs_record' ? o.record_t : el.kind === 'obs_stream' ? o.stream_t : null);
  return t ? ObsCore.formatElapsed(elapsedNow(t)) : null;
}

// Counts the shown time once a second, only while a record or stream key with a running time is on screen.
var obsTimer = 0;
function obsClock() {
  var keys = document.hidden || deck.hidden ? [] : Array.prototype.filter.call(grid.children, function (el) { return keyElapsed(el) !== null; });
  if (keys.length && !obsTimer) {
    obsTimer = setInterval(function () {
      obsClock();
      if (obsTimer) Array.prototype.forEach.call(grid.children, function (el) { if (el.kind === 'obs_record' || el.kind === 'obs_stream') paintElapsed(el); });
    }, 1000);
  } else if (!keys.length && obsTimer) {
    clearInterval(obsTimer);
    obsTimer = 0;
  }
}

// The time in place of the label, the label kept in the aria-label; the label itself when the output is off.
function paintElapsed(el) {
  var text = keyElapsed(el);
  el.lbl.textContent = text === null ? el.label : text;
  if (text !== null) el.setAttribute('aria-label', el.label + ', ' + text);
}

// true / false = lit or not, null = integration offline (absent, unreachable, or unknown), undefined = neutral.
function integrationOn(kind, target, s, other) {
  if (!s.obs) return null;
  if (kind === 'obs_source' || kind === 'obs_filter') { // other: the scene or the filter name
    var found = null, list = kind === 'obs_source' ? s.obs.items : s.obs.filters;
    list.forEach(function (e) { if (kind === 'obs_source' ? e.scene === other && e.source === target : e.source === target && e.filter === other) found = e; });
    return found ? found.on : undefined; // not read yet (or the item is gone): neutral
  }
  if (OBS_FLAGS[kind]) return s.obs[OBS_FLAGS[kind]] === null ? undefined : s.obs[OBS_FLAGS[kind]];
  if (kind === 'obs_scene') return s.obs.scene === target;
  if (kind === 'obs_record') return s.obs.recording;
  if (kind === 'obs_stream') return s.obs.streaming;
  return s.obs.inputs_muted[target] === true;
}

function repaint() { Array.prototype.forEach.call(grid.children, paintKey); clocks(); }
function clocks() { plClock(); obsClock(); }

// Shows the live state on a key that has one; unknown values and no socket look neutral.
function paintKey(el) {
  var s = liveState || {}, k = el.kind;
  if (k === 'mute' || k === 'discord_sound' || k === 'mic_mute' || k === 'discord_mute' || k === 'discord_deafen' || k === 'play_pause' || k === 'now_playing') {
    // A now_playing key with a session follows that session; play_pause follows Windows' current one, as its key does.
    var on = k === 'mute' ? s.muted : k === 'discord_sound' ? s.discord_sound : k === 'mic_mute' ? s.mic_muted : k === 'discord_mute' ? (s.discord_voice ? s.discord_voice.mute : null) : k === 'discord_deafen' ? (s.discord_voice ? s.discord_voice.deaf : null) : k === 'now_playing' && s.media ? s.media.playing : s.playing;
    var fill = k === 'mute' || k === 'discord_sound' || k === 'mic_mute' || k === 'discord_mute' || k === 'discord_deafen';
    // A mute key is red while muted and green while the sound or microphone is on; unknown stays neutral.
    el.classList.toggle('is-on', on === true && !fill);
    el.classList.toggle('st-muted', fill && on === true);
    el.classList.toggle('st-live', fill && on === false);
    // Play/Pause names what a press does instead, so it is not also a pressed toggle.
    if (on == null || k === 'play_pause') el.removeAttribute('aria-pressed'); else el.setAttribute('aria-pressed', String(on));
    if (k === 'play_pause') paintPlayPause(el, on); // null also when Windows could not read it, so it stays neutral
    if (k === 'now_playing') paintMedia(el, s);
  } else if (k === 'audio_output') {
    // Lit while its device is the default output; unknown (no socket, or not read yet) stays neutral.
    var def = s.output;
    var lit = typeof def === 'string' ? def.toLowerCase() === String(el.target).toLowerCase() : null;
    el.classList.toggle('is-on', lit === true);
    if (lit === null) el.removeAttribute('aria-pressed'); else el.setAttribute('aria-pressed', String(lit));
  } else if (k === 'stat') {
    paintTile(el, s.stats);
  } else if (INTEGRATION_KINDS.indexOf(k) >= 0) {
    var st = liveState ? integrationOn(k, el.target, liveState, k === 'obs_source' ? el.scene : el.filter) : undefined; // undefined: no socket, neutral
    el.classList.toggle('is-offline', st === null);
    el.classList.toggle('is-on', st === true);
    if (typeof st === 'boolean') { el.setAttribute('aria-pressed', String(st)); el.removeAttribute('aria-label'); }
    else {
      el.removeAttribute('aria-pressed');
      if (st === null) el.setAttribute('aria-label', el.label + ', offline'); else el.removeAttribute('aria-label');
    }
    if (k === 'obs_record' || k === 'obs_stream') paintElapsed(el);
  } else if (k === 'volume_up' || k === 'volume_down') {
    var v = s.volume;
    el.level.hidden = v == null;
    if (v == null) { el.removeAttribute('aria-label'); return; }
    el.level.firstChild.style.width = v + '%';
    el.setAttribute('aria-label', el.label + ', Volume ' + v + '%');
  } else if (k === 'volume') {
    paintVolume(el.sl);
  } else if (k === 'obs_volume') {
    // Without OBS (or a socket) there is no value to start a step from: dimmed like the OBS keys, and it takes no touch.
    paintVolume(el.sl);
    var known = shown(el.sl) != null;
    able(el.sl.el, known); able(el.sl.down, known); able(el.sl.up, known);
    el.classList.toggle('is-offline', !!liveState && !liveState.obs);
  } else if (k === 'player') {
    paintPlayer(el);
  } else if (k === 'mixer') {
    paintMixer(el);
  }
}

function paintVolume(sl) {
  // Its own value stays until it is no longer being set and live news came after its last send or
  // OPTIMISTIC_MS passed (until then the sent value is the best known one, also as the arrow-key baseline).
  if (sl.value !== null && !busy(sl) && (sl.release || !liveState)) sl.value = null;
  paintSlider(sl);
}

// Pause while playing, Play otherwise; with no state the button's own label and symbol.
function paintPlayPause(el, playing) {
  el.lbl.textContent = playing == null ? el.label : playing ? 'Pause' : 'Play';
  if (el.sym) setSym(el.sym, playing == null ? el.baseSym : playing ? 'pause' : 'play');
}

// With a title or artist the key shows them instead of its face; otherwise its normal face and "Nothing playing".
function paintMedia(el, s) {
  var m = s.media || null;
  el.classList.toggle('has-media', m !== null);
  el.np.state.textContent = (m ? m.playing : s.playing) === true ? '\u275A\u275A' : '\u25B6';
  el.np.title.textContent = m ? m.title || 'Unknown title' : '';
  el.np.artist.textContent = m && m.artist ? m.artist : '';
  el.np.artist.hidden = !(m && m.artist);
  if (m) el.setAttribute('aria-label', 'Now playing: ' + (m.title || 'Unknown title') + (m.artist ? ' by ' + m.artist : ''));
  else el.removeAttribute('aria-label');
}

function paintTile(el, stats) {
  var v = stats ? stats[el.stat] : null; // no socket or no value: neutral
  if (v == null) v = null;
  var text = v === null ? '\u2013' : el.stat === 'clock' ? clockText(v) : v + ' %';
  el.value.textContent = text;
  if (el.level) { el.level.hidden = v === null; if (v !== null) el.level.firstChild.style.width = v + '%'; }
  el.setAttribute('aria-label', v === null ? el.label + ', no value' : el.label + ' ' + (el.stat === 'clock' ? text : v + ' percent'));
}

// Never throws. Returns { net: true, timeout } on a transport failure or missed deadline, else { status, data };
// both carry the session and token they were sent with, so handlers can check stale(r) right before any side effect.
async function api(method, path, body, deckRev, ms) {
  var sid = session, sent = token;
  var headers = {};
  if (sent) headers.Authorization = 'Bearer ' + sent;
  if (body) headers['Content-Type'] = 'application/json';
  if (deckRev) headers['X-Deck-Rev'] = deckRev;
  var ctl = new AbortController();
  var timer = setTimeout(function () { ctl.abort(); }, ms || FETCH_MS);
  var res, data = {};
  try {
    res = await fetch(path, { method: method, headers: headers, body: body ? JSON.stringify(body) : undefined, cache: 'no-store', signal: ctl.signal });
    try { data = await res.json(); } catch (e) { if (ctl.signal.aborted) throw e; /* else a non-JSON body */ }
  } catch (e) {
    return { net: true, timeout: ctl.signal.aborted, sid: sid, tok: sent };
  } finally {
    clearTimeout(timer);
  }
  var r = { status: res.status, data: data || {}, sid: sid, tok: sent };
  if (!stale(r) && res.status === 401 && path !== '/api/pair' && sent) unpair(); // bumps the session: r is stale now
  return r;
}

function stale(r) { return r.sid !== session || r.tok !== token; }

function goOffline() {
  stopHold();
  liveClose(); // its socket is as dead as the PC; a fresh one opens when the deck is back
  keepAwake(false); // after liveClose: clearing the lock state there would turn keep-awake back on
  pressGen++; // taps queued before the outage are not replayed after reconnecting
  out.want = []; // nor are waiting slider values, and the finger still down stops sending until it lifts
  if (drag) drag.halt = 'stop';
  if (pollTimer) return;
  offline.hidden = false;
  pollTimer = setTimeout(poll, RECONNECT_MS);
}

function stopPoll() {
  clearTimeout(pollTimer);
  pollTimer = 0;
  offline.hidden = true;
  keepAwake(!deck.hidden && !document.hidden);
}

async function poll() {
  var r = await getDeck();
  if (stale(r)) return; // cancelled meanwhile; whoever cancelled owns the state now
  if (r.net) { pollTimer = setTimeout(poll, RECONNECT_MS); return; }
  // Reachable again. Without any deck yet, an HTTP error keeps retrying (its message is toasted).
  if (r.status === 401 || applyDeck(r) || loaded) { stopPoll(); liveConnect(); }
  else pollTimer = setTimeout(poll, RECONNECT_MS);
}

// One request at a time: a second one with the old token would get 401 and unpair. A failure keeps the token and
// the flag for the next load; a 401 unpairs inside api(), as everywhere.
var rotating = null;
function rotateToken() {
  if (!rotating && token && SecureCore.needsRotate(location.protocol, rotateFlag)) {
    rotating = api('POST', '/api/token/rotate').then(function (r) {
      rotating = null;
      if (!stale(r) && r.status === 200 && SecureCore.validToken(r.data.token)) setToken(r.data.token);
    });
  }
  return rotating || Promise.resolve();
}

var deckLoading = false; // a loadDeck is running; live messages do not start another
// again: this is the one extra load for a save advertised while the last one ran.
async function loadDeck(again) {
  deckLoading = true;
  var drawn = false;
  try {
    await rotateToken();
    var r = await getDeck();
    if (stale(r) || r.superseded) return; // the newer request owns the result
    if (r.net) { goOffline(); return; }
    drawn = applyDeck(r);
    if (!drawn && !loaded) goOffline(); // nothing to show yet: keep retrying
  } finally { deckLoading = false; }
  // The socket advertised a newer save while this load ran: load once more, only once, so a rev never reached cannot loop.
  if (drawn && !again && liveRev && liveRev !== rev) loadDeck(true);
}

// Tags the reply when a newer one was already accepted (replies can arrive out of order).
async function getDeck() {
  var n = ++deckReq;
  var r = await api('GET', '/api/deck');
  r.superseded = n < deckSeen; // a newer reply is already accepted; older ones must not redraw over it
  if (!r.superseded && r.status === 200 && validDeck(r.data)) deckSeen = n;
  if (r.status === 200 && typeof r.data.rev === 'string') checkBuild(r.data.version); // before validDeck: a newer deck may not pass it
  return r;
}

// The PC runs another version than this code (updated or rolled back while the page stayed open; a home screen app can
// for days): load its code, or keys this code does not know draw as plain keys. Only when the token survives the
// reload (storage not blocked), and once per version until they match again, so a cached page cannot loop.
function checkBuild(v) {
  try {
    if (v === PC_BUILD) { sessionStorage.removeItem(RELOAD_KEY); return; }
    if (!token || localStorage.getItem(TOKEN_KEY) !== token || sessionStorage.getItem(RELOAD_KEY) === String(v)) return;
    sessionStorage.setItem(RELOAD_KEY, String(v));
  } catch (e) { return; }
  location.reload();
}

// While the deck is on screen, check the PC is still there; redraw only when the deck changed.
async function heartbeat() {
  if (beating || rotating || pollTimer || !token || deck.hidden || document.hidden) return; // rotating: the old token is about to go
  beating = true;
  var r = await getDeck();
  beating = false;
  if (stale(r) || r.superseded || pollTimer) return;
  if (r.net) { goOffline(); return; }
  if (r.status === 200 && validDeck(r.data) && r.data.rev === rev) { setBanner(r.data.error); retryImages(); return; } // error can change without a new rev
  applyDeck(r);
}

// Draws the deck if the reply is a valid one; otherwise toasts and leaves the current grid alone.
function applyDeck(r) {
  if (r.status === 200 && validDeck(r.data)) {
    var t = setTheme(r.data.theme), m = setMode(r.data.mode);
    try { localStorage.setItem(THEME_KEY, t); localStorage.setItem(MODE_KEY, m); } catch (e) { setTheme(null); setMode(null); } // blocked storage: matte and system throughout, as at pairing
    render(r.data);
    return true;
  }
  toast(r.data.error || (r.status === 200 ? 'Unexpected reply from the PC' : 'Could not load the deck (HTTP ' + r.status + ')'));
  return false;
}

function validDeck(d) {
  var str = function (v) { return typeof v === 'string'; };
  var obj = function (v) { return v !== null && typeof v === 'object'; };
  // theme, mode, symbol and cat may be missing (an older PC); an unknown theme draws as matte, an unknown mode as system.
  return obj(d) && (d.error == null || str(d.error)) && (d.theme === undefined || str(d.theme)) && (d.mode === undefined || str(d.mode)) && str(d.rev) && Array.isArray(d.pages) && d.pages.length > 0 &&
    d.pages.every(function (p) {
      return obj(p) && str(p.name) && typeof p.columns === 'number' && p.columns >= 1 && (p.free === undefined || typeof p.free === 'boolean') && Array.isArray(p.buttons) &&
        p.buttons.every(function (b) {
          return obj(b) && Number.isInteger(b.id) && b.id >= 0 && str(b.label) &&
            typeof b.repeat === 'boolean' && (b.hold === undefined || typeof b.hold === 'boolean') && [b.row, b.col, b.w, b.h].every(function (n) { return Number.isInteger(n) && n >= 1; }) && (b.color === null || str(b.color)) && (b.kind === null || str(b.kind)) && (b.image === null || str(b.image)) &&
            (b.symbol == null || str(b.symbol)) && (b.cat === undefined || str(b.cat)) &&
            (b.kind === 'obs_scene' || b.kind === 'obs_mute' || b.kind === 'obs_volume' || b.kind === 'obs_source' || b.kind === 'obs_filter' || b.kind === 'audio_output' ? str(b.target) : b.target === undefined) &&
            (b.kind === 'obs_source' ? str(b.scene) : b.scene === undefined) && (b.kind === 'obs_filter' ? str(b.filter) : b.filter === undefined) &&
            (b.kind === 'stat' ? ['cpu', 'ram', 'clock'].indexOf(b.stat) >= 0 : b.stat === undefined) &&
            (b.kind === 'player' ? ['compact', 'cover'].indexOf(b.layout) >= 0 : b.layout === undefined) &&
            (b.kind !== 'page' || (Number.isInteger(b.page) && b.page >= 0 && b.page < d.pages.length));
        });
    });
}

function unpair() {
  stopHold();
  pruneImages([]);
  dropCover();
  setToken(null);
  show('pair');
}

function render(d) {
  loaded = true;
  rev = d.rev;
  setBanner(d.error);
  // The page shown before, else the one this device remembers, else the first.
  var was = pages.length ? pages[current].name : null, saved = null;
  try { saved = localStorage.getItem(PAGE_KEY); } catch (e) { /* blocked storage: start on the first page */ }
  pages = d.pages;
  var i = pageIndex(was);
  if (i < 0) i = Math.max(0, pageIndex(saved));
  pagesNav.textContent = '';
  pages.forEach(function (p, n) {
    var b = document.createElement('button');
    b.type = 'button';
    b.textContent = p.name;
    b.addEventListener('click', function () { showPage(n, true); });
    pagesNav.appendChild(b);
  });
  pruneImages(pages);
  show('deck');
  current = i; // the same page redrawn: no slide
  showPage(i, false);
  if (livePending !== null && pageIndex(livePending) >= 0) { applyProfile(livePending); livePending = null; }
  liveConnect(); // the PC just answered, so a pending reconnect need not wait out its backoff
}

function pageIndex(name) {
  for (var i = 0; i < pages.length; i++) if (pages[i].name === name) return i;
  return -1;
}

// manual: the user chose it, so a profile page no longer owns the screen.
function showPage(i, manual) {
  stopHold(); // its key is about to be replaced; the finger stays owned until its up/cancel reaches window
  endDrag();  // the last slider value still goes out
  var p = pages[i], dir = i - current;
  if (dir) swipe = null; // a swipe candidate belongs to the page it started on
  current = i;
  if (manual) {
    livePending = null; // the user's choice outranks a switch still waiting for its page
    if (autoPage !== null) returnPage = autoPage = null;
  }
  columns = p.columns;
  free = p.free === true;
  buttonCount = p.buttons.length;
  placed = p.buttons.map(function (b) { return { row: b.row, col: b.col, w: b.w, h: b.h }; });
  grid.textContent = '';
  p.buttons.forEach(function (b) {
    var el = b.kind === 'volume' || b.kind === 'obs_volume' ? makeSlider(b) : b.kind === 'stat' ? makeTile(b) : b.kind === 'player' ? makePlayer(b) : b.kind === 'mixer' ? makeMixer(b) : makeKey(b);
    grid.appendChild(el);
    paintKey(el); // live state applies on every page
  });
  var any = pages.some(function (q) { return q.buttons.length > 0; });
  empty.hidden = buttonCount > 0 || any;
  emptyPage.hidden = buttonCount > 0 || !any;
  try { localStorage.setItem(PAGE_KEY, p.name); } catch (e) { /* not remember(): no pairing note for this */ }
  Array.prototype.forEach.call(pagesNav.children, function (b, n) {
    if (n === i) b.setAttribute('aria-current', 'page'); else b.removeAttribute('aria-current');
  });
  var a = pagesNav.children[i];
  if (a && !pagesNav.hidden) pagesNav.scrollLeft = a.offsetLeft - (pagesNav.clientWidth - a.offsetWidth) / 2;
  grid.classList.remove('slide-next', 'slide-prev');
  if (dir) { void grid.offsetWidth; grid.classList.add(dir > 0 ? 'slide-next' : 'slide-prev'); } // reflow restarts the animation
  layout();
  clocks();
}

function flip(dir) {
  var i = current + dir;
  if (i >= 0 && i < pages.length) showPage(i, true);
}

// Live `page` changes only: the first value of a socket is a baseline, and a manual flip ends the profile's hold.
function onLivePage(p) {
  if (livePage === undefined) {
    livePage = p;
    livePending = null;
    if (p === null) returnPage = autoPage = null; // a reconnect with no profile active: nothing to return from
    return;
  }
  if (p === livePage) return;
  livePage = p;
  livePending = null;
  if (p !== null && pageIndex(p) >= 0) applyProfile(p);
  else if (p !== null) livePending = p;
  else if (returnPage !== null) {
    if (pages[current].name === autoPage) showPage(Math.max(0, pageIndex(returnPage)), false);
    returnPage = autoPage = null;
  }
}

// Profile switch to the existing page `name`; the page already on screen is not redrawn.
function applyProfile(name) {
  var i = pageIndex(name);
  if (returnPage === null) returnPage = pages[current].name;
  autoPage = name;
  if (i !== current) showPage(i, false);
}

function setBanner(err) {
  if (bar.textContent !== (err || '')) bar.textContent = err || '';
  var was = bar.hidden;
  bar.hidden = !err;
  if (was !== bar.hidden) layout(); // the bar changes the height left for the grid
}

function span(parent, cls, text) {
  var el = document.createElement('span');
  el.className = cls;
  if (text != null) el.textContent = text;
  parent.appendChild(el);
  return el;
}

// The drawn key inside the hit area: it may shrink when pressed while the key's own rect stays the hit area.
function faceOf(el, b) {
  el.face = span(el, 'face');
  el.kind = b.kind;
  el.label = b.label;
  if (b.color) {
    el.style.setProperty('--own', b.color); // the button's own color; CSS derives the accent from it
    ownInk(el, b.color);
  }
  if (b.cat) el.setAttribute('data-cat', b.cat);
  return el.face;
}

// default: how glyphs and text sit on a button's own color (#rgb/#rrggbb, the only form the PC accepts) over the key #1c1c1e.
// Sets on el: ink-dark or ink-light; own-dim when the color nearly vanishes on the key (own-dim-light: on #ccdbe9, darker than
// any light key face); on a key, --own-square when a mid tone has to move until an ink reads 4.5:1. On the slider own-dim
// means its line and knob fall under 3:1 on the key at rest or pressed. Self-contained, so the editor can port it as is.
function ownInk(el, color) {
  var m = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(color);
  if (!m) return;
  var h = m[1].length === 3 ? m[1].replace(/./g, '$&$&') : m[1];
  var c = [0, 2, 4].map(function (i) { return parseInt(h.substr(i, 2), 16); });
  var KEY = [28, 28, 30], DOWN = [44, 44, 46], WHITE = [255, 255, 255]; // default --face, --face-down
  var lum = function (x) {
    var l = x.map(function (v) { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); });
    return 0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2];
  };
  var ratio = function (a, b) { var x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
  var lay = function (x, a, under) { return x.map(function (v, i) { return v * a + under[i] * (1 - a); }); }; // x at alpha a
  var onWhite = function (bg) { return ratio(WHITE, bg); };
  var onDark = function (bg) { return ratio(lay([0, 0, 0], 0.85, bg), bg); };
  var slider = el.classList.contains('slider'), dark = onDark(c) > onWhite(c);
  var down = function (k) { return c.map(function (v) { return Math.floor(v * (1 - k)); }); };
  if (!slider && Math.max(onDark(c), onWhite(c)) < 4.5) {
    // A mid tone (#777, #7a7a7a): darken it for white or lighten it for dark, whichever moves it less.
    var up = function (k) { return c.map(function (v) { return Math.ceil(v + (255 - v) * k); }); };
    var d = 0, u = 0;
    while (onWhite(down(d / 50)) < 4.5) d++;
    while (onDark(up(u / 50)) < 4.5) u++;
    dark = u < d;
    el.style.setProperty('--own-square', 'rgb(' + (dark ? up(u / 50) : down(d / 50)).join(',') + ')');
  }
  if (slider ? Math.min(ratio(c, KEY), ratio(c, DOWN)) < 3 : ratio(c, KEY) < 4.5) el.classList.add('own-dim');
  if (ratio(c, [204, 219, 233]) < 4.5) el.classList.add('own-dim-light');
  // Light default: a color too pale for the white key darkens, keeping its hue, until the icon reads 3:1 pressed (#e5e5ea).
  var n = 0;
  while (ratio(down(n / 50), [229, 229, 234]) < 3) n++;
  if (n) el.style.setProperty('--own-light', 'rgb(' + down(n / 50).join(',') + ')');
  el.classList.add(dark ? 'ink-dark' : 'ink-light');
}

// Accent, symbol and label, shared by keys and the slider. Image before symbol.
function face(el, b) {
  var f = faceOf(el, b);
  var ic = null;
  // Play/Pause swaps its symbol with the state (paintPlayPause), so it always has one; an image that loads replaces it.
  var pp = b.kind === 'play_pause', name = b.symbol || (pp ? 'play' : '');
  if (name) {
    ic = f.appendChild(sym(name, 'icon sym'));
    if (pp) { el.sym = ic; el.baseSym = name; }
  }
  if (b.image) {
    el.imagePath = b.image;
    var cached = images[b.image];
    if (cached && cached.src) {
      var im = imgEl(cached.src);
      if (ic) f.replaceChild(im, ic); else f.appendChild(im);
    } else {
      attachImage(el, b.image);
    }
  }
  el.lbl = span(f, 'label', b.label);
}

// An Iconoir symbol from the sprite; its strokes take the text color.
function sym(name, cls) {
  var ic = document.createElementNS(SVG_NS, 'svg');
  ic.setAttribute('class', cls);
  ic.setAttribute('aria-hidden', 'true');
  var use = document.createElementNS(SVG_NS, 'use');
  use.setAttribute('href', '/icons.svg#' + name);
  ic.appendChild(use);
  return ic;
}

// The symbol shows meanwhile (and stays if the image never loads); the image takes its place when it arrives.
function attachImage(el, path) {
  loadImage(path).then(function (src) {
    if (!src || !el.isConnected || el.face.querySelector(':scope > .icon-img')) return;
    var im = imgEl(src), f = el.face, ic = f.querySelector(':scope > .icon');
    if (ic) f.replaceChild(im, ic); else f.insertBefore(im, f.firstChild);
  });
}

// A failed fetch leaves no entry; an unchanged deck is not redrawn, so the keys on screen try again here.
function retryImages() {
  Array.prototype.forEach.call(grid.children, function (el) {
    var path = el.imagePath;
    // Every key still without its image: two keys may share a path, and the first retry already makes the entry.
    if (path && !el.face.querySelector(':scope > .icon-img')) attachImage(el, path);
  });
}

function imgEl(src) {
  var im = document.createElement('img');
  im.className = 'icon icon-img';
  im.alt = '';
  im.setAttribute('aria-hidden', 'true');
  im.src = src;
  return im;
}

// Resolves to a blob URL the browser can decode, or null. A failed fetch drops the entry, so it is retried;
// an undecodable file keeps it, since the same version would fail again.
function loadImage(path) {
  var e = images[path];
  if (e) return e.p;
  // Every caller (redraws too) waits out the URL's backoff: 5 s, doubling up to 5 min, never giving up.
  var wait = imageWait[path];
  if (wait && Date.now() < wait.until) return Promise.resolve(null);
  e = images[path] = { src: null };
  var sid = session, sent = token;
  e.p = (async function () {
    var ctl = new AbortController();
    var timer = setTimeout(function () { ctl.abort(); }, FETCH_MS);
    var src = null;
    try {
      var res = await fetch('/api/image/' + path, { headers: { Authorization: 'Bearer ' + sent }, cache: 'no-store', signal: ctl.signal });
      if (res.status === 200) src = URL.createObjectURL(await res.blob());
    } catch (x) { /* timeout or offline: the icon stays */ } finally { clearTimeout(timer); }
    if (src) {
      try { await imgEl(src).decode(); } catch (x) { URL.revokeObjectURL(src); src = null; e.bad = true; }
    }
    if (src && (sid !== session || images[path] !== e)) { URL.revokeObjectURL(src); src = null; } // old session or pruned meanwhile
    if (src) {
      e.src = src;
      delete imageWait[path];
    } else if (images[path] === e && !e.bad) {
      delete images[path];
      var ms = wait ? Math.min(wait.ms * 2, 300000) : 5000;
      imageWait[path] = { ms: ms, until: Date.now() + ms };
    }
    return src;
  })();
  return e.p;
}

// Frees every image no key of `pages` uses any more.
function pruneImages(pages) {
  var used = {};
  pages.forEach(function (p) { p.buttons.forEach(function (b) { if (b.image) used[b.image] = true; }); });
  Object.keys(images).forEach(function (k) {
    if (used[k]) return;
    if (images[k].src) URL.revokeObjectURL(images[k].src);
    delete images[k];
  });
  Object.keys(imageWait).forEach(function (k) { if (!used[k]) delete imageWait[k]; });
}

function makeKey(b) {
  var btn = document.createElement('button');
  btn.type = 'button';
  btn.className = 'key';
  btn.target = b.target;
  btn.scene = b.scene;
  btn.filter = b.filter;
  btn.keyId = b.id;
  btn.runKey = rev + ' ' + b.id;
  face(btn, b);
  if (b.kind === 'multi' && pendingMacro === btn.runKey) running(btn, true);
  if (b.kind === 'mute' || b.kind === 'discord_sound' || b.kind === 'mic_mute' || b.kind === 'discord_mute' || b.kind === 'discord_deafen' || INTEGRATION_KINDS.indexOf(b.kind) >= 0) span(btn.face, 'dot').setAttribute('aria-hidden', 'true');
  if (b.kind === 'volume_up' || b.kind === 'volume_down') {
    btn.classList.add('has-level');
    btn.level = span(btn.face, 'level');
    btn.level.setAttribute('aria-hidden', 'true');
    span(btn.level, 'level-fill');
  }

  if (b.kind === 'now_playing') {
    var np = span(btn.face, 'np');
    btn.np = { state: span(np, 'np-state'), title: span(np, 'np-title'), artist: span(np, 'np-artist'), none: span(np, 'np-none', 'Nothing playing') };
    btn.np.state.setAttribute('aria-hidden', 'true');
  }

  btn.addEventListener('pointerdown', function (e) {
    if (e.button > 0 || pcLocked()) return;
    // A primary pointer means no other pointer of its type is down, so a held one lost its up event.
    if (gesture && e.isPrimary && gesture.pointerType === e.pointerType) endGesture();
    if (gesture) return; // while any tracked pointer is down, no new gesture starts
    lastDown = Date.now();
    var g = gesture = { pointerId: e.pointerId, pointerType: e.pointerType, btn: btn, b: b, live: true, timer: 0 };
    btn.classList.add('is-down');
    if (b.hold) {
      // Push to talk: the PC keeps the keys down for 3 s per "down", so resend it every second until released.
      g.rev = rev;
      g.hold = holdToken();
      g.chain = Promise.resolve();
      holdSend(g, 'down');
      g.timer = setInterval(function () { holdSend(g, 'down'); }, HOLD_RESEND_MS);
    } else if (b.repeat) {
      // With pages, the first action waits for the touch to become a tap or a hold, so a swipe sends nothing.
      g.held = pages.length < 2; // held: the first action has gone out
      if (g.held) tick(g, false);
      g.timer = setInterval(function () {
        var first = !g.held;
        g.held = true;
        tick(g, !first);
      }, REPEAT_MS);
    }
  });
  btn.addEventListener('pointerleave', function (e) { if (tracks(e)) stopHold(); });
  btn.addEventListener('lostpointercapture', function (e) { if (tracks(e)) endGesture(); });
  // Keyboard / switch control activation arrives as a click with no pointer press before it.
  btn.addEventListener('click', function (e) {
    if (e.detail !== 0 || Date.now() - lastDown <= 500) return;
    if (b.hold) { // a short press: down then up, in order (a plain tap on a hold key is refused)
      var g = { b: b, rev: rev, hold: holdToken(), live: true, chain: Promise.resolve() };
      holdSend(g, 'down');
      holdSend(g, 'up');
    } else activate(btn, b);
  });
  return btn;
}

// CPU, RAM and clock readout: display only, so no listeners, no focus and no press feedback.
function makeTile(b) {
  var el = document.createElement('div');
  el.className = 'key tile' + (b.stat === 'clock' ? ' is-clock' : '');
  el.setAttribute('role', 'img');
  el.stat = b.stat;
  var f = faceOf(el, b);
  el.value = span(f, 'tile-value');
  span(f, 'label', b.label);
  if (b.stat !== 'clock') {
    el.classList.add('has-level');
    el.level = span(f, 'level');
    el.level.setAttribute('aria-hidden', 'true');
    span(el.level, 'level-fill');
  }
  return el;
}

// The media player: a full-width card of its own controls, each pressing the player key with its cmd.
// el.pl holds its parts; el.sl is Compact's volume bar, run by the volume slider's code (same sender, cmd "volume").
function makePlayer(b) {
  var el = document.createElement('div'), cover = b.layout === 'cover';
  el.className = 'key player pl-' + (cover ? 'cover' : 'compact');
  el.setAttribute('role', 'group');
  el.setAttribute('aria-label', b.label);
  var f = faceOf(el, b);
  var p = el.pl = { id: b.id, cover: cover, seek: null, img: null };
  var inner = span(f, 'pl-in'); // laid out at TapamoriPlayer.fit's size and scaled to the card
  if (cover) {
    p.art = span(inner, 'pl-art');
    p.art.appendChild(sym(b.symbol || 'music-double-note', 'pl-ph'));
  }
  var body = span(inner, 'pl-body'), meta = span(body, 'pl-meta');
  p.title = span(meta, 'pl-title');
  p.artist = span(meta, 'pl-artist');
  if (cover) p.album = span(meta, 'pl-album');
  var prog = span(body, 'pl-prog');
  p.pos = span(prog, 'pl-time');
  p.bar = plBar(prog, 'Playback position');
  p.rem = span(prog, 'pl-time pl-rem');
  [p.pos, p.rem].forEach(function (t) { t.setAttribute('aria-hidden', 'true'); }); // the bar's value text says it
  var ctrls = span(body, 'pl-ctrls');
  p.shuffle = plButton(ctrls, el, 'shuffle', 'Shuffle', 'shuffle');
  p.shuffle.classList.add('pl-opt');
  p.prev = plButton(ctrls, el, 'previous', 'Previous track', 'skip-prev');
  p.play = plButton(ctrls, el, 'play_pause', 'Play', 'play');
  p.play.classList.add('pl-play');
  p.next = plButton(ctrls, el, 'next', 'Next track', 'skip-next');
  p.repeat = plButton(ctrls, el, 'repeat', 'Repeat', 'repeat');
  p.repeat.classList.add('pl-opt');
  {
    var vol = span(body, 'pl-vol');
    var vb = plBar(vol, 'Volume');
    vb.classList.add('sl-pill');
    vb.setAttribute('aria-valuemin', '0');
    vb.setAttribute('aria-valuemax', '100');
    el.sl = { el: vb, id: b.id, value: null, release: false, fill: vb.fill, track: vb, cmd: 'volume', app: true };
    el.sl.pct = span(vb, 'sl-pct');
    el.sl.pct.setAttribute('aria-hidden', 'true');
    volButtons(vol, vb, el.sl);
    sliderInput(vb, el.sl);
  }
  seekInput(el);
  return el;
}

function plBar(parent, label) {
  var bar = span(parent, 'pl-bar pl-drag');
  bar.tabIndex = 0;
  bar.setAttribute('role', 'slider');
  bar.setAttribute('aria-label', label);
  bar.fill = span(span(bar, 'pl-track'), 'pl-fill');
  return bar;
}

function plButton(parent, el, cmd, label, icon) {
  var c = document.createElement('button');
  c.type = 'button';
  c.className = 'pl-btn';
  c.setAttribute('aria-label', label);
  c.appendChild(sym(icon, 'pl-ic'));
  c.addEventListener('click', function () { plPress(el, c, cmd); });
  parent.appendChild(c);
  return c;
}

// Only on a change: a new href makes the browser revalidate the sprite (it is served no-cache).
function setSym(c, name) {
  var use = c.querySelector('use'), href = '/icons.svg#' + name;
  if (use.getAttribute('href') !== href) use.setAttribute('href', href);
}

function able(c, on) { if (on) c.removeAttribute('aria-disabled'); else c.setAttribute('aria-disabled', 'true'); }

// Shuffle and repeat show their new state as soon as the PC confirms; the live push follows.
function plPress(el, c, cmd, value) {
  if (c.getAttribute('aria-disabled') === 'true') return Promise.resolve(null);
  var body = { id: el.pl.id, cmd: cmd }, m = liveState && liveState.media;
  if (value != null) body.value = value;
  return press(c, el.pl.id, false, body).then(function (ok) {
    if (ok === true && m && liveState && liveState.media === m) {
      if (cmd === 'shuffle' && m.shuffle !== null) { m.shuffle = !m.shuffle; repaint(); }
      if (cmd === 'repeat' && m.repeat !== null) { m.repeat = TapamoriPlayer.nextRepeat(m.repeat); repaint(); }
    }
    return ok;
  });
}

// What identifies the track: a seek dragged on one track must not land on the next.
function trackKey(m) { return m ? [m.title, m.artist, m.album, m.dur].join('\n') : ''; }

function plPos(m) { return TapamoriPlayer.extrapolate(m.pos, m.at, Date.now(), m.playing, m.dur); }

// The progress bar: a drag previews and sends one seek on release; arrow keys seek 5 s, Home and End to either end.
function seekInput(el) {
  var p = el.pl, bar = p.bar;
  var at = function (e) { var r = bar.getBoundingClientRect(); return (e.clientX - r.left) / r.width; };
  var mine = function (e) { return p.seek !== null && p.seek.pointerId === e.pointerId; };
  bar.addEventListener('pointerdown', function (e) {
    if (e.button > 0 || p.seek || bar.getAttribute('aria-disabled') === 'true') return;
    try { bar.setPointerCapture(e.pointerId); } catch (x) { /* moves outside the bar are lost, the release still lands */ }
    p.seek = { pointerId: e.pointerId, f: at(e), track: trackKey(liveState.media) };
    bar.classList.add('is-down');
    paintProgress(el);
  });
  bar.addEventListener('pointermove', function (e) { if (mine(e)) { p.seek.f = at(e); paintProgress(el); } });
  bar.addEventListener('pointerup', function (e) {
    if (!mine(e)) return;
    var track = p.seek.track, m = liveState && liveState.media;
    endSeek(el);
    if (m && m.canSeek && m.dur > 0 && trackKey(m) === track) seekTo(el, TapamoriPlayer.seekTarget(at(e), m.dur));
  });
  ['pointercancel', 'lostpointercapture'].forEach(function (t) { bar.addEventListener(t, function (e) { if (mine(e)) endSeek(el); }); });
  bar.addEventListener('keydown', function (e) {
    var m = liveState && liveState.media;
    var t = TapamoriPlayer.keySeek(e.key, m ? plPos(m) : 0, m && m.dur > 0 ? m.dur : 0);
    if (t === null || p.seek) return;
    e.preventDefault();
    if (bar.getAttribute('aria-disabled') !== 'true' && m) seekTo(el, t);
  });
}

function endSeek(el) {
  el.pl.seek = null;
  el.pl.bar.classList.remove('is-down');
  paintProgress(el);
}

// The bar jumps to the target at once (the PC pushes no news for a seek); a failed seek puts it back.
function seekTo(el, target) {
  var m = liveState.media, was = { pos: m.pos, at: m.at };
  m.pos = target;
  m.at = Date.now();
  repaint();
  plPress(el, el.pl.bar, 'seek', target).then(function (ok) {
    if (ok === false && liveState && liveState.media === m) { m.pos = was.pos; m.at = was.at; repaint(); }
  });
}

// Disabled controls stay in place, dimmed and aria-disabled. Without a session Play, Back and Forward send media keys.
function paintPlayer(el) {
  var p = el.pl, m = (liveState && liveState.media) || null;
  if (p.seek && trackKey(m) !== p.seek.track) endSeek(el); // the track changed under the finger
  el.classList.toggle('is-idle', !m);
  p.title.textContent = m ? m.title || 'Unknown title' : 'Nothing playing';
  p.artist.textContent = m && m.artist ? m.artist : '';
  if (p.album) p.album.textContent = m && m.album ? m.album : '';
  var playing = !!(m && m.playing);
  setSym(p.play, playing ? 'pause' : 'play');
  p.play.setAttribute('aria-label', playing ? 'Pause' : 'Play');
  able(p.prev, !m || m.canPrev);
  able(p.next, !m || m.canNext);
  able(p.bar, !!(m && m.canSeek && m.dur > 0));
  if (p.shuffle) {
    var sh = m ? m.shuffle : null;
    able(p.shuffle, sh !== null);
    p.shuffle.classList.toggle('is-on', sh === true);
    if (sh === null) p.shuffle.removeAttribute('aria-pressed'); else p.shuffle.setAttribute('aria-pressed', String(sh));
  }
  if (p.repeat) {
    var r = m ? m.repeat : null;
    able(p.repeat, r !== null);
    setSym(p.repeat, r === 'track' ? 'repeat-once' : 'repeat');
    p.repeat.classList.toggle('is-on', r === 'list' || r === 'track');
    p.repeat.setAttribute('aria-label', r === 'track' ? 'Repeat: one' : r === 'list' ? 'Repeat: all' : 'Repeat: off');
  }
  if (p.art) paintArt(el, m);
  if (el.sl) { var on = shown(el.sl) != null; able(el.sl.el, on); able(el.sl.down, on); able(el.sl.up, on); paintVolume(el.sl); }
  paintProgress(el);
}

// tick: the clock's repaint. It leaves the value text alone while the bar has focus and no drag runs,
// so VoiceOver does not read it out every second; live news, seeks and drags still update it.
function paintProgress(el, tick) {
  var p = el.pl, m = liveState && liveState.media, P = TapamoriPlayer;
  var dur = m && m.dur > 0 ? m.dur : null;
  var pos = !m ? null : p.seek && dur ? P.seekTarget(p.seek.f, dur) : plPos(m);
  p.pos.textContent = pos === null ? '' : P.fmt(pos);
  p.rem.textContent = pos === null ? '' : P.remaining(pos, dur);
  p.bar.fill.style.width = dur ? pos / dur * 100 + '%' : '0';
  if (tick === true && !p.seek && document.activeElement === p.bar) return;
  p.bar.setAttribute('aria-valuemin', '0');
  p.bar.setAttribute('aria-valuemax', String(dur ? Math.round(dur / 1000) : 0));
  p.bar.setAttribute('aria-valuenow', String(pos === null ? 0 : Math.round(pos / 1000)));
  p.bar.setAttribute('aria-valuetext', pos === null ? 'Nothing playing' : P.valueText(pos, dur));
}

// The cover, or the player's symbol on a neutral square.
function paintArt(el, m) {
  var p = el.pl, src = m && m.cover ? coverSrc(m.cover) : null;
  if (src && !p.img) {
    p.img = document.createElement('img');
    p.img.className = 'pl-img';
    p.img.alt = '';
    p.img.onerror = function () { this.hidden = true; }; // the symbol below shows instead of a broken image
    p.art.appendChild(p.img);
  }
  if (src && p.img.getAttribute('src') !== src) { p.img.hidden = false; p.img.src = src; }
  if (!src && p.img) { p.art.removeChild(p.img); p.img = null; }
}

// The one cover in use: its rev, its blob URL once loaded, and the one before, shown until then.
var coverImg = { rev: null, src: null, old: null, failed: 0 };
function coverSrc(r) {
  if (coverImg.rev !== r || (coverImg.failed && Date.now() - coverImg.failed > 5000)) loadCover(r);
  return coverImg.src || coverImg.old;
}

function loadCover(r) {
  var c = coverImg = { rev: r, src: null, old: coverImg.src || coverImg.old, failed: 0 }, sid = session;
  var ctl = new AbortController(), timer = setTimeout(function () { ctl.abort(); }, FETCH_MS);
  var done = function (blob) {
    clearTimeout(timer);
    if (coverImg !== c || sid !== session) return;
    if (blob) c.src = URL.createObjectURL(blob); else c.failed = Date.now();
    if (c.old) { URL.revokeObjectURL(c.old); c.old = null; } // a failed one shows the symbol, not the last track's cover
    repaint();
  };
  // Not no-store: a rev's bytes never change, so the browser cache may answer.
  fetch('/api/cover/' + r, { headers: { Authorization: 'Bearer ' + token }, signal: ctl.signal })
    .then(function (res) { return res.status === 200 ? res.blob() : null; })
    .then(done, function () { done(null); });
}

function dropCover() {
  [coverImg.src, coverImg.old].forEach(function (u) { if (u) URL.revokeObjectURL(u); });
  coverImg = { rev: null, src: null, old: null, failed: 0 };
  appIcons.forEach(function (e) { if (e.src) URL.revokeObjectURL(e.src); });
  appIcons.clear();
}

// Mixer app icons by rev: fetched once each, like the cover. A failed one (the PC may briefly drop a rev) is tried
// again on a paint 5 s later. shortcut: kept for the session, a few KB per app ever seen; prune if that grows.
var appIcons = new Map(); // rev -> { src: blob URL | null, failed: ms }
function appIconSrc(r) {
  var e = appIcons.get(r);
  if (!e || (e.failed && Date.now() - e.failed > 5000)) e = loadAppIcon(r);
  return e.src;
}

function loadAppIcon(r) {
  var e = { src: null, failed: 0 }, sid = session;
  appIcons.set(r, e);
  var ctl = new AbortController(), timer = setTimeout(function () { ctl.abort(); }, FETCH_MS);
  var done = function (blob) {
    clearTimeout(timer);
    if (appIcons.get(r) !== e || sid !== session) return;
    if (blob) { e.src = URL.createObjectURL(blob); repaint(); } else e.failed = Date.now();
  };
  fetch('/api/app-icon/' + r, { headers: { Authorization: 'Bearer ' + token }, signal: ctl.signal })
    .then(function (res) { return res.status === 200 ? res.blob() : null; })
    .then(done, function () { done(null); });
  return e;
}

// The volume mixer: a player card (face, scaling, theme) with the Windows row fixed on top and a scrolling list of
// one row per app with an audio session (live `mixer`). Every row's line is a player volume bar (sl.mixer = its target).
function makeMixer(b) {
  var el = document.createElement('div');
  el.className = 'key player mixer';
  el.setAttribute('role', 'group');
  el.setAttribute('aria-label', b.label);
  var inner = span(faceOf(el, b), 'pl-in'); // laid out at --pl-w x --pl-h and scaled by --pl-s (layout)
  el.mx = { id: b.id, rows: Object.create(null) };
  el.mx.win = mxRow(el, 'windows', false);
  el.mx.win.el.classList.add('mx-win');
  inner.appendChild(el.mx.win.el);
  el.mx.list = span(inner, 'mx-list');
  el.mx.none = span(el.mx.list, 'mx-none', 'No app is playing sound'); // last in the list: rows go in before it, none take its place
  return el;
}

// One row: the icon is the mute button, then the name, then quieter, the bar, louder.
function mxRow(el, target, system) {
  var r = { el: document.createElement('span'), name: null };
  r.el.className = 'mx-row';
  r.el.setAttribute('role', 'group');
  var m = r.mute = document.createElement('button');
  m.type = 'button';
  m.className = 'pl-btn mx-mute';
  var ic = span(m, 'mx-ic');
  if (target === 'windows' || system) ic.appendChild(sym(target === 'windows' ? 'sound-high' : 'bell', 'pl-ic'));
  else {
    r.letter = span(ic, 'mx-letter');
    r.img = document.createElement('img');
    r.img.className = 'mx-img';
    r.img.alt = '';
    r.img.hidden = true;
    r.img.onerror = function () { r.bad = this.getAttribute('src'); this.hidden = true; r.letter.hidden = false; };
    ic.appendChild(r.img);
  }
  m.addEventListener('click', function () { mxMute(el, r, target); });
  r.el.appendChild(m);
  r.label = span(r.el, 'mx-name');
  r.label.setAttribute('aria-hidden', 'true'); // the row's group name says it
  var vol = span(r.el, 'pl-vol mx-vol'), vb = plBar(vol, 'Volume');
  vb.classList.add('sl-pill');
  vb.setAttribute('aria-valuemin', '0');
  vb.setAttribute('aria-valuemax', '100');
  r.sl = { el: vb, id: el.mx.id, value: null, release: false, fill: vb.fill, track: vb, cmd: 'volume', mixer: target };
  r.sl.pct = span(vb, 'sl-pct');
  r.sl.pct.setAttribute('aria-hidden', 'true');
  volButtons(vol, vb, r.sl);
  sliderInput(vb, r.sl);
  return r;
}

// The new mute state comes with the live update the PC sends before it answers, so a late answer cannot undo a newer one.
function mxMute(el, r, target) {
  press(r.mute, el.mx.id, false, { id: el.mx.id, cmd: 'mute', target: target });
}

// Rows are matched by id: gone ones go first (ending a gesture on them), then new ones go in at their place and
// the rest update in place; a row already in place is not moved, so its focus and pointer capture stay.
function paintMixer(el) {
  var mx = el.mx, apps = (liveState && liveState.mixer) || [], seen = Object.create(null), gone = false;
  paintMxRow(mx.win, 'Windows', liveState ? liveState.muted : null, null);
  apps.forEach(function (a) { seen[a.id] = true; });
  Object.keys(mx.rows).forEach(function (id) {
    if (seen[id]) return;
    var r = mx.rows[id];
    mx.list.removeChild(r.el);
    delete mx.rows[id];
    out.want = out.want.filter(function (w) { return w.g.sl !== r.sl; });
    if (drag && drag.sl === r.sl) { drag.halt = 'stop'; gone = true; }
  });
  var next = mx.list.firstChild;
  apps.forEach(function (a) {
    var r = mx.rows[a.id] || (mx.rows[a.id] = mxRow(el, a.id, a.system));
    if (r.el === next) next = next.nextSibling; else mx.list.insertBefore(r.el, next);
    paintMxRow(r, a.name, a.muted, a.icon);
  });
  // Only with no row at all (System sounds counts); not read yet: no claim either way.
  mx.none.hidden = !(liveState && liveState.mixer) || apps.length > 0;
  if (gone) endDrag(); // last: it repaints
}

function paintMxRow(r, name, muted, icon) {
  if (r.name !== name) {
    r.name = name;
    r.label.textContent = name;
    r.el.setAttribute('aria-label', name);
    if (r.letter) r.letter.textContent = (Array.from(name)[0] || '?').toUpperCase();
  }
  r.el.classList.toggle('is-muted', muted === true);
  if (muted == null) r.mute.removeAttribute('aria-pressed'); else r.mute.setAttribute('aria-pressed', String(muted));
  r.mute.setAttribute('aria-label', (muted ? 'Unmute ' : 'Mute ') + name);
  if (r.img) {
    var src = icon ? appIconSrc(icon) : null;
    if (src && r.img.getAttribute('src') !== src) r.img.src = src;
    r.img.hidden = !src || r.bad === src;
    r.letter.hidden = !r.img.hidden;
  }
  var on = shown(r.sl) != null;
  able(r.sl.el, on); able(r.sl.down, on); able(r.sl.up, on);
  paintVolume(r.sl);
}

// Ticks the shown position four times a second, only while a player is on screen and something plays.
var plTimer = 0;
function plClock() {
  var on = !document.hidden && !deck.hidden && !!(liveState && liveState.media && liveState.media.playing) && !!grid.querySelector('.player:not(.mixer)');
  if (on && !plTimer) {
    plTimer = setInterval(function () {
      plClock();
      if (plTimer) Array.prototype.forEach.call(grid.querySelectorAll('.player:not(.mixer)'), function (el) { paintProgress(el, true); });
    }, 250);
  } else if (!on && plTimer) {
    clearInterval(plTimer);
    plTimer = 0;
  }
}

// The sizes come from TapamoriPlayer.shape (player-core.js); this applies them.
function plShape(el, stack, w, h, part) {
  var s = TapamoriPlayer.shape(el.pl.cover, stack, w, h, part);
  if (el.pl.cover) {
    el.classList.toggle('pl-top', s.top);
    el.style.setProperty('--pl-side', s.side + 'px');
    el.style.setProperty('--pl-body', s.body + 'px');
  }
  el.classList.toggle('pl-narrow', !!s.narrow);
  el.classList.toggle('pl-tiny', s.narrow === 2);
  el.classList.toggle('pl-stack', stack);
  el.classList.toggle('pl-col', s.col);
  el.classList.toggle('pl-roomy', s.roomy);
  // Too narrow for five controls (and, Compact on one row, a title beside them): shuffle and repeat step aside.
  var five = stack ? 284 : s.roomy ? 448 : 328, room = el.pl.cover ? s.body : w - (stack ? 24 : 32);
  if (!el.pl.cover && !s.col) room -= PL_TITLE_W;
  el.classList.toggle('pl-tight', room < five);
}

// A page key flips locally; the PC is never asked.
function activate(btn, b) {
  if (b.kind === 'page') showPage(b.page, true); else press(btn, b.id);
}

function tracks(e) { return gesture !== null && gesture.pointerId === e.pointerId; }

// getBoundingClientRect includes the grid's 180 ms slide transform, so the current rect is the hit area.
function inside(btn, e) {
  var rect = btn.getBoundingClientRect();
  return e.clientX >= rect.left && e.clientX <= rect.right && e.clientY >= rect.top && e.clientY <= rect.bottom;
}

// Touch pointers are implicitly captured, so leaving the key shows up only as moves outside its rect.
window.addEventListener('pointermove', function (e) {
  if (tracks(e) && gesture.live && !inside(gesture.btn, e)) stopHold();
});
window.addEventListener('pointerup', function (e) {
  if (!tracks(e)) return;
  // A repeat key on a paged deck has fired nothing until its first interval tick, so a quick tap fires here.
  var g = gesture, tap = g.live && !g.b.hold && (!g.b.repeat || !g.held) && inside(g.btn, e);
  endGesture();
  // Taps fire on release, only if the touch never left the key and was not cancelled (e.g. by a scroll).
  if (tap) activate(g.btn, g.b);
});
window.addEventListener('pointercancel', function (e) { if (tracks(e)) endGesture(); });

// Stops the key's press/repeat but keeps tracking the pointer until it is released.
function stopHold() {
  if (!gesture || !gesture.live) return;
  gesture.live = false;
  clearInterval(gesture.timer);
  gesture.btn.classList.remove('is-down');
  if (gesture.b.hold) holdSend(gesture, 'up');
}

// A hold gesture's own id: the PC lets go of a key only for the up of the gesture that holds it, so a late up
// from an old deck cannot release a newer hold on the same key.
function holdToken() {
  var a = new Uint8Array(8);
  crypto.getRandomValues(a);
  return Array.prototype.map.call(a, function (x) { return (x + 256).toString(16).slice(1); }).join('');
}

// Hold key down/up go out in order on the rev the finger went down on ("up" is accepted with a stale rev).
function holdSend(g, cmd) {
  g.chain = g.chain.then(async function () {
    if (cmd === 'down' && !g.live) return;
    var r = await api('POST', '/api/press', { id: g.b.id, cmd: cmd, hold: g.hold }, g.rev, MEDIA_MS);
    if (cmd !== 'down' || stale(r) || r.status === 200) return;
    if (!r.net) toast(r.status === 409 ? 'Deck changed – press again' : r.data.error || 'Request failed (HTTP ' + r.status + ')');
    if (r.status === 409) loadDeck();
    if (gesture === g) stopHold(); // not into errors: release and stop resending
  });
}

function endGesture() {
  stopHold();
  gesture = null;
}

async function tick(g, hold) {
  if (gesture !== g || !g.live || !g.btn.isConnected) { clearInterval(g.timer); return; }
  if (await press(g.btn, g.b.id, hold) === false && gesture === g) stopHold();
}

// The volume slider: a full-row key with a quieter and a louder button around the line; the value follows the finger's x
// on the line. Its label is the slider's accessible name; the percentage rides above the knob.
// Record: its own value, shown instead of the live one while it is being set (null = live).
function makeSlider(b) {
  var el = document.createElement('div');
  el.className = 'key slider';
  el.setAttribute('role', 'group');
  el.setAttribute('aria-label', b.label);
  var f = faceOf(el, b);
  var bar = document.createElement('span');
  bar.className = 'sl-bar sl-pill';
  var sl = el.sl = { el: bar, box: el, id: b.id, value: null, release: false };
  if (b.kind === 'obs_volume') sl.obs = b.target; // an OBS input: its value is the fader position of the live dB
  volButtons(f, bar, sl);
  bar.tabIndex = 0;
  bar.setAttribute('role', 'slider');
  bar.setAttribute('aria-label', b.label);
  bar.setAttribute('aria-valuemin', '0');
  bar.setAttribute('aria-valuemax', '100');
  sl.track = span(bar, 'pl-track');
  sl.fill = span(sl.track, 'pl-fill');
  sl.pct = span(bar, 'sl-pct');
  sl.pct.setAttribute('aria-hidden', 'true');
  sliderInput(bar, sl);
  return el;
}

// Quieter, the bar, louder: a tap steps STEP, holding repeats. The bar goes between the two buttons.
function volButtons(parent, bar, sl) {
  sl.down = volButton(parent, sl, -STEP, 'Quieter', 'sound-min');
  parent.appendChild(bar);
  sl.up = volButton(parent, sl, STEP, 'Louder', 'sound-high');
}

function volButton(parent, sl, d, label, icon) {
  var c = document.createElement('button'), hold = null;
  c.type = 'button';
  c.className = 'sl-btn';
  c.setAttribute('aria-label', label);
  c.appendChild(sym(icon, 'pl-ic'));
  // A touch is a tap (one step on release), a hold (steps from HOLD_DELAY_MS on) or a scroll (pointercancel: nothing).
  // The whole hold keeps the session, deck and app it started on, like a drag of the bar.
  var stop = function () { if (hold) { clearTimeout(hold.timer); clearInterval(hold.timer); } hold = null; c.classList.remove('is-down'); };
  var step = function (h) {
    if (hold !== h || h.g.halt || pcLocked() || !c.isConnected || h.g.target !== appTarget(sl)) { stop(); return; } // failed, locked, redrawn, or another app took over
    h.stepped = true;
    volStep(h.g, d);
  };
  c.addEventListener('pointerdown', function (e) {
    if (e.button > 0 || drag) return;
    stop();
    var h = hold = { g: { sl: sl, sid: session, rev: rev, target: appTarget(sl), halt: null }, stepped: false, timer: 0 };
    c.classList.add('is-down');
    h.timer = setTimeout(function () { step(h); if (hold === h) h.timer = setInterval(function () { step(h); }, REPEAT_MS); }, HOLD_DELAY_MS);
  });
  // Touches stay captured by the button, so a finger that slides off it cancels the tap or the hold.
  c.addEventListener('pointermove', function (e) { if (hold && !inside(c, e)) stop(); });
  c.addEventListener('pointerup', function (e) { var h = hold; if (h && !h.stepped && inside(c, e)) step(h); stop(); });
  ['pointercancel', 'pointerleave'].forEach(function (t) { c.addEventListener(t, stop); });
  c.addEventListener('click', function (e) { if (e.detail === 0) volStep({ sl: sl, sid: session, rev: rev, target: appTarget(sl), halt: null }, d); }); // keyboard
  parent.appendChild(c);
  return c;
}

// g: the gesture the step belongs to (see slideTo).
function volStep(g, d) {
  var sl = g.sl, cur = shown(sl);
  if (cur == null || sl.el.getAttribute('aria-disabled') === 'true') return; // no live value: a step from a guess would set a random volume
  slideTo(g, Math.max(0, Math.min(100, cur + d)));
}

// Drag, tap and arrow keys of a volume slider; el is its hit area.
function sliderInput(el, sl) {
  // Nothing is sent yet: the touch becomes a drag, a tap or a scroll (see the window listeners).
  el.addEventListener('pointerdown', function (e) {
    if (e.button > 0 || drag || el.getAttribute('aria-disabled') === 'true') return;
    try { el.setPointerCapture(e.pointerId); } catch (x) { /* window listeners still see the moves */ }
    // Like a tap, it keeps the session and deck it was touched on.
    drag = { sl: sl, pointerId: e.pointerId, x0: e.clientX, y0: e.clientY, axis: null, sid: session, rev: rev, target: appTarget(sl), halt: null };
    el.classList.add('is-down');
  });
  el.addEventListener('keydown', function (e) {
    var d = { ArrowRight: STEP, ArrowUp: STEP, ArrowLeft: -STEP, ArrowDown: -STEP }[e.key];
    if (!d || drag) return;
    e.preventDefault();
    var cur = shown(sl);
    if (cur == null) return; // no live value yet: a step from a guess would set a random volume
    slideTo({ sl: sl, sid: session, rev: rev, target: appTarget(sl), halt: null }, Math.max(0, Math.min(100, cur + d)));
  });
}

// A player bar's gesture keeps the app it started on, so it never sets another app's volume; null for other sliders.
function appTarget(sl) {
  return sl.app && liveState && liveState.media ? liveState.media.target : null;
}

// The value under the finger on the drawn line, so the knob lands under it.
function valueAt(sl, e) {
  var r = sl.track.getBoundingClientRect();
  return Math.round(Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * 100);
}

// A player's bar shows the playing app's volume, a mixer row its app's, every other slider the PC's.
function shown(sl) {
  if (sl.value !== null && (!sl.app || sl.valueTarget === appTarget(sl))) return sl.value; // another app's value is not this one's
  if (!liveState) return null;
  if (sl.obs !== undefined) { var db = obsDb(sl); return db === null ? null : Math.round(ObsCore.dbToDef(db) * 100); }
  if (sl.mixer && sl.mixer !== 'windows') { var a = mixApp(sl.mixer); return a ? a.volume : null; }
  return sl.app ? (liveState.media ? liveState.media.appVolume : null) : liveState.volume;
}

// The live dB of an OBS slider's input, or null (OBS offline or the input not read yet).
function obsDb(sl) {
  var db = liveState && liveState.obs ? liveState.obs.volumes[sl.obs] : undefined;
  return typeof db === 'number' ? db : null;
}

function paintSlider(sl) {
  var v = shown(sl), text = v + '%';
  if (v != null && sl.obs !== undefined) { // its own value while being set, else OBS's exact dB
    var live = sl.value === null ? obsDb(sl) : null;
    text = ObsCore.label(live !== null ? live : ObsCore.defToDb(v / 100));
  }
  sl.fill.hidden = v == null;
  sl.fill.style.width = v + '%';
  sl.pct.hidden = v == null;
  if (v != null) { sl.pct.textContent = text; sl.pct.style.left = v + '%'; }
  if (v == null) sl.el.removeAttribute('aria-valuenow'); else sl.el.setAttribute('aria-valuenow', v);
  sl.el.setAttribute('aria-valuetext', v == null ? 'Unknown' : text);
}

// This slider is being dragged, or a value of its own waits or is on the wire.
function busy(sl) {
  return (drag !== null && drag.sl === sl) || out.want.some(function (w) { return w.g.sl === sl; }) || (out.cur !== null && out.cur.sl === sl);
}

function dragging(e) { return drag !== null && e.pointerId === drag.pointerId; }

// The first DRAG_PX of movement decide: mostly horizontal drags the slider, anything else is left to scrolling.
window.addEventListener('pointermove', function (e) {
  if (!dragging(e)) return;
  if (!drag.axis) {
    var dx = Math.abs(e.clientX - drag.x0), dy = Math.abs(e.clientY - drag.y0);
    if (Math.max(dx, dy) < DRAG_PX) return;
    drag.axis = dx > dy ? 'x' : 'y';
    if (drag.axis === 'y') drag.sl.el.classList.remove('is-down');
  }
  if (drag.axis === 'x' && drag.sl.el.isConnected) slideTo(drag, valueAt(drag.sl, e));
});
window.addEventListener('pointerup', function (e) {
  if (!dragging(e)) return;
  // A tap jumps to the finger; a drag ends exactly where the finger lifted.
  if (drag.axis !== 'y' && drag.sl.el.isConnected) slideTo(drag, valueAt(drag.sl, e));
  endDrag();
});
window.addEventListener('pointercancel', function (e) { if (dragging(e)) endDrag(); });

// Release: the last value always goes out (unless sending was halted), then the live value takes over again.
function endDrag() {
  var g = drag;
  if (!g) return;
  drag = null;
  g.sl.el.classList.remove('is-down');
  if (g.halt === 'deck') { toast('Deck changed – tap again'); loadDeck(); }
  pump();
}

// g: the drag or key press that set the value.
function slideTo(g, v) {
  g.sl.value = v;
  g.sl.valueTarget = g.target;
  paintSlider(g.sl);
  if (g.halt || (g.sl.app && g.target === null)) return;
  clearTimeout(out.expire);
  // Replaces a value for the same target still waiting to go out.
  var key = ObsCore.slideKey(g.sl, g.target);
  out.want = out.want.filter(function (w) { return ObsCore.slideKey(w.g.sl, w.g.target) !== key; });
  out.want.push({ g: g, v: v });
  pump();
}

// Slider values bypass the tap queue: one request at a time, the newest value waits,
// at most one send per SLIDE_MS while dragging, none after a failure until release.
async function pump() {
  clearTimeout(out.timer);
  if (out.cur) return;
  var w = out.want[0];
  if (!w) {
    repaint(); // nothing left to send: sliders that are done may show live again
    // The PC pushes no change when the volume ends where it was (e.g. rounding), so the sent value must not stay forever.
    if (!drag) {
      clearTimeout(out.expire);
      out.expire = setTimeout(function () {
        releaseSliders();
        repaint();
      }, OPTIMISTIC_MS);
    }
    return;
  }
  var wait = out.last + SLIDE_MS - Date.now();
  if (w.g === drag && wait > 0) { out.timer = setTimeout(pump, wait); return; }
  out.want.shift();
  var sl = w.g.sl;
  if (w.g.sid !== session || pollTimer) { sl.release = true; pump(); return; } // unpaired or offline meanwhile
  out.cur = w.g;
  out.last = Date.now();
  sl.release = false; // live news from before this send may predate it
  var body = { id: sl.id, value: w.v };
  if (sl.cmd) body.cmd = sl.cmd;
  if (sl.app) body.target = w.g.target;
  if (sl.mixer) body.target = sl.mixer;
  var r = await api('POST', '/api/press', body, w.g.rev, sl.mixer ? MEDIA_MS : undefined); // the PC allows a mixer write 5 s
  out.cur = null;
  if (!stale(r) && (r.net || r.status !== 200)) {
    sl.release = true; // the value did not (surely) take: show live again
    if (!w.g.halt) w.g.halt = 'stop'; // a held quieter / louder button stops too (a drag's halt may still change below)
    if (r.status === 412) {
      // The player shows another app now, or a mixer row's app closed (its row goes with the next live update):
      // this gesture quietly stops.
      out.want = out.want.filter(function (x) { return x.g !== w.g; });
      if (drag === w.g) drag.halt = 'stop';
    } else if (r.net || r.status === 409) {
      // The PC or the deck is gone: everything queued is void, and the finger still down waits for release.
      out.want = [];
      if (drag) drag.halt = r.status === 409 ? 'deck' : 'stop';
      if (r.timeout) { flash(sl.box || sl.el, false); toast('No answer from the PC – the volume may still have changed'); }
      else if (r.net) goOffline();
      else if (!drag) { toast('Deck changed – tap again'); loadDeck(); }
    } else {
      // Only this gesture failed: drop its own work, a newer gesture keeps going.
      out.want = out.want.filter(function (x) { return x.g !== w.g; });
      if (drag === w.g) drag.halt = 'stop';
      flash(sl.box || sl.el, false);
      toast(r.data.error || 'Request failed (HTTP ' + r.status + ')');
    }
  }
  pump();
}

// Resolves true when the PC ran the action, false on failure, null when skipped or stale.
// Taps queue in order and keep the deck revision they were made on (a changed deck answers 409);
// hold ticks skip while anything is queued and retry next tick.
// body: what to send, by default { id }.
function press(btn, id, hold, body) {
  if (hold && inflight) return Promise.resolve(null);
  var tap = { sid: session, gen: pressGen, rev: rev, key: rev + ' ' + id, body: body || { id: id } };
  if (btn.kind === 'multi') {
    // The PC runs one macro at a time: any macro tap meanwhile would only earn a 429, or run twice once queued.
    if (pendingMacro) { toast('Macro is still running'); return Promise.resolve(null); }
    pendingMacro = tap.key;
    running(btn, true);
  }
  inflight++;
  var p = pressQueue.then(function () { return send(btn, id, tap); });
  pressQueue = p.catch(function () {});
  return p;
}

// The macro press this device has queued or sent, as "rev id", or null. Only that rev's key pulses:
// after a redraw with a new rev the same id may be another macro. Not persisted.
var pendingMacro = null;

function endRunning(btn, key) {
  if (btn.kind !== 'multi') return;
  if (pendingMacro === key) pendingMacro = null;
  running(btn, false);
  // The deck may have been redrawn since the tap: the key on screen is another element now.
  Array.prototype.forEach.call(grid.children, function (el) { if (el.runKey === key) running(el, false); });
}

// A running macro key: dashed edge, and busy for assistive tech until its answer arrives.
function running(el, on) {
  el.classList.toggle('is-running', on);
  if (on) el.setAttribute('aria-busy', 'true'); else el.removeAttribute('aria-busy');
}

async function send(btn, id, tap) {
  // Unpaired, offline or timed out while queued: drop it.
  if (tap.sid !== session || tap.gen !== pressGen || pollTimer) { inflight--; endRunning(btn, tap.key); return null; }
  // The deck was redrawn meanwhile (a 409 or heartbeat): the id may mean another key now.
  if (tap.rev !== rev) { inflight--; endRunning(btn, tap.key); toast('Deck changed – tap again'); return false; }
  var media = btn.kind === 'now_playing' || tap.body.cmd !== undefined; // only player commands carry a cmd here
  var r = await api('POST', '/api/press', tap.body, tap.rev, btn.kind === 'multi' ? MACRO_MS : media ? MEDIA_MS : undefined);
  inflight--;
  endRunning(btn, tap.key);
  if (stale(r)) return null;
  if (r.status === 412 && tap.body.cmd === 'mute') return null; // a mixer app closed: its row goes with the next live update
  // No retry: the PC may have run it already. A stopped PC is caught by the heartbeat.
  // The action may still be running, so later taps must not overtake it: drop the queue.
  if (r.timeout) { pressGen++; stopHold(); flash(btn, false); toast('No answer from the PC – the action may still have run'); return false; }
  if (r.net) { goOffline(); return false; }
  // A macro stopped part way: earlier steps ran, so no "tap again"; show which step failed.
  var stopped = r.status === 409 && typeof r.data.error === 'string' && r.data.error.indexOf('Step ') === 0;
  if (r.status === 409 && !stopped) { toast('Deck changed – tap again'); loadDeck(); return false; }
  if (stopped) heartbeat(); // redraws only if the deck changed, so the red flash usually stays
  var ok = r.status === 200;
  flash(btn, ok);
  if (!ok) toast(r.data.error || 'Request failed (HTTP ' + r.status + ')');
  return ok;
}

function flash(btn, ok) {
  // The deck may have been redrawn while the request ran: blink the same key on screen, else nothing.
  if (!btn.isConnected) {
    var k = btn.runKey;
    btn = k === undefined ? null : Array.prototype.find.call(grid.children, function (el) { return el.runKey === k; });
    if (!btn) return;
  }
  btn.classList.remove('is-ok', 'is-err');
  btn.classList.add(ok ? 'is-ok' : 'is-err');
  clearTimeout(btn.flashTimer);
  btn.flashTimer = setTimeout(function () { btn.classList.remove('is-ok', 'is-err'); }, ok ? 700 : 1400);
}

function toast(msg) {
  toastEl.textContent = msg;
  toastEl.classList.add('is-shown');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(function () { toastEl.classList.remove('is-shown'); }, 3500);
}

// Keys sit on the PC's grid cells (row, col, w, h). Columns are capped so every key stays >= 44px wide; when that
// cuts the page's columns the keys flow in reading order instead (TapamoriGrid.flow).
// Rows fill the viewport when they fit, up to KEY_ASPECT x the key width; otherwise each keeps
// --key-min and the deck scrolls. A page without placed keys that uses fewer columns than it has keeps the key width
// and is centered (CSS centers the grid both ways), as in v0.12; a page with placed keys keeps its empty columns, as in the editor.
function layout() {
  if (deck.hidden || !buttonCount) return;
  var ds = getComputedStyle(deck), gs = getComputedStyle(grid);
  var gap = parseFloat(gs.columnGap) || 0;
  var width = grid.clientWidth;
  var cols = Math.max(1, Math.min(columns, Math.floor((width + gap) / (MIN_KEY_W + gap))));
  var min = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--key-min')) || 96;
  var cells = cols < columns ? TapamoriGrid.flow(placed, cols) : placed;
  var rows = TapamoriGrid.rows(cells), used = 0;
  cells.forEach(function (c) { used = Math.max(used, c.col + c.w - 1); });
  var availH = deck.clientHeight - parseFloat(ds.paddingTop) - parseFloat(ds.paddingBottom);
  var colW = (width - gap * (cols - 1)) / cols;
  var players = [];
  Array.prototype.forEach.call(grid.children, function (el, i) { if (el.pl) players.push(i); });
  // Only full-width keys with a Cover player: no key to keep from stretching, so the cover takes the whole height.
  var aspect = players.some(function (i) { return grid.children[i].pl.cover; }) && cells.every(function (c) { return c.w >= cols; }) ? Infinity : KEY_ASPECT;
  var rowH = Math.max(min, Math.min(Math.floor(colW * aspect), Math.floor((availH - gap * (rows - 1)) / rows)));
  var spanW = function (c) { return colW * c.w + gap * (c.w - 1); };
  var spanH = function (c) { return rowH * c.h + gap * (c.h - 1); };
  // A player of any size scales its content to its card (TapamoriPlayer.fit), so rows never grow for it.
  players.forEach(function (i) {
    var c = cells[i], el = grid.children[i], part = c.w < cols, f = TapamoriPlayer.fit(el.pl.cover, spanW(c), spanH(c), part);
    plShape(el, f.stack, f.w, f.h, part);
    el.style.setProperty('--pl-w', f.w + 'px');
    el.style.setProperty('--pl-h', f.h + 'px');
    el.style.setProperty('--pl-s', String(f.s));
  });
  var icon = function (w, h) { return Math.round(Math.max(22, Math.min(72, Math.min(h * 0.34, w * 0.42)))); };
  Array.prototype.forEach.call(grid.children, function (el, i) {
    var c = cells[i];
    el.style.gridRow = c.row + ' / span ' + c.h;
    el.style.gridColumn = c.col + ' / span ' + c.w;
    // A bigger key scales its icon and tile value with its own size; sliders and players keep the grid's.
    if (el.classList.contains('slider')) el.classList.toggle('sl-tight', spanW(c) < SL_BUTTONS_W); // too narrow for quieter / louder: the bar alone
    if (el.mx) {
      // The rows are laid out at least MX_W wide and the whole card scales down onto a narrower one.
      var w = Math.max(spanW(c), MX_W), s = Math.max(0.1, Math.min(1, spanW(c) / MX_W));
      el.style.setProperty('--pl-w', w + 'px');
      el.style.setProperty('--pl-h', spanH(c) / s + 'px');
      el.style.setProperty('--pl-s', String(s));
      el.classList.toggle('pl-narrow', w < MX_BUTTONS_W); // quieter / louder step aside, as on a narrow player
    }
    if (el.classList.contains('slider') || el.pl || el.mx || c.w * c.h === 1) el.style.removeProperty('--icon');
    else el.style.setProperty('--icon', icon(spanW(c), spanH(c)) + 'px');
  });
  grid.style.setProperty('--cols', free && cols === columns ? columns : used);
  grid.style.setProperty('--col', colW + 'px');
  grid.style.setProperty('--row', rowH + 'px');
  grid.style.setProperty('--icon', icon(colW, rowH) + 'px');
}

async function submitPair() {
  var code = codeInput.value.replace(/\D/g, '');
  if (code.length !== 6) { pairMsg.textContent = 'Enter all 6 digits.'; return; }
  pairGo.disabled = true;
  var r = await api('POST', '/api/pair', { code: code, device: deviceKind(), standalone: isStandalone() });
  pairGo.disabled = false;
  if (stale(r)) return;
  if (r.net) { goOffline(); return; }
  if (r.status === 200 && typeof r.data.token === 'string' && /^[0-9a-f]{64}$/.test(r.data.token)) {
    setToken(r.data.token);
    codeInput.value = '';
    pairMsg.textContent = '';
    codeInput.blur();
    loadDeck();
    return;
  }
  if (r.status === 401) pairMsg.textContent = 'Wrong code';
  else if (r.status === 200) pairMsg.textContent = 'Pairing failed: unexpected reply from the PC';
  else if (r.status === 429) pairMsg.textContent = 'Too many attempts. Try again in ' + r.data.retry_after + ' s.';
  else pairMsg.textContent = r.data.error || 'Pairing failed (HTTP ' + r.status + ')';
  codeInput.select();
}

pairForm.addEventListener('submit', function (e) { e.preventDefault(); submitPair(); });
codeInput.addEventListener('input', function () {
  var digits = codeInput.value.replace(/\D/g, '').slice(0, 6);
  if (digits !== codeInput.value) codeInput.value = digits;
  if (digits.length === 6 && !pairGo.disabled) submitPair();
});

// Swipe: a mostly horizontal move of SWIPE_PX anywhere on the deck (not from a slider) flips one page.
deck.addEventListener('pointerdown', function (e) {
  if (e.isPrimary && swipe && swipe.pointerType === e.pointerType) swipe = null; // a lost pointerup must not lock swiping
  if (pages.length < 2 || e.button > 0 || swipe || e.target.closest('.slider, .pl-drag, .sl-btn')) return;
  swipe = { pointerId: e.pointerId, pointerType: e.pointerType, x0: e.clientX, y0: e.clientY };
});
window.addEventListener('pointermove', function (e) {
  if (!swipe || swipe.pointerId !== e.pointerId) return;
  var dx = e.clientX - swipe.x0, dy = e.clientY - swipe.y0;
  if (Math.abs(dx) < SWIPE_PX || Math.abs(dx) <= Math.abs(dy)) return;
  swipe = null; // one flip per gesture
  if (tracks(e)) stopHold(); // the touch became a swipe: no tap, no more repeats
  flip(dx < 0 ? 1 : -1);
});
['pointerup', 'pointercancel'].forEach(function (t) {
  window.addEventListener(t, function (e) { if (swipe && swipe.pointerId === e.pointerId) swipe = null; });
});

window.addEventListener('blur', function () { endGesture(); endDrag(); swipe = null; });
window.addEventListener('resize', layout);
window.addEventListener('pagehide', function () { endGesture(); });
document.addEventListener('visibilitychange', function () {
  if (document.hidden) { endGesture(); endDrag(); swipe = null; }
  else if (token && !pollTimer) loadDeck();
  clocks();
  keepAwake(awakeRule());
});
// Without a wake lock the video may only start from a gesture on iOS.
var gesturePending = false;
function firstGesture() {
  if (gesturePending || deck.hidden || pollTimer || pcLocked()) return;
  var p = keepAwake(true, true);
  var done = function () { ['pointerdown', 'touchend', 'click'].forEach(function (t) { deck.removeEventListener(t, firstGesture, true); }); };
  if (!p) { done(); return; } // wake lock: nothing needs a gesture
  gesturePending = true;
  // a rejected play() keeps the listeners, so the next touchend or click tries again
  p.then(done, function () {}).then(function () { gesturePending = false; });
}
['pointerdown', 'touchend', 'click'].forEach(function (t) { deck.addEventListener(t, firstGesture, { capture: true, passive: true }); });
document.addEventListener('contextmenu', function (e) { e.preventDefault(); });
// Where `inert` is missing: keyboard and Switch Control clicks on a locked deck or its page tabs do nothing.
['click', 'keydown'].forEach(function (t) {
  document.addEventListener(t, function (e) {
    if (pcLocked() && (deck.contains(e.target) || pagesNav.contains(e.target))) { e.preventDefault(); e.stopPropagation(); }
  }, true);
});
setInterval(heartbeat, HEARTBEAT_MS);

if (token) loadDeck(); else show('pair');
