// Tapamori editor: pages on the left, the page's keys in the middle, the chosen key's form on the right.
// Config values only ever reach the page through textContent, value and attributes, never innerHTML.
"use strict";

// The tray opens /edit?view=<section>#<secret>. Keep the secret in memory only and drop it from the address bar at once.
const editorSecret = /^#[0-9a-f]{64}$/.test(location.hash) ? location.hash.slice(1) : "";
// After one tray open the editor keeps a long-lived token here, so a reload or a bookmark still works. No cookie.
const TOKEN_KEY = "tapamori.editorToken";
const TOKEN_RE = /^[0-9a-f]{64}$/;
function storedToken() {
  try { const t = localStorage.getItem(TOKEN_KEY); return TOKEN_RE.test(t) ? t : ""; } catch (e) { return ""; }
}
function storeToken(t) {
  try { localStorage.setItem(TOKEN_KEY, t); } catch (e) { /* private mode: the tray link still works for this tab */ }
}
function dropToken() {
  try { localStorage.removeItem(TOKEN_KEY); } catch (e) { /* nothing stored */ }
}
let auth = editorSecret || storedToken(); // what api() sends: the fragment secret, else the stored token
// Another tab signed out other browsers: take its new token.
window.addEventListener("storage", (e) => {
  if (e.key === TOKEN_KEY && TOKEN_RE.test(e.newValue || "")) auth = e.newValue;
});
const VIEWS = { overview: "Overview", buttons: "Buttons", connect: "Connect", devices: "Devices", settings: "Settings" };
// Read before showView's replaceState rewrites the query.
const justUpdated = new URLSearchParams(location.search).get("updated") === "1";
let view = new URLSearchParams(location.search).get("view");
if (!Object.hasOwn(VIEWS, view)) view = "overview";
history.replaceState(null, "", "/edit?view=" + view);

const ACTIONS = {
  launch: ["target", "args"],
  hotkey: ["keys"],
  page: ["page"],
  text: ["text"], url: ["target"], multi: ["steps"],
  volume_up: [], volume_down: [], mute: [], play_pause: [], next: [], previous: [], lock: [], volume: [],
  obs_scene: ["target"], obs_mute: ["target"], obs_volume: ["target"], obs_source: ["target", "scene"], obs_filter: ["target", "filter"], obs_record: [], obs_stream: [],
  obs_replay: [], obs_replay_save: [], obs_virtualcam: [], obs_studio: [], obs_transition: [], obs_record_pause: [], obs_screenshot: [],
  now_playing: [], stat: ["stat"], player: [], mixer: [],
  discord_mute: ["keys"], discord_deafen: ["keys"], discord_sound: [], mic_mute: [], audio_output: ["target"],
};
// Discord's default keybinds (config.rs); the keys field shows them as placeholder, even under the preset.
const DISCORD_KEYS = { discord_mute: "Ctrl+Shift+F13", discord_deafen: "Ctrl+Shift+F14" };
const STATS = { cpu: "CPU", ram: "RAM", clock: "Clock" };
const NO_REPEAT = ["volume", "page", "obs_scene", "obs_record", "obs_stream", "obs_mute", "obs_volume", "obs_source", "obs_filter", "obs_replay", "obs_replay_save", "obs_virtualcam", "obs_studio", "obs_transition", "obs_record_pause", "obs_screenshot", "text", "url", "multi", "now_playing", "stat", "player", "mixer", "discord_mute", "discord_deafen", "discord_sound", "mic_mute", "audio_output"];
// What `target` means per action: the field's name and its example.
const TARGET_FIELD = {
  launch: ["Target", "C:\\Program Files\\App\\app.exe"],
  url: ["Link", "https://example.com"],
  obs_scene: ["Scene", "Scene name in OBS"],
  obs_mute: ["Audio source", "Audio source name in OBS"],
  obs_volume: ["Audio source", "Audio source name in OBS"],
  obs_source: ["Source", "Source name in OBS"],
  obs_filter: ["Source", "Source or scene name in OBS"],
  audio_output: ["Output device", "Device name as Windows shows it"],
};
// Steps have no presets, so "Own …" would read oddly there.
const STEP_NAMES = {
  launch: "Launch a program, file or URL", hotkey: "Hotkey",
  discord_mute: "Discord: mute", discord_deafen: "Discord: deafen", discord_sound: "Discord: sound", mic_mute: "Mute microphone",
};
const STEP_ACTIONS = ["launch", "hotkey", "text", "url", "volume_up", "volume_down", "mute", "play_pause", "next", "previous", "lock", "obs_scene", "obs_record", "obs_stream", "obs_mute", "obs_source", "obs_filter",
  "obs_replay", "obs_replay_save", "obs_virtualcam", "obs_studio", "obs_transition", "obs_record_pause", "obs_screenshot", "discord_mute", "discord_deafen", "discord_sound", "mic_mute", "audio_output"];
// Each key's category, derived from the action as on the deck (data-cat).
const CAT = {
  play_pause: "media", next: "media", previous: "media", mute: "media", volume_up: "media", volume_down: "media", volume: "media", now_playing: "media", player: "media", mixer: "media", mixer_volume: "media", mixer_mute: "media",
  discord_mute: "media", discord_deafen: "media", discord_sound: "media", mic_mute: "media", app_volume: "media",
  launch: "app", url: "app", hotkey: "key", text: "key", multi: "key", lock: "system", page: "system", stat: "tile",
};
const catOf = (a) => CAT[a] || (a.startsWith("obs_") ? "plugin" : "system");
// The OBS actions offer OBS's names: per field, its endpoint and datalist, and the field a list depends on, if any.
const OBS_LISTS = {
  obs_scene: [["target", "scenes", "obs-scenes"]],
  obs_mute: [["target", "inputs", "obs-inputs"]],
  obs_volume: [["target", "inputs", "obs-inputs"]],
  obs_source: [["scene", "scenes", "obs-scenes"], ["target", "items", "obs-items", "scene"]],
  obs_filter: [["target", "sources", "obs-sources"], ["filter", "filters", "obs-filters", "target"]],
  audio_output: [["target", "audio/outputs", "audio-outputs"]], // not OBS: Windows' own devices
};
// The query parameter of a dependent list.
const OBS_QUERY = { items: "scene", filters: "source" };
const OBS_NO_LIST = "OBS is not connected, so there is no list. Type the name as OBS shows it.";
const SVG_NS = "http://www.w3.org/2000/svg";
const MAX_TEXT = 500, MAX_STEPS = 20, MAX_WAIT = 10000;
// Counts like the server: characters, with CRLF as one.
const chars = (s) => [...s.replace(/\r\n/g, "\n")].length;
const REPEAT_DEFAULT = ["volume_up", "volume_down"];
const MAX_PAGES = 20;
const MAX_IMAGE = 1048576;
const IMAGE_TOO_BIG = "Use an image of at most 1 MB"; // the server's 413 text
const DRAG_PX = 6;
const SAVED_KEY = "tapamori.editor.saved";
const NOTICE = "Saving rewrites tapamori.toml. Comments are not kept; the previous file is saved as tapamori.toml.bak.";
const OFFLINE = "Tapamori is not running. Start it, then reload this page.";
const EXPIRED = "Open Tapamori from the tray menu once in this browser. After that, a reload or a bookmark of this page works too.";
const OBS_TEXT = { connected: "Connected", disconnected: "Not connected", off: "Not set up" };
const DISCORD_TEXT = { off: "Not set up", needs_connect: "Choose Connect Discord", not_running: "Discord is not running", connected: "Connected" };
const POLL_MS = 5000;

let lastStatus = 0; // the status of the latest config load
let cfg = null;   // EditConfig from the server
let symbols = []; // the symbol names the server allows, in catalog order
let rev = "";
let dirty = false;
let sel = { p: 0, b: -1 }; // b === -1: no key chosen
let broken = false; // the file on disk does not parse; Save stays locked
let saving = false;
let checkShown = false; // the bar shows a check() finding, so typing re-checks it
let loading = false; // a reload is pending; the editor is inert so no edit can be lost to it
// Page key -> the page object it opens. Renames follow this binding, never the name, so a
// name that collides with another page for a moment cannot capture that page's links.
let linkOf = new WeakMap();
// Keys added with "+ Button" whose default label is still untouched and unsaved; kept off the key so it never
// reaches the file. A key leaves it for good on its first label edit or preset pick, once saved, or on reload.
let freshLabel = new WeakSet();
// The key the form shows and the preset chosen for it when it was opened or picked in the menu.
// Matching only then, not per keystroke, keeps "Own …" open while its field is being typed into.
let formOf = null, formPreset = null, formOwn = false; // formOwn: "Own …" chosen, so a matching preset must not show
let obsFor = null; // [key, action] whose OBS names the form asked for, so typing does not ask again
// An integration section switched off in Settings, so switching it back on restores it.
let stash = {};
let edits = 0; // counts changes, so an edit made while a save is in flight stays unsaved
let drag = null; // pointer drag of a preview key, see wireDrag
let pageDrag = null; // pointer drag of a page in the list, see renderPages
// Undo: the draft as it was before each change. Typing into one field counts as one step until it pauses for a second.
const UNDO_MAX = 100;
let undos = [], redos = [], undoBase = null, lastSrc = null, lastAt = 0, nativeUndo = false;
let savedJson = ""; // the draft as the file holds it (last load or save), so undoing back to it is not an unsaved change
// Pages and keys keep an id across undo copies, so the upload target and the shown page survive a restore.
let uid = new WeakMap(), nextUid = 0;
const idOf = (o) => { if (!uid.has(o)) uid.set(o, ++nextUid); return uid.get(o); };
// [{ k, link, row, col }]: the keys copied with Ctrl+C, the page each page key opens and their place in the copied layout
// (1/1 = its top left), pasted with Ctrl+V on any page.
let clip = null;
// Several chosen keys: { of, keys }. It holds only while `of` is the chosen key, so any other choice of key drops it.
let group = null;
let band = null, cancelBand = null; // pointer drag from a free cell that draws the selection rectangle, see wireDrag
let swallowClick = false; // the click that ends a drag or rectangle must not also select or add
let heldId = null; // the pointer of a drag cancelled with Esc while still pressed: its release click is swallowed too
let rec = null; // { b, input }: the Record button that waits for a key press
let recEat = false; // the recorded key is still held: its repeats must not run as editor commands
const thumbs = new Map(); // lowercased image name -> Promise<blob URL | null>

const $ = (id) => document.getElementById(id);
const page = () => cfg && cfg.pages[sel.p];
const button = () => (page() && sel.b >= 0 ? page().buttons[sel.b] || null : null);
/** Indices of the chosen keys on this page, ascending: the group, else the chosen key alone, else none. */
function chosen() {
  const k = button();
  if (!k) return [];
  if (!group || group.of !== k) return [sel.b];
  return page().buttons.flatMap((b, i) => (group.keys.has(b) ? [i] : []));
}
const sameName = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();
/** Typing into a field must never have its own value written back under the caret. */
function setVal(el, v) {
  if (document.activeElement !== el && el.value !== v) el.value = v;
}

/** data: parsed JSON, a Blob for image responses, or null. Status 0 means Tapamori did not answer. */
async function api(method, path, body, rawBody, extraHeaders) {
  const headers = Object.assign(auth ? { "X-Tapamori-Editor": auth } : {}, extraHeaders);
  let payload = rawBody;
  if (body !== undefined && body !== null) {
    headers["Content-Type"] = "application/json";
    payload = JSON.stringify(body);
  }
  let res;
  try {
    res = await fetch(path, { method, headers, body: payload, cache: "no-store" });
  } catch (e) {
    return { status: 0, data: null };
  }
  let data = null;
  try {
    data = (res.headers.get("content-type") || "").startsWith("image/") ? await res.blob() : await res.json();
  } catch (e) { /* empty or non-JSON body */ }
  return { status: res.status, data };
}

/** Blob URL of an image in images\ the browser can decode, or null. Cached by name until the next load. */
function thumb(name) {
  const key = name.toLowerCase();
  if (!thumbs.has(key)) {
    const p = api("GET", "/api/editor/image/" + encodeURIComponent(name)).then(async ({ status, data }) => {
      if (status === 200 && data instanceof Blob) {
        const url = URL.createObjectURL(data);
        // A file can pass the server's type check and still not decode; it stays null until the next load.
        if (await imgEl(url).decode().then(() => true, () => false)) return url;
        URL.revokeObjectURL(url);
        return null;
      }
      if (thumbs.get(key) === p) thumbs.delete(key); // retry on the next render
      return null;
    });
    thumbs.set(key, p);
  }
  return thumbs.get(key);
}

function dropThumb(name) {
  const p = thumbs.get(name.toLowerCase());
  thumbs.delete(name.toLowerCase());
  if (p) p.then((url) => url && URL.revokeObjectURL(url));
}

/** Forgets every thumbnail, so a file replaced by hand in images\ shows anew. */
function dropThumbs() {
  thumbs.forEach((p) => p.then((url) => url && URL.revokeObjectURL(url)));
  thumbs.clear();
}

function imgEl(src) {
  const im = document.createElement("img");
  im.className = "icon icon-img";
  im.alt = "";
  im.draggable = false; // a native image drag would take the pointer from the key drag
  im.src = src;
  return im;
}

/** Puts the image into el once loaded, in place of `fallback` (the icon), which stays if it never loads. */
function showImage(el, name, fallback) {
  thumb(name).then((src) => {
    if (!src || !el.isConnected || el.querySelector(".icon-img")) return;
    if (fallback && fallback.parentNode === el) el.replaceChild(imgEl(src), fallback);
    else el.prepend(imgEl(src));
  });
}

const imageUsed = (name) => cfg.pages.some((pg) => pg.buttons.some((k) => k.image && k.image.toLowerCase() === name.toLowerCase()));

/** Bar under the top bar; an empty msg hides it. action: { label, run }. */
function showBar(msg, kind, action) {
  checkShown = false;
  const bar = $("bar"), act = $("bar-act");
  bar.hidden = !msg;
  bar.className = "bar " + (kind === "info" ? "info" : "error");
  $("bar-msg").textContent = msg || "";
  act.hidden = !action;
  act.textContent = action ? action.label : "";
  act.onclick = action ? action.run : null;
}

function errorBar(status, data, withReload) {
  if (status === 0) return showBar(OFFLINE, "error");
  if (status === 404) return showBar(EXPIRED, "error");
  const msg = (data && data.error) || "Tapamori answered with an error (HTTP " + status + ").";
  showBar(msg, "error", withReload ? { label: "Reload", run: load } : null);
}

/** A failed call's message shown where it happened (a dialog hides the page bar behind its backdrop). A bare 404 is the guard (expired session). */
function failText(status, data) {
  return status === 0 ? OFFLINE : status === 404 && !(data && data.error) ? EXPIRED : (data && data.error) || "Tapamori answered with an error (HTTP " + status + ").";
}

function discordKeysHint() {
  const p = document.createElement("p");
  p.className = "hint";
  p.textContent = "Add this keybind in Discord: User Settings > Keybinds > Toggle Mute (or Toggle Deafen). Record it by pressing this key on the iPad.";
  return p;
}

/** Destructive confirms start on Cancel; okFirst (the harmless save notice) starts on the OK button. */
function ask(text, okLabel, okFirst) {
  const dlg = $("ask");
  $("ask-text").textContent = text;
  $("ask-ok").textContent = okLabel;
  dlg.returnValue = "";
  dlg.showModal();
  (okFirst ? $("ask-ok") : dlg.querySelector('button[value=""]')).focus();
  return new Promise((resolve) => dlg.addEventListener("close", () => resolve(dlg.returnValue === "ok"), { once: true }));
}

async function load() {
  loading = $("editor").inert = $("draft-settings").inert = true;
  renderTop();
  const { status, data } = await api("GET", "/api/editor/config");
  loading = $("editor").inert = $("draft-settings").inert = false;
  dropThumbs();
  lastStatus = status;
  if (status === 200) {
    cfg = data.config;
    rev = data.rev;
    symbols = Array.isArray(data.symbols) ? data.symbols : [];
    linkOf = new WeakMap();
    freshLabel = new WeakSet();
    stash = {};
    clip = null;
    // The server rejects duplicate page names, so each loaded target names exactly one page.
    cfg.pages.forEach((pg) => pg.buttons.forEach((k) => {
      if (k.action === "page" && k.target) linkOf.set(k, cfg.pages.find((t) => sameName(t.name, k.target)));
    }));
    dirty = false;
    broken = false;
    $("int-msg").textContent = ""; // the draft it spoke of is gone
    if (!cfg.pages[sel.p]) sel = { p: 0, b: -1 };
    if (!page().buttons[sel.b]) sel.b = -1;
    showBar("");
    savedJson = JSON.stringify(cfg);
    resetUndo();
  } else {
    // 422: the hand-edited file is broken. Without a config there is nothing to save.
    cfg = null;
    dirty = false;
    broken = true;
    errorBar(status, data, status === 422 || status === 500);
  }
  render();
  return status === 200;
}

