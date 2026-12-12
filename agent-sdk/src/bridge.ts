import { inspectSettings, mutateSetting } from "./bridge/settings_service.js";
import { createRequire } from "node:module";
import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve as resolvePluginPath } from "node:path";
import { pathToFileURL } from "node:url";
import { getSessionMessages } from "@anthropic-ai/claude-agent-sdk";
import type {
  RewindFilesResult as SdkRewindFilesResult,
  SessionMessage,
} from "@anthropic-ai/claude-agent-sdk";
import type {
  BridgeCommand,
  BridgeEvent,
  RewindFilesResult,
  RewindRestoreMode,
  RewindTarget,
} from "./types.js";
import { parseCommandEnvelope } from "./bridge/commands.js";
import {
  writeEvent,
  failConnection,
  slashError,
  emitRuntimeReloadCompleted,
  emitRuntimeReloadHeld,
  emitRuntimeReloadFailed,
  setSessionListingDir,
} from "./bridge/events.js";
import { contentFromPrompt } from "./bridge/message_handlers.js";
import { sessionPluginFolders, updateSessionPlugins } from "./bridge/plugin_inventory.js";
import {
  sessions,
  sessionById,
  createSession,
  closeAllSessions,
  closeSessionWithLogging,
  detachSessionForClose,
  awaitSessionInitialization,
  commitDeferredSession,
  warmSettingsResolver,
  type SessionState,
} from "./bridge/session_lifecycle.js";
import { mapSessionMessagesToUpdates } from "./bridge/history.js";
import { messageText, transcriptPresentation } from "./bridge/transcript_presentation.js";
import { emitAvailableAgentsIfChanged, mapAvailableAgents } from "./bridge/agents.js";
import { mapSdkSlashCommands, updateAvailableCommands } from "./bridge/available_commands.js";
import {
  MCP_STALE_STATUS_REVALIDATION_COOLDOWN_MS,
  emitReconciledMcpSnapshotFromStatuses,
  staleMcpAuthCandidates,
} from "./bridge/mcp.js";
import {
  bridgeLogger,
  detailedDiagnosticsEnabled,
  LOG_TARGETS,
  logBridgeCommandReceived,
} from "./bridge/logger.js";
import { BridgeCommandScheduler } from "./bridge/command_scheduler.js";
import { handleLifecycleCommand } from "./bridge/command_lifecycle.js";
import { handleInteractionCommand } from "./bridge/command_interactions.js";
import { handleMcpCommand } from "./bridge/command_mcp.js";
import {
  commandQueueDeadline,
  handleSessionControlCommand,
} from "./bridge/command_session_control.js";
import { handleSessionDataCommand } from "./bridge/command_session_data.js";
import { handleSubagentCommand } from "./bridge/subagents.js";
import { dispatchSideQuestion } from "./bridge/side_questions.js";
import {
  applySessionEffort,
  applySessionAgent,
  applySessionFastMode,
  emitAgentConfigOptionUpdate,
} from "./bridge/session_preferences.js";

// Re-exports: all symbols that tests and external consumers import from bridge.js.
export { AsyncQueue } from "./bridge/shared.js";
export { asRecordOrNull } from "./bridge/shared.js";
export {
  buildToolResultFields,
  createToolCall,
  isShellToolName,
  normalizeToolKind,
  normalizeToolResultText,
  unwrapToolUseResult,
} from "./bridge/tooling.js";
export { looksLikeAuthRequired } from "./bridge/auth.js";
export { parseCommandEnvelope } from "./bridge/commands.js";
export { buildSessionListOptions } from "./bridge/events.js";
export {
  mapInitSlashCommands,
  mapSdkSlashCommands,
  updateAvailableCommands,
} from "./bridge/available_commands.js";
export {
  mapSessionMessagesToUpdates,
  mapSdkSessions,
} from "./bridge/history.js";
export {
  handleSdkMessage,
  handleTaskSystemMessage,
} from "./bridge/message_handlers.js";
export { mapAvailableAgents } from "./bridge/agents.js";
export {
  buildQueryOptions,
  resolveClaudeCodeSpawnCommand,
} from "./bridge/session_lifecycle.js";
export { mapAvailableModels } from "./bridge/model_metadata.js";
export {
  bridgeMcpConfigToSdk,
  mapMcpServerStatus,
  mapMcpServerStatusConfig,
} from "./bridge/mcp_metadata.js";
export {
  apiProviderIsExternal,
  isKnownApiProvider,
  mapSdkAccountInfo,
  shouldEmitStartupAuthRequiredForAccount,
} from "./bridge/account_metadata.js";
export {
  parseFastModeState,
  parseRateLimitStatus,
  parseRuntimeSessionState,
  parseApiRetryError,
  buildRateLimitUpdate,
  buildApiRetryUpdate,
  normalizeSettingsParseError,
  normalizeSettingsParseErrors,
} from "./bridge/state_parsing.js";
export { MCP_STALE_STATUS_REVALIDATION_COOLDOWN_MS, staleMcpAuthCandidates };
export type {
  SessionState,
  ConnectEventKind,
  PendingPermission,
  PendingQuestion,
} from "./bridge/session_lifecycle.js";

