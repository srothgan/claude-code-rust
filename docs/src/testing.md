# Test and validate changes

Run commands from the repository root unless a section says otherwise. Complete [development setup](development.md) first. Start with the smallest test that exercises the changed behavior, then run the relevant broader checks before considering the change complete.

## Choose checks for your change

| Changed area | Required local checks | CI counterpart |
| --- | --- | --- |
| Rust | Format, Clippy, all-feature tests and locked dependency fetch | Rustfmt, Clippy, Test Ubuntu, Lockfile in `pr.yml` |
| Terminal input, layout or lifecycle | Rust checks plus relevant real-terminal regressions | Terminal tests in `pr.yml` |
| Streaming, layout or drawing hot paths, startup, resize or input handling | Rust checks plus a render benchmark or end-to-end benchmark comparison against `main` | Optional `perf.yml`, on PRs labeled `perf` |
| TypeScript bridge | Build, tests, lint, Knip and direct-dependency audit | `_agent-sdk.yml` |
| Rust/bridge protocol | Both language suites and the affected end-to-end behavior | Rust and Agent SDK jobs |
| Cargo dependency graph | Dependency policy and advisory checks | Cargo Deny jobs in `pr.yml` |
| Production code in `src`, `agent-sdk/src` or `bin` | Duplicate scan in addition to the area's checks | Duplicate Code in `pr.yml` |
| npm packages, installers or packaging scripts | Full package-layout validation | `npm-package-layout` in `pr.yml` |
| Documentation | Book build, links, moved anchors and relevant examples | `docs.yml`; CLI table coverage in Rust tests |

