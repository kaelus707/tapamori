# Changelog

All notable changes to Tapamori are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

0.1.0, 0.20.0, 0.25.3, 0.27.0, 0.27.1 and 0.28.0 are final releases. 0.2.0 to 0.19.0, 0.21.0 to 0.25.2 and 0.26.0 are tagged only as release candidates (see the "Pre-release" line under each). A release candidate becomes final once it passes a test on a real Windows PC and a real iPad; 1.0.0 comes later. From 0.20.0 on, every release is published on GitHub as the latest release, not as a pre-release, so the download page and Check for updates find it.

## [Unreleased]

### Planned after 1.0

- The deck and the live state name OBS keys by button id instead of by scene and source name.

## [0.28.0] - 2026-12-10

Final release: v0.28.0, the state of release candidate v0.28.0-rc.1.

### Added

- The PC app stays open after one tray open: a reload, a bookmark of its address and an app restart keep working in that browser, with no cookie. **Settings → Sign out other browsers** ends the session of every other browser.

### Security

- The PC app now accepts requests only from programs of the same Windows account as Tapamori. A browser run as another Windows user, or a local proxy or antivirus web shield that relays traffic to `127.0.0.1`, is refused and sees the hint to open Tapamori from the tray.

## [0.27.1] - 2026-12-10

Final release: v0.27.1, the state of release candidate v0.27.1-rc.2 (rc.1 had only the status bar fix).

### Fixed

- Discord mute and deafen work again, as do hotkeys and push-to-talk keys meant for Discord. Since 0.26.0, hotkeys carried scancodes, and Discord ignores a shortcut that has one. Hotkeys are sent without scancodes again, as up to 0.25.3. The 30 ms hold stays.
- On iPadOS 26, a deck added to the Home Screen starts below the soft blur the system draws under the status bar, so the top edges of the keys are no longer blurred. Light mode, with its solid status bar, and Safari tabs are unchanged.

## [0.27.0] - 2026-12-10

Final release: v0.27.0, the state of release candidate v0.27.0-rc.1. It includes everything from 0.26.0.

### Added

- Three new designs, each with a dark and a light look: **Transit** (station signs, pages as stops on a route line), **Draft** (a technical drawing: line keys on a dot grid, on is hatched) and **Block** (flat blocks of color, large light type). Choose them under Design; `theme` takes `transit`, `draft` and `block`. Their typefaces (Overpass, Barlow Semi Condensed, Onest; SIL Open Font License) are served by the PC, so the iPad needs no internet.

## [0.26.0] - 2026-12-09

Release candidate: v0.26.0-rc.1.

### Added

- Hold keys: a `hotkey` with `hold = true` keeps its keys down while the finger stays on the key, for push-to-talk. The PC releases them 3 seconds after the iPad stops confirming the hold, and on deck change, unpair, a new pairing code and quit. The deck sends the hold every second and lets go when the finger leaves the key, the page is hidden or the connection drops; the editor has a "Hold while pressed" box for hotkeys.
- The deck sleeps while the PC is locked: it dims, ignores touches, keyboard and Switch Control (page tabs included), ends a press or slider drag in progress and no longer keeps the iPad screen awake, and wakes again when the PC is unlocked.

### Changed

- The background poller reads nothing and sleeps while no deck is connected, so the app is idle when the iPad is away.
- CI: every pull request and every push to main runs `cargo test --locked` and the JS tests; the release workflow runs the JS tests too.

### Fixed

- A deck saved in the editor reaches the iPad at once: the live message carries the deck revision and the deck reloads when it differs.
- Discord no longer treats a rate limit or server error on login as a wrong client ID or secret, answers a ping during the handshake, waits 3 s for replies, and keeps a rotated token it could not save to retry. The update check names the HTTP status GitHub answered instead of blaming the internet connection.
- Connect also lists the PC's `.local` address (plain HTTP only), which keeps working when the IP changes; the QR code and tray still use the IP.
- Hotkeys now carry scancodes and stay down for 30 ms, so games and remote-desktop windows that ignored them pick them up. Key presses run one at a time, so two hotkeys sent together cannot mix their modifiers, and quitting waits for a hotkey in progress to release its keys.
- OBS: while a stream reconnects, its key stays lit and the timer keeps counting, so a live stream is not ended by mistake.
- The web server handles at most 256 LAN connections at once (more wait up to 10 seconds for their turn, then are closed), keeps at most 16 open from one address (more are closed at once), and closes a connection that does not send its request headers within 10 seconds, including a keep-alive connection idle that long. Connections from this PC are exempt from both limits, so the editor stays reachable during a LAN flood.

