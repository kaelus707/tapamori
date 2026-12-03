// Tapamori touch UI. Plain ES2018 for iPadOS 13+ Safari (first with Pointer Events); no innerHTML with config data.
'use strict';

var TOKEN_KEY = 'tapamori.token';
var REPEAT_MS = 150;
var RECONNECT_MS = 3000;
var HEARTBEAT_MS = 5000; // a stopped PC shows as offline without waiting for a tap
var FETCH_MS = 4000;     // deadline for every request
var MIN_KEY_W = 44; // Apple's minimum touch target, in CSS px (= pt)
var KEY_ASPECT = 1.15; // max key height / width, so a few buttons don't stretch into slabs
var LIVE_MIN_MS = 1000, LIVE_MAX_MS = 10000; // live socket reconnect backoff
var SLIDE_MS = 100;  // slider: at most one value per this while dragging
var STEP = 5;        // slider: arrow key step

var $ = function (id) { return document.getElementById(id); };
var bar = $('bar'), deck = $('deck'), grid = $('grid'), empty = $('empty');
var pairForm = $('pair'), codeInput = $('code'), pairMsg = $('pair-msg'), pairGo = $('pair-go'), pairNote = $('pair-note');
var offline = $('offline'), toastEl = $('toast');

// Storage can be blocked (Safari settings); the token then lives only as long as this page.
function remember(fn) {
  try { return fn(localStorage); } catch (e) { pairNote.hidden = false; return null; }
}

var token = remember(function (s) { return s.getItem(TOKEN_KEY); });
var rev = '';         // revision of the rendered deck, sent with every press
var beating = false;  // a heartbeat request is pending
var session = 0;      // bumped on every token change; replies to an older session are ignored
var gesture = null;   // the one tracked pointer, owned until its up/cancel: { pointerId, pointerType, btn, b, live, timer }
var inflight = 0;     // presses queued or on the wire; while > 0 repeat ticks are skipped (taps still queue)
var pressQueue = Promise.resolve(); // taps run one after another, in tap order
var pressGen = 0;     // bumped when queued taps must not run any more (offline, timeout)
var deckReq = 0, deckSeen = 0; // deck request ids: last started, newest valid reply accepted
var pollTimer = 0;    // the one offline reconnect poll; non-zero while scheduled or in flight
var loaded = false;   // a deck has been drawn at least once
var buttonCount = 0, columns = 5, kinds = [];
var live = null;      // the current live socket; events from any other (older) socket are ignored
var liveTimer = 0, liveDelay = LIVE_MIN_MS;
var liveState = null; // { volume, muted, playing } from the open socket; null = neutral
var drag = null;      // the slider record being dragged, see makeSlider
var lastDown = 0, toastTimer = 0;

function show(view) {
  deck.hidden = view !== 'deck';
  pairForm.hidden = view !== 'pair';
  if (view === 'pair') { bar.hidden = true; codeInput.focus(); }
}

