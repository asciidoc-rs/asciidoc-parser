use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        Block, ChildBlocks, CommonMetadata, ContentModel, IsBlock, IsBlockSealed, ListItem,
        ListItemMarker,
        metadata::{BlockMetadata, FollowsMarker, MetadataContext},
    },
    content::Content,
    internal::debug::DebugSliceReference,
    span::MatchedItem,
    strings::CowStr,
    warnings::{Warning, WarningKind},
};

/// A list contains a sequence of items prefixed with symbol, such as a disc
/// (aka bullet). Each individual item in the list is represented by a
/// [`ListItem`].
///
/// [`ListItem`]: crate::blocks::ListItem
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct ListBlock<'src> {
    kind: ListType,
    items: Vec<Block<'src>>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,
    is_checklist: bool,
    is_bibliography: bool,
}

impl<'src> ListBlock<'src> {
    /// Returns a document-order iterator over this list's direct child blocks
    /// (its list items).
    ///
    /// For the full subtree, or to search from a [`Block`] or [`Document`], use
    /// [`FindBlocks`](crate::blocks::FindBlocks).
    ///
    /// [`Document`]: crate::Document
    pub fn child_blocks(&self) -> ChildBlocks<'_, 'src> {
        ChildBlocks::from_slice(&self.items)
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
        warnings: &mut Vec<Warning<'src>>,
    ) -> Option<MatchedItem<'src, Self>> {
        Self::parse_inside_list(metadata, &[], parser, warnings)
    }

    pub(crate) fn parse_inside_list(
        metadata: &BlockMetadata<'src>,
        parent_list_markers: &[ListItemMarker<'src>],
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) -> Option<MatchedItem<'src, Self>> {
        let source = metadata.block_start.discard_empty_lines();

        // A list carries the `bibliography` style in two ways, which differ in
        // scope (matching Asciidoctor):
        //
        // * An explicit `[bibliography]` attribute marks the list a
        //   bibliography regardless of its type (even an ordered list).
        // * A `bibliography` section implicitly marks each of its top-level
        //   *unordered* lists (only) a bibliography. A nested list never
        //   inherits the section style, so this is gated on
        //   `parent_list_markers` being empty; the list-type restriction is
        //   applied below, once the type is known.
        //
        // The section only propagates its style to a list that declares no
        // style of its own — Asciidoctor applies it with `!style && …`,
        // so a list with an explicit style (e.g. `[square]`) keeps that
        // style and is not treated as a bibliography.
        let declared_style = metadata
            .attrlist
            .as_ref()
            .and_then(|attrlist| attrlist.block_style());

        let own_style_bibliography = declared_style == Some("bibliography");
        let section_propagated_bibliography = parent_list_markers.is_empty()
            && declared_style.is_none()
            && parser.parsing_bibliography_section_body;

        let mut items: Vec<Block<'src>> = vec![];
        let mut next_item_source = source;
        let mut first_marker: Option<ListItemMarker<'src>> = None;
        let mut expected_ordinal: Option<u32> = None;

        loop {
            let next_line_mi = next_item_source.take_normalized_line();

            // A leading blank line ends the list. `ListItem::parse` discards
            // the blank lines that merely separate items of the
            // same list, so a blank line surfacing here means it
            // deliberately stopped short of blank-separated block
            // metadata, which decorates a new, separate
            // block rather than the next item (matching Asciidoctor).
            if next_line_mi.item.data().is_empty() {
                break;
            }

            // A stray `+` continuation line between items is skipped at the top
            // level; inside a nested list it ends the list.
            if next_line_mi.item.data() == "+" {
                if next_item_source.is_empty() || !parent_list_markers.is_empty() {
                    break;
                } else {
                    next_item_source = next_line_mi.after;
                    continue;
                }
            }

            // Parse any block metadata (title, anchor, attribute list) that
            // precedes this item's marker so it is captured on the item rather
            // than dropped. A metadata line with no intervening blank line
            // keeps the item in this list (matching Asciidoctor);
            // the blank-separated case is handled in
            // `ListItem::parse`, which finalizes the previous
            // item before such metadata.
            //
            // Only subsequent items can carry their own metadata: the caller
            // has already consumed any that precedes the list, so
            // the first item's marker sits at `next_item_source`.
            // Skipping the parse there keeps the common speculative
            // `ListBlock::parse` on a non-list paragraph (tried and
            // rejected for every such block) from re-parsing metadata
            // it has already parsed once.
            //
            // The metadata's own warnings are held until the item is actually
            // committed below, since a rejected speculative parse must not leak
            // them.
            let list_item_metadata_context =
                MetadataContext::list_item(parent_list_markers.iter().chain(&first_marker), false);

            let (list_item_metadata, mut list_item_metadata_warnings) = if first_marker.is_none() {
                (
                    BlockMetadata {
                        title_source: None,
                        title: None,
                        anchor: None,
                        anchor_reftext: None,
                        anchor_reftext_is_last: false,
                        attrlist: None,
                        source: next_item_source,
                        block_start: next_item_source,
                        follows_marker: FollowsMarker::Nothing,
                        attribute_entries: vec![],
                    },
                    vec![],
                )
            } else {
                let maw =
                    BlockMetadata::parse(next_item_source, list_item_metadata_context, parser);
                (maw.item, maw.warnings)
            };

            let Some(list_item_marker_mi) =
                ListItemMarker::parse(list_item_metadata.block_start, parser)
            else {
                break;
            };

            let this_item_marker = list_item_marker_mi.item;

            // If this item's marker doesn't match the existing list marker, we
            // are changing levels in the list hierarchy.
            if let Some(ref first_marker) = first_marker {
                if !first_marker.is_match_for(&this_item_marker) {
                    // The marker belongs to a parent list, or it starts a new
                    // list. In either case, this list is complete; roll up the
                    // hierarchy.
                    break;
                }

                // Check if the marker is in sequence for explicit ordered
                // lists.
                if let Some(actual_ordinal) = this_item_marker.ordinal_value() {
                    if let Some(expected) = expected_ordinal
                        && actual_ordinal != expected
                    {
                        // Warn about out-of-sequence marker.
                        if let (Some(expected_text), Some(actual_text)) = (
                            first_marker.ordinal_to_marker_text(expected),
                            first_marker.ordinal_to_marker_text(actual_ordinal),
                        ) {
                            warnings.push(Warning::new(
                                this_item_marker.span(),
                                WarningKind::ListItemOutOfSequence {
                                    expected: expected_text,
                                    actual: actual_text,
                                },
                            ));
                        }
                    }
                    expected_ordinal = Some(actual_ordinal + 1);
                }
            } else {
                first_marker = Some(this_item_marker.clone());

                // Initialize expected ordinal from first marker's value.
                if let Some(ordinal) = this_item_marker.ordinal_value() {
                    expected_ordinal = Some(ordinal + 1);
                }
            }

            // The bibliography anchor (`[[[id]]]`) is recognized in the
            // principal text of any item of an explicitly-styled
            // bibliography list, or of an unordered-list item when
            // the style is inherited from the section.
            // Pass that context down so the item's inline substitution can
            // detect it.
            let item_is_bibliography = own_style_bibliography
                || (section_propagated_bibliography
                    && matches!(
                        this_item_marker,
                        ListItemMarker::Asterisks(_)
                            | ListItemMarker::Hyphen(_)
                            | ListItemMarker::Bullet(_)
                    ));

            // The metadata above was only a look-ahead. Now that it belongs to
            // this item, parse it again so that its title is substituted and
            // evaluating it takes effect (once).
            let checkpoint = parser.look_ahead_checkpoint();

            let list_item_metadata = if list_item_metadata.is_empty() {
                list_item_metadata
            } else {
                BlockMetadata::parse_to_keep(next_item_source, list_item_metadata_context, parser)
                    .item
            };

            let Some(list_item_mi) = ListItem::parse(
                &list_item_metadata,
                parent_list_markers,
                item_is_bibliography,
                parser,
                warnings,
            ) else {
                // Nothing is kept, so neither is any change made in the
                // attempt.
                parser.roll_back_look_ahead(checkpoint);
                break;
            };

            // The item is now committed, so its preceding metadata's warnings
            // are real and can be surfaced.
            warnings.append(&mut list_item_metadata_warnings);

            items.push(Block::ListItem(list_item_mi.item));
            next_item_source = list_item_mi.after;
        }

        if items.is_empty() {
            return None;
        }

        let first_marker = first_marker?;
        let kind = match first_marker {
            ListItemMarker::Asterisks(_) => ListType::Unordered,
            ListItemMarker::Hyphen(_) => ListType::Unordered,
            ListItemMarker::Bullet(_) => ListType::Unordered,
            ListItemMarker::Dots(_) => ListType::Ordered,
            ListItemMarker::AlphaListCapital(_) => ListType::Ordered,
            ListItemMarker::AlphaListLower(_) => ListType::Ordered,
            ListItemMarker::RomanNumeralLower(_) => ListType::Ordered,
            ListItemMarker::RomanNumeralUpper(_) => ListType::Ordered,
            ListItemMarker::ArabicNumeral(_) => ListType::Ordered,
            ListItemMarker::Callout(_) => ListType::Callout,

            ListItemMarker::DefinedTerm {
                term: _,
                marker: _,
                source: _,
            } => ListType::Description,
        };

        // A callout list annotates the callouts of a preceding verbatim block.
        // For each item (by position): an explicit `<N>` marker that doesn't
        // match the item's position is out of sequence, and an item position
        // with no callout registered while substituting the block has no
        // matching callout. Both mirror Asciidoctor's `parse_callout_list`
        // warnings. The list is then closed so the next block's callouts start
        // fresh.
        if kind == ListType::Callout {
            for (index, item) in items.iter().enumerate() {
                let position = (index + 1) as u32;

                if let Some(marker_number) = item
                    .as_list_item()
                    .and_then(|li| li.list_item_marker().callout_number())
                    && marker_number != position
                {
                    warnings.push(Warning::new(
                        item.span(),
                        WarningKind::CalloutListItemOutOfSequence {
                            expected: position as usize,
                            actual: marker_number as usize,
                        },
                    ));
                }

                if !parser.callout_defined(position) {
                    warnings.push(Warning::new(
                        item.span(),
                        WarningKind::NoCalloutFound {
                            number: position as usize,
                        },
                    ));
                }
            }
            parser.close_callout_list();
        }

        // An unordered list is a checklist (i.e. task list) when at least one
        // of its items has checkbox syntax. This mirrors Asciidoctor,
        // which sets the `checklist` option on the list once any item
        // carries a checkbox.
        let is_checklist = kind == ListType::Unordered
            && items.iter().any(|item| {
                item.as_list_item()
                    .is_some_and(|li| li.checkbox().is_some())
            });

        // An explicit `[bibliography]` style applies to any list type; the
        // style inherited from a section applies only to unordered
        // lists.
        let is_bibliography = own_style_bibliography
            || (section_propagated_bibliography && kind == ListType::Unordered);

        // The items were pushed one at a time, so the vector can hold up to
        // twice as many as it does; give the slack back now that it is final.
        items.shrink_to_fit();

        Some(MatchedItem {
            item: Self {
                kind,
                items,
                source: metadata
                    .source
                    .trim_remainder(next_item_source)
                    .trim_trailing_line_end()
                    .trim_trailing_whitespace(),
                meta: CommonMetadata::from_metadata(metadata),
                is_checklist,
                is_bibliography,
            },
            after: next_item_source,
        })
    }

    /// Returns the type of this list.
    pub fn kind(&self) -> ListType {
        self.kind
    }

    /// Returns `true` if this list is a checklist (i.e. task list).
    ///
    /// An unordered list becomes a checklist when at least one of its items
    /// uses checkbox syntax (`[ ]`, `[x]`, or `[*]`). See
    /// [`ListItem::checkbox`].
    ///
    /// [`ListItem::checkbox`]: crate::blocks::ListItem::checkbox
    pub fn is_checklist(&self) -> bool {
        self.is_checklist
    }

    /// Returns `true` if this list carries the `bibliography` style.
    ///
    /// A list is a bibliography list when it is an unordered list that is
    /// either explicitly marked `[bibliography]` or appears as a top-level
    /// list within a section that carries the `bibliography` style (the
    /// section implicitly adds the style to each of its unordered lists).
    /// Each item of such a list may begin with a bibliography anchor
    /// (`[[[id]]]`).
    pub fn is_bibliography(&self) -> bool {
        self.is_bibliography
    }

    /// Returns the style class for this list based on the marker length.
    /// For ordered lists, the style is determined by the number of dots:
    /// - 1 dot: arabic (1, 2, 3, ...)
    /// - 2 dots: loweralpha (a, b, c, ...)
    /// - 3 dots: lowerroman (i, ii, iii, ...)
    /// - 4 dots: upperalpha (A, B, C, ...)
    /// - 5 dots: upperroman (I, II, III, ...)
    pub fn marker_style(&self) -> Option<&'static str> {
        let first_marker = self.items.first()?.as_list_item()?.list_item_marker();

        match first_marker {
            ListItemMarker::Dots(span) => {
                let marker_len = span.data().len();
                match marker_len {
                    1 => Some("arabic"),
                    2 => Some("loweralpha"),
                    3 => Some("lowerroman"),
                    4 => Some("upperalpha"),
                    5 => Some("upperroman"),
                    _ => Some("arabic"),
                }
            }
            ListItemMarker::ArabicNumeral(_) => Some("arabic"),
            ListItemMarker::Callout(_) => Some("arabic"),
            ListItemMarker::AlphaListLower(_) => Some("loweralpha"),
            ListItemMarker::AlphaListCapital(_) => Some("upperalpha"),
            ListItemMarker::RomanNumeralLower(_) => Some("lowerroman"),
            ListItemMarker::RomanNumeralUpper(_) => Some("upperroman"),
            _ => None,
        }
    }

    /// Returns the starting ordinal a converter should emit as the `start`
    /// attribute of an HTML `<ol>`, if any.
    ///
    /// An ordered list can begin at a value other than 1 in two ways (matching
    /// Asciidoctor):
    ///
    /// * an explicit `[start=N]` attribute, which takes precedence; or
    /// * the ordinal of an explicit first-item marker — for example `7.`
    ///   (arabic), `c.` (loweralpha, ⇒ 3), or `iv)` (lowerroman, ⇒ 4).
    ///
    /// The result is `None` whenever the start resolves to the default of 1 —
    /// whether from implicit markers (e.g. `.`), an explicit ordinal-1 marker
    /// (`1.`, `a.`, `i)`), or `[start=1]` — because a converter emits a bare
    /// `<ol>` in that case. It is likewise `None` for a list that is not
    /// ordered. So `start()` is `Some(n)` exactly when a converter must emit a
    /// non-default `start="n"`, mirroring the `ordinal != 1` guard in this
    /// crate's own reference renderer.
    pub fn start(&self) -> Option<i64> {
        if self.kind != ListType::Ordered {
            return None;
        }

        // An explicit `[start=N]` attribute takes precedence; otherwise derive
        // the start from an explicit first-item marker.
        let resolved = self
            .meta
            .attrlist()
            .and_then(|attrlist| attrlist.named_attribute("start"))
            .and_then(|attr| attr.value().trim().parse::<i64>().ok())
            .or_else(|| {
                self.items
                    .first()
                    .and_then(|item| item.as_list_item())
                    .and_then(|li| li.list_item_marker().ordinal_value())
                    .map(i64::from)
            });

        // A start of 1 is the default, which a converter renders as a bare
        // `<ol>`, so it is reported as `None` rather than `Some(1)`.
        resolved.filter(|&n| n != 1)
    }
}

