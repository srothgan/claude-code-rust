// SPDX-License-Identifier: Apache-2.0

use super::super::{App, ChatMessage, FocusManager, MessageBlock, MessageRole, TextBlock};
use crate::agent::model;

pub(super) enum SessionStart {
    InitialConnection,
    Replacement { restored_input: Option<String> },
}

/// Only the owning command may replace the current chat. A rewind publishes
/// its file outcome immediately after installing the destination session.
pub(super) fn install_session(
    app: &mut App,
    origin: &crate::agent::events::SessionOrigin,
    start: SessionStart,
    cwd: String,
    snapshot: crate::app::state::SessionSnapshot,
    available_models: Vec<model::AvailableModel>,
    history: Vec<model::SessionUpdate>,
) {
    if !app.accepts_session_origin(origin) {
        return;
    }
    let rewind = app
        .pending_command
        .take_if(|command| matches!(command, crate::app::state::PendingCommand::Rewind { .. }));
    let history_update_count = history.len();
    let available_model_count = available_models.len();
    let tip = match &start {
        SessionStart::InitialConnection => {
            if let Some(slot) = super::super::connect::take_connection_slot() {
                app.session_runtime.conn = Some(slot.conn);
            }
            app.startup.mark_connected(crate::app::input_event_now());
            app.current_welcome_tip_seed()
        }
        SessionStart::Replacement { .. } => {
            app.input.clear();
            app.committed_mentions.clear();
            app.paste.discard_input();
            None
        }
    };

    app.cwd_raw = cwd;
    let home = app.settings_home_override.clone().or_else(dirs::home_dir);
    app.cwd =
        crate::app::platform::cwd::display(std::path::Path::new(&app.cwd_raw), home.as_deref());
    app.reconcile_trust_state_from_preferences_and_cwd();
    app.replace_session(snapshot, available_models);
    app.pending_command = rewind;
    reset_chat(app, tip, history);
    app.sync_git_context();
    super::session::maybe_emit_fast_mode_disabled_notice(app, None);
    if let SessionStart::Replacement { restored_input: Some(text) } = &start {
        app.input.set_text(text);
    }
    crate::app::input::file_index::request_start(app);
    crate::app::config::refresh_runtime_tabs_for_session_change(app);

    let (event_name, message, restored_input) = match start {
        SessionStart::InitialConnection => {
            if history_update_count > 0 {
                // Replay below the shell output already in scrollback.
                app.request_chat_history_replay_rebuild();
            }
            app.rebuild_chat_focus_from_state();
            super::session::maybe_open_startup_session_picker(app);
            if !app.startup.session_picker_requested() || app.startup.session_picker_resolved() {
                app.startup.complete_launch();
            }
            ("session_connected", "session connected and applied", None)
        }
        SessionStart::Replacement { restored_input } => {
            app.request_chat_purge_replay_rebuild(
                crate::app::ChatPurgeReplayOptions::session_replacement(),
            );
            app.startup.complete_launch();
            ("session_replaced", "replacement session applied", Some(restored_input.is_some()))
        }
    };
    tracing::info!(
        target: crate::logging::targets::APP_SESSION,
        event_name,
        message,
        outcome = "success",
        session_id = app.session_runtime.session_id.as_ref().map(model::SessionId::as_str),
        cwd = %app.cwd_raw,
        current_model = ?app.session_runtime.current_model.as_ref().map(|m| &m.resolved_id),
        history_update_count,
        available_model_count,
        restored_input,
    );
    crate::app::config::refresh_mcp_snapshot(app);
    crate::app::session::runtime::request_status_snapshot_refresh(app);
    crate::app::session::runtime::request_context_usage_refresh(app);
    crate::app::config::request_settings(app);
}

fn reset_chat(app: &mut App, tip: Option<u64>, history: Vec<model::SessionUpdate>) {
    app.pending_user_messages.clear();
    app.turn = crate::app::state::TurnState::default();
    app.availability = crate::app::state::Availability::Ready;
    app.mention = None;
    app.slash.clear();
    app.subagent = None;
    app.focus = FocusManager::default();
    app.chat_render.reset_for_new_session();
    app.request_chat_visible_rebuild();
    replace_transcript(app, tip, history);
}

