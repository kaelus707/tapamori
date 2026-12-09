# Setup and pairing

[← README](../README.md)

- [First start](#first-start)
- [Pairing](#pairing)
- [Home Screen](#home-screen)
- [Devices](#devices)
- [Tray menu](#tray-menu)
- [Updates](#updates)

## First start

1. Put `tapamori.exe` in a folder you can write to, for example `Documents\Tapamori`. Not `Program Files`. Tapamori saves `tapamori.toml` and `tapamori-state.json` next to the EXE. Keep the folder to yourself: see [Security](security-and-privacy.md#security).
2. Double-click it. The EXE is not signed, so Windows SmartScreen will warn you. Click **More info**, then **Run anyway**.
3. Windows Firewall asks whether to allow network access. Allow it for **private networks**.

There is no console window. Tapamori lives in the notification area (tray), where you may have to open the hidden icons. If no device is paired yet, it opens the [Tapamori app](editor.md) in the PC's browser on its **Connect** section, which shows the LAN addresses, a QR code and the pairing code. On first start Tapamori also writes an example `tapamori.toml`.

If Tapamori is already running from the same folder, a second start shows a message box and exits.

## Pairing

1. Make sure the iPad is on the same network as the PC.
2. Choose **Show address / QR code** in the tray menu. The Tapamori app opens on its **Connect** section.
3. Scan the QR code with the iPad camera, or type its address into Safari (for example `http://192.168.1.20:7878`).

If the PC's IP address changes, try `http://<pcname>.local:<port>` (Connect lists it last). It is offered only on plain HTTP, not on HTTPS.
4. Enter the pairing code shown in Connect.
5. Optional: add Tapamori to the [Home Screen](#home-screen).

The Tapamori app itself opens only from the tray menu and works only on the PC.

The iPad stays paired across restarts. To get a new code, choose **New pairing code…** in Connect (or in the tray menu) and confirm. This unpairs all devices.

If the PC goes away, the iPad shows "PC offline – reconnecting…" and reconnects by itself. After Tapamori restarts, an open deck redraws once.

### Wrong codes

Wrong codes are counted per device address. After 5 wrong codes, that address is locked for 60 seconds. Each further lock doubles the time, up to 1 hour. A single device that keeps guessing only makes its own lock longer.

Wrong codes from different addresses also add up, but each address counts at most 5, so this takes at least two addresses. At 10, pairing pauses for everyone for 60 seconds and Tapamori changes the pairing code by itself. The count then starts again from zero, and each further pause doubles, up to 1 hour. A successful pairing resets the count and the pause time. Paired devices stay paired. A new device reads the new code from Connect, which shows it within a few seconds.

So one misbehaving device alone cannot lock you out, but several devices on your network working together can still pause new pairings for a while. **New pairing code…** in the tray menu clears all locks, but it also unpairs every device.

## Home Screen

In Safari on the iPad, tap Share, then **Add to Home Screen**. Tapamori then opens full screen, without Safari's bars.

iPadOS gives the Home Screen app its own storage, so it asks for the pairing code once more and shows up in the [Devices](#devices) list as a separate device, "iPad (Home Screen)".

While the deck is visible, Tapamori tries to keep the iPad screen on. Over plain HTTP Safari does not allow this reliably, so it may not work on every iPad; over [HTTPS](https.md) Safari's Wake Lock keeps the screen on. If your iPad still goes to sleep, set Auto-Lock to Never in the iPad settings. Either way, keep the iPad on power: a screen that stays on drains the battery.

## Devices

The app's **Devices** section lists every paired device: its name, when it was paired, and whether it is online now or when it was last seen. A new device is named after its kind, for example "iPad", "iPhone" or "Computer".

- **Rename** a device to tell them apart. Names are 1 to 32 characters.
- **Unpair** removes a single device. It must enter the pairing code again, and an open deck on it drops to the code entry at once.

Renaming and unpairing take effect at once, without saving. They are not part of `tapamori.toml`. **New pairing code…** still unpairs all devices.

## Tray menu

Right-click the tray icon. A left click opens the Tapamori app on its Overview.

- **Open Tapamori**: open the [Tapamori app](editor.md).
- **Show address / QR code**: open the app's Connect section.
- **New pairing code…**: see [Pairing](#pairing).
- **Edit buttons**: open the app's Buttons section.
- **Edit tapamori.toml**: open `tapamori.toml` in your text editor. See [Configuration file](configuration.md).
- **Open log**: open `tapamori.log`. See [Log](#log).
- **Start with Windows**: start Tapamori when you sign in. See [below](#start-with-windows).
- **Check for updates…**: see [Updates](#updates).
- **Quit**: stop Tapamori.

### Start with Windows

Tick **Start with Windows** in the tray menu, or turn it on in the app's Settings. This writes a per-user entry (`HKCU\...\Run`) and needs no administrator rights. Untick it to remove the entry.

If Tapamori is turned off under Windows Settings → Apps → Startup, the checkmark is empty. Clicking it turns Tapamori back on there as well.

### Log

Tapamori writes `tapamori.log` next to the EXE. It is cleared at each start. When it reaches 1 MB, Tapamori renames it to `tapamori.log.old`, replacing an older one, and starts a new `tapamori.log`. So the log never takes more than about 2 MB. Open it with **Open log** in the tray menu or in the app's Settings.

## Updates

Choose **Check for updates…** in the tray menu, or **Check for updates** in the app's Overview or Settings. Tapamori asks GitHub for the latest release and tells you whether a newer version exists. If one does, the tray asks **Yes** (install it and restart Tapamori), **No** (open the download page in your browser) or **Cancel**, and the app shows a link to the release page and an **Install and restart** button.

Installing downloads `tapamori.exe` and its `tapamori.exe.sha256` from the release, checks that the file matches the SHA-256 hash and is a Windows program, then swaps it in and starts the new version. If the download is damaged or anything fails, nothing is changed and you get a message. The old file stays next to the new one as `tapamori.exe.old` until the new Tapamori starts, then it deletes it. If the swap itself fails midway, rename `tapamori.exe.old` back to `tapamori.exe`. Tapamori must be in a folder you can write to. After the restart the app opens a new tab with "Updated to <version>" in the Overview. A release without the `.sha256` file is only offered as a download page.

Tapamori never checks on its own. It contacts GitHub only when you click **Check for updates** (and then, if you choose to install, to download the two files). The check is one HTTPS request to `api.github.com` and looks at the release GitHub marks as latest. From 0.20.0 that is every new release, also a release candidate (`-rc.N`). See [Privacy](security-and-privacy.md#privacy).
