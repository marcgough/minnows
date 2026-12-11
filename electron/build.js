// Builds the installer for this system: the Computer Access helper first
// (cargo, release), then the Electron app around it (electron-builder).
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const exe = process.platform === 'win32' ? 'minnows-core.exe' : 'minnows-core';
const target = process.env.CARGO_TARGET_DIR || path.join(root, 'core', 'target');
const run = (cmd, args, cwd) => execFileSync(cmd, args, { cwd, stdio: 'inherit', shell: process.platform === 'win32' });

run('cargo', ['build', '--release', '--bin', 'minnows-core'], path.join(root, 'core'));
const out = path.join(__dirname, 'build', 'core');
fs.rmSync(out, { recursive: true, force: true });
fs.mkdirSync(out, { recursive: true });
fs.copyFileSync(path.join(target, 'release', exe), path.join(out, exe));
run('npx', ['electron-builder', '--publish', 'never', ...process.argv.slice(2)], __dirname);
