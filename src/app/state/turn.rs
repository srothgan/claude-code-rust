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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Interrupt {
    Requested(String),
    Acknowledged,
}

impl Interrupt {
    pub(super) fn matches_request(&self, id: &str) -> bool {
        matches!(self, Self::Requested(request) if request == id)
    }
}

/// The interrupt target comes from admission or explicit SDK evidence. An
/// assistant row is an output destination and can be removed independently.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Execution {
    #[default]
    Idle,
    SdkRunning(uuid::Uuid),
    AwaitingStart(String),
    Prompt(String),
    /// Local identity for operations on this reply. Never sent as a prompt UUID.
    Autonomous(uuid::Uuid),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Availability {
    Connecting,
    Ready,
    Error,
}

/// Payload and completion authority live together. Only the matching operation releases input.
pub(crate) enum PendingCommand {
    Control {
        request_id: String,
        label: Option<&'static str>,
    },
    /// Remembered for later sessions of this process once the bridge confirms it.
    AddDirectory {
        request_id: String,
        path: String,
    },
    Reload {
        request_id: String,
    },
    Rewind {
        request_id: String,
        label: &'static str,
    },
    Export(Box<crate::app::export::PendingExport>),
    Resume {
        operation: crate::agent::events::SessionResume,
        label: String,
    },
    Login {
        request_id: String,
    },
    Logout {
        request_id: String,
    },
    NewSession {
        request_id: String,
        label: &'static str,
    },
}

impl PendingCommand {
    pub(crate) fn matches_request(&self, id: &str) -> bool {
        match self {
            Self::Login { request_id }
            | Self::Logout { request_id }
            | Self::Control { request_id, .. }
            | Self::AddDirectory { request_id, .. }
            | Self::Reload { request_id }
            | Self::Rewind { request_id, .. }
            | Self::NewSession { request_id, .. } => request_id == id,
            Self::Export(_) | Self::Resume { .. } => false,
        }
    }

    pub(super) fn label(&self) -> Option<&str> {
        Some(match self {
            Self::Control { label, .. } => return *label,
            Self::AddDirectory { .. } => "Adding directory...",
            Self::Reload { .. } => "Reloading skills and output styles...",
            Self::Rewind { label, .. } | Self::NewSession { label, .. } => label,
            Self::Export(_) => "Exporting conversation...",
            Self::Resume { label, .. } => label,
            Self::Login { .. } => "Authenticating...",
            Self::Logout { .. } => "Signing out...",
        })
    }
}

#[derive(Default)]
pub struct TurnState {
    phase: Option<model::AgentActivityPhase>,
    /// Liveness controls presentation for this execution. Only a terminal
    /// result releases a prompt or autonomous reply.
    runtime: Option<model::RuntimeSessionState>,
    /// Stable per-turn activity choices and tip repaint timing.
    pub(crate) activity: Option<crate::app::session::activity::TurnActivity>,
    /// The single live lifecycle state for manual and automatic context compaction.
    pub compaction: CompactionState,
    /// Acknowledgement only settles the request. The execution still owns its output.
    pub(crate) interrupt: Option<Interrupt>,
    pub(super) execution: Execution,
    /// Message index that owns the current main-assistant turn output.
    pub assistant_message_idx: Option<usize>,
    /// Turn-local inline/system notices that may update in place during the active turn.
    pub notice_refs: Vec<TurnNoticeRef>,
}

impl TurnState {
    pub(crate) fn await_prompt(&mut self, id: String) {
        self.execution = Execution::AwaitingStart(id);
    }

    pub(crate) fn is_awaiting(&self, id: &str) -> bool {
        matches!(&self.execution, Execution::AwaitingStart(target) if target == id)
    }

    pub(crate) fn start_prompt(&mut self, id: String, interrupt: Option<Interrupt>) {
        self.interrupt = interrupt;
        self.execution = Execution::Prompt(id);
    }

    pub(super) fn observe_live_output(&mut self) {
        if matches!(
            self.execution,
            Execution::Idle | Execution::SdkRunning(_) | Execution::AwaitingStart(_)
        ) {
            self.execution = Execution::Autonomous(uuid::Uuid::new_v4());
        }
    }

    pub(crate) fn interrupt_target(&self) -> Option<&str> {
        match &self.execution {
            Execution::AwaitingStart(id) | Execution::Prompt(id) => Some(id),
            Execution::Idle | Execution::SdkRunning(_) | Execution::Autonomous(_) => None,
        }
    }

    /// Clear cancellation bookkeeping after a cancel resolves or on session reset.
    pub fn clear_cancel_state(&mut self) {
        self.interrupt = None;
    }

    pub(crate) fn sdk_activity_hidden(&self) -> bool {
        matches!(
            self.runtime,
            Some(model::RuntimeSessionState::Idle | model::RuntimeSessionState::RequiresAction)
        )
    }

    fn observe_running(&mut self) {
        if self.execution == Execution::Idle {
            self.execution = Execution::SdkRunning(uuid::Uuid::new_v4());
        }
    }

