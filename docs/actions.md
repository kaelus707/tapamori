# Actions

[← README](../README.md)

The `action` of a button decides what it does. In the app you pick it from the [action menu](editor.md#the-action-menu); in `tapamori.toml` you write it as `action = "..."` (see [Configuration file](configuration.md)).

- [All actions](#all-actions)
- [Text, links and macros](#text-links-and-macros)
- [Key names](#key-names)
- [Live tiles](#live-tiles)
- [Media player](#media-player)
- [Volume mixer](#volume-mixer)

## All actions

The last column says whether the action takes `repeat` (repeat while held).

| Action | What it does | Fields | `repeat` |
|---|---|---|---|
| `launch` | Open a program, file, folder or URL. | `target` (required), `args` (command-line arguments, optional) | yes |
| `hotkey` | Press a key combination. See [Key names](#key-names). | `keys` (required), `hold` (optional, see [Hold keys](#hold-keys)) | yes, unless `hold` is on |
| `text` | Type a fixed text into the focused window. | `text` (required) | no |
| `url` | Open a link in the default browser. | `target` (required) | no |
| `multi` | Run a list of steps in order (a macro). | `steps` (required) | no |
| `volume_up`, `volume_down` | Media keys. They show the current volume. | | yes, on by default |
| `mute`, `play_pause` | Media keys. `mute` is red while the PC is muted and green while its sound is on. `play_pause` lights up while playing and then reads Pause with the pause symbol, else Play. | | yes |
| `next`, `previous` | Media keys. | | yes |
| `volume` | A slider (full width by default) that sets the system volume directly, with a quieter and a louder button at its ends (5 % per tap, repeating while held) and the percentage above the knob. Its `label` is read by screen readers; `symbol` and `image` are not shown. | | no |
| `lock` | Lock the PC. | | yes |
| `page` | Switch to another page. | `target` (page name, required) | no |
| `audio_output` | Make a playback device the Windows default for apps, media and calls. `target` is the device's name as Windows shows it (exact, upper and lower case do not matter). Lit while it is the default. A missing device shows "No audio output named ...". Works as a macro step; the app lists the active devices. | `target` (required) | no |
| `obs_*` | OBS Studio: scenes, recording, streaming, sources, filters and more. See [OBS actions](integrations.md#obs-actions). | | no |
| `discord_mute`, `discord_deafen`, `discord_sound`, `mic_mute` | Discord and the microphone. See [Discord](integrations.md#discord). | | no |
| `now_playing` | Show the current media title. See [Live tiles](#live-tiles). | | no |
| `player` | A media player (full width by default) for Spotify or any player on the PC. See [Media player](#media-player). | `layout` (`compact` or `cover`, optional) | no |
| `mixer` | A volume mixer: one slider per app that plays sound, plus Windows (full width by default). See [Volume mixer](#volume-mixer). | | no |
| `stat` | Show CPU, RAM or the clock. See [Live tiles](#live-tiles). | `stat` (`cpu`, `ram` or `clock`, required) | no |

## Text, links and macros

The OBS steps in this macro need an `[obs]` section; see [OBS and Discord](integrations.md#setting-up-obs). This example is a complete file: if your `tapamori.toml` already has `[obs]`, keep yours (with its password) and copy only the buttons.

```toml
[obs]
url = "ws://127.0.0.1:4455"
password = "..."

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

On a deck with pages, put the buttons under a `[[page]]` and write `[[page.button]]` and `[[page.button.steps]]` instead; a file cannot mix top-level `[[button]]` with `[[page]]` (see [Pages and profiles](configuration.md#pages-and-profiles)).

**`text`**
- 1 to 500 characters. Only tab and line break are allowed as control characters. A line break is typed as Enter, a tab as Tab.
- Tapamori types it with Unicode input, so it does not depend on the keyboard layout. Umlauts and emoji work.

**`url`**
- Only `http://` and `https://` links with a host, at most 2048 characters, no spaces.

**`multi`**
- 1 to 20 steps. A step is either `{ wait = <ms> }` or an action with the fields it has on a button.
- `wait` is 1 to 10000 ms, and all waits together are at most 10000 ms.
- Allowed step actions: `launch`, `hotkey`, `text`, `url`, the media and volume keys (`volume_up`, `volume_down`, `mute`, `play_pause`, `next`, `previous`), `lock`, the OBS actions except `obs_volume`, the Discord actions, `mic_mute` and `audio_output`. `lock` may only be the last step.
- Not allowed as steps: `multi`, `page`, `volume`, `obs_volume`, `now_playing`, `player`, `mixer` and `stat`. Steps take no `repeat`, `hold`, `label`, `symbol`, `image` or `color`. A `volume_up` step fires once.
- Steps can be written as `[[button.steps]]` tables or inline: `steps = [ { action = "mute" }, { wait = 200 } ]`. Both mean the same.
- The first failing step ends the macro. The iPad shows `Step 3 of 5 failed: ...` and the later steps do not run.

Good to know:
- Text, like hotkeys, does not reach windows that run as administrator.
- Hotkeys are held for 30 ms, so games and remote-desktop windows that miss very short presses accept them. They carry no scancodes: Discord ignores a shortcut that has one.
- Some games and remote-desktop windows ignore Unicode input, so typed text may not arrive there.
- Only one macro runs at a time. A second press, from any device, is rejected with "A macro is still running". On the iPad, while a macro press is still waiting or running, every macro key ignores taps, and the pressed key shows a dashed edge. If `[obs]` changes while a macro runs, its next OBS step stops it with "The configuration changed; the macro stopped".
- A macro has 20 seconds in total. Each step runs within the time that is left. A step still running at 20 seconds is cut off, and the macro ends with "The macro took too long" and frees the lock. A blocking step, such as a slow program launch, may still finish in the background afterwards.
- Closing or reloading the iPad page does not stop a running macro.

## Key names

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

In the app, click **Record** next to Keys and press the shortcut to fill it in; Esc cancels. Shortcuts with the Windows key, and a few the browser keeps for itself (like Ctrl+W), cannot be recorded: type those.

### Hold keys

A `hotkey` with `hold = true` presses its keys when the finger touches the key and releases them when it lifts, for push-to-talk:

```toml
[[button]]
label = "Talk"
action = "hotkey"
keys = "f13"
hold = true
```

- While the finger stays on the key, the iPad tells the PC every second that it is still held. If the PC hears nothing for 3 seconds (Wi-Fi dropped, the tab closed, the iPad slept), it releases the keys.
- The keys are also released when the deck changes, when a device is unpaired or a new pairing code is made, and when Tapamori quits.
- `hold` is only for `hotkey`. It cannot be combined with `repeat = true` and is not allowed in macro steps.
- Set the same keys as the push-to-talk shortcut in the other app, for example Discord's Voice & Video settings. An unused key such as `f13` avoids typing into the focused window.

## Live tiles

`now_playing` shows the title and artist of the media session the player uses (see [Media player](#media-player)). Tapping it plays or pauses that session; with no session it sends the play/pause media key. No album art is shown.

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
```

Use `play_pause` in a macro; live tiles are not allowed as steps. The PC reads media titles on a separate background thread about once per second, so a media app that hangs cannot freeze volume or live updates. Titles and stats are read only while a deck shows such a tile or a player.

## Media player

`player` shows what plays on the PC and controls it from the iPad: Spotify, or any other app that Windows knows as a media session (browsers, Windows Media Player, and others). It needs no login, no Spotify account settings and no internet.

There are two layouts:

- **Compact** (the default): title, artist, a progress bar with times, shuffle / back / play / forward / repeat and a volume bar. Two key rows tall by default.
- **Cover**: a large cover, title, artist, album where there is room, a progress bar with times, shuffle / back / play / forward / repeat, and a volume bar. Four key rows tall by default. The cover sits on the left in landscape and on top in portrait.

The player spans the full width of the page unless its `size` says otherwise (any size; see [Layout](configuration.md#layout)). When the card is too small for the player at full size, the whole player scales down to fit it. A Cover puts the cover above the title when the card is tall, else beside it. Drag the progress bar to seek. Repeat cycles off, list, track. Controls the app does not allow are dimmed. With nothing playing, the player shows "Nothing playing", and play, back and forward send the media keys, so play starts the last player.

```toml
[[page]]
name = "Music"

[[page.button]]
label = "Music"
action = "player"
layout = "cover"
```

- `layout` is `compact` or `cover`. Leave it out for Compact; the app does not write `layout = "compact"`.
- `label` is the player's accessible name, and `color` tints its bars and play button. `image`, `repeat` and `steps` are not allowed on a player.
- The volume bar sets the volume of the playing app in the Windows volume mixer, for example Spotify's, not the Windows volume (the `volume` slider does that). The buttons at its ends step it by 5 % per tap and repeat while held. While the app plays no audio Windows can find, the bar and its buttons are dimmed. A drag stays with the app it started on: if another app takes over the player meanwhile, the drag stops and that app's volume stays as it was.
- Likes, the queue, lyrics, devices and playlists are not available: Windows does not provide them.
- If several apps have a media session, the player uses a playing Spotify first, then any playing app (Windows' current one first), then a paused Spotify, then Windows' current session. `now_playing` uses the same choice.
- The cover is sent only to paired devices, only as JPEG or PNG up to 2 MB.

## Volume mixer

`mixer` sets the volume of each app on the PC from the iPad, like the Windows volume mixer. Every app with an audio session gets its own row and slider.

From top to bottom:

- **Windows**: the volume of the default output device. It is the same value as the `volume` slider.
- **Apps**, sorted by name. An app that closes disappears from the list.
- **System sounds**, last, when Windows has a session for it.

Each row has the app's icon, its name and a slider. The icon is the mute button. The buttons at the ends of the slider step the volume by 5 % per tap and repeat while held. Volume and mute are independent: a muted row is dimmed, and you can still move its slider.

The apps are read about once per second, and only while a deck shows a mixer. A mixer takes the full width and 3 rows by default; any size is allowed (see [Layout](configuration.md#layout)). When the card is too small, the whole mixer scales down to fit it. When there are more rows than fit, the list scrolls and the Windows row stays on top. Only when Windows lists no sound source at all, not even System sounds, the card shows "No app is playing sound".

```toml
[[page]]
name = "Sound"

[[page.button]]
label = "Volume mixer"
action = "mixer"
color = "#8ab4ff"
```

- `label` is the mixer's accessible name, and `color` tints its bars.
- `image`, `repeat`, `layout` and `steps` are not allowed on a mixer, and it cannot be a macro step.
- At most 32 apps are shown. Apps whose program Windows cannot name are left out.
- Changing the output device of an app is not available.
