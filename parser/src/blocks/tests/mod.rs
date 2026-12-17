//! This module contains tests related to each of the cases of the `Block` enum.
//! Many of these tests are repeated from the tests for the individual block
//! types.

#![allow(clippy::indexing_slicing)]
#![allow(clippy::panic)]
#![allow(clippy::unwrap_used)]

mod attached_paragraph;
mod attribute_entry_after_metadata;
mod r#break;
mod compound_delimited;
mod look_ahead_side_effects;
mod media;
mod raw_delimited;
mod section;
mod simple;
mod table;
mod toc;

mod content_model {
    use crate::blocks::ContentModel;

    #[test]
    fn impl_copy() {
        // Silly test to mark the #[derive(...)] line as covered.
        let c1 = ContentModel::Simple;
        let c2 = c1;
        assert_eq!(c1, c2);
    }
}

mod impl_debug {
    use crate::{Parser, blocks::Block, span::Span};

    #[test]
    fn simple() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("This is a simple paragraph."), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        let debug_output = format!("{:?}", mi.item);
        assert!(debug_output.starts_with("Block::Simple"));
    }

    #[test]
    fn media() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("image::example.png[]"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        let debug_output = format!("{:?}", mi.item);
        assert!(debug_output.starts_with("Block::Media"));
    }

    #[test]
    fn section() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("== Section Title\n"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        let debug_output = format!("{:?}", mi.item);
        assert!(debug_output.starts_with("Block::Section"));
    }

    #[test]
    fn raw_delimited() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("----\ncode\n----"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        let debug_output = format!("{:?}", mi.item);
        assert!(debug_output.starts_with("Block::RawDelimited"));
    }

    #[test]
    fn compound_delimited() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("****\nSidebar content\n****"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        let debug_output = format!("{:?}", mi.item);
        assert!(debug_output.starts_with("Block::CompoundDelimited"));
    }

    #[test]
    fn document_attribute() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new(":author: John Doe"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        let debug_output = format!("{:?}", mi.item);
        assert!(debug_output.starts_with("Block::DocumentAttribute"));
    }

    #[test]
    fn r#break() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("'''"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        let debug_output = format!("{:?}", mi.item);
        assert!(debug_output.starts_with("Block::Break"));
    }

    #[test]
    fn toc() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("toc::[]"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        let debug_output = format!("{:?}", mi.item);
        assert!(debug_output.starts_with("Block::Toc"));
    }
}

mod as_list_item {
    use crate::{blocks::Block, span::Span, tests::prelude::*};

    #[test]
    fn returns_some_for_list_item() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("* item one"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        // The parsed block is a List; its first nested block is a ListItem.
        let list_items: Vec<_> = mi.item.child_blocks().collect();
        assert!(list_items[0].as_list_item().is_some());
    }

    #[test]
    fn returns_none_for_non_list_item() {
        let mut parser = Parser::default();
        let mi = Block::parse(Span::new("Just a paragraph."), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        // A simple paragraph block is not a ListItem.
        assert!(mi.item.as_list_item().is_none());
    }
}

mod caption_and_number {
    use crate::{
        blocks::{Block, IsBlock},
        span::Span,
        tests::prelude::*,
    };

