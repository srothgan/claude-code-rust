// SPDX-License-Identifier: Apache-2.0

//! Slash command types, parsing, and delegation.
//!
//! Submodules:
//! - `candidates`: candidate detection, filtering, and building
//! - `completion`: autocomplete visibility, continuation, and dismissal
//! - `navigation`: autocomplete synchronization, movement, and confirmation
//! - `executors`: slash command execution handlers

mod candidates;
mod catalog;
mod completion;
mod executors;
mod navigation;

use super::{
    App, AppStatus, ChatMessage, MessageBlock, MessageRole, SystemSeverity, TextBlock,
    dialogs::dialog::DialogState,
};
use crate::agent::model;
use crate::app::events::push_submission_feedback;
pub use completion::SlashAutocomplete;
use completion::{CompletionRequest, SlashCommandToken};
use std::rc::Rc;

// Re-export public API
pub(crate) use catalog::{APP_SLASH_COMMANDS, AppSlashCommand, SubmissionClass, command_spec};
#[cfg(test)]
pub use executors::try_handle_submit;
pub(crate) use executors::{request_effort_change, request_mode_change, try_handle_submission};
pub use navigation::{confirm_selection, move_down, move_up, prepare_submit, sync_with_cursor};
pub(crate) use navigation::{dismiss, request_completion};

#[derive(Debug, Clone)]
pub struct SlashCandidate {
    pub insert_value: String,
    pub primary: String,
    pub secondary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashContext {
    CommandName,
    Argument { command: String, arg_index: usize, token_range: (usize, usize) },
}

#[derive(Debug, Clone)]
pub struct SlashState {
    /// Character position where `/` token starts.
    pub trigger_row: usize,
    pub trigger_col: usize,
    /// Current typed query for the active slash context.
    pub query: String,
    /// Command-name or argument context.
    pub context: SlashContext,
    /// Filtered list of supported candidates.
    pub candidates: Vec<SlashCandidate>,
    /// Non-selectable line rendered when no candidates are available.
    pub placeholder: Option<String>,
    /// Shared autocomplete dialog navigation state.
    pub dialog: DialogState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SlashDetection {
    command_token: SlashCommandToken,
    trigger_col: usize,
    query: String,
    context: SlashContext,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSlash<'a> {
    name: &'a str,
    args: Vec<&'a str>,
}

#[derive(Debug)]
pub(crate) enum ResolvedSubmission {
    Prompt {
        text: String,
    },
    Slash {
        text: String,
        name: String,
        args: Vec<String>,
        command: Option<AppSlashCommand>,
        class: SubmissionClass,
    },
}

impl ResolvedSubmission {
    pub(crate) fn resolve(text: String) -> Self {
        let Some(parsed) = parse(&text) else {
            return Self::Prompt { text };
        };
        let name = parsed.name.to_owned();
        let command = AppSlashCommand::from_name(&name);
        let class = command.map_or(SubmissionClass::TurnExclusive, |command| {
            command.submission_class(&parsed.args)
        });
        let args = parsed.args.into_iter().map(str::to_owned).collect();
        Self::Slash { text, name, args, command, class }
    }

    pub(crate) fn class(&self) -> SubmissionClass {
        match self {
            Self::Prompt { .. } => SubmissionClass::TurnExclusive,
            Self::Slash { class, .. } => *class,
        }
    }

    pub(crate) const fn is_prompt(&self) -> bool {
        matches!(self, Self::Prompt { .. })
    }

    pub(crate) fn is_btw(&self) -> bool {
        matches!(self, Self::Slash { command: Some(AppSlashCommand::Btw), .. })
    }

    pub(crate) fn blocked_label(&self) -> String {
        match self {
            Self::Prompt { .. } => "New prompts".to_owned(),
            Self::Slash { name, .. } => format!("`{name}`"),
        }
    }

    pub(crate) fn into_text(self) -> String {
        match self {
            Self::Prompt { text } | Self::Slash { text, .. } => text,
        }
    }
}

fn parse(text: &str) -> Option<ParsedSlash<'_>> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let name = parts.next()?;
    Some(ParsedSlash { name, args: parts.collect() })
}

pub(crate) fn app_owned_command_name(name: &str) -> Option<&'static str> {
    let normalized = normalize_slash_name(name.trim());
    command_spec(&normalized).map(|spec| spec.name)
}

const EFFORT_LOCK_MESSAGE: &str = "Your organization controls session effort.";

fn normalize_slash_name(name: &str) -> String {
    if name.starts_with('/') { name.to_owned() } else { format!("/{name}") }
}

fn push_system_message(app: &mut App, text: impl Into<String>) {
    let text = text.into();
    push_submission_feedback(app, SystemSeverity::Error, &text);
}

fn push_user_message(app: &mut App, text: impl Into<String>) {
    let text = text.into();
    app.push_message_tracked(ChatMessage::new(
        MessageRole::User,
        vec![MessageBlock::Text(TextBlock::from_complete(&text))],
        None,
    ));
    app.enforce_history_retention_tracked();
}

fn require_connection(
    app: &mut App,
    not_connected_msg: &'static str,
) -> Option<Rc<crate::agent::client::AgentConnection>> {
    let Some(conn) = app.session_runtime.conn.as_ref() else {
        push_system_message(app, not_connected_msg);
        return None;
    };
    Some(Rc::clone(conn))
}

fn require_active_session(
    app: &mut App,
    not_connected_msg: &'static str,
    no_session_msg: &'static str,
) -> Option<(Rc<crate::agent::client::AgentConnection>, model::SessionId)> {
    let conn = require_connection(app, not_connected_msg)?;
    let Some(session_id) = app.session_runtime.session_id.clone() else {
        push_system_message(app, no_session_msg);
        return None;
    };
    Some((conn, session_id))
}

/// Block the input field while a slash command is in flight.
///
/// `label` is shown as the composer status; `None` keeps the command silent so the draft stays visible.
fn set_command_pending(app: &mut App, label: Option<&str>, ack: Option<super::PendingCommandAck>) {
    app.status = AppStatus::CommandPending;
    app.turn.pending_command_label = label.map(str::to_owned);
    app.turn.pending_command_ack = ack;
}

#[cfg(test)]
mod tests;
