// SPDX-License-Identifier: Apache-2.0

//! Scenarios and the helpers they share. Each scenario runs the app once and returns one
//! sample per metric; the runner repeats it.

pub mod input;
pub mod render;
pub mod resize;
pub mod startup;

use crate::harness::{Install, Launch, Session};
use crate::report::Sample;
use crate::scenarios::Script;
use crate::stats::percentile;
use crate::trace::Frame;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default PTY size; `--pty COLSxROWS` overrides it.
pub const COLS: u16 = 120;
pub const ROWS: u16 = 40;
/// Output is settled when neither a frame nor PTY output happened for this long.
pub const QUIET: Duration = Duration::from_millis(300);
pub const READY_TIMEOUT: Duration = Duration::from_secs(30);
pub const TURN_TIMEOUT: Duration = Duration::from_secs(180);

pub struct Ctx<'a> {
    pub install: &'a Install,
    pub bridge_script: &'a Path,
    pub script_dir: &'a Path,
    /// PTY size every scenario starts at.
    pub size: (u16, u16),
}

impl Ctx<'_> {
    /// Writes a bridge scenario once per tool run and returns its path.
    pub fn script(&self, name: &str, build: impl FnOnce() -> Script) -> Result<PathBuf> {
        let path = self.script_dir.join(format!("{name}.json"));
        if !path.exists() {
            std::fs::write(&path, serde_json::to_vec(&build().to_json())?)?;
        }
        Ok(path)
    }

    pub fn start(&self, script: Option<&Path>) -> Result<Session> {
        self.start_sized(script, self.size.0, self.size.1)
    }

    /// The start size scaled per axis by `cols_ratio` and `rows_ratio` (numerator, denominator),
    /// so resize targets keep their proportions at any `--pty` size.
    pub fn scaled(&self, cols_ratio: (u16, u16), rows_ratio: (u16, u16)) -> (u16, u16) {
        (scale(self.size.0, cols_ratio), scale(self.size.1, rows_ratio))
    }

    pub fn start_sized(&self, script: Option<&Path>, cols: u16, rows: u16) -> Result<Session> {
        Session::start(&Launch {
            install: self.install,
            bridge_script: self.bridge_script,
            scenario: script,
            cols,
            rows,
        })
    }
}

fn scale(value: u16, (numerator, denominator): (u16, u16)) -> u16 {
    let scaled = u32::from(value) * u32::from(numerator) / u32::from(denominator);
    u16::try_from(scaled).unwrap_or(u16::MAX).max(10)
}

pub type RunFn = fn(&Ctx<'_>) -> Result<Vec<Sample>>;

pub struct Scenario {
    pub suite: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub run: RunFn,
}

pub fn all() -> Vec<Scenario> {
    let mut scenarios = Vec::new();
    scenarios.extend(startup::scenarios());
    scenarios.extend(render::scenarios());
    scenarios.extend(resize::scenarios());
    scenarios.extend(input::scenarios());
    scenarios
}

pub fn ms(us: u64) -> f64 {
    us as f64 / 1000.0
}

/// Waits for the session to connect and draw, and returns the app time of the last frame.
pub fn ready(session: &mut Session) -> Result<u64> {
    session.wait_mark("connected", READY_TIMEOUT)?;
    session.wait_for("a frame after connecting", READY_TIMEOUT, |trace| {
        trace
            .mark("connected")
            .is_some_and(|connected| trace.frames_after(connected).next().is_some())
    })?;
    session.settle(QUIET, READY_TIMEOUT)?;
    last_frame_time(session)
}

pub fn last_frame_time(session: &mut Session) -> Result<u64> {
    session.trace().frames.last().map(|frame| frame.t_us).context("no frame drawn")
}

/// Pause between typing a prompt and pressing Enter. The app treats an Enter right after fast
/// input as part of a paste (`src/app/input/paste_burst.rs`, up to 250 ms on Windows), as a person
/// pausing before submitting would not trigger.
const SUBMIT_PAUSE: Duration = Duration::from_millis(400);

/// Types a prompt and presses Enter. Returns the app time of the Enter key.
pub fn submit(session: &mut Session, text: &str) -> Result<u64> {
    let before = session.trace().inputs.len();
    session.send(text.as_bytes())?;
    let typed = before + text.chars().count();
    session.wait_for("the prompt text", READY_TIMEOUT, |trace| trace.inputs.len() >= typed)?;
    std::thread::sleep(SUBMIT_PAUSE);
    session.send(b"\r")?;
    let keys = typed + 1;
    session.wait_for("the prompt keys", READY_TIMEOUT, |trace| trace.inputs.len() >= keys)?;
    session.trace().inputs.get(keys - 1).copied().context("enter key missing")
}

/// Waits for the `nth` completed turn of the session (1-based).
pub fn wait_turn(session: &mut Session, nth: usize) -> Result<()> {
    session.wait_for("turn_complete", TURN_TIMEOUT, |trace| {
        trace.marks.iter().filter(|(mark, _)| mark == "turn_complete").count() >= nth
    })
}

/// Frame cost statistics over `frames`.
pub fn frame_samples(frames: &[Frame]) -> Vec<Sample> {
    let durations: Vec<f64> = frames.iter().map(|frame| frame.dur_us as f64).collect();
    let bytes: u64 = frames.iter().map(|frame| frame.bytes).sum();
    let writes: u64 = frames.iter().map(|frame| frame.writes).sum();
    vec![
        Sample::internal("frame_p50", "us", percentile(&durations, 0.5)),
        Sample::internal("frame_p95", "us", percentile(&durations, 0.95)),
        Sample::internal("frame_max", "us", durations.iter().copied().fold(0.0, f64::max)),
        // Frame and byte counts depend on timing (frames coalesce), so they are not exact counts.
        Sample::internal("frames", "", frames.len() as f64),
        Sample::internal("stdout", "KiB", bytes as f64 / 1024.0),
        Sample::internal("stdout_writes", "", writes as f64),
    ]
}

/// App time at which the bridge logged `name`, from the shared wall clock.
pub fn bridge_event_time(session: &mut Session, name: &str) -> Option<u64> {
    let unix = session.bridge_log().into_iter().rev().find(|(entry, _)| entry == name)?.1;
    session.trace().app_time_of_unix(unix)
}

/// CPU time, peak memory and shutdown time, which every interactive scenario reports.
pub fn finish(mut session: Session, cpu_from: f64, samples: &mut Vec<Sample>) -> Result<()> {
    // Measured by the harness from outside the process.
    samples.push(Sample::external("cpu", "ms", session.cpu_ms() - cpu_from));
    samples.push(Sample::external("peak_rss", "MiB", session.peak_rss_mb()));
    let shutdown = session.quit()?;
    samples.push(Sample::external("shutdown", "ms", shutdown.as_secs_f64() * 1000.0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::scale;

    #[test]
    fn default_size_keeps_the_original_resize_targets() {
        assert_eq!((scale(120, (3, 4)), scale(40, (3, 4))), (90, 30));
        assert_eq!((scale(120, (5, 6)), scale(40, (7, 8))), (100, 35));
        assert_eq!((scale(120, (1, 2)), scale(40, (1, 2))), (60, 20));
        assert_eq!((scale(120, (5, 3)), scale(40, (3, 2))), (200, 60));
        assert_eq!(scale(12, (1, 2)), 10);
    }
}
