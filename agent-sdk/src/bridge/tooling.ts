import type {
  Json,
  ReadNotice,
  ReadOutputMetadata,
  ToolCall,
  ToolCallUpdateFields,
  ToolResultPresentation,
} from "../types.js";
import { asRecordOrNull } from "./shared.js";
import { appendResourceLinks } from "./resource_links.js";
import {
  isTaskToolName,
  taskCreateResult,
  taskToolResultText,
  taskToolTitle,
  taskUpdateSucceeded,
  type TaskTitleContext,
} from "./tasks.js";

export const TOOL_RESULT_TYPES = new Set([
  "tool_result",
  "tool_search_tool_result",
  "web_fetch_tool_result",
  "web_search_tool_result",
  "code_execution_tool_result",
  "bash_code_execution_tool_result",
  "text_editor_code_execution_tool_result",
  "mcp_tool_result",
]);

const CRON_TOOL_NAMES = new Set(["CronCreate", "CronDelete", "CronList"]);
const CRON_LIST_DIVIDER = "__cron_list_job_divider__";
const SCHEDULE_WAKEUP_TOOL_NAME = "ScheduleWakeup";
const PUSH_NOTIFICATION_TOOL_NAME = "PushNotification";
const REMOTE_TRIGGER_TOOL_NAME = "RemoteTrigger";
const ENTER_PLAN_MODE_TOOL_NAME = "EnterPlanMode";
const REPL_TOOL_NAME = "REPL";
const MONITOR_TOOL_NAME = "Monitor";
const WORKFLOW_TOOL_NAME = "Workflow";
const PROJECTS_TOOL_NAME = "Projects";
const ARTIFACT_TOOL_NAME = "Artifact";
const SHOW_ONBOARDING_ROLE_PICKER_TOOL_NAME = "ShowOnboardingRolePicker";
const SKILL_TOOL_NAME = "Skill";
const SKILL_WORD_OVERRIDES: Readonly<Record<string, string>> = {
  api: "API",
  ci: "CI",
  cli: "CLI",
  gh: "GH",
  github: "GitHub",
  mcp: "MCP",
  pdf: "PDF",
  sdk: "SDK",
  ui: "UI",
  ux: "UX",
};
const READ_MCP_RESOURCE_TOOL_NAME = "ReadMcpResource";
const READ_MCP_RESOURCE_DIR_TOOL_NAME = "ReadMcpResourceDir";
const SEARCH_OUTPUT_MODES = new Set(["content", "files_with_matches", "count"]);

function isCronToolName(name: string): boolean {
  return CRON_TOOL_NAMES.has(name);
}

export function isToolSearchToolName(name: string): boolean {
  const normalized = name.replace(/[\s_-]+/g, "").toLowerCase();
  return normalized === "toolsearch" || normalized === "toolsearchtool";
}

export function isToolSearchToolResultType(blockType: string): boolean {
  return blockType === "tool_search_tool_result";
}

export function isToolUseBlockType(blockType: string): boolean {
  return (
    blockType === "tool_use" || blockType === "server_tool_use" || blockType === "mcp_tool_use"
  );
}

function inputString(input: Record<string, unknown>, key: string): string {
  return typeof input[key] === "string" ? input[key].trim() : "";
}

