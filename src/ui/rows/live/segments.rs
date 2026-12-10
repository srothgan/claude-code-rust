// SPDX-License-Identifier: Apache-2.0
use std::borrow::Cow;
use std::collections::BTreeSet;

use ratatui::text::Line;

use crate::app::HistoryOutputId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SerializedLiveRows {
    rows: Vec<Line<'static>>,
    segments: Vec<LiveRowSegment>,
    /// The rows depend on the frame time, so the same inputs at a later time can differ.
    reads_clock: bool,
}

impl SerializedLiveRows {
    pub(crate) fn new(rows: Vec<Line<'static>>, segments: Vec<LiveRowSegment>) -> Self {
        Self { rows, segments, reads_clock: false }
    }

    pub(crate) fn mark_reads_clock(&mut self) {
        self.reads_clock = true;
    }

    pub(crate) const fn reads_clock(&self) -> bool {
        self.reads_clock
    }

    pub(crate) fn append(&mut self, mut next: Self) {
        let offset = self.rows.len();
        for segment in &mut next.segments {
            segment.start_row += offset;
            segment.end_row += offset;
        }
        if let (Some(last), Some(first)) = (self.segments.last_mut(), next.segments.first())
            && last.end_row == first.start_row
            && last.msg_idx == first.msg_idx
            && last.block_idx == first.block_idx
            && last.kind == first.kind
            && first.ids.iter().all(|id| last.ids.contains(id))
        {
            last.end_row = first.end_row;
            last.commit_ready &= first.commit_ready;
            next.segments.remove(0);
        }
        self.rows.append(&mut next.rows);
        self.segments.append(&mut next.segments);
        self.reads_clock |= next.reads_clock;
    }

    /// Removes up to `count` leading rows and returns how many it removed, with the ids of the
    /// segments it removed entirely. A segment cut partway keeps its remaining rows.
    pub(crate) fn drop_leading_rows(&mut self, count: usize) -> (usize, Vec<HistoryOutputId>) {
        let count = count.min(self.rows.len());
        if count == 0 {
            return (0, Vec::new());
        }
        self.rows.drain(..count);
        let mut removed = Vec::new();
        self.segments.retain_mut(|segment| {
            if segment.end_row <= count {
                removed.extend(segment.ids.iter().cloned());
                return false;
            }
            segment.start_row = segment.start_row.saturating_sub(count);
            segment.end_row -= count;
            true
        });
        (count, removed)
    }

    /// A preceding mutable segment prevents later chunks from entering scrollback.
    pub(crate) fn defer_commit(&mut self) {
        for segment in &mut self.segments {
            segment.commit_ready = false;
        }
    }

    #[cfg(test)]
    pub(crate) fn from_parts_for_test(
        rows: Vec<Line<'static>>,
        segments: Vec<LiveRowSegment>,
    ) -> Self {
        Self::new(rows, segments)
    }

    pub(crate) fn rows(&self) -> &[Line<'static>] {
        &self.rows
    }

    pub(crate) fn segments(&self) -> &[LiveRowSegment] {
        &self.segments
    }

    pub(crate) fn segment_rows(&self, segment: &LiveRowSegment) -> Option<&[Line<'static>]> {
        if segment.start_row > segment.end_row || segment.end_row > self.rows.len() {
            return None;
        }
        Some(&self.rows[segment.start_row..segment.end_row])
    }