## [0.25.3] - 2026-12-09

Final release: v0.25.3, the state of release candidate v0.25.3-rc.1 after the user's test on a real PC and iPad (mixer, closing apps, all three designs at several sizes).

### Changed

- Volume mixer: "No app is playing sound" shows only when there is no sound source at all. With only System sounds left, the list just shows that row.

## [0.25.2] - 2026-12-09

Release candidate: v0.25.2-rc.1.

### Fixed

- Volume mixer: when the last app closed, "No app is playing sound" took that app's place above System sounds, so the list looked like it had an empty row. The note now sits below the rows, and System sounds moves up.

## [0.25.1] - 2026-12-09

Release candidate: v0.25.1-rc.1.

### Fixed

- The Cover player's album art filled the whole card instead of its square.
- A deck left open while the PC updated Tapamori (for example the app on the iPad home screen) kept the old code, so new keys such as the volume mixer showed only their icon and name. The deck now reloads itself when the PC runs another version. A deck still open from 0.25.0 or earlier does not know this yet: reload it once by hand after this update (on the iPad, close the app and open it again).

## [0.25.0] - 2026-12-08

Release candidate: v0.25.0-rc.1.

### Added

- A volume mixer: the new `mixer` action (preset "Volume mixer" in Media) lists every app with an audio session, with its icon, name and a volume slider, like the Windows volume mixer. Windows is on top, System sounds last. The icon mutes the app, the buttons at the slider's ends step 5 %. It is full width and 3 rows by default and takes any size.
- The PC reads the apps about once per second, only while a deck shows a mixer. Every paired device sees their names and icons then; nothing reaches the log.

## [0.24.0] - 2026-12-08

Release candidate: v0.24.0-rc.1.

### Added

- Settings shows the certificate fingerprint (SHA-256) of the local certificate authority when HTTPS is on, and the setup page tells you to compare it with the one the iPad shows under More Details before you install the profile.
- While an update downloads, the tray tooltip says "downloading" and Windows shows a notification, so the wait after "Yes, install" is no longer silent.
- OBS keys follow renames: when you rename a scene, a source (input) or a filter in OBS, Tapamori changes the name in every button and macro step that uses it, also where a scene is nested in another scene as a source. Each change is noted in `tapamori.log`.

### Changed

- An OBS rename rewrites `tapamori.toml` through the editor's writer, so comments in a hand-written file are lost, as on any editor save. `tapamori.toml.bak` keeps the previous file.

### Fixed

- A `tapamori.toml` that does not parse no longer turns HTTPS off at startup; if the file says `https = true`, the deck stays on HTTPS and the Overview shows the parse error.
- The one-click update no longer leaves a moment without `tapamori.exe`: the old file gets a second name first and the new one then replaces it in one step, so a power loss mid-update cannot break autostart or shortcuts.
- The OBS record key shows the real elapsed time when a recording was paused or resumed before Tapamori connected, instead of a frozen 0:00, also when the pause and the resume both came before the status reply.
- The OBS scene key of the active scene stays lit when you rename that scene in OBS.
- A `tapamori.toml` that writes the key as `"https"` or `'https'` also keeps HTTPS on when it does not parse.
- The one-click update also works when `tapamori.exe` is read-only.

## [0.23.0] - 2026-12-08

Release candidate: v0.23.0-rc.1.

### Added

- Five app icons, Leaf, Flower, Gate, Tap and Seal, and an **App icon** choice in Settings, Deck (`icon` in `tapamori.toml`). It changes the tray icon, the iPad Home Screen icon, the browser tab icon and the editor mark. The EXE file icon stays Gate.

### Changed

- The new Gate icon is the default and replaces the key grid icon.

## [0.22.0] - 2026-12-08

Release candidate: v0.22.0-rc.1.

### Added

