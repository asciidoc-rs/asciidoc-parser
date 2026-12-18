//! A level dense with passthroughs must parse in roughly linear time.
//!
//! Every passthrough at a level is one match there, and three of the inline
//! steps did work per match that grew with the level's size:
//!
//! - The passthrough step sliced each match's spans from the whole content, and
//!   [`Span::slice`](crate::Span) finds a slice's column by counting every
//!   character before it on its line — so a one-line paragraph paid for its
//!   whole prefix per match. The rebuild that splices each match's node in did
//!   the same for every gap between two matches.
//! - The macros step asked, for every span at the level, whether it is one of
//!   the extraction pass's own wrappers by scanning the list of every wrapper
//!   in the content.
//! - The quotes step, for each of its rules, worked out what every span's
//!   rendering presents to its children — a render per span — before descending
//!   into spans whose bodies that rule could not change.

use crate::{
    blocks::{FindBlocks, IsBlock},
    tests::linear_time::{assert_roughly_linear, timed_parse},
};

/// Each unit is repeated to make one long paragraph line, then its rendering
/// is checked against the same unit's own rendering repeated.
#[test]
fn a_line_dense_with_passthroughs_parses_in_roughly_linear_time() {
    for (unit, rendered) in [
        // An attribute-list-prefixed bare passthrough: a wrapper span each.
        ("[x]+a+ ", r#"<span class="x">a</span>"#),
        // The bare form with no attribute list: a raw leaf each.
        ("+a+ ", "a"),
        // The attribute-list-prefixed delimited form, which the first
        // passthrough pass recognizes.
        ("[x]++a++ ", r#"<span class="x">a</span>"#),
        // The legacy `x-` form, whose body runs through its own nested build.
        ("[x-]`a` ", "<code>a</code>"),
    ] {
        assert_roughly_linear(&format!("a line of {unit:?}"), 2_000, |n| {
            let (doc, elapsed) = timed_parse(&unit.repeat(n));

            let block = doc.child_blocks().next().unwrap();
            let expected = vec![rendered; n].join(" ");
            assert_eq!(block.rendered_html_content(), Some(expected.as_str()));

            elapsed
        });
    }
}
