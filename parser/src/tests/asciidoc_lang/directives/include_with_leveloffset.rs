use crate::{
    blocks::Block,
    tests::prelude::{inline_file_handler::InlineFileHandler, *},
};

track_file!("ref/asciidoc-lang/docs/modules/directives/pages/include-with-leveloffset.adoc");

/// Collects the effective level and rendered title of every section in the
/// document, depth-first in document order. This is how these tests observe the
/// heading-level shifting that `leveloffset` performs.
fn section_levels(doc: &crate::Document) -> Vec<(usize, String)> {
    fn walk(block: &Block<'_>, out: &mut Vec<(usize, String)>) {
        if let Block::Section(section) = block {
            out.push((section.level(), section.section_title().to_string()));
        }
        for child in block.child_blocks() {
            walk(child, out);
        }
    }

    let mut out = vec![];
    for block in doc.child_blocks() {
        walk(block, &mut out);
    }
    out
}

non_normative!(
    r#"
= Offset Section Levels
//Partitioning Large Documents and using leveloffset
// [#include-partitioning]

When your document gets large, you can split it up into subdocuments for easier editing.

----
= My book

\include::chapter01.adoc[]

\include::chapter02.adoc[]

\include::chapter03.adoc[]
----

TIP: Note the empty lines before and after the include directives.
This practice is recommended whenever including AsciiDoc content to avoid unexpected results (e.g., a section title getting interpreted as a line at the end of a previous paragraph).

== Manipulate heading levels with leveloffset

"#
);

