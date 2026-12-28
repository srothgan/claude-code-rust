// SPDX-License-Identifier: Apache-2.0

use super::{BlockCache, ToolCallInfo};
use crate::agent::model;

/// Build the shared baseline for unit tests that do not care about tool-specific
/// rendering metadata. Tests should override only the fields relevant to their
/// behavior.
pub(crate) fn tool_call_info(id: &str, status: model::ToolCallStatus) -> ToolCallInfo {
    named_tool_call_info(id, "Read", status)
}

pub(crate) fn named_tool_call_info(
    id: &str,
    name: &str,
    status: model::ToolCallStatus,
) -> ToolCallInfo {
    ToolCallInfo {
        id: id.to_owned(),
        source_message_uuids: Vec::new(),
        title: id.to_owned(),
        sdk_tool_name: name.to_owned(),
        kind: test_tool_kind(name),
        raw_input: None,
        raw_input_bytes: 0,
        locations: Vec::new(),
        output_metadata: None,
        task_metadata: None,
        status,
        content: Vec::new(),
        parent_tool_use_id: None,
        terminal_id: None,
        terminal_command: None,
        terminal_output: None,
        terminal_output_len: 0,
        cache: BlockCache::default(),
        pending_permission: None,
        pending_question: None,
        history: crate::app::ToolCallHistory::Live,
    }
}

pub(crate) fn test_tool_kind(name: &str) -> model::ToolKind {
    match name {
        "Bash" | "PowerShell" => model::ToolKind::Execute,
        "Read" => model::ToolKind::Read,
        _ => model::ToolKind::Other,
    }
}

pub(crate) fn app_with_connection() -> (super::App, crate::agent::client::CommandReceiver) {
    let mut app = super::App::test_default();
    let (connection, rx) = crate::agent::client::AgentConnection::test_channel();
    app.session_runtime.conn = Some(std::rc::Rc::new(connection));
    app.session_runtime.session_id = Some(model::SessionId::new("session-1"));
    (app, rx)
}

pub(crate) fn press(app: &mut super::App, code: crossterm::event::KeyCode) {
    super::handle_terminal_event(
        app,
        crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
            code,
            crossterm::event::KeyModifiers::NONE,
        )),
    );
    // The event loop commits an armed submission after routing the key.
    super::finalize_deferred_submit(app);
}

pub(crate) fn confirm_interaction(app: &mut super::App) {
    super::terminal_runtime::present_interaction(app);
    press(app, crossterm::event::KeyCode::Enter);
}

pub(crate) fn deliver_update(app: &mut super::App, update: model::SessionUpdate) {
    super::handle_client_event(
        app,
        crate::agent::events::ClientEvent::SessionUpdate { session_id: "session-1".into(), update },
    );
}

pub(crate) fn admit_tool(app: &mut super::App, tool: model::ToolCall) {
    deliver_update(app, model::SessionUpdate::ToolCall(tool));
}

pub(crate) fn request_permission(
    app: &mut super::App,
    request: model::RequestPermissionRequest,
) -> tokio::sync::oneshot::Receiver<model::RequestPermissionResponse> {
    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
    super::handle_client_event(
        app,
        crate::agent::events::ClientEvent::PermissionRequest {
            session_id: request.session_id.to_string(),
            request,
            response_tx,
        },
    );
    response_rx
}

pub(crate) fn permission_options(prefix: &str) -> Vec<model::PermissionOption> {
    use model::PermissionOptionKind::{AllowAlways, AllowOnce, RejectOnce};
    [("once", AllowOnce), ("always", AllowAlways), ("deny", RejectOnce)]
        .into_iter()
        .map(|(suffix, kind)| {
            model::PermissionOption::new(
                format!("{prefix}-{suffix}"),
                format!("{prefix} {suffix}"),
                kind,
            )
        })
        .collect()
}

pub(crate) fn assert_permission_response(
    receiver: &mut tokio::sync::oneshot::Receiver<model::RequestPermissionResponse>,
    id: &str,
) {
    assert_eq!(
        receiver.try_recv().expect("permission response").outcome,
        model::RequestPermissionOutcome::Selected(model::SelectedPermissionOutcome::new(id)),
    );
}

