use std::ops::Deref;

use crate::{
    blocks::{ContentModel, MediaType},
    tests::prelude::*,
    warnings::MatchAndWarnings,
};

#[test]
fn err_missing_space_before_title() {
    let mut parser = Parser::default();

    let MatchAndWarnings { warnings, item } =
        crate::blocks::Block::parse(crate::Span::new("=blah blah"), &mut parser);

    let mi = item.unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "=blah blah",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "=blah blah",
            },
            source: Span {
                data: "=blah blah",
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
        })
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "=blah blah",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 1,
            col: 11,
            offset: 10
        }
    );

    // `=blah blah` has no space after the marker, so it is not a section title
    // at all — it is an ordinary paragraph, and no level-0 warning is raised.
    // (Only a well-formed bare `= Title` models a level-0 section.)
    assert!(warnings.is_empty());
}

#[test]
fn simplest_section_block() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("== Section Title"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(mi.item.content_model(), ContentModel::Compound);
    assert!(mi.item.rendered_content().is_none());
    assert_eq!(mi.item.raw_context().deref(), "section");
    assert_eq!(mi.item.resolved_context().deref(), "section");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.id().unwrap(), "_section_title");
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
        Block::Section(SectionBlock {
            level: 1,
            section_title: Content {
                original: Span {
                    data: "Section Title",
                    line: 1,
                    col: 4,
                    offset: 3,
                },
                rendered: "Section Title",
            },
            blocks: &[],
            source: Span {
                data: "== Section Title",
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
        })
    );

    assert_eq!(mi.item.child_blocks().next(), None);

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 1,
            col: 17,
            offset: 16
        }
    );
}

#[test]
fn has_child_block() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("== Section Title\n\nabc"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(mi.item.content_model(), ContentModel::Compound);
    assert!(mi.item.rendered_content().is_none());
    assert_eq!(mi.item.raw_context().deref(), "section");
    assert_eq!(mi.item.resolved_context().deref(), "section");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.id().unwrap(), "_section_title");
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
        Block::Section(SectionBlock {
            level: 1,
            section_title: Content {
                original: Span {
                    data: "Section Title",
                    line: 1,
                    col: 4,
                    offset: 3,
                },
                rendered: "Section Title",
            },
            blocks: &[Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "abc",
                        line: 3,
                        col: 1,
                        offset: 18,
                    },
                    rendered: "abc",
                },
                source: Span {
                    data: "abc",
                    line: 3,
                    col: 1,
                    offset: 18,
                },
                style: SimpleBlockStyle::Paragraph,
                title_source: None,
                title: None,
                caption: None,
                number: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            })],
            source: Span {
                data: "== Section Title\n\nabc",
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
        })
    );

    let mut nested_blocks = mi.item.child_blocks();

    assert_eq!(
        nested_blocks.next().unwrap(),
        &Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "abc",
                    line: 3,
                    col: 1,
                    offset: 18,
                },
                rendered: "abc",
            },
            source: Span {
                data: "abc",
                line: 3,
                col: 1,
                offset: 18,
            },
            style: SimpleBlockStyle::Paragraph,
            title_source: None,
            title: None,
            caption: None,
            number: None,
            anchor: None,
            anchor_reftext: None,
            attrlist: None,
        })
    );

    assert_eq!(nested_blocks.next(), None);

    assert_eq!(
        mi.item.span(),
        Span {
            data: "== Section Title\n\nabc",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 4,
            offset: 21
        }
    );
}

#[test]
fn title() {
    // A block title above a section heading does not title the section; it is
    // carried over to the first block inside the section (matching
    // Asciidoctor). The carried title has no source line adjacent to the
    // claiming block, so that block's `title_source` is `None`.
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new(".other section title\n== Section Title\n\nabc"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(mi.item.content_model(), ContentModel::Compound);
    assert!(mi.item.rendered_content().is_none());
    assert_eq!(mi.item.raw_context().deref(), "section");
    assert_eq!(mi.item.resolved_context().deref(), "section");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

    assert_eq!(
        mi.item,
        Block::Section(SectionBlock {
            level: 1,
            section_title: Content {
                original: Span {
                    data: "Section Title",
                    line: 2,
                    col: 4,
                    offset: 24,
                },
                rendered: "Section Title",
            },
            blocks: &[Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "abc",
                        line: 4,
                        col: 1,
                        offset: 39,
                    },
                    rendered: "abc",
                },
                source: Span {
                    data: "abc",
                    line: 4,
                    col: 1,
                    offset: 39,
                },
                style: SimpleBlockStyle::Paragraph,
                title_source: None,
                title: Some("other section title"),
                caption: None,
                number: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            })],
            source: Span {
                data: ".other section title\n== Section Title\n\nabc",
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
        })
    );

    assert_eq!(mi.item.id().unwrap(), "_section_title");
    assert!(mi.item.roles().is_empty());
    assert!(mi.item.options().is_empty());

    assert!(mi.item.title_source().is_none());
    assert!(mi.item.title().is_none());

    assert!(mi.item.anchor().is_none());
    assert!(mi.item.anchor_reftext().is_none());
    assert!(mi.item.attrlist().is_none());

    let mut nested_blocks = mi.item.child_blocks();

    assert_eq!(
        nested_blocks.next().unwrap(),
        &Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "abc",
                    line: 4,
                    col: 1,
                    offset: 39,
                },
                rendered: "abc",
            },
            source: Span {
                data: "abc",
                line: 4,
                col: 1,
                offset: 39,
            },
            style: SimpleBlockStyle::Paragraph,
            title_source: None,
            title: Some("other section title"),
            caption: None,
            number: None,
            anchor: None,
            anchor_reftext: None,
            attrlist: None,
        })
    );

    assert_eq!(nested_blocks.next(), None);

    assert_eq!(
        mi.item.span(),
        Span {
            data: ".other section title\n== Section Title\n\nabc",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 4,
            col: 4,
            offset: 42
        }
    );
}

