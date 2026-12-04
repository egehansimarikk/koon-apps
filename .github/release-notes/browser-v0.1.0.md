## Kōon Browser 0.1.0

The first release of the browser for Kōon OS: Chromium 158 (CEF), with Chromium's own tabs, address bar, downloads, bookmarks and permission prompts, in Kōon's colours.

- **WebHID configurators** (VIA, QMK, Wooting and others) work with Chromium's device chooser. If a device is not accessible, **Grant access** adds a udev rule through Kōon Hub.
- **DRM video** after you opt in: install Widevine from Kōon Hub (**Apps & Gaming**, **Media & DRM Support**).
- **Seven languages:** English, Turkish, German, Russian, French, Spanish and Japanese.
- **Accent sync** with the wallpaper, or with the preset chosen in Kōon Settings.
- **Update notices** when a system update is staged or a newer browser release exists. `koon://settings` turns them off.

### Before you use it

- **No Google Safe Browsing:** there are no warnings for phishing or malware sites.
- **No H.264 or AAC:** YouTube plays (VP9, AV1, Opus); Twitch does not, and neither do services that send only H.264.
- No Google account sign-in or sync.
- The WebHID grant and Widevine installer need a `koon-hub` newer than koon-apps v0.1.1.
- The German, Russian, French, Spanish and Japanese text has not been reviewed by native speakers.

Kōon Browser arrives with the OS image. The tarball is a tree to copy to `/`; check it against its `.sha256`.
