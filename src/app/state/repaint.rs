// SPDX-License-Identifier: Apache-2.0

use super::prelude::*;

impl App {
    pub(crate) fn request_chat_repaint(&mut self) {
        self.surface_dirty.chat.request_repaint();
    }

    pub(crate) fn request_chat_mutable_rebuild(&mut self) {
        self.surface_dirty.chat.request_mutable_rebuild();
    }

    pub(crate) fn request_chat_visible_rebuild(&mut self) {
        self.surface_dirty.chat.request_visible_screen_rebuild();
    }

    pub(crate) fn request_chat_fullscreen_return_rebuild(&mut self) {
        self.surface_dirty.chat.request_fullscreen_return_rebuild();
    }

    pub(crate) fn request_chat_history_replay_rebuild(&mut self) {
        self.surface_dirty.chat.request_history_replay_rebuild();
    }

    pub(crate) fn request_chat_purge_replay_rebuild(&mut self, options: ChatPurgeReplayOptions) {
        self.surface_dirty.chat.request_purge_replay_rebuild(options);
    }

    pub(crate) fn request_fullscreen_repaint(&mut self) {
        self.surface_dirty.fullscreen.redraw = true;
    }

    pub(crate) fn request_active_surface_repaint(&mut self) {
        match self.terminal_lifecycle {
            TerminalLifecycleState::Running(SurfaceMode::Fullscreen(_)) => {
                self.request_fullscreen_repaint();
            }
            TerminalLifecycleState::Running(SurfaceMode::Chat)
            | TerminalLifecycleState::Bootstrapping => {
                self.request_chat_repaint();
            }
            TerminalLifecycleState::ReleasedToChild(_)
            | TerminalLifecycleState::Restoring
            | TerminalLifecycleState::Exited => {}
        }
    }
}
