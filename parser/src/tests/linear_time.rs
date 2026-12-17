//! Checks that parsing takes roughly linear time in the size of its input.
//!
//! A fixed wall-clock budget measures how fast the machine is as much as how
//! the parse scales: the same test can take three times as long on a slow CI
//! runner, or in a coverage build, as on a developer's machine (issues #1498
//! and #1514). Instead, [`assert_roughly_linear`] times the same kind of input
//! at two sizes in the same process and checks how the time grows. That ratio
//! does not depend on the speed of the machine.

use std::time::{Duration, Instant};

use crate::{Document, Parser};

/// How many times larger the large input is than the small one.
pub(crate) const SCALE: usize = 4;

/// The most the large input's parse may take, as a multiple of the small
/// input's. Linear growth puts the ratio near [`SCALE`] (4); quadratic growth
/// puts it near `SCALE²` (16). The limit sits between the two, leaving room
/// for noise and for costs such as allocation that grow a little faster than
/// linearly.
const MAX_RATIO: u32 = 8;

/// Below this, the large input parsed too quickly for the ratio to mean much:
/// timer resolution and scheduling noise dominate. The super-linear behavior
/// that these tests guard against takes seconds at the sizes they use.
const NOISE_FLOOR: Duration = Duration::from_millis(50);

/// How many times the small input is parsed; the fastest time counts.
const SMALL_RUNS: usize = 3;

/// How many times the large input may be parsed before the check fails. A
/// parse is repeated only while its time is over the limit, so a passing test
/// usually parses the large input once.
const LARGE_RUNS: usize = 3;

/// Asserts that `parse` takes roughly linear time in `n`.
///
/// `parse(n)` builds an input of size `n` (lines, sections, or whatever unit
/// the test scales), parses it, checks the result, and returns the time that
/// the parse alone took (see [`timed_parse`]). It is called with `small` and
/// with [`SCALE`] times `small`. Pick `small` so that the large size makes a
/// super-linear parse plainly slow, so the quadratic term dominates.
///
/// Noise on a loaded machine only ever slows a parse down. So the small input
/// is timed several times and the fastest time counts, and the large input is
/// timed again if it is over the limit.
#[track_caller]
pub(crate) fn assert_roughly_linear(
    what: &str,
    small: usize,
    mut parse: impl FnMut(usize) -> Duration,
) {
    let large = small * SCALE;

    let small_time = (0..SMALL_RUNS)
        .map(|_| parse(small))
        .min()
        .unwrap_or_default();

    let limit = (small_time * MAX_RATIO).max(NOISE_FLOOR);

    let mut large_time = Duration::MAX;

    for _ in 0..LARGE_RUNS {
        large_time = large_time.min(parse(large));

        if large_time < limit {
            return;
        }
    }

    panic!(
        "parsing {what} grew faster than linearly: {small} took {small_time:?}, but {large} took \
         {large_time:?}, over {MAX_RATIO} times as long for {SCALE} times the input"
    );
}

/// Parses `source`, returning the document and the time that the parse took.
pub(crate) fn timed_parse(source: &str) -> (Document, Duration) {
    let start = Instant::now();
    let doc = Parser::default().parse(source);
    (doc, start.elapsed())
}

mod tests {
    use std::{cell::Cell, time::Duration};

    use super::{NOISE_FLOOR, SCALE, assert_roughly_linear};

    #[test]
    fn linear_growth_passes() {
        assert_roughly_linear("linear", 10, |n| NOISE_FLOOR * n as u32 / 10);
    }

    #[test]
    fn a_fast_parse_passes_whatever_the_ratio() {
        // 16 times as long, but all well under the noise floor.
        assert_roughly_linear("fast", 1, |n| Duration::from_micros((n * n) as u64));
    }

    #[test]
    fn one_slow_large_parse_is_measured_again() {
        let large_runs = Cell::new(0);

        assert_roughly_linear("noisy", 10, |n| {
            if n == 10 {
                return NOISE_FLOOR;
            }

            large_runs.set(large_runs.get() + 1);

            if large_runs.get() == 1 {
                NOISE_FLOOR * 100
            } else {
                NOISE_FLOOR * SCALE as u32
            }
        });

        assert_eq!(large_runs.get(), 2);
    }

    #[test]
    #[should_panic(expected = "grew faster than linearly")]
    fn quadratic_growth_fails() {
        assert_roughly_linear("quadratic", 10, |n| NOISE_FLOOR * (n * n) as u32 / 100);
    }
}