function inputNumber(input: Record<string, unknown>, key: string): number | undefined {
  const value = input[key];
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function inputBoolean(input: Record<string, unknown>, key: string): boolean | undefined {
  return typeof input[key] === "boolean" ? input[key] : undefined;
}

export function isAgentLikeToolName(name: string): boolean {
  return name === "Agent" || name === "Task";
}

export function isShellToolName(name: string): boolean {
  return name === "Bash" || name === "PowerShell";
}

function isMcpResourceReadToolName(name: string): boolean {
  return name === READ_MCP_RESOURCE_TOOL_NAME || name === READ_MCP_RESOURCE_DIR_TOOL_NAME;
}

function agentInputTitle(name: string, input: Record<string, unknown>): string | undefined {
  if (!isAgentLikeToolName(name)) {
    return undefined;
  }
  const agentName = nonEmptyString(input.name);
  if (agentName) {
    return `${name}: ${agentName}`;
  }
  const subagentType = nonEmptyString(input.subagent_type);
  return subagentType ? `${name}: ${subagentType}` : undefined;
}

function searchModeLabel(value: unknown): string {
  if (typeof value !== "string" || !SEARCH_OUTPUT_MODES.has(value)) {
    return "";
  }
  switch (value) {
    case "files_with_matches":
      return "files";
    case "content":
      return "content";
    case "count":
      return "count";
    default:
      return "";
  }
}

function grepContextValue(input: Record<string, unknown>): number | undefined {
  return (
    inputNumber(input, "context") ??
    inputNumber(input, "-C") ??
    inputNumber(input, "-A") ??
    inputNumber(input, "-B")
  );
}

function formatGlobTitle(input: Record<string, unknown>): string {
  const pattern = inputString(input, "pattern");
  const path = inputString(input, "path");
  if (pattern && path) {
    return `Glob ${pattern} in ${path}`;
  }
  if (pattern) {
    return `Glob ${pattern}`;
  }
  if (path) {
    return `Glob ${path}`;
  }
  return "Glob";
}

function formatGrepTitle(input: Record<string, unknown>): string {
  const pattern = inputString(input, "pattern");
  const path = inputString(input, "path");
  const glob = inputString(input, "glob");
  const fileType = inputString(input, "type");
  const outputMode = searchModeLabel(input.output_mode);
  const headLimit = inputNumber(input, "head_limit");
  const offset = inputNumber(input, "offset");
  const context = grepContextValue(input);
  const flags: string[] = [];

  if (glob) {
    flags.push(`glob ${glob}`);
  }
  if (fileType) {
    flags.push(`type ${fileType}`);
  }
  if (outputMode) {
    flags.push(outputMode);
  }
  if (inputBoolean(input, "-i") === true) {
    flags.push("case-insensitive");
  }
  if (context !== undefined) {
    flags.push(`context ${context}`);
  }
  if (headLimit !== undefined) {
    flags.push(`limit ${headLimit}`);
  }
  if (offset !== undefined && offset > 0) {
    flags.push(`offset ${offset}`);
  }
  if (inputBoolean(input, "multiline") === true) {
    flags.push("multiline");
  }

  const base = pattern ? `Grep ${pattern}` : "Grep";
  const scoped = path ? `${base} in ${path}` : base;
  return flags.length > 0 ? `${scoped} (${flags.join(", ")})` : scoped;
}

export function normalizeToolKind(name: string): string {
  if (isShellToolName(name)) {
    return "execute";
  }
  switch (name) {
    case "Read":
    case READ_MCP_RESOURCE_TOOL_NAME:
    case READ_MCP_RESOURCE_DIR_TOOL_NAME:
      return "read";
    case "Write":
    case "Edit":
      return "edit";
    case "Delete":
      return "delete";
    case "Move":
      return "move";
    case "Glob":
    case "Grep":
      return "search";
    case "WebFetch":
      return "fetch";
    case "TaskCreate":
    case "TaskUpdate":
    case "TaskGet":
    case "TaskList":
    case "TaskOutput":
    case "TaskStop":
    case "CronCreate":
    case "CronDelete":
    case "CronList":
    case "ScheduleWakeup":
    case "PushNotification":
    case "RemoteTrigger":
    case "EnterWorktree":
    case "ExitWorktree":
    case "REPL":
    case "Monitor":
    case "Workflow":
    case "Projects":
    case "Artifact":
    case "ShowOnboardingRolePicker":
    case SKILL_TOOL_NAME:
      return "other";
    case "Task":
    case "Agent":
      return "think";
    case "EnterPlanMode":
    case "ExitPlanMode":
      return "switch_mode";
    default:
      return "think";
  }
}

function skillDisplayName(rawName: string): string {
  const trimmed = rawName.trim();
  const segments = trimmed.split(":");
  if (
    segments.length > 2 ||
    segments.some((segment) => !segment || !/^[a-zA-Z0-9]+(?:[-_][a-zA-Z0-9]+)*$/.test(segment))
  ) {
    return trimmed;
  }

  const displaySegments = segments.map((segment) =>
    segment
      .split(/[-_]/)
      .map((word) => skillDisplayWord(word))
      .join(" "),
  );
  if (
    displaySegments.length === 2 &&
    displaySegments[0].toLowerCase() === displaySegments[1].toLowerCase()
  ) {
    return displaySegments[1];
  }
  return displaySegments.join(" / ");
}

function skillDisplayWord(word: string): string {
  const override = SKILL_WORD_OVERRIDES[word.toLowerCase()];
  if (override) {
    return override;
  }
  if (
    /^[A-Z0-9]+$/.test(word) ||
    (/[a-z]/.test(word) && /[A-Z]/.test(word) && !/^[A-Z][a-z0-9]*$/.test(word))
  ) {
    return word;
  }
  return `${word.charAt(0).toUpperCase()}${word.slice(1).toLowerCase()}`;
}

export function toolTitle(
  name: string,
  input: Record<string, unknown>,
  context: TaskTitleContext = {},
): string {
  const agentTitle = agentInputTitle(name, input);
  if (agentTitle) {
    return agentTitle;
  }
  if (isShellToolName(name)) {
    const command = typeof input.command === "string" ? input.command : "";
    return command || "Terminal";
  }
  if (name === "Glob") {
    return formatGlobTitle(input);
  }
  if (name === "Grep") {
    return formatGrepTitle(input);
  }
  if (name === "WebFetch") {
    const url = typeof input.url === "string" ? input.url : "";
    if (url) {
      return `WebFetch ${url}`;
    }
  }
  if (name === "WebSearch") {
    const query = typeof input.query === "string" ? input.query : "";
    if (query) {
      return `WebSearch ${query}`;
    }
  }
  const taskTitle = taskToolTitle(name, input, context);
  if (taskTitle) {
    return taskTitle;
  }
  if (isCronToolName(name)) {
    return name;
  }
  if (name === SCHEDULE_WAKEUP_TOOL_NAME) {
    return name;
  }
  if (name === PUSH_NOTIFICATION_TOOL_NAME) {
    return name;
  }
  if (name === REMOTE_TRIGGER_TOOL_NAME) {
    const action = typeof input.action === "string" ? input.action.trim() : "";
    return action ? `${REMOTE_TRIGGER_TOOL_NAME}: ${action}` : REMOTE_TRIGGER_TOOL_NAME;
  }
  if (name === ENTER_PLAN_MODE_TOOL_NAME) {
    return name;
  }
  if (name === REPL_TOOL_NAME) {
    const code = typeof input.code === "string" ? input.code.trim() : "";
    return code ? `REPL: ${code}` : REPL_TOOL_NAME;
  }
  if (name === MONITOR_TOOL_NAME) {
    const description = nonEmptyString(input.description);
    return description ? `${MONITOR_TOOL_NAME}: ${description}` : MONITOR_TOOL_NAME;
  }
  if (name === WORKFLOW_TOOL_NAME) {
    const workflowName = nonEmptyString(input.name);
    return workflowName ? `${WORKFLOW_TOOL_NAME}: ${workflowName}` : WORKFLOW_TOOL_NAME;
  }
  if (name === PROJECTS_TOOL_NAME) {
    return formatProjectsTitle(input);
  }
  if (name === ARTIFACT_TOOL_NAME) {
    const label = nonEmptyString(input.label) ?? nonEmptyString(input.file_path);
    return label ? `${ARTIFACT_TOOL_NAME}: ${label}` : ARTIFACT_TOOL_NAME;
  }
  if (name === SHOW_ONBOARDING_ROLE_PICKER_TOOL_NAME) {
    return SHOW_ONBOARDING_ROLE_PICKER_TOOL_NAME;
  }
  if (name === SKILL_TOOL_NAME) {
    const skillName = nonEmptyString(input.skill);
    return skillName ? `${SKILL_TOOL_NAME}: ${skillDisplayName(skillName)}` : SKILL_TOOL_NAME;
  }
  if (name === "EnterWorktree") {
    const worktreeName = typeof input.name === "string" ? input.name.trim() : "";
    return worktreeName || "EnterWorktree";
  }
  if (name === "ExitWorktree") {
    return "ExitWorktree";
  }
  if (
    (name === "Read" || name === "Write" || name === "Edit") &&
    typeof input.file_path === "string"
  ) {
    return `${name} ${input.file_path}`;
  }
  if (isMcpResourceReadToolName(name)) {
    const uri = typeof input.uri === "string" ? input.uri : "";
    const server = typeof input.server === "string" ? input.server : "";
    if (server && uri) {
      return `${name} ${server} ${uri}`;
    }
    if (uri) {
      return `${name} ${uri}`;
    }
  }
  return name;
}

function formatProjectsTitle(input: Record<string, unknown>): string {
  const method = nonEmptyString(input.method);
  const action = method?.startsWith("project_") ? method.slice("project_".length) : method;
  const suffix = nonEmptyString(input.path) ?? nonEmptyString(input.query);
  const base = action ? `${PROJECTS_TOOL_NAME}: ${action}` : PROJECTS_TOOL_NAME;
  return suffix ? `${base} ${suffix}` : base;
}

function editDiffContent(name: string, input: Record<string, unknown>): ToolCall["content"] {
  const filePath = typeof input.file_path === "string" ? input.file_path : "";
  if (!filePath) {
    return [];
  }

  if (name === "Edit") {
    const oldText = typeof input.old_string === "string" ? input.old_string : "";
    const newText = typeof input.new_string === "string" ? input.new_string : "";
    if (!oldText && !newText) {
      return [];
    }
    return [
      {
        type: "diff",
        old_path: filePath,
        new_path: filePath,
        old: oldText,
        new: newText,
      },
    ];
  }

  if (name === "Write") {
    const newText = typeof input.content === "string" ? input.content : "";
    if (!newText) {
      return [];
    }
    return [
      {
        type: "diff",
        old_path: filePath,
        new_path: filePath,
        old: "",
        new: newText,
      },
    ];
  }

  return [];
}

export function createToolCall(
  toolUseId: string,
  name: string,
  input: Record<string, unknown>,
  parentToolUseId: string | null = null,
  titleContext: TaskTitleContext = {},
): ToolCall {
  return {
    tool_call_id: toolUseId,
    title: toolTitle(name, input, titleContext),
    kind: normalizeToolKind(name),
    status: "pending",
    content: editDiffContent(name, input),
    raw_input: input as unknown as Json,
    locations: typeof input.file_path === "string" ? [{ path: input.file_path }] : [],
    meta: {
      claudeCode: {
        toolName: name,
        parentToolUseId,
      },
    },
  };
}

function resultRecordCandidates(
  rawResult: unknown,
  rawContent: unknown,
): Record<string, unknown>[] {
  const candidates: Record<string, unknown>[] = [];

  const pushRecord = (value: unknown): void => {
    const record = asRecordOrNull(value);
    if (record) {
      candidates.push(record);
    }
  };

  const pushRecords = (value: unknown): void => {
    if (Array.isArray(value)) {
      for (const entry of value) {
        pushRecord(entry);
      }
      return;
    }
    pushRecord(value);
  };

  const pushNestedRecords = (value: unknown): void => {
    if (Array.isArray(value)) {
      for (const entry of value) {
        pushNestedRecords(entry);
      }
      return;
    }
    const record = asRecordOrNull(value);
    if (!record) {
      return;
    }
    pushRecords(record.result);
    pushRecords(record.data);
    pushRecords(record.content);
  };

  pushRecords(rawResult);
  pushNestedRecords(rawResult);
  pushRecords(rawContent);
  pushNestedRecords(rawContent);

  return candidates;
}

function imageReadResultText(
  rawResult: unknown,
  rawContent: unknown,
  rawInput: ToolCall["raw_input"] | undefined,
): string | undefined {
  const isImage = resultRecordCandidates(rawResult, rawContent).some(
    (candidate) => candidate.type === "image",
  );
  if (!isImage) {
    return undefined;
  }

  const input = asRecordOrNull(rawInput);
  const filePath = typeof input?.file_path === "string" ? input.file_path.trim() : "";
  const normalizedPath = filePath.replaceAll("\\", "/");
  const fileName = normalizedPath.slice(normalizedPath.lastIndexOf("/") + 1);
  return fileName ? `Viewed Image ${fileName}` : "Viewed Image";
}

function parseJsonCandidate(value: unknown): unknown {
  const text = typeof value === "string" ? value : extractText(value);
  const trimmed = text.trim();
  if (!(trimmed.startsWith("{") || trimmed.startsWith("["))) {
    return undefined;
  }
  try {
    return JSON.parse(trimmed);
  } catch {
    return undefined;
  }
}

function pushStructuredRecordCandidates(
  candidates: Record<string, unknown>[],
  value: unknown,
): void {
  const record = asRecordOrNull(value);
  if (!record) {
    return;
  }
  candidates.push(record);

  const nestedResult = asRecordOrNull(record.result);
  if (nestedResult) {
    candidates.push(nestedResult);
  }
  const nestedData = asRecordOrNull(record.data);
  if (nestedData) {
    candidates.push(nestedData);
  }
  const nestedContent = asRecordOrNull(record.content);
  if (nestedContent) {
    candidates.push(nestedContent);
  }
}

function mcpResourceContentFromResult(
  rawResult: unknown,
  rawContent: unknown,
): ToolCall["content"] {
  const candidates: Record<string, unknown>[] = [];
  for (const candidate of [
    rawResult,
    rawContent,
    parseJsonCandidate(rawResult),
    parseJsonCandidate(rawContent),
  ]) {
    pushStructuredRecordCandidates(candidates, candidate);
  }

  for (const candidate of candidates) {
    const contents = Array.isArray(candidate.contents) ? candidate.contents : null;
    if (!contents || contents.length === 0) {
      continue;
    }

    const mapped: ToolCall["content"] = [];
    for (const entry of contents) {
      const record = asRecordOrNull(entry);
      if (!record) {
        continue;
      }
      const uri = typeof record.uri === "string" ? record.uri : "";
      if (!uri) {
        continue;
      }
      const text =
        typeof record.text === "string" && record.text.length > 0 ? record.text : undefined;
      const mimeType =
        typeof record.mimeType === "string" && record.mimeType.trim().length > 0
          ? record.mimeType.trim()
          : undefined;
      const blobSavedTo =
        typeof record.blobSavedTo === "string" && record.blobSavedTo.trim().length > 0
          ? record.blobSavedTo.trim()
          : undefined;
      if (!text && !blobSavedTo) {
        continue;
      }
      mapped.push({
        type: "mcp_resource",
        uri,
        ...(mimeType ? { mime_type: mimeType } : {}),
        ...(text ? { text } : {}),
        ...(blobSavedTo ? { blob_saved_to: blobSavedTo } : {}),
      });
    }

    if (mapped.length > 0) {
      return mapped;
    }
  }

  return [];
}

function mcpResourceDirTextFromResult(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): string | undefined {
  if (toolName !== READ_MCP_RESOURCE_DIR_TOOL_NAME) {
    return undefined;
  }

  for (const candidate of collectResultCandidates(rawResult, rawContent)) {
    if (!Array.isArray(candidate.resources)) {
      continue;
    }

    const lines: string[] = [];
    for (const entry of candidate.resources) {
      const record = asRecordOrNull(entry);
      if (!record) {
        continue;
      }
      const name = nonEmptyString(record.name);
      const uri = nonEmptyString(record.uri);
      if (!name || !uri) {
        continue;
      }

      const mimeType = nonEmptyString(record.mimeType);
      const suffix = mimeType
        ? mimeType === "inode/directory"
          ? " (directory)"
          : ` (${mimeType})`
        : "";
      lines.push(`${name} - ${uri}${suffix}`);
    }

    const omitted = candidate.leftOut;
    if (typeof omitted === "number" && Number.isSafeInteger(omitted) && omitted > 0) {
      lines.push(
        `${omitted} more ${omitted === 1 ? "resource" : "resources"} omitted from directory listing.`,
      );
    }
    return lines.length > 0 ? lines.join("\n") : "No resources found.";
  }

  return undefined;
}

function extractToolOutputMetadata(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): import("../types.js").ToolOutputMetadata | undefined {
  const candidates = collectResultCandidates(rawResult, rawContent);
  const metadata: import("../types.js").ToolOutputMetadata = {};

  if (
    toolName.startsWith("mcp__") &&
    candidates.some((candidate) => candidate.structuredContentOmitted === true)
  ) {
    metadata.structured_content_omitted = true;
  }

  if (toolName === "Edit" || toolName === "Write") {
    for (const candidate of candidates) {
      if (candidate.staged === true) {
        metadata.staged = true;
        break;
      }
    }
  }

  if (toolName === "Bash") {
    for (const candidate of candidates) {
      const hasAssistantAutoBackgrounded = typeof candidate.assistantAutoBackgrounded === "boolean";
      const timedOutAfterMs = nonNegativeInteger(candidate.timedOutAfterMs);
      const backgroundCwdHint = nonEmptyString(candidate.backgroundCwdHint);
      const hasBackgroundEndsWithFinalResponse =
        typeof candidate.backgroundEndsWithFinalResponse === "boolean";
      const hasBackgroundWakesOwner = typeof candidate.backgroundWakesOwner === "boolean";
      if (
        hasAssistantAutoBackgrounded ||
        timedOutAfterMs !== undefined ||
        backgroundCwdHint ||
        hasBackgroundEndsWithFinalResponse ||
        hasBackgroundWakesOwner
      ) {
        const bashMetadata: import("../types.js").BashOutputMetadata = {};
        if (hasAssistantAutoBackgrounded) {
          bashMetadata.assistant_auto_backgrounded = candidate.assistantAutoBackgrounded as boolean;
        }
        if (timedOutAfterMs !== undefined) {
          bashMetadata.timed_out_after_ms = timedOutAfterMs;
        }
        if (backgroundCwdHint) {
          bashMetadata.background_cwd_hint = backgroundCwdHint;
        }
        if (hasBackgroundEndsWithFinalResponse) {
          bashMetadata.background_ends_with_final_response =
            candidate.backgroundEndsWithFinalResponse as boolean;
        }
        if (hasBackgroundWakesOwner)
          bashMetadata.background_wakes_owner = candidate.backgroundWakesOwner as boolean;
        metadata.bash = bashMetadata;
        break;
      }
    }
  }

  if (isAgentLikeToolName(toolName)) {
    for (const candidate of candidates) {
      const resolvedModel = nonEmptyString(candidate.resolvedModel);
      const modelsUsed = orderedNonEmptyStrings(candidate.modelsUsed);
      if (resolvedModel || modelsUsed) {
        const agentMetadata: import("../types.js").AgentOutputMetadata = {
          ...(resolvedModel ? { resolved_model: resolvedModel } : {}),
          ...(modelsUsed ? { models_used: modelsUsed } : {}),
        };
        metadata.agent = agentMetadata;
        break;
      }
    }
  }

  if (toolName === "WebFetch") {
    for (const candidate of candidates) {
      const artifactRead = asRecordOrNull(candidate.artifactRead);
      const slug = nonEmptyString(artifactRead?.slug);
      const ver = nonEmptyString(artifactRead?.ver);
      const seeded = artifactRead?.seeded === false ? false : undefined;
      if (slug) {
        const webFetchMetadata: import("../types.js").WebFetchOutputMetadata = {
          artifact_read: {
            slug,
            ...(ver ? { ver } : {}),
            ...(seeded === false ? { seeded } : {}),
          },
        };
        metadata.web_fetch = webFetchMetadata;
        break;
      }
    }
  }

  if (toolName === "Skill") {
    for (const candidate of candidates) {
      if (candidate.background === true) {
        metadata.skill = { background: true };
        break;
      }
    }
  }

  return metadata.staged ||
    metadata.structured_content_omitted ||
    metadata.bash ||
    metadata.agent ||
    metadata.web_fetch ||
    metadata.skill
    ? metadata
    : undefined;
}

/** SDK result provenance is keyed by the result's tool ID, including successful rewrites. */
export interface ToolResultMetadata {
  nonExecution?: import("../types.js").ToolNonExecutionMetadata;
  rewrittenByPlugin?: true;
}

export function parseToolResultMetadata(value: unknown): Map<string, ToolResultMetadata> {
  const byToolUseId = new Map<string, ToolResultMetadata>();
  if (!Array.isArray(value)) {
    return byToolUseId;
  }
  for (const entry of value) {
    const record = asRecordOrNull(entry);
    const id = nonEmptyString(record?.id);
    const kind = nonEmptyString(record?.non_execution_kind);
    const rewrittenByPlugin = record?.rewritten_by_plugin === true;
    if (!id || (!kind && !rewrittenByPlugin) || byToolUseId.has(id)) {
      continue;
    }
    const userFeedback = nonEmptyString(record?.user_feedback);
    byToolUseId.set(id, {
      ...(kind
        ? { nonExecution: { kind, ...(userFeedback ? { user_feedback: userFeedback } : {}) } }
        : {}),
      ...(rewrittenByPlugin ? { rewrittenByPlugin: true } : {}),
    });
  }
  return byToolUseId;
}

export function applyToolNonExecutionMetadata(
  fields: ToolCallUpdateFields,
  metadata: import("../types.js").ToolNonExecutionMetadata | undefined,
): void {
  if (!metadata) {
    return;
  }
  fields.output_metadata = {
    ...(fields.output_metadata ?? {}),
    non_execution: metadata,
  };
  switch (metadata.kind) {
    case "user-rejected":
    case "permission-rule":
    case "automode-unavailable":
    case "automode-parsing-error":
    case "automode-blocked":
      fields.status = "failed";
      break;
    case "cancelled":
    case "interrupted":
      fields.status = "killed";
      break;
  }
}

export function extractText(value: unknown): string {
  if (typeof value === "string") {
    return value;
  }
  if (Array.isArray(value)) {
    return value
      .map((entry) => {
        if (typeof entry === "string") {
          return entry;
        }
        if (
          entry &&
          typeof entry === "object" &&
          "text" in entry &&
          typeof entry.text === "string"
        ) {
          return entry.text;
        }
        return "";
      })
      .filter((part) => part.length > 0)
      .join("\n");
  }
  if (value && typeof value === "object" && "text" in value && typeof value.text === "string") {
    return value.text;
  }
  return "";
}

const PERSISTED_OUTPUT_OPEN_TAG = "<persisted-output>";
const PERSISTED_OUTPUT_CLOSE_TAG = "</persisted-output>";

function extractPersistedOutputInnerText(text: string): string | null {
  const envelope = text.trim();
  const lower = envelope.toLowerCase();
  if (!lower.startsWith(PERSISTED_OUTPUT_OPEN_TAG) || !lower.endsWith(PERSISTED_OUTPUT_CLOSE_TAG))
    return null;
  return envelope.slice(PERSISTED_OUTPUT_OPEN_TAG.length, -PERSISTED_OUTPUT_CLOSE_TAG.length);
}

function persistedOutputFirstLine(text: string): string | null {
  const inner = extractPersistedOutputInnerText(text);
  if (inner === null) {
    return null;
  }

  for (const line of inner.split(/\r?\n/)) {
    const cleaned = line.replace(/^[\s|│┃║]+/u, "").trim();
    if (cleaned.length > 0) {
      // Only the SDK receipt identifies persisted output; ordinary examples remain literal.
      return /^Output too large \([^)]+\)\. Full output saved to: \S.*$/.test(cleaned)
        ? cleaned
        : null;
    }
  }
  return null;
}

