# Changelog

All notable changes to this project will be documented in this file.

## [0.17.1] - 2026-12-29 [Changes][v0.17.1]

### Features

- **Clickable links** (#591, @cambordas): Open URLs, local file paths and Markdown links directly in terminals that support OSC 8.
- **Add directories** (#596, @srothgan): Use `/add-dir <path>` to give the running session access to another directory.
- **Context usage** (#596, @srothgan): Show what fills the context window in the Usage tab.
- **Resume warning** (#596, @srothgan): Warn when a resumed session appears to be open in another Claude Code process.
- **Usage tab** (#596, @srothgan): Show plan quota first and remove the approximate local activity card.

### Performance

- **File mentions** (#600, @srothgan): Keep startup smooth in huge folders, find top-level folders first with `@`, and keep results searchable during rescans.

### CI and Dependencies

- **Dependencies** (#592, #593, #594, #595, #596, #601, @srothgan): Upgrade the Agent SDK from `0.3.346` to `0.3.358`, raise the minimum Rust version to `1.89.0`, resolve RUSTSEC-2026-0724 and update other Rust, npm and GitHub Actions dependencies.

## [0.17.0] - 2026-12-13 [Changes][v0.17.0]

### Features

- **Queued messages** (#578, #580, @srothgan): Use `Alt+S` to interrupt and send all queued follow-ups.
- **Scrollback** (#576, @srothgan): Set the redraw limit with `--scrollback-rows` (default 1,000).
- **Permissions** (#578, @srothgan): Offer one-time approval when automatic review is unavailable.
- **Tool activity** (#578, @srothgan): Show live progress descriptions for active tools.
- **Usage** (#578, @srothgan): Show fractional quota percentages in `/usage` when available.

### Performance

- **Startup** (#563, @srothgan): Open the picker sooner and connect MCP servers in the background.
- **Rendering** (#570, #573, #576, @srothgan): Speed up typing, resizing, and streaming long code blocks.
- **Idle CPU** (#564, #573, @srothgan): Reduce wakeups and skip rescans for ignored build output.
- **Paste** (#575, @srothgan): Speed up large Windows pastes and restore bracketed paste on Unix.

### Fixes

- **Approvals** (#579, #580, #582, @srothgan): Require a fresh keypress after permission choices appear.
- **Session recovery** (#579, #581, @srothgan): Keep drafts and attachments after resets or failed session switches.
- **Background tasks** (#578, @srothgan): Restore task outcomes and durations accurately on resume.

### CI and Dependencies

- **Agent SDK** (#578, @srothgan): Upgrade from `0.3.332` to `0.3.346`.
- **Benchmarks** (#570, #572, @srothgan): Compare startup, rendering, resize, and input latency in CI.

## [0.16.4] - 2026-11-30 [Changes][v0.16.4]

### Features

- **MCP hooks** (#559, @srothgan): Add MCP hook failure-policy settings.

### Fixes

- **Tool results** (#559, @srothgan): Preserve plugin-rewritten output in live sessions, restored history, and Markdown exports.
- **Session controls and startup** (#559, @srothgan): Show applied permission modes, startup warnings, and actionable initialization failures.

### CI and Dependencies

- **Agent SDK** (#559, @srothgan): Upgrade Agent SDK from `0.3.323` to `0.3.332`.

## [0.16.3] - 2026-11-13 [Changes][v0.16.3]

### Features

- **Fable 5.2 and Agent SDK migration** (#544, @srothgan): Upgrade Agent SDK from `0.3.311` to `0.3.323` with Fable 5.2 support and improved question handling and permission controls.

### Fixes

- **Workflow reliability** (#546, @srothgan): Fix draft and attachment loss, terminal recovery, clipped dialogs, incomplete tool results, background updates, and diagnostic file handling.
- **Linux keyboard shortcuts** (#534, @cambordas): Recognize Shift+Enter and Ctrl+Enter separately from Enter in supported Linux terminals.

### CI and Dependencies

- **Test suite overhaul** (#546, @srothgan): Replace weak and overlapping tests across Rust, the bridge, and native terminals with workflow coverage for command delivery, persistence, rendering, recovery, and session isolation.

## [0.16.2] - 2026-10-27 [Changes][v0.16.2]

### Features

- **Usage view** (#531, @srothgan): Add usage recommendations, keyboard scrolling, and clearer formatting to `/usage`.

### Fixes

- **Context usage** (#508, @srothgan): Refresh context usage every five seconds during active turns.

### Documentation

- **Manual and demo** (#508, #509, @srothgan): Reorganize user and maintainer guides, expand feature documentation, and refresh the demo.

### CI and Dependencies

- **Agent SDK** (#531, @srothgan): Upgrade Agent SDK from `0.3.302` to `0.3.311`.
- **Security updates** (#510, #527, #528, @srothgan): Update `hono`, `rustls-webpki`, `zod`, `body-parser`, `ip-address`, and `fast-uri`.
- **npm workspace** (#528, @srothgan): Install root and bridge dependencies with one root `npm ci` and a shared lockfile.
- **Regression coverage** (#512, @srothgan): Expand permission delivery and cancellation coverage and stabilize the hidden-footer subagent test.

## [0.16.1] - 2026-10-19 [Changes][v0.16.1]

### Fixes

- **Tool output** (#500, @srothgan): Show actual shell, subagent, web, and plan results consistently before and after terminal resizing.
- **Tool preview performance** (#501, @srothgan): Reduce rendering stalls in tool previews with long output lines.
- **Turn errors** (#505, @srothgan): Show consistent errors for every failed reply, keep rate-limited input editable, and preserve the composer background.

### Refactor

- **SDK and tool cleanup** (#505, @srothgan): Consolidate duplicate SDK types and tool-state logic, and remove unused task tracking and cached error messages.

### CI and Dependencies

- **Dependency updates** (#502, #503, #504, @dependabot): Update `arboard` to `3.7.0`, `serde_json` to `1.0.154`, `tokio` to `1.53.3`, CodeQL action pins, and `actions/github-script` to `9.0.0`.

## [0.16.0] - 2026-10-18 [Changes][v0.16.0]

A special thank-you to Ayush Sharma ([@ayush5harma](https://github.com/ayush5harma)) for his work and contributions. He has been the leading motivator behind this release, with his issues and ideas driving most of the work in 0.16.0.

### Features

- **Background automatic updates** (#437, @srothgan): Install automatic updates in the background after exit, and show a warning at startup when the last one failed.
- **Session name in Status** (#445, @ayush5harma): Show the live session name in the Status tab.
- **Fullscreen Git diff viewer** (#476, @srothgan): Add `/diff` with HEAD, staged, and unstaged comparisons, a file tree, and full file contents. Fixes #467.
- **Fullscreen session picker** (#477, @srothgan): Replace `/resume` arguments with a searchable fullscreen picker, retain direct resume through `claude-rs resume <session_id>`, and show saved commands readably without internal fork points. Fixes #468.
- **Chat layout** (#478, #480, @srothgan): Show sent messages as full-width cards marked with the composer prompt glyph, and group assistant text and tools under one response marker.
- **Welcome animation** (#479, @ayush5harma): Animate the welcome crab while the first session connects.
- **Configurable footer** (#481, #485, #493, @srothgan, @ayush5harma): Add a single-row footer with per-field visibility, alignment, order, colors, and a running-subagent count, and apply the saved layout from startup. Fixes #466, #482.
- **Mode and effort shortcuts** (#486, @srothgan): Add Shift+Left and Shift+Right to change permission mode and Shift+Up and Shift+Down to change effort. Fixes #483.
- **Skills and styles reload** (#487, @ayush5harma): Add `/reload` to reload skills and output styles in the active session. Fixes #464.
- **Conversation export** (#491, @ayush5harma): Add `/export [path]` to save session history as Markdown without overwriting existing files. Fixes #465.
- **Session launch flags** (#492, @ayush5harma): Add session naming and forking, extra directories, settings and MCP configuration, and system prompt replacement or extension from text or files. Fixes #462.
- **Subagents view** (#493, #496, @ayush5harma, @srothgan): Add fullscreen `/agents` with live status, ancestry, stop controls, saved-response previews, and refreshable transcripts, and restore saved nested subagents without marking historical runs as active. Fixes #439.
- **Bridge and hook diagnostics** (#494, @ayush5harma): Record bridge and SDK warnings and errors in the default log and show hook failures in the transcript. Fixes #463.
- **Agent SDK migration** (#496, @srothgan): Upgrade Agent SDK from `0.3.288` to `0.3.302`, add session-local plugin folders, typed MCP forms, hook failure policies, `idleCompaction`, `CLAUDE_RS_CONFIG_DIR`, and scheduler and notification timestamps, and correct startup, authentication, and extra-usage errors. Fixes #421.

### Fixes

- **Local command replies** (#444, @ayush5harma): Show missing replies to commands handled locally by Claude Code, including `/rename`, `/color`, and `/context`.
- **Markdown and tool previews** (#478, #484, @srothgan): Preserve fenced code, streamed tables, nested lists, and full-file indentation, show numbered file source in Read previews, and retain shell output colors. Fixes #461.
- **Status tab rename** (#488, @ayush5harma): Keep renaming unavailable until the session is saved and retain the draft when a rename fails. Fixes #469.
- **Path arguments** (#489, @ayush5harma): Stop invalid `--dir` and `--bridge-script` paths from reaching the trust prompt or failing as a bridge spawn error. Fixes #472.
- **Trust prompt directory** (#490, @ayush5harma): Show the directory that the trust prompt will trust. Fixes #473.
- **Read and replay performance** (#495, #497, @srothgan): Reduce long stalls during large file reads, session resume, and terminal resizing, stop startup history purges, and add Read preview timing diagnostics and updated source-build instructions.
- **Markdown lists and tables** (#498, @srothgan): Keep text following a list at the normal column and display tables with borders and wrapped cells.

### Documentation

- **Contribution requirements** (#470, @srothgan): Require an issue and maintainer scope agreement before implementation or pull requests.

### CI and Dependencies

- **Dependency updates** (#448, #449, #450, #451, #470, #484, @srothgan, @dependabot): Bump `rustls` to `0.23.46`, `zip` to `9.0.4`, and `tokio` to `1.53.2`, remove `ansi-to-tui`, and update bridge dev dependencies, `jscpd`, and GitHub Actions pins.
- **Bridge test coverage** (#471, @ayush5harma): Run the top-level bridge test files in CI. Fixes #446.
- **Issue triage automation** (#474, @srothgan): Add the `Issue Triage` workflow with `/triaged` and `/duplicate` commands.

## [0.15.2] - 2026-10-08 [Changes][v0.15.2]

### Fixes

- **Clipboard image paste on macOS and Linux** (#432, @freddysae0): Attach clipboard images with Ctrl+V on macOS and Linux. Fixes #431.
- **Clipboard image paste on Wayland** (#435, @srothgan): Attach clipboard images with Ctrl+V in Wayland sessions without XWayland. Fixes #385.
- **Session connect with large configurations** (#434, @freddysae0): Stop sessions from failing to connect when the Claude Code configuration has many plugins or MCP servers. Fixes #433.

### CI and Dependencies

- **Clipboard paste coverage** (#435, @srothgan): Add workflow, encoder, and PTY tests for Ctrl+V image paste, and run the system clipboard test on the Linux, macOS, and Windows runners.

## [0.15.1] - 2026-10-06 [Changes][v0.15.1]

### Fixes

- **Resumed session history** (#426, @srothgan): Restore the full conversation when resuming a compacted session, and hide internal task notifications and compact summaries in resumed history.
- **Background tools** (#426, @srothgan): Keep background tool cards in launch order with one linked result per finished task, keep their controls usable across turns, resize, and resume, and stream the reply that follows a finished task under one Claude label.
- **Scrollback across resizes** (#422, @srothgan): Stop losing transcript rows from terminal scrollback after resizing, zooming, or resizing in reading mode.
- **Exit redraw** (#426, @srothgan): Stop replaying the transcript into scrollback on exit.
- **Tool titles** (#426, @srothgan): Show shell command titles literally instead of as Markdown, and stop re-rendering unchanged tool titles during animation and resize.
- **Installer interruption** (#422, @srothgan): Stop a repeated Ctrl-C from cutting off installer cleanup.

### CI and Dependencies

- **Terminal and installer test stability** (#422, #424, #426, @srothgan): Stop intermittent failures in the PTY, settings, installer prompt, update-check, and unit diagnostics tests.
- **Resume and background task coverage** (#426, @srothgan): Add bridge resume-history tests and PTY tests for background tools, shutdown, and scrollback.
- **Cargo build jobs** (#422, @srothgan): Limit Cargo to one compilation job through `.cargo/config.toml`.

## [0.15.0] - 2026-10-04 [Changes][v0.15.0]

### Features

- **SDK-resolved settings and rebuilt `/config`** (#415, @srothgan): Rebuild `/config` on SDK settings with per-scope save and reset, searchable panes, and editors for hooks, permission rules, sandbox, memory, workflows, and worktrees. Add `/memory`, `/permissions`, `/sandbox`, and `/hooks` to open the matching pane.
- **Session and presentation controls** (#415, @srothgan): Add `/thinking`, `/copy`, `/effort reset`, and `/fast [on|off]`, plus settings for default effort, default agent, message timestamps, Auto-scroll, and reduced motion.
- **Notifications, automatic updates, and question timeout** (#415, @srothgan): Add per-category notification toggles, a Notification method setting, an Automatic updates preference (default Off), and a Question timeout setting.
- **Startup flags and initial prompt** (#413, @srothgan): Add an initial prompt argument, `--resume [ID]`, `--continue`, and session-only `--model`, `--effort`, `--permission-mode`, and `--agent`.
- **Shell completions and man pages** (#413, @srothgan): Add `claude-rs completions <shell>` for Bash, Zsh, Fish, PowerShell, and Elvish, and `claude-rs man <dir>`.
- **Agent SDK 0.3.288 migration** (#414, @srothgan): Upgrade to Agent SDK `0.3.288` and update tool cards when detached web calls finish in a later turn.
- **Installer prompts and cleanup** (#414, @srothgan): Add single-key `y`/`n` prompts, consistent progress output, and optional cleanup of other script and npm installations.

### Fixes

- **Inline resize crash** (#408, @srothgan): Stop the app from exiting when the terminal grows during a streamed reply. Fixes #407.
- **`CLAUDE_CONFIG_DIR` profile paths** (#408, @srothgan): Honor `CLAUDE_CONFIG_DIR` for user settings, workspace trust, and file credentials.
- **User message paragraph spacing** (#409, @srothgan): Keep blank lines between paragraphs in submitted user messages.
- **Draft and input preservation** (#410, @srothgan): Stop losing unsent drafts, attachments, and typed input on send failures, turn errors, resize, paste, and authentication.
- **Edit diff line numbers** (#412, @srothgan): Show file line numbers in completed Edit diffs instead of counting from 1.

### Removed

- **Legacy commands** (#415, @srothgan): Remove `/1m-context` and `/opus-version`.
- **Perf telemetry** (#411, @srothgan): Remove the `perf` Cargo feature and the `--enable-perf`, `--perf-log`, and `--perf-append` flags. Debug bundles now use manifest schema `claude-rs-debug-bundle/v2`.

### Documentation

- **Design history and performance claims** (#406, @srothgan): Link the article on the 0.12.0 move to inline rendering and note that no benchmark against the stock interface exists yet.
- **CLI dependencies and feature overview** (#413, @srothgan): Document which operations need a separately installed `claude` command and which stock interface features are unavailable.
- **Settings reference and agent instructions** (#415, @srothgan): Restructure the settings and architecture pages and move personal agent instructions to an untracked `PERSONAL.md`.

### Release and Packaging

- **Bundled manuals** (#413, @srothgan): Ship man pages in Unix install archives and install them with the script installer.

### CI and Dependencies

- **Real-terminal regression suite** (#408, #410, @srothgan): Add PTY tests of the real binary, required on Ubuntu, Windows, and macOS.
- **Cross-platform Clippy and installer checks** (#414, #415, @srothgan): Run Clippy on Ubuntu, Windows, and macOS and add installer regression tests to the PR workflow.
- **New dependencies** (#413, #415, @srothgan): Add `clap_complete`, `clap_mangen`, `chrono`, `chrono-tz`, and `sys-locale`.

## [0.14.9] - 2026-10-01 [Changes][v0.14.9]

### Features

- **Installer release advisories** (#405, @srothgan): Warn during script installs when the selected release has a known issue.

### Fixes

- **Slash command submission** (#405, @srothgan): Make Enter complete and submit slash commands with or without arguments. Affects 0.12.0 through 0.14.8.
- **Slash command completion** (#405, @srothgan): Rank exact matches first and keep SDK commands available after `/clear`.

## [0.14.8] - 2026-10-01 [Changes][v0.14.8]

### Features

- **Opus 5.5, Sonnet 5.5, and Agent SDK 0.3.286 migration** (#403, @srothgan): Upgrade to Agent SDK `0.3.286`, add Opus 5.5 and Sonnet 5.5 support, and handle slash command aliases, SDK conversation resets, plugin load failure notices, and Artifact pin state.
- **`/btw` side questions** (#403, @srothgan): Ask side questions with `/btw <question>` without interrupting the active turn, queueing up to ten.
- **`/ultracode` session controls** (#403, @srothgan): Toggle and inspect Ultracode with `/ultracode on`, `off`, and `status`, keep it active across effort changes, and show a purple footer label only while it is effective.
- **Composer input surface** (#392, @srothgan): Give the composer the user-message background with one-cell padding on every side.

### Fixes

- **Actionable startup failures** (#403, @srothgan): Map every SDK startup failure reason to an actionable message, suppress duplicate failures, and keep the composer input recoverable.
- **Bridge spawn diagnostics** (#393, @srothgan): Preserve the OS error in the bridge spawn failure chain and remove the exec race behind the flaky bridge spawn test.

### Documentation

- **GitHub Sponsors** (#402, @srothgan): Add the repository Sponsor button and document sponsorship tiers and placement policy on the governance page.
- **Shared agent instructions** (#403, @srothgan): Track `AGENTS.md` and add a `CLAUDE.md` that imports it.

### CI and Dependencies

- **rustls security update** (#393, @srothgan): Bump `rustls` to `0.23.45` to clear RUSTSEC-2026-0285 while keeping the `1.88.0` MSRV.

## [0.14.7] - 2026-09-13 [Changes][v0.14.7]

### Features

- **Agent SDK 0.3.270 migration** (#378, @srothgan): Upgrade to Agent SDK `0.3.270`, honor permission safety hints and SDK-controlled Task and Todo availability, hold cache-invalidating plugin reloads behind explicit confirmation, and render staged writes, project memory, and expanded Artifact metadata.

### Fixes

- **Prompt suggestion lifecycle** (#377, @srothgan): Clear the SDK prompt suggestion only after a prompt is dispatched or queued, so local slash commands, rejected submissions, and send failures keep it visible.

## [0.14.6] - 2026-09-02 [Changes][v0.14.6]

### Features

- **Active-turn message queue** (#363, @srothgan): Upgrade to Agent SDK `0.3.258` and queue up to ten messages with correlated chat insertion.

### Fixes

- **Responsive startup and file indexing** (#352, @srothgan): Keep the composer editable while connecting, defer sends until the session is ready, and run one bounded post-connection file index.
- **Welcome overview wrapping** (#351, @srothgan): Align wrapped tips and metadata beneath their values and hide Ferris on narrow terminals.

## [0.14.5] - 2026-08-23 [Changes][v0.14.5]

### Features

- **Agent SDK and Bun migration** (#349, @srothgan): Upgrade to Agent SDK `0.3.239` and Bun `1.4.0`, render SDK-owned `/context`, and expand task and Artifact compatibility.

### Documentation

- **Animated README demo** (#348, @srothgan): Replace the static banner with a reproducible terminal recording that highlights Claude Code Rust's terminal improvements.

## [0.14.4] - 2026-08-13 [Changes][v0.14.4]

### Features

- **Claude Agent SDK 0.3.227 migration** (#338, @srothgan): Add guarded resume-at, structured usage, cross-session message provenance, and current SDK metadata support.
- **Active-turn commands** (#339, @srothgan): Allow safe commands during active turns and preserve blocked drafts instead of cancelling the turn.
- **Latest-message recall** (#340, @srothgan): Recall the latest user message with Up when the chat input is empty, while preserving normal multiline cursor movement.

### Fixes

- **Reliable TUI shutdown** (#341, @srothgan): Close fullscreen views without interrupting active turns, support forced cleanup, restore terminal state, and preserve resume guidance.

## [0.14.3] - 2026-08-01 [Changes][v0.14.3]

### Features

- **Installer download progress** (#312, @srothgan): Stream release downloads with reliable retries, fixed-width progress bars, and optional transfer diagnostics.
- **Skill tool rendering** (#318, @srothgan): Show Skill calls with a dedicated icon, readable names, compact arguments, and no redundant launch output.
- **Image read confirmations** (#319, @srothgan): Replace image payloads with compact filename confirmations while preserving Read titles and errors.

### Fixes

- **Runtime and tooling hardening** (#317, @srothgan): Add privacy-minimized diagnostics, preserve resume hints, prevent phantom tool progress, and align dependency checks with release targets.
- **Compaction lifecycle** (#320, @srothgan): Unify compaction state, surface failures, and prevent duplicate indicators and completion notices.

## [0.14.2] - 2026-07-26 [Changes][v0.14.2]

### Features

- **Readline line-stepping** (#305, @srothgan): Make `Ctrl+A`/`Ctrl+E` move to the line start/end, then step to the previous/next logical line on repeat.
- **Live fast-mode control** (#309, @srothgan): Make `/fast` control the active SDK session with capability checks and synchronized state.
- **Opus 5 and Claude Agent SDK 0.3.220 migration** (#310, @srothgan): Add Opus 5 support, preserve rejected and cancelled tool outcomes, warn on partial rewinds, and surface detached Skills, fast-mode failures, and Artifact live subscriptions.

### Fixes

- **Lifecycle and bridge hardening** (#309, @srothgan): Enforce session-authoritative state, prevent idle event-loop spin, serialize and bound bridge traffic, and give MCP monitoring and shutdown explicit ownership.

### Release and Packaging

- **Claude CLI installer warning** (#311, @srothgan): Warn when `claude` is missing from `PATH` and link to the Claude Code install guide without blocking `claude-rs` installation.

## [0.14.1] - 2026-07-18 [Changes][v0.14.1]

### Documentation

- **Manual restructure** (#282, @srothgan): Split installation into end-user install, development, and troubleshooting pages, document `/agent`, restore the conduct report contact in the issue chooser, and add tests keeping the slash command and CLI tables in sync with the code.

### Release and Packaging

- **Installer progress and idempotency** (#281, @srothgan): Add inline installer progress across PowerShell, macOS, and Linux while keeping CI output plain, and make same-version reinstalls a prompted opt-in with `--yes`/`-Yes` approval.

### CI and Dependencies

- **Claude Agent SDK update** (#285, @srothgan): Bump the bundled bridge to Agent SDK `0.3.214`, preserve subagent model routes, retry and Bash timeout state, keep Grep and Artifact output accurate, and disable new review-dependent tools until the TUI can present them safely.

## [0.14.0] - 2026-07-12 [Changes][v0.14.0]

### Features

- **In-chat usage limits** (#270, @srothgan): Add `/limits` to print recent 5-hour, 7-day, and extra-credit usage into the chat from the existing usage snapshot/refresh pipeline, including a loading message for stale data and a concise refresh failure message while keeping `/usage` as the fullscreen Usage tab.
- **Native textarea cursor** (#268, @srothgan): Use `tui-textarea-2` native cursor positioning for the chat composer, hide the textarea-drawn cursor, and restore terminal cursor shape when leaving chat surfaces.
- **Startup update screen** (#264, @srothgan): Show available updates in a startup screen with install, skip, and release-notes actions.

### Fixes

- **Inline cursor tracking** (#266, @srothgan): Avoid Unix/macOS live-loop DSR cursor reads in inline chat by using tracked cursor state for the ratatui viewport and invalidating cached seeds after external terminal ownership boundaries.
- **Markdown list rendering** (#263, @srothgan): Keep streamed inline Markdown handoffs mutable only until delimiters resolve, let stable scrollback advance after resolved blocks, and preserve fenced code layout when code lines look like Markdown list items.

### Documentation

- **Governance and source install docs** (#262, @srothgan): Document repository release controls and clarify source-build auth/runtime setup.
- **Private conduct reporting** (@srothgan): Add a dedicated private contact for code of conduct reports and keep security advisories focused on vulnerability disclosure.

### Maintenance

- **Repository health cleanup** (#262, @srothgan): Consolidate duplicated UI rendering helpers, add Rust SPDX headers, and remove stale TODO/header noise.

### Release and Packaging

- **Install scripts** (#259, #267, @srothgan): Add macOS/Linux and Windows install scripts that install from GitHub Releases without requiring npm, Node.js, or Bun on the user's machine, and preserve the detected install method for in-app updates.
- **Release script phases** (#260, @srothgan): Reorganize release tooling scripts into phase directories, add shared repository-root resolution, and expand PR validation for install archives and public installers.
- **Windows npm mock smoke** (#262, @srothgan): Make local Windows mock package smoke tests use spawnable binaries and isolated npm cache state.

### CI and Dependencies

- **Duplicate-code gate** (#262, @srothgan): Add PR jscpd thresholds with a 1% warning, 2% failure, and `pr-gate` enforcement.
- **Advisory and tooling updates** (#262, @srothgan): Refresh dependency advisory/tooling locks and remove resolved cargo-deny advisory ignores.
- **Claude Agent SDK update** (#272, @srothgan): Bump the bundled bridge packages to Agent SDK `0.3.207`, preserve new task metadata and terminal reason values, normalize the new permission-mode alias, and remove the unmatched mouse-capture restore action.
- **Release skip on unchanged version** (#269, @srothgan): Skip the release workflow with a green no-op when a `Cargo.toml` push leaves the crate version unchanged.

## [0.13.4] - 2026-07-06 [Changes][v0.13.4]

### Features

- **Bundled Bun bridge runtime** (#245, @srothgan): Ship a private Bun runtime in each platform npm package so the Agent SDK bridge no longer needs a separately installed Node runtime to run.

### CI and Dependencies

- **Node 24 maintainer floor** (#254, @srothgan): Raise root and Agent SDK npm engine metadata to Node 24 for source-build tooling.

## [0.13.3] - 2026-07-04 [Changes][v0.13.3]

### Features

- **ARM64 npm binaries** (#243, @srothgan): Add Linux arm64 glibc and Windows arm64 MSVC platform packages to the npm release flow.

### Fixes

- **File mention completion** (#242, @srothgan): Let `Tab` commit selected or literal `@` file mentions with quoted paths and cleaner autocomplete boundaries.
- **Release publication targeting** (#238, #239, @srothgan): Verify reusable-workflow attestations and pin GitHub Release publishing to the target repository.

### Release and Packaging

- **Platform package READMEs** (@srothgan): Generate concise platform-specific npm READMEs with version, install, target, and platform details.
- **Dependency declarations** (#240, @srothgan): Remove redundant direct npm dependencies while keeping runtime installs unchanged.

## [0.13.2] - 2026-07-03 [Changes][v0.13.2]

### Features

- **Supportability commands** (#235, @srothgan): Add `claude-rs doctor`, `logs`, redacted debug bundles, crash and bridge failure reports, and read-only redacted config inspection/export commands for installation and runtime diagnostics.

### Release and Packaging

- **Platform npm packages** (#232, @srothgan): Replace the install-time GitHub Release downloader with a root launcher plus platform-specific optional npm packages for macOS arm64/x64, Linux x64 glibc, and Windows x64 MSVC.
- **Trusted Publishing release flow** (#232, @srothgan): Publish platform packages before the root package from a protected `npm-release` environment, with package-content manifests, checksums, provenance, and binary attestations.
- **Package validation** (#232, @srothgan): Add generated package assembly, package layout verification, and tarball smoke tests so release candidates and npm releases validate the installed launcher and platform binary layout before publishing.
- **Release publication guardrail** (#233, #236, @srothgan): Create the GitHub Release as a draft, publish npm platform and root packages from explicit local tarball paths, then publish the GitHub Release only after npm publication succeeds.

### Testing

- **Bridge contract coverage** (#234, @srothgan): Add Node-side NDJSON bridge contract tests and Rust-side bridge lifecycle failure coverage without requiring Claude credentials.
- **Direct binary smoke checks** (#234, #236, @srothgan): Validate release binary startup with `--version` and `--help` across supported platforms outside the npm package smoke path.

### CI and Supply Chain

- **Cargo Deny policy** (#236, @srothgan): Add `deny.toml` and enforce Cargo dependency policy for advisories, licenses, duplicate-crate policy, and allowed sources.
- **Workflow consolidation** (#236, @srothgan): Replace the broad PR workflow set with `pr-gate`, separate PR title lint, reusable Agent SDK and release build workflows, scheduled deep checks, and dependency monitoring.
- **Workflow action pinning** (#236, @srothgan): Pin external GitHub Actions to full commit SHAs and align repository rules with the new required status checks.

### Maintenance

- **Focused app state modules** (#231, @srothgan): Split app state, runtime session, startup, turn, transcript, and SDK inventory bookkeeping into focused modules while preserving public behavior.

### Documentation

- **Install architecture** (#232, @srothgan): Document the optional-dependency install model, platform package troubleshooting, source-build bridge behavior, and release invariants for contributors.
- **Diagnostics and security docs** (#235, #236, @srothgan): Document supportability commands, redacted config exports, current repository security controls, and the paused Agent SDK billing change.

### Notes

- `0.13.1` was skipped before npm publication after a failed release workflow. No `0.13.1` npm packages were published.

## [0.13.0] - 2026-07-02 [Changes][v0.13.0]

### Features

- **Fable 5 and Claude Agent SDK 0.3.198 migration** (#229, @srothgan): Make Fable 5 the default model alias, preserve resolved model IDs from the SDK catalog, and refresh bridge metadata handling for current models, MCP request timeouts, and newer SDK status fields.
- **Separate model and thinking effort config dialogs** (#229, @srothgan): Split the combined `/config` model and effort picker into independent dialogs, keep effort choices filtered by the selected model, and explain the model-dependent effort behavior only in the effort dialog.
- **Mention file autocomplete** (#226, @srothgan): Move `@` file matching off the UI path, support raw indexed file and folder mentions with spaces, preserve whole-mention replacement boundaries, and rank shallow project paths ahead of deep dependency matches unless the query explicitly targets the deep path.
- **Atomic input placeholders** (#227, @srothgan): Treat image badges and pasted-text placeholders as shared textarea atoms, keeping cursor movement, deletion, undo/redo, image attachment state, and paste expansion aligned through `tui-textarea-2` `0.12.0` atomic range support.
- **Question and list rendering** (#228, @srothgan): Render markdown lists with indentation instead of injected blank gaps, and show `AskUserQuestion` answers as structured results with selected options, descriptions, previews, and notes.

### Documentation

- **README banner** (#217, @srothgan): Add a project screenshot banner to the README.

### Fixes

- **SDK metadata and MCP preservation** (#229, @srothgan): Preserve MCP `request_timeout_ms` through status display, diagnostics, and dynamic server removal, and keep app-owned slash commands from being duplicated by SDK command snapshots.
- **Inline chat resize transactions** (#217, @srothgan): Treat terminal size as a draw-transaction snapshot, recover from mid-draw resizes with purge/replay, and clip stale inline viewport geometry before owned-region clears.
- **Streaming markdown tables** (#226, @srothgan): Preserve table rendering across streamed cache splits so partial assistant updates do not corrupt table layout.

### Maintenance

- **Dead test helper cleanup** (#228, @srothgan): Remove stale test-only helpers that kept old production paths alive only through tests.
- **Social discoverability** (#219, @srothgan): Add Open Graph and Twitter Card meta tags with a social preview image to the docs site, and expand the npm package keywords to mirror the repo topics.

### CI and Dependencies

- **Workflow permission hardening** (#229, @srothgan): Declare least-privilege GitHub Actions permissions for CI, audit, commit-lint, release dry-run, and Agent SDK workflows to resolve CodeQL code scanning alerts.
- **Claude Agent SDK update** (#229, @srothgan): Bump `@anthropic-ai/claude-agent-sdk` to `0.3.198` in the root package and bundled bridge package locks.
- **CodeQL scanning** (#228, @srothgan): Add a CodeQL workflow for repository code scanning.
- **quinn-proto advisory fix** (#220, @srothgan): Bump `quinn-proto` to `0.11.15` for `RUSTSEC-2026-0185` (remote memory exhaustion from unbounded out-of-order stream reassembly).
- **Security Audit workflow resilience** (#220, @srothgan): Mark the `cargo audit` step `continue-on-error` so newly published advisories still report and file a tracking issue without failing the scheduled Security Audit run.
- **Dependency updates** (#221, #222, #224, #223): Bump `uuid` to `1.23.4`, `anyhow` to `1.0.103`, `tui-markdown` to `0.3.8`, and `knip` to `6.23.0` in `agent-sdk`.

## [0.12.4] - 2026-06-26 [Changes][v0.12.4]

### Features

- **Claude Agent SDK 0.3.193 migration** (#212, @srothgan): Refresh the bridge for the current SDK, add `/rewind` with conversation and code restore modes, render MCP resource directory listings, and surface new SDK system notices, rate-limit credit metadata, and SDK-created resume sessions.
- **Deterministic Read syntax highlighting** (#210, @srothgan): Preserve tool locations for Read output, add broader syntax coverage, and render a brighter dark-terminal theme with a dim line-number gutter.

### Fixes

- **Inline viewport bottom growth** (#214, @srothgan): Scroll the terminal before autocomplete and composer expansion at the screen bottom so handed-off transcript rows are pushed up instead of overwritten.
- **Runtime resize and notice hardening** (#211, @srothgan): Prevent notice migration and terminal row-range panics, preserve resize replay repaint requests, and clamp inline geometry after terminal shrinks.

### Maintenance

- **Production module split** (#215, @srothgan): Move inline module tests into sibling files and split keymap, agent model, app state, plugins, config, and MCP config code into focused child modules while preserving facade exports.

### CI and Dependencies

- **Dependabot and Agent SDK monitor cleanup** (#201, #207, @srothgan): Add npm version updates for root and bridge packages, make the SDK monitor the single Agent SDK update path, bump the bridge TypeScript toolchain, and clear Hono advisories.
- **Dependency updates** (#196, #197, #198, #199, #200): Bump `which` to `8.0.4`, `ratatui` to `0.30.2`, `time` to `0.3.51`, `hono` through `4.12.27`, and `rand` to `0.8.6`.
- **Workflow action bump** (#195): Bump `actions/checkout` to `7`.

## [0.12.3] - 2026-06-16 [Changes][v0.12.3]

### Documentation

- **Agent SDK billing notice** (@srothgan): Anthropic paused the Agent SDK credit change documented in (#165, @srothgan); SDK usage still draws from normal Claude subscription limits. Shrink the README warning to a compact note linking the [support article](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan).

### Fixes

- **Startup repaint and PowerShell rendering** (#193, @srothgan): Smooth the startup repaint and fix PowerShell tool-call rendering.

### CI and Dependencies

- **SDK monitor and advisory checks** (#186, #187, @srothgan): Add an Agent SDK update monitor and advisory quality checks.
- **Rust dependency updates** (#189, #190, #191, #192): Bump `uuid` to `1.23.3`, `time` to `0.3.49`, `ignore` to `0.4.26`, and `which` to `8.0.3`.
- **Workflow action bump** (#188): Bump `actions/upload-artifact` to `7`.

## [0.12.2] - 2026-06-14 [Changes][v0.12.2]

### Features

- **Claude Agent SDK 0.3.177 migration** (#180, #182, @srothgan): Refresh the bridge for new SDK metadata, task events, dialogs, retractions, retry errors, and MCP status.
- **Opus 4.8 and effort controls** (#180, @srothgan): Add `/opus-version 4.8`, `/effort`, `xhigh`, session-only `max`, and live `/agent` switching.
- **MCP configuration management** (#180, #182, @srothgan): Add scoped server removal and track dynamic, plugin-owned, persisted, and runtime-only servers.

### UI

- **Structured SDK tool rendering** (#180, #182, @srothgan): Add readable renderers for new task, automation, workflow, MCP, search, project, artifact, and agent tool outputs.
- **MCP tool-call display** (#184, @srothgan): Show readable MCP titles with a dedicated icon while keeping raw tool names intact.
- **Config dialog overlays** (#180, @srothgan): Tighten fullscreen dialogs, confirmations, and small-screen overflow.

### Fixes

- **SDK compatibility hardening** (#180, #182, @srothgan): Normalize retry errors, overage fields, unavailable models, mirror errors, resume task replay, and MCP snapshot refresh.
- **Plugin and MCP scope accuracy** (#180, #182, @srothgan): Filter plugin lists and stale MCP servers by the scopes that are actually active.

### Diagnostics

- **Timestamped runtime logs** (#183, @srothgan): Write default diagnostics to per-run files under `logs/runtime` with bounded retention.

### Documentation

- **Commands and diagnostics manual updates** (#180, #183, @srothgan): Document `/effort`, `/opus-version 4.8`, settings behavior, and diagnostics paths.

### CI and Dependencies

- **Agent SDK package refresh** (#180, #182, @srothgan): Update the Agent SDK bridge packages and npm lockfiles.
- **Rust dependency updates** (#176, #177, #178, #179): Bump `unicode-segmentation` to `1.13.3`, `uuid` to `1.23.2`, `reqwest` to `0.13.4`, and `ratatui` to `0.30.1`.
- **Pages workflow updates** (#173, #174, #175): Bump `actions/upload-pages-artifact` to `5`, `actions/deploy-pages` to `5`, and `actions/configure-pages` to `6`.

## [0.12.1] - 2026-05-28 [Changes][v0.12.1]

### Documentation

- **mdBook manual and GitHub Pages workflow** (@srothgan): Add a repo-native manual and Pages deployment workflow.

### Fixes

- **CLI help examples** (@srothgan): Remove the invalid installed-binary `--features perf` example.

## [0.12.0] - 2026-05-21 [Changes][v0.12.0]

### Features

- **Inline terminal chat runtime** (#165, @srothgan): Replace the full-screen chat surface with inline terminal-owned rendering.
- **Resolved action-based keymap** (#166, @srothgan): Route shortcuts through semantic actions and generate help from the resolved keymap.
- **macOS modifier key support** (#159, @TomasWeisss): Support Command-key shortcuts in terminal modes.

### Fixes

- **Inline rendering stability** (#165, @srothgan): Stabilize resume, resize, fullscreen return, slash notices, and active-turn state on the inline path.
- **Tool-call and diff rendering** (#152, #165, #166, @srothgan): Preserve diff indentation, show compact change counts, uncap plan markdown, and keep concrete tool output.
- **Agent SDK bridge events** (#165, @srothgan): Suppress `ToolSearch` events, protect the packaged bridge runtime, and accept fractional API retry delays.

### UI

- **Composer hints and Help tab** (#165, #166, @srothgan): Move autocomplete into compact composer rows and Help into fullscreen config.
- **Compact inline tools and todos** (#165, @srothgan): Render todos inline and tighten standard tool body caps.

### Documentation

- **README billing and commands cleanup** (#165, @srothgan): Document Agent SDK billing changes, custom slash commands, and remove the outdated Architecture section.

### CI and Dependencies

- **Agent SDK 0.3.146 refresh** (#165, @srothgan): Update the Agent SDK bridge dependencies and package locks.
- **Rust dependency updates** (#151, #154, #155, #156, #157, #158, #160, #161, #162, #163, #164): Bump Rust dependencies and clarify the `rand` audit ignore.
- **rustls-webpki advisory fix** (#153): Bump `rustls-webpki` to `0.103.13` for `RUSTSEC-2026-0104`.

## [0.11.3] - 2026-04-19 [Changes][v0.11.3]

### Fixes

- **Plan approval Ctrl shortcuts** (@srothgan): Replace plain `y`/`n` exit-plan approvals with `Ctrl+y`/`Ctrl+n`.

## [0.11.2] - 2026-04-19 [Changes][v0.11.2]

### Features

- **Project-local Opus version controls** (#146, @srothgan): Add `/opus-version` to pin the Opus alias per project.

### Fixes

- **Model alias cleanup and Opus naming** (#146, @srothgan): Replace `Default` with the explicit `opus` alias and normalize dated Opus labels.
- **Dev versus installed bridge resolution** (#146, @srothgan): Make `cargo run` use the repo bridge and installed builds use the bundled bridge.
- **Tool-call diff rendering and scrollbar lane** (#138, @srothgan): Reserve a dedicated scrollbar column and keep diff content out of it.
- **Versioned short model names** (#139, @srothgan): Show resolved model versions in short model names.
- **Bridge script resolution precedence** (#142, @srothgan): Prefer the bundled bridge script and keep repo-local fallback debug-only.
- **Update notice warning message** (#143, @srothgan): Move upgrade hints from the footer into a warning system message.
- **Terminal ANSI output rendering** (#144, @srothgan): Preserve command-emitted ANSI colors in terminal tool output.
- **Draft-focused inline prompts** (#145, @srothgan): Keep pending prompts from stealing draft focus and move prompt handoff to `Tab`.

### CI and Dependencies

- **Agent SDK 0.2.112 refresh** (#141, @shyal): Bump `@anthropic-ai/claude-agent-sdk` to `0.2.112`, update `EXPECTED_AGENT_SDK_VERSION`, and refresh `4.7` fixtures.

## [0.11.1] - 2026-04-16 [Changes][v0.11.1]

### Features

- **Folder-local 1M context controls** (@srothgan): Add `/1m-context enable|disable|status` to persist `CLAUDE_CODE_DISABLE_1M_CONTEXT` in `.claude/settings.local.json`, preserve neighboring local env keys, surface status, and point 1M-context recovery guidance at the new folder-local fallback

## [0.11.0] - 2026-04-16 [Changes][v0.11.0]

### Features

- **Agent SDK 0.2.104 migration** (#135, @srothgan): Upgrade the bundled Claude Agent SDK from `0.2.74` to `0.2.104` across the published package and local bridge; extend the Rust and TypeScript wire contract for current-model snapshots, runtime session state, API retry updates, settings parse errors, terminal reasons, task metadata, prompt suggestions, and refreshed tool metadata
- **Live session capability synchronization** (#135, @srothgan): Reconcile current model and permission-mode support against the active SDK session instead of assuming startup-time state, and keep session/runtime status aligned through connect, resume, and turn lifecycle changes
- **Task patch updates and subagent grouping** (#135, @srothgan): Propagate incremental task patches and parent tool linkage so subagent child tool calls collapse under their root task while still surfacing focused hidden permission prompts when user input is required
- **Welcome session snapshot and rotating tips** (#135, @srothgan): Replace the welcome model badge with a lightweight snapshot showing version, subscription, cwd, and session ID, and rotate curated startup tips across sessions
- **Backgrounded tool state badges** (#135, @srothgan): Surface assistant-backgrounded Bash commands and backgrounded task state directly in tool cards and summaries

### Fixes

- **Resume ordering and runtime stability** (#135, @srothgan): Preserve resumed history turn ordering and tighten turn/session state handling so reconnects, tool updates, and completion events stay consistent
- **External API provider auth handling** (#135, @srothgan): Respect external API providers during auth validation instead of assuming the bundled Claude auth path
- **Permission and tool-result rendering cleanup** (#135, @srothgan): Normalize SDK permission display and tool-result metadata, hide redundant permission headers, and treat killed tool calls as terminal failures in transcript rendering
- **Ctrl+V paste path split** (#135, @srothgan): Make `Ctrl+V` exclusively trigger image paste while keeping normal text paste on the standard input path
- **Collapsed in-progress subagent summaries** (#135, @srothgan): Show substantially more context in collapsed in-progress subagent cards without expanding completed tool calls

### Documentation

- **Startup limitation note** (#135, @srothgan): Document the current end-to-end startup latency constraint from the upstream Claude Agent SDK runtime in `README.md`

### CI and Dependencies

- Bump `@anthropic-ai/claude-agent-sdk` from `0.2.74` to `0.2.104` in both the published package and bundled bridge (#135, @srothgan)
- Add dedicated `agent-sdk` CI for `audit`, `lint`, and `knip`, and gate audit failures on direct dependency advisories only (#135, @srothgan)
- Add `@anthropic-ai/sdk` 0.81.0, `@biomejs/biome` 2.4.12, and `knip` 6.4.1 to the bundled bridge toolchain (#135, @srothgan)

## [0.10.0] - 2026-04-11 [Changes][v0.10.0]

### Features

- **Clipboard image pasting** (#104, @shyal): Paste images with `Ctrl+V`, send them as PNG image blocks, and render renumbered inline `[Image #N]` badges in the draft
- **Live git branch tracking** (#114, @srothgan): Replace `git branch --show-current` shell-outs with in-process HEAD parsing and a filesystem watcher so the footer updates while the app stays focused
- **Terminal tab activity indicator** (#115, @srothgan): Drive the OSC 2 tab title from app state with active and idle indicators and restore the plain cwd title on shutdown
- **Resume subcommand and startup picker** (#116, @srothgan): Replace the `--resume` flag with `claude-rs resume`, add a dedicated startup picker, and cap it to recent project sessions
- **App-owned file index with live updates** (#117, @srothgan): Move `@` mention search to a shared file index with scan streaming, prewarm, and incremental watcher updates across cwd and gitignore changes

### Fixes

- **Inline turn-scoped limit notices** (#118, @srothgan): Dedup rate-limit and plan-limit notices inside the active assistant turn instead of appending duplicate trailing system rows
- **Rename watcher convergence** (#120, @srothgan): Re-scan parent subtrees on file-index rename events, handle root-level renames, and refresh the yanked `unicode-segmentation` lockfile entry

### Performance

- **Structured logging and render-path optimization** (#119, @srothgan): Standardize Rust and Agent SDK diagnostics, switch to JSON rolling logs, and cut chat hot-path cost with assembled render caching and cheaper spinner frames

### Documentation

- **Legal notice expansion** (#113, @srothgan): Clarify the project's relationship to Claude Code, the Agent SDK, Anthropic terms, and the recent source leak

### CI and Dependencies

- Bump `uuid` from 1.22.0 to 1.23.0 (#106, @dependabot)
- Bump `notify-rust` from 4.12.0 to 4.13.1 (#109, @dependabot)
- Bump `similar` from 2.7.0 to 3.0.0 (#110, @dependabot)
- Bump `tokio` from 1.50.0 to 1.51.0 (#111, @dependabot)

### Project

- **Collaboration template cleanup** (#121, @srothgan): Simplify PR and issue templates, collapse `CODEOWNERS`, and align `CONTRIBUTING.md` with the current workflow

## [0.9.0] - 2026-03-26 [Changes][v0.9.0]

### Features

- **Two-line footer replaces header** (#102): Remove the header and consolidate location, branch, mode badges, permission counts, and MCP auth hints into a two-row adaptive footer

### Fixes

- **Unified viewport geometry handling** (#101): Single geometry entry point with separate width/height semantics and tail invalidation on topology changes
- **Centralized geometry state and wrapped panel measurement** (#101): Immediate resize geometry refresh and wrapped-text measurement replacing fixed-height panel assumptions
- **Topology invalidation and batch message dirtiness** (#101): Tracked insert/remove/clear paths own tool index and terminal ref repair
- **Active turn ownership across history pruning** (#101): Keep active assistant turn out of retention drop candidates and remap ownership after pruning
- **Scroll anchor preservation** (#101): Delay anchor restore until heights are exact and preserve anchors across pruning and marker operations
- **Unified message layout model** (#101): Shared `MessageLayout` replaces split role-specific render/measure branches
- **Turn cleanup normalization** (#101): Single cleanup boundary for resume, cancel, auth-required, connection-failure, and fatal exits
- **Chat focus ownership** (#101): Rebuild focus from surviving state on transitions and render selected prompt choices in rust orange
- **Streaming invalidation and selection snapshots** (#101): Refresh selection snapshots on redraw and protect active streaming assistant in cache budgeting
- **Session state reset at authority boundaries** (#101): Scope async responses to the active session epoch and discard stale results
- **Persisted authority reconciliation** (#101): Rederive trust state from current cwd on reconnect and clear stale session identity on failure boundaries
- **Tool index rebuilds and multi-index sync** (#101): Gate scope updates on successful lookup and normalize interaction queues to prevent stale prompt drops
- **Display-width-aware copy** (#101): Slice copied text by display columns so emoji, CJK, and combining marks match visual selection
- **Esc cancel and queued submit lifecycle** (#101): Clear deferred submit on Esc and let manual cancel override auto-resubmit

### Performance

- **Offscreen row skip and wrapped-height culling** (#101): Render from the first visible message's structural offset and use exact wrapped row coverage for culling

## [0.8.4] - 2026-03-23 [Changes][v0.8.4]

### Fixes

- **Chat bottom-height drift**: Stop rendering and measuring the trailing separator row after the final chat message so auto-scroll no longer lands on a persistent empty line beneath the last Claude response; add regression tests for last-message rendering and height measurement

## [0.8.3] - 2026-03-23 [Changes][v0.8.3]

### Performance

- **Unified layout invalidation and progressive remeasure** (#98): Replace the `dirty_from` suffix watermark with per-message staleness tracking, separated prefix-sum dirtiness, and a visible-first remeasure plan; preserve scroll anchors across in-flight resize and global remeasure replacement; single-message updates do exact changed-message remeasure plus targeted prefix repair instead of invalidating the entire suffix
- **Incremental history retention accounting** (#98): Cache per-message retained-byte estimates and maintain a rolling total so retention enforcement stops rescanning the full message list every cycle; cache tool `raw_input` byte estimates to avoid repeated JSON serialization in hot paths
- **Incremental render cache budget** (#98): Replace per-frame full cache budget scans with incremental slot metadata, rolling byte totals, and a pre-sorted eviction set rebuilt only when over budget
- **Derive tool collapse state at render time** (#98): Remove per-tool `collapsed` field; `tools_collapsed` is the session-level source of truth read at render time so Ctrl+O no longer walks and mutates every tool-call block
- **Index terminal tool-call refs** (#98): Replace linear duplicate checks on terminal subscriptions with a `HashSet` membership index; route attach, detach, and rebuild through shared tracking helpers

### Dependencies

- Bump `aws-lc-sys` from 0.38.0 to 0.39.0 and `aws-lc-rs` from 1.16.1 to 1.16.2 (fixes RUSTSEC-2026-0044, RUSTSEC-2026-0048)
- Bump `rustls-webpki` from 0.103.9 to 0.103.10 (fixes RUSTSEC-2026-0049)
- Bump `pulldown-cmark` from 0.13.1 to 0.13.3 (#97)

## [0.8.2] - 2026-03-18 [Changes][v0.8.2]

### Fixes

- **Startup service status handling**: Keep startup Claude service warnings and errors as transcript messages only; status errors no longer clear the draft or block users from trying a request during partial or uneven outages

## [0.8.1] - 2026-03-18 [Changes][v0.8.1]

### Fixes

- **Startup session settings propagation**: Pass configured `model` and `defaultPermissionMode` through the SDK's top-level session startup options so new sessions start with the expected live model and permission mode instead of falling back to provisional defaults
- **Welcome banner model sync**: Keep the welcome banner and header aligned through `Connecting...`, provisional `default`, and the first authoritative model update; freeze the welcome banner once the session model is resolved while allowing the header to continue tracking live model changes
- **Claude status relevance filtering**: Query the status summary endpoint and only surface startup warnings for `Claude Code` and `Claude API`, avoiding false-positive outage banners caused by unrelated Anthropic components
- **Config cleanup**: Remove obsolete MCP callback overlay code and stale config UI expectations left behind by the MCP management changes

## [0.8.0] - 2026-03-17 [Changes][v0.8.0]

### Features

- **Agent SDK 0.2.74 migration** (#83): Upgrade from SDK 0.2.63 to 0.2.74; inline session settings replace per-flag overrides; agent progress summaries rendered in task tool-call bodies; model capability badges (adaptive thinking, fast mode, auto mode) shown in settings overlay
- **AskUserQuestion support** (#83): Dedicated question/response bridge path with horizontal and vertical option layouts; multi-select state tracking; inline annotation editing; question progress indicator; shared focus cycling infrastructure with permissions
- **MCP management tab** (#89): Live MCP server list with connection status indicators and tool counts; `/mcp` slash command; server detail overlay with context-aware actions (reconnect, toggle, authenticate, clear auth); OAuth authentication flow with browser launch and manual callback URL entry; elicitation support for URL-based and form-based modes; stale status revalidation with 30-second cooldown auto-reconnect
- **Usage tab with quota visualization** (#88, closes #87): Dual-source fetching (OAuth API first, CLI fallback); gauge bars with color-coded utilization (green/yellow/red); 5-hour, 7-day, and per-model quota windows; extra credits panel; `/usage` slash command and `r` manual refresh; 30-second TTL caching; OAuth credential expiry validation
- **Plugin management** (#85): Three-section Plugins tab (Installed, Marketplace, Marketplace Sources) with CLI-backed operations; install/enable/disable/update/uninstall actions via overlay dialogs; marketplace source add/remove with text input; MCP capability badges; `/plugins` slash command; 5-second inventory cache with background refresh
- **Status tab and /status command** (#80): Session, account, model, and settings information display; lazy account snapshot fetching via SDK; login method labels (Claude Max, API key variants); session name resolution with custom title/summary/prompt fallback chain; memory path and active setting sources display
- **Unified syntax highlighting** (#84): Replace `ansi-to-tui` with `syntect` for theme-aware coloring across shell commands, code blocks, and terminal output; ANSI escape stripping state machine; automatic raw unified diff detection and semantic coloring; language-aware code highlighting with extension-based syntax detection
- **Session management enhancements** (#83): Repository-scoped session discovery with worktree inclusion; session rename and AI-generated title actions in Status tab; text overlay for rename input with immediate visual feedback
- **Tool output metadata** (#83): Structured metadata for Bash (assistant-backgrounded badge, token-saver state), ExitPlanMode (ultraplan badge), TodoWrite (verification-needed badge), and Write/Edit (git repository labels in diff headers); MCP resource content typing with URI, MIME type, and blob saved-path hints

### Fixes

- **Paste-handled Enter suppression** (#83): Treat paste-handled Enter as fully consumed in key dispatch; prevent suppressed paste newlines from falling through to non-char cleanup; restores inline multiline paste insertion for sub-1000 character payloads
- **Bell notification fallback** (#83): Restore bell alongside desktop notifications on terminals without OSC 9 support; keep auto notification routing aligned with pre-settings behavior

### UI

- **Config tab activation helper** (#88): Centralized `activate_tab` function for consistent tab-switch behavior across `/plugins`, `/status`, `/usage`, `/mcp`, and keyboard navigation
- **Shared text input widget** (#85): Reusable `text_input_line()` and `render_text_input_field()` components used by Language, Session Rename, and Add Marketplace overlays
- **Setting stepping** (#85): Left/Right arrow editing for enum settings (Theme, Notifications, EditorMode, DefaultPermissionMode) in config view

### Performance

- **Progressive resize height recomputation** (#90): Replace synchronous full-remeasure on terminal width change with frame-budgeted progressive convergence; scroll anchor preservation across resize; per-message exactness tracking with expanding measurement frontiers around the visible window; measurement budget of max(12, viewport_height) messages and max(256, viewport_height * 8) wrapped lines per frame
- **Background file walker for mentions** (#81): Replace synchronous BFS with `ignore` crate `WalkBuilder` on a background thread; query refinement refilters from cache instead of restarting the walk; pre-computed lowercase path variants eliminate per-sort allocation; bounded channel (1024 entries) with 500-entry drain budget per tick
- **Input redraw and cache optimization** (#82): Split input versioning into cursor-only and content epochs; syntax highlighting and height measurement caches keyed on content version; key handlers return visibility signals to suppress redraws for non-visual events; Windows paste burst jitter tolerance in pending confirmation window
- **Background bash terminal detachment** (#86): Detach terminal references when Bash tools reach completed or failed state; skip polling for non-running tools; prevent late bridge progress updates from reopening finalized tools; clear execute terminal references during forced tool finalization
- **Dev/test profile tuning** (#83): Line-tables-only debug info and disabled incremental builds for faster compilation

### Licensing

- **Apache-2.0**: Switch project license from AGPL-3.0-or-later to Apache-2.0; SPDX single-line identifiers replace full header blocks across all source files

### CI and Dependencies

- Bump `@anthropic-ai/claude-agent-sdk` from 0.2.63 to 0.2.74 (#83)
- Replace `ansi-to-tui` with `syntect` 5.3.0 (#84)
- Bump `tui-textarea-2` from 0.10.1 to 0.10.2 (#82)
- Add version comparison to release dry-run workflow to skip unchanged versions (#82)

## [0.7.1] - 2026-03-12 [Changes][v0.7.1]

### Fixes

- **npm rollback for installs and releases**: Revert active package manager guidance, package scripts, and GitHub release workflows from `pnpm` back to `npm`; runtime reinstall guidance now recommends `npm install -g`
- **Leading blank row before Claude text**: Trim leading rendered blank rows before the first visible assistant text block while preserving paragraph spacing for later content
- **Deferred Enter submit stability**: Plain `Enter` now snapshots and restores the exact draft instead of mutating the input before submit, fixing hidden newline leaks when the cursor is in the middle of the text

## [0.7.0] - 2026-03-12 [Changes][v0.7.0]

### Features

- **Native `/login` and `/logout` commands** (#67): Shell out to `claude auth login`/`logout` with TUI suspend/resume; credential verification reads `~/.claude/.credentials.json` directly; skip redundant operations when already authenticated or not authenticated
- **User settings system** (#74): 14 persisted settings across three JSON files (`~/.claude/settings.json`, `<project>/.claude/settings.local.json`, `~/.claude.json`); metadata-driven two-column config view with compact narrow-terminal fallback; toggle/cycle/overlay mutation with immediate persistence
- **Workspace trust** (#74): Startup gated on per-project trust acceptance; path normalization for Windows drive letters, UNC paths, and symlinks; trust state persisted in `~/.claude.json`
- **Session launch settings** (#74): Saved preferences (model, language, permission mode, thinking mode, effort level) propagate into every new session via `SessionLaunchSettings`; available models flowed back from SDK for dynamic UI
- **Cancel-and-resubmit** (#68): Submitting while the agent is running cancels the current turn and auto-resubmits once ready; draft stays visible and editable throughout with cancellation spinner banner
- **Desktop and bell notifications** (#68, #74): `NotificationManager` tracks terminal focus via DECSET 1004; fires bell + OS-native desktop toasts on permission requests and turn completion when unfocused; channel-based delivery (disabled, bell, OSC 9, desktop) driven by user preference
- **Compaction overhaul** (#68): `/compact` keeps chat history and appends a success system message after the turn completes; input and keyboard blocked during compaction; auto-compaction clears silently without a banner
- **Cache observability** (#69): `CacheMetrics` accumulator with rate-limited structured tracing; warn-level alerts for high utilization and eviction spikes with cooldown; integration test suite covering the full stream-to-split-to-measure-to-prefix-sums pipeline
- **Unified textarea input** (#70): Replace snapshot-based input state plus shadow editor with one persistent `TextArea` as source of truth; fixes wrapped visual-row cursor navigation; `&` subagent autocomplete now eager, matching `@` and `/` behavior
- **Incremental mention search** (#74): Replace repeated full rescans with incremental BFS (400 entries/tick budget) and 4-tier ranking; `.gitignore` awareness with global, local, and nested rule support; search threshold lowered from 3 characters to 1

### Fixes

- **Permission `allow_always` persistence** (#68, #71): Synthesize persistent `addRules` fallback when the SDK omits suggestions, fixing silent degradation to one-time allow; `allow_always` fallback now persists to `localSettings`
- **Paste burst reliability** (#71): Reworked burst detection into a timing-based state machine (`Idle`/`Pending`/`Buffering`) with idle flush; retro-capture cleanup for leaked leading characters; enter suppression during and immediately after paste; CRLF normalized to LF in `insert_str`
- **Bridge `reject_once` match arm** (#68): Added missing match arm that caused spurious warning logs on every permission prompt

### UI

- **Help panel keyboard navigation** (#67): Up/Down scroll and selection for Slash Commands and Subagents tabs; dynamic visible-item computation from wrapped text heights; fixed panel height across tabs; orange highlight for selected item
- **Paragraph gap preservation** (#74): `TextBlock` state with trailing spacing metadata preserves paragraph gaps in chat rendering
- **Built-in slash entries** (#74): `/config`, `/login`, `/logout` appear in slash help and autocomplete
- **Input blocking during async commands** (#67): General `CommandPending` status with dynamic spinner text used by `/login`, `/logout`, `/mode`, `/model`, `/new-session`, `/resume`

### Performance

- **Capacity-based byte accounting** (#69): Replace heuristic message sizing with `IncrementalMarkdown::text_capacity` measurement
- **Protected-bytes tracking** (#69): Non-evictable streaming-tail blocks excluded from eviction targets in render budget enforcement
- **Layout invalidation consolidation** (#69): `InvalidationLevel` enum and `invalidate_layout` helper replace ad-hoc invalidation across event flows

### Refactoring

- **Codebase split** (#68): `ui/tool_call.rs`, `app/connect.rs`, `app/slash.rs`, `app/state.rs`, `app/events.rs` split into submodule directories (4-9 files each); `bridge.ts` split into 8 files under `bridge/`; all public APIs preserved via re-exports
- **Usage pipeline removal** (#68): Delete entire `usage_update` pipeline (bridge/usage.ts, UsageUpdate types, session/message token tracking, footer cost display) across TypeScript and Rust
- **Input state unification** (#70): Remove rebuild/sync debt from snapshot-based input; route all input reads/writes through accessor + replace flows on a single `TextArea` instance

### CI and Dependencies

- Bump `uuid` from 1.21.0 to 1.22.0 (#72)
- Bump `which` from 8.0.0 to 8.0.2 (#73)
- Switch `tui-textarea-2` from local path dependency to crates.io `0.10.1` (#70)
- Switch remaining npm command surfaces to pnpm across workflows, docs, and scripts (#74)

## [0.6.0] - 2026-03-03 [Changes][v0.6.0]

### Features

- **Agent SDK 0.2.63 migration** (#64): Upgrade from SDK 0.2.52 to 0.2.63; align bridge, wire types, and session APIs with the new SDK surface
- **Fast mode support** (#64): Wire fast mode state end-to-end from bridge to TUI; footer badge shows `FAST` or `FAST:CD` during cooldown; deduplicated state change emission
- **Rate limit updates** (#64): Parse and display rate limit events with readable user-facing summaries including overage and reset timing
- **Available agents and subagent autocomplete** (#64): Wire `available_agents_update` across bridge and rust layers; `&` ampersand autocomplete for subagents; new Subagents help tab with two-column layout
- **Session resume via SDK-native APIs** (#64): Replace legacy JSONL parsing with `resume_session` backed by `listSessions` and `getSessionMessages`; align to SDK session metadata fields
- **Interactive plan approval** (#61): Intercept `ExitPlanMode` and render structured Approve/Reject widget with arrow navigation, `y`/`n` quick shortcuts, and `allowedPrompts` display
- **Write diff capping** (#61): Truncate Write tool diffs exceeding 50 lines to head/tail window with omission marker; auto-scroll on oversized writes; plan files exempted
- **Startup service status checks** (#65): Query status.claude.com during startup; emit warning or error system messages; lock input on outage-level errors
- **Subagent thinking indicator** (#60): Debounced (1500ms) idle indicator between subagent tool calls to avoid flicker; suppress normal spinner when subagent indicator is active
- **System message severity levels** (#64): Replace `SystemWarning` with `MessageRole::System` plus Info/Warning/Error severity with matching label colors
- **Slash command output in transcript** (#64): Local slash command results now surface in assistant transcript

### Fixes

- **Context percentage formula** (#61): Exclude `output_tokens` from context calculation -- Anthropic input formula is cache_read + cache_creation + input only; context % now updates as soon as `input_tokens` arrive
- **Stale task scope cleanup** (#65): Clear `active_task_ids` on tool scope reset to prevent subagent misclassification after cancelled tasks
- **Subagent indicator false positives** (#65): Gate thinking indicator on active spinner state to prevent false idle rendering
- **SDK rejection sanitization** (#65): Harden bridge rejection replacement with exact and known-prefix matching only on failed tool results
- **Saturating coordinate math** (#65): Use saturating arithmetic for header, input, autocomplete, and todo padding to prevent overflow panics

### UI

- **Footer module extraction** (#61): Move all footer logic into dedicated `src/ui/footer.rs`; clean up imports in `mod.rs`
- **Autocomplete stabilization** (#61): Stable popover width; shift left near right edge; UTF-8-safe case-insensitive highlight ranges
- **Help overlay improvements** (#64): Add subagents tab; move tab-switch hint into help title; rename footer hint from "Shortcuts + Commands" to "Help"

### Refactoring

- **Handler decomposition** (#61): Split large connection/event/key/slash/message handlers into smaller helpers; remove `clippy::too_many_lines` suppressions; `FocusContext` builder-style API

### CI and Dependencies

- Bump `actions/upload-artifact` from 6 to 7 (#62)
- Bump `actions/download-artifact` from 7 to 8 (#63)
- Migrate from npm `package-lock.json` to pnpm `pnpm-lock.yaml` in agent-sdk (#64)

## [0.5.1] - 2026-02-27 [Changes][v0.5.1]

### Fixes

- **Input smoothness during rapid keys**: Restore frame rendering during non-paste active key bursts by narrowing suppression to confirmed paste bursts only; preserves paste placeholder anti-flicker behavior

## [0.5.0] - 2026-02-27 [Changes][v0.5.0]

### Features

- **Paste handling overhaul** (#53): Character-count threshold (1000 chars) replaces line-count; placeholder label updated; session identity tracking prevents append across separate pastes; burst finalization scoped to newly pasted range only
- **Turn error classification** (#54): `TurnError` strings matched against known patterns (rate limit, plan limit, max turns, quota, 429); actionable recovery hint pushed as a system message in chat; unclassified errors preserve existing behavior

### Fixes

- **Typed `AppError` enum** (#54): `NodeNotFound`, `AdapterCrashed`, `AuthRequired`, `ConnectionFailed`, `SessionNotFound` variants with per-variant exit codes and user-facing messages

### Performance

- **Unified cache budgeting + LRU history retention** (#52): Single cache budget across all message blocks; LRU eviction for long sessions; reduces memory growth on extended conversations

### UI

- **Footer three-column layout**: Update hint and context percentage now render in separate right-aligned columns simultaneously instead of either-or

## [0.4.1] - 2026-02-27 [Changes][v0.4.1]

### Fixes

- **Dynamic bridge log levels** (`client.rs`): Bridge stderr lines are now routed to the correct tracing level -- `[sdk error]`/panic lines go to `error!`, `[sdk warn]` lines to `warn!`, and ordinary SDK chatter to `debug!` -- instead of unconditionally emitting `error!` for every line
- **Height cache invalidated on interruption** (`events.rs`): `TurnComplete` and `TurnError` now call `mark_message_layout_dirty` on the tail assistant message so the height cache is re-measured after a cancelled or failed turn, fixing stale layout after interruption

## [0.4.0] - 2026-02-27 [Changes][v0.4.0]

### Features

- **Agent SDK migration** (#45, closes #23): Replace `@zed-industries/claude-code-acp` with the in-repo Agent SDK bridge; align permission suggestions with SDK session/always-allow scope
- **Session resume** (#46, closes #22): `--resume` is cwd-aware and restores full transcript state; input locked while resuming; recent sessions shown in welcome context
- **Token and cost tracking** (#47, closes #21): Footer shows live `Context: XX%`; assistant turns show per-turn `(Xk tok / $X.XX)`; compaction spinner during SDK-reported compaction
- **Slash command popovers and AskUserQuestion** (#48): Variable-input slash commands show dynamic argument popovers; full `AskUserQuestion` flow with option rendering and answer propagation

### Fixes

- **TodoWrite flicker** (#45): Ignore transient payloads without a todos array so the list no longer clears and reappears mid-turn
- **Failed Bash rendering** (#45): Compress failed tool output to a single exit-code summary line instead of the full stderr dump
- **Ctrl+C determinism** (#46): Copy only when selection is non-empty and clear it after; otherwise quit
- **Submission pipeline** (#47): Single queue gate for submissions; cancel active turn before dispatching queued action; wait for turn-settle before ready
- **Persisted tool-result normalization** (#48): Strip leading box-drawing prefixes from tool result summaries

### Performance

- **Streaming frame cost** (#49): Generation-keyed tool call measurement cache with O(1) fast path; terminal output delta-append; skip invalidation for no-op updates

### Internal

- Agent SDK bridge modularized into focused modules (`commands.ts`, `tooling.ts`, `permissions.ts`, `usage.ts`, `history.ts`, `auth.ts`, `shared.ts`) (#48)
- Perf instrumentation markers for key invalidation, measurement, and snapshot paths (#49)

## [0.3.0] - 2026-02-25 [Changes][v0.3.0]

### Features

- **Startup update check** (#30): Non-blocking check via GitHub Releases API with 24h cache, footer hint, `Ctrl+U` dismiss, `--no-update-check` / `CLAUDE_RUST_NO_UPDATE_CHECK=1` opt-out
- **Shortcuts during connecting** (#38): Navigation and help shortcuts work while ACP adapter connects; input keys remain blocked
- **Global Ctrl+Q quit** (#38): Safe quit available in all states including connecting and error
- **Input height API and word wrapping** (#40): Adopt tui-textarea-2 v0.10 `TextArea::measure()` for input sizing, switch to `WrapMode::WordOrGlyph`, remove custom `InputWrapCache` plumbing

### Fixes

- **Height cache recalculation** (#39): Track dirty message index and re-measure non-tail messages when content or tool blocks change
- **Error state and input locking** (#39): Connection and turn failures surface immediately with quit hint; input blocked during connecting/error
- **Scroll clamp after permission collapse** (#39): Clamp overscroll when content shrinks; ease scroll position for smooth settling; consume Up/Down with single pending permission
- **Permission shortcut reliability** (#29): `Ctrl+Y/A/N` work globally while prompts are pending with fallback option matching
- **Tool-call error rendering** (#29): Improved error handling with raw_output fallback and cleaner failed-call display

### CI and Dependencies

- Bump `actions/upload-artifact` 4 to 6, `actions/setup-node` 4 to 6, `actions/download-artifact` 5 to 7 (#31, #32, #33)
- Bump `pulldown-cmark` from 0.13.0 to 0.13.1 (#34)
- Unify cargo publish, binary build, GitHub release, and npm publish into one workflow (#30)
- Add `revert` to allowed semantic PR title types (#37)

### Internal

- Attempted migration to `claude-agent-acp` (#29), reverted to `claude-code-acp` (#37) due to feature parity gaps
- Regression tests for height remeasurement, scroll clamp, permission keys, connecting shortcuts, and update check

## [0.2.0] - 2026-02-22 [Changes][v0.2.0]

### Rename and Distribution

- Rename crate/package to `claude-code-rust`
- Rename command to `claude-rs`
- Update release workflows and artifacts to publish/build under the new names

## [0.1.3] - 2026-02-21 [Changes][v0.1.3]

### Fixes

- Rescan files on each `@` mention activation so new/deleted files are reflected during a session
- Add keywords to npm package.json for better discoverability

## [0.1.2] - 2026-02-21 [Changes][v0.1.2]

### UX and Interaction

- Add OS-level shutdown signal handling (`Ctrl+C`/`SIGTERM`) so external interrupts also trigger graceful TUI teardown
- Keep in-app `Ctrl+C` key behavior for selection copy versus quit, while unifying shutdown through the existing cleanup path
- Make chat scrollbar draggable with proportional thumb-to-content mapping
- Ensure scrollbar dragging can reach absolute top and bottom of chat history

## [0.1.1] - 2026-02-21 [Changes][v0.1.1]

### CI and Release

- Replace release-plz with direct cargo and npm publish workflows
- `release-cargo.yml`: publishes to crates.io on Cargo.toml version bump
- `release-npm.yml`: builds cross-platform binaries, creates verified GitHub Release, publishes to npm with provenance
- Triggers based on Cargo.toml version changes instead of tag chaining
- Tags created by github-actions[bot] for verified provenance
- Remove release-plz.toml and cliff.toml

## [0.1.0] - 2026-02-20 [Changes][v0.1.0]

### Release Summary

`Claude Code Rust` reaches a strong pre-1.0 baseline with near feature parity for core Claude Code terminal workflows:

- Native Rust TUI built with Ratatui and Crossterm
- ACP protocol integration via `@zed-industries/claude-code-acp`
- Streaming chat, tool calls, permissions, diffs, and terminal command output
- Modern input UX (multiline, paste burst handling, mentions, slash commands)
- Substantial rendering and scrolling performance work for long sessions
- Broad unit and integration test coverage across app state, events, permissions, and UI paths

The only major parity gap intentionally excluded from this release is token/cost usage display because the upstream ACP adapter currently does not emit usage data.

### Architecture And Tooling

- Three-layer runtime design:
  - Presentation: Rust + Ratatui
  - Protocol: ACP over stdio
  - Agent: Zed ACP adapter process
- Async runtime and event handling:
  - Tokio runtime with ACP work kept on `LocalSet` (`!Send` futures)
  - `mpsc` channels between ACP client events and UI state machine
- CLI and platform support:
  - Clap-based CLI (`--model`, `--resume`, `--yolo`, `-C`, adapter/log/perf flags)
  - Cross-platform adapter launcher fallback (explicit path, env path, global bin, npx)
  - Windows-safe process resolution via `which`

### Core Features

- Chat and rendering:
  - Native markdown rendering including tables
  - Inline code/diff presentation and tool-call block rendering
  - Welcome/system/tool content unified in normal chat flow
- Input and commands:
  - `tui-textarea-2` powered editor path
  - Multiline paste placeholder pipeline and burst detection
  - `@` file/folder mention autocomplete with resource embedding
  - Slash command workflow with ACP-backed filtering and help integration
- Tool execution UX:
  - Unified inline permission controls inside tool-call blocks
  - Focus-aware keyboard routing for mention, todo, and permission contexts
  - Better interruption semantics and stale spinner cleanup
  - Internal ACP/adapter failures rendered distinctly from normal command failures
- Session and app UX:
  - Parallel startup (TUI appears immediately while ACP connects in background)
  - In-TUI connecting/auth failure messaging and login hinting
  - Header model/location/branch context
  - Help overlay and shortcut discoverability improvements
  - Mouse selection and clipboard copy support
  - Smooth chat scroll and minimal scroll position indicator

### Performance Work

Performance optimization was a major release theme across recent commits:

- Block-level render caching and deduplicated markdown parsing
- Incremental markdown handling in streaming scenarios
- Prefix sums + binary search for first visible message
- Viewport culling for long-chat scaling
- Ground-truth height measurement and improved resize correctness
- Conditional redraw paths and optional perf diagnostics logging
- Additional targeted UI smoothing for scroll and scrollbar transitions

### Reliability, Quality, And Tests

- Significant test investment across both unit and integration layers
- Current codebase includes over 400 Rust `#[test]` cases
- Dedicated integration suites for ACP events, tool lifecycle, permissions, state transitions, and internal failure rendering
- CI includes test, clippy (`-D warnings`), fmt, MSRV, and lockfile checks

### Release And Distribution Setup

- Rust crate is now publish-ready for crates.io as `claude-code-rust`
- CLI executable name is `claude-rs`
- npm global package added as `claude-code-rust`:
  - installs `claude-rs` command
  - downloads matching GitHub release binary during `postinstall`
- Tag-based GitHub Actions release workflow added for:
  - cross-platform binary builds (Windows/macOS/Linux)
  - GitHub release asset publishing
  - npm publishing (when `NPM_TOKEN` is configured)
- `release-plz` remains in place for release PR automation and changelog/version workflows

### Known Limitations

- Slash command availability is intentionally conservative for this release:
  - `/login` and `/logout` are not offered
  - they remain excluded until ACP/Zed support is reliable enough for production use
- Token usage and cost tracking is blocked by current ACP adapter behavior:
  - `UsageUpdate` events are not emitted
  - `PromptResponse.usage` is `None`
- Session resume (`--resume`) is blocked on an upstream adapter release that contains a Windows path encoding fix

[v0.17.1]: https://github.com/srothgan/claude-code-rust/compare/v0.17.0...v0.17.1
[v0.17.0]: https://github.com/srothgan/claude-code-rust/compare/v0.16.4...v0.17.0
[v0.16.4]: https://github.com/srothgan/claude-code-rust/compare/v0.16.3...v0.16.4
[v0.16.3]: https://github.com/srothgan/claude-code-rust/compare/v0.16.2...v0.16.3
[v0.16.2]: https://github.com/srothgan/claude-code-rust/compare/v0.16.1...v0.16.2
[v0.16.1]: https://github.com/srothgan/claude-code-rust/compare/v0.16.0...v0.16.1
[v0.16.0]: https://github.com/srothgan/claude-code-rust/compare/v0.15.2...v0.16.0
[v0.15.2]: https://github.com/srothgan/claude-code-rust/compare/v0.15.1...v0.15.2
[v0.15.1]: https://github.com/srothgan/claude-code-rust/compare/v0.15.0...v0.15.1
[v0.15.0]: https://github.com/srothgan/claude-code-rust/compare/v0.14.9...v0.15.0
[v0.14.9]: https://github.com/srothgan/claude-code-rust/compare/v0.14.8...v0.14.9
[v0.14.8]: https://github.com/srothgan/claude-code-rust/compare/v0.14.7...v0.14.8
[v0.14.7]: https://github.com/srothgan/claude-code-rust/compare/v0.14.6...v0.14.7
[v0.14.6]: https://github.com/srothgan/claude-code-rust/compare/v0.14.5...v0.14.6
[v0.14.5]: https://github.com/srothgan/claude-code-rust/compare/v0.14.4...v0.14.5
[v0.14.4]: https://github.com/srothgan/claude-code-rust/compare/v0.14.3...v0.14.4
[v0.14.3]: https://github.com/srothgan/claude-code-rust/compare/v0.14.2...v0.14.3
[v0.14.2]: https://github.com/srothgan/claude-code-rust/compare/v0.14.1...v0.14.2
[v0.14.1]: https://github.com/srothgan/claude-code-rust/compare/v0.14.0...v0.14.1
[v0.14.0]: https://github.com/srothgan/claude-code-rust/compare/v0.13.4...v0.14.0
[v0.13.4]: https://github.com/srothgan/claude-code-rust/compare/v0.13.3...v0.13.4
[v0.13.3]: https://github.com/srothgan/claude-code-rust/compare/v0.13.2...v0.13.3
[v0.13.2]: https://github.com/srothgan/claude-code-rust/compare/v0.13.0...v0.13.2
[v0.13.0]: https://github.com/srothgan/claude-code-rust/compare/v0.12.4...v0.13.0
[v0.12.4]: https://github.com/srothgan/claude-code-rust/compare/v0.12.3...v0.12.4
[v0.12.3]: https://github.com/srothgan/claude-code-rust/compare/v0.12.2...v0.12.3
[v0.12.2]: https://github.com/srothgan/claude-code-rust/compare/v0.12.1...v0.12.2
[v0.12.1]: https://github.com/srothgan/claude-code-rust/compare/v0.12.0...v0.12.1
[v0.12.0]: https://github.com/srothgan/claude-code-rust/compare/v0.11.3...v0.12.0
[v0.11.3]: https://github.com/srothgan/claude-code-rust/compare/v0.11.2...v0.11.3
[v0.11.2]: https://github.com/srothgan/claude-code-rust/compare/v0.11.1...v0.11.2
[v0.11.1]: https://github.com/srothgan/claude-code-rust/compare/v0.11.0...v0.11.1
[v0.11.0]: https://github.com/srothgan/claude-code-rust/compare/v0.10.0...v0.11.0
[v0.10.0]: https://github.com/srothgan/claude-code-rust/compare/v0.9.0...v0.10.0
[v0.9.0]: https://github.com/srothgan/claude-code-rust/compare/v0.8.4...v0.9.0
[v0.8.4]: https://github.com/srothgan/claude-code-rust/compare/v0.8.3...v0.8.4
[v0.8.3]: https://github.com/srothgan/claude-code-rust/compare/v0.8.2...v0.8.3
[v0.8.2]: https://github.com/srothgan/claude-code-rust/compare/v0.8.1...v0.8.2
[v0.8.1]: https://github.com/srothgan/claude-code-rust/compare/v0.8.0...v0.8.1
[v0.8.0]: https://github.com/srothgan/claude-code-rust/compare/v0.7.1...v0.8.0
[v0.7.1]: https://github.com/srothgan/claude-code-rust/compare/v0.7.0...v0.7.1
[v0.7.0]: https://github.com/srothgan/claude-code-rust/compare/v0.6.0...v0.7.0
[v0.6.0]: https://github.com/srothgan/claude-code-rust/compare/v0.5.1...v0.6.0
[v0.5.1]: https://github.com/srothgan/claude-code-rust/compare/v0.5.0...v0.5.1
[v0.5.0]: https://github.com/srothgan/claude-code-rust/compare/v0.4.1...v0.5.0
[v0.4.1]: https://github.com/srothgan/claude-code-rust/compare/v0.4.0...v0.4.1
[v0.4.0]: https://github.com/srothgan/claude-code-rust/compare/v0.3.0...v0.4.0
[v0.3.0]: https://github.com/srothgan/claude-code-rust/compare/v0.2.0...v0.3.0
[v0.2.0]: https://github.com/srothgan/claude-code-rust/compare/v0.1.3...v0.2.0
[v0.1.3]: https://github.com/srothgan/claude-code-rust/compare/v0.1.2...v0.1.3
[v0.1.2]: https://github.com/srothgan/claude-code-rust/compare/v0.1.1...v0.1.2
[v0.1.1]: https://github.com/srothgan/claude-code-rust/compare/v0.1.0...v0.1.1
[v0.1.0]: https://github.com/srothgan/claude-code-rust/releases/tag/v0.1.0
