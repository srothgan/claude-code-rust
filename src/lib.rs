// SPDX-License-Identifier: Apache-2.0

// The test harness hands every test to its runner as one generated local array of references.
// Past 2048 tests that array exceeds Clippy's 16 KiB `large_stack_arrays` limit, which it reports
// without a span. Test builds only; production code keeps the lint.
#![cfg_attr(test, allow(clippy::large_stack_arrays))]

pub mod agent;
pub mod app;
pub mod cli;
pub mod env;
pub mod logging;
mod markdown;
pub mod perf_trace;
pub mod support;
pub mod ui;

use clap::{Args, Parser, Subcommand, ValueEnum};
pub use env::session_config::SessionConfigArgs;

#[derive(Clone, Debug, ValueEnum, PartialEq, Eq)]
pub enum DiagnosticsPreset {
    Runtime,
    Session,
    Render,
    Bridge,
    Full,
}

impl DiagnosticsPreset {
    #[must_use]
    pub fn filter_directives(&self) -> &'static str {
        match self {
            Self::Runtime => {
                "info,bridge.lifecycle=debug,bridge.protocol=debug,app.session=debug,app.tool=debug,app.command=debug,app.permission=debug,app.notify=debug,app.network=debug,app.update=debug,app.file_index=debug"
            }
            Self::Session => {
                "info,bridge.lifecycle=debug,bridge.protocol=debug,app.session=debug,app.permission=debug,app.notify=debug,app.command=debug"
            }
            Self::Render => "info,app.render=trace,app.cache=debug,app.input=debug,app.paste=debug",
            Self::Bridge => {
                "info,bridge.lifecycle=debug,bridge.protocol=debug,bridge.sdk=debug,bridge.permission=debug,bridge.mcp=debug"
            }
            Self::Full => {
                "info,app.render=trace,bridge.lifecycle=debug,bridge.protocol=debug,bridge.sdk=debug,bridge.permission=debug,bridge.mcp=debug,app.session=debug,app.tool=debug,app.command=debug,app.permission=debug,app.notify=debug,app.network=debug,app.update=debug,app.cache=debug,app.input=debug,app.paste=debug,app.config=debug,app.auth=debug,app.file_index=debug"
            }
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "claude-rs",
    version = env!("CARGO_PKG_VERSION"),
    about = "Native Rust terminal for Claude Code"
)]
#[command(
    after_help = "Examples:\n  claude-rs --enable-logs --diagnostics-preset session\n  claude-rs --enable-logs --diagnostics-preset render"
)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Initial prompt to send after the interactive session is ready.
    #[arg(value_name = "PROMPT")]
    pub prompt: Option<String>,

    /// Resume a session by ID, or open the session picker when no ID is given.
    // Clap uses the nested option for absent flag, picker, and explicit ID.
    #[allow(clippy::option_option)]
    #[arg(long, short = 'r', num_args = 0..=1, value_name = "ID", conflicts_with = "continue_session")]
    pub resume: Option<Option<String>>,

    /// Continue the most recent session in the working directory (including git worktrees).
    #[arg(long = "continue", short = 'c')]
    pub continue_session: bool,

    #[command(flatten)]
    pub session_options: SessionOptions,

    #[command(flatten)]
    pub session_config: SessionConfigArgs,

    /// Disable startup update checks and therefore automatic installation.
    ///
    /// The environment variable takes a boolean: 1, true, yes, on or 0, false, no, off.
    #[arg(
        long,
        env = "CLAUDE_RUST_NO_UPDATE_CHECK",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub no_update_check: bool,

    /// Rows of earlier conversation written back to terminal scrollback when the chat is redrawn
    /// on connect, resume, session switch or resize (100 to 100000).
    ///
    /// Older messages stay available in reading mode (Page Up) and in `/export`.
    #[arg(
        long,
        value_name = "ROWS",
        env = "CLAUDE_RUST_SCROLLBACK_ROWS",
        default_value_t = app::ScrollbackRows::DEFAULT
    )]
    pub scrollback_rows: app::ScrollbackRows,

    /// Working directory (defaults to cwd)
    #[arg(long, short = 'C')]
    pub dir: Option<std::path::PathBuf>,

    /// Path to the agent bridge script (defaults to agent-sdk/dist/bridge.js).
    #[arg(long)]
    pub bridge_script: Option<std::path::PathBuf>,

    /// Enable detailed info-level diagnostics in addition to the always-on warning/error baseline.
    ///
    /// The baseline log already records warnings and errors from the app, the bridge and the SDK.
    /// Run `claude-rs logs` to find it.
    #[arg(long)]
    pub enable_logs: bool,

    /// Named diagnostics preset for common logging workflows.
    /// Ignored when `--log-filter` is provided explicitly.
    #[arg(long, value_enum)]
    pub diagnostics_preset: Option<DiagnosticsPreset>,

    /// Write tracing diagnostics to a file.
    ///
    /// When omitted, interactive runs use a timestamped default log path.
    #[arg(long, value_name = "PATH")]
    pub log_file: Option<std::path::PathBuf>,

    /// Tracing filter directives (example: `info,app.render=trace`).
    /// Overrides `--diagnostics-preset` and falls back to `RUST_LOG` when omitted.
    #[arg(long, value_name = "FILTER")]
    pub log_filter: Option<String>,

    /// Append to an explicit `--log-file`.
    ///
    /// Without `--log-file`, appends to the legacy shared default log for compatibility.
    #[arg(long)]
    pub log_append: bool,
}

