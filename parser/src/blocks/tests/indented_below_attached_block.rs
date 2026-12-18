//! An indented line directly below a block that a `+` continuation attaches to
//! a list item (with no blank line or `+` between them) begins a block in that
//! same list item. That block ends at any line that starts a list item, however
//! far it is indented. It is a literal paragraph, except in a description list,
//! where it is a normal paragraph.
//!
//! The expected results match the output of Asciidoctor 2.0.26.

use crate::{
    blocks::{Block, ListType},
    tests::prelude::*,
};

/// Describes each block as its context plus its rendered content, if any, with
/// nested blocks in parentheses. An indented literal paragraph is described as
/// `literal`, and each list by its type, as Asciidoctor names them.
fn outline<'a>(blocks: impl Iterator<Item = &'a Block<'a>>) -> String {
    blocks
        .map(|block| {
            let context = match block {
                Block::Simple(simple) if simple.style() == SimpleBlockStyle::Literal => {
                    "literal".into()
                }
                Block::List(list) => match list.type_() {
                    ListType::Unordered => "ulist".into(),
                    ListType::Ordered => "olist".into(),
                    ListType::Description => "dlist".into(),
                    other => panic!("unexpected list type {other:?}"),
                },
                _ => block.raw_context(),
            };

            format!(
                "{context}({content}{children})",
                content = block.rendered_html_content().unwrap_or_default(),
                children = outline(block.child_blocks())
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[track_caller]
fn check(input: &str, expected: &str) {
    let doc = Parser::default().parse(input);
    assert_eq!(outline(doc.child_blocks()), expected, "input: {input:?}");
}

#[test]
fn is_literal_in_same_item() {
    check(
        "* item\n+\n----\nx\n----\n indented",
        "ulist(list_item(paragraph(item) listing(x) literal(indented)))",
    );
}

#[test]
fn ends_at_sibling_item() {
    check(
        "* item\n+\n----\nx\n----\n indented\n* next",
        "ulist(list_item(paragraph(item) listing(x) literal(indented)) list_item(paragraph(next)))",
    );

    check(
        ". item\n+\n----\nx\n----\n indented\n. next",
        "olist(list_item(paragraph(item) listing(x) literal(indented)) list_item(paragraph(next)))",
    );
}

#[test]
fn ends_at_indented_sibling_item() {
    check(
        "* item\n+\n----\nx\n----\n indented\n  * next",
        "ulist(list_item(paragraph(item) listing(x) literal(indented)) list_item(paragraph(next)))",
    );
}

#[test]
fn ends_at_nested_list() {
    check(
        "* item\n+\n----\nx\n----\n indented\n. next",
        "ulist(list_item(paragraph(item) listing(x) literal(indented) olist(list_item(paragraph(next)))))",
    );

    check(
        "* item\n+\n----\nx\n----\n indented\nterm:: d",
        "ulist(list_item(paragraph(item) listing(x) literal(indented) dlist(list_item(paragraph(d)))))",
    );
}

#[test]
fn ends_at_item_of_enclosing_list() {
    check(
        "* a\n** item\n+\n----\nx\n----\n indented\n* next",
        "ulist(list_item(paragraph(a) ulist(list_item(paragraph(item) listing(x) literal(indented)))) list_item(paragraph(next)))",
    );

    // A literal still: the item it belongs to is in an unordered list, though
    // that list is in a description list.
    check(
        "a::\n* item\n+\n----\nx\n----\n indented\nb:: z",
        "dlist(list_item(ulist(list_item(paragraph(item) listing(x) literal(indented)))) list_item(paragraph(z)))",
    );
}

#[test]
fn keeps_following_lines() {
    check(
        "* item\n+\n----\nx\n----\n indented\n more\n* next",
        "ulist(list_item(paragraph(item) listing(x) literal(indented\nmore)) list_item(paragraph(next)))",
    );
}

#[test]
fn ends_at_continuation() {
    check(
        "* item\n+\n----\nx\n----\n indented\n+\npara\n* next",
        "ulist(list_item(paragraph(item) listing(x) literal(indented) paragraph(para)) list_item(paragraph(next)))",
    );
}

#[test]
fn ends_at_delimiter() {
    check(
        "* item\n+\n----\nx\n----\n indented\n----\ny\n----",
        "ulist(list_item(paragraph(item) listing(x) literal(indented))) listing(y)",
    );
}

#[test]
fn below_other_attached_blocks() {
    check(
        "* item\n+\nimage::a.png[]\n indented\n* next",
        "ulist(list_item(paragraph(item) image() literal(indented)) list_item(paragraph(next)))",
    );

    check(
        "* item\n+\n====\nx\n====\n indented\n* next",
        "ulist(list_item(paragraph(item) example(paragraph(x)) literal(indented)) list_item(paragraph(next)))",
    );

    check(
        "* item\n+\n--\nx\n--\n indented\n* next",
        "ulist(list_item(paragraph(item) open(paragraph(x)) literal(indented)) list_item(paragraph(next)))",
    );

    check(
        "* item\n+\n****\nx\n****\n indented\n* next",
        "ulist(list_item(paragraph(item) sidebar(paragraph(x)) literal(indented)) list_item(paragraph(next)))",
    );
}

#[test]
fn below_attached_blocks_without_delimiters() {
    check(
        "* item\n+\n'''\n indented\n* next",
        "ulist(list_item(paragraph(item) thematic_break() literal(indented)) list_item(paragraph(next)))",
    );

    check(
        "* item\n+\n[discrete]\n== V\n indented\n* next",
        "ulist(list_item(paragraph(item) floating_title() literal(indented)) list_item(paragraph(next)))",
    );
}

#[test]
fn is_paragraph_in_description_list() {
    check(
        "term:: def\n+\n----\nx\n----\n indented",
        "dlist(list_item(paragraph(def) listing(x) paragraph(indented)))",
    );

    check(
        "term::\n+\n----\nx\n----\n indented",
        "dlist(list_item(listing(x) paragraph(indented)))",
    );
}

#[test]
fn paragraph_in_description_list_ends_at_sibling_item() {
    check(
        "term:: def\n+\n----\nx\n----\n indented\nother:: d",
        "dlist(list_item(paragraph(def) listing(x) paragraph(indented)) list_item(paragraph(d)))",
    );
}

#[test]
fn paragraph_in_description_list_ends_at_indented_nested_list() {
    check(
        "term:: def\n+\n----\nx\n----\n indented\n  * x",
        "dlist(list_item(paragraph(def) listing(x) paragraph(indented) ulist(list_item(paragraph(x)))))",
    );
}

#[test]
fn paragraph_in_description_list_keeps_comment_lines() {
    check(
        "term:: def\n+\n----\nx\n----\n indented\n // c\n *more*",
        "dlist(list_item(paragraph(def) listing(x) paragraph(indented\n// c\n<strong>more</strong>)))",
    );
}

/// A comment or an attribute entry between the blocks does not separate them.
#[test]
fn below_comment_or_attribute_entry() {
    check(
        "* item\n+\n----\nx\n----\n// c\n indented\n. next",
        "ulist(list_item(paragraph(item) listing(x) literal(indented) olist(list_item(paragraph(next)))))",
    );

    check(
        "* item\n+\n----\nx\n----\n:foo: bar\n indented\n. next",
        "ulist(list_item(paragraph(item) listing(x) literal(indented) olist(list_item(paragraph(next)))))",
    );

    check(
        "term:: def\n+\n----\nx\n----\n// c\n indented\nother:: d",
        "dlist(list_item(paragraph(def) listing(x) paragraph(indented)) list_item(paragraph(d)))",
    );
}

/// The item goes on reading the lines directly below the indented block, as it
/// does below the attached block.
#[test]
fn item_keeps_reading_below_it() {
    check(
        "* item\n+\n----\nx\n----\n indented\n[.r]\npara\n* next",
        "ulist(list_item(paragraph(item) listing(x) literal(indented) paragraph(para)) list_item(paragraph(next)))",
    );
}

/// A blank line ends the item after a block whose parser consumes the blank
/// lines after it, too.
#[test]
fn blank_line_consumed_by_block_ends_item() {
    check(
        "* item\n+\nimage::a.png[]\n\nmore",
        "ulist(list_item(paragraph(item) image())) paragraph(more)",
    );

    check(
        "* item\n+\ntoc::[]\n\nmore",
        "ulist(list_item(paragraph(item) toc())) paragraph(more)",
    );

    check(
        "* item\n+\n'''\n\nmore",
        "ulist(list_item(paragraph(item) thematic_break())) paragraph(more)",
    );

    check(
        "* item\n+\n[discrete]\n== V\n\nmore",
        "ulist(list_item(paragraph(item) floating_title())) paragraph(more)",
    );
}

/// After a blank line, an indented block is read the way it always was: list
/// item lines are part of it.
#[test]
fn includes_list_item_after_blank_line() {
    check(
        "* item\n+\n----\nx\n----\n\n  a\n  * b",
        "ulist(list_item(paragraph(item) listing(x) literal(a\n* b)))",
    );
}

/// The same holds after a block whose parser consumes the blank lines after it.
#[test]
fn includes_list_item_after_blank_line_consumed_by_block() {
    check(
        "* item\n+\nimage::a.png[]\n\n  a\n  * b",
        "ulist(list_item(paragraph(item) image() literal(a\n* b)))",
    );

    check(
        "* item\n+\ntoc::[]\n\n  a\n  * b",
        "ulist(list_item(paragraph(item) toc() literal(a\n* b)))",
    );

    check(
        "* item\n+\n'''\n\n  a\n  * b",
        "ulist(list_item(paragraph(item) thematic_break() literal(a\n* b)))",
    );

    check(
        "* item\n+\n[discrete]\n== V\n\n  a\n  * b",
        "ulist(list_item(paragraph(item) floating_title() literal(a\n* b)))",
    );
}

/// An indented line directly below the principal text is a lazy continuation
/// of that text instead.
#[test]
fn principal_text_takes_indented_line() {
    check(
        "* item\n indented\n* next",
        "ulist(list_item(paragraph(item\nindented)) list_item(paragraph(next)))",
    );
}
