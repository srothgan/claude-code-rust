import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { registerHooks } from "node:module";
import type { ListSessionsOptions, SDKMessage } from "@anthropic-ai/claude-agent-sdk";
import { AsyncQueue } from "./shared.js";

const sdk = import.meta.resolve("@anthropic-ai/claude-agent-sdk");
const wrapper =
  "data:text/javascript," +
  encodeURIComponent(`
 export * from ${JSON.stringify(sdk)};
 export const getSessionInfo=async()=>undefined;
 export const resolveSettings=async()=>({effective:{},sources:[]});
 export const query=({options})=>globalThis.selectionQuery(options);
 export const listSessions=options=>globalThis.selectionList(options);
 export const importSessionToStore=async()=>{};
 export const getSessionMessages=async(id,options)=>globalThis.selectionHistory(id,options);
`);
const hook = registerHooks({
  resolve(specifier, context, next) {
    return specifier === "@anthropic-ai/claude-agent-sdk" && !context.conditions.includes("require")
      ? { url: wrapper, shortCircuit: true }
      : next(specifier, context);
  },
});
const { BridgeCommandScheduler } = await import("./command_scheduler.js");
const { buildRewindConversationPlan, scheduleBridgeCommand, parseCommandEnvelope } = await import(
  "../bridge.js"
);
const protocol = await import("./events.js");
const lifecycle = await import("./session_lifecycle.js");
const { handleLifecycleCommand } = await import("./command_lifecycle.js");
hook.deregister();
const events: Record<string, unknown>[] = [];
protocol.replaceProtocolEventWriter((line) => events.push(JSON.parse(line)));
const cwd = process.cwd();
protocol.setSessionListingDir(cwd);
const init = { commands: [], agents: [], models: [], account: { apiKeySource: "fixture" } };
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}
function controlledQuery() {
  const ready = deferred<typeof init>();
  const started = deferred<void>();
  const consumed = deferred<void>();
  const stream = new AsyncQueue<SDKMessage>();
  const query = {
    supportedCommands: async () => [],
    supportedAgents: async () => [],
    initializationResult: () => {
      started.resolve();
      return ready.promise;
    },
    getSettings: async () => ({
      applied: {
        model: "haiku",
        effort: "medium",
        ultracodeAvailable: false,
        ultracodeRequested: false,
        ultracode: false,
      },
    }),
    close: () => stream.close(),
    async *[Symbol.asyncIterator]() {
      for await (const frame of stream) {
        yield frame;
        consumed.resolve();
      }
    },
  };
  type Callbacks = ReturnType<typeof lifecycle.buildQueryOptions>;
  let callbacks!: Callbacks;
  Object.assign(globalThis, {
    selectionQuery: (options: Callbacks) => {
      callbacks = options;
      return query;
    },
  });
  const challenge = () =>
    callbacks.onElicitation(
      { serverName: "fixture", message: "Which query?" },
      { signal: new AbortController().signal, requestId: "held-question" },
    );
  return { ready, started, stream, consumed, challenge };
}
async function sendPrompt(id: string) {
  await scheduleBridgeCommand(
    new BridgeCommandScheduler(),
    parseCommandEnvelope(
      JSON.stringify({
        command: "prompt",
        session_id: id,
        message_uuid: "follow-up",
        chunks: [{ kind: "text", value: "Still here" }],
      }),
    ),
  );
  assert.ok(
    events.some(
      (e) =>
        e.event === "user_message_queued" && e.session_id === id && e.message_uuid === "follow-up",
    ),
  );
}

