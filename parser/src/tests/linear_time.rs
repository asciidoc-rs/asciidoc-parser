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

/// An attribute list, or a run of block attribute lines, must take roughly
/// linear time however many attributes it has (issues #1778 and #1779).
mod attribute_lists {
    use std::fmt::Write;

    use super::{assert_roughly_linear, timed_parse};
    use crate::blocks::{Block, FindBlocks, IsBlock};

    /// What a shape is called, and the text of its entry or line number `i`.
    type Shape = (&'static str, fn(usize) -> String);

    /// The entries of one list. Finding each entry by its offset from the start
    /// of the list made all of these quadratic, whatever the names.
    const ENTRIES: [Shape; 3] = [
        ("different names", |i| format!("a{i}=x")),
        ("one name", |_| "a=x".to_owned()),
        ("positional", |_| "x".to_owned()),
    ];

    /// The entries in the small input. The time for one entry rises between
    /// 8,000 and 16,000 entries and then stays level, so a smaller size makes a
    /// linear parse look super-linear.
    const SMALL: usize = 16_000;

    /// The lines in the small input: large enough that the quadratic parse is
    /// far over the noise floor.
    const SMALL_LINES: usize = 8_000;

    fn list(entries: usize, entry: impl Fn(usize) -> String) -> String {
        (0..entries).map(entry).collect::<Vec<_>>().join(",")
    }

    /// Checks one list of each kind of entry, between `before` and `after`.
    fn check_list(place: &str, before: &str, after: &str) {
        for (what, entry) in ENTRIES {
            assert_roughly_linear(&format!("{place}, {what}"), SMALL, |n| {
                let source = format!("{before}{}{after}", list(n, entry));
                let (doc, elapsed) = timed_parse(&source);
                assert_eq!(doc.child_blocks().count(), 1);
                elapsed
            });
        }
    }

    #[test]
    fn block_attribute_line() {
        for (what, entry) in ENTRIES {
            assert_roughly_linear(&format!("a block attribute line, {what}"), SMALL, |n| {
                let source = format!("[{}]\npara\n", list(n, entry));
                let (doc, elapsed) = timed_parse(&source);

                let block = doc.child_blocks().next().unwrap();
                assert_eq!(block.attrlist().unwrap().attributes().count(), n);

                elapsed
            });
        }
    }

    #[test]
    fn block_macro() {
        check_list("a block macro", "image::a.png[", "]\n");
    }

    #[test]
    fn inline_macro() {
        check_list("an inline image", "Click image:a.png[", "] here.\n");

        // A link reads its bracket as an attribute list only if there is an `=`
        // in it, so the list starts with a named attribute.
        check_list("a link", "See link:https://example.com[b=x,", "] here.\n");
    }

    #[test]
    fn formatted_text() {
        check_list("formatted text", "[", "]#text#\n");
    }

    /// Attribute references are substituted before the list is split, so the
    /// parser reads a copy of the list and not the source.
    #[test]
    fn substituted_references() {
        for (before, after) in [("[", "]\npara\n"), ("image::a.png[", "]\n")] {
            assert_roughly_linear(&format!("references in {before:?}"), SMALL, |n| {
                let source = format!(
                    ":v: x\n\n{before}{}{after}",
                    list(n, |i| format!("a{i}={{v}}"))
                );
                let (doc, elapsed) = timed_parse(&source);

                let block = doc.child_blocks().last().unwrap();

                let attrlist = match block {
                    Block::Media(media) => media.macro_attrlist(),
                    _ => block.attrlist().unwrap(),
                };

                assert_eq!(attrlist.attributes().count(), n);
                assert_eq!(attrlist.named_attribute("a1").unwrap().value(), "x");

                elapsed
            });
        }
    }

    /// Merging each line searched all of the attributes merged before it.
    #[test]
    fn many_block_attribute_lines() {
        /// The number of attributes that `n` lines, an even number, leave on
        /// the block.
        type Count = fn(usize) -> usize;

        let lines: [(Shape, Count); 7] = [
            (("different names", |i| format!("[a{i}=x]\n")), |n| n),
            (("one name", |_| "[a=x]\n".to_owned()), |_| 1),
            (
                ("different names and a role", |i| {
                    format!("[a{i}=x,role=r]\n")
                }),
                |n| n + 1,
            ),
            // Every other line removes the role that the line above it set.
            (
                ("different names and a removed role", |i| {
                    format!("[a{i}=x,role={}]\n", if i % 2 == 0 { "r" } else { "" })
                }),
                |n| n,
            ),
            (
                ("different names and an ID", |i| format!("[a{i}=x,id=i]\n")),
                |n| n + 1,
            ),
            // Every other line clears the positional attribute that the line
            // above it set.
            (
                ("different names and a blank position", |i| {
                    format!("[,{},a{i}=x]\n", if i % 2 == 0 { "p" } else { "" })
                }),
                |n| n,
            ),
            // The comment is looked past only once the style of the lines so
            // far is known not to be `comment`.
            (
                ("different names between comments", |i| {
                    format!("[a{i}=x]\n// c\n")
                }),
                |n| n,
            ),
        ];

        for ((what, line), expected) in lines {
            assert_roughly_linear(&format!("attribute lines with {what}"), SMALL_LINES, |n| {
                let mut source: String = (0..n).map(line).collect();
                source.push_str("para\n");

                let (doc, elapsed) = timed_parse(&source);

                let block = doc.child_blocks().next().unwrap();
                let count = block.attrlist().unwrap().attributes().count();
                assert_eq!(count, expected(n), "{what}");

                elapsed
            });
        }
    }

    /// The same search made two long lines quadratic in their length.
    #[test]
    fn two_long_block_attribute_lines() {
        for (what, entry) in ENTRIES {
            assert_roughly_linear(&format!("two attribute lines, {what}"), SMALL, |n| {
                let mut source = String::new();

                for _ in 0..2 {
                    writeln!(source, "[{}]", list(n, entry)).unwrap();
                }

                source.push_str("para\n");

                let (doc, elapsed) = timed_parse(&source);

                let block = doc.child_blocks().next().unwrap();
                assert_eq!(block.attrlist().unwrap().attributes().count(), n);

                elapsed
            });
        }
    }

    /// Merging each line, or looking past what follows it, read the whole
    /// shorthand of the first positional attribute again.
    #[test]
    fn many_lines_after_a_long_shorthand() {
        /// The shorthand of `n` items, and the line that is repeated below it.
        type Case = (&'static str, fn(usize) -> String, &'static str);

        let long: fn(usize) -> String = |n| ".r%o".repeat(n);

        let cases: [Case; 10] = [
            ("a role", long, "[role=r]\n"),
            ("an ID", long, "[id=r]\n"),
            ("a role and an ID", long, "[role=r,id=r]\n"),
            ("a removed role", long, "[role=]\n"),
            ("a named attribute", long, "[a=x]\n"),
            ("a role and a comment", long, "[role=r]\n// c\n"),
            ("a comment", long, "[a=x]\n// c\n"),
            ("an attribute entry", long, ":e: v\n"),
            // None of these items names anything, so there is no first item to
            // stop at.
            (
                "a comment, empty items",
                |n| ".".repeat(4 * n),
                "[a=x]\n// c\n",
            ),
            (
                "a comment, a long style",
                |n| "s".repeat(16 * n),
                "[a=x]\n// c\n",
            ),
        ];

        for (what, shorthand, line) in cases {
            assert_roughly_linear(
                &format!("a long shorthand above lines with {what}"),
                SMALL_LINES,
                |n| {
                    let source = format!("[{}]\n{}para\n", shorthand(n), line.repeat(n));
                    let (doc, elapsed) = timed_parse(&source);

                    let block = doc.child_blocks().last().unwrap();
                    assert!(
                        block.attrlist().unwrap().nth_attribute(1).is_some(),
                        "{what}"
                    );

                    elapsed
                },
            );
        }
    }
}

/// Cross-references in the text of links (issue #1808). One that is not closed
/// there is looked for behind the link, and must not be looked for again from
/// every link.
mod references_in_link_text {
    use super::{assert_roughly_linear, timed_parse};
    use crate::blocks::FindBlocks;

