// SPDX-License-Identifier: Apache-2.0

use super::super::chat_terminal::test_io::TestIo;
use crate::ui::layout_control::LayoutControl;
use std::fmt::Write as _;

fn alignment_fixture(
    tool_first: bool,
) -> (App, crate::app::HistoryOutputId, crate::app::ChatMessageId, crate::app::HistoryOutputId) {
    use crate::app::{
        ChatMessage, HistoryOutputId, ImageAttachmentBlock, MessageBlock, MessageRole, TextBlock,
    };
    let mut app = App::test_default();
    app.input.set_text("DRAFT_ALIGNMENT");
    let user = ChatMessage::new(
        MessageRole::User,
        vec![
            MessageBlock::Text(TextBlock::from_complete("ALPHA_PARAGRAPH\n\nOMEGA_PARAGRAPH")),
            MessageBlock::ImageAttachment(ImageAttachmentBlock::new(2)),
        ],
        None,
    );
    let user_id = HistoryOutputId::Message(user.id);
    app.push_message_tracked(user);
    let mut tool = crate::app::test_support::named_tool_call_info(
        "aligned-tool",
        "Bash",
        crate::agent::model::ToolCallStatus::Completed,
    );
    tool.title = "TOOL_ALIGNMENT".into();
    let mut blocks = vec![
        MessageBlock::Text(TextBlock::from_complete("ASSISTANT_ALIGNMENT")),
        MessageBlock::ToolCall(Box::new(tool)),
    ];
    if tool_first {
        blocks.reverse();
    }
    let assistant = ChatMessage::new(MessageRole::Assistant, blocks, None);
    let assistant_id = assistant.id;
    app.push_message_tracked(assistant);
    let neighbor = ChatMessage::new(
        MessageRole::System(Some(crate::app::SystemSeverity::Info)),
        vec![MessageBlock::Text(TextBlock::from_complete("STATIC_ALIGNMENT"))],
        None,
    );
    let neighbor_id = HistoryOutputId::Message(neighbor.id);
    app.push_message_tracked(neighbor);
    (app, user_id, assistant_id, neighbor_id)
}

fn alignment_position(buffer: &ratatui::buffer::Buffer, region: Rect, needle: &str) -> (u16, u16) {
    let hits: Vec<_> = (region.y..region.bottom())
        .filter_map(|y| {
            let rendered_row =
                (region.x..region.right()).map(|x| buffer[(x, y)].symbol()).collect::<String>();
            rendered_row.find(needle).map(|x| {
                (
                    region.x
                        + u16::try_from(unicode_width::UnicodeWidthStr::width(&rendered_row[..x]))
                            .unwrap(),
                    y,
                )
            })
        })
        .collect();
    assert_eq!(hits.len(), 1, "{needle} must appear once in its actual region");
    hits[0]
}

#[test]
fn submitted_and_assistant_regions_align_with_the_actual_composer_without_background_leaks() {
    use crate::app::HistoryOutputId;
    use crate::ui::rows::inline_chat::serialize_live_rows_now;
    for width in [38, 80] {
        for tool_first in [false, true] {
            let (mut app, user_id, assistant_id, neighbor_id) = alignment_fixture(tool_first);
            let serialized = serialize_live_rows_now(
                &mut app,
                width,
                &BTreeSet::new());
            let live = serialized.rows();
            let surface = ChatTerminalSession::build_composer_surface(&mut app, &mut ComposerCache::default(), width);
            let plan = MutableLayoutPlan::new(live, &surface, 64);
            let area = Rect::new(0, 0, width, 64);
            let (la, _, _, _, ea, _) = plan.areas(area);
            let visible = plan.live_visible_rows(live).to_vec();
            assert_eq!(visible, live, "fixture must keep every target visible");
            let mut terminal = Terminal::new(TestBackend::new(width, 64)).unwrap();
            terminal
                .draw(|frame| {
                    super::render_mutable_frame(frame, &mut app, &surface, plan, &visible, area);
                })
                .unwrap();
            let buffer = terminal.backend().buffer();
            let locate = |region, needle| alignment_position(buffer, region, needle);
            let (composer_x, composer_y) = locate(ea, "DRAFT_ALIGNMENT");
            let background = buffer[(composer_x, composer_y)].bg;
            assert_ne!(background, ratatui::style::Color::Reset);
            let segments = |id: &HistoryOutputId| {
                serialized.segments().iter().filter(|s| s.ids.contains(id)).collect::<Vec<_>>()
            };
            let user_segments = segments(&user_id);
            assert!(!user_segments.is_empty());
            for needle in ["ALPHA_PARAGRAPH", "OMEGA_PARAGRAPH", "[img] 2 images attached"] {
                let (x, y) = locate(la, needle);
                assert_eq!(x, composer_x);
                assert!(
                    user_segments.iter().any(|s| y >= la.y + u16::try_from(s.start_row).unwrap()
                        && y < la.y + u16::try_from(s.end_row).unwrap())
                );
            }
            for segment in &user_segments {
                for y in segment.start_row..segment.end_row {
                    for x in 0..width {
                        assert_eq!(buffer[(x, la.y + u16::try_from(y).unwrap())].bg, background);
                    }
                }
            }
            let (assistant_x, assistant_y) = locate(la, "ASSISTANT_ALIGNMENT");
            assert_eq!(assistant_x, composer_x);
            assert_ne!(buffer[(assistant_x, assistant_y)].bg, background);
            let (_, tool_y) = locate(la, "TOOL_ALIGNMENT");
            let status_x =
                (0..width).find(|x| !buffer[(*x, tool_y)].symbol().trim().is_empty()).unwrap();
            // In a tool-first response the speaker marker precedes the status; the tool's
            // own framed content still begins at the composer column.
            let tool_row = live[usize::from(tool_y - la.y)].to_string();
            let status = tool_row.trim_start_matches([' ', '\u{25cf}']).chars().next().unwrap();
            let actual_status_x = (status_x..width)
                .find(|x| buffer[(*x, tool_y)].symbol() == status.to_string())
                .unwrap();
            assert_eq!(actual_status_x, composer_x);
            let labels = segments(&HistoryOutputId::AssistantLabel(assistant_id));
            assert!(!labels.is_empty());
            assert_eq!(
                (la.y..la.bottom())
                    .flat_map(|y| (0..width).map(move |x| (x, y)))
                    .filter(|&(x, y)| buffer[(x, y)].symbol() == "\u{25cf}")
                    .count(),
                1
            );
            let (nx, ny) = locate(la, "STATIC_ALIGNMENT");
            assert_ne!(buffer[(nx, ny)].bg, background);
            assert!(!segments(&neighbor_id).is_empty());
        }
    }
}

struct SessionFixture {
    session: super::ChatTerminalSession<TestIo>,
    io: TestIo,
    app: App,
}

fn pending_choice(
    f: &mut SessionFixture,
    id: &str,
    options: Vec<crate::agent::model::PermissionOption>,
    display: Option<crate::agent::model::PermissionDisplay>,
) -> tokio::sync::oneshot::Receiver<crate::agent::model::RequestPermissionResponse> {
    use crate::agent::model;
    use crate::app::test_support::{admit_tool, request_permission};
    f.app.session_runtime.session_id = Some("session-1".into());
    f.app.seed_status(AppStatus::Running);
    admit_tool(&mut f.app, model::ToolCall::new(id, id).status(model::ToolCallStatus::InProgress));
    request_permission(
        &mut f.app,
        model::RequestPermissionRequest::new(
            "session-1",
            model::ToolCallUpdate::new(id, model::ToolCallUpdateFields::new()),
            options,
            display,
        ),
    )
}

#[test]
fn conversation_reset_drops_the_visible_permission_and_its_confirmation() {
    use crate::app::test_support::{
        assert_pending, assert_permission_response, deliver_update, permission_options, press,
    };
    use crossterm::event::KeyCode;
    let mut f = SessionFixture::new(92, 24);
    let mut old = pending_choice(&mut f, "write", permission_options("write"), None);
    f.settle();
    assert!(f.live().join("").contains("write once"));
    deliver_update(
        &mut f.app,
        crate::agent::model::SessionUpdate::ConversationReset {
            new_conversation_id: "after-clear".into(),
            trigger: Some("clear".into()),
            timestamp: None,
            user_message_uuid: None,
        },
    );
    assert!(matches!(old.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed)));
    f.settle();
    assert!(!f.io.screen_rows().join("").contains("write once"));
    let mut fresh = pending_choice(&mut f, "write", permission_options("write"), None);
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut fresh);
    f.settle();
    assert!(f.live().join("").contains("write once"));
    press(&mut f.app, KeyCode::Enter);
    assert_permission_response(&mut fresh, "write-once");
}

#[test]
fn permission_choices_appear_only_in_the_inline_controls() {
    use crate::app::test_support::{assert_pending, permission_options, press};
    use crossterm::event::KeyCode;
    let mut f = SessionFixture::new(92, 24);
    let mut options = permission_options("write");
    options.insert(
        1,
        crate::agent::model::PermissionOption::new(
            "session",
            "Allow for session",
            crate::agent::model::PermissionOptionKind::AllowSession,
        ),
    );
    let mut request = pending_choice(&mut f, "write", options, None);
    let choices = ["write once", "Allow for session", "write always", "write deny"];
    for selected in choices {
        f.settle();
        let screen = f.live().join("\n");
        let controls = screen.lines().find(|line| line.contains("▸")).expect("selected option");
        let selection = controls.split_once('▸').unwrap().1.split('·').next().unwrap();
        assert!(selection.contains(selected), "{screen}");
        for choice in choices {
            assert_eq!(screen.matches(choice).count(), 1, "{screen}");
        }
        assert!(screen.contains("enter confirm") && screen.contains("esc reject"), "{screen}");
        assert!(!screen.contains("Enter ·"), "{screen}");
        assert_pending(&mut request);
        press(&mut f.app, KeyCode::Right);
    }
}