    pub(crate) fn observe_phase(&mut self, phase: model::AgentActivityPhase) {
        if self.execution != Execution::Idle {
            self.phase = Some(phase);
        }
    }

    pub(crate) fn execution_status(&self) -> AppStatus {
        if self.execution == Execution::Idle {
            AppStatus::Ready
        } else if self.phase == Some(model::AgentActivityPhase::Thinking) {
            AppStatus::Thinking
        } else {
            AppStatus::Running
        }
    }

    fn finish_execution(&mut self) {
        self.runtime = None;
        self.phase = None;
        self.activity = None;
        self.compaction.reset();
        self.interrupt = None;
        self.execution = Execution::Idle;
        self.assistant_message_idx = None;
        self.notice_refs.clear();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptAdmission {
    Immediate,
    Queued,
    Blocked,
}

impl App {
    /// Until the SDK starts a submission, withdrawal belongs to its draft.
    /// A concurrent autonomous reply has a separate interrupt lifetime.
    pub(crate) fn is_cancelling(&self) -> bool {
        match &self.turn.execution {
            Execution::AwaitingStart(id) => self
                .pending_user_messages
                .iter()
                .any(|message| message.uuid == *id && message.interrupt.is_some()),
            _ => self.turn.interrupt.is_some(),
        }
    }

    pub(crate) fn record_interrupt(&mut self, interrupt: Interrupt) {
        if let Execution::AwaitingStart(id) = &self.turn.execution {
            self.pending_user_messages.set_interrupt(id, interrupt);
        } else {
            self.turn.interrupt = Some(interrupt);
        }
    }

    pub(crate) fn settle_interrupt(&mut self, id: &str, success: bool) -> bool {
        let next = success.then_some(Interrupt::Acknowledged);
        if self.turn.interrupt.as_ref().is_some_and(|request| request.matches_request(id)) {
            self.turn.interrupt = next;
            true
        } else {
            self.pending_user_messages.settle_interrupt(id, next)
        }
    }

    pub(crate) fn finish_execution(&mut self, outcome: Availability) {
        self.turn.finish_execution();
        self.availability = outcome;
    }

    pub(crate) fn observe_runtime(&mut self, state: model::RuntimeSessionState) {
        use model::RuntimeSessionState;
        if self.availability != Availability::Ready {
            return;
        }
        match state {
            RuntimeSessionState::Running => {
                self.turn.observe_running();
                self.begin_turn_activity(crate::app::session::activity::now());
            }
            RuntimeSessionState::Idle
                if matches!(self.turn.execution, Execution::SdkRunning(_))
                    && !self.is_cancelling() =>
            {
                // An SDK-only activity can end before a separate compaction finishes.
                self.turn.execution = Execution::Idle;
                self.turn.phase = None;
                if !self.turn.compaction.is_active() {
                    self.turn.activity = None;
                }
            }
            RuntimeSessionState::Idle | RuntimeSessionState::RequiresAction => {}
        }
        self.turn.runtime = (self.turn.execution != Execution::Idle).then_some(state);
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
            && self.pending_command.is_none()
    }

    pub(crate) fn prompt_admission(&self) -> PromptAdmission {
        if !self.composer_access().can_submit()
            || self.pending_user_messages.len() >= super::PendingUserMessages::CAPACITY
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

    pub(crate) fn can_cancel_turn(&self) -> bool {
        self.turn.execution != Execution::Idle
    }

    /// Reserve one output owner. Queue acknowledgements can continue an existing SDK phase.
    pub(crate) fn start_assistant_response(&mut self) {
        self.availability = Availability::Ready;
        self.turn.observe_live_output();
        self.reserve_assistant_output_owner();
        self.begin_turn_activity(crate::app::session::activity::now());
        self.enforce_history_retention_tracked();
    }

    #[must_use]
    pub(crate) fn is_agent_turn_active(&self) -> bool {
        self.can_cancel_turn() || self.turn.compaction.is_active() || self.is_cancelling()
    }
}

#[cfg(test)]
impl App {
    /// Build a test fixture from the same independent facts used by the status projection.
    pub(crate) fn seed_status(&mut self, status: AppStatus) {
        self.availability = match status {
            AppStatus::Connecting => Availability::Connecting,
            AppStatus::Error => Availability::Error,
            _ => Availability::Ready,
        };
        self.pending_command = None;
        match status {
            AppStatus::Running | AppStatus::Thinking => {
                self.turn.observe_running();
                self.turn.observe_phase(if status == AppStatus::Thinking {
                    model::AgentActivityPhase::Thinking
                } else {
                    model::AgentActivityPhase::Working
                });
            }
            AppStatus::CommandPending => self.seed_control(None),
            _ => {
                self.turn.execution = Execution::Idle;
                self.turn.phase = None;
            }
        }
    }

    pub(crate) fn seed_control(&mut self, label: Option<&'static str>) {
        self.pending_command =
            Some(PendingCommand::Control { request_id: "control".into(), label });
    }
}
