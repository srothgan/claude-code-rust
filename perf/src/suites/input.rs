// SPDX-License-Identifier: Apache-2.0

//! Input: how long a key press takes to reach the screen, idle and while a reply streams.

use super::{Ctx, QUIET, READY_TIMEOUT, Scenario, finish, ready, submit, wait_turn};
use crate::harness::Session;
use crate::report::Sample;
use crate::scenarios::{Reply, Script, prose};
use crate::stats::percentile;
use anyhow::Result;
use std::time::{Duration, Instant};

const KEYS: usize = 40;

pub fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            suite: "input",
            name: "typing-idle",
            about: "40 key presses into an idle composer",
            run: typing_idle,
        },
        Scenario {
            suite: "input",
            name: "typing-streaming",
            about: "40 key presses while 60 KB of prose streams",
            run: typing_streaming,
        },
        Scenario {
            suite: "input",
            name: "paste",
            about: "a 20 KB bracketed paste into the composer",
            run: paste,
        },
    ]
}

/// Types `KEYS` letters 80 ms apart, slower than the paste detector's threshold and returns key-to-frame latencies in microseconds.
fn type_keys(session: &mut Session) -> Result<Vec<f64>> {
    let before = session.trace().inputs.len();
    for index in 0..KEYS {
        session.send(&[b'a' + (index % 26) as u8])?;
        std::thread::sleep(Duration::from_millis(80));
    }
    session
        .wait_for("the typed keys", READY_TIMEOUT, |trace| trace.inputs.len() >= before + KEYS)?;
    session.settle(QUIET, READY_TIMEOUT)?;
    let trace = session.trace();
    Ok(trace.inputs[before..before + KEYS]
        .iter()
        .filter_map(|&key| trace.frames_after(key).next().map(|frame| (frame.t_us - key) as f64))
        .collect())
}

fn latency_samples(latencies: &[f64]) -> Vec<Sample> {
    vec![
        Sample::internal("key_to_frame_p50", "us", percentile(latencies, 0.5)),
        Sample::internal("key_to_frame_p95", "us", percentile(latencies, 0.95)),
    ]
}

fn typing_idle(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("empty", Script::new)?;
    let mut session = ctx.start(Some(&script))?;
    ready(&mut session)?;
    let cpu_from = session.cpu_ms();
    let latencies = type_keys(&mut session)?;
    let mut samples = latency_samples(&latencies);
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}

fn typing_streaming(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("prose-60k", || Script {
        replies: vec![Reply::text(prose(60_000, 7))],
        ..Script::new()
    })?;
    let mut session = ctx.start(Some(&script))?;
    ready(&mut session)?;
    let cpu_from = session.cpu_ms();
    submit(&mut session, "go")?;
    std::thread::sleep(Duration::from_millis(300));
    let latencies = type_keys(&mut session)?;
    wait_turn(&mut session, 1)?;
    let mut samples = latency_samples(&latencies);
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}

fn paste(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("empty", Script::new)?;
    let mut session = ctx.start(Some(&script))?;
    ready(&mut session)?;
    let cpu_from = session.cpu_ms();
    let text = prose(20_000, 8);
    let started = Instant::now();
    let mut payload = b"\x1b[200~".to_vec();
    payload.extend_from_slice(text.as_bytes());
    payload.extend_from_slice(b"\x1b[201~");
    session.send(&payload)?;
    session.settle(QUIET, READY_TIMEOUT)?;
    let settled = started.elapsed().saturating_sub(QUIET);
    let mut samples = vec![Sample::external("settle", "ms", settled.as_secs_f64() * 1000.0)];
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}
