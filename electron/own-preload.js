// Gives MINNOWS's own pages (the title bar and the Computer Access, setup and
// approval windows, all in ui/) the one call they make, under the name they
// already use, so each page stays the same file on every platform. The Muse
// page never gets this. What each page may ask for is checked in main.js.
const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('__TAURI_INTERNALS__', {
  invoke: async (command, args) => {
    const reply = await ipcRenderer.invoke('minnows', String(command), args || {});
    // A refusal arrives as its plain message, as the pages expect.
    if (!reply.ok) throw reply.error;
    return reply.result;
  },
});
