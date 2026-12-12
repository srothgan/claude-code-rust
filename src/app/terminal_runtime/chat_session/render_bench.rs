// SPDX-License-Identifier: Apache-2.0

// Rendering pipeline benchmark. Ignored by default; run it in release mode:
//
//   cargo test --release --lib render_bench -- --ignored --nocapture --test-threads=1
//
// Set RENDER_BENCH_JSON=<path> to also write the results as JSON. Set
// RENDER_BENCH_BASELINE=<path> to a JSON file from an earlier run to print the
// change of each scenario's per-event means against it.
// Set RENDER_BENCH_BYTES=<n> to change the streamed size of the prose and code
// scenarios (default 50000). Frame cost of the code fence scenario grows with the
// size of the fence, so 50000 bytes can take minutes; 15000 is a quick check.
// Set RENDER_BENCH_ONLY=live to run only the live area scenarios.
//
// Each scenario feeds bridge stdout lines through the same stages the app uses:
//   decode: JSON parse into wire types and mapping into model types (reader task)
//   ingest: handle_client_event (main loop, phase 1 and 2)
//   frame:  schedule_animation_frame, apply_rebuild and ChatTerminalSession::update
//           against the in-memory TestIo terminal (main loop, update_pending_surface)
// The frame stage is broken down further into the stages of ChatTerminalSession::update
// that are wrapped in stage_profile::time (a plain call outside test builds); "other"
// is the rest of the frame.
// One frame is drawn after every event. That is the worst case of the real loop,
// which draws after each drain of ready events.
//
// Frame times include the cost of the TestIo backend recording drawn cells, which
// is proportional to the cells drawn. Bytes and syscalls of the real stdout path
// are not measured here; "cells" is the number of cells the backend was asked to draw.

use crate::app::terminal_runtime::chat_terminal::test_io::Operation;
use crate::app::terminal_runtime::stage_profile;
use std::time::{Duration, Instant};

const BENCH_WIDTH: u16 = 120;
const BENCH_HEIGHT: u16 = 40;
const DELTA_BYTES: usize = 24;
const HISTORY_TURNS: usize = 150;

#[derive(Default)]
struct StageSamples(Vec<Duration>);

impl StageSamples {
    fn push(&mut self, sample: Duration) {
        self.0.push(sample);
    }

    fn summary(&self) -> serde_json::Value {
        let mut sorted = self.0.clone();
        sorted.sort_unstable();
        let micros = |d: Duration| d.as_secs_f64() * 1_000_000.0;
        let total: Duration = self.0.iter().sum();
        let count = self.0.len().max(1);
        let pct = |p: f64| {
            sorted
                .get(((sorted.len() as f64 - 1.0) * p).round() as usize)
                .copied()
                .map_or(0.0, micros)
        };
        let decile = (self.0.len() / 10).max(1);
        let mean_of = |slice: &[Duration]| {
            if slice.is_empty() {
                0.0
            } else {
                micros(slice.iter().sum::<Duration>()) / slice.len() as f64
            }
        };
        let first = mean_of(&self.0[..decile.min(self.0.len())]);
        let last = mean_of(&self.0[self.0.len().saturating_sub(decile)..]);
        serde_json::json!({
            "count": self.0.len(),
            "total_ms": total.as_secs_f64() * 1000.0,
            "mean_us": micros(total) / count as f64,
            "p50_us": pct(0.50),
            "p95_us": pct(0.95),
            "max_us": sorted.last().copied().map_or(0.0, micros),
            "first_decile_mean_us": first,
            "last_decile_mean_us": last,
            "growth": if first > 0.0 { last / first } else { 0.0 },
        })
    }
}

#[derive(Default)]
struct ScenarioResult {
    decode: StageSamples,
    ingest: StageSamples,
    frame: StageSamples,
    /// Total time of each `stage_profile` stage over all frames, in first-seen order.
    frame_stages: Vec<(&'static str, Duration)>,
    cells: usize,
    frames: usize,
    wall: Duration,
}

impl ScenarioResult {
    fn json(&self, name: &str, events: usize, bytes: usize) -> serde_json::Value {
        let events_per_sec = events as f64 / self.wall.as_secs_f64().max(f64::EPSILON);
        serde_json::json!({
            "scenario": name,
            "events": events,
            "stream_bytes": bytes,
            "wall_ms": self.wall.as_secs_f64() * 1000.0,
            "events_per_sec": events_per_sec,
            "cells_per_frame": self.cells as f64 / self.frames.max(1) as f64,
            "decode": self.decode.summary(),
            "ingest": self.ingest.summary(),
            "frame": self.frame.summary(),
            "frame_stages": self.frame_stages_json(),
        })
    }