#[test]
fn request_switch_hint_tracks_concurrent_permissions() {
    use crate::app::test_support::{assert_permission_response, permission_options, press};
    use crossterm::event::KeyCode;
    let mut f = SessionFixture::new(110, 30);
    let mut first = pending_choice(&mut f, "first", permission_options("first"), None);
    f.settle();
    let screen = f.io.screen_rows().join("");
    assert!(screen.contains("enter confirm") && !screen.contains("↑↓"), "{screen}");
    let mut second = pending_choice(&mut f, "second", permission_options("second"), None);
    f.settle();
    let screen = f.io.screen_rows().join("");
    assert!(screen.contains("↑↓ switch request"), "{screen}");
    press(&mut f.app, KeyCode::Down);
    f.settle();
    press(&mut f.app, KeyCode::Enter);
    assert_permission_response(&mut second, "second-once");
    f.settle();
    let screen = f.io.screen_rows().join("");
    assert!(screen.contains("first once") && !screen.contains("↑↓"), "{screen}");
    press(&mut f.app, KeyCode::Enter);
    assert_permission_response(&mut first, "first-once");
}

#[test]
fn permission_can_be_confirmed_below_a_clipped_tool_preview() {
    use crate::app::test_support::{assert_permission_response, permission_options, press};
    let mut f = SessionFixture::new(72, 12);
    let mut request = pending_choice(&mut f, "preview", permission_options("preview"), None);
    f.app.mutate_tool_call("preview", |tool| {
        tool.content = vec![crate::agent::model::ToolCallContent::from(format!(
            "PREVIEW_START\n{}", "more\n".repeat(12)
        ))];
        Some(())
    });
    f.settle();
    let screen = f.live().join("\n");
    assert!(screen.contains("preview once") && !screen.contains("PREVIEW_START"), "{screen}");
    press(&mut f.app, crossterm::event::KeyCode::Enter);
    assert_permission_response(&mut request, "preview-once");
}

#[test]
fn permission_requires_fresh_input_after_change_failure_and_clipping() {
    use crate::app::input::clock::EventTime;
    use crate::app::test_support::{
        EventClock, assert_pending, assert_permission_response, permission_options, press,
    };
    use crossterm::event::KeyCode;
    let clock = EventClock::new();
    let mut f = SessionFixture::new(48, 16);
    for i in 0..24 {
        f.message(&format!("Earlier message {i}"));
    }
    let mut request = pending_choice(&mut f, "build", permission_options("build"), None);
    let early = clock.at(1);
    clock.at(2);
    f.settle();
    {
        let _delay = EventTime::enter(early, clock.at(3));
        press(&mut f.app, KeyCode::Enter);
    }
    assert_pending(&mut request);
    press(&mut f.app, KeyCode::Right);
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut request);
    f.resize(20, 2);
    assert!(!f.io.screen_rows().join("").contains("build always"));
    clock.at(4);
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut request);
    f.resize(48, 16);
    f.io.fail_on(Some("draw-after"));
    f.app.request_chat_repaint();
    assert!(f.session.update(&mut f.app).is_err());
    clock.at(5);
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut request);
    f.io.fail_on(None);
    f.oldest();
    redraw(&mut f);
    f.settle();
    assert_pending(&mut request);
    assert!(f.app.chat_render.viewport.is_reading());
    assert!(!f.live().join("").contains("build always"));
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut request);
    f.follow();
    let rows = f.io.screen_rows().join(" ");
    assert!(rows.contains("build always"), "{rows}");
    let fresh = clock.at(6);
    clock.at(7);
    f.app.request_chat_repaint();
    f.settle();
    let _delay = EventTime::enter(fresh, clock.at(8));
    press(&mut f.app, KeyCode::Enter);
    assert_permission_response(&mut request, "build-always");
}

#[test]
fn unchecked_permission_and_followup_question_need_separate_visible_answers() {
    use crate::agent::model;
    use crate::app::test_support::{
        assert_pending, assert_permission_response, permission_options, press,
    };
    use crossterm::event::KeyCode;
    let mut f = SessionFixture::new(34, 15);
    let mut options = permission_options("ask");
    options.remove(1);
    let display = model::PermissionDisplay {
        default_to_no: true,
        auto_mode_unchecked: Some(model::UncheckedAction {
            tool_name: "AskUserQuestion".into(),
            input: serde_json::json!({"question":"Deploy to staging?"}),
        }),
        ..Default::default()
    };
    let mut permission = pending_choice(&mut f, "ask", options, Some(display));
    press(&mut f.app, KeyCode::Left);
    f.settle();
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut permission);
    f.resize(34, 24);
    let rows = f.io.screen_rows().join("").replace([' ', '│', '└', '─'], "");
    for part in [
        "Automaticreviewunavailable",
        "onlytothiscall",
        "AskUserQuestion",
        "Deploytostaging?",
        "askonce",
    ] {
        assert!(rows.contains(part), "{part} missing from {rows}");
    }
    press(&mut f.app, KeyCode::Enter);
    assert_permission_response(&mut permission, "ask-once");
    let (response_tx, mut receiver) = tokio::sync::oneshot::channel();
    crate::app::handle_client_event(
        &mut f.app,
        crate::agent::events::ClientEvent::QuestionRequest {
            session_id: "session-1".into(),
            request: model::RequestQuestionRequest::new(
                "session-1",
                model::ToolCallUpdate::new("ask", model::ToolCallUpdateFields::new()),
                model::QuestionPrompt::new(
                    "Deploy?",
                    "Target",
                    false,
                    vec![model::QuestionOption::new("yes", "Staging")],
                ),
                0,
                1,
            ),
            response_tx,
        },
    );
    press(&mut f.app, KeyCode::Char(' '));
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut receiver);
    f.settle();
    assert!(f.io.screen_rows().join(" ").contains("Deploy? · Staging"));
    press(&mut f.app, KeyCode::Enter);
    assert_eq!(
        receiver.try_recv().unwrap().outcome,
        model::RequestQuestionOutcome::Answered(model::AnsweredQuestionOutcome::new(vec![
            "yes".into()
        ]))
    );
}

#[test]
fn replacement_permission_cannot_inherit_a_matching_answer_or_unflushed_frame() {
    use crate::agent::model;
    use crate::app::inline_interactions::finish_frame;
    use crate::app::test_support::{
        assert_pending, assert_permission_response, permission_options, press, request_permission,
    };
    use crossterm::event::KeyCode;
    let mut f = SessionFixture::new(80, 24);
    let mut original = pending_choice(&mut f, "repeat", permission_options("repeat"), None);
    f.settle();
    crate::app::handle_client_event(
        &mut f.app,
        crate::agent::events::ClientEvent::InteractionCancelled {
            session_id: "session-1".into(),
            interaction_id: "repeat".into(),
        },
    );
    assert!(matches!(original.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed)));
    let mut replacement = request_permission(
        &mut f.app,
        model::RequestPermissionRequest::new(
            "session-1",
            model::ToolCallUpdate::new("repeat", model::ToolCallUpdateFields::new()),
            permission_options("repeat"),
            None,
        ),
    );
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut replacement);
    f.session.apply_rebuild(&mut f.app);
    f.session.update(&mut f.app).unwrap();
    assert!(f.io.screen_rows().join("").contains("repeat once"));
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut replacement);
    finish_frame(&mut f.app, false);
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut replacement);
    f.settle();
    press(&mut f.app, KeyCode::Enter);
    assert_permission_response(&mut replacement, "repeat-once");
}

#[test]
fn escape_cancels_permission_without_an_explicit_deny() {
    use crate::app::test_support::{permission_options, press};
    let mut f = SessionFixture::new(40, 10);
    let mut options = permission_options("first");
    options.pop();
    let mut request = pending_choice(&mut f, "first", options, None);
    press(&mut f.app, crossterm::event::KeyCode::Esc);
    assert_eq!(
        request.try_recv().unwrap().outcome,
        crate::agent::model::RequestPermissionOutcome::Cancelled
    );
}

#[test]
fn buffered_enters_cannot_confirm_successive_unpainted_requests() {
    use crate::agent::model;
    use crate::app::test_support::{
        assert_pending, assert_permission_response, permission_options, press,
    };
    use crossterm::event::KeyCode;
    let mut f = SessionFixture::new(80, 24);
    let mut requests =
        ["first", "second"].map(|id| pending_choice(&mut f, id, permission_options(id), None));
    let mut duplicate = crate::app::test_support::request_permission(
        &mut f.app,
        model::RequestPermissionRequest::new(
            "session-1",
            model::ToolCallUpdate::new("first", model::ToolCallUpdateFields::new()),
            permission_options("duplicate"),
            None,
        ),
    );
    assert_permission_response(&mut duplicate, "duplicate-deny");
    for _ in 0..2 {
        press(&mut f.app, KeyCode::Enter);
    }
    for request in &mut requests {
        assert_pending(request);
    }
    f.settle();
    assert!(f.io.screen_rows().join("\n").contains("first once"));
    press(&mut f.app, KeyCode::Enter);
    assert_permission_response(&mut requests[0], "first-once");
    press(&mut f.app, KeyCode::Enter);
    assert_pending(&mut requests[1]);
    f.settle();
    assert!(f.io.screen_rows().join("\n").contains("second once"));
    press(&mut f.app, KeyCode::Enter);
    assert_permission_response(&mut requests[1], "second-once");
}

