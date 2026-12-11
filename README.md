# MINNOWS

**Brings Muse to Windows and Linux.** A small, useful desktop app for Muse.
Home: <https://minnows.dev>

**Unofficial.** MINNOWS is an independent open source project. It is not made by,
affiliated with, endorsed by or sponsored by Meta. "Muse" and "Meta" are
trademarks of their owner and are used here only to say what the app works with.

## Download

- **Windows 10 and 11:** the installer from the
  [latest release](https://github.com/marcgough/minnows/releases/latest).
- **Linux (preview):** an AppImage or a `.deb` from the
  [Linux releases](https://github.com/marcgough/minnows/releases?q=linux).
  Tested on Ubuntu 24.04 with X11.

The installers are not code-signed yet. On Windows, SmartScreen may say
"Windows protected your PC": click **More info**, then **Run anyway**.

## What it does

MINNOWS opens the Muse website in its own desktop window, so it behaves like an
app instead of a browser tab.

- Its own window, taskbar entry and tray icon
- Closing the window keeps it running in the tray (Quit is in the tray menu)
- Keep on top, in the tray menu
- `Alt+Shift+Space` shows or hides the window from anywhere
- Only one copy runs; opening it again brings the first one forward
- You stay signed in between launches
- Links open in your usual browser; Muse's own sign-in stays in the app

## Sign-in and privacy

- You sign in on the Muse website itself, with your existing account, exactly
  as you would in a browser.
- MINNOWS never sees, reads or stores your password.
- Your sign-in cookies stay on your PC, in the app's own browser profile
  (`%LOCALAPPDATA%\dev.minnows.desktop` on Windows, `~/.config` on Linux).
  Settings from the first Windows releases, made under the name 3oz, are moved
  there automatically.
- MINNOWS collects nothing and sends nothing anywhere. It has no server.
- The website is given no access to the app's own commands or to your files.
  Computer Access (below) is separate, off by default, and controlled only from
  MINNOWS's own window.

## Computer Access (optional)

Off by default. Once set up, your own Muse can reach folders you choose on
this PC. Open it from **Computer Access** in the app's title bar, or from the
tray menu. Setup is three steps:

1. **Choose folders** to share.
2. **Copy the setup message** and send it to Muse in a chat.
3. **Paste Muse's reply.** MINNOWS picks the key out of it and turns Computer Access
   on.

- **Deny by default.** It is a file server (SFTP). There is no command line.
  Anything not explicitly allowed is refused before any question is asked.
- **Commands only from your list.** You can list named commands (for example
  `git status`, or a project's test command), each tied to a shared folder.
  Muse runs one with `ssh <address> run <name>`; `list` shows what is there.
  Each is started as a program on its own, never through a shell, so nothing
  can be chained onto it.
- **Three levels of approval.** Each command either runs without asking, asks
  once per session, or asks every time. A command that lets Muse add its own
  arguments asks every time, showing them. Folders can ask before files are changed.
- **You approve on the PC.** A small window shows the exact command, every
  argument, and the folder. It cannot be answered from the chat. No answer in
  two minutes means no, and a refused request is not asked again straight away.
- **Screenshots, if you turn them on.** `ssh <address> screenshot` returns a
  PNG of the screen. Off by default; MINNOWS keeps no copy. Windows only for
  now.
- **Only folders you add.** Nothing else on the PC has a path. Shortcuts and
  links inside a shared folder cannot lead outside it.
- **Read only unless you say otherwise.** Per folder, you can allow adding and
  changing files, freely or after asking you. Deleting is never allowed, and a
  shared folder itself cannot be moved. In a folder set to change freely, an
  existing file can be replaced, so choose "ask me first" where that matters.
- **Changes plus commands means code.** If Muse can change files in a folder,
  a command run there can end up running what Muse wrote (a script, a git hook,
  a package.json entry). So such a command asks every time, with that warning,
  and a listed program may not live inside any shared folder.
- **Private network only.** It listens on your Tailscale address, not the
  internet, and refuses callers from anywhere else. Without Tailscale it is
  reachable only from the PC itself.
- **Only keys you add.** No passwords. You paste in the public key Muse gives
  you; anything else is refused.
- **Screenshots ask every time** when set to "ask me first". "Without asking"
  lets Muse take one whenever it likes, so use it only when you mean it.
- **Limits.** At most five questions wait in line, each for two minutes; after
  a no, requests of that kind are refused for 30 seconds; at most 16
  connections and four running commands at once.
- **You can see what happened.** Every listing, read, write, command, approval
  and refusal is shown in the Computer Access window and added to a log file
  (`audit-log.jsonl` in the app's settings folder) that MINNOWS only ever adds
  to. Past 10 MB it starts a new file and keeps the previous one.

Not built yet: sharing an email program, running Computer Access as a separate
limited Windows user, and Windows notifications for approvals.

Windows may ask once whether to let MINNOWS accept connections; that is the
firewall prompt for this feature. On Linux, sign in to Tailscale with
`sudo tailscale up`.

## Status

Early. Working: the window, tray, hotkey, single-instance behaviour, links and
sign-in, and Computer Access, on Windows and (as a preview) Linux. Planned
next: desktop notifications, start with Windows, signed installers and
automatic updates. See [CHANGELOG.md](CHANGELOG.md) for what changed in each
release.

## Building on MINNOWS

MINNOWS is open source and contributions are welcome.

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): how it is built: the Windows
  (Tauri) and Linux (Electron) apps, the shared pages, and the Computer Access
  engine.
- [docs/DEVELOPING.md](docs/DEVELOPING.md): building, running and testing
  both apps, and regenerating the title bar.
- [docs/RELEASING.md](docs/RELEASING.md): how releases are made.
- [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

Quick start for the Windows app (needs Rust, Node.js and pnpm):

```powershell
pnpm install
```

```powershell
pnpm dev
```

## Security

Please report security problems privately, as [SECURITY.md](SECURITY.md)
explains.

## Licence

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE), which also
lists the fonts and icons MINNOWS includes and their licences.
