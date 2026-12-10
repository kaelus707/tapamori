# Editor Session (v0.28) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** After one tray open in a browser, the editor works without the per-launch secret. A reload, a bookmark of `/edit` and an app restart all keep working.

**Architecture:** A persistent 64-hex editor token lives in `tapamori-state.json` (`pairing::State`). `editor_guard` accepts either the tray secret in the header or the token in a port-named HttpOnly, SameSite=Strict cookie, and every guarded response sets or refreshes that cookie. `editor.js` starts without a fragment secret and shows the hint only when the first config load gets a 404.

**Tech Stack:** Rust (axum 0.8, serde), vanilla JS (`web/editor.js`).

**Spec:** `docs/superpowers/specs/2026-12-10-tapamori-editor-session-design.md`

## Global Constraints

- **Build and test:** build and test only via `cmd //c "%USERPROFILE%\\.xwin-bin\\cargo-msvc.cmd" test`; plain cargo cannot link. JS tests: `node --test "web/*.test.js"`, with the glob quoted.
- **Cookie name:** `tapamori_editor_<port>`, where `<port>` is `st.port`.
- **Cookie attributes:** exactly `Path=/; HttpOnly; SameSite=Strict; Max-Age=34560000`, with no `Domain` and no `Secure`.
- **The token:**
  - 64 lowercase hex characters from `pairing::random_hex()`;
  - never logged, never in a response body, never in `/edit`'s HTML, and never in `State`'s `Debug` output;
  - compared only via `same_secret`.
- **Guard failures:** every one stays a bare `404` with an empty body, as today.
- **Writes:** they still need `same_origin`, and `local_request` stays required for every editor request.
- **Hint text, copied verbatim, used for both `#nosecret` and `EXPIRED`:** "Open Tapamori from the tray menu once in this browser. After that, a reload or a bookmark of this page works too."
- **Version:** `0.28.0-rc.1`.
- **Commits:** write commit messages with a bash heredoc, never a PowerShell here-string, and end each with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. **A state file from v0.27** (no `editor_token`) loads, keeps every device and its code, and gains a token that it saves.
2. **A new pairing code** (`new_code`), removing a device or rotating a token keeps the editor token unchanged.
3. **Two instances on different ports** use different cookie names, so a cookie for port A never authorises port B even if the token matches.
4. **A cookie is not enough on its own:**
   - a request with a correct cookie but a non-local peer or Host (DNS rebinding) gets 404;
   - a write with the cookie and a foreign `Origin` gets 404.
5. **Opening `/edit` with no secret and no cookie** shows the hint, not a broken app. Being offline shows the offline bar, not the hint.

---

### Task 1: Server: persistent editor token and cookie auth

**Files:**
- Modify: `src/pairing.rs`. This touches `State`, the `Debug` impl at line 53, `new_state` at line 204, `load_or_create`, `new_code`, and the tests.
- Modify: `src/server.rs`. This touches `editor_guard` at line 1724 and the tests. Look for existing editor-guard tests with `x-tapamori-editor` around lines 3169, 3390 and 3802.

**Interfaces:**
- Produces:
  - `pairing::State.editor_token: String`, with `#[serde(default)]`;
  - `Pairing::editor_token(&self) -> &str`;
  - `Pairing::is_editor_token(&self, token: &str) -> bool`;
  - `fn editor_cookie_name(port: u16) -> String` in `server.rs`.
- Consumes: `random_hex()`, `same_secret()`, `local_request()`, `same_origin()`.

- [ ] **Step 1: Write the failing pairing tests** in `src/pairing.rs` tests:
  - `editor_token_is_created_for_a_v027_state`: write `{"code":"123456","tokens":[],"devices":[]}` to a temp path and `load_or_create` it. Assert that `editor_token()` is 64 lowercase hex, and that the file on disk now holds the same token. Then reload it and assert the token is unchanged.
  - `editor_token_survives_new_code_remove_and_rotate`: take the token, run `new_code()`, `rotate(<device token>)` and `remove(<id>)` on a state with one device, and assert after each that `editor_token()` is unchanged.
  - `editor_token_is_not_in_debug`: assert that `format!("{:?}", state)` does not contain the token.
  - `is_editor_token_rejects_wrong_and_empty`: assert `true` for the token, and `false` for `""` and for the token with its last char changed.
- [ ] **Step 2: Run the tests and confirm they fail.** Run `cmd //c "%USERPROFILE%\\.xwin-bin\\cargo-msvc.cmd" test pairing::`. Expected: compile errors or FAILs.
- [ ] **Step 3: Implement the pairing side.**
  - Add `editor_token` to `State`, with `#[serde(default)]`.
  - `new_state()` fills it with `random_hex()`.
  - In `load_or_create`, if the loaded token is not 64 lowercase hex, set a new one and save it, the same way the reconcile path saves.
  - `new_code()` copies the old `editor_token` into the new state before saving.
  - In the `Debug` impl, print the token as redacted, or leave it out.
  - Add the two methods. `is_editor_token` returns `false` for an empty token and otherwise calls `same_secret`.
