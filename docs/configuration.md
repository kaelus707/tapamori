# Configuration file

[← README](../README.md)

Everything you set up in the [Tapamori app](editor.md) is stored in `tapamori.toml` next to the EXE. You never need to edit it by hand, but you can.

- [Editing by hand](#editing-by-hand)
- [Top-level fields](#top-level-fields)
- [Button fields](#button-fields)
- [Layout](#layout)
- [Pages and profiles](#pages-and-profiles)
- [Older settings](#older-settings)

## Editing by hand

Choose **Edit tapamori.toml** in the tray menu or in the app's Settings to use any text editor. If the app has unsaved changes, save or discard them first: the app refuses to save over a file that changed on disk. After you save the file, the iPad shows the new buttons within about 5 seconds, without a reload or a restart. Only a change of `port` needs a restart.

If the file has a mistake, the iPad shows an error bar with the line number. The last valid deck stays active until you fix it. If the file is already invalid at first start, Tapamori still starts, with an empty deck, and the error bar names the error. Unknown fields are rejected, so a typo is reported instead of ignored. Tapamori changes your file by itself only when you rename, in OBS, a scene, source or filter a key uses; otherwise only saving in the app rewrites it. Both rewrite it without comments (see [Saving](editor.md#saving)).

## Top-level fields

Top-level fields go before any `[[page]]` or `[[button]]` tables.

| Field | Meaning | Default |
|---|---|---|
| `port` | TCP port the server listens on | `7878` |
| `columns` | Default buttons per row for all pages, 1 to 12 | `5` |
| `theme` | `default`, `matte`, `neon`, `transit`, `draft` or `block`. See [Design](editor.md#design). | `"default"` |
| `mode` | `system`, `dark` or `light`. See [Design](editor.md#design). | `"system"` |
| `icon` | `leaf`, `flower`, `gate`, `tap` or `seal`. See [Design](editor.md#design). | `"gate"` |
| `https` | `true` turns on the secure connection. See [HTTPS](https.md). A hand edit applies at the next start. | `false` |

The app leaves out `theme` when it writes Default, `mode` when it writes System, and `icon` when it writes Gate.

Optional sections: `[obs]` and `[discord]`, see [OBS and Discord](integrations.md).

## Button fields

Each `[[button]]` (or `[[page.button]]`, see [Pages and profiles](#pages-and-profiles)) is one button.

| Field | Meaning |
|---|---|
| `label` | Text under the icon. Required. |
| `symbol` | An Iconoir icon name from the app's **Symbol** dialog. Optional. See `SYMBOLS` in [src/symbols.rs](../src/symbols.rs). |
| `image` | File name of a picture in the `images\` folder. Optional. See [Images](editor.md#images). |
| `color` | Accent color as `#rgb` or `#rrggbb`. Optional. |
| `action` | What the button does. Required. See [Actions](actions.md). |
| `target`, `args`, `keys`, `text`, `stat`, `steps`, `layout`, `scene`, `filter` | Depend on the action. See [Actions](actions.md). |
| `row`, `col` | The cell of the button's top-left corner, counted from 1. Both or neither. Optional. See [Layout](#layout). |
| `size` | Width x height in cells, such as `"2x2"`, or `"full"` / `"fullx2"` for the whole width. Optional. See [Layout](#layout). |
| `repeat` | `true` repeats the action while the button is held. Default `true` for `volume_up` and `volume_down`, otherwise `false`. Only some actions take it; see [Actions](actions.md). |
| `hold` | `true` keeps a `hotkey`'s keys down while the finger stays on the key, for push-to-talk. Default `false`. Only `hotkey` takes it, not together with `repeat = true`, and not in macro steps. See [Hold keys](actions.md#hold-keys). |

The button shows a loaded `image` first. While the image loads or if it is missing, the button shows `symbol` if set.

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

Each page is a grid of `columns` cells per row. A button without `row` and `col` takes the next free spot that fits it, in file order. A button with `row` and `col` sits exactly there, and cells nobody uses stay empty. In the app, dragging or resizing a button pins every button on that page to its cell.

- `col` is 1 to the page's `columns`, and `row` is 1 to 100.
- `size` is `"WxH"`: W is 1 to `columns`, H is 1 to 6. `"full"` is the whole width at the button's normal height, and `"fullxH"` sets the height too.
- The normal size is 1x1. `volume` is `full` x 1, a Compact `player` `full` x 2 and a Cover `player` `full` x 4. A `mixer` is `full` x 3.
- The smallest size of `volume` is 2x1 (always one row tall). A `player` and a `mixer` take any size, down to 1x1: the deck scales its content to fit the card.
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

## Pages and profiles

A deck can have several pages, for example Main, Media and OBS. Each `[[page]]` has a `name` and its buttons as `[[page.button]]`. Up to 20 pages are allowed. A deck without `[[page]]` works as one page called Main, made of the top-level `[[button]]` entries. You cannot mix both styles.

| Field | Meaning |
|---|---|
| `name` | Page name, 1 to 24 characters, unique ignoring case. Required. |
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

## Older settings

- The `theme` values `ipad` and `control` (before 0.21) still load as Default.
- AdGuard Home support was removed in 0.12. An old `[adguard]` section is ignored and dropped the next time the app saves, and a button with `action = "adguard_protection"` is an error until you remove it.
