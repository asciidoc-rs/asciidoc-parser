mod parse {
    use crate::{blocks::ContentModel, tests::prelude::*};

    #[test]
    fn err_invalid_delimiter() {
        let mut parser = Parser::default();

        assert!(
            crate::blocks::Block::parse(crate::Span::default(), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );

        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("..."), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "...",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    rendered: "&#8230;&#8203;",
                },
                source: Span {
                    data: "...",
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

        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("++++x"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "++++x",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    rendered: "x",
                },
                source: Span {
                    data: "++++x",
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

        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("____x"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "____x",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    rendered: "____x",
                },
                source: Span {
                    data: "____x",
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

        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("====x"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "====x",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    rendered: "====x",
                },
                source: Span {
                    data: "====x",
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
    }

    #[test]
    fn err_unterminated() {
        let mut parser = Parser::default();
        let maw =
            crate::blocks::Block::parse(crate::Span::new("....\nblah blah blah"), &mut parser);

        let mi = maw.item.unwrap().clone();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "blah blah blah",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "blah blah blah",
                },
                content_model: ContentModel::Verbatim,
                context: "literal",
                source: Span {
                    data: "....\nblah blah blah",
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
                substitution_group: SubstitutionGroup::Verbatim,
            },)
        );

        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: "....",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                kind: WarningType::UnterminatedDelimitedBlock,
            }]
        );
    }
}

mod comment {
    use crate::{
        blocks::{ContentModel, IsBlock},
        tests::prelude::*,
    };

    #[test]
    fn empty() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("////\n////"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "",
                },
                content_model: ContentModel::Raw,
                context: "comment",
                source: Span {
                    data: "////\n////",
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
                substitution_group: SubstitutionGroup::None,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Raw);
        assert_eq!(mi.item.rendered_html_content(), Some(""));
        assert_eq!(mi.item.raw_context().as_ref(), "comment");
        assert_eq!(mi.item.resolved_context().as_ref(), "comment");
        assert!(mi.item.declared_style().is_none());
        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::None);
    }

    #[test]
    fn title() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new(".comment\n////\nline1  \nline2\n////"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 3,
                        col: 1,
                        offset: 14,
                    },
                    rendered: "line1  \nline2",
                },
                content_model: ContentModel::Raw,
                context: "comment",
                source: Span {
                    data: ".comment\n////\nline1  \nline2\n////",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: Some(Span {
                    data: "comment",
                    line: 1,
                    col: 2,
                    offset: 1,
                },),
                title: Some("comment"),
                caption: None,
                number: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
                substitution_group: SubstitutionGroup::None,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Raw);
        assert_eq!(mi.item.rendered_html_content(), Some("line1  \nline2"));
        assert_eq!(mi.item.raw_context().as_ref(), "comment");
        assert_eq!(mi.item.resolved_context().as_ref(), "comment");
        assert!(mi.item.declared_style().is_none());
        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::None);

        assert_eq!(
            mi.item.title_source().unwrap(),
            Span {
                data: "comment",
                line: 1,
                col: 2,
                offset: 1,
            }
        );

        assert_eq!(mi.item.title_source().unwrap().data(), "comment");
        assert_eq!(mi.item.title().unwrap(), "comment");

        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
    }

    #[test]
    fn multiple_lines() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("////\nline1  \nline2\n////"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \nline2",
                },
                content_model: ContentModel::Raw,
                context: "comment",
                source: Span {
                    data: "////\nline1  \nline2\n////",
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
                substitution_group: SubstitutionGroup::None,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Raw);
        assert_eq!(mi.item.rendered_html_content(), Some("line1  \nline2"));
        assert_eq!(mi.item.raw_context().as_ref(), "comment");
        assert_eq!(mi.item.resolved_context().as_ref(), "comment");
        assert!(mi.item.declared_style().is_none());
        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::None);
    }

    #[test]
    fn ignores_delimiter_prefix() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("////\nline1  \n/////\nline2\n////"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \n/////\nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \n/////\nline2",
                },
                content_model: ContentModel::Raw,
                context: "comment",
                source: Span {
                    data: "////\nline1  \n/////\nline2\n////",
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
                substitution_group: SubstitutionGroup::None,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Raw);
        assert_eq!(
            mi.item.rendered_html_content(),
            Some("line1  \n/////\nline2")
        );
        assert_eq!(mi.item.raw_context().as_ref(), "comment");
        assert_eq!(mi.item.resolved_context().as_ref(), "comment");
        assert!(mi.item.declared_style().is_none());
        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::None);
    }
}

mod listing {
    use crate::{
        blocks::{ContentModel, IsBlock},
        tests::prelude::*,
    };

    #[test]
    fn empty() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("----\n----"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "",
                },
                content_model: ContentModel::Verbatim,
                context: "listing",
                source: Span {
                    data: "----\n----",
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
                substitution_group: SubstitutionGroup::Verbatim,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(mi.item.rendered_html_content(), Some(""));
        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
        assert!(mi.item.declared_style().is_none());
        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);
    }

    #[test]
    fn multiple_lines() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("----\nline1  \nline2\n----"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \nline2",
                },
                content_model: ContentModel::Verbatim,
                context: "listing",
                source: Span {
                    data: "----\nline1  \nline2\n----",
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
                substitution_group: SubstitutionGroup::Verbatim,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(mi.item.rendered_html_content(), Some("line1  \nline2"));
        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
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
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);

        assert_eq!(
            mi.item.span(),
            Span {
                data: "----\nline1  \nline2\n----",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }

    #[test]
    fn title() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new(".listing title\n----\nline1  \nline2\n----"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 3,
                        col: 1,
                        offset: 20,
                    },
                    rendered: "line1  \nline2",
                },
                content_model: ContentModel::Verbatim,
                context: "listing",
                source: Span {
                    data: ".listing title\n----\nline1  \nline2\n----",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: Some(Span {
                    data: "listing title",
                    line: 1,
                    col: 2,
                    offset: 1,
                },),
                title: Some("listing title"),
                caption: None,
                number: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
                substitution_group: SubstitutionGroup::Verbatim,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(mi.item.rendered_html_content(), Some("line1  \nline2"));
        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
        assert!(mi.item.declared_style().is_none());
        assert_eq!(mi.item.child_blocks().next(), None);
        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);

        assert_eq!(
            mi.item.title_source().unwrap(),
            Span {
                data: "listing title",
                line: 1,
                col: 2,
                offset: 1,
            }
        );

        assert_eq!(mi.item.title_source().unwrap().data(), "listing title");
        assert_eq!(mi.item.title().unwrap(), "listing title");

        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: ".listing title\n----\nline1  \nline2\n----",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }

    #[test]
    fn ignores_delimiter_prefix() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("----\nline1  \n----/\nline2\n----"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \n----/\nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \n----/\nline2",
                },
                content_model: ContentModel::Verbatim,
                context: "listing",
                source: Span {
                    data: "----\nline1  \n----/\nline2\n----",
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
                substitution_group: SubstitutionGroup::Verbatim,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(
            mi.item.rendered_html_content(),
            Some("line1  \n----/\nline2")
        );
        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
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
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);

        assert_eq!(
            mi.item.span(),
            Span {
                data: "----\nline1  \n----/\nline2\n----",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }
}

