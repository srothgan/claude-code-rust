// SPDX-License-Identifier: Apache-2.0

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChatRenderState {
    pub(crate) presentation: Option<Box<crate::app::inline_interactions::Presentation>>,
    pub(crate) viewport: crate::app::terminal_runtime::viewport::ChatViewport,
    pub terminal_width: u16,
    pub terminal_height: u16,
    pub line_wrap_disabled: bool,
    pub purge_replay_after_turn: PostTurnPurgeReplay,
    pub resize_purge_replay_on_chat_return: bool,
    /// Live rows shown by the last completed draw; one scroll step moves this far.
    pub live_rows_visible: u16,
    /// Committed rows a purge replay writes back to terminal scrollback.
    pub scrollback_rows: ScrollbackRows,
}

/// Why the finished turn has to rebuild scrollback.
///
/// One replay repairs every reason a turn collected, so they are taken together and resolved to
/// the single reason the rebuild is attributed to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PostTurnPurgeReplay {
    resize: bool,
    reference_links: bool,
}

impl PostTurnPurgeReplay {
    fn reason(self) -> Option<crate::app::ChatPurgeReplayReason> {
        if self.resize {
            Some(crate::app::ChatPurgeReplayReason::PostTurnResize)
        } else if self.reference_links {
            Some(crate::app::ChatPurgeReplayReason::PostTurnReferenceLinks)
        } else {
            None
        }
    }
}

/// Rows of committed history a purge replay rebuilds in terminal scrollback. Replays on connect,
/// resume, session switch and resize write only the newest rows up to this limit, so their cost
/// does not grow with the transcript. Reading mode and export still show the whole conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollbackRows(u32);

impl ScrollbackRows {
    pub const DEFAULT: Self = Self(1_000);
    pub const MIN: u32 = 100;
    pub const MAX: u32 = 100_000;

    /// Accepts a limit within `MIN..=MAX`.
    pub const fn new(rows: u32) -> Option<Self> {
        if rows >= Self::MIN && rows <= Self::MAX { Some(Self(rows)) } else { None }
    }

    pub const fn rows(self) -> usize {
        self.0 as usize
    }
}

impl Default for ScrollbackRows {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl std::fmt::Display for ScrollbackRows {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::str::FromStr for ScrollbackRows {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let rows = value.trim().parse::<u32>().map_err(|err| format!("{err}"))?;
        Self::new(rows)
            .ok_or_else(|| format!("{rows} must be between {} and {}", Self::MIN, Self::MAX))
    }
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
            scrollback_rows: self.scrollback_rows,
            ..Self::default()
        };
    }

    pub const fn terminal_size(&self) -> TerminalSize {
        TerminalSize::new(self.terminal_width, self.terminal_height)
    }

    pub fn observe_terminal_size(&mut self, width: u16, height: u16) -> TerminalSizeChange {
        let previous = self.terminal_size();
        let current = TerminalSize::new(width, height);
        if previous != current {
            self.presentation = None;
        }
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
        self.purge_replay_after_turn.resize = true;
    }

    pub fn mark_reference_purge_replay_after_turn(&mut self) {
        self.purge_replay_after_turn.reference_links = true;
    }

    /// Clears every reason the finished turn collected and names the one replay they share.
    pub fn take_purge_replay_reason_after_turn(
        &mut self,
    ) -> Option<crate::app::ChatPurgeReplayReason> {
        std::mem::take(&mut self.purge_replay_after_turn).reason()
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
