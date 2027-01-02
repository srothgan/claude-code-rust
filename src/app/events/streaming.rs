// SPDX-License-Identifier: Apache-2.0

use super::super::{
    App, ChatMessage, MessageBlock, TextBlock, TextBlockSpacing, TextSplitDecision, TextSplitKind,
    TranscriptUpdateSource, default_cache_split_policy, find_text_split,
};
use crate::agent::model;

/// A live SDK response can start after a background notification without a user prompt.
/// Give it a fresh mutable owner instead of extending already committed text.
pub(super) fn begin_live_assistant_response(app: &mut App) {
    if app.availability == crate::app::state::Availability::Connecting
        || app.active_turn_assistant_idx().is_some()
    {
        return;
    }
    app.start_assistant_response();
}

pub(super) fn handle_agent_message_chunk(
    app: &mut App,
    chunk: model::ContentChunk,
    source: TranscriptUpdateSource,
) {
    let model::ContentBlock::Text(text) = chunk.content else {
        return;
    };

    if text.text.is_empty() {
        return;
    }
    let owner_idx = app.ensure_assistant_output_owner(source);
    let late_definitions = append_agent_stream_text(
        &mut app.transcript.messages_mut()[owner_idx],
        &text.text,
        chunk.source_message_uuid.as_deref(),
    );
    if late_definitions {
        // Earlier blocks are already committed, so only a replay shows their links resolved.
        app.chat_render.mark_reference_purge_replay_after_turn();
    }
    app.sync_after_message_blocks_changed(owner_idx);
}

/// Appends streamed text, reporting whether a reference link definition became known only after
/// an earlier block of the same message was already laid out.
pub(super) fn append_agent_stream_text(
    message: &mut ChatMessage,
    chunk: &str,
    source_message_uuid: Option<&str>,
) -> bool {
    if chunk.is_empty() {
        return false;
    }
    if let Some(MessageBlock::Text(block)) = message.blocks.last_mut() {
        block.text.push_str(chunk);
        block.add_source_message_uuid(source_message_uuid);
        block.cache.invalidate();
    } else {
        message.blocks.push(new_text_block(chunk.to_owned(), source_message_uuid));
    }

    split_tail_text_block(message)
}

fn new_text_block(text: String, source_message_uuid: Option<&str>) -> MessageBlock {
    MessageBlock::Text(TextBlock::new(text).with_source_message_uuid(source_message_uuid))
}

fn split_tail_text_block(message: &mut ChatMessage) -> bool {
    let mut late_definitions = false;
    loop {
        let blocks = &mut message.blocks;
        let Some(tail_idx) = blocks.len().checked_sub(1) else {
            break;
        };
        let Some(split) = blocks.get(tail_idx).and_then(|block| {
            if let MessageBlock::Text(block) = block {
                find_text_block_split(block.text.as_str())
            } else {
                None
            }
        }) else {
            break;
        };

        let Some(MessageBlock::Text(tail)) = blocks.get_mut(tail_idx) else {
            break;
        };
        if split.split_at == 0 || split.split_at >= tail.text.len() {
            break;
        }
        // Keep the tail block and advance its source revision, so (id, revision) never names two
        // different texts.
        let remainder = tail.text.split_off(split.split_at);
        let completed = std::mem::replace(&mut tail.text, remainder);
        tail.trailing_spacing = TextBlockSpacing::None;
        tail.cache.invalidate();
        let source_message_uuids = tail.source_message_uuids.clone();
        // Every streamed byte passes through the tail before a split completes it, so collecting
        // here reads each byte once per message instead of rescanning the growing tail per chunk.
        // A definition in the first block still reaches every block after it, so only a later one
        // needs the replay.
        late_definitions |= message.add_link_definitions(&completed) && tail_idx > 0;
        message
            .blocks
            .insert(tail_idx, completed_text_block(completed, split, source_message_uuids));
    }
    late_definitions
}

fn completed_text_block(
    text: String,
    split: TextSplitDecision,
    source_message_uuids: Vec<String>,
) -> MessageBlock {
    let trailing_spacing = match split.kind {
        TextSplitKind::Generic => TextBlockSpacing::Continuation,
        TextSplitKind::ParagraphBoundary => TextBlockSpacing::ParagraphBreak,
    };
    MessageBlock::Text(
        TextBlock::new(text)
            .with_source_message_uuids(source_message_uuids)
            .with_trailing_spacing(trailing_spacing),
    )
}

