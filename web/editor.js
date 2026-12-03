// Tapamori editor: pages on the left, the page's keys in the middle, the chosen key's form on the right.
// Config values only ever reach the page through textContent, value and attributes, never innerHTML.
"use strict";

// The tray opens /edit#<secret>. Keep the secret in memory only and drop it from the address bar at once.
const editorSecret = /^#[0-9a-f]{64}$/.test(location.hash) ? location.hash.slice(1) : "";
history.replaceState(null, "", "/edit");

const ACTIONS = {
  launch: ["target", "args"],
  hotkey: ["keys"],
  page: ["page"],
  volume_up: [], volume_down: [], mute: [], play_pause: [], next: [], previous: [], lock: [], volume: [],
};
const NO_REPEAT = ["volume", "page"];
const REPEAT_DEFAULT = ["volume_up", "volume_down"];
const MAX_PAGES = 20;
const SAVED_KEY = "tapamori.editor.saved";
const NOTICE = "Saving rewrites tapamori.toml. Comments are not kept; the previous file is saved as tapamori.toml.bak.";
const OFFLINE = "Tapamori is not running. Start it, then reload this page.";
const EXPIRED = "This editor session has ended. Open the editor from the Tapamori tray menu (Edit buttons).";

let cfg = null;   // EditConfig from the server
let rev = "";
let dirty = false;
let sel = { p: 0, b: -1 }; // b === -1: no key chosen
let broken = false; // the file on disk does not parse; Save stays locked
let saving = false;
// Page key -> the page object it opens. Renames follow this binding, never the name, so a
// name that collides with another page for a moment cannot capture that page's links.
let linkOf = new WeakMap();
let edits = 0; // counts changes, so an edit made while a save is in flight stays unsaved

const $ = (id) => document.getElementById(id);
const page = () => cfg && cfg.pages[sel.p];
const button = () => (page() && sel.b >= 0 ? page().buttons[sel.b] || null : null);
const sameName = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();
/** Typing into a field must never have its own value written back under the caret. */
function setVal(el, v) {
  if (document.activeElement !== el && el.value !== v) el.value = v;
}

async function api(method, path, body, rawBody) {
  const headers = { "X-Tapamori-Editor": editorSecret };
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
  try { data = await res.json(); } catch (e) { /* empty or non-JSON body */ }
  return { status: res.status, data };
}

/** Bar under the top bar; an empty msg hides it. action: { label, run }. */
function showBar(msg, kind, action) {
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
  const msg = (data && data.error) || "Tapamori answered with an error (" + status + ").";
  showBar(msg, "error", withReload ? { label: "Reload", run: load } : null);
}

function ask(text, okLabel) {
  const dlg = $("ask");
  $("ask-text").textContent = text;
  $("ask-ok").textContent = okLabel;
  dlg.returnValue = "";
  dlg.showModal();
  $("ask-ok").focus();
  return new Promise((resolve) => dlg.addEventListener("close", () => resolve(dlg.returnValue === "ok"), { once: true }));
}

async function load() {
  const { status, data } = await api("GET", "/api/editor/config");
  if (status === 200) {
    cfg = data.config;
    rev = data.rev;
    linkOf = new WeakMap();
    // The server rejects duplicate page names, so each loaded target names exactly one page.
    cfg.pages.forEach((pg) => pg.buttons.forEach((k) => {
      if (k.action === "page" && k.target) linkOf.set(k, cfg.pages.find((t) => sameName(t.name, k.target)));
    }));
    dirty = false;
    broken = false;
    if (!cfg.pages[sel.p]) sel = { p: 0, b: -1 };
    if (!page().buttons[sel.b]) sel.b = -1;
    showBar("");
  } else {
    // 422: the hand-edited file is broken. Without a config there is nothing to save.
    cfg = null;
    dirty = false;
    broken = true;
    errorBar(status, data, status === 422 || status === 500);
  }
  render();
}