export function buildSessionMutationOptions(
  cwd?: string,
): import("@anthropic-ai/claude-agent-sdk").SessionMutationOptions | undefined {
  return cwd ? { dir: cwd } : undefined;
}

function normalizeRewindTargetText(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

type UserTextParts = {
  firstText: string;
  inputText: string;
};

function userTextPartsFromSessionMessage(message: SessionMessage): UserTextParts | undefined {
  const record = message as unknown as Record<string, unknown>;
  if (record.type !== "user" || transcriptPresentation(message).kind !== "conversation") {
    return undefined;
  }
  const payload = record.message;
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) {
    return undefined;
  }
  const inputText = messageText(payload as Record<string, unknown>);
  const firstText = normalizeRewindTargetText(inputText);
  return firstText ? { firstText, inputText } : undefined;
}

export function rewindTargetsFromSessionMessages(messages: SessionMessage[]): RewindTarget[] {
  const targets: RewindTarget[] = [];
  let previousAssistantUuid: string | undefined;

  messages.forEach((message, index) => {
    const record = message as unknown as Record<string, unknown>;
    const uuid = typeof record.uuid === "string" ? record.uuid.trim() : "";
    if (record.type === "assistant" && uuid) {
      previousAssistantUuid = uuid;
      return;
    }
    const textParts = userTextPartsFromSessionMessage(message);
    if (!uuid || !textParts) {
      return;
    }
    const plan = buildRewindConversationPlan(messages, uuid);
    if (!plan) {
      return;
    }
    targets.push({
      uuid,
      first_text: textParts.firstText,
      input_text: textParts.inputText,
      index,
      ...(previousAssistantUuid ? { previous_assistant_uuid: previousAssistantUuid } : {}),
      ...(plan.resumeSessionAtUuid ? { resume_anchor_uuid: plan.resumeSessionAtUuid } : {}),
    });
  });

  return targets.reverse();
}

type SessionTitleGeneratingQuery = import("@anthropic-ai/claude-agent-sdk").Query & {
  generateSessionTitle: (
    description: string,
    options?: { persist?: boolean },
  ) => Promise<string | null | undefined>;
};

export function canGenerateSessionTitle(
  query: import("@anthropic-ai/claude-agent-sdk").Query,
): query is SessionTitleGeneratingQuery {
  return typeof (query as { generateSessionTitle?: unknown }).generateSessionTitle === "function";
}

export async function generatePersistedSessionTitle(
  query: import("@anthropic-ai/claude-agent-sdk").Query,
  description: string,
): Promise<string> {
  if (!canGenerateSessionTitle(query)) {
    throw new Error("SDK query does not support generateSessionTitle");
  }
  const title = await query.generateSessionTitle(description, {
    persist: true,
  });
  if (typeof title !== "string" || title.trim().length === 0) {
    throw new Error("SDK did not return a generated session title");
  }
  return title;
}

export function buildPromptUserMessage(
  command: Extract<BridgeCommand, { command: "prompt" }>,
  sessionId: string,
): import("@anthropic-ai/claude-agent-sdk").SDKUserMessage | undefined {
  const content = contentFromPrompt(command);
  if (content.length === 0) {
    return undefined;
  }
  return {
    type: "user",
    uuid: command.message_uuid as import("@anthropic-ai/claude-agent-sdk").SDKUserMessage["uuid"],
    session_id: sessionId,
    parent_tool_use_id: null,
    origin: { kind: "human" },
    ...(command.inline_pastes && command.inline_pastes.length > 0
      ? { inline_pastes: command.inline_pastes }
      : {}),
    message: {
      role: "user",
      content,
    },
  };
}

const EXPECTED_AGENT_SDK_VERSION = "0.3.346";
const require = createRequire(import.meta.url);

export function resolveInstalledAgentSdkVersion(): string | undefined {
  try {
    const entryPath = require.resolve("@anthropic-ai/claude-agent-sdk");
    const packageJsonPath = join(dirname(entryPath), "package.json");
    const pkg = JSON.parse(readFileSync(packageJsonPath, "utf8")) as {
      version?: unknown;
    };
    return typeof pkg.version === "string" ? pkg.version : undefined;
  } catch {
    return undefined;
  }
}

