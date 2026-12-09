// SPDX-License-Identifier: Apache-2.0

//! End-to-end performance benchmark for the release `claude-rs` binary. See `perf/README.md`.

mod harness;
mod micro;
mod report;
mod scenarios;
mod stats;
mod suites;
mod trace;

use anyhow::{Context, Result, bail};
use harness::Install;
use report::{Env, Results, Tolerances};
use std::path::{Path, PathBuf};
use std::time::Instant;

const USAGE: &str = "\
claude-rs-perf: end-to-end performance benchmark for claude-rs

USAGE:
  claude-rs-perf run     [--bin PATH] [SELECTION] [--out FILE]
  claude-rs-perf ab      --base PATH --head PATH [SELECTION] [--out-dir DIR]
  claude-rs-perf sweep   --var KEY=V1,V2,... [--var ...] [--bin PATH] [SELECTION] [--out-dir DIR]
  claude-rs-perf compare BASE.json HEAD.json [--out FILE] [--fail-on-regression]
  claude-rs-perf micro   [--runs N] [--bytes N] [--out FILE]
  claude-rs-perf list

SELECTION:
  --suite NAME      startup, render, resize, input (repeatable; default all)
  --scenario NAME   a single scenario, e.g. render/code-block or code-block (repeatable)
  --runs N          measured runs per scenario (default 10)
  --warmup N        unmeasured runs first (default 1)
  --runtime PATH    JavaScript runtime for the bridge peer (default: bun, else node)
  --env KEY=VALUE   extra environment for every binary under test (repeatable)
  --pty COLSxROWS   PTY start size (default 120x40); resize targets scale with it

`run` and `sweep` default --bin to target/release/claude-rs of this repository. `ab` interleaves
base and head runs and writes base.json, head.json and compare.md into --out-dir (default
perf-results). `sweep` measures one binary once with its defaults and once per combination of
the --var values, interleaved, and writes one JSON file per variant plus sweep.md into --out-dir
(default perf-results/sweep).
";

struct Selection {
    suites: Vec<String>,
    scenarios: Vec<String>,
    runs: usize,
    warmup: usize,
    runtime: Option<PathBuf>,
    env: Vec<(String, String)>,
    size: (u16, u16),
}

/// One configuration under test: a binary and the extra environment its runs get.
struct Variant {
    label: String,
    binary: PathBuf,
    env: Vec<(String, String)>,
}

impl Variant {
    fn new(label: &str, binary: PathBuf) -> Self {
        Self { label: label.to_owned(), binary, env: Vec::new() }
    }
}

fn key_value(text: &str) -> Result<(String, String)> {
    let (key, value) = text.split_once('=').with_context(|| format!("{text} must be KEY=VALUE"))?;
    if key.is_empty() {
        bail!("{text} must be KEY=VALUE");
    }
    Ok((key.to_owned(), value.to_owned()))
}

/// Parses a `COLSxROWS` PTY size.
fn pty_size(text: &str) -> Result<(u16, u16)> {
    let parsed = text
        .split_once('x')
        .and_then(|(cols, rows)| Some((cols.parse().ok()?, rows.parse().ok()?)));
    match parsed {
        Some((cols, rows)) if cols >= 20 && rows >= 10 => Ok((cols, rows)),
        _ => bail!("--pty {text} must be COLSxROWS, at least 20x10"),
    }
}

/// Every combination of the `KEY=V1,V2` axes, in the order given, after a default variant
/// without any of them.
fn sweep_variants(binary: &Path, axes: &[String]) -> Result<Vec<Variant>> {
    let mut combos: Vec<Vec<(String, String)>> = vec![Vec::new()];
    for axis in axes {
        let (key, values) = key_value(axis)?;
        let values: Vec<&str> = values.split(',').filter(|value| !value.is_empty()).collect();
        if values.is_empty() {
            bail!("--var {axis} has no values");
        }
        combos = combos
            .into_iter()
            .flat_map(|combo| {
                let key = &key;
                values.iter().map(move |value| {
                    let mut next = combo.clone();
                    next.push((key.clone(), (*value).to_owned()));
                    next
                })
            })
            .collect();
    }
    let mut variants = vec![Variant::new("default", binary.to_owned())];
    for env in combos {
        let label = env
            .iter()
            .map(|(key, value)| format!("{}={value}", short_key(key)))
            .collect::<Vec<_>>()
            .join(",");
        variants.push(Variant { label, binary: binary.to_owned(), env });
    }
    Ok(variants)
}