- Discord `discord_mute` and `discord_deafen` show and switch Discord's real state through Discord's local RPC, after a one-time **Connect Discord** in Settings (a `[discord]` section with `client_id` and `client_secret`, an application of your own at discord.com/developers). The keys are red while on and green while off. Without the connection, or while Discord is closed, they still press their hotkeys. The login is stored in `tapamori-discord.json`, and Tapamori only talks to a Discord program running under the same Windows account. The Overview shows the Discord status.
- OBS `obs_source`: show or hide a source in a scene (`target` is the source, `scene` the scene), lit while it is shown. A source inside a group is not found.
- OBS `obs_filter`: turn a filter of a source or scene on or off (`target` and `filter`), lit while it is on.
- OBS `obs_volume`: a volume slider for one audio source (`target`), on OBS's own log fader so it matches the mixer, with the dB value above the knob. It takes the size rules of `volume`, is not a macro step and takes no `repeat`.
- The OBS Record and Stream buttons show the elapsed time (`m:ss`, from one hour `h:mm:ss`) in place of their label while active. A paused recording shows its frozen time.
- While OBS is connected, the editor lists the sources of the chosen scene, every source and scene, and the filters of the chosen source.
- `audio_output`: a button that makes a named playback device the Windows default for all three roles (apps, media, calls), for example to switch between headphones and speakers. `target` is the device name; the button is lit while that device is the default. It is a macro step, the editor lists the active devices, and a missing device shows "No audio output named ...".
- Install and restart: when a newer release has `tapamori.exe` and `tapamori.exe.sha256`, the tray asks Yes (install), No (open the download page) or Cancel, and the app shows **Install and restart**. Tapamori downloads both files, checks the SHA-256 hash and the `MZ` header, swaps the EXE (the old one stays as `tapamori.exe.old` and is deleted by the new process) and restarts, opening the Overview with "Updated to <version>". On a failure nothing is changed; if the swap cannot be undone the message says to rename `tapamori.exe.old` back. It still contacts GitHub only on a click. Releases now upload `tapamori.exe.sha256`.
- Optional HTTPS: **Encrypted connection (HTTPS)** in Settings → Deck (`https = true`) serves the deck over TLS on the same port, with a certificate from a local certificate authority Tapamori makes once (`tapamori-ca.crt`, `tapamori-ca.key`; limited to private addresses, and `localhost`). It applies at save, without a restart. Plain HTTP from another device then shows a setup page that walks through installing and trusting the certificate and moves to `https://` with the pairing kept (the device key moved over is replaced on its first use over HTTPS, and the plain address keeps no copy); the deck and its API answer only over HTTPS, and a plain live connection still open is closed. If the certificate cannot be made at startup, the deck stays blocked for other devices and the Overview says "HTTPS could not start" until a save makes it. The PC's own app stays on `http://127.0.0.1`, the QR code keeps the `http://` address, and Overview and Connect list `https://` addresses. On the secure address Safari's Wake Lock keeps the iPad screen on.

## [0.21.0] - 2026-12-07

Release candidate: v0.21.0-rc.1.

### Added

- Edit several buttons at once in the editor's Buttons grid: Ctrl-click (or Shift-click) buttons, or drag a rectangle from a free cell, to select them. Drag one of them or press Alt+Arrow keys to move them all by the same offset (only when every button has a free cell to land in), drop them on a page in the list to move them there, and use Delete, Ctrl+C / Ctrl+V and Ctrl+D on all of them. Pasted and duplicated buttons keep their layout. Each of these is one undo step.

### Changed

- The iPad and Control Center designs are one design, **Default**: the iPad look, with each symbol drawn in the button's own color instead of on a colored square. It is the new default, so a `tapamori.toml` without `theme` (Matte until now) shows Default; add `theme = "matte"` to keep Matte. `theme = "ipad"` and `theme = "control"` still load, as Default. Matte and Neon stay. In light mode a color too pale for the white key is darkened just enough to stay readable, keeping its hue.

### Removed

- The button field `icon` (an emoji or short text) and its **Icon** field in the editor: symbols and images replaced it. An `icon` in `tapamori.toml` is still accepted but ignored, and saving in the editor drops it.

## [0.20.0] - 2026-12-07

Final release: v0.20.0, the state of release candidate v0.20.0-rc.1 after the user's test on a real PC and iPad.

### Changed

- Releases are published as the latest release instead of a pre-release. Check for updates now tells release candidates of the same version apart (`-rc.2` is newer than `-rc.1`, and `0.20.0` is newer than `0.20.0-rc.1`).