#[test]
fn pushes_headings_down_by_offset() {
    verifies!(
        r#"
The `leveloffset` attribute can help here by pushing all headings in the included document down by the specified number of levels.
This allows you to publish each chapter as a standalone document (complete with a document title), but still be able to include the chapters into a primary document (which has its own document title).

"#
    );

    // `chapter01.adoc` is a standalone document: it has its own level-0
    // document title (`= Chapter Title`) and a level-1 section (`== A
    // Section`). Included with `leveloffset=+1`, both headings are pushed down
    // one level — the document title becomes a level-1 section and its section
    // becomes level 2 — so it slots under the primary document's own title.
    let handler = InlineFileHandler::from_pairs([(
        "chapter01.adoc",
        "= Chapter Title\n\nChapter intro.\n\n== A Section\n\nSection body.",
    )]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("= My Book\n\ninclude::chapter01.adoc[leveloffset=+1]");

    assert_eq!(
        section_levels(&doc),
        vec![
            (1, "Chapter Title".to_string()),
            (2, "A Section".to_string()),
        ]
    );

    // Without the offset the level-0 document title of the included file is not
    // shifted, so it stays at level 0: a body-level `= Chapter Title` modeled
    // as a level-0 section (Asciidoctor's `sect0`) that contains the
    // level-1 `== A Section`.
    let handler = InlineFileHandler::from_pairs([(
        "chapter01.adoc",
        "= Chapter Title\n\nChapter intro.\n\n== A Section\n\nSection body.",
    )]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("= My Book\n\ninclude::chapter01.adoc[]");

    assert_eq!(
        section_levels(&doc),
        vec![
            (0, "Chapter Title".to_string()),
            (1, "A Section".to_string()),
        ]
    );
}

non_normative!(
    r#"
You can easily assemble your book so that the chapter document titles become level 1 headings using:

----
= My Book

\include::chapter01.adoc[leveloffset=+1]

\include::chapter02.adoc[leveloffset=+1]

\include::chapter03.adoc[leveloffset=+1]
----

"#
);

#[test]
fn relative_offset_accumulates_across_nested_includes() {
    verifies!(
        r#"
Because the leveloffset is _relative_ (it begins with + or -), this works even if the included document has its own includes and leveloffsets.

"#
    );

    // `chapter.adoc` is itself assembled from an include with its own relative
    // `leveloffset=+1`. Because the offsets are relative, they compose: the
    // outer `+1` shifts the chapter's headings down one level, and the inner
    // `+1` accumulates on top of that (offset `+2`) for the sub-document's
    // headings.
    let handler = InlineFileHandler::from_pairs([
        (
            "chapter.adoc",
            "= Chapter Title\n\nChapter intro.\n\ninclude::section.adoc[leveloffset=+1]",
        ),
        (
            "section.adoc",
            "= Section Title\n\nSection intro.\n\n== A Subsection\n\nSubsection body.",
        ),
    ]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("= My Book\n\ninclude::chapter.adoc[leveloffset=+1]");

    assert_eq!(
        section_levels(&doc),
        vec![
            // `= Chapter Title` (level 0) + outer offset 1
            (1, "Chapter Title".to_string()),
            // `= Section Title` (level 0) + accumulated offset 2
            (2, "Section Title".to_string()),
            // `== A Subsection` (level 1) + accumulated offset 2
            (3, "A Subsection".to_string()),
        ]
    );
}

non_normative!(
    r#"
If you have lots of chapters to include and want them all to have the same offset, you can save some typing by setting `leveloffset` around the includes:

----
= My book

:leveloffset: +1

\include::chapter01.adoc[]

\include::chapter02.adoc[]

\include::chapter03.adoc[]

:leveloffset: -1
----

"#
);

#[test]
fn trailing_offset_returns_to_zero() {
    verifies!(
        r#"
The final line returns the level offset to 0.

"#
    );

    // A `:leveloffset: +1` attribute entry shifts every following heading down
    // one level; the trailing `:leveloffset: -1` accumulates back to 0, so
    // headings after it are no longer shifted. `= Wrapped Chapter` (level 0)
    // becomes a level-1 section while the offset is in effect, and `== After
    // Reset` (level 1) is left at level 1 once the offset returns to 0.
    let doc = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: +1\n\n",
        "= Wrapped Chapter\n\n",
        "Chapter body.\n\n",
        ":leveloffset: -1\n\n",
        "== After Reset\n\n",
        "Body after reset.",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![
            (1, "Wrapped Chapter".to_string()),
            (1, "After Reset".to_string()),
        ]
    );
}

non_normative!(
    r#"
Alternatively, you could use absolute levels:

----
:leveloffset: 1

//includes

:leveloffset: 0
----

Relative levels are preferred.
Absolute levels become awkward when you have nested includes since they aren't context aware.

////
That's also why it's important to surround the include directive by empty lines if it imports in a discrete structure.

You only want to place include files directly adjacent to one another if the imported content should be directly adjacent.

IMPORTANT: Take note of the empty lines between the include directives.
The empty line between include directives prevents the first and last lines of the included files from being adjoined.
This practice is *strongly* encouraged when combining document parts.
If you don't include these empty lines, you might find that the AsciiDoc processor swallows section titles.
This happens because the leading section title can get interpreted as the last line of the final paragraph in the preceding include.
Only place include directives on consecutive lines if the intent is for the includes to run together (such as in a listing block).
////
"#
);

// The remaining tests exercise behaviors the spec page only describes
// non-normatively (an absolute `leveloffset`, and a header-scoped offset) plus
// how the parser reads a value that is not a plain integer. They are not tied
// to a normative claim, so they use plain `#[test]` rather than `verifies!`.

#[test]
fn absolute_offset_set_in_header_shifts_body_headings() {
    // The spec's "Alternatively, you could use absolute levels" note applies an
    // absolute `:leveloffset:` (here in the document header) rather than a
    // relative one. An absolute offset is stored verbatim and applied to every
    // following heading: `= Chapter One` (level 0) becomes a level-1 section
    // and its `== A Section` (level 1) becomes level 2.
    let doc = Parser::default().parse(concat!(
        "= My Book\n",
        ":leveloffset: 1\n",
        "\n",
        "= Chapter One\n",
        "\n",
        "== A Section",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![(1, "Chapter One".to_string()), (2, "A Section".to_string()),]
    );
}

// Asciidoctor reads `leveloffset` with Ruby's `String#to_i`, which takes the
// leading integer after any leading whitespace and yields 0 when there is none.
// For a relative `+N` / `-N` it reads the delta, everything after the sign, the
// same way. The expected levels in the tests below are the section levels
// Asciidoctor 2.0.26 produces for the same documents (`asciidoctor -e`, where a
// level-N section is an `<hN+1>`).

#[test]
fn absolute_offset_reads_the_leading_integer() {
    // `1abc` reads as 1, so `== B` is shifted to level 2 and nests inside `A`.
    let doc = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: 1abc\n\n",
        "== B",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![(1, "A".to_string()), (2, "B".to_string())]
    );
    assert!(warning_types(&doc).is_empty());
}

#[test]
fn absolute_offset_skips_leading_whitespace() {
    // `{sp}1` resolves to ` 1`, which reads as 1.
    let doc = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: {sp}1\n\n",
        "== B",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![(1, "A".to_string()), (2, "B".to_string())]
    );
}

#[test]
fn absolute_offset_with_leading_whitespace_set_in_header() {
    // The header attribute path reads the value the same way: `{sp}1` is an
    // offset of 1, so `= Chapter` lands at level 1 and `== Sec` at level 2.
    let doc = Parser::default().parse(concat!(
        "= Doc\n",
        ":leveloffset: {sp}1\n\n",
        "= Chapter\n\n",
        "== Sec",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![(1, "Chapter".to_string()), (2, "Sec".to_string())]
    );
}

#[test]
fn absolute_offset_without_a_leading_integer_is_zero() {
    // `abc` reads as 0: it does not keep the offset already in effect, it
    // resets it. `== B` sits at level 2 under the offset of 1, and `== C` is
    // back at level 1 after `abc`.
    let doc = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: 1\n\n",
        "== B\n\n",
        ":leveloffset: abc\n\n",
        "== C",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![
            (1, "A".to_string()),
            (2, "B".to_string()),
            (1, "C".to_string()),
        ]
    );
}

#[test]
fn empty_offset_is_zero() {
    // An empty `:leveloffset:` is an offset of 0, and a relative offset after
    // it accumulates from 0.
    let empty = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset:\n\n",
        "== B",
    ));
    assert_eq!(
        section_levels(&empty),
        vec![(1, "A".to_string()), (1, "B".to_string())]
    );

    let then_relative = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset:\n\n",
        ":leveloffset: +1\n\n",
        "== B",
    ));
    assert_eq!(
        section_levels(&then_relative),
        vec![(1, "A".to_string()), (2, "B".to_string())]
    );
}