pub(crate) fn present_interaction(app: &mut App) {
    let mut session = SessionFixture::new(120, 50).session;
    app.chat_render.terminal_width = 120;
    app.chat_render.terminal_height = 50;
    app.chat_render.line_wrap_disabled = true;
    app.request_chat_repaint();
    session.apply_rebuild(app);
    session.update(app).unwrap();
    crate::app::inline_interactions::finish_frame(app, true);
}

impl SessionFixture {
    fn new(width: u16, height: u16) -> Self {
        let io = TestIo::new(width, height);
        let mut app = App::test_default();
        app.chat_render.line_wrap_disabled = true;
        app.chat_render.terminal_width = width;
        app.chat_render.terminal_height = height;
        app.session_runtime.session_id = Some(crate::agent::model::SessionId::new("test-session"));
        Self {
            session: super::ChatTerminalSession {
                terminal: ChatTerminal::with_io(0, io.clone()),
                history: HistoryCommitState::default(),
                preparation: None,
                composer_cache: Box::default(),
                live_rows_cache: None,
                last_drawn_link_ids: Vec::new(),
            },
            io,
            app,
        }
    }

    fn message(&mut self, text: &str) {
        self.app.push_message_tracked(assistant_blocks_message(vec![MessageBlock::Text(
            TextBlock::from_complete(text),
        )]));
    }

    fn settle(&mut self) {
        for _ in 0..1000 {
            self.session.apply_rebuild(&mut self.app);
            self.session
                .update_with_budget(&mut self.app, Some(std::time::Duration::ZERO))
                .unwrap();
            crate::app::inline_interactions::finish_frame(&mut self.app, true);
            if !self.session.has_pending_work() && !self.app.surface_dirty.chat.repaint {
                return;
            }
        }
        panic!("session did not settle");
    }

    fn replay(&mut self) {
        self.app.request_chat_purge_replay_rebuild(
            crate::app::ChatPurgeReplayOptions::terminal_history_out_of_sync(),
        );
    }

    fn resize(&mut self, width: u16, height: u16) {
        self.io.resize(width, height);
        self.app.chat_render.terminal_width = width;
        self.app.chat_render.terminal_height = height;
        self.replay();
        self.settle();
    }

    fn live(&self) -> Vec<String> {
        let area = self.session.terminal.rendered_area();
        self.io.screen_rows()[usize::from(area.y)
            ..usize::from(area.y + self.app.chat_render.live_rows_visible)]
            .to_vec()
    }

    fn history(&self) -> Vec<String> {
        let rows = self.io.transcript();
        let end = rows.len() - self.io.screen_rows().len()
            + usize::from(self.session.terminal.rendered_area().y);
        rows[..end].to_vec()
    }

    fn press(&mut self, code: crossterm::event::KeyCode) {
        press_composer_key(&mut self.app, code, crossterm::event::KeyModifiers::NONE);
        self.settle();
    }

    fn complete_turn(&mut self) {
        crate::app::events::handle_client_event(
            &mut self.app,
            crate::agent::events::ClientEvent::TurnComplete {
                session_id: "test-session".into(),
                queued_turn_count: Some(0),
                terminal_reason: None,
            },
        );
    }
}

fn occurrences(rows: &[String], text: &str) -> usize {
    rows.iter().filter(|row| row.contains(text)).count()
}

#[test]
fn failed_session_draw_restores_canonical_history_only_after_resize_recovery() {
    for resize in [true, false] {
        let mut f = SessionFixture::new(80, 20);
        f.message("PREVIOUS_COMMIT");
        f.app.input.set_text("UNSENT_DRAFT");
        f.settle();
        let confirmed = f.session.history.confirmed_ids().clone();
        f.app.push_message_tracked(assistant_blocks_message(vec![
            MessageBlock::Text(TextBlock::from_complete("NEW_STABLE")),
            MessageBlock::Text(TextBlock::new("MUTABLE_TAIL".into())),
        ]));
        f.app.bind_active_turn_assistant(1);
        f.app.seed_status(AppStatus::Running);
        f.io.take_operations();
        // A completed draw would record its live row count over this sentinel.
        f.app.chat_render.live_rows_visible = u16::MAX;
        if resize {
            f.io.resize_after_draw(60, 20);
        } else {
            f.io.fail_on(Some("draw-after"));
        }
        let outcome = f.session.update(&mut f.app);
        assert!(f.session.history.confirmed_ids().is_subset(&confirmed));
        assert_eq!(
            occurrences(&f.io.transcript(), "NEW_STABLE"),
            1,
            "failure must happen after insertion starts"
        );
        assert_eq!(f.app.chat_render.live_rows_visible, u16::MAX, "failed frame cannot complete");
        assert_eq!(f.app.input.text(), "UNSENT_DRAFT");
        if resize {
            outcome.unwrap();
            // Consume the real requested rebuild after the resize owner reconciles dimensions.
            f.app.chat_render.terminal_width = 60;
            f.settle();
            let transcript = f.io.transcript();
            for text in ["PREVIOUS_COMMIT", "NEW_STABLE", "MUTABLE_TAIL", "UNSENT_DRAFT"] {
                assert_eq!(occurrences(&transcript, text), 1, "{text}: {transcript:?}");
            }
            assert!(f.live().iter().any(|row| row.contains("MUTABLE_TAIL")));
            f.app.request_chat_repaint();
            f.settle();
            assert_eq!(occurrences(&f.io.transcript(), "NEW_STABLE"), 1);
            f.complete_turn();
            f.settle();
            assert!(f.live().iter().all(|row| !row.contains("MUTABLE_TAIL")));
            assert_eq!(occurrences(&f.io.transcript(), "MUTABLE_TAIL"), 1);
        } else {
            let error = outcome.unwrap_err();
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().to_string(),
                "injected draw-after failure"
            );
            // Ordinary writer errors propagate; there is no invented retry workflow.
        }
    }
}

#[test]
fn cooperative_read_preparation_keeps_input_usable_and_delivers_one_preview() {
    use crate::agent::model;
    let mut f = SessionFixture::new(80, 20);
    let mut tool =
        crate::app::test_support::tool_call_info("preview.txt", model::ToolCallStatus::Completed);
    let mut content = String::new();
    for n in 1..=107 {
        writeln!(content, "READ_ROW_{n:03}").unwrap();
    }
    tool.content = vec![model::ToolCallContent::from(content)];
    f.app.push_message_tracked(assistant_blocks_message(vec![MessageBlock::ToolCall(Box::new(
        tool,
    ))]));
    f.replay();
    f.session.apply_rebuild(&mut f.app);
    f.app.surface_dirty.chat.take_repaint();
    let mut edited = false;
    for _ in 0..1000 {
        let control = LayoutControl::with_budget(&|| false, std::time::Duration::ZERO);
        let (excluded, history) = f.session.base_history_excluded_ids();
        let prepared =
            f.session.prepare_rows(&mut f.app, 80, &excluded, history, &control).unwrap();
        if prepared.rows().is_empty() && !f.session.needs_draw(&f.app, &prepared) && !edited {
            crate::app::events::handle_terminal_event(
                &mut f.app,
                crossterm::event::Event::Paste("DRAFT_DURING_PREPARATION".into()),
            );
            crate::app::finalize_pending_paste_event(&mut f.app);
            assert!(f.session.needs_draw(&f.app, &prepared));
            f.session
                .draw_incremental(&mut f.app, super::TerminalSnapshot::new(80, 20), &prepared, None, excluded.clone())
                .unwrap();
            assert_eq!(f.app.input.text(), "DRAFT_DURING_PREPARATION");
            let area = f.session.terminal.rendered_area();
            let composer = f.session.composer_row_counts(&mut f.app, 80);
            let editor_bottom = area.bottom() - composer.footer;
            let editor_top = editor_bottom - composer.editor;
            assert!(
                f.io.screen_rows()[usize::from(editor_top)..usize::from(editor_bottom)]
                    .iter()
                    .any(|s| s.contains("DRAFT_DURING_PREPARATION"))
            );
            assert!(f.session.has_pending_work());
            edited = true;
        } else if f.session.needs_draw(&f.app, &prepared) {
            f.session.draw_incremental(&mut f.app, super::TerminalSnapshot::new(80, 20), &prepared, None, excluded).unwrap();
        }
        if !f.session.has_pending_work() {
            break;
        }
    }
    assert!(edited, "fixture must yield before preview completion");
    assert!(!f.session.has_pending_work());
    let transcript = f.io.transcript();
    let actual: Vec<_> = transcript
        .iter()
        .filter_map(|s| s.split_once("READ_ROW_"))
        .map(|(_, n)| n.trim().parse::<usize>().unwrap())
        .collect();
    assert_eq!(actual, [1, 2, 3, 104, 105, 106, 107]);
    let omissions: Vec<_> = transcript.iter().filter(|s| s.contains("hidden")).collect();
    assert_eq!(omissions.len(), 1);
    assert!(omissions[0].contains("100"));
}

#[test]
fn replay_completion_paints_the_live_suffix_without_another_event() {
    let mut f = SessionFixture::new(60, 20);
    f.message("STABLE_PREFIX");
    f.message("LIVE_RESPONSE");
    f.app.bind_active_turn_assistant(1);
    f.app.seed_status(AppStatus::Running);
    f.replay();
    f.settle();
    assert_eq!(occurrences(&f.io.transcript(), "STABLE_PREFIX"), 1);
    assert_eq!(occurrences(&f.live(), "LIVE_RESPONSE"), 1);
    assert_eq!(occurrences(&f.live(), "STABLE_PREFIX"), 0);
}

