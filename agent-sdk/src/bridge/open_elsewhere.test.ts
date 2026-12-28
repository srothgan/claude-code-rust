import assert from "node:assert/strict";
import { type ChildProcess, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { isSessionOpenElsewhere, trackClaudeCodeProcess } from "./open_elsewhere.js";

test("only a live foreign process registered for the session counts as open elsewhere", async (t) => {
  const profile = mkdtempSync(join(tmpdir(), "open-elsewhere-"));
  const previous = process.env.CLAUDE_CONFIG_DIR;
  process.env.CLAUDE_CONFIG_DIR = profile;
  const children: ChildProcess[] = [];
  const start = async () => {
    const child = spawn(process.execPath, ["-e", "process.stdin.resume()"], {
      stdio: ["pipe", "ignore", "ignore"],
      windowsHide: true,
    });
    children.push(child);
    await once(child, "spawn");
    return child;
  };
  const stop = async (child: ChildProcess) => {
    if (child.exitCode !== null || child.signalCode !== null) return;
    const exited = once(child, "exit");
    child.kill();
    await exited;
  };
  t.after(async () => {
    await Promise.all(children.map(stop));
    if (previous === undefined) delete process.env.CLAUDE_CONFIG_DIR;
    else process.env.CLAUDE_CONFIG_DIR = previous;
    rmSync(profile, { recursive: true, force: true });
  });

  assert.equal(await isSessionOpenElsewhere("saved"), false, "no registry directory");

  const directory = join(profile, "sessions");
  mkdirSync(directory);
  const foreign = await start();
  const register = (entry: Record<string, unknown>, name = `${foreign.pid}.json`) =>
    writeFileSync(join(directory, name), JSON.stringify(entry));

  writeFileSync(join(directory, "1.json"), "{ truncated");
  writeFileSync(join(directory, "2.json"), "null");
  register({ pid: foreign.pid, sessionId: "saved" }, `${foreign.pid}.secret.key`);
  assert.equal(await isSessionOpenElsewhere("saved"), false, "unrelated files");

  register({ pid: foreign.pid, sessionId: "saved", pidDomain: `${process.platform}:host` });
  assert.equal(await isSessionOpenElsewhere("saved"), true);
  assert.equal(await isSessionOpenElsewhere("other"), false);

  register({ pid: foreign.pid, sessionId: "saved" });
  assert.equal(await isSessionOpenElsewhere("saved"), true, "domain is optional");
  register({ pid: foreign.pid, sessionId: "saved", pidDomain: "another-os:host" });
  assert.equal(await isSessionOpenElsewhere("saved"), false, "foreign process ids");
  for (const pid of [0, -1, 1.5, "7", undefined]) {
    register({ pid, sessionId: "saved" });
    assert.equal(await isSessionOpenElsewhere("saved"), false, `invalid pid ${pid}`);
  }

  const own = await start();
  trackClaudeCodeProcess(own);
  register({ pid: own.pid, sessionId: "saved" });
  assert.equal(await isSessionOpenElsewhere("saved"), false, "this bridge's own process");

  register({ pid: foreign.pid, sessionId: "saved" });
  await stop(foreign);
  assert.equal(await isSessionOpenElsewhere("saved"), false, "stale registration");
});
