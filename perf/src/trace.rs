// SPDX-License-Identifier: Apache-2.0

//! Reads the NDJSON records the app writes when `CLAUDE_RS_PERF_TRACE` is set
//! (`src/perf_trace.rs` in the app; change both together). Times are microseconds since the
//! app's `main_entry`.

use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    /// End of the frame.
    pub t_us: u64,
    pub dur_us: u64,
    pub bytes: u64,
    pub writes: u64,
}

#[derive(Default, Debug)]
pub struct Trace {
    /// Wall clock of `main_entry`, to line app times up with the harness and the bridge.
    pub unix_start_us: Option<u64>,
    pub marks: Vec<(String, u64)>,
    pub frames: Vec<Frame>,
    pub resizes: Vec<u64>,
    pub inputs: Vec<u64>,
}

impl Trace {
    pub fn mark(&self, name: &str) -> Option<u64> {
        self.marks.iter().find(|(mark, _)| mark == name).map(|(_, t)| *t)
    }

    /// Frames that ended after `from_us`.
    pub fn frames_after(&self, from_us: u64) -> impl Iterator<Item = &Frame> {
        self.frames.iter().filter(move |frame| frame.t_us > from_us)
    }

    /// App time of a wall clock instant, when `main_entry` was recorded.
    pub fn app_time_of_unix(&self, unix_us: u64) -> Option<u64> {
        self.unix_start_us.map(|start| unix_us.saturating_sub(start))
    }

    fn push_line(&mut self, line: &str) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        let field = |name: &str| value.get(name).and_then(serde_json::Value::as_u64).unwrap_or(0);
        let t_us = field("t_us");
        match value.get("kind").and_then(serde_json::Value::as_str) {
            Some("mark") => {
                let name = value.get("name").and_then(serde_json::Value::as_str).unwrap_or("");
                if name == "main_entry" {
                    self.unix_start_us = value.get("unix_us").and_then(serde_json::Value::as_u64);
                }
                self.marks.push((name.to_owned(), t_us));
            }
            Some("frame") => self.frames.push(Frame {
                t_us,
                dur_us: field("dur_us"),
                bytes: field("bytes"),
                writes: field("writes"),
            }),
            Some("resize") => self.resizes.push(t_us),
            Some("input") => self.inputs.push(t_us),
            _ => {}
        }
    }
}

/// Follows a growing trace file, parsing only complete lines.
pub struct TraceReader {
    file: Option<File>,
    pending: Vec<u8>,
    pub trace: Trace,
}

impl TraceReader {
    pub fn new() -> Self {
        Self { file: None, pending: Vec::new(), trace: Trace::default() }
    }

    pub fn poll(&mut self, path: &Path) {
        if self.file.is_none() {
            self.file = File::open(path).ok();
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if file.read_to_end(&mut self.pending).is_err() {
            return;
        }
        while let Some(end) = self.pending.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            self.trace.push_line(line.trim_end());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_record_kind() {
        let mut trace = Trace::default();
        trace.push_line(r#"{"t_us":0,"kind":"mark","name":"main_entry","unix_us":5}"#);
        trace.push_line(r#"{"t_us":10,"kind":"frame","dur_us":3,"bytes":100,"writes":1}"#);
        trace.push_line(r#"{"t_us":20,"kind":"resize","cols":90,"rows":30}"#);
        trace.push_line(r#"{"t_us":30,"kind":"input"}"#);
        trace.push_line("not json");
        assert_eq!(trace.unix_start_us, Some(5));
        assert_eq!(trace.mark("main_entry"), Some(0));
        assert_eq!(trace.frames.len(), 1);
        assert_eq!(trace.frames[0].bytes, 100);
        assert_eq!(trace.resizes, vec![20]);
        assert_eq!(trace.inputs, vec![30]);
    }
}