    const SMALL: usize = 4_000;

    #[test]
    fn many_links() {
        // The text that is repeated, and the text behind all of it.
        for (unit, end) in [
            ("link:a[see <<s>>] ", ""),
            ("link:a[xref:x[b] c] ", ""),
            ("link:a[xref:x[b] ", ""),
            ("link:a[xref:x[b] ", "]"),
            ("link:a[<<x,b] ", ">>"),
            ("link:a[<<x,b] <<s>> ", ">>"),
            ("link:a[xref:x[xref:x[xref:x[b] ", "]"),
            ("link:a[xref:x[b] \\] ", "]"),
        ] {
            assert_roughly_linear(&format!("{unit:?} before {end:?}"), SMALL, |n| {
                let (doc, elapsed) = timed_parse(&format!("{}{end}\n", unit.repeat(n)));
                assert_eq!(doc.child_blocks().count(), 1);
                elapsed
            });
        }
    }

    #[test]
    fn one_link() {
        for (before, unit, after) in [
            ("link:a[", "<<s>> ", "]"),
            ("link:a[", "xref:x[", "b] c]"),
            ("link:a[", "<<x,", "] >>"),
            ("link:a[xref:x[b] ", "<<s>> ", "]"),
            ("link:a[xref:x[b] ", "*c* ", "]"),
        ] {
            assert_roughly_linear(&format!("{before:?} and many {unit:?}"), SMALL, |n| {
                let source = format!("{before}{}{after}\n", unit.repeat(n));
                let (doc, elapsed) = timed_parse(&source);
                assert_eq!(doc.child_blocks().count(), 1);
                elapsed
            });
        }
    }
}

/// Many constructs that each have a line and a column to find. Each was once
/// counted from the start of the text that holds it.
///
/// The padding makes that text long, so that counting takes most of the time
/// and few constructs are needed to see it grow.
mod many_positions {
    use super::{assert_roughly_linear, timed_parse};
    use crate::blocks::FindBlocks;

