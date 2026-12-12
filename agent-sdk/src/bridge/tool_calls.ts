import { isDeepStrictEqual } from "node:util";
import { proactiveNotification } from "./notifications.js";
import type { TaskMetadata, ToolCall, ToolCallUpdateFields } from "../types.js";
import { emitSessionUpdate } from "./events.js";
import { bridgeLogger, diagnosticEnabled, LOG_TARGETS, type LogLevel } from "./logger.js";
import type { SessionState } from "./session_lifecycle.js";
import { asRecordOrNull } from "./shared.js";
import { applyTaskLifecycleState, applyTaskToolResult } from "./tasks.js";
import { activeTaskIdForToolUse, unlinkTaskToolUse } from "./task_links.js";
import {
  applyToolNonExecutionMetadata,
  backgroundToolLaunchTaskIdFromResult,
  buildToolResultFields,
  createToolCall,
  isAgentLikeToolName,
  isShellToolName,
  type ToolResultMetadata,
} from "./tooling.js";
import { appendResourceLinks } from "./resource_links.js";

type ToolUpdateKind =
  | "initial"
  | "refresh"
  | "progress"
  | "result"
  | "summary"
  | "status"
  | "finalize"
  | "task_started"
  | "task_progress"
  | "task_updated"
  | "task_notification";

export type ToolCorrelationMetadata = {
  requestId?: string;
  subagentType?: string;
  taskDescription?: string;
  parentAgentId?: string;
};

const TASK_LIFECYCLE_TOOL_NAMES = new Set(["Agent", "Task", "Monitor", "Workflow"]);

function jsonSize(value: unknown): number | undefined {
  if (value === undefined) {
    return undefined;
  }
  try {
    return Buffer.byteLength(JSON.stringify(value));
  } catch {
    return undefined;
  }
}

export function toolNameFromMeta(meta: ToolCall["meta"] | undefined): string | undefined {
  if (!meta || typeof meta !== "object") {
    return undefined;
  }
  const claudeCode =
    "claudeCode" in meta && meta.claudeCode && typeof meta.claudeCode === "object"
      ? meta.claudeCode
      : undefined;
  const toolName =
    claudeCode && "toolName" in claudeCode && typeof claudeCode.toolName === "string"
      ? claudeCode.toolName
      : "";
  return toolName || undefined;
}

function toolName(base: ToolCall | undefined, fields?: ToolCallUpdateFields): string | undefined {
  const fieldMeta = fields?.meta;
  if (fieldMeta && typeof fieldMeta === "object") {
    const fromFields = toolNameFromMeta(fieldMeta);
    if (fromFields) {
      return fromFields;
    }
  }
  return toolNameFromMeta(base?.meta);
}

export function toolAcceptsTaskLifecycle(base: ToolCall | undefined): boolean {
  const baseToolName = toolName(base);
  return Boolean(
    baseToolName &&
      (TASK_LIFECYCLE_TOOL_NAMES.has(baseToolName) ||
        isShellToolName(baseToolName) ||
        baseToolName.startsWith("mcp__")),
  );
}

export function toolPreservesTaskNotificationOutput(base: ToolCall | undefined): boolean {
  return isShellToolName(toolName(base) ?? "");
}

/** Foreground Agent, Task and shell calls complete with their own tool result. */
export function defersTaskNotificationCompletion(base: ToolCall | undefined): boolean {
  const baseToolName = toolName(base) ?? "";
  return isAgentLikeToolName(baseToolName) || isShellToolName(baseToolName);
}

function classifyFailureKind(rawOutput: string | undefined): "refused" | "timeout" | "failed" {
  if (!rawOutput) {
    return "failed";
  }
  const normalized = rawOutput.trim().toLowerCase();
  if (
    normalized.includes("permission denied") ||
    normalized.includes("cancelled by user") ||
    normalized.includes("plan rejected") ||
    normalized.includes("question cancelled")
  ) {
    return "refused";
  }
  if (normalized.includes("timed out") || normalized.includes("timeout")) {
    return "timeout";
  }
  return "failed";
}

