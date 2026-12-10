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
- A "sign out all browsers" button. The session ends when `tapamori-state.json` is deleted.
- The deck on the iPad. It has its own pairing tokens and already survives reloads.

## Anti-goals (a failure even if it "works")

- The secret or token in the address bar, in a bookmark, in history or in the log. Browsers sync bookmarks to the cloud.
- A cross-site page, or a DNS-rebinding page, able to read or change the config through the user's browser.
- A smoke instance on another port logging the user's real instance out, or the reverse.
- The editor logging itself out when the user makes a new pairing code from the Connect view.

## Approaches considered

1. **A persistent, HttpOnly, SameSite=Strict session cookie (chosen).** The first request carrying the tray's secret sets a cookie holding a long-lived editor token, which is stored in `tapamori-state.json`. From then on, `editor_guard` accepts either the header secret or the cookie. The bookmark is the plain URL, and script on the page cannot read the token.
2. **Persistent secret in the fragment, not stripped.** Reload and bookmark work, but the secret sits in the address bar, the history and the bookmark, and bookmarks get cloud-synced. This hits an anti-goal.
3. **The secret in `sessionStorage`.** Reload works, but a bookmark does not, and the session dies at every app restart. This misses goals 2 and 3.

## Design

### Server (`src/pairing.rs`, `src/server.rs`)

- **Where the token lives:** `pairing::State` gains `#[serde(default)] editor_token: String`, 64 lowercase hex characters from `random_hex()`. Loading a state without it, or with one that is not 64 hex, creates one and saves it. A state file from v0.27 loads unchanged otherwise.
- **New pairing code:** `Pairing::new_code()` keeps `editor_token`, because a new pairing code is about iPads. `rotate`, `remove` and any other path that rebuilds `State` keep it too.
- **Reading the token:** `Pairing::editor_token(&self) -> &str` and `Pairing::is_editor_token(&self, t: &str) -> bool`. The check runs in constant time via `same_secret`.
- **Cookie name:** `tapamori_editor_<port>`, with `<port>` the listener's port (`st.port`). Cookies ignore ports, so the name keeps instances on different ports apart.
- **`editor_guard`:** It accepts a request when `local_request` holds, and either the `x-tapamori-editor` header matches `editor_secret` or a cookie with that name matches `editor_token`. Writes still need `same_origin`. Every failure stays a bare 404.
- **Setting the cookie:** every response that passed the guard carries `Set-Cookie: tapamori_editor_<port>=<token>; Path=/; HttpOnly; SameSite=Strict; Max-Age=34560000`. That is 400 days, Chrome's cap, and refreshing it on each response makes the expiry slide.
- **No `Secure` flag:** the editor is plain HTTP on loopback.
- **Unchanged:** the `Domain` attribute stays unset, so the cookie is host-only. The token is never logged and never put in a body.
- **`/edit`:** the page itself stays as it is (local only, `no-store`, `frame-ancestors 'none'`), and it never contains the token.

### Editor (`web/editor.js`, `web/editor.html`)

- **Starting:** with a secret in the fragment, the editor starts as today. Without one, it starts anyway and loads the config. If that first load answers 404, it shows `#nosecret` instead of the app. A network failure shows the existing offline message, not the hint.
- **The header:** `api()` sends `x-tapamori-editor` only when it has a secret. Calls without it rely on the cookie, which `fetch` sends by default on same-origin requests.
- **The hint text:** `#nosecret` reads "Open Tapamori from the tray menu once in this browser. After that, a reload or a bookmark of this page works too." `EXPIRED` changes to the same wording.
- **The address bar:** reloads keep `?view=` as they do today, and `showView` must never put the secret back into the address bar. Line 845 currently appends `location.hash`; that is harmless, since the hash is already gone, but the plan removes it.

### Docs and version

- `docs/editor.md` line 16: describe the one tray open per browser and that bookmark and reload work after it.
- `CHANGELOG.md`: a `## [0.28.0]` entry with "Release candidate: v0.28.0-rc.1." under Added.
- `Cargo.toml` and `Cargo.lock`: `0.28.0-rc.1`.

## Acceptance (for the user, on the real PC)

1. Open the editor from the tray, go to Buttons, press F5. It stays on Buttons and works.
2. Bookmark the page, close the tab, open the bookmark. The editor works.
3. Quit Tapamori from the tray and start it again. Use the bookmark: it works. A tab that was left open keeps saving.
4. In a second browser that never got the tray link, `/edit` shows the hint.
5. Make a new pairing code in Connect. The editor stays signed in.