mod fenced {
    use crate::{
        blocks::{ContentModel, IsBlock},
        tests::prelude::*,
    };

    #[test]
    fn empty() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("```\n```"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "",
                        line: 2,
                        col: 1,
                        offset: 4,
                    },
                    rendered: "",
                },
                content_model: ContentModel::Verbatim,
                context: "listing",
                source: Span {
                    data: "```\n```",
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
                // A fenced code block is always a source block (as in
                // Asciidoctor), so a `source` style is synthesized for it,
                // anchored to the end of the opening fence.
                attrlist: Some(Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        value: "source",
                        shorthand_items: &["source"],
                    }],
                    anchor: None,
                    source: Span {
                        data: "",
                        line: 1,
                        col: 4,
                        offset: 3,
                    },
                },),
                substitution_group: SubstitutionGroup::Verbatim,
            })
        );

        // A fenced code block resolves to the same context and content model as
        // a `----` listing block.
        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(mi.item.rendered_html_content(), Some(""));
        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
        assert_eq!(mi.item.declared_style(), Some("source"));
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);
    }

    #[test]
    fn multiple_lines() {
        let mut parser = Parser::default();

        let mi =
            crate::blocks::Block::parse(crate::Span::new("```\nline1  \nline2\n```"), &mut parser)
                .unwrap_if_no_warnings()
                .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 2,
                        col: 1,
                        offset: 4,
                    },
                    rendered: "line1  \nline2",
                },
                content_model: ContentModel::Verbatim,
                context: "listing",
                source: Span {
                    data: "```\nline1  \nline2\n```",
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
                // A fenced code block is always a source block (as in
                // Asciidoctor), so a `source` style is synthesized for it,
                // anchored to the end of the opening fence.
                attrlist: Some(Attrlist {
                    attributes: &[ElementAttribute {
                        name: None,
                        value: "source",
                        shorthand_items: &["source"],
                    }],
                    anchor: None,
                    source: Span {
                        data: "",
                        line: 1,
                        col: 4,
                        offset: 3,
                    },
                },),
                substitution_group: SubstitutionGroup::Verbatim,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(mi.item.rendered_html_content(), Some("line1  \nline2"));
        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Verbatim);

        assert_eq!(
            mi.item.span(),
            Span {
                data: "```\nline1  \nline2\n```",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }

    #[test]
    fn source_style_sets_language() {
        // A `[source,ruby]` attrlist above the opening fence specializes the
        // listing block with the `source` style (the mechanism by which a
        // language is set for syntax highlighting).
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("[source,ruby]\n```\nputs 'hi'\n```"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
        assert_eq!(mi.item.declared_style(), Some("source"));
        assert_eq!(mi.item.rendered_html_content(), Some("puts 'hi'"));
    }

    #[test]
    fn language_on_fence_sets_source_style() {
        // A language on the opening fence (```ruby) is shorthand for a source
        // block: the block resolves like `[source,ruby]` over a listing block.
        // The synthesized attribute list carries the `source` block style in
        // the first position and the language in the second, and records the
        // language as the named `language` attribute, so a downstream
        // renderer can read the source language without this parser
        // highlighting it.
        let mut parser = Parser::default();

        let mi =
            crate::blocks::Block::parse(crate::Span::new("```ruby\nputs 'hi'\n```"), &mut parser)
                .unwrap_if_no_warnings()
                .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "puts 'hi'",
                        line: 2,
                        col: 1,
                        offset: 8,
                    },
                    rendered: "puts 'hi'",
                },
                content_model: ContentModel::Verbatim,
                context: "listing",
                source: Span {
                    data: "```ruby\nputs 'hi'\n```",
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
                attrlist: Some(Attrlist {
                    attributes: &[
                        ElementAttribute {
                            name: None,
                            value: "source",
                            shorthand_items: &["source"],
                        },
                        ElementAttribute {
                            name: None,
                            value: "ruby",
                            shorthand_items: &[],
                        },
                        ElementAttribute {
                            name: Some("language"),
                            value: "ruby",
                            shorthand_items: &[],
                        },
                    ],
                    anchor: None,
                    source: Span {
                        data: "ruby",
                        line: 1,
                        col: 4,
                        offset: 3,
                    },
                }),
                substitution_group: SubstitutionGroup::Verbatim,
            })
        );

        // The block resolves to a source (highlighted listing) block, and the
        // language is exposed as the second positional attribute.
        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
        assert_eq!(mi.item.declared_style(), Some("source"));
        assert_eq!(mi.item.rendered_html_content(), Some("puts 'hi'"));

        assert_eq!(
            mi.item
                .attrlist()
                .and_then(|a| a.nth_attribute(2))
                .map(|a| a.value()),
            Some("ruby")
        );
    }

    #[test]
    fn language_on_fence_closes_on_bare_fence() {
        // The closing fence of a language-aware fenced block is a bare ``` —
        // the language appears only on the opening fence, so the
        // closing fence never repeats it.
        let mut parser = Parser::default();

        let mi =
            crate::blocks::Block::parse(crate::Span::new("```rust\nlet x = 1;\n```"), &mut parser)
                .unwrap_if_no_warnings()
                .unwrap();

        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
        assert_eq!(mi.item.declared_style(), Some("source"));
        assert_eq!(mi.item.rendered_html_content(), Some("let x = 1;"));

        assert_eq!(
            mi.item
                .attrlist()
                .and_then(|a| a.nth_attribute(2))
                .map(|a| a.value()),
            Some("rust")
        );
    }

    #[test]
    fn explicit_attrlist_takes_precedence_over_fence_language() {
        // When the author supplies their own attribute list above the fence, it
        // wins over the language shorthand on the fence line: the explicit
        // `[source,python]` style is used and the fence's `ruby` is ignored.
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("[source,python]\n```ruby\nprint('hi')\n```"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(mi.item.resolved_context().as_ref(), "listing");
        assert_eq!(mi.item.declared_style(), Some("source"));
        assert_eq!(mi.item.rendered_html_content(), Some("print('hi')"));

        assert_eq!(
            mi.item
                .attrlist()
                .and_then(|a| a.nth_attribute(2))
                .map(|a| a.value()),
            Some("python")
        );
    }

    #[test]
    fn language_on_fence_unterminated() {
        // An unterminated language-aware fence still opens a listing block; the
        // warning points at the full opening fence line.
        let mut parser = Parser::default();

        let maw = crate::blocks::Block::parse(crate::Span::new("```ruby\nputs 'hi'"), &mut parser);

        let mi = maw.item.unwrap().clone();

        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.declared_style(), Some("source"));
        assert_eq!(mi.item.rendered_html_content(), Some("puts 'hi'"));

        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: "```ruby",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                kind: WarningType::UnterminatedDelimitedBlock,
            }]
        );
    }

    #[test]
    fn four_backticks_with_language_is_not_a_fence() {
        // A run of four (or more) backticks is not a fence, even when followed
        // by a language token; it is ordinary paragraph text.
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("````ruby\nnot a fence\n````"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(mi.item.resolved_context().as_ref(), "paragraph");
        assert_eq!(mi.item.content_model(), ContentModel::Simple);
    }

    #[test]
    fn unterminated() {
        let mut parser = Parser::default();

        let maw = crate::blocks::Block::parse(crate::Span::new("```\nsource code"), &mut parser);

        let mi = maw.item.unwrap().clone();

        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.content_model(), ContentModel::Verbatim);
        assert_eq!(mi.item.rendered_html_content(), Some("source code"));

        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: "```",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                kind: WarningType::UnterminatedDelimitedBlock,
            }]
        );
    }

    #[test]
    fn four_backticks_is_not_a_fence() {
        // A run of four (or more) backticks is not a fenced code block; it is
        // ordinary paragraph text.
        let mut parser = Parser::default();

        let mi =
            crate::blocks::Block::parse(crate::Span::new("````\nnot a fence\n````"), &mut parser)
                .unwrap_if_no_warnings()
                .unwrap();

        // A paragraph (simple) block, not a raw delimited block.
        assert_eq!(mi.item.resolved_context().as_ref(), "paragraph");
        assert_eq!(mi.item.content_model(), ContentModel::Simple);
    }

    #[test]
    fn closing_fence_must_match_exactly() {
        // A line of four backticks does not close a three-backtick fence, so
        // the block runs to the end of the input and is reported as
        // unterminated.
        let mut parser = Parser::default();

        let maw =
            crate::blocks::Block::parse(crate::Span::new("```\nsource code\n````"), &mut parser);

        let mi = maw.item.unwrap().clone();

        assert_eq!(mi.item.raw_context().as_ref(), "listing");
        assert_eq!(mi.item.rendered_html_content(), Some("source code\n````"));
        assert_eq!(
            maw.warnings,
            vec![Warning {
                location: Span {
                    data: "```",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                kind: WarningType::UnterminatedDelimitedBlock,
            }]
        );
    }
}

