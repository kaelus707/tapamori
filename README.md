# Tapamori

Tapamori turns an iPad into a touch control panel for your Windows PC. Buttons can launch programs, send hotkeys, control volume and media, or lock the PC. It is a free, self-hosted alternative to a Stream Deck. It runs on your home network and needs no cloud account.

Tapamori is one portable EXE. It serves a web page that you open in Safari on the iPad.

## Download

Get `tapamori.exe` from the [Releases page](https://github.com/kaelus707/tapamori/releases). There is no installer.

## First start

1. Put the EXE in a folder you can write to, for example `Documents\Tapamori`. Not `Program Files`. Tapamori saves `tapamori.toml` and `tapamori-state.json` next to the EXE.
2. Double-click it. The EXE is not signed, so Windows SmartScreen will warn you. Click **More info**, then **Run anyway**.
3. Windows Firewall asks whether to allow network access. Allow it for **private networks**.

There is no console window. Tapamori lives in the notification area (tray), where you may have to open the hidden icons. If no device is paired yet, it opens the connect page in the PC's browser. The page shows the LAN addresses, a QR code and the pairing code. On first start Tapamori also writes an example `tapamori.toml`.

If Tapamori is already running from the same folder, a second start shows a message box and exits.

## Tray menu

Right-click the tray icon. A left click shows the connect page.

- **Show address / QR code**: open the connect page.
- **New pairing code…**: see below.
- **Edit buttons**: open the button editor in the PC's browser. See below.
- **Edit tapamori.toml**: open `tapamori.toml` in your text editor.
- **Open log**: open `tapamori.log`.
- **Start with Windows**: start Tapamori when you sign in. It is checked while on. See below.
- **Check for updates…**: ask GitHub whether a newer version exists. See Updates.
- **Quit**: stop Tapamori.

## Start with Windows

Tick **Start with Windows** in the tray menu. This writes a per-user entry (`HKCU\...\Run`) and needs no administrator rights. Untick it to remove the entry.

If Tapamori is turned off under Windows Settings → Apps → Startup, the checkmark is empty. Clicking it turns Tapamori back on there as well.

If you used a `shell:startup` shortcut with v0.1, delete it. Otherwise Tapamori starts twice. Tapamori reminds you and opens the Startup folder when you turn "Start with Windows" on.

## Pairing the iPad

1. Make sure the iPad is on the same network as the PC.
2. Scan the QR code on the connect page with the iPad camera, or type its address into Safari (for example `http://192.168.1.20:7878`).
3. Enter the pairing code from the connect page.
4. Optional: tap Share, then **Add to Home Screen**. Tapamori then opens full screen. See Home Screen.

The iPad stays paired across restarts. To get a new code, choose **New pairing code…** in the tray menu and confirm. This unpairs all devices.

After 5 wrong codes, pairing is locked for 60 seconds. Each further lockout doubles the time, up to 1 hour.

If the PC goes away, the iPad shows "PC offline – reconnecting…" and reconnects by itself.

## Devices

In the editor (see below), the **Devices** button lists every paired device: its name, when it was paired, and whether it is online now or when it was last seen. A new device is named after its kind, for example "iPad", "iPhone" or "Computer". Devices paired before v0.8 are called "Device".

- **Rename** a device to tell them apart. Names are 1 to 32 characters.
- **Unpair** removes a single device. It must enter the pairing code again, and an open deck on it drops to the code entry at once.

Renaming and unpairing take effect at once, without saving. They are not part of `tapamori.toml`. **New pairing code…** in the tray menu still unpairs all devices.

## Home Screen

In Safari on the iPad, tap Share, then **Add to Home Screen**. Tapamori then opens full screen, without Safari's bars.

iPadOS gives the Home Screen app its own storage, so it asks for the pairing code once more and shows up in the Devices list as a separate device, "iPad (Home Screen)".

While the deck is visible, Tapamori tries to keep the iPad screen on, in Safari and as a Home Screen app. Safari does not allow this over plain HTTP in a reliable way, so it may not work on every iPad. If your iPad still goes to sleep, set Auto-Lock to Never in the iPad settings. Either way, keep the iPad on power: a screen that stays on drains the battery.

## Updates

Choose **Check for updates…** in the tray menu. Tapamori asks GitHub for the latest release and tells you whether a newer version exists. If one does, it offers to open the download page in your browser. Tapamori never downloads or installs anything itself, and it never checks on its own: only when you click.

The check is one HTTPS request to `api.github.com`. GitHub sees your IP address and the Tapamori version, as with any web request. Release candidates are not offered; the check only looks at full releases.

## Editing buttons

Choose **Edit buttons** in the tray menu. The editor opens in the PC's browser and works only on the PC. The link carries a one-time secret in its address (after the `#`), so opening `/edit` by hand only shows a hint to use the tray menu. The iPad and other devices cannot reach the editor.

Pages are on the left, the buttons of the chosen page in the middle, and the form for the chosen button on the right. Drag a button to reorder it, or onto a page in the list to move it there. Shortcuts:

- **Ctrl+S**: save (also while typing in a field).
- **Delete**: delete the chosen button, after a confirmation.
- **Alt+Left / Alt+Right**: move the chosen button one place.
- **Alt+Up / Alt+Down**: move the chosen button to the previous or next page.
- **Esc**: cancel a drag.

A `multi` button shows a step list under the action: each step has an action (or Wait), its fields, and buttons to move or remove it, with a counter for steps and waiting time.

Nothing changes on disk until you save. After saving, reload the page on the iPad.

Saving rewrites `tapamori.toml` **without its comments** and keeps the previous file as `tapamori.toml.bak`. If Windows cannot replace `.bak` (for example because it is open in another program), the previous file is kept as `tapamori.toml.bak.new` instead and the editor shows a warning. If the file changed on disk after the editor loaded it, for example by a hand edit, the editor refuses to save until you reload. Reloading drops your unsaved edits.

### Images

A button can show a picture instead of its icon. In the form, choose **Upload…** or pick one that is already there. Uploads must be PNG, JPEG or WebP, up to 1 MiB. They are stored in the `images\` folder next to the EXE. The image picker also has **Delete image**, which works only for images no button uses.

You can also place files in `images\` by hand and set `image = "name.png"` in the TOML. Files placed by hand are served up to 8 MiB, but keep them small: they load on the iPad over Wi-Fi.

## Your own buttons

Buttons live in `tapamori.toml` next to the EXE. Edit it with the button editor (see above), or choose **Edit tapamori.toml** in the tray menu to use any text editor. Then reload the page on the iPad. You don't need to restart. Only a change of `port` needs a restart.

If the file has a mistake, the iPad shows an error bar with the line number. The last valid deck stays active until you fix it. If the file is already invalid at first start, Tapamori still starts, with an empty deck, and the error bar names the error. Unknown fields are rejected, so a typo is reported instead of ignored.

### Top-level fields

| Field | Meaning | Default |
|---|---|---|
| `port` | TCP port the server listens on | `7878` |
| `columns` | Default buttons per row for all pages, 1 to 12 | `5` |

### Button fields

Each `[[button]]` (or `[[page.button]]`, see below) is one button, shown in file order.

| Field | Meaning |
|---|---|
| `label` | Text under the icon. Required. |
| `icon` | An emoji or short text. Optional. |
| `image` | File name of a picture in the `images\` folder, shown instead of the icon. Optional. See above. |
| `color` | Accent color as `#rgb` or `#rrggbb`. Optional. |
| `action` | What the button does. Required. See below. |
| `target` | For `launch`: program, file, folder or URL. For `url`: the link. For `page`: the page name. Required. |
| `args` | For `launch`: command-line arguments. Optional. |
| `keys` | For `hotkey`: the key combination. Required. |
| `text` | For `text`: the text to type. Required. |
| `steps` | For `multi`: the list of steps. Required. |
| `repeat` | `true` repeats the action while the button is held. Default `true` for `volume_up` and `volume_down`, otherwise `false`. Not allowed on `volume`, `text`, `url`, `multi`, `now_playing` or `stat`. |

### Actions

- `launch`: open a program, file, folder or URL. Needs `target`.
- `hotkey`: press a key combination. Needs `keys`.
- `text`: type a fixed text into the focused window. Needs `text`.
- `url`: open a link in the default browser. Needs `target`.
- `multi`: run a list of steps in order (a macro). Needs `steps`.
- `volume_up`, `volume_down`, `mute`, `play_pause`, `next`, `previous`: media keys.
- `lock`: lock the PC.
- `page`: switch to another page by name. Needs `target`, takes no `repeat`.
- `volume`: a full-width slider that sets the system volume directly. Takes no `repeat`.
- `obs_scene`: switch OBS to the scene named in `target`.
- `obs_record`, `obs_stream`: toggle recording or streaming in OBS.
- `obs_mute`: mute or unmute the OBS audio source named in `target`.
- `adguard_protection`: toggle AdGuard Home protection.
- `now_playing`: shows the title and artist of the current media session. Tapping it works like `play_pause` on the session Windows reports as current. No album art is shown. Takes no `repeat`.
- `stat`: a display tile that shows `cpu`, `ram` or `clock`. Needs `stat`. Takes no `repeat`. Tapping it does nothing. The clock shows the PC's time in the iPad's time format.

```toml
[[page.button]]
label = "Music"
action = "now_playing"

[[page.button]]
label = "CPU"
action = "stat"
stat = "cpu"

[[page.button]]
label = "Time"
action = "stat"
stat = "clock"
```

`now_playing` and `stat` are not allowed as `multi` macro steps. Use `play_pause` in a macro. The PC reads media titles on a separate background thread about once per second, so a media app that hangs cannot freeze volume or live updates.

`text`, `url` and `multi` take no `repeat`. The integration actions take no `repeat` either, and each needs its `[obs]` or `[adguard]` section (see Integrations).

`mute`, `play_pause`, `volume_up` and `volume_down` show live state: mute and play/pause light up while on, and the volume keys show the current level.

### Text, links and macros

```toml
[[button]]
label = "Mail"
icon = "✉️"
action = "text"
text = "max@example.com"

[[button]]
label = "Docs"
icon = "📖"
action = "url"
target = "https://docs.rs"

[[button]]
label = "Go live"
icon = "🔴"
action = "multi"

[[button.steps]]
action = "obs_scene"
target = "Starting"

[[button.steps]]
wait = 1500

[[button.steps]]
action = "obs_stream"

[[button.steps]]
action = "text"
text = "We are live!\n"
```

(On a deck with pages, write `[[page.button.steps]]` instead.)

**`text`**
- 1 to 500 characters. Only tab and line break are allowed as control characters. A line break is typed as Enter, a tab as Tab.
- Tapamori types it with Unicode input, so it does not depend on the keyboard layout. Umlauts and emoji work.

**`url`**
- Only `http://` and `https://` links with a host, at most 2048 characters, no spaces.

**`multi`**
- 1 to 20 steps. A step is either `{ wait = <ms> }` or an action with the fields it has on a button.
- `wait` is 1 to 10000 ms, and all waits together are at most 10000 ms.
- Allowed step actions: `launch`, `hotkey`, `text`, `url`, the media and volume keys (`volume_up`, `volume_down`, `mute`, `play_pause`, `next`, `previous`), `lock` and the OBS and AdGuard actions. `lock` may only be the last step. `multi`, `page` and `volume` are not allowed as steps, and steps take no `repeat`, `label`, `icon`, `image` or `color`. A `volume_up` step fires once.
- Steps can be written as `[[button.steps]]` tables or inline: `steps = [ { action = "mute" }, { wait = 200 } ]`. Both mean the same.
- The first failing step ends the macro. The iPad shows `Step 3 of 5 failed: ...` and the later steps do not run.

Notes:
- Text, like hotkeys, does not reach windows that run as administrator.
- Some games and remote-desktop windows ignore Unicode input, so typed text may not arrive there.
- Only one macro runs at a time. A second press, from any device, is rejected with "A macro is still running". On the iPad, while a macro press is still waiting or running, every macro key ignores taps, and the pressed key's edge pulses. If `[obs]` or `[adguard]` change while a macro runs, its next OBS or AdGuard step stops it with "The configuration changed; the macro stopped".
- A macro has 20 seconds in total. Each step runs within the time that is left. A step still running at 20 seconds is cut off, and the macro ends with "The macro took too long" and frees the lock. A blocking step, such as a slow program launch, may still finish in the background afterwards.
- Closing or reloading the iPad page does not stop a running macro.

### Example

```toml
port = 7878
columns = 5

[[button]]
label = "Task Manager"
icon = "📊"
action = "hotkey"
keys = "ctrl+shift+esc"

[[button]]
label = "Docs"
action = "launch"
target = "https://github.com"
color = "#4ade80"

[[button]]
label = "Volume"
icon = "🔊"
action = "volume"
```

## Pages and profiles

A deck can have several pages, for example Main, Media and OBS. Each `[[page]]` has a `name` (1 to 24 characters, unique ignoring case) and its buttons as `[[page.button]]`. Up to 20 pages are allowed. A deck without `[[page]]` works as before: the top-level `[[button]]` entries form one page called Main. You cannot mix both styles.

| Page field | Meaning |
|---|---|
| `name` | Page name. Required. |
| `columns` | Buttons per row for this page, 1 to 12. Defaults to the top-level `columns`. |
| `apps` | EXE file names (no path, for example `"obs64.exe"`). When one of them comes to the front on the PC, the iPad switches to this page. Optional. A program may belong to one page only. |

With two or more pages, a bar at the bottom shows one tab per page. You can also swipe sideways over the grid to flip pages. A button with `action = "page"` and a `target` jumps straight to that page.

Automatic switching only reacts when the foreground program changes. If you flip pages by hand while an automatic page is showing, the iPad stays where you are. When the program goes away, the iPad returns to the page you were on before, unless you flipped by hand. The iPad remembers its current page across reloads.

```toml
columns = 5

[[page]]
name = "Main"

[[page.button]]
label = "Explorer"
icon = "📁"
action = "launch"
target = "explorer.exe"

[[page.button]]
label = "Media"
icon = "🎵"
action = "page"
target = "Media"

[[page]]
name = "Media"
columns = 4
apps = ["spotify.exe", "vlc.exe"]

[[page.button]]
label = "Play/Pause"
icon = "⏯"
action = "play_pause"

[[page.button]]
label = "Main"
icon = "🏠"
action = "page"
target = "Main"
```

### Upgrading

An existing `tapamori.toml` is never changed. You add new buttons (such as the volume slider from v0.2) and pages yourself. For an example, see the file Tapamori writes when it starts without a `tapamori.toml`.

### Key names

`keys` joins key names with `+`. Names are not case sensitive and spaces around `+` are fine. Each key can appear once per combination.

| Keys | Names |
|---|---|
| Modifiers | `ctrl` (or `control`), `shift`, `alt`, `win` (or `super`) |
| Letters and digits | `a` to `z`, `0` to `9` |
| Function keys | `f1` to `f24` |
| Arrows | `up`, `down`, `left`, `right` |
| Editing | `enter` (or `return`), `esc` (or `escape`), `tab`, `space`, `backspace`, `delete` (or `del`), `insert` |
| Navigation | `home`, `end`, `pageup`, `pagedown` |
| Other | `printscreen` |

Examples: `win+d`, `ctrl+shift+esc`, `alt+f4`.

## Integrations

Tapamori can control OBS and AdGuard Home. Both sections are optional; without one, its integration does not run.

```toml
[obs]
url = "ws://127.0.0.1:4455"
password = "..."

[adguard]
url = "http://192.168.1.2:3000"
username = "admin"
password = "..."

[[page.button]]
label = "Scene Game"
action = "obs_scene"
target = "Game"
```

**OBS** (version 28 or newer): in OBS open `Tools -> WebSocket Server Settings`, tick `Enable WebSocket server`, then use `Show Connect Info` and copy the password into `[obs] password`. Port 4455 is the default. Leave `password` out if OBS has no authentication.

**AdGuard Home**: set `url`, `username` and `password`. Only `http://` is supported; a path such as `http://host/adguard` works, a query or `#` does not. The password is stored in plain text in `tapamori.toml`.

The five actions are `obs_scene` (needs `target`), `obs_record`, `obs_stream`, `obs_mute` (needs `target`) and `adguard_protection`. Buttons light up for the active scene, for recording, streaming or mute while on, and for AdGuard protection while on. When OBS or AdGuard cannot be reached, its buttons are dimmed with a small offline dot. They stay pressable, and a press then shows the usual error feedback.

Changes to these sections apply without restarting Tapamori. In the editor, stored passwords are never shown: the password fields stay empty, and leaving one empty keeps the old password.

## Log

Tapamori writes `tapamori.log` next to the EXE. It is cleared at each start and capped at 1 MB. When it is full, it stops writing until the next start. Open it from the tray menu with **Open log**.

## Limits

- The connection is plain HTTP and not encrypted. Use it only on a network you trust, such as your home network.
- Hotkeys do not reach windows that run as administrator, unless Tapamori runs as administrator too.
- The volume slider does not show the Windows volume overlay.
- Live values (volume, mute, play/pause) cover only the default output device.
- Safari's Wake Lock needs HTTPS. Tapamori tries another way to keep the screen on while the deck is visible (see Home Screen), but if the iPad still goes to sleep, set Auto-Lock to Never and keep the iPad on power.
- Safari on iPadOS is the supported client. Other browsers may work but are not supported.

## Privacy

Tapamori reads the name of the foreground program on the PC to pick a page, but it sends only the name of the matching page to the iPad, never program or window names.

The text of `text` buttons, the links of `url` buttons and the steps of macros never leave the PC. They are not sent to the iPad, and error messages and the log do not contain them. The log names only the button label. The `launch` error message no longer names its target either.

With a `now_playing` button, every paired device sees the title and artist of whatever plays on the PC. Titles never appear in the log or in `/api/deck`, and without that button they are not read at all.

OBS and AdGuard passwords never leave the PC. The scene and source names of your own buttons go to the iPad; other names do not.

Apart from the OBS and AdGuard addresses you set yourself, Tapamori's only outbound connection is the update request to `api.github.com`, and it is made only when you choose **Check for updates…**. While that check runs, Windows automatic proxy detection (WPAD) may look up a proxy on your local network, as it does for other Windows programs.

`tapamori.toml` holds no pairing secrets, but its `target`, `args` and `text` values may contain private paths or URLs, so check it before sharing. `tapamori-state.json` holds the pairing code and device keys. Never share it.

## License


Tapamori is **source-available, not open source.** You may use the unmodified software for free, including commercially (e.g. while streaming). You may **not** modify it, redistribute it, or reuse its code in other projects. See [LICENSE.md](LICENSE.md) (PolyForm Strict 1.0.0 + additional commercial-use permission).

Bug reports and feature ideas are welcome as issues. Pull requests are not accepted.
