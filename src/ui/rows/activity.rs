// SPDX-License-Identifier: Apache-2.0

use std::time::Instant;

use ratatui::{
    style::Style,
    text::{Line, Span},
};

use crate::app::{
    App,
    session::activity::{ActivityHeading, ActivityLabel},
};
use crate::ui::message::layout::MessageLayout;
use crate::ui::{SpinnerState, theme};

/// The last composer-only activity rows, which have no transcript identity or history boundary,
/// with what they were built from. Typing re-renders the composer every frame while the activity
/// text stays the same, so the rows are rebuilt only when it changes.
#[derive(Default)]
pub(crate) struct ActivityRowsCache {
    key: Option<(u16, ActivityRowsInput)>,
    rows: Vec<Line<'static>>,
}

impl ActivityRowsCache {
    pub(crate) fn rows(&mut self, app: &App, width: u16, now: Instant) -> Vec<Line<'static>> {
        let Some(input) = activity_rows_input(app, width, now) else { return Vec::new() };
        if self.key.as_ref().is_none_or(|(key_width, key)| *key_width != width || *key != input) {
            self.rows = input.rows(width);
            self.key = Some((width, input));
        }
        self.rows.clone()
    }
}

/// The unwrapped lines the activity rows are laid out from.
#[derive(PartialEq)]
struct ActivityRowsInput {
    role_label: bool,
    status: Line<'static>,
    note: Option<Line<'static>>,
}

fn activity_rows_input(app: &App, width: u16, now: Instant) -> Option<ActivityRowsInput> {
    let presentation = app.activity_presentation(now)?;
    if width == 0 {
        return None;
    }
    let status = Line::from(Span::styled(
        format!("{} {}", SpinnerState::for_app(app).icon(), presentation.text()),
        Style::default().fg(theme::RUST_ORANGE),
    ));
    let note = if let Some(tip) = presentation.tip {
        Some(Line::from(vec![
            Span::raw("Tip: "),
            Span::styled(tip, Style::default().fg(theme::DIM)),
        ]))
    } else if presentation.label == ActivityLabel::Compacting {
        Some(Line::from(Span::styled(
            "Keep drafting — sending resumes when compaction finishes.",
            Style::default().fg(theme::DIM),
        )))
    } else {
        None
    };
    Some(ActivityRowsInput {
        role_label: presentation.heading == ActivityHeading::Composer,
        status,
        note,
    })
}

impl ActivityRowsInput {
    fn rows(&self, width: u16) -> Vec<Line<'static>> {
        let mut rows = if self.role_label {
            crate::ui::wrap::wrap_lines_to_physical_rows(
                &[crate::ui::rows::inline_chat::assistant_role_label_line()],
                width,
            )
        } else {
            Vec::new()
        };
        rows.extend(railed_rows(self.status.clone(), width, false));
        if let Some(note) = &self.note {
            rows.extend(railed_rows(note.clone(), width, true));
        }
        rows
    }
}

fn railed_rows(line: Line<'static>, width: u16, wrap: bool) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let layout = MessageLayout::new(width);
    let body_rows = crate::ui::wrap::wrap_lines_to_physical_rows(&[line], layout.content_width);
    body_rows
        .into_iter()
        .take(if wrap { usize::MAX } else { 1 })
        .map(|row| layout.row(row, Some(("│", theme::RUST_ORANGE)), None))
        .collect()
}