#[test]
fn replay_backpressure_delivers_same_id_continuations_in_source_order() {
    let mut f = SessionFixture::new(80, 20);
    f.message("FIRST_ITEM");
    let mut body = String::new();
    for n in 0..70 {
        writeln!(body, "CHUNK_{n:03}").unwrap();
    }
    f.message(&format!("```text\n{body}```"));
    f.message("LAST_ITEM");
    f.replay();
    f.session.apply_rebuild(&mut f.app);
    let mut seen_ids = BTreeSet::new();
    let mut continuation = false;
    for _ in 0..1000 {
        let (excluded, history) = f.session.base_history_excluded_ids();
        let control = LayoutControl::with_budget(&|| false, std::time::Duration::ZERO);
        let rows = f.session.prepare_rows(&mut f.app, 80, &excluded, history, &control).unwrap();
        for segment in rows.segments() {
            for id in &segment.ids {
                if seen_ids.contains(id)
                    && rows.rows().iter().any(|r| line_text(r).contains("CHUNK_"))
                {
                    continuation = true;
                    assert!(!f.session.history.confirmed_ids().contains(id));
                }
                seen_ids.insert(id.clone());
            }
        }
        let mut plan = f.session.prepare_history_flush(&rows, 80, excluded.clone());
        f.session.queue_history_plan(plan.take_action());
        if f.session.terminal.has_pending_history_rows() {
            let blocked = f.session.prepare_rows(&mut f.app, 80, &excluded, history, &control).unwrap();
            assert!(blocked.rows().is_empty());
        }
        f.session.draw_incremental(&mut f.app, super::TerminalSnapshot::new(80, 20), &rows, None, excluded).unwrap();
        if !f.session.has_pending_work() {
            break;
        }
    }
    assert!(continuation, "fixture must deliver one semantic block across chunks");
    assert!(!f.session.has_pending_work());
    let transcript = f.io.transcript();
    let actual: Vec<_> = transcript
        .iter()
        .filter_map(|row| {
            if row.contains("FIRST_ITEM") {
                Some("FIRST_ITEM".to_owned())
            } else if row.contains("LAST_ITEM") {
                Some("LAST_ITEM".to_owned())
            } else {
                row.find("CHUNK_").map(|i| row[i..].trim().to_owned())
            }
        })
        .collect();
    let expected: Vec<_> = std::iter::once("FIRST_ITEM".to_owned())
        .chain((0..70).map(|n| format!("CHUNK_{n:03}")))
        .chain(std::iter::once("LAST_ITEM".to_owned()))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn stable_batches_keep_table_cells_and_exclude_confirmed_and_mutable_content() {
    for content in [
        "NEW_PROSE",
        "| ITEM | LEFT | RIGHT |\n| --- | --- | --- |\n| ALPHA | A1 | B1 |\n| BETA | | B2 |\n",
    ] {
        let mut f = SessionFixture::new(80, 20);
        f.message("ALREADY_COMMITTED");
        f.settle();
        f.app.push_message_tracked(assistant_blocks_message(vec![
            MessageBlock::Text(
                TextBlock::from_complete(content)
                    .with_trailing_spacing(TextBlockSpacing::ParagraphBreak),
            ),
            MessageBlock::Text(TextBlock::new("LIVE_UNFINISHED".into())),
        ]));
        f.app.bind_active_turn_assistant(1);
        f.app.seed_status(AppStatus::Running);
        f.settle();
        let history = f.history();
        assert_eq!(occurrences(&history, "ALREADY_COMMITTED"), 1);
        assert_eq!(occurrences(&history, "LIVE_UNFINISHED"), 0);
        assert_eq!(occurrences(&f.live(), "LIVE_UNFINISHED"), 1);
        if content == "NEW_PROSE" {
            assert_eq!(occurrences(&history, content), 1);
        } else {
            let header = history.iter().find(|r| r.contains("ITEM")).unwrap();
            let left = header.find("LEFT").unwrap();
            let right = header.find("RIGHT").unwrap();
            let alpha = history.iter().find(|r| r.contains("ALPHA")).unwrap();
            let beta = history.iter().find(|r| r.contains("BETA")).unwrap();
            assert!(alpha[..left].contains("ALPHA"));
            assert!(alpha[left..right].contains("A1"));
            assert!(alpha[right..].contains("B1"));
            assert!(beta[..left].contains("BETA"));
            assert!(!beta[left..right].chars().any(char::is_alphanumeric), "empty cell: {beta}");
            assert!(beta[right..].contains("B2"));
            assert_eq!(occurrences(&history, "ALPHA"), 1);
            assert_eq!(occurrences(&history, "BETA"), 1);
        }
        f.app.request_chat_repaint();
        f.settle();
        assert_eq!(f.history(), history, "successful confirmation prevents reinsertion");
        f.complete_turn();
        f.settle();
        assert_eq!(occurrences(&f.history(), "LIVE_UNFINISHED"), 1);
        assert_eq!(occurrences(&f.live(), "LIVE_UNFINISHED"), 0);
    }
}

#[test]
fn completed_btw_exchange_stays_stable_across_streaming_and_replay() {
    use crate::agent::{events::ClientEvent, model};
    let mut f = SessionFixture::new(80, 20);
    f.app.push_message_tracked(assistant_blocks_message(vec![
        MessageBlock::Text(TextBlock::new("BEFORE_CARD".into())),
        MessageBlock::BtwExchange(crate::app::BtwExchangeBlock::new(
            "SIDE_QUESTION".into(),
            "SIDE_ANSWER".into(),
        )),
    ]));
    f.app.bind_active_turn_assistant(0);
    f.app.seed_status(AppStatus::Running);
    f.settle();
    for text in ["BEFORE_CARD", "SIDE_QUESTION", "SIDE_ANSWER"] {
        assert_eq!(occurrences(&f.history(), text), 1);
    }
    crate::app::events::handle_client_event(
        &mut f.app,
        ClientEvent::SessionUpdate {
            session_id: "test-session".into(),
            update: model::SessionUpdate::AgentMessageChunk(model::ContentChunk::new(
                model::ContentBlock::Text(model::TextContent::new("AFTER_CARD")),
            )),
        },
    );
    f.settle();
    assert_eq!(occurrences(&f.live(), "AFTER_CARD"), 1);
    assert_eq!(occurrences(&f.history(), "AFTER_CARD"), 0);
    f.resize(24, 20);
    let history = f.history();
    for text in ["SIDE_QUESTION", "SIDE_ANSWER"] {
        assert_eq!(occurrences(&history, text), 1);
    }
    assert!(
        history.iter().position(|r| r.contains("SIDE_QUESTION"))
            < history.iter().position(|r| r.contains("SIDE_ANSWER"))
    );
    assert_eq!(occurrences(&history, "AFTER_CARD"), 0);
    assert_eq!(occurrences(&f.live(), "AFTER_CARD"), 1);
    f.complete_turn();
    f.settle();
    for text in ["SIDE_QUESTION", "SIDE_ANSWER", "AFTER_CARD"] {
        assert_eq!(occurrences(&f.history(), text), 1);
    }
    assert!(f.live().iter().all(|r| !r.contains("AFTER_CARD")));
}

#[test]
fn active_turn_activity_is_visible_but_never_enters_committed_history() {
    use crate::agent::{events::ClientEvent, model};
    let mut f = SessionFixture::new(80, 20);
    f.app.push_message_tracked(assistant_blocks_message(vec![
        MessageBlock::Text(TextBlock::from_complete("COMPLETED_PREFIX")),
        MessageBlock::Text(TextBlock::new("ACTIVE_TAIL".into())),
    ]));
    f.app.bind_active_turn_assistant(0);
    f.app.seed_status(AppStatus::Running);
    f.app.begin_turn_activity(std::time::Instant::now());
    crate::app::events::handle_client_event(
        &mut f.app,
        ClientEvent::SessionUpdate {
            session_id: "test-session".into(),
            update: model::SessionUpdate::AgentActivityUpdate(model::AgentActivityPhase::Thinking),
        },
    );
    for width in [80, 32] {
        if width == 32 {
            f.resize(width, 20);
        } else {
            f.settle();
        }
        let area = f.session.terminal.rendered_area();
        let activity_top = area.y + f.app.chat_render.live_rows_visible;
        let screen = f.io.screen_rows();
        assert!(f.live().iter().any(|r| r.contains("Thinking")), "{screen:?}");
        assert_eq!(occurrences(&f.live(), "ACTIVE_TAIL"), 1);
        assert!(!screen[usize::from(activity_top)].trim().is_empty());
        let history = f.history();
        assert_eq!(occurrences(&history, "COMPLETED_PREFIX"), 1);
        for text in ["Thinking", "ACTIVE_TAIL"] {
            assert_eq!(occurrences(&history, text), 0);
        }
    }
    f.complete_turn();
    f.settle();
    assert_eq!(occurrences(&f.history(), "ACTIVE_TAIL"), 1);
}

#[test]
fn composed_regions_keep_queue_btw_draft_and_selected_live_tail_visible() {
    let mut app = App::test_default();
    app.input.set_text("DRAFT");
    app.input.set_cursor(0, 5);
    app.pending_user_messages
        .try_push_sending(crate::app::PendingUserMessage::sending(
            "q".into(),
            crate::app::input::InputSnapshot::plain("QUEUED_BODY"),
        ))
        .unwrap();
    app.btw.try_push("failed".into(), "FAILED_SIDE".into()).unwrap();
    app.btw.take_next().unwrap();
    assert!(app.btw.fail("failed", "fixture failure".into(), std::time::Instant::now()));
    app.btw.try_push("active".into(), "ACTIVE_SIDE".into()).unwrap();
    app.btw.take_next().unwrap();
    app.btw.try_push("waiting".into(), "WAITING_SIDE".into()).unwrap();
    app.seed_status(AppStatus::Running);
    app.begin_turn_activity(std::time::Instant::now());
    let live = vec![Line::from("LIVE_FIRST"), Line::from("LIVE_MIDDLE"), Line::from("LIVE_LAST")];
    let mut observed = (false, false, false);
    for height in [4, 5, 6, 7, 8, 9, 12, 13, 14, 20] {
        let surface = ChatTerminalSession::build_composer_surface(&mut app, &mut ComposerCache::default(), 80);
        let plan = MutableLayoutPlan::new(&live, &surface, height);
        let area = Rect::new(0, 0, 80, height);
        let (la, aa, ha, ba, ea, fa) = plan.areas(area);
        let mut terminal = Terminal::new(TestBackend::new(80, height)).unwrap();
        let visible = plan.live_visible_rows(&live).to_vec();
        terminal
            .draw(|frame| {
                super::render_mutable_frame(frame, &mut app, &surface, plan, &visible, area);
            })
            .unwrap();
        let view = ComposerFrame {
            backend: terminal.backend().clone(),
            hints: ha,
            editor: ea,
            text: input::compute_render_geometry(ea).text,
            footer: fa,
        };
        assert_eq!(view.draft(), "DRAFT");
        view.assert_caret_after("DRAFT");
        assert!(!view.region(fa).trim().is_empty(), "footer controls must remain usable");
        if height == 20 {
            assert!(!view.region(aa).trim().is_empty());
            assert!(view.region(ha).contains("QUEUED_BODY"));
            assert!(view.region(ba).contains("ACTIVE_SIDE"));
            assert!(ha.bottom() <= ba.y && ba.bottom() <= ea.y);
            assert_eq!(
                view.region(la).lines().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>(),
                ["LIVE_FIRST", "LIVE_MIDDLE", "LIVE_LAST"]
            );
            observed.0 = true;
        }
        if ba.height == 1 {
            assert!(view.region(ba).contains("ACTIVE_SIDE"));
            assert!(
                !view.region(ba).contains("FAILED_SIDE")
                    && !view.region(ba).contains("WAITING_SIDE")
            );
            observed.1 = true;
        }
        if la.height == 1 {
            assert_eq!(view.region(la), "LIVE_LAST");
            observed.2 = true;
        }
    }
    assert_eq!(observed, (true, true, true));
    let mut f = SessionFixture::new(80, 20);
    // Initialize at the bottom, then grow with real live content and composer controls.
    f.session.terminal = ChatTerminal::with_io(19, f.io.clone());
    f.message("BOTTOM_FIRST\nBOTTOM_SECOND\nBOTTOM_THIRD");
    f.app.bind_active_turn_assistant(0);
    f.app.seed_status(AppStatus::Running);
    f.app.input.set_text("BOTTOM_DRAFT");
    f.settle();
    for text in ["BOTTOM_FIRST", "BOTTOM_SECOND", "BOTTOM_THIRD"] {
        assert_eq!(occurrences(&f.live(), text), 1);
    }
    assert_eq!(occurrences(&f.io.screen_rows(), "BOTTOM_DRAFT"), 1);
}

impl SessionFixture {
    fn wheel(&mut self, down: bool) {
        use crossterm::event::{Event, KeyModifiers, MouseEvent, MouseEventKind};
        crate::app::events::handle_terminal_event(
            &mut self.app,
            Event::Mouse(MouseEvent {
                kind: if down { MouseEventKind::ScrollDown } else { MouseEventKind::ScrollUp },
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            }),
        );
        self.settle();
    }

    fn oldest(&mut self) {
        for _ in 0..30 {
            self.press(crossterm::event::KeyCode::PageUp);
        }
    }

    fn pin(&mut self, marker: &str) {
        // Navigate only through public input to an independently named source row.
        for (pages, down) in [(0, true), (1, true), (2, true), (1, false), (2, false)] {
            self.oldest();
            for _ in 0..pages {
                self.press(crossterm::event::KeyCode::PageDown);
            }
            for _ in 0..60 {
                if self.live().first().is_some_and(|r| r.contains(marker)) {
                    return;
                }
                self.wheel(down);
            }
        }
        panic!("cannot navigate to {marker}: {:?}", self.live());
    }

    fn follow(&mut self) {
        press_composer_key(
            &mut self.app,
            crossterm::event::KeyCode::End,
            crossterm::event::KeyModifiers::CONTROL,
        );
        self.settle();
    }

    fn stream(&mut self, text: &str) {
        crate::app::events::handle_client_event(
            &mut self.app,
            crate::agent::events::ClientEvent::SessionUpdate {
                session_id: "test-session".into(),
                update: crate::agent::model::SessionUpdate::AgentMessageChunk(
                    crate::agent::model::ContentChunk::new(
                        crate::agent::model::ContentBlock::Text(
                            crate::agent::model::TextContent::new(text),
                        ),
                    ),
                ),
            },
        );
        self.settle();
    }
}

fn reading_fixture() -> SessionFixture {
    let mut f = SessionFixture::new(80, 20);
    let mut source = String::from("\u{60}\u{60}\u{60}text\n");
    for n in 0..60 {
        if n == 30 {
            source.push_str(
                "ANCHOR_界 alpha beta gamma delta epsilon zeta eta theta\n\nCODE_CONTEXT\n",
            );
        } else {
            writeln!(source, "SOURCE_{n:03}").unwrap();
        }
    }
    source.push_str("\u{60}\u{60}\u{60}\n");
    f.message(&source);
    f.message("CURRENT_TAIL");
    f.app.bind_active_turn_assistant(1);
    f.app.seed_status(AppStatus::Running);
    f.settle();
    f
}

#[test]
fn reading_navigation_reflows_the_recorded_source_and_follows_new_output() {
    let mut f = reading_fixture();
    assert_eq!(occurrences(&f.live(), "CURRENT_TAIL"), 1);
    f.pin("ANCHOR_界");
    for (width, height) in [(24, 20), (80, 14), (24, 20), (80, 14)] {
        f.resize(width, height);
        assert!(f.live()[0].contains("ANCHOR_界"), "{:?}", f.live());
        let context = f.live().iter().position(|r| r.contains("CODE_CONTEXT")).unwrap();
        assert!(f.live()[context - 1].trim().is_empty(), "intentional blank code row survives");
        f.app.request_chat_repaint();
        f.settle();
        assert!(f.live()[0].contains("ANCHOR_界"), "redraw must not consume old scroll again");
    }
    let before = f.live();
    let last = before
        .iter()
        .rev()
        .find_map(|r| r.split_once("SOURCE_").map(|(_, n)| n.trim().parse::<usize>().unwrap()))
        .unwrap();
    f.press(crossterm::event::KeyCode::PageDown);
    assert!(
        f.live()[0].contains(&format!("SOURCE_{:03}", last + 1)),
        "page uses current painted height: {:?}",
        f.live()
    );
    let down = f.live();
    f.app.request_chat_repaint();
    f.settle();
    assert_eq!(f.live(), down);
    f.press(crossterm::event::KeyCode::PageUp);
    assert!(f.live()[0].contains("ANCHOR_界"));
    f.oldest();
    let oldest = f.live();
    f.wheel(false);
    assert_eq!(f.live(), oldest, "upper boundary clamps");
    for _ in 0..30 {
        f.press(crossterm::event::KeyCode::PageDown);
    }
    let bottom = f.live();
    f.wheel(true);
    assert_eq!(f.live(), bottom, "lower boundary clamps");
    f.pin("ANCHOR_界");
    f.stream("\nNEW_WHILE_READING");
    assert!(f.live()[0].contains("ANCHOR_界"));
    f.follow();
    assert_eq!(occurrences(&f.live(), "NEW_WHILE_READING"), 1);
    f.stream("\nNEW_AFTER_FOLLOW");
    assert_eq!(occurrences(&f.live(), "NEW_AFTER_FOLLOW"), 1);
}

#[test]
fn remapped_reading_hint_returns_the_rendered_reader_to_the_current_tail() {
    use crate::app::input::keymap::{
        AppAction, KeyAction, KeyBinding, KeyBindingSource, KeyContext, ResolvedKeymap,
    };
    let mut f = reading_fixture();
    f.pin("ANCHOR_界");
    f.app.keymap = ResolvedKeymap::from_bindings([KeyBinding::new(
        KeyContext::Global,
        "f7".parse().unwrap(),
        KeyAction::App(AppAction::FollowChat),
        KeyBindingSource::Config,
    )])
    .unwrap();
    f.resize(18, 24);
    assert!(f.live()[0].contains("ANCHOR_界"));
    let area = f.session.terminal.rendered_area();
    let composer = f.session.composer_row_counts(&mut f.app, 18);
    let start = area.y + f.app.chat_render.live_rows_visible + composer.activity;
    let end = start + composer.hints;
    let screen = f.io.screen_rows();
    let hint = screen[usize::from(start)..usize::from(end)].join(" ");
    assert!(hint.contains("F7 live"), "{hint}");
    assert!(end - start > 1, "exercise wrapped hint");
    press_composer_key(
        &mut f.app,
        crossterm::event::KeyCode::F(7),
        crossterm::event::KeyModifiers::NONE,
    );
    assert!(f.app.surface_dirty.chat.repaint, "action must schedule a frame");
    f.settle();
    assert_eq!(occurrences(&f.live(), "CURRENT_TAIL"), 1);
    assert_eq!(occurrences(&f.live(), "ANCHOR_界"), 0);
}

#[test]
fn reading_retention_preserves_survivors_and_falls_back_to_available_history() {
    for (remove_anchor, timestamps, marker) in [
        (false, false, "RETAINED_030"),
        (true, false, "RETAINED_030"),
        (false, true, "RETAINED_030"),
        (true, true, "RETAINED_030"),
        (false, false, "RETAINED_000"),
        (false, true, "RETAINED_000"),
    ] {
        let mut f = SessionFixture::new(80, 20);
        let mut snapshot = crate::agent::settings::SettingsSnapshot::test_value(
            "showMessageTimestamps",
            serde_json::json!(timestamps),
        );
        snapshot.values.extend(
            crate::agent::settings::SettingsSnapshot::test_value(
                "timeFormat",
                serde_json::json!("24-hour-utc"),
            )
            .values,
        );
        f.app.config.snapshot = Some(snapshot);
        for (capacity, text) in [
            (131_072, "OLD_ALLOCATION".to_owned()),
            (
                65_536,
                format!(
                    "\u{60}\u{60}\u{60}text\n{}\n\u{60}\u{60}\u{60}",
                    (0..50).map(|n| format!("RETAINED_{n:03}")).collect::<Vec<_>>().join("\n")
                ),
            ),
            (1_024, "OLDEST_SURVIVOR".to_owned()),
            (1_024, "CURRENT_TAIL".to_owned()),
        ] {
            let mut allocated = String::with_capacity(capacity);
            allocated.push_str(&text);
            let block = TextBlock::new(allocated);
            let mut message = assistant_blocks_message(vec![MessageBlock::Text(block)]);
            crate::app::presentation::MessageTimestamp::apply_sdk(
                &mut message.timing.timestamp,
                "2026-10-03T15:05:00Z",
            );
            f.app.push_message_tracked(message);
        }
        f.app.bind_active_turn_assistant(3);
        f.app.seed_status(AppStatus::Running);
        f.settle();
        if timestamps {
            assert!(f.io.transcript().iter().any(|row| row.contains("15:05")));
        }
        f.pin(marker);
        f.app.history_retention.max_bytes = if remove_anchor { 8_192 } else { 100_000 };
        f.app.enforce_history_retention_tracked();
        assert!(!f.app.transcript.messages().iter().any(|m| {
            m.blocks
                .iter()
                .any(|b| matches!(b,MessageBlock::Text(t) if t.text.contains("OLD_ALLOCATION")))
        }));
        f.settle();
        for width in [80, 32, 80] {
            if width != f.app.chat_render.terminal_width {
                f.resize(width, 20);
            }
            if remove_anchor {
                assert!(f.live().iter().all(|r| !r.contains("RETAINED_")));
                let notice = f.live()[..3].join(" ");
                assert!(
                    notice.contains("Older messages") && notice.contains("hidden"),
                    "fallback includes retention notice: {:?}",
                    f.live()
                );
                assert_eq!(occurrences(&f.live(), "OLDEST_SURVIVOR"), 1);
            } else {
                assert!(f.live()[0].contains(marker), "{:?}", f.live());
            }
            let before = f.live();
            f.app.request_chat_repaint();
            f.settle();
            assert_eq!(f.live(), before);
        }
        f.wheel(true);
        f.wheel(false);
        f.follow();
        assert_eq!(occurrences(&f.live(), "CURRENT_TAIL"), 1);
        f.stream("\nAFTER_RETENTION");
        assert_eq!(occurrences(&f.live(), "AFTER_RETENTION"), 1);
    }
}

#[test]
fn blocked_composer_keeps_narrow_drafts_and_restores_editing() {
    use crate::agent::{events::ClientEvent, model};
    for width in [20, 80] {
        for label in [None, Some("Applying mode")] {
            let mut app = App::test_default();
            app.session_runtime.session_id = Some(model::SessionId::new("test-session"));
            app.input.set_text("UNSENT_DRAFT");
            app.input.set_cursor(0, 12);
            app.seed_control(label);

            let blocked = draw_composer_fixture(&mut app, width, 18);
            assert!(!blocked.backend.cursor_visible());
            assert_eq!(app.input.text(), "UNSENT_DRAFT");
            if let Some(label) = label {
                assert!(
                    blocked
                        .region(blocked.editor)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .contains(label)
                );
            } else {
                assert_eq!(blocked.draft(), "UNSENT_DRAFT");
            }
            crate::app::events::handle_client_event(
                &mut app,
                ClientEvent::SessionUpdate {
                    session_id: "test-session".into(),
                    update: model::SessionUpdate::ModeStateUpdate(crate::app::ModeState {
                        current_mode_id: "default".into(),
                        current_mode_name: "Default".into(),
                        available_modes: vec![],
                    }),
                },
            );
            assert!(!draw_composer_fixture(&mut app, width, 18).backend.cursor_visible());
            crate::app::test_support::acknowledge_control(&mut app);
            let restored = draw_composer_fixture(&mut app, width, 18);
            restored.assert_caret_after("UNSENT_DRAFT");
            app.input.textarea_insert_char('!');
            assert_eq!(draw_composer_fixture(&mut app, width, 18).draft(), "UNSENT_DRAFT!");
        }
        let mut app = App::test_default();
        app.input.set_text("ERROR_DRAFT");
        app.seed_status(AppStatus::Error);
        let error = draw_composer_fixture(&mut app, width, 18);
        let body = error.region(error.editor);
        assert!(body.contains("error") && body.contains("ERROR_DRAFT"), "{body}");
        assert!(!error.backend.cursor_visible());
        assert_eq!(app.input.text(), "ERROR_DRAFT");
    }
}

#[test]
fn unicode_composer_cursor_follows_focus_and_recovers_from_clipped_text() {
    let mut app = App::test_default();
    let draft = "α界 e\u{301} wrapped words\nTAIL";
    app.input.set_text(draft);
    app.input.set_cursor(1, 4);
    let mut terminal = Terminal::new(TestBackend::new(90, 30)).unwrap();
    for area in [Rect::new(5, 3, 18, 14), Rect::new(5, 3, 60, 14)] {
        app.input.set_cursor(0, 2);
        let unicode = paint_composer_fixture(&mut app, &mut terminal, area);
        let (glyph_x, glyph_y) = (unicode.text.y..unicode.text.bottom())
            .flat_map(|y| (unicode.text.x..unicode.text.right()).map(move |x| (x, y)))
            .find(|xy| unicode.backend.buffer()[*xy].symbol() == "\u{754c}")
            .unwrap();
        assert!(unicode.backend.cursor_visible());
        assert_eq!(unicode.backend.cursor_position(), (glyph_x + 2, glyph_y).into());
        app.input.set_cursor(1, 4);
        let before = paint_composer_fixture(&mut app, &mut terminal, area);
        before.assert_caret_after("TAIL");
        assert!(before.draft().contains("α界"));
        let position = before.backend.cursor_position();
        let _rx = request_composer_permission(&mut app);
        let blocked = paint_composer_fixture(&mut app, &mut terminal, area);
        assert!(!blocked.backend.cursor_visible());
        assert_eq!(app.input.text(), draft);
        crate::app::config::open_tab(&mut app, crate::app::ConfigTab::Help).unwrap();
        crate::app::handle_terminal_event(&mut app, crossterm::event::Event::Key(crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Esc, crossterm::event::KeyModifiers::NONE)));
        let still_focused = paint_composer_fixture(&mut app, &mut terminal, area);
        assert!(!still_focused.backend.cursor_visible(), "view return must preserve real interaction focus");
        resolve_composer_permission(&mut app);
        let restored = paint_composer_fixture(&mut app, &mut terminal, area);
        assert_eq!(restored.backend.cursor_position(), position);
        restored.assert_caret_after("TAIL");
    }
    let clipped = draw_composer_fixture(&mut app, 18, 1);
    assert!(!clipped.backend.cursor_visible());
    assert_eq!(app.input.text(), draft);
    let restored = draw_composer_fixture(&mut app, 60, 18);
    restored.assert_caret_after("TAIL");
    assert!(restored.draft().contains("α界"));

    let mut input_owned = App::test_default();
    input_owned.input.set_text("round trip 界 TAIL");
    let mut pending = request_composer_permission(&mut input_owned);
    input_owned.release_focus_target(FocusTarget::Permission);
    crate::app::config::open_tab(&mut input_owned, crate::app::ConfigTab::Help).unwrap();
    crate::app::handle_terminal_event(&mut input_owned, crossterm::event::Event::Key(crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Esc, crossterm::event::KeyModifiers::NONE)));
    draw_composer_fixture(&mut input_owned, 80, 18).assert_caret_after("TAIL");
    crate::app::handle_terminal_event(&mut input_owned, crossterm::event::Event::Paste("!".into()));
    crate::app::finalize_pending_paste_event(&mut input_owned);
    assert_eq!(input_owned.input.text(), "round trip 界 TAIL!");
    draw_composer_fixture(&mut input_owned, 80, 18).assert_caret_after("TAIL!");
    crate::app::test_support::assert_pending(&mut pending);
}