/** Mirrors the server's check_link. */
function linkOk(s) {
  if (chars(s) > 2048 || /[\u0000-\u0020\u007f-\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]/.test(s)) return false;
  const m = /^https?:\/\/([^/?#\\]*)/i.exec(s);
  if (!m) return false;
  // The host, without user info and port: "https://:443" has none.
  const hostPort = m[1].slice(m[1].lastIndexOf("@") + 1);
  const host = hostPort.startsWith("[") ? (/^\[([^\]]*)\]/.exec(hostPort) || ["", ""])[1] : hostPort.split(":")[0];
  return host !== "";
}

/** The message for a key or a step that cannot be saved, or null. */
function actionProblem(k, c, names) {
  const a = k.action;
  if (a === "launch" && !k.target) return "Launch needs a target: a program, file or URL.";
  if (a === "hotkey" && !k.keys) return "Hotkey needs keys, for example ctrl+shift+m.";
  if (a === "page" && !(k.target && names.some((n) => sameName(n, k.target)))) return "Choose the page this button opens.";
  if (a.startsWith("obs_") && !c.obs) return "Set up OBS under Integrations first.";
  if (a === "obs_scene" && !k.target) return "Enter a scene name.";
  if (a === "obs_mute" && !k.target) return "Enter an audio source name.";
  if (a === "obs_volume" && !k.target) return "Enter an audio source name.";
  if (a === "obs_source" && !k.scene) return "Enter a scene name.";
  if (a === "obs_source" && !k.target) return "Enter a source name.";
  if (a === "obs_filter" && !k.target) return "Enter a source name.";
  if (a === "obs_filter" && !k.filter) return "Enter a filter name.";
  if (a === "audio_output" && !k.target) return "Enter an output device name.";
  if (a === "text") {
    const t = (k.text || "").replace(/\r\n/g, "\n");
    if (!t) return "Enter the text to type.";
    if (chars(t) > MAX_TEXT) return "Text can be at most " + MAX_TEXT + " characters.";
    if (/[\u0000-\u0008\u000b-\u001f\u007f]/.test(t)) return "Text can only contain tab and line break as control characters.";
  }
  if (a === "stat" && !Object.hasOwn(STATS, k.stat)) return "Choose what the tile shows.";
  if (a === "url" && !linkOk(k.target || "")) return "Enter an http:// or https:// link.";
  return null;
}

/** A macro's own findings, with the step to focus. */
function stepsProblem(k, c, names) {
  const steps = k.steps || [];
  if (!steps.length) return "Add at least one step.";
  if (steps.length > MAX_STEPS) return "A macro can have at most " + MAX_STEPS + " steps.";
  for (let i = 0; i < steps.length; i++) {
    const s = steps[i], n = i + 1;
    let msg = null;
    if (s.wait !== undefined) {
      if (!(Number.isInteger(s.wait) && s.wait >= 1 && s.wait <= MAX_WAIT)) msg = "Step " + n + ": wait must be 1 to " + MAX_WAIT + " ms.";
    } else if ((msg = actionProblem(s, c, names))) {
      msg = "Step " + n + ": " + msg;
    } else if (s.action === "lock" && i < steps.length - 1) {
      msg = "Step " + n + ": Lock must be the last step.";
    }
    if (msg) return { text: msg, step: i };
  }
  if (waitTotal(steps) > MAX_WAIT) {
    return { text: "Waits can add up to at most " + MAX_WAIT / 1000 + " s.", step: steps.findIndex((s) => s.wait !== undefined) };
  }
  return null;
}

function check(c) {
  // URL findings show in Settings, at the Integrations field, instead of choosing a key.
  if (c.obs && c.obs.url && !c.obs.url.startsWith("ws://")) return { p: -1, b: -1, msg: "OBS URL must start with ws://.", dialog: true };
  if (c.discord && c.discord.client_id && !/^\d{17,20}$/.test(c.discord.client_id)) return { p: -1, b: -1, msg: "Client ID must be the application's numeric ID (17 to 20 digits).", dialog: true, focus: "discord-id" };
  const names = [];
  for (let p = 0; p < c.pages.length; p++) {
    const pg = c.pages[p];
    const name = pg.name.trim();
    if (name === "" || [...name].length > 24) return { p, b: -1, msg: "Page names must be 1 to 24 characters." };
    if (names.some((n) => sameName(n, name))) return { p, b: -1, msg: 'Two pages are named "' + name + '". Page names must differ.' };
    names.push(name);
    if (pg.columns !== null && pg.columns !== undefined && !(Number.isInteger(pg.columns) && pg.columns >= 1 && pg.columns <= 12)) {
      return { p, b: -1, msg: "Columns must be a whole number from 1 to 12, or empty for the default." };
    }
  }
  for (let p = 0; p < c.pages.length; p++) {
    const buttons = c.pages[p].buttons;
    for (let b = 0; b < buttons.length; b++) {
      const k = buttons[b];
      if (!k.label.trim()) return { p, b, msg: "This button needs a label." };
      const msg = actionProblem(k, c, names) || (k.action === "multi" ? stepsProblem(k, c, names) : null);
      if (msg) return { p, b, msg: msg.text || msg, step: msg.step };
    }
  }
  return null;
}

function savedBefore() {
  try { return localStorage.getItem(SAVED_KEY) === "1"; } catch (e) { return false; }
}

async function save() {
  if (!dirty || broken || saving || loading) return;
  const found = check(cfg);
  if (found) {
    showBar(found.msg, "error");
    checkShown = true;
    if (found.dialog) return openIntegrations(found.msg, found.focus);
    showView("buttons", true);
    sel = { p: found.p, b: found.b };
    group = null; // the form must show for the button to fix
    render();
    if (found.step !== undefined) focusStep(found.step);
    return;
  }
  saving = true; // also covers the first-save notice, so a second Ctrl+S cannot open another
  renderTop();
  if (!savedBefore()) {
    if (!(await ask(NOTICE, "Save", true))) { saving = false; renderTop(); return; }
    try { localStorage.setItem(SAVED_KEY, "1"); } catch (e) { /* no storage: the notice comes again next time */ }
  }
  const sent = edits;
  const secrets = sentSecrets();
  const sentKeys = cfg.pages.flatMap((pg) => pg.buttons); // the keys this PUT carries
  const sentJson = JSON.stringify(cfg);
  const { status, data } = await api("PUT", "/api/editor/config", { rev, config: cfg });
  saving = false;
  if (status === 200) {
    rev = data.rev;
    sentKeys.forEach((k) => freshLabel.delete(k)); // a saved "New button" is the user's label now
    dirty = edits !== sent;
    settleSecrets(secrets);
    savedJson = settledJson(sentJson, secrets);
    undoBase = snap(); // the settled password intents are the draft now
    // A warning (the backup kept under another name) shows in the alert style; the save itself succeeded.
    showBar(data.warning || "", "error");
    if (data.restart) $("restart").hidden = false; // only a page reload hides it
    loadAutostart(); // the fingerprint row appears once https made the CA
  } else {
    errorBar(status, data, status === 409);
  }
  renderTop();
}

async function discard() {
  if (dirty && !(await ask("Discard all unsaved changes and reload tapamori.toml?", "Discard"))) return;
  load();
}

/** The draft with what is kept beside it, as one deep copy: page keys still point at their pages inside it. */
function snap() {
  const links = [], fresh = [], ids = [];
  cfg.pages.forEach((pg) => {
    ids.push([pg, idOf(pg)]);
    pg.buttons.forEach((k) => {
      ids.push([k, idOf(k)]);
      if (linkOf.has(k)) links.push([k, linkOf.get(k)]);
      if (freshLabel.has(k)) fresh.push(k);
    });
  });
  const c = structuredClone({ cfg, links, fresh, ids, stash, sel });
  // Passwords are write-only and never history: a restore takes them from the form as it is then.
  for (const [key] of SECTIONS) [c.cfg[key], c.stash[key]].forEach((sec) => { if (sec) { sec[SECRET[key].pw] = null; sec[SECRET[key].clear] = false; } });
  return c;
}

function resetUndo() {
  undos = [];
  redos = [];
  undoBase = cfg ? snap() : null;
  lastSrc = null;
}

/** The ids of the page and key a copy shows. */
function selIds(c) {
  const ids = new Map(c.ids), pg = c.cfg.pages[c.sel.p], k = pg && c.sel.b >= 0 ? pg.buttons[c.sel.b] : null;
  return { p: pg ? ids.get(pg) : 0, b: k ? ids.get(k) : 0 };
}

/** Ctrl+Z (from undos) and Ctrl+Y (from redos): the draft goes back to that copy, and the one left goes on the other stack.
 *  Either way the page and key shown are where the change undone or redone was made: a copy's sel is the one after its change.
 *  Passwords are not history: they are write-only, so the restored draft keeps the ones the form holds now. */
function restore(from, to) {
  if (!cfg || !from.length) return;
  const leaving = undoBase, secrets = {};
  for (const [key] of SECTIONS) {
    // No section now, not even switched off: the last save wrote none, so no password is stored either.
    const f = SECRET[key], live = cfg[key] || stash[key] || {};
    secrets[key] = { [f.pw]: live[f.pw] ?? null, [f.clear]: !!live[f.clear], [f.set]: !!live[f.set] };
  }
  to.push(leaving);
  undoBase = from.pop();
  const s = structuredClone(undoBase); // the stack keeps its copy untouched, for the way back
  const want = selIds(from === undos ? leaving : undoBase);
  cfg = s.cfg;
  linkOf = new WeakMap(s.links);
  freshLabel = new WeakSet(s.fresh);
  uid = new WeakMap(s.ids);
  stash = s.stash;
  for (const [key] of SECTIONS) {
    [cfg[key], stash[key]].forEach((sec) => { if (sec && secrets[key]) Object.assign(sec, secrets[key]); });
  }
  const p = cfg.pages.findIndex((pg) => idOf(pg) === want.p);
  sel = { p: p < 0 ? Math.min(s.sel.p, cfg.pages.length - 1) : p, b: -1 };
  sel.b = page().buttons.findIndex((k) => idOf(k) === want.b);
  formOf = null;
  obsFor = null;
  lastSrc = null;
  undoBase = snap(); // with the kept passwords and the shown page
  if ([DRAFT_MSG, KIND_MSG, FIT_MSG, ROWS_MSG].includes($("bar-msg").textContent)) showBar("");
  touch(JSON.stringify(cfg) !== savedJson);
}
const undo = () => restore(undos, redos);
const redo = () => restore(redos, undos);

/** The image file is gone: no undo or redo may bring back a key that shows it. */
function forgetImage(name) {
  const lower = name.toLowerCase();
  const drop = (k) => { if (k.image && k.image.toLowerCase() === lower) k.image = null; };
  for (const c of [...undos, ...redos, undoBase]) if (c) c.cfg.pages.forEach((pg) => pg.buttons.forEach(drop));
  if (clip) clip.forEach((c) => drop(c.k));
}

function changed() {
  if (undoBase) {
    const a = document.activeElement, now = Date.now();
    // Typing groups per field and per key or page: the form's fields serve whichever key is chosen.
    const src = a && a.matches("input, textarea") ? idOf(a) + ":" + idOf(page()) + ":" + (button() ? idOf(button()) : 0) : null;
    // The browser's own undo in a field (Ctrl+Z while typing) joins the typing it undoes instead of becoming a new step.
    const native = nativeUndo && !!src;
    if (!native && !(src && src === lastSrc && now - lastAt < 1000)) {
      undos.push(undoBase);
      if (undos.length > UNDO_MAX) undos.shift();
    }
    redos = [];
    lastSrc = src;
    lastAt = now;
    undoBase = snap();
    // Undone all the way back to the step before the typing: that step is the draft now.
    if (native && undos.length && JSON.stringify(undos[undos.length - 1].cfg) === JSON.stringify(undoBase.cfg)) undos.pop();
  }
  touch();
}

/** dirtyNow: false when the draft is what the file holds (an undo back to it). */
function touch(dirtyNow = true) {
  edits++;
  dirty = dirtyNow;
  if (checkShown) {
    const f = check(cfg);
    if (f) { showBar(f.msg, "error"); checkShown = true; } else showBar("");
  }
  render();
}

function render() {
  $("editor").hidden = $("draft-settings").hidden = !cfg;
  renderTop();
  renderPages();
  // A pressed key whose page or key changed (a reload, a jump to an invalid page) loses its gesture;
  // otherwise it keeps its element until release, and endDrag redraws the grid then.
  if (drag && (sel.p !== drag.p || !page() || page().buttons[drag.i] !== drag.key)) endDrag(false);
  if (drag) drag.redraw = true; else renderGrid();
  renderForm();
  renderIntegrations();
}

/** The password intents a save sends, so its 200 settles only those. */
function sentSecrets() {
  return SECTIONS.filter(([key]) => cfg[key])
    .map(([key, id]) => ({ key, id, s: cfg[key], password: cfg[key][SECRET[key].pw], clear: cfg[key][SECRET[key].clear] }));
}

/** The sent draft as the file now holds it: its password intents settled, as settleSecrets does to the live one. */
function settledJson(json, sent) {
  const c = JSON.parse(json);
  for (const { key, password, clear } of sent) {
    const sec = c[key];
    if (!sec) continue;
    const f = SECRET[key];
    sec[f.set] = clear ? false : (password ? true : sec[f.set]);
    sec[f.pw] = null;
    sec[f.clear] = false;
  }
  return JSON.stringify(c);
}

/** After a 200: the file now holds what was sent, so the fields show it as set, never the text.
 *  A password typed or a Clear changed during the save is newer and stays to be sent. */
function settleSecrets(sent) {
  for (const { key, id, s, password, clear } of sent) {
    const f = SECRET[key];
    s[f.set] = clear ? false : (password ? true : s[f.set]);
    if (s[f.pw] === password) {
      s[f.pw] = null;
      if (cfg[key] === s) $(id + "-pw").value = ""; // the field may belong to a section switched on anew
    }
    if (s[f.clear] === clear) s[f.clear] = false;
  }
  stash = {}; // a stashed section no longer matches the file
  renderIntegrations();
}

const SECTIONS = [["obs", "obs"], ["discord", "discord"]];
/** Per section: the JSON names of its write-only secret and flags, and its main field (JSON name, input id suffix). */
const SECRET = {
  obs: { pw: "password", set: "password_set", clear: "clear_password", main: "url", input: "url" },
  discord: { pw: "client_secret", set: "secret_set", clear: "clear_secret", main: "client_id", input: "id" },
};

function renderIntegrations() {
  if (!cfg) return;
  for (const [key, id] of SECTIONS) {
    const s = cfg[key];
    $(id + "-on").checked = !!s;
    $(id + "-fields").hidden = !s;
    if (!s) continue;
    const f = SECRET[key];
    setVal($(id + "-" + f.input), s[f.main] || "");
    const pw = $(id + "-pw");
    if (s[f.pw] == null && document.activeElement !== pw) pw.value = "";
    pw.placeholder = s[f.set] ? "unchanged" : "";
    pw.disabled = s[f.clear];
    $(id + "-clear-row").hidden = !s[f.set];
    $(id + "-clear").checked = s[f.clear];
  }
}

/** A save refused for an Integrations finding shows it in Settings, at the field. */
function openIntegrations(msg, focus = "obs-url") {
  showView("settings", true);
  $("int-msg").textContent = msg;
  $(focus).focus();
}

/** Setup writes OBS's WebSocket settings and Tapamori's [obs] on disk, so the editor saves first and reloads after. */
async function setupObs() {
  const btn = $("obs-setup"), msg = $("obs-setup-msg");
  const say = (text, err) => { msg.textContent = text; msg.classList.toggle("err", !!err); };
  say("");
  if (dirty) {
    if (!(await ask("Set up OBS saves tapamori.toml. Save your changes first?", "Save", true))) return;
    await save();
    if (dirty) return say("Your changes are not saved, so OBS was not set up.", true);
  }
  const url = cfg && cfg.obs && cfg.obs.url;
  const host = url && (/^ws:\/\/(\[[^\]]*\]|[^:/?#]*)/i.exec(url) || ["", ""])[1].toLowerCase();
  if (url && !["127.0.0.1", "localhost", "[::1]"].includes(host) &&
      !(await ask("This replaces the OBS address " + url + " with OBS on this PC. Continue?", "Continue"))) return;
  btn.disabled = true;
  say("Setting up OBS\u2026");
  const { status, data } = await api("POST", "/api/editor/obs/setup");
  if (status !== 200 || !data) {
    btn.disabled = false;
    return say(failText(status, data), true);
  }
  const reloaded = await load(); // a later save must not write the old [obs] back
  let text = data.restart_obs ? "Restart OBS to apply." : reloaded && (await obsConnected()) ? "Connected." : "Set up. Tapamori connects when OBS is running.";
  if (data.warning) text += " " + data.warning;
  btn.disabled = false;
  say(text, !!data.warning);
}

/** Asks Discord to approve Tapamori; it waits for the user in Discord, so the button says so. Needs the saved ID and secret. */
async function connectDiscord() {
  const btn = $("discord-connect"), msg = $("discord-msg");
  const say = (text, err) => { msg.textContent = text; msg.classList.toggle("err", !!err); };
  say("");
  if (dirty) {
    if (!(await ask("Connect Discord saves tapamori.toml. Save your changes first?", "Save", true))) return;
    await save();
    if (dirty) return say("Your changes are not saved, so Discord was not connected.", true);
  }
  btn.disabled = true;
  btn.textContent = "Approve in Discord\u2026";
  const { status, data } = await api("POST", "/api/editor/discord/connect");
  btn.disabled = false;
  btn.textContent = "Connect Discord";
  if (status !== 200 || !data) say(failText(status, data), true);
  loadStatus();
}

/** OBS answers the scene list; the actor may still be reconnecting with the new settings, so ask twice. */
async function obsConnected() {
  for (let i = 0; i < 2; i++) {
    if (i) await new Promise((r) => setTimeout(r, 1000));
    if ((await api("GET", "/api/editor/obs/scenes")).status === 200) return true;
  }
  return false;
}

function wireIntegrations() {
  const fresh = {
    obs: () => ({ url: null, password: null, password_set: false, clear_password: false }),
    discord: () => ({ client_id: null, client_secret: null, secret_set: false, clear_secret: false }),
  };
  $("obs-setup").onclick = setupObs;
  $("discord-connect").onclick = connectDiscord;
  for (const [key, id] of SECTIONS) {
    $(id + "-on").addEventListener("change", (e) => {
      if (e.target.checked) cfg[key] = stash[key] || fresh[key]();
      else { stash[key] = cfg[key]; cfg[key] = null; $("int-msg").textContent = ""; }
      changed();
    });
    // The OBS url may be absent (default).
    $(id + "-" + SECRET[key].input).addEventListener("input", (e) => {
      cfg[key][SECRET[key].main] = e.target.value || null;
      $("int-msg").textContent = ""; // the finding is being fixed
      changed();
    });
    // Write-only: typing sets a new password, an empty field sends null (unchanged).
    $(id + "-pw").addEventListener("input", (e) => {
      cfg[key][SECRET[key].pw] = e.target.value || null;
      changed();
    });
    $(id + "-clear").addEventListener("change", (e) => {
      const s = cfg[key];
      const f = SECRET[key];
      s[f.clear] = e.target.checked;
      if (s[f.clear]) { s[f.pw] = null; $(id + "-pw").value = ""; }
      changed();
    });
  }
}

/** Devices. Pure text helpers, checked from the console. */
const DATE = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric" });
const pairedText = (d) => (d.paired_at == null ? "Paired before v0.8" : "Paired " + DATE.format(new Date(d.paired_at * 1000)));
function seenText(d, nowSec) {
  if (d.online) return "Online now";
  if (d.last_seen == null) return "Not seen yet";
  const s = nowSec - d.last_seen;
  if (s < 60) return "Last seen just now"; // also for a time in the future
  if (s < 3600) return "Last seen " + Math.floor(s / 60) + " min ago";
  if (s < 86400) return "Last seen " + Math.floor(s / 3600) + " h ago";
  return "Last seen " + DATE.format(new Date(d.last_seen * 1000));
}

/** Result of a device call, shown in the section. A 404 with a message means the device is gone, so refresh; a bare 404 is the guard (expired session). */
function devFail(status, data) {
  if (status === 404 && data && data.error) { $("dev-msg").textContent = data.error; devLoadFailed = false; return loadDevices(true); }
  $("dev-msg").textContent = failText(status, data);
  devLoadFailed = false;
}

let devLoadFailed = false; // the message is a refresh error, which the next good load may clear
async function loadDevices(keepMsg, after) {
  const { status, data } = await api("GET", "/api/editor/devices");
  if (status !== 200 || !Array.isArray(data)) {
    $("dev-msg").textContent = failText(status, data);
    devLoadFailed = true;
    return;
  }
  if (keepMsg !== true || devLoadFailed) $("dev-msg").textContent = "";
  devLoadFailed = false;
  const list = $("dev-list"), now = Math.floor(Date.now() / 1000);
  // Keyed in-place update: a row that survives is never detached or moved, so an open rename input keeps focus and draft.
  const rows = new Map([...list.children].map((li) => [li.dataset.id, li]));
  const ids = new Set(data.map((d) => d.id));
  for (const [id, li] of rows) if (!ids.has(id)) { li.dropDraft(); li.remove(); rows.delete(id); }
  let prev = null;
  for (const d of data) {
    let li = rows.get(d.id);
    if (li) li.update(d, now);
    else list.insertBefore((li = deviceRow(d, now)), prev ? prev.nextSibling : list.firstChild);
    prev = li;
  }
  $("dev-empty").hidden = data.length > 0;
  if (after) after();
}

function deviceRow(first, now) {
  let d = first; // the latest server copy; an open input compares against `orig` instead
  const list = $("dev-list");
  const li = document.createElement("li");
  li.dataset.id = d.id;
  const main = document.createElement("div");
  main.className = "dev-main";
  const name = document.createElement("button");
  name.type = "button";
  name.className = "dev-name";
  name.title = "Rename";
  const meta = document.createElement("span");
  meta.className = "dev-meta";
  const del = document.createElement("button");
  del.type = "button";
  del.className = "btn danger";
  del.textContent = "Unpair";
  li.dropDraft = () => {};
  li.update = (nd, nowSec) => {
    d = nd;
    name.textContent = d.label; // the button may be detached while the input is open; the input itself is never touched
    name.setAttribute("aria-label", "Rename " + d.label);
    del.setAttribute("aria-label", "Unpair " + d.label);
    meta.replaceChildren();
    if (d.online) {
      const dot = document.createElement("span");
      dot.className = "dev-dot";
      dot.setAttribute("aria-hidden", "true");
      meta.append(dot);
    }
    meta.append(pairedText(d) + " · " + seenText(d, nowSec));
  };
  name.onclick = () => {
    const orig = d.label;
    const input = document.createElement("input");
    input.type = "text";
    input.value = orig;
    input.setAttribute("aria-label", "Name of " + orig);
    input.autocomplete = "off";
    let done = false;
    li.dropDraft = () => { done = true; }; // the device is gone: its removal must not save
    const finish = async (save, byKey) => {
      if (done) return;
      const label = input.value;
      done = true;
      if (!save || label === orig) { input.replaceWith(name); if (!save) name.focus(); return; }
      const { status, data } = await api("PATCH", "/api/editor/devices/" + encodeURIComponent(d.id), { label });
      if (status === 200) { input.replaceWith(name); return loadDevices(false, byKey && (() => list.querySelector('li[data-id="' + CSS.escape(d.id) + '"] .dev-name').focus())); }
      if (status === 400) { // keep the field open
        done = false;
        $("dev-msg").textContent = (data && data.error) || "Could not rename.";
        devLoadFailed = false;
        input.focus();
        return;
      }
      input.replaceWith(name);
      devFail(status, data);
    };
    input.onkeydown = (e) => {
      if (e.key === "Enter") { e.preventDefault(); finish(true, true); }
      else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); finish(false); }
    };
    input.onblur = () => finish(true);
    name.replaceWith(input);
    input.focus();
    input.select();
  };
  del.onclick = async () => {
    if (!(await ask("Unpair " + d.label + "? It must enter the pairing code again.", "Unpair"))) return;
    const { status, data } = await api("DELETE", "/api/editor/devices/" + encodeURIComponent(d.id));
    if (status === 204) {
      const rows = [...list.children], at = rows.indexOf(li);
      return loadDevices(false, () => {
        const now = [...list.children];
        (now[at] || now[at - 1]) ? (now[at] || now[at - 1]).querySelector(".dev-name").focus() : $("view-h").focus();
      });
    }
    devFail(status, data);
  };
  li.update(d, now);
  main.append(name, meta);
  li.append(main, del);
  return li;
}

/** The shell: one section shows; the query names it and the draft stays, whatever is shown. */
/** push: a new history entry, so Back returns to the view before; otherwise the current entry is replaced. */
function showView(v, push) {
  if (push && v === view) push = false;
  view = v;
  history[push ? "pushState" : "replaceState"](null, "", "?view=" + v);
  document.querySelectorAll(".views > .view").forEach((s) => { s.hidden = s.dataset.view !== v; });
  document.querySelectorAll(".nav a").forEach((a) => {
    if (a.dataset.view === v) a.setAttribute("aria-current", "page"); else a.removeAttribute("aria-current");
  });
  $("view-h").textContent = VIEWS[v];
  document.title = "Tapamori: " + VIEWS[v];
  if (v === "devices") $("dev-msg").textContent = "";
  if (v === "settings") loadAutostart();
  poll();
}

// Overview, Connect and Devices refresh on entry, then every 5 s while shown and the tab is visible.
const POLLS = { overview: loadStatus, settings: loadStatus, connect: loadConnect, devices: () => loadDevices(true) };
let pollTimer = 0;
function poll() {
  clearTimeout(pollTimer);
  if ($("app").hidden) return; // the hint is showing
  if (!POLLS[view] || document.visibilityState !== "visible") return;
  POLLS[view]();
  pollTimer = setTimeout(poll, POLL_MS);
}

/** Rebuilds a list of deck addresses only when they change, so a poll does not flicker. */
function fillUrls(ul, urls) {
  if (ul.dataset.urls === urls.join(" ")) return;
  ul.dataset.urls = urls.join(" ");
  ul.replaceChildren(...urls.map((u) => {
    const li = document.createElement("li");
    li.textContent = u;
    return li;
  }));
}

/** Overview: what runs now (the running port, not the draft's), read-only. */
async function loadStatus() {
  const { status, data } = await api("GET", "/api/editor/status");
  if (status !== 200 || !data) { $("ov-msg").textContent = failText(status, data); return; }
  $("ov-msg").textContent = "";
  fillUrls($("ov-urls"), data.urls);
  $("ov-nonet").hidden = data.urls.length > 0;
  $("ov-port").textContent = "Port " + data.port;
  const d = data.devices;
  $("ov-dev").textContent = d.total ? d.total + " paired · " + d.online + " online" : "No devices paired";
  $("ov-obs").textContent = OBS_TEXT[data.obs] || data.obs;
  $("ov-discord").textContent = $("discord-status").textContent = DISCORD_TEXT[data.discord] || data.discord;
  $("ov-err-row").hidden = !data.error;
  $("ov-err").textContent = data.error || "";
  $("ov-ver").textContent = "v" + data.version;
  $("ov-updated").textContent = justUpdated ? "Updated to v" + data.version : "";
}

async function loadConnect() {
  const { status, data } = await api("GET", "/api/editor/connect");
  if (status !== 200 || !data) { $("con-msg").textContent = failText(status, data); return; }
  $("con-msg").textContent = "";
  $("con-code").textContent = data.code;
  const has = data.urls.length > 0 && !!data.qr;
  $("con-address").hidden = !has;
  $("con-nonet").hidden = has;
  const qr = $("con-qr");
  if (has && qr.getAttribute("src") !== data.qr) {
    qr.src = data.qr;
    qr.alt = "QR code for " + data.urls[0];
  }
  fillUrls($("con-urls"), data.urls);
}

async function newPairingCode() {
  if (!(await ask("Generate a new code and unpair all devices?", "New code"))) return;
  const { status, data } = await api("POST", "/api/editor/pairing/new");
  $("pair-msg").textContent = status === 200 ? "" : failText(status, data);
  loadConnect();
}

/** Contacts GitHub only on this click; the result shows next to the button. */
async function checkUpdate(btn) {
  const out = $(btn.dataset.out), say = (err, ...parts) => { out.replaceChildren(...parts); out.classList.toggle("err", err); };
  say(false, "Checking…");
  const { status, data } = await api("POST", "/api/editor/update/check");
  if (status === 409) return say(false, "A check is already running");
  if (status !== 200 || !data) return say(true, failText(status, data));
  if (data.status === "current") return say(false, "Up to date");
  if (data.status !== "newer") return say(true, "Could not check for updates: " + (data.error || "unknown error"));
  say(false, "Version " + data.latest + " is available");
  if (/^https:\/\//.test(data.url || "")) {
    const a = document.createElement("a");
    a.href = data.url;
    a.target = "_blank";
    a.rel = "noopener";
    a.textContent = "Open the release page";
    out.append(" · ", a);
  }
  if (data.installable) {
    const b = document.createElement("button"), note = document.createElement("span");
    b.type = "button";
    b.className = "btn";
    b.textContent = "Install and restart";
    // The note is its own element, so the link and the button stay in the page.
    const show = (err, text) => { note.textContent = text ? " " + text : ""; out.classList.toggle("err", err); };
    b.onclick = () => installUpdate(b, show);
    out.append(" · ", b, note);
  }
}

/** Starts the install, then polls its state; the server stops answering while Tapamori restarts. */
async function installUpdate(btn, show) {
  btn.disabled = true;
  show(false, "");
  const { status, data } = await api("POST", "/api/editor/update/install");
  if (status !== 202) { btn.disabled = false; return show(true, status === 409 ? "A check or install is already running" : failText(status, data)); }
  show(false, "Installing… Tapamori opens again in a new tab.");
  let silent = 0;
  const timer = setInterval(async () => {
    const r = await api("GET", "/api/editor/update/state");
    if (r.status === 200 && r.data) {
      silent = 0;
      if (r.data.state === "failed") { clearInterval(timer); btn.disabled = false; show(true, r.data.error || "The update failed"); }
    } else if (++silent >= 20) clearInterval(timer); // restarting: keep the installing text
  }, 1000);
}

function sysMsg(text, err) {
  $("sys-msg").textContent = text;
  $("sys-msg").classList.toggle("err", !!err);
}

async function loadAutostart() {
  const { status, data } = await api("GET", "/api/editor/status");
  if (status === 200 && data) {
    $("autostart").checked = !!data.autostart;
    $("ca-fp").textContent = data.ca_fingerprint || "";
    $("ca-fp-row").hidden = !data.ca_fingerprint;
  } else sysMsg(failText(status, data), true);
}

/** The PUT can wait on a Windows message box (a legacy Startup shortcut), so the switch is locked until it ends. */
async function setAutostart() {
  const sw = $("autostart"), had = document.activeElement === sw;
  sw.disabled = true;
  sysMsg("");
  const { status, data } = await api("PUT", "/api/editor/autostart", { on: sw.checked });
  if (status !== 200) { sw.checked = !sw.checked; sysMsg(failText(status, data), true); }
  await loadAutostart();
  sw.disabled = false;
  if (had) sw.focus();
}

/** A new token ends every other browser's session; this tab takes the new one. */
async function signOutOthers() {
  const btn = $("sign-out");
  btn.disabled = true; // two quick clicks would rotate twice and could store the revoked token
  try {
    const { status, data } = await api("POST", "/api/editor/session");
    if (status === 200 && data && TOKEN_RE.test(data.token)) {
      auth = data.token;
      storeToken(auth);
      sysMsg("Other browsers are signed out.");
    } else sysMsg(failText(status, data), true);
  } finally {
    btn.disabled = false;
  }
}

async function openFile(which) {
  const { status, data } = await api("POST", "/api/editor/open/" + which);
  if (status === 204) sysMsg("Opened in another window.");
  else sysMsg(failText(status, data), true);
}

function wireShell() {
  // Plain clicks switch in place; a click with a modifier is left to the browser.
  document.addEventListener("click", (e) => {
    const a = e.target.closest("a[data-view]");
    if (!a || e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    const fromNav = !!a.closest(".nav");
    showView(a.dataset.view, true);
    if (!fromNav) $("view-h").focus(); // the link that was clicked is hidden now
  });
  // Back and Forward walk the views; the draft stays, as with any view switch.
  window.addEventListener("popstate", () => {
    const v = new URLSearchParams(location.search).get("view");
    if (Object.hasOwn(VIEWS, v)) showView(v);
  });
  document.addEventListener("visibilitychange", () => {
    poll();
    if (view === "settings" && document.visibilityState === "visible") loadAutostart();
  });
  $("pair-new").onclick = newPairingCode;
  document.querySelectorAll(".upd").forEach((b) => { b.onclick = () => checkUpdate(b); });
  $("autostart").addEventListener("change", setAutostart);
  $("open-log").onclick = () => openFile("log");
  $("open-toml").onclick = () => openFile("toml");
  $("sign-out").onclick = signOutOthers;
}

function renderTop() {
  $("save").disabled = !dirty || broken || saving || loading;
  const note = dirty ? "Unsaved changes" : "";
  if ($("dirty").textContent !== note) $("dirty").textContent = note; // a live region: rewriting the same text would announce it on every keystroke
  $("toml-note").hidden = !dirty;
  $("port").disabled = $("columns").disabled = $("https").disabled = !cfg || loading;
  if (cfg) {
    setVal($("port"), String(cfg.port));
    setVal($("columns"), String(cfg.columns));
    $("https").checked = !!cfg.https;
  }
  $("theme").disabled = $("theme-b").disabled = !cfg || loading;
  $("mode").disabled = $("mode-b").disabled = !cfg || loading;
  for (const r of document.querySelectorAll("#icon-pick input")) r.disabled = !cfg || loading;
  if (cfg) {
    // The page shows the draft's design and mode, so a change previews before saving and Discard (a reload) undoes it.
    const html = document.documentElement;
    const t = cfg.theme || "default";
    const m = cfg.mode === "dark" || cfg.mode === "light" ? cfg.mode : "system"; // system: no data-mode, the CSS follows Windows
    $("theme").value = $("theme-b").value = t; // Settings and Buttons both offer them
    $("mode").value = $("mode-b").value = m;
    showIcon(cfg.icon || "gate");
    if (html.dataset.theme !== t || (html.dataset.mode || "system") !== m) {
      html.dataset.theme = t;
      if (m === "system") delete html.dataset.mode; else html.dataset.mode = m;
      paintBar();
    }
  }
}

function showIcon(v) {
  const r = document.querySelector('#icon-pick input[value="' + v + '"]');
  if (r && !r.checked) r.checked = true;
  const url = "/app-icons/" + v + ".png";
  const fav = document.querySelector('link[rel="icon"]');
  if (fav.getAttribute("href") !== url) fav.setAttribute("href", url);
  const mark = document.querySelector("img.mark");
  if (mark.getAttribute("src") !== url) mark.setAttribute("src", url);
}

function paintBar() {
  document.querySelector('meta[name="theme-color"]').content = getComputedStyle(document.documentElement).getPropertyValue("--bg").trim();
}

function renderPages() {
  const list = $("page-list");
  if (pageDrag) { if (pageDrag.on) endPageDrag(false); else pageDrag = null; } // its row is about to be replaced
  const refocus = list.contains(document.activeElement); // rebuilding must not drop keyboard focus
  list.textContent = "";
  $("page-add").disabled = !cfg || cfg.pages.length >= MAX_PAGES;
  $("page-add").title = cfg && cfg.pages.length >= MAX_PAGES ? "At most 20 pages" : "";
  $("page-fields").hidden = !cfg;
  if (!cfg) return;
  cfg.pages.forEach((pg, i) => {
    const li = document.createElement("li");
    const b = document.createElement("button");
    b.type = "button";
    if (i === sel.p) b.setAttribute("aria-current", "true");
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = pg.name.trim() || "Untitled";
    const count = document.createElement("span");
    count.className = "count";
    count.textContent = String(pg.buttons.length);
    count.setAttribute("aria-label", pg.buttons.length + " buttons");
    b.append(name, count);
    b.onclick = () => { if (b.isConnected) { sel = { p: i, b: -1 }; render(); } }; // a drop may have replaced it
    li.append(b);
    list.append(li);
  });
  if (refocus) list.children[sel.p].firstChild.focus();
  const pg = page();
  setVal($("page-name"), pg.name);
  setVal($("page-cols"), pg.columns == null ? "" : String(pg.columns));
  $("page-cols").placeholder = "Default (" + cfg.columns + ")";
  if (document.activeElement !== $("page-apps")) $("page-apps").value = pg.apps.join(", ");
  $("page-up").disabled = sel.p === 0;
  $("page-down").disabled = sel.p === cfg.pages.length - 1;
  $("page-del").disabled = cfg.pages.length === 1;
}

const colsOf = (pg) => Math.max(1, Math.min(12, Math.round(pg.columns ?? cfg.columns) || 1));
const isSlider = (k) => k.action === "volume" || k.action === "obs_volume"; // both lay out and draw as the volume slider
const kindOf = (k) => (isSlider(k) ? "volume" : k.action === "player" ? (k.layout === "cover" ? "player:cover" : "player:compact") : k.action === "mixer" ? "mixer" : "key");
const specOf = (k) => ({ kind: kindOf(k), row: k.row, col: k.col, size: k.size });
/** The cell of each key as the deck will lay it out. A draft the server would refuse still draws, from the kinds' defaults. */
function cellsOf(pg, cols = colsOf(pg)) {
  return TapamoriGrid.place(cols, pg.buttons.map(specOf)) || TapamoriGrid.place(cols, pg.buttons.map((k) => ({ kind: kindOf(k) })));
}

function resizeHandle() {
  const h = document.createElement("span");
  h.className = "handle";
  h.setAttribute("aria-hidden", "true"); // keyboard and screen reader users resize with the Size menu
  return h;
}

function renderGrid() {
  const grid = $("grid");
  const refocus = grid.contains(document.activeElement);
  grid.textContent = "";
  $("preview-h").textContent = cfg ? page().name.trim() || "Untitled" : "";
  if (!cfg) return;
  const pg = page();
  const cols = colsOf(pg), cells = cellsOf(pg, cols);
  grid.parentElement.style.setProperty("--cols", cols); // the heading lines up with the grid
  // Every cell is drawn, one spare row below the keys; the free ones are the dashed drop targets.
  const taken = new Set();
  cells.forEach((c) => { for (let r = c.row; r < c.row + c.h; r++) for (let n = c.col; n < c.col + c.w; n++) taken.add(r + "," + n); });
  const rows = Math.max(1, TapamoriGrid.rows(cells)) + 1;
  for (let r = 1; r <= rows; r++) {
    for (let c = 1; c <= cols; c++) {
      const free = !taken.has(r + "," + c);
      // A free cell is a button: a click or Enter adds a key there. One free cell is in the tab order; arrows move between them.
      const d = document.createElement(free ? "button" : "div");
      d.style.gridArea = r + " / " + c;
      if (free) {
        d.type = "button";
        d.className = "cell is-free";
        d.dataset.row = r;
        d.dataset.col = c;
        d.tabIndex = grid.querySelector(".cell.is-free") ? -1 : 0;
        d.setAttribute("aria-label", "Add a button in row " + r + ", column " + c);
      } else {
        d.className = "cell is-taken";
        d.setAttribute("aria-hidden", "true");
      }
      grid.append(d);
    }
  }
  const ch = chosen();
  pg.buttons.forEach((k, i) => {
    const el = document.createElement("button");
    el.type = "button";
    const mixer = k.action === "mixer", player = k.action === "player" || mixer;
    el.className = "key" + (isSlider(k) ? " slider" : "") + (mixer ? " player pl-mixer" : player ? " player pl-" + (k.layout === "cover" ? "cover" : "compact") : "") + (ch.includes(i) ? " is-sel" : "");
    el.setAttribute("aria-pressed", String(ch.includes(i)));
    placeKey(el, cells[i]);
    el.dataset.cat = catOf(k.action);
    if (k.color) {
      el.style.setProperty("--own", k.color);
      ownInk(el, k.color);
    }
    // As on the deck: image before symbol; a stat tile shows neither.
    let icon = null;
    const tile = k.action === "stat";
    if (tile || player) {
      // a tile's reading (as in makeTile) or the player's face takes the icon's place
    } else if (k.symbol || k.action === "play_pause") {
      icon = symEl(k.symbol || "play", "icon sym"); // the deck always gives Play/Pause a symbol
      el.append(icon);
    }
    const label = document.createElement("span");
    label.className = "label";
    label.textContent = k.label;
    // Placeholders only: the editor never shows a real title or reading.
    const ph = k.action === "now_playing" ? ["Song title", "Artist"] : k.action === "stat" ? [k.stat === "clock" ? "12:34" : "42 %"] : [];
    ph.forEach((t, n) => {
      const d = document.createElement("span");
      d.className = n ? "ph ph-sub" : "ph";
      d.textContent = t;
      d.setAttribute("aria-hidden", "true");
      el.append(d);
    });
    if (mixer) mixerFace(el, label);
    else if (player) playerFace(el, k, label);
    else el.append(label);
    if (k.image && !tile && !player) showImage(el, k.image, icon);
    if (i === sel.b && ch.length === 1) el.append(resizeHandle());
    grid.append(el);
  });
  fitPreviewPlayers();
  if (refocus) (sel.b >= 0 ? grid.querySelectorAll(".key")[sel.b] : $("b-add")).focus();
}

function placeKey(el, c) {
  el.style.gridRow = c.row + " / span " + c.h;
  el.style.gridColumn = c.col + " / span " + c.w;
  if (el.classList.contains("player") && el.isConnected) requestAnimationFrame(fitPreviewPlayers); // a resize drag changes its size
}

/** Puts a key just added to pg.buttons into the first free cell. On a page without pinned keys it just flows,
 *  and so does a key whose pinned page would not place (a cell past row 100). */
function settle(pg, k) {
  let cells = TapamoriGrid.place(colsOf(pg), pg.buttons.map(specOf));
  if (!cells) { k.size = null; cells = cellsOf(pg); } // the size it came with does not fit this page
  if (TapamoriGrid.isPinned(pg.buttons.filter((b) => b !== k))) {
    const i = pg.buttons.indexOf(k), c = cells[i], next = pg.buttons.map(specOf);
    Object.assign(next[i], { row: c.row, col: c.col });
    if (!TapamoriGrid.place(colsOf(pg), next)) return;
    k.row = c.row;
    k.col = c.col;
  }
}

const FIT_MSG = "That size does not fit here";
const KIND_MSG = "That change does not fit this page. Make room for the key first.";
const DRAFT_MSG = "The keys on this page do not fit together yet. Press Ctrl+Z to undo the last change, or Discard.";
const ROWS_MSG = "Keys can only be placed in rows 1 to 100";

/** The cells of the page exactly as the deck will lay them out, or null when the draft is one the server would refuse. */
const exactCells = (pg) => TapamoriGrid.place(colsOf(pg), pg.buttons.map(specOf));

/** Runs change(), which edits key k. If the page was valid before and no longer is, the key takes its new kind's default size,
 *  then its minimum; if that still does not fit, the change is undone and refused. Returns whether it stayed. */
function guarded(pg, k, change) {
  const was = !!exactCells(pg), before = Object.assign({}, k), link = linkOf.get(k), fresh = freshLabel.has(k);
  change();
  if (!was || exactCells(pg)) return true;
  const cols = colsOf(pg), b = TapamoriGrid.bounds(kindOf(k), cols);
  for (const size of [null].concat(b.least.map((m) => TapamoriGrid.sizeString(kindOf(k), cols, m.w, m.h, false)))) {
    k.size = size;
    if (exactCells(pg)) return true;
  }
  Object.keys(k).forEach((f) => delete k[f]);
  Object.assign(k, before);
  if (link) linkOf.set(k, link); else linkOf.delete(k);
  if (fresh) freshLabel.add(k);
  showBar(KIND_MSG, "error");
  render(); // the selects go back to what the key still is
  return false;
}

/** Pins every key of the page to the cell it shows now, then puts keys[i] at row/col (and size, unless undefined).
 *  The whole pinned page is checked first: false, and nothing changes, when it would not place (a key past row 100). */
function relayout(pg, i, row, col, size) {
  const cells = exactCells(pg), next = pg.buttons.map(specOf); // never the fallback preview: callers have checked the layout is valid
  TapamoriGrid.pin(next, cells);
  Object.assign(next[i], { row, col }, size === undefined ? {} : { size });
  if (!TapamoriGrid.place(colsOf(pg), next)) { showBar(ROWS_MSG, "error"); return false; }
  TapamoriGrid.pin(pg.buttons, cells);
  const k = pg.buttons[i];
  k.row = row;
  k.col = col;
  if (size !== undefined) k.size = size;
  if ($("bar-msg").textContent === FIT_MSG || $("bar-msg").textContent === ROWS_MSG) showBar("");
  changed();
  return true;
}

/** Moves the keys at idxs by dr rows and dc columns, all or none: false when one would leave the page or land on another key. */
function moveKeys(pg, idxs, dr, dc) {
  const cells = exactCells(pg);
  if (!cells) { showBar(DRAFT_MSG, "error"); return false; }
  if (!dr && !dc) return true;
  if (!TapamoriGrid.groupFits(cells, idxs, dr, dc, colsOf(pg))) return false;
  // Pinning reaches every key: one that flows past row 100 would be pinned there, which the server refuses.
  const next = pg.buttons.map(specOf);
  TapamoriGrid.pin(next, cells);
  idxs.forEach((i) => { next[i].row += dr; next[i].col += dc; });
  if (!TapamoriGrid.place(colsOf(pg), next)) { showBar(ROWS_MSG, "error"); return false; }
  TapamoriGrid.pin(pg.buttons, cells); // the other keys stay where they are shown
  idxs.forEach((i) => { pg.buttons[i].row += dr; pg.buttons[i].col += dc; });
  if ($("bar-msg").textContent === FIT_MSG || $("bar-msg").textContent === ROWS_MSG) showBar("");
  changed();
  return true;
}

function resizeKey(pg, i, w, h, full) {
  const cells = exactCells(pg), cols = colsOf(pg), kind = kindOf(pg.buttons[i]);
  if (!cells) { showBar(DRAFT_MSG, "error"); return false; }
  const c = cells[i], b = TapamoriGrid.bounds(kind, cols);
  if (w === c.w && h === c.h) return true;
  if (!TapamoriGrid.allowed(kind, cols, w, h) || h > b.maxH || !TapamoriGrid.fits(cells, i, c.row, c.col, w, h, cols)) {
    showBar(FIT_MSG, "error");
    return false;
  }
  return relayout(pg, i, c.row, c.col, TapamoriGrid.sizeString(kind, cols, w, h, full));
}

/** Why a page cannot have n columns (a message naming the key), or null. */
function columnsBlocker(pg, n) {
  if (!(Number.isInteger(n) && n >= 1 && n <= 12) || TapamoriGrid.place(n, pg.buttons.map(specOf))) return null;
  const cells = cellsOf(pg);
  const i = cells.findIndex((c) => c.col + c.w - 1 > n);
  if (i < 0) return "Cannot use " + n + " columns: the keys on this page would not fit.";
  return 'Cannot use ' + n + ' columns: "' + pg.buttons[i].label + '" reaches column ' + (cells[i].col + cells[i].w - 1) + ". Move or resize it first.";
}

/** The player's placeholder face, as laid out on the deck: Cover adds the cover square, Compact the volume bar. */
function playerFace(el, k, label) {
  const cover = k.layout === "cover";
  const span = (parent, cls, text) => {
    const s = document.createElement("span");
    s.className = cls;
    if (text) s.textContent = text;
    parent.append(s);
    return s;
  };
  const inner = span(el, "pl-in"); // scaled to the key by fitPreviewPlayers
  if (cover) span(inner, "pl-art").append(symEl(k.symbol || "music-double-note", "pl-glyph"));
  const body = span(inner, "pl-body");
  const meta = span(body, "pl-meta");
  meta.append(label);
  span(meta, "ph", "Song title");
  span(meta, "ph ph-sub", "Artist");
  const bars = [span(body, "pl-bar pl-prog")];
  const ctrls = span(body, "pl-ctrls");
  ctrls.append(symEl("skip-prev", "pl-ic"));
  span(ctrls, "pl-play").append(symEl("play", "pl-ic"));
  ctrls.append(symEl("skip-next", "pl-ic"));
  if (!cover) bars.push(span(body, "pl-bar pl-vol"));
  bars.forEach((b) => span(b, "pl-fill"));
  [...body.children].forEach((c) => { if (c !== meta) c.setAttribute("aria-hidden", "true"); });
  meta.querySelectorAll(".ph").forEach((c) => c.setAttribute("aria-hidden", "true"));
}

/** The mixer's placeholder face: the Windows row and two app rows, each an icon square and a bar; scaled like the player. */
function mixerFace(el, label) {
  const span = (parent, cls, text) => {
    const s = document.createElement("span");
    s.className = cls;
    if (text) s.textContent = text;
    parent.append(s);
    return s;
  };
  const inner = span(el, "pl-in");
  label.classList.add("mx-title");
  inner.append(label);
  ["Windows", "App", "App"].forEach((name, n) => {
    const row = span(inner, n ? "mx-row" : "mx-row mx-win");
    row.setAttribute("aria-hidden", "true");
    span(row, "mx-ico");
    span(row, "ph", name);
    span(span(row, "pl-bar pl-vol"), "pl-fill");
  });
}

/** As on the deck, a player of any size scales as a whole: its face is laid out at the key's size / s, for the largest s
 *  (down to 0.1, as on the deck) at which nothing overflows, and drawn scaled by s. */
function fitPreviewPlayers() {
  $("grid").querySelectorAll(".key.player > .pl-in").forEach((inner) => {
    const key = inner.parentElement, w = key.clientWidth, h = key.clientHeight;
    if (!w || !h) return; // hidden: the ResizeObserver runs this again once it shows
    for (let s = 1; ; s = Math.max(0.1, s * 0.9)) {
      inner.style.width = w / s + "px";
      inner.style.height = h / s + "px";
      inner.style.transform = s < 1 ? "scale(" + s + ")" : "";
      if (s === 0.1 || (inner.scrollHeight <= inner.clientHeight + 1 && inner.scrollWidth <= inner.clientWidth + 1)) break;
    }
  });
}

/** Selects a preview key, or with `keys` (key objects, i's among them) several, without rebuilding the grid,
 *  so focus and a starting drag keep their element. */
function selectKey(i, keys) {
  sel.b = i;
  group = keys && keys.length > 1 ? { of: page().buttons[i], keys: new Set(keys) } : null;
  const ch = chosen();
  $("grid").querySelectorAll(".handle").forEach((h) => h.remove());
  [...$("grid").querySelectorAll(".key")].forEach((el, j) => {
    el.classList.toggle("is-sel", ch.includes(j));
    el.setAttribute("aria-pressed", String(ch.includes(j)));
    if (j === i && ch.length === 1) el.append(resizeHandle()); // a group is not resized
  });
  renderForm();
}

/** Ctrl- or Shift-click: key i joins the chosen keys, or leaves them. */
function toggleKey(i) {
  const pg = page(), k = pg.buttons[i], keys = chosen().map((j) => pg.buttons[j]);
  const next = keys.includes(k) ? keys.filter((x) => x !== k) : keys.concat(k);
  const of = next.includes(button()) ? button() : next[next.length - 1];
  selectKey(of ? pg.buttons.indexOf(of) : -1, next);
}

/** The chosen keys as Ctrl+C and Ctrl+D take them: copies, with their place in the group's layout. */
function chosenItems() {
  const pg = page(), cells = cellsOf(pg), ch = chosen(), b = TapamoriGrid.box(ch.map((i) => cells[i]));
  return ch.map((i) => {
    const link = linkOf.get(pg.buttons[i]);
    return { k: structuredClone(pg.buttons[i]), link: link ? idOf(link) : 0, row: cells[i].row - b.row + 1, col: cells[i].col - b.col + 1 };
  });
}

/** A new key at the end of the page: in the free cell at row/col when given (then the action menu opens), else the first free one. */
function addKey(row, col) {
  const pg = page(), k = { label: "New button", action: "launch" }, cells = row ? exactCells(pg) : null;
  if (row && !cells) return showBar(DRAFT_MSG, "error");
  freshLabel.add(k);
  if (row) {
    const next = pg.buttons.map(specOf);
    TapamoriGrid.pin(next, cells);
    next.push({ kind: "key", row, col });
    if (!TapamoriGrid.place(colsOf(pg), next)) return showBar(ROWS_MSG, "error");
    TapamoriGrid.pin(pg.buttons, cells); // as a drag does: the other keys stay where they are shown
    Object.assign(k, { row, col });
    pg.buttons.push(k);
  } else {
    pg.buttons.push(k);
    settle(pg, k);
  }
  sel.b = pg.buttons.length - 1;
  changed();
  if (row) openActionMenu();
}

/** Adds ks at the end of the page, laid out as `shapes` (cells whose box starts at 1/1), in the first free spot that holds
 *  them; the other keys are pinned where they are shown. false, and nothing changes, when there is no such spot or the
 *  pinned page would not place (a key flowing past row 100). */
function putFirstFree(pg, ks, shapes) {
  const cols = colsOf(pg), cells = exactCells(pg), spot = cells && shapes && TapamoriGrid.groupSpot(cells, shapes, cols);
  if (!spot) return false;
  const at = (n) => ({ row: shapes[n].row + spot.row - 1, col: shapes[n].col + spot.col - 1 });
  const next = pg.buttons.map(specOf);
  TapamoriGrid.pin(next, cells);
  ks.forEach((k, n) => next.push(Object.assign(specOf(k), at(n))));
  if (!TapamoriGrid.place(cols, next)) return false;
  TapamoriGrid.pin(pg.buttons, cells);
  ks.forEach((k, n) => { Object.assign(k, at(n)); pg.buttons.push(k); });
  return true;
}

/** Ctrl+V and a group's Ctrl+D: copies of items (see clip) at the end of this page. Several keep their layout in the first
 *  free spot that holds it; when none does (wider than this page), each takes its own first free cell. */
function pasteKeys(items) {
  const pg = page(), cols = colsOf(pg);
  const ks = items.map((it) => {
    const k = structuredClone(it.k);
    delete k.row; delete k.col; delete k.cell; // the copied page's cell means nothing here
    // The page it opens, by id, so a rename since the copy (and an undo in between) is followed; a page key copied
    // before its link was known falls back to the name.
    const target = (it.link && cfg.pages.find((t) => idOf(t) === it.link)) || (k.action === "page" && k.target && !it.link ? cfg.pages.find((t) => sameName(t.name, k.target)) : null);
    if (target) { linkOf.set(k, target); k.target = target.name.trim(); }
    return k;
  });
  const layout = (list, pos) => TapamoriGrid.place(cols, list.map((k, n) => Object.assign(specOf(k), pos(n))));
  if (ks.length === 1) {
    pg.buttons.push(ks[0]);
    settle(pg, ks[0]);
  } else if (!putFirstFree(pg, ks, layout(ks, (n) => ({ row: items[n].row, col: items[n].col })))) {
    // One by one; a key whose size does not fit this page settles as a single paste does.
    ks.forEach((k) => { if (!putFirstFree(pg, [k], layout([k], () => ({ row: 1, col: 1 })))) { pg.buttons.push(k); settle(pg, k); } });
  }
  sel.b = pg.buttons.length - 1;
  group = ks.length > 1 ? { of: ks[ks.length - 1], keys: new Set(ks) } : null;
  changed();
}

/** Moves the keys at idxs to the end of another page, each into its first free cell. */
function moveToPage(fromP, idxs, toP) {
  if (fromP === toP) return;
  const src = cfg.pages[fromP].buttons, dst = cfg.pages[toP], ks = idxs.map((i) => src[i]);
  ks.forEach((k) => {
    src.splice(src.indexOf(k), 1);
    delete k.row; delete k.col; delete k.cell; // the old page's cell means nothing on the new one
    dst.buttons.push(k);
    settle(dst, k);
  });
  sel = { p: toP, b: dst.buttons.length - 1 };
  group = ks.length > 1 ? { of: ks[ks.length - 1], keys: new Set(ks) } : null;
  changed();
}

/** #rgb or #rrggbb to the #rrggbb that <input type=color> needs. */
function fullHex(c) {
  return c.length === 4 ? "#" + c[1] + c[1] + c[2] + c[2] + c[3] + c[3] : c;
}

// Copied verbatim from ownInk in web/app.js: editor preview and deck must agree.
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

/** An Iconoir symbol from the sprite; its strokes take the text color. */
function symEl(name, cls) {
  const svg = document.createElementNS(SVG_NS, "svg");
  if (cls) svg.setAttribute("class", cls);
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS(SVG_NS, "use");
  use.setAttribute("href", "/icons.svg#" + name);
  svg.append(use);
  return svg;
}

function renderForm() {
  const k = button(), n = chosen().length;
  $("form").hidden = !k || n > 1;
  $("form-empty").hidden = !!k || !cfg;
  $("form-many").hidden = n < 2;
  $("form-many").textContent = n + " buttons selected. Drag to move them, Delete to remove them.";
  if (n > 1) return;
  if (k !== formOf) { formOf = k; formPreset = k && TapamoriPresets.match(k); formOwn = false; }
  if (!k) return;
  setVal($("f-label"), k.label);
  const symBtn = $("f-symbol");
  if (symBtn.dataset.sym !== (k.symbol || "")) {
    symBtn.dataset.sym = k.symbol || "";
    const old = symBtn.querySelector("svg");
    if (old) old.remove();
    if (k.symbol) symBtn.prepend(symEl(k.symbol));
    $("f-symbol-name").textContent = k.symbol || "None";
    $("f-symbol-name").className = k.symbol ? "" : "none";
  }
  // A fresh node: a late thumbnail for an earlier choice finds its node detached.
  const view = $("f-img-view").cloneNode(false);
  $("f-img-view").replaceWith(view);
  $("f-img-name").textContent = k.image || "No image";
  $("img-remove").disabled = !k.image;
  if (k.image) showImage(view, k.image, null);
  $("f-nocolor").checked = !k.color;
  // Without a color the picker starts from the design's default accent (a #rrggbb token in every design).
  setVal($("f-color"), k.color ? fullHex(k.color.toLowerCase()) : fullHex(getComputedStyle(document.documentElement).getPropertyValue("--accent-default").trim().toLowerCase()));
  // A matching preset shows by name; the stored keys or target are never rewritten by the match.
  const preset = formPreset;
  const tile = tileByKey(curKey(k));
  const actBtn = $("f-action"), actOld = actBtn.querySelector("svg");
  if (actOld) actOld.remove();
  if (tile) actBtn.prepend(symEl(tile.symbol));
  $("f-action-name").textContent = tile ? tile.name : TapamoriPresets.ACTION_NAMES[k.action] || k.action;
  $("f-does").textContent = TapamoriPresets.describe(k);
  // A preset hides what it fills in; "Own …" shows the fields as before.
  const fields = preset && !DISCORD_KEYS[k.action] ? [] : ACTIONS[k.action] || [];
  document.querySelectorAll("#form [data-field]").forEach((row) => { row.hidden = !fields.includes(row.dataset.field); });
  const [targetName, targetHint] = TARGET_FIELD[k.action] || TARGET_FIELD.launch;
  $("f-target-name").textContent = targetName;
  $("f-target").placeholder = targetHint;
  setVal($("f-target"), k.target || "");
  setVal($("f-scene"), k.scene || "");
  setVal($("f-filter"), k.filter || "");
  if (!OBS_LISTS[k.action]) {
    obsFor = null;
    for (const id of ["f-target", "f-scene", "f-filter"]) $(id).removeAttribute("list");
    $("f-target-hint").hidden = true;
  } else if (!obsFor || obsFor[0] !== k || obsFor[1] !== k.action) {
    obsFor = [k, k.action];
    obsNames(k.action, k, formInputs(), $("f-target-hint"));
  }
  setVal($("f-args"), k.args || "");
  $("f-keys").placeholder = DISCORD_KEYS[k.action] || "ctrl+shift+m";
  setVal($("f-keys"), k.keys || "");
  $("f-keys-hint").hidden = !DISCORD_KEYS[k.action];
  $("f-stat").value = k.stat || "";
  setVal($("f-text"), k.text || "");
  showCount($("f-text-count"), k.text || "");
  renderSteps();

  const pick = $("f-page");
  pick.textContent = "";
  const none = document.createElement("option");
  none.value = "";
  let linked = cfg.pages.indexOf(linkOf.get(k));
  if (linked < 0 && k.target) linked = cfg.pages.findIndex((pg) => sameName(pg.name, k.target));
  none.textContent = linked < 0 && k.target ? "Missing page: " + k.target : "Choose a page";
  pick.append(none);
  cfg.pages.forEach((pg, i) => {
    const o = document.createElement("option");
    o.value = String(i);
    o.textContent = pg.name.trim() || "Untitled";
    pick.append(o);
  });
  if (k.action === "page") pick.value = linked >= 0 ? String(linked) : "";

  const size = $("f-size"), cols = colsOf(page()), cell = cellsOf(page(), cols)[sel.b];
  const sizes = TapamoriGrid.sizeOptions(kindOf(k), cols);
  size.textContent = "";
  sizes.forEach((o, n) => size.append(new Option(o.label, String(n))));
  const at = sizes.findIndex((o) => o.w === cell.w && o.h === cell.h);
  if (at < 0) size.append(new Option("Current (" + cell.w + "x" + cell.h + ")", "cur"));
  size.value = at < 0 ? "cur" : String(at);

  $("b-earlier").disabled = sel.b === 0;
  $("b-later").disabled = sel.b === page().buttons.length - 1;
  $("f-hold-row").hidden = k.action !== "hotkey";
  $("f-hold").checked = !!k.hold;
  $("f-repeat-row").hidden = NO_REPEAT.includes(k.action) || (k.action === "hotkey" && !!k.hold);
  // A player or mixer takes no image; its two layouts are its two presets.
  $("f-image-row").hidden = k.action === "player" || k.action === "mixer";
  $("f-layout-row").hidden = k.action !== "player";
  // From the layout, not the matched preset: an own label or an unknown layout would leave the select blank.
  if (k.action === "player") $("f-layout").value = k.layout === "cover" ? "player-cover" : "player-compact";
  $("f-repeat").checked = k.repeat ?? REPEAT_DEFAULT.includes(k.action);
}

const formInputs = () => ({ target: $("f-target"), scene: $("f-scene"), filter: $("f-filter") });

/**
 * Fills the datalists of an OBS action's fields from OBS; free text still works. `o` is the key or step that holds the values,
 * `inputs` maps its fields to their inputs. `only` reloads just the lists that depend on that field.
 * The hint says why the first list is missing; a dependent list that fails stays empty.
 */
async function obsNames(a, o, inputs, hint, only) {
  for (const [field, path, id, from] of OBS_LISTS[a]) {
    if (only && from !== only) continue;
    const input = inputs[field];
    input.setAttribute("list", id);
    if (from && !o[from]) { $(id).replaceChildren(); continue; } // nothing to ask about yet
    const query = from ? "?" + OBS_QUERY[path] + "=" + encodeURIComponent(o[from]) : "";
    const { status, data } = await api("GET", "/api/editor/" + (path.startsWith("audio/") ? "" : "obs/") + path + query);
    if (input.getAttribute("list") !== id) return; // the field has moved on to another action
    const names = status === 200 && data && Array.isArray(data.names) ? data.names.filter((n) => typeof n === "string") : null;
    $(id).replaceChildren(...(names || []).map((n) => new Option(n)));
    if (!from) {
      hint.textContent = names ? "" : a === "audio_output" ? "Windows did not list the outputs. Type the device name as Windows shows it." : OBS_NO_LIST;
      hint.hidden = !!names;
    }
  }
}

const waitTotal = (steps) => steps.reduce((t, s) => t + (Number.isInteger(s.wait) ? s.wait : 0), 0);
const seconds = (ms) => String(ms / 1000);

function showCount(el, t) {
  const n = chars(t);
  el.textContent = n + " / " + MAX_TEXT;
  el.classList.toggle("over", n > MAX_TEXT);
}

let stepsOf = null;   // the key whose list is built
let stepsBuilt = [];  // its step objects, in order: a swap of equal kinds still differs
let stepFocus = null; // [index, button class] to focus after the next build

function stepEl(i) { return $("f-steps").children[i]; }

function focusStep(i) {
  const row = stepEl(i);
  if (row) row.querySelector("select").focus();
}

function stepRow(k, s, i) {
  const n = i + 1, li = document.createElement("li");
  li.className = "step";
  const head = document.createElement("div");
  head.className = "step-head";
  const sel = document.createElement("select");
  sel.setAttribute("aria-label", "Step " + n + " action");
  const labels = TapamoriPresets.ACTION_NAMES;
  for (const a of STEP_ACTIONS.concat("wait")) {
    const o = document.createElement("option");
    o.value = a;
    o.textContent = a === "wait" ? "Wait" : STEP_NAMES[a] || labels[a];
    sel.append(o);
  }
  sel.value = s.wait !== undefined ? "wait" : s.action;
  sel.onchange = () => {
    k.steps[i] = sel.value === "wait" ? { wait: 500 } : { action: sel.value };
    stepFocus = [i, "sel"];
    changed();
  };
  const tools = document.createElement("span");
  tools.className = "step-tools"; // wraps below the action as one group
  head.append(sel, tools);
  const tool = (cls, glyph, label, off, run) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "btn step-btn " + cls;
    b.textContent = glyph;
    b.title = label;
    b.setAttribute("aria-label", label + " (step " + n + ")");
    b.disabled = off;
    b.onclick = run;
    tools.append(b);
  };
  const move = (d, cls) => () => {
    k.steps.splice(i + d, 0, k.steps.splice(i, 1)[0]);
    stepFocus = [i + d, cls];
    changed();
  };
  tool("up", "\u2191", "Move up", i === 0, move(-1, "up"));
  tool("down", "\u2193", "Move down", i === k.steps.length - 1, move(1, "down"));
  tool("rm", "\u00d7", "Remove", false, () => {
    k.steps.splice(i, 1);
    stepFocus = [Math.min(i, k.steps.length - 1), "sel"];
    changed();
  });
  li.append(head);

  const field = (name, input) => {
    const l = document.createElement("label");
    l.className = "field";
    l.append(name + " ", input);
    li.append(l);
  };
  const textInput = (key, placeholder) => {
    const inp = document.createElement("input");
    inp.type = "text";
    inp.autocomplete = "off";
    inp.spellcheck = false;
    inp.placeholder = placeholder || "";
    inp.value = s[key] || "";
    inp.oninput = () => {
      if (inp.value) s[key] = inp.value; else delete s[key];
      changed();
    };
    return inp;
  };
  const a = s.action;
  if (s.wait !== undefined) {
    const inp = document.createElement("input");
    inp.type = "number";
    inp.min = 1; inp.max = MAX_WAIT; inp.step = 1;
    inp.setAttribute("inputmode", "numeric");
    inp.value = s.wait;
    inp.oninput = () => {
      s.wait = inp.valueAsNumber;
      if (Number.isNaN(s.wait)) s.wait = 0; // empty: reads as invalid at save
      changed();
    };
    field("Milliseconds", inp);
    return li;
  }
  const fields = ACTIONS[a] || [];
  const inputs = {};
  if (fields.includes("scene")) field("Scene", (inputs.scene = textInput("scene", "Scene name in OBS")));
  if (fields.includes("target")) {
    const [name, hint] = TARGET_FIELD[a] || TARGET_FIELD.launch;
    field(name, (inputs.target = textInput("target", hint)));
  }
  if (fields.includes("filter")) field("Filter", (inputs.filter = textInput("filter", "Filter name in OBS")));
  if (OBS_LISTS[a]) {
    const p = document.createElement("p");
    p.className = "hint";
    p.hidden = true;
    li.append(p);
    obsNames(a, s, inputs, p);
    for (const [name, inp] of Object.entries(inputs)) inp.addEventListener("change", () => obsNames(a, s, inputs, p, name));
  }
  if (fields.includes("args")) field("Arguments", textInput("args"));
  if (fields.includes("keys")) {
    const inp = textInput("keys", DISCORD_KEYS[a] || "ctrl+shift+m"), row = document.createElement("span");
    inp.setAttribute("aria-label", "Keys"); // the label also holds the Record button, whose text must not join the name
    row.className = "rec-row";
    row.append(inp, recordButton(inp));
    field("Keys", row);
    if (DISCORD_KEYS[a]) li.append(discordKeysHint());
  }
  if (fields.includes("text")) {
    const ta = document.createElement("textarea");
    ta.rows = 3;
    ta.spellcheck = false;
    ta.value = s.text || "";
    const count = document.createElement("span");
    count.className = "chars";
    count.setAttribute("aria-live", "polite");
    showCount(count, ta.value);
    ta.oninput = () => {
      if (ta.value) s.text = ta.value; else delete s.text;
      showCount(count, ta.value);
      changed();
    };
    field("Text", ta);
    li.lastChild.append(count);
  }
  return li;
}

/** Rebuilds the list only when its shape changes, so typing in a step keeps its focus. */
function renderSteps() {
  const k = button();
  if (!k || k.action !== "multi") { stepsOf = null; return; }
  const steps = k.steps || (k.steps = []);
  if (k !== stepsOf || steps.length !== stepsBuilt.length || steps.some((s, i) => s !== stepsBuilt[i])) {
    stepsOf = k;
    stepsBuilt = steps.slice();
    const list = $("f-steps");
    list.textContent = "";
    steps.forEach((s, i) => list.append(stepRow(k, s, i)));
  }
  $("step-add").disabled = steps.length >= MAX_STEPS;
  $("f-steps-sum").textContent = steps.length + " of " + MAX_STEPS + " steps \u00b7 " + seconds(waitTotal(steps)) + " s of " + seconds(MAX_WAIT) + " s waiting";
  if (stepFocus) {
    const [i, cls] = stepFocus;
    stepFocus = null;
    const row = stepEl(i);
    if (!row) return $("step-add").focus();
    const btn = cls !== "sel" && row.querySelector("." + cls + ":not(:disabled)") || row.querySelector(".step-btn:not(:disabled)");
    (cls === "sel" ? row.querySelector("select") : btn).focus();
  }
}

async function deleteButton() {
  const ks = chosen().map((i) => page().buttons[i]);
  if (!ks.length || !(await ask(ks.length > 1 ? "Delete the " + ks.length + " selected buttons?" : 'Delete the button "' + ks[0].label + '"?', "Delete"))) return;
  const list = page().buttons;
  ks.forEach((k) => { if (list.includes(k)) list.splice(list.indexOf(k), 1); });
  sel.b = -1;
  changed();
}

async function uploadImage(file) {
  if (file.size > MAX_IMAGE) return showBar(IMAGE_TOO_BIG, "error");
  const k = button(), id = k && idOf(k);
  const name = file.name.normalize("NFKD").replace(/[^\x20-\x7e]/g, "");
  const { status, data } = await api("POST", "/api/editor/image", null, file, { "X-File-Name": name });
  if (status === 413) return showBar((data && data.error) || IMAGE_TOO_BIG, "error");
  if (status !== 200 || !data || typeof data.name !== "string") return errorBar(status, data, false);
  showBar("");
  // The button that started the upload, even if another one is selected now or an undo copied it, while it is still in the draft.
  const target = id && cfg && cfg.pages.flatMap((pg) => pg.buttons).find((b) => idOf(b) === id);
  if (target) { target.image = data.name; changed(); }
}

/** The image picker: one tile per file in images\. */
async function openPicker() {
  const dlg = $("pick"), tiles = $("tiles");
  tiles.textContent = "";
  $("pick-msg").textContent = "";
  $("tiles-empty").hidden = true;
  dropThumbs();
  dlg.showModal();
  const { status, data } = await api("GET", "/api/editor/images");
  if (status !== 200 || !data || !Array.isArray(data.images)) {
    $("pick-msg").textContent = status === 0 ? OFFLINE : "Could not list the images (HTTP " + status + ").";
    return;
  }
  const k = button();
  $("tiles-empty").hidden = data.images.length > 0;
  data.images.forEach((name) => {
    const li = document.createElement("li");
    li.className = "tile";
    const use = document.createElement("button");
    use.type = "button";
    use.className = "tile-use";
    if (k && k.image && k.image.toLowerCase() === name.toLowerCase()) use.setAttribute("aria-current", "true");
    const view = document.createElement("span");
    view.className = "tile-view";
    const label = document.createElement("span");
    label.className = "tile-name";
    label.textContent = name;
    use.title = name; // the tile cuts long names short
    use.append(view, label);
    use.onclick = () => {
      if (button() === k && k) { k.image = name; changed(); }
      dlg.close();
    };
    showImage(view, name, null);
    const del = document.createElement("button");
    del.type = "button";
    del.className = "btn danger tile-del";
    del.textContent = "Delete image";
    del.setAttribute("aria-label", "Delete image " + name);
    if (imageUsed(name)) {
      del.disabled = true;
      del.title = "This image is used by a button";
    }
    del.onclick = async () => {
      if (!(await ask('Delete "' + name + '" from the images folder?', "Delete"))) return;
      const r = await api("DELETE", "/api/editor/image/" + encodeURIComponent(name));
      if (r.status === 204 || r.status === 404) { // 404: already gone
        forgetImage(name);
        dropThumb(name);
        li.remove();
        $("tiles-empty").hidden = tiles.children.length > 0;
        return;
      }
      const msg = (r.data && r.data.error) || (r.status === 0 ? OFFLINE : "Could not delete the image (HTTP " + r.status + ").");
      $("pick-msg").textContent = msg; // the bar sits behind the open dialog
      showBar(msg, "error");
    };
    li.append(use, del);
    tiles.append(li);
  });
}

/** The tile of the current action: the matched preset, else the plain action (always, after "Own …"). */
const curKey = (k) => formOwn ? "action:" + k.action : formPreset || TapamoriPresets.currentKey(k);
const tileByKey = (key) => TapamoriPresets.tiles().flatMap((g) => g.tiles).find((t) => t.key === key);

/** Choosing a tile in the action menu: a preset, or a plain action. */
async function chooseAction(tile) {
  const k = button(), next = tile.preset ? "preset:" + tile.preset : tile.action;
  if (tile.key === curKey(k)) return; // already current: re-applying would reset what was edited
  const n = k.steps ? k.steps.length : 0;
  if (k.action === "multi" && n && next !== "multi" && !(await ask("Remove " + n + (n === 1 ? " step?" : " steps?"), "Remove"))) return;
  // "Own …" for the action the preset already uses: show the fields, keep them.
  if (next === k.action) {
    formPreset = null;
    formOwn = true;
    changed();
    return;
  }
  if (next.startsWith("preset:")) {
    if (!guarded(page(), k, () => {
      linkOf.delete(k);
      if (freshLabel.delete(k)) k.label = ""; // the untouched default counts as empty, once, so the preset names the key
      TapamoriPresets.apply(k, next.slice(7), formPreset);
    })) return;
    formPreset = next.slice(7);
    formOwn = false;
    changed();
    return;
  }
  if (!guarded(page(), k, () => {
    linkOf.delete(k);
    Object.assign(k, { action: next, target: null, args: null, keys: null, text: null, stat: next === "stat" ? "cpu" : null, scene: null, filter: null, steps: next === "multi" ? [] : null, repeat: null, hold: null, layout: null });
  })) return;
  formPreset = null;
  formOwn = false;
  changed();
}

/** The action menu: a search field and one grid of tiles per group; arrows move in reading order, Enter picks, Esc closes. */
function openActionMenu() {
  const k = button(), dlg = $("action-menu"), q = $("am-q");
  q.value = "";
  renderActionMenu(k);
  dlg.showModal();
  q.focus();
}

function renderActionMenu(k) {
  const body = $("am-body"), cur = curKey(k);
  const groups = TapamoriPresets.filterTiles(TapamoriPresets.tiles(), $("am-q").value);
  body.textContent = "";
  $("am-empty").hidden = groups.length > 0;
  groups.forEach((g, gi) => {
    const sec = document.createElement("section"), h = document.createElement("h3"), grid = document.createElement("div");
    h.id = "am-g" + gi;
    h.textContent = g.name;
    grid.className = "am-grid";
    grid.setAttribute("role", "group");
    grid.setAttribute("aria-labelledby", h.id);
    g.tiles.forEach((t) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "am-tile";
      b.tabIndex = -1; // one tab stop for the menu: the arrows move inside it
      b.setAttribute("aria-pressed", String(t.key === cur));
      b.append(symEl(t.symbol));
      const name = document.createElement("span");
      name.textContent = t.name;
      b.append(name);
      b.onclick = () => {
        $("action-menu").close();
        if (button() === k) chooseAction(t);
      };
      grid.append(b);
    });
    sec.append(h, grid);
    body.append(sec);
  });
  const first = body.querySelector('[aria-pressed="true"]') || body.querySelector(".am-tile");
  if (first) first.tabIndex = 0;
}

