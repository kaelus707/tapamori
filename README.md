<p align="center">
  <img src="web/app-icons/gate-192.png" alt="" width="96" height="96">
</p>

<h1 align="center">Tapamori</h1>

<p align="center">
  Turn your iPad into a touch control panel for your Windows PC.<br>
  A free, self-hosted Stream Deck alternative: one portable EXE, no cloud account.
</p>

<p align="center">
  <a href="https://github.com/kaelus707/tapamori/releases/latest"><b>Download the latest release</b></a>
  ·
  <a href="#quick-start">Quick start</a>
  ·
  <a href="#documentation">Documentation</a>
  ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

Tapamori runs in the Windows tray and serves a web page on your home network. Open that page in Safari on the iPad, and its buttons launch programs, press hotkeys, type text, run macros, control volume and media, drive OBS and Discord, or lock the PC. You set up the buttons in a browser app on the PC.

## Quick start

**You need:**

- A Windows 10 or 11 PC (64-bit)
- An iPad with Safari, on the same network as the PC
- A network you trust, such as your home Wi-Fi (see [Security](docs/security-and-privacy.md#security))

**1. Download.** Get `tapamori.exe` from the [Releases page](https://github.com/kaelus707/tapamori/releases/latest). There is no installer.

**2. Put it in its own folder** that you can write to, for example `Documents\Tapamori`, not `Program Files`. Tapamori keeps its settings next to the EXE.

**3. Start it.**
- The EXE is not signed, so Windows SmartScreen warns you. Click **More info**, then **Run anyway**.
- When Windows Firewall asks, allow access for **private networks**.
- Tapamori has no window. It lives in the tray (you may have to open the hidden icons). On the first start it opens the Tapamori app in your PC's browser, on the **Connect** page with a QR code and a pairing code.

**4. Pair the iPad.**
- Scan the QR code with the iPad camera, or type the address into Safari, for example `http://192.168.1.20:7878`.
- Enter the pairing code from the Connect page. The iPad stays paired across restarts.
- Lost the page? Right-click the tray icon and choose **Show address / QR code**.

**5. Optional:** in Safari tap Share, then **Add to Home Screen**, to run the deck full screen. The Home Screen app asks for the pairing code once more.

Next, left-click the tray icon to open the Tapamori app and add your buttons. More in [Setup and pairing](docs/setup.md).

## Features

- **Buttons for everything:** launch programs, files and links, press hotkeys, type text, and chain steps into macros.
- **Audio and media:** volume slider, mute, media keys, switch the audio output device, a volume mixer with every app's volume and mute, and a media player for Spotify and other apps, with cover art.
- **OBS Studio:** scenes, recording and streaming with a timer, mute and volume per source, sources, filters, replay buffer and more. One click sets up the connection.
- **Discord:** mute and deafen, with Discord's real state once you connect it, plus muting Discord's sound or the PC microphone.
- **Live tiles:** CPU, RAM, clock and what is playing now.
- **Pages:** several pages that switch by themselves when a program comes to the front.
- **Editor on the PC:** drag buttons on a grid, resize them, undo and redo, pick from presets. Three designs, dark and light.
- **Private and local:** no account and no telemetry. Optional HTTPS with a local certificate, and one-click updates from GitHub.

## Documentation

| Page | What it covers |
|---|---|
| [Setup and pairing](docs/setup.md) | First start, pairing, Home Screen, devices, tray menu, log, updates |
| [The Tapamori app](docs/editor.md) | Editing buttons, keyboard shortcuts, images, designs |
| [Actions](docs/actions.md) | Every button action, macros, key names, live tiles, media player, volume mixer |
| [Configuration file](docs/configuration.md) | `tapamori.toml` by hand: fields, grid layout, pages |
| [OBS and Discord](docs/integrations.md) | Connecting OBS and Discord, microphone and Discord sound |
| [Secure connection (HTTPS)](docs/https.md) | Turning on HTTPS and trusting the certificate on the iPad |
| [Security and privacy](docs/security-and-privacy.md) | What to protect, what leaves the PC |
| [Limits and accessibility](docs/limits-and-accessibility.md) | Known limits, what has been checked for accessibility |

What changed between versions is in the [changelog](CHANGELOG.md).

## License

Tapamori is **source-available, not open source.** You may use the unmodified software for free, also commercially (for example while streaming). You may **not** modify it, redistribute it or reuse its code. See [LICENSE.md](LICENSE.md) (PolyForm Strict 1.0.0 with an added commercial-use permission).

Bug reports and feature ideas are welcome as [issues](https://github.com/kaelus707/tapamori/issues). Pull requests are not accepted.

**Credits:** [Iconoir icons](https://iconoir.com) (MIT, see [web/icons/LICENSE](web/icons/LICENSE)). The Neon design uses an MIT-licensed uiverse.io element by zanina-yassine ([perfect-penguin-77](https://uiverse.io/zanina-yassine/perfect-penguin-77)); Transit, Draft and Block use the typefaces Overpass, Barlow Semi Condensed and Onest (SIL Open Font License 1.1, see [web/fonts](web/fonts)); up to 0.15 it also used AyuuLima's [modern-wasp-21](https://uiverse.io/AyuuLima/modern-wasp-21).
