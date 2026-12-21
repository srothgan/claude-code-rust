// SPDX-License-Identifier: Apache-2.0

use super::prelude::*;
use crate::agent::events::SessionResume;

#[allow(clippy::struct_excessive_bools)]
pub struct App {
    pub surface_mode: SurfaceMode,
    pub(crate) copy_picker: Option<crate::app::copy::CopyPicker>,
    pub(crate) diff_view: Option<Box<crate::app::diff_view::DiffView>>,
    /// `/agents` view state; subagent status itself stays in `sdk_inventory.tasks`.
    /// Boxed so `App` stays within the future-size bound of the async tests that own it.
    pub(crate) agents: Box<crate::app::agents::AgentsView>,
    pub(crate) terminal_lifecycle: TerminalLifecycleState,
    pub(crate) terminal_child_cancel: Option<tokio::sync::oneshot::Sender<()>>,
    pub(crate) surface_dirty: SurfaceDirtyState,
    pub(crate) config: ConfigState,
    pub(crate) global_settings: crate::app::AppSettings,
    pub(crate) global_settings_path: Option<PathBuf>,
    pub(crate) trust: TrustState,
    pub(crate) settings_home_override: Option<PathBuf>,
    pub transcript: Transcript,
    pub session_runtime: SessionRuntimeState,
    pub sdk_inventory: SdkInventoryState,
    pub input: InputState,
    pub(crate) availability: Availability,
    pub(crate) pending_command: Option<PendingCommand>,
    /// Whether the synthetic session overview is eligible for chat transcript output.
    pub(crate) show_session_overview: bool,
    pub(crate) shutdown: ShutdownState,
    /// Optional fatal app error that should be surfaced at CLI boundary.
    pub exit_error: Option<crate::support::error::AppError>,
    pub(crate) cwd: String,
    pub cwd_raw: String,
    /// State scoped to the currently active turn (command spinner, cancel
    /// bookkeeping, turn-local notices).
    pub turn: TurnState,
    pub(crate) event_tx: mpsc::Sender<ClientEvent>,
    pub(crate) event_rx: mpsc::Receiver<ClientEvent>,
    pub(crate) file_index_event_tx: file_index::FileIndexEventSender,
    pub(crate) file_index_event_rx: std_mpsc::Receiver<file_index::FileIndexEvent>,
    pub spinner_frame: usize,
    pub(crate) spinner_last_advance_at: Option<Instant>,
    /// Session-scoped tool interaction IDs, ordered by arrival; the first receives input.
    /// Background controls survive foreground turn exits and clear on session reset.
    pub pending_interaction_ids: Vec<String>,
    /// Focus manager for directional/navigation key ownership.
    pub(crate) focus: FocusManager,
    /// Resolved keyboard bindings used by chat-surface dispatch.
    pub(crate) keymap: ResolvedKeymap,
    /// Plugin inventory and UI state for the Config > Plugins view.
    pub(crate) plugins: PluginsState,
    /// Recently persisted session IDs discovered at startup.
    pub(crate) recent_sessions: Vec<RecentSessionInfo>,
    /// Selection state for the startup session picker screen.
    pub(crate) session_picker: SessionPickerState,
    /// Terminal size, scroll viewport and resize replay state of the inline chat.
    pub(crate) chat_render: ChatRenderState,
    /// Layout of recently drawn code blocks, reused while a streaming fence grows.
    pub(crate) code_rows_cache: crate::ui::CodeRowsCache,
    /// Markdown handoff checks between text blocks, reused until a block's source changes.
    pub(crate) assistant_handoff_memo: crate::ui::AssistantHandoffMemo,
    /// Active `@` file mention autocomplete state.
    pub(crate) mention: Option<mention::MentionState>,
    /// Visual-only literal `@` mentions committed by the user.
    pub(crate) committed_mentions: Vec<mention::CommittedMentionSpan>,
    /// App-owned file index backing `@` file mention autocomplete.
    pub(crate) file_index: file_index::FileIndexState,
    /// Slash completion visibility and explicit dismissal for this draft.
    pub slash: slash::SlashAutocomplete,
    /// Active subagent autocomplete state (`&name`).
    pub(crate) subagent: Option<subagent::SubagentState>,
    /// Deferred plain-Enter submit. Stores the exact input state from before the
    /// Enter key so submission can restore and use the original draft text.
    ///
    /// If another editing-like event or a paste payload arrives in the same
    /// drain cycle, this is cleared and no submit occurs.
    pub pending_submit: Option<InputSnapshot>,
    /// Paste ingestion state: burst detection, queued chunks, session tracking.
    pub paste: PasteState,
    /// Locally killed content, including the payload owned by each atom.
    pub(crate) input_yank: Vec<crate::app::input::InputYankPart>,
    /// Trigger key event and pixel source for Ctrl+V image paste.
    pub(crate) clipboard_paste: crate::app::platform::clipboard_image::ClipboardImagePaste,
    /// Session-scoped projection of user messages accepted locally while an agent turn is active.
    pub pending_user_messages: PendingUserMessages,
    /// Session-run side-question status, independent from queued main prompts.
    pub(crate) btw: BtwRequests,
    /// Git repo context used by footer/status rendering and live branch tracking.
    pub(crate) git_context: GitContextState,
    /// Update prompt state for the startup fullscreen surface.
    pub(crate) update_prompt: Option<UpdatePromptState>,
    /// Failed automatic install awaiting its one startup notice.
    pub(crate) update_install_failure: Option<String>,
    /// Work to run after the TUI has restored the user's terminal.
    pub post_exit_action: Option<super::PostExitAction>,
    /// Config > Usage snapshot and refresh lifecycle.
    pub(crate) usage: UsageState,
    /// Config > MCP live server snapshot and refresh lifecycle.
    pub(crate) mcp: McpState,

