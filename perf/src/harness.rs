// SPDX-License-Identifier: Apache-2.0

//! Stages a packaged-style install of the binary under test and drives it inside a real PTY.
//!
//! Processes are only ever stopped through the child handle this module spawned, never by name,
//! so a user's own `claude-rs-bridge-bun` processes are never touched.

use crate::trace::{Trace, TraceReader};
use anyhow::{Context, Result, bail};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tempfile::TempDir;

const EXE_NAME: &str = if cfg!(windows) { "claude-rs.exe" } else { "claude-rs" };
const RUNTIME_NAME: &str =
    if cfg!(windows) { "claude-rs-bridge-bun.exe" } else { "claude-rs-bridge-bun" };
const POLL: Duration = Duration::from_millis(5);

pub fn unix_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX))
}

/// The JavaScript runtime that plays the bridge peer: `CLAUDE_RS_PERF_RUNTIME`, else `bun`,
/// else `node` from `PATH`.
pub fn find_runtime(explicit: Option<&Path>) -> Result<PathBuf> {
    let requested = explicit.map(Path::to_owned).or_else(|| {
        std::env::var_os("CLAUDE_RS_PERF_RUNTIME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    });
    if let Some(requested) = requested {
        // A bare name such as `node` is looked up on PATH; either way resolve shims.
        let path = which::which(&requested)
            .with_context(|| format!("bridge runtime {}", requested.display()))?;
        return Ok(real_runtime(&path).unwrap_or(path));
    }
    let is_executable = |path: &Path| {
        !cfg!(windows) || path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    };
    for name in ["bun", "node"] {
        if let Ok(path) = which::which(name)
            && is_executable(&path)
            && let Some(real) = real_runtime(&path)
        {
            return Ok(real);
        }
    }
    bail!("no bridge runtime found: install bun or node, or set CLAUDE_RS_PERF_RUNTIME")
}

/// The runtime binary itself. Version managers put shims on `PATH` that stop working once
/// copied, so ask the runtime where it lives.
fn real_runtime(path: &Path) -> Option<PathBuf> {
    let output = std::process::Command::new(path)
        .args(["-e", "console.log(process.execPath)"])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let real = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    real.is_file().then_some(real)
}

/// A copy of the binary with the runtime next to it under the packaged name, as an install has.
/// Release builds only accept that packaged runtime, so this is how the shipped binary runs.
pub struct Install {
    dir: TempDir,
    pub label: String,
    pub binary_bytes: u64,
    /// Extra environment for every run of this install, e.g. benchmark tuning knobs.
    pub env: Vec<(String, String)>,
}

impl Install {
    pub fn stage(
        label: &str,
        binary: &Path,
        runtime: &Path,
        env: Vec<(String, String)>,
    ) -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("claude-rs-perf-").tempdir()?;
        let exe = dir.path().join(EXE_NAME);
        std::fs::copy(binary, &exe)
            .with_context(|| format!("copy {} into the staged install", binary.display()))?;
        let staged_runtime = dir.path().join(RUNTIME_NAME);
        if std::fs::hard_link(runtime, &staged_runtime).is_err() {
            std::fs::copy(runtime, &staged_runtime)
                .with_context(|| format!("copy runtime {}", runtime.display()))?;
        }
        let binary_bytes = std::fs::metadata(&exe)?.len();
        Ok(Self { dir, label: label.to_owned(), binary_bytes, env })
    }

    pub fn exe(&self) -> PathBuf {
        self.dir.path().join(EXE_NAME)
    }
}

pub struct Launch<'a> {
    pub install: &'a Install,
    pub bridge_script: &'a Path,
    pub scenario: Option<&'a Path>,
    pub cols: u16,
    pub rows: u16,
}

struct Screen {
    parser: vt100::Parser,
    first_output: Option<Instant>,
    last_output: Option<Instant>,
    bytes: u64,
    /// The end of the previous chunk, so a query split across reads is still seen.
    tail: Vec<u8>,
}

/// Peak resident memory of the app process, sampled on a thread.
struct MemorySampler {
    stop: Arc<AtomicBool>,
    peak: Arc<Mutex<u64>>,
}

impl MemorySampler {
    fn start(pid: Pid) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(Mutex::new(0));
        let (thread_stop, thread_peak) = (stop.clone(), peak.clone());
        std::thread::spawn(move || {
            let mut system = System::new();
            while !thread_stop.load(Ordering::Relaxed) {
                system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[pid]),
                    true,
                    ProcessRefreshKind::nothing().with_memory(),
                );
                if let Some(process) = system.process(pid)
                    && let Ok(mut peak) = thread_peak.lock()
                {
                    *peak = (*peak).max(process.memory());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Self { stop, peak }
    }

    fn peak_bytes(&self) -> u64 {
        self.peak.lock().map_or(0, |peak| *peak)
    }
}

impl Drop for MemorySampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// One running app in a PTY with an isolated profile and project.
pub struct Session {
    temp: TempDir,
    trace_path: PathBuf,
    bridge_log_path: PathBuf,
    master: Option<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    exited: bool,
    pid: Option<Pid>,
    system: System,
    memory: Option<MemorySampler>,
    screen: Arc<Mutex<Screen>>,
    trace: TraceReader,
    pub spawned_at: Instant,
    pub spawned_unix_us: u64,
}

impl Session {
    pub fn start(launch: &Launch<'_>) -> Result<Self> {
        let temp = tempfile::Builder::new().prefix("claude-rs-perf-run-").tempdir()?;
        let profile = temp.path().join("profile");
        let app_config = temp.path().join("app-config");
        let project = temp.path().join("project");
        for dir in [&profile, &app_config, &project] {
            std::fs::create_dir_all(dir)?;
        }
        seed_project(&project)?;
        trust_project(&profile, &project)?;
        let trace_path = temp.path().join("trace.ndjson");
        let bridge_log_path = temp.path().join("bridge.ndjson");

        let pty = native_pty_system()
            .openpty(PtySize {
                rows: launch.rows,
                cols: launch.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("open pty")?;
        let mut command = CommandBuilder::new(launch.install.exe());
        command.cwd(&project);
        command.args(["--no-update-check", "--log-file"]);
        command.arg(temp.path().join("app.log"));
        command.arg("--dir");
        command.arg(&project);
        command.env("CLAUDE_CONFIG_DIR", &profile);
        command.env("CLAUDE_RS_CONFIG_DIR", &app_config);
        command.env_remove("CLAUDE_CODE_PROJECT_DIR_NAME");
        command.env_remove("RUST_LOG");
        command.env("CLAUDE_RS_AGENT_BRIDGE", launch.bridge_script);
        command.env("CLAUDE_RS_PERF_TRACE", &trace_path);
        command.env("CLAUDE_RS_PERF_BRIDGE_LOG", &bridge_log_path);
        if let Some(scenario) = launch.scenario {
            command.env("CLAUDE_RS_PERF_SCENARIO", scenario);
        }
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        for (key, value) in &launch.install.env {
            command.env(key, value);
        }

        let mut reader = pty.master.try_clone_reader().context("pty reader")?;
        let writer: Arc<Mutex<Box<dyn Write + Send>>> =
            Arc::new(Mutex::new(pty.master.take_writer().context("pty writer")?));
        let spawned_unix_us = unix_micros();
        let spawned_at = Instant::now();
        let child = pty.slave.spawn_command(command).context("spawn claude-rs")?;
        drop(pty.slave);
        let pid = child.process_id().map(Pid::from_u32);

        let screen = Arc::new(Mutex::new(Screen {
            parser: vt100::Parser::new(non_zero(launch.rows), non_zero(launch.cols), 0),
            first_output: None,
            last_output: None,
            bytes: 0,
            tail: Vec::new(),
        }));
        let (thread_screen, thread_writer) = (screen.clone(), writer.clone());
        // Drains the PTY for the whole run; a full PTY would block the app's writes.
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let read = match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                let data = &buf[..read];
                let replies = {
                    let Ok(mut screen) = thread_screen.lock() else { break };
                    let now = Instant::now();
                    screen.first_output.get_or_insert(now);
                    screen.last_output = Some(now);
                    screen.bytes += read as u64;
                    screen.parser.process(data);
                    let mut window = std::mem::take(&mut screen.tail);
                    window.extend_from_slice(data);
                    let replies = terminal_replies(&window, screen.parser.screen());
                    let keep = window.len().saturating_sub(8);
                    screen.tail = window.split_off(keep);
                    replies
                };
                if !replies.is_empty()
                    && let Ok(mut writer) = thread_writer.lock()
                {
                    let _ = writer.write_all(&replies);
                    let _ = writer.flush();
                }
            }
        });

        Ok(Self {
            temp,
            trace_path,
            bridge_log_path,
            master: Some(pty.master),
            writer,
            child,
            exited: false,
            pid,
            system: System::new(),
            memory: pid.map(MemorySampler::start),
            screen,
            trace: TraceReader::new(),
            spawned_at,
            spawned_unix_us,
        })
    }

    pub fn trace(&mut self) -> &Trace {
        self.trace.poll(&self.trace_path);
        &self.trace.trace
    }

    pub fn send(&mut self, bytes: &[u8]) -> Result<()> {
        let mut writer = self.writer.lock().map_err(|_| anyhow::anyhow!("pty writer poisoned"))?;
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(())
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        if let Ok(mut screen) = self.screen.lock() {
            screen.parser.screen_mut().set_size(non_zero(rows), non_zero(cols));
        }
        let master = self.master.as_ref().context("pty closed")?;
        master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })?;
        Ok(())
    }

    pub fn first_output(&self) -> Option<Instant> {
        self.screen.lock().ok().and_then(|screen| screen.first_output)
    }

    pub fn screen_text(&self) -> String {
        self.screen.lock().map(|screen| screen.parser.screen().contents()).unwrap_or_default()
    }

    fn output_bytes(&self) -> u64 {
        self.screen.lock().map_or(0, |screen| screen.bytes)
    }

    fn check_alive(&mut self) -> Result<()> {
        if let Ok(Some(status)) = self.child.try_wait() {
            self.exited = true;
            bail!("claude-rs exited early ({status:?}); log: {}", self.log_tail());
        }
        Ok(())
    }

    fn log_tail(&self) -> String {
        let log = std::fs::read_to_string(self.temp.path().join("app.log")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().rev().take(15).collect();
        lines.into_iter().rev().collect::<Vec<_>>().join("\n")
    }

    /// Waits until `done` holds for the trace.
    pub fn wait_for(
        &mut self,
        what: &str,
        timeout: Duration,
        mut done: impl FnMut(&Trace) -> bool,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if done(self.trace()) {
                return Ok(());
            }
            self.check_alive()?;
            if Instant::now() > deadline {
                bail!(
                    "timed out waiting for {what}\n--- screen ---\n{}\n--- log ---\n{}",
                    self.screen_text(),
                    self.log_tail()
                );
            }
            std::thread::sleep(POLL);
        }
    }

    /// App time of the first `name` mark.
    pub fn wait_mark(&mut self, name: &str, timeout: Duration) -> Result<u64> {
        self.wait_for(name, timeout, |trace| trace.mark(name).is_some())?;
        self.trace().mark(name).context("mark vanished")
    }

    /// Waits until neither a frame nor PTY output has happened for `quiet`.
    pub fn settle(&mut self, quiet: Duration, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        let mut seen = (usize::MAX, u64::MAX);
        let mut changed = Instant::now();
        loop {
            let now_seen = (self.trace().frames.len(), self.output_bytes());
            if now_seen != seen {
                seen = now_seen;
                changed = Instant::now();
            } else if changed.elapsed() >= quiet {
                return Ok(());
            }
            self.check_alive()?;
            if Instant::now() > deadline {
                bail!(
                    "output did not settle within {timeout:?}\n--- screen ---\n{}",
                    self.screen_text()
                );
            }
            std::thread::sleep(POLL);
        }
    }

    /// Total CPU time the app process has used so far, in milliseconds.
    pub fn cpu_ms(&mut self) -> f64 {
        let Some(pid) = self.pid else { return 0.0 };
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_cpu(),
        );
        self.system.process(pid).map_or(0.0, |process| process.accumulated_cpu_time() as f64)
    }

    pub fn peak_rss_mb(&self) -> f64 {
        self.memory.as_ref().map_or(0.0, |memory| memory.peak_bytes() as f64 / (1024.0 * 1024.0))
    }

    /// Bridge log entries as `(name, unix_us)`.
    pub fn bridge_log(&self) -> Vec<(String, u64)> {
        let log = std::fs::read_to_string(&self.bridge_log_path).unwrap_or_default();
        log.lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|entry| {
                Some((entry.get("name")?.as_str()?.to_owned(), entry.get("unix_us")?.as_u64()?))
            })
            .collect()
    }

    /// Quits with Ctrl+Q and returns the time until the process exited.
    pub fn quit(mut self) -> Result<Duration> {
        let started = Instant::now();
        self.send(b"\x11")?;
        let deadline = started + Duration::from_secs(10);
        while Instant::now() < deadline {
            if self.child.try_wait()?.is_some() {
                self.exited = true;
                return Ok(started.elapsed());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        bail!("claude-rs did not exit within 10 s of Ctrl+Q")
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // Closing the PTY ends the reader thread.
        self.master.take();
        if std::env::var_os("CLAUDE_RS_PERF_KEEP").is_some() {
            let kept = std::mem::replace(
                &mut self.temp,
                tempfile::TempDir::new().unwrap_or_else(|_| std::process::abort()),
            )
            .keep();
            eprintln!("kept {}", kept.display());
        }
    }
}

fn non_zero(value: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(value).unwrap_or(std::num::NonZeroU16::MIN)
}

/// Answers the terminal queries the app makes, as a terminal would.
fn terminal_replies(window: &[u8], screen: &vt100::Screen) -> Vec<u8> {
    let mut replies = Vec::new();
    let count = |pattern: &[u8]| window.windows(pattern.len()).filter(|w| *w == pattern).count();
    for _ in 0..count(b"\x1b[6n") {
        let (row, col) = screen.cursor_position();
        replies.extend_from_slice(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes());
    }
    for _ in 0..count(b"\x1b[c") + count(b"\x1b[0c") {
        replies.extend_from_slice(b"\x1b[?62;22c");
    }
    replies
}

fn seed_project(project: &Path) -> Result<()> {
    std::fs::write(project.join("README.md"), "# perf project\n")?;
    std::fs::create_dir_all(project.join("src"))?;
    std::fs::write(project.join("src").join("main.rs"), "fn main() {}\n")?;
    Ok(())
}

/// Pre-accepts the trust prompt the way the app records it.
fn trust_project(profile: &Path, project: &Path) -> Result<()> {
    let canonical = project.canonicalize()?;
    let mut key = canonical.to_string_lossy().replace('\\', "/");
    if let Some(stripped) = key.strip_prefix("//?/") {
        key = stripped.to_owned();
    }
    let preferences =
        serde_json::json!({ "projects": { key: { "hasTrustDialogAccepted": true } } });
    std::fs::write(profile.join(".claude.json"), serde_json::to_vec(&preferences)?)?;
    Ok(())
}