function updateOutcome(status: ToolCall["status"] | undefined): string {
  switch (status) {
    case "completed":
      return "success";
    case "failed":
    case "killed":
      return "failure";
    case "in_progress":
      return "partial";
    case "pending":
      return "start";
    default:
      return "partial";
  }
}

function parentToolUseIdFromMeta(meta: ToolCall["meta"] | undefined): string | null {
  if (!meta || typeof meta !== "object") {
    return null;
  }
  const claudeCode =
    "claudeCode" in meta && meta.claudeCode && typeof meta.claudeCode === "object"
      ? meta.claudeCode
      : undefined;
  const parentToolUseId =
    claudeCode && "parentToolUseId" in claudeCode && typeof claudeCode.parentToolUseId === "string"
      ? claudeCode.parentToolUseId
      : null;
  return parentToolUseId;
}

function applyToolCorrelationMetadata(
  toolCall: ToolCall,
  metadata: ToolCorrelationMetadata | undefined,
): void {
  if (!metadata?.requestId && !metadata?.subagentType && !metadata?.taskDescription) {
    return;
  }
  const meta =
    toolCall.meta && typeof toolCall.meta === "object" && !Array.isArray(toolCall.meta)
      ? (toolCall.meta as Record<string, unknown>)
      : {};
  const claudeCode =
    meta.claudeCode && typeof meta.claudeCode === "object" && !Array.isArray(meta.claudeCode)
      ? (meta.claudeCode as Record<string, unknown>)
      : {};
  toolCall.meta = {
    ...meta,
    claudeCode: {
      ...claudeCode,
      ...(metadata.requestId ? { requestId: metadata.requestId } : {}),
      ...(metadata.subagentType ? { subagentType: metadata.subagentType } : {}),
      ...(metadata.taskDescription ? { taskDescription: metadata.taskDescription } : {}),
    },
  };
}

function mergeTaskMetadata(
  current: ToolCall["task_metadata"] | undefined,
  update: ToolCallUpdateFields["task_metadata"],
): ToolCall["task_metadata"] {
  if (update === undefined) {
    return current;
  }
  const merged = {
    ...(current ?? {}),
    ...update,
  };
  if (update.subagent_retry?.state === "clear") {
    delete merged.subagent_retry;
  }
  if (!merged.progress_description) delete merged.progress_description;
  return merged;
}

export function applyFieldsToBase(
  base: ToolCall,
  fields: ToolCallUpdateFields,
  composed = false,
): void {
  if (fields.title !== undefined) {
    base.title = fields.title;
  }
  if (fields.kind !== undefined) {
    base.kind = fields.kind;
  }
  if (fields.status !== undefined) {
    base.status = fields.status;
  }
  if (fields.raw_input !== undefined) {
    base.raw_input = fields.raw_input;
  }
  if (fields.raw_output !== undefined) {
    base.raw_output = fields.raw_output;
  }
  if (fields.locations !== undefined) {
    base.locations = fields.locations;
  }
  if (fields.output_metadata !== undefined) {
    fields.output_metadata = {
      ...(base.output_metadata?.timing ? { timing: base.output_metadata.timing } : {}),
      ...fields.output_metadata,
    };
    base.output_metadata = fields.output_metadata;
  }
  if (fields.task_metadata !== undefined) {
    fields.task_metadata = composed
      ? fields.task_metadata
      : mergeTaskMetadata(base.task_metadata, fields.task_metadata);
    base.task_metadata = fields.task_metadata;
  }
  if (fields.meta !== undefined) {
    base.meta = fields.meta;
  }
  if (fields.content !== undefined) {
    base.content = fields.content;
  }
}

function logToolCallSubmitted(
  sessionId: string,
  toolCall: ToolCall,
  updateKind: "initial" | "refresh",
): void {
  if (!diagnosticEnabled("info")) {
    return;
  }
  bridgeLogger.info({
    target: LOG_TARGETS.APP_TOOL,
    eventName: "tool_call_submitted",
    message: "tool call submitted",
    outcome: "success",
    sessionId,
    toolCallId: toolCall.tool_call_id,
    sizeBytes: jsonSize(toolCall.raw_input),
    fields: {
      submission_kind: updateKind,
      tool_name: toolNameFromMeta(toolCall.meta),
      tool_title: toolCall.title,
      tool_kind: toolCall.kind,
      status: toolCall.status,
      content_block_count: toolCall.content.length,
      location_count: toolCall.locations.length,
      has_output_metadata: toolCall.output_metadata !== undefined,
    },
  });
}