    /// Parses `input` as a single block, ignoring any warnings.
    fn parse_block(input: &'static str) -> Block<'static> {
        let mut parser = Parser::default();
        Block::parse(Span::new(input), &mut parser)
            .item
            .unwrap()
            .item
    }

    #[test]
    fn non_captionable_blocks_have_no_caption_or_number() {
        // Every `Block` variant that is not a captionable context reports no
        // caption and no number, exercising the `Block` delegation arms and the
        // default `IsBlock::caption`/`IsBlock::number` implementations.
        let inputs = [
            "a paragraph.",           // Simple
            "image::example.png[]",   // Media
            "== Section\n",           // Section
            "----\ncode\n----",       // RawDelimited (listing)
            "--\nopen\n--",           // CompoundDelimited (open)
            "****\nsidebar\n****",    // CompoundDelimited (sidebar)
            "NOTE: an admonition.",   // Admonition
            "[quote]\n____\nq\n____", // Quote
            "* item",                 // List
            "'''",                    // Break
            "toc::[]",                // Toc
            ":author: Jane",          // DocumentAttribute
        ];

        for input in inputs {
            let block = parse_block(input);
            assert!(block.caption().is_none(), "caption for {input:?}");
            assert!(block.number().is_none(), "number for {input:?}");
        }

        // A ListItem (reached only as a nested block of a List).
        let list = parse_block("* item one");
        let mut saw_list_item = false;
        for item in list.child_blocks() {
            assert!(matches!(item, Block::ListItem(_)));
            assert!(item.caption().is_none());
            assert!(item.number().is_none());
            saw_list_item = true;
        }
        assert!(saw_list_item);

        // An untitled table is captionable but, lacking a title, is unnumbered.
        let table = parse_block("|===\n|a\n|===");
        assert!(table.caption().is_none());
        assert!(table.number().is_none());

        // A Preamble (synthesized for content that precedes the first section).
        let doc = Parser::default().parse("= Title\n\nintro paragraph.\n\n== Section\n\nbody.");
        let preamble = doc.child_blocks().next().unwrap();
        assert!(matches!(preamble, Block::Preamble(_)));
        assert!(preamble.caption().is_none());
        assert!(preamble.number().is_none());
    }

    #[test]
    fn captionable_blocks_expose_caption_and_number_via_block_enum() {
        // A titled example and a titled table surface their caption prefix and
        // number through the `Block` enum's delegation.
        let example = parse_block(".Onomatopoeia\n====\nbody.\n====");
        assert_eq!(example.caption(), Some("Example 1. "));
        assert_eq!(example.number(), Some(1));

        let table = parse_block(".A table\n|===\n|a\n|===");
        assert_eq!(table.caption(), Some("Table 1. "));
        assert_eq!(table.number(), Some(1));
    }

    #[test]
    fn literal_styled_block_in_list_item_is_reparsed() {
        // A `[literal]`-styled block attached to a list item is skipped by the
        // speculative simple-block parse (because it is literal) and re-parsed
        // through the list-item path. It carries no caption or number.
        let doc = Parser::default().parse("* item\n+\n[literal]\nliteral text\n");

        let list = doc.child_blocks().next().unwrap();
        let item = list.child_blocks().next().unwrap();

        // The literal block is attached to the list item and renders verbatim.
        let literal = item
            .child_blocks()
            .find(|b| b.declared_style() == Some("literal"))
            .unwrap();

        assert_eq!(literal.rendered_html_content(), Some("literal text"));
        assert!(literal.caption().is_none());
        assert!(literal.number().is_none());
    }
}

mod error_cases {
    use std::ops::Deref;

    use crate::{
        blocks::{ContentModel, IsBlock, ListType, metadata::BlockMetadata},
        tests::prelude::*,
        warnings::MatchAndWarnings,
    };

