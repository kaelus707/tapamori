# Limits and accessibility

[← README](../README.md)

## Limits

- Safari on iPadOS is the supported client. Other browsers may work but are not supported.
- The connection is plain HTTP and not encrypted unless you turn on [HTTPS](https.md). See [Security](security-and-privacy.md#security).
- Hotkeys and typed text do not reach windows that run as administrator, unless Tapamori runs as administrator too.
- The volume slider does not show the Windows volume overlay.
- Live values (volume, mute, play/pause) cover only the default output device.
- The CPU tile counts only the first processor group, that is at most 64 logical CPUs. On a PC with more, the other CPUs are not counted.
- Each device has at most 4 live connections, for example 4 open tabs. A fifth closes the oldest, and that tab shows no live values until it is reloaded or the deck changes.
- Keeping the iPad screen on is reliable only over HTTPS. See [Home Screen](setup.md#home-screen).
- While the PC is locked the deck dims and ignores touches, keyboard and Switch Control, page tabs included, so a key cannot fire on the lock screen. A press or slider drag in progress ends when the PC locks. The deck wakes when the PC is unlocked.

## Accessibility

What has been checked, in Chrome on a PC:

- Lighthouse accessibility scores 100 on the pairing screen, the deck and every section of the Tapamori app.
- Text has a contrast of at least 4.5:1, and states and focus rings at least 3:1, measured from the colors.
- Every key, page tab and editor control is at least 44 px tall.
- A state is never shown by color alone: mute and OBS keys have a dot, toggles report pressed or not to screen readers, offline keys say "offline" in their name, and errors come with a message.
- Tiles are read as images with their value, for example "CPU 14 percent". Messages are announced politely; live values are not announced on every change.
- With "Reduce motion" turned on, the deck and editor show no animations. Without it, no animation is longer than 180 ms.
- The Tapamori app works with the keyboard alone, including the step list and the action menu, with a visible focus ring. At 200 % zoom its columns stack, so nothing is cut off.

Screen reader use on the iPad is not tested yet.