#[test]
fn title_carries_into_nested_section_first_block() {
    // A carried block title passes through a nested section heading (which
    // doesn't claim it) and lands on that section's first block.
    let doc = Parser::default().parse(".carried title\n== Outer\n\n=== Inner\n\nparagraph");

    let Some(crate::blocks::Block::Section(outer)) = doc.child_blocks().next() else {
        panic!("expected outer section");
    };

    assert!(outer.title().is_none());

    let Some(crate::blocks::Block::Section(inner)) = outer.child_blocks().next() else {
        panic!("expected inner section");
    };

    assert!(inner.title().is_none());

    let paragraph = inner.child_blocks().next().unwrap();
    assert_eq!(paragraph.title().unwrap(), "carried title");
    assert!(paragraph.title_source().is_none());
}

#[test]
fn own_title_wins_over_carried_title() {
    // A block with a title of its own keeps it; the carried title is
    // discarded rather than cascading to a later block.
    let doc = Parser::default()
        .parse(".carried title\n== Section\n\n.own title\nparagraph 1\n\nparagraph 2");

    let Some(crate::blocks::Block::Section(section)) = doc.child_blocks().next() else {
        panic!("expected section");
    };

    assert!(section.title().is_none());

    let mut blocks = section.child_blocks();

    let paragraph_1 = blocks.next().unwrap();
    assert_eq!(paragraph_1.title().unwrap(), "own title");

    let paragraph_2 = blocks.next().unwrap();
    assert!(paragraph_2.title().is_none());
}

#[test]
fn title_carries_across_empty_section() {
    // When the titled section's body is empty, the carried title survives to
    // the next sibling section and lands on its first block (matching
    // Asciidoctor, where the block-attribute hash is passed along until a
    // block claims it).
    let doc = Parser::default().parse(".carried title\n== Empty\n\n== Sibling\n\nparagraph");

    let mut blocks = doc.child_blocks();

    let Some(crate::blocks::Block::Section(empty)) = blocks.next() else {
        panic!("expected first section");
    };

    assert!(empty.title().is_none());
    assert!(empty.child_blocks().next().is_none());

    let Some(crate::blocks::Block::Section(sibling)) = blocks.next() else {
        panic!("expected second section");
    };

    assert!(sibling.title().is_none());

    let paragraph = sibling.child_blocks().next().unwrap();
    assert_eq!(paragraph.title().unwrap(), "carried title");
}

#[test]
fn discrete_heading_keeps_its_title() {
    // A discrete heading is an ordinary block, not a section, so a block
    // title above it is not carried over.
    let doc = Parser::default().parse("[discrete]\n.kept title\n== Heading\n\nparagraph");

    let mut blocks = doc.child_blocks();

    let Some(crate::blocks::Block::Section(heading)) = blocks.next() else {
        panic!("expected discrete heading");
    };

    assert_eq!(heading.title().unwrap(), "kept title");

    let paragraph = blocks.next().unwrap();
    assert!(paragraph.title().is_none());
}

#[test]
fn discrete_heading_reports_floating_title_context() {
    // A discrete (floating) heading reports the `floating_title` context so a
    // consumer switching on block context can distinguish it from an ordinary
    // section, which reports `section`. Both the `float` and `discrete` styles
    // produce a discrete heading.
    for style in ["float", "discrete"] {
        let doc = Parser::default().parse(&format!(
            "[{style}]\n=== Independent Heading!\n\nnot in section"
        ));

        let Some(crate::blocks::Block::Section(heading)) = doc.child_blocks().next() else {
            panic!("expected discrete heading");
        };

        assert_eq!(heading.raw_context().deref(), "floating_title");
        assert_eq!(heading.resolved_context().deref(), "floating_title");
        assert_eq!(heading.section_type(), SectionType::Discrete);
    }

    // An ordinary section still reports the `section` context.
    let doc = Parser::default().parse("== Real Section\n\nin section");

    let Some(crate::blocks::Block::Section(section)) = doc.child_blocks().next() else {
        panic!("expected section");
    };

    assert_eq!(section.raw_context().deref(), "section");
    assert_eq!(section.resolved_context().deref(), "section");
}