function wireActionMenu() {
  const dlg = $("action-menu"), body = $("am-body"), q = $("am-q");
  $("f-action").onclick = openActionMenu;
  $("am-close").onclick = () => dlg.close();
  dlg.addEventListener("close", () => { if (!$("form").hidden) $("f-action").focus(); });
  dlg.addEventListener("click", (e) => { if (e.target === dlg) dlg.close(); }); // the backdrop
  q.addEventListener("input", () => { if (button()) renderActionMenu(button()); });
  const tiles = () => [...body.querySelectorAll(".am-tile")];
  const goto = (t) => { tiles().forEach((x) => { x.tabIndex = -1; }); t.tabIndex = 0; t.focus(); };
  q.addEventListener("keydown", (e) => {
    const all = tiles();
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); dlg.close(); return; } // one press, whatever the field holds
    if (e.key === "Enter" && q.value.trim() && all.length) { e.preventDefault(); all[0].click(); }
    if (e.key === "ArrowDown" && all.length) { e.preventDefault(); goto(body.querySelector('[tabindex="0"]') || all[0]); }
  });
  body.addEventListener("keydown", (e) => {
    const all = tiles(), i = all.indexOf(document.activeElement);
    if (i < 0) return;
    let to;
    if (e.key === "ArrowRight") to = all[i + 1];
    else if (e.key === "ArrowLeft") to = all[i - 1];
    else if (e.key === "Home") to = all[0];
    else if (e.key === "End") to = all[all.length - 1];
    else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      // The nearest row above or below, then the tile in it closest across; a group heading does not break the walk.
      const r = all[i].getBoundingClientRect(), down = e.key === "ArrowDown";
      const rows = all.filter((t) => (down ? t.getBoundingClientRect().top > r.top + 1 : t.getBoundingClientRect().top < r.top - 1));
      if (rows.length) {
        const rowTop = down ? Math.min(...rows.map((t) => t.getBoundingClientRect().top)) : Math.max(...rows.map((t) => t.getBoundingClientRect().top));
        to = rows.filter((t) => t.getBoundingClientRect().top === rowTop)
          .sort((a, b) => Math.abs(a.getBoundingClientRect().left - r.left) - Math.abs(b.getBoundingClientRect().left - r.left))[0];
      } else if (!down) { q.focus(); e.preventDefault(); return; }
    } else return;
    e.preventDefault();
    if (to) goto(to);
  });
}

