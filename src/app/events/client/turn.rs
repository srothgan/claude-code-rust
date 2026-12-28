// SPDX-License-Identifier: Apache-2.0

use super::super::{App, session, turn};
use crate::agent::events::ClientEvent;
use crate::app::SystemSeverity;
use crate::app::state::PendingCommand;

fn settle_control(app: &mut App, request_id: &str) {
    let settled = app.pending_command.take_if(|command| {
        matches!(command, PendingCommand::Control { .. } | PendingCommand::AddDirectory { .. })
            && command.matches_request(request_id)
    });
    if let Some(PendingCommand::AddDirectory { path, .. }) = settled {
        let message = format!("Claude can now work in {path} until you exit.");
        app.startup.add_directory(path);
        super::super::push_submission_feedback(app, SystemSeverity::Info, &message);
    }
}

pub(super) fn handle(app: &mut App, event: ClientEvent) {
    match event {
        ClientEvent::SessionUpdate { session_id: _, update } => {
            super::super::handle_session_update_event(app, update);
        }
        ClientEvent::BtwResult { session_id: _, btw_id, question, answer, metadata } => {
            turn::handle_btw_result_event(app, &btw_id, &question, answer, &metadata);
        }
        ClientEvent::BtwFailed { session_id: _, btw_id, question, error } => {
            turn::handle_btw_failed_event(app, &btw_id, &question, error);
        }
        ClientEvent::PermissionRequest { session_id: _, request, response_tx } => {
            turn::handle_permission_request_event(app, request, response_tx);
        }
        ClientEvent::QuestionRequest { session_id: _, request, response_tx } => {
            turn::handle_question_request_event(app, request, response_tx);
        }
        ClientEvent::UserDialogRequest { session_id: _, request, response_tx } => {
            turn::handle_user_dialog_request_event(app, request, response_tx);
        }
        ClientEvent::InteractionCancelled { session_id: _, interaction_id } => {
            crate::app::inline_interactions::cancel_pending_interaction(app, &interaction_id);
        }
        ClientEvent::QueuedSendStatus { message_uuid, request_id, status, .. } => {
            turn::handle_queued_send_status(app, &message_uuid, request_id.as_deref(), status);
        }
        ClientEvent::UserMessageQueued { session_id: _, message_uuid } => {
            turn::handle_user_message_queued_event(app, &message_uuid);
        }
        ClientEvent::UserMessageStarted { session_id: _, message_uuid, source } => {
            turn::handle_user_message_started_event(app, &message_uuid, source);
        }
        ClientEvent::UserMessageRejected { session_id: _, message_uuid, reason } => {
            turn::handle_user_message_rejected_event(app, &message_uuid, &reason);
        }
        ClientEvent::TurnInterruptReceipt {
            request_id, still_queued, error, withdrawn, ..
        } => {
            turn::handle_turn_interrupt_receipt_event(
                app,
                &request_id,
                still_queued.as_deref(),
                error.as_deref(),
                withdrawn.as_deref(),
            );
        }
        ClientEvent::TurnComplete { session_id: _, queued_turn_count, terminal_reason } => {
            turn::handle_turn_complete_event(app, queued_turn_count, terminal_reason);
        }
        ClientEvent::TurnError {
            session_id: _,
            message,
            queued_turn_count,
            api_error_status,
            terminal_reason,
        } => {
            turn::handle_turn_error_event(
                app,
                &message,
                None,
                queued_turn_count,
                api_error_status,
                terminal_reason,
            );
        }
        ClientEvent::TurnErrorClassified {
            session_id: _,
            message,
            class,
            queued_turn_count,
            api_error_status,
            terminal_reason,
        } => {
            turn::handle_turn_error_event(
                app,
                &message,
                Some(class),
                queued_turn_count,
                api_error_status,
                terminal_reason,
            );
        }
        ClientEvent::ControlSettled { request_id, .. } => {
            settle_control(app, &request_id);
        }
        ClientEvent::SlashCommandError { request_id, message, .. } => {
            if let Some(id) = request_id {
                if !app.pending_command.as_ref().is_some_and(|command| command.matches_request(&id))
                {
                    return;
                }
                app.pending_command = None;
            }
            session::handle_slash_command_error_event(app, &message);
        }
        _ => unreachable!("client event family routed a non-turn event to the turn handler"),
    }
}
