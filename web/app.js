// Tapamori touch UI. Plain ES2018 for iPadOS 13+ Safari (first with Pointer Events); no innerHTML with config data.
'use strict';

var TOKEN_KEY = 'tapamori.token';
var REPEAT_MS = 150;
var RECONNECT_MS = 3000;
var MIN_KEY_W = 44; // Apple's minimum touch target, in CSS px (= pt)

var $ = function (id) { return document.getElementById(id); };
var bar = $('bar'), deck = $('deck'), grid = $('grid'), empty = $('empty');
var pairForm = $('pair'), codeInput = $('code'), pairMsg = $('pair-msg'), pairGo = $('pair-go');
var offline = $('offline'), toastEl = $('toast');

var token = localStorage.getItem(TOKEN_KEY);
var buttonCount = 0, columns = 5;
var hold = null;      // the one active touch on a key: { btn, b, pointerId, timer, pending }
var pollTimer = 0;    // the one offline reconnect poll; non-zero while it is scheduled or in flight
var lastDown = 0;
var toastTimer = 0;

function show(view) {
  deck.hidden = view !== 'deck';
  pairForm.hidden = view !== 'pair';
  if (view === 'pair') { bar.hidden = true; codeInput.focus(); }
}

// Never throws. Returns { net: true } on a transport failure, else { status, data }.
// `stale` is true when the token changed while the request ran; callers then ignore the reply.
async function api(method, path, body) {
  var sent = token;
  var headers = {};
  if (sent) headers.Authorization = 'Bearer ' + sent;
  if (body) headers['Content-Type'] = 'application/json';
  var res;
  try {
    res = await fetch(path, { method: method, headers: headers, body: body ? JSON.stringify(body) : undefined, cache: 'no-store' });
  } catch (e) {
    return { net: true, stale: sent !== token };
  }
  var data = {};
  try { data = await res.json(); } catch (e) { /* non-JSON body */ }
  var stale = sent !== token;
  if (res.status === 401 && path !== '/api/pair' && !stale && sent) unpair();
  return { status: res.status, data: data || {}, stale: stale };
}

function goOffline() {
  cancelHold();
  if (pollTimer) return;
  offline.hidden = false;
  pollTimer = setTimeout(poll, RECONNECT_MS);
}

async function poll() {
  var r = await api('GET', '/api/deck');
  if (r.net) { pollTimer = setTimeout(poll, RECONNECT_MS); return; }
  pollTimer = 0;
  offline.hidden = true; // any HTTP reply means the PC is reachable again
  if (!r.stale && token) applyDeck(r);
}

async function loadDeck() {
  var r = await api('GET', '/api/deck');
  if (r.net) goOffline();
  else if (!r.stale && token) applyDeck(r);
}

// 401 was already handled by api(); anything else that is not a valid deck keeps the current view.
function applyDeck(r) {
  if (r.status === 401) return;
  var d = r.data;
  if (r.status === 200 && typeof d.columns === 'number' && d.columns >= 1 && Array.isArray(d.buttons)) render(d);
  else toast(d.error || 'Could not load the deck (HTTP ' + r.status + ')');
}

function unpair() {
  cancelHold();
  token = null;
  localStorage.removeItem(TOKEN_KEY);
  show('pair');
}