function logToolCallUpdateEmitted(
  sessionId: string,
  toolUseId: string,
  fields: ToolCallUpdateFields,
  base: ToolCall | undefined,
  updateKind: ToolUpdateKind,
): void {
  const nextStatus = fields.status ?? base?.status;
  const level: LogLevel =
    nextStatus === "failed" || nextStatus === "killed"
      ? "warn"
      : nextStatus === "completed"
        ? "info"
        : "debug";
  if (!diagnosticEnabled(level)) {
    return;
  }
  const rawOutput = typeof fields.raw_output === "string" ? fields.raw_output : base?.raw_output;
  const failureKind = nextStatus === "failed" ? classifyFailureKind(rawOutput) : undefined;
  const commonEvent = {
    target: LOG_TARGETS.APP_TOOL,
    eventName: "tool_call_update_emitted",
    message: "tool call update emitted",
    outcome: updateOutcome(nextStatus),
    sessionId,
    toolCallId: toolUseId,
    sizeBytes: jsonSize(fields.raw_input),
    fields: {
      update_kind: updateKind,
      tool_name: toolName(base, fields),
      previous_status: base?.status,
      next_status: nextStatus,
      title_changed: fields.title !== undefined && fields.title !== base?.title,
      content_block_count: fields.content?.length,
      location_count: fields.locations?.length,
      raw_output_chars: rawOutput?.length,
      has_output_metadata:
        fields.output_metadata !== undefined || base?.output_metadata !== undefined,
      has_task_metadata: fields.task_metadata !== undefined || base?.task_metadata !== undefined,
      failure_kind: failureKind,
    },
  } as const;
  bridgeLogger[level](commonEvent);
}

function emitInitialToolCall(
  session: SessionState,
  toolCall: ToolCall,
  updateKind: "initial" | "refresh" = "initial",
): void {
  session.toolCalls.set(toolCall.tool_call_id, toolCall);
  logToolCallSubmitted(session.sessionId, toolCall, updateKind);
  emitSessionUpdate(session.sessionId, {
    type: "tool_call",
    tool_call: toolCall,
  });
}

function taskTitleContext(
  session: SessionState,
  name: string,
  input: Record<string, unknown>,
): { taskSubject?: string } {
  const taskId =
    name === "TaskUpdate"
      ? typeof input.taskId === "string"
        ? input.taskId
        : ""
      : name === "TaskOutput" || name === "TaskStop"
        ? typeof input.task_id === "string"
          ? input.task_id
          : typeof input.shell_id === "string"
            ? input.shell_id
            : ""
        : "";
  if (!taskId) {
    return {};
  }
  const task = session.tasksById.get(taskId);
  return {
    ...(task?.subject ? { taskSubject: task.subject } : {}),
  };
}

export function isTerminalToolStatus(status: ToolCallUpdateFields["status"]): boolean {
  return status === "completed" || status === "failed" || status === "killed";
}

function acceptsProgressDescription(
  session: SessionState,
  base: ToolCall,
  fields?: ToolCallUpdateFields,
): boolean {
  const name = toolName(base, fields) ?? "";
  if (!isShellToolName(name) && name !== "Agent" && name !== "Monitor") return false;
  // A task can own a real launch subject even when the tool input is missing.
  // Synthetic links use the task ID or tool title as a placeholder.
  const taskId = activeTaskIdForToolUse(session, base.tool_call_id);
  const subject = taskId ? session.tasksById.get(taskId)?.subject.trim() : undefined;
  if (subject && subject !== taskId && subject !== base.title) return false;
  const input = asRecordOrNull(fields?.raw_input ?? base.raw_input);
  const meta = asRecordOrNull(asRecordOrNull(fields?.meta ?? base.meta)?.claudeCode);
  return ![
    input?.description,
    meta?.taskDescription,
    fields?.task_metadata?.task_description ?? base.task_metadata?.task_description,
  ].some((value) => typeof value === "string" && value.trim());
}

