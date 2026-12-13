// SPDX-License-Identifier: Apache-2.0

use super::prelude::*;
use super::session_runtime::SessionTitle;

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
        if source == TranscriptUpdateSource::Live {
            self.turn.observe_live_output();
        }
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
        match &self.session_runtime.title {
            SessionTitle::Observed(value) => value.as_deref(),
            SessionTitle::AwaitingRefresh => None,
            SessionTitle::Initial => {
                let id = self.session_runtime.session_id.as_ref()?;
                self.recent_sessions
                    .iter()
                    .find(|session| session.session_id == id.as_str())?
                    .custom_title
                    .as_deref()
            }
        }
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

    pub(crate) fn replace_session(
        &mut self,
        snapshot: super::SessionSnapshot,
        available_models: Vec<model::AvailableModel>,
    ) {
        // A new query can reuse the previous session ID. Retire its requests either way.
        self.invalidate_session_work();
        let reused = self.session_runtime.session_id.as_ref() == Some(&snapshot.session_id);
        self.session_runtime.install(snapshot);
        if reused {
            self.session_runtime.title = SessionTitle::AwaitingRefresh;
            self.project_active_title();
        }
        self.sdk_inventory = SdkInventoryState { available_models, ..Default::default() };
    }

    fn invalidate_session_work(&mut self) {
        self.invalidate_conversation_work();
        self.config.invalidate_session(self.global_settings_path.as_deref());
        self.mcp = McpState::default();
        crate::app::plugins::reset_for_session_change(self);
    }

    /// A clear keeps the session's settings request but retires work on its old history.
    fn invalidate_conversation_work(&mut self) {
        self.config.invalidate_conversation();
        // Enter may have been deferred earlier in this event batch. Keep the draft
        // separate from the decision to send it in the previous conversation.
        self.pending_submit = None;
        self.pending_command = None;
        crate::app::usage::reset_for_session_change(self);
        self.btw.clear();
        self.agents.clear_session();
    }

    pub(crate) fn replace_conversation_identity(&mut self, id: &str) {
        self.invalidate_conversation_work();
        self.session_runtime.reset_conversation(Some(id.to_owned()));
        self.sdk_inventory.reset_conversation();
        // Wait for the title the bridge reads after the reset.
        if let Some(listed) = self.active_listing_mut() {
            listed.custom_title = None;
            listed.summary.clear();
            listed.first_prompt = None;
        }
    }

    fn active_listing_mut(&mut self) -> Option<&mut RecentSessionInfo> {
        let active = self.session_runtime.session_id.as_ref()?;
        self.recent_sessions.iter_mut().find(|session| session.session_id == active.as_str())
    }

    pub(crate) fn apply_session_title(&mut self, title: Option<String>) {
        self.session_runtime.title = SessionTitle::Observed(title);
        self.project_active_title();
    }

    pub(crate) fn project_active_title(&mut self) {
        if matches!(self.session_runtime.title, SessionTitle::Initial) {
            return;
        }
        let title = self.active_session_custom_title().map(str::to_owned);
        if let Some(listed) = self.active_listing_mut() {
            listed.custom_title = title;
        }
    }

    pub fn clear_session_runtime_identity(&mut self) {
        self.invalidate_session_work();
        self.session_runtime.clear_identity();
        self.sdk_inventory.clear_rewind_targets();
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
