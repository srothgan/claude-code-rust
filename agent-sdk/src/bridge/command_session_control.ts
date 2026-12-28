import type { Query, SDKUserMessage } from "@anthropic-ai/claude-agent-sdk";
import type { BridgeCommand, EffortLevel, FastModeSnapshot, ReloadOutcome } from "../types.js";
import {
  buildModeState,
  markModeUnavailableForSession,
  permissionModeFailureLooksUnsupported,
  availableModesForSession,
  refreshSupportedModesForSession,
  toPermissionMode,
  beginSessionModeRead,
  observeSessionMode,
} from "./commands.js";
import { dispatchCancelTurnCommand, dispatchSendQueuedNow } from "./command_dispatch.js";
import { beginFastModeRead, emitFastModeUpdate } from "./error_classification.js";
import { emitSessionUpdate, slashError, writeEvent } from "./events.js";
import { bridgeLogger, LOG_TARGETS } from "./logger.js";
import { checkEffortPolicy, refreshSessionEffort } from "./effort.js";
import { refreshSessionModel } from "./session_model.js";
import { readQuerySettings } from "./query_settings.js";
import { asRecordOrNull } from "./shared.js";
import type { QueueDeadline } from "./command_scheduler.js";
import { FastModeVerificationError } from "./session_preferences.js";
import { SessionObservations } from "./session_observations.js";

const thinkingObservations = new SessionObservations();
// Each SDK reload request is given this long. Without a bound a request the SDK never answers
// would keep the composer blocked for the rest of the session. Seen in the fork on 2026-10-13 on
// a freshly started session (the SDK applied the reload and never acknowledged it); not seen since.
const RELOAD_REQUEST_TIMEOUT_MS = 10_000;
// How long /reload may wait behind earlier requests for its session, from when the bridge receives
// it. Rust blocks input as soon as /reload is submitted, so an earlier request that never finishes
// (a background context-usage refresh, say) would otherwise keep input blocked. Any earlier request
// that takes longer than this, stalled or merely slow (an MCP reconnect can), makes the reload skip.
const RELOAD_QUEUE_TIMEOUT_MS = 10_000;
import {
  applyUltracode,
  emitUltracodeUpdate,
  logUltracodeFailure,
  readUltracodeState,
  refreshUltracode,
  beginUltracodeRead,
  ultracodeError,
  UltracodeVerificationError,
} from "./ultracode.js";
import { promptSession, sessionById, type SessionState } from "./session_lifecycle.js";

type SessionControlCommand = Extract<
  BridgeCommand,
  {
    command:
      | "prompt"
      | "send_queued_now"
      | "cancel_turn"
      | "set_model"
      | "set_mode"
      | "set_effort"
      | "set_thinking"
      | "add_directory"
      | "set_agent"
      | "set_ultracode"
      | "refresh_ultracode"
      | "set_fast_mode"
      | "reload_plugins"
      | "reload_skills_and_styles";
  }
>;

export type SessionControlCommandDeps = {
  buildPromptUserMessage: (
    command: Extract<BridgeCommand, { command: "prompt" }>,
    sessionId: string,
  ) => SDKUserMessage | undefined;
  applySessionEffort: (
    query: Query,
    effort: EffortLevel | null,
    ultracodeEffective?: boolean,
  ) => Promise<void>;
  applySessionAgent: (query: Query, agent: string | null) => Promise<void>;
  applySessionFastMode: (query: Query, enabled: boolean) => Promise<FastModeSnapshot>;
  emitAgentConfigOptionUpdate: (sessionId: string, agent: string | null) => void;
  handleReloadPluginsCommand: (
    session: SessionState,
    requestId?: string,
    force?: boolean,
    addPlugins?: string[],
  ) => Promise<void>;
};

