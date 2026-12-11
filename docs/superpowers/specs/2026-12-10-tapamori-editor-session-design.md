# Tapamori v0.28: the editor survives a reload and a bookmark

## Intent

The user opens the Tapamori app (the PC editor at `http://127.0.0.1:<port>/edit`) from the tray. Two things annoy them:

1. **Reload:** reloading the tab shows "Open Tapamori from the tray menu." They want to land back on the view they were on.
2. **Bookmark:** they want to save the page as a browser favourite and open it with one click, without the tray.

## Today

- The tray opens `/edit?view=<view>#<secret>`. The secret is 64 hex characters, made fresh at every app start (`editor_secret()` in `src/main.rs`).
- `web/editor.js` keeps the secret in memory and drops it from the address bar at once (`history.replaceState`, line 12). Every `/api/editor/*` call sends it as the `x-tapamori-editor` header.
- `editor_guard` (`src/server.rs`) lets a request through only if three things hold: it is local (`local_request`: a loopback peer and a Host of `127.0.0.1`, `localhost` or `[::1]` with the port), the header matches, and for writes a same-origin `Origin`. Any failure is a bare 404.
- After a reload the secret is gone, so `editor.js` shows `#nosecret`. After an app restart, an open tab gets 404s and shows `EXPIRED`.
- The secret exists because loopback means this machine, not this user: another Windows user on the same PC, or a web page in any browser, must not drive the editor.

## Goals

1. A reload of the editor tab keeps it working and stays on the same view (`?view=` is already kept in the address bar).
2. A bookmark of `http://127.0.0.1:<port>/edit` (or `/edit?view=…`) opens the working editor in the same browser profile. This holds after a PC or app restart, as long as Tapamori is running.
3. An open editor tab keeps working across an app restart (no `EXPIRED` just because the app restarted).
4. Security stays as strong as today for anyone who never opened the editor from the tray in that browser profile. That covers another Windows user, another browser, a web page, DNS rebinding and an iPad on the LAN.

## Non-goals

- Starting Tapamori from the bookmark when it is not running. The page cannot load then; that is expected.
- Restoring the selected page or key inside the Buttons view. Only the view is restored.
- The deck on the iPad. It has its own pairing tokens and already survives reloads.

## Anti-goals (a failure even if it "works")

- The secret or token in the address bar, in a bookmark, in history or in the log. Browsers sync bookmarks to the cloud.
- A cross-site page, or a DNS-rebinding page, able to read or change the config through the user's browser.
- A smoke instance on another port logging the user's real instance out, or the reverse.
- The editor logging itself out when the user makes a new pairing code from the Connect view.
- A credential the browser attaches by itself (a cookie). Cookies on `127.0.0.1` go to every port, so any other local server the user visits, for example one run by another Windows user, would receive it, and every request would carry ambient authority.
- A session nobody can end. The user can sign out every other browser from Settings.

## Approaches considered

1. **A persistent token in the editor's `localStorage`, sent as the existing header (chosen).** On the first tray open, the page exchanges the per-launch secret for a long-lived editor token. The token is stored in `tapamori-state.json` and the page keeps it in `localStorage`. From then on, every call sends it in `x-tapamori-editor`. `localStorage` belongs to one origin (scheme, host and port), so no other port and no other site can read it. The browser never attaches it by itself, so cross-site requests carry nothing. The bookmark is the plain URL.
2. **A persistent HttpOnly SameSite=Strict cookie (rejected, after the security review of the first attempt).** Cookies ignore ports, so the token would reach every `127.0.0.1` server the user opens. It is also an ambient credential.
3. **The secret kept in the fragment.** The secret would sit in the address bar, the history and the bookmark, and bookmarks get cloud-synced (anti-goal).
4. **The secret in `sessionStorage`.** A bookmark would not work, and the session would die at every app restart (misses goals 2 and 3).

## Design

### Server (`src/pairing.rs`, `src/server.rs`)

- **Where the token lives:** `pairing::State` gains `#[serde(default)] editor_token: String`, 64 lowercase hex characters from `random_hex()`.
  - Loading a state without a token, or with one that is not 64 hex, creates a token and saves it.
  - A v0.27 state otherwise loads unchanged.
  - `new_code()`, `rotate` and `remove` keep the token, because a new pairing code is about iPads.
  - `Debug` never prints the token.
- **Accessors on `Pairing`:**
  - `editor_token(&self) -> &str`;
  - `is_editor_token(&self, t) -> bool`, constant time via `same_secret`, and `false` for an empty token;
  - `new_editor_token(&mut self) -> std::io::Result<String>`, which makes a new token, saves it and returns it.
- **`editor_guard`:** It accepts a request when `local_request` holds and the `x-tapamori-editor` header matches either `editor_secret` (the per-launch secret) or `editor_token`.
  - Writes still need `same_origin`.
  - Every failure stays a bare 404.
  - No cookie is read or set anywhere.
