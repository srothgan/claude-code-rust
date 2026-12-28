import { restoreResumedToolState } from "./history.js";
import { trackClaudeCodeProcess } from "./open_elsewhere.js";
import { PromptDelivery } from "./prompt_delivery.js";
import { sessionPluginFolders } from "./plugin_inventory.js";
import { randomUUID } from "node:crypto";
import { resetMainAgentActivity, type MainAgentResponse } from "./activity.js";
import { spawn as spawnChild } from "node:child_process";
import fs from "node:fs";
import {
  query,
  resolveSettings,
  type Settings,
  type CanUseTool,
  type PermissionMode,
  type PermissionResult,
  type Query,
  type SDKUserMessage,
  type SettingSource,
  type UserDialogRequest,
  type UserDialogResult,
} from "@anthropic-ai/claude-agent-sdk";
import type {
  CurrentModel,
  AvailableModel,
  BridgeCommand,
  BridgeEvent,
  ElicitationAction,
  ElicitationRequest,
  FastModeState,
  ApiRetryError,
  Json,
  PermissionOutcome,
  PermissionDisplay,
  PermissionRequest,
  QuestionOutcome,
  RefusalFallbackPromptChoice,
  RefusalFallbackPromptPayload,
  SessionLaunchSettings,
  SessionUpdate,
  StartupFailure,
  SystemNoticeSeverity,
  TaskItem,
  ToolCall,
  UserDialogOption,
} from "../types.js";
import {
  buildFlagSettings,
  buildLaunchQueryOptions,
  buildSystemPrompt,
  fileCheckpointingEnabled,
} from "./launch_config.js";
import { bridgeLogger, LOG_TARGETS, logSdkStderrLine } from "./logger.js";
import { AsyncQueue, asRecordOrNull } from "./shared.js";
import { beginSessionModeRead, observeSessionMode } from "./commands.js";
import { waitForAnswer } from "./pending_answer.js";
import { permissionOffer } from "./permissions.js";
import {
  failConnection,
  emitSessionUpdate,
  emitConnectEvent,
  queryOwner,
  setSessionListingDir,
  emitPermissionRequestEvent,
  emitElicitationRequestEvent,
  emitUserDialogRequestEvent,
  emitInteractionCancelled,
  writeEvent,
} from "./events.js";
import { ensureToolCallVisible, setToolCallStatus } from "./tool_calls.js";
import { isToolSearchToolName } from "./tooling.js";
import {
  parseAskUserQuestionPrompts,
  requestExitPlanModeApproval,
  requestAskUserQuestionAnswers,
  EXIT_PLAN_MODE_TOOL_NAME,
  ASK_USER_QUESTION_TOOL_NAME,
} from "./user_interaction.js";
import {
  mapAvailableAgents,
  emitAvailableAgentsIfChanged,
  refreshAvailableAgents,
} from "./agents.js";
import {
  mapSdkSlashCommands,
  updateAvailableCommands,
  type AvailableCommandsSnapshot,
} from "./available_commands.js";
import {
  emitAuthRequired,
  emitFastModeUpdate,
  setFastModeSnapshotIfChanged,
} from "./error_classification.js";
import { mapAvailableModels, resolveCurrentModel, currentModelsEqual } from "./model_metadata.js";
import { shouldEmitStartupAuthRequiredForAccount } from "./account_metadata.js";
import { appliedSettings, readQuerySettings } from "./query_settings.js";
import type { McpAuthMonitorHandle } from "./mcp_monitor.js";
import { closeSideQuestions } from "./side_questions.js";

export { mapAvailableModels, resolveCurrentModel } from "./model_metadata.js";
export { shouldEmitStartupAuthRequiredForAccount } from "./account_metadata.js";

export type ConnectEventKind = "connected" | "session_replaced";

export type PendingRewindResult = Omit<
  Extract<BridgeEvent, { event: "rewind_result" }>,
  "session_id"
>;

const BRIDGE_RUNTIME_PROCESS_NAME =
  process.platform === "win32" ? "claude-rs-bridge-bun.exe" : "claude-rs-bridge-bun";
const BRIDGE_RUNTIME_GUARD_PROMPT =
  `Do not terminate the Claude Rust bridge runtime process \`${BRIDGE_RUNTIME_PROCESS_NAME}\`; ` +
  "when cleaning up development servers, only stop processes by explicit PIDs you started in this session.";

function permissionDisplayFromCanUseOptions(
  options: Parameters<CanUseTool>[2],
): PermissionDisplay | undefined {
  const title = typeof options.title === "string" ? options.title.trim() : "";
  const displayName = typeof options.displayName === "string" ? options.displayName.trim() : "";
  const defaultToNo = options.defaultToNo === true;
  const suppressAlwaysAllowRule = options.suppressAlwaysAllowRule === true;
  if (!title && !displayName && !defaultToNo && !suppressAlwaysAllowRule) {
    return undefined;
  }
  return {
    ...(title ? { title } : {}),
    ...(displayName ? { display_name: displayName } : {}),
    ...(defaultToNo ? { default_to_no: true } : {}),
    ...(suppressAlwaysAllowRule ? { suppress_always_allow_rule: true } : {}),
  };
}

export type PendingPermission = {
  toolName: string;
  inputData: Record<string, unknown>;
} & (
  | { onOutcome: (outcome: PermissionOutcome) => void }
  | { resolve: (result: PermissionResult) => void; offer: ReturnType<typeof permissionOffer> }
);

export type PendingQuestion = {
  onOutcome: (outcome: QuestionOutcome) => void;
  toolName: string;
  inputData: Record<string, unknown>;
};

export type PendingUserDialog = {
  resolve: (choice: RefusalFallbackPromptChoice | "cancelled") => void;
};

export type PendingElicitation = {
  resolve: (result: {
    action: ElicitationAction;
    content?: Record<string, string | number | boolean | string[]>;
  }) => void;
  serverName: string;
  elicitationId?: string;
};

export type PendingWorkerShutdown = {
  reason: string;
};

export type SessionState = {
  sdkCapabilities?: Set<string>;
  pluginInventory?: import("../types.js").SessionPlugin[];
  /** Folders requested at process launch, not evidence of successful loading. */
  pluginLaunchPaths?: string[];
  mainAgentResponse?: MainAgentResponse;
  /** The API response ID of the last top-level response whose stream began. */
  lastStreamedResponseId?: string;
  effortLocked?: boolean;
  ultracode?: import("../types.js").UltracodeSnapshot;
  sessionId: string;
  cwd: string;
  requestedModelId?: string;
  resolvedRuntimeModelId?: string;
  currentModel?: CurrentModel;
  availableModels: AvailableModel[];
  mode: PermissionMode | null;
  supportedModeIds: PermissionMode[];
  runtimeUnavailableModeIds: PermissionMode[];
  supportsBypassPermissionsMode: boolean;
  fastModeState: FastModeState;
  fastModeDisabledReason?: string;
  query: Query;
  initializationTask?: Promise<void>;
  queryConsumerTask?: Promise<void>;
  initializationReady?: boolean;
  resumeSourceId?: string;
  initializationError?: string;
  startupFailure?: StartupFailure;
  deferConnect?: boolean;
  resumeDropsTurn?: string;
  resumeGuardFenceComplete?: boolean;
  deferredBridgeEvents?: Array<{ event: BridgeEvent; requestId?: string }>;
  /** Session notices waiting for the connect event, oldest first. */
  pendingSystemNotices?: Array<{ severity: SystemNoticeSeverity; message: string }>;
  deferredAuthRequired?: { detail?: string };
  input: AsyncQueue<SDKUserMessage>;
  promptDelivery: PromptDelivery;
  connected: boolean;
  closing: boolean;
  connectEvent: ConnectEventKind;
  connectRequestId?: string;
  toolCalls: Map<string, ToolCall>;
  tasksById: Map<string, TaskItem>;
  /** Last runs of removed inventory-only rows; consulted only while absent. */
  removedTaskRuns?: Map<string, string>;
  taskOrder: string[];
  taskToolUseIds: Map<string, string>;
  taskIdsByToolUseId: Map<string, string>;
  pendingPermissions: Map<string, PendingPermission>;
  pendingQuestions: Map<string, PendingQuestion>;
  pendingUserDialogs: Map<string, PendingUserDialog>;
  pendingElicitations: Map<string, PendingElicitation>;
  informationalDedupKeys: Set<string>;
  pendingWorkerShutdown?: PendingWorkerShutdown;
  knownConnectedMcpServers: Set<string>;
  mcpStatusRevalidatedAt: Map<string, number>;
  mcpAuthMonitors: Map<string, McpAuthMonitorHandle>;
  hiddenToolUseIds: Set<string>;
  authHintSent: boolean;
  availableAgents?: import("../types.js").AvailableAgent[];
  availableCommands?: AvailableCommandsSnapshot;
  lastAssistantError?: ApiRetryError;
  sessionsToCloseAfterConnect?: SessionState[];
  resumeUpdates?: SessionUpdate[];
  restoredInput?: string;
  pendingRewindResult?: PendingRewindResult;
  /** Counts title reads, so only the latest one is sent. */
  titleReads?: number;
};