pub(crate) fn assert_pending<T>(receiver: &mut tokio::sync::oneshot::Receiver<T>) {
    assert!(matches!(receiver.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
}

pub(crate) fn set_tool_scope(app: &mut super::App, id: &str, scope: super::ToolCallScope) {
    let (mi, bi) = app.lookup_tool_call(id).expect("indexed fixture tool");
    let tool = app.tool_call_at_mut(mi, bi).expect("fixture tool");
    match scope {
        super::ToolCallScope::MainAgent => tool.parent_tool_use_id = None,
        super::ToolCallScope::SubagentRoot => {
            tool.sdk_tool_name = "Agent".into();
            tool.parent_tool_use_id = None;
        }
        super::ToolCallScope::SubagentChild { parent_tool_use_id } => {
            tool.parent_tool_use_id = Some(parent_tool_use_id);
        }
    }
}

pub(crate) struct EventClock {
    start: std::time::Instant,
    _scope: super::input::clock::EventTime,
}

impl EventClock {
    pub(crate) fn new() -> Self {
        let start = std::time::Instant::now();
        let scope = super::input::clock::EventTime::enter(start, start);
        Self { start, _scope: scope }
    }

    pub(crate) fn at(&self, seconds: u64) -> std::time::Instant {
        self.at_millis(seconds * 1000)
    }

    pub(crate) fn at_millis(&self, millis: u64) -> std::time::Instant {
        let now = self.start + std::time::Duration::from_millis(millis);
        super::input::clock::EventTime::set(now);
        now
    }
}

pub(crate) fn welcome_lifecycle_app(
    now: std::time::Instant,
    ready: bool,
    motion: Option<bool>,
) -> (super::App, super::HistoryOutputId) {
    use super::{App, AppStatus, ChatMessage, HistoryOutputId, MessageBlock};
    let mut app = App::test_default();
    app.seed_status(if ready { AppStatus::Ready } else { AppStatus::Connecting });
    app.terminal_lifecycle = super::TerminalLifecycleState::Running(super::SurfaceMode::Chat);
    app.chat_render.observe_terminal_size(120, 34);
    if ready {
        app.startup.mark_connected(now);
    }
    app.config.snapshot = motion.map(|reduced| {
        crate::agent::settings::SettingsSnapshot::test_value(
            "prefersReducedMotion",
            serde_json::json!(reduced),
        )
    });
    let message = ChatMessage::welcome(
        "8.6.4",
        ready.then_some("Orchid"),
        "/garden",
        ready.then_some("sid-47"),
    );
    let MessageBlock::Welcome(block) = &message.blocks[0] else {
        panic!("welcome fixture");
    };
    let id = HistoryOutputId::Block(block.id);
    app.push_message_tracked(message);
    (app, id)
}

pub(crate) fn output_region<'a>(
    rows: &'a crate::ui::rows::inline_chat::SerializedLiveRows,
    id: &super::HistoryOutputId,
) -> (&'a crate::ui::rows::inline_chat::LiveRowSegment, Vec<String>) {
    let segment = rows
        .segments()
        .iter()
        .find(|segment| segment.ids.contains(id))
        .expect("target output identity");
    let text = rows
        .segment_rows(segment)
        .expect("target output region")
        .iter()
        .map(ToString::to_string)
        .collect();
    (segment, text)
}

/// Compare the artwork independently of metadata and without fixing its glyphs.
pub(crate) fn welcome_art(region: &[String]) -> Vec<String> {
    let start = region.iter().position(|row| row.contains("Version:")).expect("version field");
    let column = region[start].find("Version:").expect("version label");
    region[start..]
        .iter()
        .map(|row| row.chars().take(column).collect::<String>())
        .map(|row| row.trim_end().to_owned())
        .filter(|row| !row.is_empty())
        .collect()
}

/// Deterministic incompressible RGBA fixture shared by the size-policy and error/retry owners.
pub(crate) fn clipboard_noise(width: usize, height: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_u32;
    (0..width * height * 4)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[1]
        })
        .collect()
}

pub(crate) fn session_connection(
    session: &str,
    directory: &std::path::Path,
) -> crate::agent::events::ClientEvent {
    crate::agent::events::ClientEvent::Connected {
        origin: crate::agent::events::SessionOrigin::Uncorrelated,
        session_id: session.into(),
        cwd: directory.to_string_lossy().into_owned(),
        current_model: model::CurrentModel::new("fixture-model", "fixture-model", "Fixture model")
            .authoritative(true),
        available_models: vec![],
        mode: None,
        fast_mode_state: model::FastModeState::Off,
        fast_mode_disabled_reason: None,
        ultracode: None,
        history_updates: vec![],
    }
}

pub(crate) fn session_replacement(
    session: &str,
    directory: &std::path::Path,
    history: Vec<model::SessionUpdate>,
    restored_input: Option<&str>,
) -> crate::agent::events::ClientEvent {
    crate::agent::events::ClientEvent::SessionReplaced {
        origin: crate::agent::events::SessionOrigin::Uncorrelated,
        session_id: session.into(),
        cwd: directory.to_string_lossy().into_owned(),
        current_model: model::CurrentModel::new("fixture-model", "fixture-model", "Fixture model")
            .authoritative(true),
        available_models: vec![],
        mode: None,
        fast_mode_state: model::FastModeState::Off,
        fast_mode_disabled_reason: None,
        ultracode: None,
        history_updates: history,
        restored_input: restored_input.map(str::to_owned),
    }
}

