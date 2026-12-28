export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

/** Open SDK startup vocabulary, including reasons introduced by future runtimes. */
export interface StartupFailure {
  reason: string;
  errors: string[];
  invalid_config_file?: {
    path: string;
    is_global: boolean;
    backup_searched: boolean;
    backup_path?: string;
  };
}

export interface PromptChunk {
  kind: string;
  value: Json;
}

export interface ModeInfo {
  id: string;
  name: string;
  description?: string;
}

export interface ModeState {
  current_mode_id: string;
  current_mode_name: string;
  available_modes: ModeInfo[];
}

export interface AvailableCommand {
  name: string;
  description: string;
  input_hint?: string;
  aliases?: string[];
  builtin?: boolean;
}

export type AvailableCommandsSource =
  | "session_result_commands"
  | "init_slash_commands"
  | "supportedCommands"
  | "commands_changed"
  | "reload_plugins";

export interface AvailableAgent {
  name: string;
  description: string;
  model?: string;
}

export type UltracodeSnapshot = {
  available: boolean;
  requested: boolean;
  effective: boolean;
};

export const EFFORT_LEVELS = ["low", "medium", "high", "xhigh", "max"] as const;
export type EffortLevel = (typeof EFFORT_LEVELS)[number];

export interface AvailableModel {
  id: string;
  resolved_model?: string;
  display_name: string;
  description?: string;
  supports_effort: boolean;
  supported_effort_levels: EffortLevel[];
  supports_adaptive_thinking?: boolean;
  supports_fast_mode?: boolean;
  supports_auto_mode?: boolean;
}

export interface CurrentModel {
  requested_id?: string;
  resolved_id: string;
  display_name_short: string;
  display_name_long: string;
  catalog_id?: string;
  supports_effort: boolean;
  supported_effort_levels: EffortLevel[];
  supports_fast_mode?: boolean;
  supports_auto_mode?: boolean;
  supports_adaptive_thinking?: boolean;
  is_authoritative: boolean;
}

export type FastModeState = "unknown" | "off" | "cooldown" | "on";
export interface FastModeSnapshot {
  state: FastModeState;
  disabled_reason?: string;
}
export type RateLimitStatus = "allowed" | "allowed_warning" | "rejected";
/** One row of the context window. `id` is the SDK's stable key; `name` is its English fallback. */
export interface ContextCategory {
  id?: string;
  name: string;
  tokens: number;
  kind: "used" | "free" | "buffer" | "deferred";
}

export interface ContextBreakdown {
  total_tokens: number;
  max_tokens: number;
  categories: ContextCategory[];
}

export type TerminalReason = import("@anthropic-ai/claude-agent-sdk").TerminalReason;

export interface RateLimitUpdate {
  status: RateLimitStatus;
  error_code?: "credits_required";
  resets_at?: number;
  utilization?: number;
  rate_limit_type?: string;
  limit_scope?: "service" | "channel" | "group_pool";
  overage_enabled?: boolean;
  overage_status?: RateLimitStatus;
  overage_resets_at?: number;
  overage_disabled_reason?: string;
  is_using_overage?: boolean;
  surpassed_threshold?: number;
  can_user_purchase_credits?: boolean;
  has_chargeable_saved_payment_method?: boolean;
}

export type ApiRetryError =
  | "authentication_failed"
  | "account_on_hold"
  | "oauth_org_not_allowed"
  | "billing_error"
  | "rate_limit"
  | "overloaded"
  | "invalid_request"
  | "model_not_found"
  | "server_error"
  | "verification_required"
  | "cloud_credential_error"
  | "unknown"
  | "max_output_tokens";

export type RuntimeSessionState = "idle" | "running" | "requires_action";
export type SystemNoticeSeverity = "info" | "warning" | "error";

/** Native notices have no delivery category. Proactive intent comes from the tool. */
export type SdkNotification =
  | {
      origin: "sdk_notice";
      session_id: string;
      uuid: string;
      key: string;
      text: string;
      priority: string;
      color?: string;
      timeout_ms?: number;
    }
  | {
      origin: "model_tool";
      session_id: string;
      tool_use_id: string;
      text: string;
      push_sent?: boolean;
      local_sent?: boolean;
      disabled_reason?: string;
      sent_at?: string;
    };

export interface SettingsParseErrorUpdate {
  file?: string;
  path: string;
  message: string;
}

export interface MessageOrigin {
  kind: string;
  subkind?: string;
  from?: string;
  name?: string;
  from_session?: string;
  sender_task_id?: string;
  verified_peer_pid?: number;
  from_mode?: string;
}

export type ContentBlock =
  | { type: "text"; text: string }
  | { type: "image"; mime_type?: string; uri?: string; data?: string };