export function agentSdkVersionCompatibilityError(): string | undefined {
  const installed = resolveInstalledAgentSdkVersion();
  if (!installed) {
    return (
      `Agent SDK version check failed: unable to resolve installed ` +
      `@anthropic-ai/claude-agent-sdk package.json (expected ${EXPECTED_AGENT_SDK_VERSION}).`
    );
  }
  if (installed === EXPECTED_AGENT_SDK_VERSION) {
    return undefined;
  }
  return (
    `Unsupported @anthropic-ai/claude-agent-sdk version: expected ${EXPECTED_AGENT_SDK_VERSION}, ` +
    `found ${installed}.`
  );
}

export async function handleReloadPluginsCommand(
  session: SessionState,
  requestId?: string,
  force = false,
  addPlugins: string[] = [],
): Promise<void> {
  let result: Awaited<ReturnType<SessionState["query"]["reloadPlugins"]>>;
  try {
    if (addPlugins.some((folder) => /[\p{Cc}\p{Cf}\p{Cs}]/u.test(folder))) {
      throw new Error("Local plugin folder paths cannot contain control or format characters.");
    }
    const options = {
      ...(!force ? { holdOnCacheImpact: true } : {}),
      ...(addPlugins.length
        ? {
            addPlugins: addPlugins.map((folder) => ({
              type: "local" as const,
              path: resolvePluginPath(session.cwd, folder),
            })),
          }
        : {}),
    };
    result = Object.keys(options).length
      ? await session.query.reloadPlugins(options)
      : await session.query.reloadPlugins();
  } catch (error) {
    if (session.closing) return;
    const message = error instanceof Error ? error.message : String(error);
    emitRuntimeReloadFailed(session.sessionId, message, requestId);
    return;
  }
  if (session.closing) return;
  updateSessionPlugins(session, result.plugins);
  const errorCount = result.error_count ?? 0;
  if (result.held === true) {
    emitRuntimeReloadHeld(
      session.sessionId,
      sanitizeRuntimeReloadCacheImpact(result.cache_impact),
      requestId,
      errorCount,
    );
    return;
  }
  try {
    updateAvailableCommands(session, "reload_plugins", mapSdkSlashCommands(result.commands));
    emitAvailableAgentsIfChanged(session, mapAvailableAgents(result.agents));
    await emitReconciledMcpSnapshotFromStatuses(
      session,
      result.mcpServers,
      "reload_plugins",
      requestId,
    );
    if (session.closing) return;
    emitRuntimeReloadCompleted(session.sessionId, requestId, errorCount);
  } catch (error) {
    if (session.closing) return;
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.warn({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "reload_plugins_reconciliation_failed",
      message: "plugin reload applied but host reconciliation failed",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      sessionId: session.sessionId,
      fields: { error_message: message },
    });
    emitRuntimeReloadCompleted(session.sessionId, requestId, errorCount, message);
  }
}

const MAX_CACHE_IMPACT_SERVER_NAMES = 64;
const MAX_CACHE_IMPACT_SERVER_NAME_LENGTH = 256;
const UNSAFE_SERVER_NAME_CHARACTER = /[\p{Cc}\p{Cf}\p{Cs}\p{Z}]/u;

function sanitizeRuntimeReloadCacheImpact(
  value: unknown,
): import("./types.js").RuntimeReloadCacheImpact {
  const impact = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  let invalidServerNameCount = 0;
  const sanitizeNames = (names: unknown): string[] => {
    if (!Array.isArray(names)) {
      return [];
    }
    const safe: string[] = [];
    const seen = new Set<string>();
    for (const value of names) {
      const valid =
        typeof value === "string" &&
        value.length <= MAX_CACHE_IMPACT_SERVER_NAME_LENGTH &&
        !UNSAFE_SERVER_NAME_CHARACTER.test(value) &&
        /^plugin:[^:]+:[^:]+$/.test(value);
      if (!valid) {
        invalidServerNameCount += 1;
        continue;
      }
      if (seen.has(value)) {
        continue;
      }
      if (safe.length >= MAX_CACHE_IMPACT_SERVER_NAMES) {
        invalidServerNameCount += 1;
        continue;
      }
      seen.add(value);
      safe.push(value);
    }
    return safe;
  };
  const lspToolChange = impact.lsp_tool_change;
  return {
    mcp_servers_added: sanitizeNames(impact.mcp_servers_added),
    mcp_servers_removed: sanitizeNames(impact.mcp_servers_removed),
    ...(lspToolChange === "adds" ||
    lspToolChange === "may-add" ||
    lspToolChange === "removes" ||
    lspToolChange === "may-remove"
      ? { lsp_tool_change: lspToolChange }
      : {}),
    invalid_server_name_count: invalidServerNameCount,
  };
}

