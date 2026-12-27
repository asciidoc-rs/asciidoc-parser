use std::ops::Deref;

use crate::{
    blocks::{ContentModel, IsBlock, ListType, MediaType},
    tests::prelude::*,
    warnings::MatchAndWarnings,
};

// NOTE: The "error" cases from the MediaBlock parser test suite are not
// necessarily error cases here because we can reparse as SimpleBlock.

#[test]
fn err_inline_syntax() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("foo:bar[]"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "foo:bar[]",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "foo:bar[]",
            },
            source: Span {
                data: "foo:bar[]",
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
        }),
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "foo:bar[]",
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
            col: 10,
            offset: 9
        }
    );
}

#[test]
fn err_no_attr_list() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("image::bar"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "image::bar",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "image::bar",
            },
            source: Span {
                data: "image::bar",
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
        }),
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "image::bar",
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
}

#[test]
fn err_attr_list_not_closed() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("image::bar[blah"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "image::bar[blah",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "image::bar[blah",
            },
            source: Span {
                data: "image::bar[blah",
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
            data: "image::bar[blah",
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
            col: 16,
            offset: 15
        }
    );
}

#[test]
fn err_unexpected_after_attr_list() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("image::bar[blah]bonus"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "image::bar[blah]bonus",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "image::bar[blah]bonus",
            },
            source: Span {
                data: "image::bar[blah]bonus",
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
            data: "image::bar[blah]bonus",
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
            col: 22,
            offset: 21,
        }
    );
}

#[test]
fn rejects_image_with_no_target() {
    let mut parser = Parser::default();

    let MatchAndWarnings { item: mi, warnings } =
        crate::blocks::Block::parse(crate::Span::new("image::[]"), &mut parser);

    let mi = mi.unwrap();

    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].kind,
        WarningKind::UnknownBlockMacro {
            name: "image".to_owned()
        }
    );

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "image::[]",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "image::[]",
            },
            source: Span {
                data: "image::[]",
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
        mi.item.span(),
        Span {
            data: "image::[]",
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
            col: 10,
            offset: 9
        }
    );
}

#[test]
fn has_target() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("image::bar[]"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Media(MediaBlock {
            kind: MediaType::Image,
            target: Span {
                data: "bar",
                line: 1,
                col: 8,
                offset: 7,
            },
            macro_attrlist: Attrlist {
                attributes: &[],
                anchor: None,
                source: Span {
                    data: "",
                    line: 1,
                    col: 12,
                    offset: 11,
                }
            },
            source: Span {
                data: "image::bar[]",
                line: 1,
                col: 1,
                offset: 0,
            },
            title_source: None,
            title: None,
            caption: None,
            number: None,
            anchor: None,
            anchor_reftext: None,
            attrlist: None,
        })
    );

    assert_eq!(mi.item.content_model(), ContentModel::Empty);
    assert!(mi.item.rendered_content().is_none());
    assert_eq!(mi.item.raw_context().deref(), "image");
    assert!(mi.item.child_blocks().next().is_none());
    assert!(mi.item.title_source().is_none());
    assert!(mi.item.title().is_none());
    assert!(mi.item.anchor().is_none());
    assert!(mi.item.anchor_reftext().is_none());
    assert!(mi.item.attrlist().is_none());
    assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

    assert_eq!(
        mi.item.span(),
        Span {
            data: "image::bar[]",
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
            col: 13,
            offset: 12
        }
    );
}

#[test]
fn has_target_and_macro_attrlist() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("image::bar[blah]"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Media(MediaBlock {
            kind: MediaType::Image,
            target: Span {
                data: "bar",
                line: 1,
                col: 8,
                offset: 7,
            },
            macro_attrlist: Attrlist {
                attributes: &[ElementAttribute {
                    name: None,
                    shorthand_items: &[],
                    value: "blah"
                }],
                anchor: None,
                source: Span {
                    data: "blah",
                    line: 1,
                    col: 12,
                    offset: 11,
                }
            },
            source: Span {
                data: "image::bar[blah]",
                line: 1,
                col: 1,
                offset: 0,
            },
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
            data: "image::bar[blah]",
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
            col: 17,
            offset: 16
        }
    );
}

#[test]
fn warn_macro_attrlist_is_missing_terminating_quote() {
    let mut parser = Parser::default();

    let maw = crate::blocks::Block::parse(
        crate::Span::new("image::bar[alt=Sunset,width=300,height=\"400]"),
        &mut parser,
    );

    let mi = maw.item.as_ref().unwrap().clone();

    assert_eq!(
        mi.item,
        Block::Media(MediaBlock {
            kind: MediaType::Image,
            target: Span {
                data: "bar",
                line: 1,
                col: 8,
                offset: 7,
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
                    line: 1,
                    col: 12,
                    offset: 11,
                }
            },
            source: Span {
                data: "image::bar[alt=Sunset,width=300,height=\"400]",
                line: 1,
                col: 1,
                offset: 0,
            },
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
            data: "image::bar[alt=Sunset,width=300,height=\"400]",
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
            col: 45,
            offset: 44
        }
    );
    assert_eq!(
        maw.warnings,
        vec![Warning {
            location: Span {
                data: "alt=Sunset,width=300,height=\"400",
                line: 1,
                col: 12,
                offset: 11,
            },
            kind: WarningKind::AttributeValueMissingTerminatingQuote,
        }]
    );
}

