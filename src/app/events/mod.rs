// SPDX-License-Identifier: Apache-2.0

mod api_retry;
mod client;
mod compaction;
mod notices;
mod notifications;
mod rate_limit;
mod retraction;
mod session;
mod session_reset;
mod streaming;
mod tool_calls;
mod tool_updates;
mod turn;

use super::{
    App, AppStatus, ChatMessage, ChatMessageId, FullscreenView, InvalidationLevel, MessageBlock,
    MessageRole, PendingCommandAck, SurfaceMode, SystemSeverity, TerminalSize, TerminalSizeChange,
    TextBlock, TranscriptUpdateSource,
};
use crate::agent::model;
#[cfg(test)]
use crate::app::keys::WORD_NAV_MOD;
use crate::app::keys::{KeyOutcome, RuntimeCommand, reclaim_input_from_inline_prompt_if_needed};
use crate::app::tasks::apply_task_state_update;
#[cfg(test)]
use crossterm::event::KeyEvent;
use crossterm::event::{Event, KeyEventKind};
use std::fmt::Write as _;

pub use client::handle_client_event;
pub(crate) use session::{maybe_emit_fast_mode_disabled_notice, maybe_open_startup_session_picker};

/// Apply the optimistic UI transition after a cancel command has entered the
/// bridge command queue. This is local input state, not a bridge event.
pub(crate) fn handle_local_cancel_enqueued(app: &mut App) {
    app.request_active_surface_repaint();
    turn::handle_turn_cancelled_event(app);
}

/// Roll back a prompt turn that could not enter the bridge command queue.
/// Queue admission failures originate in the app and must not masquerade as
/// backend events.
pub(crate) fn handle_local_prompt_dispatch_error(app: &mut App, message: &str) {
    app.request_active_surface_repaint();
    turn::handle_turn_error_event(app, message, None, None, None, None);
}

