// SPDX-License-Identifier: Apache-2.0

use super::super::{App, SystemSeverity, notices, session};
use crate::agent::events::ClientEvent;
use crate::app::events::session_reset::{SessionStart, install_session};
use crate::app::state::SessionSnapshot;

pub(super) fn handle(app: &mut App, event: ClientEvent) {
    match event {
        ClientEvent::SettingsResultReceived { request_id, result, .. } => {
            crate::app::config::apply_settings_result(app, request_id.as_deref(), result);
        }
        ClientEvent::SessionTitleResult { session_id, request_id, error } => {
            session::handle_session_title_result(app, &session_id, &request_id, error);
        }
        ClientEvent::SessionListing(result) => session::handle_session_listing(app, result),
        ClientEvent::AuthRequired { method_name, method_description } => {
            session::handle_auth_required_event(app, method_name, method_description);
        }
        ClientEvent::ConnectionFailed(failure) => {
            session::handle_connection_failure(app, &failure);
        }
        ClientEvent::SessionResumeFailed { session_id, operation_id, message } => {
            session::handle_session_resume_failed_event(app, &session_id, &operation_id, &message);
        }
        ClientEvent::ServiceStatus { severity, message } => {
            session::handle_service_status_event(app, severity, &message);
        }
        ClientEvent::AuthCompleted { conn, request_id } => {
            if !matches!(&app.pending_command,Some(crate::app::state::PendingCommand::Login {request_id:id}) if id==&request_id)
            {
                return;
            }
            session::handle_auth_completed_event(app, &conn);
        }
        ClientEvent::LogoutCompleted { request_id } => {
            if matches!(&app.pending_command,Some(crate::app::state::PendingCommand::Logout {request_id:id}) if id==&request_id)
            {
                session::handle_logout_completed_event(app);
            }
        }
        ClientEvent::StatusSnapshotReceived { session_id, account } => {
            apply_status_snapshot(app, &session_id, account);
        }
        ClientEvent::ContextUsageReceived { request_id, session_id: _, percentage, breakdown } => {
            crate::app::session::runtime::apply_context_usage_snapshot(
                app,
                &request_id,
                percentage,
                breakdown,
            );
        }
        ClientEvent::RewindTargetsReceived { session_id, request_id, targets, error } => {
            if app.sdk_inventory.rewind.complete(&session_id, &request_id, targets, error) {
                if app.sdk_inventory.rewind.picker_session() == Some(&session_id) {
                    app.session_picker.reset_turn_navigation();
                } else {
                    if let Some(message) = app.sdk_inventory.rewind.error().map(str::to_owned) {
                        notices::emit_system_notice(app, SystemSeverity::Error, &message);
                    }
                    crate::app::slash::sync_with_cursor(app);
                }
            }
        }
        ClientEvent::SessionHistoryChunk { session_id: _, chunk } => {
            apply_history_export_chunk(app, chunk);
        }
        ClientEvent::RewindResultReceived { request_id, result } => {
            if matches!(&app.pending_command, Some(crate::app::state::PendingCommand::Rewind {request_id: id, ..}) if Some(id) == request_id.as_ref())
            {
                app.pending_command = None;
                session::handle_rewind_result_event(app, &result);
            }
        }
        ClientEvent::FatalError(error) => session::handle_fatal_error_event(app, error),
        _ => unreachable!("client event family routed a non-session event to the session handler"),
    }
}

fn apply_history_export_chunk(app: &mut App, chunk: crate::agent::events::HistoryChunk) {
    apply_history_export_chunk_with(app, chunk, crate::app::export::apply_chunk);
}

fn apply_history_export_chunk_with(
    app: &mut App,
    chunk: crate::agent::events::HistoryChunk,
    apply: impl FnOnce(
        &mut App,
        crate::agent::events::HistoryChunk,
    ) -> crate::app::export::ExportProgress,
) {
    use crate::app::export::ExportProgress;

    let (severity, message) = match apply(app, chunk) {
        ExportProgress::Ignored | ExportProgress::Collecting => return,
        ExportProgress::Failed(message) => (SystemSeverity::Error, message),
        ExportProgress::Written(path) => {
            (SystemSeverity::Info, format!("Exported the conversation to {}", path.display()))
        }
    };
    notices::emit_system_notice(app, severity, &message);
}

fn apply_status_snapshot(
    app: &mut App,
    session_id: &str,
    account: crate::agent::model::AccountInfo,
) {
    let has_email = account.email.as_deref().is_some_and(|email| !email.trim().is_empty());
    let has_organization = account.organization.is_some();
    let subscription_type = account.subscription_type.clone();
    let token_source = account.token_source.clone();
    let api_key_source = account.api_key_source.clone();
    let api_provider = account.api_provider.clone();
    app.session_runtime.account_info = Some(account);
    app.sync_welcome_snapshot();
    app.request_active_surface_repaint();
    tracing::info!(
        target: crate::logging::targets::APP_AUTH,
        event_name = "status_snapshot_applied",
        message = "status snapshot applied",
        outcome = "success",
        session_id,
        has_email,
        has_organization,
        subscription_type = ?subscription_type,
        token_source = ?token_source,
        api_key_source = ?api_key_source,
        api_provider = ?api_provider,
    );
}

pub(super) fn install(app: &mut App, event: ClientEvent) {
    match event {
        ClientEvent::Connected {
            origin,
            session_id,
            cwd,
            current_model,
            available_models,
            mode,
            fast_mode_state,
            fast_mode_disabled_reason,
            ultracode,
            history_updates,
        } => {
            install_session(
                app,
                &origin,
                SessionStart::InitialConnection,
                cwd,
                SessionSnapshot {
                    session_id,
                    current_model,
                    mode,
                    fast_mode_state,
                    fast_mode_disabled_reason,
                    ultracode,
                },
                available_models,
                history_updates,
            );
        }
        ClientEvent::SessionReplaced {
            origin,
            session_id,
            cwd,
            current_model,
            available_models,
            mode,
            fast_mode_state,
            fast_mode_disabled_reason,
            ultracode,
            history_updates,
            restored_input,
        } => {
            install_session(
                app,
                &origin,
                SessionStart::Replacement { restored_input },
                cwd,
                SessionSnapshot {
                    session_id,
                    current_model,
                    mode,
                    fast_mode_state,
                    fast_mode_disabled_reason,
                    ultracode,
                },
                available_models,
                history_updates,
            );
        }
        _ => unreachable!("expected a session installation"),
    }
}

#[cfg(test)]
mod export_audit_tests;