    const SMALL: usize = 1_000;

    fn check(before: &str, unit: &str, after: &str) {
        let padding = "lorem ipsum ".repeat(25);

        assert_roughly_linear(&format!("{before:?} and many {unit:?}"), SMALL, |n| {
            let repeated = unit.replace("PAD", &padding).repeat(n);
            let (doc, elapsed) = timed_parse(&format!("{before}{repeated}{after}\n"));
            assert!(doc.child_blocks().count() > 0);
            elapsed
        });
    }

    #[test]
    fn macros_in_spans() {
        for unit in [
            "*image:a[b]* PAD",
            "*link:a[b]* PAD",
            "*link:a[xref:x[b]* PAD",
            "_icon:a[b]_ PAD",
            "#footnote:[b]# PAD",
            "*[[a]]b* PAD",
            "*((b))* PAD",
            "*https://a.b* PAD",
            "*x a@b.cd* PAD",
            "*_`image:a[b]`_* PAD",
            "*image:a[b]* PAD\n",
        ] {
            check("", unit, "");
        }

        check(":experimental:\n\n", "*kbd:[b]* PAD", "");
        check(":experimental:\n\n", "*menu:F[S]* PAD", "");
    }

    #[test]
    fn other_substitutions_in_spans() {
        for unit in ["*_b_* PAD", "*b (C)* PAD", "*{empty}b* PAD", "*b +\nc* PAD"] {
            check("", unit, "");
        }

        // A diagnostic for each.
        check(":attribute-missing: warn\n\n", "*{nope}* PAD", "");
    }

    #[test]
    fn spans_in_other_places() {
        let unit = "*image:a[b]* PAD";

        for (before, after) in [
            ("== ", ""),
            (".", "\npara"),
            ("* ", ""),
            ("", ":: b"),
            ("|===\n|", "\n|==="),
            ("|===\na|", "\n|==="),
            ("footnote:[", "]"),
        ] {
            check(before, unit, after);
        }
    }

    #[test]
    fn table_cells() {
        check("|===\n", "|PAD\n", "|===");
        check("|===\n", "|PAD\n// c\n", "|===");
        check(",===\n", "PAD,b\n", ",===");
        check(":===\n", "PAD:b\n", ":===");
    }
}

/// Lists and texts that were once searched from their start for each of many
/// matches.
mod many_matches {
    use super::{assert_roughly_linear, timed_parse};
    use crate::blocks::FindBlocks;

    const SMALL: usize = 8_000;

    fn check(small: usize, (before, unit, after): (&str, &str, &str)) {
        assert_roughly_linear(&format!("{before:?} and many {unit:?}"), small, |n| {
            let (doc, elapsed) = timed_parse(&format!("{before}{}{after}\n", unit.repeat(n)));
            assert_eq!(doc.child_blocks().count(), 1);
            elapsed
        });
    }

    #[test]
    fn spans_in_url_text() {
        check(SMALL, ("", "https://a.b[*c*] ", ""));
    }

    /// Each of these URLs opens a text, or an angle bracket, that nothing ends,
    /// which can only be told by reading on.
    #[test]
    fn unclosed_url_text() {
        for unit in [
            "https://a.b[x ",
            r"https://a.b[x\] ",
            "<https://a.b[x ",
            "<https://a.b]",
            "https://a.b[_c_ ",
        ] {
            check(SMALL / 4, ("", unit, ""));
        }

        check(SMALL / 4, ("*", "https://a.b[_c_ ", "*"));
        check(SMALL / 4, ("[subs=macros]\n", "https://a<b>", ""));
    }