    /// Mean microseconds per frame of each stage, plus `other` for the rest of the frame.
    fn frame_stages_json(&self) -> serde_json::Value {
        let frames = self.frames.max(1) as f64;
        let mean = |total: Duration| total.as_secs_f64() * 1_000_000.0 / frames;
        let staged: Duration = self.frame_stages.iter().map(|(_, total)| *total).sum();
        let other = self.frame.0.iter().sum::<Duration>().saturating_sub(staged);
        self.frame_stages
            .iter()
            .copied()
            .chain([("other", other)])
            .map(|(stage, total)| serde_json::json!({"stage": stage, "mean_us": mean(total)}))
            .collect()
    }
}

fn bench_line(update: &serde_json::Value) -> String {
    serde_json::json!({"event": "session_update", "session_id": "test-session", "update": update})
        .to_string()
}

fn bench_text_line(text: &str) -> String {
    bench_line(&serde_json::json!({
        "type": "agent_message_chunk",
        "source_message_uuid": "bench-assistant",
        "content": {"type": "text", "text": text},
    }))
}

fn bench_deltas(text: &str) -> Vec<String> {
    let mut deltas = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + DELTA_BYTES).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        deltas.push(bench_text_line(&text[start..end]));
        start = end;
    }
    deltas
}

fn bench_prose(bytes: usize) -> String {
    let mut text = String::new();
    let mut paragraph = 0;
    while text.len() < bytes {
        paragraph += 1;
        if paragraph % 5 == 0 {
            for item in 0..4 {
                let _ = writeln!(
                    text,
                    "- Item {item} of list {paragraph} calls `helper_{item}()` and **keeps** the order."
                );
            }
            text.push('\n');
        } else {
            for sentence in 0..5 {
                let _ = write!(
                    text,
                    "Sentence {sentence} of paragraph {paragraph} explains how `value_{sentence}` flows through the renderer. "
                );
            }
            text.push_str("\n\n");
        }
    }
    text
}

fn bench_code_fence(bytes: usize) -> String {
    let mut text = String::from("Here is the full file:\n\n```rust\n");
    let mut line = 0;
    while text.len() < bytes {
        line += 1;
        if line % 12 == 1 {
            let _ = writeln!(text, "pub fn step_{line}(input: &[u8]) -> Option<usize> {{");
        } else if line % 12 == 0 {
            text.push_str("}\n\n");
        } else {
            let _ = writeln!(
                text,
                "    let value_{line} = input.get({line}..)?.iter().map(|b| usize::from(*b)).sum::<usize>(); // step {line}"
            );
        }
    }
    text.push_str("```\n\nThat is the whole file.\n");
    text
}

/// Tool round trips the way the bridge sends them today: an empty `tool_call` at
/// `content_block_start`, a refresh with the full input, streamed text, then completion.
fn bench_tool_turn_lines(tools: usize, text_per_tool: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let prose = bench_prose(text_per_tool * tools + 1);
    let mut prose_offset = 0;
    for tool in 0..tools {
        let id = format!("bench-tool-{tool}");
        let command = format!("cargo test -p bench_crate case_{tool}");
        lines.push(bench_line(&serde_json::json!({"type": "tool_call", "tool_call": {
            "tool_call_id": id, "title": "Bash", "kind": "execute", "status": "in_progress",
            "content": [], "locations": [],
        }})));
        lines.push(bench_line(
            &serde_json::json!({"type": "tool_call_update", "tool_call_update": {
                "tool_call_id": id, "fields": {"title": command, "raw_input": {"command": command}},
            }}),
        ));
        let end = (prose_offset + text_per_tool).min(prose.len());
        lines.extend(bench_deltas(&prose[prose_offset..end]));
        prose_offset = end;
        let output = format!("running 12 tests for case_{tool}\n").repeat(32);
        lines.push(bench_line(
            &serde_json::json!({"type": "tool_call_update", "tool_call_update": {
                "tool_call_id": id, "fields": {
                    "status": "completed", "raw_output": output,
                    "content": [{"type": "content", "content": {"type": "text", "text": output}}],
                },
            }}),
        ));
    }
    lines
}

