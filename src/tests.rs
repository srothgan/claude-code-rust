// SPDX-License-Identifier: Apache-2.0

use super::Cli;
use clap::Parser;

/// Windows temporary directories can have a short user-profile alias.
pub(crate) fn absolute_project_root(path: &std::path::Path) -> std::path::PathBuf {
    if cfg!(windows) { platform_root(path) } else { path.to_path_buf() }
}

fn platform_root(path: &std::path::Path) -> std::path::PathBuf {
    let physical = path.canonicalize().expect("canonical tempdir");
    #[cfg(windows)]
    if let Some(long) = physical.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        return long.into();
    }
    physical
}

#[test]
fn a_relative_dir_resolves_to_the_absolute_directory_it_names() {
    let base = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(base.path().join("project").join("sub")).expect("project");
    // Every expected child is spelled out by name under the fixture root.
    let root = platform_root(base.path());
    let cases = [
        (".", root.clone()),
        ("project", root.join("project")),
        ("./project/./sub", root.join("project").join("sub")),
        ("project/sub/..", root.join("project")),
    ];
    for (dir, expected) in cases {
        let resolved =
            super::resolve_working_dir(Some(std::path::Path::new(dir)), || Ok(base.path().into()))
                .expect("resolve");
        assert_eq!(resolved, expected, "--dir {dir}");
    }
}

#[test]
fn an_absolute_dir_resolves_even_without_a_process_dir() {
    let base = tempfile::tempdir().expect("tempdir");
    let project = base.path().join("project");
    std::fs::create_dir_all(&project).expect("project");

    let resolved = super::resolve_working_dir(Some(&project), || {
        Err(std::io::Error::other("process directory unavailable"))
    })
    .expect("absolute dir needs no process dir");

    assert_eq!(resolved, absolute_project_root(&project));
    assert_eq!(super::resolve_working_dir(None, || Ok(project)).unwrap(), resolved);
}

#[test]
fn session_names_lose_control_characters_and_must_keep_visible_text() {
    let cli = Cli::try_parse_from(["claude-rs", "-n", "Release\u{7} prep "]).expect("name");
    assert_eq!(cli.session_options.name.as_deref(), Some("Release prep"));
    for name in ["", "\u{1b}\t "] {
        assert!(Cli::try_parse_from(["claude-rs", "--name", name]).is_err(), "{name:?}");
    }
}

#[test]
fn session_configuration_resolves_against_the_working_directory_option() {
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir(project.path().join("docs")).expect("docs");
    let dir = project.path().to_str().expect("UTF-8 path");
    let cli = Cli::try_parse_from(["claude-rs", "-C", dir, "--add-dir", "docs"]).expect("parse");
    let config = cli.resolve_session_config().expect("resolved");
    assert_eq!(
        config.additional_directories,
        [absolute_project_root(project.path()).join("docs").to_str().expect("UTF-8 path")]
    );
    let cli = Cli::try_parse_from(["claude-rs", "-C", dir, "--add-dir", "absent"]).expect("parse");
    let error = cli.resolve_session_config().expect_err("missing directory");
    assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
}

#[test]
fn logs_modes_reject_only_declared_conflicts_and_require_bundle_for_output() {
    use clap::error::ErrorKind;
    let modes: &[&[&str]] = &[&["--path"], &["--latest"], &["--tail", "2"], &["--bundle"]];
    for (index, mode) in modes.iter().enumerate() {
        let mut args = vec!["claude-rs", "logs"];
        args.extend_from_slice(mode);
        assert!(Cli::try_parse_from(&args).is_ok());
        for other in &modes[index + 1..] {
            let mut conflicting = args.clone();
            conflicting.extend_from_slice(other);
            assert_eq!(
                Cli::try_parse_from(conflicting).unwrap_err().kind(),
                ErrorKind::ArgumentConflict
            );
        }
    }
    let error = Cli::try_parse_from(["claude-rs", "logs", "--output", "selected.zip"]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MissingRequiredArgument);
    assert!(error.to_string().contains("--bundle"));
    assert!(
        Cli::try_parse_from(["claude-rs", "logs", "--bundle", "--yes", "--output", "selected.zip"])
            .is_ok()
    );
}