    #[test]
    fn title_line_separated_from_block_by_blank_line_attaches() {
        // Regression test for issue #664: a block title (`.title`) separated
        // from its block by a blank line attaches to the following block,
        // matching Asciidoctor (which tolerates the intervening blank line).
        // The title line is *not* demoted to a standalone paragraph and no
        // spurious `MissingBlockAfterTitleOrAttributeList` warning is emitted.
        let mut parser = Parser::default();
        let mut warnings: Vec<crate::warnings::Warning<'_>> = vec![];

        let mi = crate::blocks::SectionBlock::parse(
            &BlockMetadata::new("=== Section Title\n\nabc\n\n.ancestor section== Section 2\n\ndef"),
            &mut parser,
            &mut warnings,
        )
        .unwrap();

        let item = &mi.item;

        assert_eq!(item.content_model(), ContentModel::Compound);
        assert_eq!(item.raw_context().deref(), "section");
        assert_eq!(item.resolved_context().deref(), "section");
        assert!(item.declared_style().is_none());
        assert_eq!(item.id().unwrap(), "_section_title");
        assert!(item.roles().is_empty());
        assert!(item.options().is_empty());
        assert!(item.title_source().is_none());
        assert!(item.title().is_none());
        assert!(item.anchor().is_none());
        assert!(item.anchor_reftext().is_none());
        assert!(item.attrlist().is_none());
        assert_eq!(item.substitution_group(), SubstitutionGroup::Normal);

        assert_eq!(
            mi.item,
            SectionBlock {
                level: 2,
                section_title: Content {
                    original: Span {
                        data: "Section Title",
                        line: 1,
                        col: 5,
                        offset: 4,
                    },
                    rendered: "Section Title",
                },
                blocks: &[
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 19,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 19,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    }),
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "def",
                                line: 7,
                                col: 1,
                                offset: 55,
                            },
                            rendered: "def",
                        },
                        source: Span {
                            data: ".ancestor section== Section 2\n\ndef",
                            line: 5,
                            col: 1,
                            offset: 24,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: Some(Span {
                            data: "ancestor section== Section 2",
                            line: 5,
                            col: 2,
                            offset: 25,
                        }),
                        title: Some("ancestor section== Section 2"),
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    },),
                ],
                source: Span {
                    data: "=== Section Title\n\nabc\n\n.ancestor section== Section 2\n\ndef",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
                section_type: SectionType::Normal,
                section_id: Some("_section_title"),
                caption: None,
                section_number: None,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 7,
                col: 4,
                offset: 58
            }
        );

        assert!(warnings.is_empty());
    }

    #[test]
    fn attribute_list_separated_from_block_by_blank_line_attaches() {
        // Issue #664 (generalized): the blank-line tolerance applies to any
        // block metadata, not just titles. A block attribute list separated
        // from its block by a blank line attaches to the following block (its
        // role is applied here) rather than dangling with a warning.
        let doc = Parser::default().parse("[.myrole]\n\ndef");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].roles(), vec!["myrole"]);
        assert_eq!(blocks[0].rendered_html_content(), Some("def"));
        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn multiple_blank_lines_between_title_and_block_are_tolerated() {
        // More than one blank line between the metadata and its block is also
        // tolerated, matching Asciidoctor's `skip_blank_lines`.
        let doc = Parser::default().parse(".My Title\n\n\ndef");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].title(), Some("My Title"));
        assert_eq!(blocks[0].rendered_html_content(), Some("def"));
        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn title_with_only_blank_lines_after_still_warns() {
        // A title followed by nothing but blank lines has no block to attach
        // to, so the `MissingBlockAfterTitleOrAttributeList` warning
        // still fires and the title line is demoted to paragraph
        // content.
        let doc = Parser::default().parse(".My Title\n\n");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].title().is_none());
        assert_eq!(
            doc.warnings()
                .map(|w| w.warning.clone())
                .collect::<Vec<_>>(),
            vec![WarningType::MissingBlockAfterTitleOrAttributeList]
        );
    }

    #[test]
    fn missing_close_brace_on_attrlist() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("[incomplete attrlist\n=== Section Title (except it isn't)\n\nabc\n"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(mi.item.content_model(), ContentModel::Simple);
        assert_eq!(mi.item.raw_context().deref(), "paragraph");
        assert_eq!(mi.item.resolved_context().deref(), "paragraph");
        assert!(mi.item.declared_style().is_none());
        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

        assert_eq!(
            mi.item,
            Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "[incomplete attrlist\n=== Section Title (except it isn't)",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    rendered: "[incomplete attrlist\n=== Section Title (except it isn&#8217;t)",
                },
                source: Span {
                    data: "[incomplete attrlist\n=== Section Title (except it isn't)",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                style: SimpleBlockStyle::Paragraph,
                title_source: None,
                title: None,
                caption: None,
                number: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            },)
        );

        assert_eq!(
            mi.after,
            Span {
                data: "abc\n",
                line: 4,
                col: 1,
                offset: 58
            }
        );
    }

    #[test]
    fn attrlist_warning_carried_forward() {
        let mut parser = Parser::default();

        let MatchAndWarnings { item: mi, warnings } = crate::blocks::Block::parse(
            crate::Span::new(
                "[alt=\"Sunset\"width=300]\n=== Section Title (except it isn't)\n\nabc\n",
            ),
            &mut parser,
        );

        let mi = mi.unwrap();

        assert_eq!(mi.item.content_model(), ContentModel::Compound);
        assert_eq!(mi.item.raw_context().deref(), "section");
        assert_eq!(mi.item.resolved_context().deref(), "section");
        assert!(mi.item.declared_style().is_none());
        assert_eq!(mi.item.id().unwrap(), "_section_title_except_it_isnt");
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

        assert_eq!(
            mi.item.attrlist().unwrap(),
            Attrlist {
                attributes: &[ElementAttribute {
                    name: Some("alt"),
                    shorthand_items: &[],
                    value: "Sunset"
                },],
                anchor: None,
                source: Span {
                    data: "alt=\"Sunset\"width=300",
                    line: 1,
                    col: 2,
                    offset: 1,
                },
            }
        );

        assert_eq!(
            mi.item,
            Block::Section(SectionBlock {
                level: 2,
                section_title: Content {
                    original: Span {
                        data: "Section Title (except it isn't)",
                        line: 2,
                        col: 5,
                        offset: 28,
                    },
                    rendered: "Section Title (except it isn&#8217;t)",
                },
                blocks: &[Block::Simple(SimpleBlock {
                    content: Content {
                        original: Span {
                            data: "abc",
                            line: 4,
                            col: 1,
                            offset: 61,
                        },
                        rendered: "abc",
                    },
                    source: Span {
                        data: "abc",
                        line: 4,
                        col: 1,
                        offset: 61,
                    },
                    style: SimpleBlockStyle::Paragraph,
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                },),],
                source: Span {
                    data: "[alt=\"Sunset\"width=300]\n=== Section Title (except it isn't)\n\nabc",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: Some(Attrlist {
                    attributes: &[ElementAttribute {
                        name: Some("alt"),
                        shorthand_items: &[],
                        value: "Sunset"
                    },],
                    anchor: None,
                    source: Span {
                        data: "alt=\"Sunset\"width=300",
                        line: 1,
                        col: 2,
                        offset: 1,
                    },
                },),
                section_type: SectionType::Normal,
                section_id: Some("_section_title_except_it_isnt"),
                caption: None,
                section_number: None,
            },)
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 5,
                col: 1,
                offset: 65
            }
        );

        assert_eq!(
            warnings,
            vec![Warning {
                source: Span {
                    data: "alt=\"Sunset\"width=300",
                    line: 1,
                    col: 2,
                    offset: 1,
                },
                warning: WarningType::MissingCommaAfterQuotedAttributeValue,
            },]
        );
    }

    #[test]
    fn list_item_not_title() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new(". abc\ndef"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::List(ListBlock {
                type_: ListType::Ordered,
                items: &[Block::ListItem(ListItem {
                    marker: ListItemMarker::Dots(Span {
                        data: ".",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },),
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc\ndef",
                                line: 1,
                                col: 3,
                                offset: 2,
                            },
                            rendered: "abc\ndef",
                        },
                        source: Span {
                            data: "abc\ndef",
                            line: 1,
                            col: 3,
                            offset: 2,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    },),],
                    source: Span {
                        data: ". abc\ndef",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                },),],
                source: Span {
                    data: ". abc\ndef",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            },)
        );

        assert_eq!(
            mi.item.span(),
            Span {
                data: ". abc\ndef",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }

    #[test]
    fn duplicate_id_warning() {
        let mut parser = Parser::default();

        let doc = parser.parse("[#this_one]\nBlah\n\n[#this_one]\nAgain");

        let mut warnings = doc.warnings();

        assert_eq!(
            warnings.next().unwrap(),
            Warning {
                source: Span {
                    data: "[#this_one]\nAgain",
                    line: 4,
                    col: 1,
                    offset: 18,
                },
                warning: WarningType::DuplicateId("this_one".to_owned(),),
            }
        );

        assert!(warnings.next().is_none());
    }

    #[test]
    fn duplicate_id_warning_from_leading_anchor_in_description_list_term() {
        // A leading `[[id]]` anchor on a description-list term is registered in
        // the catalog; a second term reusing the same id is reported as a
        // duplicate (the warning points at the offending term's line).
        let mut parser = Parser::default();

        let doc = parser.parse("[[dup]]term1:: def1\n[[dup]]term2:: def2\n");

        let mut warnings = doc.warnings();

        assert_eq!(
            warnings.next().unwrap(),
            Warning {
                source: Span {
                    data: "[[dup]]term2",
                    line: 2,
                    col: 1,
                    offset: 20,
                },
                warning: WarningType::DuplicateId("dup".to_owned()),
            }
        );

        assert!(warnings.next().is_none());

        // The first anchor is cataloged.
        assert!(doc.catalog().contains_id("dup"));
    }
}

