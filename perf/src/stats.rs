// SPDX-License-Identifier: Apache-2.0

//! Summaries of samples and the base/head verdict.

/// Linear-interpolated percentile of unsorted samples; `p` in 0..=1.
pub fn percentile(samples: &[f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let low = rank.floor() as usize;
    let high = rank.ceil() as usize;
    sorted[low] + (sorted[high] - sorted[low]) * (rank - low as f64)
}

pub fn median(samples: &[f64]) -> f64 {
    percentile(samples, 0.5)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Regression,
    Improvement,
    Unchanged,
}

/// Below this many samples per side, quartiles are too unstable and the full ranges are compared.
const QUARTILE_MIN_SAMPLES: usize = 8;

/// The spread compared for overlap: the interquartile range, or the full range for few samples.
fn spread(samples: &[f64], quartiles: bool) -> (f64, f64) {
    let (low, high) = if quartiles { (0.25, 0.75) } else { (0.0, 1.0) };
    (percentile(samples, low), percentile(samples, high))
}

/// A change counts when the medians differ by more than `tolerance` (a fraction) in either
/// direction and the spreads do not overlap: interquartile ranges from 8 samples per side, full
/// ranges below that. `lower_is_better` sets which way is bad.
pub fn verdict(base: &[f64], head: &[f64], lower_is_better: bool, tolerance: f64) -> Verdict {
    let (base_median, head_median) = (median(base), median(head));
    let change = relative_change(base_median, head_median);
    let quartiles = base.len().min(head.len()) >= QUARTILE_MIN_SAMPLES;
    let (base_low, base_high) = spread(base, quartiles);
    let (head_low, head_high) = spread(head, quartiles);
    let separated = head_low > base_high || head_high < base_low;
    if !separated || change.abs() <= tolerance {
        return Verdict::Unchanged;
    }
    if (change > 0.0) == lower_is_better { Verdict::Regression } else { Verdict::Improvement }
}

/// `(head - base) / base`; zero when both are zero.
pub fn relative_change(base: f64, head: f64) -> f64 {
    if base == 0.0 {
        if head == 0.0 { 0.0 } else { f64::INFINITY.copysign(head) }
    } else {
        (head - base) / base.abs()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_interpolates() {
        assert!((percentile(&[1.0, 2.0, 3.0, 4.0], 0.5) - 2.5).abs() < 1e-9);
        assert_eq!(percentile(&[], 0.5), 0.0);
    }

    #[test]
    fn verdict_needs_size_and_separation() {
        let base = [100.0, 101.0, 99.0, 100.0, 102.0];
        assert_eq!(
            verdict(&base, &[120.0, 121.0, 119.0, 122.0, 120.0], true, 0.05),
            Verdict::Regression
        );
        assert_eq!(
            verdict(&base, &[80.0, 81.0, 79.0, 80.0, 82.0], true, 0.05),
            Verdict::Improvement
        );
        assert_eq!(
            verdict(&base, &[102.0, 101.0, 103.0, 102.0, 104.0], true, 0.05),
            Verdict::Unchanged
        );
        assert_eq!(
            verdict(&base, &[60.0, 200.0, 90.0, 150.0, 120.0], true, 0.05),
            Verdict::Unchanged
        );
        assert_eq!(
            verdict(&base, &[120.0, 121.0, 119.0, 122.0, 120.0], false, 0.05),
            Verdict::Improvement
        );
    }
}