function setToken(t) {
  token = t;
  session++;
  remember(function (s) { if (t) s.setItem(TOKEN_KEY, t); else s.removeItem(TOKEN_KEY); });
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
  ws.onopen = function () { if (live === ws) ws.send(JSON.stringify({ token: tok })); };
  ws.onmessage = function (e) {
    if (live !== ws) return;
    var s;
    try { s = JSON.parse(e.data); } catch (x) { return; }
    if (!s || typeof s !== 'object') return;
    liveDelay = LIVE_MIN_MS;
    setLive(s);
  };
  ws.onclose = function (e) {
    if (live !== ws) return;
    live = null;
    setLive(null);
    if (e.code === 4001) unpair(); else liveRetry();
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
  live = null; // before close(): its close event must not act
  if (ws) ws.close();
  setLive(null);
}

function setLive(s) {
  var bool = function (v) { return typeof v === 'boolean' ? v : null; };
  liveState = s && {
    volume: Number.isInteger(s.volume) && s.volume >= 0 && s.volume <= 100 ? s.volume : null,
    muted: bool(s.muted),
    playing: bool(s.playing)
  };
  Array.prototype.forEach.call(grid.children, paintKey);
}

// Shows the live state on a key that has one; unknown values and no socket look neutral.
function paintKey(el) {
  var s = liveState || {}, k = el.kind;
  if (k === 'mute' || k === 'play_pause') {
    var on = k === 'mute' ? s.muted : s.playing;
    el.classList.toggle('is-on', on === true);
    if (on == null) el.removeAttribute('aria-pressed'); else el.setAttribute('aria-pressed', String(on));
  } else if (k === 'volume_up' || k === 'volume_down') {
    var v = s.volume;
    el.level.hidden = v == null;
    if (v == null) { el.removeAttribute('aria-label'); return; }
    el.level.firstChild.style.width = v + '%';
    el.setAttribute('aria-label', el.label + ', Volume ' + v + '%');
  } else if (k === 'volume') {
    var sl = el.sl;
    if (sl.value !== null && idle(sl)) sl.value = null; // released and settled: the live value takes over again
    paintSlider(sl);
  }
}

// Never throws. Returns { net: true, timeout } on a transport failure or missed deadline, else { status, data };
// both carry the session and token they were sent with, so handlers can check stale(r) right before any side effect.
async function api(method, path, body, deckRev) {
  var sid = session, sent = token;
  var headers = {};
  if (sent) headers.Authorization = 'Bearer ' + sent;
  if (body) headers['Content-Type'] = 'application/json';
  if (deckRev) headers['X-Deck-Rev'] = deckRev;
  var ctl = new AbortController();
  var timer = setTimeout(function () { ctl.abort(); }, FETCH_MS);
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
  pressGen++; // taps queued before the outage are not replayed after reconnecting
  if (pollTimer) return;
  offline.hidden = false;
  pollTimer = setTimeout(poll, RECONNECT_MS);
}

function stopPoll() {
  clearTimeout(pollTimer);
  pollTimer = 0;
  offline.hidden = true;
}

async function poll() {
  var r = await getDeck();
  if (stale(r)) return; // cancelled meanwhile; whoever cancelled owns the state now
  if (r.net) { pollTimer = setTimeout(poll, RECONNECT_MS); return; }
  // Reachable again. Without any deck yet, an HTTP error keeps retrying (its message is toasted).
  if (r.status === 401 || applyDeck(r) || loaded) stopPoll();
  else pollTimer = setTimeout(poll, RECONNECT_MS);
}

async function loadDeck() {
  var r = await getDeck();
  if (stale(r) || r.superseded) return; // the newer request owns the result
  if (r.net) { goOffline(); return; }
  if (!applyDeck(r) && !loaded) goOffline(); // nothing to show yet: keep retrying
}

// Tags the reply when a newer one was already accepted (replies can arrive out of order).
async function getDeck() {
  var n = ++deckReq;
  var r = await api('GET', '/api/deck');
  r.superseded = n < deckSeen; // a newer reply is already accepted; older ones must not redraw over it
  if (!r.superseded && r.status === 200 && validDeck(r.data)) deckSeen = n;
  return r;
}

// While the deck is on screen, check the PC is still there; redraw only when the deck changed.
async function heartbeat() {
  if (beating || pollTimer || !token || deck.hidden || document.hidden) return;
  beating = true;
  var r = await getDeck();
  beating = false;
  if (stale(r) || r.superseded || pollTimer) return;
  if (r.net) { goOffline(); return; }
  if (r.status === 200 && validDeck(r.data) && r.data.rev === rev) { setBanner(r.data.error); return; } // error can change without a new rev
  applyDeck(r);
}

// Draws the deck if the reply is a valid one; otherwise toasts and leaves the current grid alone.
function applyDeck(r) {
  if (r.status === 200 && validDeck(r.data)) { render(r.data); return true; }
  toast(r.data.error || (r.status === 200 ? 'Unexpected reply from the PC' : 'Could not load the deck (HTTP ' + r.status + ')'));
  return false;
}

function validDeck(d) {
  var str = function (v) { return typeof v === 'string'; };
  return d && typeof d.columns === 'number' && d.columns >= 1 && (d.error == null || str(d.error)) && str(d.rev) &&
    Array.isArray(d.buttons) && d.buttons.every(function (b) {
      return b !== null && typeof b === 'object' && Number.isInteger(b.id) && b.id >= 0 && str(b.label) && str(b.icon) &&
        typeof b.repeat === 'boolean' && (b.color === null || str(b.color)) && (b.kind === null || str(b.kind));
    });
}

function unpair() {
  stopHold();
  setToken(null);
  show('pair');
}

function render(d) {
  stopHold(); // its key is about to be replaced; the finger stays owned until its up/cancel reaches window
  loaded = true;
  rev = d.rev;
  setBanner(d.error);
  columns = d.columns;
  buttonCount = d.buttons.length;
  kinds = d.buttons.map(function (b) { return b.kind; });
  grid.textContent = '';
  d.buttons.forEach(function (b) {
    var el = b.kind === 'volume' ? makeSlider(b) : makeKey(b);
    grid.appendChild(el);
    paintKey(el);
  });
  empty.hidden = buttonCount > 0;
  show('deck');
  layout();
  liveConnect(); // the PC just answered, so a pending reconnect need not wait out its backoff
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

// Accent, icon and label, shared by keys and the slider.
function face(el, b) {
  el.kind = b.kind;
  el.label = b.label;
  if (b.color) el.style.setProperty('--accent', b.color);
  // Short text ("OBS", "F1") reads heavier than an emoji at the same size.
  if (b.icon) span(el, /\p{Extended_Pictographic}/u.test(b.icon) ? 'icon' : 'icon is-text', b.icon).setAttribute('aria-hidden', 'true');
  span(el, 'label', b.label);
}

function makeKey(b) {
  var btn = document.createElement('button');
  btn.type = 'button';
  btn.className = 'key';
  face(btn, b);
  if (b.kind === 'mute') span(btn, 'dot').setAttribute('aria-hidden', 'true');
  if (b.kind === 'volume_up' || b.kind === 'volume_down') {
    btn.classList.add('has-level');
    btn.level = span(btn, 'level');
    btn.level.setAttribute('aria-hidden', 'true');
    span(btn.level, 'level-fill');
  }

  btn.addEventListener('pointerdown', function (e) {
    if (e.button > 0) return;
    // A primary pointer means no other pointer of its type is down, so a held one lost its up event.
    if (gesture && e.isPrimary && gesture.pointerType === e.pointerType) endGesture();
    if (gesture) return; // while any tracked pointer is down, no new gesture starts
    lastDown = Date.now();
    var g = gesture = { pointerId: e.pointerId, pointerType: e.pointerType, btn: btn, b: b, live: true, timer: 0 };
    btn.classList.add('is-down');
    if (b.repeat) {
      tick(g, false);
      g.timer = setInterval(function () { tick(g, true); }, REPEAT_MS);
    }
  });
  btn.addEventListener('pointerleave', function (e) { if (tracks(e)) stopHold(); });
  btn.addEventListener('lostpointercapture', function (e) { if (tracks(e)) endGesture(); });
  // Keyboard / switch control activation arrives as a click with no pointer press before it.
  btn.addEventListener('click', function (e) {
    if (e.detail === 0 && Date.now() - lastDown > 500) press(btn, b.id);
  });
  return btn;
}

function tracks(e) { return gesture !== null && gesture.pointerId === e.pointerId; }

// Keys are never transformed, so the current layout rect is the hit area.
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
  var g = gesture, tap = g.live && !g.b.repeat && inside(g.btn, e);
  endGesture();
  // Taps fire on release, only if the touch never left the key and was not cancelled (e.g. by a scroll).
  if (tap) press(g.btn, g.b.id);
});
window.addEventListener('pointercancel', function (e) { if (tracks(e)) endGesture(); });