mod dangling_metadata {
    use std::time::{Duration, Instant};

    use crate::{
        blocks::{ContentModel, IsBlock},
        tests::prelude::*,
    };

    /// Each line of a run of block attribute lines with no block below it
    /// becomes a paragraph of its own, and the metadata from that line on is
    /// reported as missing its block.
    #[test]
    fn each_line_of_a_dangling_run_becomes_a_paragraph() {
        let doc = Parser::default().parse("[.a]\n[.b]\n[.c]\n");

        let content: Vec<_> = doc
            .child_blocks()
            .map(|b| b.rendered_html_content().unwrap())
            .collect();

        assert_eq!(content, vec!["[.a]", "[.b]", "[.c]"]);
        assert!(doc.child_blocks().all(|b| b.attrlist().is_none()));

        let warnings: Vec<_> = doc
            .warnings()
            .map(|w| (w.warning.clone(), w.source.data()))
            .collect();

        assert_eq!(
            warnings,
            vec![
                (
                    WarningType::MissingBlockAfterTitleOrAttributeList,
                    "[.a]\n[.b]\n[.c]\n"
                ),
                (
                    WarningType::MissingBlockAfterTitleOrAttributeList,
                    "[.b]\n[.c]\n"
                ),
                (WarningType::MissingBlockAfterTitleOrAttributeList, "[.c]\n"),
            ]
        );
    }

