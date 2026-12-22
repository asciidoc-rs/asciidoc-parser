//! Deciding where a list item or paragraph ends means looking ahead at the
//! lines that follow it: a description list term, or the title and attribute
//! list of the next block. Those lines are parsed again, and kept, once they
//! are reached, so the look-ahead must leave no trace: a `{counter:…}`
//! advances once, a footnote is registered once, and a warning is reported
//! once, wherever the block is (issue #1497). The expected results come from
//! Asciidoctor 2.0.26.

use crate::{
    Document, Parser,
    blocks::{Block, FindBlocks, IsBlock, ListItemMarker},
    warnings::WarningKind,
};

/// Describes each block of `doc`, in document order, as `kind: text` lines:
/// its ID and title (if any), then a description list term or the text of a
/// paragraph.
fn describe(doc: &Document) -> Vec<String> {
    let mut lines = vec![];

    for block in doc.descendant_blocks() {
        if let Some(id) = block.id() {
            lines.push(format!("id: {id}"));
        }

        if let Some(title) = block.title() {
            lines.push(format!("title: {title}"));
        }

        match block {
            Block::ListItem(item) => {
                if let ListItemMarker::DefinedTerm { term, .. } = item.list_item_marker() {
                    lines.push(format!("term: {}", term.rendered()));
                }
            }
            Block::Simple(simple) => {
                lines.push(format!("text: {}", simple.content().rendered()));
            }
            _ => {}
        }
    }

    lines
}

/// Parses `source` and describes its blocks (see [`describe`]).
fn parse_and_describe(source: &str) -> Vec<String> {
    describe(&Parser::default().parse(source))
}

/// Returns the IDs of the blocks of `source`, in document order.
fn ids(source: &str) -> Vec<String> {
    Parser::default()
        .parse(source)
        .descendant_blocks()
        .filter_map(|block| block.id().map(str::to_owned))
        .collect()
}

/// Returns the IDs in the catalog of `source`, sorted.
///
/// Unlike [`ids`], this includes an ID that no block carries, such as one that
/// decorates the text that a list item folds into its own.
fn cataloged_ids(source: &str) -> Vec<String> {
    let doc = Parser::default().parse(source);
    let mut ids: Vec<String> = doc.catalog().ids().map(str::to_owned).collect();
    ids.sort_unstable();
    ids
}

/// Returns the footnotes of `source` as `index: text` lines.
fn footnotes(source: &str) -> Vec<String> {
    Parser::default()
        .parse(source)
        .catalog()
        .footnotes()
        .iter()
        .map(|footnote| format!("{}: {}", footnote.index, footnote.text))
        .collect()
}

/// The kinds of the warnings `doc` reports, in order.
fn warning_kinds(doc: &Document) -> Vec<WarningKind> {
    doc.warnings().map(|warning| warning.kind.clone()).collect()
}

mod description_list_term {
    use super::*;

    #[test]
    fn leading_anchor_in_adjacent_terms() {
        // Each term's leading anchor is registered once, with its reference
        // text, though the first term is also read by the look-ahead that
        // finds where the first item ends. That look-ahead resolves only the
        // term's attribute references, so the kept parse is the one that
        // registers the anchor.
        let doc = Parser::default()
            .parse("[[a,Alpha]]First:: One.\n[[b]]Second:: Two.\n\nSee <<Alpha>> and <<b>>.");

        assert!(doc.warnings().next().is_none());
        assert_eq!(doc.catalog().resolve_id("Alpha"), Some("a"));

        assert_eq!(
            describe(&doc),
            [
                "term: <a id=\"a\"></a>First",
                "text: One.",
                "term: <a id=\"b\"></a>Second",
                "text: Two.",
                "text: See <a href=\"#a\">Alpha</a> and <a href=\"#b\">Second</a>.",
            ]
        );
    }

    #[test]
    fn counter_in_adjacent_terms() {
        assert_eq!(
            parse_and_describe(
                "step {counter:n}:: First.\nstep {counter:n}:: Second.\n\nNext is {counter:n}."
            ),
            [
                "term: step 1",
                "text: First.",
                "term: step 2",
                "text: Second.",
                "text: Next is 3.",
            ]
        );
    }

    #[test]
    fn counter_in_blank_separated_terms() {
        assert_eq!(
            parse_and_describe(
                "step {counter:n}:: First.\n\nstep {counter:n}:: Second.\n\nNext is {counter:n}."
            ),
            [
                "term: step 1",
                "text: First.",
                "term: step 2",
                "text: Second.",
                "text: Next is 3.",
            ]
        );
    }

