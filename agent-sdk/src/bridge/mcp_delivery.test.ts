import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { query, type SDKUserMessage } from "@anthropic-ai/claude-agent-sdk";
import { buildQueryOptions } from "./session_lifecycle.js";
import { AsyncQueue } from "./shared.js";

test("bundled settings and MCP require initialization while external runtimes keep argv delivery", async () => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "claude-rs-mcp-delivery-"));
  const peer = path.join(directory, "peer.cjs");
  await fs.writeFile(
    peer,
    `
const fs = require("node:fs");
require("node:readline").createInterface({ input: process.stdin }).on("line", line => {
  const message = JSON.parse(line);
  if (message.type !== "control_request" || message.request.subtype !== "initialize") return;
  fs.writeFileSync(process.env.DELIVERY_CAPTURE, JSON.stringify({ args: process.argv.slice(2), initialize: message.request }));
  const settings_applied = process.env.CONFIRM_SETTINGS === "yes" ? true : undefined;
  process.stdout.write(JSON.stringify({ type: "control_response", response: { subtype: "success", request_id: message.request_id, response: { commands: [], agents: [], models: [], mcp_servers_applied: true, settings_applied } } }) + "\\n");
});
`,
  );
  try {
    for (const mode of ["bundled", "external", "missing-confirmation"]) {
      const external = mode === "external";
      const capture = path.join(directory, `${mode}.json`);
      const input = new AsyncQueue<SDKUserMessage>();
      const options = buildQueryOptions({
        cwd: directory,
        resolvedSettings: {},
        launchSettings: {
          mcp_configs: [
            { docs: { command: "docs-mcp", env: { TOKEN: "transport-secret-sentinel" } } },
          ],
        },
        provisionalSessionId: crypto.randomUUID(),
        input,
        canUseTool: async () => ({ behavior: "deny", message: "unused" }),
        ...(external ? { claudeCodeExecutable: peer } : {}),
        enableSdkDebug: false,
        enableSpawnDebug: false,
        querySession: () => undefined,
      });
      assert.ok(options.disallowedTools.includes("SetGoal"));
      const active = query({
        prompt: input,
        options: {
          ...options,
          spawnClaudeCodeProcess: (spawnOptions) =>
            spawn(process.execPath, [peer, ...spawnOptions.args], {
              stdio: ["pipe", "pipe", "pipe"],
              env: {
                ...process.env,
                DELIVERY_CAPTURE: capture,
                CONFIRM_SETTINGS: mode === "bundled" ? "yes" : "no",
              },
              windowsHide: true,
            }),
        },
      });
      try {
        if (mode === "missing-confirmation") {
          await assert.rejects(active.initializationResult(), /did not confirm the settings/);
        } else {
          await active.initializationResult();
        }
        const result = JSON.parse(await fs.readFile(capture, "utf8"));
        assert.equal(JSON.stringify(result.args).includes("transport-secret-sentinel"), external);
        assert.deepEqual(result.initialize.mcpServers, external ? undefined : options.mcpServers);
        assert.deepEqual(result.initialize.settings, external ? undefined : options.settings);
        assert.equal(result.args.includes("--settings"), external);
      } finally {
        input.close();
        active.close();
      }
    }
  } finally {
    await fs.rm(directory, { recursive: true, force: true });
  }
});
