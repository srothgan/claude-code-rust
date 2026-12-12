// SPDX-License-Identifier: Apache-2.0

use super::*;
use crate::agent::{client::CommandReceiver, wire::BridgeCommand};
use crate::app::test_support::transcript_region;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

fn key(app: &mut App, code: KeyCode) {
    handle_terminal_event(app, Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

fn no_command(commands: &mut CommandReceiver) {
    assert!(matches!(commands.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
}

fn listed(app: &mut App, entries: &[(&str, &str)]) {
    handle_client_event(
        app,
        ClientEvent::SessionListing(Ok(entries
            .iter()
            .map(|(id, title)| listed_session(id, title))
            .collect())),
    );
}

fn selected(app: &App) -> Option<&str> {
    crate::app::dialogs::session_picker::selected_session(app)
        .map(|session| session.session_id.as_str())
}

fn screen(app: &mut App) -> Vec<String> {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 36)).unwrap();
    terminal.draw(|frame| crate::ui::render_fullscreen_surface(frame, app)).unwrap();
    (1..35)
        .map(|y| (2..138).map(|x| terminal.backend().buffer()[(x, y)].symbol()).collect())
        .collect()
}

fn assert_resume(commands: &mut CommandReceiver, expected: &str) -> String {
    let envelope = commands.try_recv().expect("selected resume command");
    assert!(
        matches!(envelope.command, BridgeCommand::ResumeSession { session_id, .. } if session_id == expected)
    );
    no_command(commands);
    envelope.request_id.expect("correlated resume")
}

#[test]
fn title_results_associate_requested_and_unrelated_sessions_and_never_report_missing_targets_as_success()
 {
    use crate::app::config::{PendingSessionTitleChangeKind, PendingSessionTitleChangeState};
    for generate in [false, true] {
        for target_present in [false, true] {
            let mut app = make_test_app();
            app.config.pending_session_title_change = Some(PendingSessionTitleChangeState {
                session_id: "requested".into(),
                kind: if generate {
                    PendingSessionTitleChangeKind::Generate
                } else {
                    PendingSessionTitleChangeKind::Rename {
                        requested_title: Some("Requested title".into()),
                    }
                },
            });
            app.config.last_error = Some("previous failure".into());
            let mut entries = vec![("unrelated", "Independent title")];
            if target_present {
                entries.push((
                    "requested",
                    if generate { "Generated target title" } else { "Requested title" },
                ));
            }
            listed(&mut app, &entries);
            let actual = app
                .recent_sessions
                .iter()
                .map(|session| (session.session_id.as_str(), session.custom_title.as_deref()))
                .collect::<BTreeMap<_, _>>();
            assert_eq!(actual.get("unrelated"), Some(&Some("Independent title")));
            if target_present {
                assert_eq!(
                    actual.get("requested"),
                    Some(&Some(if generate {
                        "Generated target title"
                    } else {
                        "Requested title"
                    }))
                );
                assert!(app.config.pending_session_title_change.is_none());
                assert!(app.config.last_error.is_none());
                let feedback =
                    app.config.status_message.as_deref().expect("owning surface success");
                if generate {
                    assert!(feedback.to_lowercase().contains("generat"));
                } else {
                    assert!(feedback.contains("Requested title"));
                }
            } else {
                assert!(
                    app.config.status_message.is_none(),
                    "absent target must not report success"
                );
            }
            assert!(app.transcript.messages().is_empty(), "title completion stays out of chat");
        }
    }
}

fn startup_picker(home: &std::path::Path) -> (App, CommandReceiver) {
    use clap::Parser;
    let (mut app, commands) = super::connection_audit::fixture(home);
    app.session_runtime.session_id = None;
    let cli =
        crate::Cli::try_parse_from(["claude-rs", "--resume", "--model", "fixture-model"]).unwrap();
    app.startup = crate::app::state::StartupState::from_cli(&cli);
    app.startup.request_connection();
    assert!(app.startup.mark_connection_started());
    (app, commands)
}

fn assert_first_session(commands: &mut CommandReceiver) {
    let BridgeCommand::CreateSession { resume, continue_session, launch_settings, .. } =
        commands.try_recv().expect("first session").command
    else {
        panic!("expected CreateSession");
    };
    assert_eq!(resume, None);
    assert!(!continue_session);
    assert_eq!(launch_settings.model.as_deref(), Some("fixture-model"), "startup options apply");
    no_command(commands);
}

fn connect(app: &mut App, commands: &mut CommandReceiver, session: &str, cwd: &std::path::Path) {
    let mut event = crate::app::test_support::session_connection(session, cwd);
    let ClientEvent::Connected { resume, .. } = &mut event else { unreachable!() };
    *resume = app.pending_session_resume.clone();
    handle_client_event(app, event);
    crate::app::test_support::drain_session_refreshes(commands, session);
    assert!(app.startup.launch_completed());
    assert_eq!(app.surface_mode, SurfaceMode::Chat);
    assert_eq!(
        app.session_runtime.session_id.as_ref().map(model::SessionId::as_str),
        Some(session)
    );
}

#[test]
fn startup_picker_opens_from_history_alone_and_starts_no_session_before_the_choice() {
    let home = tempfile::tempdir().unwrap();
    let (mut app, mut commands) = startup_picker(home.path());
    listed(&mut app, &[("resume-target", "Visible target title")]);
    assert_eq!(app.surface_mode, SurfaceMode::Fullscreen(FullscreenView::SessionPicker));
    assert_eq!(selected(&app), Some("resume-target"));
    let rows = screen(&mut app);
    let title = rows
        .iter()
        .position(|row| row.contains("Visible target title"))
        .expect("visible session title");
    assert!(rows[title + 1].contains("resume-target"), "title must label its own ID: {rows:?}");
    no_command(&mut commands);
    assert!(!app.startup.launch_completed());
    key(&mut app, KeyCode::Enter);
    assert_resume(&mut commands, "resume-target");
    assert!(!app.startup.launch_completed(), "the launch completes when the pick connects");
    connect(&mut app, &mut commands, "resume-target", home.path());
}

#[test]
fn startup_picker_selection_from_a_sibling_worktree_connects_as_the_only_session() {
    let home = tempfile::tempdir().unwrap();
    let sibling = tempfile::tempdir().unwrap();
    let (mut app, mut commands) = startup_picker(home.path());
    let mut sibling_session = listed_session("sibling-target", "Sibling worktree session");
    sibling_session.cwd = Some(sibling.path().to_string_lossy().into_owned());
    handle_client_event(&mut app, ClientEvent::SessionListing(Ok(vec![sibling_session])));
    no_command(&mut commands);
    key(&mut app, KeyCode::Enter);
    assert_resume(&mut commands, "sibling-target");
    connect(&mut app, &mut commands, "sibling-target", sibling.path());
    no_command(&mut commands);
}

#[test]
fn cancelling_the_startup_picker_starts_one_session_with_the_launch_options() {
    let home = tempfile::tempdir().unwrap();
    let (mut app, mut commands) = startup_picker(home.path());
    listed(&mut app, &[("ignored", "Ignored session")]);
    no_command(&mut commands);
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.surface_mode, SurfaceMode::Chat);
    assert_first_session(&mut commands);
    assert!(!app.startup.launch_completed(), "launch options stay until the session connects");
    connect(&mut app, &mut commands, "first-session", home.path());
}

#[test]
fn an_empty_startup_history_starts_one_session_and_explains_why() {
    let home = tempfile::tempdir().unwrap();
    let (mut app, mut commands) = startup_picker(home.path());
    listed(&mut app, &[]);
    assert_eq!(app.surface_mode, SurfaceMode::Chat);
    let info = app.transcript.messages().iter().find(|message| message.role == MessageRole::System(Some(SystemSeverity::Info)) && message.blocks.iter().any(|block| matches!(block, MessageBlock::Text(text) if text.text.to_lowercase().contains("no recent sessions")))).expect("empty-list explanation");
    let index = app.transcript.messages().iter().position(|message| message.id == info.id).unwrap();
    assert!(transcript_region(&mut app, index).to_lowercase().contains("no recent sessions"));
    assert_first_session(&mut commands);
    connect(&mut app, &mut commands, "first-session", home.path());
}

#[test]
fn failed_startup_listing_and_selection_keep_the_prompt_until_a_confirmed_retry() {
    use crate::app::input::submit::maybe_submit_initial_prompt;
    use clap::Parser;
    let home = tempfile::tempdir().unwrap();
    let (mut app, mut commands) = startup_picker(home.path());
    let cli =
        crate::Cli::try_parse_from(["claude-rs", "--resume", "--", "initial prompt"]).unwrap();
    app.startup = crate::app::state::StartupState::from_cli(&cli);
    app.startup.request_connection();
    assert!(app.startup.mark_connection_started());
    let failed = || ClientEvent::SessionListing(Err("History unavailable".into()));
    handle_client_event(&mut app, failed());
    let rows = screen(&mut app).join("\n");
    assert!(
        rows.contains("History unavailable")
            && rows.contains("Ctrl+R")
            && rows.contains("Esc start new"),
        "{rows}"
    );
    maybe_submit_initial_prompt(&mut app);
    no_command(&mut commands);
    handle_terminal_event(
        &mut app,
        Event::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)),
    );
    assert!(matches!(commands.try_recv().unwrap().command, BridgeCommand::ListSessions));
    listed(&mut app, &[("gone", "Removed session"), ("saved", "Saved session")]);
    handle_client_event(&mut app, failed());
    assert_eq!(selected(&app), Some("gone"));
    key(&mut app, KeyCode::Enter);
    let operation_id = assert_resume(&mut commands, "gone");
    handle_client_event(
        &mut app,
        ClientEvent::SessionResumeFailed {
            session_id: "gone".into(),
            operation_id,
            message: "Session unavailable".into(),
        },
    );
    assert!(app.pending_session_resume.is_none());
    assert!(!app.startup.launch_completed());
    maybe_submit_initial_prompt(&mut app);
    no_command(&mut commands);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    assert_resume(&mut commands, "saved");
    maybe_submit_initial_prompt(&mut app);
    no_command(&mut commands);
    connect(&mut app, &mut commands, "saved-fork", home.path());
    maybe_submit_initial_prompt(&mut app);
    crate::app::test_support::expect_session_prompt(
        &mut commands,
        "saved-fork",
        "initial prompt",
        &[],
        &[],
    );
    assert!(app.startup.take_initial_prompt().is_none());
    no_command(&mut commands);
}

