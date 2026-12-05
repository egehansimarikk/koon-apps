## Kōon Browser 0.1.1

- **Default browser:** the launcher now tells Chromium its desktop entry (`CHROME_DESKTOP=org.koon.Browser.desktop`). Kōon Browser can now tell whether it is the default browser, and set itself as the default, on KDE, GNOME, COSMIC and the Kōon Desktop.
- The desktop entry also opens XML files (`text/xml`).
- **Bookmark bar on every tab** by default (Chrome's `BookmarkBarEnabled` policy, as a recommended policy). This also applies to existing profiles that never changed it. Hide it with Ctrl+Shift+B, as before; your choice is kept.

Everything else is as in 0.1.0, including its limits: no Google Safe Browsing, no H.264 or AAC, no Google account sign-in or sync.

Kōon Browser arrives with the OS image. The tarball is a tree to copy to `/`; check it against its `.sha256`.
