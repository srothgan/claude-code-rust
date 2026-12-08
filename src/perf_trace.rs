// SPDX-License-Identifier: Apache-2.0

//! Opt-in timing records for the end-to-end benchmark in `perf/`.
//!
//! Setting `CLAUDE_RS_PERF_TRACE` to a file path makes the app append one JSON object per line:
//! startup marks, drawn frames with their stdout cost, resizes and key input. Timestamps are
//! microseconds since [`init`], which `main` calls first. When the variable is unset every entry
//! point returns after one `OnceLock` read, so the shipped binary pays nothing measurable.
//!
//! The record format is read by `perf/src/trace.rs`; change both together.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const PERF_TRACE_ENV_VAR: &str = "CLAUDE_RS_PERF_TRACE";

struct Sink {
    start: Instant,
    file: Mutex<File>,
}

static SINK: OnceLock<Option<Sink>> = OnceLock::new();
static STDOUT_BYTES: AtomicU64 = AtomicU64::new(0);
static STDOUT_WRITES: AtomicU64 = AtomicU64::new(0);
static FIRST_FRAME: AtomicBool = AtomicBool::new(false);

/// Opens the trace file named by the environment and records `main_entry`. Later calls do nothing.
pub fn init() {
    let mut opened = false;
    SINK.get_or_init(|| {
        let path = std::env::var_os(PERF_TRACE_ENV_VAR).filter(|path| !path.is_empty())?;
        let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
        opened = true;
        Some(Sink { start: Instant::now(), file: Mutex::new(file) })
    });
    if opened {
        let unix_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX));
        emit(0, &format!(r#""kind":"mark","name":"main_entry","unix_us":{unix_us}"#));
    }
}

fn sink() -> Option<&'static Sink> {
    SINK.get().and_then(Option::as_ref)
}

#[must_use]
pub fn enabled() -> bool {
    sink().is_some()
}

fn micros_since_start(sink: &Sink, at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(sink.start).as_micros()).unwrap_or(u64::MAX)
}

fn emit(t_us: u64, fields: &str) {
    let Some(sink) = sink() else {
        return;
    };
    let line = format!("{{\"t_us\":{t_us},{fields}}}\n");
    if let Ok(mut file) = sink.file.lock() {
        let _ = file.write_all(line.as_bytes());
    }
}

fn emit_now(fields: &str) {
    if let Some(sink) = sink() {
        emit(micros_since_start(sink, Instant::now()), fields);
    }
}

/// A named point in the app's life, such as `connected`. Names are static identifiers.
pub fn mark(name: &'static str) {
    if enabled() {
        emit_now(&format!(r#""kind":"mark","name":"{name}""#));
    }
}

/// Counts one write of `bytes` into the process's stdout.
pub fn count_stdout_write(bytes: usize) {
    if enabled() {
        STDOUT_BYTES.fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
        STDOUT_WRITES.fetch_add(1, Ordering::Relaxed);
    }
}

/// A terminal size the app adopted.
pub fn resize(cols: u16, rows: u16) {
    if enabled() {
        emit_now(&format!(r#""kind":"resize","cols":{cols},"rows":{rows}"#));
    }
}

/// A key press, stamped with the time the input reader received it.
pub fn key_input(received_at: Instant) {
    if let Some(sink) = sink() {
        emit(micros_since_start(sink, received_at), r#""kind":"input""#);
    }
}

/// Measures one pass of the draw step. Only passes that wrote to stdout are recorded as frames.
pub struct FrameTimer {
    started: Instant,
    bytes: u64,
    writes: u64,
}

impl FrameTimer {
    #[must_use]
    pub fn start() -> Option<Self> {
        enabled().then(|| Self {
            started: Instant::now(),
            bytes: STDOUT_BYTES.load(Ordering::Relaxed),
            writes: STDOUT_WRITES.load(Ordering::Relaxed),
        })
    }

    pub fn finish(self) {
        let Some(sink) = sink() else {
            return;
        };
        let bytes = STDOUT_BYTES.load(Ordering::Relaxed).saturating_sub(self.bytes);
        if bytes == 0 {
            return;
        }
        let writes = STDOUT_WRITES.load(Ordering::Relaxed).saturating_sub(self.writes);
        let now = Instant::now();
        let dur_us =
            u64::try_from(now.saturating_duration_since(self.started).as_micros()).unwrap_or(0);
        emit(
            micros_since_start(sink, now),
            &format!(r#""kind":"frame","dur_us":{dur_us},"bytes":{bytes},"writes":{writes}"#),
        );
        if !FIRST_FRAME.swap(true, Ordering::Relaxed) {
            emit(micros_since_start(sink, now), r#""kind":"mark","name":"first_frame""#);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_trace_records_nothing_and_counts_nothing() {
        // The test process never sets the variable, so the sink stays empty.
        assert!(!enabled());
        count_stdout_write(10);
        assert_eq!(STDOUT_BYTES.load(Ordering::Relaxed), 0);
        assert!(FrameTimer::start().is_none());
    }
}
