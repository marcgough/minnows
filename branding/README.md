# Branding

The MINNOWS artwork, as drawn. The app's title bar (`ui/bar.html`,
`ui/fish.svg`) and its icons are made from these files and must match them
exactly.

- `minnows-header.svg`: the title bar.
- `minnows-fish-icon.svg`: the app icon (48 pixels and larger).
- `minnows-m-icon.svg`: the app icon at 16, 24 and 32 pixels, and the tray icon.
- `minnows-logo-horizontal.svg`, `minnows-wordmark-tagline.svg`: the logo for
  other uses.

`make-title-bar.py` is the script that writes `ui/bar.html` and `ui/fish.svg` from the header file. The buttons are listed in its `specs`. How to run it, and where to get the fonts it needs, is in [docs/DEVELOPING.md](../docs/DEVELOPING.md#the-title-bar).
