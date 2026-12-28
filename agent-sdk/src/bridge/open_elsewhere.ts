import type { ChildProcess } from "node:child_process";
import { readdir, readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { asRecordOrNull } from "./shared.js";

/**
 * Claude Code registers each running session as `sessions/<pid>.json` in its config directory.
 * The format is undocumented, so every read is best effort: anything missing or unfamiliar means
 * "not open elsewhere" and never holds up a resume.
 */

const ownProcesses = new Set<number>();

/** SDK sessions register themselves too, so this bridge's own processes must not count. */
export function trackClaudeCodeProcess(child: ChildProcess): void {
  const { pid } = child;
  if (pid === undefined) return;
  ownProcesses.add(pid);
  child.once("exit", () => ownProcesses.delete(pid));
}

function isRunning(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

async function registersSession(path: string, sessionId: string): Promise<boolean> {
  try {
    const entry = asRecordOrNull(JSON.parse(await readFile(path, "utf8")));
    if (entry?.sessionId !== sessionId) return false;
    const { pid, pidDomain } = entry;
    if (typeof pid !== "number" || !Number.isInteger(pid) || pid <= 0) return false;
    // A config directory shared with WSL also lists processes whose ids mean nothing here.
    if (typeof pidDomain === "string" && !pidDomain.startsWith(`${process.platform}:`)) {
      return false;
    }
    return !ownProcesses.has(pid) && isRunning(pid);
  } catch {
    return false;
  }
}

export async function isSessionOpenElsewhere(sessionId: string): Promise<boolean> {
  const directory = join(process.env.CLAUDE_CONFIG_DIR || join(homedir(), ".claude"), "sessions");
  // Only `<pid>.json` is a registration; the `.key` files beside it are credentials.
  const names = await readdir(directory).catch(() => []);
  const matches = await Promise.all(
    names
      .filter((name) => /^\d+\.json$/.test(name))
      .map((name) => registersSession(join(directory, name), sessionId)),
  );
  return matches.includes(true);
}