pub(crate) fn drain_session_refreshes(
    rx: &mut crate::agent::client::CommandReceiver,
    session: &str,
) {
    use crate::agent::wire::BridgeCommand;
    while let Ok(envelope) = rx.try_recv() {
        assert!(matches!(envelope.command,
            BridgeCommand::GetMcpSnapshot { session_id }
            | BridgeCommand::GetStatusSnapshot { session_id }
            | BridgeCommand::GetContextUsage { session_id }
            | BridgeCommand::InspectSettings { session_id, .. } if session_id == session));
    }
}

pub(crate) fn expect_session_prompt(
    rx: &mut crate::agent::client::CommandReceiver,
    session: &str,
    text: &str,
    images: &[super::platform::clipboard_image::ImageAttachment],
    pastes: &[String],
) -> String {
    use crate::agent::wire::BridgeCommand;
    let BridgeCommand::Prompt { session_id, message_uuid, chunks, inline_pastes, .. } =
        rx.try_recv().expect("explicit prompt").command
    else {
        panic!("expected Prompt");
    };
    assert_eq!(session_id, session);
    assert_eq!(inline_pastes, pastes);
    assert_eq!(chunks.len(), images.len() + 1);
    assert_eq!(
        chunks.iter().filter(|c| c.kind == "text").map(|c| &c.value).collect::<Vec<_>>(),
        [&serde_json::json!(text)]
    );
    let actual: Vec<_> = chunks.iter().filter(|c| c.kind == "image").collect();
    assert_eq!(actual.len(), images.len());
    for (got, expected) in actual.into_iter().zip(images) {
        assert_eq!(got.value["data"], expected.data);
        assert_eq!(got.value["mime_type"], expected.mime_type);
    }
    drain_session_refreshes(rx, session);
    message_uuid
}

pub(crate) fn session_image() -> super::platform::clipboard_image::ImageAttachment {
    super::platform::clipboard_image::ImageAttachment {
        data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aN1sAAAAASUVORK5CYII=".into(),
        mime_type: "image/png".into(),
    }
}

pub(crate) fn source_chunk(source: &str, uuid: &str, user: bool) -> model::SessionUpdate {
    let chunk =
        model::ContentChunk::new(model::ContentBlock::Text(model::TextContent::new(source)))
            .source_message_uuid(Some(uuid.into()));
    if user {
        model::SessionUpdate::UserMessageChunk(chunk)
    } else {
        model::SessionUpdate::AgentMessageChunk(chunk)
    }
}

pub(crate) fn transcript_region(app: &mut super::App, index: usize) -> String {
    let rows = crate::ui::rows::inline_chat::serialize_live_rows_now(
        app,
        100,
        &std::collections::BTreeSet::new(),
    );
    rows.segments()
        .iter()
        .filter(|s| s.msg_idx == index)
        .flat_map(|s| rows.segment_rows(s).unwrap())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn insert_fixture_images(
    input: &mut crate::app::InputState,
    images: &[crate::app::platform::clipboard_image::ImageAttachment],
) {
    let cursor = input.cursor();
    let source = input.lines().join("\n");
    let mut offset = 0;
    for (i, image) in images.iter().enumerate() {
        let label = format!("[Image #{}]", i + 1);
        let pos = offset + source[offset..].find(&label).unwrap();
        let row = source[..pos].matches('\n').count();
        let col = source[..pos].rsplit('\n').next().unwrap().chars().count();
        input.replace_text((row, col), (row, col + label.len()), "");
        input.insert_parts([crate::app::input::InputYankPart::Image(image.clone())]);
        offset = pos + label.len();
    }
    input.set_cursor(cursor.0, cursor.1);
}

pub(crate) fn start_prompt(app: &mut super::App, uuid: &str) {
    super::events::handle_client_event(
        app,
        crate::agent::events::ClientEvent::UserMessageStarted {
            session_id: app.session_runtime.session_id.as_ref().unwrap().to_string(),
            message_uuid: uuid.to_owned(),
            source: crate::agent::types::UserMessageStartSource::CommandLifecycle,
        },
    );
}

pub(crate) fn rewind_request(app: &super::App) -> String {
    match &app.sdk_inventory.rewind {
        crate::app::state::RewindInventory::Loading { request_id, .. } => request_id.clone(),
        _ => "obsolete".to_owned(),
    }
}

pub(crate) fn command_request(app: &super::App) -> String {
    use crate::app::state::PendingCommand;
    match &app.pending_command {
        Some(
            PendingCommand::Control { request_id, .. }
            | PendingCommand::AddDirectory { request_id, .. }
            | PendingCommand::Reload { request_id }
            | PendingCommand::Rewind { request_id, .. }
            | PendingCommand::NewSession { request_id, .. },
        ) => request_id.clone(),
        _ => panic!("missing pending command"),
    }
}

pub(crate) fn acknowledge_control(app: &mut super::App) {
    let request_id = command_request(app);
    let session_id = app.session_runtime.session_id.as_ref().unwrap().to_string();
    crate::app::handle_client_event(
        app,
        crate::agent::events::ClientEvent::ControlSettled { session_id, request_id },
    );
}