mod live_feedback;

#[test]
fn replay_steps_follow_replayed_rows_rather_than_item_count() {
    const ITEMS: usize = 60;
    let mut f = SessionFixture::new(80, 20);
    for n in 0..ITEMS {
        f.message(&format!("ITEM_{n:03}"));
    }
    f.replay();
    let mut steps = 0usize;
    for _ in 0..1000 {
        f.session.apply_rebuild(&mut f.app);
        f.session.update_with_budget(&mut f.app, Some(std::time::Duration::from_secs(60))).unwrap();
        steps += 1;
        if !f.session.has_pending_work() && !f.app.surface_dirty.chat.repaint {
            break;
        }
    }
    assert!(!f.session.has_pending_work());
    let transcript = f.io.transcript();
    let order: Vec<_> = transcript
        .iter()
        .filter_map(|row| row.find("ITEM_").map(|i| row[i..].trim().to_owned()))
        .collect();
    let expected: Vec<_> = (0..ITEMS).map(|n| format!("ITEM_{n:03}")).collect();
    assert_eq!(order, expected);
    let budget = crate::ui::layout_control::REPLAY_ROW_BUDGET;
    let row_bound = transcript.len().div_ceil(budget) + 2;
    assert!(steps <= row_bound, "{steps} replay steps for {} rows exceed {row_bound}", transcript.len());
    assert!(steps < ITEMS, "{steps} replay steps for {ITEMS} items");
}

