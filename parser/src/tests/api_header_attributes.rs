//! The author line and the revision line leave alone an attribute that is set
//! through the API, as a value given on Asciidoctor's command line is.
//!
//! Expected values were verified against Ruby Asciidoctor 2.0.26.

use crate::{
    Document, Parser,
    blocks::{Block, FindBlocks, IsBlock, TableCellContent},
    parser::ModificationContext,
};

const ONE_AUTHOR: &str = "= Title\nDoc Writer <doc@example.org>\nv1.0, 2020-01-01: First\n\n";

const TWO_AUTHORS: &str = "= Title\nDoc Writer <doc@example.org>; Al Bo Cy <al@example.org>\n\n";

/// An attribute's name, and the value the API sets it to (`None` unsets it).
type ApiAttribute<'a> = (&'a str, Option<&'a str>);

fn parser_with(attributes: &[ApiAttribute<'_>], context: ModificationContext) -> Parser {
    attributes
        .iter()
        .fold(Parser::default(), |parser, (name, value)| match value {
            Some(value) => parser.with_intrinsic_attribute(name, value, context),
            None => parser.with_intrinsic_attribute_bool(name, false, context),
        })
}

/// Parses `header` followed by a paragraph holding `text`, once for each kind
/// of lock the API can put on the attributes, and returns what the paragraph
/// shows.
fn shown(attributes: &[ApiAttribute<'_>], header: &str, text: &str) -> String {
    let source = format!("{header}{text}");

    let [locked, soft] = [ModificationContext::ApiOnly, ModificationContext::Anywhere]
        .map(|context| last_text(&parser_with(attributes, context).parse(&source)));

    assert_eq!(locked, soft, "{attributes:?}");
    locked
}

fn last_text(doc: &Document) -> String {
    doc.descendant_blocks()
        .filter_map(|block| block.rendered_content().map(str::to_owned))
        .last()
        .unwrap()
}

#[test]
fn api_value_wins_over_the_revision_line() {
    let rev = |attributes: &[ApiAttribute<'_>]| {
        shown(
            attributes,
            ONE_AUTHOR,
            "{revnumber}/{revdate}/{revremark}/{author}",
        )
    };

    assert_eq!(rev(&[]), "1.0/2020-01-01/First/Doc Writer");

    assert_eq!(
        rev(&[("revnumber", Some("2.5"))]),
        "2.5/2020-01-01/First/Doc Writer"
    );

    assert_eq!(
        rev(&[
            ("revdate", Some("2024-06-01")),
            ("revremark", Some("Built"))
        ]),
        "1.0/2024-06-01/Built/Doc Writer"
    );

    // An attribute that is set to nothing is set all the same.
    assert_eq!(
        rev(&[("revnumber", Some(""))]),
        "/2020-01-01/First/Doc Writer"
    );
}

#[test]
fn api_value_wins_over_the_author_line() {
    let author = |attributes: &[ApiAttribute<'_>]| {
        shown(
            attributes,
            ONE_AUTHOR,
            "{author}/{firstname}/{lastname}/{authorinitials}/{authors}/{authorcount}",
        )
    };

    assert_eq!(author(&[]), "Doc Writer/Doc/Writer/DW/Doc Writer/1");

    assert_eq!(
        author(&[("author", Some("Release Bot"))]),
        "Release Bot/Doc/Writer/DW/Doc Writer/1"
    );

    assert_eq!(
        author(&[("authors", Some("A B; C D"))]),
        "Doc Writer/Doc/Writer/DW/A B; C D/1"
    );

    assert_eq!(
        author(&[("firstname", Some("F")), ("authorinitials", Some("ZZ"))]),
        "Doc Writer/F/Writer/ZZ/Doc Writer/1"
    );

    // The line always assigns the count.
    assert_eq!(
        author(&[("authorcount", Some("7"))]),
        "Doc Writer/Doc/Writer/DW/Doc Writer/1"
    );

    assert_eq!(
        shown(&[("email", Some("a bot"))], ONE_AUTHOR, "{email}"),
        "a bot"
    );
}

#[test]
fn document_authors_follow_the_api_value() {
    let doc = parser_with(
        &[
            ("author", Some("Release Bot")),
            ("email", Some("bot@example.org")),
        ],
        ModificationContext::ApiOnly,
    )
    .parse(ONE_AUTHOR);

    let [author] = doc.authors() else {
        panic!("expected one author");
    };

    assert_eq!(author.name(), "Release Bot");
    assert_eq!(author.firstname(), "Doc");
    assert_eq!(author.email(), Some("bot@example.org"));
}

#[test]
fn api_value_wins_over_one_of_several_authors() {
    let authors = |attributes: &[ApiAttribute<'_>]| {
        shown(
            attributes,
            TWO_AUTHORS,
            "{author}/{lastname}/{author_1}/{author_2}/{lastname_2}/{authors}/{authorcount}",
        )
    };

    assert_eq!(
        authors(&[("author", Some("Release Bot"))]),
        "Release Bot/Writer/Doc Writer/Al Bo Cy/Cy/Doc Writer, Al Bo Cy/2"
    );

    // An `author_N` value takes that author's place.
    assert_eq!(
        authors(&[("author_1", Some("Release Bot"))]),
        "Release Bot/Bot/Release Bot/Al Bo Cy/Cy/Release Bot, Al Bo Cy/2"
    );

    assert_eq!(
        authors(&[("author_2", Some("Q R"))]),
        "Doc Writer/Writer/Doc Writer/Q R/R/Doc Writer, Q R/2"
    );
}

#[test]
fn header_lines_supply_an_attribute_that_the_api_unset() {
    // As in Asciidoctor, an attribute that the API unset isn't there, so the
    // line assigns it.
    let unset = &[("revnumber", None), ("author", None)];

    assert_eq!(
        shown(unset, ONE_AUTHOR, "{revnumber}/{author}"),
        "1.0/Doc Writer"
    );

    // The lock stays, so an entry still can't change it.
    let source = format!("{ONE_AUTHOR}:revnumber: 9\n\n{{revnumber}}");
    let doc = parser_with(unset, ModificationContext::ApiOnly).parse(&source);

    assert_eq!(last_text(&doc), "1.0");
}

/// The text of the paragraph in the one cell of the document's table.
fn cell_text(doc: &Document) -> String {
    let table = doc
        .descendant_blocks()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();

    let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected an AsciiDoc cell");
    };

    cell.blocks()[0].rendered_content().unwrap().to_owned()
}

#[test]
fn header_lines_in_a_table_cell_leave_the_api_value_alone() {
    let shown = |attributes: &[ApiAttribute<'_>]| {
        cell_text(&parser_with(attributes, ModificationContext::ApiOnly).parse(
            "|===\na|\n= Cell\nDoc Writer\nv1.0, 2020-01-01\n\n{author}/{revnumber}/{revdate}\n|===",
        ))
    };

    assert_eq!(shown(&[]), "Doc Writer/1.0/2020-01-01");
    assert_eq!(
        shown(&[("revnumber", Some("2"))]),
        "Doc Writer/2/2020-01-01"
    );
    assert_eq!(shown(&[("revnumber", None)]), "Doc Writer/1.0/2020-01-01");
}

#[test]
fn separator_above_a_cell_title_leaves_an_inherited_value_alone() {
    let shown = |entry: &str| {
        cell_text(&Parser::default().parse(&format!(
            "= T\n{entry}\n|===\na|\n[separator=::]\n= A\n\n{{title-separator}}\n|==="
        )))
    };

    assert_eq!(shown(""), "::");
    assert_eq!(shown(":title-separator: ;\n"), ";");
}