export function normalizeToolCallUpdateFields(
  base: ToolCall | undefined,
  fields: ToolCallUpdateFields,
  updateKind: ToolUpdateKind,
): boolean {
  const baseTerminal = isTerminalToolStatus(base?.status);
  if (
    baseTerminal &&
    (fields.status === "pending" ||
      fields.status === "in_progress" ||
      fields.status === "detached" ||
      updateKind.startsWith("task_"))
  )
    return false;
  // Nested shell and Monitor launches can have only a text acknowledgement.
  // The preceding task_started already established independent execution.
  if (
    updateKind === "result" &&
    base?.status === "detached" &&
    (toolName(base) === "Monitor" || isShellToolName(toolName(base) ?? "")) &&
    fields.status === "completed" &&
    !fields.output_metadata?.non_execution &&
    !fields.output_metadata?.rewritten_by_plugin
  ) {
    fields.status = "detached";
  }
  // All SDK launch and lifecycle adapters converge here. A running task keeps
  // its independent execution state across acknowledgements and progress.
  if (
    (fields.status === "pending" ||
      fields.status === "in_progress" ||
      fields.status === undefined) &&
    (fields.task_metadata?.is_backgrounded === true || base?.status === "detached")
  ) {
    fields.status = "detached";
  }
  const nextStatus = fields.status ?? base?.status;
  const terminal = isTerminalToolStatus(nextStatus);
  const hasActiveRetry =
    base?.task_metadata?.subagent_retry?.state === "waiting" ||
    fields.task_metadata?.subagent_retry?.state === "waiting";
  if (terminal && hasActiveRetry) {
    fields.task_metadata = {
      ...(fields.task_metadata ?? {}),
      subagent_retry: { state: "clear" },
    };
  }
  return true;
}

export function emitToolCallUpdate(
  session: SessionState,
  toolUseId: string,
  fields: ToolCallUpdateFields,
  updateKind: ToolUpdateKind,
  sourceMessageUuid?: string,
): void {
  const base = session.toolCalls.get(toolUseId);
  if (!normalizeToolCallUpdateFields(base, fields, updateKind)) return;
  if (
    base?.task_metadata?.progress_description &&
    (isTerminalToolStatus(fields.status) || !acceptsProgressDescription(session, base, fields))
  ) {
    fields.task_metadata = { ...fields.task_metadata, progress_description: undefined };
  }
  if (updateKind === "task_started" && !Object.keys(fields).length) return;
  logToolCallUpdateEmitted(session.sessionId, toolUseId, fields, base, updateKind);
  if (base) {
    if (sourceMessageUuid) {
      base.source_message_uuid = sourceMessageUuid;
    }
    // Compose the complete metadata before publication; the receiver replaces
    // the projection and must not merge a second copy of these semantics.
    applyFieldsToBase(base, fields);
  } else if (fields.task_metadata !== undefined) {
    fields.task_metadata = mergeTaskMetadata(undefined, fields.task_metadata);
  }
  emitSessionUpdate(session.sessionId, {
    type: "tool_call_update",
    tool_call_update: {
      tool_call_id: toolUseId,
      ...(sourceMessageUuid ? { source_message_uuid: sourceMessageUuid } : {}),
      fields,
    },
  });
}