#[test]
fn relative_offset_reads_the_leading_integer_of_its_delta() {
    // `+1abc` adds 1 to the offset in effect, and `-1abc` subtracts 1. Read as
    // absolute values they would be 1 and -1, which would leave `== C` at
    // level 2 and pull `== D` up to level 0.
    let doc = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: 1abc\n\n",
        "== B\n\n",
        ":leveloffset: +1abc\n\n",
        "== C\n\n",
        ":leveloffset: -1abc\n\n",
        "== D",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![
            (1, "A".to_string()),
            (2, "B".to_string()),
            (3, "C".to_string()),
            (2, "D".to_string()),
        ]
    );
    assert!(warning_types(&doc).is_empty());
}

#[test]
fn relative_offset_from_zero_reads_the_leading_integer_of_its_delta() {
    // From no offset at all, `+1abc` is 1, so `== B` nests inside `A`.
    let doc = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: +1abc\n\n",
        "== B",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![(1, "A".to_string()), (2, "B".to_string())]
    );
}

#[test]
fn relative_offset_delta_skips_leading_whitespace() {
    // In `+ 1` the delta is ` 1`, which reads as 1.
    let doc = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: + 1\n\n",
        "== B",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![(1, "A".to_string()), (2, "B".to_string())]
    );
}

