use std::ops::Deref;

use crate::{blocks::ContentModel, tests::prelude::*};

#[test]
fn impl_clone() {
    // Silly test to mark the #[derive(...)] line as covered.
    let mut parser = Parser::default();

    let b1 = crate::blocks::Block::parse(crate::Span::new("abc"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    let b2 = b1.item.clone();
    assert_eq!(b1.item, b2);
}

#[test]
fn err_empty_source() {
    let mut parser = Parser::default();

    assert!(
        crate::blocks::Block::parse(crate::Span::default(), &mut parser)
            .unwrap_if_no_warnings()
            .is_none()
    );
}

#[test]
fn err_only_spaces() {
    let mut parser = Parser::default();

    assert!(
        crate::blocks::Block::parse(crate::Span::new("    "), &mut parser)
            .unwrap_if_no_warnings()
            .is_none()
    );
}

#[test]
fn single_line() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("abc"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "abc",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "abc",
            },
            source: Span {
                data: "abc",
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
            data: "abc",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(mi.item.content_model(), ContentModel::Simple);
    assert_eq!(mi.item.rendered_content(), Some("abc"));
    assert_eq!(mi.item.raw_context().deref(), "paragraph");
    assert_eq!(mi.item.resolved_context().deref(), "paragraph");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.child_blocks().next(), None);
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
        mi.after,
        Span {
            data: "",
            line: 1,
            col: 4,
            offset: 3
        }
    );
}

#[test]
fn multiple_lines() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("abc\ndef"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "abc\ndef",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "abc\ndef",
            },
            source: Span {
                data: "abc\ndef",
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
            data: "abc\ndef",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 2,
            col: 4,
            offset: 7
        }
    );
}

#[test]
fn title() {
    let mut parser = Parser::default();

    let mi =
        crate::blocks::Block::parse(crate::Span::new(".simple block\nabc\ndef\n"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "abc\ndef",
                    line: 2,
                    col: 1,
                    offset: 14,
                },
                rendered: "abc\ndef",
            },
            source: Span {
                data: ".simple block\nabc\ndef",
                line: 1,
                col: 1,
                offset: 0,
            },
            style: SimpleBlockStyle::Paragraph,
            title_source: Some(Span {
                data: "simple block",
                line: 1,
                col: 2,
                offset: 1,
            },),
            title: Some("simple block"),
            caption: None,
            number: None,
            anchor: None,
            anchor_reftext: None,
            attrlist: None,
        })
    );
}

#[test]
fn attrlist() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("[sidebar]\nabc\ndef\n"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "abc\ndef",
                    line: 2,
                    col: 1,
                    offset: 10,
                },
                rendered: "abc\ndef",
            },
            source: Span {
                data: "[sidebar]\nabc\ndef",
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
            attrlist: Some(Attrlist {
                attributes: &[ElementAttribute {
                    name: None,
                    shorthand_items: &["sidebar"],
                    value: "sidebar"
                },],
                anchor: None,
                source: Span {
                    data: "sidebar",
                    line: 1,
                    col: 2,
                    offset: 1,
                },
            },),
        },)
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "[sidebar]\nabc\ndef",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert!(mi.item.anchor().is_none());
    assert!(mi.item.anchor_reftext().is_none());

    assert_eq!(
        mi.item.attrlist().unwrap(),
        Attrlist {
            attributes: &[ElementAttribute {
                name: None,
                shorthand_items: &["sidebar"],
                value: "sidebar"
            },],
            anchor: None,
            source: Span {
                data: "sidebar",
                line: 1,
                col: 2,
                offset: 1,
            },
        }
    );

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 4,
            col: 1,
            offset: 18,
        }
    );
}

#[test]
fn title_and_attrlist() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new(".title\n[sidebar]\nabc\ndef\n"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "abc\ndef",
                    line: 3,
                    col: 1,
                    offset: 17,
                },
                rendered: "abc\ndef",
            },
            source: Span {
                data: ".title\n[sidebar]\nabc\ndef",
                line: 1,
                col: 1,
                offset: 0,
            },
            style: SimpleBlockStyle::Paragraph,
            title_source: Some(Span {
                data: "title",
                line: 1,
                col: 2,
                offset: 1,
            },),
            title: Some("title"),
            caption: None,
            number: None,
            anchor: None,
            anchor_reftext: None,
            attrlist: Some(Attrlist {
                attributes: &[ElementAttribute {
                    name: None,
                    shorthand_items: &["sidebar"],
                    value: "sidebar"
                },],
                anchor: None,
                source: Span {
                    data: "sidebar",
                    line: 2,
                    col: 2,
                    offset: 8,
                },
            },),
        },)
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: ".title\n[sidebar]\nabc\ndef",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert!(mi.item.anchor().is_none());
    assert!(mi.item.anchor_reftext().is_none());

    assert_eq!(
        mi.item.attrlist().unwrap(),
        Attrlist {
            attributes: &[ElementAttribute {
                name: None,
                shorthand_items: &["sidebar"],
                value: "sidebar"
            },],
            anchor: None,
            source: Span {
                data: "sidebar",
                line: 2,
                col: 2,
                offset: 8,
            },
        }
    );

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 5,
            col: 1,
            offset: 25,
        }
    );
}

#[test]
fn consumes_blank_lines_after() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("abc\n\ndef"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "abc",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "abc",
            },
            source: Span {
                data: "abc",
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
            data: "abc",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(
        mi.after,
        Span {
            data: "def",
            line: 3,
            col: 1,
            offset: 5
        }
    );
}

#[test]
fn with_block_anchor_only() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new("[[notice]]\nThis paragraph gets a lot of attention.\n"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "This paragraph gets a lot of attention.",
                    line: 2,
                    col: 1,
                    offset: 11,
                },
                rendered: "This paragraph gets a lot of attention.",
            },
            source: Span {
                data: "[[notice]]\nThis paragraph gets a lot of attention.",
                line: 1,
                col: 1,
                offset: 0,
            },
            style: SimpleBlockStyle::Paragraph,
            title_source: None,
            title: None,
            caption: None,
            number: None,
            anchor: Some(Span {
                data: "notice",
                line: 1,
                col: 3,
                offset: 2,
            },),
            anchor_reftext: None,
            attrlist: None,
        })
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "[[notice]]\nThis paragraph gets a lot of attention.",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(mi.item.content_model(), ContentModel::Simple);
    assert_eq!(
        mi.item.rendered_content(),
        Some("This paragraph gets a lot of attention.")
    );
    assert_eq!(mi.item.raw_context().deref(), "paragraph");
    assert_eq!(mi.item.resolved_context().deref(), "paragraph");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.child_blocks().next(), None);
    assert_eq!(mi.item.id().unwrap(), "notice");
    assert!(mi.item.roles().is_empty());
    assert!(mi.item.options().is_empty());
    assert!(mi.item.title_source().is_none());
    assert!(mi.item.title().is_none());
    assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

    assert_eq!(
        mi.item.anchor().unwrap(),
        Span {
            data: "notice",
            line: 1,
            col: 3,
            offset: 2,
        }
    );

    assert!(mi.item.anchor_reftext().is_none());
    assert!(mi.item.attrlist().is_none());

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 1,
            offset: 51
        }
    );
}

#[test]
fn with_block_anchor_trailing_comma() {
    let mut parser = Parser::default();

    let maw = crate::blocks::Block::parse(
        crate::Span::new("[[notice,]]\nThis paragraph gets a lot of attention.\n"),
        &mut parser,
    );

    assert_eq!(
        maw.warnings,
        [Warning {
            location: Span {
                data: "notice,",
                line: 1,
                col: 3,
                offset: 2,
            },
            kind: WarningKind::InvalidBlockAnchorName,
        }]
    );

    let mi = maw.item.unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "[[notice,]]\nThis paragraph gets a lot of attention.",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "[[notice,]]\nThis paragraph gets a lot of attention.",
            },
            source: Span {
                data: "[[notice,]]\nThis paragraph gets a lot of attention.",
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
            data: "[[notice,]]\nThis paragraph gets a lot of attention.",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(mi.item.content_model(), ContentModel::Simple);
    assert_eq!(
        mi.item.rendered_content(),
        Some("[[notice,]]\nThis paragraph gets a lot of attention.")
    );
    assert_eq!(mi.item.raw_context().deref(), "paragraph");
    assert_eq!(mi.item.resolved_context().deref(), "paragraph");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.child_blocks().next(), None);
    assert!(mi.item.id().is_none());
    assert!(mi.item.roles().is_empty());
    assert!(mi.item.options().is_empty());
    assert!(mi.item.title_source().is_none());
    assert!(mi.item.title().is_none());
    assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    assert!(mi.item.anchor().is_none());
    assert!(mi.item.anchor_reftext().is_none());
    assert!(mi.item.attrlist().is_none());

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 1,
            offset: 52
        }
    );
}

#[test]
fn with_block_anchor_invalid_id_before_comma() {
    // A block anchor with a reftext (`[[id,reftext]]`) whose id part is not a
    // valid XML name is rejected: the warning points at the id (the text before
    // the comma), and the anchor is not applied to the block.
    let mut parser = Parser::default();

    let maw = crate::blocks::Block::parse(
        crate::Span::new("[[1bad,reftext]]\nThis paragraph gets a lot of attention.\n"),
        &mut parser,
    );

    assert_eq!(
        maw.warnings,
        [Warning {
            location: Span {
                data: "1bad",
                line: 1,
                col: 3,
                offset: 2,
            },
            kind: WarningKind::InvalidBlockAnchorName,
        }]
    );

    // The block is still produced; the rejected anchor stays as literal text
    // and no id is registered.
    let mi = maw.item.unwrap();
    assert!(mi.item.anchor().is_none());
    assert!(mi.item.id().is_none());
}

#[test]
fn with_block_anchor_and_reftext() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new("[[notice,See Here!]]\nThis paragraph gets a lot of attention.\n"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "This paragraph gets a lot of attention.",
                    line: 2,
                    col: 1,
                    offset: 21,
                },
                rendered: "This paragraph gets a lot of attention.",
            },
            source: Span {
                data: "[[notice,See Here!]]\nThis paragraph gets a lot of attention.",
                line: 1,
                col: 1,
                offset: 0,
            },
            style: SimpleBlockStyle::Paragraph,
            title_source: None,
            title: None,
            caption: None,
            number: None,
            anchor: Some(Span {
                data: "notice",
                line: 1,
                col: 3,
                offset: 2,
            },),
            anchor_reftext: Some(Span {
                data: "See Here!",
                line: 1,
                col: 10,
                offset: 9,
            },),
            attrlist: None,
        })
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "[[notice,See Here!]]\nThis paragraph gets a lot of attention.",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(mi.item.content_model(), ContentModel::Simple);
    assert_eq!(
        mi.item.rendered_content(),
        Some("This paragraph gets a lot of attention.")
    );
    assert_eq!(mi.item.raw_context().deref(), "paragraph");
    assert_eq!(mi.item.resolved_context().deref(), "paragraph");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.child_blocks().next(), None);
    assert_eq!(mi.item.id().unwrap(), "notice");
    assert!(mi.item.roles().is_empty());
    assert!(mi.item.options().is_empty());
    assert!(mi.item.title_source().is_none());
    assert!(mi.item.title().is_none());
    assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

    assert_eq!(
        mi.item.anchor().unwrap(),
        Span {
            data: "notice",
            line: 1,
            col: 3,
            offset: 2,
        }
    );

    assert_eq!(
        mi.item.anchor_reftext().unwrap(),
        Span {
            data: "See Here!",
            line: 1,
            col: 10,
            offset: 9,
        }
    );

    assert!(mi.item.attrlist().is_none());

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 1,
            offset: 61
        }
    );
}

