# Editor Session (v0.28) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** After one tray open in a browser, the editor works without the per-launch secret. A reload, a bookmark of `/edit` and an app restart all keep working.

**Architecture:** A persistent 64-hex editor token lives in `tapamori-state.json` (`pairing::State`). The page swaps the tray's per-launch secret for that token via `GET /api/editor/session` and keeps it in `localStorage`, which is scoped to one origin and port. It then sends the token in the existing `x-tapamori-editor` header, and `editor_guard` accepts either the secret or the token there. No cookies are used. `POST /api/editor/session` makes a new token, which signs out every other browser.

**Tech Stack:** Rust (axum 0.8, serde), vanilla JS (`web/editor.js`).

**Spec:** `docs/superpowers/specs/2026-12-10-tapamori-editor-session-design.md`

## Global Constraints

- **Building and testing:** only via `cmd //c "%USERPROFILE%\\.xwin-bin\\cargo-msvc.cmd" test`; plain cargo cannot link. JS tests run with `node --test "web/*.test.js"`, with the glob quoted.
- **No cookies:** no cookie is read or set anywhere. The token travels only in the `x-tapamori-editor` request header, and in the JSON body of `GET`/`POST /api/editor/session`.
- **The token:**
  - 64 lowercase hex characters from `pairing::random_hex()`.
  - Never logged, never in any other response body, never in `/edit`'s HTML, never in `State`'s `Debug` output.
  - Compared only via `same_secret`.
- **`/api/editor/session` responses:** `Cache-Control: no-store`, with the body `{"token":"<64 hex>"}`.
- **Guard:**
  - Every guard failure is a bare `404` with an empty body, as today.
  - Writes still need `same_origin`.
  - `local_request` is checked first and stays required for every editor request.
- **`localStorage` key:** `tapamori.editorToken`. Wrap every access in try/catch.
- **Hint text, verbatim, used for both `#nosecret` and `EXPIRED`:** "Open Tapamori from the tray menu once in this browser. After that, a reload or a bookmark of this page works too."
- **Version:** `0.28.0-rc.1`.
- **Commits:** write commit messages with a bash heredoc, never a PowerShell here-string. End every message with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. **A v0.27 state file** (no `editor_token`) loads, keeps devices and code, and gains a token that is saved.
2. **`new_code`, `remove` and `rotate`** keep the editor token. `new_editor_token` replaces it, so the old one fails afterwards.
3. **A request with a correct token but a non-local peer or Host** (DNS rebinding) gets 404. A write with the token and a foreign `Origin` also gets 404.
4. **Opening `/edit` with no secret and no stored token** shows the hint, not a broken app. Being offline shows the offline bar, not the hint. A stale stored token, after Sign out other browsers, is removed and the hint shows.
5. **`localStorage` blocked or throwing** (private mode): the tray link still works for that tab, with no crash.

---

### Task 1: Server: persistent editor token, header auth, session endpoint

(The first commit `a7430b4` built a cookie variant; this task now reworks it. Keep the pairing side; replace the cookie with the header and the endpoint.)

**Files:**
- Modify: `src/pairing.rs` (the token is already there; add `new_editor_token`).
- Modify: `src/server.rs` (`editor_guard`, the route table, tests).

**Interfaces:**
- Produces:
  - `Pairing::editor_token(&self) -> &str`
  - `Pairing::is_editor_token(&self, &str) -> bool`
  - `Pairing::new_editor_token(&mut self) -> std::io::Result<String>`
  - `GET /api/editor/session` → `{"token"}`
  - `POST /api/editor/session` → `{"token"}` (new token)
- Consumes: `random_hex()`, `same_secret()`, `local_request()`, `same_origin()`.

- [ ] **Step 1: Pairing.** Keep the tests and code that are already there. Add a failing test, `new_editor_token_replaces_and_saves`. It calls `new_editor_token()` and asserts:
  - the result is 64 hex and differs from the old token;
  - `is_editor_token(old)` is false and `is_editor_token(new)` is true;
  - the reloaded file holds the new token.

  Then implement `new_editor_token` with `save_changed` on a cloned state. Make one module-level `fn is_hex64(&str) -> bool` and use it in both `load_or_create` and the tests.