/// `CLAUDE_RS_PERF_REPLAY_ROWS` reads as `REPLAY_ROWS` in labels and file names.
fn short_key(key: &str) -> &str {
    key.strip_prefix("CLAUDE_RS_PERF_").unwrap_or(key)
}

fn file_stem(label: &str) -> String {
    label.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' { ch } else { '_' }).collect()
}

struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let found = self.0.iter().position(|arg| arg == name);
        if let Some(index) = found {
            self.0.remove(index);
        }
        found.is_some()
    }

    fn values(&mut self, name: &str) -> Result<Vec<String>> {
        let mut values = Vec::new();
        while let Some(index) = self.0.iter().position(|arg| arg == name) {
            if index + 1 >= self.0.len() {
                bail!("{name} needs a value");
            }
            values.push(self.0.remove(index + 1));
            self.0.remove(index);
        }
        Ok(values)
    }

    fn value(&mut self, name: &str) -> Result<Option<String>> {
        Ok(self.values(name)?.pop())
    }

    fn number(&mut self, name: &str, default: usize) -> Result<usize> {
        self.value(name)?.map_or(Ok(default), |value| {
            value.parse().with_context(|| format!("{name} must be a number"))
        })
    }

    fn selection(&mut self) -> Result<Selection> {
        Ok(Selection {
            suites: self.values("--suite")?,
            scenarios: self.values("--scenario")?,
            runs: self.number("--runs", 10)?.max(1),
            warmup: self.number("--warmup", 1)?,
            runtime: self.value("--runtime")?.map(PathBuf::from),
            env: self.values("--env")?.iter().map(|pair| key_value(pair)).collect::<Result<_>>()?,
            size: self
                .value("--pty")?
                .map_or(Ok((suites::COLS, suites::ROWS)), |size| pty_size(&size))?,
        })
    }

    fn finish(self) -> Result<Vec<String>> {
        if let Some(unknown) = self.0.iter().find(|arg| arg.starts_with("--")) {
            bail!("unknown option {unknown}\n\n{USAGE}");
        }
        Ok(self.0)
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from(".."), Path::to_owned)
}

