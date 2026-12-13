// SPDX-License-Identifier: Apache-2.0

use crate::agent::model;

/// SDK-provided inventories and session-history caches surfaced by the app.
#[derive(Default)]
pub struct SdkInventoryState {
    /// Current SDK task state from `TaskCreate`/`TaskUpdate`/`TaskGet`/`TaskList`.
    pub tasks: Vec<model::TaskItem>,
    /// Commands advertised by the agent via `AvailableCommandsUpdate`.
    pub available_commands: Vec<model::AvailableCommand>,
    pub(crate) rewind: RewindInventory,
    /// Subagents advertised by the agent via `AvailableAgentsUpdate`.
    pub available_agents: Vec<model::AvailableAgent>,
    /// Models advertised by the agent SDK for the active session.
    pub available_models: Vec<model::AvailableModel>,
}

impl SdkInventoryState {
    pub(super) fn reset_conversation(&mut self) {
        self.tasks.clear();
        self.clear_rewind_targets();
    }

    pub fn clear_rewind_targets(&mut self) {
        self.rewind = RewindInventory::Empty;
    }
}

#[derive(Clone)]
pub(crate) enum RewindSource {
    Picker(model::SessionId),
    Slash(model::SessionId),
}

impl RewindSource {
    fn id(&self) -> &model::SessionId {
        match self {
            Self::Picker(id) | Self::Slash(id) => id,
        }
    }
}

/// A session may be opened twice before the first history read returns.
#[derive(Default)]
pub(crate) enum RewindInventory {
    #[default]
    Empty,
    Loading {
        session: RewindSource,
        request_id: String,
    },
    Loaded {
        session: RewindSource,
        targets: Vec<model::RewindTarget>,
    },
    Failed {
        session: RewindSource,
        message: String,
    },
}

impl RewindInventory {
    pub(crate) fn request(
        &mut self,
        conn: &crate::agent::client::AgentConnection,
        session: RewindSource,
    ) {
        *self = match conn.get_rewind_targets(session.id().to_string()) {
            Ok(request_id) => Self::Loading { session, request_id },
            Err(error) => {
                Self::Failed { session, message: format!("Failed to load session turns: {error}") }
            }
        };
    }

    pub(crate) fn complete(
        &mut self,
        session_id: &str,
        id: &str,
        targets: Vec<model::RewindTarget>,
        error: Option<String>,
    ) -> bool {
        let Self::Loading { session, request_id } = self else {
            return false;
        };
        if session.id().as_str() != session_id || request_id != id {
            return false;
        }
        let session = session.clone();
        *self = match error {
            Some(message) => Self::Failed { session, message },
            None => Self::Loaded { session, targets },
        };
        true
    }

    pub(crate) fn invalidate_history(&mut self, session: &model::SessionId) {
        if self.source().is_some_and(|source| source.id() == session) {
            *self = Self::Empty;
        }
    }

    pub(crate) fn picker_session(&self) -> Option<&str> {
        match self.source()? {
            RewindSource::Picker(id) => Some(id.as_str()),
            RewindSource::Slash(_) => None,
        }
    }

    pub(crate) fn slash_session(&self) -> Option<&model::SessionId> {
        match self.source()? {
            RewindSource::Slash(id) => Some(id),
            RewindSource::Picker(_) => None,
        }
    }

    fn source(&self) -> Option<&RewindSource> {
        match self {
            Self::Loading { session, .. }
            | Self::Loaded { session, .. }
            | Self::Failed { session, .. } => Some(session),
            Self::Empty => None,
        }
    }

    pub(crate) fn loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    pub(crate) fn error(&self) -> Option<&str> {
        if let Self::Failed { message, .. } = self { Some(message) } else { None }
    }

    pub(crate) fn targets(&self) -> &[model::RewindTarget] {
        if let Self::Loaded { targets, .. } = self { targets } else { &[] }
    }
}
