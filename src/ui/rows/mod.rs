// SPDX-License-Identifier: Apache-2.0

//! Row builders that turn app state into terminal rows: activity, footer, input, live, inline chat and message rows.

pub(crate) mod activity;
pub(crate) mod footer;
pub(crate) mod inline_chat;
pub(crate) mod input;
pub(crate) mod live;
pub(super) mod message;
