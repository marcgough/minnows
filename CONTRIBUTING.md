# Contributing to MINNOWS

Thanks for helping. MINNOWS is a small app kept by one person, so small,
focused changes are easiest to review.

- **Bugs and ideas:** open an issue, or email <bugs@minnows.dev>. For
  security problems, follow [SECURITY.md](SECURITY.md) instead.
- **Pull requests:** one change per pull request, with a short plain
  description of what it does and why. The automatic checks (tests, clippy and
  rustfmt) must pass.
- **Computer Access:** anything that widens what a remote side can do needs a
  clear reason, stays off by default, and must be approved on the PC itself.
  Deny by default, allow by list.
- **Design:** the title bar and icons are generated from the artwork in
  `branding/`, so change the artwork and regenerate rather than editing by hand.

## Building

You need Rust, Node.js with pnpm, and the WebView2 runtime (part of Windows 10
and 11).

```powershell
pnpm install
pnpm tauri dev                                   # run it
cargo test --manifest-path src-tauri/Cargo.toml  # tests
pnpm tauri build                                 # installer
```

By contributing you agree that your contribution is licensed under the Apache
License 2.0, as the rest of the project is.
