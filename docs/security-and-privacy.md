# Security and privacy

[← README](../README.md)

- [Security](#security)
- [Privacy](#privacy)

## Security

- **Use a trusted network only.** By default the iPad talks to the PC over plain HTTP on your LAN. Anyone who can watch that traffic can take the pairing code or a device key and control the PC. Use Tapamori only on a network you trust, such as your home network. With [HTTPS](https.md) on, the deck's traffic and new pairings are encrypted, and a key moved over from plain HTTP is replaced on first use. Only the setup page and the certificate download stay on plain HTTP, and someone on the network could swap them, so the advice stands; the setup page therefore asks you to compare the certificate's SHA-256 fingerprint with the one in Settings (see [HTTPS](https.md)).
- **The certificate authority's key.** `tapamori-ca.key` can sign certificates the iPads trust, but only for private addresses and `localhost`. It is limited to your account like the other data files and never leaves the PC. See [Turning HTTPS off again](https.md#turning-https-off-again) to retire it.
- **Keep Tapamori in your own folder.** Put the EXE in a folder that only you can write, for example under your user profile. Anyone who can write the folder can replace the EXE. Tapamori limits its data files (`tapamori.toml` and its backups, `tapamori-state.json`, `tapamori.log` and `tapamori.log.old`, `tapamori-discord.json`, `tapamori-ca.crt` and `tapamori-ca.key`) to your account, SYSTEM and Administrators. It sets this when it writes a file and again at each start. The `images\` folder is not restricted. If a text editor saves `tapamori.toml` as a new file, the file takes the folder's permissions until Tapamori next starts.
- **Updating from before v0.9.** Older versions did not restrict their data files. If other Windows users could read your Tapamori folder before v0.9, choose **New pairing code…** once after updating: it replaces device keys someone could have read, and you then pair your iPad again.
- **Pairing lockout.** Wrong codes lock the device address they come from, and wrong codes from several addresses together pause pairing for everyone and change the code. One device alone cannot lock you out; several working together can pause new pairings for a while. See [Wrong codes](setup.md#wrong-codes).
- **Live connections.** The deck's live connection accepts only Tapamori's own page: a request from another web page is refused. Each address may have at most 4 live connections that have not proven their pairing yet, and all addresses together 64.
- **Connection limits.** One device on the network may have at most 16 connections open at once; more are closed straight away. All devices together are handled 256 at a time; further connections wait up to 10 seconds for one to close, then are closed. A client must send a request's headers within 10 seconds, and a connection that sits idle between requests for 10 seconds is closed, so slow or stalled clients cannot hold the server. Connections from this PC itself (the editor) are exempt from both limits, so a flood from the network cannot lock you out of the editor.
- **The PC app's sign-in.** After one tray open, the browser keeps a sign-in for the PC app in its local storage for `127.0.0.1:<port>`; Tapamori keeps the same key in `tapamori-state.json`. **Settings → Sign out other browsers** replaces it, and every other browser then needs the tray menu again. The PC app answers only programs of your own Windows account, so a key copied to another account is of no use there. One gap remains: while Tapamori is stopped, another Windows account on the PC could start its own server on the same port. If you open your bookmark at that moment, its page runs in your browser. It can read the sign-in there and use it later from your browser, where the check passes. On a PC you share with other Windows users, don't bookmark the PC app, or choose **Sign out other browsers** if you suspect this happened.

## Privacy

Tapamori reads the name of the foreground program on the PC to pick a page, but it sends only the name of the matching page to the iPad, never program or window names.

The text of `text` buttons, the links of `url` buttons, `launch` targets and arguments, and the steps of macros never leave the PC. They are not sent to the iPad, and error messages and the log do not contain them. The log names the button label instead.

The iPad gets what the deck shows: labels, icons, colors, images and page names. OBS scene and source names are the one exception: the scene and source names of your own buttons go to the iPad, so it can light the right keys, and OBS's error explanations, which may name scenes or sources, go to the log. Other OBS names do not reach the iPad. The log also names the OBS address when it connects.

With a `now_playing` or `player` button, every paired device sees the title, artist, album and cover of whatever plays on the PC. Titles never appear in the log or in the deck data, and without such a button they are not read at all.

With a `mixer` button, every paired device sees the names and icons of the apps that have an audio session on the PC. They are read only while a deck shows a mixer, and not at all otherwise. Names and icons never appear in the log.

The app never shows the OBS password or the Discord client secret, and neither reaches the iPad. The OBS password itself never leaves the PC: OBS only gets a one-time response computed from it. The Discord client secret goes only to discord.com, when Tapamori gets or renews its Discord login.

Apart from the OBS address you set yourself and Discord (only after [Connect Discord](integrations.md#connect-discord), to get and renew its login at discord.com), Tapamori's only outbound connection is the update request to `api.github.com`. It is made only when you choose **Check for updates**. GitHub sees your IP address and the Tapamori version, as with any web request. While that check runs, Windows automatic proxy detection (WPAD) may look up a proxy on your local network, as it does for other Windows programs.

`tapamori.toml` holds no pairing secrets, but its `target`, `args` and `text` values may contain private paths or URLs, and it may hold the OBS password and Discord secret, so check it before sharing. `tapamori-state.json` holds the pairing code, the device keys and the PC app's sign-in. Never share it.
