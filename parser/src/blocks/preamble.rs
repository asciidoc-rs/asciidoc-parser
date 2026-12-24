use crate::{
    HasSpan, Span,
    attributes::Attrlist,
    blocks::{Block, ChildBlocks, ContentModel, IsBlock, IsBlockSealed, SectionType},
    internal::debug::DebugSliceReference,
    strings::CowStr,
};

/// Content between the end of the document header and the first section title
/// in the document body is called the preamble.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct Preamble<'src> {
    blocks: Vec<Block<'src>>,
    source: Span<'src>,
}

impl<'src> Preamble<'src> {
    /// Returns a document-order iterator over this preamble's direct child
    /// blocks.
    ///
    /// For the full subtree, or to search from a [`Block`] or [`Document`], use
    /// [`FindBlocks`](crate::blocks::FindBlocks).
    ///
    /// [`Document`]: crate::Document
    pub fn child_blocks(&self) -> ChildBlocks<'_, 'src> {
        ChildBlocks::from_slice(&self.blocks)
    }

    /// Wraps the blocks that precede the first section in `blocks`, the body of
    /// a document, in a preamble if Asciidoctor makes one there. `source` is
    /// the source of that body.
    ///
    /// A document with a title has a preamble if there is content above its
    /// first section. A `book` has one for its content even if no section
    /// follows. It has one without a title as well, unless its first block has
    /// the `abstract` style.
    ///
    /// Returns `blocks` as they are if there is no preamble.
    pub(crate) fn split_from(
        mut blocks: Vec<Block<'src>>,
        source: Span<'src>,
        has_title: bool,
        is_book: bool,
    ) -> Vec<Block<'src>> {
        // A discrete heading is an ordinary block, not a section: it neither
        // ends the preamble nor causes one to be created.
        let first_section = blocks.iter().position(|block| {
            matches!(block, Block::Section(section)
                if section.section_type() != SectionType::Discrete)
        });

        let end = match first_section {
            Some(index) => index,
            None if is_book => blocks.len(),
            None => return blocks,
        };

        // Attribute entries are not content.
        let Some(first_block) = blocks
            .iter()
            .take(end)
            .find(|block| !matches!(block, Block::DocumentAttribute(_)))
        else {
            return blocks;
        };

        if !has_title && (!is_book || first_block.declared_style() == Some("abstract")) {
            return blocks;
        }

        let mut section_blocks = blocks.split_off(end);
        section_blocks.insert(0, Block::Preamble(Self::from_blocks(blocks, source)));
        section_blocks
    }

    fn from_blocks(blocks: Vec<Block<'src>>, source: Span<'src>) -> Self {
        let preamble_source = if let Some(last_block) = blocks.last() {
            let after_last = last_block.span().discard_all();
            source.trim_remainder(after_last)
        } else {
            // This clause is here as a fallback, but should not be reachable in
            // practice. A Preamble should only be constructed if
            // there are content-bearing blocks before the first
            // section.
            source.trim_remainder(source)
        };

        Self {
            blocks,
            source: preamble_source,
        }
    }
}

impl<'src> IsBlockSealed<'src> for Preamble<'src> {}

impl<'src> Preamble<'src> {
    pub(crate) fn child_blocks_mut(&mut self) -> &mut [Block<'src>] {
        &mut self.blocks
    }
}

impl<'src> IsBlock<'src> for Preamble<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Compound
    }

    fn raw_context(&self) -> CowStr<'src> {
        "preamble".into()
    }

    fn title_source(&self) -> Option<Span<'src>> {
        None
    }

    fn title(&self) -> Option<&str> {
        None
    }

    fn anchor(&self) -> Option<Span<'src>> {
        None
    }

    fn anchor_reftext(&self) -> Option<Span<'src>> {
        None
    }

    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        None
    }
}

impl<'src> HasSpan<'src> for Preamble<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