type ResolvedRewindTarget = {
  inputText: string;
  previousAssistantUuid?: string;
  resumeSessionAtUuid?: string;
  resumeDropsTurnId?: string;
  targetIndex: number;
  retainedMessages: SessionMessage[];
};

export type RewindConversationPlan = ResolvedRewindTarget & {
  resumeUpdates: ReturnType<typeof mapSessionMessagesToUpdates>;
};

function resolveRewindTarget(
  messages: SessionMessage[],
  targetUserMessageId: string,
): ResolvedRewindTarget | null {
  const seenUuids = new Set<string>();
  for (const message of messages) {
    const uuid = (message as unknown as Record<string, unknown>).uuid;
    if (typeof uuid !== "string" || uuid.trim().length === 0 || seenUuids.has(uuid.trim())) {
      return null;
    }
    seenUuids.add(uuid.trim());
  }

  let previousAssistantUuid: string | undefined;
  let previousTextUserIndex: number | undefined;

  for (let index = 0; index < messages.length; index += 1) {
    const message = messages[index];
    const record = message as unknown as Record<string, unknown>;
    const uuid = typeof record.uuid === "string" ? record.uuid.trim() : "";
    if (record.type === "assistant" && uuid) {
      previousAssistantUuid = uuid;
      continue;
    }

    const textParts = userTextPartsFromSessionMessage(message);
    if (!textParts) {
      continue;
    }
    if (uuid === targetUserMessageId) {
      const isLatestTextUser = !messages
        .slice(index + 1)
        .some((candidate) => userTextPartsFromSessionMessage(candidate) !== undefined);
      if (previousTextUserIndex !== undefined) {
        const anchorRecord = messages[index - 1] as unknown as Record<string, unknown>;
        const resumeSessionAtUuid =
          typeof anchorRecord.uuid === "string" ? anchorRecord.uuid.trim() : "";
        if (!resumeSessionAtUuid || index - 1 < previousTextUserIndex) {
          return null;
        }
        return {
          inputText: textParts.inputText,
          previousAssistantUuid,
          resumeSessionAtUuid,
          ...(isLatestTextUser ? { resumeDropsTurnId: uuid } : {}),
          targetIndex: index,
          retainedMessages: messages.slice(0, index),
        };
      }
      return {
        inputText: textParts.inputText,
        targetIndex: index,
        retainedMessages: [],
      };
    }
    if (uuid) {
      previousTextUserIndex = index;
    }
  }

  return null;
}

export function buildRewindConversationPlan(
  messages: SessionMessage[],
  targetUserMessageId: string,
): RewindConversationPlan | null {
  const resolved = resolveRewindTarget(messages, targetUserMessageId);
  if (!resolved) {
    return null;
  }
  return {
    ...resolved,
    resumeUpdates: mapSessionMessagesToUpdates(resolved.retainedMessages),
  };
}

export function mapRewindFilesResult(result: SdkRewindFilesResult): RewindFilesResult {
  const skippedLinks =
    Number.isFinite(result.skippedLinks) &&
    Number.isInteger(result.skippedLinks) &&
    (result.skippedLinks ?? -1) >= 0
      ? result.skippedLinks
      : undefined;
  return {
    can_rewind: result.canRewind,
    ...(result.error ? { error: result.error } : {}),
    files_changed: result.filesChanged ?? [],
    ...(result.insertions !== undefined ? { insertions: result.insertions } : {}),
    ...(result.deletions !== undefined ? { deletions: result.deletions } : {}),
    ...(skippedLinks !== undefined ? { skipped_links: skippedLinks } : {}),
  };
}

async function rewindFiles(
  session: SessionState,
  targetUserMessageId: string,
  dryRun: boolean,
): Promise<RewindFilesResult> {
  if (typeof session.query.rewindFiles !== "function") {
    return {
      can_rewind: false,
      error: "file rewind is not supported by this SDK runtime",
      files_changed: [],
    };
  }
  return mapRewindFilesResult(await session.query.rewindFiles(targetUserMessageId, { dryRun }));
}

function emitRewindResult(
  sessionId: string,
  restoreMode: RewindRestoreMode,
  status: Extract<BridgeEvent, { event: "rewind_result" }>["status"],
  requestId: string | undefined,
  fileResult?: RewindFilesResult,
  message?: string,
): void {
  writeEvent(
    {
      event: "rewind_result",
      session_id: sessionId,
      restore_mode: restoreMode,
      status,
      ...(fileResult ? { file_result: fileResult } : {}),
      ...(message ? { message } : {}),
    },
    requestId,
  );
}