    #[test]
    fn dangling_run_reports_a_malformed_line_once() {
        // The malformed shorthand on the second line is reported when the run
        // is first read, and not again when that line's own paragraph is
        // parsed.
        let doc = Parser::default().parse("[.r]\n[%%x]\n");

        assert_eq!(doc.child_blocks().count(), 2);

        assert_eq!(
            doc.warnings()
                .filter(|w| w.warning == WarningType::EmptyShorthandName)
                .count(),
            1
        );
    }

    #[test]
    fn dangling_run_advances_a_counter_once_per_line() {
        // Reading the run evaluates each line's counter reference once; each
        // line is then evaluated once more as paragraph text.
        let doc = Parser::default().parse("[.{counter:c}]\n[.{counter:c}]\n[.{counter:c}]\n");

        let content: Vec<_> = doc
            .child_blocks()
            .map(|b| b.rendered_html_content().unwrap())
            .collect();

        assert_eq!(content, vec!["[.4]", "[.5]", "[.6]"]);
    }

    #[test]
    fn dangling_anchor_reftext_is_discarded() {
        // The anchor's reftext is dropped along with the anchor itself.
        let doc = Parser::default().parse("[[a2,Ref text]]\n");

        // The line is read as paragraph text, where it is an inline anchor.
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.rendered_html_content(), Some("<a id=\"a2\"></a>"));
        assert!(block.id().is_none());
        assert!(block.anchor_reftext().is_none());
    }

    #[test]
    fn dangling_run_ending_in_an_empty_anchor() {
        // An empty `[[]]` anchor supplies no metadata, so the run's last line
        // is dropped rather than reported as metadata missing its block.
        let doc = Parser::default().parse("[.r]\n[.s]\n[[]]\n");

        let content: Vec<_> = doc
            .child_blocks()
            .map(|b| b.rendered_html_content().unwrap())
            .collect();

        assert_eq!(content, vec!["[.r]", "[.s]"]);

        assert_eq!(
            doc.warnings()
                .filter(|w| w.warning == WarningType::MissingBlockAfterTitleOrAttributeList)
                .count(),
            2
        );
    }

    #[test]
    fn dangling_run_inside_a_delimited_block() {
        let doc = Parser::default().parse("====\n[.a]\n[.b]\n====\n");

        let example = doc.child_blocks().next().unwrap();

        let content: Vec<_> = example
            .child_blocks()
            .map(|b| b.rendered_html_content().unwrap())
            .collect();

        assert_eq!(content, vec!["[.a]", "[.b]"]);

        assert_eq!(
            doc.warnings()
                .filter(|w| w.warning == WarningType::MissingBlockAfterTitleOrAttributeList)
                .count(),
            2
        );
    }

    /// A long run of block attribute lines with nothing below it must parse in
    /// roughly linear time. Each line of the run is read as a paragraph in
    /// turn, and the metadata from the next line on dangles in the same way;
    /// scanning (and merging) the rest of the run again for every line made
    /// this input cubic, taking minutes for a few thousand lines.
    ///
    /// The bound is deliberately loose (seconds, versus a few milliseconds when
    /// linear) so the test is not flaky on a slow or loaded machine, while
    /// still failing decisively if the super-linear behavior returns.
    #[test]
    fn long_dangling_attribute_run_parses_in_roughly_linear_time() {
        let mut source = String::from(".T\n// c\n");
        source.push_str(&"[.r]\n".repeat(4_000));

        let budget = Duration::from_secs(10);

        let start = Instant::now();
        let doc = Parser::default().parse(&source);
        let elapsed = start.elapsed();

        assert!(
            elapsed < budget,
            "parsing a run of 4000 dangling block attribute lines took {elapsed:?}, exceeding the \
             {budget:?} budget"
        );

        assert_eq!(doc.child_blocks().count(), 4_001);
        assert_eq!(doc.warnings().count(), 4_000);
    }

    /// The same holds for a run inside a section. Before each block in a
    /// section, the parser checks whether the next line starts a peer or
    /// ancestor section, which scanned the rest of the run again for every
    /// line of it. See the test above regarding the budget.
    #[test]
    fn long_dangling_attribute_run_in_a_section_parses_in_roughly_linear_time() {
        let lines = 20_000;
        let budget = Duration::from_secs(10);

        let mut source = String::from("== Section\n");
        source.push_str(&"[.r]\n".repeat(lines));

        let start = Instant::now();
        let doc = Parser::default().parse(&source);
        let elapsed = start.elapsed();

        assert!(
            elapsed < budget,
            "parsing a run of {lines} dangling block attribute lines in a section took \
             {elapsed:?}, exceeding the {budget:?} budget"
        );

        let section = doc.child_blocks().next().unwrap();
        assert_eq!(section.content_model(), ContentModel::Compound);
        assert_eq!(section.child_blocks().count(), lines);
        assert_eq!(doc.warnings().count(), lines);
    }

    /// Merging a long run of block attribute lines above a block must take
    /// roughly linear time. Encoding the merged shorthand (or the folded
    /// `role` attribute) again for every line made it quadratic. See the test
    /// above regarding the budget.
    #[test]
    fn long_attribute_run_merges_in_roughly_linear_time() {
        let lines = 100_000;
        let budget = Duration::from_secs(10);

        for (head, line) in [
            ("", "[.r]\n"),
            ("", "[.r%o]\n"),
            ("[role=a]\n", "[.r]\n"),
            ("[role=a]\n", "[.x y]\n"),
        ] {
            let mut source = String::from(head);
            source.push_str(&line.repeat(lines));
            source.push_str("para\n");

            let start = Instant::now();
            let doc = Parser::default().parse(&source);
            let elapsed = start.elapsed();

            assert!(
                elapsed < budget,
                "merging {lines} lines of {line:?} took {elapsed:?}, exceeding the {budget:?} budget"
            );

            let block = doc.child_blocks().next().unwrap();
            assert_eq!(block.rendered_html_content(), Some("para"));
            assert!(block.roles().len() >= lines);
        }
    }

    /// Scanning a long run of metadata, comment, or anchor lines must take
    /// roughly linear time. Comparing two positions in the source by comparing
    /// their spans compares all of the text after them, which made each line
    /// cost time in proportion to the rest of the document.
    ///
    /// A large passthrough block after each run makes that cost plain: with
    /// the quadratic comparison, every line of the run pays for the whole
    /// block. Rather than a fixed time budget, which only measures how fast
    /// the machine is (a coverage build on a slow CI runner took longer than
    /// 10 seconds for the linear case; see issue #1498), the test compares
    /// times measured in the same process. Parsing the run
    /// followed by the block must take little more than parsing the run alone
    /// plus parsing the block alone. The quadratic comparison makes it take
    /// many times longer.
    #[test]
    fn metadata_scan_does_not_compare_the_rest_of_the_document() {
        let lines = 20_000;

        let tail = format!("++++\n{}\n++++\n", "x".repeat(16 * 1024 * 1024));

        // Times one parse of `source`, checking that it produced at least
        // `min_blocks` blocks so that a parse that dropped content cannot pass
        // as a fast one.
        let time_to_parse = |source: &str, min_blocks: usize| {
            let start = Instant::now();
            let doc = Parser::default().parse(source);
            let elapsed = start.elapsed();
            assert!(doc.child_blocks().count() >= min_blocks);
            elapsed
        };

        let tail_alone = time_to_parse(&tail, 1);

        // Each run exercises one comparison: metadata looked past from a
        // comment, comment lines looked past from metadata, and anchor lines
        // that name no valid ID.
        for (head, line) in [
            (".T\n// c\n", "[.r]\n"),
            ("[.r]\n", "// c\n"),
            ("", "[[1bad]]\n"),
        ] {
            let mut run = String::from(head);
            run.push_str(&line.repeat(lines));
            run.push_str("para\n\n");

            let run_alone = time_to_parse(&run, 1);

            // Linear time puts the combined parse close to `run_alone +
            // tail_alone`; the factor of 2 leaves room for noise between
            // measurements.
            let limit = 2 * (run_alone + tail_alone);

            // One slow parse on a loaded machine should not decide the result,
            // so the combined parse is measured twice and the faster time
            // counts. The combined input must keep both the paragraph and the
            // passthrough block.
            let source = format!("{run}{tail}");
            let together = time_to_parse(&source, 2).min(time_to_parse(&source, 2));

            assert!(
                together < limit,
                "parsing {lines} lines of {line:?} before a large block took {together:?}, \
                 more than twice the {run_alone:?} for the lines alone plus the {tail_alone:?} \
                 for the block alone"
            );
        }
    }
}

