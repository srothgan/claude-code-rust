import { AsyncLocalStorage } from "node:async_hooks";
import { emitSessionTitle } from "./session_title.js";
import { emitSessionPluginInventory } from "./plugin_inventory.js";
import {
  listSessions,
  type ListSessionsOptions,
  type SDKSessionInfo,
} from "@anthropic-ai/claude-agent-sdk";
import { writeSync } from "node:fs";
import type {
  BridgeEvent,
  BridgeEventEnvelope,
  McpOperationError,
  SessionUpdate,
  SystemNoticeSeverity,
} from "../types.js";
import { buildModeState } from "./commands.js";
import { mapSdkSessions } from "./history.js";
import { bridgeLogger, LOG_TARGETS, logBridgeEventSent } from "./logger.js";
import {
  detachSessionForClose,
  resolveCurrentModel,
  trackSessionCloseTask,
  type SessionState,
} from "./session_lifecycle.js";

const SESSION_LIST_LIMIT = 50;
let sessionListingDir: string | undefined;
type ProtocolEventWriter = (line: string) => void;

const STDOUT_RETRY_DELAY_MS = 1;
const stdoutRetrySignal = new Int32Array(new SharedArrayBuffer(4));

function isWouldBlock(error: unknown): boolean {
  return (error as NodeJS.ErrnoException | null)?.code === "EAGAIN";
}

function writeChunkToStdout(payload: Buffer, offset: number): number {
  for (;;) {
    try {
      return writeSync(process.stdout.fd, payload, offset, payload.length - offset);
    } catch (error) {
      if (!isWouldBlock(error)) {
        throw error;
      }
      Atomics.wait(stdoutRetrySignal, 0, 0, STDOUT_RETRY_DELAY_MS);
    }
  }
}

export function writeProtocolEventToStdout(line: string): void {
  const payload = Buffer.from(line);
  let offset = 0;
  while (offset < payload.length) {
    const written = writeChunkToStdout(payload, offset);
    if (written <= 0) {
      throw new Error("bridge stdout write made no progress");
    }
    offset += written;
  }
}

let protocolEventWriter: ProtocolEventWriter = writeProtocolEventToStdout;

export function replaceProtocolEventWriter(writer: ProtocolEventWriter): () => void {
  const previous = protocolEventWriter;
  protocolEventWriter = writer;
  return () => {
    protocolEventWriter = previous;
  };
}

export function buildSessionListOptions(
  dir: string | undefined,
  limit = SESSION_LIST_LIMIT,
): ListSessionsOptions {
  return dir
    ? { dir, includeProgrammatic: true, includeWorktrees: true, limit }
    : { includeProgrammatic: true, limit };
}

export function setSessionListingDir(dir: string | undefined): void {
  sessionListingDir = dir;
}

export function currentSessionListOptions(): ListSessionsOptions {
  return buildSessionListOptions(sessionListingDir);
}

export async function findProjectSession(sessionId: string): Promise<SDKSessionInfo | undefined> {
  const scope = buildSessionListOptions(sessionListingDir || process.cwd());
  delete scope.limit;
  return (await listSessions(scope)).find((entry) => entry.sessionId === sessionId);
}

// A provisional query may share an ID with the live query. Follow the producer
// across asynchronous SDK reads instead of looking it up by the wire ID.
export const queryOwner = new AsyncLocalStorage<SessionState>();

export function writeEvent(event: BridgeEvent, requestId?: string): void {
  if ("session_id" in event && event.event !== "connected" && event.event !== "session_replaced") {
    const session = queryOwner.getStore();
    if (session?.closing) return;
    if (session?.deferConnect) {
      const events = session.deferredBridgeEvents ?? [];
      events.push({ event, ...(requestId ? { requestId } : {}) });
      session.deferredBridgeEvents = events;
      return;
    }
  }
  writeEventNow(event, requestId);
}

function writeEventNow(event: BridgeEvent, requestId?: string): void {
  const envelope: BridgeEventEnvelope = {
    ...(requestId ? { request_id: requestId } : {}),
    ...event,
  };
  const serialized = JSON.stringify(envelope);
  logBridgeEventSent(event, requestId, serialized);
  protocolEventWriter(`${serialized}\n`);
}

export function failConnection(message: string, requestId?: string): void {
  writeEvent({ event: "connection_failed", message }, requestId);
}

export function slashError(sessionId: string, message: string, requestId?: string): void {
  writeEvent({ event: "slash_error", session_id: sessionId, message }, requestId);
}

export function emitSessionResumeFailed(
  sessionId: string,
  operationId: string,
  message: string,
): void {
  writeEventNow(
    {
      event: "session_resume_failed",
      session_id: sessionId,
      message,
    },
    operationId,
  );
}