export async function handleSessionControlCommand(
  command: SessionControlCommand,
  requestId: string | undefined,
  deps: SessionControlCommandDeps,
): Promise<void> {
  switch (command.command) {
    case "prompt":
      handlePrompt(command, requestId, deps);
      return;
    case "send_queued_now":
      await dispatchSendQueuedNow(command, sessionById(command.session_id), requestId);
      return;
    case "cancel_turn":
      await dispatchCancelTurnCommand(command, {
        requestId,
        sessionById,
      });
      return;
    case "set_model":
      await setModel(command, requestId);
      return;
    case "set_mode":
      await setMode(command, requestId);
      return;
    case "set_effort":
      await setEffort(command, requestId, deps);
      return;
    case "set_thinking":
      await setThinking(command, requestId);
      return;
    case "add_directory":
      await addDirectory(command, requestId);
      return;
    case "set_agent":
      await setAgent(command, requestId, deps);
      return;
    case "set_ultracode":
    case "refresh_ultracode":
      await handleUltracode(command, requestId);
      return;
    case "set_fast_mode":
      await setFastMode(command, requestId, deps);
      return;
    case "reload_plugins":
      await reloadPlugins(command, requestId, deps);
      return;
    case "reload_skills_and_styles":
      await reloadSkillsAndStyles(command, requestId);
  }
}

function handlePrompt(
  command: Extract<SessionControlCommand, { command: "prompt" }>,
  requestId: string | undefined,
  deps: SessionControlCommandDeps,
): void {
  const session = promptSession(command.session_id, command.conversation_id);
  if (!session || command.conversation_id !== session.promptDelivery.conversationId) {
    writeEvent(
      {
        event: "user_message_rejected",
        session_id: command.session_id,
        message_uuid: command.message_uuid,
        reason: session ? "conversation changed" : "unknown session",
      },
      requestId,
    );
    return;
  }
  const message = deps.buildPromptUserMessage(command, session.sessionId);
  if (!message) {
    writeEvent(
      {
        event: "user_message_rejected",
        session_id: session.sessionId,
        message_uuid: command.message_uuid,
        reason: "prompt contained no supported content",
      },
      requestId,
    );
    return;
  }
  if (
    !session.input.enqueue(message, () => {
      // Buffered input may span the SDK's post-reset session ID change.
      message.session_id = session.sessionId;
      session.promptDelivery.delivered(command.message_uuid);
    })
  ) {
    writeEvent(
      {
        event: "user_message_rejected",
        session_id: session.sessionId,
        message_uuid: command.message_uuid,
        reason: "session input is closed",
      },
      requestId,
    );
    return;
  }
  writeEvent(
    {
      event: "user_message_queued",
      session_id: session.sessionId,
      message_uuid: command.message_uuid,
    },
    requestId,
  );
}

// Observations can also come from SDK init, usage and background refreshes.
// This receipt ends a control even if a newer observation superseded its read.
// Setting values always come from observations, never from this receipt.
function controlSettled(session: SessionState, requestId: string | undefined): void {
  if (requestId && !session.closing)
    writeEvent({ event: "control_settled", session_id: session.sessionId }, requestId);
}

async function setModel(
  command: Extract<SessionControlCommand, { command: "set_model" }>,
  requestId: string | undefined,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (!session) {
    return;
  }
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "set_model_started",
    message: "set model started",
    outcome: "start",
    sessionId: session.sessionId,
    requestId,
    fields: {
      requested_model: command.model,
      previous_requested_model: session.requestedModelId,
      previous_resolved_runtime_model: session.resolvedRuntimeModelId,
      previous_current_model: session.currentModel?.resolved_id,
    },
  });
  try {
    if (!session.availableModels.some((model) => model.id === command.model))
      throw new Error("Choose an available model.");
    await session.query.setModel(command.model);
    if (session.closing) return;
    session.requestedModelId = command.model;
    await refreshModelControls(session);
    bridgeLogger.info({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "set_model_succeeded",
      message: "set model completed",
      outcome: "success",
      sessionId: session.sessionId,
      requestId,
      fields: {
        requested_model: command.model,
        resolved_runtime_model_after: session.resolvedRuntimeModelId,
        current_model_after: session.currentModel?.resolved_id,
        current_model_display_short: session.currentModel?.display_name_short,
        current_model_display_long: session.currentModel?.display_name_long,
      },
    });
    controlSettled(session, requestId);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.warn({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "set_model_failed",
      message: "set model failed",
      outcome: "failure",
      sessionId: session.sessionId,
      requestId,
      fields: {
        requested_model: command.model,
        error_message: message,
        previous_requested_model: session.requestedModelId,
        previous_resolved_runtime_model: session.resolvedRuntimeModelId,
        previous_current_model: session.currentModel?.resolved_id,
      },
    });
    slashError(command.session_id, `failed to set model: ${message}`, requestId);
  }
}

