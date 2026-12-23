use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        ChildBlocks, CommonMetadata, ContentModel, IsBlock, IsBlockSealed, metadata::BlockMetadata,
    },
    content::Content,
    span::MatchedItem,
    strings::CowStr,
};

/// A break block is used to represent a thematic or page break macro.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct Break<'src> {
    kind: BreakType,
    source: Span<'src>,
    meta: CommonMetadata<'src>,
}

impl std::fmt::Debug for Break<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Break")
            .field("kind", &self.kind)
            .field("source", &self.source)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("anchor", &self.meta.anchor())
            .field("attrlist", &self.meta.attrlist())
            .finish()
    }
}

/// A break may be one of two different types.
///
/// This enum is `non_exhaustive`: further break types may be recognized as the
/// parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum BreakType {
    /// A thematic break (aka horizontal rule).
    Thematic,

    /// A hint to the converter to insert a page break.
    Page,
}

impl BreakType {
    /// Returns the type of break that `data`, a full line with any trailing
    /// whitespace removed, describes, or `None` if it isn't a break.
    pub(crate) fn from_line(data: &str) -> Option<Self> {
        // A run of three or more apostrophes is a thematic break. The AsciiDoc
        // language reference documents the canonical `'''` form, but
        // Asciidoctor recognizes any longer run (`''''`, `'''''`, ...), and
        // this crate matches that. Likewise, a run of three or more `<` is a
        // page break (`<<<`, `<<<<`, ...), as Asciidoctor's `ExtLayoutBreakRx`
        // has it.
        let is_run_of = |byte: u8| data.len() >= 3 && data.bytes().all(|b| b == byte);

        if is_run_of(b'\'') || is_markdown_thematic_break(data) {
            Some(Self::Thematic)
        } else if is_run_of(b'<') {
            Some(Self::Page)
        } else {
            None
        }
    }
}

/// Returns `true` if `data` is a markdown-style thematic break: exactly three
/// of the same marker (`-`, `*` or `_`), separated by equal runs of spaces
/// (`---`, `- - -`, `-  -  -`), as Asciidoctor's `([-*_])( *)\1\2\1` has it.
///
/// Only exactly three markers count: a run of four or more underscores
/// (`____`) is a quote block delimiter, and `- - - -` is not a break.
///
/// Asciidoctor also tolerates 0–3 leading spaces before these markers. This
/// crate intentionally does not: the marker must start at column 1, consistent
/// with how AsciiDoc treats leading-space lines generally (they become literal
/// paragraphs). This divergence is deliberate and settled, not a pending gap.
fn is_markdown_thematic_break(data: &str) -> bool {
    let Some(marker) = data.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else {
        return false;
    };

    // The marker is one ASCII byte, so slicing past it is on a char boundary.
    let rest = data.get(1..).unwrap_or_default();
    let gap = rest.len() - rest.trim_start_matches(' ').len();
    let unit = format!("{}{marker}", " ".repeat(gap));

    rest.strip_prefix(&unit)
        .and_then(|rest| rest.strip_prefix(&unit))
        .is_some_and(str::is_empty)
}

impl std::fmt::Debug for BreakType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BreakType::Thematic => write!(f, "BreakType::Thematic"),
            BreakType::Page => write!(f, "BreakType::Page"),
        }
    }
}

impl<'src> Break<'src> {
    /// Returns a document-order iterator over this block's direct child blocks.
    ///
    /// A thematic break never has child blocks, so this iterator is always
    /// empty. See [`FindBlocks`](crate::blocks::FindBlocks) to search from a
    /// [`Block`](crate::blocks::Block) or [`Document`](crate::Document).
    pub fn child_blocks(&self) -> ChildBlocks<'_, 'src> {
        ChildBlocks::empty()
    }

    /// Returns the block's title as a mutable [`Content`], if the block has
    /// one.
    ///
    /// This narrow seam exists for the document-order title resolution pass
    /// (see `document::title_refs`), which installs the re-rendered title
    /// after resolving any cross-references embedded in it. All other access
    /// goes through the read-only [`IsBlock::title`]/[`IsBlock::title_content`]
    /// accessors.
    pub(crate) fn title_content_mut(&mut self) -> Option<&mut Content<'src>> {
        self.meta.title_mut()
    }

    pub(crate) fn parse(
        metadata: &BlockMetadata<'src>,
        _parser: &mut Parser,
    ) -> Option<MatchedItem<'src, Self>> {
        let line = metadata.block_start.take_normalized_line();
        let kind = BreakType::from_line(line.item.data())?;

        let source: Span = metadata.source.trim_remainder(line.after);
        let source = source.slice(0..source.trim().len());

        Some(MatchedItem {
            item: Self {
                kind,
                source,
                meta: CommonMetadata::new(
                    metadata.title_source,
                    metadata.title.clone(),
                    metadata.anchor,
                    None,
                    metadata.attrlist.clone(),
                ),
            },

            after: line.after.discard_empty_lines(),
        })
    }

    /// Return the type of break detected.
    pub fn kind(&self) -> BreakType {
        self.kind
    }
}