#[test]
fn retry_ignores_late_resume_outcomes_and_preserves_the_active_draft() {
    let home = tempfile::tempdir().unwrap();
    let (mut app, mut commands) = crate::app::test_support::app_with_connection();
    app.input.set_text("unsent draft");
    listed(&mut app, &[("B", "Second session")]);
    let request = |app: &mut App, commands: &mut CommandReceiver| {
        crate::app::dialogs::session_picker::open(app);
        key(app, KeyCode::Enter);
        assert_resume(commands, "B")
    };
    let failure = |id: &str| ClientEvent::SessionResumeFailed {
        session_id: "B".into(),
        operation_id: id.into(),
        message: "Rejected".into(),
    };
    let success = |id: &str, source: &str| {
        let mut event =
            crate::app::test_support::session_replacement("destination", home.path(), vec![], None);
        let ClientEvent::SessionReplaced { resume, .. } = &mut event else { unreachable!() };
        *resume = Some(crate::agent::events::SessionResume {
            session_id: source.into(),
            operation_id: id.into(),
        });
        event
    };
    let first = request(&mut app, &mut commands);
    handle_client_event(&mut app, failure(&first));
    assert!(app.composer_access().can_submit());
    assert_eq!(app.input.text(), "unsent draft");
    let retry = request(&mut app, &mut commands);
    assert_ne!(first, retry);
    for stale in [
        failure(&first),
        success(&first, "B"),
        success(&retry, "other"),
        ClientEvent::SlashCommandError { session_id: None, message: "unknown session".into() },
    ] {
        handle_client_event(&mut app, stale);
        assert_eq!(app.pending_resume_operation_id(), Some(retry.as_str()));
        assert_eq!(app.session_runtime.session_id.as_ref().unwrap().as_str(), "session-1");
        assert_eq!(app.input.text(), "unsent draft");
        assert!(!app.composer_access().can_submit());
        no_command(&mut commands);
    }
    handle_client_event(&mut app, success(&retry, "B"));
    assert!(app.pending_session_resume.is_none());
    assert_eq!(app.session_runtime.session_id.as_ref().unwrap().as_str(), "destination");
}

