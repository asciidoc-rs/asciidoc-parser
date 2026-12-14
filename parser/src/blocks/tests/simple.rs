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
    assert_eq!(mi.item.rendered_html_content(), Some("abc"));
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
        mi.item.rendered_html_content(),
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
            source: Span {
                data: "notice,",
                line: 1,
                col: 3,
                offset: 2,
            },
            warning: WarningType::InvalidBlockAnchorName,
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
        mi.item.rendered_html_content(),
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
            source: Span {
                data: "1bad",
                line: 1,
                col: 3,
                offset: 2,
            },
            warning: WarningType::InvalidBlockAnchorName,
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
        mi.item.rendered_html_content(),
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
            source: Span {
                data: "",
                line: 1,
                col: 3,
                offset: 2,
            },
            warning: WarningType::EmptyBlockAnchorName,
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
        mi.item.rendered_html_content(),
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
        inner.next().unwrap().rendered_html_content(),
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
            source: Span {
                data: "3 blind mice",
                line: 1,
                col: 3,
                offset: 2,
            },
            warning: WarningType::InvalidBlockAnchorName,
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
        mi.item.rendered_html_content(),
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
                    data: "This paragraph gets a lot of attention.",
                    line: 2,
                    col: 1,
                    offset: 10,
                },
                rendered: "This paragraph gets a lot of attention.",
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
            attrlist: Some(Attrlist {
                attributes: &[ElementAttribute {
                    name: None,
                    shorthand_items: &["[notice",],
                    value: "[notice"
                },],
                anchor: None,
                source: Span {
                    data: "[notice",
                    line: 1,
                    col: 2,
                    offset: 1,
                },
            },),
        })
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "[[notice]\nThis paragraph gets a lot of attention.",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(mi.item.content_model(), ContentModel::Simple);
    assert_eq!(
        mi.item.rendered_html_content(),
        Some("This paragraph gets a lot of attention.")
    );
    assert_eq!(mi.item.raw_context().deref(), "paragraph");
    assert_eq!(mi.item.resolved_context().deref(), "paragraph");
    assert_eq!(mi.item.declared_style().unwrap(), "[notice");
    assert_eq!(mi.item.child_blocks().next(), None);

    assert!(mi.item.id().is_none());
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
                name: None,
                shorthand_items: &["[notice"],
                value: "[notice"
            },],
            anchor: None,
            source: Span {
                data: "[notice",
                line: 1,
                col: 2,
                offset: 1,
            },
        },
    );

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

// The following tests exercise the `is_section_header` function
// (called from `parse_lines`) via full parse trees. A comment line
// (`// ...`) sets `skipped_comment_line = true`, and the next
// non-empty line is checked by `is_section_header`. If it looks
// like a section header, the paragraph terminates before that line.

#[test]
fn comment_then_asciidoc_level_2_header_terminates_paragraph() {
    // Exercises `is_section_header` for `=== ` (3 equals).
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
                    data: "paragraph\n// comment",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "paragraph",
            },
            source: Span {
                data: "paragraph\n// comment",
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
            data: "=== Section\n\ncontent",
            line: 3,
            col: 1,
            offset: 21,
        }
    );
}

#[test]
fn comment_then_markdown_level_1_header_terminates_paragraph() {
    // Exercises `is_section_header` for `## ` (2 hashes).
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
                    data: "paragraph\n// comment",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "paragraph",
            },
            source: Span {
                data: "paragraph\n// comment",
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
            data: "## Section\n\ncontent",
            line: 3,
            col: 1,
            offset: 21,
        }
    );
}

#[test]
fn comment_then_markdown_level_2_header_terminates_paragraph() {
    // Exercises `is_section_header` for `### ` (3 hashes).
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
                    data: "paragraph\n// comment",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                rendered: "paragraph",
            },
            source: Span {
                data: "paragraph\n// comment",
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
            data: "### Section\n\ncontent",
            line: 3,
            col: 1,
            offset: 21,
        }
    );
}