export const sessions = new Map<string, SessionState>();

// The host opts in at initialization, before any create, resume or replacement.
let interactiveApprovals = false;
export function setInteractiveApprovals(enabled: boolean): void {
  interactiveApprovals = enabled;
}
const pendingSessionCloseTasks = new Set<Promise<void>>();

const DEFAULT_SETTING_SOURCES: SettingSource[] = ["user", "project", "local"];

/**
 * The SDK loads its settings resolver on first use, which takes 120-190 ms, almost all of it
 * waiting on I/O; later calls take a few milliseconds for any folder. A session needs that
 * resolver before it can start Claude, so the bridge pays the first-use cost while it waits for
 * its first commands. The result is discarded: each session still resolves its own folder's
 * settings when it starts.
 */
export function warmSettingsResolver(cwd: string): Promise<void> {
  return resolveSettings({ cwd, settingSources: DEFAULT_SETTING_SOURCES }).then(
    () => undefined,
    () => undefined,
  );
}

const REFUSAL_FALLBACK_DIALOG_KIND = "refusal_fallback_prompt";

function optionalString(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function optionalStringArray(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const entries = value.filter((entry): entry is string => typeof entry === "string");
  return entries.length > 0 ? entries : undefined;
}

/**
 * Normalize the camelCase `refusal_fallback_prompt` payload built by the CLI
 * into the snake-case host wire shape. The dialog descriptor requires
 * `originalModel`/`fallbackModel`; the rest are optional metadata.
 */
function normalizeRefusalFallbackPayload(
  payload: Record<string, unknown>,
): RefusalFallbackPromptPayload {
  return {
    original_model: typeof payload.originalModel === "string" ? payload.originalModel : "",
    fallback_model: typeof payload.fallbackModel === "string" ? payload.fallbackModel : "",
    ...(optionalString(payload.apiRefusalCategory) !== undefined
      ? { api_refusal_category: optionalString(payload.apiRefusalCategory) }
      : {}),
    ...(optionalString(payload.guidanceText) !== undefined
      ? { guidance_text: optionalString(payload.guidanceText) }
      : {}),
    ...(optionalStringArray(payload.retractedMessageUuids) !== undefined
      ? {
          retracted_message_uuids: optionalStringArray(payload.retractedMessageUuids),
        }
      : {}),
  };
}

/**
 * Build the selectable options the host renders, mirroring the labels the CLI
 * itself produces (`function Wg$`). `cancelled` is the Esc/decline default and
 * is not a listed option.
 */
function buildRefusalFallbackOptions(payload: RefusalFallbackPromptPayload): UserDialogOption[] {
  return [
    {
      option_id: "retry_fallback",
      label: `Switch to ${payload.fallback_model}`,
    },
    {
      option_id: "edit_prompt",
      label: `Edit prompt and retry with ${payload.original_model}`,
    },
  ];
}

type CloseSessionOptions = {
  reason?: string;
  requestId?: string;
};

export function sessionById(sessionId: string): SessionState | null {
  return sessions.get(sessionId) ?? null;
}

/** One query can mount a new conversation or receive a new session ID.
 * A session replacement starts without a conversation discriminator in Rust. */
export function resetPromptDelivery(
  session: SessionState,
  conversation?: string,
  trigger?: string,
): void {
  session.input.discardBuffered();
  session.promptDelivery.reset(
    conversation ? { id: conversation, initialSessionId: session.sessionId } : undefined,
    trigger,
  );
}

// A prompt can cross the SDK init event in flight. Its previous route is
// valid only for the exact conversation that mounted under that ID.
export function promptSession(sessionId: string, conversationId?: string): SessionState | null {
  const current = sessionById(sessionId);
  if (current || !conversationId) return current;
  for (const candidate of sessions.values()) {
    if (
      candidate.promptDelivery.initialSessionId === sessionId &&
      candidate.promptDelivery.conversationId === conversationId
    )
      return candidate;
  }
  return null;
}

export function updateSessionId(session: SessionState, newSessionId: string): string | undefined {
  if (session.sessionId === newSessionId) return;
  const continuedConversation =
    session.connected && session.promptDelivery.initialSessionId === session.sessionId
      ? session.promptDelivery.conversationId
      : undefined;
  if (!continuedConversation) {
    resetMainAgentActivity(session);
    if (session.connected) resetPromptDelivery(session);
    closeSideQuestions(session.sessionId, session.query);
  }
  if (sessions.get(session.sessionId) === session) sessions.delete(session.sessionId);
  session.ultracode = undefined;
  session.sessionId = newSessionId;
  if (!session.deferConnect && !session.closing) sessions.set(newSessionId, session);
  return continuedConversation;
}

export function beginSessionClose(session: SessionState): void {
  resetMainAgentActivity(session);
  session.closing = true;
  session.pendingSystemNotices = undefined;
  for (const [toolUseId, toolCall] of session.toolCalls) {
    if (toolCall.status === "detached") {
      setToolCallStatus(session, toolUseId, "killed");
    }
  }
  session.ultracode = undefined;
  closeSideQuestions(session.sessionId, session.query);
  for (const monitor of session.mcpAuthMonitors.values()) {
    monitor.controller.abort();
  }
}

export function detachSessionForClose(session: SessionState): void {
  beginSessionClose(session);
  if (sessions.get(session.sessionId) === session) {
    sessions.delete(session.sessionId);
  }
}

export function trackSessionCloseTask(task: Promise<void>): void {
  const ownedTask = task.catch((error: unknown) => {
    bridgeLogger.error({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "session_close_task_failed",
      message: "background session cleanup failed",
      outcome: "failure",
      fields: {
        error_message: error instanceof Error ? error.message : String(error),
      },
    });
  });
  pendingSessionCloseTasks.add(ownedTask);
  void ownedTask.then(() => {
    pendingSessionCloseTasks.delete(ownedTask);
  });
}

async function waitForPendingSessionCloseTasks(): Promise<void> {
  while (pendingSessionCloseTasks.size > 0) {
    await Promise.all(Array.from(pendingSessionCloseTasks));
  }
}

export async function closeSession(session: SessionState): Promise<void> {
  beginSessionClose(session);
  const mcpAuthMonitors = Array.from(session.mcpAuthMonitors.values());
  session.mcpAuthMonitors.clear();
  session.input.close();
  session.query.close();
  for (const pending of session.pendingPermissions.values()) {
    if ("onOutcome" in pending) pending.onOutcome({ outcome: "cancelled" });
    else pending.resolve({ behavior: "deny", message: "Session closed" });
  }
  session.pendingPermissions.clear();
  for (const pending of session.pendingQuestions.values()) {
    pending.onOutcome({ outcome: "cancelled" });
  }
  session.pendingQuestions.clear();
  for (const pending of session.pendingUserDialogs.values()) {
    pending.resolve("cancelled");
  }
  session.pendingUserDialogs.clear();
  for (const pending of session.pendingElicitations.values()) {
    pending.resolve({ action: "cancel" });
  }
  session.pendingElicitations.clear();
  await Promise.all(
    [
      // A rejected candidate can reach EOF while initialization is still pending.
      // Its continuations check closing before they can publish anything.
      session.deferConnect ? undefined : session.initializationTask,
      session.queryConsumerTask,
      ...mcpAuthMonitors.map((monitor) => monitor.task),
    ].filter((task) => task !== undefined),
  );
}

export async function closeSessionWithLogging(
  session: SessionState,
  options: CloseSessionOptions = {},
): Promise<void> {
  await closeSession(session);
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "session_closed",
    message: "session closed",
    outcome: "success",
    sessionId: session.sessionId,
    ...(options.requestId ? { requestId: options.requestId } : {}),
    fields: { reason: options.reason ?? "unspecified" },
  });
}

