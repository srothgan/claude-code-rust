// SPDX-License-Identifier: Apache-2.0

use super::lifecycle::TerminalLifecycleState;
use crate::app::App;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenView {
    Config,
    Trusted,
    SessionPicker,
    Update,
    Copy,
    Diff,
    Agents,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceMode {
    Chat,
    Fullscreen(FullscreenView),
}

impl SurfaceMode {
    #[must_use]
    pub fn fullscreen_view(self) -> Option<FullscreenView> {
        let Self::Fullscreen(view) = self else {
            return None;
        };
        Some(view)
    }
}

pub fn set_surface_mode(app: &mut App, next: SurfaceMode) {
    if app.surface_mode == next {
        return;
    }

    let previous_surface = app.surface_mode;
    super::flush_held_input(app);
    // Accepted paste belongs to the draft even when the detector held no input.
    super::finalize_pending_paste_event(app);
    clear_transient_view_state(app);
    app.chat_render.presentation = None;
    app.surface_mode = next;
    app.surface_dirty.mark_view_transition(previous_surface, next);
    if let TerminalLifecycleState::Running(_) = app.terminal_lifecycle {
        app.terminal_lifecycle = TerminalLifecycleState::Running(next);
    }
    if next == SurfaceMode::Chat {
        app.rebuild_chat_focus_from_state();
    }
    app.request_active_surface_repaint();
}

pub fn set_fullscreen_view(app: &mut App, next: FullscreenView) {
    set_surface_mode(app, SurfaceMode::Fullscreen(next));
}

pub fn set_chat_surface(app: &mut App) {
    set_surface_mode(app, SurfaceMode::Chat);
}

pub(crate) fn dismiss_fullscreen_on_interrupt(app: &mut App) {
    let SurfaceMode::Fullscreen(view) = app.surface_mode else {
        return;
    };

    match view {
        FullscreenView::Copy => {
            app.copy_picker = None;
        }
        FullscreenView::Agents => {
            app.agents.transcript = None;
        }
        FullscreenView::Diff | FullscreenView::Config | FullscreenView::Trusted => {}
        FullscreenView::SessionPicker => {
            app.startup.resolve_session_picker();
        }
        FullscreenView::Update => {
            app.update_prompt = None;
            app.startup.resolve_session_picker();
        }
    }
    set_chat_surface(app);
}

fn clear_transient_view_state(app: &mut App) {
    if app.surface_mode == SurfaceMode::Fullscreen(FullscreenView::Diff) {
        app.diff_view = None;
    }
    if app.surface_mode == SurfaceMode::Fullscreen(FullscreenView::SessionPicker) {
        app.sdk_inventory.clear_rewind_targets();
        app.session_picker.reset_turn_navigation();
    }
    app.paste.clear_all_sessions();
    app.pending_submit = None;
    app.mention = None;
    app.slash.clear();
    app.subagent = None;
    if app.surface_mode == SurfaceMode::Fullscreen(FullscreenView::Config) {
        app.config.clear_overlay();
    }
    app.release_focus_target(crate::app::FocusTarget::Mention);
}

#[cfg(test)]
mod tests;