function render(d) {
  cancelHold(); // the key a running repeat belongs to is about to be replaced
  bar.textContent = d.error || '';
  bar.hidden = !d.error;
  columns = d.columns;
  buttonCount = d.buttons.length;
  grid.textContent = '';
  d.buttons.forEach(function (b) { grid.appendChild(makeKey(b)); });
  empty.hidden = buttonCount > 0;
  show('deck');
  layout();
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
    if (e.button > 0 || hold) return; // a second finger neither starts nor cancels anything
    lastDown = Date.now();
    btn.classList.add('is-down');
    var h = hold = { btn: btn, b: b, pointerId: e.pointerId, timer: 0, pending: false };
    if (b.repeat) {
      send(h);
      h.timer = setInterval(function () { tick(h); }, REPEAT_MS);
    }
  });
  btn.addEventListener('pointerup', function (e) {
    if (!owns(btn, e)) return;
    var h = hold;
    cancelHold();
    if (!h.b.repeat) press(btn, b.id); // taps fire on release, so a scroll that cancels the touch sends nothing
  });
  ['pointercancel', 'pointerleave', 'lostpointercapture'].forEach(function (type) {
    btn.addEventListener(type, function (e) { if (owns(btn, e)) cancelHold(); });
  });
  // Touch pointers are implicitly captured, so leaving the key shows up only as moves outside its rect.
  btn.addEventListener('pointermove', function (e) {
    if (!owns(btn, e)) return;
    var r = btn.getBoundingClientRect();
    if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) cancelHold();
  });
  // Keyboard / switch control activation arrives as a click with no pointer press before it.
  btn.addEventListener('click', function (e) {
    if (e.detail === 0 && Date.now() - lastDown > 500) press(btn, b.id);
  });
  return btn;
}

function owns(btn, e) {
  return hold !== null && hold.btn === btn && hold.pointerId === e.pointerId;
}

function tick(h) {
  if (hold !== h || !h.btn.isConnected) { if (hold === h) cancelHold(); else clearInterval(h.timer); return; }
  if (!h.pending) send(h); // skip ticks while the previous press is still in flight
}

async function send(h) {
  h.pending = true;
  var ok = await press(h.btn, h.b.id);
  h.pending = false;
  if (!ok && hold === h) cancelHold();
}

function cancelHold() {
  if (!hold) return;
  clearInterval(hold.timer);
  hold.btn.classList.remove('is-down');
  hold = null;
}

// Resolves true when the PC ran the action.
async function press(btn, id) {
  var r = await api('POST', '/api/press', { id: id });
  if (r.net) { goOffline(); return false; }
  if (r.stale || r.status === 401) return false;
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
// Rows fill the viewport when they fit; otherwise each keeps --key-min and the deck scrolls.
function layout() {
  if (deck.hidden || !buttonCount) return;
  var ds = getComputedStyle(deck), gs = getComputedStyle(grid);
  var gap = parseFloat(gs.columnGap) || 0;
  var width = grid.clientWidth;
  var cols = Math.max(1, Math.min(columns, Math.floor((width + gap) / (MIN_KEY_W + gap))));
  var min = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--key-min')) || 96;
  var rows = Math.ceil(buttonCount / cols);
  var availH = deck.clientHeight - parseFloat(ds.paddingTop) - parseFloat(ds.paddingBottom);
  var rowH = Math.max(min, Math.floor((availH - gap * (rows - 1)) / rows));
  var colW = (width - gap * (cols - 1)) / cols;
  grid.style.setProperty('--cols', cols);
  grid.style.setProperty('--row', rowH + 'px');
  grid.style.setProperty('--icon', Math.round(Math.max(22, Math.min(72, Math.min(rowH * 0.34, colW * 0.42)))) + 'px');
}

async function submitPair() {
  var code = codeInput.value.replace(/\D/g, '');
  if (code.length !== 6) { pairMsg.textContent = 'Enter all 6 digits.'; return; }
  pairGo.disabled = true;
  var r = await api('POST', '/api/pair', { code: code });
  pairGo.disabled = false;
  if (r.net) { goOffline(); return; }
  if (r.status === 200 && r.data.token) {
    token = r.data.token;
    localStorage.setItem(TOKEN_KEY, token);
    codeInput.value = '';
    pairMsg.textContent = '';
    codeInput.blur();
    loadDeck();
    return;
  }
  if (r.status === 401) pairMsg.textContent = 'Wrong code';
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

window.addEventListener('blur', cancelHold);
window.addEventListener('resize', layout);
document.addEventListener('visibilitychange', function () {
  if (document.hidden) cancelHold();
  else if (token && !pollTimer) loadDeck();
});
document.addEventListener('contextmenu', function (e) { e.preventDefault(); });

if (token) loadDeck(); else show('pair');