export async function closeAllSessions(options: CloseSessionOptions = {}): Promise<void> {
  const active = Array.from(sessions.values());
  sessions.clear();
  await Promise.all(
    active.map((session) =>
      closeSessionWithLogging(session, {
        reason: options.reason ?? "bulk_close",
        requestId: options.requestId,
      }),
    ),
  );
  await waitForPendingSessionCloseTasks();
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "all_sessions_closed",
    message: "all sessions closed",
    outcome: "success",
    ...(options.requestId ? { requestId: options.requestId } : {}),
    count: active.length,
    fields: { reason: options.reason ?? "bulk_close" },
  });
}

export async function createSession(params: {
  cwd: string;
  pluginPaths?: string[];
  resume?: string;
  resumeSessionAt?: string;
  resumeDropsTurn?: string;
  forkSession?: boolean;
  sessionId?: string;
  deferConnect?: boolean;
  launchSettings: SessionLaunchSettings;
  connectEvent: ConnectEventKind;
  requestId?: string;
  sessionsToCloseAfterConnect?: SessionState[];
  resumeUpdates?: SessionUpdate[];
  restoredInput?: string;
  pendingRewindResult?: PendingRewindResult;
}): Promise<SessionState> {
  const previous = params.resume ? sessions.get(params.resume) : undefined;
  const pluginPaths = params.pluginPaths ?? (previous ? sessionPluginFolders(previous) : []);
  const input = new AsyncQueue<SDKUserMessage>();
  const provisionalSessionId =
    params.sessionId ?? (params.resume && !params.forkSession ? params.resume : randomUUID());
  const initialMode = params.launchSettings.permission_mode ?? null;
  const supportsBypassPermissionsMode =
    startupPermissionModeOptions(params.launchSettings).allowDangerouslySkipPermissions === true;
  const historyUpdateCount = params.resumeUpdates?.length ?? 0;
  const staleSessionCount = params.sessionsToCloseAfterConnect?.length ?? 0;

  let session!: SessionState;
  const canUseTool: CanUseTool = async (toolName, inputData, options) => {
    const toolUseId = options.toolUseID;
    if (!session || session.deferConnect || session.closing)
      return { behavior: "deny", message: "Session is unavailable", toolUseID: toolUseId };
    const unchecked = options.autoModeUnchecked === true;
    if (unchecked) {
      // Hidden searches have no reviewable card. A plan must not pre-authorize
      // later calls, and an empty questionnaire cannot collect an answer.
      if (
        !interactiveApprovals ||
        !session?.connected ||
        session.closing ||
        sessions.get(session.sessionId) !== session ||
        options.signal.aborted ||
        !toolUseId ||
        !toolName.trim() ||
        session.hiddenToolUseIds.has(toolUseId) ||
        session.pendingPermissions.has(toolUseId) ||
        session.pendingQuestions.has(toolUseId) ||
        isToolSearchToolName(toolName) ||
        (toolName === EXIT_PLAN_MODE_TOOL_NAME &&
          Array.isArray(inputData.allowedPrompts) &&
          inputData.allowedPrompts.length > 0) ||
        (toolName === ASK_USER_QUESTION_TOOL_NAME &&
          parseAskUserQuestionPrompts(inputData).length === 0)
      ) {
        return {
          behavior: "deny",
          message: "Automatic review unavailable and this call cannot be approved individually.",
          toolUseID: toolUseId,
        };
      }
    }
    if (isToolSearchToolName(toolName)) {
      session?.hiddenToolUseIds.add(toolUseId);
      return {
        behavior: "allow",
        updatedInput: inputData,
        toolUseID: toolUseId,
      };
    }
    const existing = ensureToolCallVisible(session, toolUseId, toolName, inputData);
    if (!unchecked && toolName === EXIT_PLAN_MODE_TOOL_NAME) {
      return await requestExitPlanModeApproval(
        session,
        toolUseId,
        inputData,
        existing,
        options.signal,
      );
    }
    if (!unchecked && toolName === ASK_USER_QUESTION_TOOL_NAME) {
      return await requestAskUserQuestionAnswers(
        session,
        toolUseId,
        inputData,
        existing,
        options.signal,
      );
    }

    // A streamed tool preview can differ from the actual callback arguments.
    const display: PermissionDisplay | undefined = unchecked
      ? {
          auto_mode_unchecked: { tool_name: toolName, input: inputData as Json },
          default_to_no: true,
        }
      : permissionDisplayFromCanUseOptions(options);
    const offer = permissionOffer(
      toolName,
      options.suggestions,
      options.suppressAlwaysAllowRule === true,
      unchecked,
    );
    const request: PermissionRequest = {
      tool_call: existing,
      options: offer.options,
      ...(display ? { display } : {}),
      ...(options.mcpServer &&
      typeof options.mcpServer.name === "string" &&
      typeof options.mcpServer.source === "string"
        ? {
            mcp_server: {
              name: options.mcpServer.name,
              source: options.mcpServer.source,
            },
          }
        : {}),
    };
    bridgeLogger.info({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "permission_request_created",
      message: "permission request created",
      outcome: "start",
      sessionId: session.sessionId,
      toolCallId: toolUseId,
      count: request.options.length,
      fields: {
        tool_name: toolName,
        agent_id: options.agentID,
        blocked_path: options.blockedPath ?? "<none>",
        decision_reason: options.decisionReason ?? "<none>",
        mcp_server_name: request.mcp_server?.name,
        mcp_server_source: request.mcp_server?.source,
      },
    });
    const result = await waitForAnswer<PermissionResult, PendingPermission>(
      session.pendingPermissions,
      toolUseId,
      (resolve) => ({
        resolve,
        toolName,
        inputData,
        offer,
      }),
      () => emitPermissionRequestEvent(session.sessionId, request),
      options.signal,
      () => {
        emitInteractionCancelled(session.sessionId, toolUseId);
        setToolCallStatus(session, toolUseId, "failed", "Permission cancelled");
        return { behavior: "deny", message: "Permission cancelled", toolUseID: toolUseId };
      },
    );
    if (unchecked && result.behavior === "allow" && toolName === ASK_USER_QUESTION_TOOL_NAME) {
      return requestAskUserQuestionAnswers(session, toolUseId, inputData, existing, options.signal);
    }
    return result;
  };

  const claudeCodeExecutable = process.env.CLAUDE_CODE_EXECUTABLE;
  const sdkDebugFile = process.env.CLAUDE_RS_SDK_DEBUG_FILE;
  const enableSdkDebug = process.env.CLAUDE_RS_SDK_DEBUG === "1" || Boolean(sdkDebugFile);
  const enableSpawnDebug = process.env.CLAUDE_RS_SDK_SPAWN_DEBUG === "1";
  if (claudeCodeExecutable && !fs.existsSync(claudeCodeExecutable)) {
    throw new Error(`CLAUDE_CODE_EXECUTABLE does not exist: ${claudeCodeExecutable}`);
  }

  let queryHandle: Query;
  let effortLocked: boolean;
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "session_create_started",
    message: "session creation started",
    outcome: "start",
    ...(params.requestId ? { requestId: params.requestId } : {}),
    sessionId: provisionalSessionId,
    fields: {
      cwd: params.cwd,
      connect_event: params.connectEvent,
      resume_requested: params.resume !== undefined,
      resume_session_at: params.resumeSessionAt ?? "<none>",
      resume_drops_turn: params.resumeDropsTurn ?? "<none>",
      fork_session: params.forkSession === true,
      history_update_count: historyUpdateCount,
      stale_session_count: staleSessionCount,
      sdk_debug_enabled: enableSdkDebug,
      sdk_debug_file_configured: Boolean(sdkDebugFile),
      sdk_spawn_debug_enabled: enableSpawnDebug,
    },
  });
  try {
    const { effective: resolvedSettings, sources } = await resolveSettings({
      cwd: params.cwd,
      settingSources: DEFAULT_SETTING_SOURCES,
    });
    effortLocked = sources.some(
      (source) => source.source === "managed" && source.settings.lockedEffortLevel !== undefined,
    );
    queryHandle = query({
      prompt: input,
      options: buildQueryOptions({
        cwd: params.cwd,
        pluginPaths,
        resume: params.resume,
        resumeSessionAt: params.resumeSessionAt,
        resumeDropsTurn: params.resumeDropsTurn,
        forkSession: params.forkSession,
        launchSettings: params.launchSettings,
        effortLocked,
        resolvedSettings,
        provisionalSessionId,
        input,
        canUseTool,
        claudeCodeExecutable,
        sdkDebugFile,
        enableSdkDebug,
        enableSpawnDebug,
        querySession: () => session,
      }),
    });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    bridgeLogger.error({
      target: LOG_TARGETS.APP_SESSION,
      eventName: "session_query_failed",
      message: "session query creation failed",
      outcome: "failure",
      ...(params.requestId ? { requestId: params.requestId } : {}),
      sessionId: provisionalSessionId,
      fields: {
        cwd: params.cwd,
        resume_requested: params.resume !== undefined,
        resume_session_at: params.resumeSessionAt ?? "<none>",
        error_message: message,
      },
    });
    throw new Error(
      `query() failed: runtime_executable=${process.execPath}; cwd=${params.cwd}; ` +
        `resume=${params.resume ?? "<none>"}; ` +
        `CLAUDE_CODE_EXECUTABLE=${claudeCodeExecutable ?? "<unset>"}; error=${message}`,
    );
  }

  session = {
    sessionId: provisionalSessionId,
    cwd: params.cwd,
    pluginLaunchPaths: pluginPaths,
    ...(params.launchSettings.model ? { requestedModelId: params.launchSettings.model } : {}),
    availableModels: [],
    mode: initialMode,
    supportedModeIds: [],
    runtimeUnavailableModeIds: [],
    supportsBypassPermissionsMode,
    fastModeState: "off",
    query: queryHandle,
    effortLocked,
    input,
    promptDelivery: new PromptDelivery(),
    connected: false,
    ...(params.deferConnect ? { deferConnect: true } : {}),
    ...(params.resumeDropsTurn ? { resumeDropsTurn: params.resumeDropsTurn } : {}),
    closing: false,
    connectEvent: params.connectEvent,
    connectRequestId: params.requestId,
    toolCalls: new Map<string, ToolCall>(),
    tasksById: new Map<string, TaskItem>(),
    taskOrder: [],
    taskToolUseIds: new Map<string, string>(),
    taskIdsByToolUseId: new Map<string, string>(),
    pendingPermissions: new Map<string, PendingPermission>(),
    pendingQuestions: new Map<string, PendingQuestion>(),
    pendingUserDialogs: new Map<string, PendingUserDialog>(),
    pendingElicitations: new Map<string, PendingElicitation>(),
    informationalDedupKeys: new Set<string>(),
    knownConnectedMcpServers: new Set<string>(),
    mcpStatusRevalidatedAt: new Map<string, number>(),
    mcpAuthMonitors: new Map<string, McpAuthMonitorHandle>(),
    hiddenToolUseIds: new Set<string>(),
    authHintSent: false,
    ...(params.resumeUpdates && params.resumeUpdates.length > 0
      ? { resumeUpdates: params.resumeUpdates }
      : {}),
    ...(params.restoredInput !== undefined ? { restoredInput: params.restoredInput } : {}),
    ...(params.pendingRewindResult !== undefined
      ? { pendingRewindResult: params.pendingRewindResult }
      : {}),
    ...(params.sessionsToCloseAfterConnect
      ? { sessionsToCloseAfterConnect: params.sessionsToCloseAfterConnect }
      : {}),
  };
  if (params.resumeUpdates) restoreResumedToolState(session, params.resumeUpdates);
  refreshCurrentModel(session);
  const { refreshSupportedModesForSession } = await import("./commands.js");
  refreshSupportedModesForSession(session);
  if (!session.deferConnect) sessions.set(provisionalSessionId, session);
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "session_query_started",
    message: "session query started",
    outcome: "success",
    ...(params.requestId ? { requestId: params.requestId } : {}),
    sessionId: session.sessionId,
    fields: {
      cwd: session.cwd,
      connect_event: session.connectEvent,
      resume_requested: params.resume !== undefined,
      resume_session_at: params.resumeSessionAt ?? "<none>",
      resume_drops_turn: params.resumeDropsTurn ?? "<none>",
      fork_session: params.forkSession === true,
    },
  });
  bridgeLogger.info({
    target: LOG_TARGETS.APP_SESSION,
    eventName: "session_create_registered",
    message: "session registered in bridge state",
    outcome: "success",
    ...(params.requestId ? { requestId: params.requestId } : {}),
    sessionId: session.sessionId,
    count: sessions.size,
    fields: {
      active_session_count: sessions.size,
      connect_event: session.connectEvent,
    },
  });

  startSessionTasks(session, params.requestId);
  return session;
}

