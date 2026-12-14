//! An admonition paragraph or a styled quote or verse paragraph that is
//! attached to a list item ends where that list item ends.
//!
//! The expected results match the output of Asciidoctor 2.0.26.

use crate::tests::prelude::*;

/// The source of each kind of paragraph with the text `x`, along with the
/// context of the block that it creates.
const PARAGRAPHS: [(&str, &str); 5] = [
    ("NOTE: x", "admonition"),
    ("[NOTE]\nx", "admonition"),
    ("[quote]\nx", "quote"),
    ("[verse]\nx", "verse"),
    ("[quote]\nNOTE: x", "quote"),
];

/// Describes each block as its context plus its rendered content, if any, with
/// nested blocks in parentheses.
fn outline<'a>(blocks: impl Iterator<Item = &'a crate::blocks::Block<'a>>) -> String {
    blocks
        .map(|block| {
            format!(
                "{context}({content}{children})",
                context = block.raw_context(),
                content = block.rendered_html_content().unwrap_or_default(),
                children = outline(block.child_blocks())
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Checks `input` with `{p}` replaced by each kind of paragraph. In `expected`,
/// `{x}` stands for the resulting block, up to and including its text `x`.
#[track_caller]
fn check_all(input: &str, expected: &str) {
    for (paragraph, context) in PARAGRAPHS {
        let text = if paragraph.ends_with("]\nNOTE: x") {
            "NOTE: x"
        } else {
            "x"
        };

        let input = input.replace("{p}", paragraph);
        let expected = expected.replace("{x}", &format!("{context}({text}"));
        let doc = Parser::default().parse(&input);

        assert_eq!(outline(doc.child_blocks()), expected, "input: {input:?}");
    }
}

#[test]
fn ends_at_sibling_item() {
    check_all(
        "* a\n+\n{p}\n* b",
        "list(list_item(paragraph(a) {x})) list_item(paragraph(b)))",
    );

    check_all(
        ". a\n+\n{p}\n. b",
        "list(list_item(paragraph(a) {x})) list_item(paragraph(b)))",
    );

    check_all(
        "a:: b\n+\n{p}\nc:: d",
        "list(list_item(paragraph(b) {x})) list_item(paragraph(d)))",
    );
}

#[test]
fn ends_at_sibling_item_after_several_lines() {
    check_all(
        "* a\n+\n{p}\ny\n* b",
        "list(list_item(paragraph(a) {x}\ny)) list_item(paragraph(b)))",
    );
}

#[test]
fn ends_at_sibling_of_nested_item() {
    check_all(
        "* a\n** b\n+\n{p}\n** c",
        "list(list_item(paragraph(a) list(list_item(paragraph(b) {x})) list_item(paragraph(c)))))",
    );
}

#[test]
fn ends_at_item_of_enclosing_list() {
    check_all(
        "* a\n** b\n+\n{p}\n* c",
        "list(list_item(paragraph(a) list(list_item(paragraph(b) {x})))) list_item(paragraph(c)))",
    );

    check_all(
        "a::\n* b\n+\n{p}\nc:: d",
        "list(list_item(list(list_item(paragraph(b) {x})))) list_item(paragraph(d)))",
    );
}

#[test]
fn ends_at_sibling_item_when_attached_to_ancestor() {
    check_all(
        "* a\n** b\n\n+\n{p}\n* c",
        "list(list_item(paragraph(a) list(list_item(paragraph(b))) {x})) list_item(paragraph(c)))",
    );
}

#[test]
fn includes_marker_of_unrelated_list() {
    check_all(
        "* a\n+\n{p}\n. b",
        "list(list_item(paragraph(a) {x}\n. b)))",
    );
}

#[test]
fn ends_at_continuation() {
    check_all(
        "* a\n+\n{p}\n+\ny\n* b",
        "list(list_item(paragraph(a) {x}) paragraph(y)) list_item(paragraph(b)))",
    );
}

#[test]
fn blank_line_then_continuation_attaches_to_ancestor() {
    check_all(
        "* a\n** b\n+\n{p}\n\n+\ny",
        "list(list_item(paragraph(a) list(list_item(paragraph(b) {x}))) paragraph(y)))",
    );
}

#[test]
fn below_attached_comment() {
    // The comment is in the tree as a paragraph with no content.
    let check = |input: &str, expected: &str| {
        let doc = Parser::default().parse(input);
        assert_eq!(outline(doc.child_blocks()), expected, "input: {input:?}");
    };

    check(
        "* a\n+\n// c\nNOTE: x\n* b",
        "list(list_item(paragraph(a) paragraph() admonition(x)) list_item(paragraph(b)))",
    );

    check(
        "* a\n+\n// c\nNOTE: x\n. b",
        "list(list_item(paragraph(a) paragraph() admonition(x\n. b)))",
    );

    check(
        "* a\n+\n// c\n:p: q\nNOTE: x\n. b",
        "list(list_item(paragraph(a) paragraph() admonition(x\n. b)))",
    );
}

#[test]
fn includes_list_marker_outside_list() {
    check_all("{p}\n* a", "{x}\n* a)");
    check_all("{p}\n. a\n* b", "{x}\n. a\n* b)");
}