// Stops the key's press/repeat but keeps tracking the pointer until it is released.
function stopHold() {
  if (!gesture || !gesture.live) return;
  gesture.live = false;
  clearInterval(gesture.timer);
  gesture.btn.classList.remove('is-down');
}

function endGesture() {
  stopHold();
  gesture = null;
}

async function tick(g, hold) {
  if (gesture !== g || !g.live || !g.btn.isConnected) { clearInterval(g.timer); return; }
  if (await press(g.btn, g.b.id, hold) === false && gesture === g) stopHold();
}

// The volume slider: a full-row key whose value follows the finger's x position.
// Record: own value shown instead of the live one (null = live), the drag's pointer, and the sender's state.
function makeSlider(b) {
  var el = document.createElement('div');
  el.className = 'key slider';
  el.tabIndex = 0;
  el.setAttribute('role', 'slider');
  el.setAttribute('aria-label', b.label);
  el.setAttribute('aria-valuemin', '0');
  el.setAttribute('aria-valuemax', '100');
  var sl = el.sl = { el: el, id: b.id, sid: 0, rev: '', value: null, dragId: null, want: null, busy: false, last: 0, timer: 0, halt: null, ok: false };
  sl.fill = span(el, 'fill');
  sl.fill.setAttribute('aria-hidden', 'true');
  face(el, b);
  sl.pct = span(el, 'pct');
  sl.pct.setAttribute('aria-hidden', 'true');

  el.addEventListener('pointerdown', function (e) {
    if (e.button > 0 || drag) return;
    try { el.setPointerCapture(e.pointerId); } catch (x) { /* window listeners still see the moves */ }
    drag = sl;
    sl.dragId = e.pointerId;
    sl.sid = session;
    sl.rev = rev; // like a tap: the deck it was touched on
    el.classList.add('is-down');
    slideTo(sl, valueAt(el, e));
  });
  el.addEventListener('keydown', function (e) {
    var d = { ArrowRight: STEP, ArrowUp: STEP, ArrowLeft: -STEP, ArrowDown: -STEP }[e.key];
    if (!d || drag === sl) return;
    e.preventDefault();
    var cur = shown(sl);
    sl.sid = session;
    sl.rev = rev;
    slideTo(sl, Math.max(0, Math.min(100, (cur === null ? 0 : cur) + d)));
  });
  return el;
}

