//! Where a list item ends, and what it holds, in edge cases where this crate
//! used to differ from Asciidoctor: a callout list below a blank line (issue
//! #1634), a continuation followed by a blank line (issue #1648), a literal
//! paragraph in a description list (issue #1650), the line below a
//! description-list item's own text (issues #1652 and #1659), an attribute
//! entry between two continuations (issue #1652), a term that ends in a
//! colon (issue #1652), block metadata that a blank line separates from what
//! follows it, a batch of smaller differences (issue #1773), an indented
//! paragraph below a nested item (issue #1806), blank lines between the items
//! of a nested list (issue #1819), a `+` line above a list (issue #1825), and
//! runs of `+` lines, attribute lines in a list nested in a description list,
//! indented styled paragraphs, and checkboxes (issue #1835), and a line that
//! looks like a block macro or a break below a block style line (issue #1870).
//!
//! The expected results match the output of Asciidoctor 2.0.26.

use crate::{
    blocks::{Block, SimpleBlockStyle},
    tests::prelude::*,
};

/// Describes each block as its context plus its title (in brackets) and
/// rendered content, if any, with nested blocks in parentheses.
///
/// A simple block is named by its style instead, since its raw context is
/// `paragraph` whatever the style: an indented (literal) paragraph shows as
/// `literal(…)`.
fn outline<'a>(blocks: impl Iterator<Item = &'a Block<'a>>) -> String {
    outline_impl(blocks, false)
}

/// Like [`outline`], but also shows each block's ID (after a `#`) and roles
/// (each after a `.`) ahead of its title.
fn outline_with_ids<'a>(blocks: impl Iterator<Item = &'a Block<'a>>) -> String {
    outline_impl(blocks, true)
}

