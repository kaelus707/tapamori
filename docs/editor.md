# The Tapamori app

[← README](../README.md)

- [Opening the app](#opening-the-app)
- [Editing buttons](#editing-buttons)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Several buttons at once](#several-buttons-at-once)
- [The action menu](#the-action-menu)
- [Saving](#saving)
- [Images](#images)
- [Design](#design)

## Opening the app

A left click on the tray icon, or **Open Tapamori** in its menu, opens the Tapamori app in the PC's browser. It works only on the PC. Open it once from the tray in a browser; after that a reload, a bookmark of the address and an app restart keep working in that browser. Another browser still needs the tray menu, and **Settings → Sign out other browsers** ends every other browser's session. Another Windows user on the PC cannot use this Tapamori at all. A new port is a new address: the bookmark and the sign-in need one tray open again. The iPad and other devices cannot reach it.

The sidebar has five sections. In a narrow window they become tabs at the top.

- **Overview**: the deck address and port, the paired devices and how many are online, the OBS connection, an error in `tapamori.toml` if there is one, and the version with **Check for updates**.
- **Buttons**: the button editor.
- **Connect**: the QR code, the addresses and the pairing code, and **New pairing code…**.
- **Devices**: rename or unpair devices. See [Devices](setup.md#devices).
- **Settings**: Design, Mode, the default number of columns and the port; under Deck, the [HTTPS](https.md) switch; [Integrations](integrations.md); and under System, Start with Windows, Check for updates, Open log and Edit tapamori.toml.

Button, page, Design, Mode, columns, port and Integrations changes are one draft for the whole app: **Save** and **Discard** are at the top of every section, and switching sections keeps your edits. Items marked "Applies at once" act immediately, without saving. The browser's Back and Forward buttons move between sections; unsaved changes stay.

## Editing buttons

Open the app's **Buttons** section, or choose **Edit buttons** in the tray menu.

- Pages are on the left, the buttons of the chosen page in the middle, and the form for the chosen button on the right.
- Click an empty cell (empty cells are dashed) to add a button there; the action menu opens for it.
- Drag a button to any cell, or onto a page in the list to move it there. Drag a page in the list to change its place.
- Drag the corner of the chosen button, or use the Size menu, to resize it. Moving or resizing a key pins every key on that page to its cell. See [Layout](configuration.md#layout).
- Design and Mode are above the buttons too, as in Settings.

The form starts with the action, then the action's fields, then the button's look (Label, Symbol, Image, Color), then its size. A `multi` button shows a step list under the action: each step has an action (or Wait), its fields, and buttons to move or remove it, with a counter for steps and waiting time. A `hotkey` also has a Hold while pressed box: the keys stay down while the finger stays on the deck key (push-to-talk), and the Repeat box is hidden. Every action is described in [Actions](actions.md).

## Keyboard shortcuts

**Keyboard shortcuts** in the form, or **?**, lists them.

| Keys | What they do |
|---|---|
| Ctrl+S | Save (also while typing in a field) |
| Ctrl+Z / Ctrl+Y (or Ctrl+Shift+Z) | Undo or redo the last change. While typing in a field, they undo the typing instead. |
| Ctrl+C / Ctrl+V | Copy the chosen button and paste it on any page |
| Ctrl+D | Duplicate the chosen button |
| Delete | Delete the chosen button, after a confirmation |
| Alt+Arrow keys | Move the chosen button one cell |
| Alt+PageUp / Alt+PageDown | Move the chosen button to the previous or next page |
| Esc | Cancel a drag, or go back from several chosen buttons to one |

**Earlier / Later** in the form change the button's place in the file.

## Several buttons at once

Ctrl-click (or Shift-click) buttons, or press on a free cell and drag a rectangle across them; with Ctrl or Shift held, the rectangle adds to what is chosen. A plain click chooses just one button again.

- Drag any of the chosen buttons, or press Alt+Arrow keys, to move them all by the same number of cells. They move only if every one of them lands on a free cell of the page; otherwise nothing moves.
- Drop them on a page in the list to move them all there.
- Delete, Ctrl+C / Ctrl+V and Ctrl+D work on all of them, and each is one undo step.
- Pasted or duplicated buttons keep their layout in the first free spot that holds it. If the layout is wider than the page, each button takes the first free cell, as a single paste does.

## The action menu

Click the action button in the form to open the action menu over the page. Type to search (for example "obs" or "lock"), move between tiles with the arrow keys, and press Enter or click to choose. Esc, the close button or a click beside the menu leaves the action as it was.

The menu has presets for common tasks, grouped as Open, Shortcut, Media, System, OBS, Discord, Live tiles, Player, Page and Custom.

- **Open** includes File Explorer, Calculator, Notepad, Paint, Task Manager, Windows Settings, Control Panel, Command Prompt and Windows Terminal.
- **Shortcut** includes Screenshot, Copy, Paste, Cut, Undo, Redo, Select all, Show desktop, Task view, Clipboard history and Close window.
- **Media** includes Play / Pause, Next track, Previous track, Mute, Volume up, Volume down, Volume slider, Volume mixer and Mute microphone.
- **System** includes Lock PC.
- Under **Custom**, choose **Own program, file or link…** to enter a target or **Own key combination…** to enter a shortcut of your own.

## Saving

Nothing changes on disk until you save. After you save, the iPad shows the new buttons within about 5 seconds without a reload. A changed `port` needs a restart of Tapamori; Settings says so next to the port.

Saving rewrites `tapamori.toml` **without its comments** and keeps the previous file as `tapamori.toml.bak`. If Windows cannot replace `.bak` (for example because it is open in another program), the previous file is kept as `tapamori.toml.bak.new` instead and the editor shows a warning. If the file changed on disk after the editor loaded it, for example by a hand edit, the editor refuses to save until you reload. Reloading drops your unsaved edits. A configuration can be at most 1 MB.

## Images

A button can show a picture. In the form, choose **Upload…** or pick one that is already there. Uploads must be PNG, JPEG or WebP, up to 1 MB. They are stored in the `images\` folder next to the EXE. The image picker also has **Delete image**, which works only for images no button uses.

You can also place files in `images\` by hand and set `image = "name.png"` in the TOML. Files placed by hand are served up to 8 MB, but keep them small: they load on the iPad over Wi-Fi.

## Design

Choose **Default**, **Matte**, **Neon**, **Transit**, **Draft** or **Block** under **Design**, in the app's Settings or above the buttons in Buttons. The app previews the change as soon as you choose it. After you save, the deck follows within about 5 seconds without a reload.

- **Default** is the iPadOS look: opaque keys, each with its symbol in the button's own color.
- **Matte** is a bank of matte hardware keys that light from their edge.
- **Neon** is dark blue glass with a lit edge.
- **Transit** looks like station signs: each key is a plate with its symbol on a square in the button's color, a key that is on lights up, and the pages are stops on a route line. Good for a deck read at a glance from a distance.
- **Draft** looks like a technical drawing: keys drawn in thin lines on a dot grid, on is hatched, offline is crossed out. Calm, and readable in grayscale.
- **Block** is flat blocks of color: each key filled with its own color (cobalt without one), large light type and no lines. Good for many colored keys.

Each design has a dark and a light look. Choose it under **Mode**:

- **System** (the default) follows each device's own setting: the iPad follows iPadOS, and the editor follows Windows.
- **Dark** or **Light** forces that look on every device.

A mode change reaches the deck within about 5 seconds, as a design change does. Under System, the iPad's status bar colour follows the mode the deck had when it was opened from the Home Screen.

**App icon** (Settings, Deck) picks the icon of Tapamori: Leaf, Flower, Gate (the default), Tap or Seal. It changes the tray icon, the iPad Home Screen icon, the browser tab icon and the mark in the editor. On the iPad, remove Tapamori from the Home Screen and add it again to see the new icon. The icon of the EXE file in Explorer is always Gate.

In `tapamori.toml` these are the top-level fields `theme`, `mode` and `icon`; see [Configuration file](configuration.md#top-level-fields).