mod duplicate_section_ids {
    use std::time::{Duration, Instant};

    use crate::{blocks::IsBlock, tests::prelude::*};

    /// Many sections sharing one title must parse in roughly linear time. Each
    /// gets a generated ID (`_t`, `_t_2`, `_t_3`, …), and searching for a free
    /// suffix from `2` every time made this input quadratic: under a sanitizer
    /// build, 4,000 such sections took over seven seconds (issue #1440).
    ///
    /// The bound is deliberately loose so the test is not flaky on a slow or
    /// loaded machine, while still failing decisively if the quadratic search
    /// returns.
    #[test]
    fn many_identically_titled_sections_parse_in_roughly_linear_time() {
        let sections = 20_000;
        let source = "== T\n\n".repeat(sections);

        let budget = Duration::from_secs(10);

        let start = Instant::now();
        let doc = Parser::default().parse(&source);
        let elapsed = start.elapsed();

        assert!(
            elapsed < budget,
            "parsing {sections} identically-titled sections took {elapsed:?}, exceeding the \
             {budget:?} budget"
        );

        let ids: Vec<_> = doc.child_blocks().map(|b| b.id().unwrap()).collect();
        assert_eq!(ids.len(), sections);
        assert_eq!(ids[0], "_t");
        assert_eq!(ids[1], "_t_2");
        assert_eq!(ids[sections - 1], format!("_t_{sections}"));
    }
}