function check(c) {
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
      if (k.action === "launch" && !k.target) return { p, b, msg: "Launch needs a target: a program, file or URL." };
      if (k.action === "hotkey" && !k.keys) return { p, b, msg: "Hotkey needs keys, for example ctrl+shift+m." };
      if (k.action === "page" && !(k.target && names.some((n) => sameName(n, k.target)))) {
        return { p, b, msg: "Choose the page this button opens." };
      }
    }
  }
  return null;
}

function savedBefore() {
  try { return localStorage.getItem(SAVED_KEY) === "1"; } catch (e) { return false; }
}

async function save() {
  if (!dirty || broken || saving) return;
  const found = check(cfg);
  if (found) {
    sel = { p: found.p, b: found.b };
    render();
    showBar(found.msg, "error");
    return;
  }
  if (!savedBefore()) {
    if (!(await ask(NOTICE, "Save"))) return;
    try { localStorage.setItem(SAVED_KEY, "1"); } catch (e) { /* no storage: the notice comes again next time */ }
  }
  saving = true;
  renderTop();
  const sent = edits;
  const { status, data } = await api("PUT", "/api/editor/config", { rev, config: cfg });
  saving = false;
  if (status === 200) {
    rev = data.rev;
    dirty = edits !== sent;
    showBar(data.restart ? "Restart Tapamori to use the new port" : "", "info");
  } else {
    errorBar(status, data, status === 409);
  }
  renderTop();
}

async function discard() {
  if (dirty && !(await ask("Discard all unsaved changes and reload tapamori.toml?", "Discard"))) return;
  load();
}

function changed() {
  edits++;
  dirty = true;
  render();
}

function render() {
  $("editor").hidden = !cfg;
  renderTop();
  renderPages();
  renderGrid();
  renderForm();
}

function renderTop() {
  $("save").disabled = !dirty || broken || saving;
  $("dirty").textContent = dirty ? "Unsaved changes" : "";
  $("port").disabled = !cfg;
  if (cfg) setVal($("port"), String(cfg.port));
}