    #[test]
    fn counter_in_term_that_looks_like_a_blockquote() {
        // A Markdown-style blockquote first checks whether its line is a
        // description list term instead.
        assert_eq!(
            parse_and_describe("> step {counter:n}:: First.\n\nNext is {counter:n}."),
            ["term: &gt; step 1", "text: First.", "text: Next is 2."]
        );
    }

    #[test]
    fn missing_attribute_in_terms_is_reported_once_per_term() {
        let doc = Parser::default()
            .parse(":attribute-missing: warn\n\nstep {missing}:: First.\nstep {missing}:: Second.");

        let warnings: Vec<_> = doc.warnings().map(|warning| &warning.kind).collect();

        assert_eq!(
            warnings,
            [
                &WarningKind::SkippingReferenceToMissingAttribute {
                    name: "missing".to_owned()
                },
                &WarningKind::SkippingReferenceToMissingAttribute {
                    name: "missing".to_owned()
                },
            ]
        );
    }
}

mod block_metadata {
    use super::*;

    #[test]
    fn title_outside_a_list() {
        assert_eq!(
            parse_and_describe(".Title {counter:n}\nBody.\n\nNext is {counter:n}."),
            ["title: Title 1", "text: Body.", "text: Next is 2."]
        );
    }

    #[test]
    fn title_attached_to_a_list_item() {
        assert_eq!(
            parse_and_describe("* item\n+\n.Title {counter:n}\nBody.\n\nNext is {counter:n}."),
            [
                "text: item",
                "title: Title 1",
                "text: Body.",
                "text: Next is 2.",
            ]
        );
    }

    #[test]
    fn title_after_a_deeply_nested_list() {
        assert_eq!(
            parse_and_describe(
                "* one\n** two\n*** three\n\n.Title {counter:n}\nBody.\n\nNext is {counter:n}."
            ),
            [
                "text: one",
                "text: two",
                "text: three",
                "title: Title 1",
                "text: Body.",
                "text: Next is 2.",
            ]
        );
    }

    #[test]
    fn attribute_list_attached_to_a_list_item() {
        assert_eq!(
            parse_and_describe("* item\n+\n[#id-{counter:n}]\nBody.\n\n[#id-{counter:n}]\nBody."),
            [
                "text: item",
                "id: id-1",
                "text: Body.",
                "id: id-2",
                "text: Body.",
            ]
        );
    }

    #[test]
    fn footnote_in_title_attached_to_a_list_item() {
        assert_eq!(
            footnotes("* item\n+\n.Title footnote:[one]\nBody.footnote:[two]"),
            ["1: one", "2: two"]
        );
    }

    #[test]
    fn anchor_in_title_attached_to_a_list_item_is_not_registered() {
        // A block title is never scanned for an inline anchor, by the
        // look-ahead or by the kept parse: the anchor renders, and the
        // reference to it is reported, once, as a possible invalid one.
        let doc = Parser::default().parse("* item\n+\n.Title [[a]]anchor\nBody.\n\nSee <<a>>.");

        assert_eq!(
            warning_kinds(&doc),
            [WarningKind::PossibleInvalidReference {
                target: "a".to_owned()
            }]
        );

        assert!(!doc.catalog().contains_id("a"));

        assert_eq!(
            describe(&doc),
            [
                "text: item",
                "title: Title <a id=\"a\"></a>anchor",
                "text: Body.",
                "text: See <a href=\"#a\">[a]</a>.",
            ]
        );
    }

    #[test]
    fn anchor_in_single_quoted_title_attribute_is_not_registered() {
        // A single-quoted attribute value is substituted when the attribute
        // list is parsed, by the look-ahead as well as the kept parse, and
        // neither registers the anchor in it.
        let doc =
            Parser::default().parse("* item\n+\n[title='Title [[a]]anchor']\nBody.\n\nSee <<a>>.");

        assert_eq!(
            warning_kinds(&doc),
            [WarningKind::PossibleInvalidReference {
                target: "a".to_owned()
            }]
        );

        assert!(!doc.catalog().contains_id("a"));

        assert_eq!(
            describe(&doc),
            [
                "text: item",
                "title: Title <a id=\"a\"></a>anchor",
                "text: Body.",
                "text: See <a href=\"#a\">[a]</a>.",
            ]
        );
    }

    #[test]
    fn anchor_with_reftext_in_single_quoted_title_attribute_is_not_registered() {
        let doc = Parser::default().parse("* item\n+\n[title='Title [[a,Alpha]]anchor']\nBody.");

        assert!(doc.warnings().next().is_none());
        assert_eq!(doc.catalog().resolve_id("Alpha"), None);
    }

