// SPDX-License-Identifier: Apache-2.0

//! Bridge event dispatch: routes incoming `BridgeEvent` envelopes to appropriate
//! `ClientEvent` messages, and handles permission request/response forwarding.

use crate::agent::client::AgentConnection;
use crate::agent::error_handling::parse_turn_error_class;
use crate::agent::events::{ClientEvent, SessionOrigin};
use crate::agent::model;
use crate::agent::types;
use crate::agent::wire::EventEnvelope;
use crate::support::error::AppError;
use tokio::sync::mpsc;

use super::bridge_lifecycle::emit_connection_failed;
use super::type_converters::{
    convert_account_info, convert_mode_state, map_available_models, map_permission_request,
    map_question_request, map_rewind_result, map_session_update, map_user_dialog_request,
};

struct ConnectedEventData {
    origin: SessionOrigin,
    session_id: String,
    cwd: String,
    current_model: types::CurrentModel,
    available_models: Vec<types::AvailableModel>,
    mode: Option<types::ModeState>,
    fast_mode_state: types::FastModeState,
    fast_mode_disabled_reason: Option<String>,
    ultracode: Option<model::UltracodeState>,
    history_updates: Option<Vec<types::SessionUpdate>>,
}

#[allow(clippy::too_many_lines)]
pub(super) async fn handle_bridge_event(
    event_tx: &mpsc::Sender<ClientEvent>,
    connection: &AgentConnection,
    connected_once: &mut bool,
    envelope: EventEnvelope,
) {
    let EventEnvelope { request_id, event } = envelope;
    let origin = |source: Option<String>| match (source, request_id.clone()) {
        (Some(session_id), Some(operation_id)) => {
            Some(SessionOrigin::Resume(crate::agent::events::SessionResume {
                session_id,
                operation_id,
            }))
        }
        (None, Some(id)) => Some(SessionOrigin::Command(id)),
        (None, None) => Some(SessionOrigin::Uncorrelated),
        (Some(_), None) => None,
    };
    match event {
        crate::agent::wire::BridgeEvent::Connected {
            resume_source_id,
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
            let Some(origin) = origin(resume_source_id) else {
                return;
            };
            handle_connected_event(
                event_tx,
                connected_once,
                ConnectedEventData {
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
                },
            )
            .await;
        }
        crate::agent::wire::BridgeEvent::AuthRequired { method_name, method_description } => {
            let _ =
                event_tx.send(ClientEvent::AuthRequired { method_name, method_description }).await;
        }
        crate::agent::wire::BridgeEvent::ConnectionFailed { message, startup_failure } => {
            emit_connection_failed(
                event_tx,
                crate::agent::events::ConnectionFailure { message, startup_failure, request_id },
                AppError::BridgeSdkFailure,
            )
            .await;
        }
        crate::agent::wire::BridgeEvent::SessionUpdate { session_id, update } => {
            if let Some(update) = map_session_update(update) {
                let _ = event_tx.send(ClientEvent::SessionUpdate { session_id, update }).await;
            }
        }
        crate::agent::wire::BridgeEvent::BtwResult {
            session_id,
            btw_id,
            question,
            answer,
            metadata,
        } => {
            let _ = event_tx
                .send(ClientEvent::BtwResult { session_id, btw_id, question, answer, metadata })
                .await;
        }
        crate::agent::wire::BridgeEvent::BtwFailed { session_id, btw_id, question, error } => {
            let _ =
                event_tx.send(ClientEvent::BtwFailed { session_id, btw_id, question, error }).await;
        }
        crate::agent::wire::BridgeEvent::PermissionRequest { session_id, request } => {
            handle_permission_request_event(event_tx, connection, session_id, request).await;
        }
        crate::agent::wire::BridgeEvent::QuestionRequest { session_id, request } => {
            handle_question_request_event(event_tx, connection, session_id, request).await;
        }
        crate::agent::wire::BridgeEvent::UserDialogRequest { session_id, request } => {
            handle_user_dialog_request_event(event_tx, connection, session_id, request).await;
        }
        crate::agent::wire::BridgeEvent::InteractionCancelled { session_id, interaction_id } => {
            let _ = event_tx
                .send(ClientEvent::InteractionCancelled { session_id, interaction_id })
                .await;
        }
        crate::agent::wire::BridgeEvent::ElicitationRequest { session_id, request } => {
            handle_elicitation_request_event(event_tx, &session_id, request).await;
        }
        crate::agent::wire::BridgeEvent::ElicitationSettled { session_id, settlement } => {
            let _ = event_tx
                .send(ClientEvent::McpElicitationSettled {
                    session_id,
                    request_id: settlement.request_id,
                    session_closing: settlement.session_closing,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::McpAuthRedirect { session_id, redirect } => {
            let _ = event_tx.send(ClientEvent::McpAuthRedirect { session_id, redirect }).await;
        }
        crate::agent::wire::BridgeEvent::McpOperationError { session_id, error } => {
            let _ = event_tx
                .send(ClientEvent::McpOperationError { session_id, request_id, error })
                .await;
        }
        crate::agent::wire::BridgeEvent::McpSetServersResult { session_id, result } => {
            if let Some(request_id) = request_id {
                let _ = event_tx
                    .send(ClientEvent::McpSetServersResult { session_id, request_id, result })
                    .await;
            }
        }
        crate::agent::wire::BridgeEvent::QueuedSendStatus { session_id, message_uuid, status } => {
            let _ = event_tx
                .send(ClientEvent::QueuedSendStatus {
                    session_id,
                    message_uuid,
                    request_id,
                    status,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::UserMessageQueued { session_id, message_uuid } => {
            let _ =
                event_tx.send(ClientEvent::UserMessageQueued { session_id, message_uuid }).await;
        }
        crate::agent::wire::BridgeEvent::UserMessageStarted {
            session_id,
            message_uuid,
            source,
        } => {
            let _ = event_tx
                .send(ClientEvent::UserMessageStarted { session_id, message_uuid, source })
                .await;
        }
        crate::agent::wire::BridgeEvent::UserMessageRejected {
            session_id,
            message_uuid,
            reason,
        } => {
            let _ = event_tx
                .send(ClientEvent::UserMessageRejected { session_id, message_uuid, reason })
                .await;
        }
        crate::agent::wire::BridgeEvent::TurnInterruptReceipt {
            session_id,
            still_queued,
            error,
            withdrawn,
        } => {
            if let Some(request_id) = request_id {
                let _ = event_tx
                    .send(ClientEvent::TurnInterruptReceipt {
                        session_id,
                        request_id,
                        still_queued,
                        error,
                        withdrawn,
                    })
                    .await;
            }
        }
        crate::agent::wire::BridgeEvent::TurnComplete {
            session_id,
            queued_turn_count,
            terminal_reason,
        } => {
            let _ = event_tx
                .send(ClientEvent::TurnComplete { session_id, queued_turn_count, terminal_reason })
                .await;
        }
        crate::agent::wire::BridgeEvent::TurnError {
            session_id,
            message,
            queued_turn_count,
            error_kind,
            api_error_status,
            terminal_reason,
            ..
        } => {
            if let Some(class) = error_kind.as_deref().and_then(parse_turn_error_class) {
                let _ = event_tx
                    .send(ClientEvent::TurnErrorClassified {
                        session_id,
                        message,
                        class,
                        queued_turn_count,
                        api_error_status,
                        terminal_reason,
                    })
                    .await;
            } else {
                let _ = event_tx
                    .send(ClientEvent::TurnError {
                        session_id,
                        message,
                        queued_turn_count,
                        api_error_status,
                        terminal_reason,
                    })
                    .await;
            }
        }
        crate::agent::wire::BridgeEvent::ControlSettled { session_id } => {
            if let Some(request_id) = request_id {
                let _ = event_tx.send(ClientEvent::ControlSettled { session_id, request_id }).await;
            }
        }
        crate::agent::wire::BridgeEvent::SlashError { session_id, message } => {
            let _ = event_tx
                .send(ClientEvent::SlashCommandError {
                    request_id,
                    session_id: Some(session_id),
                    message,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::SessionTitleResult { session_id, error } => {
            if let Some(request_id) = request_id {
                let _ = event_tx
                    .send(ClientEvent::SessionTitleResult { session_id, request_id, error })
                    .await;
            }
        }
        crate::agent::wire::BridgeEvent::SessionResumeFailed { session_id, message } => {
            if let Some(operation_id) = request_id {
                let _ = event_tx
                    .send(ClientEvent::SessionResumeFailed { session_id, operation_id, message })
                    .await;
            } else {
                tracing::error!(
                    target: crate::logging::targets::BRIDGE_PROTOCOL,
                    event_name = "session_resume_failure_missing_request_id",
                    message = "session resume failure omitted its required request id",
                    outcome = "failure",
                    session_id,
                );
            }
        }
        crate::agent::wire::BridgeEvent::PluginInventory { session_id, plugins } => {
            let _ = event_tx.send(ClientEvent::PluginInventory { session_id, plugins }).await;
        }
        crate::agent::wire::BridgeEvent::RuntimeReloadCompleted {
            session_id,
            error_count,
            reconciliation_error,
        } => {
            let _ = event_tx
                .send(ClientEvent::RuntimeReloadCompleted {
                    session_id,
                    request_id,
                    error_count,
                    reconciliation_error,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::RuntimeReloadHeld {
            session_id,
            cache_impact,
            error_count,
        } => {
            let _ = event_tx
                .send(ClientEvent::RuntimeReloadHeld {
                    session_id,
                    request_id,
                    cache_impact,
                    error_count,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::RuntimeReloadFailed { session_id, message } => {
            let _ = event_tx
                .send(ClientEvent::RuntimeReloadFailed { session_id, request_id, message })
                .await;
        }
        crate::agent::wire::BridgeEvent::SkillsAndStylesReloaded {
            session_id,
            skills,
            output_styles,
        } => {
            let _ = event_tx
                .send(ClientEvent::SkillsAndStylesReloaded {
                    request_id,
                    session_id,
                    skills,
                    output_styles,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::SkillsAndStylesReloadExpired { session_id, after_ms } => {
            let _ = event_tx
                .send(ClientEvent::SkillsAndStylesReloadExpired {
                    request_id,
                    session_id,
                    after_ms,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::SessionReplaced {
            resume_source_id,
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
            let Some(origin) = origin(resume_source_id) else {
                return;
            };
            let history_updates = history_updates
                .unwrap_or_default()
                .into_iter()
                .filter_map(map_session_update)
                .collect();
            let _ = event_tx
                .send(ClientEvent::SessionReplaced {
                    origin,
                    session_id: model::SessionId::new(session_id),
                    cwd,
                    current_model,
                    available_models: map_available_models(available_models),
                    mode: mode.map(convert_mode_state),
                    fast_mode_state,
                    fast_mode_disabled_reason,
                    ultracode,
                    history_updates,
                    restored_input,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::SessionsListFailed { message } => {
            let _ = event_tx.send(ClientEvent::SessionListing(Err(message))).await;
        }
        crate::agent::wire::BridgeEvent::SessionsListed { sessions } => {
            let _ = event_tx.send(ClientEvent::SessionListing(Ok(sessions))).await;
        }
        crate::agent::wire::BridgeEvent::Initialized { .. } => {}
        crate::agent::wire::BridgeEvent::SettingsResult { session_id, result } => {
            let _ = event_tx
                .send(ClientEvent::SettingsResultReceived { session_id, request_id, result })
                .await;
        }
        crate::agent::wire::BridgeEvent::StatusSnapshot { session_id, account } => {
            let _ = event_tx
                .send(ClientEvent::StatusSnapshotReceived {
                    session_id,
                    account: convert_account_info(account),
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::ContextUsage { session_id, percentage, breakdown } => {
            if let Some(request_id) = request_id {
                let _ = event_tx
                    .send(ClientEvent::ContextUsageReceived {
                        request_id,
                        session_id,
                        percentage,
                        breakdown,
                    })
                    .await;
            }
        }
        crate::agent::wire::BridgeEvent::UsageSnapshot { session_id, snapshot, error } => {
            if let Some(request_id) = request_id {
                let _ = event_tx
                    .send(ClientEvent::StructuredUsageReceived {
                        request_id,
                        session_id,
                        snapshot,
                        error,
                    })
                    .await;
            }
        }
        crate::agent::wire::BridgeEvent::SubagentsListed { session_id, agent_ids, error } => {
            let _ =
                event_tx.send(ClientEvent::SubagentsListed { session_id, agent_ids, error }).await;
        }
        crate::agent::wire::BridgeEvent::SubagentMessages {
            session_id,
            agent_id,
            messages,
            error,
        } => {
            let _ = event_tx
                .send(ClientEvent::SubagentMessagesReceived {
                    session_id,
                    agent_id,
                    request_id,
                    messages,
                    error,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::SubagentStopResult {
            session_id,
            task_id,
            run_id,
            error,
        } => {
            let _ = event_tx
                .send(ClientEvent::SubagentStopResult {
                    session_id,
                    task_id,
                    run_id,
                    request_id,
                    error,
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::SessionHistoryExport {
            session_id,
            updates,
            last,
            omitted_updates,
            error,
        } => {
            let received = updates.len();
            let updates: Vec<_> = updates.into_iter().filter_map(map_session_update).collect();
            let unmapped_updates = u64::try_from(received - updates.len()).unwrap_or(u64::MAX);
            let _ = event_tx
                .send(ClientEvent::SessionHistoryChunk {
                    session_id,
                    chunk: crate::agent::events::HistoryChunk {
                        request_id,
                        updates,
                        last,
                        omitted_updates,
                        unmapped_updates,
                        error,
                    },
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::RewindTargets { session_id, targets, error } => {
            if let Some(request_id) = request_id {
                let _ = event_tx
                    .send(ClientEvent::RewindTargetsReceived {
                        request_id,
                        session_id,
                        targets,
                        error,
                    })
                    .await;
            }
        }
        crate::agent::wire::BridgeEvent::RewindResult {
            session_id,
            restore_mode,
            status,
            file_result,
            message,
        } => {
            let _ = event_tx
                .send(ClientEvent::RewindResultReceived {
                    request_id,
                    result: map_rewind_result(
                        session_id,
                        restore_mode,
                        status,
                        file_result,
                        message,
                    ),
                })
                .await;
        }
        crate::agent::wire::BridgeEvent::McpSnapshot {
            session_id,
            servers,
            auth_capabilities,
            source,
            error,
        } => {
            let _ = event_tx
                .send(ClientEvent::McpSnapshotReceived {
                    request_id,
                    session_id,
                    servers,
                    auth_capabilities,
                    source,
                    error,
                })
                .await;
        }
    }
}

async fn handle_connected_event(
    event_tx: &mpsc::Sender<ClientEvent>,
    connected_once: &mut bool,
    event: ConnectedEventData,
) {
    let mode = event.mode.map(convert_mode_state);
    let history_updates = event
        .history_updates
        .unwrap_or_default()
        .into_iter()
        .filter_map(map_session_update)
        .collect();
    // The bridge explicitly chooses connected or session_replaced for a resume.
    // Only the app can accept the operation. A stale reply must not classify
    // the next initial connection as a replacement.
    if *connected_once && event.origin == SessionOrigin::Uncorrelated {
        let _ = event_tx
            .send(ClientEvent::SessionReplaced {
                origin: event.origin,
                session_id: model::SessionId::new(event.session_id),
                cwd: event.cwd,
                current_model: event.current_model,
                available_models: map_available_models(event.available_models),
                mode,
                fast_mode_state: event.fast_mode_state,
                fast_mode_disabled_reason: event.fast_mode_disabled_reason,
                ultracode: event.ultracode,
                history_updates,
                restored_input: None,
            })
            .await;
    } else {
        if event.origin == SessionOrigin::Uncorrelated {
            *connected_once = true;
        }
        let _ = event_tx
            .send(ClientEvent::Connected {
                origin: event.origin,
                session_id: model::SessionId::new(event.session_id),
                cwd: event.cwd,
                current_model: event.current_model,
                available_models: map_available_models(event.available_models),
                mode,
                fast_mode_state: event.fast_mode_state,
                fast_mode_disabled_reason: event.fast_mode_disabled_reason,
                ultracode: event.ultracode,
                history_updates,
            })
            .await;
    }
}

async fn handle_permission_request_event(
    event_tx: &mpsc::Sender<ClientEvent>,
    connection: &AgentConnection,
    session_id: String,
    request: types::PermissionRequest,
) {
    let (request, tool_call_id) = map_permission_request(&session_id, request);
    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
    if event_tx
        .send(ClientEvent::PermissionRequest {
            session_id: session_id.clone(),
            request,
            response_tx,
        })
        .await
        .is_ok()
    {
        spawn_permission_response_forwarder(
            connection.clone(),
            response_rx,
            session_id,
            tool_call_id,
        );
    } else {
        tracing::error!(
            target: crate::logging::targets::APP_PERMISSION,
            event_name = "permission_request_dispatch_failed",
            message = "failed to dispatch permission request to app event loop",
            outcome = "failure",
            session_id = %session_id,
            tool_call_id = %tool_call_id,
        );
    }
}

async fn handle_question_request_event(
    event_tx: &mpsc::Sender<ClientEvent>,
    connection: &AgentConnection,
    session_id: String,
    request: types::QuestionRequest,
) {
    let (request, tool_call_id) = map_question_request(&session_id, request);
    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
    if event_tx
        .send(ClientEvent::QuestionRequest { session_id: session_id.clone(), request, response_tx })
        .await
        .is_ok()
    {
        spawn_question_response_forwarder(
            connection.clone(),
            response_rx,
            session_id,
            tool_call_id,
        );
    } else {
        tracing::error!(
            target: crate::logging::targets::APP_PERMISSION,
            event_name = "question_request_dispatch_failed",
            message = "failed to dispatch question request to app event loop",
            outcome = "failure",
            session_id = %session_id,
            tool_call_id = %tool_call_id,
        );
    }
}

async fn handle_user_dialog_request_event(
    event_tx: &mpsc::Sender<ClientEvent>,
    connection: &AgentConnection,
    session_id: String,
    request: types::UserDialogRequest,
) {
    let (request, request_id) = map_user_dialog_request(&session_id, request);
    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
    if event_tx
        .send(ClientEvent::UserDialogRequest {
            session_id: session_id.clone(),
            request,
            response_tx,
        })
        .await
        .is_ok()
    {
        spawn_user_dialog_response_forwarder(
            connection.clone(),
            response_rx,
            session_id,
            request_id,
        );
    } else {
        tracing::error!(
            target: crate::logging::targets::APP_PERMISSION,
            event_name = "user_dialog_request_dispatch_failed",
            message = "failed to dispatch user dialog request to app event loop",
            outcome = "failure",
            session_id = %session_id,
            request_id = %request_id,
        );
    }
}

async fn handle_elicitation_request_event(
    event_tx: &mpsc::Sender<ClientEvent>,
    session_id: &str,
    request: types::ElicitationRequest,
) {
    if event_tx
        .send(ClientEvent::McpElicitationRequest { session_id: session_id.to_owned(), request })
        .await
        .is_err()
    {
        tracing::error!(
            target: crate::logging::targets::APP_PERMISSION,
            event_name = "elicitation_request_dispatch_failed",
            message = "failed to dispatch elicitation request to app event loop",
            outcome = "failure",
            session_id = %session_id,
        );
    }
}

fn spawn_permission_response_forwarder(
    connection: AgentConnection,
    response_rx: tokio::sync::oneshot::Receiver<model::RequestPermissionResponse>,
    session_id: String,
    tool_call_id: String,
) {
    tokio::task::spawn_local(async move {
        let Ok(response) = response_rx.await else {
            tracing::warn!(
                target: crate::logging::targets::APP_PERMISSION,
                event_name = "permission_response_abandoned",
                message = "permission response channel closed before bridge forwarding",
                outcome = "dropped",
                session_id = %session_id,
                tool_call_id = %tool_call_id,
            );
            return;
        };
        let outcome = match response.outcome {
            model::RequestPermissionOutcome::Selected(selected) => {
                types::PermissionOutcome::Selected { option_id: selected.option_id.clone() }
            }
            model::RequestPermissionOutcome::Cancelled => types::PermissionOutcome::Cancelled,
        };
        let selected_option = match &outcome {
            types::PermissionOutcome::Selected { option_id } => option_id.clone(),
            types::PermissionOutcome::Cancelled => "cancelled".to_owned(),
        };
        let session_id_for_log = session_id.clone();
        let tool_call_id_for_log = tool_call_id.clone();
        match connection.respond_to_permission(session_id, tool_call_id, outcome).await {
            Ok(()) => {
                tracing::info!(
                    target: crate::logging::targets::APP_PERMISSION,
                    event_name = "permission_response_queued",
                    message = "permission response queued for bridge writing",
                    outcome = "queued",
                    session_id = %session_id_for_log,
                    tool_call_id = %tool_call_id_for_log,
                    selected_option = %selected_option,
                );
            }
            Err(err) => {
                tracing::error!(
                    target: crate::logging::targets::APP_PERMISSION,
                    event_name = "permission_response_enqueue_failed",
                    message = "failed to queue permission response for bridge writing",
                    outcome = "failure",
                    session_id = %session_id_for_log,
                    tool_call_id = %tool_call_id_for_log,
                    selected_option = %selected_option,
                    error = %err,
                );
            }
        }
    });
}

fn spawn_question_response_forwarder(
    connection: AgentConnection,
    response_rx: tokio::sync::oneshot::Receiver<model::RequestQuestionResponse>,
    session_id: String,
    tool_call_id: String,
) {
    tokio::task::spawn_local(async move {
        let Ok(response) = response_rx.await else {
            tracing::warn!(
                target: crate::logging::targets::APP_PERMISSION,
                event_name = "question_response_abandoned",
                message = "question response channel closed before bridge forwarding",
                outcome = "dropped",
                session_id = %session_id,
                tool_call_id = %tool_call_id,
            );
            return;
        };
        let outcome = match response.outcome {
            model::RequestQuestionOutcome::Answered(answered) => types::QuestionOutcome::Answered {
                selected_option_ids: answered.selected_option_ids,
                annotation: answered.annotation,
            },
            model::RequestQuestionOutcome::Cancelled => types::QuestionOutcome::Cancelled,
        };
        let selected_option_count = match &outcome {
            types::QuestionOutcome::Answered { selected_option_ids, .. } => {
                selected_option_ids.len()
            }
            types::QuestionOutcome::Cancelled => 0,
        };
        let session_id_for_log = session_id.clone();
        let tool_call_id_for_log = tool_call_id.clone();
        match connection.respond_to_question(session_id, tool_call_id, outcome).await {
            Ok(()) => {
                tracing::info!(
                    target: crate::logging::targets::APP_PERMISSION,
                    event_name = "question_response_queued",
                    message = "question response queued for bridge writing",
                    outcome = "queued",
                    session_id = %session_id_for_log,
                    tool_call_id = %tool_call_id_for_log,
                    selected_option_count,
                );
            }
            Err(err) => {
                tracing::error!(
                    target: crate::logging::targets::APP_PERMISSION,
                    event_name = "question_response_enqueue_failed",
                    message = "failed to queue question response for bridge writing",
                    outcome = "failure",
                    session_id = %session_id_for_log,
                    tool_call_id = %tool_call_id_for_log,
                    selected_option_count,
                    error = %err,
                );
            }
        }
    });
}

fn spawn_user_dialog_response_forwarder(
    connection: AgentConnection,
    response_rx: tokio::sync::oneshot::Receiver<model::RequestUserDialogResponse>,
    session_id: String,
    request_id: String,
) {
    tokio::task::spawn_local(async move {
        let Ok(response) = response_rx.await else {
            tracing::warn!(
                target: crate::logging::targets::APP_PERMISSION,
                event_name = "user_dialog_response_abandoned",
                message = "user dialog response channel closed before bridge forwarding",
                outcome = "dropped",
                session_id = %session_id,
                request_id = %request_id,
            );
            return;
        };
        let outcome = match response.outcome {
            model::RequestUserDialogOutcome::Selected(selected) => {
                types::UserDialogOutcome::Selected { option_id: selected.option_id }
            }
            model::RequestUserDialogOutcome::Cancelled => types::UserDialogOutcome::Cancelled,
        };
        let selected_option = match &outcome {
            types::UserDialogOutcome::Selected { option_id } => option_id.clone(),
            types::UserDialogOutcome::Cancelled => "cancelled".to_owned(),
        };
        let session_id_for_log = session_id.clone();
        let request_id_for_log = request_id.clone();
        match connection.respond_to_user_dialog(session_id, request_id, outcome).await {
            Ok(()) => {
                tracing::info!(
                    target: crate::logging::targets::APP_PERMISSION,
                    event_name = "user_dialog_response_queued",
                    message = "user dialog response queued for bridge writing",
                    outcome = "queued",
                    session_id = %session_id_for_log,
                    request_id = %request_id_for_log,
                    selected_option = %selected_option,
                );
            }
            Err(err) => {
                tracing::error!(
                    target: crate::logging::targets::APP_PERMISSION,
                    event_name = "user_dialog_response_enqueue_failed",
                    message = "failed to queue user dialog response for bridge writing",
                    outcome = "failure",
                    session_id = %session_id_for_log,
                    request_id = %request_id_for_log,
                    selected_option = %selected_option,
                    error = %err,
                );
            }
        }
    });
}
