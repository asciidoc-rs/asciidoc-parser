use crate::{
    HasSpan, Parser, Span,
    attributes::{Attrlist, AttrlistContext},
    blocks::{
        ChildBlocks, CommonMetadata, ContentModel, IsBlock, IsBlockSealed, macro_attrlist,
        metadata::{BlockMetadata, title_from_attribute},
    },
    content::Content,
    span::MatchedItem,
    strings::CowStr,
    warnings::MatchAndWarnings,
};

/// A TOC block represents the `toc::[]` block macro, which marks the position
/// where a table of contents should be rendered when `toc-placement` is set to
/// `macro`.
///
/// The macro carries no target. Its optional attribute list can override the
/// settings Asciidoctor honors on the generated TOC: `id`, `levels`, `role` and
/// `title` (which overrides `toc-title`). Each can also be given above the
/// macro, as for any block; one inside the macro's brackets wins.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct TocBlock<'src> {
    macro_attrlist: Attrlist<'src>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,
}

impl std::fmt::Debug for TocBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TocBlock")
            .field("macro_attrlist", &self.macro_attrlist)
            .field("source", &self.source)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .finish()
    }
}

impl<'src> TocBlock<'src> {
    /// Returns a document-order iterator over this block's direct child blocks.
    ///
    /// A TOC block never has child blocks, so this iterator is always empty.
    /// See [`FindBlocks`](crate::blocks::FindBlocks) to search from a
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
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>> {
        let line = metadata.block_start.take_normalized_line();

        // Line must end with `]`; otherwise, it's not a block macro.
        if !line.item.ends_with(']') {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        }

        let Some(name) = line.item.take_block_macro_name() else {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        };

        if name.item.data() != "toc" {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        }

        let Some(colons) = name.after.take_prefix("::") else {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        };

        // The `toc` block macro takes no target: the double colon must be
        // followed immediately by the attribute list. Anything else (e.g.
        // `toc::foo[]`) is not a TOC block macro, so quietly decline and let it
        // fall through to a paragraph.
        let Some(open_brace) = colons.after.take_prefix("[") else {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        };

        let attrlist = open_brace.after.slice(0..open_brace.after.len() - 1);

        // Note that we already checked that this line ends with a close brace.

        let macro_attrlist = Attrlist::parse(attrlist, parser, AttrlistContext::Macro);

        let source: Span = metadata.source.trim_remainder(line.after);
        let source = source.slice(0..source.trim().len());

        // As in Asciidoctor, which merges the macro's attributes into the
        // block's, a `title=` inside the macro's brackets titles the block,
        // winning over a `.Title` line or a `title=` above it.
        let mut meta = CommonMetadata::from_metadata(metadata);

        if let Some((value, value_is_substituted)) = macro_attrlist.item.item.title_attribute() {
            meta = meta.with_title(title_from_attribute(
                value,
                value_is_substituted,
                line.item,
                parser,
            ));
        }

        MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    macro_attrlist: macro_attrlist.item.item,
                    source,
                    meta,
                },

                after: line.after.discard_empty_lines(),
            }),
            warnings: macro_attrlist.warnings,
        }
    }

    /// Return the macro's attribute list.
    ///
    /// **IMPORTANT:** This is the list of attributes _within_ the macro block
    /// definition itself (e.g. `toc::[levels=2]`), which Asciidoctor uses to
    /// override the per-macro TOC settings (`id`, `levels`, `role` and
    /// `title`). [`id()`], [`roles()`], [`options()`], [`has_option()`] and
    /// [`title()`] already take it into account; `levels` has to be read from
    /// here and, failing that, from [`attrlist()`].
    ///
    /// See also [`attrlist()`] for attributes that can be defined before the
    /// macro invocation.
    ///
    /// [`attrlist()`]: Self::attrlist()
    /// [`has_option()`]: Self::has_option()
    /// [`id()`]: Self::id()
    /// [`options()`]: Self::options()
    /// [`roles()`]: Self::roles()
    /// [`title()`]: Self::title()
    pub fn macro_attrlist(&self) -> &Attrlist<'src> {
        &self.macro_attrlist
    }
}

impl<'src> IsBlockSealed<'src> for TocBlock<'src> {}

