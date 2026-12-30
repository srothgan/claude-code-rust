import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import test from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./print-platform-matrix.mjs", import.meta.url));
const matrix = JSON.parse(execFileSync(process.execPath, [script], { encoding: "utf8" }));

test("every shipped platform builds on a pinned runner", () => {
  assert.ok(matrix.length > 0);
  for (const entry of matrix) {
    assert.ok(entry.runner, `${entry.package_dir} has no runner`);
    assert.doesNotMatch(entry.runner, /latest/);
  }
});

test("Windows assets keep the .exe suffix", () => {
  const asset = (dir) => matrix.find((entry) => entry.package_dir === dir).asset;
  assert.equal(asset("win32-x64-msvc"), "claude-code-rust-x86_64-pc-windows-msvc.exe");
  assert.equal(asset("linux-x64-gnu"), "claude-code-rust-x86_64-unknown-linux-gnu");
});
