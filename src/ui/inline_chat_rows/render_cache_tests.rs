// SPDX-License-Identifier: Apache-2.0

//! The live layout keeps caches across frames: rows of streaming code fences and Markdown
//! handoff checks between text blocks. These tests stream real agent output through the event
//! handler and require every frame to match a layout of the same transcript with empty caches.

use super::{SerializedLiveRows, serialize_live_rows_with_boundaries_excluding};
use crate::agent::model;
use crate::app::test_support::{app_with_connection, deliver_update};
use crate::app::{App, AppStatus, MessageBlock};
use std::collections::BTreeSet;
use std::fmt::Write as _;

fn chunk(app: &mut App, source: &str) {
    deliver_update(
        app,
        model::SessionUpdate::AgentMessageChunk(model::ContentChunk::new(
            model::ContentBlock::Text(model::TextContent::new(source)),
        )),
    );
}

fn rows(app: &mut App, width: u16) -> SerializedLiveRows {
    serialize_live_rows_with_boundaries_excluding(app, width, &BTreeSet::new(), None)
}

fn rows_with_empty_caches(app: &mut App, width: u16) -> SerializedLiveRows {
    let code_rows = std::mem::take(&mut app.code_rows_cache);
    let handoffs = std::mem::take(&mut app.assistant_handoff_memo);
    let rows = rows(app, width);
    app.code_rows_cache = code_rows;
    app.assistant_handoff_memo = handoffs;
    rows
}

/// Paragraphs, a list and a quote that continue across paragraph breaks, a table, code fences
/// whose highlighting state spans lines, and a paragraph long enough to split inside itself.
fn document() -> String {
    let mut source = String::from(
        "# Render cache\n\nIntro paragraph with **bold** and `code`.\n\n\
         - first item\n- second item\n\n  continued item paragraph\n- third item\n\n\
         > quoted line\n>\n> quoted paragraph\n\n\
         | Name | Value |\n| --- | --- |\n| red | one |\n| blue | two |\n\n\
         ```rust\nfn main() {\n    /* open comment\n       still comment */\n    let s = r#\"raw\n\n    string\"#;\n    println!(\"{s}\");\n}\n```\n\n",
    );
    for sentence in 0..40 {
        let _ = write!(source, "Sentence {sentence} of a long paragraph keeps going. ");
    }
    source.push_str("\n\n```\nplain fence\n\nwith a blank line\n```\n\nClosing *paragraph*.\n");
    source
}

/// Items of a loose list arrive in separate blocks. Whether a block's list continues into the
/// next block changes while that block streams: "2" alone is a paragraph, "2." continues the list.
fn loose_lists() -> String {
    "Steps:\n\n1. first\n\n2. second\n\n3. third\n\nAside.\n\n- one\n\n- two\n\nDone.\n".to_owned()
}

#[test]
fn streamed_frames_match_layout_without_render_caches() {
    // One-byte chunks expose every intermediate handoff; larger chunks resize between frames.
    for (source, chunk_bytes, widths) in [
        (loose_lists(), 1, &[100][..]),
        (document(), 7, &[100][..]),
        (document(), 61, &[100, 37, 100, 24][..]),
    ] {
        let (mut app, _commands) = app_with_connection();
        app.status = AppStatus::Running;
        let mut start = 0;
        let mut frame = 0;
        while start < source.len() {
            let mut end = (start + chunk_bytes).min(source.len());
            while !source.is_char_boundary(end) {
                end += 1;
            }
            chunk(&mut app, &source[start..end]);
            start = end;
            let width = widths[frame % widths.len()];
            frame += 1;
            assert_eq!(
                rows(&mut app, width),
                rows_with_empty_caches(&mut app, width),
                "{chunk_bytes}-byte chunks: frame {frame} after {end} bytes at width {width}"
            );
        }
        app.status = AppStatus::Ready;
        for &width in widths {
            assert_eq!(rows(&mut app, width), rows_with_empty_caches(&mut app, width));
        }
        let message = app.transcript.messages().last().unwrap();
        let text_blocks =
            message.blocks.iter().filter(|block| matches!(block, MessageBlock::Text(_))).count();
        assert!(text_blocks > 4, "the stream must split into blocks, got {text_blocks}");
    }
}