impl<'src> IsBlockSealed<'src> for ListBlock<'src> {}

impl<'src> ListBlock<'src> {
    pub(crate) fn child_blocks_mut(&mut self) -> &mut [Block<'src>] {
        &mut self.items
    }
}

impl<'src> IsBlock<'src> for ListBlock<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Compound
    }

    fn raw_context(&self) -> CowStr<'src> {
        "list".into()
    }

    fn resolved_context<'a>(&'a self) -> CowStr<'a>
    where
        'src: 'a,
    {
        // A style never replaces the context here: a list keeps its context
        // whatever style it carries (`[quote]` above `. a` is an ordered list
        // with the style `quote`), as in Asciidoctor, which reads a list before
        // it applies a style to a paragraph.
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
        self.meta.anchor_reftext()
    }

    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        self.meta.attrlist()
    }

    fn resolved_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        // A list's resolved style is its declared style, except that a
        // top-level unordered list in a `bibliography` section resolves
        // to `bibliography` even though the author declared no style on
        // the list itself (see [`is_bibliography()`]). The explicit
        // `[bibliography]` case is already covered by the declared
        // style.
        //
        // [`is_bibliography()`]: Self::is_bibliography
        self.declared_style()
            .or_else(|| self.is_bibliography.then_some("bibliography"))
    }
}