fn default_binary() -> PathBuf {
    repo_root().join("target").join("release").join(if cfg!(windows) {
        "claude-rs.exe"
    } else {
        "claude-rs"
    })
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = Args(std::env::args().skip(1).collect());
    let command = if args.0.is_empty() { String::from("help") } else { args.0.remove(0) };
    match command.as_str() {
        "run" => {
            let binary = args.value("--bin")?.map_or_else(default_binary, PathBuf::from);
            let out = args
                .value("--out")?
                .map_or_else(|| PathBuf::from("perf-results/run.json"), PathBuf::from);
            let selection = args.selection()?;
            args.finish()?;
            let mut results = measure(&[Variant::new("run", binary)], &selection)?;
            let results = results.remove(0);
            results.save(&out)?;
            print!("{}", report::summary(&results));
            println!("wrote {}", out.display());
        }
        "ab" => {
            let base = PathBuf::from(args.value("--base")?.context("--base is required")?);
            let head = PathBuf::from(args.value("--head")?.context("--head is required")?);
            let out_dir = args
                .value("--out-dir")?
                .map_or_else(|| PathBuf::from("perf-results"), PathBuf::from);
            let selection = args.selection()?;
            args.finish()?;
            let results =
                measure(&[Variant::new("base", base), Variant::new("head", head)], &selection)?;
            let (base, head) = (&results[0], &results[1]);
            base.save(&out_dir.join("base.json"))?;
            head.save(&out_dir.join("head.json"))?;
            let markdown =
                report::markdown(base, head, &report::compare(base, head, &Tolerances::default()));
            std::fs::write(out_dir.join("compare.md"), &markdown)?;
            print!("{markdown}");
            println!("wrote {}", out_dir.display());
        }
        "sweep" => {
            let binary = args.value("--bin")?.map_or_else(default_binary, PathBuf::from);
            let axes = args.values("--var")?;
            if axes.is_empty() {
                bail!("sweep needs at least one --var KEY=V1,V2\n\n{USAGE}");
            }
            let out_dir = args
                .value("--out-dir")?
                .map_or_else(|| PathBuf::from("perf-results/sweep"), PathBuf::from);
            let selection = args.selection()?;
            args.finish()?;
            let variants = sweep_variants(&binary, &axes)?;
            let results = measure(&variants, &selection)?;
            for result in &results {
                result.save(&out_dir.join(format!("{}.json", file_stem(&result.env.label))))?;
            }
            let markdown = report::sweep_markdown(&results, &Tolerances::default());
            std::fs::write(out_dir.join("sweep.md"), &markdown)?;
            print!("{markdown}");
            println!("wrote {}", out_dir.display());
        }
        "compare" => {
            let out = args.value("--out")?.map(PathBuf::from);
            let fail = args.flag("--fail-on-regression");
            let files = args.finish()?;
            let [base, head] = files.as_slice() else {
                bail!("compare needs BASE.json and HEAD.json\n\n{USAGE}")
            };
            let (base, head) = (Results::load(Path::new(base))?, Results::load(Path::new(head))?);
            let rows = report::compare(&base, &head, &Tolerances::default());
            let markdown = report::markdown(&base, &head, &rows);
            if let Some(out) = out {
                std::fs::write(out, &markdown)?;
            }
            print!("{markdown}");
            if fail && rows.iter().any(|row| row.verdict == stats::Verdict::Regression) {
                bail!("regressions found");
            }
        }
        "micro" => {
            let runs = args.number("--runs", 1)?.max(1);
            let bytes = args.number("--bytes", 15_000)?;
            let out = args
                .value("--out")?
                .map_or_else(|| PathBuf::from("perf-results/micro.json"), PathBuf::from);
            args.finish()?;
            let results = micro::run(&repo_root(), runs, bytes)?;
            results.save(&out)?;
            print!("{}", report::summary(&results));
            println!("wrote {}", out.display());
        }
        "list" => {
            for scenario in suites::all() {
                println!("{:<8} {:<18} {}", scenario.suite, scenario.name, scenario.about);
            }
        }
        _ => print!("{USAGE}"),
    }
    Ok(())
}

fn selected(selection: &Selection) -> Result<Vec<suites::Scenario>> {
    let chosen: Vec<_> = suites::all()
        .into_iter()
        .filter(|scenario| {
            selection.suites.is_empty()
                || selection.suites.iter().any(|suite| suite == scenario.suite)
        })
        .filter(|scenario| {
            selection.scenarios.is_empty()
                || selection.scenarios.iter().any(|name| {
                    name == scenario.name
                        || *name == format!("{}/{}", scenario.suite, scenario.name)
                })
        })
        .collect();
    if chosen.is_empty() {
        bail!("no scenario matches the selection; see `claude-rs-perf list`");
    }
    Ok(chosen)
}

