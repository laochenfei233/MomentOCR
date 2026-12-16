#!/usr/bin/env node
// 构建 GPUI 截图渲染器并复制为 Tauri sidecar 文件名：
// src-tauri/binaries/moment-overlay-renderer-<target-triple>[.exe]
// 用法：node scripts/prepare-renderer.mjs [--release] [--target <triple>]
import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const isRelease = args.includes('--release');
const targetIndex = args.indexOf('--target');
const explicitTarget = targetIndex >= 0 ? args[targetIndex + 1] : undefined;

function hostTriple() {
  const out = execFileSync('rustc', ['-vV'], { encoding: 'utf8' });
  const match = out.match(/^host:\s*(\S+)/m);
  if (!match) throw new Error('无法从 rustc -vV 解析 host target triple');
  return match[1];
}

const host = hostTriple();
const target =
  explicitTarget ||
  process.env.TAURI_ENV_TARGET_TRIPLE ||
  process.env.CARGO_BUILD_TARGET ||
  host;

const profile = isRelease ? 'release' : 'debug';
const exe = target.includes('windows') ? '.exe' : '';
const cross = target !== host;
const cargoArgs = [
  'build',
  '--manifest-path',
  join(root, 'src-tauri', 'Cargo.toml'),
  '-p',
  'moment-renderer',
];
if (cross) cargoArgs.push('--target', target);
if (isRelease) cargoArgs.push('--release');

console.log(`[prepare-renderer] target=${target} profile=${profile}`);
execFileSync('cargo', cargoArgs, { cwd: root, stdio: 'inherit' });

const built = cross
  ? join(root, 'src-tauri', 'target', target, profile, `moment-renderer${exe}`)
  : join(root, 'src-tauri', 'target', profile, `moment-renderer${exe}`);
if (!existsSync(built)) {
  throw new Error(`渲染器构建产物不存在: ${built}`);
}
const outDir = join(root, 'src-tauri', 'binaries');
mkdirSync(outDir, { recursive: true });
const dest = join(outDir, `moment-overlay-renderer-${target}${exe}`);
copyFileSync(built, dest);
console.log(`[prepare-renderer] sidecar -> ${dest}`);
