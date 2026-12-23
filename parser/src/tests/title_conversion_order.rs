//! A title that holds a cross reference is converted once, the first time
//! anything needs it, so what it shows depends on what comes first in the
//! document (issues #1725 and #1740; see `document::title_refs`).
//!
//! Every expectation here is what Asciidoctor 2.0.26 gives, unless a test says
//! otherwise.

use crate::{
    blocks::{Block, TableCellContent},
    tests::prelude::*,
};

/// The document's section headings, block titles and paragraphs, in document
/// order, including those in AsciiDoc table cells and Markdown-style quotes,
/// with the cross references' markup abbreviated: `<a href="#t">T</a>` is
/// `(t:T)`.
fn shown(source: &str) -> Vec<String> {
    fn walk<'a>(blocks: impl Iterator<Item = &'a Block<'a>>, out: &mut Vec<String>) {
        for block in blocks {
            if let Block::Section(section) = block {
                out.push(section.section_title().to_owned());
            }

            out.extend(block.title().map(str::to_owned));

            if let Block::Simple(simple) = block {
                out.push(simple.content().rendered().to_owned());
            }

            if let Block::ListItem(item) = block
                && let crate::blocks::ListItemMarker::DefinedTerm { term, .. } =
                    item.list_item_marker()
            {
                out.push(term.rendered().to_owned());
            }

            if let Block::Table(table) = block {
                for cell in table.cells() {
                    match cell.content() {
                        TableCellContent::Simple(content) => {
                            out.push(content.rendered().to_owned());
                        }
                        TableCellContent::AsciiDoc(cell) => {
                            out.extend(cell.title().map(str::to_owned));
                            walk(cell.blocks().iter(), out);
                        }
                    }
                }
            }

            walk(block.nested_blocks().iter(), out);
        }
    }

    let doc = Parser::default().parse(source);
    let mut out = vec![];
    walk(doc.child_blocks(), &mut out);

    out.iter()
        .map(|text| {
            text.replace("<a href=\"#", "(")
                .replace("\">", ":")
                .replace("</a>", ")")
        })
        .collect()
}

#[test]
fn a_reference_before_the_heading_converts_its_title() {
    // The reference converts `s`'s title for its link text, in which every
    // reference is bracketed, and the heading keeps that conversion.
    assert_eq!(
        shown("See <<s>>.\n\n[#t]\n== T\n\n[#s]\n== First <<t>>"),
        ["See (s:First [t]).", "T", "First (t:[t])"]
    );
}

#[test]
fn a_reference_after_the_heading_reuses_its_title() {
    assert_eq!(
        shown("[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s>>."),
        ["T", "First (t:T)", "See (s:First T)."]
    );
}

#[test]
fn a_reference_with_its_own_text_does_not_convert_the_title() {
    assert_eq!(
        shown("See <<s,it>>.\n\n[#t]\n== T\n\n[#s]\n== First <<t>>"),
        ["See (s:it).", "T", "First (t:T)"]
    );
}

#[test]
fn a_block_title_is_converted_by_a_reference_before_it() {
    assert_eq!(
        shown("See <<b>>.\n\n[#t]\n== T\n\n[#b]\n.Title <<t>>\n----\nx\n----"),
        ["See (b:Title [t]).", "T", "Title (t:[t])"]
    );
}

#[test]
fn every_kind_of_content_converts_the_title() {
    let rest = "[#t]\n== T\n\n[#s]\n== First <<t>>";

    for (content, expected) in [
        ("* See <<s>>.", "See (s:First [t])."),
        ("term <<s>>:: def", "term (s:First [t])"),
        ("NOTE: See <<s>>.", "See (s:First [t])."),
        ("|===\n|See <<s>>.\n|===", "See (s:First [t])."),
        ("|===\na|See <<s>>.\n|===", "See (s:First [t])."),
        (
            "|===\na|\n= See <<s>>\n:showtitle:\n|===",
            "See (s:First [t])",
        ),
        ("> See <<s>>.", "See (s:First [t])."),
    ] {
        let shown = shown(&format!("{content}\n\n{rest}"));

        // Block content that is neither a paragraph nor a term (the
        // admonition's) is not in the list, but the heading always is.
        if !content.starts_with("NOTE") {
            assert!(shown.iter().any(|text| text == expected), "{shown:?}");
        }
        assert_eq!(shown.last().unwrap(), "First (t:[t])", "{content:?}");
    }
}

