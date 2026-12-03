// Tapamori touch UI. Plain ES2018 for iPadOS 13+ Safari (first with Pointer Events); no innerHTML with config data.
'use strict';

var TOKEN_KEY = 'tapamori.token';
var REPEAT_MS = 150;
var RECONNECT_MS = 3000;
var HEARTBEAT_MS = 5000; // a stopped PC shows as offline without waiting for a tap
var FETCH_MS = 4000;     // deadline for every request
var MIN_KEY_W = 44; // Apple's minimum touch target, in CSS px (= pt)
var KEY_ASPECT = 1.15; // max key height / width, so a few buttons don't stretch into slabs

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
var buttonCount = 0, columns = 5;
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
        typeof b.repeat === 'boolean' && (b.color === null || str(b.color));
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
  grid.textContent = '';
  d.buttons.forEach(function (b) { grid.appendChild(makeKey(b)); });
  empty.hidden = buttonCount > 0;
  show('deck');
  layout();
}

function setBanner(err) {
  if (bar.textContent !== (err || '')) bar.textContent = err || '';
  var was = bar.hidden;
  bar.hidden = !err;
  if (was !== bar.hidden) layout(); // the bar changes the height left for the grid
}

function makeKey(b) {
  var btn = document.createElement('button');
  btn.type = 'button';
  btn.className = 'key';
  if (b.color) btn.style.setProperty('--accent', b.color);
  if (b.icon) {
    var icon = document.createElement('span');
    // Short text ("OBS", "F1") reads heavier than an emoji at the same size.
    icon.className = /\p{Extended_Pictographic}/u.test(b.icon) ? 'icon' : 'icon is-text';
    icon.setAttribute('aria-hidden', 'true');
    icon.textContent = b.icon;
    btn.appendChild(icon);
  }
  var label = document.createElement('span');
  label.className = 'label';
  label.textContent = b.label;
  btn.appendChild(label);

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
  var rows = Math.ceil(buttonCount / cols);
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

window.addEventListener('blur', endGesture);
window.addEventListener('resize', layout);
document.addEventListener('visibilitychange', function () {
  if (document.hidden) endGesture();
  else if (token && !pollTimer) loadDeck();
});
document.addEventListener('contextmenu', function (e) { e.preventDefault(); });
setInterval(heartbeat, HEARTBEAT_MS);

if (token) loadDeck(); else show('pair');