async function setMode(
  command: Extract<SessionControlCommand, { command: "set_mode" }>,
  requestId: string | undefined,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (!session) {
    return;
  }
  const mode = toPermissionMode(command.mode);
  if (!mode) {
    slashError(command.session_id, `unsupported mode: ${command.mode}`, requestId);
    return;
  }
  try {
    refreshSupportedModesForSession(session);
    if (!availableModesForSession(session).some((entry) => entry.id === mode))
      throw new Error("Choose an available permission mode.");
    const current = beginSessionModeRead(session);
    const applied = await session.query.setPermissionMode(mode);
    if (session.closing || session.sessionId !== command.session_id) return;
    if (current()) {
      if (!observeSessionMode(session, applied?.mode)) {
        throw new Error(
          "The permission-mode change was accepted, but its applied mode could not be verified.",
        );
      }
    } else if (!session.mode) {
      throw new Error(
        "The permission-mode change was accepted, but its applied mode could not be verified.",
      );
    }
    refreshSupportedModesForSession(session);
    emitSessionUpdate(
      session.sessionId,
      {
        type: "mode_state_update",
        mode: buildModeState(session, session.mode),
      },
      requestId,
    );
    controlSettled(session, requestId);
  } catch (error) {
    if (session.closing || session.sessionId !== command.session_id) return;
    const message = error instanceof Error ? error.message : String(error);
    if (permissionModeFailureLooksUnsupported(mode, message)) {
      const changed = markModeUnavailableForSession(session, mode);
      if (changed) {
        emitSessionUpdate(session.sessionId, {
          type: "mode_state_update",
          mode: buildModeState(session, session.mode),
        });
      }
    }
    slashError(command.session_id, `failed to set mode to ${mode}: ${message}`, requestId);
  }
}

async function setEffort(
  command: Extract<SessionControlCommand, { command: "set_effort" }>,
  requestId: string | undefined,
  deps: SessionControlCommandDeps,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (!session) {
    return;
  }
  try {
    const model = session.currentModel;
    if (
      command.effort !== null &&
      (!model?.is_authoritative ||
        !model.supports_effort ||
        !model.supported_effort_levels.includes(command.effort))
    )
      throw new Error("Choose an effort level supported by the current model.");
    await checkEffortPolicy(session);
    await deps.applySessionEffort(
      session.query,
      command.effort,
      session.ultracode?.effective === true,
    );
    await refreshUltracode(session);
    if (!(await refreshSessionEffort(session)))
      slashError(
        session.sessionId,
        "The effort change was accepted, but its applied level could not be verified.",
        requestId,
      );
    else controlSettled(session, requestId);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    slashError(command.session_id, `failed to set effort: ${message}`, requestId);
    await refreshSessionEffort(session);
  }
}