/**
 * Replace verbose SDK-internal tool rejection messages with short user-facing text.
 * The SDK sends these as tool result content meant for Claude, not for the user.
 */
const USER_REJECTED_TOOL_USE_EXACT =
  "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.";
const USER_REJECTED_TOOL_USE_PREFIX =
  "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). To tell you how to proceed, the user said:";
const PERMISSION_DENIED_TOOL_USE_EXACT =
  "Permission for this tool use was denied. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). Try a different approach or report the limitation to complete your task.";
const PERMISSION_DENIED_TOOL_USE_PREFIX =
  "Permission for this tool use was denied. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). The user said:";

function sanitizeSdkRejectionText(text: string): string {
  const normalized = text.trim();
  if (
    normalized === USER_REJECTED_TOOL_USE_EXACT ||
    normalized.startsWith(USER_REJECTED_TOOL_USE_PREFIX)
  ) {
    return "Cancelled by user.";
  }
  if (
    normalized === PERMISSION_DENIED_TOOL_USE_EXACT ||
    normalized.startsWith(PERMISSION_DENIED_TOOL_USE_PREFIX)
  ) {
    return "Permission denied.";
  }
  return text;
}

export function normalizeToolResultText(value: unknown, isError = false): string {
  const text = extractText(value);
  if (!text) {
    return "";
  }
  const persistedLine = persistedOutputFirstLine(text);
  const normalized = persistedLine || text;
  if (!isError) {
    return normalized;
  }
  return sanitizeSdkRejectionText(normalized);
}

function resolveToolName(toolCall: ToolCall | undefined): string {
  const meta = asRecordOrNull(toolCall?.meta);
  const claudeCode = asRecordOrNull(meta?.claudeCode);
  const toolName = claudeCode?.toolName;
  return typeof toolName === "string" ? toolName : "";
}

function writeDiffFromInput(rawInput: Json | undefined): ToolCall["content"] {
  const input = asRecordOrNull(rawInput);
  if (!input) {
    return [];
  }
  const filePath = typeof input.file_path === "string" ? input.file_path : "";
  const content = typeof input.content === "string" ? input.content : "";
  if (!filePath || !content) {
    return [];
  }
  return [
    {
      type: "diff",
      old_path: filePath,
      new_path: filePath,
      old: "",
      new: content,
    },
  ];
}

function editDiffFromInput(rawInput: Json | undefined): ToolCall["content"] {
  const input = asRecordOrNull(rawInput);
  if (!input) {
    return [];
  }
  const filePath = typeof input.file_path === "string" ? input.file_path : "";
  const oldText =
    typeof input.old_string === "string"
      ? input.old_string
      : typeof input.oldString === "string"
        ? input.oldString
        : "";
  const newText =
    typeof input.new_string === "string"
      ? input.new_string
      : typeof input.newString === "string"
        ? input.newString
        : "";
  if (!filePath || (!oldText && !newText)) {
    return [];
  }
  return [
    {
      type: "diff",
      old_path: filePath,
      new_path: filePath,
      old: oldText,
      new: newText,
    },
  ];
}

type WriteResultPresentation =
  { kind: "diff"; content: ToolCall["content"] } | { kind: "text"; text: string };

function boundedDisplayText(value: string, maxCharacters = 240): string {
  return value.length > maxCharacters ? `${value.slice(0, maxCharacters - 3)}...` : value;
}

function writeResultPresentation(
  rawResult: unknown,
  rawContent: unknown,
): WriteResultPresentation | undefined {
  for (const candidate of collectResultCandidates(rawResult, rawContent)) {
    const record = candidate;
    const filePath =
      typeof record.filePath === "string"
        ? record.filePath
        : typeof record.file_path === "string"
          ? record.file_path
          : "";
    const content = typeof record.content === "string" ? record.content : undefined;
    const originalRaw =
      "originalFile" in record
        ? record.originalFile
        : "original_file" in record
          ? record.original_file
          : undefined;
    const gitDiff = asRecordOrNull(record.gitDiff ?? record.git_diff);
    const repository =
      typeof gitDiff?.repository === "string" && gitDiff.repository.trim().length > 0
        ? gitDiff.repository.trim()
        : undefined;
    if (!filePath || originalRaw === undefined) {
      continue;
    }
    if (originalRaw === null) {
      if (record.type === "create" && content !== undefined) {
        return {
          kind: "diff",
          content: [
            {
              type: "diff",
              old_path: filePath,
              new_path: filePath,
              old: "",
              new: content,
              ...(repository ? { repository } : {}),
            },
          ],
        };
      }
      return {
        kind: "text",
        text:
          record.type === "create"
            ? `Created ${boundedDisplayText(filePath)}; the written content was unavailable, so a diff could not be displayed.`
            : `Updated ${boundedDisplayText(filePath)}; the previous content was unavailable, so a diff could not be displayed.`,
      };
    }
    if (content === undefined) {
      continue;
    }
    if (typeof originalRaw === "string") {
      if (originalRaw === content) {
        return {
          kind: "text",
          text: `No changes to ${boundedDisplayText(filePath)}.`,
        };
      }
      return {
        kind: "diff",
        content: [
          {
            type: "diff",
            old_path: filePath,
            new_path: filePath,
            old: originalRaw,
            new: content,
            ...(repository ? { repository } : {}),
          },
        ],
      };
    }
  }
  return undefined;
}

function editDiffFromResult(rawResult: unknown, rawInput: Json | undefined): ToolCall["content"] {
  const input = asRecordOrNull(rawInput);
  const filePath = typeof input?.file_path === "string" ? input.file_path : "";
  const oldText =
    typeof input?.old_string === "string"
      ? input.old_string
      : typeof input?.oldString === "string"
        ? input.oldString
        : "";
  const newText =
    typeof input?.new_string === "string"
      ? input.new_string
      : typeof input?.newString === "string"
        ? input.newString
        : "";
  if (!filePath || (!oldText && !newText)) {
    return [];
  }

  for (const candidate of resultRecordCandidates(rawResult, undefined)) {
    const candidatePath =
      typeof candidate.filePath === "string"
        ? candidate.filePath
        : typeof candidate.file_path === "string"
          ? candidate.file_path
          : "";
    const gitDiff = asRecordOrNull(candidate.gitDiff);
    if (!candidatePath && !gitDiff) {
      continue;
    }
    if (candidatePath && candidatePath !== filePath) {
      continue;
    }
    const repository =
      typeof gitDiff?.repository === "string" && gitDiff.repository.trim().length > 0
        ? gitDiff.repository.trim()
        : undefined;
    const fileTexts = editedFileTexts(candidate);
    return [
      {
        type: "diff",
        old_path: filePath,
        new_path: filePath,
        old: fileTexts?.old ?? oldText,
        new: fileTexts?.new ?? newText,
        ...(repository ? { repository } : {}),
      },
    ];
  }

  return editDiffFromInput(rawInput);
}

/**
 * Whole-file before/after texts for a structured Edit result, so the diff is
 * numbered by file line instead of by position inside the replaced fragment.
 * Returns undefined when the result cannot be reproduced exactly.
 */
function editedFileTexts(
  result: Record<string, unknown>,
): { old: string; new: string } | undefined {
  const original = result.originalFile;
  const oldString = result.oldString;
  const newString = result.newString;
  if (
    typeof original !== "string" ||
    typeof oldString !== "string" ||
    typeof newString !== "string" ||
    !Array.isArray(result.structuredPatch) ||
    (oldString === "" && original !== "")
  ) {
    return undefined;
  }

  // Deleting text that is followed by a line break removes that break too.
  const target =
    newString === "" && !oldString.endsWith("\n") && original.includes(`${oldString}\n`)
      ? `${oldString}\n`
      : oldString;
  if (!original.includes(target)) {
    return undefined;
  }
  const edited =
    result.replaceAll === true
      ? original.split(target).join(newString)
      : original.replace(target, () => newString);

  let patchLineDelta = 0;
  for (const hunk of result.structuredPatch) {
    const record = asRecordOrNull(hunk);
    if (typeof record?.oldLines !== "number" || typeof record.newLines !== "number") {
      return undefined;
    }
    patchLineDelta += record.newLines - record.oldLines;
  }
  if (
    result.structuredPatch.length > 0 &&
    countLines(edited) - countLines(original) !== patchLineDelta
  ) {
    return undefined;
  }

  return { old: original, new: edited };
}

function countLines(text: string): number {
  if (text === "") {
    return 0;
  }
  const breaks = text.split("\n").length - 1;
  return text.endsWith("\n") ? breaks : breaks + 1;
}

function findShellResultRecord(
  rawResult: unknown,
  rawContent: unknown,
): Record<string, unknown> | undefined {
  return resultRecordCandidates(rawResult, rawContent).find(
    (candidate) =>
      "stdout" in candidate ||
      "stderr" in candidate ||
      "backgroundTaskId" in candidate ||
      "backgroundedByUser" in candidate ||
      "assistantAutoBackgrounded" in candidate,
  );
}

function shellBackgroundMessage(record: Record<string, unknown>): string {
  const backgroundTaskId =
    typeof record.backgroundTaskId === "string" ? record.backgroundTaskId : "";
  if (!backgroundTaskId) {
    return "";
  }
  const timedOutAfterMs = nonNegativeInteger(record.timedOutAfterMs);
  if (timedOutAfterMs !== undefined) {
    return `Command was auto-backgrounded after ${timedOutAfterMs.toLocaleString("en-US")} ms with ID: ${backgroundTaskId}.`;
  }
  if (record.assistantAutoBackgrounded === true) {
    return `Command was auto-backgrounded by assistant mode with ID: ${backgroundTaskId}.`;
  }
  if (record.backgroundedByUser === true) {
    return `Command was backgrounded by user with ID: ${backgroundTaskId}.`;
  }
  return `Command is running in background with ID: ${backgroundTaskId}.`;
}