function endConnectedStream(session: SessionState, detail?: string): void {
  if (session.closing || sessions.get(session.sessionId) !== session) return;
  sessions.delete(session.sessionId);
  // closeSession waits for this consumer, so let shutdown join the cleanup.
  trackSessionCloseTask(closeSessionWithLogging(session, { reason: "stream_ended" }));
  failConnection(
    detail
      ? `agent stream failed: ${detail}`
      : "The agent session ended unexpectedly. Resume the conversation to continue.",
  );
}

export function startSessionTasks(session: SessionState, requestId?: string): void {
  queryOwner.run(session, () => runSessionTasks(session, requestId));
}

function runSessionTasks(session: SessionState, requestId?: string): void {
  // In stream-input mode the SDK may defer init until input arrives.
  // Trigger initialization explicitly so the Rust UI can receive `connected`
  // before the first user prompt.
  const modeRead = beginSessionModeRead(session);
  session.initializationTask = session.query
    .initializationResult()
    .then(async (result) => {
      if (session.closing || session.startupFailure) {
        return;
      }
      // The pinned runtime reports this field, although the SDK declarations omit it.
      if (modeRead()) {
        observeSessionMode(session, asRecordOrNull(result)?.current_permission_mode);
      }
      bridgeLogger.info({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "session_initialization_completed",
        message: "session initialization completed",
        outcome: "success",
        ...(session.connectRequestId ? { requestId: session.connectRequestId } : {}),
        sessionId: session.sessionId,
        fields: {
          available_model_count: Array.isArray(result.models) ? result.models.length : 0,
          connect_event: session.connectEvent,
          history_update_count: session.resumeUpdates?.length ?? 0,
        },
      });
      const fastModeChanged = setFastModeSnapshotIfChanged(
        session,
        result.fast_mode_state,
        result.fast_mode_disabled_reason,
      );
      const [
        { beginUltracodeRead, refreshUltracode },
        { beginSessionModelRead, refreshSessionModel },
        { beginSessionEffortRead, refreshSessionEffort },
      ] = await Promise.all([
        import("./ultracode.js"),
        import("./session_model.js"),
        import("./effort.js"),
      ]);
      // One applied-settings read serves Ultracode, model and effort. Each guard starts with the
      // read, so a streamed init that lands while it is in flight still wins.
      const settings = readQuerySettings(session.query);
      const applied = settings.then(appliedSettings);
      applied.catch(() => {
        // Each consumer reports its own verification failure.
      });
      const ultracodeRead = { applied, current: beginUltracodeRead(session) };
      const modelRead = { applied, current: beginSessionModelRead(session) };
      const effortRead = beginSessionEffortRead(session, settings);
      await refreshUltracode(session, session.connected, ultracodeRead);
      if (session.closing || session.startupFailure) {
        return;
      }
      session.availableModels = mapAvailableModels(result.models);
      try {
        await refreshSessionModel(session, session.connected, modelRead);
      } catch (error) {
        bridgeLogger.warn({
          target: LOG_TARGETS.APP_SESSION,
          eventName: "model_verification_failed",
          message: "Current model could not be verified",
          outcome: "failure",
          sessionId: session.sessionId,
          fields: { error_message: String(error) },
        });
      }
      const { buildModeState, refreshSupportedModesForSession } = await import("./commands.js");
      if (session.closing || session.startupFailure) {
        return;
      }
      refreshSupportedModesForSession(session);
      emitAvailableAgentsIfChanged(session, mapAvailableAgents(result.agents));
      if (session.initializationError) return;
      if (!session.connected && session.deferConnect) {
        session.initializationReady = true;
      } else if (!session.connected) {
        void emitConnectEvent(session);
      } else {
        emitSessionUpdate(session.sessionId, {
          type: "mode_state_update",
          mode: buildModeState(session, session.mode),
        });
        if (fastModeChanged) {
          emitFastModeUpdate(session);
        }
      }
      // Proactively detect missing auth from account info so the UI can
      // show the login hint immediately, without waiting for the first prompt.
      await refreshSessionEffort(session, effortRead);
      if (shouldEmitStartupAuthRequiredForAccount(result.account)) {
        emitAuthRequired(session);
      }
      updateAvailableCommands(
        session,
        "session_result_commands",
        mapSdkSlashCommands(result.commands),
      );
      refreshAvailableAgents(session);
    })
    .catch(async (error) => {
      // On process exit the SDK queues the result before rejecting initialization.
      // Let the consumer drain queued frames before reporting a generic failure.
      await new Promise<void>((resolve) => setImmediate(resolve));
      if (session.closing || session.startupFailure) {
        return;
      }
      if (session.connected) {
        return;
      }
      const message = error instanceof Error ? error.message : String(error);
      session.initializationError = message;
      bridgeLogger.error({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "session_initialization_failed",
        message: "session initialization failed before connect",
        outcome: "failure",
        ...(session.connectRequestId ? { requestId: session.connectRequestId } : {}),
        sessionId: session.sessionId,
        fields: { error_message: message },
      });
      if (!session.deferConnect) {
        failConnection(`agent initialization failed: ${message}`, session.connectRequestId);
      }
      session.connectRequestId = undefined;
    });

  session.queryConsumerTask = (async () => {
    try {
      for await (const message of session.query) {
        // Lazy import to break circular dependency at module-evaluation time.
        const { handleSdkMessage } = await import("./message_handlers.js");
        if (session.closing) {
          // A shutdown may drain a final disk-loss warning. A replaced query
          // must never publish to the successor, even under the same ID.
          if (
            session.connected &&
            sessions.size === 0 &&
            message.type === "system" &&
            message.subtype === "session_writes_lost"
          ) {
            queryOwner.exit(() => handleSdkMessage(session, message));
          }
          continue;
        }
        handleSdkMessage(session, message);
        if (session.startupFailure) return;
      }
      {
        // Lazy import to break circular dependency at module-evaluation time.
        const { flushPendingWorkerShutdown } = await import("./message_handlers.js");
        resetMainAgentActivity(session);
        flushPendingWorkerShutdown(session);
      }
      if (session.connected) {
        endConnectedStream(session);
      } else if (!session.startupFailure && !session.closing) {
        bridgeLogger.error({
          target: LOG_TARGETS.APP_SESSION,
          eventName: "session_stream_ended_before_connect",
          message: "session stream ended before connect",
          outcome: "failure",
          ...(requestId ? { requestId } : {}),
          sessionId: session.sessionId,
        });
        session.initializationError = "agent stream ended before session initialization";
        if (!session.deferConnect) {
          failConnection("agent stream ended before session initialization", requestId);
        }
      }
    } catch (error) {
      resetMainAgentActivity(session);
      if (session.startupFailure || session.closing) {
        return;
      }
      if (session.connected) {
        // SDK 0.3.346 can wrap the last result (including assistant text)
        // in an error_result exception when the process subsequently exits.
        const detail =
          asRecordOrNull(error)?.errorClass === "error_result"
            ? undefined
            : error instanceof Error
              ? error.message
              : String(error);
        endConnectedStream(session, detail);
        return;
      }
      const message = error instanceof Error ? error.message : String(error);
      session.initializationError = message;
      bridgeLogger.error({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "session_stream_failed_before_connect",
        message: "session stream failed before connect",
        outcome: "failure",
        ...(requestId ? { requestId } : {}),
        sessionId: session.sessionId,
        fields: { error_message: message },
      });
      if (!session.deferConnect) {
        failConnection(`agent stream failed: ${message}`, requestId);
      }
    }
  })();
}