/// Per-launch options, separate from persisted application preferences.
#[derive(Args, Debug, Clone, Default)]
pub struct SessionOptions {
    /// Starting model alias or full model ID; does not change saved preferences.
    #[arg(long, global = true, value_name = "MODEL", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub model: Option<String>,

    /// Starting reasoning effort; availability depends on the selected model.
    #[arg(long, global = true, value_enum)]
    pub effort: Option<agent::model::EffortLevel>,

    /// Starting permission mode; does not change saved preferences.
    #[arg(long, global = true, value_enum)]
    pub permission_mode: Option<env::permission_mode::DefaultPermissionMode>,

    /// Main-thread agent to use for this session.
    #[arg(long, global = true, value_name = "NAME", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub agent: Option<String>,

    /// Name a new session, or rename the one being resumed.
    #[arg(long, short = 'n', global = true, value_name = "TEXT", value_parser = parse_session_name)]
    pub name: Option<String>,

    /// Resume under a new session ID, leaving the original unchanged.
    #[arg(long, global = true)]
    pub fork_session: bool,
}

/// Session names are shown in the terminal, so they go through the one title sanitiser.
fn parse_session_name(value: &str) -> Result<String, String> {
    env::session_config::sanitize_session_title(value)
        .ok_or_else(|| "the session name must contain visible characters".to_owned())
}