export type ToolCallContent =
  | { type: "content"; content: ContentBlock }
  | {
      type: "diff";
      old_path: string;
      new_path: string;
      old: string;
      new: string;
      repository?: string;
    }
  | {
      type: "mcp_resource";
      uri: string;
      mime_type?: string;
      text?: string;
      blob_saved_to?: string;
    }
  | {
      type: "resource_link";
      uri: string;
      name: string;
      title?: string;
      description?: string;
      mime_type?: string;
      size?: number;
      annotations?: Record<string, Json>;
    };

export interface BashOutputMetadata {
  assistant_auto_backgrounded?: boolean;
  timed_out_after_ms?: number;
  background_cwd_hint?: string;
  background_ends_with_final_response?: boolean;
  background_wakes_owner?: boolean;
}

export interface AgentOutputMetadata {
  resolved_model?: string;
  models_used?: string[];
}

export interface WebFetchArtifactReadMetadata {
  slug: string;
  ver?: string;
  seeded?: false;
}

export interface WebFetchOutputMetadata {
  artifact_read?: WebFetchArtifactReadMetadata;
}

export interface SkillOutputMetadata {
  background?: boolean;
}

export type ReadNotice =
  | { kind: "not_text"; reason: string }
  | { kind: "notebook_part"; first_cell: number; last_cell: number; total_cells: number };

export interface ReadOutputMetadata {
  file_path: string;
  /** One-based file line number of the first line in the text content. */
  start_line: number;
}

export interface ToolNonExecutionMetadata {
  kind: string;
  user_feedback?: string;
}

/** Canonical result sections; timestamps stay typed until the host applies its clock policy. */
export interface ToolResultPresentation {
  sections: Array<{
    fields: Array<{ label: string; value: { type: "text" | "timestamp"; value: string } }>;
    text?: string;
  }>;
}

export interface ToolOutputMetadata {
  /** Result content replaced by a plugin; do not synthesize a result from input. */
  rewritten_by_plugin?: boolean;
  presentation?: ToolResultPresentation;
  timing?: { duration_ms: number; source: "progress" | "task" };
  staged?: boolean;
  structured_content_omitted?: boolean;
  bash?: BashOutputMetadata;
  agent?: AgentOutputMetadata;
  web_fetch?: WebFetchOutputMetadata;
  skill?: SkillOutputMetadata;
  read?: ReadOutputMetadata;
  read_notice?: ReadNotice;
  non_execution?: ToolNonExecutionMetadata;
}

export type SubagentRetryUpdate =
  | {
      state: "waiting";
      agent_id?: string;
      attempt: number;
      max_retries: number;
      retry_delay_ms: number;
      error_status?: number;
      error_category?: string;
    }
  | { state: "clear" };

export interface TaskMetadata {
  end_time?: number;
  total_paused_ms?: number;
  error?: string;
  is_backgrounded?: boolean;
  spawn_depth?: number;
  request_id?: string;
  subagent_type?: string;
  task_description?: string;
  task_type?: string;
  workflow_name?: string;
  prompt?: string;
  output_file?: string;
  summary?: string;
  terminal_status?: string;
  terminal_reason?: string;
  blocked?: boolean;
  parent_agent_id?: string;
  ambient?: boolean;
  subagent_retry?: SubagentRetryUpdate;
  progress_description?: string;
}

export interface ToolLocation {
  path: string;
  line?: number;
}

export interface ToolCall {
  tool_call_id: string;
  title: string;
  kind: string;
  /** "detached" is an SDK call still running across model turns. */
  status: string;
  source_message_uuid?: string;
  content: ToolCallContent[];
  raw_input?: Json;
  raw_output?: string;
  output_metadata?: ToolOutputMetadata;
  task_metadata?: TaskMetadata;
  locations: ToolLocation[];
  meta?: Json;
}

export interface ToolCallUpdateFields {
  title?: string;
  kind?: string;
  status?: string;
  content?: ToolCallContent[];
  raw_input?: Json;
  raw_output?: string;
  output_metadata?: ToolOutputMetadata;
  task_metadata?: TaskMetadata;
  locations?: ToolLocation[];
  meta?: Json;
}

export interface ToolCallUpdate {
  tool_call_id: string;
  source_message_uuid?: string;
  fields: ToolCallUpdateFields;
}

export type TranscriptRetractionReason =
  "model_refusal_fallback" | "model_fallback" | "assistant_supersedes";

export interface TranscriptRetraction {
  message_uuids: string[];
  reason: TranscriptRetractionReason;
  request_id?: string;
  trigger?: string;
  direction?: string;
  original_model?: string;
  fallback_model?: string;
  scope?: string;
  api_refusal_category?: string;
  api_refusal_explanation?: string;
  content?: string;
}