fn bench_seed_history(f: &mut SessionFixture, turns: usize) {
    use crate::agent::model::{
        Content, ContentBlock, TextContent, ToolCallContent, ToolCallStatus,
    };
    for turn in 0..turns {
        f.app.push_message_tracked(ChatMessage::new(
            MessageRole::User,
            vec![MessageBlock::Text(TextBlock::from_complete(&format!(
                "Question {turn}: please run the tests for case {turn} and explain the failures."
            )))],
            None,
        ));
        let mut tool = crate::app::test_support::named_tool_call_info(
            &format!("history-tool-{turn}"),
            "Bash",
            ToolCallStatus::Completed,
        );
        tool.title = format!("cargo test case_{turn}");
        tool.content = vec![ToolCallContent::Content(Content::new(ContentBlock::Text(
            TextContent::new(format!("test case_{turn} ... ok\n").repeat(40)),
        )))];
        f.app.push_message_tracked(assistant_blocks_message(vec![
            MessageBlock::Text(TextBlock::from_complete(&bench_prose(600))),
            MessageBlock::ToolCall(Box::new(tool)),
            MessageBlock::Text(TextBlock::from_complete(&bench_prose(400))),
        ]));
    }
    f.settle();
}

fn bench_frame(f: &mut SessionFixture, result: &mut ScenarioResult) {
    let start = Instant::now();
    crate::app::schedule_animation_frame(&mut f.app, start);
    f.session.apply_rebuild(&mut f.app);
    stage_profile::enable(true);
    f.session.update(&mut f.app).unwrap();
    result.frame.push(start.elapsed());
    for (name, elapsed) in stage_profile::take() {
        stage_profile::add(&mut result.frame_stages, name, elapsed);
    }
    stage_profile::enable(false);
    result.frames += 1;
    result.cells +=
        f.io.take_operations()
            .iter()
            .map(|op| if let Operation::Draw(cells) = op { cells.len() } else { 0 })
            .sum::<usize>();
}

fn bench_run(f: &mut SessionFixture, lines: &[String]) -> ScenarioResult {
    let mut result = ScenarioResult::default();
    f.io.take_operations();
    let wall = Instant::now();
    crate::app::events::handle_client_event(
        &mut f.app,
        crate::agent::events::ClientEvent::SessionUpdate {
            session_id: "test-session".into(),
            update: crate::agent::model::SessionUpdate::AgentResponseStarted,
        },
    );
    bench_frame(f, &mut result);
    for line in lines {
        let start = Instant::now();
        let event = crate::app::connect::decode_session_update_line(line).expect("bench line");
        result.decode.push(start.elapsed());
        let start = Instant::now();
        crate::app::events::handle_client_event(&mut f.app, event);
        result.ingest.push(start.elapsed());
        bench_frame(f, &mut result);
    }
    f.complete_turn();
    bench_frame(f, &mut result);
    result.wall = wall.elapsed();
    result
}

// Live area scenarios: frames driven by the composer rather than the transcript.
// "ingest" is the key handler; "frame" is the same frame stage as above.

const LIVE_KEYS: usize = 200;
const LIVE_FRAMES: usize = 200;
const EDIT_CARDS: usize = 5;

/// Types `LIVE_KEYS` characters at a human cadence (100 ms apart on the input clock,
/// above the paste burst threshold) and draws one frame after each key.
fn bench_keys(f: &mut SessionFixture) -> ScenarioResult {
    let mut result = ScenarioResult::default();
    f.io.take_operations();
    let wall = Instant::now();
    let mut clock = Instant::now();
    for index in 0..LIVE_KEYS {
        clock += Duration::from_millis(100);
        crate::app::input::clock::EventTime::set(clock);
        let ch = if index % 7 == 6 { ' ' } else { char::from(b'a' + (index % 26) as u8) };
        let start = Instant::now();
        press_composer_key(
            &mut f.app,
            crossterm::event::KeyCode::Char(ch),
            crossterm::event::KeyModifiers::NONE,
        );
        result.ingest.push(start.elapsed());
        bench_frame(f, &mut result);
    }
    result.wall = wall.elapsed();
    assert!(f.app.input.text().len() >= LIVE_KEYS, "bench keys were not typed");
    result
}

