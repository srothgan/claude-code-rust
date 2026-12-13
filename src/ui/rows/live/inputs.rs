// SPDX-License-Identifier: Apache-2.0
use std::time::Instant;

use crate::app::session::activity::ActivityHeading;
use crate::app::{App, AppStatus};
use crate::ui::message::SpinnerState;

/// Everything outside the excluded history IDs that live row serialization reads from `App`.
/// Equal inputs serialize to equal rows unless the rows read the clock. A read added to the
/// serializer belongs here too; debug test builds compare every reuse against a fresh build.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LiveRowsInputs {
    content_revision: u64,
    width: u16,
    terminal_height: u16,
    status: AppStatus,
    active_assistant: Option<usize>,
    compaction_active: bool,
    thinking_heading: Option<ActivityHeading>,
    mode_id: Option<String>,
    spinner_frame: Option<usize>,
    show_timestamps: bool,
    show_turn_duration: bool,
    time_format: String,
    time_zone: Option<String>,
    pending_interaction_ids: Vec<String>,
}

impl LiveRowsInputs {
    pub(crate) fn capture(app: &App, width: u16, now: Instant) -> Self {
        Self {
            content_revision: app.transcript.content_revision(),
            width,
            terminal_height: app.chat_render.terminal_size().height,
            status: app.status(),
            active_assistant: app.active_turn_assistant_idx(),
            compaction_active: app.turn.compaction.is_active(),
            thinking_heading: app
                .activity_presentation(now)
                .and_then(|presentation| presentation.thinking.then_some(presentation.heading)),
            mode_id: app.session_runtime.mode.as_ref().map(|mode| mode.current_mode_id.clone()),
            spinner_frame: match SpinnerState::for_app(app) {
                SpinnerState::Animated(frame) => Some(frame),
                SpinnerState::Static => None,
            },
            show_timestamps: app.config.show_message_timestamps_effective(),
            show_turn_duration: app.config.show_turn_duration_effective(),
            time_format: app.config.time_format().to_owned(),
            time_zone: app.config.time_zone().map(str::to_owned),
            pending_interaction_ids: app.pending_interaction_ids.clone(),
        }
    }
}
