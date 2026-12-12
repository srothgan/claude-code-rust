// SPDX-License-Identifier: Apache-2.0

use super::super::{App, SystemSeverity, notices, session};
use crate::agent::events::ClientEvent;

pub(super) fn handle(app: &mut App, event: ClientEvent) {
    match event {
        ClientEvent::SettingsResultReceived { request_id, result, .. } => {
            crate::app::config::apply_settings_result(app, request_id.as_deref(), result);
        }
        ClientEvent::Connected {
            resume: _,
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
            session::handle_connected_client_event(
                app,
                session::ConnectedEventData {
                    session_id,
                    cwd,
                    current_model,
                    available_models,
                    mode,
                    fast_mode_state,
                    fast_mode_disabled_reason,
                    ultracode,
                    history_updates,
                },
            );
            refresh_session_snapshots(app);
        }
        ClientEvent::SessionReplaced {
            resume: _,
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
            session::handle_session_replaced_event(
                app,
                session::SessionReplacedEventData {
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
                },
            );
            refresh_session_snapshots(app);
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
        ClientEvent::AuthCompleted { conn } => {
            session::handle_auth_completed_event(app, &conn);
        }
        ClientEvent::LogoutCompleted => session::handle_logout_completed_event(app),
        ClientEvent::StatusSnapshotReceived { session_id, account } => {
            apply_status_snapshot(app, &session_id, account);
        }
        ClientEvent::ContextUsageReceived { session_id: _, percentage } => {
            crate::app::session::runtime::apply_context_usage_snapshot(app, percentage);
        }
        ClientEvent::RewindTargetsReceived { session_id, targets, error } => {
            apply_rewind_targets(app, session_id, targets, error);
        }
        ClientEvent::SessionHistoryChunk { session_id: _, chunk } => {
            apply_history_export_chunk(app, chunk);
        }
        ClientEvent::RewindResultReceived { result } => {
            session::handle_rewind_result_event(app, &result);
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
    use crate::app::PendingCommandAck;
    use crate::app::export::ExportProgress;

    let (severity, message) = match apply(app, chunk) {
        ExportProgress::Ignored | ExportProgress::Collecting => return,
        ExportProgress::Failed(message) => (SystemSeverity::Error, message),
        ExportProgress::Written(path) => {
            (SystemSeverity::Info, format!("Exported the conversation to {}", path.display()))
        }
    };
    if matches!(app.turn.pending_command_ack, Some(PendingCommandAck::HistoryExport)) {
        session::clear_pending_command(app);
    }
    notices::emit_system_notice(app, severity, &message);
}

fn apply_rewind_targets(
    app: &mut App,
    session_id: String,
    targets: Vec<crate::agent::model::RewindTarget>,
    error: Option<String>,
) {
    let expected_session_id = app
        .sdk_inventory
        .rewind_targets_request_session_id
        .as_ref()
        .map(crate::agent::model::SessionId::as_str);
    if !app.sdk_inventory.rewind_targets_in_flight
        || expected_session_id != Some(session_id.as_str())
    {
        tracing::debug!(
            target: crate::logging::targets::APP_SESSION,
            event_name = "rewind_targets_result_dropped",
            message = "rewind targets result dropped for a stale request",
            outcome = "dropped",
            session_id = %session_id,
        );
        return;
    }
    let picker_owns_request =
        app.session_picker.turn_session_id.as_deref() == Some(session_id.as_str());
    app.sdk_inventory.rewind_targets = targets;
    app.sdk_inventory.rewind_targets_session_id =
        error.is_none().then(|| crate::agent::model::SessionId::new(session_id));
    app.sdk_inventory.rewind_targets_in_flight = false;
    app.sdk_inventory.rewind_targets_request_session_id = None;
    if let Some(message) = error.as_deref()
        && !picker_owns_request
    {
        super::super::notices::emit_system_notice(app, SystemSeverity::Error, message);
    }
    app.sdk_inventory.rewind_targets_error = error;
    app.session_picker.reset_turn_navigation();
    crate::app::slash::sync_with_cursor(app);
}

fn refresh_session_snapshots(app: &mut App) {
    crate::app::config::refresh_mcp_snapshot(app);
    crate::app::session::runtime::request_status_snapshot_refresh(app);
    crate::app::session::runtime::request_context_usage_refresh(app);
    crate::app::config::request_settings(app);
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

#[cfg(test)]
mod export_audit_tests;