    /// Central notification manager (bell + desktop toast when unfocused).
    pub(crate) notifications: notify::NotificationManager,
    /// Byte budget for source conversation history retained in memory.
    pub(crate) history_retention: HistoryRetentionPolicy,
    /// Last history-retention enforcement statistics.
    pub(crate) history_retention_stats: HistoryRetentionStats,
    /// Cross-cutting cache metrics accumulator (enforcement counts, watermarks, rate limits).
    pub(crate) cache_metrics: CacheMetrics,
    /// Bootstrap sequencing state resolved from CLI flags at launch.
    pub(crate) startup: StartupState,
    /// Owned bridge-process task and its explicit shutdown signal.
    pub(crate) bridge_task: Option<crate::app::connect::BridgeTask>,
    /// The bridge `main` started at launch, until the connection task takes it.
    pub(crate) prestarted_bridge: Option<Box<crate::app::connect::PrestartedBridge>>,
}

impl App {
    #[must_use]
    pub fn status(&self) -> AppStatus {
        match self.availability {
            Availability::Error => AppStatus::Error,
            Availability::Connecting => AppStatus::Connecting,
            Availability::Ready if self.pending_command.is_some() => AppStatus::CommandPending,
            Availability::Ready => self.turn.execution_status(),
        }
    }

    #[must_use]
    pub(crate) fn composer_access(&self) -> ComposerAccess {
        if self.shutdown_requested() {
            return ComposerAccess::Blocked(ComposerBlockReason::Shutdown);
        }
        match self.status() {
            AppStatus::Connecting => ComposerAccess::DraftOnly,
            AppStatus::CommandPending => {
                ComposerAccess::Blocked(ComposerBlockReason::CommandPending)
            }
            AppStatus::Error => ComposerAccess::Blocked(ComposerBlockReason::Error),
            AppStatus::Ready | AppStatus::Thinking | AppStatus::Running => ComposerAccess::Active,
        }
    }

