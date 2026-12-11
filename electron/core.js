// The link to Computer Access: starts the minnows-core helper and talks to it
// one JSON object per line (see core/src/bin/minnows-core.rs).

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const readline = require('node:readline');

const EXE = process.platform === 'win32' ? 'minnows-core.exe' : 'minnows-core';

// Where the helper is: beside the app once installed, or the developer's
// build (MINNOWS_CORE, or the usual cargo output folders).
function findHelper(app) {
  const candidates = [
    process.env.MINNOWS_CORE,
    process.resourcesPath && path.join(process.resourcesPath, EXE),
    process.env.CARGO_TARGET_DIR && path.join(process.env.CARGO_TARGET_DIR, 'release', EXE),
    process.env.CARGO_TARGET_DIR && path.join(process.env.CARGO_TARGET_DIR, 'debug', EXE),
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, '3oz-build', 'release', EXE),
    path.join(app.getAppPath(), '..', 'core', 'target', 'release', EXE),
    path.join(app.getAppPath(), '..', 'core', 'target', 'debug', EXE),
  ];
  return candidates.find((file) => file && fs.existsSync(file));
}

class Core {
  constructor(app, dir, onApproval) {
    this.next = 1;
    this.waiting = new Map();
    this.error = null;
    const exe = findHelper(app);
    if (!exe) {
      this.error = 'Computer Access is not installed with this copy of MINNOWS.';
      return;
    }
    this.child = spawn(exe, ['--dir', dir], { stdio: ['pipe', 'pipe', 'inherit'], windowsHide: true });
    this.child.on('error', (err) => { this.error = `Computer Access could not start: ${err.message}`; });
    this.child.on('exit', () => {
      this.error = this.error || 'Computer Access stopped.';
      for (const { reject } of this.waiting.values()) reject(new Error(this.error));
      this.waiting.clear();
    });
    readline.createInterface({ input: this.child.stdout }).on('line', (line) => {
      let message;
      try { message = JSON.parse(line); } catch { return; }
      if (message.event === 'approval') {
        onApproval(Boolean(message.show));
        return;
      }
      const waiter = this.waiting.get(message.id);
      if (!waiter) return;
      this.waiting.delete(message.id);
      if (message.ok) waiter.resolve(message.result);
      else waiter.reject(new Error(message.error));
    });
  }

  call(cmd, args = {}) {
    if (this.error || !this.child) return Promise.reject(new Error(this.error));
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.waiting.set(id, { resolve, reject });
      this.child.stdin.write(`${JSON.stringify({ id, cmd, args })}\n`);
    });
  }

  stop() {
    // Closing its input ends the helper, and with it Computer Access.
    if (this.child) this.child.stdin.end();
  }
}

module.exports = { Core };