#[test]
fn relative_offset_delta_may_carry_its_own_sign() {
    // The delta after the sign is itself read with `to_i`, sign included: `--1`
    // subtracts -1 (adding 1), and `+-1abc` adds -1 (subtracting 1).
    let minus_minus = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: --1\n\n",
        "== B",
    ));
    assert_eq!(
        section_levels(&minus_minus),
        vec![(1, "A".to_string()), (2, "B".to_string())]
    );

    let plus_minus = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: 1\n\n",
        "== B\n\n",
        ":leveloffset: +-1abc\n\n",
        "== C",
    ));
    assert_eq!(
        section_levels(&plus_minus),
        vec![
            (1, "A".to_string()),
            (2, "B".to_string()),
            (1, "C".to_string()),
        ]
    );
}

#[test]
fn relative_offset_without_an_integer_adds_zero() {
    // `+x` has no leading integer after its sign, so it adds 0: the offset of 1
    // already in effect is kept, rather than being replaced by 0. `== B`
    // therefore sits at level 2.
    let doc = Parser::default().parse(concat!(
        "= Doc\n\n",
        "== A\n\n",
        ":leveloffset: 1\n\n",
        ":leveloffset: +x\n\n",
        "== B",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![(1, "A".to_string()), (2, "B".to_string())]
    );
}

#[test]
fn relative_offset_before_the_document_title_reads_the_leading_integer() {
    // Above the document title, `-1abc` is a relative offset of -1, so
    // `== Title` is shifted to level 0 and becomes the document title, and
    // `=== Sub` becomes a level-1 section.
    let doc = Parser::default().parse(":leveloffset: -1abc\n== Title\n\nbody\n\n=== Sub");

    assert_eq!(doc.doctitle(), Some("Title"));
    assert_eq!(section_levels(&doc), vec![(1, "Sub".to_string())]);
}

#[test]
fn offset_set_through_the_api_reads_the_leading_integer() {
    // An API-set `leveloffset` is not resolved as an assignment, but is read
    // the same way when it is applied. `1abc` shifts `= Doc` to a level-1
    // section and the `==` headings to level 2; `-1abc` makes `== Document
    // Title` the document title.
    let shifted = Parser::default()
        .with_intrinsic_attribute("leveloffset", "1abc", ModificationContext::ApiOnly)
        .parse("= Doc\n\n== A\n\n== B");
    assert_eq!(
        section_levels(&shifted),
        vec![
            (1, "Doc".to_string()),
            (2, "A".to_string()),
            (2, "B".to_string()),
        ]
    );

    let promoted = Parser::default()
        .with_intrinsic_attribute("leveloffset", "-1abc", ModificationContext::ApiOnly)
        .parse("== Document Title\n\n=== Sub");
    assert_eq!(promoted.doctitle(), Some("Document Title"));
    assert_eq!(section_levels(&promoted), vec![(1, "Sub".to_string())]);
}

#[test]
fn offset_warning_reads_the_leading_integer() {
    // The crate's own warning for an offset that no heading can survive reads
    // the value as headings do: `6abc` is an offset of 6, which is reported
    // when set. (Asciidoctor has no such warning; the level-5 clamp of
    // `= Chapter` is the crate's.)
    let doc = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: 6abc\n\n",
        "= Chapter",
    ));

    assert_eq!(section_levels(&doc), vec![(5, "Chapter".to_string())]);
    assert_eq!(
        warning_types(&doc),
        vec![
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: 6 },
            WarningKind::SectionHeadingLevelOutOfRange {
                level: 6,
                clamped: 5
            },
        ]
    );
}