- `mute`, `mic_mute` and `discord_sound` are filled red while muted and green while the sound or microphone is on, in every design. Without a known state they stay neutral.
- `play_pause` reads Pause with the pause symbol while something plays, and Play with the play symbol otherwise.
- `discord_sound` mutes all of Discord's audio sessions, like the Discord mute in the Windows volume mixer, instead of only the one Windows reports as active. It reads as muted once every session is.

## [0.19.0] - 2026-12-07

Pre-release: v0.19.0-rc.1.

### Changed

- A player takes any size, down to 1x1. On the deck a player too small for its content at full size scales as a whole to fit its card, instead of making the rows taller. The Size menu lists 1x1 to 4x4 for players.
- The app in a window 900 to 1279 px wide shows the sidebar as icons and narrows the pages and form columns, so the button preview keeps room for 6 columns.

## [0.18.0] - 2026-12-07

Pre-release: v0.18.0-rc.1.

### Changed

- The Compact player can be as small as 3x2 (before: 4x2).
- Buttons offers Design and Mode above the buttons, as Settings does.
- The editor's keyboard shortcuts moved from a paragraph under the form into a Keyboard shortcuts window, grouped and with the keys on the right; **?** opens it.
- The Cover player can be as small as 3x2 or 2x3 (before: 4x4). The editor's Size menu lists both, and the resize handle skips 2x2. On the deck a small Cover puts the cover above the title when the card is tall enough, else beside it, so its rows do not grow tall. On a page of 2 columns the Cover is at least 2x3 (1 column: 1x3). A Cover narrower than the page that is too short for five controls beside the cover takes three there rather than growing the rows. A player too narrow for three controls in a row (a 2x3 Cover or 3x2 Compact on a phone) puts play above previous and next and keeps the volume bar without its step buttons.

## [0.17.0] - 2026-12-06

Pre-release: v0.17.0-rc.1.

### Added

- The editor records shortcuts: click Record next to Keys (also in macro steps) and press the keys. Typing them still works.
- Click an empty cell in the editor's grid to add a button there; the action menu opens for it.
- Undo and redo in the editor with Ctrl+Z and Ctrl+Y (or Ctrl+Shift+Z), back to the last load or Discard.
- Copy a button with Ctrl+C and paste it on any page with Ctrl+V; Ctrl+D duplicates it.
- Pages in the editor's list can be dragged to a new place. Up and Down stay for the keyboard.

### Changed

- The browser's Back and Forward buttons move between the app's sections instead of leaving the app.

## [0.16.0] - 2026-12-06

Pre-release: v0.16.0-rc.1.

### Changed

- The example `tapamori.toml` written at first start uses line symbols instead of emoji, and its labels are in sentence case ("Show desktop", "Volume up"). An existing `tapamori.toml` is not changed. The README examples use symbols too.
- Control Center sits on a still graphite field instead of the lila, petrol and berry one, in dark and light.
- Neon has no glow any more: the lit edge, the shown page and the play button are crisp lines in the accent.
- Group headings in the action menu are in sentence case, and the heaviest text weight is 600 (key labels, live tiles, the player title, the pairing title).

## [0.15.0] - 2026-12-06

Pre-release: v0.15.0-rc.1.

### Added

- The Tapamori app: the editor page becomes one home for the PC side, with a sidebar of Overview, Buttons, Connect, Devices and Settings. Overview shows the deck address, devices, OBS, a configuration error and the version with **Check for updates**. Settings holds Design, Mode, default columns, port, Integrations, and Start with Windows, Open log and Edit tapamori.toml. One draft covers every section, and Save is visible in each.
- **Open Tapamori** at the top of the tray menu.
- An action menu over the page replaces the Action dropdown: search, groups of tiles, arrow keys and Enter, Esc to cancel.

### Changed

- The button form starts with the action and its fields, then Label, Symbol, Icon, Image and Color, then Size.
- A left click on the tray icon opens the app's Overview. **Show address / QR code** and **New pairing code…** open its Connect section, and **Edit buttons** opens Buttons.

### Removed

- The separate connect page (`/connect`). Its content is the app's Connect section.

## [0.14.0] - 2026-12-06

Pre-release: v0.14.0-rc.1.

### Changed