/// Surface a synchronous slash-command dispatch failure without injecting a
/// synthetic event into the backend event protocol.
pub(crate) fn handle_local_slash_command_error(app: &mut App, message: &str) {
    app.request_active_surface_repaint();
    session::handle_slash_command_error_event(app, message);
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TerminalEventOutcome {
    changed: bool,
    runtime_command: Option<RuntimeCommand>,
}

impl TerminalEventOutcome {
    pub(crate) fn runtime_command(self) -> Option<RuntimeCommand> {
        self.runtime_command
    }

    fn ignored() -> Self {
        Self { changed: false, runtime_command: None }
    }

    fn handled(changed: bool) -> Self {
        Self { changed, runtime_command: None }
    }

    fn from_key_outcome(outcome: KeyOutcome) -> Self {
        Self { changed: outcome.changed(), runtime_command: outcome.runtime_command() }
    }
}

pub fn handle_terminal_event(app: &mut App, event: Event) -> TerminalEventOutcome {
    if app.shutdown_requested() {
        match event {
            Event::Key(key)
                if should_dispatch_key_event(app, key)
                    && super::keys::is_ctrl_char_shortcut(key, 'c') =>
            {
                app.force_shutdown();
                return TerminalEventOutcome::handled(true);
            }
            Event::Resize(width, height) => {
                return TerminalEventOutcome::handled(handle_resize(app, width, height));
            }
            _ => {}
        }
        return TerminalEventOutcome::ignored();
    }

    if matches!(app.terminal_lifecycle, super::TerminalLifecycleState::ReleasedToChild(_))
        && !matches!(&event, Event::Resize(_, _))
    {
        return TerminalEventOutcome::ignored();
    }

    if matches!(&event, Event::Key(key) if should_dispatch_key_event(app, *key))
        || matches!(&event, Event::Paste(_) | Event::Mouse(_))
    {
        super::questions::record_activity(app, super::input_event_now());
    }
    let outcome = match event {
        Event::Key(key) if should_dispatch_key_event(app, key) => dispatch_key_by_view(app, key),
        Event::Mouse(mouse) => {
            dispatch_mouse_by_view(app, mouse);
            TerminalEventOutcome::handled(true)
        }
        Event::Paste(text) => TerminalEventOutcome::handled(dispatch_paste_by_view(app, &text)),
        Event::FocusGained => {
            app.notifications.on_focus_gained();
            app.sync_git_context();
            TerminalEventOutcome::handled(true)
        }
        Event::FocusLost => {
            app.notifications.on_focus_lost();
            TerminalEventOutcome::handled(true)
        }
        Event::Resize(width, height) => {
            TerminalEventOutcome::handled(handle_resize(app, width, height))
        }
        // Non-press key events (Release, Repeat) -- ignored.
        Event::Key(_) => TerminalEventOutcome::ignored(),
    };
    if outcome.changed {
        app.request_active_surface_repaint();
    }
    outcome
}

/// Routes a live terminal size that differs from the recorded one through the
/// same path as a delivered resize event.
pub fn reconcile_terminal_size(app: &mut App, width: u16, height: u16) {
    if app.chat_render.terminal_size() == TerminalSize::new(width, height) {
        return;
    }
    let _ = handle_terminal_event(app, Event::Resize(width, height));
}

fn should_dispatch_key_event(app: &App, key: crossterm::event::KeyEvent) -> bool {
    if super::keys::is_ctrl_char_shortcut(key, 'v') {
        return super::keys::is_clipboard_paste_trigger(app, key);
    }
    // ConPTY delivers zero-width text (for example a combining accent) as a
    // release-only console event. Dropping it changes the user's input payload.
    let zero_width_text_release = cfg!(windows)
        && key.kind == KeyEventKind::Release
        && super::keys::is_printable_text_modifiers(key.modifiers)
        && matches!(key.code, crossterm::event::KeyCode::Char(ch)
            if !ch.is_control() && unicode_width::UnicodeWidthChar::width(ch) == Some(0));
    key.kind == KeyEventKind::Press || zero_width_text_release
}

fn handle_resize(app: &mut App, width: u16, height: u16) -> bool {
    let size_change = app.chat_render.observe_terminal_size(width, height);
    if !matches!(size_change, TerminalSizeChange::Unchanged { .. }) {
        crate::perf_trace::resize(width, height);
    }
    let mut active_surface_repaint = false;
    let action = match size_change {
        TerminalSizeChange::Unchanged { .. } => "ignored_same_size",
        TerminalSizeChange::Initial { .. } => {
            app.chat_render.clear_measurements();
            app.chat_render.invalidate_live_anchor();
            match app.terminal_lifecycle {
                super::TerminalLifecycleState::Running(super::SurfaceMode::Chat) => {
                    app.request_chat_visible_rebuild();
                    active_surface_repaint = true;
                    "record_initial_chat_size"
                }
                super::TerminalLifecycleState::Running(super::SurfaceMode::Fullscreen(_)) => {
                    app.request_fullscreen_repaint();
                    active_surface_repaint = true;
                    "record_initial_fullscreen_size"
                }
                super::TerminalLifecycleState::Bootstrapping
                | super::TerminalLifecycleState::ReleasedToChild(_)
                | super::TerminalLifecycleState::Restoring
                | super::TerminalLifecycleState::Exited => "record_initial_hidden_size",
            }
        }
        TerminalSizeChange::Changed { .. } => {
            app.chat_render.clear_measurements();
            app.chat_render.invalidate_live_anchor();
            match app.terminal_lifecycle {
                super::TerminalLifecycleState::Running(super::SurfaceMode::Chat) => {
                    app.request_chat_purge_replay_rebuild(super::ChatPurgeReplayOptions::resize());
                    if matches!(app.status, AppStatus::Thinking | AppStatus::Running) {
                        app.chat_render.mark_resize_purge_replay_during_turn();
                    }
                    active_surface_repaint = true;
                    "request_chat_purge_replay"
                }
                super::TerminalLifecycleState::Running(super::SurfaceMode::Fullscreen(_)) => {
                    app.request_fullscreen_repaint();
                    app.chat_render.mark_resize_purge_replay_on_chat_return();
                    active_surface_repaint = true;
                    "defer_chat_resize_purge_until_return"
                }
                super::TerminalLifecycleState::Bootstrapping
                | super::TerminalLifecycleState::ReleasedToChild(_)
                | super::TerminalLifecycleState::Restoring
                | super::TerminalLifecycleState::Exited => "record_hidden_size_change",
            }
        }
    };
    log_resize_classification(app, size_change, action);
    active_surface_repaint
}

fn log_resize_classification(app: &App, size_change: TerminalSizeChange, action: &'static str) {
    let previous = size_change.previous();
    let current = size_change.current();
    let event_name = if matches!(size_change, TerminalSizeChange::Unchanged { .. }) {
        "terminal_resize_same_size_ignored"
    } else {
        "terminal_resize_classified"
    };
    tracing::debug!(
        target: crate::logging::targets::APP_RENDER,
        event_name = event_name,
        message = "terminal resize event classified before surface rebuild",
        outcome = "success",
        classification = size_change.label(),
        action,
        previous_width = ?previous.map(|size| size.width),
        previous_height = ?previous.map(|size| size.height),
        current_width = current.width,
        current_height = current.height,
        lifecycle = ?app.terminal_lifecycle,
        surface_mode = ?app.surface_mode,
    );
}

fn dispatch_key_by_view(app: &mut App, key: crossterm::event::KeyEvent) -> TerminalEventOutcome {
    if matches!(app.surface_mode, SurfaceMode::Fullscreen(_))
        && super::keys::is_ctrl_char_shortcut(key, 'c')
    {
        super::view::dismiss_fullscreen_on_interrupt(app);
        return TerminalEventOutcome::handled(true);
    }

    match app.surface_mode {
        SurfaceMode::Chat => {
            if !super::keys::can_extend_paste_burst(key) {
                app.paste.clear_active_session();
            }
            TerminalEventOutcome::from_key_outcome(super::keys::dispatch_key_by_focus(app, key))
        }
        SurfaceMode::Fullscreen(FullscreenView::Copy) => {
            super::copy::handle_key(app, key);
            TerminalEventOutcome::handled(true)
        }
        SurfaceMode::Fullscreen(FullscreenView::Diff) => {
            super::diff_view::handle_key(app, key);
            TerminalEventOutcome::handled(true)
        }
        SurfaceMode::Fullscreen(FullscreenView::Agents) => {
            super::agents::handle_key(app, key);
            TerminalEventOutcome::handled(true)
        }
        SurfaceMode::Fullscreen(FullscreenView::Config) => {
            super::config::handle_key(app, key);
            TerminalEventOutcome::handled(true)
        }
        SurfaceMode::Fullscreen(FullscreenView::Trusted) => {
            super::trust::handle_key(app, key);
            TerminalEventOutcome::handled(true)
        }
        SurfaceMode::Fullscreen(FullscreenView::SessionPicker) => {
            super::session_picker::handle_key(app, key);
            TerminalEventOutcome::handled(true)
        }
        SurfaceMode::Fullscreen(FullscreenView::Update) => {
            super::update_prompt::handle_key(app, key);
            TerminalEventOutcome::handled(true)
        }
    }
}

fn dispatch_mouse_by_view(app: &mut App, mouse: crossterm::event::MouseEvent) {
    match app.surface_mode {
        SurfaceMode::Chat => {
            app.paste.clear_active_session();
            match mouse.kind {
                crossterm::event::MouseEventKind::ScrollUp => app.chat_render.viewport.scroll(-3),
                crossterm::event::MouseEventKind::ScrollDown => app.chat_render.viewport.scroll(3),
                _ => return,
            }
            app.request_chat_repaint();
        }
        SurfaceMode::Fullscreen(_) => {
            let _ = mouse;
        }
    }
}

fn dispatch_paste_by_view(app: &mut App, text: &str) -> bool {
    match app.surface_mode {
        SurfaceMode::Chat => {
            if app.composer_access().can_edit() {
                reclaim_input_from_inline_prompt_if_needed(app);
                // A terminal paste follows any characters still held by the
                // key-burst detector. Flush them before queuing its payload.
                if let Some(action) = app.paste.burst.on_non_char_key(super::input_event_now()) {
                    super::apply_paste_burst_flush(app, action);
                }
                app.queue_paste_text(text);
                return true;
            }
            false
        }
        SurfaceMode::Fullscreen(FullscreenView::Config) => super::config::handle_paste(app, text),
        SurfaceMode::Fullscreen(FullscreenView::SessionPicker) => {
            super::session_picker::paste_search(app, text)
        }
        SurfaceMode::Fullscreen(
            FullscreenView::Trusted
            | FullscreenView::Update
            | FullscreenView::Copy
            | FullscreenView::Diff
            | FullscreenView::Agents,
        ) => false,
    }
}

fn handle_session_update_event(app: &mut App, update: model::SessionUpdate) {
    // Replay uses handle_session_update directly and must never start live activity.
    if matches!(&update, model::SessionUpdate::AgentResponseStarted) {
        streaming::begin_live_assistant_response(app);
    }
    let needs_history_retention = matches!(
        &update,
        model::SessionUpdate::AgentMessageChunk(_)
            | model::SessionUpdate::ExternalMessageUpdate(_)
            | model::SessionUpdate::ToolCall(_)
            | model::SessionUpdate::ToolCallUpdate(_)
            | model::SessionUpdate::TranscriptRetraction(_)
    );
    handle_session_update(app, update, TranscriptUpdateSource::Live);
    if needs_history_retention {
        app.enforce_history_retention_tracked();
    }
}

#[allow(clippy::too_many_lines)]
fn handle_session_update(
    app: &mut App,
    update: model::SessionUpdate,
    source: TranscriptUpdateSource,
) {
    match update {
        model::SessionUpdate::ConversationReset {
            new_conversation_id,
            trigger,
            timestamp,
            user_message_uuid,
        } => session_reset::reset_for_conversation(
            app,
            &new_conversation_id,
            trigger.as_deref(),
            timestamp.as_deref(),
            user_message_uuid.as_deref(),
        ),
        model::SessionUpdate::AgentMessageChunk(chunk) => {
            compaction::finish_inferred(app, true);
            streaming::handle_agent_message_chunk(app, chunk, source);
        }
        model::SessionUpdate::ToolCall(tc) => tool_calls::handle_tool_call(app, tc, source),
        model::SessionUpdate::ToolCallUpdate(tcu) => {
            tool_updates::handle_tool_call_update_session(app, &tcu);
        }
        model::SessionUpdate::TranscriptRetraction(retraction) => {
            retraction::handle_transcript_retraction(app, &retraction);
        }
        model::SessionUpdate::TaskStateUpdate(update) => {
            tracing::debug!(
                target: crate::logging::targets::APP_SESSION,
                event_name = "task_state_update_applied",
                message = "task state update applied",
                outcome = "success",
                task_count = update.tasks.len(),
                removed_task_count = update.removed_task_ids.len(),
                complete_snapshot = update.is_complete_snapshot,
            );
            apply_task_state_update(app, update);
            super::agents::tasks_changed(app);
        }
        model::SessionUpdate::UserMessageChunk(_) | model::SessionUpdate::AgentResponseStarted => {}
        model::SessionUpdate::MessageMetadata { role, timestamp, source_message_uuid } => {
            crate::app::presentation::apply_message_metadata(
                app,
                &role,
                source_message_uuid.as_deref(),
                &timestamp,
            );
        }
        model::SessionUpdate::TurnTiming { duration_ms, api_duration_ms } => {
            if let Some(index) = app.active_turn_assistant_idx() {
                app.transcript.messages_mut()[index]
                    .timing
                    .set_sdk_duration(duration_ms, api_duration_ms);
                app.invalidate_layout(InvalidationLevel::MessageChanged(index));
            }
        }
        model::SessionUpdate::ExternalMessageUpdate(update) => {
            handle_external_message_update(app, &update);
        }
        model::SessionUpdate::AgentActivityUpdate(phase) => {
            if matches!(app.status, AppStatus::Thinking | AppStatus::Running) {
                app.status = match phase {
                    model::AgentActivityPhase::Working => AppStatus::Running,
                    model::AgentActivityPhase::Thinking => AppStatus::Thinking,
                };
            }
        }
        model::SessionUpdate::AvailableCommandsUpdate(cmds) => {
            tracing::debug!(
                target: crate::logging::targets::APP_SESSION,
                event_name = "available_commands_applied",
                message = "available commands update applied",
                outcome = "success",
                command_count = cmds.available_commands.len(),
                source = cmds.source.as_deref().unwrap_or("unknown"),
                generation = cmds.generation,
            );
            app.sdk_inventory.available_commands = cmds.available_commands;
            crate::app::plugins::clamp_selection(app);
            if app.slash.is_visible() {
                super::slash::sync_with_cursor(app);
            }
        }
        model::SessionUpdate::AvailableAgentsUpdate(agents) => {
            tracing::debug!(
                target: crate::logging::targets::APP_SESSION,
                event_name = "available_agents_applied",
                message = "available agents update applied",
                outcome = "success",
                agent_count = agents.available_agents.len(),
            );
            app.sdk_inventory.available_agents = agents.available_agents;
            if app.subagent.is_some() {
                super::subagent::update_query(app);
            }
        }
        model::SessionUpdate::ModeStateUpdate(mode) => {
            let mode_changed =
                app.session_runtime.mode.as_ref().map(|current| current.current_mode_id.as_str())
                    != Some(mode.current_mode_id.as_str());
            app.session_runtime.mode = Some(mode);
            if mode_changed {
                app.invalidate_layout(InvalidationLevel::Global);
            }
            if matches!(app.turn.pending_command_ack, Some(PendingCommandAck::CurrentMode)) {
                session::clear_pending_command(app);
            }
        }
        model::SessionUpdate::CurrentModelUpdate(update) => {
            let next_resolved_id = update.current_model.resolved_id.clone();
            let next_display_short = update.current_model.display_name_short.clone();
            let next_display_long = update.current_model.display_name_long.clone();
            let pending_ack_before = format!("{:?}", app.turn.pending_command_ack);
            app.session_runtime.current_model = Some(update.current_model);
            if app.slash.is_visible() {
                super::slash::sync_with_cursor(app);
            }
            let clearing_pending =
                matches!(app.turn.pending_command_ack, Some(PendingCommandAck::CurrentModel));
            if matches!(app.turn.pending_command_ack, Some(PendingCommandAck::CurrentModel)) {
                session::clear_pending_command(app);
            }
            tracing::debug!(
                target: crate::logging::targets::APP_SESSION,
                event_name = "current_model_update_applied",
                message = "current model update applied",
                outcome = "success",
                resolved_id = %next_resolved_id,
                display_name_short = %next_display_short,
                display_name_long = %next_display_long,
                clearing_pending = clearing_pending,
                pending_ack_before = %pending_ack_before,
            );
        }
        model::SessionUpdate::ConfigOptionUpdate(config) => {
            handle_config_option_update(app, config);
        }
        model::SessionUpdate::UltracodeUpdate { ultracode } => {
            app.session_runtime.ultracode = ultracode;
            if matches!(app.turn.pending_command_ack, Some(PendingCommandAck::Ultracode)) {
                session::clear_pending_command(app);
            }
        }
        model::SessionUpdate::FastModeUpdate { state, disabled_reason } => {
            let previous_reason = app.session_runtime.fast_mode_disabled_reason.clone();
            app.session_runtime.fast_mode_state = state;
            app.session_runtime.fast_mode_disabled_reason.clone_from(&disabled_reason);
            session::maybe_emit_fast_mode_disabled_notice(app, previous_reason.as_deref());
            if matches!(app.turn.pending_command_ack, Some(PendingCommandAck::FastMode)) {
                session::clear_pending_command(app);
            }
        }
        model::SessionUpdate::RateLimitUpdate(update) => {
            rate_limit::handle_rate_limit_update(app, &update);
        }
        model::SessionUpdate::ApiRetryUpdate {
            attempt,
            max_retries,
            retry_delay_ms,
            error_status,
            error,
        } => {
            api_retry::handle_api_retry_update(
                app,
                attempt,
                max_retries,
                retry_delay_ms,
                error_status,
                error,
            );
        }
        model::SessionUpdate::SessionTitleUpdate(title) => {
            let selected = super::session_picker::selected_session(app)
                .map(|session| session.session_id.clone());
            if let Some(id) = app.session_runtime.session_id.as_ref()
                && let Some(listed) =
                    app.recent_sessions.iter_mut().find(|session| session.session_id == id.as_str())
            {
                listed.custom_title.clone_from(&title);
            }
            app.session_runtime.session_title = title;
            super::session_picker::reconcile_selection(app, selected.as_deref());
        }
        model::SessionUpdate::PromptSuggestionUpdate(suggestion) => {
            app.session_runtime.prompt_suggestion =
                (!suggestion.trim().is_empty()).then_some(suggestion);
        }
        model::SessionUpdate::RuntimeSessionStateUpdate(state) => {
            handle_runtime_session_state_update(app, state);
        }
        model::SessionUpdate::SettingsParseError { file, path, message } => {
            handle_settings_parse_error(app, file.as_deref(), &path, &message);
        }
        model::SessionUpdate::SessionStatusUpdate(status) => {
            tracing::debug!(
                target: crate::logging::targets::APP_SESSION,
                event_name = "session_status_applied",
                message = "session status update applied",
                outcome = "success",
                session_status = ?status,
                compacting = app.turn.compaction.is_active(),
            );
        }
        model::SessionUpdate::NotificationUpdate { notification, replay } => {
            notifications::handle_sdk_notification(app, &notification, replay);
        }
        model::SessionUpdate::SystemNoticeUpdate { severity, message } => {
            let severity = match severity {
                model::SystemNoticeSeverity::Info => SystemSeverity::Info,
                model::SystemNoticeSeverity::Warning => SystemSeverity::Warning,
                model::SystemNoticeSeverity::Error => SystemSeverity::Error,
            };
            notices::emit_system_notice(app, severity, &message);
        }
        model::SessionUpdate::CompactionUpdate(update) => {
            compaction::handle_update(app, update);
        }
    }
}

fn handle_external_message_update(app: &mut App, update: &model::ExternalMessageUpdate) {
    let origin = &update.origin;
    let mut label = match (origin.kind.as_str(), origin.subkind.as_deref()) {
        ("task-notification", Some("peer-send-message")) | ("peer", _) => {
            "Message from another Claude session".to_owned()
        }
        ("task-notification", Some("scheduled-trigger")) => {
            "Scheduled Claude task message".to_owned()
        }
        ("task-notification", _) => "Claude task notification".to_owned(),
        _ => "Claude-generated input".to_owned(),
    };
    if let Some(name) = origin.name.as_deref().filter(|value| !value.is_empty()) {
        let _ = write!(label, " (sender-reported name: {name})");
    }
    if let Some(from_session) = origin.from_session.as_deref().filter(|value| !value.is_empty()) {
        let _ = write!(label, " [session {from_session}]");
    }
    if let Some(pid) = origin.verified_peer_pid {
        let _ = write!(label, " [verified connecting PID {pid}]");
    }
    if let Some(from_mode) = origin.from_mode.as_deref().filter(|value| !value.is_empty()) {
        let _ = write!(label, " [sender permission class: {from_mode}]");
    }
    let rendered = format!("{label}:\n\n{}", update.content);
    push_system_message_with_severity(app, Some(SystemSeverity::Info), &rendered);
    tracing::info!(
        target: crate::logging::targets::APP_SESSION,
        event_name = "external_claude_message_rendered",
        message = "non-human Claude message rendered with origin metadata",
        outcome = "success",
        origin_kind = %origin.kind,
        origin_subkind = ?origin.subkind,
        source_session = ?origin.from_session,
        verified_peer_pid = ?origin.verified_peer_pid,
        origin_from_mode = ?origin.from_mode,
        source_message_uuid = ?update.source_message_uuid,
    );
}

fn handle_runtime_session_state_update(app: &mut App, state: model::RuntimeSessionState) {
    app.session_runtime.runtime_session_state = Some(state);
    match state {
        model::RuntimeSessionState::Running => {
            if app.status == AppStatus::Ready {
                app.status = AppStatus::Running;
            }
            if matches!(app.status, AppStatus::Running | AppStatus::Thinking) {
                app.begin_turn_activity(crate::app::activity::now());
                app.session_runtime.runtime_session_state = Some(state);
            }
        }
        model::RuntimeSessionState::RequiresAction => {}
        model::RuntimeSessionState::Idle => {
            if matches!(app.status, AppStatus::Thinking | AppStatus::Running)
                && !app.turn.compaction.is_active()
                && !app.turn.cancel_requested
            {
                app.status = AppStatus::Ready;
                app.turn.activity = None;
            }
        }
    }
}

fn handle_settings_parse_error(app: &mut App, file: Option<&str>, path: &str, message: &str) {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return;
    }
    let rendered = match (file.filter(|value| !value.trim().is_empty()), path.trim()) {
        (Some(file), "") => format!("Settings parse error in {file}: {trimmed}"),
        (Some(file), path) => format!("Settings parse error in {file} at {path}: {trimmed}"),
        (None, "") => format!("Settings parse error: {trimmed}"),
        (None, path) => format!("Settings parse error at {path}: {trimmed}"),
    };
    // The transcript row scrolls away, and the default log is where a later report starts.
    tracing::warn!(
        target: crate::logging::targets::APP_CONFIG,
        event_name = "settings_parse_error",
        message = "settings file could not be parsed",
        outcome = "failure",
        error_message = %rendered,
    );
    push_system_message_with_severity(app, Some(SystemSeverity::Error), &rendered);
}

