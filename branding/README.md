# Branding

The MINNOWS artwork, as drawn. The app's title bar (`ui/bar.html`,
`ui/fish.svg`) and its icons are made from these files and must match them
exactly.

- `minnows-header.svg`: the title bar.
- `minnows-fish-icon.svg`: the app icon (48 pixels and larger).
- `minnows-m-icon.svg`: the app icon at 16, 24 and 32 pixels, and the tray icon.
- `minnows-logo-horizontal.svg`, `minnows-wordmark-tagline.svg`: the logo for
  other uses.

`make-title-bar.py` is the script that wrote `ui/bar.html` and `ui/fish.svg` from the header file. Run it from a folder that also holds `minnows-header.svg`, the two fonts in `ui/fonts` and the Material Icons and Font Awesome 4.7 font files, with the repo folder as its one argument.