export async function awaitSessionInitialization(session: SessionState): Promise<void> {
  if (session.deferConnect && session.queryConsumerTask)
    await Promise.race([session.initializationTask, session.queryConsumerTask]);
  else await session.initializationTask;
  if (session.deferConnect && session.resumeDropsTurn && !session.initializationError) {
    // The guard is evaluated at fork time and a refusal is delivered as a result event,
    // not as a rejected initialization request. A post-initialize control response is
    // the protocol barrier proving that startup messages have reached the SDK; yield
    // once more so the bridge's query consumer can process the already-enqueued result.
    try {
      await session.query.getContextUsage({ detail: "summary" });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      bridgeLogger.warn({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "session_resume_guard_barrier_failed",
        message: "guarded resume control fence failed",
        outcome: "failure",
        sessionId: session.sessionId,
        fields: { error_message: message },
      });
      throw new Error(`guarded resume validation fence failed: ${message}`);
    }
    await new Promise<void>((resolve) => setImmediate(resolve));
    session.resumeGuardFenceComplete = true;
  }
  if (session.initializationError) {
    throw new Error(session.initializationError);
  }
  if (session.deferConnect && !session.initializationReady) {
    throw new Error("candidate session did not reach initialization readiness");
  }
  if (!session.deferConnect && !session.connected) {
    throw new Error("session did not connect after initialization");
  }
}

