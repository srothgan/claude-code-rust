// SPDX-License-Identifier: Apache-2.0
// Real TUI/PTY regression tests with a scripted NDJSON peer. These exercise
// terminal rendering and input without an SDK, subscription, or model call.

use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use serde_json::Value;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn assistant_marker(row: &str) -> bool {
    row.trim_start().starts_with('\u{25cf}')
}

fn assistant_body(row: &str) -> &str {
    let text = row.trim();
    text.strip_prefix("\u{25cf} ").unwrap_or(text)
}

fn terminal_log_filter(scenario: &str) -> &'static str {
    if scenario == "auth-audit" {
        "warn,app.lifecycle=debug,app.render=debug,bridge.protocol=debug,app.session=debug"
    } else if scenario == "input-audit" {
        "warn,app.lifecycle=debug,app.render=debug,bridge.protocol=debug,app.paste=debug,app.input=debug"
    } else {
        "warn,app.lifecycle=debug,app.render=debug,bridge.protocol=debug"
    }
}

const COLS: u16 = 87;
const SHORT_ROWS: u16 = 38;
const TALL_ROWS: u16 = 55;
const SCROLLBACK_ROWS: usize = 10_000;
const OWNED_REGION_ERROR: &str = "refusing to clear outside inline chat owned region";
// A liveness bound for outcomes that must happen. It only limits how long a
// broken build takes to fail, so it is sized for a loaded CI runner.
const WAIT_LIMIT: Duration = Duration::from_secs(60);
type PtyWriter = Arc<Mutex<Box<dyn Write + Send>>>;

#[derive(Clone, Copy, Default)]
struct AppProfileFixture<'a> {
    inherited_directory: Option<&'a Path>,
    contents: Option<&'a str>,
    pause_at_trust: bool,
}

#[allow(clippy::expect_used)]
fn configure_test_profiles(command: &mut CommandBuilder, root: &Path) {
    for (variable, directory) in
        [("CLAUDE_CONFIG_DIR", "profile"), ("CLAUDE_RS_CONFIG_DIR", "app-config")]
    {
        let directory = root.join(directory);
        std::fs::create_dir_all(&directory).expect("isolated configuration directory");
        command.env(variable, directory);
    }
    command.env_remove("CLAUDE_CODE_PROJECT_DIR_NAME");
}

#[allow(clippy::expect_used)]
fn configure_launch_directory(
    command: &mut CommandBuilder,
    root: &Path,
    project: &Path,
    scenario: &str,
    args: &[&str],
) {
    if scenario == "notifications" {
        // A relative app profile belongs to the launch directory, even with -C.
        command.cwd(root);
        command.env("CLAUDE_RS_CONFIG_DIR", "app-config");
        command.arg("-C");
        command.arg("project");
        let other = project.join("app-config");
        std::fs::create_dir_all(&other).expect("project-local profile");
        std::fs::write(other.join("settings.json"), r#"{"notifications":{"modelDirected":false}}"#)
            .expect("project-local preferences");
    } else {
        command.cwd(project);
        if !args.contains(&"--dir") {
            command.arg("--dir");
            command.arg(project);
        }
    }
}

struct CapturedTerminal {
    parser: vt100::Parser,
    raw: Vec<u8>,
    ended: bool,
}

#[allow(clippy::expect_used)]
fn terminal_dimension(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value).expect("terminal dimensions are non-zero")
}

fn capture_parser(rows: u16, cols: u16) -> vt100::Parser {
    vt100::Parser::new(terminal_dimension(rows), terminal_dimension(cols), SCROLLBACK_ROWS)
}

