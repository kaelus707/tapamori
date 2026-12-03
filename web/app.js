// Tapamori touch UI. Plain ES2018 for iPadOS 13+ Safari (first with Pointer Events); no innerHTML with config data.
'use strict';

var TOKEN_KEY = 'tapamori.token';
var REPEAT_MS = 150;
var RECONNECT_MS = 3000;

var $ = function (id) { return document.getElementById(id); };
var bar = $('bar'), deck = $('deck'), grid = $('grid'), empty = $('empty');
var pairForm = $('pair'), codeInput = $('code'), pairMsg = $('pair-msg'), pairGo = $('pair-go');
var offline = $('offline'), toastEl = $('toast');

var token = localStorage.getItem(TOKEN_KEY);
var buttonCount = 0, columns = 5;
var held = null;      // the one running hold-repeat: { btn, timer }
var busy = false;     // a press request is in flight; repeat ticks skip instead of queueing
var lastDown = 0;
var toastTimer = 0;

function show(view) {
  deck.hidden = view !== 'deck';
  pairForm.hidden = view !== 'pair';
  if (view === 'pair') { bar.hidden = true; codeInput.focus(); }
}

// Returns {status, data}, or null when the PC is unreachable (offline overlay is then up).
async function api(method, path, body) {
  var headers = {};
  if (token) headers.Authorization = 'Bearer ' + token;
  if (body) headers['Content-Type'] = 'application/json';
  var res;
  try {
    res = await fetch(path, { method: method, headers: headers, body: body ? JSON.stringify(body) : undefined, cache: 'no-store' });
  } catch (e) {
    goOffline();
    return null;
  }
  offline.hidden = true;
  var data = {};
  try { data = await res.json(); } catch (e) { /* non-JSON body */ }
  if (res.status === 401 && path !== '/api/pair') unpair();
  return { status: res.status, data: data };
}

function goOffline() {
  stopRepeat();
  if (!offline.hidden) return;
  offline.hidden = false;
  setTimeout(reconnect, RECONNECT_MS);
}

async function reconnect() {
  var r = await api('GET', '/api/deck');
  if (!r) { setTimeout(reconnect, RECONNECT_MS); return; }
  if (r.status === 200) render(r.data);
}

function unpair() {
  stopRepeat();
  token = null;
  localStorage.removeItem(TOKEN_KEY);
  show('pair');
}

async function loadDeck() {
  var r = await api('GET', '/api/deck');
  if (!r || r.status === 401) return;
  if (r.status === 200) render(r.data);
  else toast(r.data.error || 'Could not load the deck (HTTP ' + r.status + ')');
}

function render(d) {
  bar.textContent = d.error || '';
  bar.hidden = !d.error;
  columns = d.columns || 5;
  buttonCount = d.buttons.length;
  grid.style.setProperty('--cols', columns);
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
    if (e.button > 0) return;
    lastDown = Date.now();
    stopRepeat();
    btn.classList.add('is-down');
    press(btn, b.id, false);
    if (b.repeat) held = { btn: btn, timer: setInterval(function () { press(btn, b.id, true); }, REPEAT_MS) };
  });
  ['pointerup', 'pointercancel', 'pointerleave', 'lostpointercapture'].forEach(function (type) {
    btn.addEventListener(type, function () { release(btn); });
  });
  // Keyboard / switch control activation arrives as a click with no pointer press before it.
  btn.addEventListener('click', function (e) {
    if (e.detail === 0 && Date.now() - lastDown > 500) press(btn, b.id, false);
  });
  return btn;
}

function release(btn) {
  btn.classList.remove('is-down');
  if (held && held.btn === btn) stopRepeat();
}

function stopRepeat() {
  if (!held) return;
  clearInterval(held.timer);
  held.btn.classList.remove('is-down');
  held = null;
}

async function press(btn, id, isRepeat) {
  if (isRepeat && busy) return;
  busy = true;
  var r = await api('POST', '/api/press', { id: id });
  busy = false;
  if (!r || r.status === 401) return;
  var ok = r.status === 200;
  flash(btn, ok);
  if (!ok) {
    stopRepeat();
    toast(r.data.error || 'Request failed (HTTP ' + r.status + ')');
  }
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

// Rows fill the viewport when they fit; otherwise each keeps --key-min and the deck scrolls.
function layout() {
  if (deck.hidden || !buttonCount) return;
  var ds = getComputedStyle(deck), gs = getComputedStyle(grid);
  var gap = parseFloat(gs.rowGap) || 0;
  var min = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--key-min')) || 96;
  var rows = Math.ceil(buttonCount / columns);
  var availH = deck.clientHeight - parseFloat(ds.paddingTop) - parseFloat(ds.paddingBottom);
  var rowH = Math.max(min, Math.floor((availH - gap * (rows - 1)) / rows));
  var colW = (grid.clientWidth - gap * (columns - 1)) / columns;
  grid.style.setProperty('--row', rowH + 'px');
  grid.style.setProperty('--icon', Math.round(Math.max(22, Math.min(72, Math.min(rowH * 0.34, colW * 0.42)))) + 'px');
}

async function submitPair() {
  var code = codeInput.value.replace(/\D/g, '');
  if (code.length !== 6) { pairMsg.textContent = 'Enter all 6 digits.'; return; }
  pairGo.disabled = true;
  var r = await api('POST', '/api/pair', { code: code });
  pairGo.disabled = false;
  if (!r) return;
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

window.addEventListener('blur', stopRepeat);
window.addEventListener('resize', layout);
document.addEventListener('visibilitychange', function () {
  if (document.hidden) stopRepeat();
  else if (token && offline.hidden) loadDeck();
});
document.addEventListener('contextmenu', function (e) { e.preventDefault(); });

if (token) loadDeck(); else show('pair');