- The volume slider and the players' volume bars have a quieter and a louder button at their ends (5 % per tap, repeating while held), a pill-shaped knob and the percentage above it. The volume slider no longer shows its icon and label; the label stays its accessible name.
- The Compact player has shuffle and repeat too.

## [0.13.0] - 2026-12-06

Pre-release: v0.13.0-rc.1.

### Added

- Free layout: a button can sit on any cell of its page, with empty cells in between, and span several cells. New button fields `row`, `col` and `size` (`"2x2"`, `"full"`, `"fullx2"`). A file without them looks as before. See Layout in the README.
- Editor: drag a button onto any cell, or move it with Alt+Arrow keys; resize it with the Size menu or the handle at its corner. Moving or resizing pins every button on that page. Alt+PageUp / Alt+PageDown move a button to another page, and **Earlier** / **Later** change its place in the file.
- `mic_mute` mutes the PC's default microphones (for apps and for calls) for every app and lights up while muted. It is in the editor's Media presets as Mute microphone and works as a macro step.
- The Cover player has a volume bar.

### Changed

- `discord_mute` and `discord_deafen` without `keys` now press `Ctrl+Shift+F13` and `Ctrl+Shift+F14` instead of `Ctrl+Shift+M` and `Ctrl+Shift+D`. Record them once in Discord (`User Settings -> Keybinds`, Toggle Mute and Toggle Deafen) by pressing the buttons on the iPad; then they work while any window has focus. Before, `Ctrl+Shift+M` only worked with Discord in front. Buttons with their own `keys` keep them.
- The player's volume bar sets the volume of the playing app (for example Spotify) in the Windows volume mixer, no longer the Windows volume. The `volume` slider still sets the Windows volume.
- Alt+Up / Alt+Down in the editor now move a button one cell instead of to another page.

## [0.12.0] - 2026-12-06

Pre-release: v0.12.0-rc.1.

### Removed

- AdGuard Home support. An old `[adguard]` section is ignored and dropped the next time the editor saves. A button with `action = "adguard_protection"` is now a load error with its line number.

### Added

