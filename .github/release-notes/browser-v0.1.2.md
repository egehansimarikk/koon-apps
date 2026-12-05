## Kōon Browser 0.1.2

- **Fixed: Kōon Browser can be set as the default browser from its own settings.** In 0.1.1 and earlier, a managed policy that was meant to hide the startup prompt also disabled **Make default** (`chrome://settings/defaultBrowser`). The policy is gone; the browser still does not ask at start.

Everything else is as in 0.1.1, including the limits: no Google Safe Browsing, no H.264 or AAC, no Google account sign-in or sync.

Kōon Browser arrives with the OS image. The tarball is a tree to copy to `/`; check it against its `.sha256`.