#[test]
fn absolute_offset_beyond_i32_saturates() {
    // A value past `i32::MAX` is not read as 0: it saturates, so it is still
    // reported as excluding every heading level and the heading is clamped.
    // (Asciidoctor's integers are unbounded, and it emits an
    // `<h100000000001>`; the saturation and the clamp are the crate's, as in
    // the `i32::MAX` tests above.)
    let doc = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: 99999999999\n\n",
        "== Section",
    ));

    assert_eq!(section_levels(&doc), vec![(5, "Section".to_string())]);
    assert_eq!(
        warning_types(&doc),
        vec![
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: i32::MAX },
            WarningKind::SectionHeadingLevelOutOfRange {
                level: i32::MAX,
                clamped: 5
            },
        ]
    );

    let low = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: -99999999999\n\n",
        "== Section",
    ));

    assert_eq!(section_levels(&low), vec![(1, "Section".to_string())]);
    assert_eq!(
        warning_types(&low),
        vec![
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: i32::MIN },
            WarningKind::SectionHeadingLevelOutOfRange {
                level: i32::MIN + 1,
                clamped: 1
            },
        ]
    );
}

#[test]
fn absolute_offset_near_i32_max_does_not_overflow() {
    // A hostile absolute `:leveloffset:` at `i32::MAX` must not overflow when
    // it is folded into a heading's syntactic level (here 5, from
    // `======`). The effective level saturates instead of panicking (debug)
    // or wrapping (release), then clamps into the supported 1-5 range: the
    // heading is still a section, at level 5.
    let src = format!(
        "= My Book\n:leveloffset: {}\n\n====== Deep Heading",
        i32::MAX
    );
    let doc = Parser::default().parse(&src);

    assert_eq!(section_levels(&doc), vec![(5, "Deep Heading".to_string())]);

    // The offset is far outside the usable range, so it is reported once when
    // set, and the heading it clamps is reported once when parsed.
    let warnings: Vec<_> = doc.warnings().map(|w| w.kind.clone()).collect();
    assert_eq!(
        warnings,
        vec![
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: i32::MAX },
            WarningKind::SectionHeadingLevelOutOfRange {
                level: i32::MAX,
                clamped: 5
            },
        ]
    );
}

#[test]
fn relative_offset_accumulation_near_i32_max_does_not_overflow() {
    // Accumulating a relative `+1` on top of an offset already at `i32::MAX`
    // must not overflow while resolving the assignment. The offset saturates at
    // `i32::MAX`, so the following heading is still parsed as a section,
    // clamped to level 5.
    let src = format!(
        "= My Book\n:leveloffset: {}\n\n:leveloffset: +1\n\n====== Deep Heading",
        i32::MAX
    );
    let doc = Parser::default().parse(&src);

    assert_eq!(section_levels(&doc), vec![(5, "Deep Heading".to_string())]);

    // Both `:leveloffset:` entries are outside the usable range, so each is
    // reported when set; the clamped heading is reported once when parsed.
    let warnings: Vec<_> = doc.warnings().map(|w| w.kind.clone()).collect();
    assert_eq!(
        warnings,
        vec![
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: i32::MAX },
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: i32::MAX },
            WarningKind::SectionHeadingLevelOutOfRange {
                level: i32::MAX,
                clamped: 5
            },
        ]
    );
}

// Collects the `WarningKind` of every warning a parse produced, in order.
fn warning_types(doc: &crate::Document) -> Vec<crate::warnings::WarningKind> {
    doc.warnings().map(|w| w.kind.clone()).collect()
}

#[test]
fn positive_offset_clamps_overshooting_child_heading_once() {
    // Offset `+3` is within the usable range, so setting it raises no warning,
    // and `== Parent` (level 1 -> 4) stays in range. `===== Child` overshoots
    // to 7 and is clamped to 5. Because Child sits one clamped level below
    // Parent it nests as a child (no skipped-level warning), and the clamp is
    // reported exactly once — not twice — even though the boundary look-ahead
    // also inspects it.
    let doc = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: +3\n\n",
        "== Parent\n\n",
        "===== Child",
    ));

    assert_eq!(
        section_levels(&doc),
        vec![(4, "Parent".to_string()), (5, "Child".to_string())]
    );

    assert_eq!(
        warning_types(&doc),
        vec![WarningKind::SectionHeadingLevelOutOfRange {
            level: 7,
            clamped: 5
        }]
    );
}

