// SPDX-License-Identifier: Apache-2.0

//! Small crate-wide building blocks: errors, failure reporting, time and JSON file helpers.

pub(crate) mod epoch_time;
pub mod error;
pub mod failure;
pub(crate) mod json_file;
pub(crate) mod wall_time;