#[test]
fn a_reference_in_a_footnote_converts_the_title() {
    let source = "Text.footnote:[See <<s>>.]\n\n[#t]\n== T\n\n[#s]\n== First <<t>>";
    assert_eq!(shown(source).last().unwrap(), "First (t:[t])");

    let doc = Parser::default().parse(source);
    assert_eq!(
        doc.catalog().footnotes()[0].text,
        r##"See <a href="#s">First [t]</a>."##
    );
}

#[test]
fn a_table_of_contents_converts_the_headings_it_lists() {
    let body =
        "See <<s>> and <<u>>.\n\n[#t]\n== T\n\n[#s]\n== First <<t>>\n\n[#u]\n=== Nested <<t>>";

    let all = [
        "See (s:First T) and (u:Nested T).",
        "T",
        "First (t:T)",
        "Nested (t:T)",
    ];
    let first_level = [
        "See (s:First T) and (u:Nested [t]).",
        "T",
        "First (t:T)",
        "Nested (t:[t])",
    ];
    let none = [
        "See (s:First [t]) and (u:Nested [t]).",
        "T",
        "First (t:[t])",
        "Nested (t:[t])",
    ];

    for (header, expected) in [
        ("= Doc\n:toc:", all),
        ("= Doc\n:toc: left", all),
        ("= Doc\n:toc: preamble", all),
        ("= Doc\n:toc:\n:toclevels: 1", first_level),
        // The macro stands nowhere, so there is no table of contents.
        ("= Doc\n:toc: macro", none),
        ("= Doc", none),
    ] {
        assert_eq!(
            shown(&format!("{header}\n\n{body}")),
            expected,
            "{header:?}"
        );
    }
}

#[test]
fn a_toc_macro_converts_the_headings_where_it_stands() {
    let headings = "[#t]\n== T\n\n[#s]\n== First <<t>>\n\n[#u]\n=== Nested <<t>>";

    let after = |macro_line: &str| {
        shown(&format!(
            "= Doc\n:toc: macro\n\n{macro_line}\n\nSee <<s>> and <<u>>.\n\n{headings}"
        ))
        .remove(0)
    };

    assert_eq!(after("toc::[]"), "See (s:First T) and (u:Nested T).");
    assert_eq!(
        after("toc::[levels=1]"),
        "See (s:First T) and (u:Nested [t])."
    );

    // `levels` may also be given above the macro, whose own wins.
    assert_eq!(
        after("[levels=1]\ntoc::[]"),
        "See (s:First T) and (u:Nested [t])."
    );
    assert_eq!(
        after("[levels=1]\ntoc::[levels=2]"),
        "See (s:First T) and (u:Nested T)."
    );

    // The reference comes first.
    assert_eq!(
        shown(&format!(
            "= Doc\n:toc: macro\n\nSee <<s>>.\n\ntoc::[]\n\n{headings}"
        ))[0],
        "See (s:First [t])."
    );
}

#[test]
fn a_natural_reference_converts_every_title_for_itself() {
    // Finding which element has the text `Other Thing` reads every title.
    for natural in ["<<Other Thing>>", "<<Unknown Thing>>"] {
        let shown = shown(&format!(
            "{natural}\n\nSee <<s>>.\n\n[#t]\n== T\n\n[#s]\n== First <<t>>\n\n[#o]\n== Other Thing"
        ));

        assert_eq!(shown[1], "See (s:First T).");
        assert_eq!(shown[3], "First (t:T)");
    }
}