pub(super) fn find_text_block_split(text: &str) -> Option<TextSplitDecision> {
    find_text_split(text, *default_cache_split_policy())
}

#[cfg(test)]
mod tests {
    use super::{TranscriptUpdateSource, handle_agent_message_chunk};
    use crate::agent::model;
    use crate::app::{App, ChatMessage, MessageBlock, MessageRole, TextBlockSpacing};

    #[test]
    fn streaming_text_chunk_appends_to_canonical_active_assistant_message() {
        let mut app = App::test_default();
        app.seed_status(crate::app::AppStatus::Thinking);
        app.push_message_tracked(ChatMessage::new(MessageRole::Assistant, Vec::new(), None));
        app.bind_active_turn_assistant(0);

        handle_agent_message_chunk(
            &mut app,
            model::ContentChunk::new(model::ContentBlock::Text(model::TextContent::new(
                "first\n\nsecond",
            ))),
            TranscriptUpdateSource::Live,
        );

        assert_eq!(app.active_turn_assistant_idx(), Some(0));
        assert_eq!(app.transcript.messages()[0].blocks.len(), 2);
        let Some(MessageBlock::Text(first)) = app.transcript.messages()[0].blocks.first() else {
            panic!("expected first text block");
        };
        let Some(MessageBlock::Text(second)) = app.transcript.messages()[0].blocks.get(1) else {
            panic!("expected second text block");
        };
        assert_eq!(first.text, "first\n\n");
        assert_eq!(first.trailing_spacing, TextBlockSpacing::ParagraphBreak);
        assert_eq!(second.text, "second");
        assert_eq!(second.trailing_spacing, TextBlockSpacing::None);
    }

    #[test]
    fn split_keeps_the_tail_block_and_advances_its_source_revision() {
        let mut message = ChatMessage::new(MessageRole::Assistant, Vec::new(), None);
        super::append_agent_stream_text(&mut message, "abc", None);
        let Some(MessageBlock::Text(tail)) = message.blocks.last() else { panic!("expected text") };
        let (id, revision) = (tail.id, tail.cache.source_revision());

        super::append_agent_stream_text(
            &mut message,
            "

xyz",
            None,
        );

        assert_eq!(message.blocks.len(), 2);
        let Some(MessageBlock::Text(tail)) = message.blocks.last() else { panic!("expected text") };
        assert_eq!(tail.text, "xyz");
        assert_eq!(tail.id, id);
        // Layout caches name a block's text by (id, revision); the same text length must not
        // reuse a revision that once named different text.
        assert!(tail.cache.source_revision() > revision);
    }

    #[test]
    fn streaming_text_keeps_contiguous_chunks_in_one_block_when_source_uuid_changes() {
        let mut app = App::test_default();
        app.seed_status(crate::app::AppStatus::Thinking);
        app.push_message_tracked(ChatMessage::new(MessageRole::Assistant, Vec::new(), None));
        app.bind_active_turn_assistant(0);

        for (text, source_message_uuid) in
            [("H", "assistant-part-1"), ("ello!", "assistant-part-2")]
        {
            handle_agent_message_chunk(
                &mut app,
                model::ContentChunk::new(model::ContentBlock::Text(model::TextContent::new(text)))
                    .source_message_uuid(Some(source_message_uuid.to_owned())),
                TranscriptUpdateSource::Live,
            );
        }

        assert_eq!(app.transcript.messages()[0].blocks.len(), 1);
        let Some(MessageBlock::Text(block)) = app.transcript.messages()[0].blocks.first() else {
            panic!("expected text block");
        };
        assert_eq!(block.text, "Hello!");
        assert!(block.has_source_message_uuid("assistant-part-1"));
        assert!(block.has_source_message_uuid("assistant-part-2"));
    }

    /// Streams `chunks` into one assistant message and reports whether the finished turn asks
    /// for a replay because a reference link definition arrived late.
    fn stream_assistant_text(chunks: &[&str]) -> App {
        let mut app = App::test_default();
        app.seed_status(crate::app::AppStatus::Thinking);
        app.push_message_tracked(ChatMessage::new(MessageRole::Assistant, Vec::new(), None));
        app.bind_active_turn_assistant(0);
        for chunk in chunks {
            handle_agent_message_chunk(
                &mut app,
                model::ContentChunk::new(model::ContentBlock::Text(model::TextContent::new(
                    *chunk,
                ))),
                TranscriptUpdateSource::Live,
            );
        }
        app
    }