#[test]
fn err_empty_block_anchor() {
    let mut parser = Parser::default();

    let maw = crate::blocks::Block::parse(
        crate::Span::new("[[]]\nThis paragraph gets a lot of attention.\n"),
        &mut parser,
    );

    assert_eq!(
        maw.warnings,
        vec![Warning {
            location: Span {
                data: "",
                line: 1,
                col: 3,
                offset: 2,
            },
            kind: WarningKind::EmptyBlockAnchorName,
        },]
    );

    let mi = maw.item.unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "This paragraph gets a lot of attention.",
                    line: 2,
                    col: 1,
                    offset: 5,
                },
                rendered: "This paragraph gets a lot of attention.",
            },
            source: Span {
                data: "[[]]\nThis paragraph gets a lot of attention.",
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
            data: "[[]]\nThis paragraph gets a lot of attention.",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(mi.item.content_model(), ContentModel::Simple);
    assert_eq!(
        mi.item.rendered_content(),
        Some("This paragraph gets a lot of attention.")
    );
    assert_eq!(mi.item.raw_context().deref(), "paragraph");
    assert_eq!(mi.item.resolved_context().deref(), "paragraph");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.child_blocks().next(), None);
    assert!(mi.item.id().is_none());
    assert!(mi.item.roles().is_empty());
    assert!(mi.item.options().is_empty());
    assert!(mi.item.title_source().is_none());
    assert!(mi.item.title().is_none());
    assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    assert!(mi.item.anchor().is_none());
    assert!(mi.item.anchor_reftext().is_none());
    assert!(mi.item.attrlist().is_none());

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 1,
            offset: 45
        }
    );
}

#[test]
fn terminal_empty_block_anchor_does_not_spin() {
    // A lone empty `[[]]` anchor at the end of a block scope names nothing and
    // decorates no block, so it is consumed (dropped) and yields no block.
    // Regression: an empty anchor consumed into empty metadata with no block
    // following once returned `NoMatch` on a non-blank source, which the
    // block-collection loop leaves unadvanced — spinning forever.
    let doc = Parser::default().parse("--\nBlock content\n[[]]\n--\n");

    let block = doc.child_blocks().next().unwrap();
    assert_eq!(block.raw_context().deref(), "open");

    // Only the paragraph survives inside the open block; the trailing `[[]]`
    // produces nothing.
    let mut inner = block.child_blocks();
    assert_eq!(
        inner.next().unwrap().rendered_content(),
        Some("Block content")
    );
    assert!(inner.next().is_none());

    assert_eq!(doc.child_blocks().count(), 1);
}

#[test]
fn lone_empty_block_anchor_document_does_not_spin() {
    // An empty `[[]]` anchor as the entire document body is consumed and
    // produces no block (rather than hanging or rendering the literal `[[]]`).
    let doc = Parser::default().parse("[[]]\n");

    assert_eq!(doc.child_blocks().count(), 0);
}

#[test]
fn err_invalid_block_anchor() {
    let mut parser = Parser::default();

    let maw = crate::blocks::Block::parse(
        crate::Span::new("[[3 blind mice]]\nThis paragraph gets a lot of attention.\n"),
        &mut parser,
    );

    assert_eq!(
        maw.warnings,
        vec![Warning {
            location: Span {
                data: "3 blind mice",
                line: 1,
                col: 3,
                offset: 2,
            },
            kind: WarningKind::InvalidBlockAnchorName,
        },]
    );

    let mi = maw.item.unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "[[3 blind mice]]\nThis paragraph gets a lot of attention.",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "[[3 blind mice]]\nThis paragraph gets a lot of attention.",
            },
            source: Span {
                data: "[[3 blind mice]]\nThis paragraph gets a lot of attention.",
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
            data: "[[3 blind mice]]\nThis paragraph gets a lot of attention.",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(mi.item.content_model(), ContentModel::Simple);
    assert_eq!(
        mi.item.rendered_content(),
        Some("[[3 blind mice]]\nThis paragraph gets a lot of attention.")
    );
    assert_eq!(mi.item.raw_context().deref(), "paragraph");
    assert_eq!(mi.item.resolved_context().deref(), "paragraph");
    assert!(mi.item.declared_style().is_none());
    assert_eq!(mi.item.child_blocks().next(), None);
    assert!(mi.item.id().is_none());
    assert!(mi.item.roles().is_empty());
    assert!(mi.item.options().is_empty());
    assert!(mi.item.title_source().is_none());
    assert!(mi.item.title().is_none());
    assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    assert!(mi.item.anchor().is_none());
    assert!(mi.item.anchor_reftext().is_none());
    assert!(mi.item.attrlist().is_none());

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 1,
            offset: 57
        }
    );
}

#[test]
fn unterminated_block_anchor() {
    // A line that starts with `[[` is block metadata only if it is a whole
    // block anchor (Asciidoctor's `BlockAnchorRx`), and `[` cannot start an
    // attribute list, so `[[notice]` is paragraph text.
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new("[[notice]\nThis paragraph gets a lot of attention.\n"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "[[notice]\nThis paragraph gets a lot of attention.",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "[[notice]\nThis paragraph gets a lot of attention.",
            },
            source: Span {
                data: "[[notice]\nThis paragraph gets a lot of attention.",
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

    assert_eq!(mi.item.content_model(), ContentModel::Simple);
    assert_eq!(mi.item.raw_context().deref(), "paragraph");
    assert_eq!(mi.item.resolved_context().deref(), "paragraph");
    assert!(mi.item.declared_style().is_none());
    assert!(mi.item.id().is_none());
    assert!(mi.item.attrlist().is_none());

    assert_eq!(
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 1,
            offset: 50
        }
    );
}

// In the following tests, a line that looks (or nearly looks) like a section
// header sits below a comment line inside a paragraph. The paragraph already
// has text, so the line is part of that text, as in Asciidoctor
// (asciidoc-rs/asciidoc-parser#1829).

#[test]
fn comment_then_asciidoc_level_2_header_does_not_terminate_paragraph() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new("paragraph\n// comment\n=== Section\n\ncontent"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "paragraph\n// comment\n=== Section",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "paragraph\n=== Section",
            },
            source: Span {
                data: "paragraph\n// comment\n=== Section",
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
        mi.after,
        Span {
            data: "content",
            line: 5,
            col: 1,
            offset: 34,
        }
    );
}

#[test]
fn comment_then_markdown_level_1_header_does_not_terminate_paragraph() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new("paragraph\n// comment\n## Section\n\ncontent"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "paragraph\n// comment\n## Section",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "paragraph\n## Section",
            },
            source: Span {
                data: "paragraph\n// comment\n## Section",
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
        mi.after,
        Span {
            data: "content",
            line: 5,
            col: 1,
            offset: 33,
        }
    );
}

#[test]
fn comment_then_markdown_level_2_header_does_not_terminate_paragraph() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new("paragraph\n// comment\n### Section\n\ncontent"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "paragraph\n// comment\n### Section",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "paragraph\n<mark>#</mark> Section",
            },
            source: Span {
                data: "paragraph\n// comment\n### Section",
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
        mi.after,
        Span {
            data: "content",
            line: 5,
            col: 1,
            offset: 34,
        }
    );
}

#[test]
fn comment_then_equals_without_space_does_not_terminate_paragraph() {
    // `==` is not followed by a space.
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new("paragraph\n// comment\n==nospace"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "paragraph\n// comment\n==nospace",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "paragraph\n==nospace",
            },
            source: Span {
                data: "paragraph\n// comment\n==nospace",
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
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 10,
            offset: 30,
        }
    );
}

#[test]
fn comment_then_hashes_without_space_does_not_terminate_paragraph() {
    // `##` is not followed by a space.
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(
        crate::Span::new("paragraph\n// comment\n##nospace"),
        &mut parser,
    )
    .unwrap_if_no_warnings()
    .unwrap();

    assert_eq!(
        mi.item,
        Block::Simple(SimpleBlock {
            content: Content {
                original: Span {
                    data: "paragraph\n// comment\n##nospace",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "paragraph\n##nospace",
            },
            source: Span {
                data: "paragraph\n// comment\n##nospace",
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
        mi.after,
        Span {
            data: "",
            line: 3,
            col: 10,
            offset: 30,
        }
    );
}

/// A single-line comment (`//`) placed directly above a block-metadata line —
/// an attribute list, an anchor, etc., with no blank line between them — must
/// not detach that metadata from the block it decorates. Regression tests for
/// the case where the first metadata line after the comment was surfaced as
/// paragraph text.
mod comment_directly_above_metadata {
    use crate::tests::prelude::*;

    #[test]
    fn attrlist_before_listing() {
        let doc = Parser::default().parse("= T\n\n// note\n[,ruby]\n----\nputs 1\n----\n");
        let blocks = top_blocks(&doc);

        // The standalone comment is dropped (#1580), and the `[,ruby]` metadata
        // attaches to the following listing rather than being consumed as
        // paragraph text.
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "listing");
        assert_eq!(
            blocks[0]
                .attrlist()
                .and_then(|a| a.nth_attribute(2))
                .map(|a| a.value()),
            Some("ruby")
        );
        assert_eq!(doc.warnings().count(), 0);
    }

    #[test]
    fn stem_style_before_passthrough() {
        let doc = Parser::default().parse("= T\n:stem:\n\n// note\n[stem]\n++++\nx = y^2\n++++\n");
        let blocks = top_blocks(&doc);

        // The standalone comment is dropped, and the `[stem]` style attaches to
        // the following delimited block.
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].declared_style(), Some("stem"));
        assert_eq!(doc.warnings().count(), 0);
    }

    #[test]
    fn anchor_and_attrlist_both_attach() {
        // Both the anchor directly under the comment and the attribute list
        // after it attach to the listing.
        let doc = Parser::default().parse("= T\n\n// note\n[[an]]\n[,ruby]\n----\nputs 1\n----\n");
        let blocks = top_blocks(&doc);

        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "listing");
        assert_eq!(blocks[0].id(), Some("an"));
        assert_eq!(
            blocks[0]
                .attrlist()
                .and_then(|a| a.nth_attribute(2))
                .map(|a| a.value()),
            Some("ruby")
        );
    }

    #[test]
    fn title_before_listing() {
        // A `.Title` line directly under the comment attaches as the following
        // block's title rather than being surfaced as paragraph text.
        let doc = Parser::default().parse("= T\n\n// note\n.Title\n----\nputs 1\n----\n");
        let blocks = top_blocks(&doc);

        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "listing");
        assert_eq!(blocks[0].title(), Some("Title"));
    }

    #[test]
    fn title_before_paragraph() {
        // The title also attaches when the decorated block is itself a
        // paragraph.
        let doc = Parser::default().parse("= T\n\nfirst\n\n// note\n.Title\ntext\n");
        let blocks = top_blocks(&doc);

        // blocks[0] is `first`; the standalone comment is dropped.
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[1].title(), Some("Title"));
        assert_eq!(blocks[1].rendered_content(), Some("text"));
    }

    #[test]
    fn bracketed_line_after_comment_is_a_block_boundary() {
        // A bracketed line that is not valid block metadata (a leading space is
        // rejected by attribute-line parsing) is still treated as a block
        // boundary when it directly follows a comment, although it would not
        // end ordinary paragraph text. The standalone comment is dropped and
        // the bracketed line renders as its own paragraph.
        let doc = Parser::default().parse("= T\n\nfirst\n\n// note\n[ foo]\n");
        let blocks = top_blocks(&doc);

        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[1].rendered_content(), Some("[ foo]"));
    }

    #[test]
    fn bare_table_delimiter_after_comment() {
        // A comment directly above a bare table delimiter opens the table
        // rather than swallowing the whole table as paragraph text.
        let doc = Parser::default().parse("= T\n\n// note\n|===\n|a |b\n|===\n");
        let blocks = top_blocks(&doc);

        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "table");
    }

    #[test]
    fn plain_text_after_comment_still_merges() {
        // A comment directly above ordinary paragraph text is still absorbed
        // into that single paragraph (the metadata-adjacency stop must not
        // fire for non-metadata content).
        let doc = Parser::default().parse("// note\nHello world\n");
        let blocks = top_blocks(&doc);

        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[0].rendered_content(), Some("Hello world"));
    }
}

