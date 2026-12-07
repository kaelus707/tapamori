# Tapamori

Tapamori turns an iPad into a touch control panel for your Windows PC. Buttons can launch programs, send hotkeys, type text, open links, run macros, control volume and media, switch OBS scenes, or lock the PC. It is a free, self-hosted alternative to a Stream Deck. It runs on your home network and needs no cloud account.

Tapamori is one portable EXE. It serves a web page that you open in Safari on the iPad. What changed between versions is in [CHANGELOG.md](CHANGELOG.md).

## Download

Get `tapamori.exe` from the [Releases page](https://github.com/kaelus707/tapamori/releases). There is no installer.

## First start

1. Put the EXE in a folder you can write to, for example `Documents\Tapamori`. Not `Program Files`. Tapamori saves `tapamori.toml` and `tapamori-state.json` next to the EXE.
2. Double-click it. The EXE is not signed, so Windows SmartScreen will warn you. Click **More info**, then **Run anyway**.
3. Windows Firewall asks whether to allow network access. Allow it for **private networks**.

There is no console window. Tapamori lives in the notification area (tray), where you may have to open the hidden icons. If no device is paired yet, it opens the Tapamori app in the PC's browser on its **Connect** section, which shows the LAN addresses, a QR code and the pairing code. On first start Tapamori also writes an example `tapamori.toml`.

If Tapamori is already running from the same folder, a second start shows a message box and exits.

## Pairing

1. Make sure the iPad is on the same network as the PC.
2. Choose **Show address / QR code** in the tray menu. The Tapamori app opens on its **Connect** section.
3. Scan the QR code with the iPad camera, or type its address into Safari (for example `http://192.168.1.20:7878`).
4. Enter the pairing code shown in Connect.
5. Optional: add Tapamori to the Home Screen. See Home Screen.

The Tapamori app opens only from the tray menu and works only on the PC. See The Tapamori app.

The iPad stays paired across restarts. To get a new code, choose **New pairing code…** in Connect (or in the tray menu) and confirm. This unpairs all devices.

Wrong codes are counted per device address. After 5 wrong codes, that address is locked for 60 seconds. Each further lock doubles the time, up to 1 hour. A single device that keeps guessing only makes its own lock longer.

Wrong codes from different addresses also add up, but each address counts at most 5, so this takes at least two addresses. At 10, pairing pauses for everyone for 60 seconds and Tapamori changes the pairing code by itself. The count then starts again from zero, and each further pause doubles, up to 1 hour. A successful pairing resets the count and the pause time. Paired devices stay paired. A new device reads the new code from Connect, which shows it within a few seconds.

So one misbehaving device alone cannot lock you out, but several devices on your network working together can still pause new pairings for a while. **New pairing code…** in the tray menu clears all locks, but it also unpairs every device.

If the PC goes away, the iPad shows "PC offline – reconnecting…" and reconnects by itself. After Tapamori restarts, an open deck redraws once.

## Tray menu

Right-click the tray icon. A left click opens the Tapamori app on its Overview.

- **Open Tapamori**: open the Tapamori app. See The Tapamori app.
- **Show address / QR code**: open the app's Connect section.
- **New pairing code…**: see Pairing.
- **Edit buttons**: open the app's Buttons section. See Editing buttons.
- **Edit tapamori.toml**: open `tapamori.toml` in your text editor.
- **Open log**: open `tapamori.log`. See Log.
- **Start with Windows**: start Tapamori when you sign in. It is checked while on. See below.
- **Check for updates…**: ask GitHub whether a newer version exists. See Updates.
- **Quit**: stop Tapamori.

### Start with Windows

Tick **Start with Windows** in the tray menu, or turn it on in the app's Settings. This writes a per-user entry (`HKCU\...\Run`) and needs no administrator rights. Untick it to remove the entry.

If Tapamori is turned off under Windows Settings → Apps → Startup, the checkmark is empty. Clicking it turns Tapamori back on there as well.

### Log

Tapamori writes `tapamori.log` next to the EXE. It is cleared at each start. When it reaches 1 MB, Tapamori renames it to `tapamori.log.old`, replacing an older one, and starts a new `tapamori.log`. So the log never takes more than about 2 MB. Open it with **Open log** in the tray menu or in the app's Settings.

## The Tapamori app

A left click on the tray icon, or **Open Tapamori** in its menu, opens the Tapamori app in the PC's browser. It works only on the PC. Its link carries a secret in its address (after the `#`) that changes at every start, so opening `/edit` by hand only shows a hint to use the tray menu. The iPad and other devices cannot reach it.

The sidebar has five sections. In a narrow window they become tabs at the top.

- **Overview**: the deck address and port, the paired devices and how many are online, the OBS connection, an error in `tapamori.toml` if there is one, and the version with **Check for updates**.
- **Buttons**: the button editor. See Editing buttons.
- **Connect**: the QR code, the addresses and the pairing code, and **New pairing code…**.
- **Devices**: rename or unpair devices. See Devices.
- **Settings**: Design, Mode, the default number of columns and the port; Integrations; and under System, Start with Windows, Check for updates, Open log and Edit tapamori.toml.

Button, page, Design, Mode, columns, port and Integrations changes are one draft for the whole app: **Save** and **Discard** are at the top of every section, and switching sections keeps your edits. Items marked "Applies at once" act immediately, without saving.

## Editing buttons

Open the app's **Buttons** section, or choose **Edit buttons** in the tray menu.

Pages are on the left, the buttons of the chosen page in the middle, and the form for the chosen button on the right. Click an empty cell (empty cells are dashed) to add a button there; the action menu opens for it. Drag a button to any cell, or onto a page in the list to move it there. Drag a page in the list to change its place. Drag the corner of the chosen button, or use the Size menu, to resize it; moving or resizing a key pins every key on that page to its cell. Design and Mode are above the buttons too, as in Settings. Shortcuts (**Keyboard shortcuts** in the form, or **?**, lists them):

- **Ctrl+S**: save (also while typing in a field).
- **Ctrl+Z / Ctrl+Y** (or Ctrl+Shift+Z): undo or redo the last change. While typing in a field, they undo the typing instead.
- **Ctrl+C / Ctrl+V**: copy the chosen button and paste it on any page.
- **Ctrl+D**: duplicate the chosen button.
- **Delete**: delete the chosen button, after a confirmation.
- **Alt+Arrow keys**: move the chosen button one cell.
- **Alt+PageUp / Alt+PageDown**: move the chosen button to the previous or next page.
- **Earlier / Later** (in the form): change the button's place in the file.
- **Esc**: cancel a drag, or go back from several chosen buttons to one.

To work on several buttons at once, Ctrl-click (or Shift-click) them, or press on a free cell and drag a rectangle across them; with Ctrl or Shift held, the rectangle adds to what is chosen. Drag any of the chosen buttons, or press Alt+Arrow keys, to move them all by the same number of cells. They move only if every one of them lands on a free cell of the page; otherwise nothing moves. Drop them on a page in the list to move them all there. Delete, Ctrl+C / Ctrl+V and Ctrl+D work on all of them, and each is one undo step. Pasted or duplicated buttons keep their layout in the first free spot that holds it; if the layout does not fit the page (it is wider than the page), each button takes the first free cell, as a single paste does. A plain click chooses just one button again.

The browser's Back and Forward buttons move between the app's sections; unsaved changes stay.

The form starts with the action, then the action's fields, then the button's look (Label, Symbol, Image, Color), then its size. Click the action button to open the action menu over the page. Type to search (for example "obs" or "lock"), move between tiles with the arrow keys, and press Enter or click to choose. Esc, the close button or a click beside the menu leaves the action as it was.

The action menu has presets for common tasks, grouped as Open, Shortcut, Media, System, OBS, Discord, Live tiles, Player, Page and Custom.

- **Open** includes File Explorer, Calculator, Notepad, Paint, Task Manager, Windows Settings, Control Panel, Command Prompt and Windows Terminal.
- **Shortcut** includes Screenshot, Copy, Paste, Cut, Undo, Redo, Select all, Show desktop, Task view, Clipboard history and Close window.
- **Media** includes Play / Pause, Next track, Previous track, Mute, Volume up, Volume down, Volume slider and Mute microphone.
- **System** includes Lock PC.

Under **Custom**, choose **Own program, file or link…** to enter a target or **Own key combination…** to enter a shortcut of your own.

A `multi` button shows a step list under the action: each step has an action (or Wait), its fields, and buttons to move or remove it, with a counter for steps and waiting time.

Nothing changes on disk until you save. After you save, the iPad shows the new buttons within about 5 seconds without a reload. A changed `port` needs a restart of Tapamori; Settings says so next to the port.

Saving rewrites `tapamori.toml` **without its comments** and keeps the previous file as `tapamori.toml.bak`. If Windows cannot replace `.bak` (for example because it is open in another program), the previous file is kept as `tapamori.toml.bak.new` instead and the editor shows a warning. If the file changed on disk after the editor loaded it, for example by a hand edit, the editor refuses to save until you reload. Reloading drops your unsaved edits. A configuration can be at most 1 MB.

### Images

A button can show a picture. In the form, choose **Upload…** or pick one that is already there. Uploads must be PNG, JPEG or WebP, up to 1 MB. They are stored in the `images\` folder next to the EXE. The image picker also has **Delete image**, which works only for images no button uses.

You can also place files in `images\` by hand and set `image = "name.png"` in the TOML. Files placed by hand are served up to 8 MB, but keep them small: they load on the iPad over Wi-Fi.

### Editing tapamori.toml by hand

Buttons live in `tapamori.toml` next to the EXE. Choose **Edit tapamori.toml** in the tray menu or in the app's Settings to use any text editor. If the app has unsaved changes, save or discard them first: the app refuses to save over a file that changed on disk. After you save the file, the iPad shows the new buttons within about 5 seconds, without a reload or a restart. Only a change of `port` needs a restart.

If the file has a mistake, the iPad shows an error bar with the line number. The last valid deck stays active until you fix it. If the file is already invalid at first start, Tapamori still starts, with an empty deck, and the error bar names the error. Unknown fields are rejected, so a typo is reported instead of ignored. Tapamori never changes your file by itself; only saving in the editor rewrites it.

| Top-level field | Meaning | Default |
|---|---|---|
| `port` | TCP port the server listens on | `7878` |
| `columns` | Default buttons per row for all pages, 1 to 12 | `5` |
| `theme` | Design for the deck and editor. See Design. | `"default"` |
| `mode` | `system`, `dark` or `light`. See Design. | `"system"` |

Each `[[button]]` (or `[[page.button]]`, see Pages and profiles) is one button. Buttons flow left to right in file order unless they have a place of their own; see Layout.

| Button field | Meaning |
|---|---|
| `label` | Text under the icon. Required. |
| `symbol` | An Iconoir icon name from the editor's **Symbol** dialog. Optional. See `SYMBOLS` in [src/symbols.rs](src/symbols.rs). |
| `image` | File name of a picture in the `images\` folder. Optional. See Images. |
| `color` | Accent color as `#rgb` or `#rrggbb`. Optional. |
| `action` | What the button does. Required. See Actions. |
| `target`, `args`, `keys`, `text`, `stat`, `steps`, `layout` | Depend on the action. See Actions. |
| `row`, `col` | The cell of the button's top-left corner, counted from 1. Both or neither. Optional. See Layout. |
| `size` | Width x height in cells, such as `"2x2"`, or `"full"` / `"fullx2"` for the whole width. Optional. See Layout. |
| `repeat` | `true` repeats the action while the button is held. Default `true` for `volume_up` and `volume_down`, otherwise `false`. Only the actions marked in the Actions table take it. |

The button shows a loaded `image` first. While the image loads or if it is missing, the button shows `symbol` if set. Use `symbol = "<name>"` on a button (`[[button]]` or `[[page.button]]`). Macro steps have their own fields, listed below.

```toml
port = 7878
columns = 5
theme = "neon"

[[button]]
label = "Task Manager"
symbol = "activity"
action = "hotkey"
keys = "ctrl+shift+esc"

[[button]]
label = "Docs"
action = "launch"
target = "https://github.com"
color = "#4ade80"

[[button]]
label = "Volume"
symbol = "sound-high"
action = "volume"
```

## Layout

Each page is a grid of `columns` cells per row. A button without `row` and `col` takes the next free spot that fits it, in file order, so a file without them looks as it did before. A button with `row` and `col` sits exactly there, and cells nobody uses stay empty. In the editor, dragging or resizing a button pins every button on that page to its cell.

- `col` is 1 to the page's `columns`, and `row` is 1 to 100.
- `size` is `"WxH"`: W is 1 to `columns`, H is 1 to 6. `"full"` is the whole width at the button's normal height, and `"fullxH"` sets the height too.
- The normal size is 1x1. `volume` is `full` x 1, a Compact `player` `full` x 2 and a Cover `player` `full` x 4.
- The smallest size of `volume` is 2x1 (always one row tall). A `player` takes any size, down to 1x1: the deck scales its content to fit the card.
- Two buttons on the same cell, a button that sticks out past `columns`, or a size below the smallest are load errors with the button's line number.
- A larger button shows a larger icon, and a larger `stat` tile a larger value.

```toml
columns = 5

[[button]]
label = "Mute"
action = "mute"
row = 1
col = 1

[[button]]
label = "CPU"
action = "stat"
stat = "cpu"
row = 1
col = 4
size = "2x2"

[[button]]
label = "Volume"
action = "volume"
row = 3
col = 1
size = "full"
```

Here the cells 2 and 3 of the first two rows stay empty.

## Design

Choose **Default**, **Matte** or **Neon** under **Design**, in the app's Settings or above the buttons in Buttons. The app previews the change as soon as you choose it. After you save, the deck follows within about 5 seconds without a reload.

Default is the iPadOS look: opaque keys, each with its symbol in the button's own color. Matte is a bank of matte hardware keys that light from their edge, Neon dark blue glass with a lit edge.

You can also add `theme = "neon"` at the top level of `tapamori.toml`, before any `[[page]]` or `[[button]]` tables. The accepted values are `default`, `matte` and `neon`. If you leave out `theme`, Tapamori uses Default. The editor omits `theme` when it writes a Default configuration. The older values `ipad` and `control` (before 0.21) still load as Default.

Each design has a dark and a light look. Choose it in the app's Settings, under **Mode**:

- **System** (the default) follows each device's own setting: the iPad follows iPadOS, and the editor follows Windows.
- **Dark** or **Light** forces that look on every device.

In `tapamori.toml` this is `mode = "dark"` or `mode = "light"` at the top level. The editor omits `mode` for System. A change reaches the deck within about 5 seconds, as a design change does. Under System, the iPad's status bar colour follows the mode the deck had when it was opened from the Home Screen.

## Actions

| Action | What it does | Fields | `repeat` |
|---|---|---|---|
| `launch` | Open a program, file, folder or URL. | `target` (required), `args` (command-line arguments, optional) | yes |
| `hotkey` | Press a key combination. See Key names. | `keys` (required) | yes |
| `text` | Type a fixed text into the focused window. | `text` (required) | no |
| `url` | Open a link in the default browser. | `target` (required) | no |
| `multi` | Run a list of steps in order (a macro). | `steps` (required) | no |
| `volume_up`, `volume_down` | Media keys. They show the current volume. | | yes, on by default |
| `mute`, `play_pause` | Media keys. `mute` is red while the PC is muted and green while its sound is on. `play_pause` lights up while playing and then reads Pause with the pause symbol, else Play. | | yes |
| `next`, `previous` | Media keys. | | yes |
| `volume` | A slider (full width by default) that sets the system volume directly, with a quieter and a louder button at its ends (5 % per tap, repeating while held) and the percentage above the knob. Its `label` is read by screen readers; `symbol` and `image` are not shown. | | no |
| `lock` | Lock the PC. | | yes |
| `page` | Switch to another page. | `target` (page name, required) | no |
| `obs_scene` | Switch OBS to a scene. | `target` (scene name, required) | no |
| `obs_record`, `obs_stream` | Toggle recording or streaming in OBS. While active, the button shows the elapsed time (`m:ss`, from one hour `h:mm:ss`) in place of its label; a paused recording shows its frozen time. | | no |
| `obs_mute` | Mute or unmute an OBS audio source. | `target` (source name, required) | no |
| `obs_volume` | A slider (full width by default, at least 2x1, one row high) for the volume of one OBS audio source. It follows OBS's own fader, so it matches the mixer: the value above the knob reads like OBS (`-8.4 dB`, `-inf dB` at the bottom), the top is 0 dB, and the buttons at the ends step 5 points. Dimmed while OBS is not connected. Not a macro step. | `target` (audio source name, required) | no |
| `obs_source` | Show or hide a source in a scene. Lit while it is shown. A source inside a group is not found. | `target` (source name) and `scene` (scene name), both required | no |
| `obs_filter` | Turn a filter of a source or scene on or off. Lit while it is on. | `target` (source or scene name) and `filter` (filter name), both required | no |
| `obs_record_pause` | Pause or resume the recording. Fails while OBS is not recording. | | no |
| `obs_replay` | Start or stop the replay buffer. | | no |
| `obs_replay_save` | Save the replay buffer. Fails while the buffer is off. | | no |
| `obs_virtualcam` | Start or stop the virtual camera. | | no |
| `obs_studio` | Turn studio mode on or off. | | no |
| `obs_transition` | In studio mode, move the preview to program. Fails outside studio mode. | | no |
| `obs_screenshot` | Save a PNG of the program scene in OBS's recording folder, named `Tapamori yyyy-mm-dd hh-mm-ss.png`. | | no |
| `discord_mute`, `discord_deafen` | Press Discord's Toggle Mute or Toggle Deafen shortcut. See Discord. | `keys` (optional, default `ctrl+shift+f13` / `ctrl+shift+f14`) | no |
| `discord_sound` | Mute or unmute all of Discord's audio on the PC. Red while muted, green while on. See Discord. | | no |
| `mic_mute` | Mute or unmute the PC's microphones for every app. Red while muted, green while on. See Discord. | | no |
| `audio_output` | Make a playback device the Windows default for apps, media and calls. `target` is the device's name as Windows shows it (exact, upper and lower case do not matter). Lit while it is the default. A missing device shows "No audio output named ...". Works as a macro step; the editor lists the active devices. | `target` (required) | no |
| `now_playing` | Show the current media title. See Live tiles. | | no |
| `player` | A media player (full width by default) for Spotify or any player on the PC. See Media player. | `layout` (`compact` or `cover`, optional) | no |
| `stat` | Show CPU, RAM or the clock. See Live tiles. | `stat` (`cpu`, `ram` or `clock`, required) | no |

The OBS actions need an `[obs]` section. See Integrations.

### Text, links and macros

```toml
[obs]
url = "ws://127.0.0.1:4455"

[[button]]
label = "Mail"
symbol = "mail"
action = "text"
text = "max@example.com"

[[button]]
label = "Docs"
symbol = "link"
action = "url"
target = "https://docs.rs"

[[button]]
label = "Go live"
symbol = "video-camera"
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
- Allowed step actions: `launch`, `hotkey`, `text`, `url`, the media and volume keys (`volume_up`, `volume_down`, `mute`, `play_pause`, `next`, `previous`), `lock`, the OBS actions, the Discord actions, `mic_mute` and `audio_output`. `lock` may only be the last step. `multi`, `page`, `volume`, `now_playing`, `player` and `stat` are not allowed as steps, and steps take no `repeat`, `label`, `symbol`, `image` or `color`. A `volume_up` step fires once.
- Steps can be written as `[[button.steps]]` tables or inline: `steps = [ { action = "mute" }, { wait = 200 } ]`. Both mean the same.
- The first failing step ends the macro. The iPad shows `Step 3 of 5 failed: ...` and the later steps do not run.

Notes:
- Text, like hotkeys, does not reach windows that run as administrator.
- Some games and remote-desktop windows ignore Unicode input, so typed text may not arrive there.
- Only one macro runs at a time. A second press, from any device, is rejected with "A macro is still running". On the iPad, while a macro press is still waiting or running, every macro key ignores taps, and the pressed key shows a dashed edge. If `[obs]` changes while a macro runs, its next OBS step stops it with "The configuration changed; the macro stopped".
- A macro has 20 seconds in total. Each step runs within the time that is left. A step still running at 20 seconds is cut off, and the macro ends with "The macro took too long" and frees the lock. A blocking step, such as a slow program launch, may still finish in the background afterwards.
- Closing or reloading the iPad page does not stop a running macro.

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

In the editor, click **Record** next to Keys and press the shortcut to fill it in; Esc cancels. Shortcuts with the Windows key, and a few the browser keeps for itself (like Ctrl+W), cannot be recorded: type those.

## Pages and profiles

A deck can have several pages, for example Main, Media and OBS. Each `[[page]]` has a `name` (1 to 24 characters, unique ignoring case) and its buttons as `[[page.button]]`. Up to 20 pages are allowed. A deck without `[[page]]` works as one page called Main, made of the top-level `[[button]]` entries. You cannot mix both styles.

| Page field | Meaning |
|---|---|
| `name` | Page name. Required. |
| `columns` | Buttons per row for this page, 1 to 12. Defaults to the top-level `columns`. |
| `apps` | EXE file names (no path, for example `"obs64.exe"`). When one of them comes to the front on the PC, the iPad switches to this page. Optional. A program may belong to one page only. |

With two or more pages, a bar at the bottom shows one tab per page. You can also swipe sideways over the grid to flip pages. A button with `action = "page"` and a `target` jumps straight to that page.

Automatic switching only reacts when the foreground program changes, or when a saved deck gives the program in front a page. If you flip pages by hand while an automatic page is showing, the iPad stays where you are. When the program goes away, the iPad returns to the page you were on before, unless you flipped by hand. The iPad remembers its current page across reloads.

```toml
columns = 5

[[page]]
name = "Main"

[[page.button]]
label = "Explorer"
symbol = "folder"
action = "launch"
target = "explorer.exe"

[[page.button]]
label = "Media"
symbol = "music-note"
action = "page"
target = "Media"

[[page]]
name = "Media"
columns = 4
apps = ["spotify.exe", "vlc.exe"]

[[page.button]]
label = "Play/Pause"
symbol = "play"
action = "play_pause"

[[page.button]]
label = "Main"
symbol = "home-simple"
action = "page"
target = "Main"
```

## Integrations

Tapamori can control OBS Studio and Discord. The `[obs]` section is optional; without it, the OBS integration does not run.

AdGuard Home support was removed in 0.12. An old `[adguard]` section is ignored and dropped the next time the editor saves, and a button with `action = "adguard_protection"` is an error until you remove it.

```toml
[obs]
url = "ws://127.0.0.1:4455"
password = "..."

[[page]]
name = "Stream"

[[page.button]]
label = "Scene Game"
action = "obs_scene"
target = "Game"

[[page.button]]
label = "Mic"
action = "obs_mute"
target = "Mic/Aux"

[[page.button]]
label = "Mic level"
action = "obs_volume"
target = "Mic/Aux"

[[page.button]]
label = "Camera"
action = "obs_source"
target = "Camera"
scene = "Game"

[[page.button]]
label = "Blur"
action = "obs_filter"
target = "Camera"
filter = "Blur"
```

**OBS** (version 28 or newer): start OBS once, then open the app's Settings and choose **Set up OBS** under Integrations. Tapamori turns on OBS's WebSocket server with a password if needed and fills in `[obs]` for you. It changes OBS's settings only when you choose that button. If the server had to be turned on, restart OBS once. If OBS's server already runs without a password, Tapamori leaves OBS as it is and asks you to turn on authentication in OBS.

To set it up by hand instead: in OBS open `Tools -> WebSocket Server Settings`, tick `Enable WebSocket server`, then use `Show Connect Info` and copy the password into `[obs] password`. Port 4455 is the default. Leave `password` out if OBS has no authentication.

While OBS is connected, the editor offers its scenes, audio sources, the sources of a scene and the filters of a source as lists for `obs_scene`, `obs_mute`, `obs_volume`, `obs_source` and `obs_filter`. You can still type any name.

Buttons light up for the active scene and while recording, streaming, paused, the replay buffer, the virtual camera, studio mode, a mute, a shown source or an enabled filter is on. When OBS cannot be reached, its buttons are dimmed with a small offline dot. They stay pressable, and a press then shows the usual error feedback. When OBS refuses a request, the iPad shows "OBS rejected the request"; OBS's own explanation goes only to the log.

OBS behaviours to know:

- In OBS's simple output mode with the recording quality "Same as stream", OBS cannot pause a recording: **Pause recording** is accepted but nothing pauses. Choose another recording quality in `Settings -> Output`.
- When a scene has no sources, OBS asks on the PC before it starts the replay buffer or a stream, and the button seems to do nothing until you answer there.
- The replay buffer must be turned on in `Settings -> Output`, and the virtual camera needs OBS's installer version.
- In studio mode, a scene button still switches the program scene directly. Use **Transition** to move the preview to program.
- **Set up OBS** sets up OBS on this PC. It replaces an `[obs]` address that points to another PC, after asking. If you change OBS's password later, choose **Set up OBS** again.

Changes to this section apply without restarting Tapamori. Set it in the app's Settings, under Integrations. The stored password is never shown: the field stays empty, and leaving it empty keeps the old password.

### Discord

- **Mute** and **Deafen** show and switch Discord's real state once you connect Tapamori to Discord (below). Red means on (muted or deafened), green means off, and a button with no state stays neutral. While deafened, Discord reports Mute as on too, and the Mute button shows that. Without the connection, or while Discord is closed, they press a keyboard shortcut instead, by default `Ctrl+Shift+F13` (Toggle Mute) and `Ctrl+Shift+F14` (Toggle Deafen). No real keyboard has these keys, so they reach no other program. Set them up once in Discord: `User Settings -> Keybinds`, add a keybind for **Toggle Mute**, click the key field and press the Mute button on the iPad; do the same for **Toggle Deafen** with the Deafen button. Discord then reacts while any window has focus, also in a game or in OBS. To use other keys, enter them in the button's `keys` and record those in Discord. Like hotkeys, they do not reach Discord while a window that runs as administrator has focus, and they stay neutral because Tapamori cannot read the state that way.
- **Connect Discord** (Settings -> Integrations -> Discord) is a one-time setup:
  1. Create an application at discord.com/developers.
  2. Under OAuth2, add the redirect `http://localhost`.
  3. Copy the Client ID and Client Secret into Settings -> Integrations -> Discord, and save.
  4. Choose **Connect Discord**.
  5. Approve the dialog that Discord shows (Tapamori waits up to two minutes).

  The settings are a `[discord]` section with `client_id` (17 to 20 digits) and `client_secret`. Like the OBS password, the secret is stored in `tapamori.toml`, is never shown again (the field stays empty, an empty field keeps it, **Clear secret** removes it), and never reaches the iPad. Discord's login (access and refresh token) is stored in `tapamori-discord.json` next to the EXE, only readable by you, and is sent nowhere except to discord.com when it is renewed. Tapamori only talks to a Discord program that runs under the same Windows account. The status (Not set up, Choose Connect Discord, Discord is not running, Connected) shows in Settings and on the Overview.

  ```toml
  [discord]
  client_id = "123456789012345678"
  client_secret = "..."
  ```

- **Discord sound** mutes all of Discord's audio in the Windows volume mixer (the call, notifications and soundboard), on every output device, while Discord itself stays unchanged. It is red while muted and green while Discord can be heard. When Discord plays no audio, a press shows "Discord is not playing audio". The mute stays in Windows, also after Tapamori or Discord closes, until you press the button again or unmute Discord in the Windows volume mixer.
- **Microphone** (`mic_mute`) mutes the PC's default microphone in Windows, for every app at once: Discord, OBS, games. When Windows has a different default communications microphone (for calls), that one is muted too. Windows offers no microphone mute for Discord alone; use Mute for that. The button is red while all of them are muted and green otherwise. Without a microphone a press shows "No microphone found".

```toml
[[button]]
label = "Mute"
symbol = "microphone-mute"
action = "discord_mute"

[[button]]
label = "Deafen"
action = "discord_deafen"
keys = "ctrl+alt+shift+d"

[[button]]
label = "Discord sound"
action = "discord_sound"

[[button]]
label = "Mic"
action = "mic_mute"
```

## Live tiles

`now_playing` shows the title and artist of the media session the player uses (see Media player). Tapping it plays or pauses that session; with no session it sends the play/pause media key. No album art is shown.

`stat` is a display tile that shows `cpu`, `ram` or `clock`. Tapping it does nothing. The clock shows the PC's time in the iPad's time format.

```toml
[[page]]
name = "Status"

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

`now_playing` and `stat` are not allowed as `multi` macro steps. Use `play_pause` in a macro. The PC reads media titles on a separate background thread about once per second, so a media app that hangs cannot freeze volume or live updates. Titles and stats are read only while a deck shows such a tile or a player.

## Media player

`player` shows what plays on the PC and controls it from the iPad: Spotify, or any other app that Windows knows as a media session (browsers, Windows Media Player, and others). It needs no login, no Spotify account settings and no internet.

There are two layouts:

- **Compact** (the default): title, artist, a progress bar with times, shuffle / back / play / forward / repeat and a volume bar. Two key rows tall by default.
- **Cover**: a large cover, title, artist, album where there is room, a progress bar with times, shuffle / back / play / forward / repeat, and a volume bar. Four key rows tall by default. The cover sits on the left in landscape and on top in portrait.

The player spans the full width of the page unless its `size` says otherwise (any size; see Layout). When the card is too small for the player at full size, the whole player scales down to fit it, so the deck's rows stay as they are. A Cover puts the cover above the title when the card is tall, else beside it. Drag the progress bar to seek. Repeat cycles off, list, track. Controls the app does not allow are dimmed. With nothing playing, the player shows "Nothing playing", and play, back and forward send the media keys, so play starts the last player.

```toml
[[page]]
name = "Music"

[[page.button]]
label = "Music"
action = "player"
layout = "cover"
```

- `layout` is `compact` or `cover`. Leave it out for Compact; the editor does not write `layout = "compact"`.
- `label` is the player's accessible name, and `color` tints its bars and play button. `image`, `repeat` and `steps` are not allowed on a player.
- The volume bar sets the volume of the playing app in the Windows volume mixer, for example Spotify's, not the Windows volume. The `volume` slider still sets the Windows volume. The quieter and louder buttons at its ends step it by 5 % per tap and repeat while held, and the percentage rides above the knob. While the app plays no audio Windows can find, the bar and its buttons are dimmed. A drag stays with the app it started on: if another app takes over the player meanwhile, the drag stops and that app's volume stays as it was.
- Likes, the queue, lyrics, devices and playlists are not available: Windows does not provide them.
- If several apps have a media session, the player uses a playing Spotify first, then any playing app (Windows' current one first), then a paused Spotify, then Windows' current session. `now_playing` uses the same choice.

The cover is sent only to paired devices, only as JPEG or PNG up to 2 MB.

## Devices

The app's **Devices** section lists every paired device: its name, when it was paired, and whether it is online now or when it was last seen. A new device is named after its kind, for example "iPad", "iPhone" or "Computer".

- **Rename** a device to tell them apart. Names are 1 to 32 characters.
- **Unpair** removes a single device. It must enter the pairing code again, and an open deck on it drops to the code entry at once.

Renaming and unpairing take effect at once, without saving. They are not part of `tapamori.toml`. **New pairing code…** in the tray menu still unpairs all devices.

## Home Screen

In Safari on the iPad, tap Share, then **Add to Home Screen**. Tapamori then opens full screen, without Safari's bars.

iPadOS gives the Home Screen app its own storage, so it asks for the pairing code once more and shows up in the Devices list as a separate device, "iPad (Home Screen)".

While the deck is visible, Tapamori tries to keep the iPad screen on, in Safari and as a Home Screen app. Over plain HTTP Safari does not allow this in a reliable way, so it may not work on every iPad; over the secure connection Safari's Wake Lock keeps the screen on (see Secure connection (HTTPS)). If your iPad still goes to sleep, set Auto-Lock to Never in the iPad settings. Either way, keep the iPad on power: a screen that stays on drains the battery.

## Secure connection (HTTPS)

Turn on **Encrypted connection (HTTPS)** in the app's Settings → Deck and save. It applies at once, without a restart. Tapamori then also speaks HTTPS on the same port, with a certificate from its own local certificate authority, "Tapamori Local CA (<PC name>)". The authority is made once and kept next to the EXE as `tapamori-ca.crt` and `tapamori-ca.key` (limited to your account, like the other data files), so each iPad installs it only once. It can only vouch for private network addresses (10.x, 172.16–31.x, 192.168.x, 100.64–127.x, 127.x), and `localhost`. If the key cannot be protected, the save shows an error and HTTPS stays off. In `tapamori.toml` the setting is `https = true` at the top; a hand edit applies at the next start.

On each iPad, once:

1. Open the deck address as before (`http://…`, or scan the QR code). Tapamori shows the setup page.
2. **Download the certificate** and tap Allow.
3. **Install it:** Settings → Profile Downloaded → Install.
4. **Trust it:** Settings → General → About → Certificate Trust Settings → turn on "Tapamori Local CA".
5. Back on the setup page, **Continue** becomes available once the iPad trusts the certificate. It opens the deck at `https://…` and brings the pairing along, so no new code is needed. The device key it brings along travelled over plain HTTP before, so on its first use over HTTPS the iPad gets a new key and the old one stops working; the plain address keeps no copy.

While HTTPS is on, other devices get only the setup page over plain HTTP; the deck and its API answer only over HTTPS, so a device that keeps using plain HTTP is blocked, and an iPad still connected over plain HTTP loses its live connection at once. If Tapamori cannot make the certificate when it starts, HTTPS stays on and the deck stays blocked for other devices until it is fixed: the Overview shows "HTTPS could not start" with the reason, and saving the settings again makes the certificate. New iPads set up the certificate first and then pair over HTTPS.

If you think someone could have recorded the old plain-HTTP traffic, choose New pairing code… once after turning HTTPS on. The app on the PC itself keeps working over `http://127.0.0.1`. The app's Overview and Connect list the `https://` addresses; the QR code keeps the `http://` address, which leads a new iPad to the setup page.

**Home Screen app:** it keeps the old `http://` address, which now shows the setup page. Remove it from the Home Screen, open the deck at `https://…` in Safari and add it again. The new app asks for the pairing code once.

**Wake Lock:** on the secure address Safari keeps the screen on while the deck is visible.

**Turning HTTPS off again:** iPads that moved to `https://` lose the connection, because the deck then answers on plain HTTP only. On each iPad, open the `http://` address and enter the pairing code again. Then remove the old device entry in Devices.

## Updates

Choose **Check for updates…** in the tray menu, or **Check for updates** in the app's Overview or Settings. Tapamori asks GitHub for the latest release and tells you whether a newer version exists. If one does, the tray asks **Yes** (install it and restart Tapamori), **No** (open the download page in your browser) or **Cancel**, and the app shows a link to the release page and an **Install and restart** button.

Installing downloads `tapamori.exe` and its `tapamori.exe.sha256` from the release, checks that the file matches the SHA-256 hash and is a Windows program, then swaps it in and starts the new version. If the download is damaged or anything fails, nothing is changed and you get a message. The old file stays next to the new one as `tapamori.exe.old` until the new Tapamori starts, then it deletes it. If the swap itself fails midway, rename `tapamori.exe.old` back to `tapamori.exe`. Tapamori must be in a folder you can write to. After the restart the app opens a new tab with "Updated to <version>" in the Overview. A release without the `.sha256` file is only offered as a download page.

Tapamori still never checks on its own and contacts GitHub only when you click **Check for updates** (and then, if you choose to install, to download the two files).

The check is one HTTPS request to `api.github.com`. The check looks at the release GitHub marks as latest. From 0.20.0 that is every new release, also a release candidate (`-rc.N`). See Privacy.

## Limits

- The connection is plain HTTP and not encrypted unless you turn on HTTPS. See Secure connection (HTTPS) and Security.
- Hotkeys and typed text do not reach windows that run as administrator, unless Tapamori runs as administrator too.
- The volume slider does not show the Windows volume overlay.
- Live values (volume, mute, play/pause) cover only the default output device.
- The CPU tile counts only the first processor group, that is at most 64 logical CPUs. On a PC with more, the other CPUs are not counted.
- Each device has at most 4 live connections, for example 4 open tabs. A fifth closes the oldest, and that tab shows no live values until it is reloaded or the deck changes.
- Safari's Wake Lock needs HTTPS. Without it, Tapamori tries another way to keep the screen on while the deck is visible (see Home Screen), but if the iPad still goes to sleep, set Auto-Lock to Never and keep the iPad on power.
- HTTPS covers the PC's private network addresses only (see Secure connection (HTTPS)); a public address on the PC is left out of the certificate.
- Safari on iPadOS is the supported client. Other browsers may work but are not supported.

## Security

- **Use a trusted network only.** By default the iPad talks to the PC over plain HTTP on your LAN. Anyone who can watch that traffic can take the pairing code or a device key and control the PC. Use Tapamori only on a network you trust, such as your home network. With HTTPS on (see Secure connection (HTTPS)) the deck's traffic and new pairings are encrypted, and a key moved over from plain HTTP is replaced on first use. Only the setup page and the certificate download stay on plain HTTP, and someone on the network could swap them, so the advice stands.
- **The certificate authority's key.** `tapamori-ca.key` can sign certificates the iPads trust, but only for private addresses (10.x, 172.16–31.x, 192.168.x, 100.64–127.x, 127.x) and `localhost`. It is limited to your account like the other data files and never leaves the PC. To retire it, turn HTTPS off, delete `tapamori-ca.crt` and `tapamori-ca.key`, and remove the profile on each iPad (Settings → General → VPN & Device Management).
- **Keep Tapamori in your own folder.** Put the EXE in a folder that only you can write, for example under your user profile. Anyone who can write the folder can replace the EXE. From v0.9, Tapamori limits its data files (`tapamori.toml` and its backups, `tapamori-state.json`, `tapamori.log` and `tapamori.log.old`, plus, as they came later, `tapamori-discord.json`, `tapamori-ca.crt` and `tapamori-ca.key`) to your account, SYSTEM and Administrators. It sets this when it writes a file and again at each start. The `images\` folder is not restricted. If a text editor saves `tapamori.toml` as a new file, the file takes the folder's permissions until Tapamori next starts. If other Windows users could read your Tapamori folder before v0.9, choose **New pairing code…** once after updating: it replaces device keys someone could have read, and you then pair your iPad again.
- **Pairing lockout.** Wrong codes lock the device address they come from, and a device that keeps guessing only makes its own lock longer. Wrong codes from two or more addresses together, at most 5 counted per address, pause pairing for everyone and change the pairing code. So one device alone cannot lock you out; several working together can pause new pairings for a while. See Pairing.
- **Live connections.** The deck's live connection accepts only Tapamori's own page: a request from another web page is refused. Each address may have at most 4 live connections that have not proven their pairing yet, and all addresses together 64.

## Privacy

Tapamori reads the name of the foreground program on the PC to pick a page, but it sends only the name of the matching page to the iPad, never program or window names.

The text of `text` buttons, the links of `url` buttons, `launch` targets and arguments, and the steps of macros never leave the PC. They are not sent to the iPad, and error messages and the log do not contain them. The log names the button label instead.

The iPad gets what the deck shows: labels, icons, colors, images and page names. OBS scene and source names are the one exception to the rule above: the scene and source names of your own buttons go to the iPad, so it can light the right keys, and OBS's error explanations, which may name scenes or sources, go to the log. Other OBS names do not reach the iPad. The log also names the OBS address when it connects.

With a `now_playing` or `player` button, every paired device sees the title, artist, album and cover of whatever plays on the PC. Titles never appear in the log or in the deck data, and without such a button they are not read at all.

The OBS password never leaves the PC, and the editor never shows it.

Apart from the OBS address you set yourself, Tapamori's only outbound connection is the update request to `api.github.com`, and it is made only when you choose **Check for updates…** in the tray or **Check for updates** in the app. GitHub sees your IP address and the Tapamori version, as with any web request. While that check runs, Windows automatic proxy detection (WPAD) may look up a proxy on your local network, as it does for other Windows programs.

`tapamori.toml` holds no pairing secrets, but its `target`, `args` and `text` values may contain private paths or URLs, so check it before sharing. `tapamori-state.json` holds the pairing code and device keys. Never share it.

## Accessibility

What has been checked, in Chrome on a PC:

- Lighthouse accessibility scores 100 on the pairing screen, the deck and every section of the Tapamori app.
- Text has a contrast of at least 4.5:1, and states and focus rings at least 3:1, measured from the colors.
- Every key, page tab and editor control is at least 44 px tall.
- A state is never shown by color alone: mute and OBS keys have a dot, toggles report pressed or not to screen readers, offline keys say "offline" in their name, and errors come with a message.
- Tiles are read as images with their value, for example "CPU 14 percent". Messages are announced politely; live values are not announced on every change.
- With "Reduce motion" turned on, the deck and editor show no animations. Without it, no animation is longer than 180 ms.
- The Tapamori app works with the keyboard alone, including the step list and the action menu, with a visible focus ring. At 200 % zoom its columns stack, so nothing is cut off.

Screen reader use on the iPad is not tested yet.

## License

Tapamori is **source-available, not open source.** You may use the unmodified software for free, including commercially (e.g. while streaming). You may **not** modify it, redistribute it, or reuse its code in other projects. See [LICENSE.md](LICENSE.md) (PolyForm Strict 1.0.0 + additional commercial-use permission).

Bug reports and feature ideas are welcome as issues. Pull requests are not accepted.

### Credits

- [Iconoir icons](https://iconoir.com) are MIT licensed. See [web/icons/LICENSE](web/icons/LICENSE).
- The Neon design uses an MIT-licensed uiverse.io element by zanina-yassine ([perfect-penguin-77](https://uiverse.io/zanina-yassine/perfect-penguin-77)). Up to 0.15 it also used AyuuLima's [modern-wasp-21](https://uiverse.io/AyuuLima/modern-wasp-21) for its glow.