const SCROLLBACK_CUT: &str = "Earlier messages are not in scrollback";

/// History after a purge replay of the transcript `build` creates, with `cap` scrollback rows.
fn replayed_history(cap: u32, build: impl Fn(&mut SessionFixture)) -> (SessionFixture, Vec<String>) {
    let mut f = SessionFixture::new(80, 20);
    f.app.chat_render.scrollback_rows = crate::app::ScrollbackRows::new(cap).unwrap();
    build(&mut f);
    f.replay();
    // A generous time slice keeps the long uncapped baseline within the settle limit.
    for _ in 0..1000 {
        f.session.apply_rebuild(&mut f.app);
        f.session.update_with_budget(&mut f.app, Some(std::time::Duration::from_secs(60))).unwrap();
        if !f.session.has_pending_work() && !f.app.surface_dirty.chat.repaint {
            break;
        }
    }
    assert!(!f.session.has_pending_work());
    let history = f.history();
    (f, history)
}

fn items(f: &mut SessionFixture) {
    for n in 0..200 {
        f.message(&format!("ITEM_{n:03}"));
    }
}

/// The rows from the cut notice to the end, checked against the uncapped replay's tail.
fn assert_capped_tail(capped: &[String], full: &[String], cap: usize) -> usize {
    assert_eq!(occurrences(full, SCROLLBACK_CUT), 0);
    let start = capped.iter().position(|row| row.contains(SCROLLBACK_CUT)).expect("cut notice");
    assert_eq!(occurrences(capped, SCROLLBACK_CUT), 1);
    assert!(capped[..start].iter().all(String::is_empty), "{:?}", &capped[..start]);
    assert_eq!(capped.len() - start, cap);
    let tail = &capped[start + 1..];
    assert_eq!(tail, &full[full.len() - tail.len()..]);
    start
}

