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
  claude-rs-perf compare BASE.json HEAD.json [--out FILE] [--fail-on-regression]
  claude-rs-perf micro   [--runs N] [--bytes N] [--out FILE]
  claude-rs-perf list

SELECTION:
  --suite NAME      startup, render, resize, input (repeatable; default all)
  --scenario NAME   a single scenario, e.g. render/code-block or code-block (repeatable)
  --runs N          measured runs per scenario (default 10)
  --warmup N        unmeasured runs first (default 1)
  --runtime PATH    JavaScript runtime for the bridge peer (default: bun, else node)

`run` defaults --bin to target/release/claude-rs of this repository. `ab` interleaves base and
head runs and writes base.json, head.json and compare.md into --out-dir (default perf-results).
";

struct Selection {
    suites: Vec<String>,
    scenarios: Vec<String>,
    runs: usize,
    warmup: usize,
    runtime: Option<PathBuf>,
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
            let mut results = measure(&[("run", binary)], &selection)?;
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
            let results = measure(&[("base", base), ("head", head)], &selection)?;
            let (base, head) = (&results[0], &results[1]);
            base.save(&out_dir.join("base.json"))?;
            head.save(&out_dir.join("head.json"))?;
            let markdown =
                report::markdown(base, head, &report::compare(base, head, &Tolerances::default()));
            std::fs::write(out_dir.join("compare.md"), &markdown)?;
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

/// Runs every selected scenario against each binary, interleaving binaries run by run and
/// alternating their order (A B, B A, ...) so machine drift affects them equally.
fn measure(binaries: &[(&str, PathBuf)], selection: &Selection) -> Result<Vec<Results>> {
    let runtime = harness::find_runtime(selection.runtime.as_deref())?;
    let bridge_script = repo_root().join("perf").join("bridge").join("replay-bridge.mjs");
    let script_dir = tempfile::Builder::new().prefix("claude-rs-perf-scripts-").tempdir()?;
    let scenarios = selected(selection)?;
    let mut installs = Vec::new();
    let mut results = Vec::new();
    for (label, binary) in binaries {
        if !binary.is_file() {
            bail!("binary not found: {} (build it with `cargo build --release`)", binary.display());
        }
        installs.push(Install::stage(label, binary, &runtime)?);
        let pty = format!("{}x{}", suites::COLS, suites::ROWS);
        results.push(Results::new(Env::collect(label, binary, &runtime, &pty)));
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
