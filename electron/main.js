// MINNOWS on Electron: one window holding MINNOWS's own title bar on top and
// the Muse website underneath, the same layout as the Windows (Tauri) app.
//
// Electron brings its own Chromium, so Muse signs in on Linux too (Meta
// refuses the web view Linux gives apps). The title bar is the same file as
// on Windows (ui/bar.html). The Muse page gets no access to this app: no
// preload script, a sandbox, and its own saved sign-in (partition).
//
// Computer Access runs in a helper process (core/, see core.js); its windows
// are the same pages as on Windows (ui/settings.html, guide.html, approve.html).

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const {
  app, BaseWindow, BrowserWindow, WebContentsView, Menu, Tray, dialog, globalShortcut, ipcMain,
  nativeImage, shell,
} = require('electron');
const { Core } = require('./core');

const HOME_URL = 'https://muse.ai/';
const BAR_HEIGHT = 73;
// Installed, the pages and icons sit in the app's resources folder; from a
// checkout, they are the repository's own.
const UI = app.isPackaged ? path.join(process.resourcesPath, 'ui') : path.join(__dirname, '..', 'ui');
const ICONS = app.isPackaged
  ? path.join(process.resourcesPath, 'icons')
  : path.join(__dirname, '..', 'src-tauri', 'icons');
const PRELOAD = path.join(__dirname, 'own-preload.js');
const CHAT_PRELOAD = path.join(__dirname, 'team-chat-preload.js');
// Team Chat's client: the standalone Team Chat page, kept
// in ui/ with MINNOWS's other pages (see electron/team-chat-preload.js).
const CHAT_FILE = path.join(UI, 'team-chat.html');
// The same settings folder as the Windows (Tauri) app, so what is shared,
// the keys and the audit log carry over.
const SETTINGS_DIR = path.join(app.getPath('appData'), 'dev.minnows.desktop');
const TAILSCALE_APP = 'C:\\Program Files\\Tailscale\\tailscale-ipn.exe';
const TAILSCALE_SIGNUP = 'https://login.tailscale.com/start';
const TAILSCALE_DOWNLOAD = process.platform === 'win32'
  ? 'https://tailscale.com/download/windows'
  : 'https://tailscale.com/download/linux';

// Sites Muse's own sign-in may open in a pop-up; anything else opens in the
// person's browser.
const SIGN_IN_HOSTS = [/(^|\.)muse\.ai$/, /(^|\.)meta\.ai$/, /(^|\.)meta\.com$/, /(^|\.)facebook\.com$/];

// Present as the Chrome it is, without Electron's extra name tokens.
app.userAgentFallback = app.userAgentFallback
  .replace(/\sElectron\/\S+/, '')
  .replace(new RegExp(`\\s${app.getName()}\\/\\S+`), '');

let win = null;
let bar = null;
let site = null;
let chat = null;
let tray = null;
let pinned = false;
let quitting = false;
let core = null;
// Team Chat: off until turned on from the tray menu, and the choice is
// remembered. Its resting state is the docked strip; expanded is the full
// client. The strip's height comes from the panel itself (see
// team-chat-preload.js); 136 is the fallback until it reports.
const CHAT_SETTINGS = path.join(SETTINGS_DIR, 'team-chat.json');
let chatVisible = false;
let chatExpanded = false;
let chatDockedHeight = 136;
// MINNOWS's own windows, by name: settings, guide, approval.
const own = {};

function chatHeight(bounds) {
  if (!chatVisible) return 0;
  if (chatExpanded) return Math.max(320, Math.floor(bounds.height * 0.55));
  return chatDockedHeight;
}

function layout() {
  if (!win) return;
  const { width, height } = win.getContentBounds();
  const ch = chatHeight({ width, height });
  bar.setBounds({ x: 0, y: 0, width, height: BAR_HEIGHT });
  site.setBounds({ x: 0, y: BAR_HEIGHT, width, height: Math.max(0, height - BAR_HEIGHT - ch) });
  if (chat) chat.setBounds({ x: 0, y: height - ch, width, height: ch });
}

function loadChatVisible() {
  try {
    return JSON.parse(fs.readFileSync(CHAT_SETTINGS, 'utf8')).visible === true;
  } catch {
    return false;
  }
}

