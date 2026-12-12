// SPDX-License-Identifier: Apache-2.0

use super::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TranscriptUpdateSource {
    Live,
    HistoryReplay,
}

impl App {
    pub(super) fn reserve_assistant_output_owner(&mut self) -> usize {
        let index = self.transcript.messages().len();
        self.push_message_tracked(ChatMessage::new(MessageRole::Assistant, Vec::new(), None));
        self.bind_active_turn_assistant(index);
        index
    }

    /// History chunks can continue the previous message; fresh live output cannot reopen it.
    pub(crate) fn ensure_assistant_output_owner(
        &mut self,
        source: TranscriptUpdateSource,
    ) -> usize {
        if let Some(index) = self.active_turn_assistant_idx() {
            return index;
        }
        if source == TranscriptUpdateSource::HistoryReplay
            && let Some(index) = self.transcript.messages().len().checked_sub(1)
            && matches!(self.transcript.messages()[index].role, MessageRole::Assistant)
        {
            self.bind_active_turn_assistant(index);
            return index;
        }
        self.reserve_assistant_output_owner()
    }

    pub(crate) fn active_session_custom_title(&self) -> Option<&str> {
        self.session_runtime.session_title.as_deref().or_else(|| {
            let id = self.session_runtime.session_id.as_ref()?;
            self.recent_sessions
                .iter()
                .find(|session| session.session_id == id.as_str())?
                .custom_title
                .as_deref()
        })
    }

    #[must_use]
    pub fn active_turn_assistant_idx(&self) -> Option<usize> {
        self.turn.assistant_message_idx.filter(|&idx| {
            self.transcript
                .messages()
                .get(idx)
                .is_some_and(|msg| matches!(msg.role, MessageRole::Assistant))
        })
    }

    pub fn bind_active_turn_assistant(&mut self, idx: usize) {
        self.turn.assistant_message_idx = self
            .transcript
            .messages()
            .get(idx)
            .is_some_and(|msg| matches!(msg.role, MessageRole::Assistant))
            .then_some(idx);
    }

    pub fn bind_active_turn_assistant_to_tail(&mut self) {
        if let Some(idx) = self.transcript.messages().len().checked_sub(1) {
            self.bind_active_turn_assistant(idx);
        } else {
            self.clear_active_turn_assistant();
        }
    }

    pub fn clear_active_turn_assistant(&mut self) {
        self.turn.assistant_message_idx = None;
    }

    pub fn bump_session_scope_epoch(&mut self) {
        self.bump_conversation_scope_epoch();
        self.config.invalidate_session(self.global_settings_path.as_deref());
    }

    pub(crate) fn bump_conversation_scope_epoch(&mut self) {
        self.session_runtime.bump_session_scope_epoch();
        self.config.invalidate_conversation();
        // Side-question work belongs to this conversation scope, not the next one.
        self.btw.clear();
        self.agents.clear_session();
    }

    pub fn clear_session_runtime_identity(&mut self) {
        self.session_runtime.clear_identity();
        self.sdk_inventory.clear_rewind_targets();
        // Its chunks are scoped to the old session and would be dropped as stale.
        self.history_export = None;
    }

    pub fn reconcile_trust_state_from_preferences_and_cwd(&mut self) {
        crate::app::dialogs::trust::refresh(self);
    }

    pub(crate) fn shift_active_turn_assistant_for_insert(&mut self, idx: usize) {
        if let Some(owner_idx) = self.turn.assistant_message_idx
            && idx <= owner_idx
        {
            self.turn.assistant_message_idx = Some(owner_idx.saturating_add(1));
        }
    }

    pub(crate) fn shift_active_turn_assistant_for_remove(&mut self, idx: usize) {
        let Some(owner_idx) = self.turn.assistant_message_idx else {
            return;
        };
        self.turn.assistant_message_idx = match idx.cmp(&owner_idx) {
            std::cmp::Ordering::Less => Some(owner_idx.saturating_sub(1)),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(owner_idx),
        };
    }
}