function valueAt(el, e) {
  var r = el.getBoundingClientRect();
  return Math.round(Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * 100);
}

function shown(sl) { return sl.value !== null ? sl.value : liveState && liveState.volume; }

function paintSlider(sl) {
  var v = shown(sl);
  sl.fill.hidden = v == null;
  sl.fill.style.width = v + '%';
  sl.pct.textContent = v == null ? '–' : v + '%';
  if (v == null) sl.el.removeAttribute('aria-valuenow'); else sl.el.setAttribute('aria-valuenow', v);
  sl.el.setAttribute('aria-valuetext', v == null ? 'Unknown' : v + '%');
}

function idle(sl) { return sl.dragId === null && !sl.busy && sl.want === null; }

window.addEventListener('pointermove', function (e) {
  if (drag && e.pointerId === drag.dragId && drag.el.isConnected) slideTo(drag, valueAt(drag.el, e));
});
window.addEventListener('pointerup', function (e) { if (drag && e.pointerId === drag.dragId) endDrag(); });
window.addEventListener('pointercancel', function (e) { if (drag && e.pointerId === drag.dragId) endDrag(); });

// Release: the last value always goes out (unless sending was halted), then the live value takes over again.
function endDrag() {
  var sl = drag;
  if (!sl) return;
  drag = null;
  sl.dragId = null;
  sl.el.classList.remove('is-down');
  if (sl.halt === 'deck') { toast('Deck changed – tap again'); loadDeck(); }
  sl.halt = null;
  pump(sl);
}

function slideTo(sl, v) {
  sl.value = v;
  paintSlider(sl);
  if (sl.halt) return;
  sl.want = v; // replaces a value still waiting to go out
  pump(sl);
}

// Slider values bypass the tap queue: one request at a time, the newest value waits,
// at most one send per SLIDE_MS while dragging, none after a failure until release.
async function pump(sl) {
  clearTimeout(sl.timer);
  if (sl.busy) return;
  if (sl.want === null) {
    // Settled. Keep showing the sent value until the live state reports it, unless that will not happen.
    if (sl.dragId === null && (!sl.ok || !liveState || liveState.volume === null)) { sl.value = null; paintSlider(sl); }
    return;
  }
  var wait = sl.last + SLIDE_MS - Date.now();
  if (sl.dragId !== null && wait > 0) { sl.timer = setTimeout(function () { pump(sl); }, wait); return; }
  var v = sl.want;
  sl.want = null;
  if (sl.sid !== session || pollTimer) { sl.ok = false; pump(sl); return; } // unpaired or offline meanwhile
  sl.busy = true;
  sl.last = Date.now();
  var r = await api('POST', '/api/press', { id: sl.id, value: v }, sl.rev);
  sl.busy = false;
  if (stale(r)) return;
  sl.ok = r.status === 200 && !r.net;
  if (!sl.ok) {
    sl.want = null;
    if (sl.dragId !== null) sl.halt = 'stop';
    if (r.timeout) { flash(sl.el, false); toast('No answer from the PC – the volume may still have changed'); }
    else if (r.net) goOffline();
    else if (r.status === 409) { if (sl.dragId !== null) sl.halt = 'deck'; else { toast('Deck changed – tap again'); loadDeck(); } }
    else { flash(sl.el, false); toast(r.data.error || 'Request failed (HTTP ' + r.status + ')'); }
  }
  pump(sl);
}