impl<'src> IsBlockSealed<'src> for Break<'src> {}

impl<'src> IsBlock<'src> for Break<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Empty
    }

    fn raw_context(&self) -> CowStr<'src> {
        match self.kind {
            BreakType::Thematic => "thematic_break",
            BreakType::Page => "page_break",
        }
        .into()
    }

    fn resolved_context<'a>(&'a self) -> CowStr<'a>
    where
        'src: 'a,
    {
        // A style never replaces the context here: a break keeps its context
        // whatever style it carries, as in Asciidoctor, which reads a break
        // before it applies a style.
        self.raw_context()
    }

    fn title_source(&self) -> Option<Span<'src>> {
        self.meta.title_source()
    }

    fn title(&self) -> Option<&str> {
        self.meta.title().map(Content::rendered_str)
    }

    fn title_content(&self) -> Option<&Content<'src>> {
        self.meta.title()
    }

    fn anchor(&self) -> Option<Span<'src>> {
        self.meta.anchor()
    }

    fn anchor_reftext(&self) -> Option<Span<'src>> {
        None
    }

    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        self.meta.attrlist()
    }

    fn resolved_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        self.attrlist().and_then(Attrlist::recorded_style)
    }
}

impl<'src> HasSpan<'src> for Break<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::ops::Deref;

    use crate::{
        blocks::{BreakType, ContentModel, metadata::BlockMetadata},
        tests::prelude::*,
    };

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let mut parser = Parser::default();

        let b1 = crate::blocks::Break::parse(&BlockMetadata::new("'''"), &mut parser)
            .unwrap()
            .item;

        let b2 = b1.clone();
        assert_eq!(b1, b2);
    }

    #[test]
    fn err_empty_source() {
        let mut parser = Parser::default();
        assert!(crate::blocks::Break::parse(&BlockMetadata::new(""), &mut parser).is_none());
    }

    #[test]
    fn err_only_spaces() {
        let mut parser = Parser::default();
        assert!(crate::blocks::Break::parse(&BlockMetadata::new("    "), &mut parser).is_none());
    }

    #[test]
    fn err_unknown_break_pattern() {
        let mut parser = Parser::default();
        assert!(crate::blocks::Break::parse(&BlockMetadata::new("=="), &mut parser).is_none());
        assert!(crate::blocks::Break::parse(&BlockMetadata::new("~~~"), &mut parser).is_none());
        assert!(crate::blocks::Break::parse(&BlockMetadata::new("****"), &mut parser).is_none());
        assert!(crate::blocks::Break::parse(&BlockMetadata::new(">>>"), &mut parser).is_none());
    }

    #[test]
    fn thematic_break_triple_apostrophe() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("'''"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Thematic,
                source: Span {
                    data: "'''",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 4,
                offset: 3
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "thematic_break");
        assert_eq!(mi.item.kind(), BreakType::Thematic);
        assert!(mi.item.child_blocks().next().is_none());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    }

    #[test]
    fn thematic_break_extended_apostrophes() {
        // Asciidoctor recognizes a run of three or more apostrophes as a
        // thematic break, not just the canonical `'''`.
        for line in ["''''", "'''''", "''''''"] {
            let mut parser = Parser::default();
            let mi = crate::blocks::Break::parse(&BlockMetadata::new(line), &mut parser).unwrap();
            assert_eq!(
                mi.item.kind(),
                BreakType::Thematic,
                "{line:?} should be a thematic break"
            );
            assert_eq!(mi.item.raw_context().deref(), "thematic_break");
        }

        // Fewer than three apostrophes is not a thematic break.
        let mut parser = Parser::default();
        assert!(crate::blocks::Break::parse(&BlockMetadata::new("''"), &mut parser).is_none());
    }

    #[test]
    fn thematic_break_wider_spacing() {
        // As in Asciidoctor, the three markers may be separated by any number
        // of spaces, as long as both gaps are the same width.
        for line in ["-  -  -", "*   *   *", "_  _  _"] {
            let mut parser = Parser::default();
            let mi = crate::blocks::Break::parse(&BlockMetadata::new(line), &mut parser).unwrap();
            assert_eq!(mi.item.kind(), BreakType::Thematic, "line: {line:?}");
        }

        // Unequal gaps, mixed markers, and more or fewer than three markers are
        // not breaks.
        for line in [
            "- -  -", "-  - -", "-*-", "- - - -", "--", "-", "-  -", "- - -x",
        ] {
            let mut parser = Parser::default();
            assert!(
                crate::blocks::Break::parse(&BlockMetadata::new(line), &mut parser).is_none(),
                "line: {line:?}"
            );
        }
    }

    #[test]
    fn page_break_extended() {
        // Asciidoctor recognizes a run of three or more `<` as a page break,
        // not just the canonical `<<<`.
        for line in ["<<<<", "<<<<<<<"] {
            let mut parser = Parser::default();
            let mi = crate::blocks::Break::parse(&BlockMetadata::new(line), &mut parser).unwrap();
            assert_eq!(mi.item.kind(), BreakType::Page, "line: {line:?}");
            assert_eq!(mi.item.raw_context().deref(), "page_break");
        }

        let mut parser = Parser::default();
        assert!(crate::blocks::Break::parse(&BlockMetadata::new("<<"), &mut parser).is_none());
    }

    #[test]
    fn thematic_break_triple_hyphen() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("---"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Thematic,
                source: Span {
                    data: "---",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 4,
                offset: 3
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "thematic_break");
        assert_eq!(mi.item.kind(), BreakType::Thematic);
    }

    #[test]
    fn thematic_break_spaced_hyphen() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("- - -"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Thematic,
                source: Span {
                    data: "- - -",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(mi.item.kind(), BreakType::Thematic);
    }

    #[test]
    fn thematic_break_triple_asterisk() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("***"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Thematic,
                source: Span {
                    data: "***",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "thematic_break");
        assert_eq!(mi.item.kind(), BreakType::Thematic);
    }

    #[test]
    fn thematic_break_spaced_asterisk() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("* * *"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Thematic,
                source: Span {
                    data: "* * *",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(mi.item.kind(), BreakType::Thematic);
    }

    #[test]
    fn thematic_break_triple_underscore() {
        // Asciidoctor accepts `___` as a markdown-style thematic break (an
        // extension beyond the AsciiDoc spec's `-`/`*` forms); this crate
        // matches that.
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("___"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Thematic,
                source: Span {
                    data: "___",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "thematic_break");
        assert_eq!(mi.item.kind(), BreakType::Thematic);
    }

    #[test]
    fn thematic_break_spaced_underscore() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("_ _ _"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Thematic,
                source: Span {
                    data: "_ _ _",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(mi.item.kind(), BreakType::Thematic);
    }

    #[test]
    fn four_underscores_is_not_a_thematic_break() {
        // A run of four or more underscores is a quote block delimiter, not a
        // thematic break, so `Break::parse` must reject it. (Contrast the
        // apostrophe run, where four or more `'` *is* a thematic break.)
        let mut parser = Parser::default();
        assert!(crate::blocks::Break::parse(&BlockMetadata::new("____"), &mut parser).is_none());

        let mut parser = Parser::default();
        assert!(crate::blocks::Break::parse(&BlockMetadata::new("_____"), &mut parser).is_none());
    }

    #[test]
    fn page_break() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("<<<"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Page,
                source: Span {
                    data: "<<<",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 4,
                offset: 3
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "page_break");
        assert_eq!(mi.item.kind(), BreakType::Page);
        assert!(mi.item.child_blocks().next().is_none());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    }

    #[test]
    fn thematic_break_with_trailing_whitespace() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("'''   "), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Thematic,
                source: Span {
                    data: "'''",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(mi.item.kind(), BreakType::Thematic);
    }

    #[test]
    fn page_break_with_trailing_whitespace() {
        let mut parser = Parser::default();

        let mi = crate::blocks::Break::parse(&BlockMetadata::new("<<<   "), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            Break {
                kind: BreakType::Page,
                source: Span {
                    data: "<<<",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                attrlist: None,
            }
        );

        assert_eq!(mi.item.kind(), BreakType::Page);
    }

    mod break_type {
        mod impl_debug {
            use crate::blocks::BreakType;

            #[test]
            fn thematic() {
                let break_type = BreakType::Thematic;
                let debug_output = format!("{:?}", break_type);
                assert_eq!(debug_output, "BreakType::Thematic");
            }

            #[test]
            fn page() {
                let break_type = BreakType::Page;
                let debug_output = format!("{:?}", break_type);
                assert_eq!(debug_output, "BreakType::Page");
            }
        }
    }
}