export function commitDeferredSession(session: SessionState): void {
  if (
    session.closing ||
    !session.deferConnect ||
    !session.initializationReady ||
    session.initializationError ||
    (session.resumeDropsTurn !== undefined && !session.resumeGuardFenceComplete)
  ) {
    throw new Error("candidate session is not ready to commit");
  }
  const deferredAuthRequired = session.deferredAuthRequired;
  session.deferredAuthRequired = undefined;
  sessions.set(session.sessionId, session);
  setSessionListingDir(session.cwd);
  session.deferConnect = false;
  void emitConnectEvent(session);
  if (deferredAuthRequired) {
    emitAuthRequired(session, deferredAuthRequired.detail);
  }
}

type QueryOptionsBuilderParams = {
  cwd: string;
  pluginPaths?: string[];
  resolvedSettings: Settings;
  effortLocked?: boolean;
  resume?: string;
  resumeSessionAt?: string;
  resumeDropsTurn?: string;
  forkSession?: boolean;
  launchSettings: SessionLaunchSettings;
  provisionalSessionId: string;
  input: AsyncQueue<SDKUserMessage>;
  canUseTool: CanUseTool;
  claudeCodeExecutable?: string;
  sdkDebugFile?: string;
  enableSdkDebug: boolean;
  enableSpawnDebug: boolean;
  querySession: () => SessionState | undefined;
};

function logSdkProcessSpawnStarted(
  options: {
    command: string;
    args: string[];
    cwd?: string;
  },
  includeArgsPreview: boolean,
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_SDK,
    eventName: "sdk_spawn_started",
    message: "spawning Claude Code process",
    outcome: "start",
    fields: {
      command: options.command,
      cwd: options.cwd ?? "<none>",
      arg_count: options.args.length,
      ...(includeArgsPreview ? { args_preview: options.args.slice(0, 5) } : {}),
    },
  });
}

export function resolveClaudeCodeSpawnCommand(command: string): string {
  return command === "bun" ? process.execPath : command;
}

function logSdkProcessSpawned(
  sessionId: string | undefined,
  child: ReturnType<typeof spawnChild>,
  cwd: string | undefined,
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_SDK,
    eventName: "sdk_spawned",
    message: "Claude Code process spawned",
    outcome: "success",
    ...(sessionId ? { sessionId } : {}),
    fields: {
      cwd: cwd ?? "<none>",
      pid: child.pid ?? "<none>",
    },
  });
}

function logSdkProcessExit(
  sessionId: string | undefined,
  code: number | null,
  signal: NodeJS.Signals | null,
): void {
  const exitedCleanly = code === 0 && signal === null;
  const logger = exitedCleanly ? bridgeLogger.info : bridgeLogger.warn;
  logger({
    target: LOG_TARGETS.BRIDGE_SDK,
    eventName: "sdk_process_exited",
    message: "Claude Code process exited",
    outcome: exitedCleanly ? "success" : "failure",
    ...(sessionId ? { sessionId } : {}),
    fields: {
      exit_code: code ?? "<none>",
      exit_signal: signal ?? "<none>",
    },
  });
}

function startupPermissionModeOptions(launchSettings: SessionLaunchSettings): {
  permissionMode?: PermissionMode;
  allowDangerouslySkipPermissions?: boolean;
} {
  const permissionMode = launchSettings.permission_mode;
  if (!permissionMode) return {};
  return permissionMode === "bypassPermissions"
    ? { permissionMode, allowDangerouslySkipPermissions: true }
    : { permissionMode };
}