export type TaskStatus = "pending" | "in_progress" | "completed";
export type TaskUpdateSource =
  "task_create" | "task_update" | "task_get" | "task_list" | "task_lifecycle" | "background_tasks";

export interface TaskItem {
  task_id: string;
  run_id?: string;
  parent_task_id?: string;
  subject: string;
  description?: string;
  active_form?: string;
  status: TaskStatus;
  owner?: string;
  blocks: string[];
  blocked_by: string[];
  metadata?: Json;
  source_tool_call_id?: string;
  /** Run that established the invocation; an older launch can still identify the producer. */
  source_tool_call_run_id?: string;
}

/** One readable entry of a saved subagent transcript. `system_reminder` is a
 * reminder the SDK added to the subagent's context, without its XML wrapper. */
export interface SubagentMessage {
  role: "user" | "assistant" | "tool" | "system_reminder";
  text: string;
}

export interface TaskStateUpdate {
  source: TaskUpdateSource;
  tasks: TaskItem[];
  removed_task_ids: string[];
  is_complete_snapshot: boolean;
}

export type SessionUpdate =
  | {
      type: "message_metadata";
      role: "user" | "assistant";
      timestamp: string;
      source_message_uuid?: string;
    }
  | { type: "turn_timing"; duration_ms: number; api_duration_ms?: number }
  | { type: "session_id_changed"; conversation_id: string; new_session_id: string }
  | {
      type: "conversation_reset";
      new_conversation_id: string;
      trigger?: string;
      timestamp?: string;
      user_message_uuid?: string;
    }
  | {
      type: "agent_message_chunk";
      content: ContentBlock;
      source_message_uuid?: string;
    }
  | {
      type: "user_message_chunk";
      content: ContentBlock;
      source_message_uuid?: string;
    }
  | {
      type: "external_message_update";
      content: string;
      source_message_uuid?: string;
      origin: MessageOrigin;
    }
  | { type: "agent_response_started" }
  | {
      type: "agent_activity_update";
      phase: "working" | "thinking";
    }
  | { type: "tool_call"; tool_call: ToolCall }
  | { type: "tool_call_update"; tool_call_update: ToolCallUpdate }
  | ({ type: "transcript_retraction" } & TranscriptRetraction)
  | ({ type: "task_state_update" } & TaskStateUpdate)
  | {
      type: "available_commands_update";
      commands: AvailableCommand[];
      source?: AvailableCommandsSource;
      generation?: number;
    }
  | { type: "available_agents_update"; agents: AvailableAgent[] }
  | { type: "mode_state_update"; mode: ModeState }
  | { type: "current_model_update"; current_model: CurrentModel }
  | { type: "config_option_update"; option_id: string; value: Json }
  | {
      type: "ultracode_update";
      ultracode: UltracodeSnapshot | null;
    }
  | {
      type: "fast_mode_update";
      fast_mode_state: FastModeState;
      fast_mode_disabled_reason?: string;
    }
  | ({ type: "rate_limit_update" } & RateLimitUpdate)
  | {
      type: "api_retry_update";
      attempt: number;
      max_retries: number;
      retry_delay_ms: number;
      error_status: number | null;
      error: ApiRetryError;
    }
  | { type: "prompt_suggestion_update"; suggestion: string }
  | { type: "session_title_update"; title: string | null }
  | { type: "runtime_session_state_update"; state: RuntimeSessionState }
  | ({ type: "settings_parse_error" } & SettingsParseErrorUpdate)
  | { type: "session_status_update"; status: "requesting" | "idle" }
  | { type: "notification_update"; notification: SdkNotification; replay: boolean }
  | {
      type: "system_notice_update";
      severity: SystemNoticeSeverity;
      message: string;
    }
  | { type: "compaction_update"; phase: "started" }
  | {
      type: "compaction_update";
      phase: "boundary";
      trigger: "manual" | "auto";
      pre_tokens: number;
      post_tokens?: number;
      duration_ms?: number;
    }
  | {
      type: "compaction_update";
      phase: "finished";
      result: "success";
    }
  | {
      type: "compaction_update";
      phase: "finished";
      result: "failed";
      error_code: "too_few_groups" | "unknown";
      error?: string;
    };

export interface PermissionOption {
  option_id: string;
  name: string;
  kind: string;
}

export interface PermissionRequest {
  tool_call: ToolCall;
  options: PermissionOption[];
  display?: PermissionDisplay;
  mcp_server?: { name: string; source: string };
}