function buildShellDisplayOutput(record: Record<string, unknown>): string {
  const segments: string[] = [];
  const stdout = typeof record.stdout === "string" ? record.stdout : "";
  const stderr = typeof record.stderr === "string" ? record.stderr : "";
  if (stdout) {
    segments.push(stdout);
  }
  if (stderr) {
    segments.push(stderr);
  }
  if (record.interrupted === true) {
    segments.push("Command was aborted before completion.");
  }
  const backgroundMessage = shellBackgroundMessage(record);
  if (backgroundMessage) {
    segments.push(backgroundMessage);
  }
  return segments.join("\n");
}

function fileUnchangedResultText(rawResult: unknown, rawContent: unknown): string {
  for (const candidate of resultRecordCandidates(rawResult, rawContent)) {
    if (candidate.type !== "file_unchanged") {
      continue;
    }
    const file = asRecordOrNull(candidate.file);
    const filePath = typeof file?.filePath === "string" ? file.filePath.trim() : "";
    if (filePath) {
      return `File unchanged: ${filePath}`;
    }
  }
  return "";
}

type ReadResult = {
  content: string;
  metadata?: { read?: ReadOutputMetadata; read_notice?: ReadNotice };
};

function notebookPart(file: Record<string, unknown>, rawContent: unknown): ReadResult | undefined {
  const part = asRecordOrNull(file.part);
  if (!part || !Array.isArray(file.cells)) return undefined;
  const { firstCell, totalCells } = part;
  if (
    typeof firstCell !== "number" ||
    !Number.isSafeInteger(firstCell) ||
    firstCell < 1 ||
    typeof totalCells !== "number" ||
    !Number.isSafeInteger(totalCells) ||
    totalCells < 0 ||
    firstCell - 1 > totalCells ||
    file.cells.length > totalCells - (firstCell - 1)
  )
    return undefined;
  if (file.cells.length === 0) {
    return { content: normalizeToolResultText(rawContent) || "No cells returned." };
  }
  const lastCell = firstCell - 1 + file.cells.length;
  // The SDK also sends this exact note as a separate final model-facing block.
  // Never strip a matching line from the cell text itself.
  const tail = Array.isArray(rawContent) ? asRecordOrNull(rawContent.at(-1)) : undefined;
  const body =
    Array.isArray(rawContent) &&
    rawContent.length > 1 &&
    tail?.type === "text" &&
    tail.text === `\nThese are cells ${firstCell} to ${lastCell} of ${totalCells}.`
      ? rawContent.slice(0, -1)
      : rawContent;
  return {
    content: normalizeToolResultText(body) || JSON.stringify(file.cells),
    metadata: {
      read_notice: {
        kind: "notebook_part",
        first_cell: firstCell,
        last_cell: lastCell,
        total_cells: totalCells,
      },
    },
  };
}

function readResult(rawResult: unknown, rawContent: unknown): ReadResult | undefined {
  for (const candidate of resultRecordCandidates(rawResult, rawContent)) {
    const file = asRecordOrNull(candidate.file);
    if (!file) continue;
    if (candidate.type === "notebook") return notebookPart(file, rawContent);
    if (candidate.type !== "text") continue;
    const content = file.content;
    const filePath = nonEmptyString(file.filePath);
    const startLine = nonNegativeInteger(file.startLine);
    const reason = nonEmptyString(file.notText);
    const metadata: ReadResult["metadata"] = {};
    if (reason) metadata.read_notice = { kind: "not_text", reason };
    // Empty reads keep the SDK's explanatory text instead of an empty body.
    if (
      typeof content === "string" &&
      content.length > 0 &&
      filePath &&
      startLine !== undefined &&
      startLine >= 1
    ) {
      metadata.read = { file_path: filePath, start_line: startLine };
      return { content, metadata };
    }
    if (reason)
      return { content: normalizeToolResultText(rawContent) || String(content ?? ""), metadata };
  }
  return undefined;
}

function agentTitleFromAgentOutput(
  rawResult: unknown,
  rawContent: unknown,
  base?: ToolCall,
): string {
  const inputAgentName = nonEmptyString(asRecordOrNull(base?.raw_input)?.name);
  if (inputAgentName) {
    return "";
  }
  for (const candidate of resultRecordCandidates(rawResult, rawContent)) {
    const agentType = typeof candidate.agentType === "string" ? candidate.agentType.trim() : "";
    if (agentType) {
      return `Agent: ${agentType}`;
    }
  }
  return "";
}

function firstSearchRecord(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): Record<string, unknown> | undefined {
  if (toolName !== "Glob" && toolName !== "Grep") {
    return undefined;
  }

  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)]) {
    candidates.push(...resultRecordCandidates(parsed, undefined));
  }

  return candidates.find((candidate) => {
    if (toolName === "Glob") {
      return (
        Array.isArray(candidate.filenames) || "numFiles" in candidate || "truncated" in candidate
      );
    }
    return (
      Array.isArray(candidate.filenames) ||
      "numFiles" in candidate ||
      "content" in candidate ||
      "numLines" in candidate ||
      "numMatches" in candidate
    );
  });
}

function recordNumber(record: Record<string, unknown>, key: string): number | undefined {
  const value = record[key];
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function recordNonNegativeInteger(
  record: Record<string, unknown>,
  key: string,
): number | undefined {
  return nonNegativeInteger(record[key]);
}

function recordString(record: Record<string, unknown>, key: string): string | undefined {
  const value = record[key];
  return typeof value === "string" ? value : undefined;
}

function searchFilenames(record: Record<string, unknown>): string[] {
  return Array.isArray(record.filenames)
    ? record.filenames.filter(
        (entry): entry is string => typeof entry === "string" && entry.trim().length > 0,
      )
    : [];
}

function pluralize(count: number, singular: string, plural = `${singular}s`): string {
  return count === 1 ? singular : plural;
}

function truncateList(values: string[], limit: number): { visible: string[]; hidden: number } {
  if (values.length <= limit) {
    return { visible: values, hidden: 0 };
  }
  return { visible: values.slice(0, limit), hidden: values.length - limit };
}

/** The SDK reports a search stopped by a new message as timed out too, so that flag alone cannot name the cause. */
function searchInterruption(
  record: Record<string, unknown>,
): { before: string; notice: string } | undefined {
  if (record.stoppedByMessage === true) {
    return {
      before: "before a new message stopped the search",
      notice: "Search stopped by a new message; results may be incomplete.",
    };
  }
  return record.timedOut === true
    ? {
        before: "before the search timed out",
        notice: "Search timed out; results may be incomplete.",
      }
    : undefined;
}

function globResultText(record: Record<string, unknown>): string | undefined {
  const filenames = searchFilenames(record);
  const numFiles = recordNonNegativeInteger(record, "numFiles") ?? filenames.length;
  const truncated = record.truncated === true;
  const interruption = searchInterruption(record);
  const lines: string[] = [];

  if (numFiles === 0 && filenames.length === 0) {
    lines.push(interruption ? `No files found ${interruption.before}` : "No files found");
  } else {
    lines.push(
      `${numFiles} ${pluralize(numFiles, "file")} found${truncated ? " (truncated)" : ""}`,
    );
  }

  if (filenames.length > 0) {
    const { visible, hidden } = truncateList(filenames, 20);
    lines.push(...visible);
    if (hidden > 0) {
      lines.push(`... ${hidden} more ${pluralize(hidden, "file")} hidden`);
    }
  }

  if (interruption) lines.push(interruption.notice);

  const durationMs = recordNumber(record, "durationMs");
  if (durationMs !== undefined) {
    lines.push(`Duration: ${durationMs}ms`);
  }

  return lines.join("\n");
}

function grepResultText(record: Record<string, unknown>): string | undefined {
  const filenames = searchFilenames(record);
  const content = recordString(record, "content") ?? "";
  const hasVisibleMatches = content.trim().length > 0 || filenames.length > 0;
  const totalFiles = recordNonNegativeInteger(record, "totalFiles");
  const legacyNumFiles = recordNonNegativeInteger(record, "numFiles");
  const numFiles =
    totalFiles ??
    (legacyNumFiles !== 0 || !hasVisibleMatches ? legacyNumFiles : undefined) ??
    (filenames.length > 0 ? filenames.length : undefined);
  const numLines =
    recordNonNegativeInteger(record, "totalLines") ?? recordNonNegativeInteger(record, "numLines");
  const numMatches = recordNumber(record, "numMatches");
  const appliedLimit = recordNumber(record, "appliedLimit");
  const appliedOffset = recordNumber(record, "appliedOffset");
  const mode = searchModeLabel(record.mode) || "files";
  const interruption = searchInterruption(record);
  const lines: string[] = [];

  if (content.trim().length > 0) {
    lines.push(content);
  } else if (filenames.length > 0) {
    const { visible, hidden } = truncateList(filenames, 20);
    lines.push(...visible);
    if (hidden > 0) {
      lines.push(`... ${hidden} more ${pluralize(hidden, "file")} hidden`);
    }
  } else {
    lines.push(interruption ? `No matches found ${interruption.before}` : "No matches found");
  }

  if (interruption) lines.push(interruption.notice);

  const summaryParts: string[] = [];
  if (numFiles !== undefined) {
    summaryParts.push(`${numFiles} ${pluralize(numFiles, "file")}`);
  }
  if (numMatches !== undefined) {
    summaryParts.push(`${numMatches} ${pluralize(numMatches, "match", "matches")}`);
  }
  if (numLines !== undefined) {
    summaryParts.push(`${numLines} ${pluralize(numLines, "line")}`);
  }
  summaryParts.push(`mode ${mode}`);
  if (appliedLimit !== undefined) {
    summaryParts.push(`limit ${appliedLimit}`);
  }
  if (appliedOffset !== undefined && appliedOffset > 0) {
    summaryParts.push(`offset ${appliedOffset}`);
  }

  if (summaryParts.length > 0) {
    lines.push(`Summary: ${summaryParts.join(", ")}`);
  }

  return lines.join("\n");
}

function searchResultText(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): string | undefined {
  const record = firstSearchRecord(toolName, rawResult, rawContent);
  if (!record) {
    return undefined;
  }
  return toolName === "Glob" ? globResultText(record) : grepResultText(record);
}

function worktreeResultFields(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): { output?: string; presentation?: ToolResultPresentation } | undefined {
  if (toolName !== "EnterWorktree" && toolName !== "ExitWorktree") {
    return undefined;
  }

  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)]) {
    candidates.push(...resultRecordCandidates(parsed, undefined));
  }

  for (const candidate of candidates) {
    if (
      toolName === "ExitWorktree" &&
      (candidate.action === "keep" || candidate.action === "remove")
    ) {
      const fields = [resultField("Action", candidate.action)];
      for (const [key, label] of [
        ["worktreePath", "Worktree"],
        ["originalCwd", "Restored directory"],
        ["worktreeBranch", "Branch"],
      ]) {
        const value = nonEmptyString(candidate[key]);
        if (value) fields.push(resultField(label, value));
      }
      for (const [key, label] of [
        ["discardedFiles", "Discarded files"],
        ["discardedCommits", "Discarded commits"],
      ]) {
        const count = recordNonNegativeInteger(candidate, key);
        if (count !== undefined) fields.push(resultField(label, String(count)));
      }
      const presentation = { sections: [{ fields }] };
      return {
        output: resultPresentationText(presentation, false),
        presentation,
      };
    }
    const branch =
      typeof candidate.worktreeBranch === "string" ? candidate.worktreeBranch.trim() : "";
    const path = typeof candidate.worktreePath === "string" ? candidate.worktreePath.trim() : "";
    const output = branch ? `Branch: ${branch}` : path ? `Path: ${path}` : "";
    const isStructuredWorktreeOutput =
      "message" in candidate ||
      "worktreeBranch" in candidate ||
      "worktreePath" in candidate ||
      "originalCwd" in candidate;
    if (output || isStructuredWorktreeOutput) {
      return output ? { output } : {};
    }
  }

  return undefined;
}

function booleanLabel(value: boolean): string {
  return value ? "yes" : "no";
}

function pushBooleanField(lines: string[], label: string, value: unknown): void {
  if (typeof value === "boolean") {
    lines.push(`${label}: ${booleanLabel(value)}`);
  }
}

function nonEmptyString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function nonNegativeInteger(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.trunc(value)
    : undefined;
}

function orderedNonEmptyStrings(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const seen = new Set<string>();
  const values: string[] = [];
  for (const item of value) {
    const normalized = nonEmptyString(item);
    if (normalized && !seen.has(normalized)) {
      seen.add(normalized);
      values.push(normalized);
    }
  }
  return values.length > 0 ? values : undefined;
}