- Dark and light looks for all four designs. The new `mode` setting (`system`, `dark` or `light`, in the editor's **Mode** menu) defaults to System, where each device follows its own setting.
- OBS: `obs_replay`, `obs_replay_save`, `obs_virtualcam`, `obs_studio`, `obs_transition`, `obs_record_pause` and `obs_screenshot`, also as macro steps. The deck lights them from OBS's live state.
- OBS: **Set up OBS** in the editor's Integrations panel turns on OBS's WebSocket server with a password and fills in `[obs]`. It changes OBS's settings only on that click.
- OBS: the editor lists OBS's scenes and audio sources for `obs_scene` and `obs_mute` while OBS is connected.
- Discord: `discord_mute` and `discord_deafen` press Discord's Toggle Mute and Toggle Deafen shortcuts (`keys` can override them). `discord_sound` mutes Discord's voice audio on the PC, on any output device, and lights up while muted. All three also work as macro steps and do not take `repeat`.

### Changed

- Every slider (volume, the player's volume and progress bars) is now a thin line with a larger round knob. The touch area is unchanged.
- A Cover player alone on a landscape page uses larger text and controls.

## [0.11.0] - 2026-12-05

Pre-release: v0.11.0-rc.1.

### Added

- The `player` action: a full-width media player for Spotify or any app Windows knows as a media session. It shows title, artist, position and, in the Cover layout, the cover, and controls play/pause, back, forward, seeking, shuffle and repeat. Choose `layout = "compact"` (default, with a Windows volume bar) or `layout = "cover"`. No login or internet needed.
- The editor offers **Player (compact)** and **Player (cover)** in the Media group and a **Layout** menu for players.

### Changed

- `now_playing` now uses the same session as the player: a playing Spotify first, then any playing app, then a paused Spotify, then Windows' current session. Before, it always took Windows' current session. Tapping it now plays or pauses that session; with no session it still sends the media key.

## [0.10.0] - 2026-12-04

Pre-release: v0.10.0-rc.1.

### Added

- Four designs for the deck and editor: Matte (default), Neon, iPad and Control Center. Choose one in the editor's **Design** menu or set `theme` in `tapamori.toml`. The deck follows the change within about 5 seconds without a reload.
- Buttons can use the `symbol` field. The editor's **Symbol** dialog offers 52 Iconoir icons.
- The editor's **Action** menu offers presets for opening Windows apps, sending keyboard shortcuts, controlling media and locking the PC.

### Changed

- Clearer contrast and focus rings across the deck and editor. The iPad design picks light or dark ink for its colored icon squares based on contrast.

## [0.9.0] - 2026-12-04

Pre-release: v0.9.0-rc.1.

No new features: this version polishes, hardens and documents what is there. Every `tapamori.toml` and `tapamori-state.json` from 0.1 to 0.8 loads unchanged.

### Added

- `CHANGELOG.md`. The README is rebuilt in one order, with a table of all actions, and a test checks that every TOML example in it loads.

### Changed

- `tapamori.log` no longer stops at 1 MB. It moves to `tapamori.log.old`, replacing an older one, and a new log starts.
- Deck: a running macro key shows a steady dashed edge instead of a pulse, and screen readers hear it as busy. The offline dot no longer pulses or fades in.
- Deck: images fill the key down to the label, so wide pictures span the key.
- Deck: toasts and the config error bar use the deck's own colors, animations last at most 180 ms, and "Reduce motion" turns all of them off. Labels on phones are larger, and the pairing code placeholder is easier to read.
- Editor: every control is at least 44 px tall, and fields show a clear focus ring. In a narrow window or at 200 % zoom the three columns stack, so nothing is cut off. On wide screens a macro step's action and its buttons share one row.
- Editor: error messages read "(HTTP n)" like the deck, and the Integrations hint names AdGuard Home.

### Fixed

- Too large uploads and configurations get a JSON error that the editor shows: `Use an image of at most 1 MB` or `The configuration can be at most 1 MB`.
- A saved deck that gives the program in front its own page switches the iPad to it at once, not on the next live change.
- An AdGuard Home that refuses connections shows as not reachable instead of timing out.
- Deck: a key's green or red flash shows even when the deck redraws meanwhile, and the screen no longer stays awake after the deck is hidden.
- Editor: the "Restart Tapamori" hint stays until you reload, a check message goes away as soon as you fix it, the first save shows its notice once, Devices errors appear inside the dialog, and the Integrations dialog closes when a check points to a button.
- Connect page: a broken reply shows the tray hint instead of a blank page.

### Security

- The connect page needs the tray's secret, like the editor. Opening `/connect` by hand shows "Open this page from the Tapamori tray menu.", so another program or Windows user on the PC cannot read the pairing code from it.
- Request bodies are capped: 4 KB for pairing and presses, 1 MB for the configuration.
- Each device keeps at most 4 live connections. A fifth closes the oldest with code 4002 ("Too many connections"), and that one does not reconnect by itself.
- Device keys and the pairing code are compared in constant time. The editor API answers unknown methods with 404.
- A wrongly typed `args` is reported as "`args` must be a string" instead of quoting the value.
- Media titles lose bidirectional control characters, and the update check opens only real GitHub release pages.
- Tapamori's data files (`tapamori.toml` and its backups, `tapamori-state.json`, `tapamori.log` and `tapamori.log.old`) are limited to your account, SYSTEM and Administrators, when written and at each start, so other Windows users on the PC cannot read them. Images are not restricted.
- Live connections from another web page get 403. Live connections that have not proven their pairing are capped at 4 per address and 64 in total (503 above that), and a pairing request that arrives too slowly gets 408.
- The pairing lockout works per device address: 5 wrong codes lock that address for 60 s, doubling up to 1 hour, so a device that keeps guessing only lengthens its own lock. Wrong codes from several addresses add up, at most 5 per address. At 10, pairing pauses for everyone for 60 s, doubling up to 1 hour with each further pause, and Tapamori picks a new pairing code by itself. The count starts again after each pause. Paired devices stay paired. To see the new code, open the connect page again from the tray (**Show address / QR code**); reloading a page that is already open only shows the hint. One device alone can no longer lock you out.
- The deck page cannot be shown inside another site's frame.
- Deck and editor revisions are keyed per run, so they reveal nothing about the configuration. After a restart, an open deck redraws once.
- A running macro stops before its next action once its device is unpaired.
- Upgrading: if other Windows users could read your Tapamori folder before 0.9, choose **New pairing code…** once after updating. This replaces device keys someone could have read; then pair your iPad again.
- The README has a Security section: a trusted network only, AdGuard Home credentials only on the same PC, and a folder that only you can write.

## [0.8.0] - 2026-12-04

Pre-release: v0.8.0-rc.1.

### Added

- **Devices** in the editor: list every paired device with its name, pairing date and online or last-seen time; rename a device, or unpair one. Unpairing closes its live connection at once.
- New devices are named after their kind, for example "iPad", "iPhone" or "iPad (Home Screen)".
- Home Screen support: a web app manifest and icons, so Tapamori opens full screen.
- The deck tries to keep the iPad screen on while it is visible.
- **Check for updates…** in the tray menu. It asks GitHub only when you click and never downloads anything.

### Changed

- The **Start with Windows** checkmark follows the switch under Windows Settings → Apps → Startup, and clicking it turns that switch back on.
- Devices paired before 0.8 are called "Device". The state file loads unchanged.

### Fixed

- The Devices list keeps a rename in progress when it refreshes, and shows unpair errors.
- When the browser cannot open, the tray shows the update page's address.

### Security

- The update check is one HTTPS request to `api.github.com`, follows no redirects and opens only GitHub release pages.

## [0.7.0] - 2026-12-03

Pre-release: v0.7.0-rc.1.

### Added

- `now_playing` key: shows the title and artist of the current media session. Tapping it plays or pauses.
- `stat` tiles: CPU, RAM or the clock.
- Both in the editor.

### Fixed

- Media titles are read on their own thread, so a hung media app cannot stall volume or live updates. A request that stalls is cancelled after 3 s, and the tile clears.
- Tile readouts scale to the key, so "100 %" and "11:59 AM" are never cut off.

### Security

- Titles, CPU and RAM are read only while a deck shows such a tile. Titles never appear in the log or the deck data.

## [0.6.0] - 2026-12-03

Pre-release: v0.6.0-rc.1.

### Added

- `text` action: types a fixed text with Unicode input, independent of the keyboard layout.
- `url` action: opens an `http://` or `https://` link in the default browser.
- `multi` action: a macro of up to 20 steps with waits. One macro runs at a time, within 20 s, and the first failing step stops it.
- The editor edits texts, links and macro steps.
- A running macro key is marked, and macro keys ignore taps meanwhile.

### Fixed

- A running macro stops when `[obs]` or `[adguard]` change.
- `url` links need a host name, in the TOML and in the editor.

### Security

- Texts, links and macro steps never reach the iPad, error messages or the log. The `launch` error no longer names its target.
- OBS failures reply "OBS rejected the request" instead of passing on OBS's own text.

## [0.5.0] - 2026-12-03

Pre-release: v0.5.0-rc.1.

### Added

- `[obs]` integration for OBS 28 or newer: `obs_scene`, `obs_record`, `obs_stream` and `obs_mute`.
- `[adguard]` integration for AdGuard Home: `adguard_protection`.
- These keys light up for the active scene, recording, streaming, mute and protection, and show an offline dot when OBS or AdGuard cannot be reached.
- **Integrations** in the editor. Changes apply without a restart.

### Fixed

- A paused recording keeps the record key lit, and mute lights follow OBS sources being removed, renamed or created.
- An AdGuard toggle is never sent after the press has given up.

### Security

- Passwords are write-only in the editor.
- OBS errors are redacted before the log and the reply, and integration config errors never quote values.
- Integration addresses with a login are rejected, and AdGuard addresses reject a query or `#`.

## [0.4.0] - 2026-12-03

Pre-release: v0.4.0-rc.1.

### Added

- Button editor in the PC's browser (tray menu: **Edit buttons**): pages, a live preview, a form, drag and drop and keyboard shortcuts.
- Images on keys: upload PNG, JPEG or WebP up to 1 MB into `images\`, or place files there by hand.
- Saving keeps the previous file as `tapamori.toml.bak` (or `.bak.new`) and refuses to overwrite a hand edit made meanwhile.

### Changed

- Saving in the editor rewrites `tapamori.toml` without its comments.

### Fixed

- A failed image keeps the icon and is retried after 5 s, doubling up to 5 minutes.
- The editor keeps unsaved edits and assigns an upload to the button it was meant for.

### Security

- The editor works only on the PC: a loopback connection, the right `Host` and a secret in the tray link. The secret is never logged.
- Image names are cleaned, file types are checked by content, and files stay inside `images\`.

## [0.3.0] - 2026-12-03

Pre-release: v0.3.0-rc.1.

### Added

- Pages: `[[page]]` with a name, its own `columns` and its buttons, up to 20. A tab bar and sideways swipes flip pages.
- `page` action: jump to a page by name.
- Profiles: a page's `apps` switch the iPad to it when one of those programs comes to the front, and back when it goes.
- The iPad remembers its page across reloads.

### Changed

- A deck without `[[page]]` is one page called Main. An existing `tapamori.toml` is never changed: add pages and new buttons, such as the volume slider from 0.2, yourself. The example file Tapamori writes when it starts without a `tapamori.toml` shows how.

### Fixed

- A swipe never fires a repeating key, and recovers from a lost touch.

### Security

- Only the name of the matching page goes to the iPad, never program or window names.

## [0.2.0] - 2026-12-03

Pre-release: v0.2.0-rc.1.

### Added

- Tray icon and menu instead of the console window. The connect page with the addresses, QR code and pairing code opens in the PC's browser.
- **Start with Windows** in the tray menu: a per-user entry that needs no administrator rights.
- Live key states over a live connection: mute and play/pause light up, and the volume keys show the level.
- `volume` action: a full-width volume slider.
- `tapamori.log` next to the EXE replaces the console output.

### Changed

- If you used a `shell:startup` shortcut with 0.1, delete it, or Tapamori starts twice. Tapamori reminds you and opens the Startup folder when you turn **Start with Windows** on.

### Fixed

- The tray icon comes back after Explorer restarts, also when Tapamori runs as administrator.
- The slider drops changes queued while the PC was offline.

### Security

- The connect page answers only the PC itself.
- The live connection limits message size before the device is checked.

## [0.1.0] - 2026-12-03

Includes v0.1.0-rc.1.

### Added

- One portable EXE that serves a touch deck for Safari on the iPad.
- Pairing with a fixed 6-digit code, shown with the LAN addresses and a QR code in a console window. Devices stay paired across restarts.
- Buttons in `tapamori.toml`: `launch`, `hotkey`, the media keys and `lock`, with a label, an icon and a color.
- Holding a key repeats it; on by default for the volume keys.
- The deck reloads `tapamori.toml` without a restart. A mistake shows an error bar with the line number, and the last valid deck stays active.
- "PC offline – reconnecting…" while the PC is away, and an automatic reconnect.

### Fixed

- Taps are sent in order and dropped after an outage, a timeout or a redraw, and a held key stops when its press times out.

### Security

- After 5 wrong codes, pairing locks for 60 s, doubling up to 1 hour. Codes and device keys come from the system's random generator.
- A press is checked against its device key before its body is read.

[Unreleased]: https://github.com/kaelus707/tapamori/compare/v0.28.0...HEAD
[0.28.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.28.0
[0.27.1]: https://github.com/kaelus707/tapamori/releases/tag/v0.27.1
[0.27.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.27.0
[0.26.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.26.0-rc.1
[0.25.3]: https://github.com/kaelus707/tapamori/releases/tag/v0.25.3
[0.25.2]: https://github.com/kaelus707/tapamori/releases/tag/v0.25.2-rc.1
[0.25.1]: https://github.com/kaelus707/tapamori/releases/tag/v0.25.1-rc.1
[0.25.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.25.0-rc.1
[0.24.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.24.0-rc.1
[0.23.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.23.0-rc.1
[0.22.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.22.0-rc.1
[0.21.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.21.0-rc.1
[0.20.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.20.0
[0.19.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.19.0-rc.1
[0.18.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.18.0-rc.1
[0.17.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.17.0-rc.1
[0.16.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.16.0-rc.1
[0.15.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.15.0-rc.1
[0.14.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.14.0-rc.1
[0.13.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.13.0-rc.1
[0.12.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.12.0-rc.1
[0.11.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.11.0-rc.1
[0.10.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.10.0-rc.1
[0.9.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.9.0-rc.1
[0.8.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.8.0-rc.1
[0.7.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.7.0-rc.1
[0.6.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.6.0-rc.1
[0.5.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.5.0-rc.1
[0.4.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.4.0-rc.1
[0.3.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.3.0-rc.1
[0.2.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.2.0-rc.1
[0.1.0]: https://github.com/kaelus707/tapamori/releases/tag/v0.1.0