export interface PermissionDisplay {
  auto_mode_unchecked?: { tool_name: string; input: Json };
  title?: string;
  display_name?: string;
  default_to_no?: boolean;
  suppress_always_allow_rule?: boolean;
}

export type ElicitationMode = "form" | "url";

export type ElicitationAction = "accept" | "decline" | "cancel";

export interface QuestionOption {
  option_id: string;
  label: string;
  description?: string;
  preview?: string;
}

export interface QuestionPrompt {
  question: string;
  header: string;
  multi_select: boolean;
  options: QuestionOption[];
}

export interface QuestionRequest {
  idle_timeout_ms?: number;
  tool_call: ToolCall;
  prompt: QuestionPrompt;
  question_index: number;
  total_questions: number;
}

export interface QuestionAnnotation {
  preview?: string;
  notes?: string;
}

export interface ElicitationRequest {
  request_id: string;
  server_name: string;
  message: string;
  mode: ElicitationMode;
  url?: string;
  elicitation_id?: string;
  requested_schema?: Record<string, Json>;
  field_order: string[];
}

export interface ElicitationSettlement {
  request_id: string;
  session_closing: boolean;
}

export interface McpAuthRedirect {
  server_name: string;
  auth_url: string;
  requires_user_action: boolean;
}

export interface McpAuthCapabilities {
  authenticate: boolean;
  clear_auth: boolean;
  submit_oauth_callback_url: boolean;
}

export interface McpOperationError {
  server_name?: string;
  operation: string;
  message: string;
}

export type PermissionOutcome =
  { outcome: "selected"; option_id: string } | { outcome: "cancelled" };

export type QuestionOutcome =
  | {
      outcome: "answered";
      selected_option_ids: string[];
      annotation?: QuestionAnnotation;
    }
  | { outcome: "cancelled" };

/**
 * The host-selectable choices of a `refusal_fallback_prompt` dialog. `cancelled`
 * is the CLI default and is delivered via the Esc/decline path, not as a listed
 * option, so it is excluded from this union (see {@link UserDialogOutcome}).
 */
export type RefusalFallbackPromptChoice = "retry_fallback" | "edit_prompt";

/**
 * Snake-case host wire shape of the `refusal_fallback_prompt` payload. The CLI
 * builds it with camelCase keys (`originalModel`, …); the bridge normalizes the
 * casing before emitting.
 */
export interface RefusalFallbackPromptPayload {
  original_model: string;
  fallback_model: string;
  api_refusal_category?: string;
  guidance_text?: string;
  retracted_message_uuids?: string[];
}

export interface UserDialogOption {
  option_id: RefusalFallbackPromptChoice;
  label: string;
}

/**
 * Host-facing shape of a `request_user_dialog` control request. The bridge owns
 * `request_id` (generated per callback) and the rendered option labels.
 */
export interface UserDialogRequestPayload {
  request_id: string;
  dialog_kind: "refusal_fallback_prompt";
  payload: RefusalFallbackPromptPayload;
  options: UserDialogOption[];
}

export type UserDialogOutcome =
  { outcome: "selected"; option_id: RefusalFallbackPromptChoice } | { outcome: "cancelled" };

export interface SessionListEntry {
  session_id: string;
  summary: string;
  last_modified_ms: number;
  file_size_bytes: number;
  cwd?: string;
  git_branch?: string;
  custom_title?: string;
  first_prompt?: string;
}

export interface AccountInfo {
  email?: string;
  organization?: string;
  subscription_type?: string;
  token_source?: string;
  api_key_source?: string;
  api_provider?: string;
}

export type McpServerConnectionStatus =
  "connected" | "failed" | "needs-auth" | "pending" | "disabled";

export interface McpServerInfo {
  name: string;
  version: string;
}

export interface McpToolAnnotations {
  read_only?: boolean;
  destructive?: boolean;
  open_world?: boolean;
}

export interface McpTool {
  name: string;
  description?: string;
  annotations?: McpToolAnnotations;
}

export type McpServerToolPermissionPolicy = "always_allow" | "always_ask" | "always_deny";

export type McpServerOrgMaxPermission = "allow" | "ask" | "blocked";

export interface McpServerToolPolicy {
  name: string;
  permission_policy?: McpServerToolPermissionPolicy;
  org_max_permission?: McpServerOrgMaxPermission;
}

export type McpServerConfig =
  | {
      type: "stdio";
      command: string;
      args?: string[];
      env?: Record<string, string>;
      timeout?: number;
      request_timeout_ms?: number;
      always_load?: boolean;
    }
  | {
      type: "sse";
      url: string;
      headers?: Record<string, string>;
      tools?: McpServerToolPolicy[];
      timeout?: number;
      request_timeout_ms?: number;
      always_load?: boolean;
    }
  | {
      type: "http";
      url: string;
      headers?: Record<string, string>;
      tools?: McpServerToolPolicy[];
      timeout?: number;
      request_timeout_ms?: number;
      always_load?: boolean;
    };