fn open_beta(app: &mut App, filtered: bool) {
    listed(
        app,
        &[
            ("a", "Feature alpha"),
            ("b", "Feature beta"),
            ("c", "Feature gamma"),
            ("hidden", "Other"),
        ],
    );
    crate::app::dialogs::session_picker::open(app);
    if filtered {
        handle_terminal_event(app, Event::Paste("feature".into()));
    }
    key(app, KeyCode::Down);
    assert_eq!(selected(app), Some("b"));
}

#[test]
fn list_refresh_preserves_selected_identity_and_reuses_the_picker_after_removal_and_empty_results()
{
    for filtered in [false, true] {
        for activate_preserved in [false, true] {
            let (mut app, mut commands) = app_with_bridge_connection();
            open_beta(&mut app, filtered);
            listed(
                &mut app,
                &[
                    ("c", "Feature gamma"),
                    ("hidden", "Other"),
                    ("a", "Feature alpha"),
                    ("b", "Feature beta renamed"),
                ],
            );
            assert_eq!(selected(&app), Some("b"));
            assert_eq!(app.session_picker.query, if filtered { "feature" } else { "" });
            if activate_preserved {
                key(&mut app, KeyCode::Enter);
                assert_resume(&mut commands, "b");
                continue;
            }
            listed(
                &mut app,
                &[("hidden", "Other"), ("a", "Feature alpha"), ("c", "Feature gamma")],
            );
            assert_eq!(selected(&app), Some("c"));
            if filtered {
                listed(&mut app, &[("hidden", "Other")]);
            } else {
                listed(&mut app, &[]);
            }
            assert!(selected(&app).is_none());
            key(&mut app, KeyCode::Enter);
            assert_eq!(app.surface_mode, SurfaceMode::Fullscreen(FullscreenView::SessionPicker));
            no_command(&mut commands);
            let rows = screen(&mut app);
            assert!(
                rows.iter().any(|row| row.to_lowercase().contains("no")
                    && row.to_lowercase().contains("sessions")),
                "empty picker feedback: {rows:?}"
            );
            listed(&mut app, &[("new", "Feature new")]);
            assert_eq!(selected(&app), Some("new"));
            key(&mut app, KeyCode::Enter);
            assert_resume(&mut commands, "new");
        }
    }
}

