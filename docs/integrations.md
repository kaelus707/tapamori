# OBS and Discord

[← README](../README.md)

Both integrations are optional and set up in the app's **Settings → Integrations**. Changes there apply without restarting Tapamori. Stored passwords and secrets are never shown again: the field stays empty, and leaving it empty keeps the old value.

- [OBS Studio](#obs-studio)
  - [Setting up OBS](#setting-up-obs)
  - [OBS actions](#obs-actions)
  - [How OBS buttons behave](#how-obs-buttons-behave)
- [Discord](#discord)
  - [Connect Discord](#connect-discord)
  - [Without the connection](#without-the-connection)
  - [Discord sound and microphone](#discord-sound-and-microphone)

## OBS Studio

### Setting up OBS

You need OBS 28 or newer. Start OBS once, then open the app's Settings and choose **Set up OBS** under Integrations. Tapamori turns on OBS's WebSocket server with a password if needed and fills in `[obs]` for you. It changes OBS's settings only when you choose that button. If the server had to be turned on, restart OBS once. If OBS's server already runs without a password, Tapamori leaves OBS as it is and asks you to turn on authentication in OBS.

**Set up OBS** sets up OBS on this PC. It replaces an `[obs]` address that points to another PC, after asking. If you change OBS's password later, choose **Set up OBS** again.

To set it up by hand instead: in OBS open `Tools -> WebSocket Server Settings`, tick `Enable WebSocket server`, then use `Show Connect Info` and copy the password into `[obs] password`. Port 4455 is the default. Leave `password` out if OBS has no authentication.

```toml
[obs]
url = "ws://127.0.0.1:4455"
password = "..."
```

Without an `[obs]` section the OBS integration does not run.

### OBS actions

| Action | What it does | Fields |
|---|---|---|
| `obs_scene` | Switch OBS to a scene. | `target` (scene name, required) |
| `obs_record`, `obs_stream` | Toggle recording or streaming. While active, the button shows the elapsed time (`m:ss`, from one hour `h:mm:ss`) in place of its label; a paused recording shows its frozen time. | |
| `obs_mute` | Mute or unmute an audio source. | `target` (source name, required) |
| `obs_volume` | A slider (full width by default, at least 2x1, one row high) for the volume of one audio source. It follows OBS's own fader, so it matches the mixer: the value above the knob reads like OBS (`-8.4 dB`, `-inf dB` at the bottom), the top is 0 dB, and the buttons at the ends step 5 points. Dimmed while OBS is not connected. Not a macro step. | `target` (audio source name, required) |
| `obs_source` | Show or hide a source in a scene. Lit while it is shown. A source inside a group is not found. | `target` (source name) and `scene` (scene name), both required |
| `obs_filter` | Turn a filter of a source or scene on or off. Lit while it is on. | `target` (source or scene name) and `filter` (filter name), both required |
| `obs_record_pause` | Pause or resume the recording. Fails while OBS is not recording. | |
| `obs_replay` | Start or stop the replay buffer. | |
| `obs_replay_save` | Save the replay buffer. Fails while the buffer is off. | |
| `obs_virtualcam` | Start or stop the virtual camera. | |
| `obs_studio` | Turn studio mode on or off. | |
| `obs_transition` | In studio mode, move the preview to program. Fails outside studio mode. | |
| `obs_screenshot` | Save a PNG of the program scene in OBS's recording folder, named `Tapamori yyyy-mm-dd hh-mm-ss.png`. | |

Keys follow renames of scenes, sources and filters in OBS while Tapamori is connected. This rewrites `tapamori.toml`: comments are lost, and `tapamori.toml.bak` keeps the previous file.

This example is a complete file. In your own `tapamori.toml`, keep the `[obs]` section that **Set up OBS** wrote (with its password). Copy the `[[page.button]]` entries under one of your pages, or add the whole `[[page]]` with a name no other page has. On a deck without pages, write them as `[[button]]` instead (see [Pages and profiles](configuration.md#pages-and-profiles)).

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

While OBS is connected, the app offers its scenes, audio sources, the sources of a scene and the filters of a source as lists for these fields. You can still type any name.

### How OBS buttons behave

Buttons light up for the active scene and while recording, streaming, paused, the replay buffer, the virtual camera, studio mode, a mute, a shown source or an enabled filter is on. When OBS cannot be reached, its buttons are dimmed with a small offline dot. They stay pressable, and a press then shows the usual error feedback. When OBS refuses a request, the iPad shows "OBS rejected the request"; OBS's own explanation goes only to the log.

OBS behaviours to know:

- In OBS's simple output mode with the recording quality "Same as stream", OBS cannot pause a recording: **Pause recording** is accepted but nothing pauses. Choose another recording quality in `Settings -> Output`.
- When a scene has no sources, OBS asks on the PC before it starts the replay buffer or a stream, and the button seems to do nothing until you answer there.
- The replay buffer must be turned on in `Settings -> Output`, and the virtual camera needs OBS's installer version.
- In studio mode, a scene button still switches the program scene directly. Use **Transition** to move the preview to program.

## Discord

| Action | What it does | Fields |
|---|---|---|
| `discord_mute`, `discord_deafen` | Toggle Discord's mute or deafen. With [Connect Discord](#connect-discord) the button shows the real state, otherwise it presses a shortcut (see [Without the connection](#without-the-connection)). | `keys` (optional, default `ctrl+shift+f13` / `ctrl+shift+f14`) |
| `discord_sound` | Mute or unmute all of Discord's audio on the PC. Red while muted, green while on. | |
| `mic_mute` | Mute or unmute the PC's microphones for every app. Red while muted, green while on. | |

### Connect Discord

With this one-time setup, **Mute** and **Deafen** show and switch Discord's real state. Red means on (muted or deafened), green means off, and a button with no state stays neutral. While deafened, Discord reports Mute as on too, and the Mute button shows that.

1. Open the [Discord Developer Portal](https://discord.com/developers/applications) and create an application (any name).
2. Open **OAuth2** in the application. Under **Redirects**, add `http://localhost` and choose **Save Changes**.
3. On the same page, copy the **Client ID**. For the **Client Secret**, choose **Reset Secret** and copy it right away: Discord shows it only once.
4. In the Tapamori app, open **Settings → Integrations → Discord**, paste both values and save.
5. Choose **Connect Discord** and approve the dialog that Discord shows. Tapamori waits up to two minutes.

You need no bot and no approval from Discord. The status (Not set up, Choose Connect Discord, Discord is not running, Connected) shows in Settings and on the Overview.

The settings are a `[discord]` section with `client_id` (17 to 20 digits) and `client_secret`:

```toml
[discord]
client_id = "123456789012345678"
client_secret = "..."
```

Treat the secret like a password. Like the OBS password, it is stored in `tapamori.toml`, is never shown again (**Clear secret** removes it), and never reaches the iPad. Discord's login (access and refresh token) is stored in `tapamori-discord.json` next to the EXE, only readable by you, and is sent nowhere except to discord.com when it is renewed. Tapamori only talks to a Discord program that runs under the same Windows account.

### Without the connection

Without the connection, or while Discord is closed, Mute and Deafen press a keyboard shortcut instead, by default `Ctrl+Shift+F13` (Toggle Mute) and `Ctrl+Shift+F14` (Toggle Deafen). No real keyboard has these keys, so they reach no other program.

Set them up once in Discord: `User Settings -> Keybinds`, add a keybind for **Toggle Mute**, click the key field and press the Mute button on the iPad; do the same for **Toggle Deafen** with the Deafen button. Discord then reacts while any window has focus, also in a game or in OBS. To use other keys, enter them in the button's `keys` and record those in Discord.

Like hotkeys, they do not reach Discord while a window that runs as administrator has focus, and the buttons stay neutral because Tapamori cannot read the state that way.

### Discord sound and microphone

- **Discord sound** (`discord_sound`) mutes all of Discord's audio in the Windows volume mixer (the call, notifications and soundboard), on every output device, while Discord itself stays unchanged. When Discord plays no audio, a press shows "Discord is not playing audio". The mute stays in Windows, also after Tapamori or Discord closes, until you press the button again or unmute Discord in the Windows volume mixer.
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