const CRON_MONTH_NAMES = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
] as const;

const CRON_WEEKDAY_NAMES = [
  "Sunday",
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
] as const;

const CRON_MONTH_ALIASES = new Map(
  ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"].map(
    (name, index) => [name, index + 1],
  ),
);

const CRON_WEEKDAY_ALIASES = new Map(
  ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"].map((name, index) => [name, index]),
);

type CronField =
  | { kind: "any"; raw: string }
  | { kind: "single"; raw: string; value: number }
  | { kind: "step"; raw: string; step: number }
  | { kind: "list"; raw: string; values: number[] }
  | { kind: "range"; raw: string; start: number; end: number }
  | { kind: "unsupported"; raw: string };

function parseCronValue(
  value: string,
  min: number,
  max: number,
  aliases?: Map<string, number>,
): number | undefined {
  const normalized = value.trim().toUpperCase();
  const aliased = aliases?.get(normalized);
  const parsed = aliased ?? Number(normalized);
  if (!Number.isInteger(parsed) || parsed < min || parsed > max) {
    return undefined;
  }
  return parsed;
}

function parseCronField(
  rawField: string,
  min: number,
  max: number,
  aliases?: Map<string, number>,
): CronField {
  const raw = rawField.trim();
  if (raw === "*") {
    return { kind: "any", raw };
  }
  const stepMatch = raw.match(/^\*\/(\d+)$/);
  if (stepMatch) {
    const step = Number(stepMatch[1]);
    return Number.isInteger(step) && step > 0
      ? { kind: "step", raw, step }
      : { kind: "unsupported", raw };
  }
  if (raw.includes(",")) {
    const values = raw
      .split(",")
      .map((part) => parseCronValue(part, min, max, aliases))
      .filter((value): value is number => value !== undefined);
    return values.length === raw.split(",").length
      ? { kind: "list", raw, values }
      : { kind: "unsupported", raw };
  }
  const rangeMatch = raw.match(/^([^/-]+)-([^/-]+)$/);
  if (rangeMatch) {
    const start = parseCronValue(rangeMatch[1], min, max, aliases);
    const end = parseCronValue(rangeMatch[2], min, max, aliases);
    return start !== undefined && end !== undefined && start <= end
      ? { kind: "range", raw, start, end }
      : { kind: "unsupported", raw };
  }
  const value = parseCronValue(raw, min, max, aliases);
  return value !== undefined ? { kind: "single", raw, value } : { kind: "unsupported", raw };
}

function isCronAny(field: CronField): boolean {
  return field.kind === "any";
}

function isCronUnsupported(...fields: CronField[]): boolean {
  return fields.some((field) => field.kind === "unsupported");
}

function padCronNumber(value: number): string {
  return value.toString().padStart(2, "0");
}

function cronTime(hour: CronField, minute: CronField): string | undefined {
  if (hour.kind !== "single" || minute.kind !== "single") {
    return undefined;
  }
  return `${padCronNumber(hour.value)}:${padCronNumber(minute.value)}`;
}

function pluralUnit(value: number, unit: string): string {
  return value === 1 ? unit : `${unit}s`;
}

function joinEnglishList(values: string[]): string {
  if (values.length <= 2) {
    return values.join(" and ");
  }
  return `${values.slice(0, -1).join(", ")}, and ${values.at(-1)}`;
}

function weekdayName(value: number): string | undefined {
  const normalized = value === 7 ? 0 : value;
  return CRON_WEEKDAY_NAMES[normalized];
}

function weekdayDescription(field: CronField): string | undefined {
  if (field.kind === "single") {
    return weekdayName(field.value);
  }
  if (field.kind === "range" && field.start === 1 && field.end === 5) {
    return "weekday";
  }
  if (field.kind === "range" && field.start === 0 && field.end === 6) {
    return "day";
  }
  if (field.kind === "list") {
    const normalized = [...new Set(field.values.map((value) => (value === 7 ? 0 : value)))].sort(
      (left, right) => left - right,
    );
    if (normalized.length === 2 && normalized[0] === 0 && normalized[1] === 6) {
      return "weekend day";
    }
    const names = normalized.map(weekdayName);
    return names.every((name): name is string => name !== undefined)
      ? joinEnglishList(names)
      : undefined;
  }
  return undefined;
}

function monthName(value: number): string | undefined {
  return CRON_MONTH_NAMES[value - 1];
}

function hourlyScheduleText(minute: CronField): string | undefined {
  if (minute.kind !== "single") {
    return undefined;
  }
  return minute.value === 0
    ? "Every hour on the hour"
    : `Every hour at minute ${padCronNumber(minute.value)}`;
}

function cronScheduleFromExpression(cron: string): string | undefined {
  const parts = cron.trim().split(/\s+/);
  if (parts.length !== 5) {
    return undefined;
  }

  const [minute, hour, dayOfMonth, month, dayOfWeek] = [
    parseCronField(parts[0], 0, 59),
    parseCronField(parts[1], 0, 23),
    parseCronField(parts[2], 1, 31),
    parseCronField(parts[3], 1, 12, CRON_MONTH_ALIASES),
    parseCronField(parts[4], 0, 7, CRON_WEEKDAY_ALIASES),
  ];
  if (isCronUnsupported(minute, hour, dayOfMonth, month, dayOfWeek)) {
    return undefined;
  }

  const everyDay = isCronAny(dayOfMonth) && isCronAny(month) && isCronAny(dayOfWeek);
  if (everyDay && minute.kind === "any" && hour.kind === "any") {
    return "Every minute";
  }
  if (everyDay && minute.kind === "step" && hour.kind === "any") {
    return `Every ${minute.step} ${pluralUnit(minute.step, "minute")}`;
  }
  if (everyDay && minute.kind === "single" && hour.kind === "any") {
    return hourlyScheduleText(minute);
  }
  if (everyDay && minute.kind === "single" && hour.kind === "step") {
    const suffix = minute.value === 0 ? "on the hour" : `at minute ${padCronNumber(minute.value)}`;
    return `Every ${hour.step} ${pluralUnit(hour.step, "hour")} ${suffix}`;
  }

  const time = cronTime(hour, minute);
  if (!time) {
    return undefined;
  }

  if (everyDay) {
    return `Every day at ${time}`;
  }

  if (isCronAny(dayOfMonth) && isCronAny(month) && !isCronAny(dayOfWeek)) {
    const weekday = weekdayDescription(dayOfWeek);
    return weekday ? `Every ${weekday} at ${time}` : undefined;
  }

  if (isCronAny(month) && isCronAny(dayOfWeek)) {
    if (dayOfMonth.kind === "single") {
      return `Every month on day ${dayOfMonth.value} at ${time}`;
    }
    if (dayOfMonth.kind === "step") {
      return `Every ${dayOfMonth.step} ${pluralUnit(dayOfMonth.step, "day")} at ${time}`;
    }
  }

  if (dayOfMonth.kind === "single" && isCronAny(dayOfWeek)) {
    if (month.kind === "single") {
      const monthLabel = monthName(month.value);
      return monthLabel ? `Every ${monthLabel} ${dayOfMonth.value} at ${time}` : undefined;
    }
    if (month.kind === "step") {
      return `Every ${month.step} ${pluralUnit(month.step, "month")} on day ${dayOfMonth.value} at ${time}`;
    }
  }

  if (isCronAny(dayOfMonth) && month.kind === "single" && isCronAny(dayOfWeek)) {
    const monthLabel = monthName(month.value);
    return monthLabel ? `Every day in ${monthLabel} at ${time}` : undefined;
  }

  return undefined;
}

function normalizeHumanSchedule(value: unknown): string | undefined {
  const text = nonEmptyString(value);
  if (!text) {
    return undefined;
  }
  const hourlyMinute = text.match(/^Every hour at :(\d{1,2})$/i);
  if (hourlyMinute) {
    const minute = Number(hourlyMinute[1]);
    if (Number.isInteger(minute) && minute >= 0 && minute <= 59) {
      return hourlyScheduleText({
        kind: "single",
        raw: hourlyMinute[1],
        value: minute,
      });
    }
  }
  return text;
}

function readableCronSchedule(cron: unknown, humanSchedule: unknown): string | undefined {
  const cronText = nonEmptyString(cron);
  if (cronText) {
    const derived = cronScheduleFromExpression(cronText);
    if (derived) {
      return derived;
    }
  }
  return normalizeHumanSchedule(humanSchedule);
}

type ResultSection = ToolResultPresentation["sections"][number];

function resultField(label: string, value: string): ResultSection["fields"][number] {
  return { label, value: { type: "text", value } };
}

function timestampField(label: string, value: unknown): ResultSection["fields"] {
  return typeof value === "string" && value.trim()
    ? [{ label, value: { type: "timestamp", value } }]
    : [];
}

function nextRunField(value: unknown): ResultSection["fields"] {
  // The SDK scheduler includes fractional milliseconds; Date keeps millisecond precision.
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return [];
  const date = new Date(value);
  return Number.isFinite(date.getTime()) ? timestampField("Next run", date.toISOString()) : [];
}

function cronJobSection(job: Record<string, unknown>, single: boolean): ResultSection {
  const fields: ResultSection["fields"] = [];
  if (typeof job.id === "string") fields.push(resultField("Schedule ID", job.id));
  const cron = nonEmptyString(job.cron);
  if (single && cron) fields.push(resultField("Cron", cron));
  const schedule = readableCronSchedule(job.cron, job.humanSchedule);
  if (schedule) fields.push(resultField("Schedule", schedule));
  else if (!single && cron) fields.push(resultField("Cron", cron));
  fields.push(...nextRunField(job.nextFireAt));
  if (typeof job.prompt === "string") fields.push(resultField("Prompt", job.prompt));
  if (single) {
    for (const [key, label] of [
      ["recurring", "Recurring"],
      ["durable", "Durable"],
    ]) {
      if (typeof job[key] === "boolean")
        fields.push(resultField(label, booleanLabel(job[key] as boolean)));
    }
  }
  return { fields };
}

function cronResultPresentation(
  toolName: string,
  candidate: Record<string, unknown>,
  rawInput: Json | undefined,
): ToolResultPresentation | undefined {
  if (toolName === "CronCreate") {
    const schedule = readableCronSchedule(asRecordOrNull(rawInput)?.cron, candidate.humanSchedule);
    if (typeof candidate.id !== "string" || typeof candidate.recurring !== "boolean" || !schedule)
      return undefined;
    const section: ResultSection = {
      fields: [
        resultField("Schedule ID", candidate.id),
        resultField("Schedule", schedule),
        ...nextRunField(candidate.nextFireAt),
        resultField("Recurring", booleanLabel(candidate.recurring)),
      ],
    };
    const prompt = asRecordOrNull(rawInput)?.prompt;
    if (typeof prompt === "string")
      section.fields.splice(section.fields.length - 1, 0, resultField("Prompt", prompt));
    if (typeof candidate.durable === "boolean")
      section.fields.push(resultField("Durable", booleanLabel(candidate.durable)));
    return { sections: [section] };
  }
  if (toolName === "CronDelete")
    return typeof candidate.id === "string"
      ? {
          sections: [
            {
              fields: [
                resultField("Schedule ID", candidate.id),
                ...(candidate.endedLoopWakeup === true
                  ? [resultField("Loop wakeup ended", "yes")]
                  : []),
              ],
            },
          ],
        }
      : undefined;
  if (toolName !== "CronList" || !Array.isArray(candidate.jobs)) return undefined;
  const jobs = candidate.jobs
    .map(asRecordOrNull)
    .filter((job): job is Record<string, unknown> => job !== null);
  return {
    sections: jobs.length
      ? jobs.map((job) => cronJobSection(job, jobs.length === 1))
      : [{ fields: [resultField("Jobs", "none")] }],
  };
}

function notificationsResultPresentation(
  candidate: Record<string, unknown>,
): ToolResultPresentation | undefined {
  if (
    !Array.isArray(candidate.notifications) ||
    typeof candidate.remaining !== "number" ||
    !Number.isSafeInteger(candidate.remaining) ||
    candidate.remaining < 0
  )
    return undefined;
  const sections: ResultSection[] = [
    {
      fields: [
        resultField("Remaining", String(candidate.remaining)),
        ...timestampField("Read at", candidate.read_at),
      ],
    },
  ];
  for (const value of candidate.notifications) {
    const item = asRecordOrNull(value);
    if (!item || typeof item.notification_id !== "string" || typeof item.content !== "string")
      return undefined;
    const fields = [resultField("Notification ID", item.notification_id)];
    if (typeof item.origin === "string") fields.push(resultField("Origin", item.origin));
    fields.push(
      ...timestampField("Queued at", item.queued_at),
      ...timestampField("Arrived at", item.arrived_at),
    );
    sections.push({ fields, text: item.content });
  }
  if (!candidate.notifications.length)
    sections[0].fields.push(resultField("Notifications", "none"));
  return { sections };
}

