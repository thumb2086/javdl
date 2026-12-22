#!/usr/bin/env node
// npm 啟動器：真正的工作由 Rust binary 執行。
// 平台 binary 由發佈流程放進 native/<platform>/。

import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const platform = `${process.platform}-${process.arch}`;
const binaryName = process.platform === "win32" ? "javdl.exe" : "javdl";
const binary = join(here, "..", "native", platform, binaryName);

if (!existsSync(binary)) {
  console.error(
    `找不到 ${platform} 的 javdl binary。請改用 GitHub Releases 的安裝包，或回報這個平台需要支援。`,
  );
  process.exit(1);
}

const result = spawnSync(binary, process.argv.slice(2), { stdio: "inherit" });
process.exit(result.status ?? 1);