function inventory(ids: string[]) {
  Object.assign(globalThis, {
    selectionHistory: () => [],
    selectionList: (options: ListSessionsOptions) => {
      assert.equal(options.dir, cwd);
      assert.equal(options.includeWorktrees, true);
      return Promise.resolve(
        ids
          .slice(0, options.limit)
          .map((sessionId, i) => ({ sessionId, cwd, lastModified: 100 - i, summary: sessionId })),
      );
    },
  });
}
test("a failed refresh supersedes a delayed empty listing", async () => {
  const delayed = deferred<never[]>();
  Object.assign(globalThis, { selectionList: () => delayed.promise });
  const old = protocol.emitSessionsList("old");
  Object.assign(globalThis, {
    selectionList: async () => {
      throw new Error("unavailable");
    },
  });
  await protocol.emitSessionsList("new");
  delayed.resolve([]);
  await old;
  assert.deepEqual(
    events.map((event) => event.event),
    ["sessions_list_failed"],
  );
});
for (const id of ["A", "B"]) {
  for (const outcome of ["reject", "startup", "eof", "success"]) {
    test(`replacing A with ${id}: ${outcome}`, async (t) => {
      inventory(["A", "B"]);
      const first = controlledQuery();
      first.ready.resolve(init);
      const active = await lifecycle.createSession({
        cwd,
        sessionId: "A",
        launchSettings: {},
        connectEvent: "connected",
      });
      await active.initializationTask;

      events.length = 0;
      const next = controlledQuery();
      t.after(async () => {
        next.ready.resolve(init);
        next.stream.close();
        first.stream.close();
        await lifecycle.closeAllSessions({ reason: "test" });
      });
      const operation = handleLifecycleCommand(
        { command: "resume_session", session_id: id, launch_settings: {} },
        "attempt",
        undefined,
        { buildRewindConversationPlan },
      );
      await Promise.race([
        next.started.promise,
        operation.then(() => {
          if (!events.some((e) => e.event === "session_replaced"))
            throw Error(JSON.stringify(events));
        }),
      ]);
      assert.equal(lifecycle.sessionById("A") === active, true);
      if (id !== "A") assert.equal(lifecycle.sessionById(id) === null, true);
      const pending = first.challenge();
      assert.equal(active.pendingElicitations.size, 1);
      assert.deepEqual(await next.challenge(), { action: "cancel" });
      next.stream.enqueue({
        type: "system",
        subtype: "init",
        session_id: id,
        model: "haiku",
        tools: [],
        plugins: [],
      } as unknown as SDKMessage);
      await next.consumed.promise;
      assert.equal(
        events.some((e) => e.event === "session_replaced"),
        false,
      );
      if (outcome === "startup")
        next.stream.enqueue({
          type: "result",
          subtype: "error_during_execution",
          startup_failure_reason: "invalid_config",
          errors: ["bad configuration"],
        } as unknown as SDKMessage);
      if (outcome === "eof") next.stream.close();
      if (outcome === "reject") next.ready.reject(new Error("rejected"));
      else if (outcome === "success") next.ready.resolve(init);
      await operation;
      assert.equal(
        events.some((e) => e.event === "connection_failed"),
        false,
      );
      if (outcome === "success") {
        assert.equal(lifecycle.sessionById(id)?.connected, true);
        assert.equal(active.closing, true);
        assert.deepEqual(await pending, { action: "cancel" });
        assert.deepEqual(await first.challenge(), { action: "cancel" });
        assert.equal(lifecycle.sessionById(id)?.pendingElicitations.size, 0);
        const replaced = events.find((e) => e.event === "session_replaced");
        assert.ok(replaced);
        assert.equal(
          events.slice(events.indexOf(replaced) + 1).some((e) => e.event === "elicitation_settled"),
          false,
        );
        assert.equal(replaced.request_id, "attempt");
        assert.equal(replaced?.resume_source_id, id);
        assert.equal(events.filter((e) => e.event === "session_replaced").length, 1);
      } else {
        assert.equal(lifecycle.sessionById("A") === active, true);
        assert.equal(
          events.some((e) => e.event === "session_update"),
          false,
        );
        assert.equal(active.pendingElicitations.size, 1);
        await sendPrompt("A");
        const queued = await active.input[Symbol.asyncIterator]().next();
        assert.equal(queued.value.uuid, "follow-up");
        assert.equal(
          events.find((e) => e.event === "session_resume_failed")?.request_id,
          "attempt",
        );
        assert.equal(
          events.some((e) => e.event === "session_replaced"),
          false,
        );
      }
    });
  }
}
for (const fork of [false, true]) {
  test(`resuming a session open in another process: fork ${fork}`, async (t) => {
    inventory(["A"]);
    const profile = mkdtempSync(join(tmpdir(), "resume-open-elsewhere-"));
    const previous = process.env.CLAUDE_CONFIG_DIR;
    process.env.CLAUDE_CONFIG_DIR = profile;
    mkdirSync(join(profile, "sessions"));
    writeFileSync(
      join(profile, "sessions", `${process.pid}.json`),
      JSON.stringify({ pid: process.pid, sessionId: "A" }),
    );
    const next = controlledQuery();
    next.ready.resolve(init);
    t.after(async () => {
      next.stream.close();
      await lifecycle.closeAllSessions({ reason: "test" });
      if (previous === undefined) delete process.env.CLAUDE_CONFIG_DIR;
      else process.env.CLAUDE_CONFIG_DIR = previous;
      rmSync(profile, { recursive: true, force: true });
    });
    events.length = 0;
    await handleLifecycleCommand(
      {
        command: "resume_session",
        session_id: "A",
        launch_settings: fork ? { fork_session: true } : {},
      },
      "attempt",
      undefined,
      { buildRewindConversationPlan },
    );
    const connected = events.findIndex((e) => e.event === "connected");
    assert.ok(connected >= 0, JSON.stringify(events));
    const warnings = events
      .slice(connected + 1)
      .map((e) => e.update as { type?: string; severity?: string } | undefined)
      .filter((update) => update?.type === "system_notice_update");
    assert.deepEqual(
      warnings.map((update) => update?.severity),
      fork ? [] : ["warning"],
    );
  });
}
test("a failed new conversation leaves its caller able to send another turn", async (t) => {
  inventory(["A"]);
  const first = controlledQuery();
  first.ready.resolve(init);
  const active = await lifecycle.createSession({
    cwd,
    sessionId: "A",
    launchSettings: {},
    connectEvent: "connected",
  });
  await active.initializationTask;
  t.after(async () => {
    await lifecycle.closeAllSessions({ reason: "test" });
  });
  events.length = 0;
  const next = controlledQuery();
  const operation = scheduleBridgeCommand(
    new BridgeCommandScheduler(),
    parseCommandEnvelope(
      JSON.stringify({ command: "new_session", previous_session_id: "A", cwd, request_id: "new" }),
    ),
  );
  await next.started.promise;
  next.ready.reject(new Error("unavailable"));
  await operation;
  assert.equal(events.find((e) => e.request_id === "new")?.event, "slash_error");
  assert.equal(lifecycle.sessionById("A") === active, true);
  await sendPrompt("A");
});

