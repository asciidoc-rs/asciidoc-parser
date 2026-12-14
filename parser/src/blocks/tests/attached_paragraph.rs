//! An admonition paragraph or any kind of quote or verse paragraph that is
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

/// Markdown-style blockquotes and quoted paragraphs, which are recognized by
/// their text alone.
mod unstyled_quote {
    use super::outline;
    use crate::tests::prelude::*;

    /// Like `outline`, but includes the contents of Markdown-style blockquotes,
    /// which aren't available from `child_blocks`.
    fn outline_quotes(blocks: &[crate::blocks::Block<'_>]) -> String {
        blocks
            .iter()
            .map(|block| match block {
                crate::blocks::Block::Quote(quote) if quote.content().is_none() => {
                    format!("quote({})", outline(quote.blocks().iter()))
                }

                crate::blocks::Block::List(_) | crate::blocks::Block::ListItem(_) => {
                    let children: Vec<_> = block.child_blocks().cloned().collect();
                    format!("{}({})", block.raw_context(), outline_quotes(&children))
                }

                _ => outline(std::iter::once(block)),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[track_caller]
    fn check(input: &str, expected: &str) {
        let doc = Parser::default().parse(input);
        let blocks: Vec<_> = doc.child_blocks().cloned().collect();
        assert_eq!(outline_quotes(&blocks), expected, "input: {input:?}");
    }

    #[test]
    fn markdown_ends_at_item_of_enclosing_list() {
        check(
            "* a\n+\n> x\n* b",
            "list(list_item(paragraph(a) quote(paragraph(x))) list_item(paragraph(b)))",
        );

        check(
            "* a\n+\n> x\n> y\nz\n* b",
            "list(list_item(paragraph(a) quote(paragraph(x\ny\nz))) list_item(paragraph(b)))",
        );

        check(
            "* a\n** b\n+\n> x\n* c",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) quote(paragraph(x))))) list_item(paragraph(c)))",
        );
    }

    #[test]
    fn markdown_includes_other_list_markers() {
        check(
            "* a\n+\n> x\n. b",
            "list(list_item(paragraph(a) quote(paragraph(x\n. b))))",
        );

        // A marker that is part of the quoted text creates a list there.
        check(
            "* a\n+\n> * x\n* b",
            "list(list_item(paragraph(a) quote(list(list_item(paragraph(x))))) list_item(paragraph(b)))",
        );

        check("> x\n* a", "quote(paragraph(x\n* a))");
    }

    #[test]
    fn markdown_ends_at_continuation() {
        check(
            "* a\n+\n> x\n+\ny\n* b",
            "list(list_item(paragraph(a) quote(paragraph(x)) paragraph(y)) list_item(paragraph(b)))",
        );

        check("> x\n* a\n+\ny", "quote(paragraph(x\n* a)) paragraph(+\ny)");
    }

    #[test]
    fn markdown_ends_at_start_of_another_block() {
        check(
            "* a\n+\n> x\n[[q]]\n* b",
            "list(list_item(paragraph(a) quote(paragraph(x))) list_item(paragraph(b)))",
        );

        check(
            "> x\n[[q]]\n* b",
            "quote(paragraph(x)) list(list_item(paragraph(b)))",
        );
    }

    #[test]
    fn blank_line_then_continuation_attaches_to_ancestor() {
        check(
            "* a\n** b\n+\n> x\n\n+\ny",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) quote(paragraph(x)))) paragraph(y)))",
        );

        check(
            "* a\n** b\n+\n\"x\"\n-- z\n\n+\ny",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) quote(x))) paragraph(y)))",
        );
    }
}