#[test]
fn a_heading_with_a_generated_id_is_converted_first() {
    // Asciidoctor converts it to generate the ID, while it parses the
    // document.
    assert_eq!(
        shown("See <<_first_t>>.\n\n[#t]\n== T\n\n== First <<t>>"),
        ["See (_first_t:First T).", "T", "First (t:T)"]
    );
}

#[test]
fn titles_in_an_asciidoc_cell_resolve() {
    // The cell shares the document's catalog.
    assert_eq!(
        shown(
            "[#t]\n== T\n\n|===\na|\n[#b]\n.Title <<t>>\n----\nx\n----\n\nSee <<b>>.\n\n[discrete#d]\n== Heading <<t>>\n|===\n\nSee <<b>> and <<d>>."
        ),
        [
            "T",
            "Title (t:T)",
            "See (b:Title T).",
            "Heading (t:T)",
            "See (b:Title T) and (d:Heading T).",
        ]
    );

    // A title in the cell can convert one after the table.
    assert_eq!(
        shown("|===\na|\n.Title <<s>>\n====\nx\n====\n|===\n\n[#t]\n== T\n\n[#s]\n== First <<t>>"),
        ["Title (s:First [t])", "x", "T", "First (t:[t])"]
    );
}

#[test]
fn titles_in_a_cell_with_its_own_source_resolve() {
    // An include directive that starts a cell is expanded when the cell is
    // parsed, into a source of the cell's own.
    let handler = inline_file_handler::InlineFileHandler::from_pairs([(
        "cell.adoc",
        "[#b]\n.Title <<t>> <<missing>>footnote:[Note <<t>>.]\n----\nx\n----\n",
    )]);

    let doc = Parser::default()
        .with_safe_mode(crate::SafeMode::Safe)
        .with_include_file_handler(handler)
        .parse("[#t]\n== T\n\n|===\na|include::cell.adoc[]\n|===\n\nSee <<b>>.");

    let Some(Block::Section(section)) = doc.child_blocks().next() else {
        panic!("expected a section");
    };
    let mut blocks = section.child_blocks();

    let Some(Block::Table(table)) = blocks.next() else {
        panic!("expected a table");
    };
    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected an AsciiDoc cell");
    };

    assert!(
        cell.blocks()[0]
            .title()
            .unwrap()
            .starts_with(r##"Title <a href="#t">T</a> <a href="#missing">[missing]</a>"##)
    );

    // The cell keeps its own footnotes, and the one in the title is resolved
    // with the title.
    assert_eq!(cell.footnotes()[0].text, r##"Note <a href="#t">T</a>."##);

    // The unresolved reference is reported once, against the cell.
    let unresolved: Vec<_> = doc
        .warnings()
        .filter(|w| {
            matches!(
                w.kind,
                crate::warnings::WarningKind::PossibleInvalidReference { .. }
            )
        })
        .collect();
    assert_eq!(unresolved.len(), 1);
    assert_eq!(
        unresolved[0].location,
        crate::HasSpan::span(&table.body_rows()[0].cells()[0])
    );
}

#[test]
fn titles_in_a_markdown_style_quote_resolve() {
    assert_eq!(
        shown(
            "[#t]\n== T\n\n> [#b]\n> .Title <<t>>\n> ----\n> x\n> ----\n>\n> See <<b>>.\n\nSee <<b>>."
        ),
        ["T", "Title (t:T)", "See (b:Title T).", "See (b:Title T)."]
    );
}

#[test]
fn a_cell_with_a_table_of_contents_converts_its_own_headings() {
    // The cell's table of contents precedes the paragraph.
    let cell = |header: &str| {
        shown(&format!(
            "[#t]\n== T\n\n|===\na|\n{header}\n\nSee <<c>>.\n\n[#c]\n== In cell <<t>>\n|==="
        ))
    };

    assert_eq!(cell(":toc:")[1], "See (c:In cell T).");
    assert_eq!(cell(":x: y")[1], "See (c:In cell [t]).");
}
