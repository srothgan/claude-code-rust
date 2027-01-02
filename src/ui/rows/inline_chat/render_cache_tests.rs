// SPDX-License-Identifier: Apache-2.0

//! The live layout keeps caches across frames: rows of streaming code fences and Markdown
//! handoff checks between text blocks. These tests stream real agent output through the event
//! handler and require every frame to match a layout of the same transcript with empty caches.

use super::{SerializedLiveRows, serialize_live_rows_now};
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
    serialize_live_rows_now(app, width, &BTreeSet::new())
}

fn row_text(app: &mut App, width: u16) -> Vec<String> {
    let rendered = rows(app, width);
    rendered
        .segments()
        .iter()
        .filter_map(|segment| rendered.segment_rows(segment))
        .flatten()
        .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect::<String>())
        .collect()
}

/// Streaming splits at every paragraph break, so the block holding `[Alpha][alpha]` is parsed
/// before the block defining `alpha` exists.
#[test]
fn a_reference_link_resolves_against_a_definition_in_a_later_block() {
    let (mut app, _commands) = app_with_connection();
    app.seed_status(AppStatus::Running);
    for source in ["[Alpha][alpha]\n\n", "[alpha]: https://alpha.test/a\n\n", "Tail.\n"] {
        chunk(&mut app, source);
    }
    app.seed_status(AppStatus::Ready);

    let text_blocks = app
        .transcript
        .messages()
        .last()
        .map(|message| {
            message.blocks.iter().filter(|block| matches!(block, MessageBlock::Text(_))).count()
        })
        .unwrap_or_default();
    assert!(text_blocks > 1, "the stream must split into blocks, got {text_blocks}");

    let rows = row_text(&mut app, 100);
    assert!(
        rows.iter().any(|row| row.contains("Alpha (https://alpha.test/a)")),
        "the reference link is unresolved: {rows:?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains("[Alpha][alpha]")),
        "the reference link source is still literal: {rows:?}"
    );
    // A definition renders nothing of its own, here as in a message laid out whole.
    assert!(
        !rows.iter().any(|row| row.contains("[alpha]:")),
        "the definition must not render: {rows:?}"
    );
}

/// A resumed session rebuilds an assistant message from stored blocks instead of streaming it,
/// so its definitions have to be collected when the message is constructed.
#[test]
fn a_resumed_message_resolves_references_defined_in_a_later_block() {
    let (mut app, _commands) = app_with_connection();
    app.push_message_tracked(crate::app::ChatMessage::new(
        crate::app::MessageRole::Assistant,
        vec![
            MessageBlock::Text(crate::app::TextBlock::from_complete("[Alpha][alpha]\n\n")),
            MessageBlock::Text(crate::app::TextBlock::from_complete(
                "[alpha]: https://alpha.test/a",
            )),
        ],
        None,
    ));
    app.seed_status(AppStatus::Ready);

    for width in [100, 48] {
        let rows = row_text(&mut app, width);
        assert!(
            rows.iter().any(|row| row.contains("Alpha (https://alpha.test/a)")),
            "width {width} left the reference unresolved: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("[Alpha][alpha]")),
            "width {width} kept the reference literal: {rows:?}"
        );
    }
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
        app.seed_status(AppStatus::Running);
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
        app.seed_status(AppStatus::Ready);
        for &width in widths {
            assert_eq!(rows(&mut app, width), rows_with_empty_caches(&mut app, width));
        }
        let message = app.transcript.messages().last().unwrap();
        let text_blocks =
            message.blocks.iter().filter(|block| matches!(block, MessageBlock::Text(_))).count();
        assert!(text_blocks > 4, "the stream must split into blocks, got {text_blocks}");
    }
}
