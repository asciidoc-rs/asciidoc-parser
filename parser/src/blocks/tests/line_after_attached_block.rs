//! A line directly below a block that a `+` continuation attaches to a list
//! item is part of that list item, too. Asciidoctor reads every line into the
//! item up to a blank line or another list boundary, so the line needs neither
//! an indent nor a `+` of its own (issue #1569).
//!
//! The expected results match the output of Asciidoctor 2.0.26.

use crate::{
    blocks::{Block, SimpleBlockStyle},
    tests::prelude::*,
};

/// Describes each block as its context plus its rendered content, if any, with
/// nested blocks in parentheses.
///
/// A simple block is named by its style instead, since its raw context is
/// `paragraph` whatever the style: an indented (literal) paragraph shows as
/// `literal(…)`.
fn outline<'a>(blocks: impl Iterator<Item = &'a Block<'a>>) -> String {
    blocks
        .map(|block| {
            let context = match block {
                Block::Simple(simple) => match simple.style() {
                    SimpleBlockStyle::Paragraph => "paragraph".into(),
                    SimpleBlockStyle::Literal => "literal".into(),
                    SimpleBlockStyle::Listing => "listing".into(),
                    SimpleBlockStyle::Source => "source".into(),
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
    assert!(doc.warnings().next().is_none(), "input: {input:?}");
}

mod issue_table {
    use super::check;

    #[test]
    fn after_float_heading() {
        check(
            "* item\n+\n[float]\n=== V\nmore",
            "list(list_item(paragraph(item) floating_title() paragraph(more)))",
        );
    }

    #[test]
    fn after_discrete_heading() {
        check(
            "* item\n+\n[discrete]\n== V\nmore",
            "list(list_item(paragraph(item) floating_title() paragraph(more)))",
        );
    }

    #[test]
    fn after_listing_block() {
        check(
            "* item\n+\n----\nx\n----\nmore",
            "list(list_item(paragraph(item) listing(x) paragraph(more)))",
        );
    }

    #[test]
    fn after_block_image() {
        check(
            "* item\n+\nimage::a.png[]\nmore",
            "list(list_item(paragraph(item) image() paragraph(more)))",
        );
    }

    #[test]
    fn does_not_split_the_list() {
        check(
            "* item\n+\n[float]\n=== V\nmore\n\n* next",
            "list(list_item(paragraph(item) floating_title() paragraph(more)) list_item(paragraph(next)))",
        );
    }
}

mod other_attached_blocks {
    use super::{check, outline};
    use crate::tests::prelude::*;

    #[test]
    fn after_sidebar() {
        check(
            "* item\n+\n****\nx\n****\nmore",
            "list(list_item(paragraph(item) sidebar(paragraph(x)) paragraph(more)))",
        );
    }

    #[test]
    fn after_example() {
        check(
            "* item\n+\n====\nx\n====\nmore",
            "list(list_item(paragraph(item) example(paragraph(x)) paragraph(more)))",
        );
    }

    #[test]
    fn after_open_block() {
        check(
            "* item\n+\n--\nx\n--\nmore",
            "list(list_item(paragraph(item) open(paragraph(x)) paragraph(more)))",
        );
    }

    #[test]
    fn after_thematic_break() {
        check(
            "* item\n+\n'''\nmore",
            "list(list_item(paragraph(item) thematic_break() paragraph(more)))",
        );
    }

    #[test]
    fn after_admonition_paragraph() {
        // The admonition paragraph itself goes on to the line below.
        check(
            "* item\n+\nNOTE: hi\nmore",
            "list(list_item(paragraph(item) admonition(hi\nmore)))",
        );
    }

    #[test]
    fn after_dropped_block_macro() {
        // The dropped macro attaches nothing, but the line below it is still
        // read into the item.
        let doc = Parser::default()
            .parse(":attribute-missing: drop-line\n\n* item\n+\nimage::{nope}[]\nmore");

        assert_eq!(
            outline(doc.child_blocks()),
            "list(list_item(paragraph(item) paragraph(more)))"
        );
    }

    #[test]
    fn after_paragraph_ended_by_attribute_list() {
        check(
            "* item\n+\npara\n[.r]\nmore",
            "list(list_item(paragraph(item) paragraph(para) paragraph(more)))",
        );

        check(
            "* item\n+\npara\n[[a]]\nmore",
            "list(list_item(paragraph(item) paragraph(para) paragraph(more)))",
        );
    }
}

mod list_kinds {
    use super::check;

    #[test]
    fn ordered_list() {
        check(
            ". a\n+\nimage::a.png[]\nmore\n. b",
            "list(list_item(paragraph(a) image() paragraph(more)) list_item(paragraph(b)))",
        );
    }

    #[test]
    fn description_list() {
        check(
            "a:: b\n+\n----\nx\n----\nmore",
            "list(list_item(paragraph(b) listing(x) paragraph(more)))",
        );

        check(
            "a::\n+\n----\nx\n----\nmore\nb:: c",
            "list(list_item(listing(x) paragraph(more)) list_item(paragraph(c)))",
        );
    }

    #[test]
    fn nested_list_item() {
        check(
            "* a\n** b\n+\n----\nx\n----\nmore\n* c",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) listing(x) paragraph(more)))) list_item(paragraph(c)))",
        );
    }
}