- [ ] **Step 4: Write the failing server tests** in `src/server.rs` tests, using the existing fixture style for local requests:
  - `editor_header_request_sets_the_session_cookie`: send a GET to `/api/editor/config` with the header secret. Expect 200, and a `set-cookie` of exactly `tapamori_editor_<port>=<token>; Path=/; HttpOnly; SameSite=Strict; Max-Age=34560000`. Also assert the body does not contain the token.
  - `editor_cookie_alone_is_accepted`: send a GET with only `cookie: tapamori_editor_<port>=<token>`. Expect 200.
  - `editor_cookie_for_another_port_is_refused`: send the right token under the name `tapamori_editor_<port+1>`. Expect 404.
  - `editor_wrong_cookie_is_refused`: send a wrong token. Expect 404 with an empty body and no `set-cookie`.
  - `editor_cookie_needs_a_local_host`: send the cookie with `Host: evil.example:<port>`. Expect 404.
  - `editor_cookie_write_needs_same_origin`: send a PUT to the config with the cookie and `Origin: http://evil.example`. Expect 404.
  - `edit_page_never_contains_the_token`: send a GET to `/edit`, and assert that the body does not contain the editor token.
- [ ] **Step 5: Run the tests and confirm they fail.**
- [ ] **Step 6: Implement `editor_guard`.**
  - Parse the `cookie` header(s) for the name `editor_cookie_name(st.port)`, splitting on `;` and trimming.
  - Accept the request if the header secret matches or the cookie passes `is_editor_token`.
  - Keep `local_request` and, for writes, `same_origin` exactly as they are.
  - After `next.run`, insert the `set-cookie` header on the response.
  - Lock `st.pairing` only briefly, and never across `.await`.
- [ ] **Step 7: Run the full suite and confirm it passes.** Run `cmd //c "%USERPROFILE%\\.xwin-bin\\cargo-msvc.cmd" test`. Expected: 0 failed.
- [ ] **Step 8: Commit** with `feat(editor): a persistent session cookie after one tray open`.

### Task 2: Editor start without the fragment, docs, version

**Files:**
- Modify: `web/editor.js`. This touches lines 5–12, `api()` at 143, `EXPIRED` at 78, line 845 (`showView` with `location.hash`), and the start block at lines 2679–2686.
- Modify: `web/editor.html` line 13 (the `#nosecret` text).
- Modify: `docs/editor.md` line 16, `CHANGELOG.md`, `Cargo.toml`, `Cargo.lock`.
- Test: `web/consistency.test.js`, if it already checks editor strings. Otherwise, no new JS test file.

**Interfaces:**
- Consumes: from Task 1, the server now accepts the cookie. `fetch` sends it on same-origin requests by default; do not set `credentials: "omit"` anywhere.

- [ ] **Step 1: Update `api()`** so it sends `x-tapamori-editor` only when `editorSecret` is non-empty.
- [ ] **Step 2: Update the start block.**
  - With a secret, behaviour stays as today.
  - Without a secret, show `#app` and run `wire()`, `showView(view)` and `load()` as well.
  - If the first config load answers HTTP 404, hide `#app` and show `#nosecret`.
  - If it gets a network failure (status 0), keep the app with the existing offline bar.
  - Implement this by having `load()` (or its caller) report the first-load status. Reuse the existing status handling around lines 229–236 rather than a second fetch.
- [ ] **Step 3: Update the text and the address bar.**
  - Set the `#nosecret` text in `editor.html` and the `EXPIRED` const to the exact hint text from Global Constraints.
  - Remove `+ location.hash` from line 845.
- [ ] **Step 4: Update the docs, changelog and version.**
  - `docs/editor.md` line 16: replace the sentence about the bare `/edit` with this: the first open from the tray in a browser signs that browser in, after which a reload, a bookmark of the address and an app restart keep working, while another browser or Windows user still needs the tray.
  - `CHANGELOG.md`:
    - Insert `## [0.28.0] - 2026-12-10` after `## [Unreleased]`'s "Planned after 1.0" block. It contains "Release candidate: v0.28.0-rc.1." and an `### Added` bullet describing goals 1–3.
    - Add `0.28.0` to the release-candidate list in the intro line.
    - Point the `[Unreleased]` link at `v0.28.0-rc.1...HEAD` and add a `[0.28.0]` link.
  - `Cargo.toml` and the `tapamori` entry in `Cargo.lock`: `0.28.0-rc.1`.
- [ ] **Step 5: Verify.** Run `node --test "web/*.test.js"` and the cargo test command. Expected: all pass.
- [ ] **Step 6: Smoke test in a real browser.**
  1. Copy `target/debug/tapamori.exe` into a fresh scratch folder with a `tapamori.toml` that has `port = 7995` and one button.
  2. Start it with `TAPAMORI_EDITOR_SECRET` set to 64 hex characters, using `$p = Start-Process -PassThru`.
  3. Open `http://127.0.0.1:7995/edit?view=buttons#<secret>`, reload the page, and check that it still shows Buttons and that a GET of the config works.
  4. Open `http://127.0.0.1:7995/edit` in the same browser: the app works.
  5. Open it in a new incognito context: the hint shows.
  6. Stop the instance only by `$p.Id`. Never touch the user's instance on port 7878.
- [ ] **Step 7: Commit** with `feat(editor): start from the session cookie; v0.28.0-rc.1`.
