// SPDX-License-Identifier: Apache-2.0

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChatRenderState {
    pub(crate) viewport: crate::app::terminal_runtime::viewport::ChatViewport,
    pub terminal_width: u16,
    pub terminal_height: u16,
    pub line_wrap_disabled: bool,
    pub resize_purge_replay_after_turn: bool,
    pub resize_purge_replay_on_chat_return: bool,
    /// Live rows shown by the last completed draw; one scroll step moves this far.
    pub live_rows_visible: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub width: u16,
    pub height: u16,
}

impl TerminalSize {
    pub const fn new(width: u16, height: u16) -> Self {
        Self { width, height }
    }

    const fn is_known(self) -> bool {
        self.width > 0 && self.height > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalSizeChange {
    Initial { current: TerminalSize },
    Unchanged { current: TerminalSize },
    Changed { previous: TerminalSize, current: TerminalSize },
}

impl TerminalSizeChange {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Initial { .. } => "initial",
            Self::Unchanged { .. } => "unchanged",
            Self::Changed { .. } => "changed",
        }
    }

    pub const fn previous(self) -> Option<TerminalSize> {
        match self {
            Self::Changed { previous, .. } => Some(previous),
            Self::Initial { .. } | Self::Unchanged { .. } => None,
        }
    }

    pub const fn current(self) -> TerminalSize {
        match self {
            Self::Initial { current }
            | Self::Unchanged { current }
            | Self::Changed { current, .. } => current,
        }
    }
}

impl ChatRenderState {
    /// Clears render state that belongs to the session. The terminal size and line-wrap mode
    /// describe the terminal, so a new session keeps them.
    pub fn reset_for_new_session(&mut self) {
        *self = Self {
            terminal_width: self.terminal_width,
            terminal_height: self.terminal_height,
            line_wrap_disabled: self.line_wrap_disabled,
            ..Self::default()
        };
    }

    pub const fn terminal_size(&self) -> TerminalSize {
        TerminalSize::new(self.terminal_width, self.terminal_height)
    }

    pub fn observe_terminal_size(&mut self, width: u16, height: u16) -> TerminalSizeChange {
        let previous = self.terminal_size();
        let current = TerminalSize::new(width, height);
        self.terminal_width = width;
        self.terminal_height = height;

        if !previous.is_known() {
            TerminalSizeChange::Initial { current }
        } else if previous == current {
            TerminalSizeChange::Unchanged { current }
        } else {
            TerminalSizeChange::Changed { previous, current }
        }
    }

    pub fn mark_resize_purge_replay_during_turn(&mut self) {
        self.resize_purge_replay_after_turn = true;
    }

    pub fn take_resize_purge_replay_after_turn(&mut self) -> bool {
        let replay_needed = self.resize_purge_replay_after_turn;
        self.resize_purge_replay_after_turn = false;
        replay_needed
    }

    pub fn mark_resize_purge_replay_on_chat_return(&mut self) {
        self.resize_purge_replay_on_chat_return = true;
    }

    pub fn take_resize_purge_replay_on_chat_return(&mut self) -> bool {
        let replay_needed = self.resize_purge_replay_on_chat_return;
        self.resize_purge_replay_on_chat_return = false;
        replay_needed
    }
}