    #[test]
    fn missing_attribute_in_title_attached_to_a_list_item_is_reported_once() {
        let doc = Parser::default()
            .parse(":attribute-missing: warn\n\n* item\n+\n.Title {missing}\nBody.");

        let warnings: Vec<_> = doc.warnings().map(|warning| &warning.kind).collect();

        assert_eq!(
            warnings,
            [&WarningKind::SkippingReferenceToMissingAttribute {
                name: "missing".to_owned()
            }]
        );
    }
}

/// Metadata that a look-ahead finds above a later list item or a nested list
/// is parsed again where it decorates the nested list, or where the item above
/// drops it, so it is still evaluated exactly once.
///
/// These compare IDs only. Asciidoctor evaluates a block attribute line while
/// parsing, but substitutes paragraph text (and the title of a list item's
/// principal text) while converting, so counters in the two don't share one
/// sequence there.
mod kept_after_look_ahead {
    use super::*;

    #[test]
    fn list_item_attribute_list() {
        // An attribute list above a list item that isn't the first is the last
        // line of the item above it, so it decorates nothing. Asciidoctor still
        // evaluates it, though, so the next ID is `j-2`.
        assert_eq!(
            ids("* a\n[#i-{counter:n}]\n* b\n\n[#j-{counter:n}]\nNext."),
            ["j-2"]
        );

        // The same goes for one that a list continuation attaches.
        assert_eq!(
            ids("* a\n+\n[#i-{counter:n}]\n* b\n\n[#j-{counter:n}]\nNext."),
            ["j-2"]
        );
    }

    #[test]
    fn list_item_title() {
        assert_eq!(
            parse_and_describe(".L {counter:n}\n* a\n.T {counter:n}\n* b\n\nNext is {counter:n}."),
            ["title: L 1", "text: a\n.T 2", "text: b", "text: Next is 3."]
        );
    }

    #[test]
    fn nested_list_attribute_list() {
        assert_eq!(
            ids("* a\n[#x-{counter:n}]\n** b\n\n[#y-{counter:n}]\nNext."),
            ["x-1", "y-2"]
        );
    }

    #[test]
    fn nested_list_attribute_list_before_blank_line() {
        assert_eq!(
            ids("* a\n[#x-{counter:n}]\n\n** b\n\n[#y-{counter:n}]\nNext."),
            ["x-1", "y-2"]
        );
    }
}

/// A marker with no text after it doesn't start a list item, so nothing of
/// the attempt to parse one (including the metadata above it) is kept. The
/// lines are parsed again as whatever they turn out to be.
mod item_not_kept {
    use super::*;

    // The marker line is text that the item above folds into its own, and the
    // metadata above it, which decorates that text, is cataloged but carried by
    // no block.

    #[test]
    fn list_item() {
        let source = ". a\n[#x-{counter:n}]\n. \n\n[#y-{counter:n}]\nNext.";
        assert_eq!(ids(source), ["y-2"]);
        assert_eq!(cataloged_ids(source), ["x-1", "y-2"]);
    }

    #[test]
    fn nested_list() {
        let source = "* a\n[#x-{counter:n}]\n** \n\n[#y-{counter:n}]\nNext.";
        assert_eq!(ids(source), ["y-2"]);
        assert_eq!(cataloged_ids(source), ["x-1", "y-2"]);
    }

    #[test]
    fn nested_list_after_blank_line() {
        // With no list below them, the blank lines end the item, which drops
        // the metadata above them (see `dropped`).
        assert_eq!(
            ids("* a\n[#x-{counter:n}]\n\n** \n\n[#y-{counter:n}]\nNext."),
            ["y-2"]
        );
    }
}

/// Metadata that decorates nothing and is dropped is still evaluated, once, as
/// in Asciidoctor, which evaluates an attribute line as it reads it.
mod dropped {
    use super::*;

    #[test]
    fn list_item_metadata_above_a_blank_line() {
        assert_eq!(
            ids("* a\n[#x-{counter:n}]\n\n[#y-{counter:n}]\nNext."),
            ["y-2"]
        );
    }

    #[test]
    fn list_item_title_above_a_blank_line() {
        // A dropped title is not substituted, so its footnote is not
        // registered.
        assert_eq!(
            footnotes("* a\n+\n----\nx\n----\n.T footnote:[one]\n\ntext footnote:[two]\n"),
            ["1: two"]
        );
    }
}
