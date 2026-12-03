# Tapamori

Tapamori turns an iPad into a touch control panel for your Windows PC. Buttons can launch programs, send hotkeys, control volume and media, or lock the PC. It is a free, self-hosted alternative to a Stream Deck. It runs on your home network and needs no cloud account.

Tapamori is one portable EXE. It serves a web page that you open in Safari on the iPad.

## Download

Get `tapamori.exe` from the [Releases page](https://github.com/kaelus707/tapamori/releases). There is no installer.

## First start

1. Put the EXE in a folder you can write to, for example `Documents\Tapamori`. Not `Program Files`. Tapamori saves `tapamori.toml` and `tapamori-state.json` next to the EXE.
2. Double-click it. The EXE is not signed, so Windows SmartScreen will warn you. Click **More info**, then **Run anyway**.
3. Windows Firewall asks whether to allow network access. Allow it for **private networks**.

A console window opens. It shows the LAN addresses, a QR code and a pairing code. Keep it open while you use the iPad. On first start Tapamori also writes an example `tapamori.toml`.

## Autostart

Press `Win+R`, type `shell:startup` and press Enter. Put a shortcut to `tapamori.exe` in the folder that opens.

## Pairing the iPad

1. Make sure the iPad is on the same network as the PC.
2. Scan the QR code with the iPad camera, or type the address from the console into Safari (for example `http://192.168.1.20:7878`).
3. Enter the pairing code from the console.
4. Optional: tap Share, then **Add to Home Screen**. Tapamori then opens full screen.

The iPad stays paired across restarts. To get a new code, press `N` in the console, then `Y` to confirm. This unpairs all devices.

After 5 wrong codes, pairing is locked for 60 seconds. Each further lockout doubles the time, up to 1 hour.

If the PC goes away, the iPad shows "PC offline – reconnecting…" and reconnects by itself.

## Your own buttons

Buttons live in `tapamori.toml` next to the EXE. Edit it with any text editor. Then reload the page on the iPad. You don't need to restart. Only a change of `port` needs a restart.

If the file has a mistake, the iPad shows an error bar with the line number. The last valid deck stays active until you fix it. If the file is already invalid at first start, Tapamori still starts, with an empty deck, and the error bar names the error. Unknown fields are rejected, so a typo is reported instead of ignored.

### Top-level fields

| Field | Meaning | Default |
|---|---|---|
| `port` | TCP port the server listens on | `7878` |
| `columns` | Buttons per row, 1 to 12 | `5` |

### Button fields

Each `[[button]]` is one button, shown in file order.

| Field | Meaning |
|---|---|
| `label` | Text under the icon. Required. |
| `icon` | An emoji or short text. Optional. |
| `color` | Accent color as `#rgb` or `#rrggbb`. Optional. |
| `action` | What the button does. Required. See below. |
| `target` | For `launch`: program, file, folder or URL. Required. |
| `args` | For `launch`: command-line arguments. Optional. |
| `keys` | For `hotkey`: the key combination. Required. |
| `repeat` | `true` repeats the action while the button is held. Default `true` for `volume_up` and `volume_down`, otherwise `false`. |

### Actions

- `launch`: open a program, file, folder or URL. Needs `target`.
- `hotkey`: press a key combination. Needs `keys`.
- `volume_up`, `volume_down`, `mute`, `play_pause`, `next`, `previous`: media keys.
- `lock`: lock the PC.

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
```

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

## Limits

- The connection is plain HTTP and not encrypted. Use it only on a network you trust, such as your home network.
- Hotkeys do not reach windows that run as administrator, unless Tapamori runs as administrator too.
- Safari's Wake Lock needs HTTPS, so the iPad can still go to sleep. Turn off Auto-Lock in the iPad settings while you use Tapamori.
- Safari on iPadOS is the supported client. Other browsers may work but are not supported.

## Privacy

`tapamori.toml` holds no pairing secrets, but its `target` and `args` values may contain private paths or URLs, so check it before sharing. `tapamori-state.json` holds the pairing code and device keys. Never share it.

## License


Tapamori is **source-available, not open source.** You may use the unmodified software for free, including commercially (e.g. while streaming). You may **not** modify it, redistribute it, or reuse its code in other projects. See [LICENSE.md](LICENSE.md) (PolyForm Strict 1.0.0 + additional commercial-use permission).

Bug reports and feature ideas are welcome as issues. Pull requests are not accepted.