- **`GET /api/editor/session`** (guarded) answers `{"token": "<editor_token>"}` with `Cache-Control: no-store`. It is the only response that ever carries the token, and only to a caller that is already authorised.
- **`POST /api/editor/session`** (guarded, a write, so it is same-origin) makes a new token with `new_editor_token()` and answers `{"token": "<new>"}`. Every other browser's stored token stops working. It also replaces the per-launch secret, so a tray link opened before stops working too; the tray builds its next link from the new secret. The calling page stores the new token and keeps working.
- **Both session handlers check the credential again** under the pairing lock that reads or replaces the token. A request the guard let through just before a sign-out then gets a 404, not the new token, and two sign-outs with the same old token cannot both succeed.
- **Logging:** the token is never logged.

### Editor (`web/editor.js`, `web/editor.html`)

- **Storage:** the token lives in `localStorage` under `tapamori.editorToken`. Every read and write is wrapped in try/catch, so storage that is blocked simply means no remembered session.
- **Starting with a 64-hex secret in the fragment:** the editor uses the secret for `x-tapamori-editor`, as today. It then calls `GET /api/editor/session` once, stores the token, and switches the header to the token. A per-launch secret goes stale at app restart; the token does not.
- **Starting without a secret:** the editor uses the stored token. With no stored token, or if the first config load answers 404, it removes the stored token and shows `#nosecret`. A network failure shows the existing offline bar, not the hint.
- **Settings:** a **Sign out other browsers** action calls `POST /api/editor/session` and stores the token it returns. It sits in the existing Settings view, styled like that view's existing buttons, with a one-line explanation.
- **The hint:** `#nosecret` and `EXPIRED` both read: "Open Tapamori from the tray menu once in this browser. After that, a reload or a bookmark of this page works too."
- **The address bar:** reloads keep `?view=` as they do today. `showView` never puts a secret into the address bar (drop the `+ location.hash` at line 845).

### Same Windows user (added after the second security review, the user's choice)

**The threat.** While Tapamori is not running, another Windows account on the same PC can bind `127.0.0.1:<port>`. If the user then opens their bookmark, that account's page runs on the editor's origin and can read the stored token from `localStorage`. Later, while Tapamori runs again, it could use the token from its own processes.

**The defence.** Every `/api/editor/*` request must come from a process that runs as the same Windows user as Tapamori. A stolen token is then useless from the other account's own programs. The check also hardens the per-launch secret, which loopback alone never tied to a user.

- **New module `src/peer_user.rs`:** `pub fn same_user(peer: SocketAddr, server_port: u16) -> bool`.
  1. It takes the IPv4 TCP table with owning PIDs (`GetExtendedTcpTable`, `AF_INET`, `TCP_TABLE_OWNER_PID_CONNECTIONS`).
  2. It finds the row whose local endpoint is `peer` and whose remote port is `server_port`.
  3. It opens that PID with `PROCESS_QUERY_LIMITED_INFORMATION`, reads its token user SID and compares it (`EqualSid`) with the SID of Tapamori's own process token.
- **Failure is a refusal.** A missing row, an IPv6 peer (the listener binds IPv4 only), a denied open, a failed token query or any other failure returns `false`.
- **The row matching is a pure function** over plain row structs, so it is unit-tested without Windows state.
- **`editor_guard`** calls `same_user` right after `local_request`. A refusal is the usual bare 404. The table lookup is synchronous and short, so it runs inline.
- **Tests only:** server tests fake the peer address, which has no TCP row. They set `skip_same_user` on the test `AppState`; `editor_guard` reads it only under `cfg!(test)`. There is no env var, so every other build always runs the check.
- **Logging:** a refusal logs one line, at most once a minute, with no token, secret or PID.
- **Residual risk (accepted, documented).** While Tapamori is stopped, another Windows account that binds `127.0.0.1:<port>` can serve a page, or register a service worker, on the editor's origin. If the user opens the bookmark then, that page runs in the user's own browser. It can read the stored token there and use it later from that browser, where the same-user check passes. This existed in v0.27 for the tray link, and any credential a browser stores has it. On a shared PC the user can choose Sign out other browsers, or not bookmark the editor. `docs/security-and-privacy.md` says this in plain words.
- **Windows features:** `Win32_NetworkManagement_IpHelper` and `Win32_Networking_WinSock` are added to the `windows` crate's features if they are needed. No new crate is added.

### Docs and version

- `docs/editor.md`, line 16: say the first tray open per browser is needed, that bookmark, reload and app restart then work, and mention Sign out other browsers.
- `CHANGELOG.md`: add `## [0.28.0]` with "Release candidate: v0.28.0-rc.1." and an Added entry.
- `Cargo.toml` and `Cargo.lock`: `0.28.0-rc.1`.

## Acceptance (for the user, on the real PC)

1. Open the editor from the tray, go to Buttons, press F5. It stays on Buttons and works.
2. Bookmark the page, close the tab, open the bookmark. The editor works.
3. Quit Tapamori from the tray and start it again. Use the bookmark: it works. A tab that was left open keeps saving.
4. In a second browser that never got the tray link, `/edit` shows the hint.
5. Make a new pairing code in Connect. The editor stays signed in.
6. Settings → Sign out other browsers: the first browser keeps working; a second browser that was signed in shows the hint on its next action or reload.
7. (Only on a multi-user PC) a browser running under another Windows account gets the hint even with a copied token.
