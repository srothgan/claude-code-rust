// SPDX-License-Identifier: Apache-2.0

//! Per-session runtime behaviour: runtime timers and reloads, activity and spinner state, background tasks, subagent selection and side questions.

pub(crate) mod activity;
pub(super) mod btw;
pub(super) mod runtime;
pub(crate) mod subagent;
pub(crate) mod tasks;
