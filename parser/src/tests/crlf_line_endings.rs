//! A CRLF line ending means what an LF one does (issue #1694). Asciidoctor's
//! reader drops the line ending of every line it reads.

use crate::{
    blocks::{Block, TableCellContent},
    tests::prelude::*,
};

/// Asserts that `source` renders the same with either line ending, and that
/// its output contains `expected`.
#[track_caller]
fn assert_same_with_crlf(source: &str, expected: &str) {
    let lf = Parser::default().parse(source);
    let crlf_source = source.replace('\n', "\r\n");
    let crlf = Parser::default().parse(&crlf_source);

    assert_rendered_contains(&crlf, expected);
    assert_eq!(rendered_paragraphs(&crlf), rendered_paragraphs(&lf));
}

#[test]
fn a_description_list_term_on_a_line_of_its_own() {
    assert_same_with_crlf("term::\ndef", "def");
    assert_same_with_crlf("term::  \ndef", "def");
    assert_same_with_crlf("term::", "term");
    assert_same_with_crlf("term1:: def1\n  label1:::\n   detail1", "detail1");
}

#[test]
fn a_blank_line_in_a_markdown_style_quote() {
    let doc = Parser::default().parse("> One.\r\n>\r\n> Two.\r\n");
    let Some(Block::Quote(quote)) = doc.child_blocks().next() else {
        panic!("expected a quote");
    };
    assert_eq!(quote.child_blocks().count(), 2);

    assert_same_with_crlf("> One.\n>\n> Two.", "Two.");
}

#[test]
fn a_blank_line_in_a_table_cell() {
    let doc = Parser::default().parse("|===\r\n|first\r\n\r\nsecond\r\n|===\r\n");
    let Some(Block::Table(table)) = doc.child_blocks().next() else {
        panic!("expected a table");
    };
    let TableCellContent::Simple(content) = table.body_rows()[0].cells()[0].content() else {
        panic!("expected simple content");
    };
    assert_eq!(content.rendered(), "first\n\nsecond");
}

#[test]
fn a_callout_and_a_counter_at_the_end_of_a_line() {
    assert_same_with_crlf("----\na # <1>\nb\n----\n<1> One.", "One.");
    assert_same_with_crlf(
        "[subs=attributes]\n++++\n{counter:n:1}\n{counter:n}\n{n}\n++++",
        "2",
    );
}
