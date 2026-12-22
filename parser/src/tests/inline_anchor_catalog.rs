//! Where an inline anchor (`[[id,reftext]]`, `anchor:id[…]`) is cataloged as a
//! cross-reference target.
//!
//! Asciidoctor catalogs one only from a paragraph's text and from the very
//! start of a list item, a description-list term or a table cell; anywhere
//! else (a title, a verse, the middle of a list item or a cell, …) the anchor
//! is rendered but not cataloged, so `<<x>>` to it has no reference text and
//! renders as `[x]`. See `AnchorCatalog` in
//! `content::inline_builder::macros::anchors`.
//!
//! Every expected value below is Asciidoctor 2.0.26's own output
//! (`asciidoctor -e`), for the case's source followed by a blank line and
//! `see <<x>>`.

use crate::{
    Parser,
    blocks::{Block, BlockSelector, FindBlocks, IsBlock, TableCellContent},
    document::RefType,
    warnings::WarningKind,
};

/// The rendered text of `doc`'s last block in document order, which every case
/// below ends with a `see <<x>>` paragraph to be.
fn last_paragraph(source: &str) -> String {
    let doc = Parser::default().parse(source);

    match doc.descendant_blocks().last() {
        Some(Block::Simple(simple)) => simple.content().rendered().to_string(),
        other => panic!("expected a closing paragraph for {source:?}, got {other:?}"),
    }
}