impl<'src> IsBlock<'src> for TocBlock<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Empty
    }

    fn raw_context(&self) -> CowStr<'src> {
        "toc".into()
    }

    fn resolved_context<'a>(&'a self) -> CowStr<'a>
    where
        'src: 'a,
    {
        // A style never replaces the context here: the `toc::[]` macro keeps
        // its context whatever style it carries, as in Asciidoctor, which reads
        // a block macro before it applies a style.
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

    fn id<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        // A named `id=` inside the macro's brackets wins over a block anchor or
        // the attribute list above the macro, as in Asciidoctor, which merges
        // the macro's attributes into the block's last. Nothing else in the
        // brackets gives an ID: neither `#id` nor `[id]` is read as one there.
        self.macro_attrlist
            .named_attribute("id")
            .map(|attr| attr.value())
            .or_else(|| self.anchor().map(|a| a.data()))
            .or_else(|| self.attrlist().and_then(|attrlist| attrlist.id()))
    }

    fn roles<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        macro_attrlist::merged_roles(self.attrlist(), &self.macro_attrlist)
    }

    fn options<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        macro_attrlist::merged_options(self.attrlist(), &self.macro_attrlist)
    }

    fn has_option(&self, name: &str) -> bool {
        macro_attrlist::merged_has_option(self.attrlist(), &self.macro_attrlist, name)
    }

    fn anchor(&self) -> Option<Span<'src>> {
        self.meta.anchor()
    }

    fn anchor_reftext(&self) -> Option<Span<'src>> {
        self.meta.anchor_reftext()
    }

    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        self.meta.attrlist()
    }

    fn resolved_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        // The macro's attributes are merged into the block's last, so a
        // `style=` in the brackets wins over even a positional style above.
        self.macro_attrlist
            .named_attribute("style")
            .map(|attr| attr.value())
            .or_else(|| self.attrlist().and_then(Attrlist::recorded_style))
    }
}

impl<'src> HasSpan<'src> for TocBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::ops::Deref;

    use crate::{
        blocks::{ContentModel, metadata::BlockMetadata},
        tests::prelude::*,
    };

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let mut parser = Parser::default();

        let b1 = crate::blocks::TocBlock::parse(&BlockMetadata::new("toc::[]"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap()
            .item;

        let b2 = b1.clone();
        assert_eq!(b1, b2);
    }

    #[test]
    fn err_empty_source() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::TocBlock::parse(&BlockMetadata::new(""), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_not_toc_macro() {
        // A different macro name is not a TOC block.
        let mut parser = Parser::default();
        assert!(
            crate::blocks::TocBlock::parse(&BlockMetadata::new("image::foo.png[]"), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_macro_name_not_word_char() {
        // A macro name must begin with a word character; a leading `#` is
        // rejected before any name is captured (see `take_block_macro_name`).
        let mut parser = Parser::default();
        assert!(
            crate::blocks::TocBlock::parse(&BlockMetadata::new("#toc::[]"), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_macro_name_not_exactly_toc() {
        // A name that merely starts with `toc` (e.g. `tocx`) is a different
        // macro and is not recognized as a TOC block.
        let mut parser = Parser::default();
        assert!(
            crate::blocks::TocBlock::parse(&BlockMetadata::new("tocx::[]"), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_not_closed() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::TocBlock::parse(&BlockMetadata::new("toc::["), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_missing_double_colon() {
        // A single colon is an inline macro form, not a block macro.
        let mut parser = Parser::default();
        assert!(
            crate::blocks::TocBlock::parse(&BlockMetadata::new("toc:[]"), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn err_has_target() {
        // The `toc` block macro takes no target.
        let mut parser = Parser::default();
        assert!(
            crate::blocks::TocBlock::parse(&BlockMetadata::new("toc::foo[]"), &mut parser)
                .unwrap_if_no_warnings()
                .is_none()
        );
    }

    #[test]
    fn simplest_toc_macro() {
        let mut parser = Parser::default();

        let mi = crate::blocks::TocBlock::parse(&BlockMetadata::new("toc::[]"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert_eq!(
            mi.item,
            TocBlock {
                macro_attrlist: Attrlist {
                    attributes: &[],
                    anchor: None,
                    source: Span {
                        data: "",
                        line: 1,
                        col: 7,
                        offset: 6,
                    }
                },
                source: Span {
                    data: "toc::[]",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                title_source: None,
                title: None,
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "",
                line: 1,
                col: 8,
                offset: 7
            }
        );

        assert_eq!(mi.item.content_model(), ContentModel::Empty);
        assert_eq!(mi.item.raw_context().deref(), "toc");
        assert_eq!(mi.item.resolved_context().deref(), "toc");
        assert!(mi.item.child_blocks().next().is_none());
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
    }

    #[test]
    fn macro_attrlist_overrides() {
        // The macro attribute list carries the per-macro TOC overrides.
        let mut parser = Parser::default();

        let mi = crate::blocks::TocBlock::parse(
            &BlockMetadata::new("toc::[id=contents,levels=2,role=toc2]"),
            &mut parser,
        )
        .unwrap_if_no_warnings()
        .unwrap();

        let macro_attrlist = mi.item.macro_attrlist();
        assert_eq!(macro_attrlist.id().unwrap(), "contents");
        assert_eq!(
            macro_attrlist.named_attribute("levels").unwrap().value(),
            "2"
        );
        assert_eq!(
            macro_attrlist.named_attribute("role").unwrap().value(),
            "toc2"
        );

        // The macro `id=` is surfaced through the block's `id()`.
        assert_eq!(mi.item.id().unwrap(), "contents");
    }
}