fn screen_region(screen: &vt100::Screen, top: u16, bottom: u16, left: u16, right: u16) -> String {
    // Terminal cursor movement can leave blank cells without stored text. The
    // row reader preserves those spaces and handles wide-character continuations.
    let (height, width) = screen.size();
    screen
        .rows(left, right.min(width.get()).saturating_sub(left))
        .skip(usize::from(top))
        .take(usize::from(bottom.min(height.get()).saturating_sub(top)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn rendered_final_output(raw: &[u8], rows: u16, cols: u16) -> String {
    let mut parser = capture_parser(rows, cols);
    parser.process(raw);
    screen_region(parser.screen(), 0, rows, 0, cols)
}

struct TestChild {
    process: Box<dyn Child + Send + Sync>,
    writer: PtyWriter,
}

#[allow(clippy::expect_used)]
impl TestChild {
    fn wait_for_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let started = Instant::now();
        while started.elapsed() < timeout {
            if let Some(status) = self.process.try_wait().expect("poll claude-rs") {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}

impl Drop for TestChild {
    fn drop(&mut self) {
        if matches!(self.process.try_wait(), Ok(Some(_))) {
            return;
        }
        if let Ok(mut writer) = self.writer.lock() {
            let _ = writer.write_all(b"\x11"); // Ctrl+Q
            let _ = writer.flush();
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if matches!(self.process.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Only stop the child owned by this test if graceful cleanup fails.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
}

fn tail(text: &str, chars: usize) -> String {
    let skip = text.chars().count().saturating_sub(chars);
    text.chars().skip(skip).collect::<String>().replace('\x1b', "<ESC>")
}

#[allow(clippy::expect_used)]
fn capture_output(
    mut reader: Box<dyn Read + Send>,
    writer: PtyWriter,
) -> Arc<Mutex<CapturedTerminal>> {
    let output = Arc::new(Mutex::new(CapturedTerminal {
        parser: capture_parser(SHORT_ROWS, COLS),
        raw: Vec::new(),
        ended: false,
    }));
    let captured = Arc::clone(&output);
    std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        let mut query = Vec::new();
        while let Ok(read) = reader.read(&mut buffer) {
            if read == 0 {
                break;
            }
            // Queries and UTF-8 characters may be split across reads.
            query.extend_from_slice(&buffer[..read]);
            let mut captured = captured.lock().expect("output lock");
            captured.parser.process(&buffer[..read]);
            captured.raw.extend_from_slice(&buffer[..read]);
            if query.windows(4).any(|s| s == b"\x1b[6n") {
                let (row, col) = captured.parser.screen().cursor_position();
                let reply = format!("\x1b[{};{}R", row + 1, col + 1);
                let mut writer = writer.lock().expect("writer lock");
                let _ = writer.write_all(reply.as_bytes());
                let _ = writer.flush();
            }
            query.drain(..query.len().saturating_sub(3));
        }
        captured.lock().expect("output lock").ended = true;
    });
    output
}

struct TerminalTest {
    child: TestChild,
    master: Box<dyn MasterPty + Send>,
    output: Arc<Mutex<CapturedTerminal>>,
    journal: PathBuf,
    release_file: PathBuf,
    /// Release the exclusive Windows fixture lock before removing the temp directory.
    _auth_spawn_lock: Option<std::fs::File>,
    temp: tempfile::TempDir,
    /// The screen when the test last started acting. A needle found here was
    /// not produced by that action.
    before_action: String,
    settled: bool,
    /// The trust prompt as it was drawn, before the test answered it.
    trust_prompt: String,
}

#[allow(clippy::expect_used, clippy::panic)]
impl TerminalTest {
    fn start(scenario: &str, lines: u16) -> Self {
        Self::start_with_auth(scenario, lines, None)
    }

    fn start_with_auth(scenario: &str, lines: u16, auth_mode: Option<&str>) -> Self {
        Self::start_with_options(scenario, lines, auth_mode, &[], false)
    }

    fn start_with_options(
        scenario: &str,
        lines: u16,
        auth_mode: Option<&str>,
        args: &[&str],
        has_initial_prompt: bool,
    ) -> Self {
        Self::start_without_env(scenario, lines, auth_mode, args, has_initial_prompt, &[])
    }

    /// Starts the app with `removed_env` absent from its environment.
    fn start_without_env(
        scenario: &str,
        lines: u16,
        auth_mode: Option<&str>,
        args: &[&str],
        has_initial_prompt: bool,
        removed_env: &[&str],
    ) -> Self {
        Self::start_with_profile(
            scenario,
            lines,
            auth_mode,
            args,
            has_initial_prompt,
            removed_env,
            AppProfileFixture::default(),
        )
    }

    fn start_with_profile(
        scenario: &str,
        lines: u16,
        auth_mode: Option<&str>,
        args: &[&str],
        has_initial_prompt: bool,
        removed_env: &[&str],
        app_profile: AppProfileFixture<'_>,
    ) -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let profile = temp.path().join("profile");
        let project = temp.path().join(if scenario.starts_with("hold-title") {
            "Orbital Lab"
        } else {
            "project"
        });
        let journal = temp.path().join("commands.jsonl");
        let release_file = temp.path().join("release");
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_claude-rs"));
        if let Some(inherited_directory) = app_profile.inherited_directory {
            command.env("CLAUDE_RS_CONFIG_DIR", inherited_directory);
        }
        configure_test_profiles(&mut command, temp.path());
        if let Some(contents) = app_profile.contents {
            std::fs::write(temp.path().join("app-config/settings.json"), contents)
                .expect("app preferences fixture");
        }
        std::fs::create_dir_all(&project).expect("project");
        let project = if auth_mode == Some("persistent-plugins") {
            plugin_actions::fixture_project(&project)
        } else {
            project
        };
        if has_initial_prompt {
            std::fs::write(profile.join("settings.json"), r#"{"model":"haiku","effortLevel":"medium","permissions":{"defaultMode":"default"}}"#).expect("saved settings");
        }
        if auth_mode == Some("persistent-plugins") {
            plugin_actions::setup(&profile, &project);
        }
        if scenario.starts_with("mcp-remove-") {
            for file in [
                profile.join("user-mcp.json"),
                project.join(".mcp.json"),
                project.join("local-mcp.json"),
            ] {
                std::fs::write(file, r#"{"mcpServers":{"target":{"command":"fixture-target"},"sibling":{"command":"fixture-sibling"}},"unrelated":"preserve"}"#).expect("isolated MCP fixture");
            }
            if scenario.ends_with("failure") {
                std::fs::write(profile.join("mcp-fail"), "deny").expect("CLI failure control");
            }
        }
        let bridge = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-bridge.js");
        let runtime = which::which("bun")
            .or_else(|_| which::which("node"))
            .expect("terminal tests need bun or node on PATH");

        let pair = native_pty_system().openpty(pty_size(SHORT_ROWS, COLS)).expect("open pty");
        command.arg("--no-update-check");
        command.env("CLAUDE_RS_NO_SERVICE_STATUS_CHECK", "1");
        command.arg("--log-file");
        command.arg(temp.path().join("runtime.log"));
        command.env("RUST_LOG", terminal_log_filter(scenario));
        configure_launch_directory(&mut command, temp.path(), &project, scenario, args);
        for arg in args {
            command.arg(arg);
        }
        live_feedback::configure_home(&mut command, scenario, &project);
        command.env("CLAUDE_RS_AGENT_BRIDGE", &bridge);
        command.env("CLAUDE_RS_AGENT_BRIDGE_RUNTIME", runtime);
        command.env("FAKE_BRIDGE_LINES", lines.to_string());
        command.env("FAKE_BRIDGE_INTERVAL_MS", "15");
        command.env("FAKE_BRIDGE_FOLLOW_UP_LINES", "3");
        command.env("FAKE_BRIDGE_SCENARIO", scenario);
        command.env("FAKE_BRIDGE_JOURNAL", &journal);
        command.env("FAKE_BRIDGE_RELEASE_FILE", &release_file);
        // These tests check that a replay restores the whole transcript, so they
        // run with the largest scrollback limit. A test that removes this variable
        // runs with the default limit.
        let limit = if scenario == "capped-reader" { "100" } else { "100000" };
        command.env("CLAUDE_RUST_SCROLLBACK_ROWS", limit);
        for name in removed_env {
            command.env_remove(name);
        }
        let auth_spawn_lock =
            auth_mode.and_then(|mode| Self::install_fake_cli(&mut command, temp.path(), mode));
        let writer = Arc::new(Mutex::new(pair.master.take_writer().expect("pty writer")));
        let reader = pair.master.try_clone_reader().expect("pty reader");
        let process = pair.slave.spawn_command(command).expect("spawn claude-rs");
        let child = TestChild { process, writer: Arc::clone(&writer) };
        drop(pair.slave);
        let output = capture_output(reader, writer);
        let mut test = Self {
            child,
            master: pair.master,
            output,
            journal,
            release_file,
            temp,
            before_action: String::new(),
            settled: true,
            trust_prompt: String::new(),
            _auth_spawn_lock: auth_spawn_lock,
        };
        // "> Yes" is drawn after everything above it, so seeing it means the
        // whole prompt, directory included, is on screen.
        test.wait_screen_with("Trust this project", &["> Yes"]);
        // One string per visible row: `contents()` joins rows the terminal
        // marks as wrapped, which ConPTY does for full-width box rows.
        test.trust_prompt = test.screen_rows().join("\n");
        if app_profile.pause_at_trust {
            return test;
        }
        test.accept_trust(has_initial_prompt);
        test
    }

    fn accept_trust(&mut self, has_initial_prompt: bool) {
        let test = self;
        test.send(b"y");
        if has_initial_prompt {
            test.wait_until("initial prompt", |test| !test.prompts().is_empty());
        } else {
            test.wait_screen("Type a message");
            // The composer is editable during Connecting, but Enter cannot submit
            // until the connected event has been applied and painted.
            test.wait_screen("[READY]");
        }
    }

    /// Puts a fake `claude` CLI that behaves as `mode` first on the app's PATH.
    fn install_fake_cli(
        command: &mut CommandBuilder,
        temp: &Path,
        mode: &str,
    ) -> Option<std::fs::File> {
        let cli_dir = temp.join("bin");
        std::fs::create_dir(&cli_dir).expect("fake CLI directory");
        let cli = cli_dir.join(if cfg!(windows) { "claude.exe" } else { "claude" });
        if mode == "spawn-error" {
            let contents = if cfg!(unix) {
                // macOS can run executable text without a shebang through
                // a shell. A missing interpreter forces a spawn error.
                format!("#!{}\nexit 99\n", cli_dir.join("missing-interpreter").display())
            } else {
                "invalid executable fixture".to_owned()
            };
            std::fs::write(&cli, contents).expect("invalid executable");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755))
                    .expect("executable permission");
            }
        } else {
            let source =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-claude.rs");
            let output = std::process::Command::new("rustc")
                .arg("--edition=2024")
                .arg(source)
                .arg("-o")
                .arg(&cli)
                .output()
                .expect("compile native fake CLI");
            assert!(
                output.status.success(),
                "fake CLI compile failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let mut paths = vec![cli_dir];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        command.env("PATH", std::env::join_paths(paths).expect("fixture PATH"));
        command.env("FAKE_AUTH_MODE", mode);
        if mode == "persistent-plugins" {
            command.env(
                "FAKE_PLUGIN_RUNTIME",
                which::which("node").or_else(|_| which::which("bun")).expect("fixture runtime"),
            );
            command.env(
                "FAKE_PLUGIN_SCRIPT",
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/persistent-plugin-cli.cjs"),
            );
        }
        #[cfg(windows)]
        if mode == "spawn-error" {
            use std::os::windows::fs::OpenOptionsExt;
            // Reject image access before Windows inspects an invalid image,
            // which can invoke machine-specific compatibility/error handling.
            let lock = std::fs::OpenOptions::new()
                .write(true)
                .share_mode(0)
                .open(&cli)
                .expect("exclusive fake CLI lock");
            assert_eq!(
                which::which_in("claude", Some(cli.parent().expect("CLI directory")), temp)
                    .expect("locked fixture stays discoverable"),
                cli
            );
            return Some(lock);
        }
        None
    }

    fn mark_action(&mut self) {
        if self.settled {
            self.before_action = self.screen();
            self.settled = false;
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.mark_action();
        let mut writer = self.child.writer.lock().expect("writer lock");
        writer.write_all(bytes).expect("write to pty");
        writer.flush().expect("flush pty");
    }

    fn paste(&mut self, text: &str) {
        self.send(format!("\x1b[200~{text}\x1b[201~").as_bytes());
    }

    fn screen(&self) -> String {
        self.output.lock().expect("output lock").parser.screen().contents()
    }

    fn screen_rows(&self) -> Vec<String> {
        let output = self.output.lock().expect("output lock");
        let screen = output.parser.screen();
        screen.rows(0, screen.size().1.get()).collect()
    }

    fn transcript_rows(&self) -> Vec<String> {
        let mut screen = self.output.lock().expect("output lock").parser.screen().clone();
        screen.set_scrollback(usize::MAX);
        let mut rows = Vec::new();
        for offset in (1..=screen.scrollback()).rev() {
            screen.set_scrollback(offset);
            rows.push(screen.rows(0, screen.size().1.get()).next().unwrap_or_default());
        }
        screen.set_scrollback(0);
        rows.extend(screen.rows(0, screen.size().1.get()));
        rows
    }

    fn missing_reply_row(&self, lines: u16) -> Option<u16> {
        let rows = self.transcript_rows();
        (1..=lines).find(|line| {
            let suffix = format!("streamed line {line}");
            !rows.iter().any(|row| row.trim_end().ends_with(&suffix))
        })
    }

    /// History reaches the terminal in batches, so the whole reply is awaited
    /// rather than asserted against whichever batch has arrived.
    fn wait_completed_reply_in_scrollback(&mut self, lines: u16) {
        let started = Instant::now();
        while let Some(line) = self.missing_reply_row(lines) {
            assert!(
                started.elapsed() < WAIT_LIMIT,
                "completed reply row {line} is missing from scrollback:\n{}\nTranscript:\n{}",
                self.diagnostics(),
                self.transcript_rows().join("\n"),
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        self.settled = true;
    }

    /// Returns once the app has restored its output at the new size. Chat replay
    /// can draw several partial frames, so its first draw is not completion.
    fn resize_and_wait_for_draw(&mut self, rows: u16, cols: u16) {
        let (current_rows, current_cols) =
            self.output.lock().expect("output lock").parser.screen().size();
        assert_ne!(
            (current_rows.get(), current_cols.get()),
            (rows, cols),
            "a draw at the current size proves no resize"
        );
        let log_path = self.temp.path().join("runtime.log");
        let previous_length = std::fs::read(&log_path).expect("runtime log").len();
        self.resize(rows, cols);
        self.wait_until("completed redraw at the new terminal dimensions", |test| {
            test.runtime_records_since(previous_length).iter().any(|record| {
                (record["event_name"] == "fullscreen_surface_draw"
                    || (record["event_name"] == "inline_chat_terminal_draw_transaction"
                        && record["replay_complete"] == true))
                    && record["terminal_height"] == rows
                    && record["terminal_width"] == cols
            })
        });
    }

    /// Resizes, waits for the app to draw at the new size, and then requires
    /// everything in `kept` to be on that screen.
    fn resize_keeping(&mut self, rows: u16, cols: u16, kept: &[&str]) -> String {
        self.resize_and_wait_for_draw(rows, cols);
        self.wait_for(&format!("{kept:?} after resizing to {rows}x{cols}"), |test| {
            let screen = test.screen();
            kept.iter().all(|needle| screen.contains(needle)).then_some(screen)
        })
    }

    fn runtime_records_since(&self, offset: usize) -> Vec<Value> {
        let log = std::fs::read_to_string(self.temp.path().join("runtime.log")).unwrap_or_default();
        log.get(offset..)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn diagnostics(&self) -> String {
        let all = self.ordered_source("streamed line ");
        let committed = self.committed_source("streamed line ").unwrap_or_default();
        let native = self.native_words();
        let native_count = native.len();
        let missing_native = native_history_words()
            .into_iter()
            .filter(|word| !native.contains(word))
            .take(8)
            .collect::<Vec<_>>();
        let source_summary = format!(
            "Captured source: all={}, committed={}; committed first={:?}, last={:?}; native_words={native_count}, missing_native={missing_native:?}",
            all.len(),
            committed.len(),
            &committed[..committed.len().min(12)],
            &committed[committed.len().saturating_sub(12)..]
        );
        let output = self.output.lock().expect("output lock");
        let log = std::fs::read_to_string(self.temp.path().join("runtime.log")).unwrap_or_default();
        let paste = log
            .lines()
            .filter(|line| line.contains("\"target\":\"app.paste\""))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "{}\n{source_summary}\nRaw output tail:\n{}\nRuntime log tail:\n{}\nPaste events:\n{}",
            output.parser.screen().contents(),
            tail(&String::from_utf8_lossy(&output.raw), 2000),
            tail(&log, 6000),
            tail(&paste, 6000),
        )
    }

    /// Polls `probe` until it yields a value twice in a row, so a transient
    /// partial paint is not sufficient to advance the test.
    fn wait_for<T: PartialEq>(
        &mut self,
        description: &str,
        probe: impl Fn(&Self) -> Option<T>,
    ) -> T {
        let started = Instant::now();
        let mut observed = None;
        while started.elapsed() < WAIT_LIMIT {
            match probe(self) {
                Some(value) if observed.as_ref() == Some(&value) => {
                    self.settled = true;
                    return value;
                }
                value => observed = value,
            }
            assert!(
                self.child.process.try_wait().expect("poll child").is_none(),
                "child exited waiting for {description}:\n{}",
                self.diagnostics()
            );
            let ended = self.output.lock().expect("output lock").ended;
            assert!(!ended, "PTY closed waiting for {description}:\n{}", self.diagnostics());
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {description}:\n{}", self.diagnostics());
    }

    fn wait_until(&mut self, description: &str, predicate: impl Fn(&Self) -> bool) {
        self.wait_for(description, |test| predicate(test).then_some(()));
    }

    /// Waits for `needle` to appear as a result of the last action.
    fn wait_screen(&mut self, needle: &str) {
        self.wait_screen_with(needle, &[]);
    }

    /// Waits for one screen that shows the new `needle` together with
    /// everything in `kept`, and returns that screen.
    fn wait_screen_with(&mut self, needle: &str, kept: &[&str]) -> String {
        assert!(
            !self.before_action.contains(needle),
            "{needle:?} was on screen before the test acted, so it cannot show the outcome:\n{}",
            self.before_action
        );
        self.wait_for(&format!("{needle:?} with {kept:?}"), |test| {
            let screen = test.screen();
            (screen.contains(needle) && kept.iter().all(|kept| screen.contains(kept)))
                .then_some(screen)
        })
    }

    /// The status leaves `[READY]` when a prompt is submitted and returns only
    /// when its turn completes, so `[READY]` beside output from that turn shows
    /// the app applied the completion.
    fn wait_turn_finished(&mut self, turn_output: &str) -> String {
        self.wait_screen_with(turn_output, &["[READY]"])
    }

    fn release_auth_child(&mut self) {
        self.mark_action();
        std::fs::write(self.temp.path().join("profile/auth-release"), b"continue")
            .expect("release auth child");
    }

    /// Output written while the app exits is read after the exit is observed.
    fn wait_final_output(&self, needle: &str) -> String {
        let started = Instant::now();
        loop {
            let raw =
                String::from_utf8_lossy(&self.output.lock().expect("output lock").raw).into_owned();
            if raw.contains(needle) {
                return raw;
            }
            assert!(
                started.elapsed() < WAIT_LIMIT,
                "missing {needle:?} in final output: {}",
                tail(&raw, 4000)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_final_rendered_output_since(&self, offset: usize, needle: &str) {
        // ConPTY can encode blank cells with cursor movement instead of spaces.
        // Decode only the final interval so earlier screen text cannot satisfy it.
        let started = Instant::now();
        loop {
            let text = {
                let output = self.output.lock().expect("output lock");
                let (rows, cols) = output.parser.screen().size();
                rendered_final_output(&output.raw[offset..], rows.get(), cols.get())
            };
            if text.contains(needle) {
                return;
            }
            assert!(
                started.elapsed() < WAIT_LIMIT,
                "missing {needle:?} in final rendered output: {text}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Agent-backed controls wait for the opening refresh before editing.
    fn wait_settings_ready(&mut self, needle: &str) {
        self.wait_until(&format!("refreshed settings showing {needle}"), |test| {
            let screen = test.screen();
            screen.contains(needle) && !screen.contains("Refreshing settings")
        });
    }

    fn select_setting(&mut self, label: &str) {
        self.send(b"\x1b[H\x1b[A"); // Home, then Up focuses the settings search.
        self.wait_screen("Type to search this pane");
        self.paste(label);
        self.wait_until("settings search contains the control name", |test| {
            test.screen().lines().any(|line| line.trim_start().starts_with(&format!("│{label}")))
        });
        self.send(b"\r");
        self.wait_until(&format!("selected setting {label}"), |test| {
            test.screen().lines().any(|line| line.contains(label) && line.contains('›'))
        });
        self.send(b"\r"); // Reveal the named control in the unfiltered list.
        self.wait_until("settings search cleared", |test| {
            test.screen().contains("Type to filter this list")
        });
    }

    /// An editor ignores keys until its save is acknowledged, which closes it
    /// and takes its `draft` off the screen.
    fn wait_settings_saved(&mut self, saved: &str, draft: &str) {
        self.wait_until(&format!("saved settings showing {saved}"), |test| {
            let screen = test.screen();
            screen.contains(saved) && !screen.contains(draft)
        });
    }

    fn wait_setting(&mut self, file: &str, pointer: &str, expected: Option<&Value>) {
        self.wait_until(&format!("persisted {pointer}"), |test| {
            std::fs::read(test.temp.path().join(file))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|document| document.pointer(pointer) == expected)
        });
    }

    fn journal(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.journal)
            .unwrap_or_default()
            .lines()
            // A reader can briefly observe the final append in progress.
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn wait_journal(&mut self, name: &str) {
        self.wait_until(name, |test| {
            test.journal().iter().any(|entry| entry["event"] == name || entry["name"] == name)
        });
    }

    fn prompts(&self) -> Vec<Value> {
        self.commands("prompt")
    }

    fn commands(&self, name: &str) -> Vec<Value> {
        self.journal().into_iter().filter(|entry| entry["command"] == name).collect()
    }

    fn assert_prompts(&self, expected: &[&str]) {
        let prompts = self.prompts();
        let actual: Vec<_> = prompts
            .iter()
            .map(|prompt| {
                let texts: Vec<_> = prompt["chunks"]
                    .as_array()
                    .expect("prompt chunks")
                    .iter()
                    .filter(|chunk| chunk["kind"] == "text")
                    .map(|chunk| chunk["value"].as_str().expect("text chunk"))
                    .collect();
                texts.concat()
            })
            .collect();
        assert_eq!(actual, expected, "incorrect or unintended submissions");
    }

    fn submit(&mut self, text: &str, visible: &str) {
        self.submit_with_entry(text, visible, Self::paste);
    }

    fn submit_command(&mut self, text: &str) {
        self.submit_with_entry(text, text, |test, text| {
            if cfg!(windows) {
                // ConPTY's key-burst path reordered this command on CI
                // (2026-10-09). Model ordinary typing for the name test.
                let mut prefix = String::new();
                for ch in text.chars() {
                    let offset = std::fs::read(test.temp.path().join("runtime.log"))
                        .expect("runtime log")
                        .len();
                    test.send(ch.encode_utf8(&mut [0; 4]).as_bytes());
                    prefix.push(ch);
                    // Screen contents trim trailing blanks; the next prefix
                    // and final command still verify the space between words.
                    test.wait_composer_text(offset, prefix.trim_end());
                    std::thread::sleep(Duration::from_millis(80));
                }
            } else {
                test.paste(text);
            }
        });
    }

    fn submit_with_entry(
        &mut self,
        text: &str,
        visible: &str,
        enter: impl FnOnce(&mut Self, &str),
    ) {
        let log_offset =
            std::fs::read(self.temp.path().join("runtime.log")).expect("runtime log").len();
        enter(self, text);
        self.wait_composer_text(log_offset, visible);
        self.submit_draft();
    }

    fn composer_rows_since(&self, log_offset: usize) -> Option<Vec<String>> {
        let draw = self
            .runtime_records_since(log_offset)
            .into_iter()
            .rev()
            .find(|record| record["event_name"] == "inline_chat_viewport_draw")?;
        let top = usize::try_from(draw["editor_top"].as_u64()?).ok()?;
        let height = usize::try_from(draw["editor_height"].as_u64()?).ok()?;
        Some(self.screen_rows().into_iter().skip(top).take(height).collect())
    }

    fn wait_composer_text(&mut self, log_offset: usize, visible: &str) {
        // The overview, tips, and transcript can already mention the command.
        // Check the editor region from a subsequent draw. ConPTY's native cursor
        // can remain on the spinner instead of the editor.
        self.wait_until(&format!("composer contains {visible:?}"), |test| {
            test.composer_rows_since(log_offset)
                .is_some_and(|rows| rows.iter().any(|line| line.contains(visible)))
        });
    }

    fn submit_draft(&mut self) {
        // Windows falls back to key-burst paste detection. Its 250 ms trailing
        // Enter suppression deliberately treats an immediate CR as paste text.
        std::thread::sleep(Duration::from_millis(500));
        self.send(b"\r");
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.mark_action();
        self.output
            .lock()
            .expect("output lock")
            .parser
            .set_size(terminal_dimension(rows), terminal_dimension(cols));
        self.master.resize(pty_size(rows, cols)).expect("resize pty");
    }

    fn release(&mut self) {
        self.signal("continue");
    }

    /// Moves the scripted bridge past its current barrier.
    fn signal(&mut self, step: &str) {
        self.mark_action();
        std::fs::write(&self.release_file, step).expect("signal fixture barrier");
    }

    /// The session's working directory, where /export writes relative paths.
    fn project_dir(&self) -> PathBuf {
        self.temp.path().join("project")
    }

    fn shutdown(&mut self) {
        self.send(b"\x11"); // Normal Ctrl+Q shutdown, not a forced kill.
        self.wait_shutdown();
    }

    fn wait_shutdown(&mut self) {
        let status = self.child.wait_for_exit(Duration::from_secs(15));
        assert!(
            status.as_ref().is_some_and(ExitStatus::success),
            "unclean shutdown ({status:?}):\n{}",
            self.diagnostics()
        );
        assert!(
            self.journal().iter().any(|entry| entry["command"] == "shutdown"),
            "the bridge did not receive graceful shutdown"
        );
        let output = self.output.lock().expect("output lock");
        let text = String::from_utf8_lossy(&output.raw);
        assert!(!text.contains(OWNED_REGION_ERROR), "{}", tail(&text, 2000));
    }

    fn wait_shutdown_screen(&self) {
        // ConPTY consumes focus-reporting and line-wrap mode changes. The
        // shutdown composer hides its cursor; terminal restoration shows it.
        let started = Instant::now();
        loop {
            let screen = self.output.lock().expect("output lock").parser.screen().clone();
            if screen.contents().contains("Shutting down") && !screen.hide_cursor() {
                return;
            }
            assert!(
                started.elapsed() < WAIT_LIMIT,
                "final shutdown screen: {}",
                self.diagnostics()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn shutdown_preserves_completed_history_without_reinserting_it() {
    for mode in ["live", "reading", "fullscreen"] {
        let mut test = TerminalTest::start("resize-replay", 240);
        test.submit("SHUTDOWN_HISTORY", "SHUTDOWN_HISTORY");
        test.wait_turn_finished("streamed line 240");
        test.wait_ordered_reply(240);
        if mode == "reading" {
            test.send(b"\x1b[5~");
            test.wait_region_text(0, "hint", "Reading output");
        } else if mode == "fullscreen" {
            test.submit("/config", "/config");
            test.wait_settings_ready("Description:");
            assert!(test.output.lock().expect("output lock").parser.screen().alternate_screen());
        }
        let offset = test.raw_offset();
        test.finish_replay();
        test.assert_ordered_reply(240);
        assert!(
            !test.raw_since(offset).windows(4).any(|w| w == b"\x1b[3J"),
            "{mode}: shutdown must preserve committed history without purge/reinsertion"
        );
    }
}

#[test]
fn shutdown_keeps_received_output_and_dismisses_pending_interactions() {
    for scenario in ["hold-success", "permission", "question"] {
        let mut test = TerminalTest::start(scenario, 8);
        test.submit("SHUTDOWN_ACTIVE", "SHUTDOWN_ACTIVE");
        match scenario {
            "permission" => {
                test.wait_screen("Allow once");
            }
            "question" => {
                test.wait_screen("Choose fixture destination");
            }
            _ => test.wait_held_reply(8),
        }
        test.finish_replay();
        let screen = test.screen();
        assert!(!screen.contains("Allow once") && !screen.contains("Choose fixture destination"));
        let cancels = test.commands("cancel_turn");
        assert_eq!(cancels.len(), 1);
        assert_eq!(cancels[0]["session_id"], "fake-session");
        for response in test.commands("permission_response") {
            assert_eq!(response["session_id"], "fake-session");
            assert_eq!(response["tool_call_id"], "fixture-tool");
            assert!(
                response["outcome"]["outcome"] != "selected"
                    || response["outcome"]["option_id"] == "deny-once"
            );
        }
        for response in test.commands("question_response") {
            assert_eq!(response["session_id"], "fake-session");
            assert_eq!(response["tool_call_id"], "fixture-tool");
            assert_ne!(response["outcome"]["outcome"], "answered");
        }
        test.assert_prompts(&["SHUTDOWN_ACTIVE"]);
        if scenario == "hold-success" {
            test.assert_ordered_reply(8);
        }
    }
}

#[test]
fn shutdown_force_interrupt_can_stop_pending_transcript_recovery() {
    let mut test = TerminalTest::start("resize-replay", 2_000);
    test.submit("FORCE_SHUTDOWN_REPLAY", "FORCE_SHUTDOWN_REPLAY");
    test.wait_turn_finished("streamed line 2000");
    test.wait_completed_reply_in_scrollback(2_000);
    let offset = std::fs::read(test.temp.path().join("runtime.log")).expect("runtime log").len();
    test.resize(12, 64);
    test.wait_until("incomplete transcript recovery", |test| {
        test.runtime_records_since(offset).iter().any(|record| {
            record["event_name"] == "inline_chat_terminal_draw_transaction"
                && record["replay_incomplete"] == true
        })
    });
    test.send(b"\x11\x03"); // Request shutdown, then explicitly force it.
    let status = test.child.wait_for_exit(Duration::from_secs(15));
    assert!(status.as_ref().is_some_and(ExitStatus::success), "force exit: {}", test.diagnostics());
    test.wait_shutdown_screen();
    assert!(
        !test.runtime_records_since(offset).iter().any(|record| {
            record["event_name"] == "inline_chat_terminal_draw_transaction"
                && record["replay_complete"] == true
        }),
        "force exit must not wait for the remaining transcript replay"
    );
    assert!(
        test.missing_reply_row(2_000).is_some(),
        "the fixture must still have pending recovery"
    );
}

#[test]
fn resize_inserts_ready_history_before_later_layout_and_restarts_partial_replay() {
    let mut test = TerminalTest::start("resize-replay", 2_000);
    let prologue =
        "READY_ORCHID READY_COPPER READY_RIVER READY_SILVER READY_LAVENDER READY_PROLOGUE_END";
    test.submit(prologue, "READY_PROLOGUE_END");
    test.wait_turn_finished("streamed line 2000");
    test.wait_ordered_reply(2_000);
    let ready = |test: &TerminalTest| {
        test.transcript_rows()
            .iter()
            .flat_map(|row| row.split_whitespace())
            .filter(|word| word.starts_with("READY_"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let expected = prologue.split_whitespace().collect::<Vec<_>>();
    let offset = test.log_offset();
    test.resize(18, 73);
    test.wait_until(
        "ready source is physically inserted while later history is incomplete",
        |test| {
            let delivered = test.ordered_source("streamed line ");
            ready(test) == expected
                && !delivered.is_empty()
                && delivered.len() < 2_000
                && test.runtime_records_since(offset).iter().any(|record| {
                    record["event_name"] == "inline_chat_terminal_draw_transaction"
                        && record["terminal_width"] == 73
                        && record["terminal_height"] == 18
                        && record["replay_incomplete"] == true
                })
        },
    );
    let before =
        test.transcript_rows().into_iter().filter(|row| row.contains("READY_")).collect::<Vec<_>>();
    let offset = test.raw_offset();
    test.resize_and_wait_for_draw(24, 61);
    test.wait_ordered_reply(2_000);
    assert_eq!(ready(&test), expected);
    let after =
        test.transcript_rows().into_iter().filter(|row| row.contains("READY_")).collect::<Vec<_>>();
    assert_ne!(before, after, "source must actually wrap differently at the two widths");
    assert!(
        test.raw_since(offset).windows(4).any(|w| w == b"\x1b[3J"),
        "superseded partial history must be replaced"
    );
    test.finish_replay();
    test.assert_ordered_reply(2_000);
}

fn assert_read_previews(test: &TerminalTest) {
    let cases: &[(usize, &[usize], Option<usize>)] = &[
        (7, &[1, 2, 3, 4, 5, 6, 7], None),
        (8, &[1, 2, 3, 4, 5, 6, 7, 8], None),
        (9, &[1, 2, 3, 6, 7, 8, 9], Some(2)),
        (10, &[1, 2, 3, 7, 8, 9, 10], Some(3)),
        (107, &[1, 2, 3, 104, 105, 106, 107], Some(100)),
        (207, &[1, 2, 3, 204, 205, 206, 207], Some(200)),
        (2_000, &[1, 2, 3, 1997, 1998, 1999, 2000], Some(1993)),
    ];
    let rows = test.transcript_rows();
    for &(count, visible, hidden) in cases {
        let title = format!("read-{count}.rs");
        let titles =
            rows.iter().enumerate().filter(|(_, row)| row.contains(&title)).collect::<Vec<_>>();
        assert_eq!(titles.len(), 1, "Read title {title} must appear exactly once");
        let start = titles[0].0 + 1;
        let end = rows[start..]
            .iter()
            .position(|row| {
                cases.iter().any(|(count, _, _)| row.contains(&format!("read-{count}.rs")))
            })
            .map_or(rows.len(), |offset| start + offset);
        let body = &rows[start..end];
        let actual = body
            .iter()
            .flat_map(|row| row.split_whitespace())
            .filter(|word| word.starts_with("READ_"))
            .collect::<Vec<_>>();
        let expected =
            visible.iter().map(|line| format!("READ_{count}_{line}")).collect::<Vec<_>>();
        assert_eq!(actual, expected, "visible source rows must belong to {title}");
        let omissions = body.iter().filter(|row| row.contains("lines hidden")).collect::<Vec<_>>();
        if let Some(hidden) = hidden {
            assert_eq!(omissions.len(), 1, "omission marker for {title}");
            assert!(omissions[0].contains(&format!("{hidden} lines hidden")));
        } else {
            assert!(omissions.is_empty(), "all lines of {title} must remain visible");
        }
    }
}

#[test]
fn read_replay_preserves_preview_windows_and_draft_across_resizes() {
    let mut test = TerminalTest::start("resize-read", 2_000);
    test.submit("READ_PREVIEWS", "READ_PREVIEWS");
    test.wait_turn_finished("READ_2000_2000");
    assert_read_previews(&test);
    let offset = test.log_offset();
    test.resize(18, 73);
    test.paste("DRAFT_DURING_READ\nkeep this paragraph");
    test.wait_native_composer(offset, "DRAFT_DURING_READ", "keep this paragraph");
    let offset = test.log_offset();
    test.resize_and_wait_for_draw(24, 61);
    test.wait_native_composer(offset, "DRAFT_DURING_READ", "keep this paragraph");
    assert_read_previews(&test);
    test.assert_prompts(&["READ_PREVIEWS"]);
    let offset = test.journal().len();
    test.submit_draft();
    wait_resize_reply(
        &mut test,
        offset,
        &["READ_PREVIEWS", "DRAFT_DURING_READ\nkeep this paragraph"],
        "READ_DRAFT_ACCEPTED",
    );
    test.finish_replay();
}

#[test]
fn shutdown_preserves_read_previews_after_resize() {
    let mut test = TerminalTest::start("resize-read", 2_000);
    test.submit("READ_SHUTDOWN", "READ_SHUTDOWN");
    test.wait_turn_finished("READ_2000_2000");
    let offset = std::fs::read(test.temp.path().join("runtime.log")).expect("runtime log").len();
    test.resize(18, 73);
    test.shutdown();
    assert!(test.runtime_records_since(offset).iter().any(|record| {
        record["event_name"] == "inline_chat_terminal_draw_transaction"
            && record["replay_complete"] == true
            && record["terminal_height"] == 18
            && record["terminal_width"] == 73
    }));
    assert_read_previews(&test);
}

#[test]
fn interactive_cli_startup_sends_overrides_and_initial_prompt_without_saving_them() {
    let files = tempfile::tempdir().expect("flag files");
    let settings = files.path().join("settings.json");
    std::fs::write(&settings, r#"{"model":"sonnet"}"#).expect("settings input");
    for (selection, expected_session, file_input, relative_dir) in [
        (vec![], "fake-session", false, false),
        (vec!["-r", "chosen-session"], "chosen-session", false, false),
        (vec!["-c"], "fake-recent-session", false, false),
        (vec!["resume", "chosen-session"], "chosen-session", false, false),
        (vec![], "fake-session", true, false),
        (vec![], "fake-session", false, true),
    ] {
        let mut args = vec![
            "--model",
            "opus",
            "--effort",
            "max",
            "--permission-mode",
            "plan",
            "--agent",
            "reviewer",
        ];
        if file_input {
            args.extend([
                "--settings",
                settings.to_str().expect("settings path"),
                "--system-prompt",
                "You are a release bot.",
            ]);
        }
        if relative_dir {
            args.extend(["--dir", "."]);
        }
        args.extend(selection);
        args.push("Review this project");
        let mut test = TerminalTest::start_with_options("stream", 3, None, &args, true);
        test.wait_journal("turn_complete");
        test.assert_prompts(&["Review this project"]);
        assert_eq!(test.prompts()[0]["session_id"], expected_session);
        let launches: Vec<_> = test
            .journal()
            .into_iter()
            .filter(|entry| {
                entry["command"] == "create_session" || entry["command"] == "resume_session"
            })
            .collect();
        assert_eq!(launches.len(), 1);
        let launch = &launches[0];
        assert_eq!(launch["launch_settings"]["model"], "opus");
        assert_eq!(launch["launch_settings"]["permission_mode"], "plan");
        assert_eq!(launch["launch_settings"]["effort"], "max");
        assert_eq!(launch["launch_settings"]["agent"], "reviewer");
        assert_eq!(
            Path::new(test.commands("initialize")[0]["cwd"].as_str().expect("initialized cwd"))
                .canonicalize()
                .expect("resolved cwd"),
            test.project_dir().canonicalize().expect("fixture project")
        );
        if launch["command"] == "create_session" {
            assert_eq!(
                Path::new(launch["cwd"].as_str().expect("launch cwd"))
                    .canonicalize()
                    .expect("launch cwd exists"),
                test.project_dir().canonicalize().expect("fixture project")
            );
        }
        if file_input {
            assert_eq!(
                launch["launch_settings"]["settings"],
                serde_json::json!({"model":"sonnet"})
            );
            assert_eq!(launch["launch_settings"]["system_prompt"], "You are a release bot.");
        }
        let saved: Value = serde_json::from_slice(
            &std::fs::read(test.temp.path().join("profile/settings.json")).expect("saved settings"),
        )
        .expect("settings JSON");
        assert_eq!(
            saved,
            serde_json::json!({"model":"haiku","effortLevel":"medium","permissions":{"defaultMode":"default"}})
        );
        test.shutdown();
        let after: Value = serde_json::from_slice(
            &std::fs::read(test.temp.path().join("profile/settings.json"))
                .expect("preferences after exit"),
        )
        .expect("saved preferences JSON");
        assert_eq!(
            after,
            serde_json::json!({"model":"haiku","effortLevel":"medium","permissions":{"defaultMode":"default"}}),
            "launch overrides must not be saved at exit"
        );
    }
}

#[test]
fn session_configuration_reaches_later_sessions_while_the_launch_name_stays_initial() {
    let files = tempfile::tempdir().expect("flag files");
    let settings = files.path().join("settings.json");
    std::fs::write(&settings, r#"{"spinnerTipsEnabled":false}"#).expect("settings file");
    let append = files.path().join("append.md");
    std::fs::write(&append, "End every reply with DONE.").expect("append file");
    let mcp = r#"{"mcpServers":{"docs":{"command":"docs-mcp"}}}"#;
    let args = [
        "--add-dir",
        "..",
        "--settings",
        settings.to_str().expect("UTF-8 path"),
        "--mcp-config",
        mcp,
        "--strict-mcp-config",
        "--append-system-prompt-file",
        append.to_str().expect("UTF-8 path"),
        "-n",
        "Launch name",
    ];
    let mut test = TerminalTest::start_with_options("stream", 3, None, &args, false);
    test.submit_command("/new-session");
    test.wait_until("the replacement session request", |test| {
        !test.commands("new_session").is_empty()
    });

    let created = test.commands("create_session").remove(0)["launch_settings"].clone();
    let replaced = test.commands("new_session").remove(0)["launch_settings"].clone();
    // `--add-dir ..` resolves against --dir, the fixture's project inside its temp root.
    let added = created["additional_directories"][0].as_str().expect("added directory");
    assert!(Path::new(added).is_absolute(), "{added}");
    assert_eq!(
        Path::new(added).canonicalize().expect("added directory exists"),
        test.temp.path().canonicalize().expect("temp root")
    );
    let config = serde_json::json!({
        "additional_directories": [added],
        "settings": { "spinnerTipsEnabled": false },
        "mcp_configs": [{ "docs": { "command": "docs-mcp" } }],
        "strict_mcp_config": true,
        "append_system_prompt": "End every reply with DONE.",
    });
    let mut named = config.clone();
    named["name"] = "Launch name".into();
    assert_eq!(created, named);
    assert_eq!(replaced, config, "the name is for the initial session only");
    test.shutdown();
}

#[test]
fn forked_resume_continues_under_the_new_session_id() {
    let mut test = TerminalTest::start_with_options(
        "stream",
        3,
        None,
        &["-r", "chosen-session", "--fork-session", "Continue the fork"],
        true,
    );
    test.wait_journal("turn_complete");
    assert_eq!(test.commands("resume_session")[0]["launch_settings"]["fork_session"], true);
    assert_eq!(test.prompts()[0]["session_id"], "chosen-session-fork");
    test.shutdown();
    // ConPTY can report process exit before the capture thread drains its final output
    // (Windows CI, 2026-10-13); wait for the resume hint itself.
    let started = Instant::now();
    loop {
        let output =
            String::from_utf8_lossy(&test.output.lock().expect("output lock").raw).into_owned();
        if output.contains("Resume this session: claude-rs resume chosen-session-fork") {
            break;
        }
        assert!(started.elapsed() < WAIT_LIMIT, "{}", tail(&output, 400));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn auth_child_owns_stdin_and_output_and_returns_a_resized_usable_terminal() {
    for mode in ["success", "failure", "spawn-error"] {
        let mut test = TerminalTest::start_with_auth("auth-audit", 3, Some(mode));
        test.wait_until("advertised login collision delivered", |test| {
            test.journal().iter().any(|e| {
                e["update"]["commands"]
                    .as_array()
                    .is_some_and(|commands| commands.iter().any(|c| c["name"] == "login"))
            })
        });
        test.submit("/login", "/login");
        let profile = test.temp.path().join("profile");
        if mode == "spawn-error" {
            test.wait_screen("Failed to run claude auth login");
            assert!(!profile.join("auth-calls").exists());
        } else {
            test.wait_screen("AUTH_CHILD_READY");
            assert_eq!(
                std::fs::read_to_string(profile.join("auth-calls")).expect("auth argv"),
                "auth\tlogin\n"
            );
            // A real bridge update requests a chat repaint while the child owns
            // output. Application consumption, rather than elapsed time, fences
            // the observation; no child output is produced in this interval.
            let before = test.raw_offset();
            let applied = test.log_offset();
            test.signal("redraw");
            test.wait_until("redraw-producing event applied while child owns terminal", |test| {
                test.runtime_records_since(applied)
                    .iter()
                    .any(|e| e["event_name"] == "sessions_list_updated")
            });
            assert!(test.raw_since(before).is_empty(), "TUI wrote while auth child owned output");
            test.resize(25, 61);
            test.send(b"child_only_407\r");
            test.wait_screen("AUTH_INPUT_RECORDED");
            assert_eq!(
                std::fs::read_to_string(profile.join("auth-input"))
                    .expect("child stdin")
                    .trim_end_matches(['\r', '\n']),
                "child_only_407"
            );
            test.release_auth_child();
            if mode == "failure" {
                test.wait_screen("/login failed (exit code: 7)");
            }
        }
        test.wait_until("auth finished and terminal accepts input", |test| {
            test.screen().contains("[READY]")
        });
        let credentials = profile.join(".credentials.json");
        assert_eq!(credentials.exists(), mode == "success");
        if mode == "success" {
            let saved: Value =
                serde_json::from_slice(&std::fs::read(&credentials).expect("credentials"))
                    .expect("credential JSON");
            assert_eq!(saved["claudeAiOauth"]["accessToken"], "fixture-only-not-a-token");
            assert_eq!(test.commands("new_session").len(), 1);
        } else {
            assert!(test.commands("new_session").is_empty());
        }
        if mode == "spawn-error" {
            test.resize_and_wait_for_draw(25, 61);
        }
        test.resize_and_wait_for_draw(38, 87);
        test.send("AFTER_AUTH 界".as_bytes());
        test.wait_screen("AFTER_AUTH 界");
        test.paste(" + PASTE 🦀");
        test.wait_screen("PASTE 🦀");
        test.resize_keeping(25, 61, &["AFTER_AUTH 界 + PASTE 🦀"]);
        test.resize_keeping(38, 87, &["AFTER_AUTH 界 + PASTE 🦀"]);
        test.submit_draft();
        test.wait_turn_finished("reply 1 started");
        test.assert_prompts(&["AFTER_AUTH 界 + PASTE 🦀"]);
        assert_eq!(
            test.prompts()[0]["session_id"],
            if mode == "success" { "fake-session-after-login" } else { "fake-session" }
        );
        if mode == "success" {
            command_audit::logout_and_relogin(&mut test);
        }
        test.shutdown();
    }
}

#[test]
fn background_permission_remains_interactive_after_launch_enters_history() {
    for (keys, option, outcome) in
        [(b"\r".as_slice(), "allow-once", "completed"), (b"\x1b".as_slice(), "deny-once", "killed")]
    {
        let mut test = TerminalTest::start("background-initial", 45);
        test.submit("BACKGROUND_PERMISSION", "BACKGROUND_PERMISSION");
        test.wait_journal("background-turn-1-held");
        test.wait_screen("PRIMARY_TASK");
        test.signal("followers");
        test.wait_until("background launch and followers enter history", |test| {
            let rows = test.transcript_rows();
            rows.iter().any(|row| row.contains("FOLLOWUP_045"))
                && rows.iter().filter(|row| row.contains("FOLLOWUP_")).count() == 45
        });
        test.signal("permission");
        test.wait_screen_with("Allow once", &["Deny once"]);
        test.resize_keeping(25, 61, &["Allow once", "Deny once"]);
        let screen = test.screen();
        let rows: Vec<_> = screen.lines().collect();
        let controls = rows
            .iter()
            .position(|row| row.contains("Allow once") && row.contains("Deny once"))
            .expect("inline permission choices");
        assert!(rows[..controls].iter().rev().take(8).any(|row| row.contains("PRIMARY_TASK")));
        assert_eq!(screen.matches("Allow once").count(), 1);
        assert_eq!(screen.matches("Deny once").count(), 1);
        assert!(test.commands("permission_response").is_empty());
        test.signal("turn-end");
        // The pending-permission notice owns the footer slot after completion.
        test.wait_journal("turn_complete");
        test.resize_keeping(TALL_ROWS, 120, &["Allow once", "Deny once", "1 PEND. PERM."]);
        test.send(keys);
        test.wait_journal("background-permission-answered");
        test.wait_until(
            "permission controls disappear without completing the background task",
            |test| {
                !test.screen().contains("Allow once")
                    && !test.transcript_rows().iter().any(|row| row.contains("PRIMARY_RESULT_TASK"))
            },
        );
        let responses = test.commands("permission_response");
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0]["tool_call_id"], "background-primary");
        assert_eq!(responses[0]["outcome"]["option_id"], option);
        test.submit("continue after background permission", "continue after background permission");
        test.wait_journal("background-turn-2-held");
        test.signal(outcome);
        test.wait_screen("RESULT_FENCE");
        test.resize_and_wait_for_draw(TALL_ROWS, COLS);
        let rows = test.transcript_rows();
        assert_eq!(rows.iter().filter(|row| row.contains("PRIMARY_TASK")).count(), 1);
        assert_eq!(rows.iter().filter(|row| row.contains("PRIMARY_RESULT_TASK")).count(), 1);
        test.signal("turn-end");
        test.wait_screen("[READY]");
        test.shutdown();
    }
}

#[test]
fn background_result_labels_follow_the_visible_speaker_through_replay_and_cancellation() {
    let mut test = TerminalTest::start("background-replies", 3);
    test.submit("BACKGROUND_LABELS", "BACKGROUND_LABELS");
    test.wait_turn_finished("Foreground reply is complete.");
    for number in 1..=2 {
        test.signal(&format!("result-{number}"));
        test.wait_journal(&format!("result-{number}"));
        test.wait_screen(&format!("OUTPUT_{number}"));
    }
    let assert_group = |test: &TerminalTest| {
        let rows = test.transcript_rows();
        let first = rows.iter().position(|row| assistant_marker(row)).expect("speaker label");
        let last = rows.iter().position(|row| row.contains("OUTPUT_2")).expect("second result");
        assert_eq!(rows[first..=last].iter().filter(|row| assistant_marker(row)).count(), 1);
        let positions: Vec<_> =
            ["LAUNCH_1", "LAUNCH_2", "LAUNCH_3", "Foreground reply", "RESULT_1", "RESULT_2"]
                .into_iter()
                .map(|needle| {
                    rows.iter().position(|row| row.contains(needle)).expect("ordered content")
                })
                .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        for number in 1..=2 {
            assert_eq!(
                rows.iter().filter(|row| row.contains(&format!("RESULT_{number}"))).count(),
                1
            );
        }
    };
    assert_group(&test);
    test.resize_and_wait_for_draw(TALL_ROWS, COLS);
    assert_group(&test);
    test.submit("NORMAL_FOLLOWUP", "NORMAL_FOLLOWUP");
    test.wait_turn_finished("Normal conversation continues completely.");
    test.submit("CANCEL_EMPTY_REPLY", "CANCEL_EMPTY_REPLY");
    test.wait_journal("cancellable-turn-started");
    test.wait_screen("Thinking…");
    test.send(b"\x1b");
    test.wait_until("cancelled turn settles", |test| {
        test.commands("cancel_turn").len() == 1 && test.screen().contains("[READY]")
    });
    test.signal("result-3");
    test.wait_screen("OUTPUT_3");
    test.resize_and_wait_for_draw(SHORT_ROWS, COLS);
    let rows = test.transcript_rows();
    let normal =
        rows.iter().position(|row| row.contains("NORMAL_FOLLOWUP")).expect("normal user message");
    let cancelled = rows
        .iter()
        .position(|row| row.contains("CANCEL_EMPTY_REPLY"))
        .expect("cancelled user message");
    let result = rows.iter().position(|row| row.contains("RESULT_3")).expect("later result");
    assert_eq!(rows[normal..cancelled].iter().filter(|row| assistant_marker(row)).count(), 1);
    assert_eq!(rows[cancelled..=result].iter().filter(|row| assistant_marker(row)).count(), 1);
    test.assert_prompts(&["BACKGROUND_LABELS", "NORMAL_FOLLOWUP", "CANCEL_EMPTY_REPLY"]);
    test.shutdown();
}

#[test]
fn background_completion_replies_keep_streamed_tails_mutable_and_preserve_normal_turns() {
    let mut test = TerminalTest::start("background-replies", 3);
    test.submit("BACKGROUND_STREAM", "BACKGROUND_STREAM");
    test.wait_turn_finished("Foreground reply is complete.");
    let offset = test.log_offset();
    test.paste("NORMAL_AFTER_COMPLETIONS");
    test.wait_composer_text(offset, "NORMAL_AFTER_COMPLETIONS");
    for (number, prefix, full) in [
        (1, "The", "The first background task finished completely."),
        (2, "Short task 2 (`", "Short task 2 (task-two) finished with exit code 0."),
    ] {
        test.signal(&format!("result-{number}"));
        test.wait_screen(&format!("OUTPUT_{number}"));
        test.signal(&format!("prefix-{number}"));
        test.wait_until("unfinished source appears once in the actual transcript", |test| {
            test.transcript_rows().iter().filter(|row| assistant_body(row) == prefix).count() == 1
        });
        test.resize_and_wait_for_draw(if number == 1 { TALL_ROWS } else { SHORT_ROWS }, COLS);
        let rows = test.transcript_rows();
        assert_eq!(rows.iter().filter(|row| assistant_body(row) == prefix).count(), 1);
        test.signal(&format!("finish-{number}"));
        test.wait_turn_finished(full);
        let rows = test.transcript_rows();
        assert_eq!(rows.iter().filter(|row| assistant_body(row) == full).count(), 1);
        assert!(!rows.iter().any(|row| assistant_body(row) == prefix));
    }
    test.assert_prompts(&["BACKGROUND_STREAM"]);
    test.submit_draft();
    test.wait_turn_finished("Normal conversation continues completely.");
    test.resize_and_wait_for_draw(TALL_ROWS, COLS);
    let rows = test.transcript_rows();
    for full in [
        "Foreground reply is complete.",
        "The first background task finished completely.",
        "Short task 2 (task-two) finished with exit code 0.",
        "Normal conversation continues completely.",
    ] {
        assert_eq!(rows.iter().filter(|row| assistant_body(row) == full).count(), 1);
    }
    test.assert_prompts(&["BACKGROUND_STREAM", "NORMAL_AFTER_COMPLETIONS"]);
    test.finish_replay();
}

#[test]
fn background_tasks_flush_in_creation_order_and_append_results_once() {
    for (scenario, outcome) in [
        ("background-initial", "completed"),
        ("background-later", "failed"),
        ("background-later", "killed"),
        ("background-agent-initial", "completed"),
        ("background-agent-later", "failed"),
        ("background-resume", "completed"),
    ] {
        let mut test = if scenario == "background-resume" {
            let mut test = TerminalTest::start_with_options(
                scenario,
                45,
                None,
                &["--resume", "f96f66ae-b5d4-4bc2-b5a3-08336cf4e850"],
                false,
            );
            test.wait_screen("PRIMARY_TASK");
            assert_eq!(test.commands("resume_session").len(), 1);
            test
        } else {
            TerminalTest::start(scenario, 45)
        };
        test.submit("start background workflow", "start background workflow");
        test.wait_journal("background-turn-1-held");
        if scenario != "background-resume" {
            test.wait_screen("PRIMARY_TASK");
        }
        if scenario.ends_with("-later") {
            test.signal("detach");
            test.wait_until("primary tool becomes detached", |test| {
                test.transcript_rows()
                    .iter()
                    .any(|row| row.contains("PRIMARY_TASK") && row.contains('↗'))
            });
        }
        test.signal("followers");
        test.wait_journal("followers-created");
        test.wait_until("completed followers reach history while primary is running", |test| {
            let rows = test.transcript_rows();
            rows.iter().any(|row| row.contains("FOLLOWUP_045"))
                && rows.iter().any(|row| row.contains("PRIMARY_TASK") && row.contains('↗'))
                && (1..=45)
                    .all(|i| rows.iter().any(|row| row.contains(&format!("FOLLOWUP_{i:03}"))))
        });
        let rows = test.transcript_rows();
        let position = |needle: &str| {
            rows.iter().position(|row| row.contains(needle)).expect("ordered history entry")
        };
        assert!(position("PRIMARY_TASK") < position("FOLLOWUP_001"));
        let follower_positions: Vec<_> =
            (1..=45).map(|i| position(&format!("FOLLOWUP_{i:03}"))).collect();
        assert!(follower_positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(!rows.iter().any(|row| row.contains("PRIMARY_FINAL_OUTPUT")));

        test.signal("progress");
        test.wait_until("background progress applied without rewriting launch", |test| {
            test.transcript_rows().iter().any(|row| row.contains("PROGRESS_FENCE"))
        });
        assert!(
            !test
                .transcript_rows()
                .iter()
                .any(|row| row.contains("MUTATED_LAUNCH")
                    || row.contains("BACKGROUND_PROGRESS_ONLY"))
        );
        test.signal("turn-end");
        test.wait_until("foreground turn completes independently", |test| {
            test.screen().contains("[READY]")
        });
        test.submit("another foreground turn", "another foreground turn");
        test.wait_journal("background-turn-2-held");
        test.signal(outcome);
        test.wait_until("linked background result is rendered", |test| {
            test.transcript_rows().iter().any(|row| row.contains("RESULT_FENCE"))
        });
        let rows = test.transcript_rows();
        let result =
            rows.iter().position(|row| row.contains("PRIMARY_RESULT_TASK")).expect("result card");
        assert!(
            result
                > rows.iter().position(|row| row.contains("FOLLOWUP_045")).expect("last follower")
        );
        assert_eq!(rows.iter().filter(|row| row.contains("PRIMARY_TASK")).count(), 1);
        assert_eq!(rows.iter().filter(|row| row.contains("PRIMARY_RESULT_TASK")).count(), 1);
        assert!(rows[result + 1..].iter().take(4).any(|row| row.contains("PRIMARY_FINAL_OUTPUT")));
        assert!(rows[result].contains(if outcome == "completed" { '✓' } else { '✗' }));
        test.resize_and_wait_for_draw(TALL_ROWS, COLS);
        let replayed = test.transcript_rows();
        assert_eq!(replayed.iter().filter(|row| row.contains("PRIMARY_TASK")).count(), 1);
        assert_eq!(replayed.iter().filter(|row| row.contains("PRIMARY_RESULT_TASK")).count(), 1);
        test.signal("turn-end");
        test.wait_until("second turn finishes", |test| test.screen().contains("[READY]"));
        test.shutdown();
    }
}

#[test]
fn fatal_bridge_exit_during_auth_stops_the_owned_child_and_finishes_shutdown() {
    let mut test = TerminalTest::start_with_auth("disconnect-during-auth", 3, Some("success"));
    test.submit("/login", "/login");
    test.wait_screen("AUTH_CHILD_READY");
    // The fake CLI is blocked in read_line. Shutdown must stop and reap the
    // owned child before returning the terminal and finishing the app exit.
    let pid: u32 = std::fs::read_to_string(test.temp.path().join("profile/auth-pid"))
        .expect("owned child PID")
        .parse()
        .expect("PID");
    assert!(command_audit::process_alive(pid), "child really started");
    test.release();
    let status = test
        .child
        .wait_for_exit(Duration::from_secs(15))
        .expect("bounded shutdown while auth owns stdin");
    assert!(!status.success());
    assert!(!command_audit::process_alive(pid), "auth child must be reaped before app exit");
    assert!(!test.temp.path().join("profile/auth-input").exists());
    test.assert_prompts(&[]);
    test.wait_final_output("exited before completing the protocol");
}

#[test]
fn concurrent_resize_typing_and_paste_deliver_every_prompt_exactly_once() {
    let mut test = TerminalTest::start("hold-success", 8);
    let initial = "hello\n\nhow are you";
    let first_turn_offset = test.journal().len();
    test.submit(initial, "how are you");
    test.wait_until("correlated held stream rendered", |test| {
        test.prompts().first().is_some_and(|prompt| {
            test.journal().iter().any(|event| {
                event["name"] == "reply-held"
                    && event["message_uuid"] == prompt["message_uuid"]
                    && event["session_id"] == prompt["session_id"]
            })
        }) && test.screen().contains("streamed line 8")
            && test.screen().contains("[WORKING]")
    });
    let rows = test.transcript_rows();
    let first = rows.iter().position(|row| row.trim() == "❯ hello").expect("first paragraph");
    let second = rows.iter().position(|row| row.trim() == "how are you").expect("second paragraph");
    assert!(second > first + 1 && rows[first + 1..second].iter().all(|row| row.trim().is_empty()));

    let offset = test.log_offset();
    test.send(b"RESIZE_TYPED");
    test.wait_composer_text(offset, "RESIZE_TYPED");
    test.resize_and_wait_for_draw(25, 61);
    let offset = test.log_offset();
    test.paste(" + PASTE 界 🦀 e\u{301}\nsecond paragraph");
    wait_resize_draft(
        &mut test,
        offset,
        &["RESIZE_TYPED + PASTE 界 🦀 e\u{301}", "second paragraph"],
    );
    let offset = test.log_offset();
    test.resize_and_wait_for_draw(18, 45);
    wait_resize_draft(
        &mut test,
        offset,
        &["RESIZE_TYPED + PASTE 界 🦀 e\u{301}", "second paragraph"],
    );
    let offset = test.log_offset();
    test.resize_and_wait_for_draw(55, 120);
    wait_resize_draft(
        &mut test,
        offset,
        &["RESIZE_TYPED + PASTE 界 🦀 e\u{301}", "second paragraph"],
    );
    test.assert_prompts(&[initial]);
    test.release();
    wait_resize_reply(&mut test, first_turn_offset, &[initial], "streamed line 8");

    let active_draft = "RESIZE_TYPED + PASTE 界 🦀 e\u{301}\nsecond paragraph";
    let offset = test.journal().len();
    test.submit_draft();
    wait_resize_reply(&mut test, offset, &[initial, active_draft], "reply 2 started");

    let offset = test.log_offset();
    test.paste("IDLE 界 e\u{301}\nlast 🦀");
    wait_resize_draft(&mut test, offset, &["IDLE 界 e\u{301}", "last 🦀"]);
    let offset = test.log_offset();
    test.resize_and_wait_for_draw(30, 61);
    wait_resize_draft(&mut test, offset, &["IDLE 界 e\u{301}", "last 🦀"]);
    let offset = test.log_offset();
    test.send(b" + TYPED");
    wait_resize_draft(&mut test, offset, &["IDLE 界 e\u{301}", "last 🦀 + TYPED"]);
    test.assert_prompts(&[initial, active_draft]);
    let expected = [initial, active_draft, "IDLE 界 e\u{301}\nlast 🦀 + TYPED"];
    let offset = test.journal().len();
    test.submit_draft();
    wait_resize_reply(&mut test, offset, &expected, "reply 3 started");
    test.shutdown();
    test.assert_prompts(&expected);
}

fn wait_resize_draft(test: &mut TerminalTest, offset: usize, fragments: &[&str]) {
    test.wait_until("literal draft retained in physical composer rows", |test| {
        test.composer_rows_since(offset).is_some_and(|rows| {
            fragments
                .iter()
                .all(|fragment| rows.iter().filter(|row| row.contains(fragment)).count() == 1)
        })
    });
}

fn wait_resize_reply(test: &mut TerminalTest, offset: usize, expected: &[&str], output: &str) {
    test.wait_until("correlated reply consumed with exact prompt sequence", |test| {
        let prompts = test.prompts();
        let Some(prompt) = prompts.last() else { return false };
        let journal = test.journal();
        let events = &journal[offset..];
        prompts.len() == expected.len()
            && events.iter().any(|event| {
                event["event"] == "user_message_started"
                    && event["message_uuid"] == prompt["message_uuid"]
                    && event["session_id"] == prompt["session_id"]
            })
            && events.iter().any(|event| {
                event["event"] == "turn_complete" && event["session_id"] == prompt["session_id"]
            })
            && test.screen().contains(output)
            && test.screen().contains("[READY]")
    });
    test.assert_prompts(expected);
}

#[test]
fn tips_setting_preserves_activity_without_empty_messages_through_real_config_saves() {
    let mut test = TerminalTest::start("hold-activity-off", 3);
    test.submit("NO_OUTPUT_YET", "NO_OUTPUT_YET");
    test.wait_journal("reply-held");
    test.wait_until("activity without an empty response or disabled tips", |test| {
        command_audit::activity_matches(test, true, false)
    });
    for enabled in [true, false, true] {
        test.submit("/config", "/config");
        test.wait_settings_ready("Show tips");
        test.select_setting("Show tips");
        let before = test.commands("mutate_setting").len();
        test.send(b" ");
        test.wait_setting(
            "profile/settings.json",
            "/spinnerTipsEnabled",
            Some(&Value::Bool(enabled)),
        );
        test.wait_until("matching save result", |test| {
            let commands = test.commands("mutate_setting");
            commands.len() == before + 1
                && test.journal().iter().any(|e| {
                    e["event"] == "settings_result"
                        && e["request_id"] == commands[before]["request_id"]
                        && e["session_id"] == "fake-session"
                        && e["result"]["persistence"] == "saved"
                })
        });
        assert_eq!(test.commands("mutate_setting")[before]["mutation"]["value"], enabled);
        test.send(b"\x1b");
        test.wait_until("acknowledged tips in activity region", |test| {
            command_audit::activity_matches(test, true, enabled)
        });
        for (rows, cols) in [(25, 61), (SHORT_ROWS, COLS)] {
            test.resize_and_wait_for_draw(rows, cols);
            test.wait_until("resize preserves activity and tips preference", |test| {
                command_audit::activity_matches(test, true, enabled)
            });
        }
    }
    test.signal("requires_action");
    test.wait_until("waiting removes transient activity", |test| {
        command_audit::activity_matches(test, false, false)
    });
    test.signal("running");
    test.wait_until("running restores saved tips and activity", |test| {
        command_audit::activity_matches(test, true, true)
    });
    test.signal("done");
    test.wait_until("completion removes transient activity", |test| {
        command_audit::activity_matches(test, false, false) && test.screen().contains("[READY]")
    });
    assert_eq!(test.commands("mutate_setting").len(), 3);
    assert!(
        test.commands("mutate_setting")
            .iter()
            .all(|c| c["mutation"]["id"] == "spinnerTipsEnabled"
                && c["session_id"] == "fake-session")
    );
    test.assert_prompts(&["NO_OUTPUT_YET"]);
    test.shutdown();
}

#[test]
fn slash_description_stays_on_one_row_across_resizes() {
    let mut test = TerminalTest::start("slash-preview", 2);
    test.paste("/previewl");
    test.wait_region_text(0, "hint", "/previewlong");
    for cols in [42, 140] {
        let offset = test.log_offset();
        test.resize_and_wait_for_draw(25, cols);
        test.wait_region_text(offset, "hint", "First line");
        let (_, rows) = test.captured_region(offset, "hint").expect("slash menu");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].contains("> /previewlong"));
        assert!(rows[0].trim_end().ends_with('…'), "{rows:?}");
        assert!(!rows[0].contains("HIDDEN_END"));
    }
    test.send(b"\t");
    test.wait_composer_text(0, "/previewlong");
    test.finish_replay();
}

#[test]
fn queued_send_now_interrupts_once_and_keeps_hidden_messages_and_draft() {
    let mut test = TerminalTest::start("hold-send-now", 2);
    test.submit("START_SEND", "START_SEND");
    test.wait_screen("reply 1 started");
    let prompts = ["START_SEND", "EARLY_ITEM", "ITEM_A", "ITEM_B", "ITEM_C"];
    for text in &prompts[1..] {
        let offset = test.log_offset();
        test.submit(text, text);
        test.wait_region_text(offset, "hint", text);
    }
    test.wait_region_text(0, "hint", "send all now");
    let offset = test.log_offset();
    test.paste("DRAFT_SEND");
    test.wait_composer_text(offset, "DRAFT_SEND");
    test.send(b"\x1bs");
    test.wait_turn_finished("reply 2 started");
    let requests = test.commands("send_queued_now");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["message_uuid"], test.prompts()[4]["message_uuid"]);
    assert!(test.commands("cancel_turn").is_empty());
    test.assert_prompts(&prompts);
    test.wait_composer_text(offset, "DRAFT_SEND");
    let history = test.transcript_rows().join("\n");
    for text in prompts {
        assert_eq!(history.matches(text).count(), 1);
    }
    assert!(!history.contains("Interrupted fixture turn"));
    test.finish_replay();
}

#[test]
fn activity_stays_above_queue_and_out_of_scrollback_through_wait_resize_and_completion() {
    let mut test = TerminalTest::start("hold-activity-audit", 3);
    test.submit("START_ACTIVITY", "START_ACTIVITY");
    test.wait_until(
        "activity without an empty assistant message and with real committed user history",
        |test| {
            test.captured_region(0, "activity").is_some_and(|(_, rows)| !rows.is_empty())
                && test
                    .committed_rows()
                    .is_some_and(|rows| rows.iter().any(|row| row.contains("START_ACTIVITY")))
                && test
                    .captured_region(0, "live")
                    .is_some_and(|(_, rows)| !rows.iter().any(|row| assistant_marker(row)))
        },
    );
    test.signal("thinking");
    test.wait_region_text(0, "live", "Thinking");
    test.submit("QUEUED_ACTIVITY", "QUEUED_ACTIVITY");
    // Enter is deferred until the input drain settles. A following paste must
    // start only after the queue has accepted this draft.
    test.wait_region_text(0, "hint", "QUEUED_ACTIVITY");
    let offset = test.log_offset();
    test.paste("DRAFT_ACTIVITY");
    test.wait_composer_text(offset, "DRAFT_ACTIVITY");
    test.wait_region_text(0, "hint", "QUEUED_ACTIVITY");
    let mut transient = test.assert_activity_regions(true);
    test.assert_no_transient_history(&transient);
    test.resize_and_wait_for_draw(25, 61);
    transient.extend(test.assert_activity_regions(true));
    test.assert_no_transient_history(&transient);
    let offset = test.log_offset();
    test.signal("requires_action");
    test.wait_until(
        "required input suppresses transient thinking/activity while preserving queued input",
        |test| {
            test.captured_region(offset, "activity").is_some_and(|(_, rows)| rows.is_empty())
                && test.captured_region(offset, "live").is_some_and(|(_, rows)| {
                    !rows.iter().any(|row| assistant_marker(row) && row.contains("Thinking"))
                })
                && test
                    .captured_region(offset, "hint")
                    .is_some_and(|(_, rows)| rows.iter().any(|row| row.contains("QUEUED_ACTIVITY")))
                && test
                    .captured_region(offset, "editor")
                    .is_some_and(|(_, rows)| rows.iter().any(|row| row.contains("DRAFT_ACTIVITY")))
        },
    );
    test.assert_no_transient_history(&transient);
    test.signal("running");
    test.wait_region_text(0, "live", "Thinking");
    transient.extend(test.assert_activity_regions(true));
    test.assert_no_transient_history(&transient);
    let offset = test.log_offset();
    test.signal("working");
    test.wait_until("ordinary activity resumes without temporary thinking", |test| {
        test.captured_region(offset, "live").is_some_and(|(_, rows)| {
            !rows.iter().any(|row| assistant_marker(row) && row.contains("Thinking"))
        }) && test.captured_region(offset, "activity").is_some_and(|(_, rows)| !rows.is_empty())
    });
    transient.extend(test.assert_activity_regions(false));
    test.assert_no_transient_history(&transient);
    test.resize_and_wait_for_draw(SHORT_ROWS, COLS);
    test.assert_no_transient_history(&transient);
    let offset = test.journal().len();
    test.signal("done");
    wait_resize_reply(&mut test, offset, &["START_ACTIVITY", "QUEUED_ACTIVITY"], "reply 2 started");
    test.wait_until("activity removed while exact draft remains editable", |test| {
        test.captured_region(0, "activity").is_some_and(|(_, rows)| rows.is_empty())
            && test
                .captured_region(0, "editor")
                .is_some_and(|(_, rows)| rows.iter().any(|row| row.contains("DRAFT_ACTIVITY")))
    });
    test.wait_until(
        "real foreground history committed before checking transient exclusion",
        |test| {
            test.committed_rows().is_some_and(|rows| {
                rows.iter().any(|row| row.contains("START_ACTIVITY"))
                    && rows.iter().any(|row| row.contains("QUEUED_ACTIVITY"))
            }) && test.committed_source("streamed line ") == Some(vec![1, 2, 3])
        },
    );
    let rows = test.transcript_rows();
    for temporary in transient {
        assert!(
            !rows.iter().any(|row| row.trim() == temporary),
            "transient activity entered history: {temporary}"
        );
    }
    let offset = test.journal().len();
    test.submit_draft();
    wait_resize_reply(
        &mut test,
        offset,
        &["START_ACTIVITY", "QUEUED_ACTIVITY", "DRAFT_ACTIVITY"],
        "reply 3 started",
    );
    test.finish_replay();
}

#[test]
fn trust_prompt_names_the_directory_that_yes_will_save() {
    let test = TerminalTest::start("hold-success", 1);

    // `start` answered Yes, so the profile now holds the key the prompt was
    // about. The harness starts with an absolute `--dir`, which a temp
    // directory behind a symlink (macOS) spells differently from its key.
    let saved: Value = serde_json::from_slice(
        &std::fs::read(test.temp.path().join("profile").join(".claude.json")).expect("saved trust"),
    )
    .expect("trust json");
    let keys: Vec<&String> = saved["projects"].as_object().expect("projects").keys().collect();
    assert_eq!(keys.len(), 1, "{keys:?}");

    let rows: Vec<String> = test
        .trust_prompt
        .lines()
        .map(|row| {
            let inside = row.trim_start_matches('\u{2502}').trim_end_matches('\u{2502}');
            inside.strip_prefix(' ').unwrap_or(inside).trim_end().to_owned()
        })
        .collect();
    let row_of = |text: &str| {
        rows.iter()
            .position(|row| row.starts_with(text))
            .unwrap_or_else(|| panic!("no {text:?} row: {}", test.trust_prompt))
    };
    let path = row_of("Path: ");

    // The path may wrap; its later rows are indented under the label.
    let shown: String = std::iter::once(&rows[path]["Path: ".len()..])
        .chain(
            rows[path + 1..]
                .iter()
                .map_while(|row| row.strip_prefix("      ").filter(|rest| !rest.trim().is_empty())),
        )
        .collect();
    let expected = test.project_dir().canonicalize().expect("resolved fixture project");
    assert_eq!(
        Path::new(&shown).canonicalize().expect("displayed project exists"),
        expected,
        "display must identify fixture project"
    );
    assert_eq!(
        Path::new(keys[0]).canonicalize().expect("trusted project exists"),
        expected,
        "trust must be saved for fixture project"
    );
    assert!(Path::new(keys[0]).is_absolute(), "{}", keys[0]);
    assert!(!test.trust_prompt.contains("Unknown Project"), "{}", test.trust_prompt);
}

#[test]
fn queued_prompt_starts_once_after_active_reply_and_preserves_the_next_draft() {
    let mut test = TerminalTest::start("hold-success", 3);
    test.submit("FIRST", "FIRST");
    test.wait_held_reply(3);
    test.submit("QUEUED 界", "QUEUED 界");
    test.wait_region_text(0, "hint", "QUEUED 界");
    assert!(
        !test
            .captured_region(0, "live")
            .expect("live region")
            .1
            .iter()
            .any(|row| row.contains("QUEUED 界"))
    );
    let offset = test.log_offset();
    test.paste("UNSENT 🦀");
    test.wait_composer_text(offset, "UNSENT 🦀");
    test.resize_and_wait_for_draw(25, 61);
    test.wait_region_text(0, "hint", "QUEUED 界");
    test.assert_prompts(&["FIRST", "QUEUED 界"]);
    let queued_id = test.prompts()[1]["message_uuid"].clone();
    assert!(
        test.journal()
            .iter()
            .any(|e| e["event"] == "user_message_queued" && e["message_uuid"] == queued_id)
    );
    let offset = test.journal().len();
    test.release();
    wait_resize_reply(&mut test, offset, &["FIRST", "QUEUED 界"], "reply 2 started");
    assert!(
        !test
            .captured_region(0, "hint")
            .expect("hint region")
            .1
            .iter()
            .any(|row| row.contains("QUEUED 界"))
    );
    test.wait_region_text(0, "editor", "UNSENT 🦀");
    test.assert_turn_source("FIRST", Some("QUEUED 界"), 3);
    test.assert_turn_source("QUEUED 界", None, 3);
    let offset = test.journal().len();
    test.submit_draft();
    wait_resize_reply(&mut test, offset, &["FIRST", "QUEUED 界", "UNSENT 🦀"], "reply 3 started");
    test.finish_replay();
}

#[test]
fn cancelling_a_stream_preserves_the_draft_and_allows_the_next_turn() {
    let mut test = TerminalTest::start("hold-success", 3);
    test.submit("CANCEL_ME", "CANCEL_ME");
    test.wait_held_reply(3);
    let offset = test.log_offset();
    test.paste("AFTER_CANCEL 界");
    test.wait_composer_text(offset, "AFTER_CANCEL 界");
    test.send(b"\x1b");
    test.wait_until("cancel acknowledged for the active session and rendered as ready", |test| {
        test.journal()
            .iter()
            .any(|e| e["event"] == "turn_interrupt_receipt" && e["session_id"] == "fake-session")
            && test.screen().contains("[READY]")
    });
    let cancels = test.commands("cancel_turn");
    assert_eq!(cancels.len(), 1);
    assert_eq!(cancels[0]["session_id"], "fake-session");
    assert_eq!(cancels[0]["message_uuid"], test.prompts()[0]["message_uuid"]);
    let request_id = cancels[0]["request_id"].as_str().expect("correlated interrupt");
    assert!(
        test.journal()
            .iter()
            .any(|e| e["event"] == "turn_interrupt_receipt" && e["request_id"] == request_id)
    );
    test.assert_ordered_reply(3);
    for (rows, cols) in [(25, 61), (38, 87)] {
        let offset = test.log_offset();
        test.resize_and_wait_for_draw(rows, cols);
        test.wait_composer_text(offset, "AFTER_CANCEL 界");
    }
    test.assert_prompts(&["CANCEL_ME"]);
    let offset = test.journal().len();
    test.submit_draft();
    wait_resize_reply(&mut test, offset, &["CANCEL_ME", "AFTER_CANCEL 界"], "reply 2 started");
    test.assert_turn_source("CANCEL_ME", Some("AFTER_CANCEL 界"), 3);
    test.assert_turn_source("AFTER_CANCEL 界", None, 3);
    test.finish_replay();
}

#[test]
fn permission_accept_and_deny_survive_resize_and_send_one_correlated_response() {
    for (keys, option) in [(b"\r".as_slice(), "allow-once"), (b"\x1b".as_slice(), "deny-once")] {
        let mut test = TerminalTest::start("permission", 3);
        test.submit("PERMISSION", "PERMISSION");
        test.wait_screen_with("Allow once", &["Deny once"]);
        test.resize_keeping(25, 61, &["Allow once", "Deny once"]);
        test.resize_keeping(38, 87, &["Allow once", "Deny once"]);
        assert!(test.commands("permission_response").is_empty());
        test.send(keys);
        test.wait_screen("[READY]");
        let responses = test.commands("permission_response");
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0]["session_id"], "fake-session");
        assert_eq!(responses[0]["tool_call_id"], "fixture-tool");
        assert_eq!(
            responses[0]["outcome"],
            serde_json::json!({"outcome": "selected", "option_id": option})
        );
        test.submit("AFTER_DIALOG", "AFTER_DIALOG");
        test.wait_screen("reply 2 started");
        test.assert_prompts(&["PERMISSION", "AFTER_DIALOG"]);
        test.shutdown();
    }
}

#[test]
fn permission_dismissal_preserves_scrollback_and_draft_without_resize() {
    for (keys, option) in [(b"\r".as_slice(), "allow-once"), (b"\x1b".as_slice(), "deny-once")] {
        let mut test = TerminalTest::start("permission-after-history", 48);
        test.seed_native_history();
        test.submit("REQUEST_PERMISSION", "REQUEST_PERMISSION");
        test.wait_journal("permission-held");
        test.paste("PRESERVED_DRAFT");
        test.wait_screen("PRESERVED_DRAFT");
        test.release();
        test.wait_screen("Tab to focus");
        test.send(b"\t");
        test.wait_screen_with("Allow once", &["Deny once"]);
        let offset = test.raw_offset();
        test.send(keys);
        test.wait_until("correlated permission response and restored editable draft", |test| {
            let responses = test.commands("permission_response");
            responses.len() == 1
                && responses[0]["tool_call_id"] == "fixture-tool"
                && test.screen().contains("[READY]")
                && test.screen().contains("PRESERVED_DRAFT")
                && !test.screen().contains("Allow once")
                && !test.screen().contains("Deny once")
        });
        let responses = test.commands("permission_response");
        assert_eq!(responses[0]["session_id"], "fake-session");
        assert_eq!(
            responses[0]["outcome"],
            serde_json::json!({"outcome":"selected","option_id":option})
        );
        let raw = test.raw_since(offset);
        for clear in [b"\x1b[2J", b"\x1b[3J"] {
            assert!(!raw.windows(4).any(|w| w == clear));
        }
        test.assert_native_history();
        test.paste("!");
        test.wait_screen("PRESERVED_DRAFT!");
        test.submit_draft();
        test.wait_screen("reply 3 started");
        test.assert_prompts(&["NATIVE_HISTORY_REQUEST", "REQUEST_PERMISSION", "PRESERVED_DRAFT!"]);
        test.shutdown();
    }
}

#[test]
fn question_selection_and_cancellation_survive_resize_without_submitting_a_prompt() {
    for answered in [true, false] {
        let mut test = TerminalTest::start("question", 3);
        test.submit("QUESTION", "QUESTION");
        test.wait_screen_with("Choose fixture destination", &["Beta"]);
        test.resize_keeping(25, 61, &["Choose fixture destination", "Beta"]);
        test.resize_keeping(38, 87, &["Choose fixture destination", "Beta"]);
        assert!(test.commands("question_response").is_empty());
        if answered {
            test.send(b"\x1b[C"); // Select Beta.
            test.send(b"\t"); // Edit notes while the question owns focus.
            test.send(b"fixture note");
            test.wait_screen("fixture note");
            test.resize_keeping(25, 61, &["fixture note"]);
            test.resize_keeping(38, 87, &["fixture note"]);
            test.send(b"\t");
            test.send(b"\r");
        } else {
            test.send(b"\x1b");
        }
        test.wait_screen("[READY]");
        let responses = test.commands("question_response");
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0]["session_id"], "fake-session");
        assert_eq!(responses[0]["tool_call_id"], "fixture-tool");
        if answered {
            assert_eq!(responses[0]["outcome"]["outcome"], "answered");
            assert_eq!(responses[0]["outcome"]["selected_option_ids"], serde_json::json!(["beta"]));
            assert_eq!(responses[0]["outcome"]["annotation"]["notes"], "fixture note");
        } else {
            assert_eq!(responses[0]["outcome"], serde_json::json!({"outcome": "cancelled"}));
        }
        test.submit("AFTER_QUESTION", "AFTER_QUESTION");
        test.wait_screen("reply 2 started");
        test.assert_prompts(&["QUESTION", "AFTER_QUESTION"]);
        test.shutdown();
    }
}

#[test]
fn bridge_eof_and_malformed_output_report_failure_and_exit_without_extra_submission() {
    for scenario in ["hold-eof", "hold-malformed"] {
        let mut test = TerminalTest::start(scenario, 3);
        test.submit("FAIL_BRIDGE", "FAIL_BRIDGE");
        test.wait_journal("reply-held");
        test.paste("UNSENT_AT_FAILURE 界");
        test.wait_screen("UNSENT_AT_FAILURE 界");
        test.resize(25, 61);
        test.resize(38, 87);
        test.release();
        let status = test.child.wait_for_exit(Duration::from_secs(15)).expect("bounded fatal exit");
        assert!(!status.success(), "protocol failure must produce a failing exit status");
        test.assert_prompts(&["FAIL_BRIDGE"]);
        let raw = test.wait_final_output(if scenario == "hold-eof" {
            "exited before completing the protocol"
        } else {
            "failed to decode bridge event json"
        });
        assert!(!raw.contains(OWNED_REGION_ERROR));
        if scenario == "hold-malformed" {
            assert_eq!(
                test.commands("shutdown").len(),
                1,
                "a live failed bridge must be shut down"
            );
        }
    }
}

#[test]
fn git_diff_loads_refreshes_and_returns_to_chat_without_submitting_a_prompt() {
    let mut test = TerminalTest::start("hold-success", 8);
    test.submit("go", "go");
    test.wait_journal("reply-held");
    test.wait_screen("streamed line 8");
    let project = test.temp.path().join("project");
    let initialized = std::process::Command::new("git")
        .current_dir(&project)
        .args(["init", "-q"])
        .output()
        .expect("initialize Git fixture");
    assert!(initialized.status.success());
    std::fs::create_dir(project.join("src")).expect("source directory");
    for (name, content) in
        [("a", "DIFF_A_CONTENT\n"), ("b", "DIFF_B_CONTENT\n"), ("d", "DIFF_D_CONTENT\n")]
    {
        std::fs::write(project.join(format!("src/{name}.txt")), content)
            .expect("untracked fixture");
    }
    std::fs::write(
        project.join("src/c.txt"),
        format!("DIFF_C_FIRST\n{}DIFF_C_LAST\n", "middle line\n".repeat(80)),
    )
    .expect("long fixture");
    let right_pane = |test: &TerminalTest, first_col: usize, rows: usize| {
        let output = test.output.lock().expect("output lock");
        let screen = output.parser.screen();
        let (height, width) = screen.size();
        let (height, width) = (height.get(), width.get());
        (3..height.min(u16::try_from(rows + 3).expect("test rows")))
            .map(|row| {
                (u16::try_from(first_col).expect("test column")..width - 1)
                    .filter_map(|col| screen.cell(row, col))
                    .map(vt100::Cell::contents)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    test.submit("/diff", "/diff");
    test.wait_until("selected file A loaded in the diff pane", |test| {
        right_pane(test, 30, 32).contains("DIFF_A_CONTENT")
    });
    assert!(test.output.lock().expect("output lock").parser.screen().alternate_screen());
    test.send(b"\x1b[B\x1b[C"); // Select B and focus its content.
    test.wait_until("selected file B loaded in the diff pane", |test| {
        right_pane(test, 30, 32).contains("DIFF_B_CONTENT")
    });
    std::fs::remove_file(project.join("src/b.txt")).expect("undo file B addition");
    test.send(b"r");
    test.wait_until("refresh selects C and removes B's preview", |test| {
        let content = right_pane(test, 30, 32);
        content.contains("DIFF_C_FIRST") && !content.contains("DIFF_B_CONTENT")
    });
    // Down must scroll C, not select D: content focus must survive the refresh.
    test.send("\x1b[B".repeat(90).as_bytes());
    test.wait_until("file C scrolled to its last line", |test| {
        right_pane(test, 30, 32).contains("DIFF_C_LAST")
    });
    test.resize_and_wait_for_draw(25, 120);
    test.send("\x1b[B".repeat(90).as_bytes());
    test.wait_until("file C remains navigable after resize", |test| {
        right_pane(test, 41, 19).contains("DIFF_C_LAST")
    });
    assert!(!project.join(".git/index").exists(), "review must not create the Git index");
    test.send(b"\x03");
    test.wait_screen("streamed line 8");
    assert!(!test.output.lock().expect("output lock").parser.screen().alternate_screen());
    test.assert_prompts(&["go"]);
    test.release();
    test.wait_journal("turn_complete");
    test.submit("after diff", "after diff");
    test.wait_screen("reply 2 started");
    test.assert_prompts(&["go", "after diff"]);
    test.shutdown();
}

#[test]
fn structured_settings_editor_adds_individual_rules_and_preserves_them_on_resize() {
    let mut test = TerminalTest::start("hold-success", 8);
    std::fs::write(
        test.temp.path().join("profile/settings.json"),
        r#"{"permissions":{"defaultMode":"default"}}"#,
    )
    .expect("initial settings");
    test.submit("go", "go");
    test.wait_journal("reply-held");
    test.submit("/permissions", "/permissions");
    test.wait_settings_ready("Permissions: deny rules");
    test.send(b" ");
    test.wait_screen("Ctrl+S save");
    test.send(b"a");
    test.paste("Bash(git push *)");
    test.send(b"\r");
    test.wait_screen("Bash(git push *)");
    for (rows, cols) in [(18, 61), (38, 87), (55, 120)] {
        test.resize_keeping(rows, cols, &["Bash(git push *)"]);
    }
    test.send(b"\x13");
    test.wait_until("settings mutation", |test| test.commands("mutate_setting").len() == 1);
    assert_eq!(
        test.commands("mutate_setting")[0]["mutation"]["value"],
        serde_json::json!(["Read(./.env)", "Bash(git push *)"])
    );
    test.wait_settings_saved("2 items", "Bash(git push *)");
    let document: Value = serde_json::from_str(
        &std::fs::read_to_string(test.temp.path().join("profile/settings.json"))
            .expect("saved file"),
    )
    .expect("settings object");
    assert_eq!(
        document["permissions"]["deny"],
        serde_json::json!(["Read(./.env)", "Bash(git push *)"])
    );
    assert_eq!(document["permissions"]["defaultMode"], "default");
    test.send(b"\x1b");
    test.wait_screen("streamed line 8");
    test.assert_prompts(&["go"]);
    test.release();
    test.wait_journal("turn_complete");
    test.shutdown();
}

#[test]
fn local_plugin_loading_holds_then_applies_the_same_folder_without_persistent_settings() {
    let mut test = TerminalTest::start_with_auth("hold-local-plugin", 8, Some("plugin-inventory"));
    test.submit("go", "go");
    test.wait_journal("reply-held");
    test.submit("/plugins", "/plugins");
    test.wait_screen("Plugin inventory refreshed");
    test.send(b"\x1b[D");
    test.wait_screen("Session attachments");
    test.send(b"l");
    test.wait_screen("Local plugin directory:");
    let folder = "./plugin folder";
    std::fs::create_dir(test.temp.path().join("project/plugin folder")).expect("local folder");
    test.paste(folder);
    test.wait_screen(folder);
    test.send(b"\r");
    test.wait_screen("invalidate prompt cache?");
    assert_eq!(test.commands("reload_plugins").len(), 1);
    assert!(!test.screen().contains("Version: 1.2.3"));
    test.send(b"\x1b[B\r");
    test.wait_screen_with("Version: 1.2.3", &["Local Fixture", "Source: Session"]);
    let reloads = test.commands("reload_plugins");
    assert_eq!(reloads.len(), 2);
    for reload in &reloads {
        assert_eq!(reload["add_plugins"], serde_json::json!([folder]));
    }
    assert_ne!(reloads[0]["force"], true);
    assert_eq!(reloads[1]["force"], true);
    assert_ne!(reloads[0]["request_id"], reloads[1]["request_id"]);
    for (rows, cols) in [(18, 50), (38, 87), (55, 120)] {
        test.resize_keeping(rows, cols, &["Local Fixture", "Source: Session"]);
    }
    assert!(!test.temp.path().join("profile/settings.json").exists());
    assert!(!test.temp.path().join("profile/plugins/installed_plugins.json").exists());
    assert!(!test.temp.path().join("project/.claude/settings.json").exists());
    test.send(b"\x1b");
    test.wait_screen("streamed line 8");
    test.assert_prompts(&["go"]);
    test.release();
    test.wait_journal("turn_complete");
    test.shutdown();
}

#[test]
fn guided_hook_creation_survives_resize_and_saves_a_complete_hook_with_existing_data() {
    let mut test = TerminalTest::start("hold-hooks", 8);
    std::fs::write(
        test.temp.path().join("profile/settings.json"),
        r#"{"permissions":{"defaultMode":"default"},"unrelated":"keep"}"#,
    )
    .expect("initial settings");
    test.submit("go", "go");
    test.wait_journal("reply-held");
    test.submit("/hooks", "/hooks");
    test.wait_settings_ready("Definitions");
    test.send(b"\r");
    test.wait_screen("Stop");
    test.send(b"a");
    test.wait_screen("Choose event");
    test.send(b"\x1b[H\r");
    test.wait_screen("Matcher (optional)");
    test.paste("Write|Edit");
    test.send(b"\r");
    test.wait_screen("Choose action");
    test.wait_screen("mcp_tool");
    test.send(b"\r");
    test.wait_screen("Command *");
    test.paste("npm run lint");
    test.send(b"\r");
    test.wait_screen("Review");
    test.send(b"\r\x1b[B");
    for (rows, cols) in [(16, 42), (38, 87), (55, 120)] {
        test.resize_keeping(rows, cols, &["npm run lint"]);
    }
    test.send(b"\x13");
    test.wait_until("hook settings mutation", |test| test.commands("mutate_setting").len() == 1);
    let expected = serde_json::json!({"PreToolUse":[{"matcher":"Write|Edit","hooks":[{"type":"command","command":"npm run lint"}]}],"Stop":[{"hooks":[{"type":"command","command":"keep-original","future":"keep"}]}]});
    assert_eq!(test.commands("mutate_setting")[0]["mutation"]["value"], expected);
    test.wait_setting("profile/settings.json", "/hooks", Some(&expected));
    let saved: Value = serde_json::from_slice(
        &std::fs::read(test.temp.path().join("profile/settings.json")).expect("saved file"),
    )
    .expect("settings JSON");
    assert_eq!(saved["hooks"], expected);
    assert_eq!(saved["unrelated"], "keep");
    assert_eq!(saved["permissions"]["defaultMode"], "default");
    test.wait_settings_saved("2 entries", "npm run lint");
    test.send(b"\x1b");
    test.wait_screen("streamed line 8");
    test.assert_prompts(&["go"]);
    test.release();
    test.wait_journal("turn_complete");
    test.shutdown();
}

#[test]
fn unicode_pastes_cross_the_placeholder_boundary_without_payload_loss() {
    let mut test = TerminalTest::start_with_options(
        "stream",
        3,
        None,
        &[
            "--log-filter",
            "warn,app.lifecycle=debug,app.render=debug,bridge.protocol=debug,app.paste=debug",
        ],
        false,
    );
    let mut expected = Vec::new();
    for chars in [999, 1000, 1001] {
        let prefix = "Unicode 界 🦀\n";
        let suffix = format!("\nEDGE_{chars}");
        let payload = format!(
            "{prefix}{}{suffix}",
            "x".repeat(chars - prefix.chars().count() - suffix.chars().count())
        );
        let start_marker = "\x1b[200~";
        let framed_input = format!("{start_marker}{payload}\x1b[201~");
        // Exercise transport fragmentation on native Unix PTYs. ConPTY
        // converts fragmented escape sequences into console key records, so
        // Windows receives the complete terminal paste action in one write.
        if cfg!(windows) {
            test.send(framed_input.as_bytes());
        } else {
            // The start marker stays whole: a read that ends on its ESC byte
            // is an Esc key press, not the beginning of a paste.
            let (start, rest) = framed_input.as_bytes().split_at(start_marker.len());
            test.send(start);
            for byte in rest {
                test.send(&[*byte]);
            }
        }
        let inline_marker = format!("EDGE_{chars}");
        let visible =
            test.wait_for("completed paste rendered inline or as a placeholder", |test| {
                let screen = test.screen();
                (screen.contains("[Pasted Text") || screen.contains(&inline_marker))
                    .then_some(screen)
            });
        let collapsed = visible.contains("[Pasted Text");
        test.resize(25, 61);
        test.resize(38, 87);
        test.submit_draft();
        let reply = format!("reply {} started", expected.len() + 1);
        test.wait_screen(&reply);
        expected.push(payload);
        let texts: Vec<_> = expected.iter().map(String::as_str).collect();
        test.assert_prompts(&texts);
        let prompts = test.prompts();
        let pastes = prompts.last().expect("prompt recorded")["inline_pastes"].as_array();
        assert_eq!(pastes.map_or(0, Vec::len), usize::from(collapsed));
        if collapsed {
            assert_eq!(
                pastes.expect("folded paste")[0].as_str(),
                expected.last().map(String::as_str)
            );
        }
    }
    test.shutdown();
}

#[test]
fn a_stream_error_preserves_the_next_unsent_draft_through_resize() {
    for (scenario, recoverable, cause) in [
        ("hold-error", false, "Fixture service unavailable"),
        ("hold-limit-error", true, "Fixture usage limit reached"),
    ] {
        let mut test = TerminalTest::start(scenario, 8);
        test.submit("go", "❯ go");
        test.wait_held_reply(8);
        let offset = test.log_offset();
        test.paste("NEXT_DRAFT 界 🦀\nkeep this paragraph");
        test.wait_native_composer(offset, "NEXT_DRAFT 界 🦀", "keep this paragraph");
        let offset = test.journal().len();
        test.release();
        test.wait_until("correlated error consumed", |test| {
            test.journal()
                .iter()
                .skip(offset)
                .any(|e| e["event"] == "turn_error" && e["session_id"] == "fake-session")
                && test.screen().contains(cause)
        });
        for (rows, cols) in [(55, 120), (38, 87)] {
            let offset = test.log_offset();
            test.resize_and_wait_for_draw(rows, cols);
            test.wait_native_composer(offset, "NEXT_DRAFT 界 🦀", "keep this paragraph");
        }
        test.assert_prompts(&["go"]);
        if recoverable {
            let offset = test.journal().len();
            test.submit_draft();
            wait_resize_reply(
                &mut test,
                offset,
                &["go", "NEXT_DRAFT 界 🦀\nkeep this paragraph"],
                "reply 2 started",
            );
        } else {
            test.wait_region_text(0, "editor", "Input disabled");
            test.assert_prompts(&["go"]);
        }
        test.finish_replay();
    }
}

#[test]
fn scheduler_and_queue_times_stay_in_their_tool_cards_after_terminal_replay() {
    let mut test = TerminalTest::start("tool-times-presentation", 0);
    test.submit("Show saved tool times", "Show saved tool times");
    test.wait_turn_finished("Notification ID: delivery-a");
    for dimensions in [None, Some((28, 65)), Some((55, 100))] {
        if let Some((rows, cols)) = dimensions {
            test.resize_and_wait_for_draw(rows, cols);
        }
        test.wait_until("timestamped tool cards in terminal history", |test| {
            let rows = test.transcript_rows();
            let Some(create) = rows.iter().position(|row| row.contains("CronCreate")) else {
                return false;
            };
            let Some(drain) = rows.iter().position(|row| row.contains("ReadNotifications")) else {
                return false;
            };
            create < drain
                && rows[create..drain].iter().any(|row| row.contains("Next run: 2026-03-29 01:30Z"))
                && rows[create..drain].iter().any(|row| row.contains("Schedule ID: create-a"))
                && rows[drain..].iter().any(|row| row.contains("Remaining: 4"))
                && rows[drain..].iter().any(|row| row.contains("Read at: 2026-03-29 01:10Z"))
                && rows[drain..].iter().any(|row| row.contains("Notification ID: delivery-a"))
                && rows[drain..].iter().any(|row| row.contains("Arrived at: 2026-03-29 01:00Z"))
        });
    }
    test.shutdown();
}

#[test]
fn presentation_clocks_and_copy_picker_navigation_survive_terminal_resize() {
    let mut test = TerminalTest::start("presentation", 3);
    test.submit("Clock test", "Clock test");
    test.wait_until("message-associated clocks", command_audit::message_clocks_match);
    test.submit("/copy", "/copy");
    test.wait_screen_with("Code block 1 (rust)", &["Copy last response"]);
    test.send(b"\x1b[B");
    test.wait_until("code choice selected", command_audit::code_choice_selected);
    test.resize_and_wait_for_draw(24, 42);
    test.wait_until("same code choice selected after resize", command_audit::code_choice_selected);
    test.send(b"\x1b");
    test.wait_screen("Type a message");
    test.submit("Follow up", "Follow up");
    test.wait_turn_finished("reply 2 started");
    test.assert_prompts(&["Clock test", "Follow up"]);
    test.shutdown();
}

#[test]
fn final_resume_output_decodes_cursor_spacing_and_requires_the_complete_session() {
    for (raw, expected) in [
        (b"\r\nResume this session: claude-rs resume fake-session\r\n".as_slice(), true),
        (b"\r\nResume this session: claude-rs resume\x1b[1Cfake-session\r\n".as_slice(), true),
        (b"\r\nResume this session: claude-rs resumefake-session\r\n".as_slice(), false),
        (b"\r\nResume this session: claude-rs resume other-session\r\n".as_slice(), false),
        (b"\r\nResume this session: claude-rs resume\x1b[1Cfake-".as_slice(), false),
    ] {
        assert_eq!(
            rendered_final_output(raw, 28, 61).contains("claude-rs resume fake-session"),
            expected,
            "{raw:?}"
        );
    }
}

#[test]
fn captured_regions_preserve_cursor_skipped_spaces_and_unicode_without_neighboring_rows() {
    let mut parser = capture_parser(4, 40);
    parser.process(
        "outside\r\n\u{2502} NATIVE\x1b[1CFORM\x1b[1C\u{754c} e\u{301} \u{2502}\r\noutside"
            .as_bytes(),
    );
    assert_eq!(
        screen_region(parser.screen(), 1, 2, 2, 21),
        "NATIVE FORM \u{754c} e\u{301} \u{2502}"
    );
    assert_eq!(screen_region(parser.screen(), 1, 2, 9, 13), "FORM");
}

#[test]
fn scrollback_capture_honors_split_saved_lines_erasure_without_changing_visible_rows() {
    let mut parser = capture_parser(4, 20);
    parser.process(b"old row\r\nvisible 1\r\nvisible 2\r\nvisible 3\r\nvisible 4");
    let visible = parser.screen().contents();
    let cursor = parser.screen().cursor_position();
    parser.screen_mut().set_scrollback(usize::MAX);
    assert!(parser.screen().scrollback() > 0);
    assert!(parser.screen().contents().contains("old row"));
    parser.screen_mut().set_scrollback(0);
    parser.process(b"\x1b[");
    parser.process(b"3J");
    parser.screen_mut().set_scrollback(usize::MAX);
    assert_eq!(parser.screen().scrollback(), 0);
    assert_eq!(parser.screen().contents(), visible);
    assert_eq!(parser.screen().cursor_position(), cursor);
}

#[test]
fn completed_transcript_remains_scrollable_after_zoom_in_and_out() {
    for mode in ["live", "reading", "active-code"] {
        let mut test = TerminalTest::start(
            if mode == "active-code" { "replay-code-audit" } else { "native-surfaces" },
            if mode == "active-code" { 12 } else { 80 },
        );
        test.seed_native_history();
        if mode == "reading" {
            test.send(b"\x1b[5~");
            test.wait_region_text(0, "hint", "Reading output");
        } else if mode == "active-code" {
            test.submit("UNFINISHED_CODE_BLOCK", "UNFINISHED_CODE_BLOCK");
            test.wait_until("correlated code prefix rendered", |test| {
                test.prompts().last().is_some_and(|prompt| {
                    test.journal().iter().any(|e| {
                        e["name"] == "reply-held" && e["message_uuid"] == prompt["message_uuid"]
                    })
                }) && test.ordered_source("code line ") == (1..=12).collect::<Vec<_>>()
            });
        }
        let sizes: &[(u16, u16)] = if mode == "active-code" {
            &[(30, 64), (120, 120)]
        } else if mode == "reading" {
            &[(30, 64), (55, 120)]
        } else {
            &[(30, 64), (2, 64), (1, 64), (55, 120), (38, 87)]
        };
        for &(rows, cols) in sizes {
            test.resize_and_wait_for_draw(rows, cols);
            test.wait_until("complete source retained across the current dimensions", |test| {
                test.committed_native_words().as_ref() == Some(&native_history_words())
            });
            assert_eq!(test.committed_native_words(), Some(native_history_words()));
            if cols == 64 {
                assert!(
                    test.transcript_rows()
                        .iter()
                        .any(|r| r.contains("NATIVE_ROW_024") && !r.contains("NATIVE_END_024")),
                    "source must actually wrap at the narrow width"
                );
            }
            if mode == "active-code" {
                assert_eq!(test.ordered_source("code line "), (1..=12).collect::<Vec<_>>());
            }
            if mode == "reading" && rows > 2 {
                test.wait_region_text(0, "hint", "Reading output");
                test.assert_native_reading_slice();
            }
        }
        if mode == "active-code" {
            let offset = test.journal().len();
            test.release();
            test.wait_until("code completion consumed with complete prefix and suffix", |test| {
                test.journal()
                    .iter()
                    .skip(offset)
                    .any(|e| e["event"] == "turn_complete" && e["session_id"] == "fake-session")
                    && test.screen().contains("[READY]")
                    && test.ordered_source("code line ") == (1..=12).collect::<Vec<_>>()
            });
            assert_eq!(test.committed_native_words(), Some(native_history_words()));
            let offset = test.raw_offset();
            test.submit("NEXT_ORDINARY_TURN", "NEXT_ORDINARY_TURN");
            test.wait_turn_finished("reply 3 started");
            assert_eq!(test.ordered_source("code line "), (1..=12).collect::<Vec<_>>());
            assert_eq!(test.committed_native_words(), Some(native_history_words()));
            assert!(
                !test.raw_since(offset).windows(4).any(|w| w == b"\x1b[3J"),
                "completed resize must not purge on a later ordinary turn"
            );
            test.assert_prompts(&[
                "NATIVE_HISTORY_REQUEST",
                "UNFINISHED_CODE_BLOCK",
                "NEXT_ORDINARY_TURN",
            ]);
        } else {
            test.assert_prompts(&["NATIVE_HISTORY_REQUEST"]);
        }
        test.finish_replay();
        test.assert_native_history();
    }
}

#[test]
fn reading_output_stays_anchored_through_streaming_resize_and_explicit_return_live() {
    for saved_off in [false, true] {
        let mut test = TerminalTest::start("hold-reading-presentation", 200);
        test.submit("READING_SOURCE", "READING_SOURCE");
        test.wait_reading_burst(80);
        if saved_off {
            test.submit("/config", "/config");
            test.wait_settings_ready("Auto-scroll");
            test.select_setting("Auto-scroll");
            test.send(b"\x1b[C");
            test.wait_setting(
                "profile/settings.json",
                "/autoScrollEnabled",
                Some(&Value::Bool(false)),
            );
            test.send(b"\x1b");
        } else {
            test.send(b"\x1b[5~");
        }
        test.wait_region_text(0, "hint", "Reading output");
        let pinned =
            test.reading_anchor().expect("first visible reading source and viewport offset");
        test.release();
        test.wait_reading_burst(120);
        assert_eq!(
            test.reading_anchor(),
            Some(pinned),
            "new output must not move a pinned reading view"
        );
        test.resize_and_wait_for_draw(25, 64);
        test.wait_until("reading anchor and viewport offset restored at the new size", |test| {
            test.reading_anchor() == Some(pinned)
        });
        test.send(b"\x1b[1;5F");
        test.wait_screen("streamed line 120");
        let after_jump = test.reading_anchor().expect("anchor after explicit live jump");
        test.signal("second");
        test.wait_reading_burst(160);
        if saved_off {
            assert_eq!(
                test.reading_anchor(),
                Some(after_jump),
                "saved Off still prevents following after explicit jump"
            );
            assert!(
                !test
                    .captured_region(0, "live")
                    .expect("live region")
                    .1
                    .iter()
                    .any(|r| r.contains("streamed line 160"))
            );
        } else {
            test.wait_screen("streamed line 160");
            assert_ne!(
                test.reading_anchor(),
                Some(after_jump),
                "enabled following must advance with subsequent output"
            );
        }
        test.signal("third");
        test.wait_reading_burst(200);
        test.wait_screen("[READY]");
        if saved_off {
            assert_eq!(test.reading_anchor(), Some(after_jump));
            let saved: Value = serde_json::from_slice(
                &std::fs::read(test.temp.path().join("profile/settings.json"))
                    .expect("saved preferences"),
            )
            .expect("settings JSON");
            assert_eq!(saved["autoScrollEnabled"], false);
        }
        if saved_off {
            test.send(b"\x1b[1;5F");
            test.wait_screen("streamed line 200");
        }
        test.wait_committed_reply(200);
        test.assert_prompts(&["READING_SOURCE"]);
        test.finish_replay();
    }
}

#[allow(clippy::expect_used)]
fn notification_bells(test: &TerminalTest) -> usize {
    let output = test.output.lock().expect("captured terminal");
    let mut in_osc = false;
    let mut bells = 0;
    for (index, byte) in output.raw.iter().enumerate() {
        if *byte == b']' && index > 0 && output.raw[index - 1] == 0x1b {
            in_osc = true;
        }
        if *byte == 7 {
            if !in_osc {
                bells += 1;
            }
            in_osc = false;
        }
        if *byte == b'\\' && index > 0 && output.raw[index - 1] == 0x1b {
            in_osc = false;
        }
    }
    bells
}

#[test]
fn notifications_follow_focus_saved_categories_and_sdk_delivery_provenance_in_a_real_terminal() {
    let mut test = TerminalTest::start_with_options(
        "notifications",
        3,
        None,
        &["--diagnostics-preset", "full"],
        false,
    );
    test.send(b"\x1b[O"); // Focus lost.
    test.submit("Notify test", "Notify test");
    test.wait_journal("turn_complete");
    test.wait_until("one proactive bell", |test| notification_bells(test) == 1);
    test.wait_screen("Native notice 1"); // A visible notice does not imply a desktop alert.
    test.send(b"\x1b[I"); // Focus gained.
    test.submit("Focused test", "Focused test");
    // The bell count is only meaningful once the app has applied the turn.
    test.wait_screen_with("Native notice 2", &["[READY]"]);
    assert_eq!(notification_bells(&test), 1);
    test.submit("/config", "/config");
    test.wait_settings_ready("Notification method");
    test.select_setting("Notify when Claude requests it");
    test.send(b" "); // On -> Off, immediate acknowledged save.
    test.wait_setting(
        "app-config/settings.json",
        "/notifications/modelDirected",
        Some(&Value::Bool(false)),
    );
    test.send(b"\x1b");
    test.wait_screen("Type a message");
    test.send(b"\x1b[O");
    test.submit("Disabled category", "Disabled category");
    test.wait_screen_with("Native notice 3", &["[READY]"]);
    assert_eq!(notification_bells(&test), 1);
    // On macOS the launch directory can resolve through /var to /private/var.
    let profile =
        test.temp.path().join("app-config/settings.json").canonicalize().expect("saved profile");
    let saved: Value = serde_json::from_slice(&std::fs::read(&profile).expect("saved categories"))
        .expect("category JSON");
    assert_eq!(saved["notifications"]["modelDirected"], false);
    assert_eq!(saved["notifications"]["turnComplete"], false);
    assert_eq!(saved["notifications"]["actionsRequired"], true);
    for command in ["inspect_settings", "mutate_setting"] {
        let requests = test.commands(command);
        assert!(!requests.is_empty(), "missing {command}");
        for request in requests {
            let selected =
                Path::new(request["app_settings_path"].as_str().expect("selected profile"));
            assert!(selected.is_absolute(), "{command} received {selected:?}");
            assert_eq!(selected.canonicalize().expect("selected profile exists"), profile);
        }
    }
    assert_eq!(
        std::fs::read_to_string(test.temp.path().join("project/app-config/settings.json"))
            .expect("project-local preferences"),
        r#"{"notifications":{"modelDirected":false}}"#
    );
    test.assert_prompts(&["Notify test", "Focused test", "Disabled category"]);
    test.shutdown();
    let diagnostics = std::fs::read_to_string(test.temp.path().join("runtime.log"))
        .expect("notification diagnostics");
    let records: Vec<Value> = diagnostics
        .lines()
        .map(|line| serde_json::from_str(line).expect("diagnostic JSON"))
        .collect();
    for reason in
        ["duplicate", "replay", "upstream_local_delivery", "terminal_focused", "category_disabled"]
    {
        assert!(
            records
                .iter()
                .any(|record| record["target"] == "app.notify" && record["reason"] == reason),
            "missing {reason}"
        );
    }
    assert!(records.iter().any(|record| record["event_name"] == "notification_focus_observed"
        && record["terminal_focused"] == false));
    let bell = records
        .iter()
        .find(|record| {
            record["event_name"] == "notification_transport_result" && record["transport"] == "bell"
        })
        .expect("bell result");
    assert_eq!(bell["outcome"], "success");
    assert_eq!(bell["span"]["tool_call_id"], "push-1");
}

/// The Status tab's "Session name" row, once it shows `name`.
fn status_name_row(test: &TerminalTest, name: &str) -> Option<String> {
    test.screen()
        .lines()
        .find(|line| line.contains("Session name") && line.contains(name))
        .map(str::to_owned)
}

/// The rename dialog's rows below its field, inside the borders, up to the
/// bottom border: `(rows under the field, help line)`.
fn rename_dialog(test: &TerminalTest, field: &str) -> Option<(Vec<String>, String)> {
    let screen = test.screen();
    let lines: Vec<&str> = screen.lines().collect();
    let title = lines.iter().position(|line| line.contains("Rename session"))?;
    let inner = |line: &str| line.trim().trim_matches('│').trim().to_owned();
    let body: Vec<String> = lines[title + 1..]
        .iter()
        .take_while(|line| !line.contains('└'))
        .map(|line| inner(line))
        .collect();
    let field_row = body.iter().position(|row| row.contains(field))?;
    let help = body.iter().rev().find(|row| !row.is_empty())?.clone();
    Some((body[field_row + 1..].to_vec(), help))
}

/// The text shown directly beneath the rename field, before the dim hint.
fn text_beneath_rename_field(rows: &[String]) -> String {
    rows.iter()
        .take_while(|row| !row.contains("Leave the field empty"))
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn status_rename_waits_for_the_saved_session_and_reports_only_in_status() {
    let mut test = TerminalTest::start("status-rename", 3);
    test.submit("/status", "/status");
    test.wait_for("the unnamed session in Status", |test| {
        status_name_row(test, "(unnamed session)")
    });

    // A fresh session has no transcript: the dialog opens, editable, with
    // confirmation disabled and the warning beneath the field.
    test.send(b"r");
    let (rows, help) = test.wait_for("the not-saved warning", |test| {
        rename_dialog(test, "Custom session name").filter(|(rows, _)| {
            text_beneath_rename_field(rows).contains("after this session is saved")
        })
    });
    assert!(help.contains("Esc") && !help.contains("Enter"), "{rows:?}");
    test.paste("early");
    test.wait_for("the edited draft", |test| rename_dialog(test, "early"));
    test.send(b"\r");
    test.send(b"\x1b");
    test.wait_until("the dialog to close", |test| !test.screen().contains("Rename session"));

    // A message saves the session.
    test.send(b"\x1b");
    test.wait_screen("Type a message");
    test.submit("hello", "hello");
    test.wait_turn_finished("Saved reply");
    // The bridge reads commands in order, so a rename sent by that Enter would
    // be journaled before this prompt's turn finished.
    assert!(test.commands("rename_session").is_empty(), "Enter must not rename an unsaved session");
    test.submit("/status", "/status");
    test.wait_for("Status", |test| status_name_row(test, "(unnamed session)"));
    test.send(b"r");
    let (rows, help) = test
        .wait_for("an enabled rename dialog", |test| rename_dialog(test, "Custom session name"));
    assert_eq!(text_beneath_rename_field(&rows), "", "the warning is gone");
    assert!(help.contains("Enter") && help.contains("Esc"));

    // The SDK's failure stays in the dialog with the draft.
    test.paste("fail-me");
    test.wait_for("the failing draft", |test| rename_dialog(test, "fail-me"));
    test.send(b"\r");
    test.wait_for("the rename failure in the dialog", |test| {
        rename_dialog(test, "fail-me")
            .filter(|(rows, _)| rows.iter().any(|row| row.contains("failed to rename session")))
    });
    test.send(&[0x7f; 7]);
    test.paste("demo-488");
    test.wait_for("the new draft", |test| rename_dialog(test, "demo-488"));
    test.send(b"\r");
    test.wait_for("the new name in Status", |test| status_name_row(test, "demo-488"));
    assert!(!test.screen().contains("Rename session"), "success closes the dialog");
    let titles: Vec<_> =
        test.commands("rename_session").iter().map(|command| command["title"].clone()).collect();
    assert_eq!(titles, ["fail-me", "demo-488"]);
    assert!(test.commands("rename_session").iter().all(|c| c["session_id"] == "fake-session"));
    assert!(command_audit::saved_title(&test, "fake-session", "demo-488"));

    // Neither outcome reaches the chat.
    test.send(b"\x1b");
    test.wait_screen("Type a message");
    let chat = test.transcript_rows().join("\n");
    assert!(!chat.contains("failed to rename") && !chat.contains("Renamed session"), "{chat}");

    // The fixture's `/clear` starts an unsaved session the listing names after the command.
    test.submit_command("/clear");
    test.wait_journal("session_replaced");
    test.submit("/status", "/status");
    test.wait_for("the cleared session in Status", |test| {
        status_name_row(test, "(unnamed session)")
    });
    assert!(status_name_row(&test, "/clear").is_none());
    test.send(b"r");
    test.wait_for("the not-saved warning for the new session", |test| {
        rename_dialog(test, "Custom session name").filter(|(rows, _)| {
            text_beneath_rename_field(rows).contains("after this session is saved")
        })
    });
    test.shutdown();

    // The SDK-advertised /rename route remains distinct from the host dialog.
    let mut sdk = TerminalTest::start("session-name", 3);
    sdk.submit_command("/rename probe-e2e");
    sdk.wait_turn_finished("Session renamed to: probe-e2e");
    sdk.assert_prompts(&["/rename probe-e2e"]);
    assert_eq!(sdk.prompts()[0]["session_id"], "fake-session");
    assert!(sdk.commands("rename_session").is_empty());
    sdk.submit("/status", "/status");
    sdk.wait_for("SDK title applied to session name row", |test| {
        status_name_row(test, "probe-e2e")
    });
    sdk.shutdown();
}

#[test]
fn reload_reports_the_reloaded_counts_and_then_a_half_that_failed() {
    for scenario in ["reload", "reload-expired"] {
        let mut test = TerminalTest::start(scenario, 3);
        test.submit_command("/reload");
        if scenario == "reload" {
            test.wait_turn_finished("Reloaded skills (2) and output styles (3)");
            test.submit_command("/reload");
            test.wait_turn_finished("Could not reload output styles: style directory unreadable");
            let rows = test.transcript_rows();
            let failure = rows
                .iter()
                .position(|row| row.contains("Could not reload output styles"))
                .expect("partial notice");
            let notice = rows[failure.saturating_sub(1)..=failure].join("\n");
            assert!(
                notice.contains("Reloaded skills (3)"),
                "successful half accompanies failed half: {notice}"
            );
            assert_eq!(test.commands("reload_skills_and_styles").len(), 2);
        } else {
            // Delivered bridge queue expiry; no claim of a real ten-second wait.
            test.wait_turn_finished("Nothing was reloaded");
            assert!(
                test.transcript_rows()
                    .iter()
                    .any(|row| row.contains("Reload did not start within 10 s"))
            );
            assert_eq!(test.commands("reload_skills_and_styles").len(), 1);
        }
        assert!(
            test.commands("reload_skills_and_styles")
                .iter()
                .all(|c| c["session_id"] == "fake-session")
        );
        test.assert_prompts(&[]);
        test.submit("AFTER_RELOAD", "AFTER_RELOAD");
        test.wait_turn_finished("reply 1 started");
        test.assert_prompts(&["AFTER_RELOAD"]);
        test.shutdown();
    }
}

/// The Markdown the `export` scenario's saved conversation must produce, after the header.
const EXPORTED_BODY: &str = "## User\n\nList the files\n\n## Assistant\n\nListing now.\n\n### Tool: Bash - ls -la\n\nResult:\n\n```\nREADME.md\nsrc\n```\n\nFixing the note.\n\n### Tool: Edit - notes.txt\n\n```diff\n--- notes.txt\n+++ notes.txt\n@@ -1,2 +1,2 @@\n keep\n-old\n+new\n```\n\n";

#[test]
fn export_writes_the_saved_conversation_and_never_overwrites_it() {
    let mut test = TerminalTest::start("export", 3);
    test.submit_command("/export transcript.md");
    let target = test.project_dir().join("transcript.md");
    test.wait_until("complete explicit export", |test| {
        command_audit::complete_export(&target, &test.project_dir())
    });
    test.wait_turn_finished("Exported the conversation to");
    assert_eq!(test.commands("export_session_history").len(), 1);
    assert_eq!(test.commands("export_session_history")[0]["session_id"], "fake-session");
    test.assert_prompts(&[]);

    let sentinel = b"INDEPENDENT_EXISTING_FILE\n\x00Keep every byte\xff\n";
    std::fs::write(&target, sentinel).expect("independent pre-existing data");
    test.submit_command("/export transcript.md");
    test.wait_until("overwrite refused", |test| {
        test.screen()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("already exists and will not be overwritten.")
    });
    assert_eq!(std::fs::read(&target).expect("existing file"), sentinel);
    assert_eq!(test.commands("export_session_history").len(), 1, "refusal must not fetch history");

    test.submit_command("/export");
    test.wait_until("complete default export", |test| {
        std::fs::read_dir(test.project_dir()).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("export-fake-session-")
                    && name.ends_with("Z.md")
                    && name.len() == "export-fake-session-20261013T123045Z.md".len()
                    && command_audit::complete_export(&entry.path(), &test.project_dir())
            })
        })
    });
    test.wait_until("default export acknowledged", |test| {
        test.commands("export_session_history").len() == 2 && test.screen().contains("[READY]")
    });
    assert_eq!(std::fs::read(&target).expect("existing file"), sentinel);
    test.assert_prompts(&[]);
    test.shutdown();
}

/// A terminal outside Windows sends Ctrl+V as one press byte and no release.
/// Without a display server the clipboard cannot be opened, and the app has to
/// say so: silence means the key never reached the clipboard path.
#[test]
#[cfg(target_os = "linux")]
fn ctrl_v_press_reaches_the_clipboard_path_without_a_key_release() {
    let mut test = TerminalTest::start_without_env(
        "stream",
        3,
        None,
        &[],
        false,
        &["DISPLAY", "WAYLAND_DISPLAY"],
    );
    test.send(b"\x16");
    test.wait_screen("system clipboard");
    test.assert_prompts(&[]);
    test.shutdown();
}

/// Ignored by default because it overwrites the system clipboard. CI runs it; locally:
/// `cargo test --test terminal_resize -- --ignored system_clipboard`.
/// Headless Linux needs a display server, for example `xvfb-run -a`.
#[test]
#[ignore = "overwrites the system clipboard and needs a display server on Linux"]
fn ctrl_v_attaches_the_system_clipboard_image_and_sends_it_with_the_prompt() {
    use base64::Engine as _;

    // Two colours in a 4x2 layout, so swapped channels or dimensions are visible.
    let rgba: Vec<u8> = [[255, 0, 0, 255], [0, 0, 255, 255]]
        .into_iter()
        .flat_map(|pixel: [u8; 4]| std::iter::repeat_n(pixel, 4))
        .flatten()
        .collect();
    // The clipboard owner has to outlive the read on X11 and Wayland.
    let mut clipboard = arboard::Clipboard::new().expect("system clipboard");
    clipboard
        .set_image(arboard::ImageData { width: 4, height: 2, bytes: rgba.clone().into() })
        .expect("put the image on the clipboard");

    let mut test = TerminalTest::start("stream", 3);
    test.send(b"\x16");
    test.wait_screen("[Image #1]");
    test.submit_draft();
    test.wait_until("the prompt reaches the bridge", |test| !test.prompts().is_empty());

    let prompts = test.prompts();
    assert_eq!(prompts.len(), 1, "one submission");
    let chunks = prompts[0]["chunks"].as_array().expect("prompt chunks");
    let images: Vec<_> = chunks.iter().filter(|chunk| chunk["kind"] == "image").collect();
    assert_eq!(images.len(), 1, "the prompt must carry the clipboard image: {chunks:?}");
    assert_eq!(images[0]["value"]["mime_type"], "image/png");
    let png = base64::engine::general_purpose::STANDARD
        .decode(images[0]["value"]["data"].as_str().expect("image data"))
        .expect("base64 payload");
    let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .expect("PNG payload")
        .into_rgba8();
    assert_eq!((decoded.width(), decoded.height()), (4, 2));
    assert_eq!(decoded.into_raw(), rgba);
    test.assert_prompts(&["[Image #1]"]);
    test.shutdown();
    drop(clipboard);
}

#[test]
fn app_preferences_are_isolated_from_an_inherited_profile_for_reads_and_writes() {
    fn dismiss_footer_and_settings(test: &mut TerminalTest) {
        test.send(b"\x1b");
        test.wait_until("footer editor closed", |test| {
            let rows = test.screen_rows();
            rows.iter().any(|row| row.contains("Footer") && row.contains("Custom layout"))
                && !rows.iter().any(|row| row.contains("Running subagents"))
        });
        // Consecutive raw Escape bytes can decode as one Alt+Escape on Unix.
        test.send(b"\x1b");
    }

    let inherited = tempfile::tempdir().expect("inherited app profile");
    let inherited_path = inherited.path().join("settings.json");
    let original = include_str!("fixtures/app-settings/hidden-subagents.json");
    std::fs::write(&inherited_path, original).expect("conflicting inherited preferences");
    let mut preferences: Value = serde_json::from_str(original).expect("app fixture");
    preferences["presentation"]["footer"][0]["visible"] = Value::Bool(true);
    let preferences = preferences.to_string();
    let mut test = TerminalTest::start_with_profile(
        "agents",
        3,
        None,
        &[],
        false,
        &[],
        AppProfileFixture {
            inherited_directory: Some(inherited.path()),
            pause_at_trust: false,
            contents: Some(&preferences),
        },
    );
    test.wait_screen("[AGENTS:1]");
    test.submit("/config", "/config");
    test.wait_settings_ready("Footer");
    let inspections = test.commands("inspect_settings");
    let inspected_path = inspections.last().expect("settings inspection")["app_settings_path"]
        .as_str()
        .expect("app settings path");
    assert_eq!(
        Path::new(inspected_path),
        test.temp.path().join("app-config").join("settings.json"),
        "verify the selected profile before editing any preferences"
    );
    test.select_setting("Footer");
    test.send(b"\r");
    test.wait_screen("Running subagents");
    // The fixture explicitly puts Running subagents first in the editor.
    test.send(b" ");
    test.wait_until("footer saved in the isolated app profile", |test| {
        std::fs::read(test.temp.path().join("app-config/settings.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .and_then(|saved| saved["presentation"]["footer"].as_array().cloned())
            .is_some_and(|fields| {
                fields
                    .iter()
                    .any(|field| field["id"] == "runningSubagents" && field["visible"] == false)
            })
    });
    dismiss_footer_and_settings(&mut test);
    test.wait_until("saved footer hides count", |test| {
        test.screen_rows().iter().any(|row| row.contains("[READY]") && !row.contains("AGENTS:"))
    });
    test.submit("/config", "/config");
    test.wait_settings_ready("Footer");
    test.select_setting("Footer");
    test.send(b"\r");
    test.wait_until("reopened footer retains hidden choice", |test| {
        test.screen_rows()
            .iter()
            .any(|row| row.contains("Running subagents") && row.contains("[ ]"))
    });
    dismiss_footer_and_settings(&mut test);
    test.wait_screen("Type a message");
    test.send(b"\x1b[D");
    test.wait_screen_with("Review parser", &["Subagents", "running"]);
    test.send(b"\x1b[A");
    test.wait_until("hidden count does not hide selected agent", |test| {
        test.screen().contains("Check the parser for edge cases")
    });
    test.send(b"\x1b");
    test.wait_screen("Type a message");
    assert!(
        test.screen_rows().iter().any(|row| row.contains("[READY]") && !row.contains("AGENTS:"))
    );
    test.assert_prompts(&[]);
    test.shutdown();
    assert_eq!(std::fs::read(&inherited_path).expect("inherited preferences"), original.as_bytes());
    let saved: Value = serde_json::from_slice(
        &std::fs::read(test.temp.path().join("app-config/settings.json"))
            .expect("isolated preferences"),
    )
    .expect("saved JSON");
    assert_eq!(saved["unrelated"], "preserve this profile");
    // Start a fresh app with the bytes actually saved above. Reopening an
    // editor alone could keep passing with a broken startup preference reader.
    command_audit::reload_hidden_footer(inherited.path(), &saved.to_string());
    assert_eq!(
        std::fs::read(&inherited_path).expect("inherited profile remains untouched"),
        original.as_bytes()
    );
}

#[test]
fn agents_view_opens_from_an_empty_composer_stops_a_running_subagent_and_returns_to_chat() {
    let mut test = TerminalTest::start("agents", 3);
    // A draft keeping Left as cursor movement is covered by the app key tests.
    test.wait_screen("[AGENTS:1]");
    test.send(b"\x1b[D");
    let screen = test.wait_screen_with(
        "Check the parser for edge cases",
        &["Subagents", "running", "Inspect docs", "Prompt", "Transcript: not saved yet"],
    );
    assert!(!screen.contains("Watch logs"), "background shells are not listed:\n{screen}");
    assert_eq!(test.commands("list_subagents").len(), 1);

    test.send(b"s");
    test.wait_screen("stopped");
    let stops = test.commands("stop_subagent");
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0]["task_id"], "agent-running");

    // Selecting the completed subagent previews the response it ended with.
    test.send(b"\x1b[B");
    test.wait_screen_with("Docs path checked", &["Saved response", "Transcript: saved"]);
    // Opening it shows the read the preview came from: the bridge's first answer.
    test.send(b"\r");
    test.wait_screen_with(
        "Inspect the docs",
        &["System reminder", "Hand the report back when done.", "step 1", "r refresh"],
    );
    // r reads it again and shows the step the second answer adds.
    test.send(b"r");
    test.wait_screen_with("step 2", &["Docs path checked"]);
    let reads = test.commands("get_subagent_messages");
    assert!(reads.iter().all(|read| read["agent_id"] == "agent-done"), "{reads:?}");
    test.send(b"\x1b");
    test.wait_screen("Review parser");
    test.send(b"\x1b");
    test.wait_screen("Type a message");

    test.submit("/agents", "/agents");
    test.wait_screen("Review parser");
    assert_eq!(test.commands("list_subagents").len(), 2);
    test.send(b"\x1b");
    test.wait_screen("Type a message");
    test.submit("after agents", "after agents");
    test.wait_screen("reply 1 started");
    test.assert_prompts(&["after agents"]);
    test.shutdown();
}

#[test]
#[allow(clippy::expect_used)]
fn a_bad_dir_or_bridge_script_exits_before_the_terminal_is_touched() {
    let temp = tempfile::tempdir().expect("tempdir");
    let profile = temp.path().join("profile");
    let file = temp.path().join("notes.txt");
    std::fs::write(&file, "").expect("file");
    let cases = [
        ("--dir", temp.path().join("missing")),
        ("--dir", file),
        ("--bridge-script", temp.path().join("missing-bridge.js")),
    ];
    for (flag, path) in cases {
        let pair = native_pty_system().openpty(pty_size(SHORT_ROWS, COLS)).expect("open pty");
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_claude-rs"));
        configure_test_profiles(&mut command, temp.path());
        command.arg("--no-update-check");
        command.arg(flag);
        command.arg(&path);
        command.cwd(temp.path());
        let writer = Arc::new(Mutex::new(pair.master.take_writer().expect("pty writer")));
        let reader = pair.master.try_clone_reader().expect("pty reader");
        let process = pair.slave.spawn_command(command).expect("spawn claude-rs");
        let mut child = TestChild { process, writer: Arc::clone(&writer) };
        drop(pair.slave);
        let output = capture_output(reader, writer);

        let status = child.wait_for_exit(WAIT_LIMIT).expect("claude-rs exits on its own");
        assert_eq!(status.exit_code(), 2, "{flag}");
        // The child's exit is the signal. ConPTY keeps the pseudo console open after the
        // child exits, so the PTY never reaches EOF on Windows; wait for the error text the
        // reader thread has not yet drained instead.
        let expected = path.display().to_string();
        let started = Instant::now();
        while !output.lock().expect("output lock").parser.screen().contents().contains(&expected) {
            assert!(started.elapsed() < WAIT_LIMIT, "{flag}: error text never reached the screen");
            std::thread::sleep(Duration::from_millis(20));
        }
        #[cfg(unix)]
        while !output.lock().expect("output lock").ended {
            assert!(started.elapsed() < WAIT_LIMIT, "PTY stayed open after exit");
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = output.lock().expect("output lock");
        let screen = output.parser.screen().contents();
        assert!(screen.contains(flag) && screen.contains(&path.display().to_string()), "{screen}");
        assert!(!screen.contains("Trust this project"), "{screen}");
        // Mode changes (alternate screen, focus reporting, keyboard enhancement) are CSI
        // sequences with a `?`, `<` or `>` marker. ConPTY writes its own on Windows.
        #[cfg(unix)]
        {
            let raw = String::from_utf8_lossy(&output.raw);
            for marker in ["\x1b[?", "\x1b[<", "\x1b[>"] {
                assert!(!raw.contains(marker), "{flag}: {}", tail(&raw, 400));
            }
        }
        assert_eq!(std::fs::read_dir(&profile).expect("profile").count(), 0, "{flag}");
    }
}

#[test]
fn mcp_elicitation_forms_preserve_typed_answers_queue_focus_and_resize_controls() {
    let mut test = TerminalTest::start("elicitation", 3);
    test.submit("start forms", "start forms");
    test.wait_screen_with("FIRST-FORM", &["fixture-forms", "1 waiting", "amount (required)"]);
    test.send(b"0");
    test.wait_screen("[0|]");
    test.send(b"\t");
    test.wait_screen("\u{203a} confirm (required)");
    test.send(b"\t"); // Optional note.
    test.wait_screen("\u{203a} note (optional, omitted)");
    test.send(b"\x0f"); // Ctrl+O: include an explicitly empty string.
    test.wait_screen("note (optional, included)");
    test.send(b"\t"); // Multi-select.
    test.wait_screen("\u{203a} tags (required)");
    test.send(b" ");
    test.wait_screen("[x] red");
    test.resize_keeping(25, 61, &["› tags (required)", "[x] red"]);
    test.resize_keeping(38, 87, &["› tags (required)", "[x] red"]);
    test.send(b"\t");
    test.wait_screen("\u{203a} Accept");
    test.send(b"\r");
    test.wait_screen_with("SECOND-FORM", &["0 waiting", "label (required)"]);
    let responses = test.commands("elicitation_response");
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["elicitation_request_id"], "form-a");
    assert_eq!(responses[0]["action"], "accept");
    assert_eq!(responses[0]["session_id"], "fake-session");
    assert_eq!(
        responses[0]["content"],
        serde_json::json!({"amount":0,"confirm":false,"note":"","tags":["red"]})
    );
    test.send(b"\x1b");
    test.wait_until("second form cancelled", |test| {
        test.commands("elicitation_response").len() == 2
    });
    let responses = test.commands("elicitation_response");
    assert_eq!(responses[1]["elicitation_request_id"], "form-b");
    assert_eq!(responses[1]["action"], "cancel");
    assert_eq!(responses[1]["session_id"], "fake-session");
    test.assert_prompts(&["start forms"]);
    assert!(responses[1].get("content").is_none());
    assert!(
        !std::fs::read_to_string(test.temp.path().join("runtime.log"))
            .unwrap()
            .contains("FIRST-FORM"),
        "request content is not diagnostic metadata"
    );
    test.shutdown();
}

// E4/E5 share one independent source oracle. Every retained source word is
// compared in order; middle-row loss, duplication and truncation must fail.
fn native_history_words() -> Vec<String> {
    (1..=48)
        .flat_map(|n| {
            [
                format!("NATIVE_ROW_{n:03}"),
                format!("NATIVE_copper_{n:03}"),
                format!("NATIVE_river_{n:03}"),
                format!("NATIVE_END_{n:03}"),
            ]
        })
        .collect()
}

fn destructive_clears(raw: &[u8]) -> Vec<Vec<u8>> {
    [b"\x1b[2J".as_slice(), b"\x1b[3J", b"\x1bc"]
        .into_iter()
        .filter(|sequence| raw.windows(sequence.len()).any(|window| window == *sequence))
        .map(<[u8]>::to_vec)
        .collect()
}

fn alternate_transitions(raw: &[u8]) -> Vec<bool> {
    raw.windows(8)
        .filter_map(|window| match window {
            b"\x1b[?1049h" => Some(true),
            b"\x1b[?1049l" => Some(false),
            _ => None,
        })
        .collect()
}

#[allow(clippy::expect_used, clippy::panic)]
impl TerminalTest {
    fn log_offset(&self) -> usize {
        std::fs::read(self.temp.path().join("runtime.log")).expect("runtime log").len()
    }

    fn deliver_same_size_resize(&mut self, log_offset: usize) {
        self.resize(SHORT_ROWS, COLS);
        let received = |test: &Self| {
            test.runtime_records_since(log_offset).iter().any(|r| {
                r["event_name"] == "terminal_resize_same_size_ignored"
                    && r["current_width"] == COLS
                    && r["current_height"] == SHORT_ROWS
            })
        };
        // This deadline only decides whether the native PTY coalesced the
        // request. It never substitutes for actual application receipt below.
        let started = Instant::now();
        while !received(self) && started.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(20));
        }
        if !received(self) {
            self.deliver_native_event(None, "native-resize-delivery.json");
        }
        self.wait_until("actual same-size native resize reached the application", received);
    }

    fn deliver_native_event(&mut self, keys: Option<&Path>, report_name: &str) {
        // Tests run in parallel and share one helper path. Without the lock, every test that finds
        // the helper stale compiles it at once, and on Windows the later writers fail because the
        // first one holds the file.
        static COMPILE: Mutex<()> = Mutex::new(());
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let source = root.join("tests/fixtures/terminal-resize-event.rs");
        let target =
            std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
        let helper = target.join(if cfg!(windows) {
            "terminal-resize-event.exe"
        } else {
            "terminal-resize-event"
        });
        let compiling = COMPILE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let stale = std::fs::metadata(&helper).and_then(|m| m.modified()).ok()
            < std::fs::metadata(&source).and_then(|m| m.modified()).ok();
        if stale {
            let compiled = std::process::Command::new("rustc")
                .args(["--edition=2024", "-Dwarnings"])
                .arg(&source)
                .arg("-o")
                .arg(&helper)
                .output()
                .expect("compile native resize fixture");
            assert!(
                compiled.status.success(),
                "native fixture compile: {}",
                String::from_utf8_lossy(&compiled.stderr)
            );
        }
        drop(compiling);
        let report = self.temp.path().join(report_name);
        let mut command = std::process::Command::new(&helper);
        command
            .arg(self.child.process.process_id().expect("owned app PID").to_string())
            .arg(&report);
        if let Some(keys) = keys {
            command.arg(keys);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // No extra console window.
        }
        let result = command.output().expect("deliver native resize event");
        assert!(
            result.status.success(),
            "native input fixture failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(report.exists(), "native fixture must record actual delivery");
    }

    fn raw_offset(&self) -> usize {
        self.output.lock().expect("output lock").raw.len()
    }

    fn raw_since(&self, offset: usize) -> Vec<u8> {
        self.output.lock().expect("output lock").raw[offset..].to_vec()
    }

    fn physical_contents(&self) -> Vec<Vec<String>> {
        let output = self.output.lock().expect("output lock");
        let screen = output.parser.screen();
        let (height, width) = screen.size();
        (0..height.get())
            .map(|row| {
                (0..width.get())
                    .map(|col| {
                        let text = screen.cell(row, col).expect("physical cell").contents();
                        if text.is_empty() { " ".to_owned() } else { text.to_owned() }
                    })
                    .collect()
            })
            .collect()
    }

    fn native_words(&self) -> Vec<String> {
        replay_audit::native_tokens(&self.transcript_rows())
    }

    fn wait_native_history(&mut self) {
        self.wait_until("complete independently ordered native history", |test| {
            test.native_words() == native_history_words()
        });
        let mut screen = self.output.lock().expect("output lock").parser.screen().clone();
        screen.set_scrollback(usize::MAX);
        assert!(screen.scrollback() > 0, "history must genuinely enter terminal scrollback");
        assert!(
            screen.rows(0, screen.size().1.get()).any(|row| row.contains("NATIVE_ROW_001")),
            "the first source row must be retained in scrollback"
        );
    }

    fn assert_native_history(&self) {
        assert_eq!(self.native_words(), native_history_words(), "complete ordered history once");
    }

    fn region(&self, top: u16, bottom: u16, left: u16, right: u16) -> String {
        let output = self.output.lock().expect("output lock");
        let screen = output.parser.screen();
        screen_region(screen, top, bottom, left, right)
    }

    fn wait_native_composer(&mut self, offset: usize, first: &str, second: &str) {
        self.wait_until("both draft lines in the current physical composer", |test| {
            let records = test.runtime_records_since(offset);
            let Some(draw) =
                records.iter().rev().find(|r| r["event_name"] == "inline_chat_viewport_draw")
            else {
                return false;
            };
            let Some(top) = draw["editor_top"].as_u64().and_then(|n| u16::try_from(n).ok()) else {
                return false;
            };
            let Some(height) = draw["editor_height"].as_u64().and_then(|n| u16::try_from(n).ok())
            else {
                return false;
            };
            let output = test.output.lock().expect("output lock");
            let screen = output.parser.screen();
            if draw["terminal_height"] != screen.size().0.get()
                || draw["terminal_width"] != screen.size().1.get()
            {
                return false;
            }
            drop(output);
            let composer = test.region(top, top + height, 0, u16::MAX);
            composer.contains(first) && composer.contains(second)
        });
    }

    fn seed_native_history(&mut self) {
        self.submit("NATIVE_HISTORY_REQUEST", "NATIVE_HISTORY_REQUEST");
        self.wait_turn_finished("NATIVE_END_048");
        self.wait_native_history();
        self.assert_prompts(&["NATIVE_HISTORY_REQUEST"]);
    }

    fn seed_native_draft(&mut self) {
        let offset = self.log_offset();
        self.paste("keep 界 🦀 e\u{301}\nsecond paragraph");
        self.wait_native_composer(offset, "keep 界 🦀 e\u{301}", "second paragraph");
        self.send(b"\x1b[D\x1b[D\x1b[D\x1b[D");
        self.wait_until("native cursor at the known middle insertion point", |test| {
            let output = test.output.lock().expect("output lock");
            let screen = output.parser.screen();
            let (cursor_row, cursor_col) = screen.cursor_position();
            screen.rows(0, screen.size().1.get()).enumerate().any(|(row, text)| {
                text.find("second paragraph").is_some_and(|start| {
                    usize::from(cursor_row) == row
                        && usize::from(cursor_col) == start + "second parag".len()
                })
            })
        });
        // A later edit at this independently known insertion point proves the
        // retained cursor, rather than just finding draft substrings.
    }

    fn open_native_form(&mut self, id: &str) {
        let offset = self.log_offset();
        self.signal(id);
        self.wait_until("real elicitation destination and its controls", |test| {
            test.runtime_records_since(offset)
                .iter()
                .any(|r| r["event_name"] == "fullscreen_surface_draw")
                && test.region(0, 30, 0, u16::MAX).contains(&format!("NATIVE FORM {id}"))
                && test
                    .screen_rows()
                    .iter()
                    .any(|row| row.contains("\u{203a} destination (required)"))
                && test
                    .screen_rows()
                    .iter()
                    .any(|row| row.trim_matches(['\u{2502}', ' ']).trim() == "Accept")
                && test
                    .screen_rows()
                    .iter()
                    .any(|row| row.trim_matches(['\u{2502}', ' ']).trim() == "Cancel")
                && test.output.lock().expect("output lock").parser.screen().alternate_screen()
        });
        let offset = self.raw_offset();
        self.send(b"\t");
        self.wait_until("form action owns the selected row", |test| {
            test.screen_rows().iter().any(|row| row.contains("\u{203a} Accept"))
        });
        self.send(b"\x1b[Z");
        self.wait_until("form focus returns to its destination field", |test| {
            test.screen_rows().iter().any(|row| row.contains("\u{203a} destination (required)"))
        });
        assert!(
            alternate_transitions(&self.raw_since(offset)).is_empty(),
            "repeated fullscreen frames must not churn native modes"
        );
    }

    fn close_native_form(&mut self, id: &str) {
        let journal_offset = self.journal().len();
        self.send(b"\x1b");
        self.wait_until("correlated form cancellation", |test| {
            test.journal().iter().skip(journal_offset).any(|entry| {
                entry["command"] == "elicitation_response"
                    && entry["session_id"] == "fake-session"
                    && entry["elicitation_request_id"] == id
                    && entry["action"] == "cancel"
                    && entry.get("content").is_none()
            })
        });
        self.wait_until("application removed settled form", |test| {
            !test.screen().contains(&format!("NATIVE FORM {id}"))
        });
        // Settlement closes the overlay; Escape then closes Config itself.
        self.send(b"\x1b");
    }

    fn wait_native_chat(&mut self, offset: usize, second: &str) {
        self.wait_native_composer(offset, "keep 界 🦀 e\u{301}", second);
        assert!(!self.output.lock().expect("output lock").parser.screen().alternate_screen());
        self.wait_native_history();
    }

    fn finish_native(&mut self) {
        let offset = self.raw_offset();
        self.shutdown();
        self.wait_shutdown_screen();
        // The actual session's final resume command follows native restoration.
        // After successful exit it fences every earlier console write without
        // assuming ConPTY EOF or waiting a fixed amount for a reader thread.
        self.wait_final_rendered_output_since(offset, "claude-rs resume fake-session");
        let output = self.output.lock().expect("output lock");
        assert!(!output.parser.screen().alternate_screen());
        assert!(!output.parser.screen().hide_cursor());
    }
}

#[test]
fn native_fullscreen_returns_preserve_ordered_history_draft_cursor_and_consume_resize() {
    let mut test = TerminalTest::start("native-surfaces", 48);
    test.seed_native_history();
    test.seed_native_draft();
    let offset = test.raw_offset();
    test.open_native_form("form-unchanged");
    let log_offset = test.log_offset();
    test.close_native_form("form-unchanged");
    test.wait_native_chat(log_offset, "second paragraph");
    assert_eq!(alternate_transitions(&test.raw_since(offset)), [true, false]);
    assert!(!test.raw_since(offset).windows(4).any(|w| w == b"\x1b[3J"));
    let log_offset = test.log_offset();
    test.paste("!");
    test.wait_native_composer(log_offset, "keep 界 🦀 e\u{301}", "second parag!raph");

    let offset = test.raw_offset();
    test.open_native_form("form-resized");
    test.resize_and_wait_for_draw(28, 61);
    test.wait_until("resized form content and selected control at current dimensions", |test| {
        test.region(0, 28, 0, 61).contains("NATIVE FORM form-resized")
            && test.region(0, 28, 0, 61).contains("destination (required)")
            && test.region(0, 28, 0, 61).contains("Accept")
    });
    let log_offset = test.log_offset();
    test.close_native_form("form-resized");
    test.wait_native_chat(log_offset, "second parag!raph");
    let raw = test.raw_since(offset);
    assert_eq!(alternate_transitions(&raw), [true, false]);
    assert!(
        raw.windows(4).any(|w| w == b"\x1b[3J"),
        "changed size must actually purge stale history"
    );
    let rows = test.transcript_rows();
    assert!(
        rows.iter().any(|row| row.contains("NATIVE_ROW_024") && !row.contains("NATIVE_END_024")),
        "history must wrap at the current narrow width"
    );

    let offset = test.raw_offset();
    test.open_native_form("form-consumed");
    let log_offset = test.log_offset();
    test.close_native_form("form-consumed");
    test.wait_native_chat(log_offset, "second parag!raph");
    let raw = test.raw_since(offset);
    assert_eq!(alternate_transitions(&raw), [true, false]);
    assert!(!raw.windows(4).any(|w| w == b"\x1b[3J"), "consumed resize must not purge again");
    let log_offset = test.log_offset();
    test.paste("?");
    test.wait_native_composer(log_offset, "keep 界 🦀 e\u{301}", "second parag!?raph");
    test.assert_prompts(&["NATIVE_HISTORY_REQUEST"]);
    test.submit_draft();
    test.wait_turn_finished("NATIVE_SUBMISSION_APPLIED");
    test.assert_prompts(&["NATIVE_HISTORY_REQUEST", "keep 界 🦀 e\u{301}\nsecond parag!?raph"]);
    test.assert_native_history();
    test.finish_native();
    test.assert_native_history();
}

#[test]
fn native_fullscreen_retargets_populated_diff_to_form_without_chat_or_mode_churn() {
    let mut test = TerminalTest::start("native-surfaces", 48);
    test.seed_native_history();
    let initialized = std::process::Command::new("git")
        .current_dir(test.project_dir())
        .args(["init", "-q"])
        .output()
        .expect("initialize diff fixture");
    assert!(initialized.status.success());
    std::fs::write(test.project_dir().join("native.txt"), "NATIVE_DIFF_DESTINATION\n")
        .expect("diff source");
    let offset = test.raw_offset();
    test.submit("/diff", "/diff");
    test.wait_until("populated native diff content and controls", |test| {
        test.region(3, 30, 30, COLS - 1).contains("NATIVE_DIFF_DESTINATION")
            && test.region(0, 2, 0, COLS).contains("Git diff")
            && test.region(30, SHORT_ROWS, 0, COLS).contains("refresh")
            && test.output.lock().expect("output lock").parser.screen().alternate_screen()
    });
    assert_eq!(alternate_transitions(&test.raw_since(offset)), [true]);
    let retarget_offset = test.raw_offset();
    let log_offset = test.log_offset();
    test.open_native_form("form-retarget");
    assert!(!test.region(0, SHORT_ROWS, 0, COLS).contains("NATIVE_DIFF_DESTINATION"));
    assert!(!test.region(0, 2, 0, COLS).contains("Git diff"));
    assert!(alternate_transitions(&test.raw_since(retarget_offset)).is_empty());
    let retarget_raw = test.raw_since(retarget_offset);
    for chat_content in ["NATIVE_ROW_", "NATIVE_HISTORY_REQUEST", "Type a message", "[READY]"] {
        assert!(
            !String::from_utf8_lossy(&retarget_raw).contains(chat_content),
            "retarget must not expose chat content: {chat_content}"
        );
    }
    assert!(
        !test
            .runtime_records_since(log_offset)
            .iter()
            .any(|r| r["event_name"] == "inline_chat_viewport_draw"),
        "retarget must never paint transient chat"
    );
    let log_offset = test.log_offset();
    test.close_native_form("form-retarget");
    test.wait_composer_text(log_offset, "Type a message");
    test.wait_native_history();
    assert_eq!(alternate_transitions(&test.raw_since(offset)), [true, false]);
    test.assert_prompts(&["NATIVE_HISTORY_REQUEST"]);
    test.submit("after retarget 界", "after retarget 界");
    test.wait_turn_finished("NATIVE_SUBMISSION_APPLIED");
    test.assert_prompts(&["NATIVE_HISTORY_REQUEST", "after retarget 界"]);
    test.finish_native();
    test.assert_native_history();
}

#[test]
fn native_initial_fullscreen_trust_creates_usable_current_session_chat() {
    let mut test = TerminalTest::start_with_profile(
        "native-surfaces",
        48,
        None,
        &[],
        false,
        &[],
        AppProfileFixture { pause_at_trust: true, ..AppProfileFixture::default() },
    );
    assert!(test.output.lock().expect("output lock").parser.screen().alternate_screen());
    assert!(test.commands("create_session").is_empty(), "no session before trust");
    assert!(
        !test
            .runtime_records_since(0)
            .iter()
            .any(|r| r["event_name"] == "inline_chat_terminal_initialized"),
        "no suspended chat exists at initial fullscreen startup"
    );
    test.accept_trust(false);
    let session = test.commands("create_session");
    assert_eq!(session.len(), 1);
    let launched = Path::new(session[0]["cwd"].as_str().expect("session cwd"));
    assert_eq!(launched.canonicalize().unwrap(), test.project_dir().canonicalize().unwrap());
    test.wait_composer_text(0, "Type a message");
    assert!(!test.output.lock().expect("output lock").parser.screen().alternate_screen());
    assert!(test.region(0, SHORT_ROWS, 0, COLS).contains("[READY]"));
    test.submit("initial chat 界\nexact submission", "exact submission");
    test.wait_turn_finished("NATIVE_END_048");
    test.wait_native_history();
    test.assert_prompts(&["initial chat 界\nexact submission"]);
    assert_eq!(test.prompts()[0]["session_id"], "fake-session");
    test.finish_native();
    test.assert_native_history();
}

#[test]
fn trust_gate_keeps_the_early_bridge_out_of_the_project_until_durable_acceptance() {
    // The app starts the bridge at launch, before the trust prompt, to hide its boot time. The
    // gate is what the bridge may do: it starts outside the project, so the runtime reads no
    // project configuration, and receives no command until approval is durable.
    let commands_seen = |test: &TerminalTest| {
        test.journal()
            .into_iter()
            .filter(|entry| entry["type"] == "command")
            .map(|entry| entry["command"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
    };
    for route in ["refuse", "accept", "repair"] {
        let initial = "TRUST_GATE_INITIAL_PROMPT";
        let mut test = TerminalTest::start_with_profile(
            "trust-gate",
            3,
            None,
            &[initial],
            true,
            &[],
            AppProfileFixture { pause_at_trust: true, ..AppProfileFixture::default() },
        );
        let preferences = test.temp.path().join("profile/.claude.json");
        let project = test.project_dir().canonicalize().unwrap();
        assert!(!preferences.exists());
        assert!(commands_seen(&test).is_empty(), "no bridge command before approval");
        if route == "refuse" {
            test.send(b"n");
            assert!(test.child.wait_for_exit(WAIT_LIMIT).expect("refusal exit").success());
            let commands = commands_seen(&test);
            assert!(
                commands.iter().all(|command| command == "shutdown"),
                "after refusal the bridge only receives its shutdown: {commands:?}"
            );
            assert!(!preferences.exists());
            continue;
        }
        let original = serde_json::json!({"account":"keep", "projects":{"unrelated":{"hasTrustDialogAccepted":true}}});
        if route == "repair" {
            std::fs::write(&preferences, "{broken").unwrap();
            test.send(b"y");
            test.wait_screen("Invalid trust preferences");
            assert_eq!(std::fs::read_to_string(&preferences).unwrap(), "{broken");
            assert!(commands_seen(&test).is_empty(), "failed acceptance cannot reach the bridge");
        }
        std::fs::write(&preferences, serde_json::to_vec(&original).unwrap()).unwrap();
        test.send(b"\x1b[B");
        test.wait_screen("> No");
        test.resize_keeping(42, 100, &["> No"]);
        assert!(
            commands_seen(&test).is_empty(),
            "untrusted navigation and resize cannot reach the bridge"
        );
        test.accept_trust(true);
        test.wait_turn_finished("reply 1 started");
        let physical = project.to_string_lossy().into_owned();
        let key = if cfg!(windows) {
            physical.strip_prefix(r"\\?\").unwrap_or(&physical).replace('\\', "/")
        } else {
            physical
        };
        let mut expected = original;
        expected["projects"][&key] = serde_json::json!({"hasTrustDialogAccepted":true});
        let journal = test.journal();
        let entries =
            journal.iter().filter(|entry| entry["type"] == "bridge_entry").collect::<Vec<_>>();
        assert_eq!(entries.len(), 1, "one actual bridge process entry");
        let entry_dir =
            Path::new(entries[0]["cwd"].as_str().expect("entry cwd")).canonicalize().unwrap();
        assert_ne!(entry_dir, project, "the bridge starts outside the untrusted project");
        assert_eq!(
            journal.iter().find(|entry| entry["type"] == "trust_at_initialize").unwrap()["preferences"],
            expected,
            "approval must be durable before the first bridge command"
        );
        assert_eq!(test.commands("initialize").len(), 1);
        assert_eq!(test.commands("create_session").len(), 1);
        test.assert_prompts(&[initial]);
        test.shutdown();
        test.assert_prompts(&[initial]);
    }
}

#[test]
fn native_same_size_resize_in_chat_and_fullscreen_preserves_rows_and_never_purges() {
    let mut test = TerminalTest::start("native-surfaces", 48);
    test.seed_native_history();
    test.seed_native_draft();
    let chat_interval = test.raw_offset();
    for fullscreen in [false, true] {
        if fullscreen {
            test.open_native_form("form-same-size");
            // The subsequent native entry is an output fence for all pending
            // chat work. Exclude the intentional alternate-screen clear.
            let raw = test.raw_since(chat_interval);
            let entry =
                raw.windows(8).position(|w| w == b"\x1b[?1049h").expect("native entry fence");
            assert!(
                destructive_clears(&raw[..entry]).is_empty(),
                "same-size chat resize must not clear even after later work drains"
            );
        }
        let before = test.physical_contents();
        let raw_offset = test.raw_offset();
        let log_offset = test.log_offset();
        test.deliver_same_size_resize(log_offset);
        assert_eq!(test.physical_contents(), before, "same-size event preserves physical rows");
        assert!(
            destructive_clears(&test.raw_since(raw_offset)).is_empty(),
            "same-size resize must not erase screen/history"
        );
        if fullscreen {
            let log_offset = test.log_offset();
            test.close_native_form("form-same-size");
            test.wait_native_chat(log_offset, "second paragraph");
            // Leave is another ordered native output fence. Its own transition
            // may clear the visible screen, so only the preceding interval is E5.
            let raw = test.raw_since(raw_offset);
            let leave =
                raw.windows(8).position(|w| w == b"\x1b[?1049l").expect("native leave fence");
            assert!(
                destructive_clears(&raw[..leave]).is_empty(),
                "same-size fullscreen resize must not clear before return"
            );
            assert!(
                !raw.windows(4).any(|w| w == b"\x1b[3J"),
                "same-size fullscreen resize must not defer a purge"
            );
        } else {
            test.assert_native_history();
        }
    }
    // Positive control: a real changed size must request and emit purge/replay.
    let offset = test.raw_offset();
    let draw_offset = test.log_offset();
    test.resize(28, 61);
    test.wait_until("changed-size redraw retains complete ordered native source", |test| {
        test.runtime_records_since(draw_offset).iter().any(|record| {
            record["event_name"] == "inline_chat_terminal_draw_transaction"
                && record["terminal_width"] == 61
                && record["terminal_height"] == 28
        }) && test.native_words() == native_history_words()
    });
    test.assert_native_history();
    assert!(test.raw_since(offset).windows(4).any(|w| w == b"\x1b[3J"));
    let log_offset = test.log_offset();
    test.paste("!");
    test.wait_native_composer(log_offset, "keep 界 🦀 e\u{301}", "second parag!raph");
    test.submit_draft();
    test.wait_turn_finished("NATIVE_SUBMISSION_APPLIED");
    test.assert_prompts(&["NATIVE_HISTORY_REQUEST", "keep 界 🦀 e\u{301}\nsecond parag!raph"]);
    test.finish_native();
    test.assert_native_history();
}

#[test]
fn initial_connection_preserves_draft_without_purge_and_replacement_replays_only_new_history() {
    let mut test = TerminalTest::start_with_profile(
        "session-handoff",
        120,
        None,
        &[],
        false,
        &[],
        AppProfileFixture { pause_at_trust: true, ..AppProfileFixture::default() },
    );
    test.send(b"y");
    test.wait_journal("connection-waiting");
    test.paste("OLD_SESSION_SOURCE");
    test.wait_screen("OLD_SESSION_SOURCE");
    let before_connection = test.raw_offset();
    std::fs::write(&test.release_file, "connect").unwrap();
    test.wait_screen_with("[READY]", &["OLD_SESSION_SOURCE"]);
    let initial = test.raw_since(before_connection);
    for erase in [b"\x1b[3J", b"\x1b[2J"] {
        assert!(
            !initial.windows(erase.len()).any(|w| w == erase),
            "initial acknowledgement must preserve terminal rows"
        );
    }
    assert!(test.prompts().is_empty(), "acknowledgement must not submit the draft");
    test.submit_draft();
    test.wait_turn_finished("streamed line 120");
    test.assert_prompts(&["OLD_SESSION_SOURCE"]);
    assert_eq!(test.prompts()[0]["session_id"], "fake-session");
    std::fs::write(&test.release_file, "replace").unwrap();
    test.wait_screen_with("Restored replacement draft", &["NEW_HISTORY_ANSWER", "[READY]"]);
    let rows = test.transcript_rows();
    for text in ["NEW_HISTORY_USER", "NEW_HISTORY_ANSWER"] {
        assert_eq!(rows.iter().filter(|r| r.contains(text)).count(), 1, "{rows:?}");
    }
    for text in ["OLD_SESSION_SOURCE", "streamed line"] {
        assert!(
            !rows.iter().any(|r| r.contains(text)),
            "old transcript survived replacement: {rows:?}"
        );
    }
    test.assert_prompts(&["OLD_SESSION_SOURCE"]);
    test.send(b"!");
    test.wait_screen("Restored replacement draft!");
    test.submit_draft();
    test.wait_until("explicit replacement draft submission", |test| test.prompts().len() == 2);
    test.assert_prompts(&["OLD_SESSION_SOURCE", "Restored replacement draft!"]);
    assert_eq!(test.prompts()[1]["session_id"], "replacement-session");
    test.shutdown();
}

#[path = "support/terminal_mcp_actions.rs"]
mod mcp_actions;

#[path = "support/terminal_plugin_actions.rs"]
mod plugin_actions;

#[path = "support/terminal_live_feedback.rs"]
mod live_feedback;

#[path = "support/terminal_input_audit.rs"]
mod input_audit;

#[path = "support/terminal_tool_body.rs"]
mod tool_body;

#[path = "support/terminal_replay_audit.rs"]
mod replay_audit;

#[path = "support/terminal_command_audit.rs"]
mod command_audit;

#[test]
fn reading_and_redrawing_a_loaded_session_keeps_only_the_capped_native_history() {
    let mut test = TerminalTest::start("capped-reader", 0);
    let offset = test.raw_offset();
    test.send(b"\x1b[5~");
    test.wait_region_text(0, "hint", "Reading output");
    test.send(&b"\x1b[5~".repeat(48));
    test.wait_region_text(0, "live", "ASK_000");
    let draw = test.log_offset();
    test.send(b"\x0c");
    test.wait_region_text(draw, "live", "ASK_000");
    test.send(b"\x1b[1;5F");
    test.wait_until("live viewport with a completed native replay", |test| {
        !test.screen().contains("Reading output")
            && test
                .committed_rows()
                .is_some_and(|rows| rows.iter().any(|r| r.contains("ANSWER_199")))
    });
    let rows = test.committed_rows().expect("committed history");
    let cuts = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.contains("Earlier messages are not in scrollback"))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    assert_eq!(cuts.len(), 1, "{rows:?}");
    assert_eq!(rows.len() - cuts[0], 100, "{rows:?}");
    assert_eq!(rows.iter().filter(|r| r.contains("ANSWER_199")).count(), 1);
    assert!(!rows.iter().any(|r| r.contains("ASK_000")));
    assert!(!test.raw_since(offset).windows(4).any(|w| w == b"\x1b[3J"));
    test.shutdown();
}

#[test]
fn resize_with_the_default_scrollback_limit_keeps_only_the_newest_rows() {
    let mut test = TerminalTest::start_without_env(
        "resize-replay",
        2_000,
        None,
        &[],
        false,
        &["CLAUDE_RUST_SCROLLBACK_ROWS"],
    );
    test.submit("LIMIT_PROLOGUE_END", "LIMIT_PROLOGUE_END");
    test.wait_turn_finished("streamed line 2000");
    test.wait_ordered_reply(2_000);
    test.resize_and_wait_for_draw(24, 61);
    test.wait_until("the capped replay shows the cut notice and the newest line", |test| {
        let rows = test.transcript_rows();
        rows.iter().any(|row| row.contains("Earlier messages are not in scrollback"))
            && rows.iter().any(|row| row.trim_end().ends_with("streamed line 2000"))
    });
    let rows = test.transcript_rows();
    assert!(
        !rows.iter().any(|row| row.contains("LIMIT_PROLOGUE_END")),
        "the prompt above the limit must not be replayed:\n{}",
        rows.join("\n"),
    );
    assert!(
        !rows.iter().any(|row| row.trim_end().ends_with("streamed line 1")),
        "the oldest reply rows must not be replayed:\n{}",
        rows.join("\n"),
    );
    test.finish_replay();
}
