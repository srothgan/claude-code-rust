// SPDX-License-Identifier: Apache-2.0

//! The `micro` tier: runs the in-process render pipeline benchmark
//! (`src/app/terminal_runtime/chat_session/render_bench.rs`), which needs crate-private
//! internals and so stays in the app crate, and converts its JSON into this tool's results
//! format so both tiers are read and compared the same way.

use crate::report::{Better, Env, MetricResult, Results, Source};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

pub fn run(repo: &Path, runs: usize, bytes: usize) -> Result<Results> {
    let output = tempfile::Builder::new().prefix("claude-rs-perf-micro-").tempdir()?;
    let mut results = Results::new(Env::collect(
        "micro",
        Path::new("cargo test --lib render_bench"),
        Path::new("-"),
        "120x40",
        &[],
    ));
    for run in 0..runs {
        let json = output.path().join(format!("run-{run}.json"));
        eprintln!("micro run {}/{runs}", run + 1);
        let status = Command::new("cargo")
            .current_dir(repo)
            .args([
                "test",
                "--release",
                "--lib",
                "render_bench",
                "--",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("RENDER_BENCH_JSON", &json)
            .env("RENDER_BENCH_BYTES", bytes.to_string())
            .status()
            .context("run cargo test")?;
        if !status.success() {
            bail!("render bench failed: {status}");
        }
        let report: Value = serde_json::from_str(&std::fs::read_to_string(&json)?)?;
        for scenario in report.get("scenarios").and_then(Value::as_array).into_iter().flatten() {
            let name = scenario.get("scenario").and_then(Value::as_str).unwrap_or("?");
            for (metric, path, unit) in [
                ("wall", &["wall_ms"][..], "ms"),
                ("decode_mean", &["decode", "mean_us"][..], "us"),
                ("ingest_mean", &["ingest", "mean_us"][..], "us"),
                ("frame_p50", &["frame", "p50_us"][..], "us"),
                ("frame_p95", &["frame", "p95_us"][..], "us"),
                ("frame_growth", &["frame", "growth"][..], "x"),
            ] {
                let Some(value) = path
                    .iter()
                    .try_fold(scenario, |value, key| value.get(key))
                    .and_then(Value::as_f64)
                else {
                    continue;
                };
                push(&mut results, name, metric, unit, value);
            }
        }
    }
    Ok(results)
}

fn push(results: &mut Results, scenario: &str, metric: &str, unit: &str, value: f64) {
    if let Some(entry) = results
        .results
        .iter_mut()
        .find(|entry| entry.scenario == scenario && entry.metric == metric)
    {
        entry.samples.push(value);
        return;
    }
    results.results.push(MetricResult {
        suite: "micro".to_owned(),
        scenario: scenario.to_owned(),
        metric: metric.to_owned(),
        unit: unit.to_owned(),
        better: Better::Lower,
        source: Source::Internal,
        samples: vec![value],
    });
}
