# claude-rs-perf

End-to-end performance benchmark for `claude-rs`. This is the single place to run benchmarks and read their results.

It runs the real release binary inside a real pseudo-terminal (ConPTY on Windows, a Unix PTY elsewhere) and measures what a user experiences, in four suites: startup, render, resize and input. A `micro` tier wraps the in-process render pipeline benchmark (`src/app/terminal_runtime/chat_session/render_bench.rs`), which needs crate-private internals and so stays in the app crate.

## Quick start

```sh
cargo build --release                                   # the binary under test
cargo run --manifest-path perf/Cargo.toml --release -- list
cargo run --manifest-path perf/Cargo.toml --release -- run --suite startup --runs 10
cargo run --manifest-path perf/Cargo.toml --release -- ab --base old/claude-rs.exe --head target/release/claude-rs.exe
cargo run --manifest-path perf/Cargo.toml --release -- compare perf-results/base.json perf-results/head.json
cargo run --manifest-path perf/Cargo.toml --release -- micro --runs 3
```

`perf/` is a standalone crate with its own `[workspace]`, so it never touches the root workspace, its lockfile or the shipped binary. Results go to `perf-results/` (git-ignored).

Commands:

| Command | What it does |
|---|---|
| `run [--bin PATH] [--suite S]… [--scenario N]… [--runs 10] [--warmup 1] [--runtime PATH] [--out FILE]` | Measures one binary. Default binary is `target/release/claude-rs[.exe]`. |
| `ab --base PATH --head PATH [same options] [--out-dir DIR]` | Measures two binaries interleaved, alternating which goes first each iteration, so machine drift hits both. Writes `base.json`, `head.json` and `compare.md`. |
| `sweep --var KEY=V1,V2… [--var …] [--bin PATH] [same options] [--out-dir DIR]` | Measures one binary with its defaults and once per combination of the `--var` values, interleaved like `ab`. Writes one JSON file per variant and `sweep.md`, a table of every variant against `default`. |
| `compare BASE HEAD [--out FILE] [--fail-on-regression]` | Markdown table of two result files. |
| `micro [--runs 1] [--bytes 15000] [--out FILE]` | Runs the in-process render bench and converts it into the same results format. |
| `list` | Lists every scenario. |

`run`, `ab` and `sweep` also take `--env KEY=VALUE` (repeatable), which every binary under test gets. Results record the extra environment in `env.vars`.

`--pty COLSxROWS` sets the PTY start size (default `120x40`, recorded in `env.pty`). Resize targets are fractions of it, so at the default they are the sizes listed in `list`, and at other sizes they keep the same proportions.

Both binaries in `ab` must contain the `CLAUDE_RS_PERF_TRACE` instrumentation; most metrics come from it.

## Requirements

Bun or Node to run the replay bridge. The tool looks at `--runtime`, then `CLAUDE_RS_PERF_RUNTIME`, then `bun` and `node` on `PATH`, and resolves version-manager shims to the real executable.

## How a run works

1. **Stage an install.** The binary is copied into a temporary directory and the runtime is placed next to it as `claude-rs-bridge-bun[.exe]`, which is the only runtime a release build accepts. `CLAUDE_RS_AGENT_BRIDGE` points at `perf/bridge/replay-bridge.mjs`. The binary under test therefore runs exactly as an install runs it.
2. **Isolate state.** Fresh `CLAUDE_CONFIG_DIR`, `CLAUDE_RS_CONFIG_DIR` and project directory per run, the project pre-trusted, `--no-update-check`, logging to a temporary file.
3. **Spawn in a PTY** at 120×40 with `CLAUDE_RS_PERF_TRACE` and `CLAUDE_RS_PERF_BRIDGE_LOG` set. PTY output is drained on its own thread and fed to a `vt100` parser; the harness answers cursor position and device attribute queries like a terminal does.
4. **Drive the scenario**: wait for connection, type, paste, resize.
5. **Quit** with Ctrl+Q and record shutdown time, CPU time and peak memory. The harness only stops its own child, never a process by name.

The bridge is the only stand-in. `replay-bridge.mjs` completes the handshake, optionally after a delay, restores a generated history, and replays each reply at a fixed rate (default 24 bytes every 2 ms, a realistic streaming pace). It logs when each reply starts and finishes, with wall-clock times that are lined up with the app trace through `main_entry`.

Set `CLAUDE_RS_PERF_KEEP=1` to keep each run's temporary directory (trace, bridge log, app log) for inspection.

## Tuning knobs

Temporary environment variables that let `sweep` compare settings without rebuilding. Each is removed or turned into a real setting once a value is chosen.

No knobs are active. Add one as a `CLAUDE_RS_PERF_*` variable read in `src/perf_trace.rs`, then compare its values:

```sh
cargo run --manifest-path perf/Cargo.toml --release -- sweep --var CLAUDE_RS_PERF_EXAMPLE=1,2 --suite resize --runs 5
```

## App instrumentation: `CLAUDE_RS_PERF_TRACE`

When set to a file path, the app (`src/perf_trace.rs`) appends NDJSON records with microseconds since `main_entry`. When unset, the cost is one `OnceLock` check. The record format is internal; change `src/perf_trace.rs` and `perf/src/trace.rs` together.