function timedToolResultPresentation(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
  rawInput: Json | undefined,
): ToolResultPresentation | undefined {
  if (!isCronToolName(toolName) && toolName !== "ReadNotifications") return undefined;
  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)])
    candidates.push(...resultRecordCandidates(parsed, undefined));
  for (const candidate of candidates) {
    const result =
      toolName === "ReadNotifications"
        ? notificationsResultPresentation(candidate)
        : cronResultPresentation(toolName, candidate, rawInput);
    if (result) return result;
  }
  return undefined;
}

/** Plain content/export projection of the same sections, without applying a host clock preference. */
function resultPresentationText(result: ToolResultPresentation, cron: boolean): string {
  return result.sections
    .map((section) =>
      [
        ...section.fields.map((field) => `${field.label}: ${field.value.value}`),
        ...(section.text !== undefined ? [section.text] : []),
      ].join("\n"),
    )
    .join(cron ? `\n${CRON_LIST_DIVIDER}\n` : "\n\n");
}

function formatDurationSeconds(seconds: number): string {
  const rounded = Math.max(0, Math.trunc(seconds));
  const hours = Math.floor(rounded / 3600);
  const minutes = Math.floor((rounded % 3600) / 60);
  const remainingSeconds = rounded % 60;
  const parts: string[] = [];
  if (hours > 0) {
    parts.push(`${hours}h`);
  }
  if (minutes > 0) {
    parts.push(`${minutes}m`);
  }
  if (remainingSeconds > 0 || parts.length === 0) {
    parts.push(`${remainingSeconds}s`);
  }
  return parts.join(" ");
}

function formatDurationMilliseconds(milliseconds: number): string {
  const rounded = Math.max(0, Math.trunc(milliseconds));
  if (rounded < 1000) {
    return `${rounded}ms`;
  }
  return formatDurationSeconds(rounded / 1000);
}

function formatLocalTimestamp(epochMs: number): string | undefined {
  if (!Number.isFinite(epochMs)) {
    return undefined;
  }
  const date = new Date(epochMs);
  if (!Number.isFinite(date.getTime())) {
    return undefined;
  }
  const year = date.getFullYear().toString().padStart(4, "0");
  const month = (date.getMonth() + 1).toString().padStart(2, "0");
  const day = date.getDate().toString().padStart(2, "0");
  const hour = date.getHours().toString().padStart(2, "0");
  const minute = date.getMinutes().toString().padStart(2, "0");
  const second = date.getSeconds().toString().padStart(2, "0");
  return `${year}-${month}-${day} ${hour}:${minute}:${second} local`;
}

function formatIsoTimestamp(value: unknown): string | undefined {
  const raw = nonEmptyString(value);
  if (!raw) {
    return undefined;
  }
  const parsed = Date.parse(raw);
  return Number.isFinite(parsed) ? formatLocalTimestamp(parsed) : raw;
}

function scheduleWakeupResultPresentation(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): ToolResultPresentation | undefined {
  if (toolName !== SCHEDULE_WAKEUP_TOOL_NAME) {
    return undefined;
  }

  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)]) {
    candidates.push(...resultRecordCandidates(parsed, undefined));
  }

  for (const candidate of candidates) {
    if (candidate.stopped === true) {
      const fields = [resultField("Stopped", "yes")];
      const cancelled = recordNonNegativeInteger(candidate, "cancelledWakeups");
      if (cancelled !== undefined) fields.push(resultField("Cancelled wakeups", String(cancelled)));
      return { sections: [{ fields }] };
    }
    const scheduledFor =
      typeof candidate.scheduledFor === "number"
        ? formatLocalTimestamp(candidate.scheduledFor)
        : undefined;
    const clampedDelaySeconds =
      typeof candidate.clampedDelaySeconds === "number"
        ? formatDurationSeconds(candidate.clampedDelaySeconds)
        : undefined;
    if (!scheduledFor || !clampedDelaySeconds || typeof candidate.wasClamped !== "boolean") {
      continue;
    }
    return {
      sections: [
        {
          fields: [
            resultField("Scheduled for", scheduledFor),
            resultField("Actual delay", clampedDelaySeconds),
            resultField("Clamped", booleanLabel(candidate.wasClamped)),
          ],
        },
      ],
    };
  }

  return undefined;
}

function pushNotificationDisabledReason(value: unknown): string | undefined {
  switch (value) {
    case "config_off":
      return "notifications disabled";
    case "user_present":
      return "user present";
    case "no_transport":
      return "no notification transport";
    default:
      return undefined;
  }
}

export function pushNotificationOutput(
  rawResult: unknown,
  rawContent: unknown,
): Record<string, unknown> | undefined {
  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)]) {
    candidates.push(...resultRecordCandidates(parsed, undefined));
  }

  for (const candidate of candidates) {
    const isStructuredPushOutput =
      "message" in candidate ||
      "pushSent" in candidate ||
      "localSent" in candidate ||
      "disabledReason" in candidate ||
      "idleSec" in candidate ||
      "hasFocus" in candidate ||
      "sentAt" in candidate;
    if (isStructuredPushOutput) return candidate;
  }
  return undefined;
}

function pushNotificationResultText(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
  rawInput: Json | undefined,
): string | undefined {
  if (toolName !== PUSH_NOTIFICATION_TOOL_NAME) {
    return undefined;
  }

  const inputMessage = nonEmptyString(asRecordOrNull(rawInput)?.message);
  const candidate = pushNotificationOutput(rawResult, rawContent);
  if (candidate) {
    const lines: string[] = [];
    const outputMessage = nonEmptyString(candidate.message);
    if (outputMessage && outputMessage !== inputMessage) {
      lines.push(`Result: ${outputMessage}`);
    }
    pushBooleanField(lines, "Push sent", candidate.pushSent);
    pushBooleanField(lines, "Local sent", candidate.localSent);
    const disabledReason = pushNotificationDisabledReason(candidate.disabledReason);
    if (disabledReason) {
      lines.push(`Disabled reason: ${disabledReason}`);
    }
    if (typeof candidate.idleSec === "number" && Number.isFinite(candidate.idleSec)) {
      lines.push(`Idle time: ${formatDurationSeconds(candidate.idleSec)}`);
    }
    pushBooleanField(lines, "App focused", candidate.hasFocus);
    const sentAt = formatIsoTimestamp(candidate.sentAt);
    if (sentAt) {
      lines.push(`Sent at: ${sentAt}`);
    }
    return lines.join("\n");
  }

  return undefined;
}

function compactJson(value: unknown): string | undefined {
  if (value === undefined || value === null) {
    return undefined;
  }
  if (typeof value === "string") {
    return value.trim() ? value : undefined;
  }
  if (Array.isArray(value) && value.length === 0) {
    return undefined;
  }
  const record = asRecordOrNull(value);
  if (record && Object.keys(record).length === 0) {
    return undefined;
  }
  try {
    return JSON.stringify(value);
  } catch {
    return undefined;
  }
}

function compactParsedJsonString(value: string): string | undefined {
  const trimmed = value.trim();
  if (!trimmed) {
    return undefined;
  }
  try {
    return JSON.stringify(JSON.parse(trimmed));
  } catch {
    return trimmed;
  }
}

function remoteTriggerResultFields(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): { output?: string; failed: boolean } | undefined {
  if (toolName !== REMOTE_TRIGGER_TOOL_NAME) {
    return undefined;
  }

  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)]) {
    candidates.push(...resultRecordCandidates(parsed, undefined));
  }

  for (const candidate of candidates) {
    if (typeof candidate.status !== "number" || typeof candidate.json !== "string") {
      continue;
    }

    const lines = [`Status: ${candidate.status}`];
    const summary = nonEmptyString(candidate.summary);
    if (summary) {
      lines.push(`Summary: ${summary}`);
    }
    const response = compactParsedJsonString(candidate.json);
    if (response) {
      lines.push(`Response: ${response}`);
    }

    return { output: lines.join("\n"), failed: candidate.status >= 400 };
  }

  return undefined;
}

function hasConcreteReplField(record: Record<string, unknown>): boolean {
  return (
    "code" in record ||
    "error" in record ||
    "stdout" in record ||
    "stderr" in record ||
    "registeredTools" in record ||
    "images" in record ||
    "documents" in record ||
    "imagesOmitted" in record ||
    "imagePagesFailed" in record ||
    "imagePagesFailedOmitted" in record ||
    "documentsOmitted" in record
  );
}

function isReplWrapperRecord(record: Record<string, unknown>): boolean {
  const nestedResult = asRecordOrNull(record.result);
  return Boolean(nestedResult && hasConcreteReplField(nestedResult));
}

function isReplOutputRecord(record: Record<string, unknown>): boolean {
  if (isReplWrapperRecord(record)) {
    return false;
  }
  return hasConcreteReplField(record) || "result" in record;
}

function replResultFields(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): { output?: string; failed: boolean; presentation?: ToolResultPresentation } | undefined {
  if (toolName !== REPL_TOOL_NAME) {
    return undefined;
  }

  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)]) {
    candidates.push(...resultRecordCandidates(parsed, undefined));
  }

  for (const candidate of candidates) {
    if (!isReplOutputRecord(candidate)) {
      continue;
    }

    const fields: ToolResultPresentation["sections"][number]["fields"] = [];
    let failed = false;
    if ("error" in candidate) {
      failed = true;
      const error = compactJson(candidate.error);
      if (error) {
        fields.push(resultField("Error", error));
      }
    }

    const stdout = typeof candidate.stdout === "string" ? candidate.stdout : "";
    if (stdout) {
      fields.push(resultField("Stdout", stdout));
    }
    const stderr = typeof candidate.stderr === "string" ? candidate.stderr : "";
    if (stderr) {
      fields.push(resultField("Stderr", stderr));
    }
    const result = compactJson(candidate.result);
    if (result) {
      fields.push(resultField("Result", result));
    }

    if (Array.isArray(candidate.registeredTools)) {
      const registeredTools = candidate.registeredTools.filter(
        (tool): tool is string => typeof tool === "string" && tool.trim().length > 0,
      );
      if (registeredTools.length > 0) {
        fields.push(resultField("Registered tools", registeredTools.join(", ")));
      }
    }
    if (Array.isArray(candidate.images) && candidate.images.length > 0) {
      fields.push(resultField("Images", String(candidate.images.length)));
    }
    if (Array.isArray(candidate.documents) && candidate.documents.length > 0) {
      fields.push(resultField("Documents", String(candidate.documents.length)));
    }
    const imagesOmitted = nonNegativeInteger(candidate.imagesOmitted);
    if (imagesOmitted !== undefined && imagesOmitted > 0) {
      fields.push(resultField("Images omitted", String(imagesOmitted)));
    }
    const failedPages = Array.isArray(candidate.imagePagesFailed) ? candidate.imagePagesFailed : [];
    const failedPageLimit = 20;
    let renderedFailedPages = 0;
    let locallyOmittedFailedPages = 0;
    for (const value of failedPages) {
      const failedPage = asRecordOrNull(value);
      const page = nonNegativeInteger(failedPage?.page);
      if (!failedPage || page === undefined) {
        continue;
      }
      if (renderedFailedPages >= failedPageLimit) {
        locallyOmittedFailedPages += 1;
        continue;
      }
      const file = nonEmptyString(failedPage.file);
      const error = nonEmptyString(failedPage.error);
      const context = [
        file ? `file ${boundedDisplayText(file)}` : undefined,
        error ? boundedDisplayText(error) : undefined,
      ]
        .filter((value): value is string => value !== undefined)
        .join(": ");
      fields.push(resultField("Failed image page", `${page}${context ? ` (${context})` : ""}`));
      renderedFailedPages += 1;
    }
    const upstreamFailedPagesOmitted = nonNegativeInteger(candidate.imagePagesFailedOmitted) ?? 0;
    const failedPagesOmitted = upstreamFailedPagesOmitted + locallyOmittedFailedPages;
    if (failedPagesOmitted > 0) {
      fields.push(resultField("Failed image pages omitted", String(failedPagesOmitted)));
    }
    const documentsOmitted = nonNegativeInteger(candidate.documentsOmitted);
    if (documentsOmitted !== undefined && documentsOmitted > 0) {
      fields.push(resultField("Documents omitted", String(documentsOmitted)));
    }

    const presentation = fields.length > 0 ? { sections: [{ fields }] } : undefined;
    return {
      output: presentation ? resultPresentationText(presentation, false) : undefined,
      failed,
      presentation,
    };
  }

  return undefined;
}