fn target() -> model::RewindTarget {
    model::RewindTarget {
        uuid: "loaded-target".into(),
        first_text: "Loaded source prompt".into(),
        input_text: "Loaded source prompt".into(),
        index: 0,
        previous_assistant_uuid: None,
        resume_anchor_uuid: None,
    }
}

#[test]
fn removing_an_inspected_session_discards_loaded_targets_and_rejects_its_late_response() {
    let (mut app, mut commands) = app_with_bridge_connection();
    listed(&mut app, &[("inspected", "Inspected session")]);
    crate::app::dialogs::session_picker::open(&mut app);
    key(&mut app, KeyCode::Right);
    assert_eq!(
        commands.try_recv().unwrap().command,
        BridgeCommand::GetRewindTargets { session_id: "inspected".into() }
    );
    handle_client_event(
        &mut app,
        ClientEvent::RewindTargetsReceived {
            session_id: "inspected".into(),
            targets: vec![target()],
            error: None,
        },
    );
    assert!(
        screen(&mut app).iter().any(|row| row.contains("Loaded source prompt")),
        "seed a genuinely loaded target"
    );
    listed(&mut app, &[]);
    assert_eq!(app.surface_mode, SurfaceMode::Fullscreen(FullscreenView::SessionPicker));
    assert!(app.session_picker.turn_session_id.is_none());
    key(&mut app, KeyCode::Enter);
    no_command(&mut commands);
    handle_client_event(
        &mut app,
        ClientEvent::RewindTargetsReceived {
            session_id: "inspected".into(),
            targets: vec![target()],
            error: None,
        },
    );
    key(&mut app, KeyCode::Enter);
    no_command(&mut commands);
    assert!(!screen(&mut app).iter().any(|row| row.contains("Loaded source prompt")));
    listed(&mut app, &[("fresh", "Fresh session")]);
    key(&mut app, KeyCode::Enter);
    assert_resume(&mut commands, "fresh");
}