- [ ] **Step 2: Server tests.** Remove the cookie tests and the cookie code: `editor_cookie_name`, the cookie parsing and the `Set-Cookie`. Write these failing tests:
  - `editor_token_header_is_accepted`: a GET of `/api/editor/config` with `x-tapamori-editor: <editor_token>` returns 200.
  - `editor_session_get_returns_the_token`: a GET of `/api/editor/session` with the per-launch secret returns 200, the body `{"token": <editor_token>}` and `cache-control: no-store`.
  - `editor_session_post_rotates`: a POST to `/api/editor/session` with the token and no `Origin` returns 200. The new token works on a following GET, and the old token gets 404.
  - `editor_session_needs_auth`: a GET or POST of `/api/editor/session` with no header, or a wrong one, gets a bare 404.
  - `editor_token_needs_a_local_host`: the right token with `Host: evil.example:<port>` gets 404.
  - `editor_token_write_needs_same_origin`: a PUT to the config with the token and `Origin: http://evil.example` gets 404.
  - `edit_page_never_contains_the_token`: a GET of `/edit` returns 200 (assert the status) and its body has no token.
  - `no_editor_response_sets_a_cookie`: neither a config GET nor a session GET has a `set-cookie` header.
- [ ] **Step 3: Run them and confirm they fail.**
- [ ] **Step 4: Implement.**
  - `editor_guard` checks `local_request` first. It then accepts the request if the header matches either `editor_secret` (`same_secret`) or `is_editor_token`. Keep the write `same_origin` check unchanged.
  - Add the session route to the guarded `/api/editor` router. GET answers with the current token. POST answers with `new_editor_token()`; a save error is a 500 with the existing `err(...)` style.
  - Both responses carry `no-store`.
  - Lock `st.pairing` only briefly and never across `.await`.
- [ ] **Step 5: Run the full suite and confirm it passes.**
- [ ] **Step 6: Commit** with `feat(editor): a persistent editor token in a header, no cookie`.

### Task 2: Editor start with the stored token, sign-out, docs, version

**Files:**
- Modify: `web/editor.js`:
  - lines 5–12;
  - `api()` at line 143;
  - `EXPIRED` at line 78;
  - line 845, the `+ location.hash`;
  - the start block at lines 2679–2686;
  - the Settings view wiring.
- Modify: `web/editor.html`:
  - line 13, the `#nosecret` text;
  - the Settings section, to add one action.
- Modify: `docs/editor.md` line 16, `CHANGELOG.md`, `Cargo.toml` and `Cargo.lock`.

**Interfaces:**
- Consumes, from Task 1: the header accepts the secret or the token, `GET /api/editor/session` returns `{"token"}`, and `POST /api/editor/session` returns the new token.

- [ ] **Step 1: Choose the credential.**
  - Keep the `editorSecret` read from the fragment.
  - Add a `let auth`. It holds the fragment secret if there is one, otherwise the stored `tapamori.editorToken`, otherwise `""`.
  - `api()` sends `x-tapamori-editor: auth` only when `auth` is non-empty.
- [ ] **Step 2: Start.**
  - With a fragment secret:
    1. Start the app as today.
    2. Call `GET /api/editor/session` once, store the token (try/catch) and set `auth` to it.
    3. If that call fails, keep using the secret for this tab.
  - With no `auth`: show `#nosecret` straight away.
  - With a stored token:
    1. Start the app.
    2. If the first config load answers 404, remove the stored token, hide `#app` and show `#nosecret`.
    3. If it answers with status 0 (offline), keep the app and show the existing offline bar.

  Reuse the existing status handling at lines 229–236.
- [ ] **Step 3: Add Sign out other browsers.**
  - Add a **Sign out other browsers** button to the Settings view, following that view's existing button markup and classes. Put one line of help under it: "Other browsers will need the tray menu again. This one stays signed in."
  - On click: send `POST /api/editor/session`, store the returned token, set `auth`, and show the existing success bar or toast.
  - Read `CLAUDE.md` UI notes before you edit the UI, and match the surrounding Settings markup exactly.
- [ ] **Step 4: Change the hint and drop the hash.**
  - Put the exact hint text from Global Constraints into `#nosecret` and `EXPIRED`.
  - Remove the `+ location.hash` from line 845.
- [ ] **Step 5: Update the docs, changelog and version.**
  - `docs/editor.md` line 16: open the editor once from the tray in a browser; after that a reload, a bookmark of the address and an app restart keep working; another browser or Windows user still needs the tray; **Settings → Sign out other browsers** ends every other browser's session.
  - `CHANGELOG.md`:
    - Insert `## [0.28.0] - 2026-12-10` after the "Planned after 1.0" block under `## [Unreleased]`, with "Release candidate: v0.28.0-rc.1." and an `### Added` bullet.
    - Add 0.28.0 to the intro line's release-candidate list.
    - Change the `[Unreleased]` link to `v0.28.0-rc.1...HEAD` and add a `[0.28.0]` link.
  - `Cargo.toml` and the `tapamori` entry in `Cargo.lock`: `0.28.0-rc.1`.