impl Cli {
    pub fn validate(&self) -> Result<(), clap::Error> {
        use clap::CommandFactory;
        let has_session_options = self.session_options.model.is_some()
            || self.session_options.effort.is_some()
            || self.session_options.permission_mode.is_some()
            || self.session_options.agent.is_some()
            || self.session_options.name.is_some()
            || self.session_options.fork_session
            || self.session_config.is_set();
        let conflict = match &self.command {
            Some(Command::Resume { .. }) => {
                self.resume.is_some() || self.continue_session || self.prompt.is_some()
            }
            Some(_) => {
                self.resume.is_some()
                    || self.continue_session
                    || self.prompt.is_some()
                    || has_session_options
            }
            None => false,
        };
        if conflict {
            return Err(Self::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "interactive startup arguments cannot be combined with this subcommand",
            ));
        }
        if self.session_options.fork_session && !self.startup_launch().resume_or_pick() {
            return Err(Self::command().error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "--fork-session requires --resume, --continue or the resume subcommand",
            ));
        }
        if matches!(self.command, None | Some(Command::Resume { .. })) {
            self.validate_launch_paths()?;
        }
        Ok(())
    }

    /// The session working directory: [`Cli::working_dir`], or `.` when the process
    /// directory cannot be read.
    #[must_use]
    pub fn startup_cwd(&self) -> std::path::PathBuf {
        self.working_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
    }

    /// Resolve the session configuration flags against the session working directory.
    pub fn resolve_session_config(&self) -> Result<agent::wire::SessionConfig, clap::Error> {
        use clap::CommandFactory;
        self.session_config.resolve(&self.startup_cwd()).map_err(|message| {
            Self::command().error(clap::error::ErrorKind::ValueValidation, message)
        })
    }

    /// Checks `--dir` and `--bridge-script` before the terminal, trust prompt or bridge
    /// exist, so a bad path is a usage error instead of a failure further in. Only
    /// interactive launches use them: `doctor` reports on a bad bridge script rather
    /// than refusing it, and the other support commands never start the bridge.
    fn validate_launch_paths(&self) -> Result<(), clap::Error> {
        use clap::CommandFactory;
        let usage_error = |id: &str, reason: String| {
            let mut command = Self::command();
            command.build();
            // clap renders the label the way its own value errors do ("--dir <DIR>").
            let flag = command
                .get_arguments()
                .find(|arg| arg.get_id() == id)
                .map_or_else(|| id.to_owned(), ToString::to_string);
            command.error(
                clap::error::ErrorKind::ValueValidation,
                format!("invalid value for '{flag}': {reason}"),
            )
        };
        if let Some(reason) = self.dir.as_deref().and_then(working_dir_problem) {
            return Err(usage_error("dir", reason));
        }
        // The same inspection `doctor` reports, so the two judge a script alike.
        if let Some(reason) = self
            .bridge_script
            .as_deref()
            .and_then(|script| agent::bridge::inspect_bridge_script(Some(script)).error)
        {
            return Err(usage_error("bridge_script", reason));
        }
        Ok(())
    }

    /// Normalize both resume spellings into one startup intent.
    #[must_use]
    pub fn startup_launch(&self) -> StartupLaunch {
        let resume = match &self.command {
            Some(Command::Resume { session_id, .. }) => Some(session_id.as_ref()),
            _ => self.resume.as_ref().map(Option::as_ref),
        };
        match resume {
            Some(Some(id)) => StartupLaunch::ResumeSession { session_id: id.clone() },
            Some(None) => StartupLaunch::SessionPicker,
            None if self.continue_session => StartupLaunch::ContinueSession,
            None => StartupLaunch::NewSession,
        }
    }

    #[must_use]
    pub fn initial_prompt(&self) -> Option<&str> {
        match &self.command {
            Some(Command::Resume { prompt, .. }) => prompt.as_deref(),
            _ => self.prompt.as_deref(),
        }
    }

    /// The directory `--dir` names, or the process directory without it. The one answer
    /// for the session, `config` and `doctor`, so they never disagree about `--dir .`.
    ///
    /// # Errors
    ///
    /// Fails when the process directory is needed and cannot be read.
    pub fn working_dir(&self) -> std::io::Result<std::path::PathBuf> {
        resolve_working_dir(self.dir.as_deref(), std::env::current_dir)
    }
}