#[test]
fn negative_offset_clamps_real_section_up_to_one() {
    // A real section heading pulled below level 1 by a negative offset is
    // clamped to 1 and reported. Offset `-2` is still usable (a deep heading
    // could land in range), so setting it raises no warning.
    let doc = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: -2\n\n",
        "== Pulled Up\n\n",
        "body",
    ));

    assert_eq!(section_levels(&doc), vec![(1, "Pulled Up".to_string())]);
    assert_eq!(
        warning_types(&doc),
        vec![WarningKind::SectionHeadingLevelOutOfRange {
            level: -1,
            clamped: 1
        }]
    );
}

#[test]
fn document_title_with_nonpositive_offset_models_a_level_0_section() {
    // A bare `= Title` in the body that no positive offset lifts into range is
    // modeled as a level-0 section (Asciidoctor's `sect0`), not the document
    // title (the single-document-title rule forbids a second one) and not
    // clamped up into a level-1 section. A negative offset that would push it
    // below 0 simply floors at level 0, so no out-of-range clamp is reported —
    // only the level-0 warning, raised because the doctype is not `book`.
    let doc = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: -1\n\n",
        "= Orphan Title\n\n",
        "body",
    ));

    assert_eq!(section_levels(&doc), vec![(0, "Orphan Title".to_string())]);
    assert_eq!(
        warning_types(&doc),
        vec![WarningKind::Level0SectionHeadingNotSupported]
    );
}

#[test]
fn offsets_at_the_usable_boundary_do_not_warn() {
    // `+5` is the largest usable offset: a level-0 `= Chapter` still lands at
    // level 5. `-4` is the smallest: a level-5 `====== Deep` still lands at
    // level 1. Neither boundary offset is reported, and neither heading is
    // clamped.
    let high =
        Parser::default().parse(concat!("= My Book\n\n", ":leveloffset: 5\n\n", "= Chapter",));
    assert_eq!(section_levels(&high), vec![(5, "Chapter".to_string())]);
    assert!(warning_types(&high).is_empty());

    let low = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: -4\n\n",
        "====== Deep",
    ));
    assert_eq!(section_levels(&low), vec![(1, "Deep".to_string())]);
    assert!(warning_types(&low).is_empty());
}

#[test]
fn offset_outside_usable_range_warns_when_set() {
    // Just past each usable boundary, no heading can land in range, so the
    // offset is reported the moment it is set — once per assignment, ahead of
    // any per-heading clamp warning.
    let high =
        Parser::default().parse(concat!("= My Book\n\n", ":leveloffset: 6\n\n", "= Chapter",));
    assert_eq!(section_levels(&high), vec![(5, "Chapter".to_string())]);
    assert_eq!(
        warning_types(&high),
        vec![
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: 6 },
            WarningKind::SectionHeadingLevelOutOfRange {
                level: 6,
                clamped: 5
            },
        ]
    );

    let low = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: -5\n\n",
        "====== Deep",
    ));
    assert_eq!(section_levels(&low), vec![(1, "Deep".to_string())]);
    assert_eq!(
        warning_types(&low),
        vec![
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: -5 },
            WarningKind::SectionHeadingLevelOutOfRange {
                level: 0,
                clamped: 1
            },
        ]
    );
}

#[test]
fn impossible_offset_set_in_header_warns() {
    // An unusable `leveloffset` set in the document header is reported via the
    // header attribute path, and the body heading it clamps is reported once.
    let doc = Parser::default().parse(concat!("= My Book\n", ":leveloffset: 9\n\n", "== Section",));

    assert_eq!(section_levels(&doc), vec![(5, "Section".to_string())]);
    assert_eq!(
        warning_types(&doc),
        vec![
            WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: 9 },
            WarningKind::SectionHeadingLevelOutOfRange {
                level: 10,
                clamped: 5
            },
        ]
    );
}