/** The symbol picker: "None" and every symbol, one button each; arrows move, Enter picks, Esc closes. */
function openSymbols() {
  const k = button(), dlg = $("symbols"), grid = $("sym-grid");
  grid.textContent = "";
  [null].concat(symbols).forEach((name) => {
    const b = document.createElement("button");
    b.type = "button";
    b.className = name ? "glyph" : "glyph none";
    b.tabIndex = -1; // one tab stop for the grid: the arrows move inside it
    b.setAttribute("aria-label", name || "None");
    if ((k.symbol || null) === name) b.setAttribute("aria-current", "true");
    b.append(name ? symEl(name) : document.createElement("i")); // None: an empty dashed slot (CSS)
    const t = document.createElement("span");
    t.textContent = name || "None";
    b.append(t);
    b.onclick = () => {
      if (button() === k) { k.symbol = name; changed(); }
      dlg.close();
    };
    grid.append(b);
  });
  const cur = grid.querySelector("[aria-current]") || grid.firstChild;
  cur.tabIndex = 0;
  dlg.showModal();
  cur.focus();
}

function wireSymbols() {
  const grid = $("sym-grid");
  $("f-symbol").onclick = openSymbols;
  $("f-symbol-h").onclick = () => $("f-symbol").focus(); // like a label: a button cannot take one without losing its name
  $("sym-close").onclick = () => $("symbols").close();
  $("symbols").addEventListener("close", () => { if (!$("form").hidden) $("f-symbol").focus(); });
  grid.addEventListener("keydown", (e) => {
    const items = [...grid.children], i = items.indexOf(document.activeElement);
    if (i < 0) return;
    const cols = items.filter((b) => b.offsetTop === items[0].offsetTop).length; // as laid out at this width
    const to = { ArrowLeft: i - 1, ArrowRight: i + 1, ArrowUp: i - cols, ArrowDown: i + cols, Home: 0, End: items.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    if (to < 0 || to >= items.length) return;
    items[i].tabIndex = -1;
    items[to].tabIndex = 0;
    items[to].focus();
  });
}

/** Pointer drag of a preview key: onto a free cell, or onto a page in the list to move it there. The corner handle resizes. */
function wireDrag() {
  const grid = $("grid");
  const keys = () => [...grid.querySelectorAll(".key")];
  /** The cell under a point, or null outside the grid. clamp: the nearest cell instead. */
  const cellAt = (x, y, clamp) => {
    // Against the real cell boxes: a row with a slider or player can be taller than its neighbours.
    const els = grid.querySelectorAll(".cell"), cols = colsOf(page()), rows = els.length / cols;
    const lefts = [], tops = [];
    for (let c = 0; c < cols; c++) lefts.push(els[c].getBoundingClientRect().left);
    for (let r = 0; r < rows; r++) tops.push(els[r * cols].getBoundingClientRect().top);
    const last = els[els.length - 1].getBoundingClientRect();
    const at = (edges, v) => { let n = 0; edges.forEach((e, i) => { if (v >= e) n = i + 1; }); return n; };
    const col = at(lefts, x), row = at(tops, y);
    if (clamp) return { row: Math.max(row, 1), col: Math.max(col, 1) };
    return col && row && x <= last.right && y <= last.bottom ? { row, col } : null;
  };
  // Arrows move between free cells: the nearest one in that direction on the same row or column.
  grid.addEventListener("keydown", (e) => {
    const at = e.target.closest(".cell.is-free"), step = { ArrowLeft: [0, -1], ArrowRight: [0, 1], ArrowUp: [-1, 0], ArrowDown: [1, 0] }[e.key];
    if (!at || !step || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    e.preventDefault();
    const r = +at.dataset.row, c = +at.dataset.col;
    const next = [...grid.querySelectorAll(".cell.is-free")]
      .filter((x) => (step[0] ? +x.dataset.col === c && (+x.dataset.row - r) * step[0] > 0 : +x.dataset.row === r && (+x.dataset.col - c) * step[1] > 0))
      .sort((a, b) => Math.abs(+a.dataset.row - r) + Math.abs(+a.dataset.col - c) - Math.abs(+b.dataset.row - r) - Math.abs(+b.dataset.col - c))[0];
    if (!next) return;
    at.tabIndex = -1;
    next.tabIndex = 0;
    next.focus();
  });
  grid.addEventListener("click", (e) => {
    if (swallowClick) { swallowClick = false; return; }
    const free = e.target.closest(".cell.is-free");
    if (free) return addKey(+free.dataset.row, +free.dataset.col);
    const el = e.target.closest(".key");
    const i = keys().indexOf(el);
    if (i < 0) return; // a click that ended a drag lands on a detached key
    if (e.ctrlKey || e.metaKey || e.shiftKey) toggleKey(i); else selectKey(i);
  });
  grid.addEventListener("pointerdown", (e) => {
    heldId = null; // a release that never came (outside the window) must not cost this press its click
    if (e.button !== 0 || (drag && drag.on) || band) return; // a press that never became a drag is replaced
    const multi = e.ctrlKey || e.metaKey || e.shiftKey;
    if (e.target.closest(".cell.is-free")) {
      band = { id: e.pointerId, x: e.clientX, y: e.clientY, on: false, add: multi, el: null };
      return;
    }
    const el = e.target.closest(".key");
    if (!el || multi) return; // Ctrl- or Shift-click toggles the key, on click
    const i = keys().indexOf(el), ch = chosen();
    const resize = !!e.target.closest(".handle") && i === sel.b;
    // A press on one of several chosen keys keeps them all, to drag them; a click without a drag then chooses just it.
    if (!(ch.length > 1 && ch.includes(i))) selectKey(i);
    if (!exactCells(page())) return showBar(DRAFT_MSG, "error"); // a draft that does not fit is never dragged: that would pin the fallback preview
    drag = { i, el, p: sel.p, key: page().buttons[i], group: chosen(), id: e.pointerId, x: e.clientX, y: e.clientY, on: false, resize, ghost: null, at: null, toPage: -1 };
    if (resize) startDrag(e); // no threshold: the handle only does this
  });
  // On the document: a fast move can leave the grid before the drag starts and captures the pointer.
  document.addEventListener("pointermove", (e) => {
    // No button held: the release was lost (let go over another window), so the gesture is over.
    if (band && e.pointerId === band.id) return e.buttons ? trackBand(e) : endBand(false);
    if (!drag || e.pointerId !== drag.id) return;
    if (!e.buttons) return endDrag(false);
    if (!drag.on) {
      if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) < DRAG_PX) return;
      startDrag(e);
    }
    trackDrag(e.clientX, e.clientY);
  });
  document.addEventListener("pointerup", (e) => {
    if (e.pointerId === heldId) {
      heldId = null;
      swallowClick = true;
      setTimeout(() => { swallowClick = false; }, 0); // the click comes in the same task
      return;
    }
    if (band && e.pointerId === band.id) return endBand(true);
    if (!drag || e.pointerId !== drag.id) return;
    endDrag(drag.on);
  });
  document.addEventListener("pointercancel", () => { heldId = null; endBand(false); endDrag(false); });
  grid.addEventListener("lostpointercapture", () => { if (drag && drag.on) endDrag(false); if (band && band.on) endBand(false); });
  window.addEventListener("blur", () => { endBand(false); endDrag(false); }); // a release in another window never arrives

  function trackBand(e) {
    if (band.dead) return;
    if (!band.on) {
      if (Math.hypot(e.clientX - band.x, e.clientY - band.y) < DRAG_PX) return;
      band.on = true;
      grid.setPointerCapture(band.id); // the release still arrives outside the window
      band.el = document.createElement("div");
      band.el.className = "band";
      band.el.setAttribute("aria-hidden", "true");
      document.body.append(band.el);
      document.body.classList.add("is-banding");
      // The band stays inside what the scroll panes show, so keys scrolled out of sight are never chosen.
      band.clip = { left: 0, top: 0, right: innerWidth, bottom: innerHeight };
      for (let p = grid.parentElement; p; p = p.parentElement) {
        if (!/auto|scroll|hidden/.test(getComputedStyle(p).overflowY)) continue;
        const r = p.getBoundingClientRect(), c = band.clip;
        band.clip = { left: Math.max(c.left, r.left), top: Math.max(c.top, r.top), right: Math.min(c.right, r.right), bottom: Math.min(c.bottom, r.bottom) };
      }
    }
    band.cx = Math.min(Math.max(e.clientX, band.clip.left), band.clip.right);
    band.cy = Math.min(Math.max(e.clientY, band.clip.top), band.clip.bottom);
    Object.assign(band.el.style, { left: Math.min(band.x, band.cx) + "px", top: Math.min(band.y, band.cy) + "px", width: Math.abs(band.cx - band.x) + "px", height: Math.abs(band.cy - band.y) + "px" });
  }

  /** drop: choose the keys the rectangle touches (with Ctrl or Shift, besides those chosen); otherwise nothing changes. */
  function endBand(drop) {
    const b = band;
    band = null;
    if (!b || !b.on) return;
    if (!b.dead) { b.el.remove(); document.body.classList.remove("is-banding"); }
    if (grid.hasPointerCapture(b.id)) grid.releasePointerCapture(b.id);
    swallowClick = true;
    setTimeout(() => { swallowClick = false; }, 0); // the click comes in the same task
    if (!drop || b.dead || !cfg) return;
    const pg = page(), els = keys();
    // Against the keys as drawn: a corner in the gap between cells must not reach the key beside it.
    const l = Math.min(b.x, b.cx), r = Math.max(b.x, b.cx), t = Math.min(b.y, b.cy), btm = Math.max(b.y, b.cy);
    const hit = pg.buttons.filter((k, i) => { const e = els[i].getBoundingClientRect(); return e.left < r && e.right > l && e.top < btm && e.bottom > t; });
    const ks = b.add ? [...new Set(chosen().map((i) => pg.buttons[i]).concat(hit))] : hit;
    const of = ks.includes(button()) ? button() : ks[ks.length - 1];
    selectKey(of ? pg.buttons.indexOf(of) : -1, ks);
  }
  // Esc: the band goes, but the gesture is tracked until release, so its click cannot add a key.
  cancelBand = () => {
    if (!band || !band.on || band.dead) return;
    band.dead = true;
    band.el.remove();
    document.body.classList.remove("is-banding");
  };

  function startDrag(e) {
    drag.on = true;
    drag.el.setPointerCapture(e.pointerId);
    document.body.classList.add("is-dragging");
    const pg = page();
    drag.cols = colsOf(pg);
    drag.cells = exactCells(pg);
    drag.cellEls = [...grid.querySelectorAll(".cell")];
    const c = drag.cells[drag.i];
    if (drag.resize) {
      drag.bounds = TapamoriGrid.bounds(kindOf(drag.key), drag.cols);
      drag.size = null;
      return;
    }
    // Which cell of the key was grabbed, so a tall key lands where its grabbed part is pointed.
    const press = cellAt(drag.x, drag.y, true);
    drag.offR = Math.min(Math.max(press.row - c.row, 0), c.h - 1);
    drag.offC = Math.min(Math.max(press.col - c.col, 0), c.w - 1);
    const r = drag.el.getBoundingClientRect();
    drag.dx = drag.x - r.left;
    drag.dy = drag.y - r.top;
    const ghost = drag.el.cloneNode(true);
    ghost.classList.add("ghost");
    ghost.removeAttribute("aria-pressed");
    ghost.setAttribute("aria-hidden", "true");
    ghost.style.width = r.width + "px";
    ghost.style.height = r.height + "px";
    drag.ghost = ghost;
    document.body.append(ghost);
    drag.group.forEach((j) => keys()[j].classList.add("is-lifted"));
  }

  function trackDrag(x, y) {
    const c = drag.cells[drag.i];
    if (drag.resize) {
      const t = cellAt(x, y, true);
      const b = drag.bounds, r = TapamoriGrid.fitSize(drag.cells, drag.i, t.col - c.col + 1, t.row - c.row + 1, b.minW, b.minH, b.maxH, drag.cols, kindOf(drag.key));
      if (r) {
        drag.size = r;
        placeKey(drag.el, { row: c.row, col: c.col, w: r.w, h: r.h });
      }
      return;
    }
    const over = document.elementFromPoint(x, y);
    const pageBtn = over && over.closest("#page-list button");
    // Over a page entry the ghost shrinks beside the pointer, so the entry it lands on stays visible.
    drag.ghost.style.transform = pageBtn
      ? "translate(" + (x + 14) + "px, " + (y + 14) + "px) scale(.45)"
      : "translate(" + (x - drag.dx) + "px, " + (y - drag.dy) + "px)";
    const pages = [...$("page-list").querySelectorAll("button")];
    pages.forEach((b) => b.classList.toggle("is-drop", b === pageBtn));
    drag.toPage = pageBtn ? pages.indexOf(pageBtn) : -1;
    drag.at = null;
    const t = pageBtn ? null : cellAt(x, y, false);
    // The offset of the grabbed key; the chosen keys move with it.
    const dr = t ? t.row - drag.offR - c.row : 0, dc = t ? t.col - drag.offC - c.col : 0;
    const ok = !!t && TapamoriGrid.groupFits(drag.cells, drag.group, dr, dc, drag.cols);
    // The cells the keys would cover turn accent when they all fit there, red when they do not.
    drag.cellEls.forEach((el, n) => {
      const r = Math.floor(n / drag.cols) + 1 - dr, k = (n % drag.cols) + 1 - dc;
      const inside = !!t && drag.group.some((j) => { const g = drag.cells[j]; return r >= g.row && r < g.row + g.h && k >= g.col && k < g.col + g.w; });
      el.classList.toggle("is-target", inside && ok);
      el.classList.toggle("is-bad", inside && !ok);
    });
    if (ok) drag.at = { dr, dc };
  }
}