/// Expand Windows short names once so SDK writes and discovery use the same project.
/// An absolute `--dir` otherwise keeps its spelling. A relative one is joined to the process directory
/// and resolved the way the platform resolves its own working directory, so `--dir .`
/// names the same directory as no `--dir` at all: physically on Unix, where the process
/// directory is already physical, and lexically on Windows, which keeps a mapped drive
/// letter and adds no `\\?\` prefix. A relative `--dir` that cannot be resolved (support
/// commands do not validate it, and a launch's may vanish after validation) is kept
/// joined, so the failure surfaces where the directory is used.
fn resolve_working_dir(
    dir: Option<&std::path::Path>,
    process_cwd: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
) -> std::io::Result<std::path::PathBuf> {
    let path = match dir {
        None => process_cwd()?,
        Some(dir) if dir.is_absolute() => dir.to_path_buf(),
        Some(dir) => {
            let joined = process_cwd()?.join(dir);
            resolve_relative_dir(&joined).unwrap_or(joined)
        }
    };
    #[cfg(windows)]
    if path.as_os_str().as_encoded_bytes().contains(&b'~') {
        return Ok(long_directory_name(&path).unwrap_or(path));
    }
    Ok(path)
}

// Canonicalizing would also resolve junctions and mapped drives and introduce
// a verbatim prefix. Expand only the Windows 8.3 spelling instead.
#[cfg(windows)]
#[allow(unsafe_code)]
fn long_directory_name(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLongPathNameW(input: *const u16, output: *mut u16, size: u32) -> u32;
    }
    let mut input: Vec<_> = path.as_os_str().encode_wide().collect();
    if input.contains(&0) {
        return None;
    }
    input.push(0);
    // SAFETY: input is NUL terminated. A zero capacity queries the required size.
    let size = unsafe { GetLongPathNameW(input.as_ptr(), std::ptr::null_mut(), 0) };
    if size == 0 {
        return None;
    }
    let mut output = vec![0; size as usize];
    // SAFETY: output has room for size UTF-16 units including the terminator.
    let len = unsafe { GetLongPathNameW(input.as_ptr(), output.as_mut_ptr(), size) };
    (len > 0 && len < size).then(|| std::ffi::OsString::from_wide(&output[..len as usize]).into())
}

#[cfg(windows)]
fn resolve_relative_dir(joined: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    std::path::absolute(joined)
}

#[cfg(not(windows))]
fn resolve_relative_dir(joined: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    joined.canonicalize()
}