mod many_warnings {
    use std::time::{Duration, Instant};

    use crate::tests::prelude::*;

    /// A document that records a great many substitution warnings must still
    /// parse in roughly linear time. Each warning was turned back into a span
    /// by scanning the source from its start to the warning, which made this
    /// quadratic (issue #1442).
    ///
    /// The bound is deliberately loose so the test is not flaky on a slow or
    /// loaded machine, while still failing decisively if the quadratic scan
    /// returns.
    #[test]
    fn many_missing_attribute_warnings_parse_in_roughly_linear_time_issue_1442() {
        let references = 50_000;
        let mut source = String::from(":attribute-missing: warn\n\n");
        source.push_str(&"{nope}\n".repeat(references));

        let budget = Duration::from_secs(10);

        let start = Instant::now();
        let doc = Parser::default().parse(&source);
        let elapsed = start.elapsed();

        assert!(
            elapsed < budget,
            "parsing {references} missing attribute references took {elapsed:?}, exceeding the \
             {budget:?} budget"
        );

        let lines: Vec<_> = doc.warnings().map(|w| w.source.line()).collect();
        assert_eq!(lines.len(), references);
        assert_eq!(lines.first(), Some(&3));
        assert_eq!(lines.last(), Some(&(references + 2)));
    }
}
