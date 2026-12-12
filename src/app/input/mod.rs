// SPDX-License-Identifier: Apache-2.0

//! Composer input: the editable input state plus key handling, keymaps, paste bursts, mentions, the file index and submission.

pub(crate) mod atoms;
pub(super) mod clock;
pub(crate) mod file_index;
pub mod keymap;
pub(super) mod keys;
pub(crate) mod mention;
pub(crate) mod paste_burst;
pub(super) mod submit;

use super::platform::clipboard_image::ImageAttachment;
use atoms::{Attachment, Payload, Point};
use std::collections::VecDeque;
use tui_textarea::{AtomicRange, CursorMove, TextArea, WrapMode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSnapshot {
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    attachments: Vec<Attachment>,
}

#[derive(Debug)]
pub struct InputState {
    /// Monotonically increasing version counter. Bumped on every content or cursor change
    /// so that downstream caches (e.g. wrap result) can detect staleness cheaply.
    pub version: u64,
    /// Bumped only when visible input content changes (not cursor-only movement).
    /// Used to key wrap/highlight caches that don't depend on cursor position.
    pub content_version: u64,
    attachments: Vec<Attachment>,
    undo: VecDeque<InputSnapshot>,
    redo: Vec<InputSnapshot>,
    killed: Vec<InputYankPart>,
    /// Cached visual line measurement: (`content_version`, width, `max_rows`, result).
    cached_measure: Option<(u64, u16, u16, u16)>,
    /// Tracks which `content_version` highlights were last applied for.
    /// Initialized to `u64::MAX` so the first render always applies highlights.
    pub highlight_version: u64,
    editor: Box<TextArea<'static>>,
}

/// Character threshold above which pasted content is collapsed to a placeholder.
pub const PASTE_PLACEHOLDER_CHAR_THRESHOLD: usize = 1000;

/// One local yank buffer owns both the deleted source and any referenced payloads.
#[derive(Clone, Debug)]
pub(crate) enum InputYankPart {
    Text(String),
    Image(super::platform::clipboard_image::ImageAttachment),
    Paste(String),
}

impl InputSnapshot {
    pub(crate) fn plain(text: &str) -> Self {
        let lines: Vec<String> =
            normalize_line_endings(text).split('\n').map(String::from).collect();
        let cursor_row = lines.len() - 1;
        let cursor_col = lines[cursor_row].chars().count();
        Self { lines, cursor_row, cursor_col, attachments: Vec::new() }
    }
    pub(crate) fn text(&self) -> String {
        atoms::expanded(&self.lines, &self.attachments)
    }
    pub(crate) fn images(&self) -> Vec<ImageAttachment> {
        atoms::images(&self.attachments)
    }
    pub(crate) fn inline_pastes(&self) -> Vec<String> {
        atoms::inline_pastes(&self.attachments)
    }
}

impl InputState {
    fn configure_editor(editor: &mut TextArea<'static>) {
        editor.set_max_histories(0);
        editor.set_wrap_mode(WrapMode::WordOrGlyph);
    }

    fn bump_cursor_version(&mut self) {
        self.version += 1;
    }

    fn bump_content_version(&mut self) {
        self.version += 1;
        self.content_version += 1;
    }

    pub fn new() -> Self {
        let mut editor = Box::<TextArea>::default();
        Self::configure_editor(&mut editor);
        Self {
            version: 0,
            content_version: 0,
            attachments: Vec::new(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            killed: Vec::new(),
            cached_measure: None,
            highlight_version: u64::MAX,
            editor,
        }
    }

    #[must_use]
    pub fn editor(&self) -> &TextArea<'static> {
        &self.editor
    }

    pub fn editor_mut(&mut self) -> &mut TextArea<'static> {
        &mut self.editor
    }

    #[must_use]
    pub fn lines(&self) -> &[String] {
        self.editor.lines()
    }

    #[must_use]
    pub fn cursor(&self) -> (usize, usize) {
        self.editor.cursor()
    }

    #[must_use]
    pub fn cursor_row(&self) -> usize {
        self.cursor().0
    }

    #[must_use]
    pub fn cursor_col(&self) -> usize {
        self.cursor().1
    }

    pub fn set_cursor(&mut self, row: usize, col: usize) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::Jump(
                u16::try_from(row).unwrap_or(u16::MAX),
                u16::try_from(col).unwrap_or(u16::MAX),
            ));
        })
    }

    pub fn set_cursor_col(&mut self, col: usize) -> bool {
        self.set_cursor(self.cursor_row(), col)
    }

    fn refresh_atomic_ranges(&mut self) {
        self.editor
            .set_atomic_ranges(self.attachments.iter().map(Attachment::range).collect::<Vec<_>>());
    }

    pub(crate) fn highlights(&self) -> impl Iterator<Item = (AtomicRange, bool)> + '_ {
        self.attachments.iter().map(|a| (a.range(), a.is_image()))
    }

    #[must_use]
    pub fn atomic_ranges(&self) -> &[AtomicRange] {
        self.editor.atomic_ranges()
    }

    pub fn clear_custom_highlights(&mut self) {
        self.editor.clear_custom_highlight();
    }

    #[must_use]
    pub fn text(&self) -> String {
        atoms::expanded(self.lines(), &self.attachments)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines().len() == 1 && self.lines()[0].is_empty()
    }

    pub(crate) fn insert_parts(&mut self, parts: impl IntoIterator<Item = InputYankPart>) {
        self.replace(self.cursor(), self.cursor(), parts, None);
    }

    pub(crate) fn replace_text(&mut self, start: Point, end: Point, text: &str) {
        self.replace(start, end, [InputYankPart::Text(text.to_owned())], None);
    }

    fn replace(
        &mut self,
        mut start: Point,
        mut end: Point,
        parts: impl IntoIterator<Item = InputYankPart>,
        index: Option<usize>,
    ) {
        if start > end || end.0 >= self.lines().len() {
            return;
        }
        for a in &self.attachments {
            if a.start < start && start < a.end() {
                start = a.start;
            }
            if a.start < end && end < a.end() {
                end = a.end();
            }
        }
        let mut text = String::new();
        let mut added: Vec<Attachment> = Vec::new();
        let mut at = start;
        for part in parts {
            let payload = match part {
                InputYankPart::Text(value) => {
                    let value = normalize_line_endings(&value);
                    for c in value.chars() {
                        if c == '\n' {
                            at = (at.0 + 1, 0);
                        } else {
                            at.1 += 1;
                        }
                    }
                    text.push_str(&value);
                    continue;
                }
                InputYankPart::Image(image) => Payload::Image(image.into()),
                InputYankPart::Paste(value) => {
                    Payload::Paste(normalize_line_endings(&value).into())
                }
            };
            let image = matches!(payload, Payload::Image(_));
            let mut id = index.unwrap_or(0);
            while self
                .attachments
                .iter()
                .filter(|a| a.start < start || a.start >= end)
                .chain(&added)
                .any(|a| a.index == id && a.is_image() == image)
            {
                id += 1;
            }
            let a = Attachment::insert(at, id, payload, &mut text);
            at = a.end();
            added.push(a);
        }
        if start == end && text.is_empty() {
            return;
        }
        let before = self.snapshot();
        if self.cursor() != start {
            self.set_cursor(start.0, start.1);
        }
        if start != end {
            self.editor.start_selection();
            self.set_cursor(end.0, end.1);
            self.editor.cut();
            self.editor.set_yank_text("");
        }
        self.editor.insert_str(text);
        atoms::splice(&mut self.attachments, start, end, self.editor.cursor(), added);
        self.record(before);
    }

    fn record(&mut self, before: InputSnapshot) {
        if self.undo.len() == 50 {
            self.undo.pop_front();
        }
        self.undo.push_back(before);
        self.redo.clear();
        self.refresh_atomic_ranges();
        self.bump_content_version();
    }

    pub(super) fn remove_images(&mut self) -> bool {
        if !self.attachments.iter().any(Attachment::is_image) {
            return false;
        }
        let before = self.snapshot();
        let mut cursor = self.cursor();
        for a in before.attachments.iter().rev().filter(|a| a.is_image()) {
            if a.start.0 == cursor.0 && a.end() <= cursor {
                cursor.1 -= a.end().1 - a.start.1;
            }
            self.set_cursor(a.end().0, a.end().1);
            self.editor.delete_char();
            atoms::splice(&mut self.attachments, a.start, a.end(), a.start, Vec::new());
            self.refresh_atomic_ranges();
        }
        self.editor.set_yank_text("");
        self.set_cursor(cursor.0, cursor.1);
        self.record(before);
        true
    }

    pub fn clear(&mut self) {
        self.set_text("");
    }

    #[must_use]
    pub fn snapshot(&self) -> InputSnapshot {
        let (cursor_row, cursor_col) = self.cursor();
        InputSnapshot {
            lines: self.lines().to_vec(),
            cursor_row,
            cursor_col,
            attachments: self.attachments.clone(),
        }
    }

    fn load(&mut self, snapshot: InputSnapshot) {
        self.attachments = snapshot.attachments;
        self.editor.set_lines(snapshot.lines, (snapshot.cursor_row, snapshot.cursor_col));
        self.refresh_atomic_ranges();
        self.bump_content_version();
    }

    pub fn restore_snapshot(&mut self, snapshot: InputSnapshot) {
        self.undo.clear();
        self.redo.clear();
        self.killed.clear();
        self.load(snapshot);
    }

    pub fn set_text(&mut self, text: &str) {
        self.restore_snapshot(InputSnapshot::plain(text));
    }

    fn apply_cursor_edit(&mut self, edit: impl FnOnce(&mut TextArea<'_>)) -> bool {
        let before = self.editor.cursor();
        edit(&mut self.editor);
        let changed = before != self.editor.cursor();
        if changed {
            self.bump_cursor_version();
        }
        changed
    }

    pub fn textarea_insert_char(&mut self, c: char) -> bool {
        self.insert_str(&c.to_string());
        true
    }
    pub fn textarea_insert_newline(&mut self) -> bool {
        self.insert_str("\n");
        true
    }

    /// Textarea deletion removes a span ending or starting at the old cursor.
    /// Use the actual removed span, never a search for the deleted text.
    fn delete(&mut self, edit: impl FnOnce(&mut TextArea<'static>) -> bool) -> bool {
        let before = self.snapshot();
        if !edit(&mut self.editor) {
            return false;
        }
        let start = self.cursor();
        let end = if before.lines.len() == self.lines().len() {
            (
                start.0,
                start.1 + before.lines[start.0].chars().count()
                    - self.lines()[start.0].chars().count(),
            )
        } else {
            (start.0 + 1, 0)
        };
        self.killed.clear();
        if !self.editor.yank_text().is_empty() {
            self.editor.set_yank_text("");
            let line = &before.lines[start.0];
            let mut byte = char_to_byte_index(line, start.1);
            for a in self.attachments.iter().filter(|a| a.start >= start && a.end() <= end) {
                let left = char_to_byte_index(line, a.start.1);
                if byte < left {
                    self.killed.push(InputYankPart::Text(line[byte..left].to_owned()));
                }
                self.killed.push(a.part());
                byte = char_to_byte_index(line, a.end().1);
            }
            if end.0 == start.0 {
                let right = char_to_byte_index(line, end.1);
                if byte < right {
                    self.killed.push(InputYankPart::Text(line[byte..right].to_owned()));
                }
            } else {
                self.killed.push(InputYankPart::Text("\n".into()));
            }
        }
        atoms::splice(&mut self.attachments, start, end, start, Vec::new());
        self.record(before);
        true
    }

    pub fn textarea_delete_char_before(&mut self) -> bool {
        self.delete(TextArea::delete_char)
    }
    pub fn textarea_delete_char_after(&mut self) -> bool {
        self.delete(TextArea::delete_next_char)
    }

    pub fn textarea_move_left(&mut self) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::Back);
        })
    }

    pub fn textarea_move_right(&mut self) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::Forward);
        })
    }

    pub fn textarea_move_up(&mut self) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::Up);
        })
    }

    pub fn textarea_move_down(&mut self) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::Down);
        })
    }

    pub fn textarea_move_home(&mut self) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::Head);
        })
    }

    pub fn textarea_move_end(&mut self) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::End);
        })
    }

    pub fn textarea_move_line_start_or_up(&mut self) -> bool {
        let (row, col) = self.cursor();
        let target_row = if col == 0 { row.saturating_sub(1) } else { row };
        self.set_cursor(target_row, 0)
    }

    pub fn textarea_move_line_end_or_down(&mut self) -> bool {
        let (row, col) = self.cursor();
        let current_line_end = self.lines()[row].chars().count();
        let target_row =
            if col == current_line_end && row + 1 < self.lines().len() { row + 1 } else { row };
        let target_col = self.lines()[target_row].chars().count();
        self.set_cursor(target_row, target_col)
    }

    pub fn textarea_undo(&mut self) -> bool {
        let Some(snapshot) = self.undo.pop_back() else {
            return false;
        };
        self.redo.push(self.snapshot());
        self.load(snapshot);
        true
    }

    pub fn textarea_redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        self.undo.push_back(self.snapshot());
        self.load(snapshot);
        true
    }

    pub fn textarea_move_word_left(&mut self) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::WordBack);
        })
    }

    pub fn textarea_move_word_right(&mut self) -> bool {
        self.apply_cursor_edit(|textarea| {
            textarea.move_cursor(CursorMove::WordForward);
        })
    }

    pub fn textarea_delete_word_before(&mut self) -> bool {
        self.delete(TextArea::delete_word)
    }
    pub fn textarea_delete_word_after(&mut self) -> bool {
        self.delete(TextArea::delete_next_word)
    }
    pub fn textarea_delete_line_before(&mut self) -> bool {
        self.delete(TextArea::delete_line_by_head)
    }
    pub fn textarea_delete_line_after(&mut self) -> bool {
        self.delete(TextArea::delete_line_by_end)
    }

    pub fn insert_str(&mut self, s: &str) {
        self.replace_text(self.cursor(), self.cursor(), s);
    }
    pub fn insert_paste_block(&mut self, text: &str) {
        self.insert_parts([InputYankPart::Paste(text.to_owned())]);
    }

    pub(crate) fn paste_before_cursor(&self) -> Option<usize> {
        self.attachments.iter().find(|a| a.end() == self.cursor() && !a.is_image()).map(|a| a.index)
    }

    pub fn append_to_active_paste_block(&mut self, text: &str) -> bool {
        let Some(a) = self.attachments.iter().find(|a| a.end() == self.cursor()) else {
            return false;
        };
        let Payload::Paste(value) = &a.payload else {
            return false;
        };
        self.replace(
            a.start,
            a.end(),
            [InputYankPart::Paste(format!("{value}{text}"))],
            Some(a.index),
        );
        true
    }

    pub fn measure_visual_lines(&mut self, content_width: u16, max_rows: u16) -> u16 {
        if let Some((v, w, m, result)) = self.cached_measure
            && v == self.content_version
            && w == content_width
            && m == max_rows
        {
            return result;
        }

        let result = if content_width == 0 {
            1
        } else {
            self.editor.set_min_rows(1);
            self.editor.set_max_rows(max_rows);
            self.editor.measure(content_width).preferred_rows
        };

        self.cached_measure = Some((self.content_version, content_width, max_rows, result));
        result
    }
}

