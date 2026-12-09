// SPDX-License-Identifier: Apache-2.0

//! Integration with the host: clipboard, desktop notifications, terminal tab title, git, working directory and the Claude CLI.

pub(crate) mod claude_cli;
pub(crate) mod clipboard;
pub(crate) mod clipboard_image;
pub(super) mod cwd;
pub(super) mod git_context;
pub(super) mod notify;
pub(super) mod tab_title;