#[test]
fn replay_under_the_scrollback_limit_writes_the_whole_transcript_without_a_notice() {
    let (_, history) = replayed_history(1_000, items);
    for n in 0..200 {
        assert_eq!(occurrences(&history, &format!("ITEM_{n:03}")), 1);
    }
    assert_eq!(occurrences(&history, SCROLLBACK_CUT), 0);
}

#[test]
fn capped_replay_writes_only_the_newest_rows_under_one_notice() {
    let (_, full) = replayed_history(crate::app::ScrollbackRows::MAX, items);
    let (_, capped) = replayed_history(100, items);
    assert!(full.len() > 300);
    assert_capped_tail(&capped, &full, 100);
    assert_eq!(occurrences(&capped, "ITEM_199"), 1);
    assert_eq!(occurrences(&capped, "ITEM_000"), 0);
}

#[test]
fn capped_replay_trims_the_top_of_a_message_larger_than_the_limit() {
    let build = |f: &mut SessionFixture| {
        f.message("BEFORE");
        let lines = (0..300).map(|n| format!("LINE_{n:03}")).collect::<Vec<_>>();
        f.message(&lines.join("\n\n"));
    };
    let (_, full) = replayed_history(crate::app::ScrollbackRows::MAX, build);
    let (_, capped) = replayed_history(100, build);
    assert_capped_tail(&capped, &full, 100);
    assert_eq!(occurrences(&capped, "LINE_299"), 1);
    assert_eq!(occurrences(&capped, "LINE_000"), 0);
    assert_eq!(occurrences(&capped, "BEFORE"), 0);
}

#[test]
fn rows_left_out_by_a_capped_replay_stay_out_while_new_output_commits() {
    let (mut f, _) = replayed_history(100, |f| {
        for role in [MessageRole::User, MessageRole::System(None)] {
            f.app.push_message_tracked(ChatMessage::new(
                role,
                vec![MessageBlock::Text(TextBlock::from_complete("OMITTED_CONTEXT"))],
                None,
            ));
        }
        let mut tool = crate::app::test_support::named_tool_call_info(
            "old-tool",
            "Bash",
            crate::agent::model::ToolCallStatus::Completed,
        );
        tool.title = "OMITTED_COMMAND".into();
        f.app.push_message_tracked(assistant_blocks_message(vec![
            MessageBlock::ToolCall(Box::new(tool)),
            MessageBlock::Text(TextBlock::from_complete("OMITTED_REPLY")),
        ]));
        items(f);
    });
    f.message("AFTER_CUT");
    f.settle();
    let transcript = f.io.transcript();
    assert_eq!(occurrences(&transcript, "OMITTED_CONTEXT"), 0);
    assert_eq!(occurrences(&transcript, "OMITTED_COMMAND"), 0);
    assert_eq!(occurrences(&transcript, "OMITTED_REPLY"), 0);
    assert_eq!(occurrences(&transcript, "ITEM_000"), 0);
    assert_eq!(occurrences(&transcript, "ITEM_199"), 1);
    assert_eq!(occurrences(&f.history(), "AFTER_CUT"), 1);
    assert_eq!(occurrences(&transcript, SCROLLBACK_CUT), 1);
}

#[test]
fn capped_resize_replay_keeps_the_streaming_reply_live() {
    let (mut f, _) = replayed_history(100, items);
    f.message("STREAMING_REPLY");
    f.app.bind_active_turn_assistant(200);
    f.app.seed_status(AppStatus::Running);
    f.settle();
    f.resize(60, 20);
    let history = f.history();
    let start = history.iter().position(|row| row.contains(SCROLLBACK_CUT)).expect("cut notice");
    assert!(history.len() - start <= 100);
    assert_eq!(occurrences(&history, "STREAMING_REPLY"), 0);
    assert_eq!(occurrences(&history, "ITEM_199"), 1);
    assert_eq!(occurrences(&f.live(), "STREAMING_REPLY"), 1);
}

#[test]
fn reading_mode_shows_the_conversation_a_capped_replay_left_out() {
    let (mut f, history) = replayed_history(100, items);
    assert_eq!(occurrences(&history, "ITEM_000"), 0);
    f.oldest();
    assert_eq!(occurrences(&f.live(), "ITEM_000"), 1, "{:?}", f.live());
}

fn long_connection() -> SessionFixture {
    use crate::agent::model::{ContentBlock, ContentChunk, SessionUpdate, TextContent};
    let chunk = |text: String| ContentChunk::new(ContentBlock::Text(TextContent::new(text)));
    let history = (0..200)
        .flat_map(|n| {
            [
                SessionUpdate::UserMessageChunk(chunk(format!("ASK_{n:03}"))),
                SessionUpdate::AgentMessageChunk(chunk(format!("ANSWER_{n:03}"))),
            ]
        })
        .collect();
    let io = TestIo::new(80, 20);
    io.seed_row(0, "SHELL_OUTPUT");
    let mut f = SessionFixture::new(80, 20);
    f.session.terminal = ChatTerminal::with_io(1, io.clone());
    f.io = io;
    f.app.chat_render.scrollback_rows = crate::app::ScrollbackRows::new(100).unwrap();
    let crate::agent::events::ClientEvent::Connected { session_id, cwd, current_model, .. } =
        crate::app::test_support::session_connection("test-session", std::path::Path::new("."))
    else {
        unreachable!()
    };
    crate::app::events::handle_client_event(
        &mut f.app,
        crate::agent::events::ClientEvent::Connected {
            origin: crate::agent::events::SessionOrigin::Uncorrelated,
            session_id,
            cwd,
            current_model,
            available_models: vec![],
            mode: None,
            fast_mode_state: crate::agent::model::FastModeState::Off,
            fast_mode_disabled_reason: None,
            ultracode: None,
            history_updates: history,
        },
    );
    f
}

fn replay_step(f: &mut SessionFixture) {
    f.session.apply_rebuild(&mut f.app);
    f.session.update_with_budget(&mut f.app, Some(std::time::Duration::ZERO)).unwrap();
    crate::app::inline_interactions::finish_frame(&mut f.app, true);
}

fn redraw(f: &mut SessionFixture) {
    press_composer_key(
        &mut f.app,
        crossterm::event::KeyCode::Char('l'),
        crossterm::event::KeyModifiers::CONTROL,
    );
}

#[test]
fn redraw_preserves_committed_history_live_reply_and_draft() {
    let mut f = SessionFixture::new(80, 20);
    items(&mut f);
    f.message("LIVE_REPLY");
    f.app.bind_active_turn_assistant(200);
    f.app.seed_status(AppStatus::Running);
    f.app.input.set_text("EDITING");
    f.app.input.set_cursor(0, 3);
    f.settle();
    let history = f.history();
    for _ in 0..3 {
        redraw(&mut f);
        f.settle();
        assert_eq!(occurrences(&f.history(), "ITEM_000"), 1);
        assert_eq!(f.history(), history);
        assert_eq!(occurrences(&f.live(), "LIVE_REPLY"), 1);
        assert_eq!(f.app.input.cursor(), (0, 3));
        assert_eq!(occurrences(&f.io.screen_rows(), "EDITING"), 1);
    }
    for n in 0..200 {
        assert_eq!(occurrences(&history, &format!("ITEM_{n:03}")), 1);
    }
}