mod following_lines {
    use super::check;

    #[test]
    fn several_lines() {
        check(
            "* item\n+\n****\nx\n****\nmore\nalso",
            "list(list_item(paragraph(item) sidebar(paragraph(x)) paragraph(more\nalso)))",
        );
    }

    #[test]
    fn then_another_continuation() {
        check(
            "* item\n+\n====\nx\n====\nmore\n+\npara2",
            "list(list_item(paragraph(item) example(paragraph(x)) paragraph(more) paragraph(para2)))",
        );

        check(
            "* item\n+\n----\nx\n----\nmore\n+\n----\ny\n----\nagain",
            "list(list_item(paragraph(item) listing(x) paragraph(more) listing(y) paragraph(again)))",
        );
    }

    #[test]
    fn then_a_nested_list_by_continuation() {
        check(
            "* a\n+\n----\nx\n----\nmore\n+\n** n\ntail",
            "list(list_item(paragraph(a) listing(x) paragraph(more) list(list_item(paragraph(n\ntail)))))",
        );
    }

    #[test]
    fn with_title() {
        check(
            "* item\n+\n----\nx\n----\n.Title\nmore",
            "list(list_item(paragraph(item) listing(x) paragraph(more)))",
        );
    }

    #[test]
    fn with_attribute_list_or_anchor() {
        check(
            "* item\n+\n----\nx\n----\n[.r]\nmore",
            "list(list_item(paragraph(item) listing(x) paragraph(more)))",
        );

        check(
            "* item\n+\n----\nx\n----\n[[anc]]\nmore",
            "list(list_item(paragraph(item) listing(x) paragraph(more)))",
        );
    }

    #[test]
    fn below_comment_lines() {
        check(
            "* item\n+\n----\nx\n----\n//c\n//d\nmore",
            "list(list_item(paragraph(item) listing(x) paragraph(more)))",
        );
    }

    #[test]
    fn nested_list_below_comment_line() {
        check(
            "* item\n+\n----\nx\n----\n// c\n** nested",
            "list(list_item(paragraph(item) listing(x) list(list_item(paragraph(nested)))))",
        );
    }

    #[test]
    fn below_attribute_entry() {
        check(
            "* item\n+\n----\nx\n----\n:foo: bar\nmore",
            "list(list_item(paragraph(item) listing(x) paragraph(more)))",
        );
    }

    #[test]
    fn nested_list_with_metadata() {
        check(
            "* item\n+\n----\nx\n----\n[.r]\n** nested",
            "list(list_item(paragraph(item) listing(x) list(list_item(paragraph(nested)))))",
        );

        check(
            "* item\n+\n----\nx\n----\n.T\n** nested",
            "list(list_item(paragraph(item) listing(x) list(list_item(paragraph(nested)))))",
        );

        check(
            "* a\n** b\n+\n----\nx\n----\n[.r]\n*** c",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) listing(x) list(list_item(paragraph(c)))))))",
        );
    }
}

mod still_ends_the_item {
    use super::check;

    #[test]
    fn sibling_item() {
        check(
            "* item\n+\n----\nx\n----\n* sib",
            "list(list_item(paragraph(item) listing(x)) list_item(paragraph(sib)))",
        );
    }

    #[test]
    fn sibling_item_below_comment_lines() {
        check(
            "* item\n+\n----\nx\n----\n// c\n* next",
            "list(list_item(paragraph(item) listing(x)) list_item(paragraph(next)))",
        );

        check(
            "* item\n+\n----\nx\n----\n// c\n// d\n* next",
            "list(list_item(paragraph(item) listing(x)) list_item(paragraph(next)))",
        );

        check(
            "a:: b\n+\n----\nx\n----\n// c\nc:: d",
            "list(list_item(paragraph(b) listing(x)) list_item(paragraph(d)))",
        );
    }

    #[test]
    fn sibling_item_below_attribute_entry() {
        check(
            "* item\n+\n----\nx\n----\n:foo: bar\n* next",
            "list(list_item(paragraph(item) listing(x)) list_item(paragraph(next)))",
        );
    }