async function setThinking(
  command: Extract<SessionControlCommand, { command: "set_thinking" }>,
  requestId: string | undefined,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (!session) return;
  const current = thinkingObservations.begin(session);
  let accepted = false;
  try {
    await session.query.applyFlagSettings({
      alwaysThinkingEnabled: command.enabled,
    });
    accepted = true;
    const settings = await readQuerySettings(session.query);
    const effective = asRecordOrNull(settings.effective);
    if (!effective) throw new Error("The thinking preference could not be verified.");
    const value = effective.alwaysThinkingEnabled;
    if (value !== undefined && typeof value !== "boolean")
      throw new Error("The thinking preference could not be verified.");
    if (current())
      emitSessionUpdate(session.sessionId, {
        type: "config_option_update",
        option_id: "alwaysThinkingEnabled",
        value: value ?? null,
      });
    controlSettled(session, requestId);
  } catch (error) {
    if (session.closing || session.sessionId !== command.session_id) return;
    if (!current()) return controlSettled(session, requestId);
    if (accepted)
      emitSessionUpdate(session.sessionId, {
        type: "config_option_update",
        option_id: "alwaysThinkingEnabled",
        value: null,
      });
    slashError(session.sessionId, `Failed to change thinking: ${String(error)}`, requestId);
  }
}

async function addDirectory(
  command: Extract<SessionControlCommand, { command: "add_directory" }>,
  requestId: string | undefined,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (!session) return;
  try {
    // The SDK merges this into the session's flag settings, so directories and rules that are
    // already there stay in effect.
    await session.query.applyFlagSettings({
      permissions: { additionalDirectories: [command.path] },
    });
    controlSettled(session, requestId);
  } catch (error) {
    if (session.closing || session.sessionId !== command.session_id) return;
    slashError(session.sessionId, `Failed to add the directory: ${String(error)}`, requestId);
  }
}

async function setAgent(
  command: Extract<SessionControlCommand, { command: "set_agent" }>,
  requestId: string | undefined,
  deps: SessionControlCommandDeps,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (!session) {
    return;
  }
  const sessionId = session.sessionId;
  try {
    if (
      command.agent !== null &&
      !session.availableAgents?.some((agent) => agent.name === command.agent)
    )
      throw new Error("Choose an available agent.");
    await deps.applySessionAgent(session.query, command.agent);
    if (session.closing || session.sessionId !== sessionId) return;
    deps.emitAgentConfigOptionUpdate(session.sessionId, command.agent);
    await refreshModelControls(session);
    controlSettled(session, requestId);
  } catch (error) {
    if (session.closing || session.sessionId !== sessionId) return;
    const message = error instanceof Error ? error.message : String(error);
    slashError(command.session_id, `failed to set agent: ${message}`, requestId);
  }
}

async function handleUltracode(
  command: Extract<SessionControlCommand, { command: "set_ultracode" | "refresh_ultracode" }>,
  requestId: string | undefined,
): Promise<void> {
  const session = sessionById(command.session_id);
  if (!session) {
    slashError(command.session_id, "Cannot change Ultracode: no active session.", requestId);
    return;
  }
  const current = beginUltracodeRead(session);
  if (command.command === "refresh_ultracode") {
    try {
      const state = await readUltracodeState(session.query);
      if (!current()) return;
      session.ultracode = state;
      emitUltracodeUpdate(session);
    } catch (error) {
      if (!current()) return;
      session.ultracode = undefined;
      logUltracodeFailure(session, error);
      emitUltracodeUpdate(session);
      slashError(command.session_id, ultracodeError(error), requestId);
    }
    return;
  }
  try {
    const state = await applyUltracode(session.query, command.enabled);
    if (session.closing || session.sessionId !== command.session_id) return;
    if (!current()) return controlSettled(session, requestId);
    session.ultracode = state;
    emitUltracodeUpdate(session);
    await refreshSessionEffort(session);
    if (session.closing || session.sessionId !== command.session_id) return;
    if (!current()) return controlSettled(session, requestId);
    if (command.enabled && !state.effective) {
      slashError(
        command.session_id,
        "Cannot enable Ultracode: unavailable for this session. The SDK saved the request, but Ultracode remains inactive.",
        requestId,
      );
    } else controlSettled(session, requestId);
  } catch (error) {
    if (session.closing || session.sessionId !== command.session_id) return;
    if (!current()) return controlSettled(session, requestId);
    logUltracodeFailure(session, error);
    // An accepted change with a failed read invalidates the previous snapshot.
    if (error instanceof UltracodeVerificationError) {
      session.ultracode = undefined;
      emitUltracodeUpdate(session);
      slashError(command.session_id, error.message, requestId);
    } else {
      slashError(command.session_id, ultracodeError(error), requestId);
    }
  }
}

