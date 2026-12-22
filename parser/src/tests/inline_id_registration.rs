//! Which inline ids reach the document's reference catalog.
//!
//! Asciidoctor registers an inline anchor (`[[id]]`, `anchor:id[]`) while it
//! *parses* the few contents it scans for one: a paragraph
//! (`Parser.catalog_inline_anchors`), and the leading anchor of a list item, a
//! description-list term or a table cell (`Parser.catalog_inline_anchor`).
//! Everything else it only *converts*, which renders an anchor without
//! cataloging it. So an anchor in a section title, a block title or a
//! single-quoted block attribute value renders, a body anchor of the same name
//! is no duplicate, and a cross-reference to it is a possible invalid
//! reference. The id of a `[#id]#…#` span is never cataloged, wherever the
//! span is: `convert_quoted_text` only gives it to the span's node.
//!
//! The document title follows the same rule; its tests sit beside the
//! header's (`document::header`). Every expectation here is Asciidoctor
//! 2.0.26's, from `Asciidoctor.load(src, safe: :safe, catalog_assets: true)`.

use crate::{
    Document, Parser,
    blocks::{Block, FindBlocks, IsBlock},
    warnings::WarningKind,
};

/// The rendered text of each paragraph in `doc`, in document order.
fn paragraphs(doc: &Document) -> Vec<String> {
    doc.descendant_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content().rendered().to_owned()),
            _ => None,
        })
        .collect()
}

/// The kinds of the warnings `doc` reports, in order.
fn warning_kinds(doc: &Document) -> Vec<WarningKind> {
    doc.warnings().map(|warning| warning.kind.clone()).collect()
}