function setChatVisible(visible) {
  chatVisible = visible;
  try {
    fs.writeFileSync(CHAT_SETTINGS, JSON.stringify({ visible }));
  } catch (error) {
    console.error(`MINNOWS: could not save the Team Chat setting: ${error.message}`);
  }
  if (visible && !chat) createChat();
  layout();
}

// Team Chat: a bottom-docked strip (the client's own docked view) that
// expands to the full client. It is made only once Team Chat is turned on,
// so nothing loads or connects before then. It gets no access to the Muse
// page and talks to the main process only through its preload (see
// team-chat-preload.js), which reports the docked/expanded mode. Links open
// in the browser, as in MINNOWS's own windows.
function createChat() {
  chat = new WebContentsView({
    webPreferences: { preload: CHAT_PRELOAD, contextIsolation: true, sandbox: true },
  });
  win.contentView.addChildView(chat);
  chat.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  chat.webContents.on('will-navigate', (event) => event.preventDefault());
  chat.webContents.loadFile(CHAT_FILE);
}

function showMain() {
  if (!win) return;
  if (win.isMinimized()) win.restore();
  win.show();
  win.focus();
  site.webContents.focus();
}

// Hotkey: bring the window forward, or tuck it away if it is in front.
function toggleMain() {
  if (win && win.isVisible() && win.isFocused()) win.hide();
  else showMain();
}