#[test]
fn has_title() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new(".macro title\nimage::bar[]\n"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Media(MediaBlock {
            kind: MediaType::Image,
            target: Span {
                data: "bar",
                line: 2,
                col: 8,
                offset: 20,
            },
            macro_attrlist: Attrlist {
                attributes: &[],
                anchor: None,
                source: Span {
                    data: "",
                    line: 2,
                    col: 12,
                    offset: 24,
                }
            },
            source: Span {
                data: ".macro title\nimage::bar[]",
                line: 1,
                col: 1,
                offset: 0,
            },
            title_source: Some(Span {
                data: "macro title",
                line: 1,
                col: 2,
                offset: 1,
            },),
            title: Some("macro title"),
            caption: Some("Figure 1. "),
            number: Some(1),
            anchor: None,
            anchor_reftext: None,
            attrlist: None,
        })
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: ".macro title\nimage::bar[]",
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
            col: 1,
            offset: 26
        }
    );
}

// Asciidoctor's block-macro regex requires the target to begin and end with a
// non-space character, so a block-image macro whose target has leading or
// trailing whitespace is not recognized as a media block. A leading space turns
// the line into a description list (`image` becomes the term); a trailing space
// before the `[` turns it into a paragraph.

#[test]
fn rejects_image_with_leading_space_in_target() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("image:: tiger.png[Tiger]"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::List(ListBlock {
            kind: ListType::Description,
            items: &[Block::ListItem(ListItem {
                marker: ListItemMarker::DefinedTerm {
                    term: Content {
                        original: Span {
                            data: "image",
                            line: 1,
                            col: 1,
                            offset: 0,
                        },
                        rendered: "image",
                    },
                    marker: Span {
                        data: "::",
                        line: 1,
                        col: 6,
                        offset: 5,
                    },
                    source: Span {
                        data: "image::",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                },
                blocks: &[Block::Simple(SimpleBlock {
                    content: Content {
                        original: Span {
                            data: "tiger.png[Tiger]",
                            line: 1,
                            col: 9,
                            offset: 8,
                        },
                        rendered: "tiger.png[Tiger]",
                    },
                    source: Span {
                        data: "tiger.png[Tiger]",
                        line: 1,
                        col: 9,
                        offset: 8,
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
                    data: "image:: tiger.png[Tiger]",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            })],
            source: Span {
                data: "image:: tiger.png[Tiger]",
                line: 1,
                col: 1,
                offset: 0,
            },
            title_source: None,
            title: None,
            anchor: None,
            anchor_reftext: None,
            attrlist: None,
        }),
    );
}

#[test]
fn rejects_image_with_trailing_space_in_target() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("image::tiger.png [Tiger]"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "image::tiger.png [Tiger]",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "image::tiger.png [Tiger]",
            },
            source: Span {
                data: "image::tiger.png [Tiger]",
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
        }),
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "image::tiger.png [Tiger]",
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
            col: 25,
            offset: 24
        }
    );
}

#[test]
fn records_the_imagesdir_in_effect_at_the_block() {
    // Each media block records the `imagesdir` in effect where it appears, not
    // the value at the end of the document (#1642).
    let doc = Parser::default().parse(
        "image::none.png[]\n\n:imagesdir: https://example.org/img\n\nimage::a.png[]\n\nvideo::v.mp4[]\n\n:imagesdir: other\n\nimage::b.png[]",
    );

    let dirs: Vec<_> = doc
        .descendant_blocks()
        .filter_map(|b| match b {
            crate::blocks::Block::Media(media) => {
                Some((media.resolved_target(), media.imagesdir()))
            }
            _ => None,
        })
        .collect();

    assert_eq!(
        dirs,
        [
            ("none.png", None),
            ("a.png", Some("https://example.org/img")),
            ("v.mp4", Some("https://example.org/img")),
            ("b.png", Some("other")),
        ]
    );

    assert_eq!(doc.attribute_value("imagesdir").as_str(), Some("other"));
}