export type McpServerStatusConfig =
  | McpServerConfig
  | {
      type: "sdk";
      name: string;
    }
  | {
      type: "claudeai-proxy";
      url: string;
      id: string;
      timeout?: number;
    }
  | {
      type: "unknown";
      raw_type: string;
    };

export interface McpServerStatus {
  name: string;
  status: McpServerConnectionStatus;
  server_info?: McpServerInfo;
  error?: string;
  config?: McpServerStatusConfig;
  scope?: string;
  source?: string;
  tools: McpTool[];
}

/** How one half of a skills-and-styles reload ended. */
export type ReloadOutcome =
  | { status: "reloaded"; names: string[] }
  | { status: "failed"; message: string }
  | { status: "timed_out"; after_ms: number };

export interface McpSetServersResult {
  added: string[];
  removed: string[];
  errors: Record<string, string>;
}

export type McpSnapshotSource = "reload_plugins" | "mcp_status" | "mcp_set_servers" | "init";

export interface SessionLaunchSettings {
  model?: string;
  permission_mode?: import("@anthropic-ai/claude-agent-sdk").PermissionMode;
  effort?: EffortLevel;
  agent?: string;
  /** The launch name: the initial session only. */
  name?: string;
  /** Resume under a new session ID: the initial session only, and nothing without a resume. */
  fork_session?: boolean;
  /** From here on, the configuration kept for every session of the process. Absolute paths. */
  additional_directories?: string[];
  /** A settings object for the SDK flag-settings layer, parsed by the app. */
  settings?: { [key: string]: Json };
  /** The `mcpServers` object of each --mcp-config, in command-line order. */
  mcp_configs?: Array<{ [key: string]: Json }>;
  strict_mcp_config?: boolean;
  /** Replaces the claude_code preset; the runtime guard stays appended. */
  system_prompt?: string;
  /** Appended after the runtime guard. */
  append_system_prompt?: string;
}

export interface RewindTarget {
  uuid: string;
  first_text: string;
  input_text: string;
  index: number;
  previous_assistant_uuid?: string;
  resume_anchor_uuid?: string;
}

export interface StructuredUsageWindow {
  utilization: number;
  /** Display only. The limit can be reached even at 99.9%. */
  utilization_precise?: number;
  resets_at?: string;
}

export interface StructuredModelUsageWindow extends StructuredUsageWindow {
  display_name: string;
}

export interface StructuredExtraUsage {
  monthly_limit?: number;
  used_credits?: number;
  utilization?: number;
  currency?: string;
}

export interface StructuredSessionUsage {
  total_cost_usd?: number;
  total_api_duration_ms?: number;
  total_duration_ms?: number;
  total_lines_added?: number;
  total_lines_removed?: number;
  model_count?: number;
}

export interface StructuredActivityWindow {
  request_count: number;
  session_count: number;
  recommendations?: StructuredUsageRecommendation[];
  behaviors: StructuredBehaviorAttribution[];
  agents: StructuredNamedAttribution[];
  skills: StructuredNamedAttribution[];
  plugins: StructuredNamedAttribution[];
  mcp_servers: StructuredNamedAttribution[];
}

export interface StructuredUsageRecommendation {
  key: string;
  pct: number;
  title: string;
  detail?: string;
}

export interface StructuredBehaviorAttribution {
  key: string;
  pct: number;
  count: number;
}

export interface StructuredNamedAttribution {
  name: string;
  pct: number;
}

export interface StructuredUsageSnapshot {
  subscription_type?: string;
  rate_limits_available?: boolean;
  five_hour?: StructuredUsageWindow;
  seven_day?: StructuredUsageWindow;
  seven_day_oauth_apps?: StructuredUsageWindow;
  seven_day_opus?: StructuredUsageWindow;
  seven_day_sonnet?: StructuredUsageWindow;
  model_scoped?: StructuredModelUsageWindow[];
  extra_usage?: StructuredExtraUsage;
  session?: StructuredSessionUsage;
  activity_day?: StructuredActivityWindow;
  activity_week?: StructuredActivityWindow;
}

export type RewindRestoreMode = "both" | "conversation" | "code";
export type RewindResultStatus = "success" | "failure" | "partial_failure";

export interface RewindFilesResult {
  can_rewind: boolean;
  error?: string;
  files_changed: string[];
  insertions?: number;
  deletions?: number;
  skipped_links?: number;
}