/// A line comment (`//`) sitting directly above a block of any kind must not
/// draw that block's first line into a paragraph (#1422).
mod comment_directly_above_block {
    use crate::{blocks::SimpleBlockStyle, tests::prelude::*};

    /// Describes each block as its context plus its rendered content, if any,
    /// with nested blocks in parentheses. A block with no content is a comment
    /// retained in a list item.
    fn outline<'a>(blocks: impl Iterator<Item = &'a crate::blocks::Block<'a>>) -> String {
        blocks
            .map(|block| {
                let context = match block {
                    crate::blocks::Block::Simple(simple) => match simple.style() {
                        SimpleBlockStyle::Literal => "literal".to_owned(),
                        _ if simple.content().is_empty() => "comment".to_owned(),
                        _ => "paragraph".to_owned(),
                    },
                    _ => block.raw_context().to_string(),
                };

                let children = outline(block.child_blocks());

                if !children.is_empty() {
                    format!("{context}({children})")
                } else if let Some(content) = block.rendered_content()
                    && !content.is_empty()
                {
                    format!("{context}:{content}")
                } else {
                    context
                }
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
    fn at_top_level() {
        for (below, expected) in [
            (
                "* a\n* b",
                "list(list_item(paragraph:a) list_item(paragraph:b))",
            ),
            (". a", "list(list_item(paragraph:a))"),
            ("  * a", "list(list_item(paragraph:a))"),
            ("Term:: Definition", "list(list_item(paragraph:Definition))"),
            ("<1> a", "list(list_item(paragraph:a))"),
            ("NOTE: Text", "admonition:Text"),
            ("image::x.png[]", "image"),
            ("video::x.mp4[]", "video"),
            ("audio::x.mp3[]", "audio"),
            ("toc::[]", "toc"),
            ("'''", "thematic_break"),
            ("<<<", "page_break"),
            (" a", "literal:a"),
            ("\ta", "literal:a"),
            ("> a", "quote(paragraph:a)"),
            ("\"a\"\n-- me", "quote:a"),
            (":foo: bar\n\n{foo}", "attribute paragraph:bar"),
        ] {
            check(
                &format!("Text\n\n// comment\n{below}"),
                &format!("paragraph:Text {expected}"),
            );
        }
    }

    #[test]
    fn after_several_comment_lines() {
        check(
            "Text\n\n// one\n// two\n* a",
            "paragraph:Text list(list_item(paragraph:a))",
        );
    }

    #[test]
    fn lookalikes_stay_in_the_paragraph() {
        for below in ["image::x.png", "\"a\" b", ":foo bar", "*a*b", "NOTE:a"] {
            let doc = Parser::default().parse(&format!("Text\n\n// comment\n{below}"));
            assert_eq!(doc.child_blocks().count(), 2, "below: {below:?}");
        }
    }

    #[test]
    fn paragraph_text_is_not_interrupted() {
        check(
            "Text\n// comment\n* a\n// comment\nNOTE: b",
            "paragraph:Text\n* a\nNOTE: b",
        );
    }

    #[test]
    fn declared_style_claims_the_text() {
        // These styles apply to a paragraph whatever its text looks like.
        check("[verse]\n// comment\n* a", "verse:* a");
        check("[quote]\n// comment\nNOTE: a", "quote:NOTE: a");
        check("[NOTE]\n// comment\n> a", "admonition:&gt; a");

        // Other styles rule out only the forms that depend on there being no
        // style. `normal` is not one of them for an admonition label, which
        // Asciidoctor still recognizes below it.
        check("[normal]\n// comment\nNOTE: a", "admonition:a");
        check("[example]\n// comment\n* a", "list(list_item(paragraph:a))");
    }

    #[test]
    fn attribute_entry_is_evaluated_once() {
        // Checking whether the line below the comment starts a new block must
        // not interpret the attribute entry's value, which would advance the
        // counter an extra time.
        check(
            "Text\n\n// comment\n:foo: {counter:n}\n\n{foo} {n}",
            "paragraph:Text attribute paragraph:1 1",
        );
    }

    #[test]
    fn in_list_continuation() {
        for (below, expected) in [
            ("NOTE: Text", "admonition:Text"),
            ("image::x.png[]", "image"),
            ("'''", "thematic_break"),
            (". a", "list(list_item(paragraph:a))"),
            (" a", "literal:a"),
            ("+\na", "paragraph:a"),
        ] {
            check(
                &format!("* z\n+\n// comment\n{below}"),
                &format!("list(list_item(paragraph:z comment {expected}))"),
            );
        }
    }

    #[test]
    fn in_list_continuation_above_sibling_item() {
        check(
            "* z\n+\n// comment\n* y",
            "list(list_item(paragraph:z comment) list_item(paragraph:y))",
        );
    }

    #[test]
    fn in_list_continuation_above_delimited_block() {
        // The comment uses up the continuation, so a delimited block below it
        // ends the list (matching Asciidoctor).
        check(
            "* z\n+\n// comment\n----\na\n----",
            "list(list_item(paragraph:z comment)) listing:a",
        );
    }

    #[test]
    fn in_list_continuation_above_blank_line() {
        check(
            "* z\n+\n// comment\n\nNOTE: Text",
            "list(list_item(paragraph:z comment)) admonition:Text",
        );
    }

    #[test]
    fn below_empty_description_list_term() {
        check(
            "T::\n// comment\n* a",
            "list(list_item(list(list_item(paragraph:a))))",
        );
        check(
            "T::\n// comment\nU:: a",
            "list(list_item list_item(paragraph:a))",
        );
    }
}

/// Text that begins with `//` directly after a list marker or admonition label
/// is not at the start of its source line, so it isn't a comment line.
mod double_slash_after_marker {
    use crate::tests::prelude::*;

    /// Describes each block as its context plus its rendered content, if any,
    /// with nested blocks in parentheses.
    fn outline<'a>(blocks: impl Iterator<Item = &'a crate::blocks::Block<'a>>) -> String {
        blocks
            .map(|block| {
                format!(
                    "{context}({content}{children})",
                    context = block.raw_context(),
                    content = block.rendered_content().unwrap_or_default(),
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
    fn after_list_marker() {
        for (first, second) in [
            ("*", "*"),
            ("-", "-"),
            (".", "."),
            ("1.", "2."),
            ("<1>", "<2>"),
            ("a::", "b::"),
            ("* [ ]", "*"),
        ] {
            check(
                &format!("{first} // c\n{second} b"),
                "list(list_item(paragraph(// c)) list_item(paragraph(b)))",
            );
        }
    }

    #[test]
    fn after_list_marker_above_text() {
        check("* // c\nd", "list(list_item(paragraph(// c\nd)))");
        check("a:: // c\nd", "list(list_item(paragraph(// c\nd)))");
    }

    #[test]
    fn after_list_marker_above_attached_block() {
        check(
            "* // c\n+\nd",
            "list(list_item(paragraph(// c) paragraph(d)))",
        );
    }

    #[test]
    fn after_admonition_label() {
        check("NOTE: // c", "admonition(// c)");
        check("NOTE: // c\n* a", "admonition(// c\n* a)");
    }

    #[test]
    fn later_lines_can_still_be_comments() {
        check("* // c\n// d\ne", "list(list_item(paragraph(// c\ne)))");
        check("NOTE: // c\n// d\ne", "admonition(// c\ne)");
    }

    #[test]
    fn below_empty_description_list_term() {
        // Here, the `//` is at the start of its source line.
        check("a::\n// c\nd", "list(list_item(paragraph(d)))");
    }

    #[test]
    fn at_start_of_asciidoc_table_cell() {
        // The cell's content also starts partway through a source line, but it
        // is a document of its own, so its first line can be a comment.
        for (below, expected) in [
            ("d", "paragraph(d)"),
            ("* d", "list(list_item(paragraph(d)))"),
        ] {
            let doc = Parser::default().parse(&format!("|===\na|// c\n{below}\n|==="));

            let Some(crate::blocks::Block::Table(table)) = doc.child_blocks().next() else {
                panic!("expected a table");
            };

            let crate::blocks::TableCellContent::AsciiDoc(cell) =
                table.body_rows()[0].cells()[0].content()
            else {
                panic!("expected an AsciiDoc cell");
            };

            assert_eq!(outline(cell.blocks().iter()), expected, "below: {below:?}");
        }
    }
}

/// A line comment that stands alone between blank lines is dropped, as
/// Asciidoctor drops it, rather than read as an empty paragraph (#1580).
mod standalone_comment {
    use crate::tests::prelude::*;

    /// Returns the source of each block in `blocks`.
    fn sources<'a>(blocks: impl Iterator<Item = &'a crate::blocks::Block<'a>>) -> Vec<&'a str> {
        blocks.map(|block| block.span().data()).collect()
    }

    #[test]
    fn between_paragraphs() {
        let doc = Parser::default().parse("first\n\n// line comment\n\nsecond\n");
        assert_eq!(sources(doc.child_blocks()), ["first", "second"]);
        assert_eq!(doc.warnings().count(), 0);
    }

    #[test]
    fn several_comment_lines() {
        let doc = Parser::default().parse("first\n\n// one\n// two\n\nsecond\n");
        assert_eq!(sources(doc.child_blocks()), ["first", "second"]);
    }

    #[test]
    fn at_start_and_end_of_document() {
        let doc = Parser::default().parse("// start\n\ntext\n\n// end\n");
        assert_eq!(sources(doc.child_blocks()), ["text"]);

        let doc = Parser::default().parse("// only a comment\n");
        assert_eq!(doc.child_blocks().count(), 0);
    }

    #[test]
    fn inside_section() {
        let doc = Parser::default().parse("== Section\n\nfirst\n\n// comment\n\nsecond\n");
        let section = doc.child_blocks().next().unwrap();
        assert_eq!(sources(section.child_blocks()), ["first", "second"]);
    }

    #[test]
    fn inside_delimited_block() {
        let doc = Parser::default().parse("====\nfirst\n\n// comment\n\nsecond\n====\n");
        let example = doc.child_blocks().next().unwrap();
        assert_eq!(sources(example.child_blocks()), ["first", "second"]);
    }

    #[test]
    fn does_not_make_a_preamble() {
        // With nothing but a comment between the header and the first section,
        // there is no preamble content.
        let doc = Parser::default().parse("= Title\n\n// comment\n\n== Section\n");
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "section");
    }

    #[test]
    fn comment_above_text_that_renders_nothing_is_kept() {
        // A paragraph whose only text renders to nothing (a concealed index
        // term, an attribute that expands to nothing) is not a comment, even
        // when a comment line comes first.
        for middle in ["// note\n(((coffee)))", "// note\n{empty}"] {
            let doc = Parser::default().parse(&format!("first\n\n{middle}\n\nsecond\n"));
            assert_eq!(
                sources(doc.child_blocks()),
                ["first", middle, "second"],
                "middle: {middle:?}"
            );
        }
    }

    #[test]
    fn comment_with_metadata_is_dropped() {
        // Metadata above a comment with nothing below it to decorate dangles,
        // so, as in Asciidoctor, it is dropped along with the comment rather
        // than leaving an empty, titled block.
        let doc = Parser::default().parse("first\n\n.Title\n// comment\n");
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].title(), None);
        assert_eq!(doc.warnings().count(), 1);
    }
}

/// Block metadata above a comment decorates the block below the comment.
mod metadata_above_comment {
    use crate::{blocks::Block, tests::prelude::*};

    /// Describes each block as its context, followed by its title (`.title`),
    /// ID (`#id`), roles (`@role`), and declared style (`%style`), if any. Then
    /// comes its content, or its nested blocks in parentheses.
    fn outline<'a>(blocks: impl Iterator<Item = &'a Block<'a>>) -> String {
        blocks
            .map(|block| {
                let mut result = match block {
                    Block::Simple(simple) if simple.is_comment_only() => "line_comment".to_owned(),
                    _ => block.raw_context().to_string(),
                };

                if let Some(title) = block.title() {
                    result.push_str(&format!(".{title}"));
                }

                if let Some(id) = block.id() {
                    result.push_str(&format!("#{id}"));
                }

                for role in block.roles() {
                    result.push_str(&format!("@{role}"));
                }

                if let Some(style) = block.declared_style() {
                    result.push_str(&format!("%{style}"));
                }

                let children = outline(block.child_blocks());

                if !children.is_empty() {
                    result.push_str(&format!("({children})"));
                } else if let Some(content) = block.rendered_content()
                    && !content.is_empty()
                {
                    result.push_str(&format!(":{content}"));
                }

                result
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[track_caller]
    fn check(input: &str, expected: &str) {
        let doc = Parser::default().parse(input);
        assert_eq!(outline(doc.child_blocks()), expected, "input: {input:?}");
        assert_eq!(doc.warnings().count(), 0, "input: {input:?}");
    }

    #[test]
    fn each_kind_of_metadata() {
        check(".Ti\n// c\n----\nx\n----", "listing.Ti:x");
        check("[[i]]\n// c\n----\nx\n----", "listing#i:x");
        check("[#i.r]\n// c\n----\nx\n----", "listing#i@r:x");
        check("[square]\n// c\n* a", "list%square(list_item(paragraph:a))");
    }

    #[test]
    fn each_kind_of_block() {
        for (below, expected) in [
            ("text", "paragraph.Ti@r:text"),
            (" text", "literal.Ti@r:text"),
            ("NOTE: text", "admonition.Ti@r%NOTE:text"),
            ("> text", "quote.Ti@r(paragraph:text)"),
            ("====\ntext\n====", "example.Ti@r(paragraph:text)"),
            (". a", "list.Ti@r(list_item(paragraph:a))"),
            ("t:: a", "list.Ti@r(list_item(paragraph:a))"),
            ("image::x.png[]", "image.Ti@r"),
            ("'''", "thematic_break.Ti@r"),
            ("|===\n|a\n|===", "table.Ti@r"),
            ("toc::[]", "toc.Ti@r"),
        ] {
            // A literal paragraph doesn't have a raw context of its own.
            let expected = expected.replace("literal", "paragraph");
            check(&format!(".Ti\n[.r]\n// c\n{below}"), &expected);
        }
    }

    #[test]
    fn each_kind_of_comment() {
        for comments in [
            "// c\n// d",
            "// c\n\n// d",
            "\n// c\n\n",
            "////\nc\n\n----\n////",
            "//////\n////\n//////\n\n// d",
        ] {
            check(&format!(".Ti\n{comments}\n----\nx\n----"), "listing.Ti:x");
        }
    }

    #[test]
    fn style_selects_the_block_type() {
        check("[source]\n// c\nx", "paragraph%source:x");
        check(
            "[NOTE]\n// c\n====\nx\n====",
            "admonition%NOTE(paragraph:x)",
        );

        check("[stem]\n// c\n++++\nx\n++++", "stem%stem:x");
        check("[discrete]\n// c\n== x", "floating_title#_x%discrete");
    }

    #[test]
    fn combines_with_metadata_below_comment() {
        check(
            ".Ti\n[.r]\n// c\n[[i]]\n[.s]\n// d\n\n----\nx\n----",
            "listing.Ti#i@r@s:x",
        );
    }

    #[test]
    fn last_title_wins() {
        check(".A\n// c\n.B\n----\nx\n----", "listing.B:x");
        check(".A\n.B\n----\nx\n----", "listing.B:x");
    }

    #[test]
    fn comment_is_part_of_the_block_source() {
        let input = ".Ti\n// c\n----\nx\n----";
        let doc = Parser::default().parse(input);
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.span().data(), input);
    }

    #[test]
    fn inside_delimited_block() {
        check(
            "====\n.Ti\n// c\n----\nx\n----\n====",
            "example(listing.Ti:x)",
        );

        // The metadata doesn't escape the enclosing block: it dangles there and
        // is dropped.
        let doc = Parser::default().parse("====\n.Ti\n// c\n====\n\nx");
        assert_eq!(outline(doc.child_blocks()), "example paragraph:x");
        assert_eq!(doc.warnings().count(), 1);
    }

    #[test]
    fn no_block_below_comment() {
        // With no block below the comment, the metadata dangles and is
        // dropped along with the comment, as in Asciidoctor. Dangling metadata
        // never turns into text.
        for input in [".Ti\n// c", ".Ti\n////\nc\n////", ".Ti\n// c\n[.r]"] {
            let doc = Parser::default().parse(input);
            assert_eq!(outline(doc.child_blocks()), "", "input: {input:?}");
            assert_eq!(doc.warnings().count(), 1, "input: {input:?}");
        }
    }

    #[test]
    fn attribute_entry_below_comment() {
        // The comment and the attribute entry are both transparent: the entry
        // takes effect, and the metadata decorates the block below it.
        check(
            ".Ti\n// c\n:foo: bar\n\n{foo}",
            "attribute paragraph.Ti:bar",
        );

        check(
            "[example]\n// c\n:foo: bar\n\n{foo}",
            "attribute paragraph%example:bar",
        );

        // The same holds with the comment below the entry instead.
        check(".Ti\n:foo: bar\n// c\n{foo}", "attribute paragraph.Ti:bar");
    }

    #[test]
    fn attribute_entry_below_comment_in_list_continuation() {
        // The attribute entry takes effect but, as elsewhere in a list item,
        // is not one of the item's blocks.
        check(
            "* item\n+\n.Ti\n// c\n:foo: bar\n{foo}",
            "list(list_item(paragraph:item paragraph.Ti:bar))",
        );
    }

    #[test]
    fn attribute_entry_below_comment_without_block() {
        // With no block for the metadata to decorate, it is dropped along with
        // the comment, and the attribute entry still takes effect.
        check(".Ti\n// c\n:foo: bar\n", "attribute");
    }

    #[test]
    fn attribute_entry_below_comment_is_evaluated_once() {
        // Looking past the comment for an attribute entry must not interpret
        // its value, which would advance the counter an extra time.
        check(
            ".Ti\n// c\n\n:foo: {counter:n}\n\n{foo} {n}",
            "attribute paragraph.Ti:1 1",
        );
    }

    #[test]
    fn comment_style() {
        // The style applies to the comment itself, and must not hide the
        // paragraph below it.
        check(
            "[comment]\n////\nc\n////\n\nx",
            "comment%comment:c paragraph:x",
        );
    }

    #[test]
    fn above_list_item() {
        // The metadata and the comment are the last lines of the item above,
        // where they decorate nothing, so neither item carries the role.
        check(
            "* a\n[.r]\n// c\n* b",
            "list(list_item(paragraph:a) list_item(paragraph:b))",
        );

        check(
            "* a\n[.r]\n// c\n\n* b",
            "list(list_item(paragraph:a) list_item(paragraph:b))",
        );

        // A blank line above the metadata starts a new list, which the
        // metadata decorates.
        check(
            "* a\n\n[.r]\n// c\n* b",
            "list(list_item(paragraph:a)) list@r(list_item(paragraph:b))",
        );

        // As does a comment block, since it ends the list item. The metadata
        // is still the item's last line, though, so it decorates nothing.
        check(
            "* a\n[.r]\n////\nc\n////\n* b",
            "list(list_item(paragraph:a)) comment:c list(list_item(paragraph:b))",
        );
    }

    #[test]
    fn above_nested_list() {
        check(
            "* a\n[square]\n// c\n** b",
            "list(list_item(paragraph:a list%square(list_item(paragraph:b))))",
        );

        check(
            "* a\n+\n[.r]\n// c\n\n. b",
            "list(list_item(paragraph:a list@r(list_item(paragraph:b))))",
        );
    }

    #[test]
    fn in_description_list() {
        // A comment below an attribute line ends the description list (matching
        // Asciidoctor).
        check(
            "t:: a\n[.r]\n// c\n* b",
            "list(list_item(paragraph:a)) list@r(list_item(paragraph:b))",
        );

        check(
            "t:: a\n[.r]\n// c\nu:: b",
            "list(list_item(paragraph:a)) list@r(list_item(paragraph:b))",
        );

        check(
            "t:: a\n* b\n[.r]\n// c\n* d",
            "list(list_item(paragraph:a list(list_item(paragraph:b)))) \
             list@r(list_item(paragraph:d))",
        );

        // It doesn't if the attribute line follows a list continuation.
        check(
            "t:: a\n+\n[.r]\n// c\n* b",
            "list(list_item(paragraph:a list@r(list_item(paragraph:b))))",
        );
    }

    #[test]
    fn in_list_continuation() {
        for (below, expected) in [
            ("// c\nx", "paragraph.Ti:x"),
            ("\n// c\nx", "paragraph.Ti:x"),
            ("////\nc\n////\nx", "paragraph.Ti:x"),
            ("// c\n[.r]\nx", "paragraph.Ti@r:x"),
            ("// c\nNOTE: x", "admonition.Ti%NOTE:x"),
            ("// c\nimage::x.png[]", "image.Ti"),
        ] {
            check(
                &format!("* a\n+\n.Ti\n{below}"),
                &format!("list(list_item(paragraph:a {expected}))"),
            );
        }
    }

    #[test]
    fn in_list_continuation_above_detached_block() {
        // The comment uses up the continuation, so the list item ends before
        // these blocks (matching Asciidoctor). The metadata, and any metadata
        // lines directly below the comment, are read into the item, where they
        // decorate nothing and are dropped.
        for (below, expected) in [
            ("----\nx\n----", "listing:x"),
            ("====\nx\n====", "example(paragraph:x)"),
            ("[.r]\n----\nx\n----", "listing:x"),
            ("\nx", "paragraph:x"),
            ("\n// d\nx", "paragraph:x"),
            ("[.r]\n\nx", "paragraph:x"),
        ] {
            check(
                &format!("* a\n+\n.Ti\n// c\n{below}"),
                &format!("list(list_item(paragraph:a)) {expected}"),
            );
        }
    }

    #[test]
    fn in_list_continuation_above_continuation() {
        // A further list continuation doesn't detach the metadata: it carries
        // across it to the block that the continuation attaches.
        for input in [
            "* a\n+\n.Ti\n// c\n+\nx",
            "* a\n+\n.Ti\n// c\n+\n\nx",
            "* a\n+\n.Ti\n+\nx",
            "* a\n+\n.Ti\n\n+\nx",
        ] {
            check(input, "list(list_item(paragraph:a paragraph.Ti:x))");
        }

        check(
            "* a\n+\n.Ti\n// c\n[.r]\n+\nx",
            "list(list_item(paragraph:a paragraph.Ti@r:x))",
        );
    }

    #[test]
    fn in_list_continuation_at_the_end() {
        check("* a\n+\n.Ti\n// c", "list(list_item(paragraph:a))");
        check("* a\n+\n.Ti\n+", "list(list_item(paragraph:a))");
    }
}

/// A bracketed line ends the paragraph above it only when it has the shape of
/// a block attribute list or anchor, as Asciidoctor's `BlockAttributeLineRx`
/// decides. Any other bracketed line is paragraph text.
mod bracketed_line_below_paragraph_text {
    use crate::{blocks::IsBlock, tests::prelude::*};

    /// Returns the rendered content of each top-level block, with the ID of
    /// any block that has one.
    fn paragraphs(input: &str) -> Vec<(Option<String>, String)> {
        let doc = Parser::default().parse(input);

        doc.child_blocks()
            .map(|block| {
                (
                    block.id().map(str::to_owned),
                    block.rendered_content().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn other_bracketed_lines_continue_the_paragraph() {
        for (line, rendered) in [
            // An anchor whose ID is not a valid name.
            ("[[1bad]]", "[[1bad]]"),
            ("[[1bad,ref]]", "[[1bad,ref]]"),
            ("[[a b]]", "[[a b]]"),
            // An anchor with a comma but no reference text.
            ("[[x,]]", "[[x,]]"),
            // An attribute list that starts with a character an attribute
            // list cannot start with.
            ("[ foo]", "[ foo]"),
            ("[-x]", "[-x]"),
            ("[<x>]", "[&lt;x&gt;]"),
        ] {
            assert_eq!(
                paragraphs(&format!("a\n{line}\nb\n")),
                vec![(None, format!("a\n{rendered}\nb"))],
                "line: {line:?}"
            );
        }
    }

    #[test]
    fn block_attribute_lines_end_the_paragraph() {
        for line in [
            "[]", "[[]]", "[.r]", "[%o]", "[{x}]", "[,x]", "[\"x\"]", "['x']", "[é]",
        ] {
            assert_eq!(
                paragraphs(&format!("a\n{line}\nb\n"))
                    .into_iter()
                    .map(|(_, content)| content)
                    .collect::<Vec<_>>(),
                vec!["a", "b"],
                "line: {line:?}"
            );
        }
    }

    #[test]
    fn block_anchors_end_the_paragraph() {
        for (line, id) in [
            ("[[ok]]", "ok"),
            ("[[ok, r]]", "ok"),
            ("[[_x]]", "_x"),
            ("[[:x]]", ":x"),
            ("[[é-x.y:z]]", "é-x.y:z"),
            ("[#i]", "i"),
        ] {
            assert_eq!(
                paragraphs(&format!("a\n{line}\nb\n")),
                vec![
                    (None, "a".to_owned()),
                    (Some(id.to_owned()), "b".to_owned())
                ],
                "line: {line:?}"
            );
        }
    }

    #[test]
    fn run_of_invalid_anchors_is_one_paragraph() {
        // Each line used to become a paragraph of its own, reporting the
        // invalid anchor again for every line.
        let doc = Parser::default().parse("[[1bad]]\n[[1bad]]\n[[1bad]]\npara\n");

        let content: Vec<_> = doc
            .child_blocks()
            .map(|b| b.rendered_content().unwrap())
            .collect();

        assert_eq!(content, vec!["[[1bad]]\n[[1bad]]\n[[1bad]]\npara"]);

        assert_eq!(
            doc.warnings()
                .filter(|w| w.kind == WarningKind::InvalidBlockAnchorName)
                .count(),
            1
        );
    }

    #[test]
    fn quoted_paragraph_continues_past_an_invalid_anchor() {
        let doc = Parser::default().parse("\"a\n[[1bad]]\nb\"\n-- me\n");

        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.raw_context().as_ref(), "quote");
        assert_eq!(block.rendered_content(), Some("a\n[[1bad]]\nb"));
        assert_eq!(doc.child_blocks().count(), 1);
    }
}

/// A line that starts with an inline anchor (`[[id]]`) and ends with `]` is
/// not block metadata. Asciidoctor's `parse_block_metadata_line` takes a line
/// that starts with `[[` as metadata only if it matches `BlockAnchorRx` (the
/// whole line is the anchor), and `BlockAttributeLineRx` cannot match it
/// because `[` cannot start an attribute list. So it is paragraph text.
mod inline_anchor_at_start_of_paragraph {
    use crate::{blocks::IsBlock, tests::prelude::*};

    /// Returns the context and rendered content of each top-level block.
    fn blocks(doc: &crate::Document) -> Vec<(String, String)> {
        doc.child_blocks()
            .map(|block| {
                (
                    block.raw_context().as_ref().to_owned(),
                    block.rendered_content().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn ends_with_bracket() {
        let doc = Parser::default().parse("[[a1]]x y[a]");

        assert_eq!(
            blocks(&doc),
            vec![("paragraph".to_owned(), "<a id=\"a1\"></a>x y[a]".to_owned())]
        );

        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn with_reftext_and_inline_macro_above_list() {
        let doc = Parser::default().parse("[[a1,Ref Text]]x stem:[a]\n\n* item\n");

        let blocks = blocks(&doc);
        assert_eq!(blocks.len(), 2, "blocks: {blocks:?}");
        assert_eq!(blocks[0].0, "paragraph");
        assert!(
            blocks[0].1.starts_with("<a id=\"a1\"></a>x "),
            "paragraph: {:?}",
            blocks[0].1
        );
        assert_eq!(blocks[1].0, "list");

        // The list is not decorated by the paragraph line.
        let list = doc.child_blocks().nth(1).unwrap();
        assert!(list.id().is_none());
        assert!(list.attrlist().is_none());

        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn without_trailing_bracket() {
        let doc = Parser::default().parse("[[a1]]x y");

        assert_eq!(
            blocks(&doc),
            vec![("paragraph".to_owned(), "<a id=\"a1\"></a>x y".to_owned())]
        );

        assert!(doc.warnings().next().is_none());
    }
}

/// A bracketed line whose contents cannot start an attribute list, such as
/// `[-x]`, is not block metadata. Asciidoctor's `BlockAttributeListRx` (and
/// the attribute-list branch of `BlockAttributeLineRx`) requires the character
/// after `[` to be a word character or one of `.#%{,"'`, or the list to be
/// empty. So such a line is paragraph text wherever it appears.
mod bracketed_line_that_cannot_start_an_attrlist {
    use crate::{blocks::IsBlock, tests::prelude::*};

    /// Describes each block as its context, any declared style after `@`, and
    /// its rendered content, with nested blocks in parentheses.
    fn outline<'a>(blocks: impl Iterator<Item = &'a crate::blocks::Block<'a>>) -> String {
        blocks
            .map(|block| {
                let style = block
                    .declared_style()
                    .map(|style| format!("@{style}"))
                    .unwrap_or_default();

                format!(
                    "{context}{style}({content}{children})",
                    context = block.raw_context(),
                    content = block.rendered_content().unwrap_or_default(),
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
        assert!(
            doc.warnings().next().is_none(),
            "input: {input:?}, warnings: {:?}",
            doc.warnings().collect::<Vec<_>>()
        );
        assert!(doc.header().title().is_none(), "input: {input:?}");
    }

    #[test]
    fn above_a_paragraph() {
        for (line, rendered) in [
            ("[-x]", "[-x]"),
            ("[<x>]", "[&lt;x&gt;]"),
            ("[!x]", "[!x]"),
            ("[*]", "[*]"),
            ("[ x]", "[ x]"),
            ("[\tx]", "[\tx]"),
        ] {
            check(
                &format!("{line}\npara"),
                &format!("paragraph({rendered}\npara)"),
            );
        }
    }

    #[test]
    fn alone() {
        check("[-x]", "paragraph([-x])");
    }

    #[test]
    fn above_a_list() {
        check(
            "[-x]\n\n* item",
            "paragraph([-x]) list(list_item(paragraph(item)))",
        );
    }

    #[test]
    fn above_a_document_title() {
        check(
            "[-x]\n= Title\n\nbody",
            "paragraph([-x]\n= Title) paragraph(body)",
        );
    }

    #[test]
    fn below_a_bare_description_list_term() {
        // Only a line shaped like a block attribute list or anchor ends the
        // list here; any other bracketed line is the term's description.
        for line in ["[-x]", "[[1bad]]"] {
            check(
                &format!("term::\n{line}\nb"),
                &format!("list(list_item(paragraph({line}\nb)))"),
            );
        }
    }

    #[test]
    fn after_a_list_continuation() {
        check(
            "* a\n+\n[-x]\nb",
            "list(list_item(paragraph(a) paragraph([-x]\nb)))",
        );
    }

    #[test]
    fn valid_attribute_lists_still_apply() {
        // The first character of the list decides: a word character, including
        // a non-ASCII letter, or one of `.#%{,"'`.
        let doc = Parser::default().parse("[é]\npara");
        assert_eq!(outline(doc.child_blocks()), "paragraph@é(para)");

        let doc = Parser::default().parse("[]\npara");
        assert_eq!(outline(doc.child_blocks()), "paragraph(para)");
    }
}

mod passthroughs_in_filtered_content {
    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        blocks::{FindBlocks, IsBlock},
    };

    fn rendered(source: &str) -> String {
        let doc = Parser::default().parse(source);
        let block = doc.child_blocks().next().unwrap();
        block.rendered_content().unwrap().to_string()
    }

    #[test]
    fn paragraph_with_a_dropped_comment_line() {
        assert_eq!(
            rendered("pass:[<b>x</b>]\n// c\n+++<i>y</i>+++\n"),
            "<b>x</b>\n<i>y</i>"
        );
    }

    #[test]
    fn literal_paragraph_with_its_indent_stripped() {
        assert_eq!(
            rendered("[subs=+macros]\n  pass:[<b>x</b>]\n  b\n"),
            "<b>x</b>\nb"
        );
    }
}

mod verbatim_indent {
    //! A paragraph styled `literal`, `listing`, or `source` honors the
    //! `indent`, `source-indent`, and `tabsize` attributes, as a delimited
    //! verbatim block does. Without them it keeps its source indentation.
    //! Expected values were checked against Asciidoctor 2.0.26.

    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        blocks::{Block, FindBlocks, SimpleBlockStyle},
        tests::assert_dom::{ToVirtualDom, query_xpath},
        warnings::{Warning, WarningKind},
    };

    /// The rendered content of the document's last paragraph, plus the kinds
    /// of every warning the parse recorded.
    fn parse(source: &str) -> (String, Vec<WarningKind>) {
        let doc = Parser::default().parse(source);

        let content = doc
            .descendant_blocks()
            .filter_map(|block| match block {
                Block::Simple(simple) => Some(simple.content().rendered().to_string()),
                _ => None,
            })
            .last()
            .unwrap();

        let warnings = doc
            .warnings()
            .map(|w: &Warning<'_>| w.kind.clone())
            .collect();

        (content, warnings)
    }

    fn content(source: &str) -> String {
        parse(source).0
    }

    #[test]
    fn styled_paragraph_keeps_its_indentation() {
        assert_eq!(content("[literal]\n  a\n    b\n"), "  a\n    b");
        assert_eq!(content("[listing]\n  a\n    b\n"), "  a\n    b");
        assert_eq!(content("[source]\n  a\n    b\n"), "  a\n    b");

        // A first line indented more than a later one is not cut down to
        // that later line's indent.
        assert_eq!(content("[literal]\n    a\n  b\n"), "    a\n  b");
    }

    #[test]
    fn styled_paragraph_keeps_its_indentation_in_html() {
        let doc = Parser::default().parse("[literal]\n  a\n    b\n");
        let vd = doc.to_virtual_dom();
        let pres = query_xpath(&vd, "//pre");
        assert_eq!(pres.len(), 1);
        assert_eq!(pres[0].text.as_deref(), Some("  a\n    b"));
    }

    #[test]
    fn indent_zero_strips_block_indent() {
        let (content, warnings) = parse("[literal,indent=0]\n  a\n    b\n");
        assert_eq!(content, "a\n  b");
        assert!(warnings.is_empty());
    }

    #[test]
    fn indent_sets_block_indent() {
        assert_eq!(content("[listing,indent=1]\n    a\n      b\n"), " a\n   b");
        assert_eq!(content("[source,ruby,indent=0]\n  a\n    b\n"), "a\n  b");
    }

    #[test]
    fn indent_is_added_to_flush_left_lines() {
        assert_eq!(content("[literal,indent=2]\na\n  b\n"), "  a\n    b");
    }

    #[test]
    fn negative_indent_keeps_indentation() {
        assert_eq!(content("[literal,indent=-1]\n  a\n    b\n"), "  a\n    b");
    }

    #[test]
    fn source_indent_applies_to_source_paragraph() {
        assert_eq!(
            content(":source-indent: 1\n\n[source]\n    a\n      b\n"),
            " a\n   b"
        );
    }

    #[test]
    fn source_indent_does_not_apply_to_listing_or_literal_paragraph() {
        assert_eq!(
            content(":source-indent: 1\n\n[listing]\n    a\n      b\n"),
            "    a\n      b"
        );
        assert_eq!(
            content(":source-indent: 0\n\n[literal]\n    a\n      b\n"),
            "    a\n      b"
        );

        // `[listing]` names a style, so `source-language` does not turn the
        // paragraph into a source block.
        assert_eq!(
            content(":source-language: ruby\n:source-indent: 1\n\n[listing]\n    a\n"),
            "    a"
        );
    }

    #[test]
    fn block_tabsize_expands_tabs() {
        assert_eq!(
            content("[literal,tabsize=4]\n\ta\n\t\tb\n"),
            "    a\n        b"
        );
    }

    #[test]
    fn document_tabsize_expands_tabs_then_indent_applies() {
        assert_eq!(
            content(":tabsize: 2\n\n[literal,indent=0]\n\ta\n\t\tb\n"),
            "a\n  b"
        );
    }

    #[test]
    fn unstyled_indented_paragraph_ignores_indent_and_tabsize() {
        // An indented literal paragraph only has its block indent removed.
        let doc = Parser::default().parse(":tabsize: 2\n\n[indent=4]\n  a\n    b\n");
        let block = doc.child_blocks().next().unwrap();
        let Block::Simple(simple) = block else {
            panic!("expected a simple block, got {block:?}");
        };
        assert_eq!(simple.style(), SimpleBlockStyle::Literal);
        assert_eq!(simple.content().rendered(), "a\n  b");

        assert_eq!(content(":tabsize: 2\n\n\ta\n\t\tb\n"), "a\n\tb");
    }

    #[test]
    fn normal_paragraph_ignores_indent() {
        assert_eq!(content("[normal,indent=3]\n  a\n"), "a");
    }

    #[test]
    fn list_continuation_paragraph_keeps_its_indentation() {
        assert_eq!(
            content("* item\n+\n[literal]\n  foo\n    bar\n"),
            "  foo\n    bar"
        );
        assert_eq!(
            content("term::\n+\n[literal]\n    foo\n  bar\n"),
            "    foo\n  bar"
        );
    }

    #[test]
    fn list_continuation_paragraph_honors_indent() {
        assert_eq!(
            content("term:: desc\n+\n[listing,indent=1]\n    foo\n  bar\n"),
            "   foo\n bar"
        );

        // A verbatim paragraph runs to the next blank line, so a flush-left
        // list marker is part of its content and leaves no block indent.
        assert_eq!(
            content("* item\n+\n[literal,indent=0]\n  foo\n    bar\n* next\n"),
            "  foo\n    bar\n* next"
        );
    }

    #[test]
    fn huge_indent_is_clamped_with_warning() {
        let (content, warnings) = parse("[literal,indent=4611686018427387904]\n  a\n");
        assert_eq!(content, format!("{}a", " ".repeat(256)));
        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "indent".to_string(),
                maximum: 256
            }]
        );
    }

    #[test]
    fn huge_source_indent_and_tabsize_are_clamped_with_warnings() {
        let (content, warnings) = parse(
            ":source-indent: 4611686018427387904\n:tabsize: 4611686018427387904\n\n\
             [source]\n\ta\n",
        );
        assert_eq!(content, format!("{}a", " ".repeat(256)));
        assert_eq!(
            warnings,
            vec![
                WarningKind::IndentWidthClamped {
                    attribute: "tabsize".to_string(),
                    maximum: 256
                },
                WarningKind::IndentWidthClamped {
                    attribute: "indent".to_string(),
                    maximum: 256
                },
            ]
        );
    }

    #[test]
    fn clamp_warning_is_reported_on_first_line() {
        let doc = Parser::default().parse("[listing,indent=99999]\n a\n b\n");
        let warnings: Vec<_> = doc.warnings().collect();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].location.data(), " a");
        assert_eq!(warnings[0].location.line(), 2);
    }

    #[test]
    fn clamp_warning_in_list_continuation_is_reported_once() {
        let (_, warnings) = parse("* item\n** sub\n+\n[source,indent=99999]\n a\n");
        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "indent".to_string(),
                maximum: 256
            }]
        );

        let (_, warnings) = parse("term::\n+\n[literal,tabsize=99999]\n\ta\nterm2:: x\n");
        assert_eq!(
            warnings,
            vec![WarningKind::IndentWidthClamped {
                attribute: "tabsize".to_string(),
                maximum: 256
            }]
        );
    }
}

/// A `source` style is not a context of its own: Asciidoctor makes a
/// `[source]` paragraph a `listing` block with the `source` style.
#[test]
fn source_paragraph_resolves_to_listing_context() {
    use crate::{
        blocks::{FindBlocks, IsBlock},
        tests::prelude::*,
    };

    let doc = Parser::default().parse("[source]\nputs 1\n");
    let block = doc.child_blocks().next().unwrap();

    assert_eq!(block.raw_context().as_ref(), "paragraph");
    assert_eq!(block.resolved_context().as_ref(), "listing");
    assert_eq!(block.declared_style(), Some("source"));
}

mod source_language {
    //! A `source` paragraph with no language of its own takes its language
    //! from the `source-language` document attribute. A paragraph is never
    //! promoted to a source block: an unstyled or `[listing]` paragraph stays
    //! as it is. Expected values were checked against Asciidoctor 2.0.26.

    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        blocks::{Block, FindBlocks, IsBlock, SimpleBlockStyle},
        tests::assert_dom::assert_css,
    };

    /// The style and language of the document's last paragraph.
    fn facts(source: &str) -> (SimpleBlockStyle, Option<String>) {
        let doc = Parser::default().parse(source);
        let block = doc
            .descendant_blocks()
            .filter(|block| matches!(block, Block::Simple(_)))
            .last()
            .unwrap();
        let Block::Simple(simple) = block else {
            unreachable!()
        };
        let language = block
            .attrlist()
            .and_then(|a| a.named_attribute("language"))
            .map(|a| a.value().to_string());
        (simple.style(), language)
    }

    #[test]
    fn source_paragraph_takes_source_language() {
        assert_eq!(
            facts(":source-language: ruby\n\n[source]\nx\n"),
            (SimpleBlockStyle::Source, Some("ruby".to_string()))
        );

        let doc = Parser::default().parse(":source-language: ruby\n\n[source]\nx\n");
        assert_css(
            &doc,
            ".listingblock pre.highlight > code.language-ruby[data-lang=\"ruby\"]",
            1,
        );
    }

    #[test]
    fn source_paragraph_keeps_its_own_language() {
        assert_eq!(
            facts(":source-language: ruby\n\n[source,py]\nx\n"),
            (SimpleBlockStyle::Source, Some("py".to_string()))
        );
        assert_eq!(facts("[source]\nx\n"), (SimpleBlockStyle::Source, None));
    }

    /// The `linenums` of the document's last paragraph.
    fn linenums(source: &str) -> Option<String> {
        let doc = Parser::default().parse(source);
        doc.descendant_blocks()
            .filter(|block| matches!(block, Block::Simple(_)))
            .last()
            .unwrap()
            .attrlist()
            .and_then(|a| a.named_attribute("linenums"))
            .map(|a| a.value().to_string())
    }

    #[test]
    fn source_paragraph_linenums() {
        // A `source` paragraph resolves `linenums` as a `[source]` listing
        // block does: from its third positional attribute, its `linenums`
        // option, or the `source-linenums-option` document attribute.
        assert_eq!(
            linenums("[source,ruby,linenums]\nx\n"),
            Some("linenums".to_string())
        );
        assert_eq!(linenums("[source%linenums]\nx\n"), Some(String::new()));
        assert_eq!(
            linenums(":source-linenums-option:\n\n[source]\nx\n"),
            Some(String::new())
        );
        assert_eq!(linenums("[source,ruby]\nx\n"), None);

        // Other paragraphs are not source blocks.
        assert_eq!(linenums("[listing,ruby,linenums]\nx\n"), None);
        assert_eq!(linenums(":source-linenums-option:\n\nx\n"), None);
    }

    #[test]
    fn source_paragraph_second_positional_overwrites_named_language() {
        assert_eq!(
            facts("[source,py,language=rb]\nx\n"),
            (SimpleBlockStyle::Source, Some("py".to_string()))
        );
    }

    #[test]
    fn other_paragraphs_are_not_promoted() {
        assert_eq!(
            facts(":source-language: ruby\n\n[listing]\nx\n"),
            (SimpleBlockStyle::Listing, None)
        );
        assert_eq!(
            facts(":source-language: ruby\n\nx\n"),
            (SimpleBlockStyle::Paragraph, None)
        );
        assert_eq!(
            facts(":source-language: ruby\n\n.Title\nx\n"),
            (SimpleBlockStyle::Paragraph, None)
        );
    }

    #[test]
    fn source_indent_applies_to_source_paragraph_under_source_language() {
        let doc = Parser::default()
            .parse(":source-language: ruby\n:source-indent: 1\n\n[source]\n    a\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.rendered_content(), Some(" a"));
    }
}

mod verbatim_paragraph_block_starts {
    //! A paragraph styled `literal`, `listing`, or `source` reads its lines as
    //! verbatim text up to the next blank line, so a first line that looks like
    //! the start of a list, a break, an admonition, a block macro, or a
    //! Markdown blockquote is just text. A section title still wins, as does a
    //! delimiter line. Expected values were checked against Asciidoctor 2.0.26.

    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        blocks::{Block, FindBlocks, IsBlock, SimpleBlockStyle},
        tests::assert_dom::{ToVirtualDom, query_xpath},
    };

    /// The style and rendered content of the document's only block, which must
    /// be a simple block, after checking that the parse recorded no warnings.
    fn verbatim(source: &str) -> (SimpleBlockStyle, String) {
        let doc = Parser::default().parse(source);
        assert_eq!(doc.warnings().count(), 0, "warnings for {source:?}");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1, "blocks for {source:?}");

        match blocks[0] {
            Block::Simple(simple) => (simple.style(), simple.content().rendered().to_string()),
            other => panic!("expected a simple block for {source:?}, got {other:?}"),
        }
    }

    #[test]
    fn indented_list_under_source_with_indent() {
        assert_eq!(
            verbatim("[source,indent=0]\n  * a\n    * b"),
            (SimpleBlockStyle::Source, "* a\n  * b".to_string())
        );
    }

    #[test]
    fn list_lines_in_html() {
        let doc = Parser::default().parse("[literal]\n* a\n  * b");
        let vd = doc.to_virtual_dom();
        let pres = query_xpath(&vd, "//pre");
        assert_eq!(pres.len(), 1);
        assert_eq!(pres[0].text.as_deref(), Some("* a\n  * b"));
        assert!(query_xpath(&vd, "//ul").is_empty());
    }

    #[test]
    fn list_lines() {
        assert_eq!(
            verbatim("[literal]\n* a\n* b"),
            (SimpleBlockStyle::Literal, "* a\n* b".to_string())
        );
        assert_eq!(
            verbatim("[listing]\n* a\n* b"),
            (SimpleBlockStyle::Listing, "* a\n* b".to_string())
        );
        assert_eq!(
            verbatim("[source]\n* a\n* b"),
            (SimpleBlockStyle::Source, "* a\n* b".to_string())
        );
        assert_eq!(
            verbatim("[source]\n. a\n. b"),
            (SimpleBlockStyle::Source, ". a\n. b".to_string())
        );
        assert_eq!(
            verbatim("[source]\nterm:: def"),
            (SimpleBlockStyle::Source, "term:: def".to_string())
        );
        assert_eq!(
            verbatim("[source]\nterm;; def"),
            (SimpleBlockStyle::Source, "term;; def".to_string())
        );
        assert_eq!(
            verbatim("[source]\n<1> x"),
            (SimpleBlockStyle::Source, "&lt;1&gt; x".to_string())
        );
    }

    #[test]
    fn break_lines() {
        assert_eq!(
            verbatim("[source]\n'''"),
            (SimpleBlockStyle::Source, "'''".to_string())
        );
        assert_eq!(
            verbatim("[source]\n***"),
            (SimpleBlockStyle::Source, "***".to_string())
        );
        assert_eq!(
            verbatim("[listing]\n<<<"),
            (SimpleBlockStyle::Listing, "&lt;&lt;&lt;".to_string())
        );
    }

    #[test]
    fn admonition_macro_and_quote_lines() {
        assert_eq!(
            verbatim("[source]\nNOTE: hi"),
            (SimpleBlockStyle::Source, "NOTE: hi".to_string())
        );
        assert_eq!(
            verbatim("[source]\nimage::a.png[]"),
            (SimpleBlockStyle::Source, "image::a.png[]".to_string())
        );
        assert_eq!(
            verbatim("[listing]\ntoc::[]"),
            (SimpleBlockStyle::Listing, "toc::[]".to_string())
        );
        assert_eq!(
            verbatim("[source]\n> quoted"),
            (SimpleBlockStyle::Source, "&gt; quoted".to_string())
        );
        assert_eq!(
            verbatim("[source]\n\"quoted\"\n-- someone"),
            (
                SimpleBlockStyle::Source,
                "\"quoted\"\n-- someone".to_string()
            )
        );
    }

    #[test]
    fn after_other_metadata_lines() {
        // A comment line, a blank line, a block title, or an attribute entry
        // between the style and the list-like line does not change the result.
        assert_eq!(
            verbatim("[source]\n// c\n* a"),
            (SimpleBlockStyle::Source, "* a".to_string())
        );
        assert_eq!(
            verbatim("[source]\n\n* a"),
            (SimpleBlockStyle::Source, "* a".to_string())
        );
        assert_eq!(
            verbatim("[source]\n.Title\n* a"),
            (SimpleBlockStyle::Source, "* a".to_string())
        );

        let doc = Parser::default().parse("[source]\n:foo: bar\n* a");
        assert_eq!(doc.warnings().count(), 0);
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 2);
        assert!(matches!(blocks[0], Block::DocumentAttribute(_)));
        let Block::Simple(simple) = blocks[1] else {
            panic!("expected a simple block, got {:?}", blocks[1]);
        };
        assert_eq!(simple.style(), SimpleBlockStyle::Source);
        assert_eq!(simple.content().rendered(), "* a");
    }

    #[test]
    fn ends_at_blank_line() {
        let doc = Parser::default().parse("[source]\n* a\nb\n\nafter");
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 2);

        let Block::Simple(listing) = blocks[0] else {
            panic!("expected a simple block, got {:?}", blocks[0]);
        };
        assert_eq!(listing.style(), SimpleBlockStyle::Source);
        assert_eq!(listing.content().rendered(), "* a\nb");

        let Block::Simple(after) = blocks[1] else {
            panic!("expected a simple block, got {:?}", blocks[1]);
        };
        assert_eq!(after.style(), SimpleBlockStyle::Paragraph);
        assert_eq!(after.content().rendered(), "after");
    }

    #[test]
    fn section_title_still_wins() {
        for source in [
            "intro\n\n[literal]\n== Not a section\nmore",
            "intro\n\n[listing]\n== Not a section\nmore",
            "intro\n\n[source]\n== Not a section\nmore",
        ] {
            let doc = Parser::default().parse(source);
            let blocks: Vec<_> = doc.child_blocks().collect();
            assert_eq!(blocks.len(), 2, "blocks for {source:?}");

            let Block::Section(section) = blocks[1] else {
                panic!("expected a section for {source:?}, got {:?}", blocks[1]);
            };
            assert_eq!(section.section_title(), "Not a section");

            let children: Vec<_> = section.child_blocks().collect();
            assert_eq!(children.len(), 1);
            let Block::Simple(more) = children[0] else {
                panic!("expected a simple block, got {:?}", children[0]);
            };
            assert_eq!(more.style(), SimpleBlockStyle::Paragraph);
            assert_eq!(more.content().rendered(), "more");
        }
    }

    #[test]
    fn delimiter_line_still_wins() {
        // The style masquerades over the delimited block below it.
        for source in ["[source]\n----\ncode\n----", "[source]\n--\ncode\n--"] {
            let doc = Parser::default().parse(source);
            let blocks: Vec<_> = doc.child_blocks().collect();
            assert_eq!(blocks.len(), 1, "blocks for {source:?}");
            assert!(
                matches!(
                    blocks[0],
                    Block::RawDelimited(_) | Block::CompoundDelimited(_)
                ),
                "expected a delimited block for {source:?}, got {:?}",
                blocks[0]
            );
            assert_eq!(
                blocks[0].resolved_context().as_ref(),
                "listing",
                "for {source:?}"
            );
        }

        let doc = Parser::default().parse("[source]\n|===\n|a\n|===");
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert!(matches!(blocks[0], Block::Table(_)));
    }

    #[test]
    fn later_block_lines_stay_verbatim() {
        // Past the first line, a delimiter, an attribute list, an anchor, a
        // block title, a comment, or an attribute entry is text too: the
        // paragraph runs to the next blank line. (The first lines are long
        // enough that a delimiter below them can't be a setext section
        // underline, which Asciidoctor would try first.)
        assert_eq!(
            verbatim("[source]\n* a long line\n----\ncode\n----"),
            (
                SimpleBlockStyle::Source,
                "* a long line\n----\ncode\n----".to_string()
            )
        );
        assert_eq!(
            verbatim("[listing]\na long line\n====\nb\n===="),
            (
                SimpleBlockStyle::Listing,
                "a long line\n====\nb\n====".to_string()
            )
        );
        assert_eq!(
            verbatim("[listing]\na long line\n--\nb"),
            (SimpleBlockStyle::Listing, "a long line\n--\nb".to_string())
        );
        assert_eq!(
            verbatim("[literal]\na\n....\nb\n...."),
            (SimpleBlockStyle::Literal, "a\n....\nb\n....".to_string())
        );
        assert_eq!(
            verbatim("[source]\na\n|===\n|x\n|==="),
            (SimpleBlockStyle::Source, "a\n|===\n|x\n|===".to_string())
        );
        assert_eq!(
            verbatim("[source]\na\n[foo]\nb"),
            (SimpleBlockStyle::Source, "a\n[foo]\nb".to_string())
        );
        assert_eq!(
            verbatim("[source]\na\n[[id]]\nb"),
            (SimpleBlockStyle::Source, "a\n[[id]]\nb".to_string())
        );
        assert_eq!(
            verbatim("[source]\na\n.Title\nb"),
            (SimpleBlockStyle::Source, "a\n.Title\nb".to_string())
        );
        assert_eq!(
            verbatim("[source]\na\n// c\nb"),
            (SimpleBlockStyle::Source, "a\n// c\nb".to_string())
        );
        assert_eq!(
            verbatim("[source]\na\n:foo: bar\nb"),
            (SimpleBlockStyle::Source, "a\n:foo: bar\nb".to_string())
        );
    }

    #[test]
    fn list_continuation_line_still_ends_it() {
        let doc = Parser::default().parse("[source]\na long line\n+\nb");
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 2);

        let Block::Simple(listing) = blocks[0] else {
            panic!("expected a simple block, got {:?}", blocks[0]);
        };
        assert_eq!(listing.style(), SimpleBlockStyle::Source);
        assert_eq!(listing.content().rendered(), "a long line");

        let Block::Simple(after) = blocks[1] else {
            panic!("expected a simple block, got {:?}", blocks[1]);
        };
        assert_eq!(after.style(), SimpleBlockStyle::Paragraph);
        assert_eq!(after.content().rendered(), "+\nb");
    }

