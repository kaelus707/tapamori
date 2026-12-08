# Secure connection (HTTPS)

[← README](../README.md)

By default the iPad talks to the PC over plain HTTP. HTTPS encrypts that traffic and lets Safari keep the iPad screen on while the deck is visible.

- [Turning it on](#turning-it-on)
- [Setting up each iPad](#setting-up-each-ipad)
- [What changes while HTTPS is on](#what-changes-while-https-is-on)
- [Turning HTTPS off again](#turning-https-off-again)

## Turning it on

Turn on **Encrypted connection (HTTPS)** in the app's **Settings → Deck** and save. It applies at once, without a restart. In `tapamori.toml` the setting is `https = true` at the top; a hand edit applies at the next start.

Tapamori then also speaks HTTPS on the same port, with a certificate from its own local certificate authority, "Tapamori Local CA (<PC name>)". The authority is made once and kept next to the EXE as `tapamori-ca.crt` and `tapamori-ca.key` (limited to your account, like the other data files), so each iPad installs it only once. It can only vouch for private network addresses (10.x, 172.16–31.x, 192.168.x, 100.64–127.x, 127.x) and `localhost`; a public address on the PC is left out. If the key cannot be protected, the save shows an error and HTTPS stays off.

## Setting up each iPad

On each iPad, once:

1. Open the deck address as before (`http://…`, or scan the QR code). Tapamori shows the setup page.
2. **Download the certificate** and tap Allow.
3. **Install it:** Settings → Profile Downloaded. Before you tap Install, open More Details and check that the SHA-256 fingerprint matches the one in the Tapamori app on your PC (Settings).
4. **Trust it:** Settings → General → About → Certificate Trust Settings → turn on "Tapamori Local CA".
5. Back on the setup page, **Continue** becomes available once the iPad trusts the certificate. It opens the deck at `https://…` and brings the pairing along, so no new code is needed.

The device key the iPad brings along travelled over plain HTTP before, so on its first use over HTTPS the iPad gets a new key and the old one stops working.

**Home Screen app:** it keeps the old `http://` address, which now shows the setup page. Remove it from the Home Screen, open the deck at `https://…` in Safari and add it again. The new app asks for the pairing code once.

## What changes while HTTPS is on

- Other devices get only the setup page over plain HTTP. The deck and its API answer only over HTTPS, so a device that keeps using plain HTTP is blocked, and an iPad still connected over plain HTTP loses its live connection at once.
- New iPads set up the certificate first and then pair over HTTPS. The QR code keeps the `http://` address, which leads a new iPad to the setup page. The app's Overview and Connect list the `https://` addresses.
- The app on the PC itself keeps working over `http://127.0.0.1`.
- If Tapamori cannot make the certificate when it starts, HTTPS stays on and the deck stays blocked for other devices until it is fixed: the Overview shows "HTTPS could not start" with the reason, and saving the settings again makes the certificate.
- If you think someone could have recorded the old plain-HTTP traffic, choose **New pairing code…** once after turning HTTPS on.

## Turning HTTPS off again

iPads that moved to `https://` lose the connection, because the deck then answers on plain HTTP only. On each iPad, open the `http://` address and enter the pairing code again. Then remove the old device entry in [Devices](setup.md#devices).

To retire the certificate authority completely, also delete `tapamori-ca.crt` and `tapamori-ca.key` and remove the profile on each iPad (Settings → General → VPN & Device Management).