- [ ] **Step 6: Run the tests.**
  - `node --test "web/*.test.js"`
  - the cargo test command

  Everything must pass.
- [ ] **Step 7: Smoke test in a real browser.**
  1. Copy `target/debug/tapamori.exe` (build it first) into a fresh scratch folder, together with a `tapamori.toml` that has `port = 7995` and one button.
  2. Start it with `TAPAMORI_EDITOR_SECRET` set to 64 hex characters, using `$p = Start-Process -PassThru`.
  3. Open `http://127.0.0.1:7995/edit?view=buttons#<secret>`. Reload: it still shows Buttons and works.
  4. Open `http://127.0.0.1:7995/edit` in the same browser profile: it works.
  5. Open a fresh profile or context: it shows the hint.
  6. Stop and start the instance with a different secret. The old tab keeps working.
  7. Click Sign out other browsers: this tab keeps working.
  8. Stop the instance only by `$p.Id`. Never touch the user's instance on port 7878.
- [ ] **Step 8: Commit** with `feat(editor): stay signed in after one tray open; v0.28.0-rc.1`.

### Task 3: Same Windows user check on editor requests

(Added after the second security review; the user chose to harden. Spec section "Same Windows user".)

**Files:**
- Create: `src/peer_user.rs`, declared as `mod peer_user;` in `src/main.rs`.
- Modify: `src/server.rs`, both `editor_guard` and its tests.
- Modify: `Cargo.toml`, the `windows` crate features, only if the new code needs them. No new crate.

**Interfaces:**
- Produces: `peer_user::same_user(peer: SocketAddr, server_port: u16) -> bool`, and a pure helper `fn owner_pid(rows: &[Row], peer: SocketAddrV4, server_port: u16) -> Option<u32>`.
- Consumes: `editor_guard` in `server.rs`.

- [ ] **Step 1: Write failing unit tests in `peer_user.rs`.**
  - `owner_pid_picks_the_client_side_row`: the table has both rows of one loopback connection. The client row has local `127.0.0.1:50000` and remote `127.0.0.1:7878` with pid 11. The server row has local `127.0.0.1:7878` and remote `127.0.0.1:50000` with pid 22. `owner_pid(rows, 127.0.0.1:50000, 7878)` returns `Some(11)`.
  - `owner_pid_none_without_a_match`: when no row matches, it returns `None`.
  - `same_user_accepts_this_process`: bind a `std::net::TcpListener` on `127.0.0.1:0`, connect to it from this process, and assert `same_user(client.local_addr(), listener_port)` is true.
  - `same_user_refuses_an_unknown_peer`: `same_user(127.0.0.1:1, 1)` is false.
  - `same_user_refuses_ipv6`: `same_user([::1]:5000, 7878)` is false.
- [ ] **Step 2: Run the tests and confirm they fail.**
- [ ] **Step 3: Implement.**
  - Call `GetExtendedTcpTable` twice: first for the size, then for the data. Map each row to `Row { local: SocketAddrV4, remote: SocketAddrV4, pid: u32 }`. Ports are in network byte order in the low 16 bits; addresses are in network byte order.
  - Read the SID through `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)`, then `OpenProcessToken(TOKEN_QUERY)`, then `GetTokenInformation(TokenUser)`. Compare it with `EqualSid` against the current process's SID.
  - Close every handle.
  - Return `false` on any error.
  - Write no `unsafe` beyond the FFI calls, and add a one-line comment on each.
- [ ] **Step 4: Wire it into the server.**
  - `editor_guard` calls `peer_user::same_user(peer.addr, st.port)` after `local_request`. On `false`, it returns the bare 404.
  - Server tests use a fake `ConnectInfo`. Add a way to skip the check that exists only in tests or debug builds: either a field on `AppState` that the test fixture sets, or the debug-only env var `TAPAMORI_SKIP_SAME_USER`. Pick whichever fits the existing fixture with the smaller change. Release builds must always check.
  - Add one server test that asserts the check runs when the skip is off. A fake peer such as `127.0.0.1:1` with the right token gets 404.
- [ ] **Step 5: Run the full suite.** `cmd //c "%USERPROFILE%\\.xwin-bin\\cargo-msvc.cmd" test`; expect 0 failed and no new warnings.
- [ ] **Step 6: Smoke-test in a real browser.**
  1. Build the debug exe and start it on port 7995. Use `$p = Start-Process -PassThru`, and do not set the skip.
  2. Open `/edit#<secret>`. The app works, which shows that the browser counts as the same user.
  3. Stop the exe by `$p.Id` only.
  4. Never touch port 7878 or another tapamori PID.
- [ ] **Step 7: Commit** with the message `feat(editor): only this Windows user's programs may use the editor API`.