    #[test]
    fn attached_to_list_item() {
        let doc = Parser::default().parse("* item\n+\n[source]\nNOTE: x\n- y");
        assert_eq!(doc.warnings().count(), 0);

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        let Block::List(list) = blocks[0] else {
            panic!("expected a list, got {:?}", blocks[0]);
        };

        let items: Vec<_> = list.child_blocks().collect();
        assert_eq!(items.len(), 1);

        let item_blocks: Vec<_> = items[0].child_blocks().collect();
        assert_eq!(item_blocks.len(), 2);
        let Block::Simple(listing) = item_blocks[1] else {
            panic!("expected a simple block, got {:?}", item_blocks[1]);
        };
        assert_eq!(listing.style(), SimpleBlockStyle::Source);
        assert_eq!(listing.content().rendered(), "NOTE: x\n- y");
    }

    #[test]
    fn language_without_style_is_not_verbatim() {
        // `[,ruby]` promotes only a delimited listing block, so a list below
        // it is still a list.
        let doc = Parser::default().parse("[,ruby]\n* a");
        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert!(matches!(blocks[0], Block::List(_)));
    }
}

mod continuation_verbatim_paragraph_list_boundary {
    //! A `[source]`, `[listing]`, or `[literal]` paragraph attached to a list
    //! item by a `+` continuation ends at a flush-left sibling list marker,
    //! because the list item ends there (asciidoc-rs/asciidoc-parser#1570).
    //! So does one directly below the item's text, with no continuation
    //! (asciidoc-rs/asciidoc-parser#1827).
    //! Expected values were checked against Asciidoctor 2.0.26.