export function emitToolCall(
  session: SessionState,
  toolUseId: string,
  name: string,
  input: Record<string, unknown>,
  parentToolUseId: string | null = null,
  metadata?: ToolCorrelationMetadata,
  sourceMessageUuid?: string,
): void {
  const existing = session.toolCalls.get(toolUseId);
  const resolvedParentToolUseId = parentToolUseId ?? parentToolUseIdFromMeta(existing?.meta);
  const toolCall = createToolCall(
    toolUseId,
    name,
    input,
    resolvedParentToolUseId,
    taskTitleContext(session, name, input),
  );
  applyToolCorrelationMetadata(toolCall, metadata);
  if (sourceMessageUuid) {
    toolCall.source_message_uuid = sourceMessageUuid;
  }
  const status: ToolCall["status"] = "in_progress";
  toolCall.status = status;

  if (!existing) {
    emitInitialToolCall(session, toolCall);
    return;
  }

  const fields: ToolCallUpdateFields = {
    title: toolCall.title,
    kind: toolCall.kind,
    status,
    raw_input: toolCall.raw_input,
    locations: toolCall.locations,
    meta: toolCall.meta,
  };
  if (toolCall.content.length > 0) {
    fields.content = toolCall.content;
  }
  emitToolCallUpdate(session, toolUseId, fields, "refresh", sourceMessageUuid);
}

export function ensureToolCallVisible(
  session: SessionState,
  toolUseId: string,
  toolName: string,
  input: Record<string, unknown>,
  parentToolUseId: string | null = null,
): ToolCall {
  const existing = session.toolCalls.get(toolUseId);
  if (existing) {
    const existingParentToolUseId = parentToolUseIdFromMeta(existing.meta);
    if (parentToolUseId && existingParentToolUseId !== parentToolUseId) {
      const refreshed = createToolCall(
        toolUseId,
        toolName,
        input,
        parentToolUseId,
        taskTitleContext(session, toolName, input),
      );
      emitToolCallUpdate(session, toolUseId, { meta: refreshed.meta }, "refresh");
    }
    return existing;
  }
  const toolCall = createToolCall(
    toolUseId,
    toolName,
    input,
    parentToolUseId,
    taskTitleContext(session, toolName, input),
  );
  emitInitialToolCall(session, toolCall);
  return toolCall;
}

export function emitToolResultUpdate(
  session: SessionState,
  toolUseId: string,
  isError: boolean,
  rawContent: unknown,
  rawResult: unknown = rawContent,
  sourceMessageUuid?: string,
  resultMetadata?: ToolResultMetadata,
  replay = false,
): void {
  const base = session.toolCalls.get(toolUseId);
  const baseToolName = toolNameFromMeta(base?.meta) ?? "";
  const nonExecutionMetadata = resultMetadata?.nonExecution;
  const fields = buildToolResultFields(isError, rawContent, base, rawResult, resultMetadata);
  const resultRecord = resultMetadata?.rewrittenByPlugin ? null : asRecordOrNull(rawResult);
  const contentWithResourceLinks = appendResourceLinks(fields.content, resultRecord?.resourceLinks);
  if (contentWithResourceLinks !== undefined) {
    fields.content = contentWithResourceLinks;
  }
  applyToolNonExecutionMetadata(fields, nonExecutionMetadata);
  if (!normalizeToolCallUpdateFields(base, fields, "result")) return;
  if (!isError && !nonExecutionMetadata && !resultMetadata?.rewrittenByPlugin) {
    const taskId = backgroundToolLaunchTaskIdFromResult(baseToolName, rawResult, rawContent);
    if (taskId) {
      if (
        !applyTaskLifecycleState(session, "task_started", {
          task_id: taskId,
          tool_use_id: toolUseId,
          description: base?.title,
          is_backgrounded: true,
          synthesized_launch: true,
        })
      )
        return;
    }
  }
  emitToolCallUpdate(session, toolUseId, fields, "result", sourceMessageUuid);
  if (
    fields.status === "completed" &&
    !nonExecutionMetadata &&
    !resultMetadata?.rewrittenByPlugin &&
    base
  ) {
    const notification = proactiveNotification(
      session.sessionId,
      baseToolName,
      base,
      rawResult,
      rawContent,
    );
    if (notification)
      emitSessionUpdate(session.sessionId, { type: "notification_update", notification, replay });
  }
  if (!resultMetadata?.rewrittenByPlugin)
    applyTaskToolResult(
      session,
      toolUseId,
      isError || nonExecutionMetadata !== undefined,
      rawContent,
      rawResult,
    );
  if (isAgentLikeToolName(baseToolName) && isTerminalToolStatus(base?.status)) {
    const taskId = activeTaskIdForToolUse(session, toolUseId);
    if (taskId) {
      unlinkTaskToolUse(session, taskId);
    }
  }
}

