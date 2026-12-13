// SPDX-License-Identifier: Apache-2.0

use crate::agent::client::AgentConnection;
use crate::agent::model;
use crate::app::state::{LoginHint, ModeState, SessionUsageState};
use std::collections::BTreeMap;
use std::rc::Rc;

/// Runtime values supplied together when a bridge query becomes active.
pub(crate) struct SessionSnapshot {
    pub session_id: model::SessionId,
    pub current_model: model::CurrentModel,
    pub mode: Option<ModeState>,
    pub fast_mode_state: model::FastModeState,
    pub fast_mode_disabled_reason: Option<String>,
    pub ultracode: Option<model::UltracodeState>,
}

/// Only an initial session may use the picker listing before its first SDK read.
#[derive(Default)]
pub(super) enum SessionTitle {
    #[default]
    Initial,
    AwaitingRefresh,
    Observed(Option<String>),
}

/// State owned by the active SDK session/runtime boundary.
pub struct SessionRuntimeState {
    pub session_id: Option<model::SessionId>,
    /// Active SDK conversation mounted inside the session after an explicit reset.
    pub conversation_id: Option<String>,
    /// Most recently established session, retained across live identity resets for the exit hint.
    last_resumable_session_id: Option<model::SessionId>,
    /// Agent connection handle. `None` while connecting (before bridge is ready).
    pub conn: Option<Rc<AgentConnection>>,
    pub current_model: Option<model::CurrentModel>,
    pub mode: Option<ModeState>,
    /// Latest config options observed from bridge `config_option_update` events.
    pub config_options: BTreeMap<String, serde_json::Value>,
    /// Login hint shown when authentication is required. Rendered above the input field.
    pub login_hint: Option<LoginHint>,
    /// Session-wide usage and cost telemetry from the bridge.
    pub session_usage: SessionUsageState,
    /// Latest verified SDK Ultracode snapshot; absent when unknown.
    pub ultracode: Option<model::UltracodeState>,
    /// Fast mode state telemetry from the SDK.
    pub fast_mode_state: model::FastModeState,
    /// Open-set reason reported by the SDK when fast mode cannot activate.
    pub fast_mode_disabled_reason: Option<String>,
    /// Latest prompt suggestion from the SDK, shown in the input hint band.
    pub prompt_suggestion: Option<String>,
    /// Account info from the bridge status snapshot (email, org, subscription).
    pub account_info: Option<model::AccountInfo>,
    /// The active session's title, as the bridge last read it through the
    /// Agent SDK's session API.
    pub(super) title: SessionTitle,
}

impl Default for SessionRuntimeState {
    fn default() -> Self {
        Self {
            session_id: None,
            conversation_id: None,
            last_resumable_session_id: None,
            conn: None,
            current_model: None,
            mode: None,
            config_options: BTreeMap::new(),
            login_hint: None,
            session_usage: SessionUsageState::default(),
            ultracode: None,
            fast_mode_state: model::FastModeState::Off,
            fast_mode_disabled_reason: None,
            prompt_suggestion: None,
            account_info: None,
            title: SessionTitle::Initial,
        }
    }
}

impl SessionRuntimeState {
    #[must_use]
    pub fn test_default() -> Self {
        Self {
            current_model: Some(
                model::CurrentModel::new("test-model", "test-model", "test-model")
                    .authoritative(true),
            ),
            ..Self::default()
        }
    }

    pub(super) fn reset_conversation(&mut self, id: Option<String>) {
        self.conversation_id = id;
        self.title = if self.conversation_id.is_some() {
            SessionTitle::AwaitingRefresh
        } else {
            SessionTitle::Initial
        };
        self.session_usage = SessionUsageState::default();
        self.prompt_suggestion = None;
    }

    pub(crate) fn activate_session(&mut self, session_id: model::SessionId) {
        self.clear_identity();
        self.login_hint = None;
        self.set_session_id(session_id);
    }

    pub(crate) fn continue_conversation(
        &mut self,
        conversation_id: &str,
        session_id: model::SessionId,
    ) {
        if self.conversation_id.as_deref() == Some(conversation_id) {
            self.set_session_id(session_id);
        }
    }

    fn set_session_id(&mut self, session_id: model::SessionId) {
        self.last_resumable_session_id = Some(session_id.clone());
        self.session_id = Some(session_id);
    }

    pub(super) fn install(&mut self, snapshot: SessionSnapshot) {
        self.activate_session(snapshot.session_id);
        if let Some(requested_id) = &snapshot.current_model.requested_id {
            self.config_options
                .insert("model".to_owned(), serde_json::Value::String(requested_id.clone()));
        }
        self.current_model = Some(snapshot.current_model);
        self.mode = snapshot.mode;
        self.fast_mode_state = snapshot.fast_mode_state;
        self.fast_mode_disabled_reason = snapshot.fast_mode_disabled_reason;
        self.ultracode = snapshot.ultracode;
    }

    /// Return the active or most recently established session that can be resumed after exit.
    #[must_use]
    pub fn resumable_session_id(&self) -> Option<&model::SessionId> {
        self.session_id.as_ref().or(self.last_resumable_session_id.as_ref())
    }

    pub fn clear_identity(&mut self) {
        self.reset_conversation(None);
        self.account_info = None;
        self.config_options.clear();
        self.ultracode = None;
        self.session_id = None;
        self.current_model = None;
        self.mode = None;
        self.fast_mode_state = model::FastModeState::Off;
        self.fast_mode_disabled_reason = None;
    }
}
