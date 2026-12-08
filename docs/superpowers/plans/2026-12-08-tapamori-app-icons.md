# Tapamori App Icons Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the key-grid icon with five selectable app icons (Leaf, Flower, Gate, Tap, Seal; Gate default) that change the tray, iPad Home Screen, favicon and brand mark at runtime.

**Architecture:** The icon is a top-level config field (`icon`) parsed into `Deck.icon: AppIcon`. Rendered PNG and ICO files are committed and embedded with `include_bytes!` in a new `src/app_icons.rs`. The server serves the current icon's PNGs from the live deck. `replace_deck` publishes the icon on a `watch` channel, and a forwarder in `main.rs` tells the tray thread to swap its icon.

**Tech Stack:** Rust (axum 0.8, tokio, windows 0.62), plain JS (editor), Node + headless Chrome (one-off render script only).

**Spec:** `docs/superpowers/specs/2026-12-08-tapamori-app-icons-design.md`

## Global Constraints

- Values exactly: `leaf`, `flower`, `gate`, `tap`, `seal`; default `gate`; the app never writes `icon = "gate"`.
- Load error text exactly: ``line N: `icon` must be one of leaf, flower, gate, tap, seal``.
- UI labels exactly: field **App icon**; options Leaf, Flower, Gate, Tap, Seal; hint "On the iPad, remove Tapamori from the Home Screen and add it again to see the new icon."
- Tray ICO sizes 16, 20, 24, 32, 40, 48; EXE ICO (`assets/tapamori.ico`, Gate) 16, 20, 24, 32, 40, 48, 64, 128, 256. Tile PNGs 180, 192, 512, opaque truecolor (PNG color type 2, 8-bit).
- `/icon.png`, `/icon-192.png`, `/icon-512.png` and `/app-icons/<value>.png` are public with `Cache-Control: no-cache`.
- Source drawings (copy, do not redraw): `C:\Users\Phenix\AppData\Local\Temp\claude\79405a509b30cd1a\ff84ddc5-c1de-4d31-bed7-5a7ebb090f14\scratchpad\icons\` — leaf = `08-twin-leaf.svg`/`tile-08.svg`, flower = `09-four-leaf.svg`/`tile-09.svg`, gate = `10-gate-seal.svg`/`tile-10.svg`, tap = `11-tap-seal.svg`/`tile-11.svg`, seal = `12-carved-seal.svg`/`tile-12.svg`.
- Build/test: Rust `cmd /c "%USERPROFILE%\.xwin-bin\cargo-msvc.cmd test"` (and `build`); JS `node --test (Get-ChildItem web\*.test.js).FullName` from the worktree root (the bare directory form fails on Node 24). Use PowerShell; the Bash tool is broken. Do not run `cargo fmt`.
- Never use port 7878 for test instances; never trigger real PC actions (keys, volume, media, lock, URLs).
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Work only in the worktree `E:\Development\Tapamori\.worktrees\app-icons` (branch `feat/app-icons`).

## Review Focus

1. A hand edit with an unknown `icon` value: error bar with the line, the previous icon stays on tray and `/icon.png` (Task 3 test `bad_icon_reload_keeps_the_icon`).
2. A save that changes only the icon still reaches the tray watch (Task 3 test `save_publishes_the_icon`).
3. Explorer restart (TaskbarCreated) re-adds the current icon, not the start icon (Task 4, reviewer reads the TaskbarCreated path; checked by hand).
4. Discard after a preview restores favicon and brand mark to the saved icon (Task 5 test).
5. While HTTPS is on, the plain-HTTP setup page still gets `/icon.png` (Task 3: the existing plain-path test keeps `/icon.png` passing).

---

### Task 1: Icon assets and render script

**Files:**
- Create: `assets/icons/{leaf,flower,gate,tap,seal}.svg`, `assets/icons/{…}-tile.svg` (copies of the source drawings)
- Create: `tools/render-icons.mjs`
- Create (generated, committed): `web/app-icons/{value}-{180,192,512}.png`, `assets/icons/{value}.ico`
- Replace (generated): `assets/tapamori.ico`

**Interfaces:**
- Produces: the files above at exactly these paths; Task 3 embeds them.

- [ ] **Step 1:** Copy the ten SVGs from the source folder under the names above (mark → `<value>.svg`, tile → `<value>-tile.svg`).
- [ ] **Step 2: Write `tools/render-icons.mjs`** (Node, no npm dependencies). It finds Chrome (`C:\Program Files\Google\Chrome\Application\chrome.exe`) or Edge, renders with `--headless --screenshot --force-device-scale-factor=1 --hide-scrollbars`, transparent background for marks (`--default-background-color=00000000`). Approach: per icon, one HTML page laying out every needed size at known offsets, one screenshot, then crop the rectangles in Node (decode the PNG with `node:zlib`: inflate IDAT, undo filters; re-encode). Tiles are written as color type 2 (RGB, opaque); ICO entries as color type 6 (RGBA) PNGs inside an ICO (ICONDIR + ICONDIRENTRY per size, `bWidth`/`bHeight` 0 for 256). Writes all outputs listed in Files; `assets/tapamori.ico` from Gate's mark with the nine EXE sizes. Header comment: purpose and `node tools/render-icons.mjs` usage; one line that it is run by hand when a drawing changes.
- [ ] **Step 3: Run** `node tools/render-icons.mjs`. Expected: 15 PNGs, 5 ICOs, new `assets/tapamori.ico`, no errors.
- [ ] **Step 4: Verify** by reading a few outputs as images (Read tool): `gate-180.png`, `tap-512.png`, and the 16 px entry of `leaf.ico` (extract or render) show the right drawing, tiles full-bleed with no white border, mark corners transparent. Check with a short Node one-liner that every tile PNG has the right width/height and color type 2 and every ICO lists exactly the required sizes.
- [ ] **Step 5: Commit** `feat(icons): five app icon drawings, render script and rendered assets`.

### Task 2: Config field `icon`

**Files:**
- Modify: `src/config.rs` (enum next to `Theme` ~292; `Deck` ~330; `Deck::empty`; raw struct ~681; parse ~888; `EditConfig` ~482; edit conversion ~953; toml writer ~1496/1533; tests)

**Interfaces:**
- Produces: `pub enum AppIcon { Leaf, Flower, #[default] Gate, Tap, Seal }` (`Debug, Clone, Copy, PartialEq, Eq, Default`), `AppIcon::as_str(self) -> &'static str`, `AppIcon::ALL: [AppIcon; 5]` (order leaf, flower, gate, tap, seal), `AppIcon::from_str_opt(&str) -> Option<AppIcon>`; `Deck.icon: AppIcon`; `EditConfig.icon: Option<String>` (`serde(default, skip_serializing_if = "Option::is_none")`).

- [ ] **Step 1: Failing tests** in `config.rs` tests, same style as the `theme_*` tests:
  - `icon_defaults_to_gate`: no `icon` → `AppIcon::Gate`.
  - `icon_parses_all`: each of the five strings parses to its variant and `as_str` round-trips.
  - `icon_unknown_has_line`: `"columns = 4\nicon = 'pink'\n[[button]]…"` → `Err("line 2: `icon` must be one of leaf, flower, gate, tap, seal")`.
  - `to_toml_writes_icon_only_when_not_gate`: `None` and `Some("gate")` write no `icon`; `Some("tap")` writes `icon = "tap"` and parses back to `Tap`.
  - `edit_round_trips_icon`: `parse_edit("icon = 'leaf'\n…")` gives `Some("leaf")`; `icon = 'gate'` gives `None`.
- [ ] **Step 2:** Run `cargo-msvc test icon_` → FAIL (not defined).
- [ ] **Step 3:** Implement following exactly how `theme` is handled (raw `Spanned<String>`, error with span, editor writer omits default).
- [ ] **Step 4:** Run the full cargo test → PASS, 0 warnings.
- [ ] **Step 5: Commit** `feat(config): icon field`.

### Task 3: Embedded icons and server routes

**Files:**
- Create: `src/app_icons.rs` (declare `mod app_icons;` in `main.rs`)
- Modify: `src/server.rs` (`AppState` ~36, `replace_deck` ~255, routes ~1977-1980, test fixtures ~2148 and ~2368, PNG test ~2826), `src/main.rs` (`AppState` construction ~209)
- Delete: `web/icon.png`, `web/icon-192.png`, `web/icon-512.png`
- Modify: `README.md` header image → `web/app-icons/gate-192.png`

**Interfaces:**
- Consumes: Task 1 files; Task 2 `AppIcon`, `Deck.icon`.
- Produces: `app_icons::tile_png(icon: AppIcon, size: u32) -> &'static [u8]` (size 180/192/512, anything else panics in debug: callers pass constants); `app_icons::tray_ico(icon: AppIcon) -> &'static [u8]`; `AppState.icon: tokio::sync::watch::Sender<AppIcon>`, updated by `replace_deck` with `send_if_modified`.

- [ ] **Step 1: Failing tests:**
  - in `app_icons.rs`: `tiles_are_opaque_pngs_of_the_right_size` (every icon × size: PNG signature, IHDR width/height = size, color type 2); `tray_icos_have_the_six_sizes` (ICONDIR type 1, count 6, entry sizes 16,20,24,32,40,48); `exe_ico_is_gate_with_nine_sizes` (`include_bytes!("../assets/tapamori.ico")`: sizes 16,20,24,32,40,48,64,128,256 with 0 meaning 256).
  - in `server.rs`: `home_screen_icons_follow_the_deck` (replaces `home_screen_icons_are_opaque_pngs`: default deck → `/icon.png`, `/icon-192.png`, `/icon-512.png` bodies equal `tile_png(Gate, 180/192/512)`; after a save with `"icon":"tap"` they equal the Tap bytes; header `cache-control: no-cache`); `app_icon_previews` (`/app-icons/leaf.png` … `/app-icons/seal.png` equal `tile_png(v,180)`, `/app-icons/pink.png` → 404); `save_publishes_the_icon` (subscribe to `st.icon`, save with only `icon` changed → receiver sees `Tap`); `bad_icon_reload_keeps_the_icon` (write a toml with `icon = 'tap'`, reload; then `icon = 'pink'`, `GET /api/deck` → error contains `` `icon` must be one of``, `st.icon` still `Tap`, `/icon.png` still Tap bytes).
- [ ] **Step 2:** Run → FAIL.
- [ ] **Step 3:** Implement. `/app-icons/{name}` is one route matching `<value>.png`; it needs no pairing (public like `/icon.png`). Routes read `st.deck.lock()` for the current icon. Delete the three old PNGs; update any `include_bytes!("../web/icon…")` and the README image path.
- [ ] **Step 4:** Full cargo test → PASS, 0 warnings. `node --test web` → PASS.
- [ ] **Step 5: Commit** `feat(server): serve the chosen app icon`.

### Task 4: Tray icon swap

**Files:**
- Modify: `src/tray.rs` (`SmallIcon` ~196, `run` ~104, `TrayState`, window proc, TaskbarCreated path ~357), `src/main.rs` (pass the start icon to `tray::run`; spawn the forwarder)

**Interfaces:**
- Consumes: `app_icons::tray_ico`, `AppIcon`, `AppState.icon`.
- Produces: `pub fn tray::set_icon(icon: AppIcon)` (posts `WM_APP + 3` with the icon index in `WPARAM` to the tray window, like `request_quit`; no-op before the window exists); `tray::run(tooltip, start_icon: AppIcon, autostart_checked, on_command)`; `SmallIcon::from_ico(bytes: &[u8]) -> Result<SmallIcon, String>` (entry picked by `ico_entry`: exact width, else smallest wider, else largest; `LookupIconIdFromDirectoryEx` expects the resource format, not file-format ICOs; then `CreateIconFromResourceEx`, owned).

- [ ] **Step 1: Failing test** `every_tray_ico_makes_an_icon`: for each `AppIcon::ALL`, `SmallIcon::from_ico(tray_ico(icon))` is `Ok` with a non-null handle (real Windows call, harmless).
- [ ] **Step 2:** Run → FAIL.
- [ ] **Step 3:** Implement. At start, `SmallIcon::from_ico(tray_ico(start_icon))`, falling back to the existing resource/`IDI_APPLICATION` path on error. On `WM_APP + 3`: build the new `SmallIcon`; on error `logln!` and keep the old one; on success store it in `TrayState` (a `RefCell`), set `hIcon`, `NIM_MODIFY`, then drop the old icon. TaskbarCreated re-adds with the current handle. In `main.rs`, a tokio task does `while rx.changed().await.is_ok() { tray::set_icon(*rx.borrow()) }`.
- [ ] **Step 4:** Full cargo test → PASS, 0 warnings. Build release; start the EXE in a scratch folder with `port = 7995` and `icon = "tap"` (TOML without BOM), confirm the tray shows Tap, then change `icon` via `POST /api/editor/config` with the editor secret (`TAPAMORI_EDITOR_SECRET`, 64 hex) to `leaf` and confirm the swap (screenshot of the notification area or ask nothing: note in the report what you saw). Stop the instance by its PID.
- [ ] **Step 5: Commit** `feat(tray): swap the tray icon when the app icon changes`.

### Task 5: App icon field in the Tapamori app, docs, changelog

**Files:**
- Modify: `web/editor.html` (Settings → Deck, after Mode ~220; favicon `<link rel="icon">` ~8 and brand mark `<img class="mark">` ~17), `web/editor.js` (load ~1031-1042, change handlers ~2445, discard), `web/editor.css` or the editor's stylesheet, `web/consistency.test.js` (new IDs)
- Modify: `docs/editor.md` (Design section), `docs/configuration.md` (Top-level fields table), `CHANGELOG.md` (`[Unreleased]`)

**Interfaces:**
- Consumes: `cfg.icon` in the editor config JSON; `/app-icons/<value>.png`.
- Produces: a `fieldset` `#icon-pick` with five `input[type=radio][name=icon]` values `leaf…seal`, each label holding an `<img src="/app-icons/<v>.png" alt="">` tile and the visible name; hint `#icon-hint`.

- [ ] **Step 1: Failing test** in a new or existing `web/*.test.js` following how the editor's pure functions are tested (or `consistency.test.js` for markup): the five radios exist with the exact values and labels, the hint copy is exact, `editor.js` sets the favicon and brand mark to `/app-icons/<v>.png` from `cfg.icon || "gate"`.
- [ ] **Step 2:** Run `node --test web` → FAIL.
- [ ] **Step 3:** Implement: on load and on Discard, check the radio of `cfg.icon || "gate"` and point favicon + brand mark at its PNG; on change, `cfg.icon = v === "gate" ? null : v`, mark the draft dirty and update favicon + brand mark (same flow as the `theme` select). Disabled while loading, like `theme`. Selected tile: outline in the accent plus the native checked state; tiles at least 44 px; focus ring visible. Keep the existing styles; no new colors.
- [ ] **Step 4:** Docs: `configuration.md` gets an `icon` row (values, default `gate`, link to Design); `editor.md` Design section gets an **App icon** paragraph with the Home Screen hint and that the EXE file icon is always Gate; CHANGELOG `[Unreleased]` → `### Added`: the five icons and the choice, `### Changed`: the new default icon replaces the key grid.
- [ ] **Step 5:** `node --test web` → PASS; full cargo test → PASS. Run the link checker `node C:\Users\Phenix\AppData\Local\Temp\claude\79405a509b30cd1a\4da45be5-fcfa-43cf-b180-8a57659b3f49\scratchpad\checklinks.mjs <worktree>` if present; else check the edited links by hand.
- [ ] **Step 6:** Browser check on a test instance (port 7995, editor URL with secret): pick each icon, favicon and mark change, Save, reload shows the saved one, Discard after a change restores it. Screenshot the Settings → Deck group for the report.
- [ ] **Step 7: Commit** `feat(editor): choose the app icon`.