/// `(name, source, the text Asciidoctor gives <<x>>)`.
const CASES: &[(&str, &str, &str)] = &[
    ("para", "para [[x,LBL]] text", "LBL"),
    ("sect-title-with-id", "[#b1]\n== Sect [[x,LBL]]", "[x]"),
    ("sect-title-noid-mid", "== Sect [[x,LBL]] more", "[x]"),
    (
        "discrete-with-id",
        "[discrete#b1]\n== Sect [[x,LBL]]",
        "[x]",
    ),
    ("title-paragraph", ".Title [[x,LBL]]\npara", "[x]"),
    ("title-example", ".Title [[x,LBL]]\n====\nin\n====", "[x]"),
    ("title-listing", ".Title [[x,LBL]]\n----\ncode\n----", "[x]"),
    ("title-image", ".Title [[x,LBL]]\nimage::a.png[]", "[x]"),
    ("title-table", ".Title [[x,LBL]]\n|===\n|c\n|===", "[x]"),
    ("title-list", ".Title [[x,LBL]]\n* item", "[x]"),
    ("ulist-mid", "* item [[x,LBL]] x", "[x]"),
    ("ulist-start", "* [[x,LBL]]item", "LBL"),
    ("olist-mid", ". item [[x,LBL]] x", "[x]"),
    ("olist-start", ". [[x,LBL]]item", "LBL"),
    ("colist", "----\ncode <1>\n----\n<1> co [[x,LBL]] x", "[x]"),
    ("dlist-term-mid", "term [[x,LBL]] x:: desc", "[x]"),
    ("dlist-term-start", "[[x,LBL]]term:: desc", "LBL"),
    ("dlist-desc-mid", "term:: desc [[x,LBL]] x", "[x]"),
    ("dlist-desc-start", "term:: [[x,LBL]]desc", "[x]"),
    ("dlist-desc-nextline", "term::\n[[x,LBL]]desc", "LBL"),
    (
        "list-continuation-para",
        "* item\n+\ncont [[x,LBL]] x",
        "LBL",
    ),
    ("admonition-para", "NOTE: adm [[x,LBL]] x", "LBL"),
    (
        "admonition-block",
        "[NOTE]\n====\nadm [[x,LBL]] x\n====",
        "LBL",
    ),
    ("md-quote", "> q [[x,LBL]] x", "LBL"),
    ("example", "====\nex [[x,LBL]] x\n====", "LBL"),
    ("sidebar", "****\nside [[x,LBL]] x\n****", "LBL"),
    ("quote-block", "____\nq [[x,LBL]] x\n____", "LBL"),
    (
        "quote-attribution",
        "[quote,Who [[x,LBL]]]\n____\nq\n____",
        "[x]",
    ),
    ("verse-block", "[verse]\n____\nv [[x,LBL]] x\n____", "[x]"),
    ("verse-para", "[verse]\nv [[x,LBL]] x", "[x]"),
    ("open-block", "--\nopen [[x,LBL]] x\n--", "LBL"),
    ("literal-para", " lit [[x,LBL]] x", "[x]"),
    ("listing", "----\nlst [[x,LBL]] x\n----", "[x]"),
    (
        "listing-macros",
        "[subs=+macros]\n----\nlst [[x,LBL]] x\n----",
        "[x]",
    ),
    ("pass-block", "++++\np [[x,LBL]] x\n++++", "[x]"),
    ("cell-mid", "|===\n|cell [[x,LBL]] x\n|===", "[x]"),
    ("cell-start", "|===\n|[[x,LBL]]cell\n|===", "LBL"),
    (
        "cell-start-2nd-para",
        "|===\n|c\n\n[[x,LBL]]cell\n|===",
        "[x]",
    ),
    ("acell-mid", "|===\na|cell [[x,LBL]] x\n|===", "LBL"),
    ("acell-start", "|===\na|[[x,LBL]]cell\n|===", "LBL"),
    (
        "header-cell",
        "[%header]\n|===\n|h [[x,LBL]] x\n|===",
        "[x]",
    ),
    (
        "footnote-in-para",
        "para footnote:[fn [[x,LBL]] x] y",
        "LBL",
    ),
    ("doc-title", "= Doc [[x,LBL]] x\n\npara", "[x]"),
    ("doc-title-noheader", "= Doc [[x,LBL]] x", "[x]"),
    ("anchor-macro-ulist", "* item anchor:x[LBL] x", "[x]"),
    ("styled-span-ulist", "* item [#x]#LBL# x", "[x]"),
    ("pdlist-mid", "[horizontal]\nterm:: d [[x,LBL]] x", "[x]"),
    ("qanda", "[qanda]\nQ?:: A [[x,LBL]] x", "[x]"),
    (
        "dlist-term-mid-start-other",
        "term [[y]][[x,LBL]] x:: d",
        "[x]",
    ),
    ("style-quote-para", "[quote]\nq [[x,LBL]] x", "[x]"),
    ("style-example-para", "[example]\ne [[x,LBL]] x", "[x]"),
    ("style-sidebar-para", "[sidebar]\ns [[x,LBL]] x", "[x]"),
    ("style-NOTE-para", "[NOTE]\nn [[x,LBL]] x", "[x]"),
    ("style-normal-indented", "[normal]\n  n [[x,LBL]] x", "LBL"),
    ("style-abstract-para", "[abstract]\na [[x,LBL]] x", "[x]"),
    ("air-quote", "\"q [[x,LBL]] x\"\n-- Who", "LBL"),
    ("style-pass-para", "[pass]\np [[x,LBL]] x", "[x]"),
    ("style-stem-para", "[stem]\np [[x,LBL]] x", "LBL"),
    (
        "style-literal-macros",
        "[literal,subs=+macros]\np [[x,LBL]] x",
        "[x]",
    ),
    (
        "dlist-desc-indented-nextline",
        "term::\n  [[x,LBL]]desc",
        "[x]",
    ),
    ("dlist-desc-wrapped", "term:: desc\nmore [[x,LBL]] x", "LBL"),
    ("ulist-wrapped", "* item\nmore [[x,LBL]] x", "LBL"),
    ("ulist-wrapped-start", "* item\n[[x,LBL]]more", "LBL"),
    ("checklist-start", "* [x] [[x,LBL]]item", "[x]"),
    (
        "bibliography-mid",
        "[bibliography]\n* [[[b1]]] item [[x,LBL]] x",
        "[x]",
    ),
    ("dlist-nextline-mid", "term::\ndesc [[x,LBL]] x", "LBL"),
    ("dlist-nested-ulist-start", "term::\n* [[x,LBL]]x", "LBL"),
    ("olist-start-reftextless", ". [[x]]item", "[x]"),
    (
        "colist-start",
        "----\ncode <1>\n----\n<1> [[x,LBL]]co",
        "LBL",
    ),
    ("ulist-start-macro", "* anchor:x[LBL]item", "[x]"),
    ("cell-start-space", "|===\n| [[x,LBL]]cell\n|===", "LBL"),
    (
        "cell-start-header",
        "[%header]\n|===\n|[[x,LBL]]h\n|===",
        "LBL",
    ),
    ("cell-literal-start", "|===\nl|[[x,LBL]]cell\n|===", "[x]"),
    ("cell-mono-start", "|===\nm|[[x,LBL]]cell\n|===", "LBL"),
    ("cell-emph-mid", "|===\ne|cell [[x,LBL]] x\n|===", "[x]"),
    ("cell-verse", "|===\nv|cell [[x,LBL]] x\n|===", "[x]"),
    (
        "footnote-in-title",
        ".T footnote:[f [[x,LBL]]]\npara",
        "[x]",
    ),
    (
        "table-title-cell-acell-title",
        "|===\na|.T [[x,LBL]]\npara\n|===",
        "[x]",
    ),
    (
        "nested-dlist-in-acell",
        "|===\na|* i [[x,LBL]] x\n|===",
        "[x]",
    ),
    ("sect-title-start", "[#s]\n== [[x,LBL]]Sect", "[x]"),
    ("discrete-noid", "[discrete]\n== D [[x,LBL]] x", "[x]"),
    ("two-anchors-para", "para [[y,Y]][[x,LBL]] x", "[x]"),
    (
        "admonition-block-title",
        ".T [[x,LBL]]\n[NOTE]\n====\nn\n====",
        "[x]",
    ),
    ("image-alt", "image::a.png[alt [[x,LBL]]]", "[x]"),
    (
        "ulist-wrapped-indented",
        "* item\n  more [[x,LBL]] x",
        "[x]",
    ),
    (
        "dlist-wrapped-indented",
        "term:: d\n  more [[x,LBL]] x",
        "[x]",
    ),
    (
        "ulist-wrapped-3rd-line-indented",
        "* item\nmore\n  m [[x,LBL]] x",
        "LBL",
    ),
    ("olist-wrapped", ". item\nmore [[x,LBL]] x", "LBL"),
    (
        "colist-wrapped",
        "----\nc <1>\n----\n<1> co\nmore [[x,LBL]] x",
        "LBL",
    ),
    ("checklist-wrapped", "* [x] item\nmore [[x,LBL]] x", "LBL"),
    (
        "biblio-wrapped",
        "[bibliography]\n* [[[b]]] item\nmore [[x,LBL]] x",
        "LBL",
    ),
    (
        "dlist-empty-then-indented-wrapped",
        "term::\ndesc\n  more [[x,LBL]] x",
        "LBL",
    ),
    (
        "ulist-wrapped-after-comment",
        "* item\n// c\nmore [[x,LBL]] x",
        "LBL",
    ),
    (
        "adjacent-in-list-wrapped",
        "* item\n[[y]][[x,LBL]] x",
        "[x]",
    ),
    ("attr-anchor-para", ":a: [[x,LBL]]\n\npara {a} y", "[x]"),
    ("anchor-start-of-para-line2", "para\n[[x,LBL]] x", "LBL"),
    ("escaped-then-real", "para \\[[x,E]] and [[x,LBL]]", "LBL"),
    ("md-quote-credit", "> q [[x,LBL]] x\n-- Who", "LBL"),
    (
        "cell-start-second-line",
        "|===\n|c\n[[x,LBL]]x\n|===",
        "[x]",
    ),
    ("cell-start-styled", "|===\n|*[[x,LBL]]*x\n|===", "[x]"),
];

