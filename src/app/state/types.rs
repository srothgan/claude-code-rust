// SPDX-License-Identifier: Apache-2.0

use crate::agent::model;
use serde::{Deserialize, Serialize};
use std::time::Instant;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeState {
    pub current_mode_id: String,
    pub current_mode_name: String,
    pub available_modes: Vec<ModeInfo>,
}

/// Login hint displayed when authentication is required during connection.
/// Rendered as a banner above the input field.
pub struct LoginHint {
    pub method_name: String,
    pub method_description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdatePromptAction {
    #[default]
    Install,
    InstallScript,
    InstallNpm,
    SkipNow,
    SkipVersion,
    ReleaseNotes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePromptState {
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
    pub install_method: crate::env::install_method::InstallMethod,
    pub selected: UpdatePromptAction,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostExitAction {
    InstallUpdate { latest_version: String, method: crate::env::install_method::InstallMethod },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentSessionInfo {
    pub session_id: String,
    pub summary: String,
    pub last_modified_ms: u64,
    pub file_size_bytes: u64,
    pub cwd: Option<String>,
    pub git_branch: Option<String>,
    pub custom_title: Option<String>,
    pub first_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionPickerState {
    pub listing_error: Option<String>,
    pub selection_error: Option<String>,
    /// Search text for session titles, IDs, and branch names.
    pub query: String,
    /// Index of the currently highlighted session in the filtered results.
    pub selected: usize,
    /// Scroll offset for when the list exceeds the visible area.
    pub scroll_offset: usize,
    /// Highlighted turn in `app.sdk_inventory.rewind.targets()`.
    pub turn_selected: usize,
    /// Scroll offset for the turn list.
    pub turn_scroll_offset: usize,
    /// Whether the selected message is open for full-text reading.
    pub turn_reading: bool,
    /// Wrapped line offset within the message reader.
    pub turn_read_scroll: usize,
}

impl SessionPickerState {
    pub(crate) fn reset_turn_navigation(&mut self) {
        self.turn_selected = 0;
        self.turn_scroll_offset = 0;
        self.turn_reading = false;
        self.turn_read_scroll = 0;
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
#[allow(clippy::struct_field_names)]
pub struct MessageUsage {
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageSourceKind {
    Sdk,
    Oauth,
    Cli,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionUsageSummary {
    pub total_cost_usd: Option<f64>,
    pub total_api_duration_ms: Option<f64>,
    pub total_duration_ms: Option<f64>,
    pub total_lines_added: Option<f64>,
    pub total_lines_removed: Option<f64>,
    pub model_count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageActivityWindow {
    pub request_count: u64,
    pub session_count: u64,
    pub recommendations: Option<Vec<crate::agent::types::StructuredUsageRecommendation>>,
    pub behaviors: Vec<UsageBehaviorAttribution>,
    pub agents: Vec<UsageNamedAttribution>,
    pub skills: Vec<UsageNamedAttribution>,
    pub plugins: Vec<UsageNamedAttribution>,
    pub mcp_servers: Vec<UsageNamedAttribution>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageBehaviorAttribution {
    pub key: String,
    pub pct: f64,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageNamedAttribution {
    pub name: String,
    pub pct: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageActivitySummary {
    pub day: Option<UsageActivityWindow>,
    pub week: Option<UsageActivityWindow>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageWindow {
    pub label: String,
    pub utilization: f64,
    /// Display only. A limited account can still report less than 100 here.
    pub utilization_precise: Option<f64>,
    pub resets_at: Option<std::time::SystemTime>,
    pub reset_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExtraUsage {
    pub monthly_limit: Option<f64>,
    pub used_credits: Option<f64>,
    pub utilization: Option<f64>,
    pub currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageSnapshot {
    pub source: UsageSourceKind,
    pub fetched_at: std::time::SystemTime,
    pub subscription_type: Option<String>,
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
    pub seven_day_oauth_apps: Option<UsageWindow>,
    pub seven_day_opus: Option<UsageWindow>,
    pub seven_day_sonnet: Option<UsageWindow>,
    pub model_scoped: Vec<UsageWindow>,
    pub extra_usage: Option<ExtraUsage>,
    pub session: Option<SessionUsageSummary>,
    pub activity: Option<UsageActivitySummary>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum UsageRequest {
    Sdk(String),
    Host(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageState {
    pub snapshot: Option<UsageSnapshot>,
    pub(crate) pending: Option<UsageRequest>,
    pub last_error: Option<String>,
    pub last_attempted_source: Option<UsageSourceKind>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ContextRequest {
    pub id: String,
    pub refresh_again: bool,
}

#[allow(clippy::struct_field_names)]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionUsageState {
    pub context_usage_percent: Option<u8>,
    pub context_breakdown: Option<crate::agent::types::ContextBreakdown>,
    pub(crate) pending: Option<ContextRequest>,
    pub context_usage_last_requested_at: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct McpState {
    pub servers: Vec<model::McpServerStatus>,
    pub auth_capabilities: model::McpAuthCapabilities,
    snapshot: Option<String>,
    persisted_removals: std::collections::BTreeSet<uuid::Uuid>,
    dynamic_removal: Option<DynamicRemoval>,
    pub last_error: Option<String>,
    pub claude_path: Option<std::path::PathBuf>,
    pub removed_config_servers:
        std::collections::BTreeMap<RemovedMcpServerKey, RemovedMcpServerGuard>,
    pub elicitations: crate::app::config::ElicitationQueue,
}

#[derive(Debug, Clone, PartialEq)]
struct DynamicRemoval {
    request_id: String,
    // A definite removal is published immediately. Its following snapshot
    // still belongs to this request and reconciles the removal guard.
    pending_server: Option<String>,
}

impl McpState {
    pub(crate) fn loading(&self) -> bool {
        self.snapshot.is_some()
            || !self.persisted_removals.is_empty()
            || self.dynamic_removal.is_some()
    }

    pub(crate) fn request_snapshot(&mut self, id: String) {
        self.snapshot = Some(id);
    }

    pub(crate) fn finish_snapshot(&mut self, id: &str) -> bool {
        self.snapshot.take_if(|pending| pending == id).is_some()
    }

    /// Only a reload admitted after the CLI write can confirm that change.
    pub(crate) fn observe_reload_request(&mut self) {
        for guard in self.removed_config_servers.values_mut() {
            if *guard == RemovedMcpServerGuard::AwaitingReload {
                *guard = RemovedMcpServerGuard::ConfirmWith(
                    crate::agent::types::McpSnapshotSource::ReloadPlugins,
                );
            }
        }
    }

    pub(crate) fn begin_persisted_removal(&mut self) -> uuid::Uuid {
        let id = uuid::Uuid::new_v4();
        self.persisted_removals.insert(id);
        id
    }

    pub(crate) fn finish_persisted_removal(&mut self, id: uuid::Uuid) -> bool {
        self.persisted_removals.remove(&id)
    }

    pub(crate) fn begin_dynamic_removal(&mut self, request_id: String, server: String) {
        self.dynamic_removal = Some(DynamicRemoval { request_id, pending_server: Some(server) });
    }

    pub(crate) fn dynamic_request(&self) -> Option<&str> {
        self.dynamic_removal.as_ref().map(|op| op.request_id.as_str())
    }

    pub(crate) fn pending_dynamic_server(&self) -> Option<&str> {
        self.dynamic_removal.as_ref()?.pending_server.as_deref()
    }

    pub(crate) fn report_dynamic_removal(&mut self) {
        if let Some(op) = &mut self.dynamic_removal {
            op.pending_server = None;
        }
    }

    pub(crate) fn finish_dynamic_removal(&mut self) -> Option<String> {
        self.dynamic_removal.take()?.pending_server
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RemovedMcpServerKey {
    pub scope: String,
    pub server_name: String,
}

impl RemovedMcpServerKey {
    #[must_use]
    pub fn new(scope: String, server_name: String) -> Self {
        Self { scope, server_name }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovedMcpServerGuard {
    AwaitingReload,
    ConfirmWith(crate::agent::types::McpSnapshotSource),
}

pub const DEFAULT_HISTORY_RETENTION_MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryRetentionPolicy {
    pub max_bytes: usize,
}

impl Default for HistoryRetentionPolicy {
    fn default() -> Self {
        Self { max_bytes: DEFAULT_HISTORY_RETENTION_MAX_BYTES }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HistoryRetentionStats {
    pub total_before_bytes: usize,
    pub total_after_bytes: usize,
    pub dropped_messages: usize,
    pub dropped_bytes: usize,
    pub total_dropped_messages: usize,
    pub total_dropped_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppStatus {
    /// Waiting for bridge adapter connection. Draft editing remains available,
    /// but submission is disabled until a session is established.
    Connecting,
    /// A slash command is in flight (input disabled; its status shows only when labeled).
    CommandPending,
    Ready,
    Thinking,
    Running,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposerBlockReason {
    CommandPending,
    Error,
    Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposerAccess {
    Active,
    DraftOnly,
    Blocked(ComposerBlockReason),
}

impl ComposerAccess {
    #[must_use]
    pub const fn can_edit(self) -> bool {
        matches!(self, Self::Active | Self::DraftOnly)
    }

    #[must_use]
    pub const fn can_submit(self) -> bool {
        matches!(self, Self::Active)
    }

    #[must_use]
    pub const fn blocked_reason(self) -> Option<ComposerBlockReason> {
        match self {
            Self::Blocked(reason) => Some(reason),
            Self::Active | Self::DraftOnly => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShutdownState {
    #[default]
    Running,
    Requested,
    Forced,
}

impl ShutdownState {
    #[must_use]
    pub const fn is_requested(self) -> bool {
        !matches!(self, Self::Running)
    }

    #[must_use]
    pub const fn is_forced(self) -> bool {
        matches!(self, Self::Forced)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCallScope {
    MainAgent,
    SubagentRoot,
    SubagentChild { parent_tool_use_id: String },
}

impl ToolCallScope {
    pub(crate) fn for_tool(tool_name: &str, parent: Option<&str>) -> Self {
        if let Some(parent) = parent {
            Self::SubagentChild { parent_tool_use_id: parent.to_owned() }
        } else if crate::agent::model::is_agent_tool_name(tool_name) {
            Self::SubagentRoot
        } else {
            Self::MainAgent
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionPoint {
    pub row: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteSessionState {
    pub id: u64,
    pub start: SelectionPoint,
    pub placeholder_index: Option<usize>,
}