#[test]
fn comment_then_equals_without_space_does_not_terminate_paragraph() {
    // Exercises the `false` return from `is_section_header` when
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
    // Exercises the `false` return from `is_section_header` when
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

        // The comment is retained as its own (empty) paragraph block.
        assert_eq!(blocks[0].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[0].span().data(), "// note");

        // The `[,ruby]` metadata attaches to the following listing rather than
        // being consumed as paragraph text.
        assert_eq!(blocks[1].raw_context().as_ref(), "listing");
        assert_eq!(
            blocks[1]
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

        assert_eq!(blocks[0].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[0].span().data(), "// note");

        // The `[stem]` style attaches to the following delimited block.
        assert_eq!(blocks[1].declared_style(), Some("stem"));
        assert_eq!(doc.warnings().count(), 0);
    }

    #[test]
    fn anchor_and_attrlist_both_attach() {
        // Both the anchor directly under the comment and the attribute list
        // after it attach to the listing.
        let doc = Parser::default().parse("= T\n\n// note\n[[an]]\n[,ruby]\n----\nputs 1\n----\n");
        let blocks = top_blocks(&doc);

        assert_eq!(blocks[0].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[0].span().data(), "// note");

        assert_eq!(blocks[1].raw_context().as_ref(), "listing");
        assert_eq!(blocks[1].id(), Some("an"));
        assert_eq!(
            blocks[1]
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

        assert_eq!(blocks[0].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[0].span().data(), "// note");

        assert_eq!(blocks[1].raw_context().as_ref(), "listing");
        assert_eq!(blocks[1].title(), Some("Title"));
    }

    #[test]
    fn title_before_paragraph() {
        // The title also attaches when the decorated block is itself a
        // paragraph.
        let doc = Parser::default().parse("= T\n\nfirst\n\n// note\n.Title\ntext\n");
        let blocks = top_blocks(&doc);

        // blocks[0] is `first`; blocks[1] is the retained comment.
        assert_eq!(blocks[2].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[2].title(), Some("Title"));
        assert_eq!(blocks[2].rendered_html_content(), Some("text"));
    }

    #[test]
    fn bracketed_line_after_comment_is_a_block_boundary() {
        // A bracketed line that is not valid block metadata (a leading space is
        // rejected by attribute-line parsing) is still treated as a block
        // boundary, exactly as it is when it directly follows ordinary
        // paragraph text. The comment is retained as its own block and the
        // bracketed line renders as its own paragraph — the same rendered
        // output the pre-existing merged form produced, just as a distinct
        // block.
        let doc = Parser::default().parse("= T\n\nfirst\n\n// note\n[ foo]\n");
        let blocks = top_blocks(&doc);

        assert_eq!(blocks[1].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[1].span().data(), "// note");

        assert_eq!(blocks[2].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[2].rendered_html_content(), Some("[ foo]"));
    }

    #[test]
    fn bare_table_delimiter_after_comment() {
        // A comment directly above a bare table delimiter opens the table
        // rather than swallowing the whole table as paragraph text.
        let doc = Parser::default().parse("= T\n\n// note\n|===\n|a |b\n|===\n");
        let blocks = top_blocks(&doc);

        assert_eq!(blocks[0].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[0].span().data(), "// note");

        assert_eq!(blocks[1].raw_context().as_ref(), "table");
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
        assert_eq!(blocks[0].rendered_html_content(), Some("Hello world"));
    }
}

/// A line comment (`//`) sitting directly above a block of any kind must not
/// draw that block's first line into a paragraph (#1422).
mod comment_directly_above_block {
    use crate::{blocks::SimpleBlockStyle, tests::prelude::*};

    /// Describes each block as its context plus its rendered content, if any,
    /// with nested blocks in parentheses. A block with no content is a retained
    /// comment.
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
                } else if let Some(content) = block.rendered_html_content()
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
                &format!("paragraph:Text comment {expected}"),
            );
        }
    }

    #[test]
    fn after_several_comment_lines() {
        check(
            "Text\n\n// one\n// two\n* a",
            "paragraph:Text comment list(list_item(paragraph:a))",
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
        // style.
        check("[normal]\n// comment\nNOTE: a", "paragraph:NOTE: a");
        check(
            "[example]\n// comment\n* a",
            "comment list(list_item(paragraph:a))",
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
            ("* d", "paragraph() list(list_item(paragraph(d)))"),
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