    use pretty_assertions_sorted::assert_eq;

    use crate::{
        HasSpan, Parser,
        blocks::{Block, FindBlocks, IsBlock, SimpleBlockStyle},
        tests::prelude::rendered_paragraphs,
    };

    /// One simple block inside a list item: its style and rendered content.
    type Item = Vec<(SimpleBlockStyle, String)>;

    /// The items of the document's only block, which must be a list, after
    /// checking that the parse recorded no warnings. Each item is the list of
    /// the simple blocks it holds.
    fn list_items(source: &str) -> Vec<Item> {
        let doc = Parser::default().parse(source);
        assert_eq!(doc.warnings().count(), 0, "warnings for {source:?}");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1, "blocks for {source:?}");
        let Block::List(list) = blocks[0] else {
            panic!("expected a list for {source:?}, got {:?}", blocks[0]);
        };

        list.child_blocks()
            .map(|item| {
                item.child_blocks()
                    .map(|block| match block {
                        Block::Simple(simple) => {
                            (simple.style(), simple.content().rendered().to_string())
                        }
                        other => panic!("expected a simple block for {source:?}, got {other:?}"),
                    })
                    .collect()
            })
            .collect()
    }

    fn p(text: &str) -> (SimpleBlockStyle, String) {
        (SimpleBlockStyle::Paragraph, text.to_string())
    }

    fn styled(style: SimpleBlockStyle, text: &str) -> (SimpleBlockStyle, String) {
        (style, text.to_string())
    }

    #[test]
    fn source_stops_at_sibling() {
        assert_eq!(
            list_items("* a\n+\n[source]\nx\n* b"),
            vec![
                vec![p("a"), styled(SimpleBlockStyle::Source, "x")],
                vec![p("b")],
            ]
        );
    }

    #[test]
    fn listing_stops_at_sibling() {
        assert_eq!(
            list_items("* a\n+\n[listing]\nx\n* b"),
            vec![
                vec![p("a"), styled(SimpleBlockStyle::Listing, "x")],
                vec![p("b")],
            ]
        );
    }

    #[test]
    fn literal_stops_at_sibling() {
        assert_eq!(
            list_items("* a\n+\n[literal]\nx\n* b"),
            vec![
                vec![p("a"), styled(SimpleBlockStyle::Literal, "x")],
                vec![p("b")],
            ]
        );
    }

    #[test]
    fn source_stops_at_sibling_term() {
        assert_eq!(
            list_items("t:: a\n+\n[source]\nx\nu:: b"),
            vec![
                vec![p("a"), styled(SimpleBlockStyle::Source, "x")],
                vec![p("b")],
            ]
        );
    }

    #[test]
    fn indented_content_keeps_sibling_marker() {
        assert_eq!(
            list_items("* a\n+\n[source]\n  x\n* b"),
            vec![vec![p("a"), styled(SimpleBlockStyle::Source, "  x\n* b")]]
        );
    }

    #[test]
    fn deeper_marker_is_text() {
        assert_eq!(
            list_items("* a\n+\n[source]\nx\n** b"),
            vec![vec![p("a"), styled(SimpleBlockStyle::Source, "x\n** b")]]
        );
    }

    #[test]
    fn blank_line_before_sibling() {
        assert_eq!(
            list_items("* a\n+\n[source]\nx\n\n* b"),
            vec![
                vec![p("a"), styled(SimpleBlockStyle::Source, "x")],
                vec![p("b")],
            ]
        );
    }

    #[test]
    fn directly_below_text_stops_at_sibling() {
        for (attrlist, style) in [
            ("source,sh", SimpleBlockStyle::Source),
            ("listing", SimpleBlockStyle::Listing),
            ("literal", SimpleBlockStyle::Literal),
        ] {
            for (first, second) in [("* ", "* "), (". ", ". ")] {
                assert_eq!(
                    list_items(&format!("{first}a\n[{attrlist}]\nx\ny\n{second}b")),
                    vec![vec![p("a"), styled(style, "x\ny")], vec![p("b")]],
                    "[{attrlist}] below {first:?}"
                );
            }
        }
    }

    #[test]
    fn stops_at_block_delimiter() {
        // The list item ends at a delimiter line, so the delimited block stands
        // on its own between two lists (asciidoc-rs/asciidoc-parser#1842).
        for style in ["source,sh", "listing", "literal", "verse"] {
            for join in ["", "+\n"] {
                for (delimiter, context) in [
                    ("----", "listing"),
                    ("====", "example"),
                    ("|===", "table"),
                    ("--", "open"),
                    ("```", "listing"),
                ] {
                    let source =
                        format!("* a\n{join}[{style}]\nx\n{delimiter}\n|y\n{delimiter}\n* b");
                    let doc = Parser::default().parse(&source);
                    assert_eq!(doc.warnings().count(), 0, "warnings for {source:?}");

                    let blocks: Vec<_> = doc.child_blocks().collect();
                    let contexts: Vec<_> = blocks
                        .iter()
                        .map(|block| block.resolved_context().to_string())
                        .collect();
                    assert_eq!(contexts, ["list", context, "list"], "{source:?}");
                    assert_eq!(
                        blocks[0].span().data(),
                        format!("* a\n{join}[{style}]\nx"),
                        "{source:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn indented_content_keeps_block_delimiter() {
        assert_eq!(
            list_items("* a\n+\n[source]\n  x\n----\ny"),
            vec![vec![
                p("a"),
                styled(SimpleBlockStyle::Source, "  x\n----\ny")
            ]]
        );
    }

    #[test]
    fn indented_content_stops_at_sibling_term() {
        assert_eq!(
            list_items("t:: a\n+\n[source]\n  x\n* y\nu:: b"),
            vec![
                vec![p("a"), styled(SimpleBlockStyle::Source, "  x\n* y")],
                vec![p("b")],
            ]
        );
    }

    #[test]
    fn directly_below_callout_text_stops_at_sibling() {
        let doc = Parser::default().parse("----\nx <1>\ny <2>\n----\n<1> a\n[source]\nz\n<2> b");
        assert_eq!(doc.warnings().count(), 0);

        // The callout list's items: the first holds `a` and the source
        // paragraph.
        assert_eq!(rendered_paragraphs(&doc), ["a", "z", "b"]);
    }

    #[test]
    fn verse_directly_below_text_stops_at_sibling() {
        let doc = Parser::default().parse("* a\n[verse]\nx\ny\n* b");
        assert_eq!(doc.warnings().count(), 0);

        let blocks: Vec<_> = doc.child_blocks().collect();
        let [Block::List(list)] = blocks.as_slice() else {
            panic!("expected a list, got {blocks:?}");
        };
        assert_eq!(list.child_blocks().count(), 2);

        let verse = list.child_blocks().next().unwrap();
        let verse = verse.child_blocks().nth(1).unwrap();
        assert_eq!(verse.span().data(), "[verse]\nx\ny");
    }

    #[test]
    fn directly_below_text_indented_stops_at_sibling() {
        // Unlike indented content attached by a continuation, this is not read
        // as one literal run.
        assert_eq!(
            list_items("* a\n[source]\n  x\n* b"),
            vec![
                vec![p("a"), styled(SimpleBlockStyle::Source, "  x")],
                vec![p("b")],
            ]
        );
    }

    #[test]
    fn directly_below_text_keeps_deeper_marker() {
        assert_eq!(
            list_items("* a\n[source]\nx\n** b\n* c"),
            vec![
                vec![p("a"), styled(SimpleBlockStyle::Source, "x\n** b")],
                vec![p("c")],
            ]
        );
    }
}

mod section_title_below_comment_line {
    //! A comment line in or above a paragraph does not let a later line that
    //! looks like a section title end the paragraph, but a title directly below
    //! the comment line still starts a section
    //! (asciidoc-rs/asciidoc-parser#1829).

    use crate::{blocks::IsBlock, tests::prelude::*, warnings::WarningKind};

    /// The context of each top-level block of `source`.
    fn contexts(source: &str) -> Vec<String> {
        Parser::default()
            .parse(source)
            .child_blocks()
            .map(|block| block.resolved_context().to_string())
            .collect()
    }

    #[test]
    fn title_below_text_is_text() {
        for marker in ["=", "==", "===", "#", "##"] {
            for (above, expected) in [
                ("// c\nsecond", "second"),
                ("second\n// c", "second"),
                ("second\n// c\nmore", "second\nmore"),
            ] {
                let source = format!("first\n\n{above}\n{marker} Not a title\nlast");

                assert_eq!(
                    rendered_paragraphs(&Parser::default().parse(&source)),
                    ["first", &format!("{expected}\n{marker} Not a title\nlast")],
                    "{source:?}"
                );
                assert_eq!(contexts(&source), ["paragraph", "paragraph"], "{source:?}");
            }
        }
    }

    #[test]
    fn title_directly_below_comment_starts_a_section() {
        for title in ["= T", "# T", "== T", "## T"] {
            assert_eq!(
                contexts(&format!("first\n\n// c\n// d\n{title}\n\nlast")),
                ["paragraph", "section"],
                "{title:?}"
            );
        }
    }

    #[test]
    fn level_0_title_below_comment_applies_attribute_entry() {
        let doc = Parser::default()
            .parse("first\n\n// c\n= Level Zero\n:hardbreaks-option:\n\nred,\nblue.");

        assert_eq!(rendered_paragraphs(&doc), ["first", "red,<br>\nblue."]);

        let warnings: Vec<_> = doc.warnings().map(|warning| &warning.kind).collect();
        assert_eq!(warnings, [&WarningKind::Level0SectionHeadingNotSupported]);
    }
}