// Resolves true when the PC ran the action, false on failure, null when skipped or stale.
// Taps queue in order and keep the deck revision they were made on (a changed deck answers 409);
// hold ticks skip while anything is queued and retry next tick.
function press(btn, id, hold) {
  if (hold && inflight) return Promise.resolve(null);
  var tap = { sid: session, gen: pressGen, rev: rev };
  inflight++;
  var p = pressQueue.then(function () { return send(btn, id, tap); });
  pressQueue = p.catch(function () {});
  return p;
}

async function send(btn, id, tap) {
  // Unpaired, offline or timed out while queued: drop it.
  if (tap.sid !== session || tap.gen !== pressGen || pollTimer) { inflight--; return null; }
  // The deck was redrawn meanwhile (a 409 or heartbeat): the id may mean another key now.
  if (tap.rev !== rev) { inflight--; toast('Deck changed – tap again'); return false; }
  var r = await api('POST', '/api/press', { id: id }, tap.rev);
  inflight--;
  if (stale(r)) return null;
  // No retry: the PC may have run it already. A stopped PC is caught by the heartbeat.
  // The action may still be running, so later taps must not overtake it: drop the queue.
  if (r.timeout) { pressGen++; stopHold(); flash(btn, false); toast('No answer from the PC – the action may still have run'); return false; }
  if (r.net) { goOffline(); return false; }
  if (r.status === 409) { toast('Deck changed – tap again'); loadDeck(); return false; }
  var ok = r.status === 200;
  flash(btn, ok);
  if (!ok) toast(r.data.error || 'Request failed (HTTP ' + r.status + ')');
  return ok;
}

function flash(btn, ok) {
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

// Columns are capped so every key stays >= 44px wide (order kept, it just wraps into more rows).
// Rows fill the viewport when they fit, up to KEY_ASPECT x the key width; otherwise each keeps
// --key-min and the deck scrolls. A deck with fewer buttons than columns keeps the key width and
// is centered (CSS centers the grid both ways).
function layout() {
  if (deck.hidden || !buttonCount) return;
  var ds = getComputedStyle(deck), gs = getComputedStyle(grid);
  var gap = parseFloat(gs.columnGap) || 0;
  var width = grid.clientWidth;
  var cols = Math.max(1, Math.min(columns, Math.floor((width + gap) / (MIN_KEY_W + gap))));
  var min = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--key-min')) || 96;
  // A slider takes a row of its own; keys before it leave their row short (sparse auto-placement).
  var rows = 0, pos = cols;
  kinds.forEach(function (k) {
    if (k === 'volume') { rows++; pos = cols; return; }
    if (pos === cols) { rows++; pos = 0; }
    pos++;
  });
  var availH = deck.clientHeight - parseFloat(ds.paddingTop) - parseFloat(ds.paddingBottom);
  var colW = (width - gap * (cols - 1)) / cols;
  var rowH = Math.max(min, Math.min(Math.floor(colW * KEY_ASPECT), Math.floor((availH - gap * (rows - 1)) / rows)));
  grid.style.setProperty('--cols', Math.min(cols, buttonCount));
  grid.style.setProperty('--col', colW + 'px');
  grid.style.setProperty('--row', rowH + 'px');
  grid.style.setProperty('--icon', Math.round(Math.max(22, Math.min(72, Math.min(rowH * 0.34, colW * 0.42)))) + 'px');
}

async function submitPair() {
  var code = codeInput.value.replace(/\D/g, '');
  if (code.length !== 6) { pairMsg.textContent = 'Enter all 6 digits.'; return; }
  pairGo.disabled = true;
  var r = await api('POST', '/api/pair', { code: code });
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

window.addEventListener('blur', function () { endGesture(); endDrag(); });
window.addEventListener('resize', layout);
document.addEventListener('visibilitychange', function () {
  if (document.hidden) { endGesture(); endDrag(); }
  else if (token && !pollTimer) loadDeck();
});
document.addEventListener('contextmenu', function (e) { e.preventDefault(); });
setInterval(heartbeat, HEARTBEAT_MS);

if (token) loadDeck(); else show('pair');