mod pass {
    use crate::{blocks::ContentModel, tests::prelude::*};

    #[test]
    fn empty() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("++++\n++++"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "",
                },
                content_model: ContentModel::Raw,
                context: "pass",
                source: Span {
                    data: "++++\n++++",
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
                substitution_group: SubstitutionGroup::Pass,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Raw);
        assert_eq!(mi.item.rendered_html_content(), Some(""));
        assert_eq!(mi.item.raw_context().as_ref(), "pass");
        assert_eq!(mi.item.resolved_context().as_ref(), "pass");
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
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Pass);

        assert_eq!(
            mi.item.span(),
            Span {
                data: "++++\n++++",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }

    #[test]
    fn multiple_lines() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("++++\nline1  \nline2\n++++"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \nline2",
                },
                content_model: ContentModel::Raw,
                context: "pass",
                source: Span {
                    data: "++++\nline1  \nline2\n++++",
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
                substitution_group: SubstitutionGroup::Pass,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Raw);
        assert_eq!(mi.item.rendered_html_content(), Some("line1  \nline2"));
        assert_eq!(mi.item.raw_context().as_ref(), "pass");
        assert_eq!(mi.item.resolved_context().as_ref(), "pass");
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
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Pass);

        assert_eq!(
            mi.item.span(),
            Span {
                data: "++++\nline1  \nline2\n++++",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }

    #[test]
    fn title() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new(".pass title\n++++\nline1  \nline2\n++++"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \nline2",
                        line: 3,
                        col: 1,
                        offset: 17,
                    },
                    rendered: "line1  \nline2",
                },
                content_model: ContentModel::Raw,
                context: "pass",
                source: Span {
                    data: ".pass title\n++++\nline1  \nline2\n++++",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: Some(Span {
                    data: "pass title",
                    line: 1,
                    col: 2,
                    offset: 1,
                },),
                title: Some("pass title"),
                caption: None,
                number: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
                substitution_group: SubstitutionGroup::Pass,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Raw);
        assert_eq!(mi.item.rendered_html_content(), Some("line1  \nline2"));
        assert_eq!(mi.item.raw_context().as_ref(), "pass");
        assert_eq!(mi.item.resolved_context().as_ref(), "pass");
        assert!(mi.item.declared_style().is_none());
        assert_eq!(mi.item.child_blocks().next(), None);
        assert!(mi.item.id().is_none());
        assert!(mi.item.roles().is_empty());
        assert!(mi.item.options().is_empty());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Pass);

        assert_eq!(
            mi.item.title_source().unwrap(),
            Span {
                data: "pass title",
                line: 1,
                col: 2,
                offset: 1,
            }
        );

        assert_eq!(mi.item.title_source().unwrap().data(), "pass title");
        assert_eq!(mi.item.title().unwrap(), "pass title");

        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());

        assert_eq!(
            mi.item.span(),
            Span {
                data: ".pass title\n++++\nline1  \nline2\n++++",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }

    #[test]
    fn ignores_delimiter_prefix() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Block::parse(
            crate::Span::new("++++\nline1  \n++++/\nline2\n++++"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        assert_eq!(
            mi.item,
            Block::RawDelimited(RawDelimitedBlock {
                content: Content {
                    original: Span {
                        data: "line1  \n++++/\nline2",
                        line: 2,
                        col: 1,
                        offset: 5,
                    },
                    rendered: "line1  \n++++/\nline2",
                },
                content_model: ContentModel::Raw,
                context: "pass",
                source: Span {
                    data: "++++\nline1  \n++++/\nline2\n++++",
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
                substitution_group: SubstitutionGroup::Pass,
            })
        );

        assert_eq!(mi.item.content_model(), ContentModel::Raw);
        assert_eq!(
            mi.item.rendered_html_content(),
            Some("line1  \n++++/\nline2")
        );
        assert_eq!(mi.item.raw_context().as_ref(), "pass");
        assert_eq!(mi.item.resolved_context().as_ref(), "pass");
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
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Pass);

        assert_eq!(
            mi.item.span(),
            Span {
                data: "++++\nline1  \n++++/\nline2\n++++",
                line: 1,
                col: 1,
                offset: 0,
            }
        );
    }
}

mod verbatim_indent {
    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        blocks::{FindBlocks, IsBlock},
        warnings::{Warning, WarningType},
    };

    /// The rendered content of the document's only block, plus the kinds of
    /// every warning the parse recorded.
    fn parse(source: &str) -> (String, Vec<WarningType>) {
        let doc = Parser::default().parse(source);
        let block = doc.child_blocks().next().unwrap();
        let content = block.rendered_html_content().unwrap().to_string();
        let warnings = doc
            .warnings()
            .map(|w: &Warning<'_>| w.kind.clone())
            .collect();
        (content, warnings)
    }

    #[test]
    fn literal_block_honors_indent() {
        let (content, warnings) = parse("[indent=2]\n....\n    a\n      b\n....\n");
        assert_eq!(content, "  a\n    b");
        assert!(warnings.is_empty());
    }

    #[test]
    fn open_block_listing_masquerade_honors_indent() {
        let (content, _) = parse("[listing,indent=0]\n--\n  a\n    b\n--\n");
        assert_eq!(content, "a\n  b");
    }

    #[test]
    fn fenced_code_block_honors_source_indent() {
        let (content, _) = parse(":source-indent: 0\n\n```\n  a\n    b\n```\n");
        assert_eq!(content, "a\n  b");

        let (content, _) = parse(":source-indent: 0\n\n```ruby\n  a\n    b\n```\n");
        assert_eq!(content, "a\n  b");
    }

    #[test]
    fn plain_listing_block_ignores_source_indent() {
        let (content, _) = parse(":source-indent: 0\n\n----\n  a\n    b\n----\n");
        assert_eq!(content, "  a\n    b");
    }

    #[test]
    fn literal_block_with_source_style_honors_source_indent() {
        // `[source]` makes a source block of a literal block too (it resolves
        // to the `listing` context), so `source-indent` applies, as in
        // Asciidoctor.
        let (content, _) = parse(":source-indent: 0\n\n[source]\n....\n  a\n....\n");
        assert_eq!(content, "a");
    }

    #[test]
    fn literal_block_ignores_source_indent() {
        let (content, _) = parse(":source-indent: 0\n\n....\n  a\n....\n");
        assert_eq!(content, "  a");
        let (content, _) = parse(":source-indent: 0\n\n[literal]\n....\n  a\n....\n");
        assert_eq!(content, "  a");
    }

    #[test]
    fn block_tabsize_expands_tabs() {
        let (content, _) = parse("[tabsize=2]\n----\n\ta\n----\n");
        assert_eq!(content, "  a");
    }

    #[test]
    fn passthroughs_survive_reindenting() {
        // Re-indented content no longer matches its source span, so its
        // passthroughs are recognized from the adjusted text itself.
        let (content, _) =
            parse("[indent=0,subs=+macros]\n----\n  pass:[<b>x</b>] +++<i>y</i>+++\n----\n");
        assert_eq!(content, "<b>x</b> <i>y</i>");
    }

    #[test]
    fn pass_block_ignores_indent() {
        let (content, _) = parse("[indent=0]\n++++\n  a\n++++\n");
        assert_eq!(content, "  a");
    }

    #[test]
    fn unterminated_block_honors_indent() {
        let (content, warnings) = parse("[indent=0]\n----\n  a\n    b\n");
        assert_eq!(content, "a\n  b");
        assert_eq!(warnings, vec![WarningType::UnterminatedDelimitedBlock]);
    }

    #[test]
    fn huge_indent_is_clamped_with_warning() {
        let (content, warnings) = parse("[indent=4611686018427387904]\n----\n  a\n----\n");
        assert_eq!(content, format!("{}a", " ".repeat(256)));
        assert_eq!(
            warnings,
            vec![WarningType::IndentWidthClamped {
                attribute: "indent".to_string(),
                maximum: 256
            }]
        );
    }

    #[test]
    fn huge_source_indent_and_tabsize_are_clamped_with_warnings() {
        let (content, warnings) = parse(
            ":source-indent: 4611686018427387904\n:tabsize: 4611686018427387904\n\n\
             [source]\n----\n\ta\n----\n",
        );
        assert_eq!(content, format!("{}a", " ".repeat(256)));
        assert_eq!(
            warnings,
            vec![
                WarningType::IndentWidthClamped {
                    attribute: "tabsize".to_string(),
                    maximum: 256
                },
                WarningType::IndentWidthClamped {
                    attribute: "indent".to_string(),
                    maximum: 256
                },
            ]
        );
    }

    #[test]
    fn unterminated_block_reports_clamp_after_unterminated() {
        let (_, warnings) = parse("[indent=4611686018427387904]\n----\n  a\n");
        assert_eq!(
            warnings,
            vec![
                WarningType::UnterminatedDelimitedBlock,
                WarningType::IndentWidthClamped {
                    attribute: "indent".to_string(),
                    maximum: 256
                },
            ]
        );
    }
}

mod source_language {
    //! The `source-language` document attribute, which promotes a listing
    //! block with no explicit style to a source block and supplies the
    //! language of a source or fenced code block that has none of its own
    //! (Asciidoctor's `Parser.next_block`, `:listing`/`:source` and
    //! `:fenced_code` arms). Expected values were checked against
    //! Asciidoctor 2.0.26.

    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        blocks::{Block, FindBlocks, IsBlock},
        tests::assert_dom::assert_css,
    };

    /// The resolved facts of the document's first listing block: its declared
    /// style, its language, and its rendered content.
    fn facts(source: &str) -> (Option<String>, Option<String>, String) {
        let doc = Parser::default().parse(source);
        let block = doc
            .descendant_blocks()
            .find(|b| b.raw_context().as_ref() == "listing")
            .unwrap();
        (
            block.declared_style().map(str::to_string),
            language(block),
            block.rendered_html_content().unwrap().to_string(),
        )
    }

    /// [`facts`] for the document's first literal block (raw context).
    fn literal_facts(source: &str) -> (Option<String>, Option<String>, String) {
        let doc = Parser::default().parse(source);
        let block = doc
            .descendant_blocks()
            .find(|b| b.raw_context().as_ref() == "literal")
            .unwrap();
        (
            block.declared_style().map(str::to_string),
            language(block),
            block.rendered_html_content().unwrap().to_string(),
        )
    }

    fn language(block: &Block<'_>) -> Option<String> {
        block
            .attrlist()
            .and_then(|a| a.named_attribute("language"))
            .map(|a| a.value().to_string())
    }

    fn some(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn promotes_unstyled_listing_block() {
        assert_eq!(
            facts(":source-language: ruby\n\n----\nx\n----\n"),
            (some("source"), some("ruby"), "x".to_string())
        );
    }

    #[test]
    fn promotes_listing_block_in_nested_context() {
        assert_eq!(
            facts(":source-language: ruby\n\n====\n----\nx\n----\n====\n"),
            (some("source"), some("ruby"), "x".to_string())
        );
    }

    #[test]
    fn no_promotion_without_source_language() {
        assert_eq!(facts("----\nx\n----\n"), (None, None, "x".to_string()));

        // Unsetting the attribute undoes it.
        assert_eq!(
            facts(":source-language: ruby\n:source-language!:\n\n----\nx\n----\n"),
            (None, None, "x".to_string())
        );
    }

    #[test]
    fn empty_source_language_still_promotes() {
        // An empty value is truthy in Ruby, so Asciidoctor promotes the block
        // with an empty language (`class="language-"`).
        assert_eq!(
            facts(":source-language:\n\n----\nx\n----\n"),
            (some("source"), some(""), "x".to_string())
        );
    }

    #[test]
    fn source_language_value_has_attribute_references_expanded() {
        assert_eq!(
            facts(":lang: go\n:source-language: {lang}\n\n----\nx\n----\n"),
            (some("source"), some("go"), "x".to_string())
        );
    }

    #[test]
    fn explicit_listing_style_is_not_promoted() {
        assert_eq!(
            facts(":source-language: ruby\n\n[listing]\n----\nx\n----\n"),
            (some("listing"), None, "x".to_string())
        );
        assert_eq!(
            facts(":source-language: ruby\n\n[listing]\n--\nx\n--\n"),
            (some("listing"), None, "x".to_string())
        );
    }

    #[test]
    fn second_positional_language_promotes_and_wins() {
        assert_eq!(
            facts("[,python]\n----\nx\n----\n"),
            (some("source"), some("python"), "x".to_string())
        );
        assert_eq!(
            facts(":source-language: ruby\n\n[,python]\n----\nx\n----\n"),
            (some("source"), some("python"), "x".to_string())
        );
    }

    #[test]
    fn promotion_replaces_named_language() {
        // Asciidoctor assigns `attributes['language']` on promotion, so the
        // document's language replaces a named `language` on the block.
        assert_eq!(
            facts(":source-language: ruby\n\n[language=python]\n----\nx\n----\n"),
            (some("source"), some("ruby"), "x".to_string())
        );
    }

    #[test]
    fn promotion_keeps_shorthand_and_named_attributes() {
        let doc = Parser::default()
            .parse(":source-language: ruby\n\n[#foo.bar%nowrap,subs=+quotes]\n----\n*x*\n----\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.declared_style(), Some("source"));
        assert_eq!(language(block), some("ruby"));
        assert_eq!(block.id(), Some("foo"));
        assert_eq!(block.roles(), vec!["bar"]);
        assert_eq!(block.options(), vec!["nowrap"]);
        assert_eq!(block.rendered_html_content(), Some("<strong>x</strong>"));
        assert_css(
            &doc,
            "#foo.listingblock.bar pre.nowrap > code.language-ruby[data-lang=\"ruby\"]",
            1,
        );
    }

    #[test]
    fn source_block_without_language_takes_source_language() {
        assert_eq!(
            facts(":source-language: ruby\n\n[source]\n----\nx\n----\n"),
            (some("source"), some("ruby"), "x".to_string())
        );
        assert_eq!(
            facts(":source-language: ruby\n\n[source]\n--\nx\n--\n"),
            (some("source"), some("ruby"), "x".to_string())
        );
        assert_eq!(
            facts("[source]\n----\nx\n----\n"),
            (some("source"), None, "x".to_string())
        );
    }

    #[test]
    fn source_styled_literal_block_takes_source_language() {
        // A `[source]` literal block is a source block (resolved context
        // `listing`), so it takes the language and `source-indent`.
        assert_eq!(
            literal_facts(
                ":source-language: ruby\n:source-indent: 1\n\n[source]\n....\n    a\n....\n"
            ),
            (some("source"), some("ruby"), " a".to_string())
        );
        assert_eq!(
            literal_facts(":source-language: ruby\n\n[source,py]\n....\nx\n....\n"),
            (some("source"), some("py"), "x".to_string())
        );

        // A plain literal block is not a source block.
        assert_eq!(
            literal_facts(":source-language: ruby\n:source-indent: 1\n\n....\n    a\n....\n"),
            (None, None, "    a".to_string())
        );
    }

    #[test]
    fn source_block_keeps_its_own_language() {
        assert_eq!(
            facts(":source-language: ruby\n\n[source,py]\n----\nx\n----\n"),
            (some("source"), some("py"), "x".to_string())
        );
        assert_eq!(
            facts(":source-language: ruby\n\n[source,language=py]\n----\nx\n----\n"),
            (some("source"), some("py"), "x".to_string())
        );
    }

    #[test]
    fn fenced_code_block_takes_source_language() {
        assert_eq!(
            facts(":source-language: ruby\n\n```\nx\n```\n"),
            (some("source"), some("ruby"), "x".to_string())
        );
        assert_eq!(
            facts(":source-language: ruby\n\n```py\nx\n```\n"),
            (some("source"), some("py"), "x".to_string())
        );
        assert_eq!(
            facts("```\nx\n```\n"),
            (some("source"), None, "x".to_string())
        );
    }

    #[test]
    fn fenced_code_block_with_attrlist_is_a_source_block() {
        let doc = Parser::default().parse(":source-language: ruby\n\n[#a]\n```\nx\n```\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.declared_style(), Some("source"));
        assert_eq!(block.id(), Some("a"));
        assert_eq!(language(block), some("ruby"));

        // The fence's own language wins over the document's.
        assert_eq!(
            facts(":source-language: ruby\n\n[#a]\n```py\nx\n```\n"),
            (some("source"), some("py"), "x".to_string())
        );
        assert_eq!(
            facts("[#a]\n```\nx\n```\n"),
            (some("source"), None, "x".to_string())
        );
    }

    #[test]
    fn renders_language_like_asciidoctor() {
        let doc = Parser::default().parse(":source-language: ruby\n\n----\nx\n----\n");
        assert_css(
            &doc,
            ".listingblock pre > code.language-ruby[data-lang=\"ruby\"]",
            1,
        );
    }

    #[test]
    fn source_indent_applies_to_promoted_listing_block() {
        assert_eq!(
            facts(":source-language: ruby\n:source-indent: 1\n\n----\n    a\n----\n").2,
            " a"
        );
        assert_eq!(
            facts(":source-indent: 1\n\n[,py]\n----\n    a\n----\n").2,
            " a"
        );
    }

    #[test]
    fn source_indent_yields_to_block_indent() {
        assert_eq!(
            facts(":source-language: ruby\n:source-indent: 1\n\n[indent=0]\n----\n    a\n----\n").2,
            "a"
        );
    }

    #[test]
    fn source_indent_does_not_apply_to_unpromoted_listing_block() {
        assert_eq!(facts(":source-indent: 1\n\n----\n    a\n----\n").2, "    a");
        assert_eq!(
            facts(":source-language: ruby\n:source-indent: 1\n\n[listing]\n----\n    a\n----\n").2,
            "    a"
        );
    }

    #[test]
    fn source_indent_applies_to_fenced_code_block_under_source_language() {
        assert_eq!(
            facts(":source-language: ruby\n:source-indent: 1\n\n```\n    a\n```\n").2,
            " a"
        );
    }
}

mod fenced_code_info_string {
    //! The info string on a fenced code block's opening fence (the text after
    //! `` ``` ``), split into a language and a `linenums` request as
    //! Asciidoctor's `Parser.next_block` (`:fenced_code` arm) splits it.
    //! Expected values were checked against Asciidoctor 2.0.26.

    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        blocks::{FindBlocks, IsBlock},
    };

    /// The document's first listing block's declared style, its language, and
    /// the value of its named `linenums` attribute (`None` when unset).
    fn facts(source: &str) -> (Option<String>, Option<String>, Option<String>) {
        let doc = Parser::default().parse(source);
        let block = doc
            .descendant_blocks()
            .find(|b| b.raw_context().as_ref() == "listing")
            .unwrap();
        let attrlist = block.attrlist();
        (
            block.declared_style().map(str::to_string),
            attrlist
                .and_then(|a| a.named_attribute("language"))
                .map(|a| a.value().to_string()),
            attrlist
                .and_then(|a| a.named_attribute("linenums"))
                .map(|a| a.value().to_string()),
        )
    }

    fn some(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn comma_then_text_sets_linenums() {
        assert_eq!(
            facts("```ruby,numbered\nputs 1\n```\n"),
            (some("source"), some("ruby"), some(""))
        );
    }

    #[test]
    fn language_before_comma_is_stripped() {
        assert_eq!(
            facts("``` javascript, numbered\nalert(1)\n```\n"),
            (some("source"), some("javascript"), some(""))
        );
    }

    #[test]
    fn trailing_comma_sets_no_linenums() {
        assert_eq!(
            facts("```ruby,\nputs 1\n```\n"),
            (some("source"), some("ruby"), None)
        );

        // Trailing whitespace is removed from the line first.
        assert_eq!(
            facts("```ruby,  \nputs 1\n```\n"),
            (some("source"), some("ruby"), None)
        );
    }

    #[test]
    fn interior_text_without_comma_is_kept() {
        assert_eq!(
            facts("```ruby x\nputs 1\n```\n"),
            (some("source"), some("ruby x"), None)
        );
    }

    #[test]
    fn leading_comma_is_the_language() {
        assert_eq!(
            facts("```,\nputs 1\n```\n"),
            (some("source"), some(","), None)
        );

        // With more text after the leading comma, the whole info string is
        // still the language, and line numbers are requested.
        assert_eq!(
            facts("```, numbered\nputs 1\n```\n"),
            (some("source"), some(", numbered"), some(""))
        );
    }

    #[test]
    fn blank_language_before_comma_falls_back_to_source_language() {
        assert_eq!(
            facts(":source-language: ruby\n\n``` ,numbered\nputs 1\n```\n"),
            (some("source"), some("ruby"), some(""))
        );

        // With no `source-language`, the block has no language at all.
        assert_eq!(
            facts("``` ,numbered\nputs 1\n```\n"),
            (some("source"), None, some(""))
        );
    }

    #[test]
    fn linenums_with_attribute_list_above_fence() {
        assert_eq!(
            facts("[#ex]\n```ruby,numbered\nputs 1\n```\n"),
            (some("source"), some("ruby"), some(""))
        );

        // The fence's request replaces a `linenums` attribute the list has.
        assert_eq!(
            facts("[linenums=no]\n```ruby,numbered\nputs 1\n```\n"),
            (some("source"), some("ruby"), some(""))
        );

        // Without a request, the list's own `linenums` is kept.
        assert_eq!(
            facts("[linenums=no]\n```ruby\nputs 1\n```\n"),
            (some("source"), some("ruby"), some("no"))
        );
    }

    #[test]
    fn closing_fence_is_bare() {
        let doc = Parser::default().parse("```ruby,numbered\nputs 1\n```\nafter\n");
        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.rendered_html_content(), Some("puts 1"));
        assert_eq!(doc.child_blocks().count(), 2);
    }
}

mod source_linenums {
    //! A source block's resolved `linenums` attribute and the precedence of its
    //! `language`, as Asciidoctor's `Parser.next_block` records them (the
    //! `:listing`/`:source` and `:fenced_code` arms). Expected values were
    //! checked against Asciidoctor 2.0.26.

    use pretty_assertions_sorted::assert_eq;

    use crate::{
        Parser,
        blocks::{Block, FindBlocks, IsBlock},
    };

    /// The style, `language`, and `linenums` of a block.
    type Facts = (Option<String>, Option<String>, Option<String>);

    /// The [`Facts`] of the document's first raw delimited block.
    fn facts(source: &str) -> Facts {
        let doc = Parser::default().parse(source);
        let block = doc
            .descendant_blocks()
            .find(|b| matches!(b, Block::RawDelimited(_)))
            .unwrap();
        let named = |name: &str| {
            block
                .attrlist()
                .and_then(|a| a.named_attribute(name))
                .map(|a| a.value().to_string())
        };
        (
            block.declared_style().map(str::to_string),
            named("language"),
            named("linenums"),
        )
    }

    fn some(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    /// The facts of a source block with this `language` and `linenums`.
    fn source(language: Option<&str>, linenums: Option<&str>) -> Facts {
        (
            some("source"),
            language.map(str::to_string),
            linenums.map(str::to_string),
        )
    }

    #[test]
    fn no_linenums_by_default() {
        assert_eq!(
            facts("[source,ruby]\n----\nx\n----\n"),
            source(Some("ruby"), None)
        );
    }

    #[test]
    fn third_positional_attribute() {
        assert_eq!(
            facts("[source,ruby,linenums]\n----\nx\n----\n"),
            source(Some("ruby"), Some("linenums"))
        );

        // Any value in position 3 sets `linenums`, and is its value.
        assert_eq!(
            facts("[source,ruby,foo]\n----\nx\n----\n"),
            source(Some("ruby"), Some("foo"))
        );
        assert_eq!(
            facts("[source,ruby,\"a b\"]\n----\nx\n----\n"),
            source(Some("ruby"), Some("a b"))
        );

        // An empty position 3 does not.
        assert_eq!(
            facts("[source,ruby,]\n----\nx\n----\n"),
            source(Some("ruby"), None)
        );
    }

    #[test]
    fn third_positional_attribute_overwrites_named_linenums() {
        assert_eq!(
            facts("[source,ruby,foo,linenums=bar]\n----\nx\n----\n"),
            source(Some("ruby"), Some("foo"))
        );
    }

    #[test]
    fn named_linenums_is_kept() {
        assert_eq!(
            facts("[source,ruby,linenums=bar]\n----\nx\n----\n"),
            source(Some("ruby"), Some("bar"))
        );
        assert_eq!(
            facts("[source,ruby,linenums=]\n----\nx\n----\n"),
            source(Some("ruby"), Some(""))
        );
    }

    #[test]
    fn third_positional_attribute_on_other_source_blocks() {
        // A `[source]` literal block and open block are rekeyed like a
        // `[source]` listing block.
        assert_eq!(
            facts("[source,ruby,linenums]\n....\nx\n....\n"),
            source(Some("ruby"), Some("linenums"))
        );
        assert_eq!(
            facts("[source,ruby,linenums]\n--\nx\n--\n"),
            source(Some("ruby"), Some("linenums"))
        );
    }

    #[test]
    fn promoted_listing_third_positional_attribute() {
        // A listing block promoted by its second positional attribute is
        // rekeyed as `[nil, nil, 'linenums']`.
        assert_eq!(
            facts("[,ruby,linenums]\n----\nx\n----\n"),
            source(Some("ruby"), Some("linenums"))
        );
        assert_eq!(
            facts(":source-language: ruby\n\n[,,linenums]\n----\nx\n----\n"),
            source(Some("ruby"), Some("linenums"))
        );
    }

    #[test]
    fn unpromoted_listing_has_no_linenums() {
        assert_eq!(
            facts("[listing,ruby,linenums]\n----\nx\n----\n"),
            (some("listing"), None, None)
        );
        assert_eq!(facts("[%linenums]\n----\nx\n----\n"), (None, None, None));
        assert_eq!(
            facts(":source-linenums-option:\n\n----\nx\n----\n"),
            (None, None, None)
        );
    }

    #[test]
    fn linenums_option() {
        assert_eq!(
            facts("[source%linenums,ruby]\n----\nx\n----\n"),
            source(Some("ruby"), Some(""))
        );
        assert_eq!(
            facts("[source,ruby,options=linenums]\n----\nx\n----\n"),
            source(Some("ruby"), Some(""))
        );

        // `%linenums` leaves the block unstyled, so it is promoted by its
        // language (the `linenums-option` example in the AsciiDoc language
        // documentation).
        assert_eq!(
            facts("[%linenums,ruby]\n----\nx\n----\n"),
            source(Some("ruby"), Some(""))
        );
    }

    #[test]
    fn linenums_option_does_not_override_named_linenums() {
        assert_eq!(
            facts("[source%linenums,ruby,linenums=bar]\n----\nx\n----\n"),
            source(Some("ruby"), Some("bar"))
        );
        assert_eq!(
            facts("[source%linenums,ruby,foo]\n----\nx\n----\n"),
            source(Some("ruby"), Some("foo"))
        );
    }

    #[test]
    fn source_linenums_option_document_attribute() {
        assert_eq!(
            facts(":source-linenums-option:\n\n[source,ruby]\n----\nx\n----\n"),
            source(Some("ruby"), Some(""))
        );

        // Any value, even `off`, is truthy.
        assert_eq!(
            facts(":source-linenums-option: off\n\n[source]\n----\nx\n----\n"),
            source(None, Some(""))
        );

        // It also applies to a promoted listing block.
        assert_eq!(
            facts(":source-linenums-option:\n\n[,ruby]\n----\nx\n----\n"),
            source(Some("ruby"), Some(""))
        );

        // Unsetting it undoes it.
        assert_eq!(
            facts(":source-linenums-option!:\n\n[source,ruby]\n----\nx\n----\n"),
            source(Some("ruby"), None)
        );
    }

    #[test]
    fn source_linenums_option_does_not_override_block_linenums() {
        assert_eq!(
            facts(":source-linenums-option:\n\n[source,ruby,linenums=z]\n----\nx\n----\n"),
            source(Some("ruby"), Some("z"))
        );
        assert_eq!(
            facts(":source-linenums-option:\n\n[source,ruby,foo]\n----\nx\n----\n"),
            source(Some("ruby"), Some("foo"))
        );
    }

    #[test]
    fn fenced_code_block() {
        assert_eq!(facts("```ruby\nx\n```\n"), source(Some("ruby"), None));

        // The `linenums` option and the `source-linenums-option` document
        // attribute apply to a fenced code block, as does a named `linenums`.
        assert_eq!(
            facts("[%linenums]\n```ruby\nx\n```\n"),
            source(Some("ruby"), Some(""))
        );
        assert_eq!(
            facts(":source-linenums-option:\n\n```ruby\nx\n```\n"),
            source(Some("ruby"), Some(""))
        );
        assert_eq!(
            facts("[linenums=q]\n```ruby\nx\n```\n"),
            source(Some("ruby"), Some("q"))
        );

        // But a fence's attribute list is never rekeyed: its third positional
        // attribute is not `linenums`.
        assert_eq!(
            facts("[,,q]\n```ruby\nx\n```\n"),
            source(Some("ruby"), None)
        );
    }

    #[test]
    fn second_positional_overwrites_named_language() {
        assert_eq!(
            facts("[source,py,language=rb]\n----\nx\n----\n"),
            source(Some("py"), None)
        );
    }

    #[test]
    fn named_language_in_position_two_shifts_positional_to_linenums() {
        assert_eq!(
            facts("[source,language=rb,py]\n----\nx\n----\n"),
            source(Some("rb"), Some("py"))
        );
    }

    #[test]
    fn fenced_code_block_ignores_second_positional_language() {
        assert_eq!(facts("[,py]\n```\nx\n```\n"), source(None, None));
    }
}

mod blank_edge_lines {
    use crate::{
        Document, Parser,
        blocks::{Block, FindBlocks, IsBlock},
        inlines::InlineNode,
    };

    fn first_block(doc: &Document) -> &Block<'_> {
        doc.child_blocks().next().unwrap()
    }

    fn rendered(source: &str) -> String {
        let doc = Parser::default().parse(source);
        first_block(&doc)
            .rendered_html_content()
            .unwrap()
            .to_string()
    }

    #[test]
    fn literal_block_strips_leading_and_trailing_blank_lines() {
        let doc = Parser::default().parse("....\n\n\n  first line\n\nlast line\n\n\n....\n");
        let Block::RawDelimited(block) = first_block(&doc) else {
            panic!("expected a raw delimited block");
        };

        assert_eq!(block.content().rendered_html(), "  first line\n\nlast line");

        // The source span is unchanged: only the content's text is trimmed.
        assert_eq!(
            block.content().original().data(),
            "\n\n  first line\n\nlast line\n\n"
        );

        // The tree is trimmed too, and a verbatim run's location follows it.
        let [InlineNode::Text { value, location }] = block.content().inlines() else {
            panic!(
                "expected a single text node: {:?}",
                block.content().inlines()
            );
        };
        assert_eq!(value.as_str(), "  first line\n\nlast line");
        assert_eq!(location.data(), "  first line\n\nlast line");
        assert_eq!(location.line(), 4);
    }

    #[test]
    fn line_emptied_by_substitution_is_stripped() {
        assert_eq!(
            rendered(
                "[subs=\"attributes\"]\n....\n\n\n  first line\n\nlast line\n\n{empty}\n\n....\n"
            ),
            "  first line\n\nlast line"
        );

        assert_eq!(
            rendered("[subs=\"attributes\"]\n....\n{empty}\n\nfirst line\n....\n"),
            "first line"
        );
    }

    #[test]
    fn blank_line_inside_attribute_value_is_stripped() {
        // The attribute value is `foo +\n`, so the trailing blank line comes
        // from the expansion itself; the expanded text keeps its coarser
        // `{a}` location.
        let doc = Parser::default()
            .parse(":a: foo + \\\n{empty}\n\n[subs=\"attributes\"]\n....\n{a}\n....\n");
        let Block::RawDelimited(block) = first_block(&doc) else {
            panic!("expected a raw delimited block");
        };

        assert_eq!(block.content().rendered_html(), "foo +");

        let [InlineNode::Text { value, location }] = block.content().inlines() else {
            panic!(
                "expected a single text node: {:?}",
                block.content().inlines()
            );
        };
        assert_eq!(value.as_str(), "foo +");
        assert_eq!(location.data(), "{a}");
    }

    #[test]
    fn whitespace_only_lines_are_blank() {
        assert_eq!(
            rendered("[subs=\"attributes\"]\n....\n{sp}\nfoo\n{sp}{sp}\n....\n"),
            "foo"
        );
    }

    #[test]
    fn indentation_of_first_content_line_is_kept() {
        assert_eq!(
            rendered("[subs=\"attributes\"]\n....\n{sp}\n{sp}{sp}foo\n....\n"),
            "  foo"
        );
    }

    #[test]
    fn single_blank_line_is_kept() {
        // As in Asciidoctor, a single line is never trimmed.
        assert_eq!(rendered("[subs=\"attributes\"]\n....\n{sp}\n....\n"), " ");
    }

    #[test]
    fn content_of_only_blank_lines_becomes_empty() {
        let doc = Parser::default().parse("[subs=\"attributes\"]\n....\n{sp}\n\n{sp}\n....\n");
        let Block::RawDelimited(block) = first_block(&doc) else {
            panic!("expected a raw delimited block");
        };

        assert_eq!(block.content().rendered_html(), "");
        assert!(block.content().inlines().is_empty());
    }

    #[test]
    fn pass_block_strips_leading_and_trailing_blank_lines() {
        assert_eq!(rendered("++++\n\n<p>x</p>\n\n++++"), "<p>x</p>");
        assert_eq!(rendered("++++\n<p>\n\n\n++++"), "<p>");
        assert_eq!(rendered("[pass]\n--\n\n<p>x</p>\n\n--\n"), "<p>x</p>");
    }

    #[test]
    fn stem_block_strips_leading_and_trailing_blank_lines() {
        assert_eq!(rendered("[stem]\n++++\n\nx^2\n\n++++\n"), "x^2");
    }

    #[test]
    fn listing_block_keeps_callouts_at_edges() {
        assert_eq!(
            rendered("----\n\nx <1>\ny <2>\n\n----\n"),
            "x <b class=\"conum\">(1)</b>\ny <b class=\"conum\">(2)</b>"
        );
    }

    #[test]
    fn comment_block_keeps_blank_lines() {
        assert_eq!(rendered("////\n\nhidden\n\n////\n"), "\nhidden\n");
    }

    #[test]
    fn trim_survives_cross_reference_resolution() {
        let doc =
            Parser::default().parse("[subs=\"+macros\"]\n----\n\n\n<<x>>\n\n----\n\n[#x]\n== X\n");
        let Block::RawDelimited(block) = first_block(&doc) else {
            panic!("expected a raw delimited block");
        };

        assert_eq!(block.content().rendered_html(), "<a href=\"#x\">X</a>");
        assert_eq!(
            block
                .content()
                .render_with(&crate::parser::HtmlInlineRenderer::new()),
            "<a href=\"#x\">X</a>"
        );
    }
}

mod unterminated {
    //! An unterminated raw delimited block runs to the end of the document
    //! and, as in Asciidoctor, processes its content exactly as a closed
    //! block does: the `subs` override, the substitutions themselves, and the
    //! blank-edge-line trim all apply, and the only difference is the
    //! `UnterminatedDelimitedBlock` warning.

    use crate::{
        Parser,
        blocks::{Block, FindBlocks, IsBlock},
        content::SubstitutionGroup,
        inlines::InlineNode,
        warnings::WarningType,
    };

    /// Parses `source` and returns its first block's rendered content and
    /// substitution group, along with the document's warning kinds.
    fn parse(source: &str) -> (String, SubstitutionGroup, Vec<WarningType>) {
        let doc = Parser::default().parse(source);
        let Block::RawDelimited(block) = doc.child_blocks().next().unwrap() else {
            panic!("expected a raw delimited block");
        };

        (
            block.rendered_html_content().unwrap().to_string(),
            block.substitution_group(),
            doc.warnings().map(|w| w.kind.clone()).collect(),
        )
    }

    #[test]
    fn special_characters_are_escaped() {
        let doc = Parser::default().parse("....\n<a> & b\n");
        let Block::RawDelimited(block) = doc.child_blocks().next().unwrap() else {
            panic!("expected a raw delimited block");
        };

        assert_eq!(block.content().rendered_html(), "&lt;a&gt; &amp; b");

        // The content has an inline tree, as a closed block's does, with each
        // special character a character reference.
        let char_refs = block
            .content()
            .inlines()
            .iter()
            .filter(|node| matches!(node, InlineNode::CharRef { .. }))
            .count();
        assert_eq!(char_refs, 3, "{:?}", block.content().inlines());

        assert_eq!(
            doc.warnings().map(|w| w.kind.clone()).collect::<Vec<_>>(),
            vec![WarningType::UnterminatedDelimitedBlock]
        );
    }

    #[test]
    fn subs_override_expands_attributes() {
        let (rendered, group, warnings) =
            parse(":name: value\n\n[subs=\"attributes\"]\n----\n<{name}>{empty}\n");

        assert_eq!(rendered, "<value>");
        assert_eq!(
            group,
            SubstitutionGroup::Custom(vec![crate::content::SubstitutionStep::AttributeReferences])
        );
        assert_eq!(warnings, vec![WarningType::UnterminatedDelimitedBlock]);
    }

    #[test]
    fn blank_edge_lines_are_stripped() {
        let (rendered, _, warnings) = parse("....\n\n\n<a> & {empty}\n\n\n");

        assert_eq!(rendered, "&lt;a&gt; &amp; {empty}");
        assert_eq!(warnings, vec![WarningType::UnterminatedDelimitedBlock]);

        // A line that only becomes blank through substitution goes too.
        let (rendered, _, _) = parse("[subs=\"attributes\"]\n....\n{empty}\n\nx\n\n{empty}\n");
        assert_eq!(rendered, "x");
    }

    #[test]
    fn matches_terminated_block() {
        // Each unterminated block renders, and resolves its substitution
        // group, exactly as the same block with its closing delimiter does.
        for (unterminated, close) in [
            ("....\n\n<a> & {empty}\n\n", "...."),
            ("----\n\nx <1>\n\n", "----"),
            ("[subs=\"+attributes\"]\n----\n{nbsp}\n<b>\n", "----"),
            ("++++\n\n<b>{empty}</b>\n\n", "++++"),
            ("[subs=\"specialchars\"]\n++++\n<b>\n", "++++"),
            ("```ruby\n\nputs '<hi>'\n\n", "```"),
            ("[source]\n--\n\n<a>\n\n", "--"),
        ] {
            let terminated = format!("{unterminated}{close}\n");
            let (u_rendered, u_group, u_warnings) = parse(unterminated);
            let (t_rendered, t_group, t_warnings) = parse(&terminated);

            assert_eq!(u_rendered, t_rendered, "rendered: {unterminated:?}");
            assert_eq!(u_group, t_group, "substitution group: {unterminated:?}");
            assert_eq!(
                u_warnings,
                vec![WarningType::UnterminatedDelimitedBlock],
                "warnings: {unterminated:?}"
            );
            assert!(t_warnings.is_empty(), "warnings: {terminated:?}");
        }
    }

    #[test]
    fn comment_block_is_left_as_written() {
        // A comment block is never interpreted: its text keeps its special
        // characters, its unexpanded references and its blank edge lines,
        // and a `subs` attribute does not override its empty substitution
        // group.
        for source in [
            "////\n\n<a> & {empty}\n\n",
            "[subs=\"normal\"]\n////\n\n<a> & {empty}\n\n",
            "[comment]\n--\n\n<a> & {empty}\n\n",
        ] {
            let (rendered, group, warnings) = parse(source);

            assert_eq!(rendered, "\n<a> & {empty}\n", "rendered: {source:?}");
            assert_eq!(group, SubstitutionGroup::None, "group: {source:?}");
            assert_eq!(
                warnings,
                vec![WarningType::UnterminatedDelimitedBlock],
                "warnings: {source:?}"
            );
        }
    }
}