export interface BridgeCommandEnvelope {
  request_id?: string;
  command: string;
  [key: string]: unknown;
}

export type SettingsScope = "user" | "project" | "local";
export interface SettingsCategory {
  id: string;
  label: string;
  short_label: string;
}
export interface SettingsEditorSchema {
  description?: string;
  type: "string" | "number" | "boolean" | "object" | "array" | "map" | "variant" | "json";
  fields?: Array<{ key: string; label: string; schema: SettingsEditorSchema; required?: boolean }>;
  item?: SettingsEditorSchema;
  options?: Json[];
  keys?: string[];
  variants?: Record<string, SettingsEditorSchema>;
}
export interface SettingDescriptor {
  id: string;
  label: string;
  description: string;
  key_path: string[];
  category: string;
  editor?: SettingsEditorSchema;
  kind: "boolean" | "string" | "string_list" | "number" | "json";
  options: Json[];
  writable_scopes: SettingsScope[];
  allows_custom: boolean;
  reset: string;
  application: "host" | "next_session";
  unavailable?: string;
}
export interface SettingsSnapshot {
  categories: SettingsCategory[];
  cwd: string;
  context: string;
  catalog: SettingDescriptor[];
  sources: Array<{
    scope: SettingsScope;
    path: string;
    status: string;
    error?: string;
    values: Array<{ id: string; revision: string; value?: Json }>;
  }>;
  values: Array<{ id: string; value?: Json; contributors: string[]; policy_restricted: boolean }>;
  resolution_sources: Array<{ source: string; path?: string; policy_origin?: string }>;
  provenance: Record<string, { source: string; path?: string; policy_origin?: string }>;
  diagnostics: string[];
  time_zone?: string;
}
export interface SettingsMutation {
  context: string;
  id: string;
  scope: SettingsScope;
  expected_revision: string;
  operation: "set" | "remove";
  value?: Json;
}
export interface SettingsResult {
  persistence: "saved" | "unchanged" | "conflict" | "failure" | "not_requested";
  application: "host" | "next_session" | "blocked";
  snapshot?: SettingsSnapshot;
  error?: string;
}

export type BridgeCommand =
  | { command: "inspect_settings"; session_id: string; app_settings_path?: string }
  | {
      command: "mutate_setting";
      session_id: string;
      app_settings_path?: string;
      mutation: SettingsMutation;
    }
  | { command: "list_sessions" }
  | {
      command: "initialize";
      cwd: string;
      metadata?: Record<string, Json>;
    }
  | {
      command: "create_session";
      cwd: string;
      resume?: string;
      continue_session?: boolean;
      launch_settings: SessionLaunchSettings;
      metadata?: Record<string, Json>;
    }
  | {
      command: "resume_session";
      session_id: string;
      launch_settings: SessionLaunchSettings;
      metadata?: Record<string, Json>;
    }
  | {
      command: "resume_session_at";
      session_id: string;
      target_user_message_id: string;
      launch_settings: SessionLaunchSettings;
    }
  | {
      command: "prompt";
      session_id: string;
      conversation_id?: string;
      message_uuid: string;
      chunks: PromptChunk[];
      inline_pastes?: string[];
    }
  | {
      command: "side_question";
      session_id: string;
      btw_id: string;
      question: string;
    }
  | {
      command: "send_queued_now";
      session_id: string;
      message_uuid: string;
    }
  | {
      command: "cancel_turn";
      message_uuid?: string;
      session_id: string;
    }
  | {
      command: "set_model";
      session_id: string;
      model: string;
    }
  | {
      command: "set_mode";
      session_id: string;
      mode: string;
    }
  | {
      command: "set_effort";
      session_id: string;
      effort: EffortLevel | null;
    }
  | {
      command: "set_thinking";
      session_id: string;
      enabled: boolean | null;
    }
  | {
      command: "add_directory";
      session_id: string;
      path: string;
    }
  | {
      command: "set_agent";
      session_id: string;
      agent: string | null;
    }
  | {
      command: "set_ultracode";
      session_id: string;
      enabled: boolean;
    }
  | {
      command: "refresh_ultracode";
      session_id: string;
    }
  | {
      command: "set_fast_mode";
      session_id: string;
      enabled: boolean;
    }
  | {
      command: "generate_session_title";
      session_id: string;
      description: string;
    }
  | {
      command: "rename_session";
      session_id: string;
      title: string;
    }
  | {
      command: "new_session";
      previous_session_id?: string;
      cwd: string;
      launch_settings: SessionLaunchSettings;
    }
  | {
      command: "permission_response";
      session_id: string;
      tool_call_id: string;
      outcome: PermissionOutcome;
    }
  | {
      command: "question_response";
      session_id: string;
      tool_call_id: string;
      outcome: QuestionOutcome;
    }
  | {
      command: "user_dialog_response";
      session_id: string;
      request_id: string;
      outcome: UserDialogOutcome;
    }
  | {
      command: "elicitation_response";
      session_id: string;
      elicitation_request_id: string;
      action: ElicitationAction;
      content?: Record<string, Json>;
    }
  | {
      command: "get_status_snapshot";
      session_id: string;
    }
  | {
      command: "get_context_usage";
      session_id: string;
    }
  | {
      command: "get_usage";
      session_id: string;
    }
  | {
      command: "list_subagents";
      session_id: string;
    }
  | {
      command: "get_subagent_messages";
      session_id: string;
      agent_id: string;
    }
  | {
      command: "stop_subagent";
      session_id: string;
      task_id: string;
      expected_run_id?: string;
    }
  | {
      command: "get_rewind_targets";
      session_id: string;
    }
  | {
      command: "export_session_history";
      session_id: string;
    }
  | {
      command: "rewind";
      session_id: string;
      target_user_message_id: string;
      restore_mode: RewindRestoreMode;
      launch_settings: SessionLaunchSettings;
    }
  | {
      command: "reload_plugins";
      session_id: string;
      force?: boolean;
      add_plugins?: string[];
    }
  | {
      command: "reload_skills_and_styles";
      session_id: string;
    }
  | {
      command: "mcp_status";
      session_id: string;
    }
  | {
      command: "mcp_reconnect";
      session_id: string;
      server_name: string;
    }
  | {
      command: "mcp_toggle";
      session_id: string;
      server_name: string;
      enabled: boolean;
    }
  | {
      command: "mcp_set_servers";
      session_id: string;
      servers: Record<string, McpServerConfig>;
    }
  | {
      command: "mcp_authenticate";
      session_id: string;
      server_name: string;
    }
  | {
      command: "mcp_clear_auth";
      session_id: string;
      server_name: string;
    }
  | {
      command: "mcp_oauth_callback_url";
      session_id: string;
      server_name: string;
      callback_url: string;
    }
  | {
      command: "shutdown";
    };