/** drop: apply the move or resize; otherwise everything stays as it was. */
function endDrag(drop) {
  const d = drag;
  drag = null;
  if (d && d.redraw) renderGrid();
  if (!d || !d.on) return;
  if (d.ghost) d.ghost.remove();
  $("grid").querySelectorAll(".key.is-lifted").forEach((el) => el.classList.remove("is-lifted"));
  swallowClick = true;
  setTimeout(() => { swallowClick = false; }, 0); // the click comes in the same task; it must not choose one key of the group
  document.body.classList.remove("is-dragging");
  document.querySelectorAll("#page-list .is-drop").forEach((b) => b.classList.remove("is-drop"));
  d.cellEls.forEach((el) => el.classList.remove("is-target", "is-bad"));
  if (d.el.hasPointerCapture(d.id)) d.el.releasePointerCapture(d.id);
  if (d.resize) placeKey(d.el, d.cells[d.i]); // back to where it was, unless the drop below redraws it
  if (!drop || d.redraw) return;
  if (d.resize) {
    if (d.size) resizeKey(page(), d.i, d.size.w, d.size.h);
  } else if (d.toPage >= 0) {
    moveToPage(sel.p, d.group, d.toPage);
  } else if (d.at) {
    moveKeys(page(), d.group, d.at.dr, d.at.dc);
  }
}