    /// Label of the in-flight command shown to the user. Silent commands (no label) keep
    /// the internal `CommandPending` state without displaying it.
    #[must_use]
    pub(crate) fn displayed_pending_command_label(&self) -> Option<&str> {
        if self.status() == AppStatus::CommandPending {
            self.pending_command.as_ref().and_then(PendingCommand::label)
        } else {
            None
        }
    }

    /// Status as presented to the user; a silent pending command presents as `Ready`.
    #[must_use]
    pub(crate) fn displayed_status(&self) -> AppStatus {
        match self.status() {
            AppStatus::CommandPending if self.displayed_pending_command_label().is_none() => {
                AppStatus::Ready
            }
            status => status,
        }
    }

    pub(crate) fn request_shutdown(&mut self) {
        if let Some(cancel_tx) = self.terminal_child_cancel.take() {
            let _ = cancel_tx.send(());
        }
        if matches!(self.shutdown, ShutdownState::Running) {
            self.shutdown = ShutdownState::Requested;
        }
    }

    pub(crate) fn force_shutdown(&mut self) {
        self.request_shutdown();
        self.shutdown = ShutdownState::Forced;
    }

    #[must_use]
    pub fn shutdown_requested(&self) -> bool {
        self.shutdown.is_requested()
    }

    #[must_use]
    pub(crate) fn shutdown_forced(&self) -> bool {
        self.shutdown.is_forced()
    }

    pub(crate) fn set_pending_session_resume(
        &mut self,
        session_id: String,
        operation_id: String,
        fork: bool,
    ) {
        let label = if fork {
            "Forking before selected message...".to_owned()
        } else {
            format!("Resuming session {session_id}...")
        };
        self.pending_command = Some(PendingCommand::Resume {
            operation: SessionResume { session_id, operation_id },
            label,
        });
    }

    pub(crate) fn accepts_session_origin(
        &self,
        origin: &crate::agent::events::SessionOrigin,
    ) -> bool {
        use crate::agent::events::SessionOrigin;
        match &self.pending_command {
            Some(PendingCommand::Resume { operation, .. }) => {
                matches!(origin, SessionOrigin::Resume(reply) if operation == reply)
            }
            Some(
                PendingCommand::NewSession { request_id, .. }
                | PendingCommand::Rewind { request_id, .. },
            ) => matches!(origin, SessionOrigin::Command(id) if request_id == id),
            _ => matches!(origin, SessionOrigin::Uncorrelated),
        }
    }

    pub(crate) fn pending_session_resume(&self) -> Option<&SessionResume> {
        match &self.pending_command {
            Some(PendingCommand::Resume { operation, .. }) => Some(operation),
            _ => None,
        }
    }

    pub(crate) fn pending_session_resume_id(&self) -> Option<&str> {
        self.pending_session_resume().map(|pending| pending.session_id.as_str())
    }

    pub(crate) fn pending_resume_operation_id(&self) -> Option<&str> {
        self.pending_session_resume().map(|pending| pending.operation_id.as_str())
    }

    #[must_use]
    pub fn effort_locked(&self) -> bool {
        self.session_runtime.config_options.get("effortLocked").and_then(serde_json::Value::as_bool)
            == Some(true)
    }

    #[must_use]
    pub fn session_effort(&self) -> Option<model::EffortLevel> {
        self.session_runtime
            .config_options
            .get("effortLevel")
            .and_then(serde_json::Value::as_str)
            .and_then(model::EffortLevel::from_stored)
    }

    #[must_use]
    pub fn is_project_trusted(&self) -> bool {
        self.trust.is_trusted()
    }

    pub(crate) fn collect_live_link_ids(&self, live: &mut crate::ui::hyperlink::LiveLinkIds) {
        self.transcript.collect_live_link_ids(live);
        if let Some(wrapped) = self.agents.transcript.as_ref().and_then(|t| t.wrapped.as_ref()) {
            live.mark_lines(&wrapped.rows);
        }
    }