impl Default for InputState {
    fn default() -> Self {
        Self::new()
    }
}

/// Convert a character index to a byte index within a string.
pub(crate) fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(i, _)| i)
}

/// Normalize mixed line endings to `\n` while preserving trailing blank lines.
fn normalize_line_endings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek().is_some_and(|next| *next == '\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Count Unicode scalar characters in a text payload.
#[must_use]
pub fn count_text_chars(text: &str) -> usize {
    text.chars().count()
}

fn paste_placeholder_label(idx: usize, char_count: usize) -> String {
    format!("[Pasted Text {} - {char_count} chars]", idx + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use tui_textarea::AtomicRange;

    // char_to_byte_index

    #[test]
    fn char_to_byte_index_handles_ascii_unicode_and_bounds() {
        let cases = [
            ("hello", 0, 0),
            ("hello", 2, 2),
            ("hello", 5, 5),
            ("cafe\u{0301}", 4, 4),
            ("\u{1F600}hello", 0, 0),
            ("\u{1F600}hello", 1, 4),
            ("ab", 10, 2),
            ("", 0, 0),
            ("", 5, 0),
        ];

        for (text, char_index, expected) in cases {
            assert_eq!(char_to_byte_index(text, char_index), expected, "{text:?} at {char_index}");
        }
    }

    // InputState::new / Default

    #[test]
    fn move_line_start_or_up_stops_at_each_logical_line_start() {
        let mut input = InputState::new();
        input.set_text("alpha\nbeta\ngamma");
        let _ = input.set_cursor(1, 2);

        assert!(input.textarea_move_line_start_or_up());
        assert_eq!(input.cursor(), (1, 0));

        assert!(input.textarea_move_line_start_or_up());
        assert_eq!(input.cursor(), (0, 0));

        assert!(!input.textarea_move_line_start_or_up());
        assert_eq!(input.cursor(), (0, 0));
    }

    #[test]
    fn move_line_end_or_down_stops_at_each_logical_line_end() {
        let mut input = InputState::new();
        input.set_text("alpha\nbeta\ngamma");
        let _ = input.set_cursor(1, 2);

        assert!(input.textarea_move_line_end_or_down());
        assert_eq!(input.cursor(), (1, 4));

        assert!(input.textarea_move_line_end_or_down());
        assert_eq!(input.cursor(), (2, 5));

        assert!(!input.textarea_move_line_end_or_down());
        assert_eq!(input.cursor(), (2, 5));
    }

    #[test]
    fn line_boundary_navigation_handles_empty_and_unicode_lines() {
        let mut input = InputState::new();
        input.set_text("α\n\n猫犬");

        let _ = input.set_cursor(2, 0);
        assert!(input.textarea_move_line_start_or_up());
        assert_eq!(input.cursor(), (1, 0));
        assert!(input.textarea_move_line_start_or_up());
        assert_eq!(input.cursor(), (0, 0));

        let _ = input.set_cursor(0, 1);
        assert!(input.textarea_move_line_end_or_down());
        assert_eq!(input.cursor(), (1, 0));
        assert!(input.textarea_move_line_end_or_down());
        assert_eq!(input.cursor(), (2, 2));
    }

    // line_count

    #[test]
    fn image_deletion_restores_cursor_payload_and_literal_text_together() {
        let mut input = InputState::new();
        let image = crate::app::test_support::session_image();
        input.set_text("é\n猫[Image #1] literal");
        input.set_cursor(1, 1);
        input.insert_parts([InputYankPart::Image(image.clone())]);
        let before = input.snapshot();
        assert_eq!(before.images(), [image]);
        assert!(input.textarea_delete_char_before());
        let after = input.snapshot();
        assert!(after.images().is_empty());
        assert_eq!(after.text(), "é\n猫[Image #1] literal");
        assert_eq!(input.cursor(), (1, 1));
        assert!(input.textarea_undo());
        assert_eq!(input.snapshot(), before);
        assert!(input.textarea_redo());
        assert_eq!(input.snapshot(), after);
        assert_eq!(input.editor().max_histories(), 0);
    }

    #[test]
    fn literal_badges_do_not_refer_to_payloads() {
        let mut input = InputState::new();
        let paste = "a".repeat(1001);
        input.set_text("é\n猫!");
        input.set_cursor(1, 1);
        let before = input.snapshot();
        input.insert_paste_block(&paste);
        let after = input.snapshot();
        assert!(input.textarea_undo());
        assert_eq!(input.snapshot(), before);
        assert!(input.textarea_redo());
        assert_eq!(input.snapshot(), after);
        let label = "[Pasted Text 1 - 1001 chars]";
        input.insert_str(label);
        assert_eq!(input.text(), format!("é\n猫{paste}{label}!"));
        assert_eq!(input.snapshot().inline_pastes(), [paste]);
        assert_eq!(
            input.atomic_ranges(),
            [AtomicRange { row: 1, start_col: 1, end_col: 1 + label.len() }]
        );
        assert_eq!(input.paste_before_cursor(), None);
        input.set_cursor(1, 1);
        input.textarea_delete_char_after();
        assert_eq!(input.text(), format!("é\n猫{label}!"));
        assert!(input.snapshot().inline_pastes().is_empty());
        assert!(input.textarea_undo());
        assert_eq!(input.snapshot().inline_pastes().len(), 1);
    }

    #[test]
    fn paste_block_storage_normalizes_line_endings() {
        let mut input = InputState::new();

        input.insert_paste_block("a\r\nb\rc");

        assert_eq!(input.lines(), vec!["[Pasted Text 1 - 5 chars]"]);
        assert_eq!(input.snapshot().inline_pastes(), vec!["a\nb\nc"]);
        assert_eq!(input.text(), "a\nb\nc");
    }

    #[test]
    fn text_expands_placeholder_even_with_trailing_text() {
        let mut input = InputState::new();
        input.insert_paste_block("line1\nline2");
        input.insert_str(" + extra");
        let _ = input.set_cursor_col(input.lines()[0].chars().count());
        assert_eq!(input.text(), "line1\nline2 + extra");
    }

    #[test]
    fn insert_paste_block_inserts_inline_at_cursor() {
        let mut input = InputState::new();
        input.insert_str("beforeafter");
        let _ = input.set_cursor_col("before".chars().count());
        input.insert_paste_block(&"x".repeat(1001));

        assert_eq!(input.lines(), vec!["before[Pasted Text 1 - 1001 chars]after"]);
        assert_eq!(input.text(), format!("before{}after", "x".repeat(1001)));
    }

    #[test]
    fn inline_pastes_follow_active_placeholders_in_document_order() {
        let mut input = InputState::new();
        input.insert_paste_block(&"a".repeat(1_001));
        input.insert_str(" between ");
        input.insert_paste_block(&"b".repeat(1_002));

        assert_eq!(input.snapshot().inline_pastes(), vec!["a".repeat(1_001), "b".repeat(1_002)]);
    }

    #[test]
    fn insert_paste_block_reuses_number_after_placeholder_removed() {
        let mut input = InputState::new();
        input.insert_paste_block(&"a".repeat(1001));
        input.textarea_delete_char_before();
        let _ = input.set_cursor_col(0);

        input.insert_paste_block(&"b".repeat(1001));

        assert_eq!(input.lines(), vec!["[Pasted Text 1 - 1001 chars]"]);
        assert_eq!(input.text(), "b".repeat(1001));
    }

    #[test]
    fn append_to_active_paste_block_merges_chunks_and_updates_label() {
        let mut input = InputState::new();
        let original = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk";
        input.insert_paste_block(original);
        assert!(input.append_to_active_paste_block("\r\nl\rm"));
        assert_eq!(input.lines()[0], "[Pasted Text 1 - 25 chars]");
        assert_eq!(input.text(), "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm");
    }

    #[test]
    fn append_to_active_paste_block_supports_inline_placeholder() {
        let mut input = InputState::new();
        input.insert_str("prefix-suffix");
        let _ = input.set_cursor_col("prefix-".chars().count());
        input.insert_paste_block("abc");
        assert_eq!(input.lines()[0], "prefix-[Pasted Text 1 - 3 chars]suffix");
        assert!(input.append_to_active_paste_block("XYZ"));
        assert_eq!(input.lines()[0], "prefix-[Pasted Text 1 - 6 chars]suffix");
        assert_eq!(input.text(), "prefix-abcXYZsuffix");
    }

    #[test]
    fn append_to_active_paste_block_rejects_dirty_placeholder_line() {
        let mut input = InputState::new();
        input.insert_paste_block("a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk");
        input.insert_str("tail");
        let _ = input.set_cursor_col(input.lines()[0].chars().count());
        assert!(!input.append_to_active_paste_block("x"));
    }

    #[test]
    fn clear_discards_paste_payloads_and_restarts_placeholder_allocation() {
        let mut input = InputState::new();
        input.insert_str("old ");
        input.insert_paste_block(&"x".repeat(1001));
        input.insert_paste_block(&"y".repeat(1002));
        input.clear();
        assert_eq!(input.text(), "");
        assert_eq!(input.cursor(), (0, 0));
        assert!(input.snapshot().inline_pastes().is_empty());
        assert!(input.snapshot().inline_pastes().is_empty());
        input.insert_paste_block(&"n".repeat(1003));
        assert_eq!(input.lines(), ["[Pasted Text 1 - 1003 chars]"]);
        assert_eq!(input.text(), "n".repeat(1003));
        assert_eq!(input.snapshot().inline_pastes(), ["n".repeat(1003)]);
    }

    #[test]
    fn insertion_normalizes_all_line_endings_without_losing_source_or_suffix() {
        for (source, expected) in [
            ("a\rb\rc", vec!["La", "b", "cR"]),
            ("a\r\nb\r\nc", vec!["La", "b", "cR"]),
            ("a\rb\nc\r\nd", vec!["La", "b", "c", "dR"]),
            ("\r\n\u{e9}\r\u{732b}\n", vec!["L", "\u{e9}", "\u{732b}", "R"]),
        ] {
            let mut input = InputState::new();
            input.set_text("LR");
            input.set_cursor(0, 1);
            input.insert_str(source);
            assert_eq!(input.lines(), expected, "{source:?}");
        }
    }
}