async function setFastMode(
  command: Extract<SessionControlCommand, { command: "set_fast_mode" }>,
  requestId: string | undefined,
  deps: SessionControlCommandDeps,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (!session) {
    return;
  }
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "set_fast_mode_started",
    message: "set fast mode started",
    outcome: "start",
    sessionId: session.sessionId,
    requestId,
    fields: {
      requested_enabled: command.enabled,
      previous_state: session.fastModeState,
    },
  });
  const sessionId = session.sessionId;
  const current = beginFastModeRead(session);
  try {
    if (command.enabled && session.currentModel?.supports_fast_mode === false)
      throw new Error("The current model does not support fast mode.");
    const snapshot = await deps.applySessionFastMode(session.query, command.enabled);
    if (session.closing || session.sessionId !== sessionId) return;
    if (current()) {
      session.fastModeState = snapshot.state;
      session.fastModeDisabledReason = snapshot.disabled_reason;
    }
    const state = session.fastModeState;
    emitFastModeUpdate(session);
    await refreshSessionEffort(session);
    const reportedEnabled = state !== "off";
    if (reportedEnabled !== command.enabled) {
      bridgeLogger.warn({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "set_fast_mode_mismatch",
        message: "SDK reported a fast-mode state that did not match the request",
        outcome: "failure",
        sessionId: session.sessionId,
        requestId,
        fields: {
          requested_enabled: command.enabled,
          reported_state: state,
        },
      });
      const action = command.enabled ? "enable" : "disable";
      slashError(
        command.session_id,
        `failed to ${action} fast mode: SDK reported state ${state}`,
        requestId,
      );
      return;
    }
    bridgeLogger.info({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "set_fast_mode_succeeded",
      message: "set fast mode completed",
      outcome: "success",
      sessionId: session.sessionId,
      requestId,
      fields: {
        requested_enabled: command.enabled,
        reported_state: state,
      },
    });
    controlSettled(session, requestId);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (session.closing || session.sessionId !== sessionId) return;
    if (!current()) emitFastModeUpdate(session);
    // An accepted change with failed verification cannot leave the previous badge active.
    if (error instanceof FastModeVerificationError && current()) {
      session.fastModeState = "unknown";
      session.fastModeDisabledReason = undefined;
      emitFastModeUpdate(session);
    }
    bridgeLogger.warn({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "set_fast_mode_failed",
      message: "set fast mode failed",
      outcome: "failure",
      sessionId: session.sessionId,
      requestId,
      fields: {
        requested_enabled: command.enabled,
        previous_state: session.fastModeState,
        error_message: message,
      },
    });
    slashError(command.session_id, `failed to set fast mode: ${message}`, requestId);
  }
}

async function reloadPlugins(
  command: Extract<SessionControlCommand, { command: "reload_plugins" }>,
  requestId: string | undefined,
  deps: SessionControlCommandDeps,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (session) {
    await deps.handleReloadPluginsCommand(session, requestId, command.force, command.add_plugins);
  }
}

