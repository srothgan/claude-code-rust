// SPDX-License-Identifier: Apache-2.0

mod browse;
mod controller;
mod edit;
mod footer;
mod help;
pub(crate) mod hooks;
pub(crate) mod mcp;
mod mcp_edit;
mod overlays;
mod service;
mod state;
mod status;
mod structured;
mod structured_edit;
mod tabs;

pub use controller::{handle_key, handle_paste, open};
pub(crate) use controller::{open_category, open_tab, refresh_runtime_tabs_for_session_change};
pub(crate) use mcp::{
    ElicitationQueue, McpAuthRedirectOverlayState, McpDetailsOverlayState,
    apply_mcp_config_remove_failure, apply_mcp_config_remove_success,
    apply_pending_dynamic_mcp_removal_confirmation,
    apply_removed_config_mcp_server_confirmation_failures, available_mcp_actions,
    filter_removed_config_mcp_servers, filter_stale_plugin_mcp_servers,
    handle_mcp_elicitation_settled, handle_mcp_operation_error, handle_mcp_set_servers_result,
    is_mcp_action_available, mcp_server_owner_summary, open_url_in_browser,
    pending_dynamic_mcp_removal_confirmation_from_snapshot, present_mcp_auth_redirect,
    present_mcp_elicitation_request, reconcile_removed_config_mcp_server_guards,
    reconcile_stale_plugin_mcp_servers, refresh_mcp_snapshot,
};
pub(crate) use status::refresh_session_transcript_if_shown;
// Used by the binary UI target, but not by the library target in isolation.
pub use browse::{SettingsBrowse, SettingsFocus};
pub use footer::FooterOverlayState;
pub(crate) use footer::complete_save as complete_footer_save;
#[allow(unused_imports)]
pub(crate) use mcp::McpCallbackUrlOverlayState;
pub use overlays::*;
pub(crate) use service::{apply_settings_result, request_settings};
pub use state::{
    ConfigState, PendingSessionTitleChangeKind, PendingSessionTitleChangeState,
    PendingSettingsRequest, SessionTranscriptState,
};
pub(crate) use structured::{FieldInput, FormRow};
pub use structured::{StructuredEditor, summary as structured_summary};
pub use tabs::{ConfigHelpSection, ConfigTab};

mod prelude {
    pub(super) use super::overlays::*;
    pub(super) use super::status::refresh_status_tab;
    pub(super) use super::tabs::{ConfigHelpSection, ConfigTab};
    pub(super) use super::{edit, help, mcp};
    pub(super) use crate::app::App;
    pub(super) use crate::app::dialogs::dialog::DialogState;
    pub(super) use crate::app::view::{self, FullscreenView, SurfaceMode};
    pub(super) use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    pub(super) use serde_json::Value;
}

#[cfg(test)]
mod navigation_tests;

#[cfg(test)]
mod settings_audit_support;
#[cfg(test)]
mod status_usage_tests;
#[cfg(test)]
mod tests;