function toolBelongsToBackgroundExecution(session: SessionState, toolUseId: string): boolean {
  let current: string | null = toolUseId;
  for (let depth = 0; current && depth <= session.toolCalls.size; depth++) {
    const tool = session.toolCalls.get(current);
    if (tool?.status === "detached") return true;
    // A resumed task can have no new launch invocation. Its original card is
    // historical, but its current background run still owns these children.
    if (
      [...session.tasksById.values()].some(
        (task) =>
          task.source_tool_call_id === current &&
          task.status === "in_progress" &&
          asRecordOrNull(task.metadata)?.is_backgrounded === true,
      )
    )
      return true;
    current = parentToolUseIdFromMeta(tool?.meta);
  }
  return false;
}

export function finalizeOpenToolCalls(session: SessionState, status: "completed" | "failed"): void {
  for (const [toolUseId, toolCall] of session.toolCalls) {
    if (toolCall.status !== "pending" && toolCall.status !== "in_progress") {
      continue;
    }
    if (
      toolBelongsToBackgroundExecution(session, toolUseId) ||
      (toolAcceptsTaskLifecycle(toolCall) && activeTaskIdForToolUse(session, toolUseId))
    ) {
      continue;
    }
    emitToolCallUpdate(session, toolUseId, { status }, "finalize");
  }
}

/**
 * Apply advisory progress only to a tool created by an authoritative tool-use event.
 */
export function emitToolProgressUpdate(
  session: SessionState,
  toolUseId: string,
  progress: {
    subagentRetry?: import("../types.js").SubagentRetryUpdate;
    subagentType?: string;
    elapsedSeconds?: number;
    description?: string;
  } = {},
): void {
  const existing = session.toolCalls.get(toolUseId);
  if (!existing) {
    return;
  }
  if (isTerminalToolStatus(existing.status)) {
    return;
  }

  const taskMetadata: import("../types.js").TaskMetadata = {};
  const description = progress.description?.replace(/[\s\p{Cc}]+/gu, " ").trim();
  if (
    description &&
    description !== existing.task_metadata?.progress_description &&
    acceptsProgressDescription(session, existing)
  ) {
    taskMetadata.progress_description = description;
  }
  if (
    progress.subagentRetry?.state === "waiting" &&
    !isDeepStrictEqual(progress.subagentRetry, existing.task_metadata?.subagent_retry)
  ) {
    taskMetadata.subagent_retry = progress.subagentRetry;
  } else if (
    progress.subagentRetry?.state === "clear" &&
    existing.task_metadata?.subagent_retry?.state === "waiting"
  ) {
    taskMetadata.subagent_retry = progress.subagentRetry;
  }
  if (progress.subagentType && progress.subagentType !== existing.task_metadata?.subagent_type) {
    taskMetadata.subagent_type = progress.subagentType;
  }

  const fields: ToolCallUpdateFields = {};
  const duration =
    progress.elapsedSeconds === undefined ? undefined : Math.round(progress.elapsedSeconds * 1000);
  if (
    duration !== undefined &&
    Number.isSafeInteger(duration) &&
    existing.output_metadata?.timing?.source !== "task" &&
    existing.output_metadata?.timing?.duration_ms !== duration
  ) {
    fields.output_metadata = {
      ...existing.output_metadata,
      timing: { duration_ms: duration, source: "progress" },
    };
  }
  if (existing.status !== "in_progress" && existing.status !== "detached") {
    fields.status = "in_progress";
  }
  if (Object.keys(taskMetadata).length > 0) {
    fields.task_metadata = taskMetadata;
  }
  if (Object.keys(fields).length > 0) {
    emitToolCallUpdate(session, toolUseId, fields, "progress");
  }
}