export function emitRuntimeReloadCompleted(
  sessionId: string,
  requestId?: string,
  errorCount = 0,
  reconciliationError?: string,
): void {
  writeEvent(
    {
      event: "runtime_reload_completed",
      session_id: sessionId,
      error_count: errorCount,
      ...(reconciliationError ? { reconciliation_error: reconciliationError } : {}),
    },
    requestId,
  );
}

export function emitRuntimeReloadHeld(
  sessionId: string,
  cacheImpact: import("../types.js").RuntimeReloadCacheImpact,
  requestId?: string,
  errorCount = 0,
): void {
  writeEvent(
    {
      event: "runtime_reload_held",
      session_id: sessionId,
      cache_impact: cacheImpact,
      error_count: errorCount,
    },
    requestId,
  );
}

export function emitRuntimeReloadFailed(
  sessionId: string,
  message: string,
  requestId?: string,
): void {
  writeEvent({ event: "runtime_reload_failed", session_id: sessionId, message }, requestId);
}

export function emitMcpOperationError(
  sessionId: string,
  error: McpOperationError,
  requestId?: string,
): void {
  writeEvent({ event: "mcp_operation_error", session_id: sessionId, error }, requestId);
}

export function emitSystemNoticeUpdate(
  session: SessionState,
  severity: SystemNoticeSeverity,
  message: string,
): void {
  const trimmed = message.trim();
  if (!trimmed || session.startupFailure) {
    return;
  }
  if (!session.connected) {
    if (session.closing) return;
    // Rust cannot route session notices until it has received the connection.
    // All notice producers share this bounded queue, including startup hooks.
    const pending = session.pendingSystemNotices ?? [];
    if (pending.length < 20) pending.push({ severity, message: trimmed });
    session.pendingSystemNotices = pending;
    return;
  }
  emitSessionUpdate(session.sessionId, {
    type: "system_notice_update",
    severity,
    message: trimmed,
  });
}

export function emitSessionUpdate(
  sessionId: string,
  update: SessionUpdate,
  requestId?: string,
): void {
  writeEvent({ event: "session_update", session_id: sessionId, update }, requestId);
}

export function emitPermissionRequestEvent(
  sessionId: string,
  request: Extract<BridgeEvent, { event: "permission_request" }>["request"],
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "permission_request_emitted",
    message: "permission request emitted",
    outcome: "success",
    sessionId,
    toolCallId: request.tool_call.tool_call_id,
    count: request.options.length,
    fields: {
      option_count: request.options.length,
      tool_title: request.tool_call.title,
    },
  });
  writeEvent({ event: "permission_request", session_id: sessionId, request });
}

export function emitQuestionRequestEvent(
  sessionId: string,
  request: Extract<BridgeEvent, { event: "question_request" }>["request"],
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "question_request_emitted",
    message: "question request emitted",
    outcome: "success",
    sessionId,
    toolCallId: request.tool_call.tool_call_id,
    count: request.prompt.options.length,
    fields: {
      question_index: request.question_index,
      total_questions: request.total_questions,
      option_count: request.prompt.options.length,
      header: request.prompt.header,
    },
  });
  writeEvent({ event: "question_request", session_id: sessionId, request });
}

export function emitUserDialogRequestEvent(
  sessionId: string,
  request: Extract<BridgeEvent, { event: "user_dialog_request" }>["request"],
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "user_dialog_request_emitted",
    message: "user dialog request emitted",
    outcome: "success",
    sessionId,
    requestId: request.request_id,
    count: request.options.length,
    fields: {
      dialog_kind: request.dialog_kind,
      option_count: request.options.length,
      original_model: request.payload.original_model,
      fallback_model: request.payload.fallback_model,
    },
  });
  writeEvent({ event: "user_dialog_request", session_id: sessionId, request });
}

export function emitElicitationRequestEvent(
  sessionId: string,
  request: Extract<BridgeEvent, { event: "elicitation_request" }>["request"],
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "elicitation_request_emitted",
    message: "elicitation request emitted",
    outcome: "success",
    sessionId,
    requestId: request.request_id,
    fields: {
      server_name: request.server_name,
      mode: request.mode,
      has_url: request.url !== undefined,
      has_requested_schema: request.requested_schema !== undefined,
    },
  });
  writeEvent({ event: "elicitation_request", session_id: sessionId, request });
}

