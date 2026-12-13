// SPDX-License-Identifier: Apache-2.0

use super::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginsViewTab {
    #[default]
    Installed,
    Plugins,
    Marketplace,
    Session,
}

impl PluginsViewTab {
    pub const ALL: [Self; 4] = [Self::Installed, Self::Plugins, Self::Marketplace, Self::Session];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Installed => "Installed",
            Self::Plugins => "Plugins",
            Self::Marketplace => "Marketplace",
            Self::Session => "Session",
        }
    }

    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Installed => Self::Plugins,
            Self::Plugins => Self::Marketplace,
            Self::Marketplace => Self::Session,
            Self::Session => Self::Installed,
        }
    }

    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Installed => Self::Session,
            Self::Session => Self::Marketplace,
            Self::Plugins => Self::Installed,
            Self::Marketplace => Self::Plugins,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPluginEntry {
    pub id: String,
    pub version: Option<String>,
    pub scope: String,
    pub enabled: bool,
    pub installed_at: Option<String>,
    pub last_updated: Option<String>,
    pub project_path: Option<String>,
    pub mcp_server_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplaceEntry {
    pub plugin_id: String,
    pub name: String,
    pub description: Option<String>,
    pub marketplace_name: Option<String>,
    pub version: Option<String>,
    pub install_count: Option<u64>,
    pub source: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplaceSourceEntry {
    pub name: String,
    pub source: Option<String>,
    pub repo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginsInventorySnapshot {
    pub installed: Vec<InstalledPluginEntry>,
    pub marketplace: Vec<MarketplaceEntry>,
    pub marketplaces: Vec<MarketplaceSourceEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginsState {
    /// Confirmed session attachments from the SDK, separate from installed disk records.
    pub session_plugins: Vec<crate::agent::types::SessionPlugin>,
    pub session_selected_index: usize,
    pub active_tab: PluginsViewTab,
    pub search_focused: bool,
    pub installed_search_query: String,
    pub plugins_search_query: String,
    pub installed_selected_index: usize,
    pub plugins_selected_index: usize,
    pub marketplace_selected_index: usize,
    pub installed: Vec<InstalledPluginEntry>,
    pub marketplace: Vec<MarketplaceEntry>,
    pub marketplaces: Vec<MarketplaceSourceEntry>,
    operation: Option<PluginOperation>,
    pub status_message: Option<String>,
    pub last_error: Option<String>,
    pub last_inventory_refresh_at: Option<Instant>,
    pub claude_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginsCliActionSuccess {
    pub snapshot: PluginsInventorySnapshot,
    pub message: String,
    pub claude_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPluginReload {
    pub session_id: String,
    pub request_id: String,
    pub folders: Vec<String>,
    pub(super) confirmation: Option<Box<ReloadConfirmation>>,
    pub success_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReloadConfirmation {
    pub impact: crate::agent::types::RuntimeReloadCacheImpact,
    pub error_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PluginOperation {
    Reload(PendingPluginReload),
    Inventory { id: uuid::Uuid, reload: bool },
    Mutation(uuid::Uuid),
}

impl PluginsState {
    pub(crate) fn loading(&self) -> bool {
        match &self.operation {
            None => false,
            Some(PluginOperation::Reload(operation)) => operation.confirmation.is_none(),
            Some(_) => true,
        }
    }

    pub(super) fn reset_operation(&mut self) {
        self.operation = None;
    }

    pub(crate) fn begin_inventory(&mut self, reload: bool) -> Option<uuid::Uuid> {
        // Only a deliberate refresh can supersede an in-flight read.
        match self.operation {
            None => {}
            Some(PluginOperation::Inventory { .. }) if reload => {}
            Some(_) => return None,
        }
        let id = uuid::Uuid::new_v4();
        self.operation = Some(PluginOperation::Inventory { id, reload });
        Some(id)
    }

    pub(crate) fn begin_mutation(&mut self) -> Option<uuid::Uuid> {
        if self.operation.is_some() {
            return None;
        }
        let id = uuid::Uuid::new_v4();
        self.operation = Some(PluginOperation::Mutation(id));
        Some(id)
    }

    pub(crate) fn finish_inventory(&mut self, id: uuid::Uuid) -> Option<bool> {
        let Some(PluginOperation::Inventory { id: expected, reload }) = self.operation else {
            return None;
        };
        if expected != id {
            return None;
        }
        self.operation = None;
        Some(reload)
    }

    pub(crate) fn finish_mutation(&mut self, id: uuid::Uuid) -> bool {
        self.operation.take_if(|request| *request == PluginOperation::Mutation(id)).is_some()
    }

    pub(crate) fn pending_reload(&self) -> Option<&PendingPluginReload> {
        match &self.operation {
            Some(PluginOperation::Reload(operation)) => Some(operation),
            _ => None,
        }
    }

    pub(super) fn pending_reload_mut(&mut self) -> Option<&mut PendingPluginReload> {
        match &mut self.operation {
            Some(PluginOperation::Reload(operation)) => Some(operation),
            _ => None,
        }
    }

    pub(super) fn take_reload(&mut self) -> Option<PendingPluginReload> {
        let Some(PluginOperation::Reload(operation)) =
            self.operation.take_if(|op| matches!(op, PluginOperation::Reload(_)))
        else {
            return None;
        };
        Some(operation)
    }

    pub(crate) fn can_reload(&self, session_id: &str, force: bool) -> bool {
        match &self.operation {
            None => !force,
            Some(PluginOperation::Reload(operation)) => {
                force && operation.confirmation.is_some() && operation.session_id == session_id
            }
            Some(_) => false,
        }
    }

    pub(crate) fn begin_reload(
        &mut self,
        session_id: String,
        request_id: String,
        folders: Vec<String>,
    ) {
        let success_message = self.take_reload().and_then(|op| op.success_message);
        self.operation = Some(PluginOperation::Reload(PendingPluginReload {
            session_id,
            request_id,
            folders,
            confirmation: None,
            success_message,
        }));
    }

    #[must_use]
    pub fn selected_index_for(&self, tab: PluginsViewTab) -> usize {
        match tab {
            PluginsViewTab::Installed => self.installed_selected_index,
            PluginsViewTab::Plugins => self.plugins_selected_index,
            PluginsViewTab::Marketplace => self.marketplace_selected_index,
            PluginsViewTab::Session => self.session_selected_index,
        }
    }

    pub fn set_selected_index_for(&mut self, tab: PluginsViewTab, index: usize) {
        match tab {
            PluginsViewTab::Installed => self.installed_selected_index = index,
            PluginsViewTab::Plugins => self.plugins_selected_index = index,
            PluginsViewTab::Marketplace => self.marketplace_selected_index = index,
            PluginsViewTab::Session => self.session_selected_index = index,
        }
    }

    pub fn clear_feedback(&mut self) {
        self.status_message = None;
        self.last_error = None;
    }

    #[must_use]
    pub fn search_query_for(&self, tab: PluginsViewTab) -> &str {
        match tab {
            PluginsViewTab::Installed => &self.installed_search_query,
            PluginsViewTab::Plugins => &self.plugins_search_query,
            PluginsViewTab::Marketplace | PluginsViewTab::Session => "",
        }
    }

    pub fn active_search_query_mut(&mut self) -> Option<&mut String> {
        match self.active_tab {
            PluginsViewTab::Installed => Some(&mut self.installed_search_query),
            PluginsViewTab::Plugins => Some(&mut self.plugins_search_query),
            PluginsViewTab::Marketplace | PluginsViewTab::Session => None,
        }
    }
}
