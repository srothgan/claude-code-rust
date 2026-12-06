import assert from "node:assert/strict";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { inspectSettings, mutateSetting } from "./settings_service.js";
import type { Json, SettingsSnapshot } from "../types.js";

test("MCP hook failure policy saves, reloads, resets and rejects invalid values without changing sibling fields", async () => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "claude-rs-mcp-hook-"));
  const file = path.join(directory, ".claude", "settings.json");
  const original = {
    hooks: {
      PreToolUse: [
        {
          hooks: [
            {
              type: "mcp_tool",
              server: "configured-server",
              tool: "inspect",
              input: { key: "value" },
              future: 42,
            },
          ],
        },
      ],
    },
    language: "German",
  };
  const mutation = (snapshot: SettingsSnapshot, value: Json) => ({
    context: snapshot.context,
    id: "hooks",
    scope: "project" as const,
    expected_revision:
      snapshot.sources
        .find((source) => source.scope === "project")
        ?.values.find((value) => value.id === "hooks")?.revision ?? "missing",
    operation: "set" as const,
    value,
  });
  try {
    await fs.mkdir(path.dirname(file));
    await fs.writeFile(file, JSON.stringify(original));
    for (const policy of ["block", "continue", undefined]) {
      const edited = structuredClone(original) as unknown as Record<string, Json>;
      const action = (
        (edited.hooks as Record<string, Json>).PreToolUse as Array<{
          hooks: Array<Record<string, Json>>;
        }>
      )[0].hooks[0];
      if (policy !== undefined) action.onFailure = policy;
      const before = await inspectSettings(directory);
      const result = await mutateSetting(directory, mutation(before, edited.hooks));
      assert.equal(result.persistence, "saved", result.error);
      assert.deepEqual(JSON.parse(await fs.readFile(file, "utf8")), edited);
      const reloaded = await inspectSettings(directory);
      assert.deepEqual(
        reloaded.sources
          .find((source) => source.scope === "project")
          ?.values.find((value) => value.id === "hooks")?.value,
        edited.hooks,
      );
    }
    for (const policy of ["invalid", false, null]) {
      const bytes = await fs.readFile(file, "utf8");
      const hooks = {
        PreToolUse: [
          {
            hooks: [
              { type: "mcp_tool", server: "configured-server", tool: "inspect", onFailure: policy },
            ],
          },
        ],
      };
      const result = await mutateSetting(
        directory,
        mutation(await inspectSettings(directory), hooks),
      );
      assert.equal(result.persistence, "failure");
      assert.equal(await fs.readFile(file, "utf8"), bytes);
    }
  } finally {
    await fs.rm(directory, { recursive: true, force: true });
  }
});
