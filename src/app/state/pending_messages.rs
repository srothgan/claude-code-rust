// SPDX-License-Identifier: Apache-2.0

use super::turn::{Execution, Interrupt, TurnState};
use crate::app::input::InputSnapshot;
use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingUserMessageState {
    Sending,
    Queued,
    Sendable,
    Requested { request: uuid::Uuid, execution: Execution },
    Delivering,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingUserMessage {
    pub uuid: String,
    pub(crate) timestamp: Option<crate::app::presentation::MessageTimestamp>,
    pub text: String,
    pub(crate) draft: InputSnapshot,
    pub(crate) interrupt: Option<Interrupt>,
    state: PendingUserMessageState,
}

impl PendingUserMessage {
    #[must_use]
    pub fn sending(uuid: String, draft: InputSnapshot) -> Self {
        Self {
            timestamp: Some(crate::app::presentation::MessageTimestamp::observed()),
            uuid,
            text: draft.text(),
            draft,
            interrupt: None,
            state: PendingUserMessageState::Sending,
        }
    }

    #[must_use]
    pub fn first_line(&self) -> &str {
        self.text.lines().next().unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingUserMessageInsertError {
    AtCapacity,
    DuplicateUuid,
}

#[derive(Debug, Default)]
pub struct PendingUserMessages {
    items: VecDeque<PendingUserMessage>,
    pub(crate) recovered: VecDeque<InputSnapshot>,
}

impl PendingUserMessages {
    pub(super) fn set_interrupt(&mut self, id: &str, interrupt: Interrupt) {
        if let Some(message) = self.items.iter_mut().find(|m| m.uuid == id) {
            message.interrupt = Some(interrupt);
        }
    }

    pub(super) fn settle_interrupt(&mut self, id: &str, next: Option<Interrupt>) -> bool {
        let Some(message) = self
            .items
            .iter_mut()
            .find(|m| m.interrupt.as_ref().is_some_and(|request| request.matches_request(id)))
        else {
            return false;
        };
        message.interrupt = next;
        true
    }

    pub(crate) fn take_withdrawn(&mut self, uuid: &str, id: &str) -> Option<PendingUserMessage> {
        let index = self.items.iter().position(|m| {
            m.uuid == uuid
                && m.interrupt.as_ref().is_some_and(|request| request.matches_request(id))
        })?;
        self.items.remove(index)
    }

    pub(crate) fn set_sdk_timestamp(&mut self, uuid: &str, timestamp: &str) {
        if let Some(message) = self.items.iter_mut().find(|message| message.uuid == uuid) {
            crate::app::presentation::MessageTimestamp::apply_sdk(
                &mut message.timestamp,
                timestamp,
            );
        }
    }
    pub const CAPACITY: usize = 10;

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &PendingUserMessage> {
        self.items.iter()
    }

    pub fn try_push_sending(
        &mut self,
        message: PendingUserMessage,
    ) -> Result<&PendingUserMessage, PendingUserMessageInsertError> {
        if self.items.len() >= Self::CAPACITY {
            return Err(PendingUserMessageInsertError::AtCapacity);
        }
        if self.items.iter().any(|pending| pending.uuid == message.uuid) {
            return Err(PendingUserMessageInsertError::DuplicateUuid);
        }
        let index = self.items.len();
        self.items.push_back(message);
        Ok(&self.items[index])
    }

    pub fn mark_queued(&mut self, uuid: &str) -> bool {
        let Some(message) = self.items.iter_mut().find(|pending| pending.uuid == uuid) else {
            return false;
        };
        if message.state != PendingUserMessageState::Sending {
            return false;
        }
        message.state = PendingUserMessageState::Queued;
        true
    }

    /// The SDK guards one UUID but interrupts for the whole waiting batch.
    /// Require native admission of every preview, including hidden entries.
    pub(crate) fn send_now_target(&self) -> Option<&str> {
        let last = self.items.back()?;
        self.items
            .iter()
            .all(|m| m.state == PendingUserMessageState::Sendable)
            .then_some(&last.uuid)
    }

    pub(crate) fn sending_now(&self) -> bool {
        self.items.iter().any(|m| {
            matches!(
                m.state,
                PendingUserMessageState::Requested { .. } | PendingUserMessageState::Delivering
            )
        })
    }

    pub(crate) fn request_send_now(&mut self, request: uuid::Uuid, turn: &TurnState) {
        if let Some(last) = self.items.back_mut() {
            last.state =
                PendingUserMessageState::Requested { request, execution: turn.execution.clone() };
        }
    }

    /// The receipt updates its own queue entry. Its interrupt only applies
    /// to the execution that was active when the user requested Send now.
    pub(crate) fn apply_send_status(
        &mut self,
        id: &str,
        request: Option<&str>,
        status: crate::agent::types::QueuedSendStatus,
        turn: &TurnState,
    ) -> bool {
        use crate::agent::types::QueuedSendStatus as Status;
        use PendingUserMessageState as State;
        let Some(message) = self.items.iter_mut().find(|m| m.uuid == id) else {
            return false;
        };
        if status == Status::Available {
            if message.state == State::Queued && request.is_none() {
                message.state = State::Sendable;
            }
            return false;
        }
        let State::Requested { request: expected, execution } = &message.state else {
            return false;
        };
        if request.and_then(|value| uuid::Uuid::parse_str(value).ok()) != Some(*expected) {
            return false;
        }
        let same_execution = *execution != Execution::Idle && *execution == turn.execution;
        message.state = match status {
            Status::Stopped | Status::Delivering => State::Delivering,
            _ => State::Unavailable,
        };
        !matches!(status, Status::Stopped) || same_execution
    }

    pub fn remove(&mut self, uuid: &str) -> Option<PendingUserMessage> {
        let idx = self.items.iter().position(|message| message.uuid == uuid)?;
        self.items.remove(idx)
    }

    pub fn drain(&mut self) -> Vec<PendingUserMessage> {
        self.items.drain(..).collect()
    }

    pub fn reconcile_interrupt_survivors(&mut self, still_queued: &[String]) -> usize {
        let mut matched = 0;
        for uuid in still_queued {
            if let Some(message) = self.items.iter_mut().find(|pending| pending.uuid == *uuid) {
                if message.state == PendingUserMessageState::Sending {
                    message.state = PendingUserMessageState::Queued;
                }
                matched += 1;
            }
        }
        matched
    }

    /// Saved drafts are user input and survive a connection replacement.
    pub fn clear(&mut self) {
        self.items.clear();
    }
}