pub(super) fn reset_for_conversation(
    app: &mut App,
    new_conversation_id: &str,
    trigger: Option<&str>,
    timestamp: Option<&str>,
    user_message_uuid: Option<&str>,
) {
    app.replace_conversation_identity(new_conversation_id);
    reset_chat(app, None, Vec::new());
    crate::app::plugins::present_held_reload(app);
    tracing::info!(
        target: crate::logging::targets::APP_SESSION,
        event_name = "conversation_reset_applied",
        message = "SDK conversation reset applied",
        outcome = "success",
        new_conversation_id,
        trigger,
        timestamp,
        user_message_uuid,
    );
}

fn append_resume_user_message_chunk(app: &mut App, chunk: &model::ContentChunk) {
    let model::ContentBlock::Text(text) = &chunk.content else {
        return;
    };
    if text.text.is_empty() {
        return;
    }

    if let Some(last) = app.transcript.messages_mut().last_mut()
        && matches!(last.role, MessageRole::User)
        && chunk.source_message_uuid.as_deref().is_none_or(|uuid| {
            last.blocks.iter().all(|block| match block {
                MessageBlock::Text(text) => {
                    text.source_message_uuids.is_empty() || text.has_source_message_uuid(uuid)
                }
                _ => true,
            })
        })
    {
        if let Some(MessageBlock::Text(block)) = last.blocks.last_mut() {
            block.text.push_str(&text.text);
            block.add_source_message_uuid(chunk.source_message_uuid.as_deref());
            block.cache.invalidate();
        } else {
            last.blocks.push(MessageBlock::Text(
                TextBlock::from_complete(&text.text)
                    .with_source_message_uuid(chunk.source_message_uuid.as_deref()),
            ));
        }
        // Replayed text arrives whole rather than through the streaming split, so the message
        // collects the definitions of its blocks here instead.
        last.refresh_link_definitions();
        let last_idx = app.transcript.messages().len().saturating_sub(1);
        app.sync_after_message_blocks_changed(last_idx);
        return;
    }

    app.push_message_tracked(ChatMessage::new(
        MessageRole::User,
        vec![MessageBlock::Text(
            TextBlock::from_complete(&text.text)
                .with_source_message_uuid(chunk.source_message_uuid.as_deref()),
        )],
        None,
    ));
}

pub(super) fn replace_transcript(
    app: &mut App,
    preserved_tip_seed: Option<u64>,
    history_updates: Vec<model::SessionUpdate>,
) {
    app.clear_messages_tracked();
    app.history_retention_stats = super::super::state::HistoryRetentionStats::default();
    let mut welcome = app.build_welcome_message();
    if let Some(tip_seed) = preserved_tip_seed {
        App::apply_welcome_tip_seed(&mut welcome, tip_seed);
    }
    app.push_message_tracked(welcome);
    if history_updates.is_empty() {
        return;
    }
    app.show_session_overview = false;
    for update in history_updates {
        let completed_tool = match &update {
            model::SessionUpdate::ToolCall(tool) if tool.status.is_terminal() => {
                Some(tool.tool_call_id.as_str())
            }
            model::SessionUpdate::ToolCallUpdate(tool)
                if tool.fields.status.is_some_and(model::ToolCallStatus::is_terminal) =>
            {
                Some(tool.tool_call_id.as_str())
            }
            _ => None,
        };
        if let Some(tool_id) = completed_tool
            && let Some(session_id) = &app.session_runtime.session_id
        {
            app.notifications.observe_history_tool(session_id.as_str(), tool_id);
        }
        match update {
            model::SessionUpdate::NotificationUpdate { notification, .. } => {
                super::notifications::handle_sdk_notification(app, &notification, true);
            }
            model::SessionUpdate::UserMessageChunk(chunk) => {
                app.clear_active_turn_assistant();
                append_resume_user_message_chunk(app, &chunk);
            }
            _ => super::handle_session_update(
                app,
                update,
                super::TranscriptUpdateSource::HistoryReplay,
            ),
        }
    }
    for message in app.transcript.messages_mut() {
        message.timing.discard_replay_observations();
    }
    app.finalize_turn_runtime_artifacts(model::ToolCallStatus::Failed);
    app.turn = crate::app::state::TurnState::default();
    app.enforce_history_retention_tracked();
}

#[cfg(test)]
mod tests {
    use crate::app::App;
    use crate::app::test_support::{session_connection, session_replacement};

    #[test]
    fn session_reset_does_not_cancel_requested_shutdown() {
        let mut app = App::test_default();
        app.request_shutdown();

        let dir = tempfile::tempdir().unwrap();
        crate::app::handle_client_event(
            &mut app,
            session_replacement("session-2", dir.path(), vec![], None),
        );

        assert!(app.shutdown_requested());
    }