export function buildQueryOptions(params: QueryOptionsBuilderParams) {
  const sessionIdForLogs = () => params.querySession()?.sessionId ?? params.provisionalSessionId;
  // External runtimes can predate initialization over stdin.
  const delivery = params.claudeCodeExecutable ? ("argv" as const) : ("initialize" as const);
  const systemPrompt = buildSystemPrompt(params.launchSettings, BRIDGE_RUNTIME_GUARD_PROMPT);
  const permissionModeOptions = startupPermissionModeOptions(params.launchSettings);
  // Host capability restrictions, laid over any --settings layer rather than copied
  // from user preferences.
  const settings = buildFlagSettings(params.launchSettings, params.resolvedSettings);
  return {
    cwd: params.cwd,
    ...(params.pluginPaths?.length
      ? { plugins: params.pluginPaths.map((path) => ({ type: "local" as const, path })) }
      : {}),
    includePartialMessages: true,
    promptSuggestions: true,
    // SDK sessions need an explicit recording opt-in; their recording gate
    // otherwise ignores the JSON preference. Claude still applies environment restrictions.
    enableFileCheckpointing: fileCheckpointingEnabled(
      params.launchSettings,
      params.resolvedSettings,
    ),
    agentProgressSummaries: true,
    // Without it the SDK reports only SessionStart and Setup hooks, so a failed
    // PreToolUse, PostToolUse or Stop hook would leave no trace.
    includeHookEvents: true,
    // Proposal tools require native review and lifecycle surfaces that the
    // public headless SDK does not currently expose to this host.
    disallowedTools: ["ProposeSkills", "SetGoal"],
    executable: "bun" as const,
    ...(params.resume ? {} : { sessionId: params.provisionalSessionId }),
    settings,
    ...(params.launchSettings.model !== undefined ? { model: params.launchSettings.model } : {}),
    ...permissionModeOptions,
    ...(!params.effortLocked && params.launchSettings.effort !== undefined
      ? { effort: params.launchSettings.effort }
      : {}),
    ...(params.launchSettings.agent !== undefined ? { agent: params.launchSettings.agent } : {}),
    ...buildLaunchQueryOptions(params.launchSettings, params),
    mcpServersDelivery: delivery,
    settingsDelivery: delivery,
    toolConfig: { askUserQuestion: { previewFormat: "markdown" as const } },
    systemPrompt,
    ...(params.claudeCodeExecutable
      ? { pathToClaudeCodeExecutable: params.claudeCodeExecutable }
      : {}),
    ...(params.enableSdkDebug ? { debug: true } : {}),
    ...(params.sdkDebugFile ? { debugFile: params.sdkDebugFile } : {}),
    stderr: (line: string) => {
      if (line.trim().length > 0) {
        logSdkStderrLine(line);
      }
    },
    spawnClaudeCodeProcess: (options: {
      command: string;
      args: string[];
      cwd?: string;
      env: Record<string, string | undefined>;
      signal: AbortSignal;
    }) => {
      const command = resolveClaudeCodeSpawnCommand(options.command);
      const env = {
        ...options.env,
        CLAUDE_CODE_STARTUP_FAILURE_RESULTS: "1",
        // Without this the CLI holds initialize for up to 5s while configured MCP servers
        // connect; they keep connecting in the background and their tools arrive when ready.
        MCP_CONNECTION_NONBLOCKING: options.env.MCP_CONNECTION_NONBLOCKING ?? "1",
      };
      const spawnOptions = { ...options, command, env };
      logSdkProcessSpawnStarted(spawnOptions, params.enableSpawnDebug);
      const child = spawnChild(command, options.args, {
        cwd: options.cwd,
        env,
        signal: options.signal,
        stdio: ["pipe", "pipe", "pipe"],
        windowsHide: true,
      });
      trackClaudeCodeProcess(child);
      logSdkProcessSpawned(sessionIdForLogs() || undefined, child, options.cwd);
      child.on("error", (error) => {
        const sessionId = sessionIdForLogs();
        bridgeLogger.error({
          target: LOG_TARGETS.BRIDGE_SDK,
          eventName: "sdk_spawn_failed",
          message: "Claude Code process spawn failed",
          outcome: "failure",
          ...(sessionId ? { sessionId } : {}),
          errorCode: (error as NodeJS.ErrnoException).code ?? "<none>",
          fields: { error_message: error.message },
        });
      });
      child.on("exit", (code, signal) => {
        logSdkProcessExit(sessionIdForLogs() || undefined, code, signal);
      });
      return child;
    },
    // Match the Claude Code CLI defaults to avoid emitting an empty
    // --setting-sources argument.
    settingSources: DEFAULT_SETTING_SOURCES,
    resume: params.resume,
    ...(params.resumeSessionAt ? { resumeSessionAt: params.resumeSessionAt } : {}),
    ...(params.resumeDropsTurn ? { resumeDropsTurn: params.resumeDropsTurn } : {}),
    ...(params.forkSession ? { forkSession: true, sessionId: params.provisionalSessionId } : {}),
    canUseTool: params.canUseTool,
    ...(interactiveApprovals ? { askWhenAutoModeCannotCheck: true } : {}),
    onElicitation: async (
      request: {
        mode?: string;
        serverName?: string;
        message?: string;
        url?: string;
        elicitationId?: string;
        requestedSchema?: Record<string, unknown>;
      },
      options: { signal: AbortSignal; requestId: string },
    ) => {
      const requestId = options.requestId;
      const mode =
        request.mode === "form" || request.mode === "url"
          ? request.mode
          : typeof request.url === "string" && request.url.trim().length > 0
            ? "url"
            : "form";
      const normalized: ElicitationRequest = {
        request_id: requestId,
        field_order:
          request.requestedSchema?.properties &&
          typeof request.requestedSchema.properties === "object" &&
          !Array.isArray(request.requestedSchema.properties)
            ? Object.keys(request.requestedSchema.properties)
            : [],
        server_name:
          typeof request.serverName === "string" && request.serverName.trim().length > 0
            ? request.serverName
            : "unknown",
        message:
          typeof request.message === "string" && request.message.trim().length > 0
            ? request.message
            : "<no message>",
        mode,
        ...(typeof request.url === "string" && request.url.trim().length > 0
          ? { url: request.url }
          : {}),
        ...(typeof request.elicitationId === "string" && request.elicitationId.trim().length > 0
          ? { elicitation_id: request.elicitationId }
          : {}),
        ...(request.requestedSchema
          ? {
              requested_schema: request.requestedSchema as Record<string, Json>,
            }
          : {}),
      };
      bridgeLogger.info({
        target: LOG_TARGETS.BRIDGE_PERMISSION,
        eventName: "elicitation_request_created",
        message: "elicitation request created",
        outcome: "start",
        sessionId: sessionIdForLogs(),
        requestId,
        fields: {
          server_name: normalized.server_name,
          mode: normalized.mode,
          has_url: normalized.url !== undefined,
        },
      });
      const currentSession = params.querySession();
      if (
        !currentSession ||
        currentSession.deferConnect ||
        currentSession.closing ||
        currentSession.pendingElicitations.has(requestId)
      )
        return { action: "cancel" as const };
      const sessionId = currentSession.sessionId;
      let published = false;
      return await waitForAnswer<
        {
          action: ElicitationAction;
          content?: Record<string, string | number | boolean | string[]>;
        },
        PendingElicitation
      >(
        currentSession.pendingElicitations,
        requestId,
        (resolve) => ({
          resolve,
          serverName: normalized.server_name,
          elicitationId: normalized.elicitation_id,
        }),
        () => {
          published = true;
          emitElicitationRequestEvent(sessionId, normalized);
        },
        options.signal,
        () => ({ action: "cancel" }),
        () => {
          if (published)
            writeEvent({
              event: "elicitation_settled",
              session_id: sessionId,
              settlement: { request_id: requestId, session_closing: currentSession.closing },
            });
        },
      );
    },
    // The SDK "fails closed" and never emits a dialog kind unless it is declared
    // here. We declare the one refusal-related kind we render: when the API
    // returns a hard `stop_reason: "refusal"` and a fallback model is configured,
    // the CLI emits `request_user_dialog` and the host renders the chooser below.
    supportedDialogKinds: [REFUSAL_FALLBACK_DIALOG_KIND],
    // Host policy for `request_user_dialog` control requests. Unknown kinds are
    // logged and left unsettled by returning `null`. For `refusal_fallback_prompt`, we surface an
    // interactive chooser in the TUI and route the user's decision back to the
    // CLI as `{ behavior: "completed", result: <choice> }` (or cancelled on
    // decline/abort/teardown).
    onUserDialog: async (
      request: UserDialogRequest,
      options: { signal: AbortSignal; requestId: string },
    ): Promise<UserDialogResult | null> => {
      if (request.dialogKind !== REFUSAL_FALLBACK_DIALOG_KIND) {
        bridgeLogger.warn({
          target: LOG_TARGETS.APP_SESSION,
          eventName: "user_dialog_received",
          message: "request_user_dialog received for unknown kind; unsupported",
          outcome: "unsupported",
          sessionId: sessionIdForLogs(),
          ...(typeof request.toolUseID === "string" ? { toolCallId: request.toolUseID } : {}),
          fields: { dialog_kind: request.dialogKind },
        });
        return null;
      }

      const payload = normalizeRefusalFallbackPayload(request.payload);
      const requestId = options.requestId;
      const dialogRequest = {
        request_id: requestId,
        dialog_kind: REFUSAL_FALLBACK_DIALOG_KIND as typeof REFUSAL_FALLBACK_DIALOG_KIND,
        payload,
        options: buildRefusalFallbackOptions(payload),
      };
      bridgeLogger.info({
        target: LOG_TARGETS.APP_SESSION,
        eventName: "user_dialog_received",
        message: "request_user_dialog received; awaiting host decision",
        outcome: "start",
        sessionId: sessionIdForLogs(),
        requestId,
        ...(typeof request.toolUseID === "string" ? { toolCallId: request.toolUseID } : {}),
        fields: {
          dialog_kind: request.dialogKind,
          original_model: payload.original_model,
          fallback_model: payload.fallback_model,
        },
      });

      const currentSession = params.querySession();
      if (
        !currentSession ||
        currentSession.deferConnect ||
        currentSession.closing ||
        currentSession.pendingUserDialogs.has(requestId)
      )
        return { behavior: "cancelled" };
      const choice = await waitForAnswer<
        RefusalFallbackPromptChoice | "cancelled",
        PendingUserDialog
      >(
        currentSession.pendingUserDialogs,
        requestId,
        (resolve) => ({ resolve }),
        () => emitUserDialogRequestEvent(sessionIdForLogs(), dialogRequest),
        options.signal,
        () => {
          emitInteractionCancelled(currentSession.sessionId, requestId);
          return "cancelled";
        },
      );

      return choice === "cancelled"
        ? { behavior: "cancelled" }
        : { behavior: "completed", result: choice };
    },
  };
}

