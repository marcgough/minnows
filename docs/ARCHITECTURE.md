# How MINNOWS is built

MINNOWS puts the Muse website in a desktop window with its own title bar, tray
icon and hotkey, and adds Computer Access: an optional, deny-by-default file
server that lets the user's own Muse reach folders they choose.

There are two apps around the same pages and the same engine:

| | Windows | Linux |
|---|---|---|
| Shell | Tauri 2, in `src-tauri/` | Electron, in `electron/` |
| Web engine | WebView2 (part of Windows) | Chromium (inside Electron) |
| Computer Access | `core/` linked in as a Rust library | `core/` run as a helper process |
| Installer | NSIS `.exe` | AppImage and `.deb` |

Windows uses Tauri because it is small (about 2 MB) and WebView2 is already on
every Windows 10 and 11 PC. Linux uses Electron because Meta's sign-in refuses
the WebKitGTK engine Tauri gets on Linux; Electron brings its own Chromium.
The Electron app also builds and runs on Windows (`MINNOWS (Electron)`), which
is useful for testing but is not what we ship there.

## Repository layout

```
core/          Computer Access engine (Rust crate minnows-core), shared by both apps
  src/lib.rs        State: settings, folders, keys, commands, the audit log
  src/server.rs     SSH/SFTP listener (russh), on the Tailscale address only
  src/sftp.rs       file operations, confined to shared folders
  src/paths.rs      path checks: nothing outside a shared folder has a path
  src/commands.rs   listed commands, started without a shell
  src/approvals.rs  the queue of questions waiting for the user
  src/config.rs     what is saved in local-access.json
  src/bin/minnows-core.rs   the helper the Electron app runs (JSON over stdin/stdout)
src-tauri/     Windows app (Tauri)
  src/main.rs       window, title bar, tray, hotkey, single instance
  src/links.rs      which links stay in the app, open in the browser, or open a sign-in pop-up
  src/local_access/ Computer Access windows and commands
  capabilities/     which window may call which command
electron/      Linux app (Electron)
  main.js           window, title bar, tray, hotkey, links, IPC allow-list
  core.js           starts and talks to the minnows-core helper
  own-preload.js    gives MINNOWS's own pages their one call
  build.js          builds the helper, then the installer
ui/            MINNOWS's own pages, shared by both apps
  bar.html          the title bar (generated, see branding/)
  settings.html     the Computer Access window
  guide.html        Tailscale and screenshots setup
  approve.html      the approval question
branding/      the artwork and the script that generates the title bar
site/          the minnows.dev website (static HTML)
docs/          this documentation
```

## The window

The main window has no system title bar. It holds two views:

1. **The title bar** (`ui/bar.html`, 73 pixels high): the logo, Computer
   Access, Tailscale, Screenshots and the window buttons. It is the only view
   allowed to call `bar_action`.
2. **The Muse website** (`https://muse.ai/`), filling the rest. It gets no
   access to the app at all: no Tauri capability on Windows, and no preload, a
   sandbox and its own saved session (`persist:muse`) on Linux.

Closing the window hides it; the app keeps running in the tray. Quit is in the
tray menu, as is Keep on top. `Alt+Shift+Space` shows or hides the window, and
a second launch brings the first one forward.

## Links and sign-in

Every navigation and new-window request from the Muse page is sorted into one
of three:

- **A Muse page** (`muse.ai`, `*.muse.ai`, `agent.meta.ai`): stays in the app.
- **A sign-in**: a genuine OAuth authorize request (`client_id` with
  `response_type`, or with `redirect_uri` on an authorize path) opens in a real
  pop-up window that shares the app's session, with `window.opener` set. When
  the pop-up comes back to a Muse URL, the main window is sent to that exact
  URL so Muse receives the code, and the pop-up closes.
- **Anything else**: opens in the system browser. Nothing is swallowed
  silently.

On Windows this is `src-tauri/src/links.rs`. On Linux, Electron's own pop-up
handling covers sign-in, limited to Meta's sign-in hosts (`SIGN_IN_HOSTS` in
`electron/main.js`); everything else goes to the browser.

## Computer Access

The engine is `core/` and is the same code on both platforms. It is an SSH
server that offers SFTP and a short list of named commands, and nothing else:
there is no shell.

- **Deny by default.** Off until turned on; nothing is shared until a folder is
  added; nobody connects until a public key is added; nothing runs that is not
  on the list.
- **Private network only.** It listens on the PC's Tailscale address (or only
  on the PC itself without Tailscale) and refuses callers from anywhere else.
- **Questions are answered on the PC.** Anything that needs a yes goes to the
  approval window (`ui/approve.html`), never to the chat. No answer in two
  minutes is a no.
- **Everything is logged** to `audit-log.jsonl` in the settings folder, which
  is only ever added to.

The user-facing rules are in the [README](../README.md#computer-access-optional)
and what counts as a security problem is in [SECURITY.md](../SECURITY.md).

**On Windows** `src-tauri/src/local_access/` calls `minnows_core::State`
directly, and each window may call only its own commands
(`src-tauri/capabilities/`).

**On Linux** `electron/core.js` starts `minnows-core --dir <settings folder>`
and talks to it one JSON object per line:

```
→ {"id": 1, "cmd": "status", "args": {}}
← {"id": 1, "ok": true, "result": {...}}
← {"event": "approval", "show": true}
```

`electron/main.js` checks every call against an allow-list per window
(`ALLOWED`), so each page can ask only for what it needs.

## The shared pages

The pages in `ui/` are the same files in both apps. They call
`window.__TAURI_INTERNALS__.invoke(command, args)`. In Tauri that is Tauri's
own call; in Electron, `own-preload.js` provides the same function and passes
it to the main process. Command names are the same on both
(`la_status`, `ap_answer` and so on).

## Settings

Both apps use a settings folder named `dev.minnows.desktop`:

- Windows: `%APPDATA%\dev.minnows.desktop`, with the Muse sign-in in
  `%LOCALAPPDATA%\dev.minnows.desktop`.
- Linux: `~/.config/dev.minnows.desktop`.

It holds `local-access.json` (folders, keys, commands, choices), the
Computer Access host key, and the audit log. Settings from the first releases,
made under the name 3oz (`com.threeoz.desktop`), are moved across once on
Windows.

## Content security

On Windows, Tauri's content security policy (`src-tauri/tauri.conf.json`)
allows the app's own pages to load only their own files and call only the app.
On Linux, the own pages run sandboxed with context isolation and cannot
navigate away (`ownWindow` in `electron/main.js`). Neither affects the Muse
page, which is an external site.