type BackgroundLaunchResult = {
  output?: string;
  taskId?: string;
  failed: boolean;
  keepRunning: boolean;
};

function collectResultCandidates(
  rawResult: unknown,
  rawContent: unknown,
): Record<string, unknown>[] {
  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)]) {
    candidates.push(...resultRecordCandidates(parsed, undefined));
  }
  return candidates;
}

/** Successful SendMessage acknowledgements explicitly identify a resumed task. */
export function resumedAgentTaskIdFromResult(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): string | undefined {
  if (toolName !== "SendMessage") return undefined;
  const result = collectResultCandidates(rawResult, rawContent).find(
    (candidate) => candidate.success === true && nonEmptyString(candidate.resumedAgentId),
  );
  return nonEmptyString(result?.resumedAgentId);
}

/** Saved SDK Agent acknowledgements can replace an originally foreground call. */
export function isDeferredAgentResult(rawResult: unknown, rawContent: unknown): boolean {
  return (
    collectResultCandidates(rawResult, rawContent).some(
      (candidate) => candidate.status === "async_launched" || candidate.isAsync === true,
    ) || extractText(rawContent).trimStart().startsWith("Async agent launched successfully")
  );
}

/** Common task metadata supplied by a saved Agent invocation. */
export function agentTaskLaunchFields(tool: ToolCall | undefined): Record<string, unknown> {
  if (!isAgentLikeToolName(resolveToolName(tool))) return {};
  const input = asRecordOrNull(tool?.raw_input);
  const subagentType = nonEmptyString(input?.subagent_type);
  const description = nonEmptyString(input?.description);
  return {
    task_type: "local_agent",
    ...(subagentType ? { subagent_type: subagentType } : {}),
    ...(description ? { task_description: description } : {}),
  };
}

type InlineSkillResult = {
  success: boolean;
  commandName: string;
  status: "inline";
};

type ForkedSkillResult = {
  success: boolean;
  commandName: string;
  status: "forked";
  agentId: string;
  result: string;
  background?: boolean;
};

type SkillResult = InlineSkillResult | ForkedSkillResult;

function parseSkillResult(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): SkillResult | undefined {
  if (toolName !== SKILL_TOOL_NAME) {
    return undefined;
  }

  for (const candidate of collectResultCandidates(rawResult, rawContent)) {
    const commandName = nonEmptyString(candidate.commandName);
    if (!commandName || typeof candidate.success !== "boolean") {
      continue;
    }

    if (candidate.status === "forked") {
      const agentId = nonEmptyString(candidate.agentId);
      if (!agentId || typeof candidate.result !== "string") {
        continue;
      }
      if (candidate.background !== undefined && typeof candidate.background !== "boolean") {
        continue;
      }
      return {
        success: candidate.success,
        commandName,
        status: "forked",
        agentId,
        result: candidate.result,
        ...(typeof candidate.background === "boolean" ? { background: candidate.background } : {}),
      };
    }

    if (candidate.status === undefined || candidate.status === "inline") {
      const allowedToolsValid =
        candidate.allowedTools === undefined ||
        (Array.isArray(candidate.allowedTools) &&
          candidate.allowedTools.every((tool): tool is string => typeof tool === "string"));
      const modelValid = candidate.model === undefined || typeof candidate.model === "string";
      if (!allowedToolsValid || !modelValid) {
        continue;
      }
      return {
        success: candidate.success,
        commandName,
        status: "inline",
      };
    }
  }

  return undefined;
}

function monitorResultFields(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): BackgroundLaunchResult | undefined {
  if (toolName !== MONITOR_TOOL_NAME) {
    return undefined;
  }

  for (const candidate of collectResultCandidates(rawResult, rawContent)) {
    const taskId = nonEmptyString(candidate.taskId);
    const timeoutMs =
      typeof candidate.timeoutMs === "number" && Number.isFinite(candidate.timeoutMs)
        ? Math.max(0, Math.trunc(candidate.timeoutMs))
        : undefined;
    const persistent =
      typeof candidate.persistent === "boolean"
        ? candidate.persistent
        : timeoutMs === 0
          ? true
          : timeoutMs !== undefined
            ? false
            : undefined;
    const isStructuredMonitorOutput =
      taskId !== undefined || timeoutMs !== undefined || persistent !== undefined;
    if (!isStructuredMonitorOutput) {
      continue;
    }

    const lines: string[] = [];
    if (taskId) {
      lines.push(`Task ID: ${taskId}`);
    }
    if (persistent !== undefined) {
      lines.push(`Persistent: ${booleanLabel(persistent)}`);
    }
    if (timeoutMs !== undefined && persistent !== true) {
      lines.push(`Timeout: ${formatDurationMilliseconds(timeoutMs)}`);
    }
    return {
      output: lines.length > 0 ? lines.join("\n") : undefined,
      taskId,
      failed: false,
      keepRunning: Boolean(taskId),
    };
  }

  return undefined;
}

function workflowStatusLabel(value: unknown): string | undefined {
  switch (value) {
    case "async_launched":
      return "async launched";
    case "remote_launched":
      return "remote launched";
    default:
      return nonEmptyString(value);
  }
}

function workflowResultFields(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): BackgroundLaunchResult | undefined {
  if (toolName !== WORKFLOW_TOOL_NAME) {
    return undefined;
  }

  for (const candidate of collectResultCandidates(rawResult, rawContent)) {
    const taskId = nonEmptyString(candidate.taskId);
    const status = workflowStatusLabel(candidate.status);
    const error = nonEmptyString(candidate.error);
    const taskType = nonEmptyString(candidate.taskType);
    const workflowName = nonEmptyString(candidate.workflowName);
    const isStructuredWorkflowOutput =
      status !== undefined ||
      taskId !== undefined ||
      taskType !== undefined ||
      workflowName !== undefined ||
      "runId" in candidate ||
      "summary" in candidate ||
      "transcriptDir" in candidate ||
      "scriptPath" in candidate ||
      "sessionUrl" in candidate ||
      "warning" in candidate ||
      "error" in candidate;
    if (!isStructuredWorkflowOutput) {
      continue;
    }

    const lines: string[] = [];
    if (status) {
      lines.push(`Status: ${status}`);
    }
    if (taskId) {
      lines.push(`Task ID: ${taskId}`);
    }
    if (taskType) {
      lines.push(`Task type: ${taskType}`);
    }
    if (workflowName) {
      lines.push(`Workflow name: ${workflowName}`);
    }
    const runId = nonEmptyString(candidate.runId);
    if (runId) {
      lines.push(`Run ID: ${runId}`);
    }
    const summary = nonEmptyString(candidate.summary);
    if (summary) {
      lines.push(`Summary: ${summary}`);
    }
    const transcriptDir = nonEmptyString(candidate.transcriptDir);
    if (transcriptDir) {
      lines.push(`Transcript dir: ${transcriptDir}`);
    }
    const scriptPath = nonEmptyString(candidate.scriptPath);
    if (scriptPath) {
      lines.push(`Script path: ${scriptPath}`);
    }
    const sessionUrl = nonEmptyString(candidate.sessionUrl);
    if (sessionUrl) {
      lines.push(`Session URL: ${sessionUrl}`);
    }
    const warning = nonEmptyString(candidate.warning);
    if (warning) {
      lines.push(`Warning: ${warning}`);
    }
    if (error) {
      lines.push(`Error: ${error}`);
    }

    return {
      output: lines.length > 0 ? lines.join("\n") : undefined,
      taskId,
      failed: Boolean(error),
      keepRunning: Boolean(taskId && !error),
    };
  }

  return undefined;
}

function backgroundLaunchResultFields(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): BackgroundLaunchResult | undefined {
  if (isAgentLikeToolName(toolName)) {
    const record = resultRecordCandidates(rawResult, rawContent).find(
      (candidate) => candidate.status === "async_launched",
    );
    const taskId = nonEmptyString(record?.agentId);
    if (record && taskId) {
      return {
        taskId,
        keepRunning: true,
        failed: false,
        output: nonEmptyString(record.description),
      };
    }
  }
  if (isShellToolName(toolName)) {
    const record = findShellResultRecord(rawResult, rawContent);
    const taskId =
      typeof record?.backgroundTaskId === "string" ? record.backgroundTaskId.trim() : "";
    if (record && taskId) {
      return {
        output: buildShellDisplayOutput(record),
        taskId,
        failed: false,
        keepRunning: true,
      };
    }
  }
  return (
    monitorResultFields(toolName, rawResult, rawContent) ??
    workflowResultFields(toolName, rawResult, rawContent)
  );
}

export function backgroundToolLaunchTaskIdFromResult(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): string | undefined {
  const result = backgroundLaunchResultFields(toolName, rawResult, rawContent);
  return result?.keepRunning ? result.taskId : undefined;
}

function enterPlanModeStructuredOutputHandled(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): boolean {
  if (toolName !== ENTER_PLAN_MODE_TOOL_NAME) {
    return false;
  }

  const candidates = resultRecordCandidates(rawResult, rawContent);
  for (const parsed of [parseJsonCandidate(rawResult), parseJsonCandidate(rawContent)]) {
    candidates.push(...resultRecordCandidates(parsed, undefined));
  }

  for (const candidate of candidates) {
    if (typeof candidate.message === "string") {
      return true;
    }
  }

  return false;
}

function mcpResourceReadErrorText(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): string | undefined {
  if (!isMcpResourceReadToolName(toolName)) {
    return undefined;
  }

  for (const candidate of collectResultCandidates(rawResult, rawContent)) {
    const error = nonEmptyString(candidate.error);
    if (error) {
      return `Error: ${error}`;
    }
  }

  return undefined;
}

function webFetchResultText(
  toolName: string,
  rawResult: unknown,
  rawContent: unknown,
): string | undefined {
  if (toolName !== "WebFetch") {
    return undefined;
  }

  for (const candidate of collectResultCandidates(rawResult, rawContent)) {
    const isStructuredWebFetchOutput =
      "result" in candidate ||
      "url" in candidate ||
      "code" in candidate ||
      "codeText" in candidate ||
      "bytes" in candidate ||
      "durationMs" in candidate ||
      "artifactRead" in candidate;
    if (!isStructuredWebFetchOutput) {
      continue;
    }

    const result = nonEmptyString(candidate.result);
    if (result) {
      return result;
    }

    const lines: string[] = [];
    const url = nonEmptyString(candidate.url);
    if (url) {
      lines.push(`URL: ${url}`);
    }
    if (typeof candidate.code === "number" && Number.isFinite(candidate.code)) {
      const codeText = nonEmptyString(candidate.codeText);
      lines.push(`Status: ${candidate.code}${codeText ? ` ${codeText}` : ""}`);
    }
    if (typeof candidate.bytes === "number" && Number.isFinite(candidate.bytes)) {
      lines.push(`Bytes: ${Math.max(0, Math.trunc(candidate.bytes))}`);
    }
    if (typeof candidate.durationMs === "number" && Number.isFinite(candidate.durationMs)) {
      lines.push(`Duration: ${Math.max(0, Math.trunc(candidate.durationMs))}ms`);
    }
    return lines.length > 0 ? lines.join("\n") : undefined;
  }

  return undefined;
}

/** SDK-owned deferred tool notification, never ordinary user or peer text. */
export function parseDetachedToolNotification(message: Record<string, unknown>):
  | {
      toolUseId: string;
      isError: boolean;
      output: string;
    }
  | undefined {
  if (asRecordOrNull(message.origin)?.kind !== "task-notification") {
    return undefined;
  }
  const content = asRecordOrNull(message.message)?.content;
  const text =
    typeof content === "string"
      ? content
      : Array.isArray(content)
        ? content
            .filter((block) => asRecordOrNull(block)?.type === "text")
            .map((block) => asRecordOrNull(block)?.text)
            .filter((value): value is string => typeof value === "string")
            .join("\n")
        : "";
  const match =
    /^<task-notification>\r?\n<tool-use-id>([^<\r\n]+)<\/tool-use-id>\r?\n<task-type>tool_call<\/task-type>\r?\n<status>(completed|failed)<\/status>\r?\n<summary>[^\r\n]*<\/summary>(?:\r?\n<result>\r?\n([\s\S]*)\r?\n<\/result>)?\r?\n<\/task-notification>$/.exec(
      text,
    );
  if (!match) {
    return undefined;
  }
  return {
    toolUseId: match[1],
    isError: match[2] === "failed",
    output: match[3] ?? "",
  };
}