#[test]
fn a_cross_reference_gets_the_reference_text_asciidoctor_gives_it() {
    let mut mismatches = vec![];

    for (name, source, expected) in CASES {
        let rendered = last_paragraph(&format!("{source}\n\nsee <<x>>\n"));
        let expected = format!("see <a href=\"#x\">{expected}</a>");

        if rendered != expected {
            mismatches.push(format!("{name}: {rendered:?}, expected {expected:?}"));
        }
    }

    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

/// What a parse catalogs and warns about when one id is written in more than
/// one place.
fn reftext_and_warnings(source: &str) -> (Option<String>, Vec<WarningKind>) {
    let doc = Parser::default().parse(source);

    (
        doc.catalog()
            .entry("x")
            .and_then(|entry| entry.reftext.clone()),
        doc.warnings().map(|warning| warning.kind.clone()).collect(),
    )
}

fn duplicate_id() -> WarningKind {
    WarningKind::DuplicateId {
        id: "x".to_string(),
    }
}

#[test]
fn an_uncataloged_anchor_neither_takes_the_id_nor_is_reported_as_a_duplicate() {
    // Asciidoctor 2.0.26 resolves `<<x>>` to `P` in all three, with no
    // warning: the anchor in the list item's text or the block title is never
    // cataloged, so the paragraph's is the only one, before or after it.
    for source in [
        "para [[x,P]]\n\n* item [[x,L]] y\n\nsee <<x>>\n",
        "* item [[x,L]] y\n\npara [[x,P]]\n\nsee <<x>>\n",
        ".T [[x,L]]\npara [[x,P]]\n\nsee <<x>>\n",
    ] {
        assert_eq!(
            reftext_and_warnings(source),
            (Some("P".to_string()), vec![]),
            "{source:?}"
        );
    }
}

#[test]
fn two_cataloged_anchors_are_still_a_duplicate() {
    // Asciidoctor 2.0.26: `id assigned to anchor already in use: x`, and the
    // first one wins.
    assert_eq!(
        reftext_and_warnings("para [[x,P]]\n\npara [[x,Q]]\n\nsee <<x>>\n"),
        (Some("P".to_string()), vec![duplicate_id()])
    );

    assert_eq!(
        reftext_and_warnings("* [[x,L]]a\n* [[x,M]]b\n\nsee <<x>>\n"),
        (Some("L".to_string()), vec![duplicate_id()])
    );

    assert_eq!(
        reftext_and_warnings("para [[x,P]]\n\n[[x,T]]term:: d\n\nsee <<x>>\n"),
        (Some("P".to_string()), vec![duplicate_id()])
    );
}

#[test]
fn a_reference_to_an_uncataloged_anchor_is_a_possible_invalid_reference() {
    // Asciidoctor 2.0.26 logs `possible invalid reference: x` (at INFO, so
    // with `-v`) for each of these, and renders `[x]`.
    for source in [
        "* a [[x,L]]\n* b [[x,M]]\n\nsee <<x>>\n",
        "anchor:x[T]term:: d\n\nsee <<x>>\n",
        "para [#x]#S#\n\nsee <<x>>\n",
    ] {
        assert_eq!(
            reftext_and_warnings(source),
            (
                None,
                vec![WarningKind::PossibleInvalidReference {
                    target: "x".to_string()
                }]
            ),
            "{source:?}"
        );
    }
}

#[test]
fn a_phrase_id_leaves_the_id_free_for_a_later_anchor() {
    // Asciidoctor 2.0.26 catalogs no phrase id, so the paragraph's anchor
    // after it takes `x` with no warning and `<<x>>` renders `L`.
    let source = "para [#x]#S#\n\npara [[x,L]]\n\nsee <<x>>\n";

    assert_eq!(
        reftext_and_warnings(source),
        (Some("L".to_string()), vec![])
    );
    assert_eq!(
        Parser::default()
            .parse(source)
            .catalog()
            .entry("x")
            .map(|entry| entry.ref_type),
        Some(RefType::Anchor)
    );
}

/// Whether `source` renders an anchor with the id `x`, in a block or in a table
/// cell's text, which no block holds.
fn renders_an_anchor_for_x(source: &str) -> bool {
    let doc = Parser::default().parse(source);
    let is_anchor_for_x = |rendered: &str| rendered.contains("<a id=\"x\"></a>");

    doc.find_blocks(&BlockSelector::new().traverse_documents(true))
        .any(|block| {
            let cells = match block {
                Block::Table(table) => table
                    .header_row()
                    .into_iter()
                    .chain(table.body_rows())
                    .chain(table.footer_row())
                    .flat_map(|row| row.cells())
                    .collect(),
                _ => vec![],
            };

            block.rendered_content().is_some_and(is_anchor_for_x)
                || cells.iter().any(|cell| match cell.content() {
                    TableCellContent::Simple(content) => is_anchor_for_x(content.rendered()),
                    TableCellContent::AsciiDoc(_) => false,
                })
        })
}

#[test]
fn an_anchor_spelled_in_a_passthrough_is_not_cataloged() {
    // Asciidoctor 2.0.26 catalogs `x` for each of these and reports nothing,
    // so its `<<x>>` renders `LBL`: `catalog_inline_anchors` scans the
    // paragraph's raw lines before the passthroughs are extracted. But the
    // passthrough renders `[[x,LBL]]` as text, so no element has the id, and
    // the reference links to a fragment that does not exist. This crate
    // catalogs only anchors that render, so it reports `<<x>>` and renders
    // `[x]`. The readiness audit's `known-differences.md` records this as an
    // Asciidoctor quirk.
    let unresolved = (
        None,
        vec![WarningKind::PossibleInvalidReference {
            target: "x".to_string(),
        }],
    );

    for source in [
        "a +[[x,LBL]]+ b",
        "a ++[[x,LBL]]++ b",
        "a +++[[x,LBL]]+++ b",
        "a `+[[x,LBL]]+` b",
        "a $$[[x,LBL]]$$ b",
        "a pass:[ [[x,LBL]]] b",
        "a +anchor:x[LBL]+ b",
        // Any paragraph that Asciidoctor scans.
        "NOTE: a +[[x,LBL]]+ b",
        "* a\n+\nb +[[x,LBL]]+ c",
    ] {
        let source = format!("{source}\n\nsee <<x>>\n");

        assert_eq!(reftext_and_warnings(&source), unresolved, "{source:?}");
        assert!(!renders_an_anchor_for_x(&source), "{source:?}");
    }

    // Asciidoctor's scan misses these, so it reports `<<x>>` too. It takes a
    // shorthand right after a `[` for the inner `[[x]]` of a `[[[x]]]`, and it
    // never reads the text of a list item, a description or a table cell,
    // where Asciidoctor looks for no more than a leading anchor.
    for source in [
        "a pass:[[[x,LBL]]] b",
        "* a +[[x,LBL]]+ b",
        "term:: a +[[x,LBL]]+ b",
        "|===\n|a +[[x,LBL]]+ b\n|===",
    ] {
        let source = format!("{source}\n\nsee <<x>>\n");

        assert_eq!(reftext_and_warnings(&source), unresolved, "{source:?}");
        assert!(!renders_an_anchor_for_x(&source), "{source:?}");
    }

    // The table case's check reads the cell's text: a real anchor there is
    // found.
    assert!(renders_an_anchor_for_x("|===\n|a [[x,LBL]]b\n|==="));
}

#[test]
fn an_anchor_spelled_in_a_passthrough_is_no_duplicate() {
    // Asciidoctor 2.0.26 catalogs the passthrough's `x` first. It then logs
    // `id assigned to anchor already in use: x` for the real anchor, in the
    // same paragraph or a later one, and its `<<x>>` renders the passthrough's
    // reference text, `P`. This crate catalogs only the real anchor, with its
    // own reference text, and reports no duplicate.
    for source in [
        "a +[[x,P]]+ b [[x,LBL]]c\n\nsee <<x>>\n",
        "a +[[x,P]]+ b\n\nc [[x,LBL]]d\n\nsee <<x>>\n",
    ] {
        assert_eq!(
            reftext_and_warnings(source),
            (Some("LBL".to_string()), vec![]),
            "{source:?}"
        );
        assert!(renders_an_anchor_for_x(source), "{source:?}");
    }
}

#[test]
fn a_passthrough_spelling_an_id_lets_an_anchor_from_an_attribute_take_it() {
    // An anchor that an attribute reference puts into the text is never
    // cataloged (`attr-anchor-para` above). But here the scan finds `x` in the
    // passthrough, and an anchor is matched to the ids the scan finds by id
    // alone, so this crate catalogs the anchor `{a}` renders, `LBL`, with no
    // warning. Asciidoctor 2.0.26 reports nothing either, and its `<<x>>`
    // lands on that same anchor. But the entry it catalogs is the
    // passthrough's text, so its `<<x>>` renders `P`. Matching each anchor to
    // the one spelled where it is located would catalog nothing here and
    // report `<<x>>`, as for `{a}` alone.
    let source = ":a: [[x,LBL]]v\n\na +[[x,P]]+ b {a}\n\nsee <<x>>\n";

    assert_eq!(
        reftext_and_warnings(source),
        (Some("LBL".to_string()), vec![])
    );
    assert!(renders_an_anchor_for_x(source));
}

#[test]
fn a_paragraph_of_many_anchors_catalogs_them_in_linear_time() {
    use crate::tests::linear_time::{assert_roughly_linear, timed_parse};

    // Each anchor's id is looked up among those the paragraph's source
    // catalogs. A lookup that searched the remaining ids one by one would make
    // this quadratic in the number of anchors.
    let paragraph = |n: usize| -> String {
        (0..n)
            .map(|i| format!("[[a{i}]]"))
            .collect::<Vec<_>>()
            .join(" ")
    };

    assert_roughly_linear("a paragraph of distinct anchors", 2_000, |n| {
        let (doc, time) = timed_parse(&paragraph(n));
        assert_eq!(doc.catalog().ids().count(), n);
        time
    });
}