function createWindow() {
  win = new BaseWindow({
    title: 'MINNOWS',
    width: 1100,
    height: 780,
    minWidth: 420,
    minHeight: 520,
    // No system title bar: MINNOWS draws its own (ui/bar.html).
    frame: false,
    icon: path.join(ICONS, '128x128.png'),
    show: false,
  });

  bar = new WebContentsView({
    webPreferences: { preload: PRELOAD, contextIsolation: true, sandbox: true },
  });
  site = new WebContentsView({
    webPreferences: { partition: 'persist:muse', contextIsolation: true, sandbox: true },
  });
  win.contentView.addChildView(site);
  win.contentView.addChildView(bar);

  if (chatVisible) createChat();
  layout();
  win.on('resize', layout);

  // The bar's empty space moves the window, as a title bar does; its buttons
  // stay buttons.
  bar.webContents.on('dom-ready', () => {
    bar.webContents.insertCSS('body { -webkit-app-region: drag; } button { -webkit-app-region: no-drag; }');
  });
  bar.webContents.loadFile(path.join(UI, 'bar.html'));

  site.webContents.setWindowOpenHandler(({ url }) => {
    try {
      const host = new URL(url).hostname;
      if (SIGN_IN_HOSTS.some((re) => re.test(host))) return { action: 'allow' };
    } catch { /* not a URL: refuse below */ }
    if (/^https?:\/\//.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  site.webContents.loadURL(HOME_URL);

  // Show the window once the title bar has drawn.
  bar.webContents.once('did-finish-load', () => win.show());

  // Closing keeps MINNOWS running in the tray; Quit is in the tray menu.
  win.on('close', (event) => {
    if (!quitting) {
      event.preventDefault();
      win.hide();
    }
  });
}

// One of MINNOWS's own windows: open it, or bring it forward if it is open.
function ownWindow(name, file, options, hash) {
  const existing = own[name];
  if (existing && !existing.isDestroyed()) {
    if (hash) existing.webContents.executeJavaScript(`location.hash = ${JSON.stringify(hash)}`);
    if (existing.isMinimized()) existing.restore();
    existing.show();
    existing.focus();
    return existing;
  }
  const window = new BrowserWindow({
    icon: path.join(ICONS, '128x128.png'),
    autoHideMenuBar: true,
    ...options,
    webPreferences: { preload: PRELOAD, contextIsolation: true, sandbox: true },
  });
  window.setMenuBarVisibility(false);
  // These pages stay MINNOWS's own: links open in the browser, nothing else loads.
  window.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  window.webContents.on('will-navigate', (event) => event.preventDefault());
  window.loadFile(path.join(UI, file), hash ? { hash } : {});
  own[name] = window;
  return window;
}

function openSettings() {
  ownWindow('settings', 'settings.html', {
    title: 'MINNOWS Computer Access', width: 680, height: 820, minWidth: 520, minHeight: 520,
  });
}

function openGuide(page) {
  const hash = page === 'screenshots' ? 'screenshots' : 'tailscale';
  ownWindow('guide', 'guide.html', {
    title: 'MINNOWS setup', width: 560, height: 760, minWidth: 460, minHeight: 480,
  }, hash);
}

// The approval window exists from the start, hidden, and comes forward only
// when there is a question. Closing it is a no; it stays for the next one.
function createApproval() {
  const window = ownWindow('approval', 'approve.html', {
    title: 'MINNOWS: approve?', width: 540, height: 500, resizable: false, maximizable: false,
    minimizable: false, alwaysOnTop: true, show: false, center: true,
  });
  window.on('close', (event) => {
    if (quitting) return;
    event.preventDefault();
    window.hide();
    core.call('deny_current').catch(() => {});
  });
  // If the window is ever lost (a crash, or the desktop removing it), the
  // question it held is a no, and a fresh window waits for the next one.
  window.on('closed', () => {
    if (quitting) return;
    core.call('deny_current').catch(() => {});
    createApproval();
  });
  window.webContents.on('render-process-gone', () => {
    if (!window.isDestroyed()) window.destroy();
  });
}

function showApproval(show) {
  const window = own.approval;
  if (!window || window.isDestroyed()) return;
  if (show) {
    window.center();
    window.show();
    window.focus();
    window.flashFrame(true);
  } else {
    window.hide();
  }
}

// What the title bar's lights show. With no helper, only Pin can be on.
async function barState() {
  const lights = await core.call('lights').catch(() => null);
  return {
    pinned,
    sharing: Boolean(lights && lights.access),
    tailscale: Boolean(lights && lights.tailscale),
    screenshots: Boolean(lights && lights.screenshots),
  };
}

function start(file, args = []) {
  return new Promise((resolve, reject) => {
    const child = spawn(file, args, { detached: true, stdio: 'ignore' });
    child.once('error', reject);
    child.once('spawn', () => { child.unref(); resolve(); });
  });
}

// The title bar's buttons.
async function barAction(action) {
  switch (action) {
    case 'pin':
      pinned = !pinned;
      win.setAlwaysOnTop(pinned);
      break;
    case 'min':
      win.minimize();
      break;
    case 'max':
      if (win.isMaximized()) win.unmaximize();
      else win.maximize();
      break;
    case 'close':
      win.hide();
      break;
    case 'local':
      openSettings();
      break;
    case 'tailscale':
    case 'screenshots':
      openGuide(action);
      break;
    // 'drag' is done by the window itself (see insertCSS above); 'state'
    // only asks what to show.
    default:
      break;
  }
  return barState();
}

// The setup window's buttons.
async function guideOpen(what) {
  switch (what) {
    case 'guide':
      openGuide('tailscale');
      return null;
    case 'files':
      openSettings();
      return null;
    case 'download':
      await shell.openExternal(TAILSCALE_DOWNLOAD);
      return null;
    case 'signup':
      await shell.openExternal(TAILSCALE_SIGNUP);
      return null;
    case 'tailscale':
      if (process.platform === 'win32') {
        if (!fs.existsSync(TAILSCALE_APP)) throw new Error('Tailscale is not installed yet.');
        await start(TAILSCALE_APP);
        return null;
      }
      // Linux has no Tailscale window; it signs in from a terminal.
      throw new Error('Open a terminal and run: sudo tailscale up');
    default:
      throw new Error('not available here');
  }
}

// What each of MINNOWS's own pages may ask for. The Muse page has no preload,
// so it cannot ask at all; this list keeps each window to its own job.
const ALLOWED = {
  bar: ['bar_action'],
  chat: ['teamchat_mode'],
  settings: [
    'la_status', 'la_set_enabled', 'la_add_folder', 'la_remove_folder', 'la_set_writable',
    'la_add_key', 'la_remove_key', 'la_add_command', 'la_remove_command', 'la_set_command_tier',
    'la_set_screenshots', 'la_set_every_time', 'la_forget_session', 'la_open_log', 'la_guide_open',
  ],
  guide: ['la_status', 'la_set_screenshots', 'la_guide_open'],
  approval: ['ap_pending', 'ap_answer'],
};

// The same names as the Windows app's commands, passed on to the helper.
const PASSED_ON = {
  la_status: 'status', la_set_enabled: 'set_enabled', la_remove_folder: 'remove_folder',
  la_set_writable: 'set_writable', la_add_key: 'add_key', la_remove_key: 'remove_key',
  la_add_command: 'add_command', la_remove_command: 'remove_command',
  la_set_command_tier: 'set_command_tier', la_set_screenshots: 'set_screenshots',
  la_set_every_time: 'set_every_time', la_forget_session: 'forget_session',
  ap_pending: 'pending', ap_answer: 'answer',
};

function whoIsAsking(sender) {
  if (bar && sender === bar.webContents) return 'bar';
  if (chat && sender === chat.webContents) return 'chat';
  return Object.keys(own).find((name) => own[name] && !own[name].isDestroyed()
    && own[name].webContents === sender);
}

async function handle(who, command, args) {
  if (command === 'bar_action') return barAction(String(args.action));
  if (command === 'teamchat_mode') {
    // The panel reports its own docked/expanded mode (see
    // team-chat-preload.js); the main process just resizes to match.
    chatExpanded = !args.docked;
    if (typeof args.stripHeight === 'number' && args.stripHeight > 0) {
      chatDockedHeight = args.stripHeight;
    }
    layout();
    return { expanded: chatExpanded };
  }
  if (command === 'la_guide_open') return guideOpen(String(args.what));
  if (command === 'la_add_folder') {
    const picked = await dialog.showOpenDialog(own.settings, {
      title: 'Choose a folder to share with Muse', properties: ['openDirectory'],
    });
    if (picked.canceled || !picked.filePaths.length) return core.call('status');
    return core.call('add_folder', { path: picked.filePaths[0] });
  }
  if (command === 'la_open_log') {
    const file = await core.call('log_file');
    if (!fs.existsSync(file)) throw new Error('Nothing has been recorded yet.');
    const failed = await shell.openPath(file);
    if (failed) throw new Error(`Could not open the log: ${failed}`);
    return null;
  }
  return core.call(PASSED_ON[command], args);
}

ipcMain.handle('minnows', async (event, command, args) => {
  const who = whoIsAsking(event.sender);
  if (!who || !ALLOWED[who].includes(command)) return { ok: false, error: 'not available here' };
  try {
    return { ok: true, result: await handle(who, command, args || {}) };
  } catch (err) {
    return { ok: false, error: err && err.message ? err.message : String(err) };
  }
});

function createTray() {
  const icon = nativeImage.createFromPath(path.join(ICONS, 'tray.png'));
  tray = new Tray(icon);
  tray.setToolTip('MINNOWS');
  tray.setContextMenu(Menu.buildFromTemplate([
    { label: 'Open MINNOWS', click: showMain },
    {
      label: 'Team Chat',
      type: 'checkbox',
      checked: chatVisible,
      click: (item) => setChatVisible(item.checked),
    },
    { label: 'Reload', click: () => site.webContents.reload() },
    { label: 'Back to start page', click: () => { site.webContents.loadURL(HOME_URL); showMain(); } },
    { type: 'separator' },
    { label: 'Computer Access...', click: openSettings },
    { type: 'separator' },
    { label: 'Quit', click: () => { quitting = true; app.quit(); } },
  ]));
  tray.on('click', showMain);
}

// A second launch brings the first one forward instead of starting again.
if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.on('second-instance', showMain);
  app.whenReady().then(() => {
    Menu.setApplicationMenu(null);
    fs.mkdirSync(SETTINGS_DIR, { recursive: true });
    core = new Core(app, SETTINGS_DIR, showApproval);
    chatVisible = loadChatVisible();
    if (core.error) console.error(`MINNOWS: ${core.error}`);
    createWindow();
    createApproval();
    createTray();
    // Alt+Shift+Space shows or hides the window from anywhere. If another
    // program owns it, carry on without it.
    if (!globalShortcut.register('Alt+Shift+Space', toggleMain)) {
      console.error('MINNOWS: could not register Alt+Shift+Space');
    }
  });
  app.on('before-quit', () => { quitting = true; });
  app.on('will-quit', () => {
    globalShortcut.unregisterAll();
    if (core) core.stop();
  });
  // Keep running in the tray with no window open.
  app.on('window-all-closed', () => {});
}