export function handlePermissionResponse(
  command: Extract<BridgeCommand, { command: "permission_response" }>,
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "permission_response_received",
    message: "permission response received",
    outcome: "success",
    sessionId: command.session_id,
    toolCallId: command.tool_call_id,
    fields: {
      response_kind: command.outcome.outcome,
      selected_option:
        command.outcome.outcome === "selected" ? command.outcome.option_id : "cancelled",
    },
  });
  const session = sessionById(command.session_id);
  if (!session) {
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "permission_response_dropped",
      message: "permission response dropped for unknown session",
      outcome: "dropped",
      sessionId: command.session_id,
      toolCallId: command.tool_call_id,
      fields: { reason: "unknown_session" },
    });
    return;
  }
  const resolver = session.pendingPermissions.get(command.tool_call_id);
  if (!resolver) {
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "permission_response_dropped",
      message: "permission response dropped without a pending resolver",
      outcome: "dropped",
      sessionId: command.session_id,
      toolCallId: command.tool_call_id,
      fields: { reason: "missing_pending_resolver" },
    });
    return;
  }

  const outcome = command.outcome as PermissionOutcome;
  if ("onOutcome" in resolver) {
    bridgeLogger.info({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "permission_response_applied",
      message: "permission response applied to outcome callback",
      outcome: "success",
      sessionId: command.session_id,
      toolCallId: command.tool_call_id,
      fields: {
        tool_name: resolver.toolName,
        response_kind: outcome.outcome,
        selected_option: outcome.outcome === "selected" ? outcome.option_id : "cancelled",
      },
    });
    resolver.onOutcome(outcome);
    return;
  }
  const permissionResult = resolver.offer.result(outcome, command.tool_call_id, resolver.inputData);
  const selectedOption = outcome.outcome === "selected" ? outcome.option_id : "cancelled";
  if (permissionResult.behavior === "allow") {
    setToolCallStatus(session, command.tool_call_id, "in_progress");
  } else {
    setToolCallStatus(session, command.tool_call_id, "failed", permissionResult.message);
  }
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "permission_response_applied",
    message: "permission response applied",
    outcome: "success",
    sessionId: command.session_id,
    toolCallId: command.tool_call_id,
    fields: {
      tool_name: resolver.toolName,
      response_kind: outcome.outcome,
      selected_option: selectedOption,
      behavior: permissionResult.behavior,
    },
  });
  resolver.resolve(permissionResult);
}

export function handleQuestionResponse(
  command: Extract<BridgeCommand, { command: "question_response" }>,
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "question_response_received",
    message: "question response received",
    outcome: "success",
    sessionId: command.session_id,
    toolCallId: command.tool_call_id,
    fields: { response_kind: command.outcome.outcome },
  });
  const session = sessionById(command.session_id);
  if (!session) {
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "question_response_dropped",
      message: "question response dropped for unknown session",
      outcome: "dropped",
      sessionId: command.session_id,
      toolCallId: command.tool_call_id,
      fields: { reason: "unknown_session" },
    });
    return;
  }
  const resolver = session.pendingQuestions.get(command.tool_call_id);
  if (!resolver) {
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "question_response_dropped",
      message: "question response dropped without a pending resolver",
      outcome: "dropped",
      sessionId: command.session_id,
      toolCallId: command.tool_call_id,
      fields: { reason: "missing_pending_resolver" },
    });
    return;
  }
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "question_response_applied",
    message: "question response applied",
    outcome: "success",
    sessionId: command.session_id,
    toolCallId: command.tool_call_id,
    fields: {
      tool_name: resolver.toolName,
      response_kind: command.outcome.outcome,
      selected_option_count:
        command.outcome.outcome === "answered" ? command.outcome.selected_option_ids.length : 0,
      has_annotation:
        command.outcome.outcome === "answered" && command.outcome.annotation !== undefined,
    },
  });
  resolver.onOutcome(command.outcome);
}

export function handleUserDialogResponse(
  command: Extract<BridgeCommand, { command: "user_dialog_response" }>,
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "user_dialog_response_received",
    message: "user dialog response received",
    outcome: "success",
    sessionId: command.session_id,
    requestId: command.request_id,
    fields: {
      response_kind: command.outcome.outcome,
      selected_option:
        command.outcome.outcome === "selected" ? command.outcome.option_id : "cancelled",
    },
  });
  const session = sessionById(command.session_id);
  if (!session) {
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "user_dialog_response_dropped",
      message: "user dialog response dropped for unknown session",
      outcome: "dropped",
      sessionId: command.session_id,
      requestId: command.request_id,
      fields: { reason: "unknown_session" },
    });
    return;
  }
  const pending = session.pendingUserDialogs.get(command.request_id);
  if (!pending) {
    // Idempotent: a late or duplicate response for an already-resolved request
    // (e.g. the dialog was cancelled on abort/teardown first) is a no-op.
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "user_dialog_response_dropped",
      message: "user dialog response dropped without a pending request",
      outcome: "dropped",
      sessionId: command.session_id,
      requestId: command.request_id,
      fields: { reason: "missing_pending_request" },
    });
    return;
  }
  const choice = command.outcome.outcome === "selected" ? command.outcome.option_id : "cancelled";
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "user_dialog_response_applied",
    message: "user dialog response applied",
    outcome: "success",
    sessionId: command.session_id,
    requestId: command.request_id,
    fields: { choice },
  });
  pending.resolve(choice);
}

export function handleElicitationResponse(
  command: Extract<BridgeCommand, { command: "elicitation_response" }>,
): void {
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "elicitation_response_received",
    message: "elicitation response received",
    outcome: "success",
    sessionId: command.session_id,
    requestId: command.elicitation_request_id,
    fields: {
      action: command.action,
      has_content: command.content !== undefined,
    },
  });
  const session = sessionById(command.session_id);
  if (!session) {
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "elicitation_response_dropped",
      message: "elicitation response dropped for unknown session",
      outcome: "dropped",
      sessionId: command.session_id,
      requestId: command.elicitation_request_id,
      fields: { reason: "unknown_session" },
    });
    return;
  }
  const pending = session.pendingElicitations.get(command.elicitation_request_id);
  if (!pending) {
    bridgeLogger.warn({
      target: LOG_TARGETS.BRIDGE_PERMISSION,
      eventName: "elicitation_response_dropped",
      message: "elicitation response dropped without pending request",
      outcome: "dropped",
      sessionId: command.session_id,
      requestId: command.elicitation_request_id,
      fields: { reason: "missing_pending_request" },
    });
    return;
  }
  bridgeLogger.info({
    target: LOG_TARGETS.BRIDGE_PERMISSION,
    eventName: "elicitation_response_applied",
    message: "elicitation response applied",
    outcome: "success",
    sessionId: command.session_id,
    requestId: command.elicitation_request_id,
    fields: {
      action: command.action,
      server_name: pending.serverName,
      has_content: command.content !== undefined,
    },
  });
  const content = command.action === "accept" ? command.content : undefined;
  if (
    content !== undefined &&
    Object.values(content).some(
      (value) =>
        !(
          typeof value === "string" ||
          typeof value === "boolean" ||
          (typeof value === "number" && Number.isFinite(value)) ||
          (Array.isArray(value) && value.every((item) => typeof item === "string"))
        ),
    )
  ) {
    // Fail closed; never silently discard answers or log their values.
    pending.resolve({ action: "cancel" });
    return;
  }
  pending.resolve({
    action: command.action,
    ...(content !== undefined
      ? {
          content: content as Record<string, string | number | boolean | string[]>,
        }
      : {}),
  });
}
export function emitCurrentModelUpdate(session: SessionState): boolean {
  if (!session.connected || !session.currentModel) {
    return false;
  }
  emitSessionUpdate(session.sessionId, {
    type: "current_model_update",
    current_model: session.currentModel,
  });
  return true;
}

export function refreshCurrentModel(session: SessionState, emitUpdate = false): boolean {
  const nextModel = resolveCurrentModel(session);
  if (currentModelsEqual(session.currentModel, nextModel)) {
    return false;
  }
  session.currentModel = nextModel;
  if (emitUpdate) {
    emitCurrentModelUpdate(session);
  }
  return true;
}
