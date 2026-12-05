import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";

const readJson = (file) => JSON.parse(readFileSync(file, "utf8"));
const sdk = "@anthropic-ai/claude-agent-sdk";
const locked = readJson("package-lock.json").packages;
const resolved = locked[`node_modules/${sdk}`].version;
assert.match(resolved, /^\d+\.\d+\.\d+(?:[-+][\w.+-]+)?$/, "expected an exact resolved SDK version");
for (const workspace of ["", "agent-sdk"]) {
  const manifest = workspace ? `${workspace}/package.json` : "package.json";
  assert.equal(readJson(manifest).dependencies[sdk], resolved, `${manifest} must pin SDK ${resolved}`);
  assert.equal(locked[workspace].dependencies[sdk], resolved, `stale SDK lock entry for ${manifest}`);
}
const bridgeSdk = locked[`agent-sdk/node_modules/${sdk}`];
if (bridgeSdk) {
  assert.equal(bridgeSdk.version, resolved, "the bridge must resolve the root SDK pin");
}
assert.ok(!existsSync("agent-sdk/package-lock.json"), "the npm workspace uses the root lockfile");

const paths = execFileSync("git", ["ls-files", "-z", "--", "*.rs", ":(exclude)third-party/**"], { encoding: "utf8" });
const missing = paths.split("\0").filter(Boolean).filter((path) => {
  const firstLine = readFileSync(path, "utf8").split(/\r?\n/, 1)[0];
  return firstLine !== "// SPDX-License-Identifier: Apache-2.0";
});
assert.deepEqual(missing, [], "first-party Rust files missing their SPDX header");