/// Runs every selected scenario against each variant, interleaving variants run by run and
/// alternating their order (A B C, C B A, ...) so machine drift affects them equally.
fn measure(variants: &[Variant], selection: &Selection) -> Result<Vec<Results>> {
    let runtime = harness::find_runtime(selection.runtime.as_deref())?;
    let bridge_script = repo_root().join("perf").join("bridge").join("replay-bridge.mjs");
    let script_dir = tempfile::Builder::new().prefix("claude-rs-perf-scripts-").tempdir()?;
    let scenarios = selected(selection)?;
    let mut installs = Vec::new();
    let mut results = Vec::new();
    for variant in variants {
        let binary = &variant.binary;
        if !binary.is_file() {
            bail!("binary not found: {} (build it with `cargo build --release`)", binary.display());
        }
        let env: Vec<_> = selection.env.iter().chain(&variant.env).cloned().collect();
        let pty = format!("{}x{}", selection.size.0, selection.size.1);
        let collected = Env::collect(&variant.label, binary, &runtime, &pty, &env);
        installs.push(Install::stage(&variant.label, binary, &runtime, env)?);
        results.push(Results::new(collected));
    }
    eprintln!("bridge runtime: {}", runtime.display());
    let mut failures = Vec::new();
    for scenario in &scenarios {
        let started = Instant::now();
        eprint!("{}/{} ", scenario.suite, scenario.name);
        let total = selection.warmup + selection.runs;
        let mut failed = None;
        'runs: for iteration in 0..total {
            let mut order: Vec<usize> = (0..installs.len()).collect();
            if iteration % 2 == 1 {
                order.reverse();
            }
            for index in order {
                let ctx = suites::Ctx {
                    install: &installs[index],
                    bridge_script: &bridge_script,
                    script_dir: script_dir.path(),
                    size: selection.size,
                };
                match (scenario.run)(&ctx) {
                    Ok(samples) if iteration >= selection.warmup => {
                        for sample in &samples {
                            results[index].record(scenario.suite, scenario.name, sample);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        failed = Some(format!(
                            "{} on {}: {error:#}",
                            scenario.name, installs[index].label
                        ));
                        break 'runs;
                    }
                }
            }
            eprint!(".");
        }
        match failed {
            Some(error) => {
                eprintln!(" failed");
                eprintln!("{error}");
                failures.push(error);
            }
            None => eprintln!(" {:.1}s", started.elapsed().as_secs_f64()),
        }
    }
    if !failures.is_empty() {
        eprintln!("{} scenario(s) failed; their results are left out", failures.len());
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_runs_the_default_then_every_combination() {
        let axes = ["CLAUDE_RS_PERF_REPLAY_ROWS=200,280".to_owned(), "OTHER=a,b".to_owned()];
        let variants = sweep_variants(Path::new("bin"), &axes).unwrap();
        let labels: Vec<_> = variants.iter().map(|variant| variant.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "default",
                "REPLAY_ROWS=200,OTHER=a",
                "REPLAY_ROWS=200,OTHER=b",
                "REPLAY_ROWS=280,OTHER=a",
                "REPLAY_ROWS=280,OTHER=b",
            ]
        );
        assert!(variants[0].env.is_empty());
        assert_eq!(
            variants[4].env,
            [
                ("CLAUDE_RS_PERF_REPLAY_ROWS".to_owned(), "280".to_owned()),
                ("OTHER".to_owned(), "b".to_owned())
            ]
        );
        assert_eq!(file_stem("REPLAY_ROWS=280,OTHER=b"), "REPLAY_ROWS_280_OTHER_b");
    }

    #[test]
    fn sweep_rejects_malformed_axes() {
        assert!(sweep_variants(Path::new("bin"), &["NOVALUE".to_owned()]).is_err());
        assert!(sweep_variants(Path::new("bin"), &["KEY=".to_owned()]).is_err());
        assert!(sweep_variants(Path::new("bin"), &["=1,2".to_owned()]).is_err());
    }

    #[test]
    fn pty_size_accepts_only_usable_sizes() {
        assert_eq!(pty_size("80x24").unwrap(), (80, 24));
        assert_eq!(pty_size("200x60").unwrap(), (200, 60));
        assert!(pty_size("80").is_err());
        assert!(pty_size("80x").is_err());
        assert!(pty_size("19x24").is_err());
        assert!(pty_size("80x9").is_err());
    }
}