#[test]
fn extreme_negative_relative_offset_is_applied_not_stored_as_absolute() {
    // `-2147483648` has a magnitude larger than `i32::MAX`, so stripping the
    // sign and parsing the magnitude as `i32` would fail and store the value as
    // an absolute offset (`i32::MIN`), clamping every later heading to level 1.
    // Parsed as a signed delta it instead accumulates: on top of the preceding
    // `2147483647` it resolves to `-1`, leaving `====== Deep` (syntactic level
    // 5) at level 4.
    let doc = Parser::default().parse(concat!(
        "= My Book\n\n",
        ":leveloffset: 2147483647\n\n",
        ":leveloffset: -2147483648\n\n",
        "====== Deep",
    ));

    assert_eq!(section_levels(&doc), vec![(4, "Deep".to_string())]);

    // Only the first (absolute, out-of-range) offset warns; the resolved `-1`
    // is usable, so no impossible-offset or clamp warning follows.
    assert_eq!(
        warning_types(&doc),
        vec![WarningKind::LeveloffsetExcludesAllHeadingLevels { offset: i32::MAX }]
    );
}

// Asciidoctor's `Parser.store_attribute` resolves a relative `leveloffset` from
// the entry's value *as written*: it tests the value for a leading `+` or `-`,
// and reads the delta after it with Ruby's `String#to_i`, before
// `Document#set_attribute` applies the header substitutions. Every expected
// level below is the one Asciidoctor 2.0.26 gives the same document.

/// Parses a document that defines `:one: 1` and `:plus: +`, sets an offset of
/// 1, then applies the body attribute entry `:leveloffset: <entry>` ahead of an
/// `== B`, and returns the level `B` lands at.
///
/// An entry that leaves the offset at 1 puts `B` at level 2 (Asciidoctor's
/// `<h3>`); a relative `+1` puts it at level 3.
fn level_of_b_after_entry(entry: &str) -> usize {
    let src =
        format!("= My Book\n:one: 1\n:plus: +\n:leveloffset: 1\n\n:leveloffset: {entry}\n\n== B");
    let doc = Parser::default().parse(&src);

    match section_levels(&doc).as_slice() {
        [(level, title)] if title == "B" => *level,
        other => panic!("expected only section B after {entry:?}, got {other:?}"),
    }
}

#[test]
fn sign_produced_by_a_substitution_is_absolute() {
    // A value that does not begin with a sign as written is absolute, even when
    // its substitutions leave it beginning with one. Each of these is the
    // absolute offset 1 (` +1`, `+1` and `+1`, read as Ruby's `to_i` reads
    // them), so `B` stays at level 2 rather than being pushed one level
    // further down.
    for entry in ["{sp}+1", "{plus}1", "pass:[+1]"] {
        assert_eq!(level_of_b_after_entry(entry), 2, "entry {entry:?}");
    }

    // A substitution that leaves a plain integer is an ordinary absolute value.
    assert_eq!(level_of_b_after_entry("{one}"), 2);
}

#[test]
fn reference_in_relative_offset_is_not_resolved() {
    // The delta is read from the text after the sign as written, so an
    // attribute reference there is never resolved: Ruby's `to_i` reads
    // `{one}` and `{sp}1` as 0. Each of these leaves the offset at 1, and `B`
    // at level 2.
    for entry in ["+{one}", "+{sp}1", "-{one}"] {
        assert_eq!(level_of_b_after_entry(entry), 2, "entry {entry:?}");
    }
}

#[test]
fn relative_offset_joins_continuation_lines_first() {
    // Asciidoctor joins an entry's continuation lines before `store_attribute`
    // sees its value, so the delta is read from the joined value: `+ \` then
    // `1` is `+ 1` (a delta of 1), and `+1 \` then `2` is `+1 2` (also 1).
    // The sign is still tested as written: `{sp} \` then `+1` is `{sp} +1`,
    // an absolute offset of 1.
    for (entry, level) in [("+ \\\n1", 3), ("+1 \\\n2", 3), ("{sp} \\\n+1", 2)] {
        assert_eq!(level_of_b_after_entry(entry), level, "entry {entry:?}");
    }
}