// The SDK pushes `commands_changed` after a skills reload, which the existing inventory path
// applies; this command only reports how each half ended.
//
// Output styles go first: the SDK documents that reloadOutputStyles() also drops the shared
// markdown-file scan cache, so skills read afterwards are re-scanned. Each half is settled on its
// own, so one that fails or never answers does not hide what the other did, and exactly one
// event answers the command.
async function reloadSkillsAndStyles(
  command: Extract<SessionControlCommand, { command: "reload_skills_and_styles" }>,
  requestId: string | undefined,
): Promise<void> {
  const session = requireSession(command.session_id, requestId);
  if (!session) {
    return;
  }
  const outputStyles = await settleReload(
    "output_styles",
    () => session.query.reloadOutputStyles(),
    (result) => result.available_output_styles,
    session.sessionId,
    requestId,
  );
  if (session.closing) return;
  const skills = await settleReload(
    "skills",
    () => session.query.reloadSkills(),
    (result) => result.skills.map((skill) => skill.name),
    session.sessionId,
    requestId,
  );
  if (session.closing) return;
  writeEvent(
    {
      event: "skills_and_styles_reloaded",
      session_id: session.sessionId,
      skills,
      output_styles: outputStyles,
    },
    requestId,
  );
}

/** The queue deadline the scheduler applies to a command, if it has one. */
export function commandQueueDeadline(
  command: BridgeCommand,
  requestId: string | undefined,
): QueueDeadline | undefined {
  if (command.command !== "reload_skills_and_styles") {
    return undefined;
  }
  const sessionId = command.session_id;
  return {
    ms: RELOAD_QUEUE_TIMEOUT_MS,
    // The scheduler skips the reload once this has answered, so nothing reloads after the notice.
    onExpired: () => {
      logReloadOutcome(
        "skills and output styles",
        "timeout",
        "did not start: an earlier request for the session is still running",
        sessionId,
        requestId,
      );
      writeEvent(
        {
          event: "skills_and_styles_reload_expired",
          session_id: sessionId,
          after_ms: RELOAD_QUEUE_TIMEOUT_MS,
        },
        requestId,
      );
    },
  };
}

async function settleReload<T>(
  what: "skills" | "output_styles",
  start: () => Promise<T>,
  names: (result: T) => string[],
  sessionId: string,
  requestId: string | undefined,
): Promise<ReloadOutcome> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timedOut = new Promise<"timed_out">((resolve) => {
    timer = setTimeout(() => resolve("timed_out"), RELOAD_REQUEST_TIMEOUT_MS);
  });
  try {
    const result = await Promise.race([start(), timedOut]);
    if (result === "timed_out") {
      logReloadOutcome(what, "timeout", "did not answer", sessionId, requestId);
      return { status: "timed_out", after_ms: RELOAD_REQUEST_TIMEOUT_MS };
    }
    return { status: "reloaded", names: names(result) };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    logReloadOutcome(what, "failure", message, sessionId, requestId);
    return { status: "failed", message };
  } finally {
    clearTimeout(timer);
  }
}

function logReloadOutcome(
  what: string,
  outcome: "failure" | "timeout",
  detail: string,
  sessionId: string,
  requestId: string | undefined,
): void {
  bridgeLogger.warn({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "reload_skills_and_styles_incomplete",
    message: `reload of ${what} did not complete`,
    outcome,
    ...(requestId ? { requestId } : {}),
    sessionId,
    fields: { what, detail },
  });
}

function requireSession(sessionId: string, requestId?: string): SessionState | null {
  const session = sessionById(sessionId);
  if (!session) {
    slashError(sessionId, `unknown session: ${sessionId}`, requestId);
  }
  return session;
}

async function refreshModelControls(session: SessionState): Promise<void> {
  let failure: unknown;
  try {
    await refreshSessionModel(session);
  } catch (error) {
    failure = error;
  }
  await refreshUltracode(session);
  await refreshSessionEffort(session);
  refreshSupportedModesForSession(session);
  emitSessionUpdate(session.sessionId, {
    type: "mode_state_update",
    mode: buildModeState(session, session.mode),
  });
  if (failure) throw failure;
}
