//! The reference text of the document itself follows the `reftext` attribute
//! where the reference is written (issues #1729 and #1730). Every expectation
//! here is what Asciidoctor 2.0.26 gives.

use crate::{
    blocks::{Block, TableCellContent},
    tests::prelude::*,
};

fn paragraphs(source: &str) -> Vec<String> {
    rendered_paragraphs(&Parser::default().parse(source))
}

/// The paragraphs of the first cell of the document's first table, which may
/// stand in the preamble.
fn cell_paragraphs(doc: &crate::Document) -> Vec<String> {
    let Some(Block::Table(table)) = doc
        .child_blocks()
        .flat_map(|block| std::iter::once(block).chain(block.child_blocks()))
        .find(|block| matches!(block, Block::Table(_)))
    else {
        panic!("expected a table");
    };
    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected an AsciiDoc cell");
    };

    cell.blocks()
        .iter()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content().rendered().to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn an_entry_in_the_body_changes_later_references() {
    assert_eq!(
        paragraphs(
            "[#d]\n= Doc Title\n\n<<d>> <<#>>\n\n:reftext: Late\n\n<<d>> <<#>> <<d,own>>\n\n:reftext: Later\n\n<<d>>"
        ),
        [
            r##"<a href="#d">Doc Title</a> <a href="#">Doc Title</a>"##,
            r##"<a href="#d">Late</a> <a href="#">Late</a> <a href="#d">own</a>"##,
            r##"<a href="#d">Later</a>"##,
        ]
    );
}

#[test]
fn unsetting_it_in_the_body_restores_the_title() {
    assert_eq!(
        paragraphs("[#d,reftext=Early]\n= Doc Title\n\n<<d>>\n\n:reftext!:\n\n<<d>>"),
        [
            r##"<a href="#d">Early</a>"##,
            r##"<a href="#d">Doc Title</a>"##,
        ]
    );
}

/// The title is shown as resolved, as in a standalone Asciidoctor document,
/// whose heading converts the title first.
#[test]
fn unsetting_it_in_the_body_restores_a_title_with_a_cross_reference() {
    assert_eq!(
        paragraphs(
            "[#d,reftext=Early]\n= Doc <<s>>\n\n<<d>> <<#>>\n\n[#s]\n== S\n\n:reftext!:\n\n<<d>> <<#>>"
        ),
        [
            r##"<a href="#d">Early</a> <a href="#">Early</a>"##,
            r##"<a href="#d">Doc S</a> <a href="#">Doc S</a>"##,
        ]
    );
}

/// The same, in a footnote, a heading and an AsciiDoc table cell.
#[test]
fn unsetting_it_in_the_body_reaches_every_kind_of_content() {
    let source = "[#d,reftext=Early]\n= Doc <<u>>\n\n:reftext!:\n\nx footnote:[<<d>>]\n\n|===\na|<<d>>\n|===\n\n[#s]\n== S <<d>>\n\n<<s>>\n\n[#u]\n== U";
    let doc = Parser::default().parse(source);
    let shown = r##"<a href="#d">Doc U</a>"##;

    assert_eq!(doc.catalog().footnotes()[0].text, shown);
    assert_eq!(cell_paragraphs(&doc), [shown]);
    assert_eq!(
        rendered_paragraphs(&doc).pop().unwrap(),
        r##"<a href="#s">S Doc U</a>"##
    );

    let heading = doc.child_blocks().find_map(|block| match block {
        Block::Section(section) => Some(section.section_title()),
        _ => None,
    });
    assert_eq!(heading, Some(format!("S {shown}").as_str()));
}

#[test]
fn a_title_shown_by_a_reference_brackets_the_document() {
    // `s`'s title is converted for the link text of the reference, in which
    // the reference to the document is bracketed like any other.
    assert_eq!(
        paragraphs("[#d]\n= Doc Title\n\n:reftext: Late\n\nSee <<s>>.\n\n[#s]\n== About <<d>>"),
        [r##"See <a href="#s">About [d]</a>."##]
    );
}

#[test]
fn a_cells_own_reftext_is_its_documents() {
    for title in [
        "[#inner,reftext=Inner]\n= Inner Doc",
        "[[inner,Inner]]\n= Inner Doc",
        "[#inner]\n= Inner Doc\n",
    ] {
        let doc = Parser::default().parse(&format!(
            "[#outer,reftext=Outer]\n= Outer Doc\n\n|===\na|\n{title}\n\n<<inner>>\n|===\n\n<<outer>>"
        ));

        // A block attribute line gives the cell's document its own `reftext`,
        // whether or not it inherited one; without one, it keeps the inherited
        // value.
        let expected = if title.contains("Inner\n") || title.contains("Inner]") {
            "Inner"
        } else {
            "Outer"
        };

        assert_eq!(
            cell_paragraphs(&doc),
            [format!(r##"<a href="#inner">{expected}</a>"##)],
            "{title:?}"
        );

        // It stays in the cell.
        assert_eq!(
            rendered_paragraphs(&doc),
            [r##"<a href="#outer">Outer</a>"##]
        );
        assert_eq!(
            doc.attribute_value("reftext"),
            InterpretedValue::Value("Outer")
        );
    }
}

#[test]
fn a_cells_entry_does_not_change_the_enclosing_documents_reference() {
    let doc = Parser::default()
        .parse("[#d]\n= Doc Title\n\n|===\na|\n:reftext: Cell\n\n<<d>> <<#>>\n|===\n\n<<d>>");

    assert_eq!(
        cell_paragraphs(&doc),
        [r##"<a href="#d">Doc Title</a> <a href="#">Doc Title</a>"##]
    );
    assert_eq!(
        rendered_paragraphs(&doc),
        [r##"<a href="#d">Doc Title</a>"##]
    );
}
