import assert from "node:assert/strict";
import { test } from "node:test";
import type { Query } from "@anthropic-ai/claude-agent-sdk";
import { handleSessionControlCommand } from "./command_session_control.js";
import { observeSessionMode } from "./commands.js";
import { replaceProtocolEventWriter } from "./events.js";
import { sessions, type SessionState } from "./session_lifecycle.js";
import type { BridgeEvent } from "../types.js";

type Event = BridgeEvent & { request_id?: string };

const unusedDeps = {} as Parameters<typeof handleSessionControlCommand>[2];

async function modeChange(
  apply: (session: SessionState) => ReturnType<Query["setPermissionMode"]>,
): Promise<{ session: SessionState; events: Event[] }> {
  const events: Event[] = [];
  const session = {
    sessionId: "applied-mode-session",
    connected: true,
    mode: "default",
    currentModel: { supports_auto_mode: false },
    runtimeUnavailableModeIds: [],
    supportedModeIds: [],
    supportsBypassPermissionsMode: false,
    query: { setPermissionMode: () => apply(session) },
  } as unknown as SessionState;
  sessions.set(session.sessionId, session);
  const restore = replaceProtocolEventWriter((line) => events.push(JSON.parse(line)));
  try {
    await handleSessionControlCommand(
      { command: "set_mode", session_id: session.sessionId, mode: "plan" },
      "applied-mode-request",
      unusedDeps,
    );
    return { session, events };
  } finally {
    sessions.clear();
    restore();
  }
}

test("mode command publishes the SDK's applied mode when it differs from the requested mode", async () => {
  const { session, events } = await modeChange(async () => ({ mode: "acceptEdits" }));
  assert.equal(session.mode, "acceptEdits");
  const acknowledged = events.find((event) => event.event === "session_update");
  assert.equal(acknowledged?.request_id, "applied-mode-request");
  assert.ok(
    acknowledged?.event === "session_update" && acknowledged.update.type === "mode_state_update",
  );
  assert.equal(acknowledged.update.mode.current_mode_id, "acceptEdits");
  assert.equal(
    events.some((event) => event.event === "slash_error"),
    false,
  );
});

test("an undefined mode response reports unverifiable application without acknowledging the requested mode", async () => {
  const { session, events } = await modeChange(async () => undefined);
  assert.equal(session.mode, "default");
  assert.equal(
    events.some((event) => event.event === "session_update"),
    false,
  );
  const failure = events.find((event) => event.event === "slash_error");
  assert.ok(failure?.event === "slash_error");
  assert.equal(failure.request_id, "applied-mode-request");
  assert.match(failure.message, /could not be verified/);
});

test("a newer SDK status observation owns the mode over returned or omitted command results", async () => {
  for (const response of [{ mode: "plan" as const }, undefined]) {
    const { session, events } = await modeChange(async (session) => {
      observeSessionMode(session, "dontAsk");
      return response;
    });
    assert.equal(session.mode, "dontAsk");
    const acknowledged = events.find((event) => event.event === "session_update");
    assert.ok(
      acknowledged?.event === "session_update" && acknowledged.update.type === "mode_state_update",
    );
    assert.equal(acknowledged.update.mode.current_mode_id, "dontAsk");
    assert.equal(
      events.some((event) => event.event === "slash_error"),
      false,
    );
  }
});

test("closing and replaced sessions cannot publish a mode command completion", async () => {
  for (const state of ["closing", "replaced"]) {
    const { session, events } = await modeChange(async (session) => {
      if (state === "closing") session.closing = true;
      else session.sessionId = "replacement-session";
      return { mode: "plan" };
    });
    assert.equal(session.mode, "default");
    assert.deepEqual(events, []);
  }
});

for (const failure of [undefined, "directory refused"]) {
  test(`adding a directory reports ${failure ?? "acceptance"} to its own request`, async () => {
    const events: Event[] = [];
    const applied: unknown[] = [];
    const session = {
      sessionId: "directory-session",
      connected: true,
      query: {
        applyFlagSettings: async (settings: unknown) => {
          applied.push(settings);
          if (failure) throw new Error(failure);
        },
      },
    } as unknown as SessionState;
    sessions.set(session.sessionId, session);
    const restore = replaceProtocolEventWriter((line) => events.push(JSON.parse(line)));
    try {
      await handleSessionControlCommand(
        { command: "add_directory", session_id: session.sessionId, path: "/shared docs" },
        "directory-request",
        unusedDeps,
      );
    } finally {
      sessions.clear();
      restore();
    }
    assert.deepEqual(applied, [{ permissions: { additionalDirectories: ["/shared docs"] } }]);
    assert.equal(events.length, 1);
    const [event] = events;
    assert.equal(event?.request_id, "directory-request");
    if (failure) {
      assert.ok(event?.event === "slash_error");
      assert.match(event.message, /directory refused/);
    } else {
      assert.equal(event?.event, "control_settled");
    }
  });
}
