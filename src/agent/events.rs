// SPDX-License-Identifier: Apache-2.0

use crate::agent::error_handling::TurnErrorClass;
use crate::agent::model;
use crate::app::plugins::{PluginsCliActionSuccess, PluginsInventorySnapshot};
use crate::app::{ReleaseReason, UsageSnapshot, UsageSourceKind};
use crate::support::error::AppError;
use std::path::PathBuf;
use std::rc::Rc;

pub struct ConnectionFailure {
    pub message: String,
    pub startup_failure: Option<crate::agent::types::StartupFailure>,
    pub request_id: Option<String>,
}

impl From<String> for ConnectionFailure {
    fn from(message: String) -> Self {
        Self { message, startup_failure: None, request_id: None }
    }
}

impl From<&str> for ConnectionFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// One piece of the complete session history the bridge sends for `/export`.
pub struct HistoryChunk {
    /// The request the bridge answers; chunks of another request are ignored.
    pub request_id: Option<String>,
    pub updates: Vec<model::SessionUpdate>,
    pub last: bool,
    /// History entries left out of the whole export because the session is very large.
    pub omitted_updates: u64,
    /// Updates of this chunk the app could not map to something it can show.
    pub unmapped_updates: u64,
    pub error: Option<String>,
}

/// A resume is identified by its source, even when the destination is a fork.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionResume {
    pub session_id: String,
    pub operation_id: String,
}

/// The bridge identifies resumes by source, and new sessions and rewinds by request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionOrigin {
    Uncorrelated,
    Resume(SessionResume),
    Command(String),
}

