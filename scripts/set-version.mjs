#!/usr/bin/env node
// 版本注入：以 git tag 作為唯一版本來源。
//
// 用法：
//   node scripts/set-version.mjs --tag v0.1.5
//   node scripts/set-version.mjs --version 0.1.5
//   node scripts/set-version.mjs --check        （檢查各檔案版本是否一致）
//
// 會更新：
//   Cargo.toml（[workspace.package] version）
//   rust/javdl-desktop/src-tauri/tauri.conf.json
//   rust/javdl-desktop/package.json 與 package-lock.json
//   packaging/npm/package.json
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const cargoToml = resolve(root, "Cargo.toml");
const tauriConf = resolve(root, "rust/javdl-desktop/src-tauri/tauri.conf.json");
const desktopPackage = resolve(root, "rust/javdl-desktop/package.json");
const desktopLock = resolve(root, "rust/javdl-desktop/package-lock.json");
const npmPackage = resolve(root, "packaging/npm/package.json");

const args = process.argv.slice(2);
function argValue(name) {
  const index = args.indexOf(name);
  return index >= 0 ? args[index + 1] : undefined;
}

const VERSION_RE = /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/;

function normalize(raw) {
  return String(raw ?? "").trim().replace(/^v/, "");
}

function readJson(file) {
  return JSON.parse(readFileSync(file, "utf8"));
}

function writeJson(file, data) {
  writeFileSync(file, `${JSON.stringify(data, null, 2)}\n`);
}

// ── 讀取目前版本 ───────────────────────────────────────────────

function cargoVersion() {
  const text = readFileSync(cargoToml, "utf8");
  const section = text.indexOf("[workspace.package]");
  if (section < 0) {
    throw new Error("Cargo.toml 找不到 [workspace.package]");
  }
  const match = /version\s*=\s*"([^"]+)"/.exec(text.slice(section));
  if (!match) {
    throw new Error("Cargo.toml 的 [workspace.package] 沒有 version");
  }
  return match[1];
}

function currentVersions() {
  const versions = {
    "Cargo.toml": cargoVersion(),
    "rust/javdl-desktop/src-tauri/tauri.conf.json": readJson(tauriConf).version,
    "rust/javdl-desktop/package.json": readJson(desktopPackage).version,
    "packaging/npm/package.json": readJson(npmPackage).version,
  };
  if (exists(desktopLock)) {
    versions["rust/javdl-desktop/package-lock.json"] =
      readJson(desktopLock).version;
  }
  return versions;
}

function exists(file) {
  try {
    readFileSync(file);
    return true;
  } catch {
    return false;
  }
}

// ── 模式 ─────────────────────────────────────────────────────

if (args.includes("--check")) {
  const versions = currentVersions();
  const unique = [...new Set(Object.values(versions))];
  for (const [file, version] of Object.entries(versions)) {
    console.log(`${version}\t${file}`);
  }
  if (unique.length !== 1) {
    console.error(`版本不一致: ${unique.join(", ")}`);
    process.exit(1);
  }
  console.log(`版本一致: ${unique[0]}`);
  process.exit(0);
}

const version = normalize(argValue("--tag") ?? argValue("--version"));

if (!version) {
  console.error("用法: node scripts/set-version.mjs --tag v0.1.5（或 --version 0.1.5／--check）");
  process.exit(1);
}

if (!VERSION_RE.test(version)) {
  console.error(`版本格式不正確: ${version}`);
  process.exit(1);
}

// ── 寫入 ─────────────────────────────────────────────────────

const before = currentVersions();

{
  const text = readFileSync(cargoToml, "utf8");
  const section = text.indexOf("[workspace.package]");
  const head = text.slice(0, section);
  const tail = text
    .slice(section)
    .replace(/version\s*=\s*"[^"]+"/, `version = "${version}"`);
  writeFileSync(cargoToml, head + tail);
}

{
  const text = readFileSync(tauriConf, "utf8");
  const patched = text.replace(/("version"\s*:\s*)"[^"]+"/, `$1"${version}"`);
  if (patched === text && before["rust/javdl-desktop/src-tauri/tauri.conf.json"] !== version) {
    throw new Error("tauri.conf.json 找不到 version 欄位");
  }
  writeFileSync(tauriConf, patched);
}

{
  const data = readJson(desktopPackage);
  data.version = version;
  writeJson(desktopPackage, data);
}

if (exists(desktopLock)) {
  const data = readJson(desktopLock);
  data.version = version;
  if (data.packages && data.packages[""]) {
    data.packages[""].version = version;
  }
  writeJson(desktopLock, data);
}

{
  const data = readJson(npmPackage);
  data.version = version;
  writeJson(npmPackage, data);
}

for (const [file, oldVersion] of Object.entries(before)) {
  console.log(`${file}: ${oldVersion} → ${version}`);
}
console.log(`版本已注入: ${version}`);