/// Draws `LIVE_FRAMES` frames that change only the spinner.
fn bench_spinner_frames(f: &mut SessionFixture) -> ScenarioResult {
    let mut result = ScenarioResult::default();
    f.io.take_operations();
    let wall = Instant::now();
    for _ in 0..LIVE_FRAMES {
        f.app.spinner_last_advance_at = None;
        bench_frame(f, &mut result);
    }
    result.wall = wall.elapsed();
    result
}

/// Starts a turn with `EDIT_CARDS` in-progress Edit cards, as when the model edits
/// several files in parallel. Spinner frames then animate every card title.
fn bench_start_parallel_edits(f: &mut SessionFixture) {
    crate::app::events::handle_client_event(
        &mut f.app,
        crate::agent::events::ClientEvent::SessionUpdate {
            session_id: "test-session".into(),
            update: crate::agent::model::SessionUpdate::AgentResponseStarted,
        },
    );
    for card in 0..EDIT_CARDS {
        let path = format!("src/bench/module_{card}.rs");
        let new_text = (0..6)
            .map(|line| format!("    let value_{line} = compute_{card}(input, {line});
"))
            .collect::<Vec<_>>()
            .concat();
        let id = format!("bench-edit-{card}");
        let start = bench_line(&serde_json::json!({"type": "tool_call", "tool_call": {
            "tool_call_id": id, "title": "Edit", "kind": "edit", "status": "in_progress",
            "content": [], "locations": [],
        }}));
        let input = bench_line(
            &serde_json::json!({"type": "tool_call_update", "tool_call_update": {
                "tool_call_id": id, "fields": {
                    "title": format!("Edit {path}"),
                    "raw_input": {"file_path": path, "old_string": "todo!()", "new_string": new_text},
                    "content": [{"type": "diff", "old_path": path, "new_path": path,
                        "old": "todo!()", "new": new_text}],
                },
            }}),
        );
        for line in [start, input] {
            let event =
                crate::app::connect::decode_session_update_line(&line).expect("bench line");
            crate::app::events::handle_client_event(&mut f.app, event);
        }
        let (mi, bi) = f.app.lookup_tool_call(&id).expect("bench edit card");
        let tool = f.app.tool_call_at_mut(mi, bi).expect("bench edit card");
        assert!(
            tool.status == crate::agent::model::ToolCallStatus::InProgress
                && !tool.content.is_empty(),
            "bench edit card has no in-progress diff body"
        );
    }
    f.settle();
}

/// Draws `LIVE_FRAMES` repaint requests with nothing changed, as the 16 ms loop does
/// while a mention dropdown keeps it awake.
fn bench_repaint_frames(f: &mut SessionFixture) -> ScenarioResult {
    let mut result = ScenarioResult::default();
    f.io.take_operations();
    let wall = Instant::now();
    for _ in 0..LIVE_FRAMES {
        f.app.request_chat_repaint();
        bench_frame(f, &mut result);
    }
    result.wall = wall.elapsed();
    result
}

/// Starts a turn with a mutable assistant reply, queued messages and BTW questions,
/// so every composer section above the editor has rows.
fn bench_start_busy_turn(f: &mut SessionFixture) {
    crate::app::events::handle_client_event(
        &mut f.app,
        crate::agent::events::ClientEvent::SessionUpdate {
            session_id: "test-session".into(),
            update: crate::agent::model::SessionUpdate::AgentResponseStarted,
        },
    );
    for line in bench_deltas(&bench_prose(2_000)) {
        let event = crate::app::connect::decode_session_update_line(&line).expect("bench line");
        crate::app::events::handle_client_event(&mut f.app, event);
    }
    for index in 0..3 {
        let _ = f.app.pending_user_messages.try_push_sending(
            crate::app::PendingUserMessage::sending(
                format!("bench-queued-{index}"),
                crate::app::input::InputSnapshot::plain(&format!("Queued follow up {index}: also check the release notes")),
            ),
        );
        let _ = f.app.btw.try_push(
            format!("bench-btw-{index}"),
            format!("Side question {index} about the renderer"),
        );
    }
    assert!(f.app.btw.take_next().is_some(), "bench BTW question did not start");
    f.settle();
}

fn transcript_scenarios(results: &mut Vec<serde_json::Value>, stream_bytes: usize) {
    let prose = bench_prose(stream_bytes);
    let lines = bench_deltas(&prose);
    let result = bench_run(&mut bench_fixture(), &lines);
    results.push(result.json("prose", lines.len(), prose.len()));

    let code = bench_code_fence(stream_bytes);
    let lines = bench_deltas(&code);
    let result = bench_run(&mut bench_fixture(), &lines);
    results.push(result.json("code_fence", lines.len(), code.len()));

    let lines = bench_tool_turn_lines(40, 600);
    let result = bench_run(&mut bench_fixture(), &lines);
    results.push(result.json("tools", lines.len(), 40 * 600));

    let mut f = bench_fixture();
    bench_seed_history(&mut f, HISTORY_TURNS);
    let lines = bench_tool_turn_lines(40, 600);
    let result = bench_run(&mut f, &lines);
    results.push(result.json("tools_history", lines.len(), 40 * 600));
}

fn live_area_scenarios(results: &mut Vec<serde_json::Value>) {
    let mut f = bench_fixture();
    bench_seed_history(&mut f, HISTORY_TURNS);
    let result = bench_keys(&mut f);
    results.push(result.json("type_idle", LIVE_KEYS, 0));

    let mut f = bench_fixture();
    bench_seed_history(&mut f, HISTORY_TURNS * 6);
    let result = bench_keys(&mut f);
    results.push(result.json("type_idle_900", LIVE_KEYS, 0));

    let mut f = bench_fixture();
    bench_seed_history(&mut f, HISTORY_TURNS);
    bench_start_busy_turn(&mut f);
    let result = bench_keys(&mut f);
    results.push(result.json("type_busy", LIVE_KEYS, 0));

    let mut f = bench_fixture();
    bench_seed_history(&mut f, HISTORY_TURNS);
    bench_start_busy_turn(&mut f);
    let result = bench_spinner_frames(&mut f);
    results.push(result.json("spinner_busy", LIVE_FRAMES, 0));

    let mut f = bench_fixture();
    bench_seed_history(&mut f, HISTORY_TURNS);
    bench_start_parallel_edits(&mut f);
    let result = bench_spinner_frames(&mut f);
    results.push(result.json("spinner_edits", LIVE_FRAMES, 0));

    let mut f = bench_fixture();
    bench_seed_history(&mut f, HISTORY_TURNS);
    f.app.input.set_text("look at @src");
    crate::app::input::mention::activate(&mut f.app);
    assert!(f.app.mention.is_some(), "bench mention did not open");
    f.settle();
    let result = bench_repaint_frames(&mut f);
    results.push(result.json("mention_idle", LIVE_FRAMES, 0));
}

fn bench_fixture() -> SessionFixture {
    let mut f = SessionFixture::new(BENCH_WIDTH, BENCH_HEIGHT);
    f.settle();
    f
}

fn bench_print(results: &[serde_json::Value]) {
    println!();
    println!(
        "{:<14} {:>7} {:>9} {:>10} | {:>8} {:>8} | {:>8} {:>8} {:>8} {:>9} {:>7} | {:>8}",
        "scenario",
        "events",
        "wall ms",
        "events/s",
        "decode",
        "ingest",
        "frame",
        "p95",
        "max",
        "last 10%",
        "growth",
        "cells/f"
    );
    for r in results {
        let f = |stage: &str, key: &str| r[stage][key].as_f64().unwrap_or(0.0);
        println!(
            "{:<14} {:>7} {:>9.1} {:>10.0} | {:>8.1} {:>8.1} | {:>8.1} {:>8.1} {:>8.1} {:>9.1} {:>6.1}x | {:>8.0}",
            r["scenario"].as_str().unwrap_or_default(),
            r["events"].as_u64().unwrap_or(0),
            r["wall_ms"].as_f64().unwrap_or(0.0),
            r["events_per_sec"].as_f64().unwrap_or(0.0),
            f("decode", "mean_us"),
            f("ingest", "mean_us"),
            f("frame", "mean_us"),
            f("frame", "p95_us"),
            f("frame", "max_us"),
            f("frame", "last_decile_mean_us"),
            f("frame", "growth"),
            r["cells_per_frame"].as_f64().unwrap_or(0.0),
        );
    }
    println!(
        "(decode, ingest and frame columns are mean microseconds per event; growth = last 10% / first 10% frame mean)"
    );
    println!();
    println!("frame stages, mean microseconds per frame:");
    for r in results {
        let stages = r["frame_stages"].as_array().map_or_else(String::new, |stages| {
            stages
                .iter()
                .map(|stage| {
                    let name = stage["stage"].as_str().unwrap_or_default();
                    format!("{name} {:.1}", stage["mean_us"].as_f64().unwrap_or(0.0))
                })
                .collect::<Vec<_>>()
                .join("  ")
        });
        println!("{:<14} {stages}", r["scenario"].as_str().unwrap_or_default());
    }
}

fn bench_compare(path: &str, results: &[serde_json::Value]) {
    let baseline: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("read baseline"))
            .expect("parse baseline");
    let empty = Vec::new();
    let before = baseline["scenarios"].as_array().unwrap_or(&empty);
    println!();
    println!("change against {path} (negative is faster):");
    println!(
        "{:<14} {:>10} {:>10} {:>10} {:>10} {:>10}",
        "scenario", "wall", "ingest", "frame", "frame p95", "frame max"
    );
    for after in results {
        let name = after["scenario"].as_str().unwrap_or_default();
        let Some(before) = before.iter().find(|r| r["scenario"].as_str() == Some(name)) else {
            continue;
        };
        if before["stream_bytes"] != after["stream_bytes"] {
            println!("{name:<14} skipped: stream size differs from the baseline");
            continue;
        }
        let change = |stage: Option<&str>, key: &str| {
            let read = |r: &serde_json::Value| {
                stage.map_or(&r[key], |stage| &r[stage][key]).as_f64().unwrap_or(0.0)
            };
            let (old, new) = (read(before), read(after));
            if old > 0.0 { format!("{:+.1}%", (new - old) / old * 100.0) } else { "n/a".into() }
        };
        println!(
            "{:<14} {:>10} {:>10} {:>10} {:>10} {:>10}",
            name,
            change(None, "wall_ms"),
            change(Some("ingest"), "mean_us"),
            change(Some("frame"), "mean_us"),
            change(Some("frame"), "p95_us"),
            change(Some("frame"), "max_us"),
        );
    }
}

#[test]
#[ignore = "benchmark; run with --release -- --ignored --nocapture"]
fn render_bench() {
    // Warm up lazily initialized state (syntax sets, themes) outside the measurements.
    bench_run(&mut bench_fixture(), &bench_deltas(&bench_code_fence(2_000)));

    let stream_bytes = std::env::var("RENDER_BENCH_BYTES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(50_000);
    let mut results = Vec::new();

    // RENDER_BENCH_ONLY=live runs only the live area scenarios.
    if std::env::var("RENDER_BENCH_ONLY").is_ok_and(|value| value == "live") {
        live_area_scenarios(&mut results);
    } else {
        transcript_scenarios(&mut results, stream_bytes);
        live_area_scenarios(&mut results);
    }

    bench_print(&results);
    if let Ok(path) = std::env::var("RENDER_BENCH_BASELINE") {
        bench_compare(&path, &results);
    }
    if let Ok(path) = std::env::var("RENDER_BENCH_JSON") {
        let report = serde_json::json!({
            "width": BENCH_WIDTH,
            "height": BENCH_HEIGHT,
            "delta_bytes": DELTA_BYTES,
            "history_turns": HISTORY_TURNS,
            "stream_bytes": stream_bytes,
            "scenarios": results,
        });
        std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
        println!("wrote {path}");
    }
}