/// Messages sent from the backend bridge path to the App/UI layer.
pub enum ClientEvent {
    /// A local preference write completed independently of the agent session.
    FooterSaved { request_id: String, revision: Option<String>, error: Option<String> },
    SettingsResultReceived {
        session_id: String,
        request_id: Option<String>,
        result: super::settings::SettingsResult,
    },
    /// Session update notification (streaming text, tool calls, etc.)
    SessionUpdate { session_id: String, update: model::SessionUpdate },
    /// One side question completed without entering the main conversation.
    BtwResult {
        session_id: String,
        btw_id: String,
        question: String,
        answer: String,
        metadata: crate::agent::wire::SideQuestionMetadata,
    },
    /// One side question failed and should remain briefly in status UI.
    BtwFailed { session_id: String, btw_id: String, question: String, error: String },
    /// Permission request that needs user input.
    PermissionRequest {
        session_id: String,
        request: model::RequestPermissionRequest,
        response_tx: tokio::sync::oneshot::Sender<model::RequestPermissionResponse>,
    },
    /// Question request from `AskUserQuestion` that needs structured user input.
    QuestionRequest {
        session_id: String,
        request: model::RequestQuestionRequest,
        response_tx: tokio::sync::oneshot::Sender<model::RequestQuestionResponse>,
    },
    /// Turn-level `request_user_dialog` (e.g. `refusal_fallback_prompt`) that
    /// needs a user decision. Not anchored to a tool call.
    UserDialogRequest {
        session_id: String,
        request: model::RequestUserDialogRequest,
        response_tx: tokio::sync::oneshot::Sender<model::RequestUserDialogResponse>,
    },
    /// The native runtime cancelled or expired a pending interaction.
    InteractionCancelled { session_id: String, interaction_id: String },
    /// MCP elicitation request that needs auth or other MCP input.
    McpElicitationRequest { session_id: String, request: crate::agent::types::ElicitationRequest },
    /// MCP elicitation completed in the SDK.
    McpElicitationSettled { session_id: String, request_id: String, session_closing: bool },
    /// Transport failed before the SDK could receive this request's response.
    McpElicitationResponseFailed { session_id: String, request_id: String },
    /// The app's elicitation response entered the outbound bridge FIFO.
    McpElicitationResponseQueued { session_id: String, request_id: String },
    /// MCP auth redirect returned directly by the SDK auth call.
    McpAuthRedirect { session_id: String, redirect: crate::agent::types::McpAuthRedirect },
    /// MCP operation failed and should be surfaced in the MCP config UI.
    McpOperationError {
        request_id: Option<String>,
        session_id: String,
        error: crate::agent::types::McpOperationError,
    },
    /// Dynamic MCP server replacement completed through the SDK.
    McpSetServersResult {
        request_id: String,
        session_id: String,
        result: crate::agent::types::McpSetServersResult,
    },
    /// The bridge accepted a UUID-stamped prompt into its local SDK input iterable.
    UserMessageQueued { session_id: String, message_uuid: String },
    QueuedSendStatus {
        session_id: String,
        message_uuid: String,
        request_id: Option<String>,
        status: crate::agent::types::QueuedSendStatus,
    },
    /// The SDK correlated command start, a main-thread reply, or a result with a prompt UUID.
    UserMessageStarted {
        session_id: String,
        message_uuid: String,
        source: crate::agent::types::UserMessageStartSource,
    },
    /// The bridge proved that a submitted prompt cannot enter the SDK input stream.
    UserMessageRejected { session_id: String, message_uuid: String, reason: String },
    /// Snapshot of UUID-stamped messages that will survive an interrupt.
    TurnInterruptReceipt {
        session_id: String,
        request_id: String,
        still_queued: Option<Vec<String>>,
        error: Option<String>,
        withdrawn: Option<String>,
    },
    /// Claude CLI removed an MCP server from a persisted config scope.
    McpConfigRemoveSucceeded {
        request_id: uuid::Uuid,
        cwd_raw: String,
        server_name: String,
        scope: String,
        claude_path: PathBuf,
    },
    /// Claude CLI failed to remove an MCP server from persisted config.
    McpConfigRemoveFailed {
        request_id: uuid::Uuid,
        cwd_raw: String,
        server_name: String,
        scope: String,
        message: String,
    },
    /// A prompt turn completed successfully.
    TurnComplete {
        session_id: String,
        queued_turn_count: Option<usize>,
        terminal_reason: Option<crate::agent::types::TerminalReason>,
    },
    /// A prompt turn failed with an error.
    TurnError {
        session_id: String,
        message: String,
        queued_turn_count: Option<usize>,
        api_error_status: Option<u16>,
        terminal_reason: Option<crate::agent::types::TerminalReason>,
    },
    /// A prompt turn failed with bridge-provided classification metadata.
    TurnErrorClassified {
        session_id: String,
        message: String,
        class: TurnErrorClass,
        queued_turn_count: Option<usize>,
        api_error_status: Option<u16>,
        terminal_reason: Option<crate::agent::types::TerminalReason>,
    },
    /// Background connection completed successfully.
    Connected {
        origin: SessionOrigin,
        session_id: model::SessionId,
        cwd: String,
        current_model: model::CurrentModel,
        available_models: Vec<model::AvailableModel>,
        mode: Option<crate::app::ModeState>,
        fast_mode_state: model::FastModeState,
        fast_mode_disabled_reason: Option<String>,
        ultracode: Option<model::UltracodeState>,
        history_updates: Vec<model::SessionUpdate>,
    },
    /// Background connection failed.
    ConnectionFailed(ConnectionFailure),
    /// Authentication is required before a session can be created.
    AuthRequired { method_name: String, method_description: String },
    /// The matching session control finished. Observations own the applied value.
    ControlSettled { session_id: String, request_id: String },
    /// Slash-command execution failed with a user-facing error.
    SlashCommandError { request_id: Option<String>, session_id: Option<String>, message: String },
    /// A request-correlated resume operation failed before replacing the active session.
    SessionResumeFailed { session_id: String, operation_id: String, message: String },
    /// Terminal ownership was handed to a child process.
    TerminalReleasedToChild {
        reason: ReleaseReason,
        ready_tx: tokio::sync::oneshot::Sender<()>,
        cancel_tx: tokio::sync::oneshot::Sender<()>,
    },
    /// Terminal ownership returned from a child process.
    TerminalReturnedFromChild { reason: ReleaseReason },
    /// Confirmed local-folder attachments from the SDK's current inventory.
    PluginInventory { session_id: String, plugins: Vec<crate::agent::types::SessionPlugin> },
    /// Native application completed; component errors and host reconciliation are separate.
    RuntimeReloadCompleted {
        session_id: String,
        request_id: Option<String>,
        error_count: u32,
        reconciliation_error: Option<String>,
    },
    /// A safe plugin reload was held because it would invalidate the prompt cache.
    RuntimeReloadHeld {
        session_id: String,
        cache_impact: crate::agent::types::RuntimeReloadCacheImpact,
        request_id: Option<String>,
        error_count: u32,
    },
    /// Session runtime plugin reload failed after dispatch.
    RuntimeReloadFailed { session_id: String, request_id: Option<String>, message: String },
    /// How the skills and the output styles halves of a `/reload` each ended.
    SkillsAndStylesReloaded {
        request_id: Option<String>,
        session_id: String,
        skills: crate::agent::types::ReloadOutcome,
        output_styles: crate::agent::types::ReloadOutcome,
    },
    /// A `/reload` waited too long behind earlier requests for its session and was skipped.
    SkillsAndStylesReloadExpired { request_id: Option<String>, session_id: String, after_ms: u64 },
    /// Custom slash command replaced the active session.
    SessionReplaced {
        origin: SessionOrigin,
        session_id: model::SessionId,
        cwd: String,
        current_model: model::CurrentModel,
        available_models: Vec<model::AvailableModel>,
        mode: Option<crate::app::ModeState>,
        fast_mode_state: model::FastModeState,
        fast_mode_disabled_reason: Option<String>,
        ultracode: Option<model::UltracodeState>,
        history_updates: Vec<model::SessionUpdate>,
        restored_input: Option<String>,
    },
    /// The latest refresh either replaces the recent inventory or leaves it intact.
    SessionListing(Result<Vec<crate::agent::types::SessionListEntry>, String>),
    /// Background app update check completed with current release metadata.
    UpdateCheckCompleted { result: crate::app::settings::UpdateCheckResult },
    /// Startup Claude Code status check detected degraded/outage conditions.
    ServiceStatus { severity: ServiceStatusSeverity, message: String },
    /// /login completed via `claude auth login` -- credentials stored, ready to start a session.
    AuthCompleted { request_id: String, conn: Rc<crate::agent::client::AgentConnection> },
    /// /logout completed via `claude auth logout`.
    LogoutCompleted { request_id: String },
    /// Status snapshot received from bridge (account info).
    StatusSnapshotReceived { session_id: String, account: model::AccountInfo },
    /// Completion of one Status rename or persisted title generation.
    SessionTitleResult { session_id: String, request_id: String, error: Option<String> },
    /// Session context window usage received from bridge.
    ContextUsageReceived {
        request_id: String,
        session_id: String,
        percentage: Option<u8>,
        breakdown: Option<crate::agent::types::ContextBreakdown>,
    },
    StructuredUsageReceived {
        request_id: String,
        session_id: String,
        snapshot: Option<crate::agent::types::StructuredUsageSnapshot>,
        error: Option<String>,
    },
    /// Subagent ids with a saved transcript in the active session.
    SubagentsListed { session_id: String, agent_ids: Vec<String>, error: Option<String> },
    /// Saved transcript of one subagent in the active session.
    SubagentMessagesReceived {
        session_id: String,
        agent_id: String,
        /// The read request this answers.
        request_id: Option<String>,
        messages: Vec<crate::agent::types::SubagentMessage>,
        error: Option<String>,
    },
    /// Acknowledgement or rejection of a subagent stop request; not its outcome.
    SubagentStopResult {
        session_id: String,
        task_id: String,
        run_id: Option<String>,
        request_id: Option<String>,
        error: Option<String>,
    },
    /// Rewind target candidates loaded from persisted SDK session history.
    RewindTargetsReceived {
        request_id: String,
        session_id: String,
        targets: Vec<model::RewindTarget>,
        error: Option<String>,
    },
    /// One chunk of the complete session history requested by /export.
    SessionHistoryChunk { session_id: String, chunk: HistoryChunk },
    /// Result of a rewind operation that touched files.
    RewindResultReceived { request_id: Option<String>, result: model::RewindResult },
    /// MCP server snapshot received from bridge.
    McpSnapshotReceived {
        request_id: Option<String>,
        session_id: String,
        servers: Vec<model::McpServerStatus>,
        auth_capabilities: model::McpAuthCapabilities,
        source: Option<crate::agent::types::McpSnapshotSource>,
        error: Option<String>,
    },
    /// Usage refresh completed successfully.
    UsageSnapshotReceived { request_id: String, snapshot: UsageSnapshot },
    /// Usage refresh failed.
    UsageRefreshFailed { request_id: String, message: String, source: UsageSourceKind },
    /// Claude CLI plugin inventory refresh completed.
    PluginsInventoryUpdated {
        request_id: uuid::Uuid,
        cwd_raw: String,
        snapshot: PluginsInventorySnapshot,
        claude_path: PathBuf,
    },
    /// Claude CLI plugin inventory refresh failed.
    PluginsInventoryRefreshFailed { request_id: uuid::Uuid, cwd_raw: String, message: String },
    /// Plugin CLI action completed and returned a refreshed inventory snapshot.
    PluginsCliActionSucceeded {
        request_id: uuid::Uuid,
        cwd_raw: String,
        result: PluginsCliActionSuccess,
    },
    /// Plugin CLI action failed.
    PluginsCliActionFailed { request_id: uuid::Uuid, cwd_raw: String, message: String },
    /// Fatal app error that should terminate and map to an exit code.
    FatalError(AppError),
}