/** Pointer drag of a page in the list: dropped between two pages, it moves there. Up and Down do the same by keyboard. */
function wirePageDrag() {
  const list = $("page-list");
  let swallow = false; // the click that ends a drag must not also choose the page
  list.addEventListener("click", (e) => { if (swallow) { swallow = false; e.stopPropagation(); } }, true);
  list.addEventListener("pointerdown", (e) => {
    const b = e.target.closest("button");
    swallow = false;
    if (!b || e.button !== 0 || drag || loading || !cfg || cfg.pages.length < 2) return;
    pageDrag = { from: [...list.querySelectorAll("button")].indexOf(b), b, id: e.pointerId, y: e.clientY, on: false, to: -1 };
  });
  document.addEventListener("pointermove", (e) => {
    const d = pageDrag;
    if (!d || e.pointerId !== d.id) return;
    if (!d.on) {
      if (Math.abs(e.clientY - d.y) < DRAG_PX) return;
      d.on = true;
      d.b.setPointerCapture(d.id);
      d.b.classList.add("is-lifted");
      document.body.classList.add("is-dragging");
    }
    // The gap nearest the pointer: before page n, or after the last when n is the count. Away from the list: no drop.
    const items = [...list.children], box = list.getBoundingClientRect();
    const near = e.clientX >= box.left && e.clientX <= box.right && e.clientY >= box.top - 24 && e.clientY <= box.bottom + 24;
    d.to = near ? items.findIndex((li) => { const r = li.getBoundingClientRect(); return e.clientY < r.top + r.height / 2; }) : -1;
    if (near && d.to < 0) d.to = items.length;
    const still = d.to < 0 || d.to === d.from || d.to === d.from + 1; // a drop there changes nothing, so no line shows
    items.forEach((li, n) => {
      li.classList.toggle("drop-before", !still && n === d.to);
      li.classList.toggle("drop-after", !still && d.to === items.length && n === items.length - 1);
    });
  });
  document.addEventListener("pointerup", (e) => {
    if (!pageDrag || e.pointerId !== pageDrag.id) return;
    swallow = endPageDrag(true);
    if (swallow) setTimeout(() => { swallow = false; }, 0); // the click comes in the same task; a later Enter must still work
  });
  document.addEventListener("pointercancel", () => endPageDrag(false));
}