#[test]
fn relative_offset_in_header_is_read_as_written() {
    // The header's attribute entries are resolved the same way as the body's.
    for entry in ["{sp}+1", "+{one}"] {
        let src = format!("= My Book\n:one: 1\n:leveloffset: 1\n:leveloffset: {entry}\n\n== B");
        let doc = Parser::default().parse(&src);

        assert_eq!(
            section_levels(&doc),
            vec![(2, "B".to_string())],
            "entry {entry:?}"
        );
    }
}

#[test]
fn relative_offset_value_is_not_substituted() {
    // Because the value of a relative entry is never substituted, the
    // references in it have no effect at all: `{counter:c}` is not advanced
    // (so `{c}` stays undefined, and is reported when the paragraph
    // references it), and the missing `{nope}` is not reported. Both entries
    // add 0, so `== B` stays at level 1.
    let doc = Parser::default().parse(concat!(
        "= My Book\n",
        ":attribute-missing: warn\n\n",
        ":leveloffset: +{counter:c}\n\n",
        ":leveloffset: +{nope}\n\n",
        "== B\n\n",
        "c is {c}",
    ));

    assert_eq!(section_levels(&doc), vec![(1, "B".to_string())]);
    assert_eq!(rendered_paragraphs(&doc), vec!["c is {c}".to_string()]);
    assert_eq!(
        warning_types(&doc),
        vec![WarningKind::SkippingReferenceToMissingAttribute {
            name: "c".to_string()
        }]
    );
}

#[test]
fn include_offset_resolves_references_in_the_directive_only() {
    // The include directive's attribute list is substituted before its
    // `leveloffset` is written into the `:leveloffset:` entry that wraps the
    // included content, so `leveloffset=+{one}` is the relative `+1`: the
    // included `== Inc` and `=== Sub` are pushed down one level.
    let handler = InlineFileHandler::from_pairs([("a.adoc", "== Inc\n\n=== Sub")]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("= My Book\n:one: 1\n\ninclude::a.adoc[leveloffset=+{one}]\n\n== After");

    assert_eq!(
        section_levels(&doc),
        vec![
            (2, "Inc".to_string()),
            (3, "Sub".to_string()),
            (1, "After".to_string()),
        ]
    );

    // An entry written inside the included file is an ordinary entry, read as
    // written: `+{one}` there adds 0, leaving `== Inner` at the include's
    // offset of 1.
    let handler = InlineFileHandler::from_pairs([("b.adoc", ":leveloffset: +{one}\n\n== Inner")]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("= My Book\n:one: 1\n\ninclude::b.adoc[leveloffset=+1]\n\n== After");

    assert_eq!(
        section_levels(&doc),
        vec![(2, "Inner".to_string()), (1, "After".to_string())]
    );
}

#[test]
fn include_restores_offset_by_rewriting_its_stored_value() {
    // After the included content, the include writes the offset in effect
    // before it back as the entry `:leveloffset: <stored value>`, and that
    // entry, too, is read as written. `{sp}+1` stores ` +1`, so the restoring
    // entry reads `+1` — a relative value, which adds 1 to the include's own
    // offset of 2 rather than restoring 1 — and `== After` lands at level 4.
    // Asciidoctor 2.0.26 does the same.
    let handler = InlineFileHandler::from_pairs([("a.adoc", "== Inc\n\n=== Sub")]);

    let doc = Parser::default()
        .with_safe_mode(SafeMode::Server)
        .with_include_file_handler(handler)
        .parse("= My Book\n\n:leveloffset: {sp}+1\n\ninclude::a.adoc[leveloffset=+1]\n\n== After");

    assert_eq!(
        section_levels(&doc),
        vec![
            (3, "Inc".to_string()),
            (4, "Sub".to_string()),
            (4, "After".to_string()),
        ]
    );
}
