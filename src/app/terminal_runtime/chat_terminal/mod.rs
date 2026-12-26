// SPDX-License-Identifier: Apache-2.0

use super::history_insert::RenderedHistoryRows;
use crate::app::HistoryOutputId;
use crate::ui::layout_control::REPLAY_ROW_BUDGET;
use anyhow::{Context, anyhow, bail};
use crossterm::cursor::MoveTo;
use crossterm::queue;
use crossterm::style::Print;
use crossterm::terminal::{Clear, ClearType, DisableLineWrap};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Clear as RatatuiClear, Paragraph, Widget};
use ratatui::{Terminal, TerminalOptions, Viewport};
use std::collections::{BTreeSet, VecDeque};
use std::error::Error;
use std::fmt;
use std::io::Write;

use super::frame_writer::{FrameWriter, StdoutFrame};

type InlineTerminal<I> =
    Terminal<super::tracked_cursor_backend::TrackedCursorBackend<<I as TerminalIo>::Backend>>;

/// External terminal operations shared by the owner and its Ratatui backend.
pub(super) trait TerminalIo: Clone {
    type Backend: Backend<Error = std::io::Error>;
    fn backend(&self) -> Self::Backend;
    fn snapshot(&self) -> anyhow::Result<TerminalSnapshot>;
    fn move_cursor(&self, position: Position) -> anyhow::Result<()>;
    fn clear_lines(&self, rows: std::ops::Range<u16>) -> anyhow::Result<()>;
    fn append_blank_lines(&self, bottom: u16, rows: u16) -> anyhow::Result<()>;
    fn purge(&self) -> anyhow::Result<()>;
    fn synchronized<T>(&self, draw: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T>;
}

#[derive(Clone)]
pub(crate) struct NativeTerminalIo;

impl TerminalIo for NativeTerminalIo {
    type Backend = crate::ui::hyperlink::HyperlinkBackend<CrosstermBackend<FrameWriter>>;
    fn backend(&self) -> Self::Backend {
        crate::ui::hyperlink::HyperlinkBackend::new(CrosstermBackend::new(FrameWriter))
    }
    fn snapshot(&self) -> anyhow::Result<TerminalSnapshot> {
        TerminalSnapshot::current("failed to read terminal size")
    }
    fn move_cursor(&self, position: Position) -> anyhow::Result<()> {
        let mut stdout = FrameWriter;
        queue!(stdout, MoveTo(position.x, position.y)).context("failed to queue cursor move")?;
        stdout.flush().context("failed to flush cursor move")
    }
    fn clear_lines(&self, rows: std::ops::Range<u16>) -> anyhow::Result<()> {
        let mut stdout = FrameWriter;
        for row in rows {
            queue!(stdout, MoveTo(0, row), Clear(ClearType::CurrentLine))
                .context("failed to queue bounded inline clear")?;
        }
        stdout.flush().context("failed to flush bounded inline clear")
    }
    fn append_blank_lines(&self, bottom: u16, rows: u16) -> anyhow::Result<()> {
        let mut stdout = FrameWriter;
        queue!(stdout, MoveTo(0, bottom)).context("failed to move cursor before owned growth")?;
        for _ in 0..rows {
            queue!(stdout, Print("\r\n")).context("failed to queue owned growth newline")?;
        }
        stdout.flush().context("failed to flush owned growth newlines")
    }
    fn purge(&self) -> anyhow::Result<()> {
        let mut stdout = FrameWriter;
        stdout
            .write_all(PURGE_REPLAY_CLEAR_ANSI.as_bytes())
            .context("failed to queue purge replay clear")?;
        stdout.flush().context("failed to flush purge replay clear")
    }
    fn synchronized<T>(&self, draw: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
        // One synchronized write per outermost frame: the backend and the operations above
        // share the buffer, and nested calls join the outer frame.
        let frame = StdoutFrame::begin();
        let drawn = draw().context("failed synchronized inline chat terminal update");
        let written = frame.finish().context("failed to write inline chat terminal frame");
        let drawn = drawn?;
        written?;
        Ok(drawn)
    }
}
pub(super) const PURGE_REPLAY_CLEAR_ANSI: &str = "\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[3J\x1b[H";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TerminalSnapshot {
    pub width: u16,
    pub height: u16,
}

impl TerminalSnapshot {
    pub(super) fn new(width: u16, height: u16) -> Self {
        Self { width: width.max(1), height: height.max(1) }
    }

    fn current(context: &'static str) -> anyhow::Result<Self> {
        let (width, height) = super::console_size::terminal_size().with_context(|| context)?;
        Ok(Self::new(width, height))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TerminalResizeDuringDraw {
    expected: TerminalSnapshot,
    actual: TerminalSnapshot,
    phase: &'static str,
}

impl TerminalResizeDuringDraw {
    pub(super) fn new(
        expected: TerminalSnapshot,
        actual: TerminalSnapshot,
        phase: &'static str,
    ) -> Self {
        Self { expected, actual, phase }
    }

    pub(super) fn expected(self) -> TerminalSnapshot {
        self.expected
    }

    pub(super) fn actual(self) -> TerminalSnapshot {
        self.actual
    }

    pub(super) fn phase(self) -> &'static str {
        self.phase
    }
}

impl fmt::Display for TerminalResizeDuringDraw {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "terminal resized during inline chat draw at {}: expected {:?}, actual {:?}",
            self.phase, self.expected, self.actual
        )
    }
}

impl Error for TerminalResizeDuringDraw {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryBatchKind {
    Normal,
    Replay,
}

#[derive(Debug, Clone)]
pub(super) struct PendingHistoryBatch {
    pub(super) kind: HistoryBatchKind,
    pub(super) rows: RenderedHistoryRows,
    pub(super) confirm_ids: Vec<HistoryOutputId>,
    next_row: usize,
}

impl PendingHistoryBatch {
    pub(super) fn new(
        kind: HistoryBatchKind,
        rows: RenderedHistoryRows,
        confirm_ids: Vec<HistoryOutputId>,
    ) -> Self {
        Self { kind, rows, confirm_ids, next_row: 0 }
    }

    fn is_complete(&self) -> bool {
        self.next_row >= self.rows.len()
    }

    fn remaining_len(&self) -> usize {
        self.rows.remaining_len(self.next_row)
    }