impl std::fmt::Debug for Preamble<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preamble")
            .field("blocks", &DebugSliceReference(&self.blocks))
            .field("source", &self.source)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use crate::{blocks::ContentModel, tests::prelude::*};

    fn doc_fixture() -> crate::Document {
        Parser::default().parse("= Document Title\n\nSome early words go here.\n\n== First Section")
    }

    fn fixture_preamble<'src>(doc: &'src crate::Document) -> &'src crate::blocks::Block<'src> {
        doc.child_blocks().next().unwrap()
    }

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let doc = doc_fixture();

        let b1 = fixture_preamble(&doc);
        let b2 = b1.clone();

        assert_eq!(b1, &b2);
    }

    #[test]
    fn impl_debug() {
        let doc = doc_fixture();
        let preamble = fixture_preamble(&doc);

        let crate::blocks::Block::Preamble(preamble) = preamble else {
            panic!("Unexpected block: {preamble:#?}");
        };

        assert_eq!(
            format!("{preamble:#?}"),
            r#"Preamble {
    blocks: &[
        Block::Simple(
            SimpleBlock {
                content: Content {
                    original: Span {
                        data: "Some early words go here.",
                        line: 3,
                        col: 1,
                        offset: 18,
                    },
                    rendered: "Some early words go here.",
                },
                source: Span {
                    data: "Some early words go here.",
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
            },
        ),
    ],
    source: Span {
        data: "Some early words go here.",
        line: 3,
        col: 1,
        offset: 18,
    },
}"#
        );
    }

    #[test]
    fn impl_is_block() {
        let doc = doc_fixture();
        let preamble = fixture_preamble(&doc);

        assert_eq!(
            preamble,
            &Block::Preamble(Preamble {
                blocks: &[Block::Simple(SimpleBlock {
                    content: Content {
                        original: Span {
                            data: "Some early words go here.",
                            line: 3,
                            col: 1,
                            offset: 18,
                        },
                        rendered: "Some early words go here.",
                    },
                    source: Span {
                        data: "Some early words go here.",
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
                },),],
                source: Span {
                    data: "Some early words go here.",
                    line: 3,
                    col: 1,
                    offset: 18,
                },
            },)
        );

        assert_eq!(preamble.content_model(), ContentModel::Compound);
        assert!(preamble.rendered_content().is_none());
        assert_eq!(preamble.raw_context().as_ref(), "preamble");
        assert_eq!(preamble.resolved_context().as_ref(), "preamble");
        assert!(preamble.declared_style().is_none());

        let mut blocks = preamble.child_blocks();
        assert_eq!(
            blocks.next().unwrap(),
            &Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "Some early words go here.",
                        line: 3,
                        col: 1,
                        offset: 18,
                    },
                    rendered: "Some early words go here.",
                },
                source: Span {
                    data: "Some early words go here.",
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

        assert!(blocks.next().is_none());

        assert!(preamble.id().is_none());
        assert!(preamble.roles().is_empty());
        assert!(preamble.options().is_empty());
        assert!(preamble.title_source().is_none());
        assert!(preamble.title().is_none());
        assert!(preamble.anchor().is_none());
        assert!(preamble.anchor_reftext().is_none());
        assert!(preamble.attrlist().is_none());
        assert_eq!(preamble.substitution_group(), SubstitutionGroup::Normal);

        assert_eq!(
            format!("{preamble:#?}"),
            "Block::Preamble(\n    Preamble {\n        blocks: &[\n            Block::Simple(\n                SimpleBlock {\n                    content: Content {\n                        original: Span {\n                            data: \"Some early words go here.\",\n                            line: 3,\n                            col: 1,\n                            offset: 18,\n                        },\n                        rendered: \"Some early words go here.\",\n                    },\n                    source: Span {\n                        data: \"Some early words go here.\",\n                        line: 3,\n                        col: 1,\n                        offset: 18,\n                    },\n                    style: SimpleBlockStyle::Paragraph,\n                    title_source: None,\n                    title: None,\n                    caption: None,\n                    number: None,\n                    anchor: None,\n                    anchor_reftext: None,\n                    attrlist: None,\n                },\n            ),\n        ],\n        source: Span {\n            data: \"Some early words go here.\",\n            line: 3,\n            col: 1,\n            offset: 18,\n        },\n    },\n)"
        );

        assert_eq!(
            preamble.span(),
            Span {
                data: "Some early words go here.",
                line: 3,
                col: 1,
                offset: 18,
            }
        );
    }

    /// Returns the context of each top-level block of `source`.
    fn contexts(source: &str) -> Vec<String> {
        Parser::default()
            .parse(source)
            .child_blocks()
            .map(|block| block.raw_context().to_string())
            .collect()
    }

    #[test]
    fn book_without_section() {
        assert_eq!(contexts("= Title\n:doctype: book\n\npre"), ["preamble"]);
        assert_eq!(contexts(":doctype: book\n\npre"), ["preamble"]);

        // Only a book has a preamble that no section follows.
        assert_eq!(contexts("= Title\n\npre"), ["paragraph"]);
    }

    #[test]
    fn book_without_title() {
        assert_eq!(
            contexts(":doctype: book\n\npre\n\n== S\n\nx"),
            ["preamble", "section"]
        );

        assert_eq!(contexts("pre\n\n== S\n\nx"), ["paragraph", "section"]);
    }

    #[test]
    fn book_without_content_above_first_section() {
        assert_eq!(contexts(":doctype: book\n\n== S\n\nx"), ["section"]);

        assert_eq!(
            contexts("= Title\n:doctype: book\n\n:foo: bar"),
            ["attribute"]
        );
    }

    #[test]
    fn book_that_starts_with_an_abstract() {
        // Without a title, the abstract keeps the book from having a preamble.
        for style in ["abstract", "abstract#id"] {
            assert_eq!(
                contexts(&format!(":doctype: book\n\n[{style}]\npre\n\n== S\n\nx")),
                ["paragraph", "section"],
                "{style}"
            );
        }

        for source in [
            "= Title\n:doctype: book\n\n[abstract]\npre\n\n== S\n\nx",
            ":doctype: book\n\n[quote]\npre\n\n== S\n\nx",
        ] {
            assert_eq!(contexts(source), ["preamble", "section"], "{source}");
        }
    }
}
