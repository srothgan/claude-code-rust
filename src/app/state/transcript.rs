// SPDX-License-Identifier: Apache-2.0

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use super::messages::{ChatMessage, MessageBlock, MessageRole};

#[derive(Default)]
pub struct Transcript {
    messages: Vec<ChatMessage>,
    /// Changes to existing message positions invalidate an in-progress traversal.
    topology_revision: u64,
    /// Changes whenever what the messages say may have changed. Drawn from a process-wide
    /// counter, so a replaced transcript never repeats a revision a cache has seen.
    content_revision: u64,
    /// Cached approximate retained bytes for each message, parallel to `messages`.
    pub(super) message_retained_bytes: Vec<usize>,
    /// Rolling total of `message_retained_bytes`.
    pub(super) retained_history_bytes: usize,
    /// O(1) lookup: `tool_call_id` -> `(message_index, block_index)`.
    pub(super) tool_call_index: HashMap<String, (usize, usize)>,
}

impl Transcript {
    pub(crate) const fn topology_revision(&self) -> u64 {
        self.topology_revision
    }

    pub(super) fn mark_topology_changed(&mut self) {
        self.topology_revision = self.topology_revision.wrapping_add(1);
    }

    pub(crate) const fn content_revision(&self) -> u64 {
        self.content_revision
    }

    fn mark_content_changed(&mut self) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.content_revision = NEXT.fetch_add(1, Ordering::Relaxed);
    }

    #[must_use]
    pub fn messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    /// Mutable access for changes to what the messages say. Adding, removing or
    /// reordering messages goes through the `*_message_tracked` helpers.
    pub fn messages_mut(&mut self) -> &mut [ChatMessage] {
        self.mark_content_changed();
        &mut self.messages
    }

    /// For the `*_message_tracked` helpers, which keep byte accounting, tool indices
    /// and the topology revision in step with the message list.
    pub(super) fn message_list_mut(&mut self) -> &mut Vec<ChatMessage> {
        self.mark_content_changed();
        &mut self.messages
    }

    /// Mutable access for renderers that fill the layout caches inside messages.
    /// Callers must not change what a message says; use `messages_mut` for that.
    pub(crate) fn layout_caches_mut(&mut self) -> &mut [ChatMessage] {
        &mut self.messages
    }

    #[must_use]
    pub fn new(messages: Vec<ChatMessage>) -> Self {
        let mut transcript = Self { messages, ..Self::default() };
        transcript.mark_content_changed();
        transcript
    }

    #[must_use]
    pub(crate) fn latest_user_text(&self) -> Option<&str> {
        self.messages.iter().rev().find_map(|message| {
            if !matches!(message.role, MessageRole::User) {
                return None;
            }
            message.blocks.iter().rev().find_map(|block| {
                if let MessageBlock::Text(text) = block { Some(text.text.as_str()) } else { None }
            })
        })
    }

    pub(crate) fn collect_live_link_ids(&self, live: &mut crate::ui::hyperlink::LiveLinkIds) {
        for message in &self.messages {
            for block in &message.blocks {
                block.cache().for_each_cached_span(|span| live.mark_span(span));
            }
        }
    }
}