#[test]
fn macro_attrlist_has_no_shorthand() {
    // Asciidoctor parses a block macro's attribute list without the `#id` /
    // `.role` / `%option` shorthand, so a `#` or `.` in the alt text is part
    // of that text and gives the block no id or role.
    for (source, alt) in [
        ("image::a.png[C# logo]", "C# logo"),
        ("image::a.png[#x]", "#x"),
        ("image::a.png[Version 2.0 logo]", "Version 2.0 logo"),
        ("image::a.png[.r%o]", ".r%o"),
    ] {
        let doc = Parser::default().parse(source);
        let block = doc.child_blocks().next().unwrap();

        let crate::blocks::Block::Media(media) = block else {
            panic!("expected a media block for {source:?}, got {block:?}");
        };

        assert_eq!(block.id(), None, "for {source:?}");
        assert!(block.roles().is_empty(), "for {source:?}");
        assert!(block.options().is_empty(), "for {source:?}");

        let attr = media.macro_attrlist().nth_attribute(1).unwrap();
        assert_eq!(attr.value(), alt);
        assert!(attr.shorthand_items().is_empty(), "for {source:?}");
        assert!(media.macro_attrlist().roles().is_empty(), "for {source:?}");
        assert_eq!(media.macro_attrlist().id(), None, "for {source:?}");
    }

    // A named `id=` inside the brackets still names the block.
    let doc = Parser::default().parse("image::a.png[C# logo,id=logo]");
    let block = doc.child_blocks().next().unwrap();
    assert_eq!(block.id(), Some("logo"));
}

/// A macro's brackets that hold a bracketed value hold no anchor. Every
/// expected value here is what Asciidoctor 2.0.26 gives for the same source.
mod brackets_in_the_macro_are_no_anchor {
    use pretty_assertions_sorted::assert_eq;

    use crate::{
        blocks::{Block, IsBlock},
        tests::prelude::*,
    };

    /// Checks the ID, the alt text and the first two positional attributes.
    #[track_caller]
    fn check(
        source: &str,
        id: Option<&str>,
        alt: Option<&str>,
        first: Option<&str>,
        second: Option<&str>,
    ) {
        let doc = Parser::default().parse(source);

        let Some(Block::Media(media)) = doc.child_blocks().next() else {
            panic!("expected a media block");
        };

        let positional = |n| {
            media
                .macro_attrlist()
                .nth_attribute(n)
                .map(|attr| attr.value())
        };

        assert_eq!(media.id(), id, "{source}");
        assert_eq!(media.alt(), alt, "{source}");
        assert_eq!(positional(1), first, "{source}");
        assert_eq!(positional(2), second, "{source}");
        assert_eq!(media.macro_attrlist().anchor(), None, "{source}");
    }

    #[track_caller]
    fn check_image(source: &str, id: Option<&str>, alt: &str) {
        check(source, id, Some(alt), Some(alt), None);
    }

    #[test]
    fn image() {
        check_image("image::a.png[[x]]", None, "[x]");
        check_image("image::a.png[[]]", None, "[]");
        check_image("image::a.png[[[x]]]", None, "[[x]]");
        check_image("image::a.png[[x][y]]", None, "[x][y]");
        check_image("image::a.png[[id=y]]", None, "[id=y]");
        check_image(":p: [x]\n\nimage::a.png[{p}]", None, "[x]");
    }

    #[test]
    fn image_with_more_attributes() {
        check_image("image::a.png[[x],id=y]", Some("y"), "[x]");

        // The list is split at the comma, inside the inner brackets or not.
        check_image("image::a.png[[x,id=y]]", Some("y]"), "[x");

        check(
            "image::a.png[[x,y]]",
            None,
            Some("[x"),
            Some("[x"),
            Some("y]"),
        );
    }

    #[test]
    fn image_with_attributes_above() {
        check_image("[[above]]\nimage::a.png[[x]]", Some("above"), "[x]");
        check_image("[#above]\nimage::a.png[[x]]", Some("above"), "[x]");
        check_image("[Above]\nimage::a.png[[x]]", None, "[x]");
    }

    #[test]
    fn video_and_audio() {
        check("video::a.mp4[[x]]", None, None, Some("[x]"), None);
        check(
            "video::a.mp4[[x,100]]",
            None,
            None,
            Some("[x"),
            Some("100]"),
        );
        check("audio::a.mp3[[x]]", None, None, Some("[x]"), None);
        check("audio::a.mp3[[x],id=y]", Some("y"), None, Some("[x]"), None);
    }

    #[test]
    fn inline_macros() {
        for (source, rendered) in [
            (
                "image:a.png[[x]]",
                "<span class=\"image\"><img src=\"a.png\" alt=\"[x\"></span>]",
            ),
            (
                "image:a.png[[x\\]]",
                "<span class=\"image\"><img src=\"a.png\" alt=\"[x]\"></span>",
            ),
            (
                "image:a.png[[x\\],role=r]",
                "<span class=\"image r\"><img src=\"a.png\" alt=\"[x]\"></span>",
            ),
            ("link:a[[x\\]]", "<a href=\"a\">[x]</a>"),
        ] {
            let doc = Parser::default().parse(source);
            let block = doc.child_blocks().next().unwrap();
            assert_eq!(block.rendered_content(), Some(rendered), "{source}");
        }

        // The list has no ID: not `x,role=r]`.
        let doc = Parser::default().parse("link:a[[x,role=r\\]]");
        let block = doc.child_blocks().next().unwrap();
        assert!(!block.rendered_content().unwrap().contains("id="));
    }
}