function requestIdFromCommandLine(line: string): string | undefined {
  try {
    const parsed = JSON.parse(line) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return undefined;
    }
    const requestId = (parsed as Record<string, unknown>).request_id;
    return typeof requestId === "string" ? requestId : undefined;
  } catch {
    return undefined;
  }
}

async function prepareConversationRewindCandidate(
  command: Extract<BridgeCommand, { command: "rewind" }>,
  session: SessionState,
  targetUserMessageId: string,
  requestId: string | undefined,
): Promise<SessionState> {
  const historyMessages = await getSessionMessages(command.session_id, {
    dir: session.cwd,
    includeSystemMessages: true,
  });
  const resolved = buildRewindConversationPlan(historyMessages, targetUserMessageId);
  if (!resolved) {
    bridgeLogger.warn({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "rewind_failed",
      message: "conversation rewind target was stale or inconsistent",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      sessionId: session.sessionId,
      fields: {
        target_user_message_id: targetUserMessageId,
        history_message_count: historyMessages.length,
        reason: "target_not_found_or_inconsistent",
      },
    });
    throw new Error(`unknown rewind target: ${targetUserMessageId}`);
  }

  const resumeUpdates = resolved.resumeUpdates;
  const staleSessions = Array.from(sessions.values());
  setSessionListingDir(session.cwd);
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "rewind_target_resolved",
    message: "conversation rewind target resolved",
    outcome: "success",
    ...(requestId ? { requestId } : {}),
    sessionId: session.sessionId,
    fields: {
      target_user_message_id: targetUserMessageId,
      target_index: resolved.targetIndex,
      previous_assistant_uuid: resolved.previousAssistantUuid ?? "<none>",
      history_message_count: historyMessages.length,
      retained_message_count: resolved.retainedMessages.length,
      retained_update_count: resumeUpdates.length,
      stale_session_count: staleSessions.length,
    },
  });

  let candidate: SessionState | undefined;
  try {
    if (!resolved.resumeSessionAtUuid) {
      bridgeLogger.info({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "rewind_first_message_branch",
        message: "conversation rewind target is first user message; creating fresh replacement",
        outcome: "start",
        ...(requestId ? { requestId } : {}),
        sessionId: session.sessionId,
        fields: {
          target_user_message_id: targetUserMessageId,
          history_message_count: historyMessages.length,
          stale_session_count: staleSessions.length,
        },
      });
      candidate = await createSession({
        cwd: session.cwd,
        pluginPaths: sessionPluginFolders(session),
        launchSettings: command.launch_settings,
        connectEvent: "session_replaced",
        requestId,
        deferConnect: true,
        restoredInput: resolved.inputText,
        ...(staleSessions.length > 0 ? { sessionsToCloseAfterConnect: staleSessions } : {}),
      });
    } else {
      candidate = await createSession({
        cwd: session.cwd,
        pluginPaths: sessionPluginFolders(session),
        resume: command.session_id,
        resumeSessionAt: resolved.resumeSessionAtUuid,
        resumeDropsTurn: resolved.resumeDropsTurnId,
        forkSession: true,
        launchSettings: command.launch_settings,
        connectEvent: "session_replaced",
        requestId,
        deferConnect: true,
        ...(resumeUpdates.length > 0 ? { resumeUpdates } : {}),
        restoredInput: resolved.inputText,
        ...(staleSessions.length > 0 ? { sessionsToCloseAfterConnect: staleSessions } : {}),
      });
    }
    await awaitSessionInitialization(candidate);
    bridgeLogger.info({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "rewind_candidate_validated",
      message: "conversation rewind candidate passed initialization and truncation validation",
      outcome: "success",
      ...(requestId ? { requestId } : {}),
      sessionId: candidate.sessionId,
      fields: {
        target_user_message_id: targetUserMessageId,
        resume_session_at: resolved.resumeSessionAtUuid ?? "<none>",
        resume_drops_turn: resolved.resumeSessionAtUuid
          ? (resolved.resumeDropsTurnId ?? "<none>")
          : "<none>",
        retained_message_count: resolved.retainedMessages.length,
        retained_update_count: resumeUpdates.length,
        stale_session_count: staleSessions.length,
      },
    });
    return candidate;
  } catch (error) {
    if (candidate) {
      detachSessionForClose(candidate);
      await closeSessionWithLogging(candidate, {
        reason: "rewind_candidate_rejected",
        requestId,
      });
    }
    throw error;
  }
}