export function buildConnectBridgeEvent(
  session: SessionState,
  eventName: "connected" | "session_replaced",
): BridgeEvent {
  const historyUpdates = session.resumeUpdates;
  return eventName === "session_replaced"
    ? {
        event: "session_replaced",
        session_id: session.sessionId,
        cwd: session.cwd,
        current_model: session.currentModel ?? resolveCurrentModel(session),
        available_models: session.availableModels,
        mode: buildModeState(session, session.mode),
        ultracode: session.ultracode ?? null,
        fast_mode_state: session.fastModeState,
        ...(session.fastModeDisabledReason
          ? { fast_mode_disabled_reason: session.fastModeDisabledReason }
          : {}),
        ...(historyUpdates && historyUpdates.length > 0 ? { history_updates: historyUpdates } : {}),
        ...(session.restoredInput !== undefined ? { restored_input: session.restoredInput } : {}),
      }
    : {
        event: "connected",
        session_id: session.sessionId,
        cwd: session.cwd,
        current_model: session.currentModel ?? resolveCurrentModel(session),
        available_models: session.availableModels,
        mode: buildModeState(session, session.mode),
        ultracode: session.ultracode ?? null,
        fast_mode_state: session.fastModeState,
        ...(session.fastModeDisabledReason
          ? { fast_mode_disabled_reason: session.fastModeDisabledReason }
          : {}),
        ...(historyUpdates && historyUpdates.length > 0 ? { history_updates: historyUpdates } : {}),
      };
}

function logConnectEventEmission(
  session: SessionState,
  eventName: "connected" | "session_replaced",
  requestId?: string,
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName:
      eventName === "session_replaced" ? "session_replaced_emitted" : "session_connected_emitted",
    message:
      eventName === "session_replaced"
        ? "session replaced event emitted"
        : "session connected event emitted",
    outcome: "success",
    ...(requestId ? { requestId } : {}),
    sessionId: session.sessionId,
    fields: {
      history_update_count: session.resumeUpdates?.length ?? 0,
      available_model_count: session.availableModels.length,
      stale_session_count: session.sessionsToCloseAfterConnect?.length ?? 0,
      has_restored_input: session.restoredInput !== undefined,
    },
  });
}

export function emitEffortRestriction(session: SessionState): void {
  emitSessionUpdate(session.sessionId, {
    type: "config_option_update",
    option_id: "effortLocked",
    value: session.effortLocked === true,
  });
}

/**
 * Writes the connect event and everything held until it. Returns the session-title
 * read it starts in the background; callers do not wait for it.
 */
export function emitConnectEvent(session: SessionState): Promise<void> {
  const staleSessions = session.sessionsToCloseAfterConnect;
  if (staleSessions) {
    for (const stale of staleSessions) {
      if (stale !== session) {
        detachSessionForClose(stale);
      }
    }
  }
  const bridgeEvent = buildConnectBridgeEvent(session, session.connectEvent);
  logConnectEventEmission(session, session.connectEvent, session.connectRequestId);
  writeEvent(
    {
      ...bridgeEvent,
      ...(session.resumeSourceId ? { resume_source_id: session.resumeSourceId } : {}),
    },
    session.connectRequestId,
  );
  if (session.pendingRewindResult) {
    writeEvent(
      { ...session.pendingRewindResult, session_id: session.sessionId },
      session.connectRequestId,
    );
    session.pendingRewindResult = undefined;
  }
  session.connectRequestId = undefined;
  session.connected = true;
  if (session.effortLocked) emitEffortRestriction(session);
  emitSessionPluginInventory(session);
  session.authHintSent = false;
  const deferredBridgeEvents = session.deferredBridgeEvents;
  session.deferredBridgeEvents = undefined;
  if (deferredBridgeEvents) {
    for (const deferred of deferredBridgeEvents) {
      writeEventNow(
        { ...deferred.event, session_id: session.sessionId } as BridgeEvent,
        deferred.requestId,
      );
    }
  }
  emitAvailableAgentsSnapshot(session);
  for (const { severity, message } of session.pendingSystemNotices ?? []) {
    emitSystemNoticeUpdate(session, severity, message);
  }
  session.pendingSystemNotices = undefined;
  const titleRead = emitSessionTitle(session);
  session.resumeUpdates = undefined;
  session.restoredInput = undefined;

  session.sessionsToCloseAfterConnect = undefined;
  if (!staleSessions || staleSessions.length === 0) {
    refreshSessionsList();
    return titleRead;
  }
  const closeTask = (async () => {
    // Lazy import to break circular dependency at module-evaluation time.
    const { closeSessionWithLogging } = await import("./session_lifecycle.js");
    for (const stale of staleSessions) {
      if (stale === session) {
        continue;
      }
      // Closing resolves pending callbacks synchronously. Their settlements belong
      // to the retired query, even when its ID was reused by the replacement.
      await queryOwner.run(stale, () =>
        closeSessionWithLogging(stale, { reason: "stale_after_connect" }),
      );
    }
    refreshSessionsList();
  })();
  trackSessionCloseTask(closeTask);
  return titleRead;
}

