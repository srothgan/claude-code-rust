// SPDX-License-Identifier: Apache-2.0

//! Resize: PTY size changes against a transcript, measured from the app adopting the new size
//! to the last frame it drew for it.

use super::{
    Ctx, QUIET, READY_TIMEOUT, Scenario, TURN_TIMEOUT, finish, frame_samples, ms, ready, submit,
    wait_turn,
};
use crate::harness::Session;
use crate::report::Sample;
use crate::scenarios::{Reply, Script, code_block, history};
use anyhow::{Context, Result};
use std::time::Duration;

pub fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            suite: "resize",
            name: "single",
            about: "150-turn transcript, shrunk to 3/4 (120x40 to 90x30)",
            run: single,
        },
        Scenario {
            suite: "resize",
            name: "storm",
            about: "50 resizes in 1 s between the start size and 5/6 x 7/8 of it",
            run: storm,
        },
        Scenario {
            suite: "resize",
            name: "zoom-cycle",
            about: "half, 5/3 x 3/2, then the start size (120x40: 60x20, 200x60, 120x40), settling after each",
            run: zoom_cycle,
        },
        Scenario {
            suite: "resize",
            name: "mid-stream",
            about: "10 resizes while a 30 KB code block streams",
            run: mid_stream,
        },
    ]
}

fn transcript(ctx: &Ctx<'_>) -> Result<Session> {
    let script = ctx.script("history-150", || Script { history: history(150), ..Script::new() })?;
    let mut session = ctx.start(Some(&script))?;
    ready(&mut session)?;
    Ok(session)
}

/// Resizes, waits for the app to adopt the size and settle. Returns (resize time, last frame time).
fn resize_and_settle(session: &mut Session, cols: u16, rows: u16) -> Result<(u64, u64)> {
    let before = session.trace().resizes.len();
    session.resize(cols, rows)?;
    session.wait_for("the resize", READY_TIMEOUT, |trace| trace.resizes.len() > before)?;
    session.settle(QUIET, READY_TIMEOUT)?;
    let trace = session.trace();
    let resized = trace.resizes[before];
    let last = trace.frames.last().map_or(resized, |frame| frame.t_us).max(resized);
    Ok((resized, last))
}

fn single(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let mut session = transcript(ctx)?;
    let cpu_from = session.cpu_ms();
    let (cols, rows) = ctx.scaled((3, 4), (3, 4));
    let (resized, last) = resize_and_settle(&mut session, cols, rows)?;
    let frames: Vec<_> = session.trace().frames_after(resized).copied().collect();
    let mut samples = frame_samples(&frames);
    samples.push(Sample::internal("settle", "ms", ms(last - resized)));
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}

fn storm(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let mut session = transcript(ctx)?;
    let cpu_from = session.cpu_ms();
    let start = session.trace().frames.last().map_or(0, |frame| frame.t_us);
    let small = ctx.scaled((5, 6), (7, 8));
    for step in 0..50 {
        let (cols, rows) = if step % 2 == 0 { small } else { ctx.size };
        session.resize(cols, rows)?;
        std::thread::sleep(Duration::from_millis(20));
    }
    session.settle(QUIET, READY_TIMEOUT)?;
    let trace = session.trace();
    let last_resize = trace.resizes.last().copied().context("no resize seen")?;
    let frames: Vec<_> = trace.frames_after(start).copied().collect();
    let last = frames.last().map_or(last_resize, |frame| frame.t_us).max(last_resize);
    let mut samples = frame_samples(&frames);
    samples.push(Sample::internal("resizes_seen", "", trace.resizes.len() as f64));
    samples.push(Sample::internal("settle", "ms", ms(last - last_resize)));
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}

fn zoom_cycle(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let mut session = transcript(ctx)?;
    let cpu_from = session.cpu_ms();
    let start = session.trace().frames.last().map_or(0, |frame| frame.t_us);
    let mut total = 0;
    for (cols, rows) in [ctx.scaled((1, 2), (1, 2)), ctx.scaled((5, 3), (3, 2)), ctx.size] {
        let (resized, last) = resize_and_settle(&mut session, cols, rows)?;
        total += last - resized;
    }
    let frames: Vec<_> = session.trace().frames_after(start).copied().collect();
    let mut samples = frame_samples(&frames);
    samples.push(Sample::internal("settle_total", "ms", ms(total)));
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}

fn mid_stream(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("code-block-30k", || Script {
        replies: vec![Reply::text(code_block(30_000, 6))],
        ..Script::new()
    })?;
    let mut session = ctx.start(Some(&script))?;
    ready(&mut session)?;
    let cpu_from = session.cpu_ms();
    let trigger = submit(&mut session, "go")?;
    let small = ctx.scaled((3, 4), (3, 4));
    for step in 0..10 {
        std::thread::sleep(Duration::from_millis(150));
        let (cols, rows) = if step % 2 == 0 { small } else { ctx.size };
        session.resize(cols, rows)?;
    }
    wait_turn(&mut session, 1)?;
    session.settle(QUIET, TURN_TIMEOUT)?;
    let trace = session.trace();
    let frames: Vec<_> = trace.frames_after(trigger).copied().collect();
    let last = frames.last().map_or(trigger, |frame| frame.t_us);
    let mut samples = frame_samples(&frames);
    samples.push(Sample::internal("stream", "ms", ms(last - trigger)));
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}