    fn pending_ids(&self) -> impl Iterator<Item = &HistoryOutputId> {
        self.confirm_ids.iter()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChatDrawRequest {
    pub requested_inline_height: u16,
    pub terminal: TerminalSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChatDrawOutcome {
    pub viewport_area: Rect,
    pub flushed_history: FlushedHistory,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct FlushedHistory {
    pub confirmed_ids: Vec<HistoryOutputId>,
    pub flushed_rows: usize,
    pub replay_complete: bool,
    pub replay_incomplete: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct InlineViewportState {
    pub(super) area: Option<Rect>,
    pub(super) owned_top: u16,
    pub(super) owned_bottom: u16,
}

impl InlineViewportState {
    fn new(owned_top: u16) -> Self {
        Self { owned_top, owned_bottom: owned_top, ..Self::default() }
    }

    fn height(self) -> u16 {
        self.area.map_or(0, |area| area.height)
    }
}

pub(super) struct ChatTerminal<I: TerminalIo = NativeTerminalIo> {
    io: I,
    terminal: Option<InlineTerminal<I>>,
    state: InlineViewportState,
    pending_history: VecDeque<PendingHistoryBatch>,
    replay: Option<ReplayState>,
    pending_native_clear_reason: Option<&'static str>,
}

#[derive(Debug)]
struct ReplayState {
    render_width: u16,
    pending_batches: VecDeque<PendingHistoryBatch>,
    confirm_ids: BTreeSet<HistoryOutputId>,
    input_complete: bool,
}

impl ReplayState {
    fn new(
        render_width: u16,
        batches: Vec<PendingHistoryBatch>,
        confirm_ids: Vec<HistoryOutputId>,
    ) -> Self {
        Self {
            render_width: render_width.max(1),
            pending_batches: VecDeque::from(batches),
            confirm_ids: confirm_ids.into_iter().collect(),
            input_complete: false,
        }
    }

    fn matches_width(&self, width: u16) -> bool {
        self.render_width == width.max(1)
    }

    fn pending_ids(&self) -> impl Iterator<Item = &HistoryOutputId> {
        self.confirm_ids.iter()
    }

    fn is_complete(&self) -> bool {
        self.input_complete && self.pending_batches.is_empty()
    }
}

impl ChatTerminal {
    pub(super) fn new(owned_top: u16) -> Self {
        Self::with_io(owned_top, NativeTerminalIo)
    }
    pub(super) fn ensure_line_wrap_disabled(disabled: &mut bool) -> anyhow::Result<()> {
        if *disabled {
            return Ok(());
        }

        let mut stdout = std::io::stdout();
        queue!(stdout, DisableLineWrap).context("failed to disable inline viewport line wrap")?;
        stdout.flush().context("failed to flush line-wrap disable")?;
        *disabled = true;
        Ok(())
    }
}

impl<I: TerminalIo> ChatTerminal<I> {
    pub(super) fn io(&self) -> &I {
        &self.io
    }

    #[cfg(test)]
    pub(super) fn rendered_area(&self) -> Rect {
        self.state.area.unwrap()
    }

    pub(super) fn with_io(owned_top: u16, io: I) -> Self {
        Self {
            io,
            terminal: None,
            state: InlineViewportState::new(owned_top),
            pending_history: VecDeque::new(),
            replay: None,
            pending_native_clear_reason: None,
        }
    }

    pub(super) fn reset_visible(&mut self) -> anyhow::Result<()> {
        self.reset_visible_with_reason("visible_reset")
    }

    pub(super) fn reset_purge_replay(&mut self, reason: &'static str) -> anyhow::Result<()> {
        let snapshot =
            self.io.snapshot().context("failed to read terminal size before purge replay")?;
        let (terminal_width, terminal_height) = (snapshot.width, snapshot.height);
        self.io.purge()?;

        self.reset_after_purge_replay_clear(terminal_width, terminal_height);
        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_purge_replay_cleared",
            message = "terminal scrollback and visible screen cleared before transcript replay",
            outcome = "success",
            reason,
            terminal_width = terminal_width.max(1),
            terminal_height = terminal_height.max(1),
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
        );
        Ok(())
    }

    fn reset_visible_with_reason(&mut self, reason: &'static str) -> anyhow::Result<()> {
        let cleared_area = self.clear_owned_region(reason)?;
        self.reset_after_owned_region_clear(cleared_area);
        Ok(())
    }

    fn reset_visible_state(&mut self) {
        self.terminal = None;
        self.pending_history.clear();
        self.replay = None;
        self.pending_native_clear_reason = None;
    }

    fn reset_after_owned_region_clear(&mut self, cleared_area: Option<Rect>) {
        self.reset_visible_state();
        if let Some(area) = cleared_area {
            self.anchor_next_viewport_to_cleared_region(area);
        } else {
            self.state.area = None;
        }
    }

    fn reset_after_purge_replay_clear(&mut self, terminal_width: u16, terminal_height: u16) {
        let screen_height = terminal_height.max(1);
        self.terminal = None;
        self.pending_history.clear();
        self.replay = None;
        self.pending_native_clear_reason = None;
        self.state.owned_top = 0;
        self.state.owned_bottom = screen_height;
        self.state.area = Some(Rect::new(0, 0, terminal_width.max(1), 1));
    }

    pub(super) fn reset_mutable_viewport(&mut self) -> anyhow::Result<()> {
        self.clear_inline_terminal_viewport("mutable_reset")?;
        self.terminal = None;
        self.pending_native_clear_reason = None;
        Ok(())
    }

    pub(super) fn queue_static_history(&mut self, batch: PendingHistoryBatch) {
        if self.replay.is_some() {
            tracing::debug!(
                target: crate::logging::targets::APP_RENDER,
                event_name = "inline_chat_static_insert_deferred",
                message = "static transcript insert left unqueued while replay is active",
                outcome = "deferred",
                queued_rows = batch.rows.len(),
                queued_ids = batch.confirm_ids.len(),
            );
            return;
        }

        self.pending_history.push_back(batch);
    }

    pub(super) fn queue_replay(
        &mut self,
        render_width: u16,
        batches: Vec<PendingHistoryBatch>,
        confirm_ids: Vec<HistoryOutputId>,
        input_complete: bool,
    ) {
        self.pending_history.clear();
        let replay = self
            .replay
            .get_or_insert_with(|| ReplayState::new(render_width, Vec::new(), Vec::new()));
        replay.pending_batches.extend(batches);
        replay.confirm_ids.extend(confirm_ids);
        replay.input_complete |= input_complete;
    }

    pub(super) fn has_pending_history_rows(&self) -> bool {
        self.pending_history.iter().any(|batch| !batch.is_complete())
            || self.replay.as_ref().is_some_and(|replay| {
                replay.pending_batches.iter().any(|batch| !batch.is_complete())
            })
    }

    pub(super) fn replay_pending_ids(&self) -> Vec<HistoryOutputId> {
        self.replay
            .as_ref()
            .map(|replay| replay.pending_ids().cloned().collect())
            .unwrap_or_default()
    }

    pub(super) fn pending_history_ids(&self) -> Vec<HistoryOutputId> {
        let mut ids = self
            .pending_history
            .iter()
            .flat_map(PendingHistoryBatch::pending_ids)
            .cloned()
            .collect::<Vec<_>>();
        if let Some(replay) = &self.replay {
            ids.extend(replay.pending_ids().cloned());
        }
        ids
    }

    pub(super) fn collect_live_link_ids(&self, live: &mut crate::ui::hyperlink::LiveLinkIds) {
        for batch in &self.pending_history {
            live.mark_lines(batch.rows.slice(batch.next_row..batch.rows.len()));
        }
        if let Some(replay) = &self.replay {
            for batch in &replay.pending_batches {
                live.mark_lines(batch.rows.slice(batch.next_row..batch.rows.len()));
            }
        }
    }

    /// Parks the cursor on the last viewport row so output printed after exit starts below it.
    pub(super) fn park_cursor_at_viewport_end(&self) -> anyhow::Result<()> {
        let Some(area) = self.state.area else {
            return Ok(());
        };
        self.io.move_cursor(Position::new(0, area.bottom().saturating_sub(1)))
    }

    pub(super) fn is_replay_active(&self) -> bool {
        self.replay.is_some()
    }

    pub(super) fn active_replay_matches_width(&self, width: u16) -> bool {
        self.replay.as_ref().is_some_and(|replay| replay.matches_width(width))
    }

    pub(super) fn cancel_replay(&mut self) {
        if self.replay.take().is_some() {
            tracing::debug!(
                target: crate::logging::targets::APP_RENDER,
                event_name = "inline_chat_replay_cancelled",
                message = "active transcript replay cancelled before confirmation",
                outcome = "cancelled",
            );
        }
    }

    pub(super) fn draw_chat_frame<F>(
        &mut self,
        chat_frame: ChatDrawRequest,
        render_mutable: F,
    ) -> anyhow::Result<ChatDrawOutcome>
    where
        F: FnOnce(&mut ratatui::Frame<'_>, Rect),
    {
        self.io.clone().synchronized(|| -> anyhow::Result<ChatDrawOutcome> {
            // Every step checks the terminal size before it writes, so the draw reads the size
            // only where output follows.
            let snapshot = chat_frame.terminal;
            // Insert history before allocating the live viewport. A full-height
            // live window must not consume the capacity needed to restore scrollback.
            if self.has_pending_history_rows() {
                self.ensure_chat_geometry(1, snapshot)?;
            }
            let flushed_history = self.flush_queued_history(snapshot)?;
            self.ensure_chat_geometry(chat_frame.requested_inline_height, snapshot)?;
            let viewport_area = self.draw_mutable_viewport(snapshot, render_mutable)?;

            self.state.area = Some(viewport_area);
            self.mark_area_owned(viewport_area, snapshot.height, "viewport_draw");
            tracing::debug!(
                target: crate::logging::targets::APP_RENDER,
                event_name = "inline_chat_terminal_draw_transaction",
                message = "chat terminal owner completed draw transaction",
                outcome = "success",
                terminal_width = snapshot.width,
                terminal_height = snapshot.height,
                requested_height = chat_frame.requested_inline_height,
                final_height = viewport_area.height,
                viewport_top = viewport_area.top(),
                owned_top = self.state.owned_top,
                owned_bottom = self.state.owned_bottom,
                flushed_rows = flushed_history.flushed_rows,
                confirmed_ids = flushed_history.confirmed_ids.len(),
                replay_complete = flushed_history.replay_complete,
                replay_incomplete = flushed_history.replay_incomplete,
            );

            Ok(ChatDrawOutcome { viewport_area, flushed_history })
        })
    }

    fn ensure_chat_geometry(
        &mut self,
        height: u16,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<()> {
        let geometry_plan =
            plan_inline_geometry(self.state.area, height, snapshot.width, snapshot.height);
        log_inline_geometry_plan(&geometry_plan);
        self.state.area = geometry_plan.old_area;
        self.apply_inline_geometry_scroll(&geometry_plan, snapshot)?;
        self.ensure_inline_terminal_height(
            geometry_plan.height,
            geometry_plan.target_area,
            snapshot,
        )
    }

    fn ensure_inline_terminal_height(
        &mut self,
        desired_height: u16,
        anchor_area: Option<Rect>,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<()> {
        let screen_height = snapshot.height;
        let next_height = desired_height.max(1).min(screen_height);
        let current_anchor = self.state.area;
        let anchor_changed = anchor_area.zip(current_anchor).is_some_and(|(next, current)| {
            next.x != current.x || next.y != current.y || next.width != current.width
        });
        if self.terminal.is_some() && self.state.height() == next_height && !anchor_changed {
            return Ok(());
        }
        ensure_terminal_snapshot(&self.io, snapshot, "ensure_inline_terminal_height")?;

        let anchor = anchor_area.or(self.state.area);
        let cursor_y =
            anchor.map_or(self.state.owned_top, |area| area.y).min(screen_height.saturating_sub(1));
        let seed_cursor = Position { x: anchor.map_or(0, |area| area.x), y: cursor_y };
        let predicted_area = Rect::new(
            0,
            inline_viewport_top_after_create(cursor_y, next_height, screen_height),
            snapshot.width,
            next_height,
        );

        if self.terminal.is_some()
            && let Some(area) = current_anchor
        {
            self.clear_owned_area(
                inline_viewport_reconfigure_clear_area(area, predicted_area),
                "viewport_reconfigure",
                snapshot,
            )?;
        }

        self.io.move_cursor(seed_cursor).context("failed to restore inline viewport anchor")?;

        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_terminal_ensure",
            message = "inline terminal viewport ensured inside owned session region",
            outcome = "prepared",
            seed_cursor_x = seed_cursor.x,
            seed_cursor_y = seed_cursor.y,
            anchor_top = anchor.map(Rect::top),
            requested_height = desired_height,
            final_height = next_height,
            predicted_top = predicted_area.top(),
            predicted_bottom = predicted_area.bottom(),
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
        );

        let terminal = create_inline_terminal(&self.io, next_height, seed_cursor)?;
        self.track_owned_region_scroll(
            inline_viewport_scroll_rows_after_create(cursor_y, next_height, screen_height),
            screen_height,
            "inline_terminal_ensure",
        );
        self.terminal = Some(terminal);
        self.state.area = Some(predicted_area);
        self.mark_area_owned(predicted_area, screen_height, "inline_terminal_ensure");
        self.clear_ratatui_inline_viewport("inline_terminal_ensure", Some(snapshot))?;
        Ok(())
    }

    fn apply_inline_geometry_scroll(
        &mut self,
        geometry_plan: &InlineGeometryPlan,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<()> {
        if geometry_plan.scroll_rows_before_resize == 0 {
            return Ok(());
        }

        let area_after_scroll = geometry_plan.old_area_after_scroll.ok_or_else(|| {
            anyhow!("inline viewport resize scroll missing shifted area: plan={geometry_plan:?}")
        })?;
        self.append_blank_lines_for_owned_region(
            geometry_plan.scroll_rows_before_resize,
            snapshot,
        )?;
        self.state.area = Some(area_after_scroll);
        self.terminal = None;

        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_resize_scroll_applied",
            message = "terminal scrolled before expanding inline viewport",
            outcome = "success",
            rows = geometry_plan.scroll_rows_before_resize,
            old_top = geometry_plan.old_area.map(Rect::top),
            shifted_top = area_after_scroll.top(),
            target_top = geometry_plan.target_area.map(Rect::top),
            target_height = geometry_plan.height,
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
        );

        Ok(())
    }

    fn clear_inline_terminal_viewport(&mut self, reason: &'static str) -> anyhow::Result<()> {
        if self.clear_ratatui_inline_viewport(reason, None)? {
            return Ok(());
        }

        let Some(area) = self.state.area else {
            return Ok(());
        };
        let snapshot = self.io.snapshot().context("failed to read terminal size before clear")?;
        self.clear_owned_area(area, reason, snapshot)
    }

    fn clear_owned_region(&mut self, reason: &'static str) -> anyhow::Result<Option<Rect>> {
        let snapshot = self.io.snapshot().context("failed to read terminal size before clear")?;
        let (terminal_width, terminal_height) = (snapshot.width, snapshot.height);
        let top = self.state.owned_top.min(terminal_height);
        let bottom = self.state.owned_bottom.min(terminal_height);
        if top >= bottom {
            return Ok(None);
        }

        let area = Rect::new(0, top, terminal_width.max(1), bottom - top);
        self.clear_owned_area(
            area,
            reason,
            TerminalSnapshot::new(terminal_width, terminal_height),
        )?;
        Ok(Some(area))
    }

    fn draw_mutable_viewport<F>(
        &mut self,
        snapshot: TerminalSnapshot,
        render_mutable: F,
    ) -> anyhow::Result<Rect>
    where
        F: FnOnce(&mut ratatui::Frame<'_>, Rect),
    {
        if let Some(reason) = self.pending_native_clear_reason {
            self.clear_ratatui_inline_viewport(reason, Some(snapshot))?;
        }

        ensure_terminal_snapshot(&self.io, snapshot, "draw_mutable_viewport")?;
        let terminal = self
            .terminal
            .as_mut()
            .ok_or_else(|| anyhow!("inline chat terminal missing before draw"))?;
        let mut viewport_area = Rect::new(0, 0, 0, 0);
        terminal
            .draw(|frame| {
                viewport_area = frame.area();
                frame.render_widget(RatatuiClear, viewport_area);
                render_mutable(frame, viewport_area);
            })
            .context("failed to draw ratatui inline chat viewport")?;
        ensure_terminal_snapshot(&self.io, snapshot, "draw_mutable_viewport_complete")?;
        ensure_area_inside_snapshot(viewport_area, snapshot, "draw_mutable_viewport_area")?;

        Ok(viewport_area)
    }

    fn request_native_inline_clear(&mut self, reason: &'static str) {
        self.pending_native_clear_reason = Some(reason);
    }

    fn clear_ratatui_inline_viewport(
        &mut self,
        reason: &'static str,
        expected_snapshot: Option<TerminalSnapshot>,
    ) -> anyhow::Result<bool> {
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(false);
        };
        if let Some(snapshot) = expected_snapshot {
            ensure_terminal_snapshot(&self.io, snapshot, "ratatui_inline_clear_start")?;
        }
        let terminal_size =
            terminal.size().context("failed to read terminal size before ratatui inline clear")?;
        let terminal_snapshot = TerminalSnapshot::new(terminal_size.width, terminal_size.height);
        if let Some(snapshot) = expected_snapshot
            && terminal_snapshot != snapshot
        {
            return Err(TerminalResizeDuringDraw::new(
                snapshot,
                terminal_snapshot,
                "ratatui_inline_clear_size",
            )
            .into());
        }
        terminal.clear().context("failed to clear ratatui inline viewport")?;
        if let Some(snapshot) = expected_snapshot {
            ensure_terminal_snapshot(&self.io, snapshot, "ratatui_inline_clear_complete")?;
        }
        self.pending_native_clear_reason = None;
        if let Some(area) = self.state.area {
            self.state.owned_top =
                self.state.owned_top.min(area.top().min(terminal_snapshot.height));
            self.state.owned_bottom = terminal_snapshot.height;
        }

        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_native_viewport_cleared",
            message = "ratatui inline viewport cleared before mutable redraw",
            outcome = "success",
            reason,
            viewport_top = self.state.area.map(Rect::top),
            viewport_bottom = self.state.area.map(Rect::bottom),
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
        );

        Ok(true)
    }

    fn flush_queued_history(
        &mut self,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<FlushedHistory> {
        if self.replay.is_some() {
            return self.flush_replay_history(snapshot);
        }

        let mut flushed = FlushedHistory::default();
        while let Some(mut batch) = self.pending_history.pop_front() {
            flushed.flushed_rows = flushed.flushed_rows.saturating_add(self.insert_history_batch(
                &mut batch,
                snapshot,
                usize::MAX,
            )?);

            if batch.is_complete() {
                flushed.confirmed_ids.extend(batch.confirm_ids);
            } else {
                self.pending_history.push_front(batch);
                break;
            }
        }
        Ok(flushed)
    }

    fn flush_replay_history(
        &mut self,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<FlushedHistory> {
        if self.replay.is_none() {
            return Ok(FlushedHistory::default());
        }

        let mut flushed_rows = 0usize;
        while let Some(mut batch) =
            self.replay.as_mut().and_then(|replay| replay.pending_batches.pop_front())
        {
            flushed_rows = flushed_rows.saturating_add(self.insert_history_batch(
                &mut batch,
                snapshot,
                REPLAY_ROW_BUDGET.saturating_sub(flushed_rows),
            )?);

            if !batch.is_complete() {
                if let Some(replay) = self.replay.as_mut() {
                    replay.pending_batches.push_front(batch);
                }
                break;
            }

            if flushed_rows >= REPLAY_ROW_BUDGET {
                break;
            }
        }

        let replay_complete = self.replay.as_ref().is_some_and(ReplayState::is_complete);
        let confirmed_ids = if replay_complete {
            self.replay
                .as_ref()
                .map_or_else(Vec::new, |replay| replay.confirm_ids.iter().cloned().collect())
        } else {
            Vec::new()
        };
        if replay_complete {
            self.replay = None;
        }

        Ok(FlushedHistory {
            confirmed_ids,
            flushed_rows,
            replay_complete,
            replay_incomplete: !replay_complete,
        })
    }

    fn insert_history_batch(
        &mut self,
        batch: &mut PendingHistoryBatch,
        snapshot: TerminalSnapshot,
        row_budget: usize,
    ) -> anyhow::Result<usize> {
        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_history_insert_request",
            message = "history rows scheduled for ratatui inline insertion",
            outcome = "prepared",
            rows = batch.rows.len(),
            remaining_rows = batch.remaining_len(),
            confirm_ids = batch.confirm_ids.len(),
            batch_kind = ?batch.kind,
        );

        if batch.rows.is_empty() || batch.is_complete() {
            batch.next_row = batch.rows.len();
            return Ok(0);
        }

        if batch.rows.width != snapshot.width {
            bail!(
                "refusing inline history insert rendered at stale width: rendered_width={}, terminal_width={}, rows={}",
                batch.rows.width,
                snapshot.width,
                batch.rows.len()
            );
        }

        let mut inserted_rows = 0usize;
        while !batch.is_complete() && inserted_rows < row_budget {
            let remaining_rows =
                u16::try_from(batch.remaining_len().min(row_budget.saturating_sub(inserted_rows)))
                    .unwrap_or(u16::MAX);
            let plan = self.prepare_scrollback_insert_plan(remaining_rows, snapshot)?;
            if matches!(plan.action, ScrollbackInsertAction::RebuildVisibleRows) {
                tracing::debug!(
                    target: crate::logging::targets::APP_RENDER,
                    event_name = "inline_chat_history_insert_deferred",
                    message = "history batch remains pending because the inline viewport cannot be moved safely",
                    outcome = "deferred",
                    rows_remaining = batch.remaining_len(),
                    inserted_rows,
                    viewport = ?self.state.area,
                    terminal_height = snapshot.height,
                    max_insert_rows = plan.max_insert_rows_for_viewport,
                    batch_kind = ?batch.kind,
                );
                return Ok(inserted_rows);
            }

            let chunk_len = usize::from(plan.inserted_rows);
            if chunk_len == 0 {
                bail!(
                    "refusing inline history insert without a safe chunk: rows_remaining={}, viewport={:?}, terminal_height={}",
                    batch.remaining_len(),
                    self.state.area,
                    snapshot.height
                );
            }

            let start = batch.next_row;
            let end = start.saturating_add(chunk_len).min(batch.rows.len());
            self.insert_scrollback_chunk(batch.rows.slice(start..end), plan, snapshot)?;
            batch.next_row = end;
            inserted_rows = inserted_rows.saturating_add(end.saturating_sub(start));
        }

        Ok(inserted_rows)
    }

    fn prepare_scrollback_insert_plan(
        &self,
        row_count: u16,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<ScrollbackInsertPlan> {
        let area = self.state.area.ok_or_else(|| {
            anyhow!("inline chat viewport missing before scrollback insert guard")
        })?;
        let plan = plan_owned_insert(area, self.state.owned_top, row_count, snapshot.height);

        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_scrollback_insert_ownership_plan",
            message = "scrollback insert checked against owned terminal region",
            outcome = ?plan.action,
            rows = row_count,
            planned_rows = plan.inserted_rows,
            viewport_top = area.top(),
            viewport_bottom = area.bottom(),
            viewport_after_scroll_top = plan.viewport_after_scroll.top(),
            viewport_after_insert_top = plan.viewport_after_insert.top(),
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
            terminal_height = snapshot.height,
            available_below = plan.available_below,
            max_insert_rows_for_viewport = plan.max_insert_rows_for_viewport,
            scroll_rows_before_insert = plan.scroll_rows_before_insert,
        );

        Ok(plan)
    }

    fn insert_scrollback_chunk(
        &mut self,
        rows: &[Line<'static>],
        plan: ScrollbackInsertPlan,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<()> {
        ensure_terminal_snapshot(&self.io, snapshot, "scrollback_insert_start")?;
        if plan.scroll_rows_before_insert > 0 {
            self.append_blank_lines_for_owned_region(plan.scroll_rows_before_insert, snapshot)?;
            self.state.area = Some(plan.viewport_after_scroll);
            self.terminal = None;
            self.ensure_inline_terminal_height(
                plan.viewport_after_scroll.height,
                Some(plan.viewport_after_scroll),
                snapshot,
            )?;
        }
        ensure_terminal_snapshot(&self.io, snapshot, "scrollback_insert_before_insert")?;

        let before_area = self
            .state
            .area
            .ok_or_else(|| anyhow!("inline chat viewport missing before scrollback insert"))?;
        if before_area != plan.viewport_after_scroll {
            bail!(
                "inline scrollback insert pre-scroll mismatch: expected={:?}, actual={:?}, rows={}",
                plan.viewport_after_scroll,
                before_area,
                plan.inserted_rows
            );
        }

        let rendered_rows = rows.to_vec();
        let terminal = self
            .terminal
            .as_mut()
            .ok_or_else(|| anyhow!("inline chat terminal missing before scrollback insert"))?;
        terminal
            .insert_before(plan.inserted_rows, |buffer| {
                Paragraph::new(rendered_rows).render(buffer.area, buffer);
            })
            .context("failed to insert committed chat rows above inline viewport")?;
        ensure_terminal_snapshot(&self.io, snapshot, "scrollback_insert_complete")?;
        self.request_native_inline_clear("scrollback_insert");

        let after_area =
            viewport_area_after_insert_exact(before_area, plan.inserted_rows, snapshot.height)
                .ok_or_else(|| {
                    anyhow!(
                        "inline scrollback insert could not move viewport exactly: viewport={:?}, rows={}, terminal_height={}",
                        before_area,
                        plan.inserted_rows,
                        snapshot.height
                    )
                })?;
        if after_area != plan.viewport_after_insert {
            bail!(
                "inline scrollback insert postcondition mismatch: expected={:?}, actual={:?}, rows={}",
                plan.viewport_after_insert,
                after_area,
                plan.inserted_rows
            );
        }

        self.state.area = Some(after_area);
        self.mark_area_owned(
            Rect::new(
                0,
                before_area.top().min(after_area.top()),
                snapshot.width,
                after_area.bottom().saturating_sub(before_area.top().min(after_area.top())),
            ),
            snapshot.height,
            "scrollback_insert",
        );
        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_scrollback_insert_applied",
            message = "stable chat rows inserted before ratatui inline viewport",
            outcome = "success",
            inserted_rows = plan.inserted_rows,
            scroll_rows_before_insert = plan.scroll_rows_before_insert,
            viewport_top_before = plan.viewport_before.top(),
            viewport_top_after_scroll = before_area.top(),
            viewport_top_after = after_area.top(),
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
            insert_action = ?plan.action,
        );

        Ok(())
    }

    fn append_blank_lines_for_owned_region(
        &mut self,
        rows: u16,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<()> {
        if rows == 0 {
            return Ok(());
        }

        ensure_terminal_snapshot(&self.io, snapshot, "owned_region_growth_start")?;
        let bottom = snapshot.height.saturating_sub(1);
        self.io.append_blank_lines(bottom, rows)?;
        ensure_terminal_snapshot(&self.io, snapshot, "owned_region_growth_complete")?;
        self.request_native_inline_clear("owned_region_growth");

        let old_top = self.state.owned_top;
        let old_bottom = self.state.owned_bottom;
        self.state.owned_top = self.state.owned_top.saturating_sub(rows);
        self.state.owned_bottom = snapshot.height;
        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_owned_region_expanded",
            message = "inline chat owned region expanded by appending terminal lines",
            outcome = "success",
            rows,
            old_owned_top = old_top,
            old_owned_bottom = old_bottom,
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
            terminal_height = snapshot.height,
        );

        Ok(())
    }

    fn track_owned_region_scroll(&mut self, rows: u16, terminal_height: u16, reason: &'static str) {
        if rows == 0 || self.state.owned_top == self.state.owned_bottom {
            return;
        }

        let old_top = self.state.owned_top;
        let old_bottom = self.state.owned_bottom;
        self.state.owned_top = self.state.owned_top.saturating_sub(rows).min(terminal_height);
        self.state.owned_bottom = self.state.owned_bottom.saturating_sub(rows).min(terminal_height);
        self.state.area = self.state.area.map(|area| shift_area_up(area, rows));
        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_owned_region_scrolled",
            message = "inline chat ownership range shifted after terminal scroll",
            outcome = "success",
            reason,
            rows,
            old_owned_top = old_top,
            old_owned_bottom = old_bottom,
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
            terminal_height,
        );
    }

    fn anchor_next_viewport_to_cleared_region(&mut self, area: Rect) {
        self.state.area = Some(Rect::new(area.x, area.y, area.width.max(1), 1));
        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_session_boundary_anchor_reset",
            message = "next inline viewport anchored to top of cleared session region",
            outcome = "success",
            anchor_top = area.top(),
            anchor_bottom = area.top().saturating_add(1),
            cleared_top = area.top(),
            cleared_bottom = area.bottom(),
        );
    }

    fn clear_owned_area(
        &mut self,
        area: Rect,
        reason: &'static str,
        snapshot: TerminalSnapshot,
    ) -> anyhow::Result<()> {
        if area.is_empty() {
            return Ok(());
        }

        ensure_terminal_snapshot(&self.io, snapshot, "clear_owned_area")?;
        let visible_bottom = self.state.owned_bottom.min(snapshot.height);
        if area.top() < self.state.owned_top || area.bottom() > visible_bottom {
            bail!(
                "refusing to clear outside inline chat owned region: clear={:?}, owned={}..{}, terminal_height={}",
                area,
                self.state.owned_top,
                self.state.owned_bottom,
                snapshot.height
            );
        }

        self.io.clear_lines(area.top()..area.bottom())?;
        if self.terminal.is_some() {
            self.request_native_inline_clear(reason);
        }

        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_owned_region_cleared",
            message = "inline chat rows cleared inside owned terminal region",
            outcome = "success",
            reason,
            clear_top = area.top(),
            clear_bottom = area.bottom(),
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
        );

        Ok(())
    }

    fn mark_area_owned(&mut self, area: Rect, terminal_height: u16, reason: &'static str) {
        if area.is_empty() {
            return;
        }

        let old_top = self.state.owned_top;
        let old_bottom = self.state.owned_bottom;
        self.state.owned_top = self.state.owned_top.min(area.top().min(terminal_height));
        self.state.owned_bottom = self.state.owned_bottom.max(area.bottom().min(terminal_height));
        if self.state.owned_top == old_top && self.state.owned_bottom == old_bottom {
            return;
        }

        tracing::debug!(
            target: crate::logging::targets::APP_RENDER,
            event_name = "inline_chat_owned_region_marked",
            message = "inline chat terminal ownership range updated",
            outcome = "success",
            reason,
            area_top = area.top(),
            area_bottom = area.bottom(),
            old_owned_top = old_top,
            old_owned_bottom = old_bottom,
            owned_top = self.state.owned_top,
            owned_bottom = self.state.owned_bottom,
            terminal_height,
        );
    }
}

fn create_inline_terminal<I: TerminalIo>(
    io: &I,
    height: u16,
    seed_cursor: Position,
) -> anyhow::Result<InlineTerminal<I>> {
    let backend =
        super::tracked_cursor_backend::TrackedCursorBackend::new(io.backend(), seed_cursor);

    Terminal::with_options(backend, TerminalOptions { viewport: Viewport::Inline(height.max(1)) })
        .context("failed to construct ratatui inline chat terminal")
}

fn ensure_terminal_snapshot(
    io: &impl TerminalIo,
    expected: TerminalSnapshot,
    phase: &'static str,
) -> anyhow::Result<()> {
    let actual = io.snapshot().context("failed to read terminal size during inline draw")?;
    if actual != expected {
        return Err(TerminalResizeDuringDraw::new(expected, actual, phase).into());
    }
    Ok(())
}

fn ensure_area_inside_snapshot(
    area: Rect,
    snapshot: TerminalSnapshot,
    phase: &'static str,
) -> anyhow::Result<()> {
    if area.right() > snapshot.width || area.bottom() > snapshot.height {
        bail!(
            "inline chat viewport area outside terminal snapshot at {phase}: area={area:?}, snapshot={snapshot:?}",
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InlineGeometryPlan {
    pub(crate) old_area: Option<Rect>,
    pub(crate) old_area_after_scroll: Option<Rect>,
    pub(crate) target_area: Option<Rect>,
    pub(crate) height: u16,
    pub(crate) scroll_rows_before_resize: u16,
}

pub(crate) fn plan_inline_geometry(
    last_frame_area: Option<Rect>,
    desired_height: u16,
    terminal_width: u16,
    terminal_height: u16,
) -> InlineGeometryPlan {
    let screen_height = terminal_height.max(1);
    let screen_width = terminal_width.max(1);
    let height = desired_height.max(1).min(screen_height);
    let previous_area = last_frame_area.filter(|area| !area.is_empty());
    let old_area =
        previous_area.and_then(|area| clip_rect_to_terminal(area, screen_width, screen_height));
    let scroll_rows_before_resize =
        old_area.filter(|area| height > area.height).map_or(0, |area| {
            let growth = height.saturating_sub(area.height);
            let available_below = screen_height.saturating_sub(area.bottom());
            growth.saturating_sub(available_below)
        });
    let old_area_after_scroll = old_area.map(|area| shift_area_up(area, scroll_rows_before_resize));
    let anchor_area = old_area_after_scroll
        .or_else(|| previous_area.map(|area| Rect::new(0, area.y, screen_width, height)));
    let target_area = anchor_area.map(|area| {
        let max_top = screen_height.saturating_sub(height);
        Rect::new(0, area.y.min(max_top), screen_width, height)
    });
    InlineGeometryPlan {
        old_area,
        old_area_after_scroll,
        target_area,
        height,
        scroll_rows_before_resize,
    }
}

fn inline_viewport_top_after_create(cursor_y: u16, height: u16, terminal_height: u16) -> u16 {
    let screen_height = terminal_height.max(1);
    let row = cursor_y.min(screen_height.saturating_sub(1));
    let lines_after_cursor = height.max(1).saturating_sub(1);
    let available_lines = screen_height.saturating_sub(row).saturating_sub(1);
    row.saturating_sub(lines_after_cursor.saturating_sub(available_lines))
}

fn inline_viewport_scroll_rows_after_create(
    cursor_y: u16,
    height: u16,
    terminal_height: u16,
) -> u16 {
    cursor_y
        .min(terminal_height.max(1).saturating_sub(1))
        .saturating_sub(inline_viewport_top_after_create(cursor_y, height, terminal_height))
}

fn shift_area_up(area: Rect, rows: u16) -> Rect {
    Rect::new(area.x, area.y.saturating_sub(rows), area.width, area.height)
}

fn clip_rect_to_terminal(area: Rect, terminal_width: u16, terminal_height: u16) -> Option<Rect> {
    if area.is_empty() || area.x >= terminal_width || area.y >= terminal_height {
        return None;
    }

    let right = area.right().min(terminal_width);
    let bottom = area.bottom().min(terminal_height);
    let width = right.saturating_sub(area.x);
    let height = bottom.saturating_sub(area.y);
    let clipped = Rect::new(area.x, area.y, width, height);
    (!clipped.is_empty()).then_some(clipped)
}

fn inline_viewport_reconfigure_clear_area(current_area: Rect, predicted_area: Rect) -> Rect {
    union_rect(current_area, predicted_area)
}

fn union_rect(first: Rect, second: Rect) -> Rect {
    let left = first.x.min(second.x);
    let top = first.y.min(second.y);
    let right = first.x.saturating_add(first.width).max(second.x.saturating_add(second.width));
    let bottom = first.y.saturating_add(first.height).max(second.y.saturating_add(second.height));
    Rect::new(left, top, right.saturating_sub(left), bottom.saturating_sub(top))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScrollbackInsertPlan {
    inserted_rows: u16,
    scroll_rows_before_insert: u16,
    viewport_before: Rect,
    viewport_after_scroll: Rect,
    viewport_after_insert: Rect,
    available_below: u16,
    max_insert_rows_for_viewport: u16,
    action: ScrollbackInsertAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrollbackInsertAction {
    Insert,
    SplitBatch,
    RebuildVisibleRows,
}

fn plan_owned_insert(
    viewport_area: Rect,
    owned_top: u16,
    inserted_rows: u16,
    terminal_height: u16,
) -> ScrollbackInsertPlan {
    let screen_height = terminal_height.max(1);
    let empty_area = Rect::new(viewport_area.x, viewport_area.y, viewport_area.width, 0);
    if viewport_area.is_empty()
        || viewport_area.top() < owned_top
        || viewport_area.bottom() > screen_height
    {
        return ScrollbackInsertPlan {
            inserted_rows: 0,
            scroll_rows_before_insert: 0,
            viewport_before: viewport_area,
            viewport_after_scroll: viewport_area,
            viewport_after_insert: empty_area,
            available_below: 0,
            max_insert_rows_for_viewport: 0,
            action: ScrollbackInsertAction::RebuildVisibleRows,
        };
    }

    let available_below = screen_height.saturating_sub(viewport_area.bottom());
    // With one terminal row ratatui streams the batch through that row into
    // scrollback and leaves the viewport in place. Bound the batch so a resize
    // can still interrupt between native insertion calls.
    let max_insert_rows_for_viewport = if screen_height == 1 {
        u16::try_from(REPLAY_ROW_BUDGET).unwrap_or(u16::MAX)
    } else {
        screen_height.saturating_sub(viewport_area.height)
    };
    let planned_rows = inserted_rows.min(max_insert_rows_for_viewport);
    if planned_rows == 0 {
        return ScrollbackInsertPlan {
            inserted_rows: 0,
            scroll_rows_before_insert: 0,
            viewport_before: viewport_area,
            viewport_after_scroll: viewport_area,
            viewport_after_insert: empty_area,
            available_below,
            max_insert_rows_for_viewport,
            action: ScrollbackInsertAction::RebuildVisibleRows,
        };
    }

    let scroll_rows_before_insert =
        if screen_height == 1 { 0 } else { planned_rows.saturating_sub(available_below) };
    if scroll_rows_before_insert > viewport_area.top() {
        return ScrollbackInsertPlan {
            inserted_rows: 0,
            scroll_rows_before_insert: 0,
            viewport_before: viewport_area,
            viewport_after_scroll: viewport_area,
            viewport_after_insert: empty_area,
            available_below,
            max_insert_rows_for_viewport,
            action: ScrollbackInsertAction::RebuildVisibleRows,
        };
    }

    let viewport_after_scroll = shift_area_up(viewport_area, scroll_rows_before_insert);
    let Some(viewport_after_insert) =
        viewport_area_after_insert_exact(viewport_after_scroll, planned_rows, screen_height)
    else {
        return ScrollbackInsertPlan {
            inserted_rows: 0,
            scroll_rows_before_insert: 0,
            viewport_before: viewport_area,
            viewport_after_scroll,
            viewport_after_insert: empty_area,
            available_below,
            max_insert_rows_for_viewport,
            action: ScrollbackInsertAction::RebuildVisibleRows,
        };
    };

    let action = if inserted_rows > planned_rows {
        ScrollbackInsertAction::SplitBatch
    } else {
        ScrollbackInsertAction::Insert
    };

    ScrollbackInsertPlan {
        inserted_rows: planned_rows,
        scroll_rows_before_insert,
        viewport_before: viewport_area,
        viewport_after_scroll,
        viewport_after_insert,
        available_below,
        max_insert_rows_for_viewport,
        action,
    }
}

fn viewport_area_after_insert_exact(
    area: Rect,
    inserted_rows: u16,
    terminal_height: u16,
) -> Option<Rect> {
    let screen_height = terminal_height.max(1);
    if area.is_empty() || area.bottom() > screen_height {
        return None;
    }
    if screen_height == 1 {
        return Some(area);
    }
    if inserted_rows > screen_height.saturating_sub(area.bottom()) {
        return None;
    }

    Some(Rect::new(area.x, area.y.saturating_add(inserted_rows), area.width, area.height))
}

fn log_inline_geometry_plan(plan: &InlineGeometryPlan) {
    if plan.old_area == plan.target_area {
        return;
    }

    tracing::debug!(
        target: crate::logging::targets::APP_RENDER,
        event_name = "inline_chat_geometry_reconciled",
        message = "inline viewport geometry reconciled before draw",
        outcome = "prepared",
        old_top = plan.old_area.map(Rect::top),
        old_height = plan.old_area.map(|area| area.height),
        shifted_top = plan.old_area_after_scroll.map(Rect::top),
        target_top = plan.target_area.map(Rect::top),
        target_height = plan.target_area.map(|area| area.height),
        scroll_rows_before_resize = plan.scroll_rows_before_resize,
    );
}

#[cfg(test)]
pub(super) mod test_io;

#[cfg(test)]
mod tests {
    use super::{
        ChatTerminal, HistoryBatchKind, PendingHistoryBatch, RenderedHistoryRows,
        plan_inline_geometry, plan_owned_insert,
    };
    use ratatui::layout::Rect;
    use ratatui::text::Line;
    use ratatui::widgets::Paragraph;

    fn output_id() -> crate::app::HistoryOutputId {
        crate::app::HistoryOutputId::AssistantLabel(crate::app::ChatMessageId::new())
    }
    fn history_batch(
        kind: HistoryBatchKind,
        texts: &[String],
        id: crate::app::HistoryOutputId,
    ) -> PendingHistoryBatch {
        PendingHistoryBatch::new(
            kind,
            RenderedHistoryRows::new(32, texts.iter().cloned().map(Line::from).collect()),
            vec![id],
        )
    }
    fn owner_draw(
        owner: &mut ChatTerminal<super::test_io::TestIo>,
        io: &super::test_io::TestIo,
        texts: &[String],
    ) -> super::ChatDrawOutcome {
        use super::TerminalIo;
        owner
            .draw_chat_frame(
                super::ChatDrawRequest {
                    requested_inline_height: u16::try_from(texts.len()).unwrap(),
                    terminal: io.snapshot().unwrap(),
                },
                |frame, area| {
                    frame.render_widget(
                        Paragraph::new(texts.iter().cloned().map(Line::from).collect::<Vec<_>>()),
                        area,
                    );
                },
            )
            .unwrap()
    }
    fn text_rows(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|s| (*s).to_owned()).collect()
    }
    fn assert_once_in_order(io: &super::test_io::TestIo, expected: &[String]) {
        let rows = io.transcript();
        let mut previous = None;
        for text in expected {
            let positions = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| *row == text)
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            assert_eq!(positions.len(), 1, "{text}: {rows:?}");
            if let Some(before) = previous {
                assert!(before < positions[0], "{rows:?}");
            }
            previous = Some(positions[0]);
        }
    }
    #[test]
    fn a_frame_reads_the_terminal_size_only_before_it_writes() {
        let io = super::test_io::TestIo::new(32, 10);
        let mut owner = ChatTerminal::with_io(0, io.clone());
        let live = text_rows(&["draft", "status"]);
        owner_draw(&mut owner, &io, &live);

        // One read builds the request; the viewport draw checks before and after it writes.
        io.take_size_reads();
        owner_draw(&mut owner, &io, &live);
        assert_eq!(io.take_size_reads(), 3);

        // Inserting history and growing the viewport still check before they write.
        owner.queue_static_history(history_batch(
            HistoryBatchKind::Normal,
            &text_rows(&["history"]),
            output_id(),
        ));
        owner_draw(&mut owner, &io, &text_rows(&["draft", "status", "grown"]));
        assert!(io.take_size_reads() > 3);
        assert_once_in_order(&io, &text_rows(&["history", "draft", "status", "grown"]));
    }

    #[test]
    fn queued_history_preserves_live_cells_and_clears_shrunken_rows() {
        for (screen_height, height, seed, expected_top) in
            [(12, 1, 2, 4), (12, 3, 2, 4), (12, 12, 2, 0), (1, 1, 0, 0), (2, 2, 0, 0)]
        {
            let io = super::test_io::TestIo::new(32, screen_height);
            if seed > 0 {
                io.seed_row(0, "outside-a");
                io.seed_row(1, "outside-b");
            }
            let mut owner = ChatTerminal::with_io(seed, io.clone());
            let mut live = (0..height).map(|i| format!("live-{i}")).collect::<Vec<_>>();
            live[0] = "draft".into();
            owner_draw(&mut owner, &io, &live);
            io.take_operations();
            let id = output_id();
            owner.queue_static_history(history_batch(
                HistoryBatchKind::Normal,
                &text_rows(&["history-a", "history-b"]),
                id.clone(),
            ));
            if height > 1 {
                live[1] = "new-status".into();
            }
            let drawn = owner_draw(&mut owner, &io, &live);
            assert_eq!(drawn.flushed_history.confirmed_ids, [id]);
            assert_eq!(drawn.viewport_area, Rect::new(0, expected_top, 32, height));
            assert_eq!(
                &io.screen_rows()[usize::from(expected_top)..usize::from(expected_top + height)],
                live
            );
            if height == 1 {
                use super::test_io::Operation;
                let operations = io.take_operations();
                let clear = operations
                    .iter()
                    .position(|op| {
                        matches!(op, Operation::Clear(ratatui::backend::ClearType::AfterCursor))
                    })
                    .expect("native clear before repainting unchanged live cells");
                assert!(
                    operations[clear + 1..].iter().any(|op| match op {
                        Operation::Draw(cells) => "draft".chars().enumerate().all(|(x, ch)| cells
                            .iter()
                            .any(|(cx, cy, c)| usize::from(*cx) == x
                                && *cy == expected_top
                                && c.symbol() == ch.to_string())),
                        _ => false,
                    }),
                    "unchanged draft must actually be repainted after clear"
                );
            }
            let mut expected =
                if seed > 0 { text_rows(&["outside-a", "outside-b"]) } else { Vec::new() };
            expected.extend(text_rows(&["history-a", "history-b"]));
            expected.extend(live.clone());
            assert_once_in_order(&io, &expected);
            let repeated = owner_draw(&mut owner, &io, &live);
            assert!(repeated.flushed_history.confirmed_ids.is_empty());
            assert_once_in_order(&io, &expected);
            if height == 3 {
                let small = owner_draw(&mut owner, &io, &text_rows(&["draft"]));
                assert_eq!(small.viewport_area, Rect::new(0, 4, 32, 1));
                assert_eq!(&io.screen_rows()[4..7], ["draft", "", ""]);
                assert_once_in_order(
                    &io,
                    &text_rows(&["outside-a", "outside-b", "history-a", "history-b", "draft"]),
                );
            }
            assert_eq!(io.queries(), 0);
        }
    }
    #[test]
    fn insertion_policy_preserves_safe_progress_and_required_placement() {
        for (y, owned, requested, progress, scroll, final_y) in [
            (22, 22, 9, 9, 0, 31),
            (22, 22, 10, 10, 0, 32),
            (28, 20, 9, 9, 5, 32),
            (28, 3, 40, 32, 28, 32),
        ] {
            let plan = plan_owned_insert(Rect::new(0, y, 120, 5), owned, requested, 37);
            assert_eq!(plan.inserted_rows, progress);
            assert_eq!(plan.scroll_rows_before_insert, scroll);
            assert_eq!(plan.viewport_after_insert, Rect::new(0, final_y, 120, 5));
        }
    }
    #[test]
    fn geometry_keeps_the_anchor_unless_growth_requires_scroll() {
        for (old, desired, target, scroll) in [
            (Rect::new(0, 22, 120, 4), 4, Rect::new(0, 22, 120, 4), 0),
            (Rect::new(0, 22, 120, 4), 8, Rect::new(0, 22, 120, 8), 0),
            (Rect::new(0, 32, 120, 4), 8, Rect::new(0, 29, 120, 8), 3),
            (Rect::new(0, 17, 120, 20), 4, Rect::new(0, 17, 120, 4), 0),
        ] {
            let plan = plan_inline_geometry(Some(old), desired, 120, 37);
            assert_eq!(plan.target_area, Some(target));
            assert_eq!(plan.scroll_rows_before_resize, scroll);
        }
    }
    #[test]
    fn resized_terminal_clips_old_geometry_and_paints_the_full_requested_region() {
        for (top, old_height, new_height, requested, clipped, target, scroll) in [
            (32, 8, 37, 8, Some(Rect::new(0, 32, 32, 5)), Rect::new(0, 29, 32, 8), 3),
            (34, 6, 20, 11, None, Rect::new(0, 9, 32, 11), 0),
        ] {
            let io = super::test_io::TestIo::new(40, 40);
            io.seed_row(0, "outside");
            let mut owner = ChatTerminal::with_io(top, io.clone());
            let old = (0..old_height).map(|i| format!("stale-{i}")).collect::<Vec<_>>();
            owner_draw(&mut owner, &io, &old);
            io.resize(32, new_height);
            let plan = plan_inline_geometry(
                Some(Rect::new(0, top, 40, old_height)),
                requested,
                32,
                new_height,
            );
            assert_eq!(plan.old_area, clipped);
            assert_eq!(plan.target_area, Some(target));
            assert_eq!(plan.scroll_rows_before_resize, scroll);
            let current = (0..requested).map(|i| format!("current-{i}")).collect::<Vec<_>>();
            let drawn = owner_draw(&mut owner, &io, &current);
            assert_eq!(drawn.viewport_area, target);
            assert_eq!(
                &io.screen_rows()[usize::from(target.top())..usize::from(target.bottom())],
                current
            );
            assert!(!io.screen_rows().iter().any(|r| r.starts_with("stale-")));
            assert_once_in_order(&io, &["outside".into()]);
        }
    }
    #[test]
    fn replay_delivers_every_row_before_confirming_finished_input_once() {
        let io = super::test_io::TestIo::new(32, 8);
        let mut owner = ChatTerminal::with_io(0, io.clone());
        let live = text_rows(&["LIVE"]);
        let first = output_id();
        let second = output_id();
        owner.queue_replay(
            32,
            vec![history_batch(
                HistoryBatchKind::Replay,
                &text_rows(&["prefix-a", "prefix-b"]),
                first.clone(),
            )],
            vec![first.clone()],
            false,
        );
        let prefix = owner_draw(&mut owner, &io, &live);
        assert!(prefix.flushed_history.confirmed_ids.is_empty());
        assert_once_in_order(&io, &text_rows(&["prefix-a", "prefix-b", "LIVE"]));
        let waiting = owner_draw(&mut owner, &io, &live);
        assert!(waiting.flushed_history.confirmed_ids.is_empty());
        assert!(waiting.flushed_history.replay_incomplete);
        owner.queue_replay(
            32,
            vec![
                history_batch(HistoryBatchKind::Replay, &text_rows(&["continued"]), first.clone()),
                history_batch(HistoryBatchKind::Replay, &text_rows(&["second"]), second.clone()),
            ],
            vec![first.clone(), second.clone()],
            true,
        );
        let done = owner_draw(&mut owner, &io, &live);
        assert_eq!(
            done.flushed_history
                .confirmed_ids
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            [first, second].into_iter().collect()
        );
        assert_once_in_order(
            &io,
            &text_rows(&["prefix-a", "prefix-b", "continued", "second", "LIVE"]),
        );
        assert!(owner_draw(&mut owner, &io, &live).flushed_history.confirmed_ids.is_empty());

        let io = super::test_io::TestIo::new(32, 6);
        let mut owner = ChatTerminal::with_io(0, io.clone());
        let count = crate::ui::layout_control::REPLAY_ROW_BUDGET * 2 + 3;
        let expected = (0..count).map(|i| format!("delivered-{i:03}")).collect::<Vec<_>>();
        let id = output_id();
        owner.queue_replay(
            32,
            vec![history_batch(HistoryBatchKind::Replay, &expected, id.clone())],
            vec![id.clone()],
            true,
        );
        let first_draw = owner_draw(&mut owner, &io, &live);
        let mut delivered =
            io.transcript().into_iter().filter(|r| r.starts_with("delivered-")).collect::<Vec<_>>();
        assert!(!delivered.is_empty() && delivered.len() < expected.len());
        assert_eq!(delivered, expected[..delivered.len()]);
        assert!(first_draw.flushed_history.confirmed_ids.is_empty());
        for _ in 0..expected.len() {
            let outcome = owner_draw(&mut owner, &io, &live);
            delivered =
                io.transcript().into_iter().filter(|r| r.starts_with("delivered-")).collect();
            assert_eq!(delivered, expected[..delivered.len()]);
            if delivered.len() == expected.len() {
                assert_eq!(outcome.flushed_history.confirmed_ids, std::slice::from_ref(&id));
                break;
            }
            assert!(outcome.flushed_history.confirmed_ids.is_empty());
        }
        assert_eq!(delivered, expected);
        let repeated = owner_draw(&mut owner, &io, &live);
        assert!(repeated.flushed_history.confirmed_ids.is_empty());
        assert_once_in_order(&io, &expected);
        owner.queue_replay(32, Vec::new(), Vec::new(), false);
        assert!(owner_draw(&mut owner, &io, &live).flushed_history.replay_incomplete);
        owner.queue_replay(32, Vec::new(), Vec::new(), true);
        assert!(owner_draw(&mut owner, &io, &live).flushed_history.replay_complete);
    }
    #[test]
    fn clear_after_inline_creation_preserves_scrolled_outside_content() {
        for (seed, expected_top) in [(3, 3), (6, 4)] {
            let io = super::test_io::TestIo::new(32, 8);
            let outside = (0..seed).map(|i| format!("outside-{i}")).collect::<Vec<_>>();
            for (y, text) in outside.iter().enumerate() {
                io.seed_row(u16::try_from(y).unwrap(), text);
            }
            let mut owner = ChatTerminal::with_io(seed, io.clone());
            let old = text_rows(&["old-a", "old-b", "old-c", "old-d"]);
            assert_eq!(
                owner_draw(&mut owner, &io, &old).viewport_area,
                Rect::new(0, expected_top, 32, 4)
            );
            assert_once_in_order(&io, &outside);
            owner.reset_visible().unwrap();
            assert_once_in_order(&io, &outside);
            assert!(!io.transcript().iter().any(|r| r.starts_with("old-")));
            let new = text_rows(&["new-a", "new-b"]);
            assert_eq!(
                owner_draw(&mut owner, &io, &new).viewport_area,
                Rect::new(0, expected_top, 32, 2)
            );
            assert_eq!(
                &io.screen_rows()[usize::from(expected_top)..usize::from(expected_top + 2)],
                new
            );
            assert_once_in_order(&io, &outside);
        }
    }
    #[test]
    fn visible_reset_discards_old_work_and_reuses_the_cleared_anchor() {
        for replay in [false, true] {
            let io = super::test_io::TestIo::new(32, 12);
            io.seed_row(0, "outside-a");
            io.seed_row(1, "outside-b");
            let mut owner = ChatTerminal::with_io(2, io.clone());
            let old = text_rows(&["old-live", "old-footer"]);
            owner_draw(&mut owner, &io, &old);
            let old_id = output_id();
            owner.queue_static_history(history_batch(
                HistoryBatchKind::Normal,
                &text_rows(&["old-committed"]),
                old_id.clone(),
            ));
            owner_draw(&mut owner, &io, &old);
            if replay {
                owner.queue_replay(
                    32,
                    vec![history_batch(
                        HistoryBatchKind::Replay,
                        &text_rows(&["old-replay-prefix"]),
                        old_id.clone(),
                    )],
                    vec![old_id.clone()],
                    false,
                );
                assert!(owner_draw(&mut owner, &io, &old).flushed_history.confirmed_ids.is_empty());
                owner.queue_replay(
                    32,
                    vec![history_batch(
                        HistoryBatchKind::Replay,
                        &text_rows(&["old-pending"]),
                        old_id.clone(),
                    )],
                    vec![old_id],
                    false,
                );
            } else {
                owner.queue_static_history(history_batch(
                    HistoryBatchKind::Normal,
                    &text_rows(&["old-pending"]),
                    old_id,
                ));
            }
            owner.reset_visible().unwrap();
            let new = text_rows(&["new-live", "new-footer"]);
            let first = owner_draw(&mut owner, &io, &new);
            assert_eq!(first.viewport_area, Rect::new(0, 2, 32, 2));
            assert!(first.flushed_history.confirmed_ids.is_empty());
            assert!(!io.transcript().iter().any(|r| r.starts_with("old-")));
            let new_id = output_id();
            owner.queue_static_history(history_batch(
                HistoryBatchKind::Normal,
                &text_rows(&["new-committed"]),
                new_id.clone(),
            ));
            assert_eq!(owner_draw(&mut owner, &io, &new).flushed_history.confirmed_ids, [new_id]);
            assert_once_in_order(
                &io,
                &text_rows(&["outside-a", "outside-b", "new-committed", "new-live", "new-footer"]),
            );
        }
    }
}
