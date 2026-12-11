# Contributing to MINNOWS

Thanks for helping. MINNOWS is a small app kept by one person, so small,
focused changes are easiest to review.

- **Bugs and ideas:** open an issue, or email <bugs@minnows.dev>. For
  security problems, follow [SECURITY.md](SECURITY.md) instead.
- **Pull requests:** one change per pull request, with a short plain
  description of what it does and why. The automatic checks (tests, clippy and
  rustfmt) must pass, and [CHANGELOG.md](CHANGELOG.md) gets a line under
  "Next release" for anything a user would notice.
- **Computer Access:** anything that widens what a remote side can do needs a
  clear reason, stays off by default, and must be approved on the PC itself.
  Deny by default, allow by list.
- **Design:** the title bar and icons are generated from the artwork in
  `branding/`, so change the artwork and regenerate rather than editing by hand.

## Building

[docs/DEVELOPING.md](docs/DEVELOPING.md) has the steps for both apps, the
tests and the checks a pull request must pass. [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
explains how the pieces fit.

- **Both platforms:** a change to `ui/` or `core/` affects the Windows and the
  Linux app. Say in the pull request which you tried it on.
- **Keep it light.** MINNOWS is a small window for Muse. A new feature should
  fit that, and anything that needs a server, an account or an extra service
  probably belongs in a separate project.

Please follow the [code of conduct](CODE_OF_CONDUCT.md).

By contributing you agree that your contribution is licensed under the Apache
License 2.0, as the rest of the project is.