export function setToolCallStatus(
  session: SessionState,
  toolUseId: string,
  status: "pending" | "in_progress" | "completed" | "failed" | "killed",
  message?: string,
): void {
  const base = session.toolCalls.get(toolUseId);
  if (!base) {
    return;
  }

  const fields: ToolCallUpdateFields = { status };
  if (message && message.length > 0) {
    fields.raw_output = message;
    fields.content = [{ type: "content", content: { type: "text", text: message } }];
  }
  emitToolCallUpdate(session, toolUseId, fields, "status");
}

export function resolveTaskToolUseId(session: SessionState, msg: Record<string, unknown>): string {
  const direct = typeof msg.tool_use_id === "string" ? msg.tool_use_id : "";
  if (direct) {
    return direct;
  }
  const taskId = typeof msg.task_id === "string" ? msg.task_id : "";
  if (!taskId) {
    return "";
  }
  const task = session.tasksById.get(taskId);
  if (task?.run_id && task.source_tool_call_run_id !== task.run_id) return "";
  return session.taskToolUseIds.get(taskId) ?? task?.source_tool_call_id ?? "";
}

export function taskProgressText(msg: Record<string, unknown>): string {
  const summary = typeof msg.summary === "string" ? msg.summary.trim() : "";
  if (summary) {
    return summary;
  }
  const description = typeof msg.description === "string" ? msg.description : "";
  const lastTool = typeof msg.last_tool_name === "string" ? msg.last_tool_name : "";
  if (description && lastTool) {
    return `${description} (last tool: ${lastTool})`;
  }
  return description || lastTool;
}

function taskPatchStatus(
  value: unknown,
): "pending" | "in_progress" | "completed" | "failed" | "killed" | undefined {
  switch (value) {
    case "pending":
      return "pending";
    case "running":
      return "in_progress";
    case "completed":
      return "completed";
    case "failed":
      return "failed";
    case "killed":
      return "killed";
    default:
      return undefined;
  }
}

function buildTaskMetadata(patch: Record<string, unknown>): TaskMetadata | undefined {
  const taskMetadata: TaskMetadata = {};
  if (typeof patch.error === "string" && patch.error.length > 0) {
    taskMetadata.error = patch.error;
  }
  if (typeof patch.is_backgrounded === "boolean") {
    taskMetadata.is_backgrounded = patch.is_backgrounded;
  }
  if (
    typeof patch.end_time === "number" &&
    Number.isFinite(patch.end_time) &&
    patch.end_time >= 0
  ) {
    taskMetadata.end_time = Math.trunc(patch.end_time);
  }
  if (
    typeof patch.total_paused_ms === "number" &&
    Number.isFinite(patch.total_paused_ms) &&
    patch.total_paused_ms >= 0
  ) {
    taskMetadata.total_paused_ms = Math.trunc(patch.total_paused_ms);
  }
  if (
    typeof patch.status === "string" &&
    ["completed", "failed", "killed"].includes(patch.status)
  ) {
    taskMetadata.terminal_status = patch.status;
  }
  if (typeof patch.blocked === "boolean") {
    taskMetadata.blocked = patch.blocked;
  }
  if (typeof patch.parent_agent_id === "string" && patch.parent_agent_id.length > 0) {
    taskMetadata.parent_agent_id = patch.parent_agent_id;
  }
  return Object.keys(taskMetadata).length > 0 ? taskMetadata : undefined;
}

export function taskUpdatedFields(msg: Record<string, unknown>): ToolCallUpdateFields {
  const patch =
    msg.patch && typeof msg.patch === "object" ? (msg.patch as Record<string, unknown>) : {};
  const fields: ToolCallUpdateFields = {};
  const status = taskPatchStatus(patch.status);
  const description = typeof patch.description === "string" ? patch.description : "";
  const error = typeof patch.error === "string" ? patch.error : "";

  if (status) {
    fields.status = status;
  }
  if (description) {
    fields.raw_output = description;
    fields.content = [{ type: "content", content: { type: "text", text: description } }];
  } else if ((status === "failed" || status === "killed") && error) {
    fields.raw_output = error;
    fields.content = [{ type: "content", content: { type: "text", text: error } }];
  }

  const taskMetadata = buildTaskMetadata(patch);
  if (taskMetadata) {
    fields.task_metadata = taskMetadata;
  }

  return fields;
}
