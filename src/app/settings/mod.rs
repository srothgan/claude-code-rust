// SPDX-License-Identifier: Apache-2.0

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SETTINGS_DIR_NAME: &str = "claude-code-rust";
const SETTINGS_FILE: &str = "settings.json";
const UPDATE_SOURCE_GITHUB_RELEASE: &str = "github_release";
const GITHUB_RELEASE_BASE_URL: &str = "https://github.com/srothgan/claude-code-rust/releases/tag";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub updates: UpdateSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSettings {
    // Edited through the config writer; metadata saves must not overwrite it.
    #[serde(default, rename = "autoInstall", skip_serializing)]
    pub auto_install: bool,
    #[serde(default)]
    pub last_result: Option<UpdateCheckResult>,
    #[serde(default)]
    pub skip_until_unix_secs: Option<u64>,
    #[serde(default)]
    pub skipped_version: Option<String>,
    #[serde(default)]
    pub last_install_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub checked_at_unix_secs: u64,
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePrompt {
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LoadedAppSettings {
    pub path: Option<PathBuf>,
    pub settings: AppSettings,
}

/// Keep the session choice even when persistence fails. Apply the same mutation to
/// the latest saved settings so a detached worker or another session can edit other fields.
pub(crate) fn apply_update(
    app: &mut super::App,
    change: impl Fn(&mut AppSettings),
) -> Result<(), String> {
    change(&mut app.global_settings);
    if let Some(path) = app.global_settings_path.as_deref() {
        save_update(path, change)?;
    }
    Ok(())
}

pub(crate) fn save_update(
    path: &Path,
    change: impl FnOnce(&mut AppSettings),
) -> Result<(), String> {
    use crate::support::json_file;
    let _lock = json_file::lock(path)
        .map_err(|error| format!("Cannot lock app settings for saving: {error}"))?;
    let raw = json_file::read_regular(path)
        .map_err(|error| format!("Cannot read app settings: {error}"))?;
    let mut document: serde_json::Value =
        serde_json::from_slice(raw.as_deref().unwrap_or(b"{}"))
            .map_err(|error| format!("Invalid app settings: {error}"))?;
    let root =
        document.as_object_mut().ok_or_else(|| "App settings must be a JSON object".to_owned())?;
    let updates = root.entry("updates").or_insert_with(|| serde_json::json!({}));
    let mut current = AppSettings {
        updates: UpdateSettings::deserialize(&*updates)
            .map_err(|error| format!("Invalid app update settings: {error}"))?,
    };
    // Patch changed keys only, preserving unknown fields even inside an untouched result.
    let before = serde_json::to_value(&current.updates).map_err(|error| error.to_string())?;
    change(&mut current);
    let after = serde_json::to_value(&current.updates).map_err(|error| error.to_string())?;
    let updates = updates
        .as_object_mut()
        .ok_or_else(|| "App update settings must be an object".to_owned())?;
    if before == after {
        return Ok(());
    }
    if let serde_json::Value::Object(values) = after {
        for (key, value) in values {
            if before[&key] == value {
                continue;
            }
            if value.is_null() {
                updates.remove(&key);
            } else {
                updates.insert(key, value);
            }
        }
    }
    if !json_file::replace_if_unchanged(path, &document, raw.as_deref())
        .map_err(|error| format!("Cannot save app settings: {error}"))?
    {
        return Err("App settings changed while saving update metadata.".to_owned());
    }
    Ok(())
}

pub fn global_settings_path() -> Option<PathBuf> {
    settings_path_from(
        std::env::var_os("CLAUDE_RS_CONFIG_DIR").as_deref(),
        dirs::config_dir().as_deref(),
    )
}

fn settings_path_from(
    app_config_dir: Option<&std::ffi::OsStr>,
    system_config_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(directory) = app_config_dir.filter(|directory| !directory.is_empty()) {
        return std::path::absolute(directory)
            .inspect_err(
                |error| tracing::warn!(%error, "Cannot resolve app configuration directory"),
            )
            .ok()
            .map(|directory| directory.join(SETTINGS_FILE));
    }
    system_config_dir.map(|directory| directory.join(SETTINGS_DIR_NAME).join(SETTINGS_FILE))
}

pub fn update_prompt_candidate(
    settings: &AppSettings,
    current_version: &str,
    now_unix_secs: u64,
) -> Option<UpdatePrompt> {
    if settings.updates.auto_install {
        return None;
    }
    let result = settings.updates.last_result.as_ref()?;
    if !super::update::check::is_newer_version(&result.latest_version, current_version) {
        return None;
    }
    if settings.updates.skipped_version.as_deref() == Some(result.latest_version.as_str()) {
        return None;
    }
    if settings.updates.skip_until_unix_secs.is_some_and(|skip_until| skip_until > now_unix_secs) {
        return None;
    }
    let release_url = release_url_for_version(&result.latest_version)?;
    let release_url =
        if result.release_url.trim().is_empty() { release_url } else { result.release_url.clone() };
    Some(UpdatePrompt {
        current_version: current_version.to_owned(),
        latest_version: result.latest_version.clone(),
        release_url,
        last_error: settings.updates.last_install_error.clone(),
    })
}

pub fn record_update_check_result(
    settings: &mut AppSettings,
    current_version: &str,
    latest_version: &str,
    release_url: &str,
    checked_at_unix_secs: u64,
) {
    settings.updates.last_result = Some(UpdateCheckResult {
        checked_at_unix_secs,
        current_version: current_version.to_owned(),
        latest_version: latest_version.to_owned(),
        release_url: release_url.to_owned(),
        source: UPDATE_SOURCE_GITHUB_RELEASE.to_owned(),
    });
    if !super::update::check::is_newer_version(latest_version, current_version) {
        settings.updates.skip_until_unix_secs = None;
        settings.updates.skipped_version = None;
        settings.updates.last_install_error = None;
    }
}

pub fn record_skip_now(settings: &mut AppSettings, now_unix_secs: u64) {
    settings.updates.skip_until_unix_secs = Some(now_unix_secs.saturating_add(6 * 60 * 60));
}

pub fn record_skip_version(settings: &mut AppSettings, latest_version: &str) {
    settings.updates.skipped_version = Some(latest_version.to_owned());
    settings.updates.skip_until_unix_secs = None;
}

/// Save an install outcome against the file contents, not a session's snapshot:
/// the detached update worker has no session.
pub(crate) fn record_install_outcome(path: &Path, failure: Option<String>) -> Result<(), String> {
    save_update(path, |settings| settings.updates.last_install_error = failure)
}

/// Automatic installs open no update window, so a failed one is reported at startup instead.
pub fn automatic_install_failure<'a>(
    settings: &'a AppSettings,
    current_version: &str,
) -> Option<&'a str> {
    if !settings.updates.auto_install {
        return None;
    }
    let result = settings.updates.last_result.as_ref()?;
    if !super::update::check::is_newer_version(&result.latest_version, current_version) {
        return None;
    }
    settings.updates.last_install_error.as_deref()
}