function renderPages() {
  const list = $("page-list");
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
    b.onclick = () => { sel = { p: i, b: -1 }; render(); };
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

function renderGrid() {
  const grid = $("grid");
  const refocus = grid.contains(document.activeElement);
  grid.textContent = "";
  $("preview-h").textContent = cfg ? page().name.trim() || "Untitled" : "";
  if (!cfg) return;
  const pg = page();
  const cols = Math.max(1, Math.min(12, Math.round(pg.columns ?? cfg.columns) || 1));
  grid.parentElement.style.setProperty("--cols", cols); // the heading lines up with the grid
  pg.buttons.forEach((k, i) => {
    const el = document.createElement("button");
    el.type = "button";
    el.className = "key" + (k.action === "volume" ? " slider" : "") + (i === sel.b ? " is-sel" : "");
    el.setAttribute("aria-pressed", String(i === sel.b));
    if (k.color) el.style.setProperty("--accent", k.color);
    if (k.icon) {
      const icon = document.createElement("span");
      // Short text ("OBS", "F1") reads heavier than an emoji at the same size, as on the iPad.
      icon.className = /\p{Extended_Pictographic}/u.test(k.icon) ? "icon" : "icon is-text";
      icon.textContent = k.icon;
      icon.setAttribute("aria-hidden", "true");
      el.append(icon);
    }
    const label = document.createElement("span");
    label.className = "label";
    label.textContent = k.label;
    el.append(label);
    el.onclick = () => { sel.b = i; render(); };
    grid.append(el);
  });
  const add = document.createElement("button");
  add.type = "button";
  add.className = "key add-key";
  add.textContent = "+ Button";
  add.onclick = () => {
    pg.buttons.push({ label: "New button", action: "launch" });
    sel.b = pg.buttons.length - 1;
    changed();
    $("f-label").focus();
    $("f-label").select();
  };
  grid.append(add);
  if (refocus && sel.b >= 0) grid.children[sel.b].focus();
}

/** #rgb or #rrggbb to the #rrggbb that <input type=color> needs. */
function fullHex(c) {
  return c.length === 4 ? "#" + c[1] + c[1] + c[2] + c[2] + c[3] + c[3] : c;
}

function renderForm() {
  const k = button();
  $("form").hidden = !k;
  $("form-empty").hidden = !!k || !cfg;
  if (!k) return;
  setVal($("f-label"), k.label);
  setVal($("f-icon"), k.icon || "");
  $("f-nocolor").checked = !k.color;
  // Without a color the picker starts from the deck's default accent.
  setVal($("f-color"), k.color ? fullHex(k.color.toLowerCase()) : "#7fb4ff");
  $("f-action").value = k.action;
  const fields = ACTIONS[k.action] || [];
  document.querySelectorAll("#form [data-field]").forEach((row) => { row.hidden = !fields.includes(row.dataset.field); });
  setVal($("f-target"), k.target || "");
  setVal($("f-args"), k.args || "");
  setVal($("f-keys"), k.keys || "");

  const pick = $("f-page");
  pick.textContent = "";
  const none = document.createElement("option");
  none.value = "";
  none.textContent = k.target ? "Missing page: " + k.target : "Choose a page";
  pick.append(none);
  let linked = cfg.pages.indexOf(linkOf.get(k));
  if (linked < 0 && k.target) linked = cfg.pages.findIndex((pg) => sameName(pg.name, k.target));
  cfg.pages.forEach((pg, i) => {
    const o = document.createElement("option");
    o.value = String(i);
    o.textContent = pg.name.trim() || "Untitled";
    pick.append(o);
  });
  if (k.action === "page") pick.value = linked >= 0 ? String(linked) : "";

  $("f-repeat-row").hidden = NO_REPEAT.includes(k.action);
  $("f-repeat").checked = k.repeat ?? REPEAT_DEFAULT.includes(k.action);
}

function wire() {
  $("save").onclick = save;
  $("discard").onclick = discard;
  $("port").addEventListener("input", (e) => {
    const n = e.target.valueAsNumber;
    if (Number.isInteger(n) && n >= 0 && n <= 65535 && n !== cfg.port) { cfg.port = n; changed(); }
  });
  $("port").addEventListener("change", (e) => { e.target.value = String(cfg.port); });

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
    page().columns = e.target.value === "" ? null : Number(e.target.value);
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
    button()[field] = field === "label" || e.target.value !== "" ? e.target.value : null;
    changed();
  });
  text("f-label", "label");
  text("f-icon", "icon");
  text("f-target", "target");
  text("f-args", "args");
  text("f-keys", "keys");
  $("f-color").addEventListener("input", (e) => { button().color = e.target.value; changed(); });
  $("f-nocolor").addEventListener("change", (e) => {
    button().color = e.target.checked ? null : $("f-color").value;
    changed();
  });
  $("f-action").addEventListener("change", (e) => {
    Object.assign(button(), { action: e.target.value, target: null, args: null, keys: null, repeat: null });
    linkOf.delete(button());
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
  $("b-dup").onclick = () => {
    const copy = Object.assign({}, button());
    if (linkOf.has(button())) linkOf.set(copy, linkOf.get(button()));
    page().buttons.splice(sel.b + 1, 0, copy);
    sel.b++;
    changed();
  };
  $("b-del").onclick = async () => {
    if (!(await ask('Delete the button "' + button().label + '"?', "Delete"))) return;
    page().buttons.splice(sel.b, 1);
    sel.b = -1;
    changed();
  };

  window.addEventListener("beforeunload", (e) => {
    if (dirty) { e.preventDefault(); e.returnValue = ""; }
  });
}

if (!editorSecret) {
  $("nosecret").hidden = false;
} else {
  $("top").hidden = false;
  wire();
  load();
}