export function emitSessionReplacedEvent(session: SessionState, requestId?: string): void {
  const bridgeEvent = buildConnectBridgeEvent(session, "session_replaced");
  logConnectEventEmission(session, "session_replaced", requestId);
  writeEvent(bridgeEvent, requestId);
  if (session.effortLocked) emitEffortRestriction(session);
  emitSessionPluginInventory(session);
  emitAvailableCommandsSnapshot(session);
  emitAvailableAgentsSnapshot(session);
  void emitSessionTitle(session);
  if (session.pendingRewindResult) {
    writeEvent({ ...session.pendingRewindResult, session_id: session.sessionId }, requestId);
    session.pendingRewindResult = undefined;
  }
  session.resumeUpdates = undefined;
  session.restoredInput = undefined;
  refreshSessionsList();
}

let sessionsListStarted = 0;
let sessionsListEmitted = 0;
let inFlightListing: { key: string; listing: Promise<SDKSessionInfo[]> } | undefined;

function startSessionListing(options: ListSessionsOptions): Promise<SDKSessionInfo[]> {
  const entry = { key: JSON.stringify(options), listing: listSessions(options) };
  inFlightListing = entry;
  const settle = (): void => {
    if (inFlightListing === entry) inFlightListing = undefined;
  };
  entry.listing.then(settle, settle);
  return entry.listing;
}

/**
 * List sessions, joining a listing with the same options that is still running instead of scanning
 * the project again. On a `--continue` launch the initialize listing is in flight when the continue
 * lookup starts, so both read one scan. Callers must not mutate the shared result.
 */
export function listSessionsJoiningInFlight(
  options: ListSessionsOptions = currentSessionListOptions(),
): Promise<SDKSessionInfo[]> {
  return inFlightListing?.key === JSON.stringify(options)
    ? inFlightListing.listing
    : startSessionListing(options);
}

/**
 * List sessions and report them. Listings can overlap (the initialize listing no longer blocks
 * session startup, and each connect refreshes the list), so a listing that finishes after a newer
 * one was already reported is dropped rather than overwriting the newer inventory.
 */
export async function emitSessionsList(requestId?: string): Promise<void> {
  const sequence = ++sessionsListStarted;
  const emitIfCurrent = (
    event: Extract<BridgeEvent, { event: "sessions_listed" | "sessions_list_failed" }>,
  ): void => {
    if (sequence < sessionsListEmitted) {
      bridgeLogger.debug({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "sessions_list_superseded",
        message: "sessions list superseded by a newer listing",
        outcome: "skipped",
        ...(requestId ? { requestId } : {}),
      });
      return;
    }
    sessionsListEmitted = sequence;
    writeEvent(event, requestId);
  };
  bridgeLogger.debug({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "sessions_list_requested",
    message: "sessions list requested",
    outcome: "start",
    ...(requestId ? { requestId } : {}),
    fields: {
      has_listing_dir: sessionListingDir !== undefined,
      limit: SESSION_LIST_LIMIT,
    },
  });
  try {
    const sdkSessions = await startSessionListing(currentSessionListOptions());
    const sessions = mapSdkSessions(sdkSessions, SESSION_LIST_LIMIT);
    bridgeLogger.info({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "sessions_list_completed",
      message: "sessions list completed",
      outcome: "success",
      ...(requestId ? { requestId } : {}),
      count: sessions.length,
      fields: { session_count: sessions.length },
    });
    emitIfCurrent({ event: "sessions_listed", sessions });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.warn({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "sessions_list_failed",
      message: "failed to list SDK sessions",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      fields: { error_message: message },
    });
    emitIfCurrent({ event: "sessions_list_failed", message: "Could not load recent sessions." });
  }
}

export function emitAvailableAgentsSnapshot(session: SessionState): void {
  if (session.availableAgents === undefined) return;
  emitSessionUpdate(session.sessionId, {
    type: "available_agents_update",
    agents: session.availableAgents,
  });
}

export function emitInteractionCancelled(sessionId: string, interactionId: string): void {
  writeEvent({
    event: "interaction_cancelled",
    session_id: sessionId,
    interaction_id: interactionId,
  });
}

/** Replay the current authority after the host resets its session inventory. */
export function emitAvailableCommandsSnapshot(session: SessionState): void {
  const snapshot = session.availableCommands;
  if (!snapshot) {
    return;
  }
  const { source, generation, commands } = snapshot;
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "available_commands_update_emitted",
    message: "available commands update emitted",
    outcome: "success",
    sessionId: session.sessionId,
    count: commands.length,
    fields: {
      source,
      generation,
      command_count: commands.length,
      command_names: commands.map((command) => command.name),
    },
  });
  emitSessionUpdate(session.sessionId, {
    type: "available_commands_update",
    commands,
    source,
    generation,
  });
}

export function refreshSessionsList(): void {
  void emitSessionsList().catch(() => {
    // Defensive no-op.
  });
}