The workflow files are the executable authority for CI job contents: [pr.yml](https://github.com/srothgan/claude-code-rust/blob/main/.github/workflows/pr.yml), [_agent-sdk.yml](https://github.com/srothgan/claude-code-rust/blob/main/.github/workflows/_agent-sdk.yml), and [docs.yml](https://github.com/srothgan/claude-code-rust/blob/main/.github/workflows/docs.yml). PR title lint and CodeQL also run in GitHub. A passing local suite does not establish that those remote checks passed.

## Rust

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features -- --test-threads=1
cargo fetch --locked
```

Run these sequentially. The repository's `.cargo/config.toml` limits compilation to eight jobs; that limit controls compiler concurrency, not test execution threads. Override it with `-j N` or `CARGO_BUILD_JOBS` when needed. The Ubuntu CI suite uses Cargo's default test parallelism. Terminal CI runs serially.

For a focused integration suite:

```bash
cargo test --all-features --test cli_startup -- --test-threads=1
cargo test --all-features --test config_flow -- --test-threads=1
cargo test --all-features --test slash_input_flow -- --test-threads=1
```

Choose the relevant suite rather than running all three during every iteration. Unit tests also live beside their implementation; Cargo accepts a test-name filter for targeted runs.

If your change is sensitive to the minimum supported Rust version and that toolchain is installed, run:

```bash
cargo +1.88.0 check --all-features
```

For changes to `Cargo.toml`, `Cargo.lock` or `deny.toml`:

```bash
cargo deny check bans licenses sources advisories
```

This requires `cargo-deny`. CI runs policy checks generally and gates advisories on dependency-graph changes; the scheduled dependency monitor also reports advisories.

## Terminal regressions

These tests exercise a real pseudo-terminal using the Node fixture in `tests/fixtures/fake-bridge.js`. They do not require a live Claude account.

```bash
node --check tests/fixtures/fake-bridge.js
cargo test --locked --all-features --test terminal_resize -- --test-threads=1
```

The system clipboard regression is ignored by default because it overwrites the clipboard. Run it only when that side effect is acceptable:

```bash
cargo test --locked --all-features --test terminal_resize -- --ignored system_clipboard --test-threads=1
```

Linux CI supplies a display through Xvfb for that test. Keep tests synchronized on emitted events or persisted results; a cosmetic status message or an arbitrary delay does not prove that an operation finished.

## Rendering performance

The render benchmark in [chat_session_render_bench.rs](https://github.com/srothgan/claude-code-rust/blob/main/src/app/terminal_runtime/chat_session_render_bench.rs) feeds real bridge JSON lines through the same stages as the app: decode (wire parse and model mapping), ingest (`handle_client_event`) and one frame per event (`schedule_animation_frame`, `apply_rebuild` and `ChatTerminalSession::update`) against the in-memory `TestIo` terminal at 120x40, with 24-byte text deltas. Drawing after every event is the worst case of the real loop, which draws once per drain of ready events.

It is ignored by default. Record a baseline on `main`, then compare your branch against it on the same machine:

```bash
RENDER_BENCH_JSON=target/render-bench/baseline.json cargo test --release --lib render_bench -- --ignored --nocapture --test-threads=1
RENDER_BENCH_BASELINE=target/render-bench/baseline.json cargo test --release --lib render_bench -- --ignored --nocapture --test-threads=1
```

`RENDER_BENCH_BYTES` sets the streamed size of the prose and code fence scenarios (default 50000). A smaller value such as 15000 gives a quick check, but a comparison only matches a baseline of the same size.

| Scenario | What it streams |
| --- | --- |
| `prose` | One long markdown answer of paragraphs |
| `code_fence` | One long fenced code block, which cannot split into smaller blocks while it streams |
| `tools` | 40 tool calls in an empty transcript |
| `tools_history` | The same 40 tool calls after 150 committed turns |

Times are mean microseconds per event. `growth` divides the frame mean of the last 10% of events by that of the first 10%: near 1x, a frame costs the same at the end of a long reply as at the start. `tools_history` close to `tools` means frame cost does not depend on the transcript length. Check growth as well as the means, since a change can keep the mean while making long replies slower.

Absolute times depend on the machine and its load. Compare runs made back to back on the same machine, and rerun a scenario that moves without a related change. The benchmark does not cover the bridge or the real stdout path: frame times include the `TestIo` backend recording cells, not console writes. The [end-to-end benchmark](#end-to-end-performance) covers those. Check changes to terminal output manually in Windows Terminal, conhost and a Unix terminal.

Caches that make frames cheaper must not change what is drawn. Pair each one with a test that compares cached and uncached output, as `cached_code_rows_match_uncached_layout_while_a_fence_streams` in [markdown.rs](https://github.com/srothgan/claude-code-rust/blob/main/src/ui/markdown.rs) does for streaming code fences.

## End-to-end performance

The end-to-end benchmark in [perf/](https://github.com/srothgan/claude-code-rust/tree/main/perf) measures what a user experiences: it runs the real release binary, staged like an install, inside a real pseudo-terminal (ConPTY on Windows) with a replay bridge that streams generated replies at a realistic pace. It covers startup, rendering, resize and input, and wraps the render benchmark above as its `micro` tier so both are read and compared the same way. It is a standalone crate with its own workspace and is not part of the regular Cargo build or tests.

Build the binary under test, then compare it with a binary built from `main`:

```bash
cargo build --release
cargo run --manifest-path perf/Cargo.toml --release -- list
cargo run --manifest-path perf/Cargo.toml --release -- run --suite render --runs 5
cargo run --manifest-path perf/Cargo.toml --release -- ab --base path/to/main/claude-rs --head target/release/claude-rs --runs 5
```

`ab` interleaves the two binaries and writes `base.json`, `head.json` and `compare.md` to `perf-results/`. A metric counts as a regression or improvement only when the medians differ by more than its tolerance and the sample spreads do not overlap. Bun or Node must be installed to run the replay bridge.

Most metrics come from opt-in timing records the app writes when `CLAUDE_RS_PERF_TRACE` names a file: startup marks, the duration, bytes and console write calls of every frame, resizes and key presses. When the variable is unset, the cost is one check. Both binaries of a comparison need this instrumentation.

The optional [perf.yml](https://github.com/srothgan/claude-code-rust/blob/main/.github/workflows/perf.yml) workflow runs `ab` against the PR base on Ubuntu and Windows when a pull request has the `perf` label, or on demand. It writes the comparison to the job summary and never fails the PR. Scenarios, metrics and the record format are described in [perf/README.md](https://github.com/srothgan/claude-code-rust/blob/main/perf/README.md).

## TypeScript bridge

Run from `agent-sdk/` after installing its dependencies:

```bash
npm run build
npm run test
npm run format:check
npm run lint
npm run knip
npm run audit
```

`npm run test` builds and runs the Node test suite. The separate build command is also useful before launching the Rust app: it runs `agent-sdk/dist/bridge.js`, so stale output can hide a TypeScript change. CI builds once and invokes the same compiled tests directly.

`npm run format:check` checks the Biome formatting configured in `agent-sdk/biome.json`; `npm run format` applies it. `npm run lint` fails on warnings as well as errors.

`npm run audit` is the repository's direct-dependency gate. CI also collects `npm run audit:raw` as a non-blocking report; the two commands have different roles.

## Duplicate code and packaging

With root npm dependencies installed, run:

```bash
npm run quality:duplicates
```

For packaging changes, follow the complete `npm-package-layout` job linked above. It includes runtime staging, script tests, installer syntax and behavior, generated package/archive verification, and smoke tests. See [Packaging and release invariants](packaging.md) before changing those scripts. A mock native payload verifies package layout, not real application startup.

<a id="maintain-the-documentation"></a>

## Build and preview documentation

Use mdBook 0.5.3, matching the docs workflow:

```bash
cargo install mdbook --version 0.5.3 --locked
mdbook build docs
mdbook serve docs --open
```

Install mdBook only if it is missing or you need to match the CI version. `build` writes generated HTML to `docs/book/`; do not edit it. `serve` keeps a preview running until you stop it with `Ctrl+C`.

Check the changed pages in the preview, including navigation, tables, code blocks and links. When moving a section, update incoming links and `SUMMARY.md` to its canonical destination. A successful book build does not check that every local or external link works or that examples are correct.

The CLI table is checked against Clap with:

```bash
cargo test --all-features --test docs_cli_contract
```

That test checks documented long-option membership and duplicates. It does not validate descriptions, defaults, option interactions or examples; compare those with the parser and relevant startup tests.
