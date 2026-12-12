// SPDX-License-Identifier: Apache-2.0

use super::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CompactionState {
    #[default]
    Idle,
    Active(ActiveCompaction),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActiveCompaction {
    trigger: Option<model::CompactionTrigger>,
    boundary: Option<model::CompactionBoundary>,
}

impl CompactionState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active(_))
    }

    pub(crate) fn begin(&mut self) {
        if matches!(self, Self::Idle) {
            *self = Self::Active(ActiveCompaction::default());
        }
    }

    pub(crate) fn begin_manual(&mut self) {
        if matches!(self, Self::Idle) {
            *self = Self::Active(ActiveCompaction {
                trigger: Some(model::CompactionTrigger::Manual),
                boundary: None,
            });
        }
    }

    pub(crate) fn apply_boundary(&mut self, boundary: model::CompactionBoundary) -> bool {
        let Self::Active(active) = self else {
            return false;
        };
        active.trigger = Some(boundary.trigger);
        active.boundary = Some(boundary);
        true
    }

    pub(crate) fn finish(&mut self) -> Option<ActiveCompaction> {
        match std::mem::take(self) {
            Self::Idle => None,
            Self::Active(active) => Some(active),
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::Idle;
    }
}

impl ActiveCompaction {
    pub(crate) fn trigger(&self) -> Option<model::CompactionTrigger> {
        self.trigger
    }

    pub(crate) fn boundary(&self) -> Option<model::CompactionBoundary> {
        self.boundary
    }
}

pub(crate) enum Interrupt {
    Requested { request_id: String, target: Option<String> },
    Acknowledged { target: Option<String> },
}

impl Interrupt {
    pub(crate) fn targets(&self, id: &str) -> bool {
        match self {
            Self::Requested { target, .. } | Self::Acknowledged { target } => {
                target.as_deref() == Some(id)
            }
        }
    }
}

/// State scoped to the currently active turn: in-flight command tracking,
/// cancellation bookkeeping, inline interactions, and turn-local notices.
///
/// Everything here resets at turn or session boundaries; grouping it makes
/// those reset contracts explicit instead of scattering them across `App`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
pub struct TurnState {
    /// Composer status label while a slash command is in flight (`CommandPending`).
    /// `None` marks a silent command whose pending state is not displayed.
    pub pending_command_label: Option<String>,
    /// Stable per-turn activity choices and tip repaint timing.
    pub(crate) activity: Option<crate::app::session::activity::TurnActivity>,
    /// Ack marker required to clear `CommandPending` for strict completion semantics.
    pub pending_command_ack: Option<PendingCommandAck>,
    /// The single live lifecycle state for manual and automatic context compaction.
    pub compaction: CompactionState,
    /// Acknowledgement only settles the request. The execution still owns its output.
    pub(crate) interrupt: Option<Interrupt>,
    /// Representative of the started prefix, retained until terminal evidence or teardown.
    pub(crate) execution_uuid: Option<String>,
    /// Message index that owns the current main-assistant turn output.
    pub assistant_message_idx: Option<usize>,
    /// Turn-local inline/system notices that may update in place during the active turn.
    pub notice_refs: Vec<TurnNoticeRef>,
}

impl TurnState {
    /// Clear cancellation bookkeeping after a cancel resolves or on session reset.
    pub fn clear_cancel_state(&mut self) {
        self.interrupt = None;
    }

    /// Clear turn-local tracking that must not survive a completed or failed
    /// turn. Message-index fields are reset here; topology reindexing methods
    /// handle index shifts while a turn is still active.
    pub fn reset_for_turn_exit(&mut self) {
        self.activity = None;
        self.pending_command_label = None;
        self.pending_command_ack = None;
        self.compaction.reset();
        self.interrupt = None;
        self.execution_uuid = None;
        self.assistant_message_idx = None;
        self.notice_refs.clear();
    }

    /// Clear all state scoped to the active session/turn lifecycle.
    pub fn reset_for_new_session(&mut self) {
        self.reset_for_turn_exit();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptAdmission {
    Immediate,
    Queued,
    Blocked,
}

impl App {
    /// An idle observation can end SDK-only activity. It cannot settle submitted work.
    pub(crate) fn settle_sdk_only_activity(&mut self) {
        if self.can_cancel_turn()
            && !self.has_execution()
            && self.pending_user_messages.is_empty()
            && !self.turn.compaction.is_active()
            && self.turn.interrupt.is_none()
        {
            self.status = AppStatus::Ready;
            self.turn.activity = None;
        }
    }

    pub(crate) fn submission_blocked_by_turn(
        &self,
        submission: &crate::app::slash::ResolvedSubmission,
    ) -> bool {
        if submission.is_prompt() {
            self.turn.compaction.is_active() && !self.can_cancel_turn()
        } else {
            submission.class().requires_idle_turn() && !self.idle_command_allowed()
        }
    }

    pub(crate) fn idle_command_allowed(&self) -> bool {
        !self.is_agent_turn_active()
            && self.pending_user_messages.is_empty()
            && self.turn.pending_command_ack.is_none()
    }

    pub(crate) fn prompt_admission(&self) -> PromptAdmission {
        if !self.composer_access().can_submit()
            || self.pending_user_messages.len() >= super::PendingUserMessages::CAPACITY
            || self.turn.pending_command_ack.is_some()
        {
            PromptAdmission::Blocked
        } else if self.idle_command_allowed() {
            PromptAdmission::Immediate
        } else {
            PromptAdmission::Queued
        }
    }

    pub(crate) fn recover_draft(&mut self, draft: crate::app::input::InputSnapshot) {
        if self.input.is_empty()
            && self.pending_submit.is_none()
            && !self.paste.has_pending_text()
            && !self.paste.burst.has_held_input()
        {
            self.input.restore_snapshot(draft);
        } else {
            self.pending_user_messages.recovered.push_back(draft);
        }
        self.request_active_surface_repaint();
    }

    pub(crate) fn has_execution(&self) -> bool {
        self.turn.execution_uuid.is_some() || self.active_turn_assistant_idx().is_some()
    }

    pub(crate) fn interrupt_target(&self) -> Option<String> {
        self.turn.execution_uuid.clone().or_else(|| {
            if self.has_execution() {
                None
            } else {
                self.pending_user_messages.iter().next().map(|m| m.uuid.clone())
            }
        })
    }

    pub(crate) fn can_cancel_turn(&self) -> bool {
        matches!(self.status, AppStatus::Thinking | AppStatus::Running) || self.has_execution()
    }

    /// Reserve one output owner. Queue acknowledgements can continue an existing SDK phase.
    pub(crate) fn start_assistant_response(&mut self) {
        self.reserve_assistant_output_owner();
        if !matches!(self.status, AppStatus::Thinking | AppStatus::Running) {
            self.status = AppStatus::Running;
        }
        self.begin_turn_activity(crate::app::session::activity::now());
        self.enforce_history_retention_tracked();
    }

    #[must_use]
    pub(crate) fn is_agent_turn_active(&self) -> bool {
        self.can_cancel_turn() || self.turn.compaction.is_active() || self.turn.interrupt.is_some()
    }
}