#[test]
fn live_title_changes_retain_the_selected_session_when_an_earlier_filtered_result_disappears() {
    let (mut app, mut commands) = app_with_bridge_connection();
    app.session_runtime.session_id = Some("active".into());
    listed(&mut app, &[("active", "Feature active"), ("chosen", "Feature chosen")]);
    crate::app::dialogs::session_picker::open(&mut app);
    handle_terminal_event(&mut app, Event::Paste("feature".into()));
    key(&mut app, KeyCode::Down);
    assert_eq!(selected(&app), Some("chosen"));
    handle_client_event(
        &mut app,
        ClientEvent::SessionUpdate {
            session_id: "active".into(),
            update: model::SessionUpdate::SessionTitleUpdate(Some("Unrelated title".into())),
        },
    );
    assert_eq!(selected(&app), Some("chosen"));
    assert_eq!(app.session_picker.query, "feature");
    key(&mut app, KeyCode::Enter);
    assert_resume(&mut commands, "chosen");
}

fn history() -> Vec<model::SessionUpdate> {
    vec![
        model::SessionUpdate::UserMessageChunk(model::ContentChunk::new(
            model::ContentBlock::Text(model::TextContent::new("Restored user question")),
        )),
        model::SessionUpdate::AgentMessageChunk(model::ContentChunk::new(
            model::ContentBlock::Text(model::TextContent::new("Restored assistant answer")),
        )),
    ]
}

fn assert_restored_history(app: &mut App) {
    for (role, text) in [
        (MessageRole::User, "Restored user question"),
        (MessageRole::Assistant, "Restored assistant answer"),
    ] {
        let index = app
            .transcript
            .messages()
            .iter()
            .position(|message| {
                message.role == role
                    && message.blocks.iter().any(
                        |block| matches!(block,MessageBlock::Text(content) if content.text==text),
                    )
            })
            .expect("independently supplied history and role");
        assert!(transcript_region(app, index).contains(text));
    }
    assert!(
        !app.transcript
            .messages()
            .iter()
            .any(|message| matches!(message.role, MessageRole::System(_))),
        "resume must not add a confirmation notice"
    );
    assert_no_session_overview_rows(app);
}

#[test]
fn resumed_history_is_rendered_at_its_roles_without_confirmation_or_a_returning_overview() {
    for startup in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = super::connection_audit::fixture(home.path());
        app.set_pending_session_resume("requested".into(), "attempt".into());
        let mut event = if startup {
            let mut event = crate::app::test_support::session_connection("restored", home.path());
            let ClientEvent::Connected { history_updates, .. } = &mut event else { unreachable!() };
            *history_updates = history();
            event
        } else {
            crate::app::test_support::session_replacement("restored", home.path(), history(), None)
        };
        let (ClientEvent::Connected { resume, .. } | ClientEvent::SessionReplaced { resume, .. }) =
            &mut event
        else {
            unreachable!()
        };
        *resume = app.pending_session_resume.clone();
        handle_client_event(&mut app, event);
        assert_eq!(app.status, AppStatus::Ready);
        assert!(app.pending_session_resume.is_none());
        crate::app::test_support::drain_session_refreshes(&mut commands, "restored");
        assert_restored_history(&mut app);
        handle_client_event(
            &mut app,
            ClientEvent::StatusSnapshotReceived {
                session_id: "restored".into(),
                account: model::AccountInfo {
                    email: None,
                    organization: None,
                    subscription_type: Some("Fixture Max".into()),
                    token_source: None,
                    api_key_source: None,
                    api_provider: None,
                },
            },
        );
        assert_restored_history(&mut app);
    }
}