async function handleRewind(
  command: Extract<BridgeCommand, { command: "rewind" }>,
  requestId?: string,
): Promise<void> {
  const session = sessionById(command.session_id);
  if (!session) {
    slashError(command.session_id, `unknown session: ${command.session_id}`, requestId);
    return;
  }
  const targetUserMessageId = command.target_user_message_id.trim();
  if (!targetUserMessageId) {
    slashError(command.session_id, "rewind target cannot be empty", requestId);
    return;
  }

  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "rewind_requested",
    message: "rewind requested",
    outcome: "start",
    ...(requestId ? { requestId } : {}),
    sessionId: session.sessionId,
    fields: {
      target_user_message_id: targetUserMessageId,
      restore_mode: command.restore_mode,
    },
  });

  if (command.restore_mode === "conversation") {
    try {
      const candidate = await prepareConversationRewindCandidate(
        command,
        session,
        targetUserMessageId,
        requestId,
      );
      commitDeferredSession(candidate);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      bridgeLogger.error({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "rewind_failed",
        message: "conversation rewind failed",
        outcome: "failure",
        ...(requestId ? { requestId } : {}),
        sessionId: session.sessionId,
        fields: {
          target_user_message_id: targetUserMessageId,
          restore_mode: command.restore_mode,
          error_message: message,
        },
      });
      slashError(command.session_id, `failed to rewind conversation: ${message}`, requestId);
    }
    return;
  }

  let dryRunResult: RewindFilesResult;
  try {
    dryRunResult = await rewindFiles(session, targetUserMessageId, true);
    if (!dryRunResult.can_rewind) {
      slashError(
        command.session_id,
        dryRunResult.error ?? "failed to dry-run file rewind",
        requestId,
      );
      return;
    }
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.error({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "rewind_failed",
      message: "file rewind failed",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      sessionId: session.sessionId,
      fields: {
        target_user_message_id: targetUserMessageId,
        restore_mode: command.restore_mode,
        error_message: message,
      },
    });
    slashError(command.session_id, `failed to restore code: ${message}`, requestId);
    return;
  }

  if (command.restore_mode === "code") {
    try {
      const appliedFileResult = await rewindFiles(session, targetUserMessageId, false);
      if (!appliedFileResult.can_rewind) {
        slashError(
          command.session_id,
          appliedFileResult.error ?? "failed to restore code",
          requestId,
        );
        return;
      }
      emitRewindResult(
        session.sessionId,
        command.restore_mode,
        "success",
        requestId,
        appliedFileResult,
      );
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      slashError(command.session_id, `failed to restore code: ${message}`, requestId);
    }
    return;
  }

  let candidate: SessionState;
  try {
    candidate = await prepareConversationRewindCandidate(
      command,
      session,
      targetUserMessageId,
      requestId,
    );
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.error({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "rewind_failed",
      message: "conversation candidate failed before file restore",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      sessionId: session.sessionId,
      fields: {
        target_user_message_id: targetUserMessageId,
        restore_mode: command.restore_mode,
        error_message: message,
      },
    });
    slashError(command.session_id, `failed to validate conversation rewind: ${message}`, requestId);
    return;
  }

  let appliedFileResult: RewindFilesResult;
  try {
    appliedFileResult = await rewindFiles(session, targetUserMessageId, false);
    if (!appliedFileResult.can_rewind) {
      throw new Error(appliedFileResult.error ?? "failed to restore code");
    }
  } catch (error) {
    detachSessionForClose(candidate);
    await closeSessionWithLogging(candidate, {
      reason: "rewind_file_apply_failed",
      requestId,
    });
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.error({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "rewind_failed",
      message: "file rewind failed after conversation candidate validation",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      sessionId: session.sessionId,
      fields: {
        target_user_message_id: targetUserMessageId,
        restore_mode: command.restore_mode,
        error_message: message,
      },
    });
    slashError(command.session_id, `failed to restore code: ${message}`, requestId);
    return;
  }

  candidate.pendingRewindResult = {
    event: "rewind_result",
    restore_mode: command.restore_mode,
    status: "success",
    file_result: appliedFileResult,
  };
  try {
    commitDeferredSession(candidate);
  } catch (error) {
    detachSessionForClose(candidate);
    await closeSessionWithLogging(candidate, {
      reason: "rewind_candidate_failed_after_file_apply",
      requestId,
    });
    const message = error instanceof Error ? error.message : String(error);
    emitRewindResult(
      session.sessionId,
      command.restore_mode,
      "partial_failure",
      requestId,
      appliedFileResult,
      `Code was restored, but the conversation candidate could not be committed: ${message}`,
    );
  }
}