for (const mode of ["resume_session", "resume_session_at"] as const) {
  test(`${mode} finds an older worktree ID and rejects unrelated and missing IDs`, async (t) => {
    const sibling = join(cwd, "sibling");
    const calls: string[] = [];
    const recent = Array.from({ length: 55 }, (_, i) => ({
      sessionId: String(i),
      cwd,
      summary: "recent",
      lastModified: 100 - i,
    }));
    Object.assign(globalThis, {
      selectionList: async (options: ListSessionsOptions) => {
        const rows = [...recent];
        if (options.includeWorktrees)
          rows.push({ sessionId: "older", cwd: sibling, summary: "old", lastModified: 1 });
        if (!options.dir)
          rows.push({
            sessionId: "unrelated",
            cwd: "unrelated",
            summary: "other",
            lastModified: 0,
          });
        assert.ok(options.dir === cwd || options.dir === sibling);
        assert.equal(options.includeProgrammatic, true);
        return rows.slice(0, options.limit);
      },
      selectionHistory: (id: string, options: { dir: string }) => {
        calls.push(id);
        assert.equal(options.dir, sibling);
        return [
          { type: "user", uuid: "first", message: { role: "user", content: "first question" } },
        ];
      },
    });
    protocol.setSessionListingDir(cwd);
    events.length = 0;
    await protocol.emitSessionsList("picker");
    const shown = events.find((e) => e.request_id === "picker")?.sessions as {
      session_id: string;
    }[];
    assert.equal(shown.length, 50);
    assert.ok(!shown.some((row) => row.session_id === "older"));
    const next = controlledQuery();
    next.ready.resolve(init);
    t.after(async () => {
      await lifecycle.closeAllSessions({ reason: "test" });
      protocol.setSessionListingDir(cwd);
    });
    for (const id of ["unrelated", "missing", "older"]) {
      const command = { session_id: id, launch_settings: {} };
      await handleLifecycleCommand(
        mode === "resume_session"
          ? { ...command, command: mode }
          : { ...command, command: mode, target_user_message_id: "first" },
        id,
        undefined,
        { buildRewindConversationPlan },
      );
    }
    assert.deepEqual(calls, ["older"]);
    assert.deepEqual(
      events
        .filter((e) => e.event === "session_resume_failed")
        .map((e) => [e.request_id, e.session_id]),
      [
        ["unrelated", "unrelated"],
        ["missing", "missing"],
      ],
    );
    const connected = events.find((e) => e.event === "connected");
    assert.equal(connected?.resume_source_id, "older");
    assert.equal(connected?.cwd, sibling);
    assert.equal(connected?.request_id, "older");
    assert.equal(connected?.session_id === "older", mode === "resume_session");
  });
}