export function buildToolResultFields(
  isError: boolean,
  rawContent: unknown,
  base?: ToolCall,
  rawResult?: unknown,
  metadata?: ToolResultMetadata,
): ToolCallUpdateFields {
  if (metadata?.rewrittenByPlugin) {
    // tool_use_result is still the tool's original output. Special renderers,
    // input-derived diffs and cached output must never reconstruct it here.
    const text = normalizeToolResultText(rawContent, isError);
    const content: ToolCall["content"] = text
      ? [{ type: "content", content: { type: "text", text } }]
      : [];
    return {
      status: isError ? "failed" : base?.status === "detached" ? "detached" : "completed",
      raw_output: text,
      content:
        appendResourceLinks(
          content,
          Array.isArray(rawContent)
            ? rawContent.filter((block) => asRecordOrNull(block)?.type === "resource_link")
            : [],
        ) ?? content,
      output_metadata: { rewritten_by_plugin: true },
    };
  }
  const toolName = resolveToolName(base);
  if (
    !isError &&
    (toolName === "WebFetch" || toolName === "WebSearch") &&
    resultRecordCandidates(rawResult, rawContent).some(
      (candidate) => candidate.detachedToolCall === true,
    )
  ) {
    return { status: "detached", raw_output: "", content: [] };
  }
  const fields: ToolCallUpdateFields = {
    status: isError ? "failed" : "completed",
  };
  const outputMetadata = extractToolOutputMetadata(toolName, rawResult, rawContent);
  if (outputMetadata) {
    fields.output_metadata = outputMetadata;
  }
  if (!isError && toolName === "TaskCreate") {
    const task = taskCreateResult(rawResult, rawContent, base?.raw_input, base?.tool_call_id ?? "");
    if (task) {
      const taskFields: ResultSection["fields"] = [];
      if (task.description) taskFields.push(resultField("Description", task.description));
      const metadata = compactJson(task.metadata);
      if (metadata) taskFields.push(resultField("Metadata", metadata));
      const presentation = { sections: [{ fields: taskFields }] };
      fields.output_metadata = { ...fields.output_metadata, presentation };
      const output = resultPresentationText(presentation, false);
      fields.raw_output = output;
      fields.content = output ? [{ type: "content", content: { type: "text", text: output } }] : [];
      return fields;
    }
  }
  const skillResult = !isError ? parseSkillResult(toolName, rawResult, rawContent) : undefined;
  if (skillResult) {
    fields.title = `${SKILL_TOOL_NAME}: ${skillDisplayName(skillResult.commandName)}`;
    if (!skillResult.success) {
      fields.status = "failed";
    } else if (skillResult.status === "inline") {
      return fields;
    } else {
      const output = skillResult.result.trim();
      if (output) {
        fields.raw_output = output;
        fields.content = [{ type: "content", content: { type: "text", text: output } }];
      }
      return fields;
    }
  }
  const imageReadText =
    !isError && toolName === "Read"
      ? imageReadResultText(rawResult, rawContent, base?.raw_input)
      : undefined;
  if (imageReadText !== undefined) {
    fields.raw_output = imageReadText;
    fields.content = [{ type: "content", content: { type: "text", text: imageReadText } }];
    return fields;
  }
  const read = !isError && toolName === "Read" ? readResult(rawResult, rawContent) : undefined;
  if (read) {
    if (read.metadata) fields.output_metadata = { ...fields.output_metadata, ...read.metadata };
    fields.raw_output = read.content;
    fields.content = [{ type: "content", content: { type: "text", text: read.content } }];
    return fields;
  }
  const fileUnchangedText =
    !isError && toolName === "Read" ? fileUnchangedResultText(rawResult, rawContent) : "";
  if (fileUnchangedText) {
    fields.raw_output = fileUnchangedText;
    fields.content = [{ type: "content", content: { type: "text", text: fileUnchangedText } }];
    return fields;
  }
  const agentTitle =
    !isError && toolName === "Agent" ? agentTitleFromAgentOutput(rawResult, rawContent, base) : "";
  if (agentTitle) {
    fields.title = agentTitle;
  }
  const readMcpResourceError = mcpResourceReadErrorText(toolName, rawResult, rawContent);
  if (readMcpResourceError) {
    fields.status = "failed";
    fields.raw_output = readMcpResourceError;
    fields.content = [
      {
        type: "content",
        content: { type: "text", text: readMcpResourceError },
      },
    ];
    return fields;
  }
  const readMcpResourceDirOutput = !isError
    ? mcpResourceDirTextFromResult(toolName, rawResult, rawContent)
    : undefined;
  if (readMcpResourceDirOutput !== undefined) {
    fields.raw_output = readMcpResourceDirOutput;
    fields.content = [
      {
        type: "content",
        content: { type: "text", text: readMcpResourceDirOutput },
      },
    ];
    return fields;
  }
  const searchOutput = !isError ? searchResultText(toolName, rawResult, rawContent) : undefined;
  if (searchOutput !== undefined) {
    fields.raw_output = searchOutput;
    fields.content = [{ type: "content", content: { type: "text", text: searchOutput } }];
    return fields;
  }
  const webFetchOutput = !isError ? webFetchResultText(toolName, rawResult, rawContent) : undefined;
  if (webFetchOutput !== undefined) {
    fields.raw_output = webFetchOutput;
    fields.content = [{ type: "content", content: { type: "text", text: webFetchOutput } }];
    return fields;
  }
  const worktreeOutput = !isError
    ? worktreeResultFields(toolName, rawResult, rawContent)
    : undefined;
  if (worktreeOutput) {
    if (worktreeOutput.presentation)
      fields.output_metadata = {
        ...fields.output_metadata,
        presentation: worktreeOutput.presentation,
      };
    if (worktreeOutput.output) {
      fields.raw_output = worktreeOutput.output;
      fields.content = [
        {
          type: "content",
          content: { type: "text", text: worktreeOutput.output },
        },
      ];
    }
    return fields;
  }
  const presentation = !isError
    ? timedToolResultPresentation(toolName, rawResult, rawContent, base?.raw_input)
    : undefined;
  if (presentation) {
    fields.output_metadata = { ...fields.output_metadata, presentation };
    const output = resultPresentationText(presentation, isCronToolName(toolName));
    fields.raw_output = output;
    fields.content = [{ type: "content", content: { type: "text", text: output } }];
    return fields;
  }
  const scheduleWakeupPresentation = !isError
    ? scheduleWakeupResultPresentation(toolName, rawResult, rawContent)
    : undefined;
  if (scheduleWakeupPresentation !== undefined) {
    const scheduleWakeupOutput = resultPresentationText(scheduleWakeupPresentation, false);
    fields.output_metadata = {
      ...fields.output_metadata,
      presentation: scheduleWakeupPresentation,
    };
    fields.raw_output = scheduleWakeupOutput;
    fields.content = [
      {
        type: "content",
        content: { type: "text", text: scheduleWakeupOutput },
      },
    ];
    return fields;
  }
  const pushNotificationOutput = !isError
    ? pushNotificationResultText(toolName, rawResult, rawContent, base?.raw_input)
    : undefined;
  if (pushNotificationOutput !== undefined) {
    fields.raw_output = pushNotificationOutput;
    fields.content = [
      {
        type: "content",
        content: { type: "text", text: pushNotificationOutput },
      },
    ];
    return fields;
  }
  if (!isError && enterPlanModeStructuredOutputHandled(toolName, rawResult, rawContent)) {
    return fields;
  }
  const remoteTriggerOutput = remoteTriggerResultFields(toolName, rawResult, rawContent);
  if (remoteTriggerOutput !== undefined) {
    if (remoteTriggerOutput.failed) {
      fields.status = "failed";
    }
    if (remoteTriggerOutput.output) {
      fields.raw_output = remoteTriggerOutput.output;
      fields.content = [
        {
          type: "content",
          content: { type: "text", text: remoteTriggerOutput.output },
        },
      ];
    }
    return fields;
  }
  const replOutput = replResultFields(toolName, rawResult, rawContent);
  if (replOutput !== undefined) {
    if (replOutput.presentation)
      fields.output_metadata = {
        ...fields.output_metadata,
        presentation: replOutput.presentation,
      };
    if (replOutput.failed) {
      fields.status = "failed";
    }
    if (replOutput.output) {
      fields.raw_output = replOutput.output;
      fields.content = [{ type: "content", content: { type: "text", text: replOutput.output } }];
    }
    return fields;
  }
  const backgroundLaunchOutput = !isError
    ? backgroundLaunchResultFields(toolName, rawResult, rawContent)
    : undefined;
  if (backgroundLaunchOutput !== undefined) {
    fields.status = backgroundLaunchOutput.failed
      ? "failed"
      : backgroundLaunchOutput.keepRunning
        ? "detached"
        : "completed";
    if (backgroundLaunchOutput.output) {
      fields.raw_output = backgroundLaunchOutput.output;
      fields.content = [
        {
          type: "content",
          content: { type: "text", text: backgroundLaunchOutput.output },
        },
      ];
    }
    return fields;
  }
  const shellResultRecord = isShellToolName(toolName)
    ? findShellResultRecord(rawResult, rawContent)
    : undefined;
  const normalizedRawOutput = normalizeToolResultText(rawContent, isError);
  const rawOutput = shellResultRecord
    ? buildShellDisplayOutput(shellResultRecord)
    : normalizedRawOutput || JSON.stringify(rawContent);
  if (rawOutput && !(isTaskToolName(toolName) && !isError)) {
    fields.raw_output = rawOutput;
  }
  if (!isError && isTaskToolName(toolName)) {
    if (toolName === "TaskUpdate" && taskUpdateSucceeded(rawResult, rawContent) === false) {
      fields.status = "failed";
    }
    const taskOutput = taskToolResultText(toolName, rawResult, rawContent, base?.raw_input);
    if (taskOutput) {
      fields.content = [{ type: "content", content: { type: "text", text: taskOutput } }];
      return fields;
    }
    if (
      toolName === "TaskCreate" ||
      toolName === "TaskUpdate" ||
      toolName === "TaskOutput" ||
      toolName === "TaskStop"
    ) {
      return fields;
    }
  }

  if (!isError && toolName === "Write") {
    const presentation = writeResultPresentation(rawResult, rawContent);
    if (presentation?.kind === "diff") {
      fields.content = presentation.content;
      return fields;
    }
    if (presentation?.kind === "text") {
      fields.raw_output = presentation.text;
      fields.content = [{ type: "content", content: { type: "text", text: presentation.text } }];
      return fields;
    }
    const inputDiff = writeDiffFromInput(base?.raw_input);
    if (inputDiff.length > 0) {
      fields.content = inputDiff;
      return fields;
    }
  }

  if (!isError && toolName === "Edit") {
    const structuredDiff = editDiffFromResult(rawResult, base?.raw_input);
    if (structuredDiff.length > 0) {
      fields.content = structuredDiff;
      return fields;
    }
    if (base?.content.some((entry) => entry.type === "diff")) {
      return fields;
    }
  }

  if (!isError && toolName === READ_MCP_RESOURCE_TOOL_NAME) {
    const structuredResourceContent = mcpResourceContentFromResult(rawResult, rawContent);
    if (structuredResourceContent.length > 0) {
      fields.content = structuredResourceContent;
      return fields;
    }
  }

  if (rawOutput) {
    fields.content = [{ type: "content", content: { type: "text", text: rawOutput } }];
  }
  return fields;
}

export function unwrapToolUseResult(rawResult: unknown): {
  isError: boolean;
  content: unknown;
} {
  if (!rawResult || typeof rawResult !== "object") {
    return { isError: false, content: rawResult };
  }
  const record = rawResult as Record<string, unknown>;
  const isError =
    (typeof record.is_error === "boolean" && record.is_error) ||
    (typeof record.error === "boolean" && record.error);
  if ("content" in record) {
    return { isError: Boolean(isError), content: record.content };
  }
  if ("result" in record) {
    return { isError: Boolean(isError), content: record.result };
  }
  if ("text" in record) {
    return { isError: Boolean(isError), content: record.text };
  }
  return { isError: Boolean(isError), content: rawResult };
}