    /// Enforce history retention and record metrics.
    ///
    /// Wrapper around [`Self::enforce_history_retention`] that feeds the returned stats
    /// into `CacheMetrics` and emits rate-limited structured tracing. Call this
    /// instead of `enforce_history_retention()` at all non-test call sites.
    pub fn enforce_history_retention_tracked(&mut self) {
        let stats = self.enforce_history_retention();
        let should_log =
            self.cache_metrics.record_history_enforcement(&stats, self.history_retention);
        if should_log {
            let snap = cache_metrics::build_snapshot(
                &self.history_retention_stats,
                self.history_retention,
                &self.cache_metrics,
                stats.dropped_messages,
            );
            cache_metrics::emit_history_metrics(&snap);
        }
    }

    /// Build a minimal `App` for unit/integration tests.
    /// All fields get sensible defaults; the `mpsc` channel is wired up internally.
    #[doc(hidden)]
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn test_default() -> Self {
        let (tx, rx) = mpsc::channel(crate::app::connect::CLIENT_EVENT_QUEUE_CAPACITY);
        let (file_index_tx, file_index_rx) = file_index::event_channel();
        Self {
            surface_mode: SurfaceMode::Chat,
            terminal_lifecycle: TerminalLifecycleState::Running(SurfaceMode::Chat),
            surface_dirty: SurfaceDirtyState::initial_chat(),
            config: ConfigState::default(),
            global_settings: crate::app::AppSettings::default(),
            global_settings_path: None,
            trust: TrustState::default(),
            settings_home_override: None,
            transcript: Transcript::default(),
            session_runtime: SessionRuntimeState::test_default(),
            sdk_inventory: SdkInventoryState::default(),
            input: InputState::new(),
            availability: Availability::Ready,
            pending_command: None,
            show_session_overview: true,
            turn: TurnState::default(),
            shutdown: ShutdownState::Running,
            terminal_child_cancel: None,
            exit_error: None,
            cwd: "/test".into(),
            cwd_raw: "/test".into(),
            event_tx: tx,
            event_rx: rx,
            file_index_event_tx: file_index_tx,
            file_index_event_rx: file_index_rx,
            spinner_frame: 0,
            spinner_last_advance_at: None,
            pending_interaction_ids: Vec::new(),
            focus: FocusManager::default(),
            keymap: ResolvedKeymap::defaults(),
            plugins: PluginsState::default(),
            recent_sessions: Vec::new(),
            session_picker: SessionPickerState::default(),
            chat_render: ChatRenderState::default(),
            code_rows_cache: crate::ui::CodeRowsCache::default(),
            assistant_handoff_memo: crate::ui::AssistantHandoffMemo::default(),
            copy_picker: None,
            diff_view: None,
            agents: Box::default(),
            mention: None,
            committed_mentions: Vec::new(),
            file_index: file_index::FileIndexState::default(),
            slash: slash::SlashAutocomplete::default(),
            subagent: None,
            pending_submit: None,
            paste: PasteState::default(),
            input_yank: Vec::new(),
            // Tests never reach the system clipboard unless they install a reader.
            clipboard_paste: crate::app::platform::clipboard_image::ClipboardImagePaste {
                read: || crate::app::platform::clipboard_image::ClipboardRead::NoImage,
                ..crate::app::platform::clipboard_image::ClipboardImagePaste::system()
            },
            pending_user_messages: PendingUserMessages::default(),
            btw: BtwRequests::default(),
            git_context: GitContextState::default(),
            update_prompt: None,
            update_install_failure: None,
            post_exit_action: None,
            usage: UsageState::default(),
            mcp: McpState::default(),
            notifications: notify::NotificationManager::new(),
            history_retention: HistoryRetentionPolicy::default(),
            history_retention_stats: HistoryRetentionStats::default(),
            cache_metrics: CacheMetrics::default(),
            startup: StartupState::default(),
            bridge_task: None,
            prestarted_bridge: None,
        }
    }

    #[cfg(test)]
    pub fn test_request_startup_session_picker(&mut self) {
        self.startup = StartupState::new(None, crate::StartupLaunch::SessionPicker);
    }
}
