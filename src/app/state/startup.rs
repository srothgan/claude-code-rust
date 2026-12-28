// SPDX-License-Identifier: Apache-2.0

use crate::StartupLaunch;
use std::path::PathBuf;
use std::time::Instant;

/// Bootstrap state resolved from CLI flags and consumed while the app
/// transitions from launch to a connected session.
///
/// CLI launch intent is immutable after construction. Runtime sequencing moves
/// through [`StartupPhase`], so callers cannot represent conflicting states
/// such as "connection started but not requested".
#[derive(Debug, Default)]
pub struct StartupState {
    /// Explicit bridge script path from `--bridge-script`.
    bridge_script: Option<PathBuf>,
    launch: StartupLaunch,
    phase: StartupPhase,
    session_options: Option<crate::SessionOptions>,
    /// Unlike `session_options`, kept for every session the process starts. Boxed as in
    /// the launch settings it is copied into, which keeps `App` small as well.
    session_config: Box<crate::agent::wire::SessionConfig>,
    initial_prompt: Option<String>,
    /// When the first session of the process connected. Later sessions
    /// (`/new`, resume) never move it.
    first_connected_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartupPhase {
    /// Waiting for trust resolution before a bridge connection may be started.
    #[default]
    AwaitingConnection,
    /// Trust is resolved and the bridge connection may be spawned.
    ConnectionRequested,
    /// The bridge task has been spawned. If startup requested the picker, the
    /// picker sub-phase tracks list loading and resolution.
    ConnectionStarted(StartupConnectionPhase),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupConnectionPhase {
    Running,
    PickerPending { listing_finished: bool },
    PickerResolved,
}

impl StartupState {
    #[must_use]
    pub fn new(bridge_script: Option<PathBuf>, launch: StartupLaunch) -> Self {
        Self { bridge_script, launch, ..Self::default() }
    }

    #[must_use]
    pub fn from_cli(cli: &crate::Cli) -> Self {
        Self {
            session_options: Some(cli.session_options.clone()),
            initial_prompt: cli.initial_prompt().map(str::to_owned),
            ..Self::new(cli.bridge_script.clone(), cli.startup_launch())
        }
    }

    /// Records a connection; only the first one of the process is kept.
    pub fn mark_connected(&mut self, now: Instant) {
        self.first_connected_at.get_or_insert(now);
    }

    #[must_use]
    pub fn first_connected_at(&self) -> Option<Instant> {
        self.first_connected_at
    }

    /// Keeps the resolved session configuration flags for every session of the process.
    #[must_use]
    pub fn with_session_config(self, session_config: crate::agent::wire::SessionConfig) -> Self {
        Self { session_config: Box::new(session_config), ..self }
    }

    pub fn session_options(&self) -> Option<&crate::SessionOptions> {
        self.session_options.as_ref()
    }

    pub fn session_config(&self) -> &crate::agent::wire::SessionConfig {
        &self.session_config
    }

    /// Keep a directory added while running, as `--add-dir` would have.
    pub(crate) fn add_directory(&mut self, path: String) {
        let directories = &mut self.session_config.additional_directories;
        if !directories.contains(&path) {
            directories.push(path);
        }
    }

    /// Release launch overrides once the initially selected session is ready.
    pub fn complete_launch(&mut self) {
        self.session_options = None;
    }

    #[must_use]
    pub fn launch_completed(&self) -> bool {
        self.session_options.is_none()
    }

    pub fn take_initial_prompt(&mut self) -> Option<String> {
        if !self.launch_completed() {
            return None;
        }
        self.initial_prompt.take()
    }

    pub fn launch(&self) -> &StartupLaunch {
        &self.launch
    }

    #[must_use]
    pub fn bridge_script(&self) -> Option<&PathBuf> {
        self.bridge_script.as_ref()
    }

    #[must_use]
    pub fn session_picker_requested(&self) -> bool {
        matches!(self.launch, StartupLaunch::SessionPicker)
    }

    pub fn request_connection(&mut self) {
        if matches!(self.phase, StartupPhase::AwaitingConnection) {
            self.phase = StartupPhase::ConnectionRequested;
        }
    }

    /// Mark the bridge connection as spawned.
    ///
    /// Returns `true` only for the valid transition from requested to started.
    pub fn mark_connection_started(&mut self) -> bool {
        if !matches!(self.phase, StartupPhase::ConnectionRequested) {
            return false;
        }

        self.phase = StartupPhase::ConnectionStarted(if self.session_picker_requested() {
            StartupConnectionPhase::PickerPending { listing_finished: false }
        } else {
            StartupConnectionPhase::Running
        });
        true
    }

    pub fn finish_session_listing(&mut self) {
        if let StartupPhase::ConnectionStarted(StartupConnectionPhase::PickerPending {
            listing_finished,
        }) = &mut self.phase
        {
            *listing_finished = true;
        }
    }

    #[must_use]
    pub fn session_picker_resolved(&self) -> bool {
        matches!(
            self.phase,
            StartupPhase::ConnectionStarted(StartupConnectionPhase::PickerResolved)
        )
    }

    #[must_use]
    pub fn startup_picker_is_loading(&self, connection_ready: bool) -> bool {
        matches!(
            self.phase,
            StartupPhase::ConnectionStarted(StartupConnectionPhase::PickerPending {
                listing_finished: false
            })
        ) || (self.session_picker_requested()
            && !self.session_picker_resolved()
            && !connection_ready)
    }

    #[must_use]
    pub fn startup_picker_is_ready(&self) -> bool {
        matches!(
            self.phase,
            StartupPhase::ConnectionStarted(StartupConnectionPhase::PickerPending {
                listing_finished: true
            })
        )
    }

    pub fn resolve_session_picker(&mut self) {
        if matches!(
            self.phase,
            StartupPhase::ConnectionStarted(StartupConnectionPhase::PickerPending { .. })
        ) {
            self.phase = StartupPhase::ConnectionStarted(StartupConnectionPhase::PickerResolved);
        }
    }
}