    /// An attribute reference in a term is expanded before its spans are
    /// found, so each node of the term has all of it as its source.
    #[test]
    fn expanded_term() {
        check(3 * SMALL, ("{empty}", "*b* ", ":: c"));
    }

    #[test]
    fn missing_attributes_that_drop_lines() {
        for mode in ["drop", "drop-line"] {
            let before = format!(":attribute-missing: {mode}\n\nkept\n");
            check(SMALL, (&before, "{nope} x\n", ""));
            check(SMALL, (&before, "*{nope}* x\n", ""));
        }
    }
}

/// Documents of many blocks, where looking for a list at the start of each
/// block must not read on through the blocks below it (issues #1824 and #1825).
mod many_blocks {
    use super::{assert_roughly_linear, timed_parse};
    use crate::blocks::FindBlocks;

    fn check(small: usize, unit: &str) {
        assert_roughly_linear(&format!("blocks of {unit:?}"), small, |n| {
            let (doc, elapsed) = timed_parse(&unit.repeat(n));
            assert_eq!(doc.child_blocks().count(), n);
            elapsed
        });
    }

    /// A first line that holds the delimiter of a description list, but is not
    /// a term.
    #[test]
    fn delimiter_that_ends_no_term() {
        for unit in [
            "Use std::vector<int> here, or call Foo::bar() when it is full.\n\n",
            "foo::bar\n\n",
            "foo;;bar\n\n",
            "foo::bar[baz]\n\n",
        ] {
            check(4_000, unit);
        }
    }

    /// Each `+` is a paragraph of its own.
    #[test]
    fn list_continuations_outside_a_list() {
        check(8_000, "+\n");
    }
}

/// Many callouts on one line of a verbatim block. Whether a callout is honored
/// depends on what follows it, which must not be read again for each one
/// (issue #1836).
mod callouts_on_one_line {
    use super::{assert_roughly_linear, timed_parse};
    use crate::blocks::{FindBlocks, IsBlock};

    const SMALL: usize = 4_000;

    #[test]
    fn callouts_that_end_the_line() {
        for unit in [" <1>", " <!--1-->", " \\<1>"] {
            assert_roughly_linear(&format!("a line that ends in {unit:?}"), SMALL, |n| {
                let source = format!("----\nline{}\n----\n", unit.repeat(n));
                let (doc, elapsed) = timed_parse(&source);

                let block = doc.child_blocks().next().unwrap();
                let rendered = block.rendered_content().unwrap();
                let honored = if unit.contains('\\') { 0 } else { n };
                assert_eq!(rendered.matches("class=\"conum\"").count(), honored);
                assert!(!rendered.contains('\\'));

                elapsed
            });
        }
    }

    /// None of these callouts is honored, because text follows them.
    #[test]
    fn callouts_before_text() {
        for unit in [" <1>", " <!--1-->"] {
            assert_roughly_linear(&format!("{unit:?} before text"), SMALL, |n| {
                let source = format!("----\nline{} x\n----\n", unit.repeat(n));
                let (doc, elapsed) = timed_parse(&source);

                let block = doc.child_blocks().next().unwrap();
                assert!(!block.rendered_content().unwrap().contains("conum"));

                elapsed
            });
        }
    }

    /// With a changed list of substitutions, the block's source is searched for
    /// a callout before the substitutions run.
    #[test]
    fn callouts_before_text_with_changed_subs() {
        for unit in [" <1>", " <!--1-->"] {
            assert_roughly_linear(&format!("{unit:?} and changed subs"), SMALL * 2, |n| {
                let source = format!(
                    "[subs=\"+attributes\"]\n....\nline{} x\n....\n",
                    unit.repeat(n)
                );
                let (doc, elapsed) = timed_parse(&source);

                let block = doc.child_blocks().next().unwrap();
                assert!(!block.rendered_content().unwrap().contains("conum"));

                elapsed
            });
        }
    }
}

/// Many small blocks above a long line. Finding out whether two spans start at
/// the same place must not compare the text that they hold, which runs to the
/// end of the document.
mod blocks_above_a_long_line {
    use super::{assert_roughly_linear, timed_parse};

    #[track_caller]
    fn check(unit: &str) {
        assert_roughly_linear(&format!("blocks of {unit:?}"), 500, |n| {
            let tail = "x".repeat(n * 2_000);
            timed_parse(&format!("{}\n----\n{tail}\n----\n", unit.repeat(n))).1
        });
    }

    #[test]
    fn styled_paragraphs_in_list_items() {
        check("* a\n[NOTE]\nplain\n");
        check("* a\n[NOTE]\nimage::x.png[]\n");
    }

    #[test]
    fn unknown_block_macros() {
        check("foo::x[]\n\n");
    }
}
