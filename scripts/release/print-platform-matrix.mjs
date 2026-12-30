#!/usr/bin/env node
import { PLATFORM_PACKAGES } from "../shared/npm-package-config.mjs";

// GitHub Actions matrix for the release and nightly build and smoke jobs.
const matrix = PLATFORM_PACKAGES.map((entry) => ({
  runner: entry.runner,
  target: entry.rustTarget,
  package_dir: entry.dir,
  package_name: entry.packageName,
  exe: entry.binaryName,
  asset: `claude-code-rust-${entry.rustTarget}${entry.os.includes("win32") ? ".exe" : ""}`
}));

process.stdout.write(`${JSON.stringify(matrix)}\n`);