async function handleCommand(command: BridgeCommand, requestId?: string): Promise<void> {
  logBridgeCommandReceived(command, requestId);
  const sdkVersionError = agentSdkVersionCompatibilityError();
  if (sdkVersionError && command.command !== "initialize" && command.command !== "shutdown") {
    bridgeLogger.error({
      target: LOG_TARGETS.BRIDGE_LIFECYCLE,
      eventName: "bridge_command_rejected",
      message: "bridge command rejected due to unsupported SDK version",
      outcome: "failure",
      ...(requestId ? { requestId } : {}),
      fields: {
        bridge_command: command.command,
        error_message: sdkVersionError,
      },
    });
    failConnection(sdkVersionError, requestId);
    return;
  }

  switch (command.command) {
    case "list_sessions":
    case "initialize":
    case "create_session":
    case "resume_session":
    case "resume_session_at":
    case "new_session":
    case "shutdown":
      await handleLifecycleCommand(command, requestId, sdkVersionError, {
        buildRewindConversationPlan,
      });
      return;
    case "inspect_settings":
    case "mutate_setting": {
      const session = sessionById(command.session_id);
      let result: import("./types.js").SettingsResult;
      try {
        if (!session || session.closing) throw new Error("No active session for settings.");
        result =
          command.command === "inspect_settings"
            ? {
                persistence: "not_requested",
                application: "blocked",
                snapshot: await inspectSettings(
                  session.cwd,
                  session.availableModels,
                  session.availableAgents,
                  command.app_settings_path,
                ),
              }
            : await mutateSetting(
                session.cwd,
                command.mutation,
                session.availableModels,
                session.availableAgents,
                command.app_settings_path,
              );
      } catch {
        result = {
          persistence: "not_requested",
          application: "blocked",
          error: "Cannot inspect settings for this session.",
        };
      }
      writeEvent({ event: "settings_result", session_id: command.session_id, result }, requestId);
      return;
    }
    case "side_question": {
      const session = sessionById(command.session_id);
      if (!session || session.closing) {
        writeEvent({
          event: "btw_failed",
          session_id: command.session_id,
          btw_id: command.btw_id,
          question: command.question,
          error: "No active SDK query is available for this side question",
        });
        return;
      }
      dispatchSideQuestion(command.session_id, session.query, {
        btwId: command.btw_id,
        question: command.question,
      });
      return;
    }
    case "prompt":
    case "send_queued_now":
    case "cancel_turn":
    case "set_model":
    case "set_mode":
    case "set_effort":
    case "set_thinking":
    case "set_agent":
    case "set_ultracode":
    case "refresh_ultracode":
    case "set_fast_mode":
    case "reload_plugins":
    case "reload_skills_and_styles":
      await handleSessionControlCommand(command, requestId, {
        buildPromptUserMessage,
        applySessionEffort,
        applySessionAgent,
        applySessionFastMode,
        emitAgentConfigOptionUpdate,
        handleReloadPluginsCommand,
      });
      return;
    case "generate_session_title":
    case "rename_session":
    case "get_status_snapshot":
    case "get_context_usage":
    case "get_usage":
    case "get_rewind_targets":
    case "export_session_history":
    case "rewind":
      await handleSessionDataCommand(command, requestId, {
        generatePersistedSessionTitle,
        buildSessionMutationOptions,
        rewindTargetsFromSessionMessages,
        handleRewind,
      });
      return;
    case "list_subagents":
    case "get_subagent_messages":
    case "stop_subagent":
      await handleSubagentCommand(command, requestId);
      return;
    case "mcp_status":
    case "mcp_reconnect":
    case "mcp_toggle":
    case "mcp_set_servers":
    case "mcp_authenticate":
    case "mcp_clear_auth":
    case "mcp_oauth_callback_url":
      await handleMcpCommand(command, requestId);
      return;
    case "permission_response":
    case "question_response":
    case "user_dialog_response":
    case "elicitation_response":
      handleInteractionCommand(command);
      return;
    default:
      bridgeLogger.error({
        target: LOG_TARGETS.BRIDGE_PROTOCOL,
        eventName: "bridge_command_rejected",
        message: "received unsupported bridge command",
        outcome: "failure",
        ...(requestId ? { requestId } : {}),
        fields: {
          bridge_command: (command as { command?: string }).command ?? "unknown",
          reason: "unsupported_command",
        },
      });
      failConnection(
        `unhandled command: ${(command as { command?: string }).command ?? "unknown"}`,
        requestId,
      );
  }
}