| Record | Fields | Emitted at |
|---|---|---|
| `mark` | `name` (`unix_us` on `main_entry`) | `main_entry`, `bridge_resolved`, `bridge_spawned`, `terminal_ready`, `first_frame`, `connected`, `turn_complete` |
| `frame` | `dur_us`, `bytes`, `writes` | end of every frame that wrote to stdout |
| `resize` | `cols`, `rows` | when the app handles a size change |
| `input` | none | when a key press is received |

Stdout bytes and write calls are counted by a wrapper around the frame writer, so `writes` is the number of console write calls per frame. That matters on Windows, where ConPTY re-encodes output and the PTY side does not show what the app wrote.

## Suites

Metric sources: **internal** from the app trace, **external** measured by the harness, **count** for sizes and counts.

### startup

| Scenario | What happens |
|---|---|
| `version` | `claude-rs --version`: process creation and binary loading, plus binary size |
| `cold-ui` | empty profile, bridge connects at once |
| `slow-bridge` | bridge waits 500 ms before connecting; `first_frame` must not wait for it |
| `history-50`, `history-500` | connect into a session with 50 or 500 completed turns |

Metrics: `process_start` (spawn to `main_entry`), each startup mark, `connected_frame` (first frame after connecting, and its write count), `settled` (output quiet for 300 ms), `first_output` (first PTY byte), frames, stdout, CPU, peak RSS, shutdown.

`connected_frame` is the number to watch for perceived startup. `settled` includes the startup animation and so is much later.

### render

Each scenario submits a prompt and measures from the Enter key until the turn is complete and output settled.

| Scenario | Content |
|---|---|
| `prose` | 50 KB of paragraphs |
| `code-block` | one 50 KB fenced Rust block |
| `table` | a 400-row Markdown table |
| `long-history` | 150 completed turns present, then prose |
| `tool-storm` | 200 tool calls, each with start, update and result |
| `burst` | 200 KB unpaced, as fast as the bridge can write |
| `idle` | connected and idle for 10 s; frames and CPU should stay near zero |

Metrics: frame p50, p95 and max; frames; stdout KiB and write calls; `stream` (Enter to last frame); `catch_up` (bridge's last event to last frame); CPU; peak RSS.

### resize

Starts from a completed 150-turn transcript.

| Scenario | What happens |
|---|---|
| `single` | 120×40 → 90×30 |
| `storm` | 50 resizes 20 ms apart, alternating two sizes |
| `zoom-cycle` | 120×40 → 60×20 → 200×60 → 120×40 |
| `mid-stream` | 30 KB code block streaming while 10 resizes happen |

Metrics: `settle` (last resize to output quiet), `resizes_seen` (resize events the app handled), frame statistics, CPU.

### input

| Scenario | What happens |
|---|---|
| `typing-idle` | typing into an idle composer |
| `typing-streaming` | typing while 60 KB of prose streams |
| `paste` | a 20 KB bracketed paste |

Metrics: key press to next frame p50 and p95, or `settle` for paste.

### micro

`micro` runs `cargo test --release --lib render_bench -- --ignored` with `RENDER_BENCH_JSON` set and reports per scenario: wall, decode and ingest means, frame p50 and p95, and frame growth. Use it to tune a single pipeline stage; use the suites above to see whether the shipped binary got faster for a user.

## Comparing

`compare` and `ab` print one row per metric: base median, head median, change, and a verdict.

- 🔴 **regression**: head is worse than base by more than the tolerance **and** the sample spreads do not overlap. The spread is the interquartile range with at least 8 samples per side, and the full range below that, since quartiles of 3 to 5 samples are too unstable.
- 🟢 **improvement**: the same test in the other direction.
- ⚪ unchanged.

Tolerances: 5 % for metrics from the app trace, 15 % for metrics the harness measures from outside (wall times, CPU, memory), 2 % for exact counts such as binary size. Frame and byte counts depend on timing, because frames coalesce, so they count as trace metrics, not exact counts. An A/A run of all suites with 5 runs (the same binary as base and head) reports no changes. Absolute numbers depend on the machine; only compare results from the same machine, ideally from one `ab` run.

## Results format

```json
{
  "schema": 1,
  "env": { "label": "head", "os": "windows", "cpu": "…", "binary": "…", "runtime": "…", "pty": "120x40" },
  "results": [
    { "suite": "render", "scenario": "code-block", "metric": "frame_p95", "unit": "us", "better": "lower", "source": "internal", "samples": [812, 790, 845] }
  ]
}
```

Raw samples are kept so later analysis is not limited to what was summarised at run time.

## Pull request check

`.github/workflows/perf.yml` is optional and never required. It runs on `workflow_dispatch` or on pull requests labeled `perf`, on Ubuntu. It builds base and head in release mode, runs `ab`, appends `compare.md` to the job summary and uploads the JSON as an artifact. If the base predates the `CLAUDE_RS_PERF_TRACE` instrumentation, it measures head alone and posts those results instead of a comparison. It needs only `contents: read` and uses `continue-on-error`, so a regression is shown, not enforced.

## Layout

```
perf/
  README.md
  Cargo.toml             standalone crate `claude-rs-perf`
  bridge/replay-bridge.mjs
  src/
    main.rs              CLI
    harness.rs           staging, PTY session, trace following, process stats
    trace.rs             parses CLAUDE_RS_PERF_TRACE
    scenarios.rs         deterministic generated content and bridge scripts
    stats.rs             percentiles and the comparison rule
    report.rs            results JSON and Markdown
    micro.rs             the micro tier
    suites/              startup, render, resize, input
```