#[test]
fn reader_and_redraw_preserve_shell_and_capped_replay_at_each_stage() {
    use crossterm::event::KeyCode;
    for stage in 0..3 {
        let mut f = long_connection();
        replay_step(&mut f);
        if stage == 1 {
            for _ in 0..500 {
                if occurrences(&f.history(), SCROLLBACK_CUT) > 0 {
                    break;
                }
                replay_step(&mut f);
            }
            assert_eq!(occurrences(&f.history(), SCROLLBACK_CUT), 1);
            assert!(f.session.has_pending_work());
        } else if stage == 2 {
            f.settle();
        }
        press_composer_key(&mut f.app, KeyCode::PageUp, crossterm::event::KeyModifiers::NONE);
        replay_step(&mut f);
        assert!(f.app.chat_render.viewport.is_reading());
        assert!(!f.live().is_empty());
        assert_eq!(occurrences(&f.history(), "SHELL_OUTPUT"), 1, "stage {stage}");
        redraw(&mut f);
        f.settle();
        for _ in 0..100 {
            if occurrences(&f.live(), "ASK_000") == 1 {
                break;
            }
            f.press(KeyCode::PageUp);
        }
        assert_eq!(occurrences(&f.live(), "ASK_000"), 1);
        f.follow();
        assert!(!f.app.chat_render.viewport.is_reading());
        assert_long_history(&f);
    }
}

fn assert_long_history(f: &SessionFixture) {
    let history = f.history();
    assert_eq!(history.first().map(String::as_str), Some("SHELL_OUTPUT"), "{history:?}");
    assert_eq!(occurrences(&history, SCROLLBACK_CUT), 1);
    let start = history.iter().position(|row| row.contains(SCROLLBACK_CUT)).expect("cut notice");
    assert_eq!(history.len() - start, 100, "{history:?}");
    assert_eq!(occurrences(&history, "ANSWER_199"), 1);
    assert_eq!(occurrences(&history, "ASK_000"), 0);
}

#[test]
fn connecting_into_a_long_session_caps_its_history_and_keeps_the_shell_output_above() {
    let mut f = long_connection();
    f.settle();
    assert_long_history(&f);
}

#[test]
fn replay_spaces_messages_after_one_that_renders_nothing_like_a_full_layout() {
    use crate::app::{ChatMessage, MessageBlock, MessageRole, TextBlock};
    let build = |f: &mut SessionFixture| {
        // A welcome message without its block renders no rows, so the first question gets
        // no gap below it.
        f.app.push_message_tracked(ChatMessage::new(MessageRole::Welcome, Vec::new(), None));
        for n in 0..20 {
            f.app.push_message_tracked(ChatMessage::new(
                MessageRole::User,
                vec![MessageBlock::Text(TextBlock::from_complete(&format!("ASK_{n:02}")))],
                None,
            ));
            f.message(&format!("ANSWER_{n:02}"));
        }
    };
    let mut expected = SessionFixture::new(80, 20);
    build(&mut expected);
    let expected: Vec<String> = crate::ui::rows::inline_chat::serialize_live_rows_at(
        &mut expected.app,
        80,
        &BTreeSet::new(),
        std::time::Instant::now(),
        &LayoutControl::uninterrupted(),
    )
    .rows()
    .iter()
    .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect::<String>())
    .map(|row| row.trim_end().to_owned())
    .collect();
    let (_, history) = replayed_history(1_000, build);
    assert_eq!(occurrences(&history, SCROLLBACK_CUT), 0);
    assert_eq!(history, expected);
}

#[test]
fn live_link_collection_keeps_cached_and_drawn_urls_while_dropping_streaming_partials() {
    use crate::app::{ChatMessage, MessageBlock, MessageRole, TextBlock};
    use crate::ui::hyperlink::{LiveLinkIds, intern_link_target};

    let mut f = SessionFixture::new(80, 20);
    let user_url = "https://cached-user-link.example/guide";
    let partial_url = "https://streaming-live-link.example/par";
    let final_url = "https://streaming-live-link.example/partial-complete";

    f.app.push_message_tracked(ChatMessage::new(
        MessageRole::User,
        vec![MessageBlock::Text(TextBlock::from_complete(&format!("[guide]({user_url})")))],
        None,
    ));
    f.app.push_message_tracked(assistant_blocks_message(vec![MessageBlock::Text(
        TextBlock::new(partial_url.to_owned()),
    )]));
    f.app.bind_active_turn_assistant(1);
    f.app.seed_status(AppStatus::Running);

    // Frame 1 renders the user message (populates BlockCache) and the partial streaming URL.
    f.session.update(&mut f.app).unwrap();
    let user_id = intern_link_target(user_url).unwrap();
    let partial_id = intern_link_target(partial_url).unwrap();
    let mut live_frame1 = LiveLinkIds::new();
    f.app.collect_live_link_ids(&mut live_frame1);
    f.session.collect_live_link_ids(&mut live_frame1);
    assert!(live_frame1.contains(user_id), "cached user message link must stay live");
    assert!(live_frame1.contains(partial_id), "currently drawn streaming link must stay live");

    // Frame 2 advances the streaming URL; the partial URL is superseded and no longer live.
    if let MessageBlock::Text(block) = &mut f.app.transcript.messages_mut()[1].blocks[0] {
        block.text = final_url.to_owned();
    }
    f.app.surface_dirty.chat.request_repaint();
    f.session.update(&mut f.app).unwrap();
    let final_id = intern_link_target(final_url).unwrap();

    let mut live_frame2 = LiveLinkIds::new();
    f.app.collect_live_link_ids(&mut live_frame2);
    f.session.collect_live_link_ids(&mut live_frame2);
    assert!(live_frame2.contains(user_id), "cached user message link must remain live");
    assert!(live_frame2.contains(final_id), "updated streaming link must be live");
    assert!(
        !live_frame2.contains(partial_id),
        "superseded streaming partial URL must be eligible for sweep"
    );
}

const RESOLVED_REFERENCE: &str = "Alpha (https://alpha.test/a)";
const LITERAL_REFERENCE: &str = "[Alpha][alpha]";
const LATE_DEFINITION_PARAGRAPHS: usize = 40;

/// A long answer that opens with a reference link and only defines it in its last bytes.
fn late_definition_response() -> String {
    format!("[Alpha][alpha] opens the answer.\n\n{}[alpha]: https://alpha.test/a", marked_paragraphs())
}

/// Ordinary paragraphs, each named so scrollback shows which one a replay lost or repeated.
fn marked_paragraphs() -> String {
    use std::fmt::Write as _;
    let mut source = String::new();
    for paragraph in 0..LATE_DEFINITION_PARAGRAPHS {
        let _ = write!(source, "PARA_{paragraph:03} body of an ordinary paragraph.\n\n");
    }
    source
}

/// Streams `source` in small chunks so paragraph splits happen mid-stream, then ends the turn.
fn stream_in_chunks(f: &mut SessionFixture, source: &str) {
    let mut start = 0;
    while start < source.len() {
        let mut end = (start + 24).min(source.len());
        while !source.is_char_boundary(end) {
            end += 1;
        }
        f.stream(&source[start..end]);
        start = end;
    }
    f.complete_turn();
    f.settle();
}

fn assert_every_paragraph_once(history: &[String]) {
    for paragraph in 0..LATE_DEFINITION_PARAGRAPHS {
        let marker = format!("PARA_{paragraph:03}");
        assert_eq!(
            occurrences(history, &marker),
            1,
            "{marker} must appear exactly once in scrollback"
        );
    }
}

#[test]
fn the_late_definition_replay_neither_duplicates_nor_drops_rows() {
    let mut f = SessionFixture::new(80, 20);
    f.app.chat_render.scrollback_rows = crate::app::ScrollbackRows::new(1_000).unwrap();
    stream_in_chunks(&mut f, &late_definition_response());

    let history = f.history();
    assert_every_paragraph_once(&history);
    assert_eq!(
        occurrences(&history, RESOLVED_REFERENCE),
        1,
        "the repaired reference link must be written exactly once: {history:?}"
    );
    assert_eq!(
        occurrences(&history, LITERAL_REFERENCE),
        0,
        "no unresolved copy of the reference may survive the replay: {history:?}"
    );
    // A definition line renders nothing of its own, in scrollback as in a whole message.
    assert_eq!(occurrences(&history, "[alpha]:"), 0, "{history:?}");
}

#[test]
fn a_resize_after_a_late_definition_keeps_the_reference_resolved() {
    let mut f = SessionFixture::new(80, 20);
    f.app.chat_render.scrollback_rows = crate::app::ScrollbackRows::new(1_000).unwrap();
    stream_in_chunks(&mut f, &late_definition_response());

    f.resize(60, 20);

    let history = f.history();
    assert_every_paragraph_once(&history);
    assert_eq!(
        occurrences(&history, RESOLVED_REFERENCE),
        1,
        "a resize must lay the link out from the message's definitions again: {history:?}"
    );
    assert_eq!(occurrences(&history, LITERAL_REFERENCE), 0, "{history:?}");
}

#[test]
fn a_turn_without_a_late_definition_writes_each_row_once() {
    let mut f = SessionFixture::new(80, 20);
    f.app.chat_render.scrollback_rows = crate::app::ScrollbackRows::new(1_000).unwrap();
    let source = format!("{}A closing paragraph.", marked_paragraphs());
    stream_in_chunks(&mut f, &source);

    let history = f.history();
    assert_every_paragraph_once(&history);
    assert_eq!(occurrences(&history, "A closing paragraph."), 1, "{history:?}");
}