/** Schedules one decoded command in its lane, with the queue deadline the command carries. */
export function scheduleBridgeCommand(
  scheduler: BridgeCommandScheduler,
  parsed: { requestId?: string; command: BridgeCommand },
): Promise<void> | undefined {
  return scheduler.schedule(
    parsed.command,
    async () => {
      try {
        const command = parsed.command;
        if (
          command.command === "cancel_turn" &&
          command.message_uuid &&
          scheduler.withdrawPrompt(command.session_id, command.message_uuid)
        ) {
          writeEvent(
            {
              event: "turn_interrupt_receipt",
              session_id: command.session_id,
              withdrawn: command.message_uuid,
            },
            parsed.requestId,
          );
          return;
        }
        await handleCommand(command, parsed.requestId);
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        bridgeLogger.error({
          target: LOG_TARGETS.BRIDGE_PROTOCOL,
          eventName: "bridge_command_failed",
          message: "bridge command handler failed",
          outcome: "failure",
          ...(parsed.requestId ? { requestId: parsed.requestId } : {}),
          ...(parsed.command.command === "create_session" ||
          parsed.command.command === "new_session"
            ? {}
            : "session_id" in parsed.command
              ? { sessionId: parsed.command.session_id }
              : {}),
          fields: {
            bridge_command: parsed.command.command,
            error_message: message,
          },
        });
        failConnection(
          `bridge command failed (${parsed.command.command}): ${message}`,
          parsed.requestId,
        );
      }
    },
    commandQueueDeadline(parsed.command, parsed.requestId),
  );
}

function main(): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_LIFECYCLE,
    eventName: "bridge_process_started",
    message: "bridge process started",
    outcome: "start",
    fields: { pid: process.pid },
  });
  // The app starts the bridge before the user trusts the folder, so the warm-up must not read
  // the project's settings. Any folder loads the same resolver code.
  void warmSettingsResolver(homedir());

  const commandScheduler = new BridgeCommandScheduler();

  const dispatchLine = (line: string): void => {
    if (line.trim().length === 0) {
      return;
    }
    let parsed: { requestId?: string; command: BridgeCommand };
    try {
      parsed = parseCommandEnvelope(line);
    } catch (error) {
      const detailed = detailedDiagnosticsEnabled();
      // JSON.parse quotes the start of the text in its message, and the line may
      // be a prompt, so only a detailed log or the validation text of our own
      // errors (field names, never values) carries the message.
      const message =
        error instanceof SyntaxError && !detailed
          ? "malformed JSON"
          : error instanceof Error
            ? error.message
            : String(error);
      const requestId = requestIdFromCommandLine(line);
      bridgeLogger.error({
        target: LOG_TARGETS.BRIDGE_PROTOCOL,
        eventName: "bridge_command_decode_failed",
        message: "failed to decode bridge command envelope",
        outcome: "failure",
        ...(requestId ? { requestId } : {}),
        sizeBytes: Buffer.byteLength(line),
        fields: {
          error_message: message,
          ...(detailed
            ? { preview: line.slice(0, 240), preview_chars: Math.min(line.length, 240) }
            : {}),
        },
      });
      failConnection(`invalid command envelope: ${message}`, requestId);
      return;
    }

    scheduleBridgeCommand(commandScheduler, parsed);
  };
  // Node readline also recognizes Unicode LS/PS. Those are valid JSON string data,
  // so only LF (with an optional preceding CR) may delimit an NDJSON record.
  const fragments: string[] = [];
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (chunk: string) => {
    let start = 0;
    for (let end = chunk.indexOf("\n"); end >= 0; end = chunk.indexOf("\n", start)) {
      fragments.push(chunk.slice(start, end));
      const line = fragments.join("");
      fragments.length = 0;
      dispatchLine(line.endsWith("\r") ? line.slice(0, -1) : line);
      start = end + 1;
    }
    if (start < chunk.length) fragments.push(chunk.slice(start));
  });

  process.stdin.on("end", () => {
    if (fragments.length > 0) dispatchLine(fragments.join(""));

    commandScheduler.stopAccepting();
    bridgeLogger.info({
      target: LOG_TARGETS.BRIDGE_LIFECYCLE,
      eventName: "bridge_input_closed",
      message: "bridge stdin closed",
      outcome: "success",
    });
    void closeAllSessions({ reason: "bridge_stdin_closed" }).finally(() => {
      bridgeLogger.info({
        target: LOG_TARGETS.BRIDGE_LIFECYCLE,
        eventName: "bridge_shutdown_completed",
        message: "bridge shutdown completed after stdin close",
        outcome: "success",
      });
      process.exit(0);
    });
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main();
}