    #[test]
    fn session_reset_keeps_terminal_facts_and_rebuilds_the_visible_screen() {
        let mut app = App::test_default();
        app.chat_render.terminal_width = 132;
        app.chat_render.terminal_height = 41;
        app.chat_render.line_wrap_disabled = true;
        app.chat_render.live_rows_visible = 3;

        let dir = tempfile::tempdir().unwrap();
        crate::app::handle_client_event(&mut app, session_connection("session-2", dir.path()));

        assert_eq!((app.chat_render.terminal_width, app.chat_render.terminal_height), (132, 41));
        assert!(app.chat_render.line_wrap_disabled);
        assert_eq!(app.chat_render.live_rows_visible, 0, "session render state is cleared");
        assert_eq!(
            app.surface_dirty.chat.take_rebuild(),
            crate::app::lifecycle::ChatRebuildKind::VisibleScreen
        );
    }
    #[test]
    fn connecting_paste_survives_acknowledgement_before_input_drain_finalization() {
        use crate::app::test_support::{
            app_with_connection, drain_session_refreshes, expect_session_prompt, press,
            session_connection, session_image,
        };
        for pasted in ["accepted \u{754c}".to_owned(), "large \u{1f980} paste\n".repeat(120)] {
            let directory = tempfile::tempdir().unwrap();
            let (mut app, mut rx) = app_with_connection();
            app.seed_status(crate::app::AppStatus::Connecting);
            app.session_runtime.session_id = None;
            app.input.set_text("pre \u{754c} |tail [Image #1]");
            app.input.set_cursor(0, 6);
            let image = session_image();
            crate::app::test_support::insert_fixture_images(
                &mut app.input,
                std::slice::from_ref(&image),
            );
            crate::app::handle_terminal_event(
                &mut app,
                crossterm::event::Event::Paste(pasted.clone()),
            );
            crate::app::events::handle_client_event(
                &mut app,
                session_connection("connected-session", directory.path()),
            );
            drain_session_refreshes(&mut rx, "connected-session");
            crate::app::finalize_pending_paste_event(&mut app);
            let snapshot = app.input.snapshot();
            crate::app::finalize_pending_paste_event(&mut app);
            assert_eq!(
                app.input.snapshot(),
                snapshot,
                "finalization does not duplicate accepted paste"
            );
            assert_eq!(app.input.snapshot().images(), std::slice::from_ref(&image));
            assert!(rx.try_recv().is_err());
            press(&mut app, crossterm::event::KeyCode::Char('!'));
            crate::app::input::submit::submit_input(&mut app);
            let pastes = if pasted.lines().count() > 1 { vec![pasted.clone()] } else { vec![] };
            expect_session_prompt(
                &mut rx,
                "connected-session",
                &format!("pre \u{754c} {pasted}!|tail [Image #1]"),
                &[image],
                &pastes,
            );
            assert!(app.input.is_empty());
        }
    }
    #[test]
    fn replacement_discards_accepted_paste_and_held_typing_before_restoring_input() {
        use crate::app::test_support::{
            EventClock, app_with_connection, drain_session_refreshes, expect_session_prompt, press,
            session_replacement,
        };
        for bracketed in [false, true] {
            let clock = EventClock::new();
            let directory = tempfile::tempdir().unwrap();
            let (mut app, mut rx) = app_with_connection();
            app.input.set_text("old draft ");
            if bracketed {
                crate::app::handle_terminal_event(
                    &mut app,
                    crossterm::event::Event::Paste("old queued paste".into()),
                );
            } else {
                for ch in "abc".chars() {
                    press(&mut app, crossterm::event::KeyCode::Char(ch));
                }
            }
            crate::app::events::handle_client_event(
                &mut app,
                session_replacement(
                    "replacement",
                    directory.path(),
                    vec![],
                    Some("restored source"),
                ),
            );
            drain_session_refreshes(&mut rx, "replacement");
            if let Some(action) = app.paste.burst.tick(clock.at(1)) {
                crate::app::apply_paste_burst_flush(&mut app, action);
            }
            crate::app::finalize_pending_paste_event(&mut app);
            assert_eq!(app.input.text(), "restored source");
            press(&mut app, crossterm::event::KeyCode::Char('!'));
            crate::app::input::submit::submit_input(&mut app);
            expect_session_prompt(&mut rx, "replacement", "restored source!", &[], &[]);
        }
    }
}
