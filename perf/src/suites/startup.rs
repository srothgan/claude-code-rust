// SPDX-License-Identifier: Apache-2.0

//! Startup: from process creation to a connected, drawn, idle session.

use super::{Ctx, Scenario, finish, ms, ready};
use crate::report::Sample;
use crate::scenarios::{Script, history};
use anyhow::{Context, Result};
use std::time::Instant;

pub fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            suite: "startup",
            name: "version",
            about: "`claude-rs --version`: process creation and binary loading",
            run: version,
        },
        Scenario {
            suite: "startup",
            name: "cold-ui",
            about: "empty profile, bridge connects at once",
            run: cold_ui,
        },
        Scenario {
            suite: "startup",
            name: "slow-bridge",
            about: "bridge waits 500 ms before connecting; the first frame must not",
            run: slow_bridge,
        },
        Scenario {
            suite: "startup",
            name: "history-50",
            about: "connect into a session with 50 completed turns",
            run: history_50,
        },
        Scenario {
            suite: "startup",
            name: "history-500",
            about: "connect into a session with 500 completed turns",
            run: history_500,
        },
    ]
}

fn version(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let started = Instant::now();
    let status = std::process::Command::new(ctx.install.exe())
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .status()
        .context("run --version")?;
    let wall = started.elapsed();
    anyhow::ensure!(status.success(), "--version failed: {status}");
    Ok(vec![
        Sample::external("wall", "ms", wall.as_secs_f64() * 1000.0),
        Sample::count("binary_size", "KiB", ctx.install.binary_bytes as f64 / 1024.0),
    ])
}

/// Startup phases of a session from `script`, relative to `main_entry`.
fn startup(ctx: &Ctx<'_>, script: Option<&std::path::Path>) -> Result<Vec<Sample>> {
    let mut session = ctx.start(script)?;
    let ready_at = ready(&mut session)?;
    let mut samples = Vec::new();
    let first_output = session.first_output().map(|at| at.duration_since(session.spawned_at));
    let spawned_unix = session.spawned_unix_us;
    let trace = session.trace();
    if let Some(start) = trace.unix_start_us {
        samples.push(Sample::external(
            "process_start",
            "ms",
            ms(start.saturating_sub(spawned_unix)),
        ));
    }
    for (mark, metric) in [
        ("terminal_ready", "terminal_ready"),
        ("first_frame", "first_frame"),
        ("bridge_spawned", "bridge_spawned"),
        ("connected", "connected"),
    ] {
        if let Some(at) = trace.mark(mark) {
            samples.push(Sample::internal(metric, "ms", ms(at)));
        }
    }
    if let Some(connected) = trace.mark("connected")
        && let Some(frame) = trace.frames_after(connected).next()
    {
        samples.push(Sample::internal("connected_frame", "ms", ms(frame.t_us)));
        samples.push(Sample::count("connected_frame_writes", "", frame.writes as f64));
    }
    samples.push(Sample::internal("settled", "ms", ms(ready_at)));
    if let Some(first_output) = first_output {
        samples.push(Sample::external("first_output", "ms", first_output.as_secs_f64() * 1000.0));
    }
    let frames: u64 = trace.frames.len() as u64;
    let bytes: u64 = trace.frames.iter().map(|frame| frame.bytes).sum();
    // The startup animation makes these depend on timing.
    samples.push(Sample::internal("frames", "", frames as f64));
    samples.push(Sample::internal("stdout", "KiB", bytes as f64 / 1024.0));
    finish(session, 0.0, &mut samples)?;
    Ok(samples)
}

fn cold_ui(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("empty", Script::new)?;
    startup(ctx, Some(&script))
}

fn slow_bridge(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("slow-bridge", || Script { connect_delay_ms: 500, ..Script::new() })?;
    startup(ctx, Some(&script))
}

fn history_50(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("history-50", || Script { history: history(50), ..Script::new() })?;
    startup(ctx, Some(&script))
}

fn history_500(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("history-500", || Script { history: history(500), ..Script::new() })?;
    startup(ctx, Some(&script))
}