/// Asserts that `before`, which carries an inline id `a`, registers no `a`,
/// by what follows it in a paragraph of its own: `<<a>>` renders `[a]` and is
/// reported as a possible invalid reference, and `[[a]]b` is `a`'s one
/// definition, with no duplicate-id warning.
fn assert_registers_no_id(before: &str) {
    let doc = Parser::default().parse(&format!("{before}\n\n<<a>>"));

    assert_eq!(
        paragraphs(&doc).last().map(String::as_str),
        Some(r##"<a href="#a">[a]</a>"##),
        "source: {before:?}"
    );

    assert!(!doc.catalog().contains_id("a"), "source: {before:?}");

    assert_eq!(
        warning_kinds(&doc),
        [WarningKind::PossibleInvalidReference {
            target: "a".to_owned()
        }],
        "source: {before:?}"
    );

    let doc = Parser::default().parse(&format!("{before}\n\n[[a]]b"));

    assert_eq!(
        paragraphs(&doc).last().map(String::as_str),
        Some(r#"<a id="a"></a>b"#),
        "source: {before:?}"
    );

    assert!(doc.catalog().contains_id("a"), "source: {before:?}");
    assert_eq!(warning_kinds(&doc), [], "source: {before:?}");
}

mod section_title {
    use super::*;

    #[test]
    fn an_anchor_in_a_section_title_is_not_registered() {
        let doc = Parser::default().parse("= D\n\n== [[s]]Sec\n\n[[s]]body");

        let Some(Block::Section(section)) = doc.child_blocks().next() else {
            panic!("expected a section");
        };

        assert_eq!(section.section_title(), r#"<a id="s"></a>Sec"#);
        assert_eq!(paragraphs(&doc), [r#"<a id="s"></a>body"#]);
        assert_eq!(doc.catalog().ids().collect::<Vec<_>>(), ["_sec", "s"]);
        assert_eq!(warning_kinds(&doc), []);

        let doc = Parser::default().parse("= D\n\n== [[s]]Sec\n\n<<s>>");

        assert_eq!(paragraphs(&doc), [r##"<a href="#s">[s]</a>"##]);
        assert_eq!(doc.catalog().ids().collect::<Vec<_>>(), ["_sec"]);

        assert_eq!(
            warning_kinds(&doc),
            [WarningKind::PossibleInvalidReference {
                target: "s".to_owned()
            }]
        );
    }

    #[test]
    fn no_inline_id_in_a_section_title_is_registered() {
        for heading in [
            "== [[a]]Sec",
            "== [[a,Ref]]Sec",
            "== anchor:a[Ref]Sec",
            "== Sec footnote:[n [[a]]x]",
            "== [#a]#S# ec",
            // A leading anchor beside the trailing one that is the section's
            // id.
            "== [[a,Ref]]Sec [[t]]",
            // An id above the heading leaves its trailing anchor in the title,
            // as an ordinary inline anchor.
            "[#x]\n== Sec [[a]]",
            "[discrete]\n== [[a]]H",
        ] {
            assert_registers_no_id(heading);
        }
    }

    #[test]
    fn a_trailing_anchor_is_still_the_headings_id() {
        for heading in ["== Sec [[a]]", "[discrete]\n== Sec [[a]]"] {
            let doc = Parser::default().parse(&format!("{heading}\n\n<<a>>"));

            assert_eq!(paragraphs(&doc), [r##"<a href="#a">Sec</a>"##]);
            assert_eq!(doc.catalog().ids().collect::<Vec<_>>(), ["a"]);
            assert_eq!(warning_kinds(&doc), []);

            let doc = Parser::default().parse(&format!("{heading}\n\n[[a]]b"));

            assert_eq!(
                warning_kinds(&doc),
                [WarningKind::DuplicateId { id: "a".to_owned() }]
            );
        }
    }

    #[test]
    fn a_section_title_catalogs_its_assets_but_not_its_anchor() {
        let doc = Parser::default()
            .with_catalog_assets(true)
            .parse("== [[a]]Sec image:p.png[] link:q.html[Q]\n\nBody.");

        let Some(Block::Section(section)) = doc.child_blocks().next() else {
            panic!("expected a section");
        };

        assert_eq!(
            section.section_title(),
            concat!(
                r#"<a id="a"></a>Sec "#,
                r#"<span class="image"><img src="p.png" alt="p"></span> "#,
                r#"<a href="q.html">Q</a>"#,
            )
        );

        let targets: Vec<_> = doc.catalog().images().iter().map(|i| &i.target).collect();

        assert_eq!(targets, ["p.png"]);
        assert_eq!(doc.catalog().links(), ["q.html"]);
        assert!(!doc.catalog().contains_id("a"));
        assert_eq!(warning_kinds(&doc), []);
    }
}

mod block_title {
    use super::*;

    #[test]
    fn no_inline_id_in_a_block_title_is_registered() {
        for block in [
            ".T [[a]]x\nPara.",
            ".T anchor:a[Ref]\nPara.",
            ".T [#a]#S# x\nPara.",
            ".T [[a]]\n|===\n|x\n|===",
            "[title=\"T [[a]]\"]\nPara.",
            "image::p.png[title=\"T [[a]]\"]",
            // A single-quoted value is substituted as the attribute list is
            // parsed, which is no scan for an anchor either.
            "[title='T [[a]]']\nPara.",
            "image::p.png[title='T [[a]]']",
            "[quote,'Who [[a]]']\n____\nQ.\n____",
        ] {
            assert_registers_no_id(block);
        }
    }

    #[test]
    fn a_block_title_renders_its_anchor_and_catalogs_its_assets() {
        let doc = Parser::default()
            .with_catalog_assets(true)
            .parse(".T [[a]] image:p.png[] link:q.html[Q]\nPara.");

        let block = doc.child_blocks().next().unwrap();

        assert_eq!(
            block.title(),
            Some(concat!(
                r#"T <a id="a"></a> "#,
                r#"<span class="image"><img src="p.png" alt="p"></span> "#,
                r#"<a href="q.html">Q</a>"#,
            ))
        );

        let targets: Vec<_> = doc.catalog().images().iter().map(|i| &i.target).collect();

        assert_eq!(targets, ["p.png"]);
        assert_eq!(doc.catalog().links(), ["q.html"]);
        assert!(!doc.catalog().contains_id("a"));
        assert_eq!(warning_kinds(&doc), []);
    }
}

mod span {
    use super::*;

    #[test]
    fn a_span_id_is_not_registered() {
        // Every quote type, with the id alone and beside roles.
        for quote in [
            "#S#", "##S##", "*S*", "**S**", "_S_", "__S__", "`S`", "``S``", "^S^", "~S~",
        ] {
            for attrlist in ["[#a]", "[.role#a]", "[#a.role]", "[.r1.r2#a]"] {
                assert_registers_no_id(&format!("{attrlist}{quote}"));
            }
        }

        // The places a leading anchor is registered, which a span in the same
        // place is not, and a span nested inside another construct.
        for before in [
            "* a\nb [#a]#S#",
            ". a\nb [.role#a]_S_",
            "* [#a]#S#",
            ". [#a]*S*",
            "term:: [#a]#S#",
            "[#a]#S#:: def",
            "|===\n|[#a]#S#\n|===",
            "a footnote:[[#a]#S#]",
            "*b [#a]_S_*",
        ] {
            assert_registers_no_id(before);
        }

        let doc = Parser::default().parse("= D\n\n[#sid]#T#\n\n<<sid>>");

        assert_eq!(
            paragraphs(&doc),
            [
                r#"<span id="sid">T</span>"#,
                r##"<a href="#sid">[sid]</a>"##
            ]
        );

        assert_eq!(doc.catalog().ids().count(), 0);

        assert_eq!(
            warning_kinds(&doc),
            [WarningKind::PossibleInvalidReference {
                target: "sid".to_owned()
            }]
        );
    }

    #[test]
    fn a_span_id_and_an_anchor_of_the_same_name_in_one_paragraph() {
        // The anchor is the id's one definition, whichever comes first.
        for (source, rendered) in [
            (
                "= D\n\n[#sid]#T# [[sid]]x",
                r#"<span id="sid">T</span> <a id="sid"></a>x"#,
            ),
            (
                "= D\n\n[[sid]]x [#sid]#T#",
                r#"<a id="sid"></a>x <span id="sid">T</span>"#,
            ),
        ] {
            let doc = Parser::default().parse(source);

            assert_eq!(paragraphs(&doc), [rendered], "source: {source:?}");
            assert_eq!(
                doc.catalog().ids().collect::<Vec<_>>(),
                ["sid"],
                "source: {source:?}"
            );
            assert_eq!(warning_kinds(&doc), [], "source: {source:?}");
        }
    }

    #[test]
    fn a_later_anchor_defines_a_span_ids_name_with_its_own_reftext() {
        // The anchor is no duplicate of the span, and its reference text is
        // what the cross-reference renders.
        let doc = Parser::default().parse("[#qs]#x#\n\n[[qs,Later]]y\n\n<<qs>>");

        assert_eq!(
            paragraphs(&doc),
            [
                r#"<span id="qs">x</span>"#,
                r#"<a id="qs"></a>y"#,
                r##"<a href="#qs">Later</a>"##,
            ]
        );

        let refs: Vec<_> = doc
            .catalog()
            .entries()
            .map(|(id, entry)| (id, entry.reftext.as_deref()))
            .collect();

        assert_eq!(refs, [("qs", Some("Later"))]);
        assert_eq!(warning_kinds(&doc), []);
    }

    #[test]
    fn a_span_id_below_a_list_items_first_line_is_not_registered() {
        // The lines below a list item's first are cataloged like a paragraph's,
        // which still leaves a span's id out.
        let doc = Parser::default().parse("* a\nb [#qs]#x#\n\n<<qs>>");

        assert_eq!(
            paragraphs(&doc),
            [
                "a\nb <span id=\"qs\">x</span>",
                r##"<a href="#qs">[qs]</a>"##,
            ]
        );

        assert_eq!(doc.catalog().ids().count(), 0);

        assert_eq!(
            warning_kinds(&doc),
            [WarningKind::PossibleInvalidReference {
                target: "qs".to_owned()
            }]
        );
    }

    #[test]
    fn a_span_id_leaves_the_name_free_for_a_section() {
        // Neither an explicit section id nor an auto-generated one has to
        // avoid a span's id.
        let doc = Parser::default().parse("[#sid]#T#\n\n[#sid]\n== S");

        assert_eq!(doc.catalog().ids().collect::<Vec<_>>(), ["sid"]);
        assert_eq!(warning_kinds(&doc), []);

        let doc = Parser::default().parse(":idprefix:\n\n[#s]#T#\n\n== S\n\n<<s>>");

        assert_eq!(doc.catalog().ids().collect::<Vec<_>>(), ["s"]);
        assert_eq!(
            paragraphs(&doc),
            [r#"<span id="s">T</span>"#, r##"<a href="#s">S</a>"##]
        );
        assert_eq!(warning_kinds(&doc), []);
    }
}
