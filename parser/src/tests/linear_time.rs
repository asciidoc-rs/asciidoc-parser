//! Checks that parsing takes roughly linear time in the size of its input.
//!
//! A fixed wall-clock budget measures how fast the machine is as much as how
//! the parse scales: the same test can take three times as long on a slow CI
//! runner, or in a coverage build, as on a developer's machine (issues #1498
//! and #1514). Instead, [`assert_roughly_linear`] times the same kind of input
//! at two sizes in the same process and checks how the time grows. That ratio
//! does not depend on the speed of the machine.
//!
//! It does depend on the machine's load staying the same while the two sizes
//! are timed. Timing the small input while the machine is idle and the large
//! one while other tests compete for its cores makes a linear parse look
//! super-linear: on a coverage build on a CI runner, a parse whose time grows
//! four-fold in isolation once measured almost nine-fold. So the times are
//! taken close together, in rounds, and the timing tests take turns rather
//! than run at the same time as one another.

use std::{
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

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

/// How many rounds may be timed before the check fails. A round is repeated
/// only while its ratio is over the limit, so a passing test usually times one
/// round.
const MAX_ROUNDS: usize = 4;

/// Held while a test times its parses, so that one timing test's work does not
/// slow down the parses another is timing. Other tests still run alongside,
/// which is why the times are also taken in rounds.
static TIMING: Mutex<()> = Mutex::new(());

/// Asserts that `parse` takes roughly linear time in `n`.
///
/// `parse(n)` builds an input of size `n` (lines, sections, or whatever unit
/// the test scales), parses it, checks the result, and returns the time that
/// the parse alone took (see [`timed_parse`]). It is called with `small` and
/// with [`SCALE`] times `small`. Pick `small` so that the large size makes a
/// super-linear parse plainly slow, so the quadratic term dominates.
///
/// Each round times the small input, the large input, and the small input
/// again, and compares the large time with the faster of the two small times
/// on either side of it. Load from other tests that lasts through a round
/// slows all three parses alike and leaves the ratio alone. Load that comes
/// and goes within a round can only slow a parse down, so the faster small
/// time counts, and a round whose ratio is over the limit is timed again.
/// The check passes as soon as one round is within the limit.
///
/// A parse that really is super-linear is over the limit in every round, so
/// it fails after [`MAX_ROUNDS`] rounds. Passing one requires load that slows
/// both small parses of a round to twice their time or more, without slowing
/// the large parse between them: unlikely in one round, and the timing tests
/// do not run alongside each other.
#[track_caller]
pub(crate) fn assert_roughly_linear(
    what: &str,
    small: usize,
    mut parse: impl FnMut(usize) -> Duration,
) {
    // A test that failed while holding the lock leaves nothing to clean up.
    let _turn = TIMING.lock().unwrap_or_else(PoisonError::into_inner);

    let large = small * SCALE;

    // The round whose ratio was closest to passing, for the failure message.
    let mut best = (f64::INFINITY, Duration::ZERO, Duration::ZERO);

    for _ in 0..MAX_ROUNDS {
        let before = parse(small);
        let large_time = parse(large);
        let small_time = before.min(parse(small));

        if large_time < (small_time * MAX_RATIO).max(NOISE_FLOOR) {
            return;
        }

        // A round that gets here took at least the noise floor for the large
        // input, so the ratio is a number or, if the small input took no
        // measurable time, infinite.
        let ratio = large_time.as_secs_f64() / small_time.as_secs_f64();

        if ratio <= best.0 {
            best = (ratio, small_time, large_time);
        }
    }

    let (ratio, small_time, large_time) = best;

    panic!(
        "parsing {what} grew faster than linearly: in each of {MAX_ROUNDS} rounds, {large} took \
         over {MAX_RATIO} times as long as {small}, for {SCALE} times the input; at best, \
         {small} took {small_time:?} and {large} took {large_time:?} ({ratio:.1} times as long)"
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

    use super::{MAX_ROUNDS, NOISE_FLOOR, SCALE, assert_roughly_linear};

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
    fn load_that_starts_after_the_first_small_parse_passes() {
        // The first small parse is timed on an idle machine, and every parse
        // after it runs three times as slowly: the shape of a failure seen on
        // CI. Compared with that idle parse, the large parse is 12 times as
        // long, so the first round fails. In the next round every parse is
        // slowed alike, and the ratio is 4.
        let runs = Cell::new(0);

        assert_roughly_linear("loaded", 10, |n| {
            runs.set(runs.get() + 1);
            let load = if runs.get() == 1 { 1 } else { 3 };
            NOISE_FLOOR * (n * load) as u32 / 10
        });

        assert_eq!(runs.get(), 6);
    }

    #[test]
    fn one_slow_small_parse_does_not_hide_quadratic_growth() {
        // The second small parse of each round is slowed, but the faster one
        // still shows the ratio of 16.
        let runs = Cell::new(0_usize);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_roughly_linear("quadratic", 10, |n| {
                runs.set(runs.get() + 1);
                let load = if runs.get().is_multiple_of(3) { 4 } else { 1 };
                NOISE_FLOOR * (n * n * load) as u32 / 100
            });
        }));

        assert!(result.is_err());
        assert_eq!(runs.get(), 3 * MAX_ROUNDS);
    }

    #[test]
    #[should_panic(expected = "grew faster than linearly")]
    fn quadratic_growth_fails() {
        assert_roughly_linear("quadratic", 10, |n| NOISE_FLOOR * (n * n) as u32 / 100);
    }
}