impl<'src> HasSpan<'src> for ListBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

impl std::fmt::Debug for ListBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListBlock")
            .field("kind", &self.kind)
            .field("items", &DebugSliceReference(&self.items))
            .field("source", &self.source)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .field("is_checklist", &self.is_checklist)
            .field("is_bibliography", &self.is_bibliography)
            .finish()
    }
}

/// Represents the type of a list.
///
/// This enum is `non_exhaustive`: further list types may be recognized as the
/// parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ListType {
    /// An unordered list is a list with items prefixed with symbol, such as a
    /// disc (aka bullet).
    Unordered,

    /// An ordered list is a list with items prefixed with a number or other
    /// sequential mark.
    Ordered,

    /// A description list is an association list that consists of one or more
    /// terms (or sets of terms) that each have a description.
    Description,

    /// A callout list provides annotations for lines in a preceding verbatim
    /// block. Its items are marked with `<1>`, `<2>`, … (or `<.>` for automatic
    /// numbering).
    Callout,
}

impl std::fmt::Debug for ListType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ListType::Unordered => write!(f, "ListType::Unordered"),
            ListType::Ordered => write!(f, "ListType::Ordered"),
            ListType::Description => write!(f, "ListType::Description"),
            ListType::Callout => write!(f, "ListType::Callout"),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use crate::{
        blocks::{
            ContentModel, ListType,
            metadata::{BlockMetadata, MetadataContext},
        },
        span::MatchedItem,
        tests::prelude::*,
        warnings::Warning,
    };

    fn list_parse<'a>(source: &'a str) -> Option<MatchedItem<'a, crate::blocks::ListBlock<'a>>> {
        let mut parser = crate::Parser::default();
        let mut warnings: Vec<Warning<'a>> = vec![];

        let metadata = BlockMetadata::parse(
            crate::Span::new(source),
            MetadataContext::Block,
            &mut parser,
        )
        .item;

        let result = crate::blocks::list::ListBlock::parse(&metadata, &mut parser, &mut warnings);

        assert!(warnings.is_empty());

        result
    }

    #[test]
    fn items_hold_no_spare_capacity() {
        let list = list_parse("* a\n* b\n* c\n").unwrap().item;
        assert_eq!(list.items.len(), 3);
        assert_eq!(list.items.capacity(), list.items.len());
    }

    /// Like [`list_parse`], but also returns the warnings produced. Used for
    /// callout lists, which warn when an item has no matching callout in a
    /// preceding verbatim block.
    fn list_parse_with_warnings<'a>(
        source: &'a str,
    ) -> (
        Option<MatchedItem<'a, crate::blocks::ListBlock<'a>>>,
        Vec<Warning<'a>>,
    ) {
        let mut parser = crate::Parser::default();
        let mut warnings: Vec<Warning<'a>> = vec![];

        let metadata = BlockMetadata::parse(
            crate::Span::new(source),
            MetadataContext::Block,
            &mut parser,
        )
        .item;

        let result = crate::blocks::list::ListBlock::parse(&metadata, &mut parser, &mut warnings);

        (result, warnings)
    }

    #[test]
    fn basic_case() {
        assert!(list_parse("-xyz").is_none());
        assert!(list_parse("-- x").is_none());

        let list = list_parse("- blah").unwrap();

        assert_eq!(
            list.item,
            ListBlock {
                kind: ListType::Unordered,
                items: &[Block::ListItem(ListItem {
                    marker: ListItemMarker::Hyphen(Span {
                        data: "-",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },),
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "blah",
                                line: 1,
                                col: 3,
                                offset: 2,
                            },
                            rendered: "blah",
                        },
                        source: Span {
                            data: "blah",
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
                        data: "- blah",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                },),],
                source: Span {
                    data: "- blah",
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

        assert_eq!(list.item.kind(), ListType::Unordered);
        assert_eq!(list.item.content_model(), ContentModel::Compound);
        assert_eq!(list.item.raw_context().as_ref(), "list");

        let mut list_blocks = list.item.child_blocks();

        let list_item = list_blocks.next().unwrap();

        assert_eq!(
            list_item,
            &Block::ListItem(ListItem {
                marker: ListItemMarker::Hyphen(Span {
                    data: "-",
                    line: 1,
                    col: 1,
                    offset: 0,
                },),
                blocks: &[Block::Simple(SimpleBlock {
                    content: Content {
                        original: Span {
                            data: "blah",
                            line: 1,
                            col: 3,
                            offset: 2,
                        },
                        rendered: "blah",
                    },
                    source: Span {
                        data: "blah",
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
                    data: "- blah",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            })
        );

        assert_eq!(list_item.content_model(), ContentModel::Compound);
        assert_eq!(list_item.raw_context().as_ref(), "list_item");

        let mut li_blocks = list_item.child_blocks();

        assert_eq!(
            li_blocks.next().unwrap(),
            &Block::Simple(SimpleBlock {
                content: Content {
                    original: Span {
                        data: "blah",
                        line: 1,
                        col: 3,
                        offset: 2,
                    },
                    rendered: "blah",
                },
                source: Span {
                    data: "blah",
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
            })
        );
        assert!(li_blocks.next().is_none());

        assert!(list_item.title_source().is_none());
        assert!(list_item.title().is_none());
        assert!(list_item.anchor().is_none());
        assert!(list_item.anchor_reftext().is_none());
        assert!(list_item.attrlist().is_none());
        assert_eq!(list_item.substitution_group(), SubstitutionGroup::Normal);
        assert_eq!(
            list_item.span(),
            Span {
                data: "- blah",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert!(list_blocks.next().is_none());

        assert!(list.item.title_source().is_none());
        assert!(list.item.title().is_none());
        assert!(list.item.anchor().is_none());
        assert!(list.item.anchor_reftext().is_none());
        assert!(list.item.attrlist().is_none());

        assert_eq!(
            format!("{:#?}", list.item),
            "ListBlock {\n    kind: ListType::Unordered,\n    items: &[\n        Block::ListItem(\n            ListItem {\n                marker: ListItemMarker::Hyphen(\n                    Span {\n                        data: \"-\",\n                        line: 1,\n                        col: 1,\n                        offset: 0,\n                    },\n                ),\n                blocks: &[\n                    Block::Simple(\n                        SimpleBlock {\n                            content: Content {\n                                original: Span {\n                                    data: \"blah\",\n                                    line: 1,\n                                    col: 3,\n                                    offset: 2,\n                                },\n                                rendered: \"blah\",\n                            },\n                            source: Span {\n                                data: \"blah\",\n                                line: 1,\n                                col: 3,\n                                offset: 2,\n                            },\n                            style: SimpleBlockStyle::Paragraph,\n                            title_source: None,\n                            title: None,\n                            caption: None,\n                            number: None,\n                            anchor: None,\n                            anchor_reftext: None,\n                            attrlist: None,\n                        },\n                    ),\n                ],\n                source: Span {\n                    data: \"- blah\",\n                    line: 1,\n                    col: 1,\n                    offset: 0,\n                },\n                anchor: None,\n                anchor_reftext: None,\n                attrlist: None,\n                checkbox: None,\n                has_empty_principal_text: false,\n            },\n        ),\n    ],\n    source: Span {\n        data: \"- blah\",\n        line: 1,\n        col: 1,\n        offset: 0,\n    },\n    title_source: None,\n    title: None,\n    anchor: None,\n    anchor_reftext: None,\n    attrlist: None,\n    is_checklist: false,\n    is_bibliography: false,\n}"
        );

        assert_eq!(
            list.after,
            Span {
                data: "",
                line: 1,
                col: 7,
                offset: 6,
            }
        );
    }

    #[test]
    fn list_type_impl_debug() {
        assert_eq!(format!("{:#?}", ListType::Unordered), "ListType::Unordered");
        assert_eq!(format!("{:#?}", ListType::Ordered), "ListType::Ordered");

        assert_eq!(
            format!("{:#?}", ListType::Description),
            "ListType::Description"
        );

        assert_eq!(format!("{:#?}", ListType::Callout), "ListType::Callout");
    }

    #[test]
    fn callout_list() {
        // Parsed in isolation (no preceding verbatim block), so each item warns
        // that it has no matching callout.
        let (list, warnings) = list_parse_with_warnings("<1> First\n<2> Second\n");
        let list = list.unwrap();

        assert_eq!(list.item.kind(), ListType::Callout);
        assert_eq!(list.item.marker_style(), Some("arabic"));

        let items: Vec<_> = list.item.child_blocks().collect();
        assert_eq!(items.len(), 2);

        assert_eq!(
            items[0].child_blocks().next().unwrap().rendered_content(),
            Some("First")
        );
        assert_eq!(
            items[1].child_blocks().next().unwrap().rendered_content(),
            Some("Second")
        );

        let warning_types: Vec<_> = warnings.iter().map(|w| &w.kind).collect();
        assert_eq!(
            warning_types,
            vec![
                &WarningKind::NoCalloutFound { number: 1 },
                &WarningKind::NoCalloutFound { number: 2 },
            ]
        );
    }

    #[test]
    fn callout_list_auto_numbered() {
        // `<.>` markers form a single callout list.
        let (list, warnings) = list_parse_with_warnings("<.> First\n<.> Second\n<.> Third\n");
        let list = list.unwrap();

        assert_eq!(list.item.kind(), ListType::Callout);
        assert_eq!(list.item.child_blocks().count(), 3);

        // No preceding verbatim block defines these callouts.
        assert_eq!(warnings.len(), 3);
    }

    #[test]
    fn callout_list_marker_only_trailing_bracket_is_not_a_list() {
        // `1>` (trailing bracket only) is not a callout list marker.
        assert!(list_parse("1> Not a callout list item\n").is_none());
    }

    #[test]
    fn attrlist_doesnt_exit() {
        let list = list_parse("* Foo\n[loweralpha]\n. Boo\n* Blech").unwrap();

        assert_eq!(
            list.item,
            ListBlock {
                kind: ListType::Unordered,
                items: &[
                    Block::ListItem(ListItem {
                        marker: ListItemMarker::Asterisks(Span {
                            data: "*",
                            line: 1,
                            col: 1,
                            offset: 0,
                        },),
                        blocks: &[
                            Block::Simple(SimpleBlock {
                                content: Content {
                                    original: Span {
                                        data: "Foo",
                                        line: 1,
                                        col: 3,
                                        offset: 2,
                                    },
                                    rendered: "Foo",
                                },
                                source: Span {
                                    data: "Foo",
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
                            },),
                            Block::List(ListBlock {
                                kind: ListType::Ordered,
                                items: &[Block::ListItem(ListItem {
                                    marker: ListItemMarker::Dots(Span {
                                        data: ".",
                                        line: 3,
                                        col: 1,
                                        offset: 19,
                                    },),
                                    blocks: &[Block::Simple(SimpleBlock {
                                        content: Content {
                                            original: Span {
                                                data: "Boo",
                                                line: 3,
                                                col: 3,
                                                offset: 21,
                                            },
                                            rendered: "Boo",
                                        },
                                        source: Span {
                                            data: "Boo",
                                            line: 3,
                                            col: 3,
                                            offset: 21,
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
                                        data: ". Boo",
                                        line: 3,
                                        col: 1,
                                        offset: 19,
                                    },
                                    anchor: None,
                                    anchor_reftext: None,
                                    attrlist: None,
                                },),],
                                source: Span {
                                    data: "[loweralpha]\n. Boo",
                                    line: 2,
                                    col: 1,
                                    offset: 6,
                                },
                                title_source: None,
                                title: None,
                                anchor: None,
                                anchor_reftext: None,
                                attrlist: Some(Attrlist {
                                    attributes: &[ElementAttribute {
                                        name: None,
                                        value: "loweralpha",
                                        shorthand_items: &["loweralpha"],
                                    },],
                                    anchor: None,
                                    source: Span {
                                        data: "loweralpha",
                                        line: 2,
                                        col: 2,
                                        offset: 7,
                                    },
                                },),
                            },),
                        ],
                        source: Span {
                            data: "* Foo\n[loweralpha]\n. Boo",
                            line: 1,
                            col: 1,
                            offset: 0,
                        },
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    },),
                    Block::ListItem(ListItem {
                        marker: ListItemMarker::Asterisks(Span {
                            data: "*",
                            line: 4,
                            col: 1,
                            offset: 25,
                        },),
                        blocks: &[Block::Simple(SimpleBlock {
                            content: Content {
                                original: Span {
                                    data: "Blech",
                                    line: 4,
                                    col: 3,
                                    offset: 27,
                                },
                                rendered: "Blech",
                            },
                            source: Span {
                                data: "Blech",
                                line: 4,
                                col: 3,
                                offset: 27,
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
                            data: "* Blech",
                            line: 4,
                            col: 1,
                            offset: 25,
                        },
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    },),
                ],
                source: Span {
                    data: "* Foo\n[loweralpha]\n. Boo\n* Blech",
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
            list.after,
            Span {
                data: "",
                line: 4,
                col: 8,
                offset: 32,
            }
        );
    }

    #[test]
    fn metadata_merged_across_empty_lines_for_nested_list() {
        // Exercises the `if ext_anchor.is_none()` merge path in
        // ListItem::parse (circa line 283 of list_item.rs).
        let list = list_parse("* Foo\n[loweralpha]\n\n[[anchor]]\n. Boo\n* Blech").unwrap();

        assert_eq!(
            list.item,
            ListBlock {
                kind: ListType::Unordered,
                items: &[
                    Block::ListItem(ListItem {
                        marker: ListItemMarker::Asterisks(Span {
                            data: "*",
                            line: 1,
                            col: 1,
                            offset: 0,
                        },),
                        blocks: &[
                            Block::Simple(SimpleBlock {
                                content: Content {
                                    original: Span {
                                        data: "Foo",
                                        line: 1,
                                        col: 3,
                                        offset: 2,
                                    },
                                    rendered: "Foo",
                                },
                                source: Span {
                                    data: "Foo",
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
                            },),
                            Block::List(ListBlock {
                                kind: ListType::Ordered,
                                items: &[Block::ListItem(ListItem {
                                    marker: ListItemMarker::Dots(Span {
                                        data: ".",
                                        line: 5,
                                        col: 1,
                                        offset: 31,
                                    },),
                                    blocks: &[Block::Simple(SimpleBlock {
                                        content: Content {
                                            original: Span {
                                                data: "Boo",
                                                line: 5,
                                                col: 3,
                                                offset: 33,
                                            },
                                            rendered: "Boo",
                                        },
                                        source: Span {
                                            data: "Boo",
                                            line: 5,
                                            col: 3,
                                            offset: 33,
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
                                        data: ". Boo",
                                        line: 5,
                                        col: 1,
                                        offset: 31,
                                    },
                                    anchor: None,
                                    anchor_reftext: None,
                                    attrlist: None,
                                },),],
                                source: Span {
                                    data: "[loweralpha]\n\n[[anchor]]\n. Boo",
                                    line: 2,
                                    col: 1,
                                    offset: 6,
                                },
                                title_source: None,
                                title: None,
                                anchor: Some(Span {
                                    data: "anchor",
                                    line: 4,
                                    col: 3,
                                    offset: 22,
                                },),
                                anchor_reftext: None,
                                attrlist: Some(Attrlist {
                                    attributes: &[ElementAttribute {
                                        name: None,
                                        value: "loweralpha",
                                        shorthand_items: &["loweralpha"],
                                    },],
                                    anchor: None,
                                    source: Span {
                                        data: "loweralpha",
                                        line: 2,
                                        col: 2,
                                        offset: 7,
                                    },
                                },),
                            },),
                        ],
                        source: Span {
                            data: "* Foo\n[loweralpha]\n\n[[anchor]]\n. Boo",
                            line: 1,
                            col: 1,
                            offset: 0,
                        },
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    },),
                    Block::ListItem(ListItem {
                        marker: ListItemMarker::Asterisks(Span {
                            data: "*",
                            line: 6,
                            col: 1,
                            offset: 37,
                        },),
                        blocks: &[Block::Simple(SimpleBlock {
                            content: Content {
                                original: Span {
                                    data: "Blech",
                                    line: 6,
                                    col: 3,
                                    offset: 39,
                                },
                                rendered: "Blech",
                            },
                            source: Span {
                                data: "Blech",
                                line: 6,
                                col: 3,
                                offset: 39,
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
                            data: "* Blech",
                            line: 6,
                            col: 1,
                            offset: 37,
                        },
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    },),
                ],
                source: Span {
                    data: "* Foo\n[loweralpha]\n\n[[anchor]]\n. Boo\n* Blech",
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
    }

    #[test]
    fn parent_marker_after_metadata_separated_by_empty_lines() {
        // Exercises the parent_list_markers check in ListItem::parse
        // (circa line 308) where a list marker found after extending metadata
        // past empty lines matches a grandparent marker.
        //
        // Input: three nesting levels, then [[anchor]] + blank line + * marker.
        // The *** item should recognize * as a grandparent marker and break.
        let list =
            list_parse("* grandparent\n** parent\n*** nested\n[[anchor]]\n\n* back to grandparent")
                .unwrap();

        // Outer list has two * items.
        assert_eq!(list.item.child_blocks().count(), 2);
        assert_eq!(list.item.kind(), ListType::Unordered);

        let mut outer_items = list.item.child_blocks();

        // First outer item should contain a nested ** list.
        let first_outer = outer_items.next().unwrap();
        let first_outer_blocks: Vec<_> = first_outer.child_blocks().collect();
        assert_eq!(first_outer_blocks.len(), 2); // SimpleBlock + ListBlock

        // The nested ** list should have one item.
        let nested_list = &first_outer_blocks[1];
        assert_eq!(nested_list.child_blocks().count(), 1);

        // That ** item should contain a nested *** list.
        let parent_item = nested_list.child_blocks().next().unwrap();
        let parent_blocks: Vec<_> = parent_item.child_blocks().collect();
        assert_eq!(parent_blocks.len(), 2); // SimpleBlock + ListBlock

        // The *** list should have one item.
        let innermost_list = &parent_blocks[1];
        assert_eq!(innermost_list.child_blocks().count(), 1);

        // The *** item should have only its principal text.
        let innermost_item = innermost_list.child_blocks().next().unwrap();
        assert_eq!(innermost_item.child_blocks().count(), 1);

        // Second outer item is "back to grandparent".
        let second_outer = outer_items.next().unwrap();
        assert_eq!(second_outer.child_blocks().count(), 1);
        assert!(outer_items.next().is_none());
    }

    #[test]
    fn block_metadata_on_a_subsequent_item_is_captured() {
        // A block anchor and attribute list written directly before a later
        // item (no intervening blank line) keep the item in this list and
        // attach to it, rather than being dropped or splitting the list.
        let list = list_parse("* one\n[[second]]\n[.special]\n* two").unwrap();

        let items: Vec<_> = list.item.child_blocks().collect();
        assert_eq!(items.len(), 2);

        // The metadata attaches to the second item.
        assert_eq!(items[1].anchor().unwrap().data(), "second");
        assert_eq!(items[1].attrlist().unwrap().roles(), vec!["special"]);

        // The first item carries none of it.
        assert!(items[0].anchor().is_none());
        assert!(items[0].attrlist().is_none());
    }

    #[test]
    fn blank_line_before_metadata_starts_a_new_list() {
        // A blank line followed by block metadata ends the list; that metadata
        // decorates a new, separate list rather than the next item (matching
        // Asciidoctor).
        let doc = crate::Parser::default().parse("* one\n\n[[second]]\n* two");

        let lists: Vec<_> = doc
            .child_blocks()
            .filter(|b| b.raw_context().as_ref() == "list")
            .collect();
        assert_eq!(lists.len(), 2);

        // Each list holds a single item, and the blank-separated anchor
        // attaches to the second list.
        assert_eq!(lists[0].child_blocks().count(), 1);
        assert_eq!(lists[1].child_blocks().count(), 1);
        assert_eq!(lists[1].anchor().unwrap().data(), "second");
    }

    /// Returns the top-level blocks of `doc` as `(context, roles)` pairs.
    fn top_level_contexts_and_roles(doc: &crate::Document) -> Vec<(String, Vec<String>)> {
        doc.child_blocks()
            .map(|b| {
                (
                    b.raw_context().to_string(),
                    b.roles().iter().map(|r| r.to_string()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn blank_line_before_metadata_ends_nested_list_and_its_parent() {
        // The blank line is consumed by the nested item, but it still ends the
        // outer list as well: the attribute list decorates a new list rather
        // than becoming the role of a second outer item (matching Asciidoctor).
        let doc = crate::Parser::default().parse("* a\n** b\n\n[.r]\n* c");

        assert_eq!(
            top_level_contexts_and_roles(&doc),
            vec![
                ("list".to_owned(), vec![]),
                ("list".to_owned(), vec!["r".to_owned()]),
            ]
        );

        let lists: Vec<_> = doc.child_blocks().collect();
        assert_eq!(lists[0].child_blocks().count(), 1);
        assert_eq!(lists[1].child_blocks().count(), 1);

        // The same applies to a marker of the nested list's own level.
        let doc = crate::Parser::default().parse("* a\n** b\n\n[.r]\n** c");

        assert_eq!(
            top_level_contexts_and_roles(&doc),
            vec![
                ("list".to_owned(), vec![]),
                ("list".to_owned(), vec!["r".to_owned()]),
            ]
        );
    }

    #[test]
    fn blank_line_before_metadata_ends_list_after_empty_principal_text() {
        // Principal text that renders empty is still content, so the blank
        // line before the metadata ends the list as it would after any other
        // text (matching Asciidoctor).
        let doc = crate::Parser::default().parse("* a\n** {empty}\n\n[.r]\n** c");

        assert_eq!(
            top_level_contexts_and_roles(&doc),
            vec![
                ("list".to_owned(), vec![]),
                ("list".to_owned(), vec!["r".to_owned()]),
            ]
        );

        // The same holds at the top level, including for a description list.
        let doc = crate::Parser::default().parse("* {empty}\n\n[.r]\n* c");

        assert_eq!(
            top_level_contexts_and_roles(&doc),
            vec![
                ("list".to_owned(), vec![]),
                ("list".to_owned(), vec!["r".to_owned()]),
            ]
        );

        let doc = crate::Parser::default().parse("a:: {empty}\n\n[.r]\nb:: c");

        assert_eq!(
            top_level_contexts_and_roles(&doc),
            vec![
                ("list".to_owned(), vec![]),
                ("list".to_owned(), vec!["r".to_owned()]),
            ]
        );
    }

    #[test]
    fn blank_line_before_title_and_anchor_ends_deeply_nested_lists() {
        let doc = crate::Parser::default().parse("* a\n** b\n*** c\n\n[[anc]]\n.Title\n** d");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].raw_context().as_ref(), "list");
        assert_eq!(blocks[0].child_blocks().count(), 1);

        assert_eq!(blocks[1].raw_context().as_ref(), "list");
        assert_eq!(blocks[1].id(), Some("anc"));
        assert_eq!(blocks[1].title(), Some("Title"));
        assert_eq!(blocks[1].child_blocks().count(), 1);
    }

    #[test]
    fn blank_line_before_metadata_ends_nested_description_list() {
        let doc = crate::Parser::default().parse("a:: x\nb::: y\n\n[.r]\nc:: z");

        assert_eq!(
            top_level_contexts_and_roles(&doc),
            vec![
                ("list".to_owned(), vec![]),
                ("list".to_owned(), vec!["r".to_owned()]),
            ]
        );
    }

    #[test]
    fn blank_line_before_metadata_still_allows_ancestor_list_continuation() {
        // A detached continuation after a nested list still attaches to the
        // outer item; only block metadata ends the list.
        let doc = crate::Parser::default().parse("* a\n** b\n\n+\npara");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);

        let item = blocks[0].child_blocks().next().unwrap();
        let contexts: Vec<_> = item
            .child_blocks()
            .map(|b| b.raw_context().to_string())
            .collect();

        assert_eq!(contexts, vec!["paragraph", "list", "paragraph"]);
    }

    #[test]
    fn outer_description_list_keeps_blank_separated_attribute_list_before_list() {
        // An outermost description list keeps blank-separated attribute and
        // anchor lines that lead into a list which is not its own sibling: the
        // nested list ends and a new list starts in the same description
        // (matching Asciidoctor).
        let doc = crate::Parser::default().parse("a:: b\n* c\n\n[.r]\n* d");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "list");

        let items: Vec<_> = blocks[0].child_blocks().collect();
        assert_eq!(items.len(), 1);

        let item_blocks: Vec<_> = items[0].child_blocks().collect();
        assert_eq!(item_blocks.len(), 3);
        assert_eq!(item_blocks[0].raw_context().as_ref(), "paragraph");

        assert_eq!(item_blocks[1].raw_context().as_ref(), "list");
        assert!(item_blocks[1].roles().is_empty());
        assert_eq!(item_blocks[1].child_blocks().count(), 1);

        assert_eq!(item_blocks[2].raw_context().as_ref(), "list");
        assert_eq!(item_blocks[2].roles(), vec!["r"]);
        assert_eq!(item_blocks[2].child_blocks().count(), 1);

        // The same holds with no list nested above the metadata, and for an
        // anchor.
        let doc = crate::Parser::default().parse("a:: b\n\n[[x]]\n* d");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);

        let item_blocks: Vec<_> = blocks[0]
            .child_blocks()
            .next()
            .unwrap()
            .child_blocks()
            .collect();

        assert_eq!(item_blocks.len(), 2);
        assert_eq!(item_blocks[1].raw_context().as_ref(), "list");
        assert_eq!(item_blocks[1].id(), Some("x"));
    }

    #[test]
    fn outer_description_list_ends_at_blank_separated_title_or_sibling() {
        // A block title is not kept by the description list ...
        let doc = crate::Parser::default().parse("a:: b\n* c\n\n.T\n* d");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].raw_context().as_ref(), "list");
        assert_eq!(blocks[1].raw_context().as_ref(), "list");
        assert_eq!(blocks[1].title(), Some("T"));

        // ... and neither is an attribute list before one of its own siblings.
        let doc = crate::Parser::default().parse("a:: b\n* c\n\n[.r]\nd:: e");

        assert_eq!(
            top_level_contexts_and_roles(&doc),
            vec![
                ("list".to_owned(), vec![]),
                ("list".to_owned(), vec!["r".to_owned()]),
            ]
        );

        // An outer list of another type never keeps it.
        let doc = crate::Parser::default().parse("* a\nb:: c\n\n[.r]\n* d");

        assert_eq!(
            top_level_contexts_and_roles(&doc),
            vec![
                ("list".to_owned(), vec![]),
                ("list".to_owned(), vec!["r".to_owned()]),
            ]
        );
    }

    #[test]
    fn lines_starting_with_c_or_d_paren_are_a_paragraph_not_a_roman_list() {
        // Only `i`, `v`, and `x` (either case) spell a Roman-numeral marker,
        // so a prose enumeration reaching `c)` stays a paragraph.
        let doc = crate::Parser::default().parse("c) third option\nd) fourth option");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "paragraph");

        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn explicit_roman_list_ends_at_thirty_nine() {
        // Because `l` is not a marker letter, `xxxix)` (39) is the highest
        // numeral in standard form that an explicit marker can spell. This is
        // a deliberate match for Asciidoctor, which treats `xl)` as text.

        // With no blank line, the `xl)` line continues the text of item 39.
        let doc = crate::Parser::default().parse("xxxviii) a\nxxxix) b\nxl) c");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].raw_context().as_ref(), "list");

        let items: Vec<_> = blocks[0].child_blocks().collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].span().data(), "xxxix) b\nxl) c");

        assert!(doc.warnings().next().is_none());

        // After a blank line, the `xl)` line starts a paragraph instead.
        let doc = crate::Parser::default().parse("xxxviii) a\n\nxxxix) b\n\nxl) c");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].raw_context().as_ref(), "list");
        assert_eq!(blocks[0].child_blocks().count(), 2);
        assert_eq!(blocks[1].raw_context().as_ref(), "paragraph");
        assert_eq!(blocks[1].span().data(), "xl) c");

        assert!(doc.warnings().next().is_none());
    }

    #[test]
    fn marker_style_single_dot() {
        let list = list_parse(". Item one\n. Item two\n").unwrap();
        assert_eq!(list.item.marker_style(), Some("arabic"));
    }

    #[test]
    fn marker_style_double_dots() {
        let list = list_parse(".. Item a\n.. Item b\n").unwrap();
        assert_eq!(list.item.marker_style(), Some("loweralpha"));
    }

    #[test]
    fn marker_style_triple_dots() {
        let list = list_parse("... Item i\n... Item ii\n").unwrap();
        assert_eq!(list.item.marker_style(), Some("lowerroman"));
    }

    #[test]
    fn marker_style_four_dots() {
        let list = list_parse(".... Item A\n.... Item B\n").unwrap();
        assert_eq!(list.item.marker_style(), Some("upperalpha"));
    }

    #[test]
    fn marker_style_five_dots() {
        let list = list_parse("..... Item I\n..... Item II\n").unwrap();
        assert_eq!(list.item.marker_style(), Some("upperroman"));
    }

    #[test]
    fn marker_style_hyphen_returns_none() {
        let list = list_parse("- Item one\n- Item two\n").unwrap();
        assert_eq!(list.item.marker_style(), None);
    }

    #[test]
    fn marker_style_asterisk_returns_none() {
        let list = list_parse("* Item one\n* Item two\n").unwrap();
        assert_eq!(list.item.marker_style(), None);
    }

    mod resolved_style {
        use super::list_parse;
        use crate::{
            Parser,
            blocks::{Block, FindBlocks, IsBlock},
        };

        /// Parses `src`, then calls `check` with the first top-level list of
        /// its first section. Keeps the borrowed list within the
        /// document's scope.
        fn with_first_section_list(src: &str, check: impl FnOnce(&crate::blocks::ListBlock<'_>)) {
            let doc = Parser::default().parse(src);

            let Some(Block::Section(section)) = doc.child_blocks().next() else {
                panic!("expected a section");
            };

            let Some(Block::List(list)) = section.child_blocks().next() else {
                panic!("expected a list");
            };

            check(list);
        }

        #[test]
        fn none_for_a_plain_list() {
            let list = list_parse("* one\n* two").unwrap();
            assert_eq!(list.item.resolved_style(), None);
        }

        #[test]
        fn reflects_an_explicit_declared_style() {
            let list = list_parse("[loweralpha]\n. one\n. two").unwrap();
            assert_eq!(list.item.declared_style(), Some("loweralpha"));
            assert_eq!(list.item.resolved_style(), Some("loweralpha"));
        }

        #[test]
        fn explicit_bibliography_style() {
            let list = list_parse("[bibliography]\n* [[[a]]] An entry.").unwrap();
            assert!(list.item.is_bibliography());
            assert_eq!(list.item.declared_style(), Some("bibliography"));
            assert_eq!(list.item.resolved_style(), Some("bibliography"));
        }

        #[test]
        fn inherited_from_a_bibliography_section() {
            // A top-level unordered list with no declared style inherits the
            // section's `bibliography` style.
            with_first_section_list(
                "[bibliography]\n== References\n\n* [[[a]]] An entry.\n",
                |list| {
                    assert!(list.is_bibliography());
                    assert_eq!(list.declared_style(), None);
                    assert_eq!(list.resolved_style(), Some("bibliography"));
                },
            );
        }

        #[test]
        fn a_declared_style_suppresses_the_inherited_bibliography() {
            // A list that declares its own style keeps it and is not treated as
            // a bibliography, mirroring Asciidoctor's `!style`
            // guard: the section style is applied only when the
            // list has no style of its own.
            with_first_section_list(
                "[bibliography]\n== References\n\n[square]\n* An entry.\n",
                |list| {
                    assert!(!list.is_bibliography());
                    assert_eq!(list.declared_style(), Some("square"));
                    assert_eq!(list.resolved_style(), Some("square"));
                },
            );
        }
    }

    #[test]
    fn marker_with_no_content() {
        // Exercises the `break` in `parse_inside_list` when
        // `ListItemMarker::parse` succeeds but `ListItem::parse`
        // returns `None` (marker present, no content after it).
        assert!(list_parse("- ").is_none());
        assert!(list_parse("* ").is_none());
        assert!(list_parse(". ").is_none());
    }

    #[test]
    fn title_after_continuation_survives_one_blank_line() {
        // As in Asciidoctor, a single blank line between a block title and the
        // block it decorates doesn't end a list continuation, so the title
        // stays on the continuation paragraph.
        let list = list_parse("* item one\n+\n.Title\n\nsecond paragraph").unwrap();

        let mut items = list.item.child_blocks();
        let item = items.next().unwrap();
        assert!(items.next().is_none());

        let blocks: Vec<_> = item
            .child_blocks()
            .map(|b| (b.title(), b.rendered_content()))
            .collect();

        assert_eq!(
            blocks,
            vec![
                (None, Some("item one")),
                (Some("Title"), Some("second paragraph"))
            ]
        );
    }

    #[test]
    fn orphaned_title_after_continuation_is_discarded() {
        // Two blank lines, though, detach the paragraph below from the list
        // item. The title is left without a block and is discarded.
        let doc = crate::Parser::default().parse("* item one\n+\n.Title\n\n\nsecond paragraph");

        let top: Vec<_> = doc
            .child_blocks()
            .map(|b| (b.raw_context().to_string(), b.title()))
            .collect();

        assert_eq!(
            top,
            vec![("list".to_owned(), None), ("paragraph".to_owned(), None)]
        );

        let item = doc
            .child_blocks()
            .next()
            .unwrap()
            .child_blocks()
            .next()
            .unwrap();
        assert_eq!(item.child_blocks().count(), 1);
    }

    #[test]
    fn block_list_enum_case() {
        let mut parser = crate::Parser::default();

        let mi = crate::blocks::Block::parse(crate::Span::new("- blah"), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap();

        assert!(matches!(mi.item, crate::blocks::Block::List(_)));

        assert_eq!(mi.item.content_model(), ContentModel::Compound);
        assert!(mi.item.rendered_content().is_none());
        assert_eq!(mi.item.raw_context().as_ref(), "list");
        assert_eq!(mi.item.child_blocks().count(), 1);
        assert!(mi.item.title_source().is_none());
        assert!(mi.item.title().is_none());
        assert!(mi.item.anchor().is_none());
        assert!(mi.item.anchor_reftext().is_none());
        assert!(mi.item.attrlist().is_none());
        assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);

        assert_eq!(
            mi.item.span(),
            Span {
                data: "- blah",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        let debug_str = format!("{:?}", mi.item);
        assert!(debug_str.starts_with("Block::List("));
    }

    mod start {
        use super::list_parse;
        use crate::blocks::ListType;

        #[test]
        fn unordered_list_has_no_start() {
            let mi = list_parse("* one\n* two").unwrap();
            assert_eq!(mi.item.kind(), ListType::Unordered);
            assert_eq!(mi.item.start(), None);
        }

        #[test]
        fn implicit_ordered_marker_has_no_start() {
            // Implicit `.` markers with no `[start]` attribute default to 1,
            // reported as `None`.
            let mi = list_parse(". one\n. two").unwrap();
            assert_eq!(mi.item.kind(), ListType::Ordered);
            assert_eq!(mi.item.start(), None);
        }

        #[test]
        fn explicit_arabic_first_marker_sets_start() {
            let mi = list_parse("7. one\n8. two").unwrap();
            assert_eq!(mi.item.kind(), ListType::Ordered);
            assert_eq!(mi.item.start(), Some(7));
        }

        #[test]
        fn explicit_alpha_first_marker_sets_start() {
            // `c.` is the third letter, so the list starts at 3.
            let mi = list_parse("c. one\nd. two").unwrap();
            assert_eq!(mi.item.start(), Some(3));
        }

        #[test]
        fn explicit_ordinal_one_marker_defaults_to_none() {
            // An explicit ordinal-1 marker resolves to the default start of 1,
            // which a converter renders as a bare `<ol>`, so `start()` is
            // `None` rather than `Some(1)`.
            assert_eq!(list_parse("1. one\n2. two").unwrap().item.start(), None);
            assert_eq!(list_parse("a. one\nb. two").unwrap().item.start(), None);
        }

        #[test]
        fn start_attribute_takes_precedence() {
            let mi = list_parse("[start=5]\n. one\n. two").unwrap();
            assert_eq!(mi.item.kind(), ListType::Ordered);
            assert_eq!(mi.item.start(), Some(5));
        }

        #[test]
        fn start_attribute_of_one_is_none() {
            // `[start=1]` is the default too, so it is also reported as `None`.
            let mi = list_parse("[start=1]\n. one\n. two").unwrap();
            assert_eq!(mi.item.start(), None);
        }

        #[test]
        fn start_attribute_overrides_first_marker() {
            let mi = list_parse("[start=5]\n7. one\n8. two").unwrap();
            assert_eq!(mi.item.start(), Some(5));
        }

        #[test]
        fn non_numeric_start_attribute_falls_back_to_marker() {
            let mi = list_parse("[start=abc]\n7. one\n8. two").unwrap();
            assert_eq!(mi.item.start(), Some(7));
        }
    }

    mod has_empty_principal_text {
        use crate::{
            Document,
            blocks::{Block, FindBlocks, ListItem},
        };

        /// Returns the child list items of the first (list) block in `doc`.
        fn items<'a>(doc: &'a Document) -> Vec<&'a ListItem<'a>> {
            let Some(Block::List(list)) = doc.child_blocks().next() else {
                panic!("expected a list block");
            };

            list.child_blocks()
                .map(|item| item.as_list_item().unwrap())
                .collect()
        }

        #[test]
        fn empty_principal_with_continuation_keeps_attached_block() {
            // An empty (`{empty}`) principal followed by a
            // continuation-attached listing: the principal-text
            // node is dropped, so the listing is the item's only
            // child block, but the item records the empty principal
            // text so a renderer knows the listing is an attached block (and
            // can emit the empty principal paragraph ahead of it).
            let doc = crate::Parser::default().parse(". {empty}\n+\n----\nprint(\"one\")\n----\n");
            let items = items(&doc);

            assert_eq!(items.len(), 1);
            assert!(items[0].has_empty_principal_text());

            let mut children = items[0].child_blocks();
            assert!(matches!(children.next(), Some(Block::RawDelimited(_))));
            assert!(children.next().is_none());
        }

        #[test]
        fn bare_empty_principal_has_no_child_blocks() {
            // An empty principal with no attached block: the flag is still set,
            // and the item has no child blocks at all.
            let doc = crate::Parser::default().parse(". {empty}\n. second\n");
            let items = items(&doc);

            assert_eq!(items.len(), 2);
            assert!(items[0].has_empty_principal_text());
            assert_eq!(items[0].child_blocks().count(), 0);

            // The second item has ordinary principal text, so the flag is
            // clear.
            assert!(!items[1].has_empty_principal_text());
        }

        #[test]
        fn non_empty_principal_with_continuation_is_not_flagged() {
            // The contrasting case from the issue: with non-empty principal
            // text, the principal is the first child block and the
            // flag is clear.
            let doc = crate::Parser::default().parse(". text\n+\n----\nprint(\"one\")\n----\n");
            let items = items(&doc);

            assert_eq!(items.len(), 1);
            assert!(!items[0].has_empty_principal_text());

            let mut children = items[0].child_blocks();
            assert!(matches!(children.next(), Some(Block::Simple(_))));
            assert!(matches!(children.next(), Some(Block::RawDelimited(_))));
            assert!(children.next().is_none());
        }
    }

    /// After a nested list and a blank line, a marker that isn't used in the
    /// hierarchy yet starts a list that is nested in the last item. (Issue
    /// #1420)
    mod new_list_after_nested_list {
        use crate::tests::prelude::*;

        #[test]
        fn description_list() {
            let doc = Parser::default().parse("* a\n** b\n\nTerm:: Definition");

            assert_css(&doc, "ul", 2);
            assert_css(&doc, "li", 2);
            assert_xpath(&doc, "//ul/li//ul/li//dl/dt[text()=\"Term\"]", 1);
            assert_xpath(&doc, "//ul/li//ul/li//dl/dd/p[text()=\"Definition\"]", 1);
        }

        #[test]
        fn ordered_list() {
            let doc = Parser::default().parse("* a\n** b\n\n. c\n. d");

            assert_css(&doc, "ul > li", 2);
            assert_xpath(&doc, "//ul/li//ul/li//ol/li", 2);
        }

        #[test]
        fn unordered_list_in_ordered_list() {
            let doc = Parser::default().parse(". a\n.. b\n\n* c");

            assert_css(&doc, "ol > li", 2);
            assert_xpath(&doc, "//ol/li//ol/li//ul/li", 1);
        }

        #[test]
        fn several_blank_lines() {
            let doc = Parser::default().parse("* a\n** b\n\n\n\n. c");

            assert_css(&doc, "ul > li", 2);
            assert_xpath(&doc, "//ul/li//ul/li//ol/li", 1);
        }

        #[test]
        fn outer_lists_resume() {
            // The markers that are already in use still belong to their lists.
            let doc = Parser::default().parse("* a\n** b\n\n. c\n\n** d\n* e");

            assert_xpath(&doc, "//ul/li//ul/li//ol/li", 1);
            assert_xpath(&doc, "//ul/li//ul/li", 2);
            assert_css(&doc, "ul > li", 4);
        }

        #[test]
        fn block_title_starts_separate_list() {
            // A title after the blank line decorates a new list, which is not
            // nested in the item.
            let doc = Parser::default().parse("* a\n** b\n\n.Title\n. c");

            assert_css(&doc, "ul > li", 2);
            assert_css(&doc, "ul ol", 0);
            assert_css(&doc, ".olist > .title", 1);
            assert_css(&doc, "ol > li", 1);
        }

        #[test]
        fn block_attributes_start_separate_list() {
            let doc = Parser::default().parse("* a\n** b\n\n[start=3]\n. c");

            assert_css(&doc, "ul > li", 2);
            assert_css(&doc, "ul ol", 0);
            assert_css(&doc, "ol > li", 1);
        }

        #[test]
        fn marker_without_text_keeps_earlier_lists() {
            // A marker with no text after it doesn't start a list, so it
            // becomes a paragraph that follows the lists.
            let doc = Parser::default().parse("* a\n** b\n\n. ");

            assert_xpath(&doc, "//ul/li/p[text()=\"a\"]", 1);
            assert_xpath(&doc, "//ul/li//ul/li/p[text()=\"b\"]", 1);
            assert_css(&doc, "ol", 0);
            assert_css(&doc, "li .paragraph", 0);
            assert_xpath(&doc, "//*[@class=\"paragraph\"]/p[text()=\".\"]", 1);
        }

        #[test]
        fn marker_without_text_then_more_items() {
            let doc = Parser::default().parse("* a\n** b\n\n. \n\n** c");

            assert_css(&doc, "ul", 3);
            assert_css(&doc, "ul > li", 3);
            assert_css(&doc, "ol", 0);
            assert_css(&doc, "li .paragraph", 0);
            assert_xpath(&doc, "//*[@class=\"paragraph\"]/p[text()=\".\"]", 1);
        }

        #[test]
        fn marker_without_text_after_separated_metadata() {
            // The same applies if block metadata and a blank line come before
            // the marker.
            let doc = Parser::default().parse("* a\n[square]\n\n. ");

            assert_xpath(&doc, "//ul/li/p[text()=\"a\"]", 1);
            assert_css(&doc, "ol", 0);
            assert_xpath(&doc, "//li//p[text()=\".\"]", 0);
            assert_xpath(&doc, "//p[text()=\".\"]", 1);
        }
    }

    /// A list registers its ID with the catalog, as Asciidoctor does, once its
    /// items are parsed. (Cross references to such lists are tested
    /// end-to-end in `tests::asciidoctor_rb::links_test::list_ids`.)
    mod catalog_registration {
        use crate::{document::RefType, tests::prelude::*};

        /// The registered reference text of `id`, which must be registered
        /// as an anchor with no signifier: a list has no caption or number.
        fn reftext<'a>(doc: &'a crate::Document, id: &str) -> Option<&'a str> {
            let entry = doc.catalog().entry(id).unwrap();
            assert_eq!(entry.ref_type, RefType::Anchor, "{id}");
            assert_eq!(entry.signifier, None, "{id}");
            entry.reftext.as_deref()
        }

        #[test]
        fn top_level_list() {
            let doc = Parser::default().parse(
                "[#ul1]\n* one\n\n[[ol1,Ordered *List*]]\n. one\n\n[#dl1,reftext=\"Terms\"]\nterm:: def\n\n[#tl1]\n.My *list*\n* one\n",
            );

            assert_eq!(reftext(&doc, "ul1"), None);
            assert_eq!(reftext(&doc, "ol1"), Some("Ordered <strong>List</strong>"));
            assert_eq!(reftext(&doc, "dl1"), Some("Terms"));
            assert_eq!(reftext(&doc, "tl1"), Some("My <strong>list</strong>"));

            assert!(doc.warnings().next().is_none());
        }

        #[test]
        fn nested_list() {
            // The second nested list's metadata is separated from it by a
            // blank line, which `ListItem::parse` reads on its own path.
            let doc = Parser::default().parse("* a\n[[n1,N1]]\n** b\n* c\n[[n2,N2]]\n\n** d\n");

            assert_eq!(reftext(&doc, "n1"), Some("N1"));
            assert_eq!(reftext(&doc, "n2"), Some("N2"));

            assert!(doc.warnings().next().is_none());
        }

        #[test]
        fn registered_after_its_items() {
            // The item's leading anchor is registered first, so the list's ID
            // is the duplicate.
            let doc = Parser::default().parse("[#x,reftext=List]\n* [[x,Item]]a\n");

            assert_eq!(reftext(&doc, "x"), Some("Item"));

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings[0].kind,
                WarningKind::DuplicateId { id: "x".to_owned() }
            );
            assert_eq!(warnings[0].location.line(), 1);

            // Likewise a list nested in a nested list, on each of the two
            // paths that read a nested list.
            for src in [
                "* a\n[#y,reftext=Outer]\n** b\n[#y,reftext=Inner]\n*** c\n",
                "* a\n[#y,reftext=Outer]\n\n** b\n[#y,reftext=Inner]\n\n*** c\n",
            ] {
                let doc = Parser::default().parse(src);

                assert_eq!(reftext(&doc, "y"), Some("Inner"), "{src:?}");

                let warnings: Vec<_> = doc.warnings().collect();
                assert_eq!(warnings.len(), 1, "{src:?}");
                assert_eq!(
                    warnings[0].kind,
                    WarningKind::DuplicateId { id: "y".to_owned() },
                    "{src:?}"
                );
                assert_eq!(warnings[0].location.line(), 2, "{src:?}");
            }
        }
    }

    /// Inside another list, a description-list term with no text keeps the
    /// content that follows it.
    mod nested_term_without_text {
        use crate::tests::prelude::*;

        #[test]
        fn sibling_term() {
            // Both terms belong to the same list and share one description.
            let doc = Parser::default().parse("* a\nx::\ny:: d");

            assert_css(&doc, "dl", 1);
            assert_xpath(&doc, "//ul/li//dl/dt", 2);
            assert_xpath(&doc, "//ul/li//dl/dd/p[text()=\"d\"]", 1);
        }

        #[test]
        fn list_with_block_attributes() {
            let doc = Parser::default().parse("* a\nx::\n\n[square]\n** b");

            assert_css(&doc, "ul", 2);
            assert_xpath(&doc, "//ul/li//dl/dd//ul/li/p[text()=\"b\"]", 1);
        }

        #[test]
        fn list_with_anchor() {
            let doc = Parser::default().parse("* a\nx::\n[[anc]]\n** b");

            assert_css(&doc, "ul", 2);
            assert_xpath(&doc, "//ul/li//dl/dd//ul/li/p[text()=\"b\"]", 1);
        }
    }
}