#[test]
fn carried_title_does_not_escape_a_table_cell() {
    // A titled empty section at the end of an AsciiDoc table cell leaves a
    // block title pending. The cell is a nested standalone document, so that
    // title must not leak out and be claimed by the next block in the enclosing
    // document.
    let doc = Parser::default().parse("|===\na|\n.Carried\n== Empty\n|===\n\nouter paragraph");

    // The outer paragraph following the table must not have claimed the cell's
    // carried title.
    let Some(outer_paragraph) = doc.child_blocks().find_map(|b| match b {
        crate::blocks::Block::Simple(s) => Some(s),
        _ => None,
    }) else {
        panic!("expected an outer paragraph after the table");
    };

    assert!(outer_paragraph.title().is_none());
}

#[test]
fn warn_child_attrlist_is_missing_terminating_quote() {
    let mut parser = Parser::default();

    let maw = crate::blocks::Block::parse(
        crate::Span::new("== Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]"),
        &mut parser,
    );

    let mi = maw.item.as_ref().unwrap().clone();

    assert_eq!(
        mi.item,
        Block::Section(SectionBlock {
            level: 1,
            section_title: Content {
                original: Span {
                    data: "Section Title",
                    line: 1,
                    col: 4,
                    offset: 3,
                },
                rendered: "Section Title",
            },
            blocks: &[Block::Media(MediaBlock {
                kind: MediaType::Image,
                target: Span {
                    data: "bar",
                    line: 3,
                    col: 8,
                    offset: 25,
                },
                macro_attrlist: Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: Some("alt"),
                            shorthand_items: &[],
                            value: "Sunset"
                        },
                        ElementAttribute {
                            name: Some("width"),
                            shorthand_items: &[],
                            value: "300"
                        },
                        ElementAttribute {
                            name: Some("height"),
                            shorthand_items: &[],
                            value: "\"400"
                        }
                    ],
                    anchor: None,
                    source: Span {
                        data: "alt=Sunset,width=300,height=\"400",
                        line: 3,
                        col: 12,
                        offset: 29,
                    }
                },
                source: Span {
                    data: "image::bar[alt=Sunset,width=300,height=\"400]",
                    line: 3,
                    col: 1,
                    offset: 18,
                },
                title_source: None,
                title: None,
                caption: None,
                number: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            })],
            source: Span {
                data: "== Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]",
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
        })
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "== Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 45,
            offset: 62
        }
    );

    assert_eq!(
        maw.warnings,
        vec![Warning {
            location: Span {
                data: "alt=Sunset,width=300,height=\"400",
                line: 3,
                col: 12,
                offset: 29,
            },
            kind: WarningKind::AttributeValueMissingTerminatingQuote,
        }]
    );
}

/// A section title wins over any block style above it (except `discrete` and
/// `float`), because Asciidoctor looks for a section before it reads the next
/// block. Every expected outline here was checked against Asciidoctor 2.0.26.
mod style_above_section_title {
    use crate::{
        blocks::{FindBlocks, IsBlock},
        tests::prelude::*,
    };

    /// Returns one line per block, in document order and indented by depth:
    /// the resolved context, then the declared style, ID, title, and rendered
    /// content when present.
    fn outline(source: &str) -> Vec<String> {
        fn walk<'a>(block: &'a crate::blocks::Block<'a>, depth: usize, out: &mut Vec<String>) {
            let mut line = format!("{}{}", "  ".repeat(depth), block.resolved_context());
            if let Some(style) = block.declared_style() {
                line.push_str(&format!("[{style}]"));
            }
            if let Some(id) = block.id() {
                line.push_str(&format!(" #{id}"));
            }
            if let Some(title) = block.title() {
                line.push_str(&format!(" .{title}"));
            }
            if let crate::blocks::Block::Section(section) = block {
                line.push_str(&format!(" = {}", section.section_title()));
            }
            if let Some(content) = block.rendered_content() {
                line.push_str(&format!(" {content:?}"));
            }
            out.push(line);

            for child in block.child_blocks() {
                walk(child, depth + 1, out);
            }
        }

