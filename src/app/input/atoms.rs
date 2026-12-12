// SPDX-License-Identifier: Apache-2.0

//! A badge is a projection of a typed attachment. Literal text never creates one.
use super::{InputYankPart, char_to_byte_index, paste_placeholder_label};
use crate::app::platform::clipboard_image::ImageAttachment;
use std::sync::Arc;
use tui_textarea::AtomicRange;

pub(super) type Point = (usize, usize);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Payload {
    Image(Arc<ImageAttachment>),
    Paste(Arc<str>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Attachment {
    pub start: Point,
    pub index: usize,
    pub payload: Payload,
    width: usize,
}

impl Attachment {
    pub fn insert(at: Point, index: usize, payload: Payload, text: &mut String) -> Self {
        let label = match &payload {
            Payload::Image(_) => format!("[Image #{}]", index + 1),
            Payload::Paste(value) => paste_placeholder_label(index, value.chars().count()),
        };
        text.push_str(&label);
        Self { start: at, index, payload, width: label.len() }
    }
    pub fn end(&self) -> Point {
        (self.start.0, self.start.1 + self.width)
    }
    pub fn range(&self) -> AtomicRange {
        AtomicRange { row: self.start.0, start_col: self.start.1, end_col: self.end().1 }
    }
    pub fn is_image(&self) -> bool {
        matches!(self.payload, Payload::Image(_))
    }
    pub fn part(&self) -> InputYankPart {
        match &self.payload {
            Payload::Image(image) => InputYankPart::Image(image.as_ref().clone()),
            Payload::Paste(value) => InputYankPart::Paste(value.to_string()),
        }
    }
}

/// Move the old suffix to follow the inserted span, including on line splits and joins.
pub(super) fn splice(
    items: &mut Vec<Attachment>,
    start: Point,
    end: Point,
    next: Point,
    added: Vec<Attachment>,
) {
    let left = items.partition_point(|a| a.end() <= start);
    let right = items.partition_point(|a| a.start < end);
    for a in &mut items[right..] {
        if a.start.0 == end.0 {
            a.start.1 = next.1 + (a.start.1 - end.1);
        }
        a.start.0 = next.0 + (a.start.0 - end.0);
    }
    items.splice(left..right, added);
}

pub(super) fn expanded(lines: &[String], items: &[Attachment]) -> String {
    let mut result = String::new();
    let mut pastes = items.iter().filter(|a| !a.is_image()).peekable();
    for (row, line) in lines.iter().enumerate() {
        if row > 0 {
            result.push('\n');
        }
        let mut start = 0;
        while let Some(a) = pastes.next_if(|a| a.start.0 == row) {
            let byte = char_to_byte_index(line, a.start.1);
            result.push_str(&line[start..byte]);
            if let Payload::Paste(value) = &a.payload {
                result.push_str(value);
            }
            start = byte + a.width;
        }
        result.push_str(&line[start..]);
    }
    result
}

pub(super) fn images(items: &[Attachment]) -> Vec<ImageAttachment> {
    items
        .iter()
        .filter_map(|a| match &a.payload {
            Payload::Image(image) => Some(image.as_ref().clone()),
            Payload::Paste(_) => None,
        })
        .collect()
}
pub(super) fn inline_pastes(items: &[Attachment]) -> Vec<String> {
    items
        .iter()
        .filter_map(|a| match &a.payload {
            Payload::Paste(value) => Some(value.to_string()),
            Payload::Image(_) => None,
        })
        .collect()
}
