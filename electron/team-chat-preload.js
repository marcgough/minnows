// Team Chat panel: the bridge between the bundled Team Chat client
// (ui/team-chat.html, the standalone Team Chat page, which also runs on its own)
// and the Electron host.
//
// The client knows nothing about MINNOWS. It switches between its full view
// and its docked strip by toggling the "docked" class on <body>, and its
// resting state inside MINNOWS is the strip. This preload starts the client
// docked, watches that class, and tells the main process whenever it
// changes, so the main process can resize the panel view to match. It also
// measures the strip's real height, so the docked view fits it exactly.
//
// It exposes nothing to the page and keeps no credentials: the client's own
// settings panel (localStorage) still holds the Zulip server URL and bot
// key, as in the standalone prototype.
const { ipcRenderer } = require('electron');

// Until the panel reports its real strip height.
const STRIP_FALLBACK_HEIGHT = 136;

function stripHeight() {
  const strip = document.querySelector('.dock-strip');
  return strip ? strip.offsetHeight : STRIP_FALLBACK_HEIGHT;
}

function report() {
  const docked = document.body.classList.contains('docked');
  ipcRenderer.invoke('minnows', 'teamchat_mode', {
    docked,
    stripHeight: docked ? stripHeight() : STRIP_FALLBACK_HEIGHT,
  }).catch(() => {});
}

// Start docked: the panel's resting state is the strip. The client's own
// refresh flow fills the dock tabs, so adding the class is enough.
function startDocked() {
  document.body.classList.add('docked');
  report();
  // From here on, the client's own Expand / Dock buttons drive the mode.
  new MutationObserver(() => report()).observe(document.body, {
    attributes: true,
    attributeFilter: ['class'],
  });
}

if (document.body) startDocked();
else document.addEventListener('DOMContentLoaded', startDocked, { once: true });
