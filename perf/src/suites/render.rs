// SPDX-License-Identifier: Apache-2.0

//! Rendering: one streamed reply at a realistic pace, measured from the Enter key to the last frame.

use super::{
    Ctx, QUIET, Scenario, TURN_TIMEOUT, bridge_event_time, finish, frame_samples, ms, ready,
    submit, wait_turn,
};
use crate::report::Sample;
use crate::scenarios::{Reply, Script, code_block, history, prose, table, tool_storm};
use anyhow::Result;
use std::time::Duration;

const STREAM_BYTES: usize = 50_000;

pub fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            suite: "render",
            name: "prose",
            about: "50 KB of Markdown paragraphs",
            run: prose_reply,
        },
        Scenario {
            suite: "render",
            name: "code-block",
            about: "one 50 KB fenced Rust block",
            run: code_reply,
        },
        Scenario {
            suite: "render",
            name: "table",
            about: "a 400-row Markdown table",
            run: table_reply,
        },
        Scenario {
            suite: "render",
            name: "long-history",
            about: "150 completed turns, then 50 KB of prose",
            run: long_history,
        },
        Scenario {
            suite: "render",
            name: "tool-storm",
            about: "200 tool calls with output",
            run: tools,
        },
        Scenario {
            suite: "render",
            name: "burst",
            about: "200 KB of prose sent unpaced: throughput",
            run: burst,
        },
        Scenario { suite: "render", name: "idle", about: "connected and idle for 10 s", run: idle },
    ]
}

/// Streams the first reply of `script` and measures it.
pub fn stream(ctx: &Ctx<'_>, script: &std::path::Path) -> Result<Vec<Sample>> {
    let mut session = ctx.start(Some(script))?;
    ready(&mut session)?;
    let cpu_from = session.cpu_ms();
    let trigger = submit(&mut session, "go")?;
    wait_turn(&mut session, 1)?;
    session.settle(QUIET, TURN_TIMEOUT)?;
    let finished = bridge_event_time(&mut session, "reply_finished");
    let trace = session.trace();
    let frames: Vec<_> = trace.frames_after(trigger).copied().collect();
    let last = frames.last().map_or(trigger, |frame| frame.t_us);
    let mut samples = frame_samples(&frames);
    samples.push(Sample::internal("stream", "ms", ms(last.saturating_sub(trigger))));
    if let Some(finished) = finished {
        samples.push(Sample::internal("catch_up", "ms", ms(last.saturating_sub(finished))));
    }
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}

fn prose_reply(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("prose", || Script {
        replies: vec![Reply::text(prose(STREAM_BYTES, 1))],
        ..Script::new()
    })?;
    stream(ctx, &script)
}

fn code_reply(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("code-block", || Script {
        replies: vec![Reply::text(code_block(STREAM_BYTES, 2))],
        ..Script::new()
    })?;
    stream(ctx, &script)
}

fn table_reply(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("table", || Script {
        replies: vec![Reply::text(table(400, 3))],
        ..Script::new()
    })?;
    stream(ctx, &script)
}

fn long_history(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("long-history", || Script {
        history: history(150),
        replies: vec![Reply::text(prose(STREAM_BYTES, 4))],
        ..Script::new()
    })?;
    stream(ctx, &script)
}

fn tools(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("tool-storm", || Script {
        replies: vec![Reply { items: tool_storm(200), interval_ms: crate::scenarios::INTERVAL_MS }],
        ..Script::new()
    })?;
    stream(ctx, &script)
}

fn burst(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("burst", || Script {
        replies: vec![Reply::text(prose(200_000, 5)).unpaced()],
        ..Script::new()
    })?;
    stream(ctx, &script)
}

fn idle(ctx: &Ctx<'_>) -> Result<Vec<Sample>> {
    let script = ctx.script("empty", Script::new)?;
    let mut session = ctx.start(Some(&script))?;
    let from = ready(&mut session)?;
    let cpu_from = session.cpu_ms();
    std::thread::sleep(Duration::from_secs(10));
    let trace = session.trace();
    let frames: Vec<_> = trace.frames_after(from).copied().collect();
    let bytes: u64 = frames.iter().map(|frame| frame.bytes).sum();
    let mut samples = vec![
        Sample::internal("frames", "", frames.len() as f64),
        Sample::internal("stdout", "KiB", bytes as f64 / 1024.0),
    ];
    finish(session, cpu_from, &mut samples)?;
    Ok(samples)
}