fn outline_impl<'a>(blocks: impl Iterator<Item = &'a Block<'a>>, with_ids: bool) -> String {
    blocks
        .map(|block| {
            let context = match block {
                Block::Simple(simple) => match simple.style() {
                    SimpleBlockStyle::Literal => "literal".into(),
                    _ => "paragraph".into(),
                },
                _ => block.raw_context(),
            };

            let mut decoration = String::new();
            if with_ids {
                if let Some(id) = block.id() {
                    decoration.push('#');
                    decoration.push_str(id);
                }
                for role in block.roles() {
                    decoration.push('.');
                    decoration.push_str(role);
                }
            }

            let title = block
                .title()
                .map(|title| format!("[{title}]"))
                .unwrap_or_default();

            format!(
                "{context}{decoration}{title}({content}{children})",
                content = block.rendered_content().unwrap_or_default(),
                children = outline_impl(block.child_blocks(), with_ids)
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Checks the outline of `input`, which must parse without warnings.
#[track_caller]
fn check(input: &str, expected: &str) {
    let doc = Parser::default().parse(input);
    assert_eq!(outline(doc.child_blocks()), expected, "input: {input:?}");
    assert!(doc.warnings().next().is_none(), "input: {input:?}");
}

/// Checks the outline of `input`, with IDs and roles, which must parse without
/// warnings.
#[track_caller]
fn check_with_ids(input: &str, expected: &str) {
    let doc = Parser::default().parse(input);
    assert_eq!(
        outline_with_ids(doc.child_blocks()),
        expected,
        "input: {input:?}"
    );
    assert!(doc.warnings().next().is_none(), "input: {input:?}");
}

/// Checks the outline of `input`, whose callout list items point to no
/// callout (each reported in a warning).
#[track_caller]
fn check_with_callout_warnings(input: &str, expected: &str) {
    let doc = Parser::default().parse(input);
    assert_eq!(outline(doc.child_blocks()), expected, "input: {input:?}");
    assert!(
        doc.warnings()
            .all(|warning| matches!(warning.kind, WarningKind::NoCalloutFound { .. })),
        "input: {input:?}"
    );
}

/// A callout list is not a list type that nests below a blank line, so one
/// there ends the list (issue #1634).
mod callout_list_after_blank_line {
    use super::check_with_callout_warnings;

    #[test]
    fn ends_an_unordered_list() {
        check_with_callout_warnings(
            "* foo\n  bar <1>\n\n<1> Not pointing to a callout\n",
            "list(list_item(paragraph(foo\nbar &lt;1&gt;))) list(list_item(paragraph(Not pointing to a callout)))",
        );
    }

    #[test]
    fn ends_a_description_list() {
        check_with_callout_warnings(
            "foo::\n  bar <1>\n\n<1> Not pointing to a callout\n",
            "list(list_item(paragraph(bar &lt;1&gt;))) list(list_item(paragraph(Not pointing to a callout)))",
        );
    }

    #[test]
    fn ends_every_enclosing_list() {
        check_with_callout_warnings(
            "* foo\n** bar\n\n<1> x\n",
            "list(list_item(paragraph(foo) list(list_item(paragraph(bar))))) list(list_item(paragraph(x)))",
        );
    }

    #[test]
    fn a_list_below_it_nests_in_its_last_item() {
        check_with_callout_warnings(
            ". foo\n\n<1> x\n<2> y\n\n. bar\n",
            "list(list_item(paragraph(foo))) list(list_item(paragraph(x)) list_item(paragraph(y) list(list_item(paragraph(bar)))))",
        );
    }

    #[test]
    fn continues_a_callout_list() {
        check_with_callout_warnings(
            "<1> x\n* a\n\n<2> y\n",
            "list(list_item(paragraph(x) list(list_item(paragraph(a)))) list_item(paragraph(y)))",
        );
    }

    #[test]
    fn nests_without_a_blank_line() {
        check_with_callout_warnings(
            "* foo\n<1> x\n",
            "list(list_item(paragraph(foo) list(list_item(paragraph(x)))))",
        );
    }

    #[test]
    fn nests_below_an_empty_term() {
        // The blank line below a term with no text of its own doesn't end it.
        check_with_callout_warnings(
            "foo::\n\n<1> x\n",
            "list(list_item(list(list_item(paragraph(x)))))",
        );
    }

    #[test]
    fn after_a_continuation_and_a_blank_line() {
        // The continuation is still active below the blank line, so the
        // callout list is attached.
        check_with_callout_warnings(
            "* foo\n+\n\n<1> x\n",
            "list(list_item(paragraph(foo) list(list_item(paragraph(x)))))",
        );
    }
}

/// An active continuation survives a single blank line (issue #1648).
mod continuation_then_blank_line {
    use super::check;

    #[test]
    fn attaches_the_next_paragraph() {
        check(
            "* one\n+\n\npara\n* two\n",
            "list(list_item(paragraph(one) paragraph(para)) list_item(paragraph(two)))",
        );
    }

    #[test]
    fn in_a_nested_list() {
        check(
            "* one\n** two\n+\n\npara\n* three\n",
            "list(list_item(paragraph(one) list(list_item(paragraph(two) paragraph(para)))) list_item(paragraph(three)))",
        );
    }

    #[test]
    fn attaches_a_delimited_block() {
        check(
            "* one\n+\n\n----\nx\n----\n* two\n",
            "list(list_item(paragraph(one) listing(x)) list_item(paragraph(two)))",
        );
    }

    #[test]
    fn attaches_a_titled_paragraph() {
        check(
            "* one\n+\n\n.Title\npara\n* two\n",
            "list(list_item(paragraph(one) paragraph[Title](para)) list_item(paragraph(two)))",
        );
    }

    #[test]
    fn in_a_description_list() {
        check(
            "a::\n+\n\npara\nb:: B\n",
            "list(list_item(paragraph(para)) list_item(paragraph(B)))",
        );
    }

    #[test]
    fn a_sibling_item_still_follows() {
        check(
            "* one\n+\n\n* two\n",
            "list(list_item(paragraph(one)) list_item(paragraph(two)))",
        );
    }

    #[test]
    fn two_blank_lines_end_the_list() {
        check(
            "* one\n+\n\n\npara\n* two\n",
            "list(list_item(paragraph(one))) paragraph(para\n* two)",
        );
    }

    #[test]
    fn at_the_end_of_the_document() {
        check("* one\n+\n\n", "list(list_item(paragraph(one)))");
    }
}

/// A literal paragraph in a description list ends at a term of that list, or of
/// an enclosing description list (issue #1650).
mod literal_paragraph_in_description_list {
    use super::check;

    #[test]
    fn after_a_continuation() {
        check(
            "a:: A\n+\n $ cmd\nb:: B\n",
            "list(list_item(paragraph(A) literal($ cmd)) list_item(paragraph(B)))",
        );
    }

    #[test]
    fn after_a_blank_line() {
        check(
            "a:: A\n\n $ cmd\n more\nb:: B\n",
            "list(list_item(paragraph(A) literal($ cmd\nmore)) list_item(paragraph(B)))",
        );
    }

    #[test]
    fn at_an_indented_term() {
        check(
            "a:: A\n+\n $ cmd\n b:: B\n",
            "list(list_item(paragraph(A) literal($ cmd)) list_item(paragraph(B)))",
        );
    }

    #[test]
    fn at_a_term_of_an_enclosing_list() {
        check(
            "a:: A\n* x\n+\n lit\nb:: B\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(x) literal(lit)))) list_item(paragraph(B)))",
        );
    }

    #[test]
    fn at_a_term_of_a_nested_list() {
        check(
            "a:: A\nb::: B\n+\n lit\nc::: C\na2:: D\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(B) literal(lit)) list_item(paragraph(C)))) list_item(paragraph(D)))",
        );
    }

    #[test]
    fn not_at_a_term_with_another_delimiter() {
        check(
            "a:: A\n+\n lit\nb;; B\n",
            "list(list_item(paragraph(A) literal( lit\nb;; B)))",
        );
    }

    #[test]
    fn not_in_an_unordered_list() {
        check(
            "* x\n+\n lit\n* y\n",
            "list(list_item(paragraph(x) literal( lit\n* y)))",
        );
    }
}

/// The line directly below a description-list item's own text ends that text
/// if it starts a block other than a paragraph (issues #1652, item 3, and
/// #1659, item 4).
mod line_below_description_text {
    use super::check;

    #[test]
    fn title_above_a_nested_list() {
        check(
            "a:: A\n.T\n* x\n",
            "list(list_item(paragraph(A) list[T](list_item(paragraph(x)))))",
        );
    }

    #[test]
    fn title_and_attribute_list_above_a_nested_list() {
        check(
            "a:: A\n.T\n[square]\n* x\n",
            "list(list_item(paragraph(A) list[T](list_item(paragraph(x)))))",
        );
    }

    #[test]
    fn admonition_paragraph() {
        check(
            "a:: b\nNOTE: x\n",
            "list(list_item(paragraph(b) admonition(x)))",
        );
    }

    #[test]
    fn titled_admonition_paragraph_then_a_sibling() {
        check(
            "a:: A\nb:: B\n.T\nNOTE: x\nc:: C\n",
            "list(list_item(paragraph(A)) list_item(paragraph(B) admonition[T](x)) list_item(paragraph(C)))",
        );
    }

    #[test]
    fn admonition_paragraph_below_a_comment() {
        check(
            "a:: A\n// c\nNOTE: x\n",
            "list(list_item(paragraph(A) admonition(x)))",
        );
    }

    #[test]
    fn comment_between_a_title_and_an_admonition_paragraph() {
        // A line comment among the titles does not detach them from the block
        // they decorate, as in Asciidoctor's `parse_block_metadata_lines`.
        check(
            "a:: A\n.T\n// c\nNOTE: x\n",
            "list(list_item(paragraph(A) admonition[T](x)))",
        );
        check(
            "a:: A\n// c\n.T\nNOTE: x\n",
            "list(list_item(paragraph(A) admonition[T](x)))",
        );
    }

    #[test]
    fn comment_between_a_title_and_text() {
        // The title still has nothing to decorate, so it is dropped, and so is
        // the comment.
        check(
            "a:: A\n.T\n// c\nmore\n",
            "list(list_item(paragraph(A\nmore)))",
        );
    }

    #[test]
    fn thematic_break_then_more_text() {
        check(
            "a:: A\n'''\nmore\n",
            "list(list_item(paragraph(A) thematic_break() paragraph(more)))",
        );
    }

    #[test]
    fn page_break() {
        check("a:: A\n<<<\n", "list(list_item(paragraph(A) page_break()))");
    }

    #[test]
    fn block_image() {
        check(
            "a:: A\nimage::x.png[]\n",
            "list(list_item(paragraph(A) image()))",
        );
    }

    #[test]
    fn markdown_quote() {
        check(
            "a:: A\n> q\n",
            "list(list_item(paragraph(A) quote(paragraph(q))))",
        );
    }

    #[test]
    fn title_above_text_is_dropped() {
        check("a:: A\n.T\nmore\n", "list(list_item(paragraph(A\nmore)))");
        check(
            "a:: A\n.T\n.U\nmore\n",
            "list(list_item(paragraph(A\nmore)))",
        );
        check("a:: A\n.T\n  more\n", "list(list_item(paragraph(A\nmore)))");
    }

    #[test]
    fn title_above_a_sibling_is_dropped() {
        check(
            "a:: A\n.T\nb:: B\n",
            "list(list_item(paragraph(A)) list_item(paragraph(B)))",
        );
    }

    #[test]
    fn title_above_nothing_is_dropped() {
        check("a:: A\n.T\n", "list(list_item(paragraph(A)))");
        check(
            "a:: A\n.T\n\nmore\n",
            "list(list_item(paragraph(A))) paragraph(more)",
        );
    }

    #[test]
    fn title_above_a_delimited_block_is_dropped() {
        check(
            "a:: A\n.T\n----\nx\n----\n",
            "list(list_item(paragraph(A))) listing(x)",
        );
    }

    #[test]
    fn only_the_first_line_is_looked_at() {
        check(
            "a:: A\nmore\nNOTE: x\n",
            "list(list_item(paragraph(A\nmore\nNOTE: x)))",
        );
    }

    #[test]
    fn not_in_an_unordered_list() {
        check("* A\nNOTE: x\n", "list(list_item(paragraph(A\nNOTE: x)))");
        check(
            "* A\n.T\n* x\n",
            "list(list_item(paragraph(A\n.T)) list_item(paragraph(x)))",
        );
    }

    #[test]
    fn not_below_text_on_a_later_line() {
        // With no text on the term's line, the text below it is read greedily.
        check("a::\nNOTE: x\n", "list(list_item(paragraph(NOTE: x)))");
    }

    #[test]
    fn section_heading_is_text() {
        check("a:: A\n== Sec\n", "list(list_item(paragraph(A\n== Sec)))");
    }
}

/// A `+` directly below an attribute entry that a continuation reached is a
/// continuation again (issue #1652, item 4).
mod attribute_entry_between_continuations {
    use super::check;

    #[test]
    fn attaches_the_next_block() {
        check(
            "* item\n+\n:foo: bar\n+\ntext {foo}\n",
            "list(list_item(paragraph(item) paragraph(text bar)))",
        );
    }

    #[test]
    fn after_two_attribute_entries() {
        check(
            "* item\n+\n:foo: bar\n:baz: q\n+\ntext {foo}{baz}\n* two\n",
            "list(list_item(paragraph(item) paragraph(text barq)) list_item(paragraph(two)))",
        );
    }

    #[test]
    fn attaches_a_delimited_block() {
        check(
            "* item\n+\n:foo: bar\n+\n----\nx\n----\n",
            "list(list_item(paragraph(item) listing(x)))",
        );
    }

    #[test]
    fn a_second_adjacent_plus_is_text() {
        check(
            "* item\n+\n:foo: bar\n+\n+\ntext {foo}\n",
            "list(list_item(paragraph(item) paragraph(+\ntext bar)))",
        );
    }
}

/// A description-list term that ends in a colon is never a sibling of a term
/// with a colon delimiter (issue #1652, item 10).
mod term_ending_in_a_colon {
    use super::check;

    #[test]
    fn five_colons_nest_below_four() {
        check(
            "a::: x\nb:::: y\nc::::: z\n",
            "list(list_item(paragraph(x) list(list_item(paragraph(y) list(list_item(paragraph(z)))))))",
        );
    }

    #[test]
    fn first_item_ending_in_a_colon() {
        check(
            "c::::: z\nd:::: w\ne::::: v\n",
            "list(list_item(paragraph(z)) list_item(paragraph(w) list(list_item(paragraph(v)))))",
        );
    }

    #[test]
    fn semicolon_delimiter_is_unaffected() {
        check(
            "a;; x\nb:;; y\n",
            "list(list_item(paragraph(x)) list_item(paragraph(y)))",
        );
    }
}

/// A description-list item whose own text renders empty records that the text
/// is there, so a renderer can emit Asciidoctor's empty `<dd><p></p></dd>`
/// (issue #1641, item 5).
mod empty_description_text {
    use crate::{blocks::Block, tests::prelude::*};

    #[test]
    fn records_the_empty_text() {
        let doc = Parser::default().parse("a:: {empty}\nb:: c\n");

        let Some(Block::List(list)) = doc.child_blocks().next() else {
            panic!("expected a list block");
        };

        let items: Vec<_> = list
            .child_blocks()
            .map(|item| item.as_list_item().unwrap())
            .collect();

        assert_eq!(items.len(), 2);
        assert!(items[0].has_empty_principal_text());
        assert_eq!(items[0].child_blocks().count(), 0);
        assert!(!items[1].has_empty_principal_text());
    }

    /// Asserts that the first item of the list that begins `source` records an
    /// empty text, and returns the text of each of its child blocks.
    fn blocks_below_empty_text(source: &str) -> Vec<String> {
        let doc = Parser::default().parse(source);

        let list = doc
            .child_blocks()
            .find(|block| matches!(block, Block::List(_)))
            .unwrap();

        let item = list.child_blocks().next().unwrap().as_list_item().unwrap();
        assert!(item.has_empty_principal_text(), "{source}");

        item.child_blocks()
            .map(|block| block.rendered_content().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn records_empty_text_below_the_term() {
        // Issue #1864. Asciidoctor gives `<dd><p></p></dd>` for each of these.
        for source in [
            "t::\n{empty}\n",
            "t::\n\n{empty}\n",
            "t::\n  {empty}\n",
            "t::\n// comment\n{empty}\n",
            "t::\npass:[]\n",
            ":e:\n\nt::\n{e}\n",
            // A block attribute line that stands in for the text.
            "t::\n\n\n[.r]\n{empty}\n",
        ] {
            assert!(blocks_below_empty_text(source).is_empty(), "{source}");
        }
    }

    #[test]
    fn keeps_a_block_attached_below_the_text() {
        assert_eq!(blocks_below_empty_text("t::\n{empty}\n+\npara\n"), ["para"]);

        // An attached paragraph is not the item's text, even if it is empty
        // too.
        assert_eq!(blocks_below_empty_text("t::\n{empty}\n+\n{empty}\n"), [""]);
    }

    #[test]
    fn an_empty_attached_paragraph_is_not_the_text() {
        let doc = Parser::default().parse("t::\n+\n{empty}\n");
        let list = doc.child_blocks().next().unwrap();
        let item = list.child_blocks().next().unwrap().as_list_item().unwrap();

        assert!(!item.has_empty_principal_text());
        assert_eq!(item.child_blocks().count(), 1);
    }

    #[test]
    fn is_text_to_the_lines_below_it() {
        // A text that renders empty makes no difference to how the lines below
        // it are read.
        for (source, expected) in [
            (
                "a::\n{empty}\n\n* x\n",
                "list(list_item(list(list_item(paragraph(x)))))",
            ),
            (
                "* a\nb::\n{empty}\n\n* c\n",
                "list(list_item(paragraph(a) list(list_item())) list_item(paragraph(c)))",
            ),
            (
                "* a\n** {empty}\n*** c\n\n+\npara\n",
                "list(list_item(paragraph(a) list(list_item(list(list_item(paragraph(c))) paragraph(para)))))",
            ),
        ] {
            super::check(source, expected);
        }
    }
}

/// Block metadata read into an item of an unordered or ordered list, with no
/// list continuation, that blank lines separate from what follows it.
///
/// Asciidoctor reads the metadata as the last lines of the item. After a blank
/// line, the item goes on only at a list item or an indented line, so anything
/// else (further metadata included) ends the item, and every list it is nested
/// in, at the blank line. The metadata then decorates nothing and is dropped,
/// and what follows the blank line is a new block after the lists, with only
/// its own metadata.
mod metadata_then_blank_line {
    use super::{check, check_with_callout_warnings, check_with_ids};

    #[test]
    fn a_role_then_a_role_above_a_list() {
        check_with_ids(
            "* item\n[.r1]\n\n[.r2]\n. nested\n",
            "list(list_item(paragraph(item))) list.r2(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn two_blank_lines() {
        check_with_ids(
            "* item\n[.r1]\n\n\n[.r2]\n. nested\n",
            "list(list_item(paragraph(item))) list.r2(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn a_blank_line_after_the_metadata_below() {
        check_with_ids(
            "* item\n[.r1]\n\n[.r2]\n\n. nested\n",
            "list(list_item(paragraph(item))) list.r2(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn three_runs_keep_the_last_two() {
        // Below the item, blank lines separate metadata lines as they do
        // anywhere else, so the two runs below the first decorate the list.
        check_with_ids(
            "* item\n[.r1]\n\n[.r2]\n\n[.r3]\n. nested\n",
            "list(list_item(paragraph(item))) list.r2.r3(list_item(paragraph(nested)))",
        );
        check_with_ids(
            "* item\n[.r1]\n\n.T\n\n[[a3]]\n. nested\n",
            "list(list_item(paragraph(item))) list#a3[T](list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn a_role_then_a_title() {
        check_with_ids(
            "* item\n[.role]\n\n.Title B\n. nested\n",
            "list(list_item(paragraph(item))) list[Title B](list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn an_id_then_an_id() {
        check_with_ids(
            "* item\n[#id1]\n\n[#id2]\n. nested\n",
            "list(list_item(paragraph(item))) list#id2(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn an_anchor_then_an_anchor() {
        check_with_ids(
            "* item\n[[a1]]\n\n[[a2]]\n. nested\n",
            "list(list_item(paragraph(item))) list#a2(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn in_an_ordered_list() {
        check_with_ids(
            ". item\n[.r1]\n\n[.r2]\n* nested\n",
            "list(list_item(paragraph(item))) list.r2(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn ends_every_enclosing_list() {
        check_with_ids(
            "* item\n** sub\n[.r1]\n\n[.r2]\n. nested\n",
            "list(list_item(paragraph(item) list(list_item(paragraph(sub))))) list.r2(list_item(paragraph(nested)))",
        );
        check_with_ids(
            "* a\n** b\n*** c\n[.r1]\n\n[.r2]\n. nested\n\n* d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c))))))) list.r2(list_item(paragraph(nested) list(list_item(paragraph(d)))))",
        );
    }

    #[test]
    fn above_a_sibling_item() {
        check_with_ids(
            "* item\n[.r1]\n\n[.r2]\n* sibling\n",
            "list(list_item(paragraph(item))) list.r2(list_item(paragraph(sibling)))",
        );
    }

    #[test]
    fn above_a_paragraph() {
        check_with_ids(
            "* item\n[.r1]\n\n[.r2]\nparagraph\n",
            "list(list_item(paragraph(item))) paragraph.r2(paragraph)",
        );
        check_with_ids(
            "* item\n[.r1]\n\ntext\n",
            "list(list_item(paragraph(item))) paragraph(text)",
        );
    }

    #[test]
    fn above_a_comment() {
        check_with_ids(
            "* item\n[.r1]\n\n// c\n. nested\n",
            "list(list_item(paragraph(item))) list(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn above_an_attribute_entry() {
        // (Asciidoctor has no node for the attribute entry; this crate keeps it
        // as a block of its own.)
        check_with_ids(
            "* item\n[.r1]\n\n:x: y\n. nested {x}\n",
            "list(list_item(paragraph(item))) attribute() list(list_item(paragraph(nested y)))",
        );
    }

    #[test]
    fn above_a_delimited_block() {
        check_with_ids(
            "* item\n[.r1]\n\n----\ncode\n----\n",
            "list(list_item(paragraph(item))) listing(code)",
        );
    }

    #[test]
    fn above_a_callout_list() {
        check_with_callout_warnings(
            "* item\n[.r1]\n\n<1> co\n",
            "list(list_item(paragraph(item))) list(list_item(paragraph(co)))",
        );
    }

    #[test]
    fn below_an_attached_block() {
        check_with_ids(
            "* item\n+\n----\ncode\n----\n[.r1]\n\n[.r2]\n. nested\n",
            "list(list_item(paragraph(item) listing(code))) list.r2(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn attached_by_a_continuation_then_two_blank_lines() {
        check_with_ids(
            "* item\n+\n[.r1]\n\n\n[.r2]\n. nested\n",
            "list(list_item(paragraph(item))) list.r2(list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn attached_by_a_continuation_then_two_blank_lines_at_the_end() {
        check_with_ids("* item\n+\n[.r1]\n\n\n", "list(list_item(paragraph(item)))");
    }

    #[test]
    fn a_title_below_an_attached_block_at_the_end() {
        // Nothing follows the blank line, so the title is dropped where it is.
        check_with_ids(
            "* item\n+\n----\nx\n----\n.T\n\n",
            "list(list_item(paragraph(item) listing(x)))",
        );
    }

    #[test]
    fn a_description_list_keeps_both() {
        // An item of a description list reads on past the blank line, so the
        // nested list has the role from above it and the ID from below it.
        check_with_ids(
            "term::\n[.r1]\n\n[[a1]]\n* nested\n",
            "list(list_item(list#a1.r1(list_item(paragraph(nested)))))",
        );
    }

    #[test]
    fn a_nested_list_below_the_blank_line_keeps_it() {
        // A list item below the blank line continues the item, so the metadata
        // decorates the nested list.
        check_with_ids(
            "* item\n[.r1]\n\n\n. nested\n",
            "list(list_item(paragraph(item) list.r1(list_item(paragraph(nested)))))",
        );
    }

    #[test]
    fn attached_by_a_continuation_then_one_blank_line() {
        // A continuation attaches metadata across a single blank line, so both
        // runs decorate the nested list.
        check_with_ids(
            "* item\n+\n[.r1]\n\n[.r2]\n. nested\n",
            "list(list_item(paragraph(item) list.r1.r2(list_item(paragraph(nested)))))",
        );
    }

    #[test]
    fn without_metadata_above_the_blank_line() {
        check(
            "* item\n\n.T\n. nested\n",
            "list(list_item(paragraph(item))) list[T](list_item(paragraph(nested)))",
        );
    }
}

/// A callout list marker is only a marker at the start of its line, so an
/// indented one is literal text (issue #1773, item 2).
mod indented_callout_marker {
    use super::{check, check_with_callout_warnings};

    #[test]
    fn below_a_blank_line_in_a_list_item() {
        check(
            "* foo\n\n  <1> x\n",
            "list(list_item(paragraph(foo) literal(&lt;1&gt; x)))",
        );
        check(
            ". foo\n\n\t<.> x\n",
            "list(list_item(paragraph(foo) literal(&lt;.&gt; x)))",
        );
    }

    #[test]
    fn directly_below_list_item_text() {
        check(
            "* foo\n  <1> x\n* bar\n",
            "list(list_item(paragraph(foo\n&lt;1&gt; x)) list_item(paragraph(bar)))",
        );
    }

    #[test]
    fn outside_a_list() {
        check("  <1> x\n", "literal(&lt;1&gt; x)");
    }

    #[test]
    fn below_a_callout_list_item() {
        check_with_callout_warnings(
            "<1> x\n  <2> y\n<2> z\n",
            "list(list_item(paragraph(x\n&lt;2&gt; y)) list_item(paragraph(z)))",
        );
    }
}

/// An attribute entry directly below description list text is not part of that
/// text (issue #1773, item 1).
mod attribute_entry_below_description_text {
    use super::check;

    #[test]
    fn above_more_text() {
        // The text below the entry folds into the item's own. Asciidoctor's
        // output doesn't show the entry's value below the list either.
        check(
            "a:: A\n:x: y\nmore\n\n{x}\n",
            "list(list_item(paragraph(A\nmore))) paragraph({x})",
        );
        check(
            "a:: A\n:x: y\n:z: w\nmore\n",
            "list(list_item(paragraph(A\nmore)))",
        );
        check(
            "a:: A\n:x: y\n.T\nmore\n",
            "list(list_item(paragraph(A\nmore)))",
        );
    }

    #[test]
    fn above_a_nested_list() {
        // This entry takes effect.
        check(
            "a:: A\n:x: y\n* n\n\n{x}\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(n))))) paragraph(y)",
        );
    }

    #[test]
    fn above_the_next_term() {
        check(
            "a:: A\n:x: y\nb:: B\n",
            "list(list_item(paragraph(A)) list_item(paragraph(B)))",
        );
    }

    #[test]
    fn above_a_blank_line() {
        check(
            "a:: A\n:x: y\n\n{x}\n",
            "list(list_item(paragraph(A))) paragraph({x})",
        );
    }

    #[test]
    fn does_not_affect_later_attribute_lists() {
        // Declined: Asciidoctor applies the entry while it parses and undoes it
        // to convert, so the role here is `y` although `{x}` in text stays as
        // it is. This crate has one value for both, and keeps the text right.
        super::check_with_ids(
            "a:: A\n:x: y\nmore\n\n[.{x}]\n{x}\n",
            "list(list_item(paragraph(A\nmore))) paragraph.{x}({x})",
        );
    }
}

/// Metadata on both sides of a blank line below a description list's term
/// accumulates (issue #1773, item 3).
mod metadata_around_a_blank_line_in_a_description_list {
    use super::check_with_ids;

    #[test]
    fn above_a_nested_list() {
        check_with_ids(
            "term::\n[.r1]\n\n[.r2]\n* nested\n",
            "list(list_item(list.r1.r2(list_item(paragraph(nested)))))",
        );
        check_with_ids(
            "term::\n[.r1]\n\n[.r2]\n\n[.r3]\n* nested\n",
            "list(list_item(list.r1.r2.r3(list_item(paragraph(nested)))))",
        );
        check_with_ids(
            "a:: A\n[.r1]\n\n[.r2]\n* nested\n",
            "list(list_item(paragraph(A) list.r1.r2(list_item(paragraph(nested)))))",
        );
    }

    #[test]
    fn above_a_paragraph() {
        check_with_ids(
            "term::\n[.r1]\n\n[.r2]\npara\n",
            "list(list_item()) paragraph.r1.r2(para)",
        );
    }
}

/// A block title below a blank line ends a description list, and the metadata
/// above that blank line goes with it (issue #1773, item 4).
mod title_below_a_blank_line_in_a_description_list {
    use super::check_with_ids;

    #[test]
    fn above_a_list() {
        check_with_ids(
            "term::\n[[a1]]\n\n.Title\n* nested\n\n<<a1>>\n",
            "list(list_item()) list#a1[Title](list_item(paragraph(nested))) \
             paragraph(<a href=\"#a1\">Title</a>)",
        );
        check_with_ids(
            "a:: A\n[[a1]]\n\n.Title\n* nested\n",
            "list(list_item(paragraph(A))) list#a1[Title](list_item(paragraph(nested)))",
        );
    }

    #[test]
    fn above_a_paragraph() {
        check_with_ids(
            "term::\n[[a1]]\n\n.Title\npara\n",
            "list(list_item()) paragraph#a1[Title](para)",
        );
    }
}

/// A callout list continues below a blank line only if the outermost list is a
/// callout list, whatever metadata is above the blank line (issue #1773, item
/// 5).
mod callout_below_metadata_and_a_blank_line {
    use super::check_with_callout_warnings;
    use crate::blocks::FindBlocks;

    #[test]
    fn in_a_callout_list_nested_in_an_item() {
        for source in [
            "* item\n<1> one\n[.r]\n\n<1> two\n",
            "* item\n<1> one\n\n<1> two\n",
        ] {
            check_with_callout_warnings(
                source,
                "list(list_item(paragraph(item) list(list_item(paragraph(one))))) list(list_item(paragraph(two)))",
            );
        }
    }

    #[test]
    fn without_a_blank_line() {
        check_with_callout_warnings(
            "* item\n<1> one\n[.r]\n<2> two\n",
            "list(list_item(paragraph(item) list(list_item(paragraph(one)) list_item(paragraph(two)))))",
        );
    }

    #[test]
    fn in_an_outermost_callout_list() {
        check_with_callout_warnings(
            "<1> one\n[.r]\n\n<2> two\n",
            "list(list_item(paragraph(one)) list_item(paragraph(two)))",
        );
    }

    #[test]
    fn below_a_nested_term_with_no_text() {
        // The outermost list is a description list, whose items read on for
        // text below a blank line.
        check_with_callout_warnings(
            "w:::\nterm::\n[.r1]\n\n<1> one\n[.r2]\na::\n",
            "list(list_item(list(list_item(list(list_item(paragraph(one))))) list(list_item())))",
        );
    }

    #[test]
    fn in_a_description_list() {
        // The metadata above the blank line decorates nothing.
        for (source, expected) in [
            (
                "a:: A\n[.r]\n\n<1> one\n",
                "list(list_item(paragraph(A))) list(list_item(paragraph(one)))",
            ),
            (
                "w:::\nterm:: x\n[.r]\n\n<1> one\n",
                "list(list_item(list(list_item(paragraph(x))))) list(list_item(paragraph(one)))",
            ),
        ] {
            let doc = crate::Parser::default().parse(source);
            assert_eq!(
                super::outline_with_ids(doc.child_blocks()),
                expected,
                "input: {source:?}"
            );
        }
    }

    #[test]
    fn with_crlf_line_endings() {
        let doc = crate::Parser::default().parse("a:: A\r\n[.r]\r\n\r\n<1> one\r\n");
        assert_eq!(
            super::outline_with_ids(doc.child_blocks()),
            "list(list_item(paragraph(A))) list(list_item(paragraph(one)))"
        );
    }
}

/// An attribute line two or more blank lines below a term with no text stands
/// in for that text (issue #1773, item 6).
mod attribute_line_two_blank_lines_below_a_term {
    use super::check_with_ids;
    use crate::blocks::FindBlocks;

    #[test]
    fn above_the_next_term() {
        for source in [
            "a::\n\n\n[.r]\nc:: d\n",
            "a::\n\n\n[.r]\n\nc:: d\n",
            "a::\n\n\n\n[[x]]\nc:: d\n",
        ] {
            check_with_ids(source, "list(list_item() list_item(paragraph(d)))");
        }
    }

    #[test]
    fn above_text() {
        check_with_ids("a::\n\n\n[.r]\ntext\n", "list(list_item(paragraph(text)))");
    }

    #[test]
    fn above_a_nested_list() {
        check_with_ids(
            "a::\n\n\n[.r]\n* n\n",
            "list(list_item(list.r(list_item(paragraph(n)))))",
        );
    }

    #[test]
    fn above_a_titled_term() {
        check_with_ids(
            "a::\n\n\n[]\n\n.Title\nc:: d\n",
            "list(list_item()) list[Title](list_item(paragraph(d)))",
        );
        check_with_ids(
            "u::: v\na::\n\n\n\n[.r]\n.Title\nc:: d\n",
            "list(list_item(paragraph(v) list(list_item()) list.r[Title](list_item(paragraph(d)))))",
        );
    }

    #[test]
    fn one_blank_line_below_the_term() {
        check_with_ids(
            "a::\n\n[.r]\nc:: d\n",
            "list(list_item()) list.r(list_item(paragraph(d)))",
        );
    }

    #[test]
    fn above_a_comment() {
        check_with_ids(
            "a::\n\n\n[.r]\n// c\nc:: d\n",
            "list(list_item() list_item(paragraph(d)))",
        );
    }

    #[test]
    fn above_a_callout_list() {
        let doc = crate::Parser::default().parse("a::\n\n\n[.r]\n\n<1> x\n");
        assert_eq!(
            super::outline_with_ids(doc.child_blocks()),
            "list(list_item()) list(list_item(paragraph(x)))"
        );
    }

    #[test]
    fn with_a_block_style() {
        // Known gap: Asciidoctor keeps the quote block in the item. This crate
        // ends the list there, as it does below a single blank line.
        check_with_ids("a::\n\n\n[quote]\ntext\n", "list(list_item()) quote(text)");
    }

    #[test]
    fn above_a_comment_and_a_nested_list() {
        for source in [
            "a::\n\n\n[[n]]\n// c\n* child\n\n<<n>>\n",
            "a::\n\n\n[[n]]\n// c\n\n* child\n\n<<n>>\n",
        ] {
            check_with_ids(
                source,
                "list(list_item(list#n(list_item(paragraph(child))))) paragraph(<a href=\"#n\">[n]</a>)",
            );
        }
        check_with_ids(
            "a::\n\n\n[.r]\n// c\n[.s]\n* n\n",
            "list(list_item(list.r.s(list_item(paragraph(n)))))",
        );
    }

    #[test]
    fn above_a_comment_and_a_nested_list_directly_below_text() {
        // Without the blank lines, the comment ends the list.
        check_with_ids(
            "a:: A\n[[n]]\n// c\n* child\n",
            "list(list_item(paragraph(A))) list#n(list_item(paragraph(child)))",
        );
    }
}

/// A list item holds every line from a literal paragraph to the next blank
/// line (issue #1773, item 7).
mod lines_below_a_literal_paragraph {
    use super::check_with_ids;

    #[test]
    fn delimited_block() {
        check_with_ids(
            "- h\n+\n[[q,Q]]\n  lit\ny z\n[#s]\n====\ne\n====\n\nout\n",
            "list(list_item(paragraph(h) literal#q(  lit\ny z) example#s(paragraph(e)))) paragraph(out)",
        );
        check_with_ids(
            "- h\n\n  lit\n====\ne\n====\n",
            "list(list_item(paragraph(h) literal(lit) example(paragraph(e))))",
        );
    }

    #[test]
    fn paragraph() {
        check_with_ids(
            "- h\n+\n  lit\n[#s]\npara\n\nout\n",
            "list(list_item(paragraph(h) literal(lit) paragraph#s(para))) paragraph(out)",
        );
    }

    #[test]
    fn nested_list() {
        check_with_ids(
            "- h\n+\n  lit\n[#s]\n* n\n",
            "list(list_item(paragraph(h) literal(lit) list#s(list_item(paragraph(n)))))",
        );
    }

    #[test]
    fn delimited_block_with_a_blank_line_inside() {
        // Declined: Asciidoctor ends the item at that blank line, which cuts
        // the block in two and opens a second, empty one at the closing
        // delimiter. This crate keeps the block whole, below the list.
        check_with_ids(
            "- h\n+\n  lit\n====\ne\n\nf\n====\n",
            "list(list_item(paragraph(h) literal(lit))) example(paragraph(e) paragraph(f))",
        );
    }

    #[test]
    fn next_item_of_the_same_list() {
        // Declined: Asciidoctor nests the next item in this one, as a list of
        // its own. This crate keeps the two items side by side.
        check_with_ids(
            "- h\n+\n  lit\n[#s]\n- i\n",
            "list(list_item(paragraph(h) literal(lit)) list_item(paragraph(i)))",
        );
        check_with_ids(
            "- h\n\n  lit\n====\ne\n====\n- i\n",
            "list(list_item(paragraph(h) literal(lit) example(paragraph(e))) list_item(paragraph(i)))",
        );
    }

    #[test]
    fn fenced_code_block() {
        for fence in ["```", "```ruby"] {
            check_with_ids(
                &format!("- h\n+\n  lit\n{fence}\nx\n```\n"),
                "list(list_item(paragraph(h) literal(lit) listing(x)))",
            );
        }
    }
}

/// A list continuation that an attribute line separates from a nested list is
/// text (issue #1773, item 8).
mod continuation_below_a_nested_lists_metadata {
    use super::check_with_ids;

    #[test]
    fn above_an_attribute_line() {
        check_with_ids(
            "- h\nt:: d\n[[p,Other]]\n+\n[[q,Q]]\n\n<<p>>\n",
            "list(list_item(paragraph(h) list(list_item(paragraph(d))) paragraph#p(+) \
             paragraph#q(<a href=\"#p\">Other</a>)))",
        );
    }

    #[test]
    fn above_text() {
        check_with_ids(
            "- h\nt:: d\n[[p]]\n+\npara\n",
            "list(list_item(paragraph(h) list(list_item(paragraph(d))) paragraph#p(+\npara)))",
        );
    }

    #[test]
    fn directly_below_the_nested_list() {
        check_with_ids(
            "- h\nt:: d\n+\npara\n",
            "list(list_item(paragraph(h) list(list_item(paragraph(d) paragraph(para)))))",
        );
    }

    #[test]
    fn below_a_list_that_starts_as_a_literal_paragraph() {
        check_with_ids(
            "- h\n** b\n+\n  k:: z\n[]\n+\nmore\n",
            "list(list_item(paragraph(h) list(list_item(paragraph(b) \
             list(list_item(paragraph(z))) paragraph(more)))))",
        );
    }

    #[test]
    fn below_another_block() {
        check_with_ids(
            "- h\n+\npara\n[.r]\n+\nmore\n",
            "list(list_item(paragraph(h) paragraph(para) paragraph.r(more)))",
        );
    }

    #[test]
    fn at_the_end_of_the_item() {
        // There is nothing to attach, and the continuation is dropped.
        for source in ["- h\nt:: d\n[[p]]\n+\n", "- h\nt:: d\n[[p]]\n+\n\n"] {
            check_with_ids(
                source,
                "list(list_item(paragraph(h) list(list_item(paragraph(d)))))",
            );
        }
        for source in [
            "- h\nt:: d\n[[p]]\n+\n- i\n",
            "- h\nt:: d\n[[p]]\n+\n\n- i\n",
        ] {
            check_with_ids(
                source,
                "list(list_item(paragraph(h) list(list_item(paragraph(d)))) list_item(paragraph(i)))",
            );
        }
        check_with_ids(
            "- h\nt:: d\n[[p]]\n+\n\n\npara\n",
            "list(list_item(paragraph(h) list(list_item(paragraph(d))))) paragraph(para)",
        );
    }

    #[test]
    fn above_a_blank_line_and_text() {
        check_with_ids(
            "- h\nt:: d\n[[p]]\n+\n\npara\n",
            "list(list_item(paragraph(h) list(list_item(paragraph(d))) paragraph#p(+) paragraph(para)))",
        );
    }
}

/// Any number of blank lines may separate a list item, or its metadata, from a
/// literal paragraph (issue #1773, item 9).
mod literal_paragraph_below_blank_lines {
    use super::{check, check_with_ids};
    use crate::blocks::FindBlocks;

    #[test]
    fn below_metadata() {
        check_with_ids(
            "* a\nb\n[[x]]\n\n\n  lit\n\nout\n",
            "list(list_item(paragraph(a\nb) literal#x(lit))) paragraph(out)",
        );
    }

    #[test]
    fn without_metadata() {
        check(
            "* a\n\n\n  lit\n",
            "list(list_item(paragraph(a) literal(lit)))",
        );
    }

    #[test]
    fn a_paragraph_that_is_not_indented_ends_the_list() {
        let doc = crate::Parser::default().parse("* a\n[[x]]\n\n\npara\n");
        assert_eq!(
            super::outline_with_ids(doc.child_blocks()),
            "list(list_item(paragraph(a))) paragraph(para)"
        );
    }
}

/// The rules above look ahead of the line they are at, which must not make the
/// parse slower than linear (issue #1773).
mod parse_in_roughly_linear_time_issue_1773 {
    use crate::{
        blocks::FindBlocks,
        tests::linear_time::{assert_roughly_linear, timed_parse},
    };

    #[track_caller]
    fn check(what: &str, small: usize, source: impl Fn(usize) -> String) {
        assert_roughly_linear(what, small, |n| {
            let (doc, elapsed) = timed_parse(&source(n));
            assert!(doc.child_blocks().next().is_some());
            elapsed
        });
    }

    #[test]
    fn lines_below_a_literal_paragraph() {
        check("blocks below a literal paragraph", 2_000, |n| {
            format!("- h\n+\n  lit\n{}", "[.r]\n====\ne\n====\n".repeat(n))
        });
        check("unclosed blocks below literal paragraphs", 2_000, |n| {
            format!("- h\n{}", "+\n  lit\n====\ne\n\n".repeat(n))
        });
    }

    #[test]
    fn attribute_lines() {
        for (what, line) in [
            ("attribute lines", "[.r]\n"),
            ("attribute lines and blank lines", "[.r]\n\n"),
            ("attribute entries", ":x: y\n"),
            ("title lines", ".T\n"),
        ] {
            for start in ["a:: A\n", "a::\n", "a::\n\n\n", "* a\n", "- h\nt:: d\n"] {
                check(what, 2_000, |n| format!("{start}{}c:: d\n", line.repeat(n)));
            }
        }
    }

    #[test]
    fn items_with_attribute_lines() {
        for item in [
            "a:: A\n:x: y\nmore\n",
            "a::\n\n\n[.r]\n",
            "a::\n[.r]\n\n[.s]\n* n\n",
            "a:: A\n* n\n[.r]\n+\n",
            "* a\n[.r]\n\n\n  lit\n\n",
            "* a\n<1> b\n[.r]\n\n",
        ] {
            check(item, 1_500, |n| item.repeat(n));
        }
    }

    #[test]
    fn nested_terms_with_attribute_lines() {
        check("nested terms with attribute lines", 4_000, |n| {
            format!("u::: v\n{}", "a::\n\n\n[.r]\n".repeat(n))
        });
    }
}

/// An indented paragraph below a blank line belongs to the innermost item above
/// it, however deeply that item is nested (issue #1806).
mod literal_paragraph_below_a_nested_item {
    use super::{check, check_with_callout_warnings};
    use crate::{
        blocks::FindBlocks,
        tests::linear_time::{assert_roughly_linear, timed_parse},
    };

    #[test]
    fn unordered_and_ordered_lists() {
        check(
            "* a\n** b\n\n  lit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) literal(lit)))))",
        );
        check(
            "* a\n** b\n*** c\n\n  lit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c) literal(lit)))))))",
        );
        check(
            ". a\n.. b\n... c\n\n  lit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c) literal(lit)))))))",
        );
    }

    #[test]
    fn description_lists() {
        check(
            "a:: A\n* b\n\n  lit\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(b) literal(lit)))))",
        );
        check(
            "* a\nb:: B\n\n  lit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(B) literal(lit)))))",
        );
        check(
            "a:: A\nb::: B\nc:::: C\n\n  lit\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(B) list(list_item(paragraph(C) literal(lit)))))))",
        );

        // A term with no text of its own takes the paragraph as its text.
        check(
            "a::\nb:::\n\n  lit\n",
            "list(list_item(list(list_item(paragraph(lit)))))",
        );

        // The next term of the outer list ends the paragraph.
        check(
            "a:: A\n* b\n\n  lit\nc:: C\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(b) literal(lit)))) list_item(paragraph(C)))",
        );
    }

    #[test]
    fn callout_lists() {
        check_with_callout_warnings(
            "* a\n<1> b\n\n  lit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) literal(lit)))))",
        );
        check_with_callout_warnings(
            "<1> a\n* b\n\n  lit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) literal(lit)))))",
        );
    }

    #[test]
    fn tab_below_several_blank_lines() {
        check(
            "* a\n** b\n\n\n\n\tlit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) literal(lit)))))",
        );
    }

    #[test]
    fn below_other_blocks_of_the_item() {
        check(
            "* a\n** b\n+\npara\n\n  lit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) paragraph(para) literal(lit)))))",
        );
        check(
            "* a\n** b\n\n  one\n\n  two\n\nout\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) literal(one) literal(two))))) paragraph(out)",
        );
    }

    #[test]
    fn above_later_items() {
        check(
            "* a\n** b\n\n  lit\n\n\n** c\n* d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) literal(lit)) list_item(paragraph(c)))) list_item(paragraph(d)))",
        );
        check(
            "* a\n** b\n*** c\n\n  lit\n\n** d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c) literal(lit)))) list_item(paragraph(d)))))",
        );
    }

    #[test]
    fn an_indented_marker_is_still_an_item() {
        check(
            "* a\n** b\n\n  ** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n\n  - c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c)))))))",
        );
    }

    #[test]
    fn above_a_list_continuation() {
        // Each blank line above the `+` moves it up one level, as it does
        // without the literal paragraph.
        check(
            "* a\n** b\n\n  lit\n\n+\npara\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) literal(lit))) paragraph(para)))",
        );
        check(
            "* a\n** b\n*** c\n\n  lit\n\n\n+\npara\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c) literal(lit))))) paragraph(para)))",
        );

        // Deliberate divergence: Asciidoctor attaches this one to the outermost
        // item, however many blank lines there are.
        check(
            "* a\n** b\n*** c\n\n  lit\n\n+\npara\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c) literal(lit))) paragraph(para)))))",
        );

        // Deliberate divergence: the `+` goes up a level whatever it attaches.
        // Asciidoctor gives an indented paragraph to the innermost item.
        check(
            "* a\n** b\n\n+\n  lit\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))) literal(lit)))",
        );
    }

    #[test]
    fn parses_in_roughly_linear_time() {
        for (what, start, repeated, end) in [
            (
                "literal paragraphs",
                "* a\n** b\n*** c\n\n",
                "  lit\n\n",
                "",
            ),
            (
                "lines of a literal paragraph",
                "* a\n** b\n*** c\n\n",
                "  lit\n",
                "",
            ),
            (
                "blank lines above a literal paragraph",
                "* a\n** b\n*** c\n",
                "\n",
                "  lit\n",
            ),
            (
                "blank lines below a literal paragraph",
                "* a\n** b\n*** c\n\n  lit\n",
                "\n",
                "+\npara\n",
            ),
            (
                "nested items with literal paragraphs",
                "",
                "* a\n** b\n*** c\n\n  lit\n\n\n",
                "",
            ),
        ] {
            assert_roughly_linear(what, 2_000, |n| {
                let (doc, elapsed) = timed_parse(&format!("{start}{}{end}", repeated.repeat(n)));
                assert_eq!(doc.child_blocks().count(), 1);
                elapsed
            });
        }
    }
}

/// Any number of blank lines between two items of a nested list keeps them in
/// one list (issue #1819).
mod blank_lines_between_nested_items {
    use super::{check, check_with_callout_warnings, outline};
    use crate::{
        Parser,
        blocks::{Block, FindBlocks, TableCellContent},
        tests::linear_time::{assert_roughly_linear, timed_parse},
    };

    #[test]
    fn unordered_and_ordered_lists() {
        check(
            "* a\n** b\n\n\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n\n\n\n\n\n** c\n\n\n** d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)) list_item(paragraph(d)))))",
        );
        check(
            ". a\n.. b\n\n\n.. c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
        check(
            "- a\n. b\n\n\n. c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n*** c\n\n\n*** d\n\n\n\n*** e\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c)) list_item(paragraph(d)) list_item(paragraph(e)))))))",
        );
        check(
            ". a\n.. b\n... c\n.... d\n\n\n.... e\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c) list(list_item(paragraph(d)) list_item(paragraph(e)))))))))",
        );
    }

    #[test]
    fn description_lists() {
        check(
            "a::\n* b\n\n\n* c\n",
            "list(list_item(list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
        check(
            "a:: A\nc::: C\n\n\nd::: D\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(C)) list_item(paragraph(D)))))",
        );
        check(
            "a:: A\nb::: B\nc:::: C\n\n\nd:::: D\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(B) list(list_item(paragraph(C)) list_item(paragraph(D)))))))",
        );
        check(
            "* a\nb:: B\n\n\nc:: C\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(B)) list_item(paragraph(C)))))",
        );
        check(
            "a::\nb:::\n\n\nc::: C\n",
            "list(list_item(list(list_item() list_item(paragraph(C)))))",
        );
    }

    #[test]
    fn callout_lists() {
        check_with_callout_warnings(
            "* a\n<.> b\n\n\n<.> c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) list(list_item(paragraph(c)))",
        );
        check_with_callout_warnings(
            "<1> a\n* b\n\n\n* c\n\n\n<2> d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))) list_item(paragraph(d)))",
        );
        check_with_callout_warnings(
            "* a\n<.> b\n+\n\n\n<.> c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) list(list_item(paragraph(c)))",
        );
    }

    #[test]
    fn above_an_item_of_an_outer_list() {
        check(
            "* a\n** b\n*** c\n\n\n** d\n\n\n* e\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c)))) list_item(paragraph(d)))) list_item(paragraph(e)))",
        );
        check(
            "* a\n** b\n*** c\n\n\n\n* d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c)))))) list_item(paragraph(d)))",
        );
        check(
            "a:: A\n* b\n. c\n\n\n* d\n\n\ne:: E\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(b) list(list_item(paragraph(c)))) list_item(paragraph(d)))) list_item(paragraph(E)))",
        );
    }

    #[test]
    fn above_an_item_of_another_kind() {
        check(
            "* a\n** b\n\n\n. c\n\n\n. d\n\n\n** e\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c)) list_item(paragraph(d)))) list_item(paragraph(e)))))",
        );
    }

    #[test]
    fn below_lines_of_the_item() {
        check(
            "* a\n** b\n// c\n\n\n** d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(d)))))",
        );
        check(
            "* a\n** b\n:k: v\n\n\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b\n:k: v)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n.T\n\n\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b\n.T)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n[.r]\n\n\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n[[x]]\n\n\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n+\npara\n\n\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) paragraph(para)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n+\n----\nx\n\n\ny\n----\n\n\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) listing(x\n\n\ny)) list_item(paragraph(c)))))",
        );
        check(
            "* a\n** b\n+\n\n\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
    }

    #[test]
    fn metadata_above_the_next_item_ends_the_list() {
        // Below a blank line, any other line than an item, a `+`, or an
        // indented one ends the list, and so do two or more of them above an
        // attribute line in an outermost description list, which keeps it below
        // one.
        check(
            "* a\n** b\n\n\n[.r]\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) list(list_item(paragraph(c)))",
        );
        check(
            "* a\n** b\n\n\n[[x]]\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) list(list_item(paragraph(c)))",
        );
        check(
            "* a\n** b\n\n\n.T\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) list[T](list_item(paragraph(c)))",
        );
        check(
            "* a\n** b\n\n\n:k: v\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) attribute() list(list_item(paragraph(c)))",
        );
        check(
            "* a\n** b\n\n\n// c\n** d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) list(list_item(paragraph(d)))",
        );
        check(
            "a:: A\n* b\n\n[.r]\n* c\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(b))) list(list_item(paragraph(c)))))",
        );
        check(
            "a:: A\n* b\n\n\n[.r]\n* c\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(b))))) list(list_item(paragraph(c)))",
        );
        check(
            "a:: A\n\n\n[.r]\n* c\n",
            "list(list_item(paragraph(A))) list(list_item(paragraph(c)))",
        );
        check(
            "a::\nb:::\n\n\n[.r]\nc::: C\n",
            "list(list_item(list(list_item()) list(list_item(paragraph(C)))))",
        );
        check(
            "a::\n+\npara\nb:::\n\n\n[.r]\nc::: C\n",
            "list(list_item(paragraph(para\nb:::) list(list_item(paragraph(C)))))",
        );
    }

    #[test]
    fn metadata_below_an_ended_continuation() {
        // The second blank line ends the continuation.
        check(
            "* a\n** b\n+\n\n\n[.r]\npara\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) paragraph(para)",
        );
        check(
            "* a\n** b\n+\n\n\n[.r]\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))))) list(list_item(paragraph(c)))",
        );
        check(
            "* a\n+\npara\n+\n\n\n[.r]\n* b\n",
            "list(list_item(paragraph(a) paragraph(para))) list(list_item(paragraph(b)))",
        );
    }

    #[test]
    fn inside_other_blocks() {
        check(
            "====\n* a\n** b\n\n\n** c\n====\n",
            "example(list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c))))))",
        );

        let doc = Parser::default().parse("|===\na|\n* a\n** b\n\n\n** c\n|===\n");

        let Some(Block::Table(table)) = doc.child_blocks().next() else {
            panic!("expected a table");
        };

        let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
            panic!("expected an AsciiDoc cell");
        };

        assert_eq!(
            outline(cell.blocks().iter()),
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))"
        );
    }

    #[test]
    fn with_crlf_line_endings() {
        check(
            "* a\r\n** b\r\n\r\n\r\n** c\r\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)))))",
        );
        check(
            "a:: A\r\n* b\r\n\r\n\r\n[.r]\r\n* c\r\n",
            "list(list_item(paragraph(A) list(list_item(paragraph(b))))) list(list_item(paragraph(c)))",
        );
    }

    #[test]
    fn above_a_list_continuation() {
        // Deliberate divergence: each blank line above the `+` moves it up one
        // level, whatever it attaches. Asciidoctor attaches the paragraph to
        // the outermost item in both, and continues the list of `b` in the
        // last.
        check(
            "* a\n** b\n*** c\n\n+\npara\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c))) paragraph(para)))))",
        );
        check(
            "* a\n** b\n*** c\n\n\n+\npara\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) list(list_item(paragraph(c))))) paragraph(para)))",
        );
        check(
            "* a\n** b\n\n+\n** c\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b))) list(list_item(paragraph(c)))))",
        );
    }

    #[test]
    fn checklists_and_explicit_numbers() {
        // An item left out of its list would restart the numbering, or keep the
        // list from being a checklist.
        let doc = Parser::default().parse("* a\n** [x] b\n\n\n** c\n\n\n** [ ] d\n");

        let lists: Vec<_> = doc
            .descendant_blocks()
            .filter_map(|block| match block {
                Block::List(list) => Some((list.is_checklist(), list.child_blocks().count())),
                _ => None,
            })
            .collect();

        assert_eq!(lists, [(false, 1), (true, 3)]);

        // Without a warning about a number out of sequence.
        check(
            "* a\n1. b\n\n\n2. c\n\n\n\n3. d\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b)) list_item(paragraph(c)) list_item(paragraph(d)))))",
        );
    }

    #[test]
    fn parses_in_roughly_linear_time() {
        for (what, start, repeated, end) in [
            ("blank lines", "* a\n** b\n*** c\n", "\n", "*** d\n"),
            (
                "attribute lines below terms with no text",
                "a:: A\n",
                "b:::\n\n\n[.r]\n",
                "c::: C\n",
            ),
            ("items", "* a\n** b\n", "*** c\n\n\n", ""),
            ("nested lists", "* a\n", "** b\n*** c\n**** d\n\n\n", ""),
            (
                "attribute lines in a description list",
                "a:: A\n",
                "* b\n\n[.r]\n",
                "* c\n",
            ),
        ] {
            assert_roughly_linear(what, 2_000, |n| {
                let (doc, elapsed) = timed_parse(&format!("{start}{}{end}", repeated.repeat(n)));
                assert_eq!(doc.child_blocks().count(), 1);
                elapsed
            });
        }
    }
}

/// A `+` line that is not below a list item starts a paragraph, which holds the
/// lines below it even if they look like list items (issue #1825).
mod continuation_above_a_list {
    use super::check;

    #[test]
    fn starts_a_paragraph() {
        check("+\n* a\n", "paragraph(+\n* a)");
        check("+\n. a\n", "paragraph(+\n. a)");
        check("+\na:: b\n", "paragraph(+\na:: b)");
        check(".T\n+\n* a\n", "paragraph[T](+\n* a)");
        check("====\n+\n* a\n====\n", "example(paragraph(+\n* a))");
    }

    #[test]
    fn each_is_a_paragraph() {
        check("+\n+\n", "paragraph(+) paragraph(+)");
        check("+\n+\n* a\n* b\n", "paragraph(+) paragraph(+\n* a\n* b)");
    }

    #[test]
    fn list_below_a_blank_line() {
        check("+\n\n* a\n", "paragraph(+) list(list_item(paragraph(a)))");
    }

    #[test]
    fn between_items_is_skipped() {
        check(
            "* a\n\n+\n* b\n",
            "list(list_item(paragraph(a)) list_item(paragraph(b)))",
        );
    }
}

/// A run of `+` lines counts as two: a list continuation, and a line of text
/// that is dropped if the item ends there (issue #1835, item 7).
mod adjacent_continuations {
    use super::check;

    #[test]
    fn at_the_end_of_an_item() {
        for run in ["+\n+\n", "+\n+\n+\n", "+\n+\n+\n+\n"] {
            check(&format!("* a\n{run}"), "list(list_item(paragraph(a)))");

            check(
                &format!("* a\n{run}* b\n"),
                "list(list_item(paragraph(a)) list_item(paragraph(b)))",
            );

            check(
                &format!("* a\n{run}\npara\n"),
                "list(list_item(paragraph(a))) paragraph(para)",
            );

            check(
                &format!("* a\n** b\n{run}* c\n"),
                "list(list_item(paragraph(a) list(list_item(paragraph(b)))) \
                 list_item(paragraph(c)))",
            );

            check(
                &format!("a:: b\n{run}c:: d\n"),
                "list(list_item(paragraph(b)) list_item(paragraph(d)))",
            );
        }
    }

    #[test]
    fn above_a_delimited_block() {
        check(
            "* a\n+\n+\n----\nx\n----\n",
            "list(list_item(paragraph(a))) listing(x)",
        );
    }

    #[test]
    fn above_text() {
        for run in ["+\n+\n", "+\n+\n+\n", "+\n+\n+\n+\n"] {
            check(
                &format!("* a\n{run}para\n"),
                "list(list_item(paragraph(a) paragraph(+\npara)))",
            );
        }
    }

    #[test]
    fn a_later_continuation_is_text_too() {
        check(
            "* a\n+\n+\npara\n+\nmore\n",
            "list(list_item(paragraph(a) paragraph(+\npara) paragraph(+\nmore)))",
        );

        check(
            "* a\n+\n+\npara\n+\n* b\n",
            "list(list_item(paragraph(a) paragraph(+\npara)) list_item(paragraph(b)))",
        );
    }

    #[test]
    fn below_an_attached_block() {
        check(
            "* a\n+\n----\nx\n----\n+\n+\n* b\n",
            "list(list_item(paragraph(a) listing(x)) list_item(paragraph(b)))",
        );
    }
}

/// A block attribute line above an item of a list nested in a description list
/// decorates nothing, as in any other list (issue #1835, item 5).
mod attribute_line_in_a_list_nested_in_a_description_list {
    use super::check_with_ids;

    #[test]
    fn above_a_sibling_item() {
        for line in ["[#i1.r1]", "[[i1]]", "[#i1]\n[.r1]"] {
            check_with_ids(
                &format!("t:: d\n* a\n{line}\n* b\n"),
                "list(list_item(paragraph(d) \
                 list(list_item(paragraph(a)) list_item(paragraph(b)))))",
            );
        }

        check_with_ids(
            "t::\n. a\n[.r1]\n. b\n",
            "list(list_item(list(list_item(paragraph(a)) list_item(paragraph(b)))))",
        );
    }

    #[test]
    fn above_an_item_of_an_enclosing_list() {
        check_with_ids(
            "t:: d\n* a\n** b\n[.r]\n* c\n",
            "list(list_item(paragraph(d) \
             list(list_item(paragraph(a) list(list_item(paragraph(b)))) \
             list_item(paragraph(c)))))",
        );
    }

    #[test]
    fn registers_no_id() {
        let doc = crate::Parser::default().parse("t:: d\n* a\n[#i]\n* b\n\n<<i>>\n");
        assert!(!doc.catalog().contains_id("i"));
    }

    #[test]
    fn above_a_title_ends_the_lists() {
        check_with_ids(
            "t:: d\n* a\n[.r]\n.T\n* b\n",
            "list(list_item(paragraph(d) list(list_item(paragraph(a))))) \
             list.r[T](list_item(paragraph(b)))",
        );
    }

    #[test]
    fn above_a_term_starts_a_new_list() {
        check_with_ids(
            "t:: d\n* a\n[.r]\nu:: b\n",
            "list(list_item(paragraph(d) list(list_item(paragraph(a))))) \
             list.r(list_item(paragraph(b)))",
        );
    }
}

/// An indented paragraph with a style, attached to an item of a description
/// list, ends at the next term (issue #1835, item 8).
mod styled_indented_paragraph_in_a_description_list {
    use super::check;
    use crate::{Parser, blocks::FindBlocks};

    #[test]
    fn ends_at_the_next_term() {
        for style in ["normal", "example", "quote", "NOTE"] {
            let doc = Parser::default().parse(&format!("a:: b\n+\n[{style}]\n c\nd:: e\n"));
            let list = doc.child_blocks().next().unwrap();
            assert_eq!(list.child_blocks().count(), 2, "style: {style}");
        }

        check(
            "a:: b\n+\n[normal]\n  c\n d:: e\n",
            "list(list_item(paragraph(b) paragraph(c)) list_item(paragraph(e)))",
        );
    }

    #[test]
    fn not_at_a_term_of_another_list() {
        check(
            "a:: b\n+\n[normal]\n c\nd::: e\n",
            "list(list_item(paragraph(b) paragraph( c\nd::: e)))",
        );
    }

    #[test]
    fn at_a_term_of_an_enclosing_list() {
        check(
            "a:: b\nc::: d\n+\n[normal]\n x\ny:: z\n",
            "list(list_item(paragraph(b) list(list_item(paragraph(d) paragraph(x)))) \
             list_item(paragraph(z)))",
        );
    }
}

/// How the text around a checkbox is read (issue #1835, items 6 and 10).
mod checkbox {
    use super::check;
    use crate::{
        Parser,
        blocks::{Block, FindBlocks},
    };

    /// Returns the checkbox state of each item of the first list in `source`,
    /// or in its first section.
    fn checkboxes(source: &str) -> Vec<Option<bool>> {
        let doc = Parser::default().parse(source);
        let mut block = doc.child_blocks().next().unwrap();
        if matches!(block, Block::Section(_)) {
            block = block.child_blocks().next().unwrap();
        }

        let Block::List(list) = block else {
            panic!("expected a list, got {block:?}");
        };
        let boxes: Vec<_> = list
            .child_blocks()
            .map(|item| item.as_list_item().unwrap().checkbox())
            .collect();

        assert_eq!(list.is_checklist(), boxes.iter().any(Option::is_some));
        boxes
    }

    #[test]
    fn is_text_in_a_bibliography() {
        check(
            "[bibliography]\n* [x] a\n* [ ] b\n",
            "list(list_item(paragraph([x] a)) list_item(paragraph([ ] b)))",
        );

        assert_eq!(
            checkboxes("[bibliography]\n* [x] a\n* [ ] b\n"),
            [None, None]
        );

        assert_eq!(checkboxes("[bibliography]\n== B\n\n* [x] a\n"), [None]);
    }

    #[test]
    fn is_kept_if_the_style_is_not_the_lists_own() {
        assert_eq!(checkboxes("[style=bibliography]\n* [x] a\n"), [Some(true)]);

        assert_eq!(
            checkboxes("[bibliography]\n== B\n\n[square]\n* [ ] a\n"),
            [Some(false)]
        );
    }

    #[test]
    fn keeps_further_spaces() {
        check(
            "* [ ]    todo\n* [x] \t tab\n",
            "list(list_item(paragraph(   todo)) list_item(paragraph(\t tab)))",
        );

        check(
            "* [ ]    todo\n  more\n",
            "list(list_item(paragraph(   todo\nmore)))",
        );
    }
}

/// Block attribute lines and attribute entries among list continuations, in
/// which a continuation directly below another one is text (issue #1850).
mod metadata_among_continuations {
    use super::check_with_ids;
    use crate::tests::prelude::*;

    #[test]
    fn two_continuations_below_an_attribute_line() {
        for run in ["+\n[.r]\n+\n+", "+\n[.r]\n+\n+\n+"] {
            check_with_ids(
                &format!("* a\n{run}\npara\n"),
                "list(list_item(paragraph(a) paragraph.r(+\npara)))",
            );
        }

        // Nothing attaches the attribute line itself.
        check_with_ids(
            "* a\n+\nb\n[.r]\n+\n+\npara\n",
            "list(list_item(paragraph(a) paragraph(b) paragraph.r(+\npara)))",
        );
    }

    #[test]
    fn continuation_below_text_and_an_attribute_line() {
        // Below two adjacent continuations, every later one is text too.
        check_with_ids(
            "* a\n+\n+\n[.r]\n+\npara\n",
            "list(list_item(paragraph(a) paragraph(+) paragraph.r(+\npara)))",
        );

        check_with_ids(
            "* a\n+\n+\n[.r]\n:x: y\n+\npara {x}\n",
            "list(list_item(paragraph(a) paragraph(+) paragraph.r(+\npara y)))",
        );
    }

    #[test]
    fn attribute_entry_above_an_item() {
        // The attribute line decorates nothing, but the entry takes effect.
        for run in [
            "[.r]\n:x: y",
            "[.r]\n:x: y\n+",
            "[.r]\n:x: y\n[.s]",
            "[.r]\n:x: y\n.T\n:z: z",
        ] {
            check_with_ids(
                &format!("* a\n+\n{run}\n* b {{x}}\n"),
                "list(list_item(paragraph(a)) list_item(paragraph(b y)))",
            );
        }
    }

    #[test]
    fn last_continuation_is_dropped() {
        for run in ["+\n[.r]\n+\n+", "+\n[.r]\n+\n+\n+"] {
            check_with_ids(
                &format!("* a\n{run}\n* b\n"),
                "list(list_item(paragraph(a)) list_item(paragraph(b)))",
            );
        }

        check_with_ids(
            "* a\n+\n+\n[.r]\n:x: y\n+\n* b {x}\n",
            "list(list_item(paragraph(a) paragraph(+)) list_item(paragraph(b y)))",
        );
    }

    #[test]
    fn delimited_block_ends_the_list_below_text() {
        for run in ["+\n+\n[.r]\n+", "+\n+\n[.r]\n:x: y"] {
            check_with_ids(
                &format!("* a\n{run}\n----\nb\n----\n"),
                "list(list_item(paragraph(a) paragraph(+))) listing(b)",
            );
        }

        // A single continuation attaches the block.
        check_with_ids(
            "* a\n+\nb\n[.r]\n:x: y\n+\n----\nc\n----\n",
            "list(list_item(paragraph(a) paragraph(b) listing.r(c)))",
        );
    }

    #[test]
    fn list_below_a_paragraph_attached_below_an_attribute_line() {
        // No list continuation is above the attribute line, so the paragraph
        // ends at any list item.
        for (run, text) in [
            ("[.r]\n+\npara", "para"),
            ("[.r]\n:x: y\n+\npara", "para"),
            ("[.r]\n+\n+", "+"),
        ] {
            check_with_ids(
                &format!("* a\n+\nb\n{run}\n. n\n"),
                &format!(
                    "list(list_item(paragraph(a) paragraph(b) paragraph.r({text}) \
                     list(list_item(paragraph(n)))))"
                ),
            );
        }

        // Below a list continuation, the marker line is text.
        check_with_ids(
            "* a\n+\n[.r]\npara\n. n\n",
            "list(list_item(paragraph(a) paragraph.r(para\n. n)))",
        );
    }

    #[test]
    fn comment_below_an_attribute_line_and_a_continuation() {
        // The comment uses up the continuation, so the block ends the list.
        for run in ["[.r]\n+", "[.r]\n:x: y\n+"] {
            check_with_ids(
                &format!("* a\n+\nb\n{run}\n// c\n====\nq\n====\n"),
                "list(list_item(paragraph(a) paragraph(b))) example(paragraph(q))",
            );
        }
    }

    #[test]
    fn delimited_block_in_the_lines_below_a_literal_paragraph() {
        check_with_ids(
            "* a\n\n lit\n[.r]\n:x: y\n====\nq\n====\n",
            "list(list_item(paragraph(a) literal(lit) example.r(paragraph(q))))",
        );
    }

    #[test]
    fn counts_a_dropped_attribute_line_once() {
        let doc = Parser::default().parse("* a\n+\n[.r{counter:n}]\n:x: y\n* b\n\nn is {n}\n");

        assert_eq!(
            rendered_paragraphs(&doc).last().map(String::as_str),
            Some("n is 1")
        );
    }
}

mod macro_or_break_below_a_block_style_line {
    use super::check;
    use crate::tests::prelude::*;

    #[test]
    fn is_text() {
        for line in [
            "image::x.png[]",
            "video::x.mp4[]",
            "audio::x.mp3[]",
            "toc::[]",
            "'''",
            "---",
        ] {
            check(
                &format!("* a\n[NOTE]\n{line}\n* b\n"),
                &format!(
                    "list(list_item(paragraph(a) admonition({line})) list_item(paragraph(b)))"
                ),
            );
        }
    }

    #[test]
    fn is_text_whatever_the_style_and_the_list() {
        check(
            "* a\n[quote]\nimage::x.png[]\nmore\n",
            "list(list_item(paragraph(a) quote(image::x.png[]\nmore)))",
        );
        check(
            ". a\n[example]\n'''\n",
            "list(list_item(paragraph(a) paragraph(''')))",
        );
        check(
            "* a\n** b\n[sidebar]\ntoc::[]\n",
            "list(list_item(paragraph(a) list(list_item(paragraph(b) paragraph(toc::[])))))",
        );
    }

    #[test]
    fn is_text_past_other_lines() {
        check(
            "* a\n// c\n[NOTE]\n[.r]\n// d\nimage::x.png[]\n",
            "list(list_item(paragraph(a) admonition(image::x.png[])))",
        );
    }

    #[test]
    fn is_not_text_if_attached() {
        // The language documentation says that a list continuation attaches a
        // block macro. Asciidoctor agrees only if it is above the style line.
        for source in [
            "* a\n+\n[NOTE]\nimage::x.png[]\n",
            "* a\n[NOTE]\n+\nimage::x.png[]\n",
        ] {
            check(source, "list(list_item(paragraph(a) image()))");
        }
    }

    #[test]
    fn is_not_text_below_the_first_block() {
        check(
            "* a\n[NOTE]\nimage::x.png[]\n[NOTE]\n'''\n",
            "list(list_item(paragraph(a) admonition(image::x.png[]) thematic_break()))",
        );
    }

    #[test]
    fn is_not_text_in_a_description_list() {
        check(
            "a:: b\n[NOTE]\nimage::x.png[]\n",
            "list(list_item(paragraph(b))) image()",
        );
    }

    #[test]
    fn unknown_block_macro_is_not_reported() {
        let doc = Parser::default().parse("* a\n[NOTE]\nfoo::bar[]\n");
        assert_eq!(doc.warnings().count(), 0);
    }
}
