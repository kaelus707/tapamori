# Tapamori app icons: design

Date: 2026-12-08. Target: v0.23.

## Why

The current icon, a 3x3 grid of keys with one lit key, looks like OpenDeck, Macro Deck and StreamController. Tapamori gets its own mark. Twelve candidates were drawn from the idea "tap" + "omamori" (a good-luck charm you tap that takes care of the PC). The user picked five of them, and wants all five offered as a choice, with Gate as the default.

## Goals

- Five app icons, chosen in the Tapamori app; Gate is the default.
- The choice changes every place Tapamori shows its icon at runtime: the tray icon, the iPad Home Screen icon (`apple-touch-icon` and the web manifest), the favicon and the brand mark in the Tapamori app, and the mark on the pairing and HTTPS setup pages.
- The EXE's own icon (Explorer, taskbar while the message box shows, file properties) is always Gate, because it is fixed at build time.
- The old key-grid icon is gone everywhere.

## Non-goals

- No color choice of its own: each icon keeps the color it was drawn in.
- No icons uploaded by the user.
- No change to the deck's button designs (Default, Matte, Neon).

## The five icons

Source drawings are in the candidate set (`scratchpad/icons`, from Codex): a mark (`viewBox 0 0 64 64`, transparent) and an iPad tile (`viewBox 0 0 180 180`, full-bleed square) each.

| Value | Candidate | Shape | Color |
|---|---|---|---|
| `leaf` | 08 Twin Leaf | round crest: dot over two leaves | forest green |
| `flower` | 09 Four Leaf | round crest: four petals around a dot | vermilion |
| `gate` (default) | 10 Gate Seal | square seal with a gate-shaped T | forest green |
| `tap` | 11 Tap Seal | square seal: tap dot over a bar, forming a T | vermilion |
| `seal` | 12 Carved Seal | square seal with a carved T | forest green |

The drawings are used as they are. Polishing a drawing later only replaces its SVG and re-runs the render script.

## Configuration

- New optional top-level field in `tapamori.toml`: `icon = "leaf" | "flower" | "gate" | "tap" | "seal"`.
- Missing means `gate`. The app never writes `icon = "gate"`, as it never writes `theme = "default"`.
- Any other value is a load error with the line number, worded like the `theme` error: ``line N: `icon` must be one of leaf, flower, gate, tap, seal``.
- The editor's config JSON (`EditConfig`) gets `icon: Option<String>` like `theme`, and saving validates it the same way.

## The Tapamori app

- Settings → **Deck**, after Mode: a new field **App icon**, a radio group of five small tiles (the icon's iPad tile, 44 px or more), each with its name as accessible label (Leaf, Flower, Gate, Tap, Seal). Keyboard: arrow keys move within the group, as native radios do. The chosen tile shows the app's existing selected state (outline in the accent), not color alone.
- It is part of the app's draft like Design and Mode: **Save** applies it, **Discard** reverts it. Like Design, the app previews the choice at once in its own favicon and brand mark.
- A hint under the field: "On the iPad, remove Tapamori from the Home Screen and add it again to see the new icon."

## Serving the icons

- `/icon.png` (180), `/icon-192.png` and `/icon-512.png` serve the iPad tile of the current icon, read from the live deck at request time. They stay public, as today, and keep `Cache-Control: no-cache`.
- The editor's favicon and brand mark and the pairing and setup pages keep pointing at `/icon.png`.
- All five icons' PNGs are embedded in the EXE (`include_bytes!`), so the EXE stays a single file.
- The app's preview before saving needs the other icons too: `/app-icons/<value>.png` serves the 180 px tile of each of the five, public, `no-cache`. An unknown value is 404.

## Tray

- The tray shows the current icon's mark, at the small-icon size Windows asks for (`SM_CXSMICON`), from an embedded multi-size ICO per icon (16, 20, 24, 32, 40, 48 px).
- When the deck changes (a save in the app, or a hand edit that the next reload picks up) and the icon differs, the tray swaps its icon at once (`NIM_MODIFY`), without a restart. After Explorer restarts (TaskbarCreated) the tray re-adds the current icon, not the start icon.
- If an embedded ICO cannot be loaded, the tray keeps the icon it has and logs the error; it never fails to start because of an icon. At start, the existing fallback (`IDI_APPLICATION`) remains for the case that nothing loads.

## Assets and build

- `assets/icons/<value>.svg` (mark) and `assets/icons/<value>-tile.svg` (tile): the source drawings, committed.
- `tools/render-icons.mjs`: a Node script that renders them with the installed Chrome or Edge in headless mode, with a transparent background for marks, and writes:
  - `web/app-icons/<value>-180.png`, `-192.png`, `-512.png` from the tile;
  - `assets/icons/<value>.ico` from the mark at 16, 20, 24, 32, 40, 48 px (PNG entries in the ICO);
  - `assets/tapamori.ico` = Gate's mark at 16, 20, 24, 32, 40, 48, 64, 128, 256 px, for the EXE.
- The rendered files are committed, so a normal build and CI need neither Node nor Chrome. The script is run by hand when a drawing changes.
- The old `web/icon.png`, `web/icon-192.png` and `web/icon-512.png` are removed.

## Docs

- `docs/editor.md` (Design section) and `docs/configuration.md` (top-level fields) describe `icon` and the App icon field, with the Home Screen hint.
- `README.md` header image points at Gate's tile.
- `CHANGELOG.md` `[Unreleased]`: the new icons and the choice.

## Testing

- Config: parse each value, default `gate`, unknown value error with line, `to_toml` omits `gate` and writes the others, editor round-trip.
- Server: `/icon.png`, `/icon-192.png`, `/icon-512.png` return the PNG of the deck's icon (compare against the embedded bytes) before and after a save that changes it, with the right size (the existing PNG size test is extended); `/app-icons/<value>.png` for all five, 404 for an unknown one.
- Tray: a pure function maps the icon value to its embedded ICO bytes; a test checks every ICO parses (valid ICONDIR, the six sizes present). The swap itself is checked by hand.
- Editor: the radio group renders five options, changing it marks the draft dirty and previews the favicon, Discard restores it; the consistency tests cover the new IDs.
- By hand: the tray icon swaps on save on a test instance (own port, not 7878), on light and dark taskbar.

## Left to the builder

- How the tray thread learns of a change: a `watch` channel on the shared state that `replace_deck` updates, read by a small forwarder that posts a window message to the tray, following the pattern of `request_quit`.
- The exact Windows call to make an HICON from ICO bytes (pick the entry by width with `ico_entry`, then `CreateIconFromResourceEx`; `LookupIconIdFromDirectoryEx` expects the resource format, not file-format ICOs).
- Tile layout and CSS of the radio group, within the app's existing styles.
