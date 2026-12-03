#!/usr/bin/env node
// Runs the pithio binary for this platform, installed by npm as one of the optional @pithio/<platform> packages.
"use strict";

const { spawnSync } = require("child_process");
const path = require("path");

const PACKAGES = {
  "win32 x64": "@pithio/win32-x64",
  "darwin arm64": "@pithio/darwin-arm64",
  "darwin x64": "@pithio/darwin-x64",
  "linux x64": "@pithio/linux-x64",
  "linux arm64": "@pithio/linux-arm64",
};

const key = `${process.platform} ${process.arch}`;
const pkg = PACKAGES[key];
if (!pkg) {
  console.error(`pithio: no prebuilt binary for ${key}; install from source with \`cargo install\``);
  process.exit(1);
}

let binary;
try {
  const dir = path.dirname(require.resolve(`${pkg}/package.json`));
  binary = path.join(dir, process.platform === "win32" ? "pithio.exe" : "pithio");
} catch {
  console.error(`pithio: the package ${pkg} is missing; reinstall without --no-optional (or --omit=optional)`);
  process.exit(1);
}

const result = spawnSync(binary, process.argv.slice(2), { stdio: "inherit" });
if (result.error) {
  console.error(`pithio: could not start ${binary}: ${result.error.message}`);
  process.exit(1);
}
process.exit(result.status === null ? 1 : result.status);