/** drop: move the page to the gap shown. Returns whether a drag was going on. */
function endPageDrag(drop) {
  const d = pageDrag;
  pageDrag = null;
  if (!d || !d.on) return false;
  d.b.classList.remove("is-lifted");
  document.body.classList.remove("is-dragging");
  [...$("page-list").children].forEach((li) => li.classList.remove("drop-before", "drop-after"));
  if (d.b.hasPointerCapture(d.id)) d.b.releasePointerCapture(d.id);
  const to = d.to > d.from ? d.to - 1 : d.to;
  if (!drop || to < 0 || to === d.from) return true;
  const ps = cfg.pages, cur = page();
  ps.splice(to, 0, ps.splice(d.from, 1)[0]);
  sel.p = ps.indexOf(cur); // the chosen page and key stay chosen, wherever they went
  changed();
  return true;
}

/** A Record button for a keys field: the next key pressed, with its modifiers, becomes the field's text. */
function recordButton(input) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "btn rec";
  b.textContent = "Record";
  b.setAttribute("aria-pressed", "false");
  b.title = "Press the shortcut to fill in Keys. Shortcuts with the Windows key, and some browser shortcuts like Ctrl+W, cannot be recorded: type those.";
  b.onclick = () => { if (rec && rec.b === b) stopRecording(); else startRecording(b, input); };
  b.addEventListener("blur", () => { if (rec && rec.b === b) stopRecording(); });
  return b;
}