        let doc = Parser::default().parse(source);
        let mut out = vec![];
        for block in doc.child_blocks() {
            walk(block, 0, &mut out);
        }
        out
    }

    #[track_caller]
    fn check(source: &str, expected: &[&str]) {
        assert_eq!(outline(source), expected, "source: {source:?}");
    }

    #[test]
    fn verse() {
        check(
            "intro\n\n[verse]\n== V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[verse] #_v = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn quote() {
        check(
            "intro\n\n[quote]\n== V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[quote] #_v = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn quote_with_attribution_and_citation() {
        check(
            "intro\n\n[quote, Who, Where]\n== V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[quote] #_v = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn markdown_heading() {
        check(
            "intro\n\n[verse]\n## V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[verse] #_v = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn admonition_style() {
        check(
            "intro\n\n[NOTE]\n== V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[NOTE] #_v = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn literal_style() {
        check(
            "intro\n\n[literal]\n== V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[literal] #_v = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn sidebar_style_keeps_section_context() {
        check(
            "intro\n\n[sidebar]\n== V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[sidebar] #_v = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn id_and_role_shorthands() {
        check(
            "intro\n\n[verse#vid.r]\n== V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[verse] #vid = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn block_title_moves_to_first_child() {
        check(
            "intro\n\n.T\n[verse]\n== V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[verse] #_v = V",
                "  paragraph .T \"more\"",
            ],
        );
    }

    #[test]
    fn comment_or_blank_line_before_title() {
        for source in [
            "intro\n\n[verse]\n// c\n== V\nmore\n",
            "intro\n\n[verse]\n\n== V\nmore\n",
        ] {
            check(
                source,
                &[
                    "paragraph \"intro\"",
                    "section[verse] #_v = V",
                    "  paragraph \"more\"",
                ],
            );
        }
    }

    #[test]
    fn level_offset() {
        check(
            ":leveloffset: 1\n\nintro\n\n[verse]\n= V\nmore\n",
            &[
                "paragraph \"intro\"",
                "section[verse] #_v = V",
                "  paragraph \"more\"",
            ],
        );
    }

    #[test]
    fn discrete_still_makes_heading() {
        check(
            "[discrete]\n== V\nmore\n",
            &["floating_title[discrete] #_v = V", "paragraph \"more\""],
        );
    }

    #[test]
    fn not_a_section_title() {
        check(
            "intro\n\n[verse]\n==V\nmore\n",
            &["paragraph \"intro\"", "verse[verse] \"==V\\nmore\""],
        );

        check(
            "intro\n\n[quote]\n======= V\nmore\n",
            &["paragraph \"intro\"", "quote[quote] \"======= V\\nmore\""],
        );
    }

    #[test]
    fn delimited_quote_and_verse_blocks() {
        check("[verse]\n____\n== V\n____\n", &["verse[verse] \"== V\""]);

        check(
            "[quote]\n____\n== V\n____\n",
            &["quote[quote]", "  paragraph \"== V\""],
        );

        check("[verse]\n--\n== V\n--\n", &["verse[verse] \"== V\""]);
    }

    #[test]
    fn markdown_blockquote() {
        check(
            "> == V\n> more\n",
            &["quote", "  paragraph \"== V\\nmore\""],
        );

        check("> [verse]\n> == V\n", &["quote", "  verse[verse] \"== V\""]);
    }

    #[test]
    fn inside_delimited_block() {
        check(
            "====\n[verse]\n== V\n====\n",
            &["example", "  verse[verse] \"== V\""],
        );

        check(
            "====\n[quote]\n== V\nmore\n====\n",
            &["example", "  quote[quote] \"== V\\nmore\""],
        );

        check(
            "____\n[verse]\n== V\n____\n",
            &["quote", "  verse[verse] \"== V\""],
        );
    }

    #[test]
    fn inside_list_item() {
        check(
            "* item\n+\n[verse]\n== V\n",
            &[
                "list",
                "  list_item",
                "    paragraph \"item\"",
                "    verse[verse] \"== V\"",
            ],
        );

        check(
            "* item\n+\n[NOTE]\n== V\n",
            &[
                "list",
                "  list_item",
                "    paragraph \"item\"",
                "    admonition[NOTE] \"== V\"",
            ],
        );

        // A discrete heading is an ordinary block, so it is still read there.
        check(
            "* item\n+\n[discrete]\n== V\n",
            &[
                "list",
                "  list_item",
                "    paragraph \"item\"",
                "    floating_title[discrete] #_v = V",
            ],
        );

        check(
            "* item\n+\n[float]\n=== V\n",
            &[
                "list",
                "  list_item",
                "    paragraph \"item\"",
                "    floating_title[float] #_v = V",
            ],
        );

        // With no style, the line is a paragraph too: Asciidoctor never reads
        // a section inside a list item.
        check(
            "* item\n+\n== V\n",
            &[
                "list",
                "  list_item",
                "    paragraph \"item\"",
                "    paragraph \"== V\"",
            ],
        );
    }
}