pub fn release_url_for_version(version: &str) -> Option<String> {
    super::update::check::is_valid_version(version)
        .then(|| format!("{GITHUB_RELEASE_BASE_URL}/v{version}"))
}

pub(crate) fn load_from_path(path: &Path) -> Result<AppSettings, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<AppSettings>(&raw)
            .map_err(|err| format!("Failed to parse app settings: {err}")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AppSettings::default()),
        Err(err) => Err(format!("Failed to read app settings: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_install_failure_requires_opt_in_a_recorded_error_and_a_pending_update() {
        let mut settings = AppSettings::default();
        record_update_check_result(&mut settings, "0.13.4", "0.14.0", "url", 10);
        settings.updates.auto_install = true;
        assert_eq!(automatic_install_failure(&settings, "0.13.4"), None, "nothing failed");

        settings.updates.last_install_error = Some("npm exited with status 1".to_owned());
        assert_eq!(
            automatic_install_failure(&settings, "0.13.4"),
            Some("npm exited with status 1")
        );
        assert_eq!(automatic_install_failure(&settings, "0.14.0"), None, "already updated");

        settings.updates.auto_install = false;
        assert_eq!(automatic_install_failure(&settings, "0.13.4"), None, "update window owns it");
    }
}

#[cfg(test)]
mod audit_tests;
