// SPDX-License-Identifier: Apache-2.0

//! The results file and the Markdown comparison.

use crate::stats::{Verdict, median, percentile, relative_change, verdict};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Better {
    Lower,
    Higher,
}

/// How a metric is observed. External timings are noisier, so they get a wider tolerance.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    Internal,
    External,
    Count,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetricResult {
    pub suite: String,
    pub scenario: String,
    pub metric: String,
    pub unit: String,
    pub better: Better,
    #[serde(default)]
    pub source: Source,
    pub samples: Vec<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Env {
    pub os: String,
    pub arch: String,
    pub cpu: String,
    pub cpus: usize,
    pub label: String,
    pub binary: String,
    pub runtime: String,
    pub pty: String,
    pub unix_time: u64,
    /// Extra environment the runs had, as `KEY=VALUE`.
    #[serde(default)]
    pub vars: Vec<String>,
}

impl Env {
    pub fn collect(
        label: &str,
        binary: &Path,
        runtime: &Path,
        pty: &str,
        vars: &[(String, String)],
    ) -> Self {
        let mut system = sysinfo::System::new();
        system.refresh_cpu_all();
        let cpu =
            system.cpus().first().map(|cpu| cpu.brand().trim().to_owned()).unwrap_or_default();
        Self {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            cpu,
            cpus: system.cpus().len(),
            label: label.to_owned(),
            binary: binary.display().to_string(),
            runtime: runtime.display().to_string(),
            pty: pty.to_owned(),
            unix_time: crate::harness::unix_micros() / 1_000_000,
            vars: vars.iter().map(|(key, value)| format!("{key}={value}")).collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Results {
    pub schema: u32,
    pub env: Env,
    pub results: Vec<MetricResult>,
}

impl Results {
    pub fn new(env: Env) -> Self {
        Self { schema: SCHEMA, env, results: Vec::new() }
    }

    /// Appends samples to the metric's entry, creating it on first use.
    pub fn record(&mut self, suite: &str, scenario: &str, sample: &Sample) {
        if let Some(entry) = self.results.iter_mut().find(|entry| {
            entry.suite == suite && entry.scenario == scenario && entry.metric == sample.metric
        }) {
            entry.samples.push(sample.value);
            return;
        }
        self.results.push(MetricResult {
            suite: suite.to_owned(),
            scenario: scenario.to_owned(),
            metric: sample.metric.to_owned(),
            unit: sample.unit.to_owned(),
            better: sample.better,
            source: sample.source,
            samples: vec![sample.value],
        });
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let results: Self =
            serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        anyhow::ensure!(
            results.schema == SCHEMA,
            "{} has schema {}, expected {SCHEMA}",
            path.display(),
            results.schema
        );
        Ok(results)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}

/// One measured value of one run.
#[derive(Clone, Debug)]
pub struct Sample {
    pub metric: &'static str,
    pub unit: &'static str,
    pub better: Better,
    pub source: Source,
    pub value: f64,
}

impl Sample {
    pub fn internal(metric: &'static str, unit: &'static str, value: f64) -> Self {
        Self { metric, unit, better: Better::Lower, source: Source::Internal, value }
    }

    pub fn external(metric: &'static str, unit: &'static str, value: f64) -> Self {
        Self { metric, unit, better: Better::Lower, source: Source::External, value }
    }

    pub fn count(metric: &'static str, unit: &'static str, value: f64) -> Self {
        Self { metric, unit, better: Better::Lower, source: Source::Count, value }
    }
}

pub struct Tolerances {
    pub internal: f64,
    pub external: f64,
    pub count: f64,
}

impl Default for Tolerances {
    fn default() -> Self {
        Self { internal: 0.05, external: 0.15, count: 0.02 }
    }
}

pub struct Row {
    pub suite: String,
    pub scenario: String,
    pub metric: String,
    pub unit: String,
    pub base: f64,
    pub head: f64,
    pub change: f64,
    pub verdict: Verdict,
}

pub fn compare(base: &Results, head: &Results, tolerances: &Tolerances) -> Vec<Row> {
    let mut rows = Vec::new();
    for head_metric in &head.results {
        let Some(base_metric) = base.results.iter().find(|base_metric| {
            base_metric.suite == head_metric.suite
                && base_metric.scenario == head_metric.scenario
                && base_metric.metric == head_metric.metric
        }) else {
            continue;
        };
        let tolerance = match head_metric.source {
            Source::Internal => tolerances.internal,
            Source::External => tolerances.external,
            Source::Count => tolerances.count,
        };
        let (base_median, head_median) =
            (median(&base_metric.samples), median(&head_metric.samples));
        rows.push(Row {
            suite: head_metric.suite.clone(),
            scenario: head_metric.scenario.clone(),
            metric: head_metric.metric.clone(),
            unit: head_metric.unit.clone(),
            base: base_median,
            head: head_median,
            change: relative_change(base_median, head_median),
            verdict: verdict(
                &base_metric.samples,
                &head_metric.samples,
                head_metric.better == Better::Lower,
                tolerance,
            ),
        });
    }
    rows
}

fn format_value(value: f64) -> String {
    if value.abs() >= 100.0 { format!("{value:.0}") } else { format!("{value:.2}") }
}

pub fn markdown(base: &Results, head: &Results, rows: &[Row]) -> String {
    let regressions = rows.iter().filter(|row| row.verdict == Verdict::Regression).count();
    let improvements = rows.iter().filter(|row| row.verdict == Verdict::Improvement).count();
    let mut out = String::new();
    out.push_str("## claude-rs end-to-end performance\n\n");
    out.push_str(&format!(
        "{} on {} ({} CPUs), PTY {}. Base `{}`, head `{}`. {} regressions, {} improvements, {} unchanged.\n\n",
        head.env.os,
        head.env.cpu,
        head.env.cpus,
        head.env.pty,
        base.env.label,
        head.env.label,
        regressions,
        improvements,
        rows.len() - regressions - improvements,
    ));
    out.push_str("| | Suite | Scenario | Metric | Base | Head | Change |\n|---|---|---|---|---:|---:|---:|\n");
    let mut sorted: Vec<&Row> = rows.iter().collect();
    sorted.sort_by_key(|row| match row.verdict {
        Verdict::Regression => 0,
        Verdict::Improvement => 1,
        Verdict::Unchanged => 2,
    });
    for row in sorted {
        let icon = match row.verdict {
            Verdict::Regression => "🔴",
            Verdict::Improvement => "🟢",
            Verdict::Unchanged => "⚪",
        };
        out.push_str(&format!(
            "| {icon} | {} | {} | {} | {} {} | {} {} | {:+.1}% |\n",
            row.suite,
            row.scenario,
            row.metric,
            format_value(row.base),
            row.unit,
            format_value(row.head),
            row.unit,
            row.change * 100.0,
        ));
    }
    out.push_str("\nMedians of all samples. A change counts when it exceeds the tolerance (5 % internal metrics, 15 % harness-measured metrics, 2 % exact counts) and the sample spreads do not overlap (interquartile ranges from 8 samples per side, full ranges below).\n");
    out
}

/// One table for a sweep: the first results are the default variant, every other column shows a
/// variant's median, its change against the default and the same verdict `compare` gives.
pub fn sweep_markdown(results: &[Results], tolerances: &Tolerances) -> String {
    let Some((default, variants)) = results.split_first() else {
        return String::new();
    };
    let columns: Vec<Vec<Row>> =
        variants.iter().map(|variant| compare(default, variant, tolerances)).collect();
    let mut out = String::new();
    out.push_str("## claude-rs performance sweep\n\n");
    out.push_str(&format!(
        "{} on {} ({} CPUs), PTY {}, binary `{}`.\n\n",
        default.env.os, default.env.cpu, default.env.cpus, default.env.pty, default.env.binary
    ));
    out.push_str("| Suite | Scenario | Metric | default |");
    for variant in variants {
        out.push_str(&format!(" {} |", variant.env.label));
    }
    out.push_str("\n|---|---|---|---:|");
    out.push_str(&"---:|".repeat(variants.len()));
    out.push('\n');
    for metric in &default.results {
        out.push_str(&format!(
            "| {} | {} | {} | {} {} |",
            metric.suite,
            metric.scenario,
            metric.metric,
            format_value(median(&metric.samples)),
            metric.unit
        ));
        for column in &columns {
            let cell = column.iter().find(|row| {
                row.suite == metric.suite
                    && row.scenario == metric.scenario
                    && row.metric == metric.metric
            });
            match cell {
                Some(row) => {
                    let icon = match row.verdict {
                        Verdict::Regression => "🔴 ",
                        Verdict::Improvement => "🟢 ",
                        Verdict::Unchanged => "",
                    };
                    out.push_str(&format!(
                        " {icon}{} ({:+.1}%) |",
                        format_value(row.head),
                        row.change * 100.0
                    ));
                }
                None => out.push_str(" – |"),
            }
        }
        out.push('\n');
    }
    out.push_str(
        "\nMedians. Changes are against `default`, with the tolerances and spread rule of `compare`.\n",
    );
    out
}

/// Per-metric summary of a single results file, for `run` output.
pub fn summary(results: &Results) -> String {
    let mut out = String::new();
    for metric in &results.results {
        out.push_str(&format!(
            "{:<8} {:<18} {:<24} median {:>10} {:<3} p25 {:>10}  p75 {:>10}  n={}\n",
            metric.suite,
            metric.scenario,
            metric.metric,
            format_value(median(&metric.samples)),
            metric.unit,
            format_value(percentile(&metric.samples, 0.25)),
            format_value(percentile(&metric.samples, 0.75)),
            metric.samples.len(),
        ));
    }
    out
}