    #[test]
    fn delimited_block() {
        check(
            "* item\n+\n----\nx\n----\n----\ny\n----",
            "list(list_item(paragraph(item) listing(x))) listing(y)",
        );

        check(
            "* item\n+\n----\nx\n----\nmore\n----\ny\n----",
            "list(list_item(paragraph(item) listing(x) paragraph(more))) listing(y)",
        );
    }

    #[test]
    fn comment_block() {
        // A `////` delimiter is not a line comment, so it ends the item as any
        // other delimited block does.
        check(
            "* item\n+\n----\nx\n----\n////\nc\n////\nmore",
            "list(list_item(paragraph(item) listing(x))) comment(c) paragraph(more)",
        );
    }

    #[test]
    fn metadata_above_delimited_block() {
        check(
            "* item\n+\n----\nx\n----\n[source]\n----\ny\n----",
            "list(list_item(paragraph(item) listing(x))) listing(y)",
        );

        check(
            "* item\n+\n----\nx\n----\n.T\n----\ny\n----",
            "list(list_item(paragraph(item) listing(x))) listing(y)",
        );
    }

    #[test]
    fn metadata_above_blank_line() {
        check(
            "* item\n+\n----\nx\n----\n[.r]\n\nmore",
            "list(list_item(paragraph(item) listing(x))) paragraph(more)",
        );

        check(
            "* item\n+\n----\nx\n----\n.T\n\nmore",
            "list(list_item(paragraph(item) listing(x))) paragraph(more)",
        );
    }

    #[test]
    fn blank_line() {
        check(
            "* item\n+\n----\nx\n----\n\nmore",
            "list(list_item(paragraph(item) listing(x))) paragraph(more)",
        );
    }
}

mod indented_line {
    //! An indented line directly below an attached block is a literal
    //! paragraph in the same list item, except in a description list, where
    //! its indentation is stripped and it is an ordinary paragraph.

    use super::check;

    #[test]
    fn after_listing_block() {
        check(
            "* item\n+\n----\nx\n----\n indented",
            "list(list_item(paragraph(item) listing(x) literal(indented)))",
        );
    }

    #[test]
    fn several_lines() {
        check(
            "* item\n+\n----\nx\n----\n  two\n  lines",
            "list(list_item(paragraph(item) listing(x) literal(two\nlines)))",
        );
    }

    #[test]
    fn then_unindented_line() {
        // The unindented line is part of the literal paragraph, which keeps
        // the indent of its first line.
        check(
            "* item\n+\n----\nx\n----\n indented\nmore",
            "list(list_item(paragraph(item) listing(x) literal( indented\nmore)))",
        );
    }

    #[test]
    fn after_block_image() {
        check(
            "* item\n+\nimage::a.png[]\n indented",
            "list(list_item(paragraph(item) image() literal(indented)))",
        );
    }

    #[test]
    fn after_discrete_heading() {
        check(
            "* item\n+\n[float]\n=== V\n indented",
            "list(list_item(paragraph(item) floating_title() literal(indented)))",
        );
    }

    #[test]
    fn then_sibling_item() {
        check(
            "* item\n+\n----\nx\n----\n indented\n* next",
            "list(list_item(paragraph(item) listing(x) literal(indented)) list_item(paragraph(next)))",
        );

        check(
            ". a\n+\n----\nx\n----\n  indented\n. b",
            "list(list_item(paragraph(a) listing(x) literal(indented)) list_item(paragraph(b)))",
        );
    }

    #[test]
    fn nested_list_item() {
        check(
            "* a\n** b\n+\n----\nx\n----\n indented",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) listing(x) literal(indented)))))",
        );
    }

    #[test]
    fn description_list() {
        check(
            "a:: b\n+\n----\nx\n----\n indented",
            "list(list_item(paragraph(b) listing(x) paragraph(indented)))",
        );
    }

    #[test]
    fn below_blank_line() {
        check(
            "* item\n+\n----\nx\n----\n\n indented",
            "list(list_item(paragraph(item) listing(x) literal(indented)))",
        );
    }

    #[test]
    fn below_comment_line() {
        check(
            "* item\n+\n----\nx\n----\n// c\n indented",
            "list(list_item(paragraph(item) listing(x) literal(indented)))",
        );
    }

    #[test]
    fn inside_following_paragraph() {
        // An indented line that continues a paragraph is part of its text.
        check(
            "* item\n+\n----\nx\n----\nmore\n indented",
            "list(list_item(paragraph(item) listing(x) paragraph(more\n indented)))",
        );

        check(
            "* item\n+\npara\n indented",
            "list(list_item(paragraph(item) paragraph(para\n indented)))",
        );
    }
}