impl ClientEvent {
    /// Return the session authority attached to active-session state mutations.
    ///
    /// Connection events are deliberately excluded because they establish or
    /// replace the active authority rather than operate under it.
    #[must_use]
    pub(crate) fn scoped_session_id(&self) -> Option<&str> {
        match self {
            Self::SessionUpdate { session_id, .. }
            | Self::BtwResult { session_id, .. }
            | Self::BtwFailed { session_id, .. }
            | Self::PermissionRequest { session_id, .. }
            | Self::QuestionRequest { session_id, .. }
            | Self::UserDialogRequest { session_id, .. }
            | Self::InteractionCancelled { session_id, .. }
            | Self::McpElicitationRequest { session_id, .. }
            | Self::McpElicitationSettled { session_id, .. }
            | Self::McpElicitationResponseFailed { session_id, .. }
            | Self::McpElicitationResponseQueued { session_id, .. }
            | Self::McpAuthRedirect { session_id, .. }
            | Self::McpOperationError { session_id, .. }
            | Self::McpSetServersResult { session_id, .. }
            | Self::QueuedSendStatus { session_id, .. }
            | Self::UserMessageQueued { session_id, .. }
            | Self::UserMessageStarted { session_id, .. }
            | Self::UserMessageRejected { session_id, .. }
            | Self::TurnInterruptReceipt { session_id, .. }
            | Self::TurnComplete { session_id, .. }
            | Self::TurnError { session_id, .. }
            | Self::TurnErrorClassified { session_id, .. }
            | Self::PluginInventory { session_id, .. }
            | Self::RuntimeReloadCompleted { session_id, .. }
            | Self::RuntimeReloadHeld { session_id, .. }
            | Self::RuntimeReloadFailed { session_id, .. }
            | Self::SkillsAndStylesReloaded { session_id, .. }
            | Self::SkillsAndStylesReloadExpired { session_id, .. }
            | Self::SettingsResultReceived { session_id, .. }
            | Self::ControlSettled { session_id, .. }
            | Self::SessionTitleResult { session_id, .. }
            | Self::StatusSnapshotReceived { session_id, .. }
            | Self::ContextUsageReceived { session_id, .. }
            | Self::StructuredUsageReceived { session_id, .. }
            | Self::SubagentsListed { session_id, .. }
            | Self::SubagentMessagesReceived { session_id, .. }
            | Self::SubagentStopResult { session_id, .. }
            | Self::SessionHistoryChunk { session_id, .. }
            | Self::McpSnapshotReceived { session_id, .. } => Some(session_id),
            Self::SlashCommandError { session_id, .. } => session_id.as_deref(),
            Self::RewindResultReceived { result, .. } => Some(result.session_id.as_str()),
            Self::FooterSaved { .. }
            | Self::Connected { .. }
            | Self::ConnectionFailed(_)
            | Self::AuthRequired { .. }
            | Self::SessionResumeFailed { .. }
            | Self::McpConfigRemoveSucceeded { .. }
            | Self::McpConfigRemoveFailed { .. }
            | Self::TerminalReleasedToChild { .. }
            | Self::TerminalReturnedFromChild { .. }
            | Self::SessionReplaced { .. }
            | Self::SessionListing(_)
            | Self::RewindTargetsReceived { .. }
            | Self::UpdateCheckCompleted { .. }
            | Self::ServiceStatus { .. }
            | Self::AuthCompleted { .. }
            | Self::LogoutCompleted { .. }
            | Self::UsageSnapshotReceived { .. }
            | Self::UsageRefreshFailed { .. }
            | Self::PluginsInventoryUpdated { .. }
            | Self::PluginsInventoryRefreshFailed { .. }
            | Self::PluginsCliActionSucceeded { .. }
            | Self::PluginsCliActionFailed { .. }
            | Self::FatalError(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatusSeverity {
    Warning,
    Error,
}
