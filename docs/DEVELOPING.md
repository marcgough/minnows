# Building and testing MINNOWS

Read [ARCHITECTURE.md](ARCHITECTURE.md) first for how the pieces fit.

## What you need

| | Windows app | Linux app |
|---|---|---|
| Rust | [rustup](https://rustup.rs); the version is pinned in `rust-toolchain.toml` | same |
| Node.js | 22 or later, with [pnpm](https://pnpm.io) | 22 or later, with npm |
| Other | WebView2 (already part of Windows 10 and 11) | the usual build tools (`build-essential` on Ubuntu) |

## Windows app (Tauri)

From the repository folder:

```powershell
pnpm install
```

Run it with live reload of the pages in `ui/`:

```powershell
pnpm dev
```

Build the installer:

```powershell
pnpm build
```

The installer is written to `src-tauri/target/release/bundle/nsis/`. Set
`CARGO_TARGET_DIR` if you want the build output somewhere else.

## Linux app (Electron)

From the `electron` folder:

```bash
npm install
```

Run it from the checkout. Build the Computer Access helper once first; the app
finds it in `core/target/` (or wherever `CARGO_TARGET_DIR` or `MINNOWS_CORE`
points):

```bash
cargo build --manifest-path ../core/Cargo.toml --bin minnows-core
npm start
```

Build the AppImage and `.deb` (this builds the helper in release mode too):

```bash
npm run dist -- --linux
```

They are written to `electron/dist/`. The app has been tested on Ubuntu 24.04
with X11; Wayland is not tested yet.

The same Electron app runs on Windows with `npm start` and builds a Windows
installer with `npm run dist -- --win`. Don't run it on a PC where the Tauri
MINNOWS is also in use: both use the same settings folder.

## Tests and checks

The Computer Access engine has the tests:

```bash
cargo test --manifest-path core/Cargo.toml
```

On Windows this includes an end-to-end test that connects with the `sftp` and
`ssh` programs that come with Windows; it is skipped on other systems.

Before sending a change, these must pass (the GitHub checks run the same):

```bash
cargo fmt --check --manifest-path core/Cargo.toml
cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings
cargo fmt --check --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
node --check electron/main.js
```

## The title bar

`ui/bar.html` and `ui/fish.svg` are generated from the artwork in
`branding/minnows-header.svg`; don't edit them by hand. To change a button,
edit the `specs` list in `branding/make-title-bar.py` and run it. It needs
Python 3 with `fontTools`, and these font files in the folder you run it from:

- `minnows-header.svg` (from `branding/`)
- `Montserrat-SemiBold.ttf` and `Prompt-SemiBold.ttf` (from `ui/fonts/`)
- `MaterialIcons.ttf`: Material Icons by Google. Download
  `MaterialIcons-Regular.ttf` from
  [google/material-design-icons](https://github.com/google/material-design-icons/tree/master/font)
  and rename it.
- `FontAwesome.ttf`: Font Awesome 4.7. Download `fontawesome-webfont.ttf` from
  [FortAwesome/Font-Awesome, branch 4.x](https://github.com/FortAwesome/Font-Awesome/tree/4.x/fonts)
  and rename it.

```bash
pip install fonttools
python make-title-bar.py /path/to/minnows
```

The title bar must match the artwork exactly. Check it at full width, and
just below the width where the MINNOWS name drops out (the `max-width` in the
`@media` rule at the end of the style sheet in `ui/bar.html`).

## Where things are saved while you work

A development copy uses the same settings folder as an installed one
(`%APPDATA%\dev.minnows.desktop` on Windows, `~/.config/dev.minnows.desktop`
on Linux). Computer Access settings and the audit log are shared with any
installed MINNOWS on the same account.