function startRecording(b, input) {
  stopRecording();
  rec = { b, input };
  b.setAttribute("aria-pressed", "true");
  b.textContent = "Press keys\u2026";
}

function stopRecording() {
  if (!rec) return;
  rec.b.setAttribute("aria-pressed", "false");
  rec.b.textContent = "Record";
  rec = null;
}

/** While a Record button waits, every key press is the shortcut, never an editor or browser command. Esc alone cancels. */
function recordKey(e) {
  if (!rec) {
    if (recEat && e.repeat) { e.preventDefault(); e.stopPropagation(); }
    return;
  }
  if (!rec.b.isConnected) return stopRecording();
  e.preventDefault();
  e.stopPropagation();
  if (e.key === "Escape" && !e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey) return stopRecording();
  const combo = TapamoriPresets.comboOf(e);
  if (combo === null) return; // a modifier on its own: wait for the key
  if (combo === "") { rec.b.textContent = "Key not supported"; return; }
  const input = rec.input;
  stopRecording();
  recEat = true;
  input.value = combo;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

/** Shortcuts. Only Ctrl+S works while typing in a field. */
function shortcut(e) {
  if (e.key === "Escape" && drag && drag.on) { e.preventDefault(); heldId = drag.id; endDrag(false); return; }
  if (e.key === "Escape" && pageDrag && pageDrag.on) { e.preventDefault(); endPageDrag(false); return; }
  if (e.key === "Escape" && band && band.on) { e.preventDefault(); cancelBand(); return; }
  if (!cfg) return;
  const modal = document.querySelector("dialog[open]");
  if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "s") {
    e.preventDefault();
    if (!modal) save();
    return;
  }
  // A held key keeps its index until release, so no shortcut may move or delete keys meanwhile. Fields keep their own undo and copy.
  if (modal || drag || band || (pageDrag && pageDrag.on) || loading) return;
  const mod = (e.ctrlKey || e.metaKey) && !e.altKey, letter = e.key.toLowerCase();
  // Text fields keep the browser's own undo; a checkbox or menu has none, so there Ctrl+Z undoes the last change.
  if (mod && (letter === "z" || letter === "y") && !e.target.closest("textarea, input:not([type=checkbox]):not([type=radio]):not([type=color])")) {
    e.preventDefault();
    if (letter === "y" || e.shiftKey) redo(); else undo();
    return;
  }
  if (e.target.closest("input, select, textarea")) return;
  // Only Buttons shows the chosen key.
  if (view !== "buttons") return;
  if (e.key === "?" && !e.ctrlKey && !e.metaKey && !e.altKey) { e.preventDefault(); $("shortcuts").showModal(); return; }
  if (mod && !e.shiftKey && letter === "v" && clip) { e.preventDefault(); pasteKeys(clip); return; }
  if (!button()) return;
  const ch = chosen();
  if (e.key === "Escape" && ch.length > 1 && !mod && !e.altKey && !e.shiftKey) { e.preventDefault(); selectKey(sel.b); return; } // back to one key
  if (mod && !e.shiftKey && letter === "c" && !String(getSelection())) { // selected text copies as usual
    e.preventDefault();
    clip = chosenItems();
    showBar(ch.length > 1 ? "Copied " + ch.length + " buttons. Press Ctrl+V on any page to paste them." : 'Copied "' + button().label + '". Press Ctrl+V on any page to paste it.', "info");
    return;
  }
  if (mod && !e.shiftKey && letter === "d") { e.preventDefault(); if (ch.length > 1) pasteKeys(chosenItems()); else $("b-dup").click(); return; }
  if (e.key === "Delete" && !e.ctrlKey && !e.altKey && !e.metaKey) {
    e.preventDefault();
    deleteButton();
    return;
  }
  if (!e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
  if (e.key === "PageUp" || e.key === "PageDown") {
    e.preventDefault();
    const to = sel.p + (e.key === "PageUp" ? -1 : 1);
    if (cfg.pages[to]) moveToPage(sel.p, ch, to);
    return;
  }
  const step = { ArrowLeft: [0, -1], ArrowRight: [0, 1], ArrowUp: [-1, 0], ArrowDown: [1, 0] }[e.key];
  if (!step) return;
  e.preventDefault(); // Alt+Left would otherwise go back in history
  moveKeys(page(), ch, step[0], step[1]); // refused (edge, another key): nothing changes
}

function wire() {
  $("save").onclick = save;
  $("discard").onclick = discard;
  $("port").addEventListener("input", (e) => {
    const n = e.target.valueAsNumber;
    if (Number.isInteger(n) && n >= 0 && n <= 65535 && n !== cfg.port) { cfg.port = n; changed(); }
  });
  $("port").addEventListener("change", (e) => { e.target.value = String(cfg.port); });
  $("https").addEventListener("change", (e) => { cfg.https = e.target.checked; changed(); });
  // Default columns: every page without its own columns must still fit.
  $("columns").addEventListener("input", (e) => {
    const n = e.target.valueAsNumber;
    if (!(Number.isInteger(n) && n >= 1 && n <= 12) || n === cfg.columns) return;
    const blocked = cfg.pages.find((pg) => pg.columns == null && columnsBlocker(pg, n));
    if (blocked) return showBar(columnsBlocker(blocked, n), "error");
    if ($("bar-msg").textContent.startsWith("Cannot use ")) showBar("");
    cfg.columns = n;
    changed();
  });
  $("columns").addEventListener("change", (e) => { e.target.value = String(cfg.columns); });
  for (const id of ["theme", "theme-b"]) $(id).addEventListener("change", (e) => {
    cfg.theme = e.target.value === "default" ? null : e.target.value; // default is never written
    changed();
  });
  for (const id of ["mode", "mode-b"]) $(id).addEventListener("change", (e) => {
    cfg.mode = e.target.value === "system" ? null : e.target.value; // system is the default, never written
    changed();
  });
  $("icon-pick").addEventListener("change", (e) => {
    const v = e.target.value;
    cfg.icon = v === "gate" ? null : v; // gate is the default, never written
    showIcon(v);
    changed();
  });
  matchMedia("(prefers-color-scheme: light)").addEventListener("change", paintBar);

  // Pages
  $("page-add").onclick = () => {
    let n = 1;
    while (cfg.pages.some((pg) => sameName(pg.name, "Page " + n))) n++;
    cfg.pages.push({ name: "Page " + n, columns: null, apps: [], buttons: [] });
    sel = { p: cfg.pages.length - 1, b: -1 };
    changed();
    $("page-name").focus();
    $("page-name").select();
  };
  // Renaming carries along every page key bound to this page object.
  $("page-name").addEventListener("input", (e) => {
    const pg = page();
    pg.name = e.target.value;
    cfg.pages.forEach((other) => other.buttons.forEach((k) => {
      if (linkOf.get(k) === pg) k.target = pg.name.trim();
    }));
    changed();
  });
  $("page-cols").addEventListener("input", (e) => {
    if (e.target.validity.badInput) return; // "1e" reads as "", which must not reset to the default
    const pg = page(), n = e.target.value === "" ? null : Number(e.target.value);
    const msg = columnsBlocker(pg, n ?? cfg.columns);
    if (msg) return showBar(msg, "error"); // the page keeps its columns; the field shows the refused number until it loses focus
    if ($("bar-msg").textContent.startsWith("Cannot use ")) showBar("");
    pg.columns = n;
    changed();
  });
  $("page-cols").addEventListener("change", (e) => {
    const c = page().columns;
    e.target.value = c == null ? "" : String(c); // drop text the number field could not read
  });
  $("page-apps").addEventListener("input", (e) => {
    page().apps = e.target.value.split(",").map((a) => a.trim()).filter(Boolean);
    changed();
  });
  $("page-apps").addEventListener("change", renderPages); // show the tidied list once typing is done
  const move = (d) => {
    const ps = cfg.pages, to = sel.p + d;
    [ps[sel.p], ps[to]] = [ps[to], ps[sel.p]];
    sel.p = to;
    changed();
  };
  $("page-up").onclick = () => move(-1);
  $("page-down").onclick = () => move(1);
  $("page-del").onclick = async () => {
    const pg = page();
    const n = pg.buttons.length;
    if (cfg.pages.length === 1) return;
    if (n && !(await ask('Delete the page "' + pg.name.trim() + '" and its ' + (n === 1 ? "button" : n + " buttons") + "?", "Delete"))) return;
    cfg.pages.splice(cfg.pages.indexOf(pg), 1);
    sel = { p: Math.min(sel.p, cfg.pages.length - 1), b: -1 };
    changed();
  };

  // Button form: an empty text field is null, except the required label.
  const text = (id, field) => $(id).addEventListener("input", (e) => {
    if (field === "label") freshLabel.delete(button());
    button()[field] = field === "label" || e.target.value !== "" ? e.target.value : null;
    changed();
  });
  text("f-label", "label");
  text("f-target", "target");
  text("f-scene", "scene");
  text("f-filter", "filter");
  // A list that depends on another field is asked again once that field is committed.
  for (const field of ["scene", "target"]) {
    $("f-" + field).addEventListener("change", () => {
      const k = button();
      if (k && OBS_LISTS[k.action]) obsNames(k.action, k, formInputs(), $("f-target-hint"), field);
    });
  }
  text("f-args", "args");
  text("f-keys", "keys");
  $("f-text").addEventListener("input", (e) => {
    button().text = e.target.value || null;
    changed();
  });
  $("step-add").onclick = () => {
    const k = button();
    k.steps.push({ action: "mute" });
    stepFocus = [k.steps.length - 1, "sel"];
    changed();
  };
  $("f-color").addEventListener("input", (e) => { button().color = e.target.value; changed(); });
  $("f-nocolor").addEventListener("change", (e) => {
    button().color = e.target.checked ? null : $("f-color").value;
    changed();
  });
  wireActionMenu();
  $("f-stat").addEventListener("change", (e) => { button().stat = e.target.value; changed(); });
  // Same as picking the other player preset, so a default label or symbol follows it.
  $("f-layout").addEventListener("change", (e) => {
    if (!guarded(page(), button(), () => TapamoriPresets.apply(button(), e.target.value, formPreset))) return;
    formPreset = e.target.value;
    changed();
  });
  $("f-page").addEventListener("change", (e) => {
    const pg = cfg.pages[e.target.value];
    if (pg) linkOf.set(button(), pg); else linkOf.delete(button());
    button().target = pg ? pg.name.trim() : null;
    changed();
  });
  $("f-repeat").addEventListener("change", (e) => {
    const k = button();
    k.repeat = e.target.checked === REPEAT_DEFAULT.includes(k.action) ? null : e.target.checked;
    changed();
  });
  $("f-hold").addEventListener("change", (e) => {
    const k = button();
    k.hold = e.target.checked ? true : null;
    if (k.hold) k.repeat = null; // a hold key never repeats
    changed();
  });
  $("b-dup").onclick = () => {
    const copy = Object.assign({}, button());
    delete copy.row; delete copy.col; delete copy.cell; // the copy takes the first free cell, not the original's
    if (copy.steps) copy.steps = copy.steps.map((s) => Object.assign({}, s));
    if (linkOf.has(button())) linkOf.set(copy, linkOf.get(button()));
    page().buttons.splice(sel.b + 1, 0, copy);
    settle(page(), copy);
    sel.b++;
    changed();
  };
  $("b-del").onclick = deleteButton;
  // Order in the file. On a page without pinned keys that is the reading order of the deck; on a pinned page it changes nothing visible.
  const reorder = (d) => {
    const list = page().buttons, to = sel.b + d;
    [list[sel.b], list[to]] = [list[to], list[sel.b]];
    sel.b = to;
    changed();
    // At an end of the page the pressed button turns disabled: keep keyboard focus on the other one.
    const [pressed, other] = d < 0 ? ["b-earlier", "b-later"] : ["b-later", "b-earlier"];
    if ($(pressed).disabled) $(other).focus();
  };
  $("b-earlier").onclick = () => reorder(-1);
  $("b-later").onclick = () => reorder(1);
  $("b-add").onclick = () => {
    addKey();
    $("f-label").focus();
    $("f-label").select();
  };
  $("f-size").addEventListener("change", (e) => {
    const pg = page(), o = TapamoriGrid.sizeOptions(kindOf(button()), colsOf(pg))[e.target.value];
    if (o && !resizeKey(pg, sel.b, o.w, o.h, o.label === "Full width")) renderForm(); // the menu goes back to the size it has
  });

  // Image
  $("img-choose").onclick = openPicker;
  $("img-upload").onclick = () => $("img-file").click();
  $("img-file").addEventListener("change", (e) => {
    const file = e.target.files[0];
    e.target.value = ""; // the same file can be picked again
    if (file) uploadImage(file);
  });
  $("img-remove").onclick = () => { button().image = null; changed(); };
  $("pick-close").onclick = () => $("pick").close();
  $("sc-open").onclick = () => $("shortcuts").showModal();
  $("sc-close").onclick = () => $("shortcuts").close();
  $("shortcuts").addEventListener("click", (e) => { if (e.target === e.currentTarget) e.currentTarget.close(); }); // the backdrop

  wireDrag();
  wirePageDrag();
  new ResizeObserver(fitPreviewPlayers).observe($("grid"));
  $("f-keys").after(recordButton($("f-keys")));
  document.addEventListener("keydown", recordKey, true);
  document.addEventListener("keyup", () => { recEat = false; }, true);
  document.addEventListener("input", (e) => { nativeUndo = e.inputType === "historyUndo"; }, true); // before the field's own handler
  wireSymbols();
  wireIntegrations();
  wireShell();
  document.addEventListener("keydown", shortcut);

  window.addEventListener("beforeunload", (e) => {
    if (dirty) { e.preventDefault(); e.returnValue = ""; }
  });
}

async function start() {
  $("app").hidden = false;
  wire();
  showView(view);
  const sent = auth; // the storage listener may swap auth while load runs
  await load();
  if (editorSecret) {
    // Swap the per-launch secret for the long-lived token; if that fails, this tab keeps the secret.
    const { status, data } = await api("GET", "/api/editor/session");
    if (status === 200 && data && TOKEN_RE.test(data.token)) { auth = data.token; storeToken(auth); }
  } else if (lastStatus === 404) {
    if (storedToken() === sent) dropToken(); // a stale token: signed out elsewhere; keep a newer one another tab stored
    clearTimeout(pollTimer);
    $("app").hidden = true;
    $("bar").hidden = true; // the failed load's EXPIRED bar; the hint is the only message
    $("nosecret").hidden = false;
  }
  $("sign-out").disabled = false; // only now: a late answer to the swap above would bring back a revoked token
}

if (!auth) $("nosecret").hidden = false;
else start();