export interface BridgeEventEnvelope {
  request_id?: string;
  event: string;
  [key: string]: unknown;
}

export interface InitializeResult {
  agent_name: string;
  agent_version: string;
  auth_methods: Array<{ id: string; name: string; description: string }>;
  capabilities: {
    prompt_image: boolean;
    prompt_embedded_context: boolean;
    supports_session_listing: boolean;
    supports_resume_session: boolean;
  };
}

export type TurnErrorKind =
  | "plan_limit"
  | "auth_required"
  | "account_access"
  | "model_unavailable"
  | "transient_service"
  | "internal"
  | "other";

export interface SessionPlugin {
  name: string;
  path: string;
  source?: string;
  version?: string;
}

export interface RuntimeReloadCacheImpact {
  mcp_servers_added: string[];
  mcp_servers_removed: string[];
  lsp_tool_change?: "adds" | "may-add" | "removes" | "may-remove";
  invalid_server_name_count: number;
}

export interface SideQuestionMetadata {
  synthetic: boolean;
  refusal_fallback?: {
    original_model: string;
    fallback_model: string;
    content: Json;
  };
}

export type BridgeEvent =
  | { event: "settings_result"; session_id: string; result: SettingsResult }
  | {
      event: "connected";
      resume_source_id?: string;
      session_id: string;
      cwd: string;
      current_model: CurrentModel;
      available_models: AvailableModel[];
      mode: ModeState | null;
      fast_mode_state: FastModeState;
      fast_mode_disabled_reason?: string;
      ultracode?: UltracodeSnapshot | null;
      history_updates?: SessionUpdate[];
    }
  | { event: "auth_required"; method_name: string; method_description: string }
  | {
      event: "connection_failed";
      message: string;
      startup_failure?: StartupFailure;
    }
  | { event: "session_update"; session_id: string; update: SessionUpdate }
  | {
      event: "btw_result";
      session_id: string;
      btw_id: string;
      question: string;
      answer: string;
      metadata: SideQuestionMetadata;
    }
  | {
      event: "btw_failed";
      session_id: string;
      btw_id: string;
      question: string;
      error: string;
    }
  | {
      event: "permission_request";
      session_id: string;
      request: PermissionRequest;
    }
  | { event: "question_request"; session_id: string; request: QuestionRequest }
  | { event: "interaction_cancelled"; session_id: string; interaction_id: string }
  | {
      event: "user_dialog_request";
      session_id: string;
      request: UserDialogRequestPayload;
    }
  | {
      event: "elicitation_request";
      session_id: string;
      request: ElicitationRequest;
    }
  | {
      event: "elicitation_settled";
      session_id: string;
      settlement: ElicitationSettlement;
    }
  | {
      event: "mcp_auth_redirect";
      session_id: string;
      redirect: McpAuthRedirect;
    }
  | {
      event: "mcp_operation_error";
      session_id: string;
      error: McpOperationError;
    }
  | {
      event: "mcp_set_servers_result";
      session_id: string;
      result: McpSetServersResult;
    }
  | {
      event: "queued_send_status";
      session_id: string;
      message_uuid: string;
      status:
        | "available"
        | "stopped"
        | "delivering"
        | "nothing_waiting"
        | "unavailable"
        | "unknown";
    }
  | {
      event: "user_message_queued";
      session_id: string;
      message_uuid: string;
    }
  | {
      event: "user_message_started";
      session_id: string;
      message_uuid: string;
      source: "command_lifecycle" | "stream_event" | "assistant" | "result";
    }
  | {
      event: "user_message_rejected";
      session_id: string;
      message_uuid: string;
      reason: string;
    }
  | {
      event: "turn_interrupt_receipt";
      session_id: string;
      still_queued?: string[];
      error?: string;
      withdrawn?: string;
    }
  | {
      event: "turn_complete";
      session_id: string;
      queued_turn_count?: number;
      terminal_reason?: TerminalReason;
    }
  | {
      event: "turn_error";
      session_id: string;
      message: string;
      queued_turn_count?: number;
      error_kind?: TurnErrorKind;
      sdk_result_subtype?: string;
      assistant_error?: ApiRetryError;
      api_error_status?: number;
      terminal_reason?: TerminalReason;
    }
  | { event: "control_settled"; session_id: string }
  | { event: "slash_error"; session_id: string; message: string }
  | {
      event: "session_resume_failed";
      session_id: string;
      message: string;
    }
  | { event: "plugin_inventory"; session_id: string; plugins: SessionPlugin[] }
  | {
      event: "runtime_reload_completed";
      session_id: string;
      error_count: number;
      reconciliation_error?: string;
    }
  | {
      event: "runtime_reload_held";
      session_id: string;
      cache_impact: RuntimeReloadCacheImpact;
      error_count: number;
    }
  | { event: "runtime_reload_failed"; session_id: string; message: string }
  | {
      event: "skills_and_styles_reloaded";
      session_id: string;
      skills: ReloadOutcome;
      output_styles: ReloadOutcome;
    }
  | {
      event: "skills_and_styles_reload_expired";
      session_id: string;
      after_ms: number;
    }
  | {
      event: "session_replaced";
      resume_source_id?: string;
      session_id: string;
      cwd: string;
      current_model: CurrentModel;
      available_models: AvailableModel[];
      mode: ModeState | null;
      fast_mode_state: FastModeState;
      fast_mode_disabled_reason?: string;
      ultracode?: UltracodeSnapshot | null;
      history_updates?: SessionUpdate[];
      restored_input?: string;
    }
  | { event: "initialized"; result: InitializeResult }
  | { event: "session_title_result"; session_id: string; error?: string }
  | { event: "sessions_list_failed"; message: string }
  | { event: "sessions_listed"; sessions: SessionListEntry[] }
  | { event: "status_snapshot"; session_id: string; account: AccountInfo }
  | {
      event: "context_usage";
      session_id: string;
      percentage?: number;
      breakdown?: ContextBreakdown;
    }
  | {
      event: "usage_snapshot";
      session_id: string;
      snapshot?: StructuredUsageSnapshot;
      error?: string;
    }
  | {
      event: "subagents_listed";
      session_id: string;
      agent_ids: string[];
      error?: string;
    }
  | {
      event: "subagent_messages";
      session_id: string;
      agent_id: string;
      messages: SubagentMessage[];
      error?: string;
    }
  | {
      event: "subagent_stop_result";
      session_id: string;
      task_id: string;
      run_id?: string;
      error?: string;
    }
  | {
      event: "rewind_targets";
      session_id: string;
      targets: RewindTarget[];
      error?: string;
    }
  | {
      event: "session_history_export";
      session_id: string;
      updates: SessionUpdate[];
      last: boolean;
      omitted_updates: number;
      error?: string;
    }
  | {
      event: "rewind_result";
      session_id: string;
      restore_mode: RewindRestoreMode;
      status: RewindResultStatus;
      file_result?: RewindFilesResult;
      message?: string;
    }
  | {
      event: "mcp_snapshot";
      session_id: string;
      servers: McpServerStatus[];
      auth_capabilities: McpAuthCapabilities;
      source?: McpSnapshotSource;
      error?: string;
    };