    #[test]
    fn a_definition_after_a_committed_block_asks_for_one_replay() {
        let mut app = stream_assistant_text(&[
            "[Alpha][alpha]\n\n",
            "[alpha]: https://alpha.test/a\n\n",
            "Tail paragraph.",
        ]);

        assert_eq!(
            app.chat_render.take_purge_replay_reason_after_turn(),
            Some(crate::app::ChatPurgeReplayReason::PostTurnReferenceLinks)
        );
        // Taking the reason clears it, so the turn cannot replay twice.
        assert_eq!(app.chat_render.take_purge_replay_reason_after_turn(), None);
    }

    #[test]
    fn a_definition_that_ends_a_response_is_collected_when_the_turn_ends() {
        let mut app = stream_assistant_text(&[
            "[Alpha][alpha]\n\n",
            "Body paragraph.\n\n",
            "[alpha]: https://alpha.test/a",
        ]);
        // The last block is never completed by a split, so nothing is known yet.
        assert_eq!(app.chat_render.take_purge_replay_reason_after_turn(), None);

        assert!(app.transcript.messages_mut()[0].refresh_link_definitions());
    }

    #[test]
    fn a_definition_inside_a_code_fence_asks_for_no_replay() {
        let mut app = stream_assistant_text(&[
            "[Alpha][alpha]\n\n",
            "```text\n[alpha]: https://alpha.test/a\n```\n\n",
            "Tail paragraph.",
        ]);

        assert_eq!(app.chat_render.take_purge_replay_reason_after_turn(), None);
        assert!(!app.transcript.messages_mut()[0].refresh_link_definitions());
    }

    #[test]
    fn a_response_without_definitions_asks_for_no_replay() {
        let mut app = stream_assistant_text(&[
            "A plain paragraph.\n\n",
            "Another one with [a link](https://link.test/l).\n\n",
            "Tail paragraph.",
        ]);

        assert_eq!(app.chat_render.take_purge_replay_reason_after_turn(), None);
        assert!(!app.transcript.messages_mut()[0].refresh_link_definitions());
    }

    fn assert_default_split(prefix: &str, suffix: &str, kind: super::TextSplitKind) {
        let source = format!("{prefix}{suffix}");
        let split = super::find_text_block_split(&source).expect("eligible source boundary");
        assert_eq!(split.kind, kind);
        assert_eq!(split.split_at, prefix.len());
        assert!(source.is_char_boundary(split.split_at));
        assert!(!prefix.is_empty() && !suffix.is_empty());
        assert_eq!(&source[..split.split_at], prefix);
        assert_eq!(&source[split.split_at..], suffix);
    }

    #[test]
    fn split_prefers_double_newline() {
        assert_default_split("first\n\n", "second", super::TextSplitKind::ParagraphBoundary);
        assert_eq!(super::find_text_block_split("first\n\n"), None);
    }

    #[test]
    fn split_soft_limit_prefers_newline() {
        let policy = super::default_cache_split_policy();
        let exact = format!("{}\n", "a".repeat(policy.soft_limit_bytes - 1));
        assert_default_split(&exact, &"b".repeat(32), super::TextSplitKind::Generic);
        // T072/9's candidate precedes the threshold; growth, not candidate position, enables it.
        let early = "ordinary paragraph line\n";
        let growth = "b".repeat(policy.soft_limit_bytes - early.len());
        assert_default_split(early, &growth, super::TextSplitKind::Generic);
    }

    #[test]
    fn split_hard_limit_uses_sentence_when_needed() {
        let prefix =
            format!("{}.", "a".repeat(super::default_cache_split_policy().hard_limit_bytes + 32));
        assert_default_split(&prefix, " tail", super::TextSplitKind::Generic);
    }

    #[test]
    fn split_ignores_double_newline_inside_code_fence() {
        for source in ["```\nline1\n\nline2\n```", "```rust\nfirst\n\nsecond\n```"] {
            assert_eq!(super::find_text_block_split(source), None);
        }
    }

    fn stream(app: &mut App, value: &str, source_uuid: Option<&str>) {
        handle_agent_message_chunk(
            app,
            model::ContentChunk::new(model::ContentBlock::Text(model::TextContent::new(value)))
                .source_message_uuid(source_uuid.map(str::to_owned)),
            TranscriptUpdateSource::Live,
        );
    }