pub(crate) fn push_system_message_with_severity(
    app: &mut App,
    severity: Option<SystemSeverity>,
    message: &str,
) {
    app.push_message_tracked(ChatMessage::new(
        MessageRole::System(severity),
        vec![MessageBlock::Text(TextBlock::from_complete(message))],
        None,
    ));
    app.enforce_history_retention_tracked();
}

pub(crate) fn push_submission_feedback(app: &mut App, severity: SystemSeverity, message: &str) {
    let owner = submission_feedback_owner(app);
    push_submission_feedback_for_owner(app, owner, severity, message);
}

pub(crate) fn submission_feedback_owner(app: &App) -> Option<ChatMessageId> {
    if !app.is_agent_turn_active() {
        return None;
    }
    app.active_turn_assistant_idx()
        .and_then(|message_idx| app.transcript.messages().get(message_idx))
        .map(|message| message.id)
}

pub(crate) fn push_submission_feedback_for_owner(
    app: &mut App,
    owner: Option<ChatMessageId>,
    severity: SystemSeverity,
    message: &str,
) {
    if owner.is_some_and(|message_id| {
        notices::emit_system_notice_for_message(app, message_id, severity, message)
    }) {
        return;
    }
    push_system_message_with_severity(app, Some(severity), message);
}

pub(crate) fn push_active_turn_submission_blocked_notice(app: &mut App, label: &str) {
    let message = format!(
        "{label} can only be submitted between agent turns. Wait for the current turn to finish or cancel it explicitly."
    );
    notices::upsert_turn_notice(
        app,
        super::NoticeDedupKey::ActiveTurnSubmissionBlocked,
        SystemSeverity::Info,
        &message,
    );
}

fn handle_config_option_update(app: &mut App, config: model::ConfigOptionUpdate) {
    let option_id = config.option_id;
    let value = config.value;
    let value_kind = match &value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "bool",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    };
    app.session_runtime.config_options.insert(option_id.clone(), value);
    tracing::debug!(
        target: crate::logging::targets::APP_CONFIG,
        event_name = "config_option_update_applied",
        message = "config option update applied",
        outcome = "success",
        option_id = %option_id,
        value_kind,
    );

    if matches!(
        app.turn.pending_command_ack.as_ref(),
        Some(PendingCommandAck::ConfigOption { option_id: expected }) if expected == &option_id
    ) {
        session::clear_pending_command(app);
    }
}

#[cfg(test)]
fn handle_normal_key(app: &mut App, key: KeyEvent) {
    super::keys::handle_normal_key(app, key);
}

#[cfg(test)]
fn handle_mention_key(app: &mut App, key: KeyEvent) {
    super::keys::handle_mention_key(app, key);
}

#[cfg(test)]
mod tests;
