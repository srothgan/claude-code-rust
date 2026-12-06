import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { query, type SDKUserMessage } from "@anthropic-ai/claude-agent-sdk";
import { buildQueryOptions } from "./session_lifecycle.js";
import { AsyncQueue } from "./shared.js";

test("bundled MCP configuration uses initialize while an external runtime keeps argv delivery", async () => {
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
  process.stdout.write(JSON.stringify({ type: "control_response", response: { subtype: "success", request_id: message.request_id, response: { commands: [], agents: [], models: [], mcp_servers_applied: true } } }) + "\\n");
});
`,
  );
  try {
    for (const external of [false, true]) {
      const capture = path.join(directory, `${external}.json`);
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
        sessionIdForLogs: () => "",
      });
      assert.ok(options.disallowedTools.includes("SetGoal"));
      const active = query({
        prompt: input,
        options: {
          ...options,
          spawnClaudeCodeProcess: (spawnOptions) =>
            spawn(process.execPath, [peer, ...spawnOptions.args], {
              stdio: ["pipe", "pipe", "pipe"],
              env: { ...process.env, DELIVERY_CAPTURE: capture },
              windowsHide: true,
            }),
        },
      });
      try {
        await active.initializationResult();
        const result = JSON.parse(await fs.readFile(capture, "utf8"));
        assert.equal(JSON.stringify(result.args).includes("transport-secret-sentinel"), external);
        assert.deepEqual(result.initialize.mcpServers, external ? undefined : options.mcpServers);
      } finally {
        input.close();
        active.close();
      }
    }
  } finally {
    await fs.rm(directory, { recursive: true, force: true });
  }
});