    fn owned_text(app: &App, owner: usize) -> Vec<(&str, TextBlockSpacing)> {
        app.transcript.messages()[owner]
            .blocks
            .iter()
            .map(|block| {
                let MessageBlock::Text(block) = block else { panic!("streamed text block") };
                (block.text.as_str(), block.trailing_spacing)
            })
            .collect()
    }

    fn assert_owned_source_uuid(app: &App, owner: usize, source_uuid: &str) {
        for block in &app.transcript.messages()[owner].blocks {
            let MessageBlock::Text(block) = block else { panic!("streamed text block") };
            let actual = block.source_message_uuids.iter().map(String::as_str).collect::<Vec<_>>();
            assert_eq!(
                actual,
                [source_uuid],
                "source UUID follows the {:?} block",
                block.trailing_spacing,
            );
        }
    }

    #[test]
    fn streaming_one_chunk_releases_each_paragraph_before_extending_its_tail() {
        let mut app = App::test_default();
        stream(&mut app, "p1\n\np2\n\np3", None);
        let owner = app.active_turn_assistant_idx().expect("live owner");
        assert_eq!(
            owned_text(&app, owner),
            [
                ("p1\n\n", TextBlockSpacing::ParagraphBreak),
                ("p2\n\n", TextBlockSpacing::ParagraphBreak),
                ("p3", TextBlockSpacing::None),
            ]
        );
        stream(&mut app, " extended", None);
        assert_eq!(
            owned_text(&app, owner),
            [
                ("p1\n\n", TextBlockSpacing::ParagraphBreak),
                ("p2\n\n", TextBlockSpacing::ParagraphBreak),
                ("p3 extended", TextBlockSpacing::None),
            ]
        );
    }

    #[test]
    fn unbroken_unicode_stream_preserves_source_until_a_legal_boundary_arrives() {
        let policy = super::default_cache_split_policy();
        let source_uuid = "a79-source";
        let unicode = "\u{754c}".repeat(policy.hard_limit_bytes / "\u{754c}".len() + 1);
        assert!(
            !unicode.is_char_boundary(policy.hard_limit_bytes),
            "a forced byte cut bisects a scalar"
        );
        let ascii = "a".repeat(policy.hard_limit_bytes + 1);
        for source in [&unicode, &ascii] {
            assert!(
                source.len() > policy.soft_limit_bytes && source.len() > policy.hard_limit_bytes
            );
            for (separator, spacing) in
                [("\n", TextBlockSpacing::Continuation), ("\n\n", TextBlockSpacing::ParagraphBreak)]
            {
                let mut app = App::test_default();
                let mut received = String::new();
                let chars = source.chars().collect::<Vec<_>>();
                for part in chars.chunks(policy.soft_limit_bytes / 3) {
                    let chunk = part.iter().collect::<String>();
                    received.push_str(&chunk);
                    stream(&mut app, &chunk, Some(source_uuid));
                    let owner = app.active_turn_assistant_idx().expect("live owner");
                    let blocks = owned_text(&app, owner);
                    assert_eq!(blocks.iter().map(|(text, _)| *text).collect::<String>(), received);
                    assert!(
                        blocks.iter().all(|(_, spacing)| *spacing == TextBlockSpacing::None),
                        "no completed boundary exists in unbroken source"
                    );
                    assert_owned_source_uuid(&app, owner, source_uuid);
                }
                let owner = app.active_turn_assistant_idx().unwrap();
                let prefix = format!("{source}{separator}");
                stream(&mut app, &format!("{separator}distinct tail"), Some(source_uuid));
                assert_eq!(
                    owned_text(&app, owner),
                    [(prefix.as_str(), spacing), ("distinct tail", TextBlockSpacing::None)]
                );
                assert_owned_source_uuid(&app, owner, source_uuid);
                stream(&mut app, " extended", Some(source_uuid));
                assert_eq!(
                    owned_text(&app, owner),
                    [
                        (prefix.as_str(), spacing),
                        ("distinct tail extended", TextBlockSpacing::None)
                    ]
                );
                assert_eq!(
                    owned_text(&app, owner).iter().map(|(text, _)| *text).collect::<String>(),
                    format!("{prefix}distinct tail extended")
                );
                assert_owned_source_uuid(&app, owner, source_uuid);
            }
        }
    }
}
