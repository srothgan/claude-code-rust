// SPDX-License-Identifier: Apache-2.0

//! Per-stage timing of the chat frame path for the render bench.
//!
//! `time` wraps one stage of a frame. Outside test builds it only calls the closure.
//! In test builds it adds the elapsed time to a thread-local total while profiling is
//! enabled, so the bench can report where a frame's time goes.

#[cfg(not(test))]
#[inline]
pub(super) fn time<T>(_stage: &'static str, f: impl FnOnce() -> T) -> T {
    f()
}

#[cfg(test)]
pub(super) use recording::{add, enable, take, time};

#[cfg(test)]
mod recording {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    thread_local! {
        static STAGES: RefCell<Option<Vec<(&'static str, Duration)>>> = const { RefCell::new(None) };
    }

    pub(crate) fn time<T>(stage: &'static str, f: impl FnOnce() -> T) -> T {
        if STAGES.with_borrow(Option::is_none) {
            return f();
        }
        let start = Instant::now();
        let value = f();
        let elapsed = start.elapsed();
        STAGES.with_borrow_mut(|stages| {
            if let Some(stages) = stages {
                add(stages, stage, elapsed);
            }
        });
        value
    }

    /// Adds `elapsed` to the total of `stage`, appending stages in first-seen order.
    pub(crate) fn add(
        stages: &mut Vec<(&'static str, Duration)>,
        stage: &'static str,
        elapsed: Duration,
    ) {
        match stages.iter_mut().find(|(name, _)| *name == stage) {
            Some((_, total)) => *total += elapsed,
            None => stages.push((stage, elapsed)),
        }
    }

    /// Starts recording with empty totals, or stops recording.
    pub(crate) fn enable(on: bool) {
        STAGES.with_borrow_mut(|stages| *stages = on.then(Vec::new));
    }

    /// Returns the totals recorded since `enable(true)` and clears them.
    pub(crate) fn take() -> Vec<(&'static str, Duration)> {
        STAGES.with_borrow_mut(|stages| stages.as_mut().map(std::mem::take).unwrap_or_default())
    }
}