/// Why `dir` cannot be the session's working directory, judged the way the session will
/// use it: relative to the current directory, with no `~` expansion of its own. The
/// session lists the directory (read permission) and enters it and opens files inside it
/// (search permission), so both are required.
fn working_dir_problem(dir: &std::path::Path) -> Option<String> {
    let shown = dir.display();
    match std::fs::metadata(dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Some(format!("directory does not exist: {shown}"));
        }
        Err(err) => return Some(format!("directory cannot be accessed: {shown}: {err}")),
        Ok(metadata) if !metadata.is_dir() => return Some(format!("not a directory: {shown}")),
        Ok(_) => {}
    }
    if let Err(err) = std::fs::read_dir(dir) {
        return Some(format!("directory cannot be read: {shown}: {err}"));
    }
    // Looking up `.` inside the directory is a path lookup through it, which needs search
    // permission and nothing else: a directory with read but no search permission lists
    // but fails here, as entering it would. Windows has no search bit and passes.
    std::fs::metadata(dir.join("."))
        .err()
        .map(|err| format!("directory cannot be entered: {shown}: {err}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum StartupLaunch {
    #[default]
    NewSession,
    ResumeSession {
        session_id: String,
    },
    SessionPicker,
    ContinueSession,
}

impl StartupLaunch {
    #[must_use]
    pub fn resume_id(&self) -> Option<&str> {
        match self {
            Self::ResumeSession { session_id } => Some(session_id),
            _ => None,
        }
    }

    #[must_use]
    pub fn resume_requested(&self) -> bool {
        matches!(self, Self::ResumeSession { .. } | Self::ContinueSession)
    }

    /// Whether the launch resumes an existing session, directly or through the picker.
    #[must_use]
    pub fn resume_or_pick(&self) -> bool {
        self.resume_requested() || matches!(self, Self::SessionPicker)
    }
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum Command {
    /// Resume a previous session by ID, or pick from recent sessions
    Resume {
        /// Session ID to resume directly. Omit to show a session picker.
        session_id: Option<String>,
        /// Initial prompt to send after resuming.
        prompt: Option<String>,
    },
    /// Print a shell completion script.
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Generate manual pages for the CLI and its subcommands.
    #[command(hide = true)]
    Man { out_dir: std::path::PathBuf },
    /// Install an update after exit, detached from the terminal.
    #[command(hide = true)]
    UpdateWorker(UpdateWorkerArgs),
    /// Run deterministic installation and runtime diagnostics
    Doctor(DoctorArgs),
    /// Find runtime logs or create a redacted debug bundle
    Logs(LogsArgs),
    /// Inspect and export redacted configuration
    Config(ConfigArgs),
}

#[derive(Args, Clone, Debug, PartialEq, Eq)]
pub struct UpdateWorkerArgs {
    /// Version to install.
    pub version: String,

    /// Installation to update.
    #[arg(long, value_enum)]
    pub method: UpdateWorkerMethod,

    /// Script installation directory to update in place.
    #[arg(long)]
    pub install_dir: Option<std::path::PathBuf>,
}

#[derive(Clone, Copy, Debug, ValueEnum, PartialEq, Eq)]
pub enum UpdateWorkerMethod {
    Npm,
    Script,
}

#[derive(Args, Clone, Debug, PartialEq, Eq)]
pub struct DoctorArgs {
    /// Emit a machine-readable JSON report.
    #[arg(long)]
    pub json: bool,

    /// Exit non-zero when hard runtime prerequisites fail.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Args, Clone, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct LogsArgs {
    /// Print only the runtime log directory path.
    #[arg(long, conflicts_with_all = ["latest", "tail", "bundle"])]
    pub path: bool,

    /// Print only the latest discovered log path.
    #[arg(long, conflicts_with_all = ["path", "tail", "bundle"])]
    pub latest: bool,

    /// Print the last N redacted lines from the latest discovered log.
    #[arg(long, value_name = "LINES", conflicts_with_all = ["path", "latest", "bundle"])]
    pub tail: Option<usize>,

    /// Create a redacted ZIP bundle for support.
    #[arg(long, conflicts_with_all = ["path", "latest", "tail"])]
    pub bundle: bool,

    /// Write the bundle ZIP to this path.
    #[arg(long, value_name = "PATH", requires = "bundle")]
    pub output: Option<std::path::PathBuf>,

    /// Skip interactive confirmation for bundle creation.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Clone, Debug, PartialEq, Eq)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: Option<ConfigCommand>,
}

#[derive(Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum ConfigCommand {
    /// Print resolved config file paths
    Path(ConfigPathArgs),
    /// Show a concise redacted config summary
    Show(ConfigShowArgs),
    /// Export a redacted support-safe config snapshot
    Export(ConfigExportArgs),
}

#[derive(Args, Clone, Debug, PartialEq, Eq)]
pub struct ConfigPathArgs {
    /// Emit machine-readable JSON path metadata.
    #[arg(long)]
    pub json: bool,

    /// Print only one config file path for scripting.
    #[arg(long, value_enum)]
    pub which: Option<ConfigFileSelector>,
}

#[derive(Args, Clone, Debug, PartialEq, Eq)]
pub struct ConfigShowArgs {
    /// Emit machine-readable redacted JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Clone, Debug, PartialEq, Eq)]
pub struct ConfigExportArgs {
    /// Write the redacted export JSON to this new file.
    #[arg(long, value_name = "PATH")]
    pub output: Option<std::path::PathBuf>,
}

#[derive(Clone, Copy, Debug, ValueEnum, PartialEq, Eq)]
pub enum ConfigFileSelector {
    Settings,
    ProjectSettings,
    LocalSettings,
    Preferences,
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cli_launch_audit_tests;

#[cfg(test)]
mod diagnostics_test_support;