    /// The rows of segments not fully excluded. Kept segments usually form one contiguous run
    /// (history leaves from the front), which is borrowed instead of copied on every frame.
    pub(crate) fn rows_excluding_ids(
        &self,
        excluded_ids: &BTreeSet<HistoryOutputId>,
    ) -> Cow<'_, [Line<'static>]> {
        let mut kept = self
            .segments
            .iter()
            .filter(|segment| !segment.ids.iter().all(|id| excluded_ids.contains(id)))
            .filter_map(|segment| {
                self.segment_rows(segment).map(|_| segment.start_row..segment.end_row)
            });
        let Some(first) = kept.next() else {
            return Cow::Borrowed(&[]);
        };
        let mut run = first;
        let mut rows: Option<Vec<Line<'static>>> = None;
        for range in kept {
            if let Some(rows) = &mut rows {
                rows.extend_from_slice(&self.rows[range]);
            } else if range.start == run.end {
                run.end = range.end;
            } else {
                let mut owned = self.rows[run.clone()].to_vec();
                owned.extend_from_slice(&self.rows[range]);
                rows = Some(owned);
            }
        }
        rows.map_or(Cow::Borrowed(&self.rows[run]), Cow::Owned)
    }

    pub(crate) fn stable_row_count(&self) -> usize {
        self.segments
            .iter()
            .find(|segment| !segment.commit_ready)
            .map_or(self.rows.len(), |segment| segment.start_row.min(self.rows.len()))
    }

    pub(crate) fn first_mutable_boundary_kind(&self) -> Option<LiveRowBoundaryKind> {
        self.segments.iter().find(|segment| !segment.commit_ready).map(|segment| segment.kind)
    }

    pub(crate) fn first_mutable_boundary_start(&self) -> Option<usize> {
        self.segments
            .iter()
            .find(|segment| !segment.commit_ready)
            .map(|segment| segment.start_row.min(self.rows.len()))
    }

    pub(crate) fn first_mutable_boundary_msg_idx(&self) -> Option<usize> {
        self.segments.iter().find(|segment| !segment.commit_ready).map(|segment| segment.msg_idx)
    }

    pub(crate) fn first_mutable_boundary_block_idx(&self) -> Option<usize> {
        self.segments
            .iter()
            .find(|segment| !segment.commit_ready)
            .and_then(|segment| segment.block_idx)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveRowSegment {
    pub(crate) ids: Vec<HistoryOutputId>,
    pub(crate) msg_idx: usize,
    pub(crate) block_idx: Option<usize>,
    pub(crate) kind: LiveRowBoundaryKind,
    pub(crate) start_row: usize,
    pub(crate) end_row: usize,
    pub(crate) commit_ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveRowBoundary {
    pub(crate) ids: Vec<HistoryOutputId>,
    pub(crate) msg_idx: usize,
    pub(crate) block_idx: Option<usize>,
    pub(crate) kind: LiveRowBoundaryKind,
    pub(crate) start_row: usize,
    pub(crate) commit_ready: bool,
}

impl LiveRowBoundary {
    pub(crate) fn shifted(mut self, offset: usize) -> Self {
        self.start_row = self.start_row.saturating_add(offset);
        self
    }

    fn into_segment(self, end_row: usize) -> Option<LiveRowSegment> {
        (self.start_row < end_row).then_some(LiveRowSegment {
            ids: self.ids,
            msg_idx: self.msg_idx,
            block_idx: self.block_idx,
            kind: self.kind,
            start_row: self.start_row,
            end_row,
            commit_ready: self.commit_ready,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveRowBoundaryKind {
    Message,
    AssistantThinking,
    AssistantText,
    AssistantNotice,
    AssistantBtw,
    AssistantTool,
    AssistantDuration,
    AssistantPadding,
}

impl LiveRowBoundaryKind {
    /// Assistant rows share a role gutter, except independently framed BTW cards.
    pub(crate) const fn uses_assistant_gutter(self) -> bool {
        !matches!(self, Self::Message | Self::AssistantBtw)
    }
}

pub(crate) fn ids_are_excluded(
    ids: &[HistoryOutputId],
    excluded_ids: &BTreeSet<HistoryOutputId>,
) -> bool {
    !ids.is_empty() && ids.iter().all(|id| excluded_ids.contains(id))
}

pub(crate) fn live_boundaries_to_segments(
    mut boundaries: Vec<LiveRowBoundary>,
    row_count: usize,
) -> Vec<LiveRowSegment> {
    boundaries.sort_by_key(|boundary| boundary.start_row);
    let mut segments = Vec::with_capacity(boundaries.len());
    for idx in 0..boundaries.len() {
        let end_row =
            boundaries.get(idx + 1).map_or(row_count, |next| next.start_row).min(row_count);
        if let Some(segment) = boundaries[idx].clone().into_segment(end_row) {
            segments.push(segment);
        }
    }
    segments
}
