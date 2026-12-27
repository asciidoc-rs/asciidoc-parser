use std::{ops::Range, sync::Arc};

use self_cell::self_cell;

use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        Block, ChildBlocks, CommonMetadata, CompoundDelimitedBlock, ContentModel, IsBlock,
        IsBlockSealed, ListItemMarker, RawDelimitedBlock, SimpleBlock, TableBlock,
        is_paragraph_style,
        metadata::BlockMetadata,
        parse_utils::{normalize_line_endings, parse_blocks_until},
        simple::{interrupts_paragraph, is_comment_line},
    },
    content::{Content, OwnedContent, SubstitutionGroup},
    document::title_refs::ResolvedTitles,
    inlines::InlineNode,
    internal::debug::DebugSliceReference,
    parser::{InlineRenderer, ReferenceResolver, ReferenceWarnings},
    span::{MatchedItem, SpanCursor},
    strings::CowStr,
    warnings::{MatchAndWarnings, Warning, WarningKind},
};

self_cell! {
    /// A Markdown-style blockquote's nested blocks, which borrow the owned
    /// (`>`-stripped) source the block carries.
    pub struct OwnedQuoteBlocks {
        owner: String,

        #[covariant]
        dependent: OwnedQuoteBlocksInner,
    }

    impl {Debug, Eq, Hash, PartialEq}
}

/// The parsed blocks of an [`OwnedQuoteBlocks`], borrowing its owned source.
#[derive(Debug, Eq, PartialEq)]
struct OwnedQuoteBlocksInner<'src> {
    blocks: Vec<Block<'src>>,
}

/// A blockquote's attribution or citation: its rendered text and the inline
/// tree that text is the rendered form of.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum AttributionText<'src> {
    /// Text from an attribution line (`-- …`), which is a contiguous slice of
    /// the document source, so its tree carries document-relative spans.
    ///
    /// Boxed so that the (rarely present) attribution and citation do not
    /// widen every [`Block`].
    Line(Box<Content<'src>>),

    /// A value from the block's attribute list. The value is not necessarily a
    /// contiguous slice of the source (a single-quoted value has its escaped
    /// quotes removed), so the content owns its text.
    Attribute(Arc<OwnedContent>),
}

impl AttributionText<'_> {
    fn content(&self) -> &Content<'_> {
        match self {
            Self::Line(content) => content,
            Self::Attribute(owned) => owned.content(),
        }
    }
}

/// Distinguishes the two block types that share the blockquote syntax.
///
/// Prose excerpts and quotes use the [`Quote`](Self::Quote) type, which does
/// not preserve line breaks. Verses (e.g., poems or song lyrics) use the
/// [`Verse`](Self::Verse) type, which preserves line breaks in the output.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub enum QuoteBlockType {
    /// A prose excerpt or quote. Line breaks are not preserved.
    Quote,

    /// A verse (e.g., a poem or song lyric). Line breaks are preserved.
    Verse,
}

impl QuoteBlockType {
    /// Returns the canonical lowercase name for this type (e.g., `quote`).
    ///
    /// This is the block's context and the basis for its CSS class
    /// (`quoteblock` or `verseblock`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quote => "quote",
            Self::Verse => "verse",
        }
    }
}

impl std::fmt::Debug for QuoteBlockType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Quote => write!(f, "QuoteBlockType::Quote"),
            Self::Verse => write!(f, "QuoteBlockType::Verse"),
        }
    }
}

/// A blockquote: a quote, prose excerpt, or verse, optionally attributed to a
/// person and a source citation.
///
/// A blockquote can be written in several ways, all of which produce this
/// block:
///
/// * A **delimited block** bounded by lines of four underscores (`____`),
///   optionally with a `[quote,…]` or `[verse,…]` attribute list. A `quote`
///   block has the [`Compound`](ContentModel::Compound) content model (it
///   contains other blocks); a `verse` block has the
///   [`Simple`](ContentModel::Simple) content model and preserves its line
///   breaks.
/// * A **styled paragraph** introduced by a `[quote,…]` or `[verse,…]`
///   attribute list. This produces the [`Simple`](ContentModel::Simple) content
///   model.
/// * A **quoted paragraph**: a paragraph wrapped in double quotes and followed
///   by an attribution line introduced by two hyphens (`-- …`). This produces a
///   `quote` block with the [`Simple`](ContentModel::Simple) content model.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct QuoteBlock<'src> {
    kind: QuoteBlockType,
    content_model: ContentModel,
    content: Option<Content<'src>>,
    blocks: Vec<Block<'src>>,
    markdown_blocks: Option<Arc<OwnedQuoteBlocks>>,
    attribution: Option<AttributionText<'src>>,
    citetitle: Option<AttributionText<'src>>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,

    /// The substitution group applied to `content` when it was parsed, or
    /// [`Normal`](SubstitutionGroup::Normal) if this block has no content of
    /// its own (it contains other blocks).
    substitution_group: SubstitutionGroup,
}

impl<'src> QuoteBlock<'src> {
    /// Returns a document-order iterator over this block's direct child blocks.
    ///
    /// This reaches the children of a Markdown-style blockquote too (which
    /// borrow the block's own owned source rather than the document source).
    /// For the full subtree, or to search from a [`Block`] or [`Document`], use
    /// [`FindBlocks`](crate::blocks::FindBlocks).
    ///
    /// [`Document`]: crate::Document
    pub fn child_blocks(&self) -> ChildBlocks<'_, '_> {
        ChildBlocks::from_slice(self.blocks())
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

    /// Parse a blockquote, if the given metadata and content describe one.
    ///
    /// Returns `None` (without consuming the block) when the content is not a
    /// blockquote, so that the caller can fall through to other block parsers.
    ///
    /// `parent_list_markers` is given if the block is inside a list item, in
    /// which case `is_continuation` tells whether it was attached by a `+`
    /// continuation.
    pub(crate) fn parse(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
        is_continuation: bool,
    ) -> Option<MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>>> {
        let style = metadata.attrlist.as_ref().and_then(|a| a.block_style());
        let styled_type = match style {
            Some("quote") => Some(QuoteBlockType::Quote),
            Some("verse") => Some(QuoteBlockType::Verse),
            _ => None,
        };

        let first_line = metadata.block_start.take_normalized_line().item;
        let is_quote_delimiter = is_quote_verse_delimiter(&first_line);

        // A `[quote]` or `[verse]` style masquerades over a quote-delimited
        // block, an open block, or a paragraph.
        if let Some(kind) = styled_type {
            if is_quote_delimiter {
                return Some(Self::parse_delimited(metadata, parser, kind));
            }

            // A `[quote]`/`[verse]` style also masquerades over an open block
            // (`--`): the open delimiter adopts the quote/verse context. This
            // is unique to the open block — every other structural
            // container (below) keeps its own context and ignores
            // the style.
            if first_line.data() == "--" {
                return Some(Self::parse_delimited(metadata, parser, kind));
            }

            // The style is set on some other structural container (example,
            // sidebar, listing, literal, passthrough, table). That container
            // keeps its own context and the style is ignored, so this is not a
            // blockquote.
            if RawDelimitedBlock::is_valid_delimiter(&first_line)
                || CompoundDelimitedBlock::is_valid_delimiter(&first_line)
                || TableBlock::is_table_delimiter(&first_line)
            {
                return None;
            }

            return Self::parse_styled_paragraph(
                metadata,
                parser,
                kind,
                parent_list_markers,
                is_continuation,
            );
        }

        // A bare quote-delimited block (no `[quote]`/`[verse]` style) is a
        // quote block. Any other style on it (e.g. an admonition label)
        // is ignored.
        if is_quote_delimiter {
            return Some(Self::parse_delimited(
                metadata,
                parser,
                QuoteBlockType::Quote,
            ));
        }

        // The Markdown-style and quoted-paragraph forms below apply only to
        // an unstyled paragraph. As in Asciidoctor, a paragraph style other
        // than `normal` (`[example]` above `> x`) applies to the raw text
        // instead, while a style it does not recognize is reset.
        if style.is_some_and(|style| style != "normal" && is_paragraph_style(style)) {
            return None;
        }

        // A Markdown-style blockquote, introduced by a `>` marker.
        if first_line.data().starts_with('>') {
            return Self::parse_markdown(metadata, parser, parent_list_markers);
        }

        // A quoted paragraph: text wrapped in double quotes followed by a `-- `
        // attribution line.
        Self::parse_quoted_paragraph(metadata, parser, parent_list_markers)
    }

    /// Parse a quote- or verse-delimited block (bounded by `____` lines).
    fn parse_delimited(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        kind: QuoteBlockType,
    ) -> MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>> {
        let delimiter = metadata.block_start.take_normalized_line();

        let mut next = delimiter.after;
        let (closing_delimiter, after) = loop {
            if next.is_empty() {
                break (next, next);
            }

            let line = next.take_normalized_line();
            if line.item.data() == delimiter.item.data() {
                break (line.item, line.after);
            }
            next = line.after;
        };

        let inside_delimiters = delimiter.after.trim_remainder(closing_delimiter);

        let (attribution, citetitle) = extract_attribution(metadata.attrlist.as_ref());

        let (content_model, content, substitution_group, blocks, mut warnings) = match kind {
            // A quote block contains other blocks.
            QuoteBlockType::Quote => {
                // A `== …` line inside the quote block is literal content, not
                // a section heading; suppress section
                // recognition for the nested parse (saved and
                // restored to compose with outer contexts).
                let previously_in_delimited_block = parser.in_delimited_block;
                parser.in_delimited_block = true;

                let maw_blocks = parse_blocks_until(inside_delimiters, |_, _| false, parser);

                parser.in_delimited_block = previously_in_delimited_block;
                (
                    ContentModel::Compound,
                    None,
                    SubstitutionGroup::Normal,
                    maw_blocks.item.item,
                    maw_blocks.warnings,
                )
            }

            // A verse block preserves its content verbatim (line breaks
            // included), with normal substitutions applied unless the block's
            // `subs` attribute says otherwise.
            QuoteBlockType::Verse => {
                let (content, substitution_group) =
                    render_verbatim(inside_delimiters, metadata.attrlist.as_ref(), parser);
                (
                    ContentModel::Simple,
                    Some(content),
                    substitution_group,
                    vec![],
                    vec![],
                )
            }
        };

        let source = metadata
            .source
            .trim_remainder(closing_delimiter.discard_all())
            .trim_trailing_whitespace();

        if closing_delimiter.is_empty() {
            warnings.insert(
                0,
                Warning::new(delimiter.item, WarningKind::UnterminatedDelimitedBlock),
            );
        }

        MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    kind,
                    content_model,
                    content,
                    blocks,
                    markdown_blocks: None,
                    attribution,
                    citetitle,
                    source,
                    meta: CommonMetadata::from_metadata(metadata),
                    substitution_group,
                },
                after,
            }),
            warnings,
        }
    }

    /// Parse a `[quote,…]` or `[verse,…]` styled paragraph.
    fn parse_styled_paragraph(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        kind: QuoteBlockType,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
        is_continuation: bool,
    ) -> Option<MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>>> {
        // The paragraph text is read as a simple block. The `quote`/`verse`
        // block style is not one of the verbatim styles, so the content is
        // parsed as a normal paragraph (normal substitutions, line breaks
        // preserved in the rendered text).
        let inner =
            SimpleBlock::parse_in_context(metadata, parser, parent_list_markers, is_continuation)?;

        let (attribution, citetitle) = extract_attribution(metadata.attrlist.as_ref());

        let source = metadata
            .source
            .trim_remainder(inner.after)
            .trim_trailing_whitespace();

        Some(MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    kind,
                    content_model: ContentModel::Simple,
                    content: Some(inner.item.content().clone()),
                    blocks: vec![],
                    markdown_blocks: None,
                    attribution,
                    citetitle,
                    source,
                    meta: CommonMetadata::from_metadata(metadata),
                    substitution_group: inner.item.substitution_group(),
                },
                after: inner.after,
            }),
            warnings: vec![],
        })
    }

    /// Parse a quoted paragraph: text wrapped in double quotes followed by a
    /// `-- ` attribution line.
    ///
    /// Returns `None` if the content does not match this shape.
    fn parse_quoted_paragraph(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
    ) -> Option<MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>>> {
        // A quoted paragraph must begin with a double quote. Test that on the
        // block's first byte *before* scanning the whole paragraph.
        // `read_paragraph_after` (below) walks every line up to the next
        // blank line, so testing the first byte here avoids that scan
        // for the common non-quoted paragraph: without it, a long run
        // of non-blank lines that never forms a quoted paragraph is
        // rescanned in full for every block, making the parse O(n²) on
        // pathological input (e.g. thousands of consecutive delimiter
        // lines with no blank line between them). `read_paragraph_after`
        // starts at `block_start`, so a paragraph beginning with `"`
        // shares this first byte — testing it here loses nothing.
        if !metadata.block_start.data().starts_with('"') {
            return None;
        }

        // The paragraph extends to the first blank line or the start of another
        // block.
        let after = read_paragraph_after(metadata.block_start, parser, parent_list_markers);
        let para = metadata.block_start.trim_remainder(after);
        let (inner, attribution_range) = split_quoted_paragraph(para.data())?;

        // The quoted text, with the surrounding quotes removed, becomes the
        // blockquote content. Build a span that points just past the opening
        // quote so source positions stay meaningful.
        let inner_span = para.slice(1..1 + inner.len());

        // The block's own attribute list governs the content's substitutions:
        // a `subs` attribute replaces or adjusts the normal group, and the
        // `hardbreaks` option keeps its line breaks. (The attribution line
        // below always gets the normal substitutions, as in Asciidoctor,
        // which substitutes it before the block's own `subs` are resolved.)
        let attrlist = metadata.attrlist.as_ref();
        let mut content = Content::from_filtered_lines(inner_span, &quoted_lines(inner));
        let substitution_group = SubstitutionGroup::Normal
            .override_via_attrlist(attrlist, Some(parser))
            .without_unused_callouts(&content.rendered);
        substitution_group.apply(&mut content, parser, attrlist);

        // The attribution line provides the attribution and (optional)
        // citation.
        let (attribution, citetitle) =
            split_attribution_line(trim_span(para.slice(attribution_range)), parser);

        let source = metadata
            .source
            .trim_remainder(after)
            .trim_trailing_whitespace();

        Some(MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    kind: QuoteBlockType::Quote,
                    content_model: ContentModel::Simple,
                    content: Some(content),
                    blocks: vec![],
                    markdown_blocks: None,
                    attribution,
                    citetitle,
                    source,
                    meta: CommonMetadata::from_metadata(metadata),
                    substitution_group,
                },
                after: discard_empty_lines_outside_list(after, parent_list_markers),
            }),
            warnings: vec![],
        })
    }

    /// Parse a Markdown-style blockquote: a run of lines introduced by a `>`
    /// marker.
    ///
    /// Returns `None` when the content is not a Markdown-style blockquote,
    /// including the case where it is a description list (which takes
    /// precedence, since the `>` marker is a valid description-list term
    /// prefix).
    fn parse_markdown(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
    ) -> Option<MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>>> {
        let first_line = metadata.block_start.take_normalized_line().item;

        // The first line must begin the Markdown blockquote: a `>` followed by
        // a space. A `>` immediately followed by other text (e.g. `>foo`) is
        // not a blockquote, and nor (as in Asciidoctor) is a bare `>`, which
        // only later lines may use for a blank line.
        if !is_markdown_marker_line(first_line.data()) {
            return None;
        }

        // A description list takes precedence over a Markdown-style blockquote:
        // the `>` marker is a valid prefix for a description-list term, so a
        // line like `> term:: def` is a description list, not a blockquote.
        if let Some(MatchedItem {
            item: ListItemMarker::DefinedTerm { .. },
            ..
        }) = ListItemMarker::parse(metadata.block_start, parser)
        {
            return None;
        }

        // The blockquote spans the paragraph, which extends to the first blank
        // line or the start of another block. Within it, each line's `>` marker
        // is stripped (a bare `>` becomes a blank line); a line with no marker
        // is a lazy continuation and is kept as-is.
        let after = read_paragraph_after(metadata.block_start, parser, parent_list_markers);
        let chunk = metadata.block_start.trim_remainder(after);

        //
        // Each line is kept as a span of the document source (a stripped marker
        // only shortens it from the front), so an attribution line's tree can
        // carry document-relative spans.
        //
        // The lines are sliced in order through a forward-only cursor: slicing
        // each from the start of `chunk` would rescan every line before it,
        // making a long blockquote quadratic to parse.
        let mut cursor = SpanCursor::new(chunk);
        let mut line_start = 0;
        //
        // A comment line (with no marker) is dropped, as Asciidoctor drops it
        // while reading the paragraph, so it does not hide an attribution line
        // above it.
        let mut lines: Vec<Span<'src>> = chunk
            .data()
            .split('\n')
            .filter_map(|line| {
                let line_end = line_start + line.len() + 1;

                // The carriage return of a CRLF line ending is not part of the
                // line, as Asciidoctor's reader strips it.
                let line = line.strip_suffix('\r').unwrap_or(line);
                let line_span = cursor.slice(line_start..line_start + line.len());
                line_start = line_end;

                if line == ">" {
                    Some(line_span.slice_from(1..))
                } else if line.starts_with("> ") {
                    Some(line_span.slice_from(2..))
                } else if line.starts_with("//") && !line.starts_with("///") {
                    None
                } else {
                    Some(line_span)
                }
            })
            .collect();

        // A trailing attribution line (introduced by `--`) is pulled out of the
        // content and used as the attribution and citation.
        let (attribution, citetitle) = take_trailing_attribution(&mut lines, parser);

        let body = lines
            .iter()
            .map(|line| line.data())
            .collect::<Vec<_>>()
            .join("\n");

        // The stripped body owns its source; its blocks borrow from it.
        // Warnings from the owned parse reference spans in that owned
        // source, so they cannot be returned to the caller as
        // `Warning<'src>`. Their [`WarningKind`]s (which carry no
        // borrowed data) are collected instead, with the number of the body
        // line that each is located at, and re-anchored below at the
        // corresponding line of the document source.
        let mut nested_warnings: Vec<(usize, WarningKind)> = vec![];
        let owned = OwnedQuoteBlocks::new(body, |source| {
            // The blocks parse from `source`, an owned copy that does not map
            // to the document. Mark that so a footnote defined
            // inside records no (misleading) document location; see
            // `Parser::owned_subsource_depth`.
            parser.owned_subsource_depth += 1;

            // A `== …` line inside the blockquote is literal content, not a
            // section heading; suppress section recognition for the nested
            // parse (saved and restored to compose with outer
            // contexts).
            let previously_in_delimited_block = parser.in_delimited_block;
            parser.in_delimited_block = true;

            let mut maw = parse_blocks_until(Span::new(source), |_, _| false, parser);

            parser.in_delimited_block = previously_in_delimited_block;
            parser.owned_subsource_depth -= 1;
            nested_warnings.extend(maw.warnings.drain(..).map(|w| (w.location.line(), w.kind)));
            OwnedQuoteBlocksInner {
                blocks: maw.item.item,
            }
        });

        let source = metadata
            .source
            .trim_remainder(after)
            .trim_trailing_whitespace();

        let warnings = nested_warnings
            .into_iter()
            .map(|(line, warning)| {
                let location = lines.get(line - 1).copied().unwrap_or(source);
                Warning::new(location, warning)
            })
            .collect();

        Some(MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    kind: QuoteBlockType::Quote,
                    content_model: ContentModel::Compound,
                    content: None,
                    blocks: vec![],
                    markdown_blocks: Some(Arc::new(owned)),
                    attribution,
                    citetitle,
                    source,
                    meta: CommonMetadata::from_metadata(metadata),
                    substitution_group: SubstitutionGroup::Normal,
                },
                after: discard_empty_lines_outside_list(after, parent_list_markers),
            }),
            warnings,
        })
    }

    /// Returns the blockquote type (quote or verse).
    pub fn kind(&self) -> QuoteBlockType {
        self.kind
    }

    /// Returns the rendered attribution (the person the content is attributed
    /// to), if any.
    ///
    /// See [`attribution_inlines`](Self::attribution_inlines) for the inline
    /// tree this is the rendered form of.
    pub fn attribution(&self) -> Option<&str> {
        self.attribution
            .as_ref()
            .map(|text| text.content().rendered_str())
    }

    /// Returns the inline tree of the attribution, of which
    /// [`attribution`](Self::attribution) is the rendered form.
    ///
    /// `None` when there is no attribution. What the tree holds depends on how
    /// the attribution was written:
    ///
    /// * **Attribution line** (`-- …` below a quoted paragraph or a
    ///   Markdown-style blockquote): the text with the normal substitutions
    ///   applied. Each node's [`Span`] locates it in the document source.
    /// * **Single-quoted attribute value** (`[quote, '*Abraham* Lincoln']`):
    ///   the value with the normal substitutions applied, as they are when the
    ///   attribute list is parsed.
    /// * **Unquoted or double-quoted attribute value** (`[quote, *Abraham*
    ///   Lincoln]`): no substitutions apply to the value, so the tree is a
    ///   single [`Text`](InlineNode::Text) node holding it literally.
    ///
    /// An attribute value's text is not necessarily a contiguous slice of the
    /// document source (a single-quoted value has its escaped quotes removed),
    /// so for the two attribute forms each node's [`Span`] locates it within
    /// the value, not within the document.
    ///
    /// For the same reason the nodes borrow from this block (`'_`) rather than
    /// carrying the document's `'src` lifetime, as
    /// [`SectionBlock::section_title_inlines`] does: an attribute value's tree
    /// is built over text the block owns.
    ///
    /// [`SectionBlock::section_title_inlines`]: crate::blocks::SectionBlock::section_title_inlines
    pub fn attribution_inlines(&self) -> Option<&[InlineNode<'_>]> {
        self.attribution
            .as_ref()
            .map(|text| text.content().inlines())
    }

    /// Returns the rendered citation title (the work the content is drawn
    /// from), if any.
    ///
    /// See [`citetitle_inlines`](Self::citetitle_inlines) for the inline tree
    /// this is the rendered form of.
    pub fn citetitle(&self) -> Option<&str> {
        self.citetitle
            .as_ref()
            .map(|text| text.content().rendered_str())
    }

    /// Returns the inline tree of the citation title, of which
    /// [`citetitle`](Self::citetitle) is the rendered form.
    ///
    /// `None` when there is no citation title. The tree is built the same way
    /// as the attribution's; see [`attribution_inlines`] for how each way of
    /// writing it is treated.
    ///
    /// [`attribution_inlines`]: Self::attribution_inlines
    pub fn citetitle_inlines(&self) -> Option<&[InlineNode<'_>]> {
        self.citetitle.as_ref().map(|text| text.content().inlines())
    }

    /// Returns the simple content of this blockquote, if it has the
    /// [`Simple`](ContentModel::Simple) content model.
    pub fn content(&self) -> Option<&Content<'src>> {
        self.content.as_ref()
    }

    /// Returns the nested blocks of a compound blockquote as a slice.
    ///
    /// This includes the blocks of a Markdown-style blockquote, which borrow
    /// the block's own owned source rather than the document source. Outside
    /// the crate, [`child_blocks()`](Self::child_blocks) is the accessor, as
    /// it is for every other block type.
    pub(crate) fn blocks(&self) -> &[Block<'_>] {
        match &self.markdown_blocks {
            Some(owned) => &owned.borrow_dependent().blocks,
            None => &self.blocks,
        }
    }

    /// Resolves any deferred cross-references in this blockquote's nested
    /// blocks.
    ///
    /// The blocks of a `____`-delimited quote are reached through
    /// [`child_blocks_mut()`](Block::child_blocks_mut) by the generic block
    /// walker; this method handles the Markdown-style case, whose blocks borrow
    /// the block's own owned source.
    pub(crate) fn resolve_references(
        &mut self,
        titles: &ResolvedTitles,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        let source = self.source;

        // The owned store is shared behind an `Arc`, but references are
        // resolved immediately after parsing while the block is still
        // its sole owner, so `get_mut` succeeds.
        if let Some(owned) = self.markdown_blocks.as_mut()
            && let Some(owned) = Arc::get_mut(owned)
        {
            owned.with_dependent_mut(|_, dependent| {
                // These blocks borrow the quote's own owned source, so their
                // warnings are collected separately and then re-anchored to the
                // quote block's span in the document.
                let mut owned_warnings = ReferenceWarnings::default();

                for block in &mut dependent.blocks {
                    block.resolve_references(titles, resolver, renderer, &mut owned_warnings);
                }

                // A Markdown-style blockquote's blocks register their
                // footnotes on the *document's* catalog, not on a list of their
                // own, so their folded renderings belong to the enclosing pass
                // and are carried out explicitly — `rehome_into` deliberately
                // leaves them behind, since an AsciiDoc table cell in the same
                // position must do the opposite. See
                // `ReferenceWarnings::footnote_texts`.
                warnings
                    .footnote_texts
                    .extend(owned_warnings.take_footnote_texts());

                owned_warnings.rehome_into(warnings, source);
            });
        }
    }
}

/// Returns `true` if `line` introduces a Markdown-style blockquote: a `>`
/// followed by a space. (A bare `>` only stands for a blank line within one.)
fn is_markdown_marker_line(line: &str) -> bool {
    line.starts_with("> ")
}

/// Removes a trailing attribution line (introduced by `--`) from `lines`,
/// returning the attribution and citation.
///
/// Trailing blank lines are discarded first. If the last remaining line begins
/// with `--` followed by whitespace and text, it is consumed and split into the
/// attribution and (optional) citation.
fn take_trailing_attribution<'src>(
    lines: &mut Vec<Span<'src>>,
    parser: &Parser,
) -> (Option<AttributionText<'src>>, Option<AttributionText<'src>>) {
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }

    if let Some(last) = lines.last()
        && is_attribution_line(last.data())
    {
        let result = split_attribution_line(trim_span(last.slice_from(2..)), parser);
        lines.pop();
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        return result;
    }

    (None, None)
}

/// Returns `true` if `line` is a quote/verse delimiter (a line of four or more
/// underscores).
pub(crate) fn is_quote_verse_delimiter(line: &Span<'_>) -> bool {
    let data = line.data();
    data.len() >= 4 && data.starts_with("____") && data.chars().all(|c| c == '_')
}

/// Builds a verse block's verbatim content: the text between the delimiters
/// with line breaks preserved and the block's substitutions applied — the
/// normal group, adjusted by a `subs` attribute in `attrlist`, with the
/// `hardbreaks` option honored. The group applied is returned with it.
///
/// Line endings are normalized to LF, as Asciidoctor's reader does for every
/// line it reads, so the content of a verse block read from a CRLF source
/// carries no carriage returns. The trailing whitespace trim has already
/// dropped the last line's line ending, so each line loses exactly one.
fn render_verbatim<'src>(
    inside: Span<'src>,
    attrlist: Option<&Attrlist<'src>>,
    parser: &Parser,
) -> (Content<'src>, SubstitutionGroup) {
    let trimmed = inside.discard_empty_lines().trim_trailing_whitespace();
    let mut content = Content::from_filtered(trimmed, normalize_line_endings(trimmed.data()));
    let substitution_group = SubstitutionGroup::Normal
        .override_via_attrlist(attrlist, Some(parser))
        .without_unused_callouts(&content.rendered);
    substitution_group.apply_without_ids(&mut content, parser, attrlist);
    (content, substitution_group)
}

/// Builds the content of a fragment of an attribution line (the attribution or
/// citation) by applying normal inline substitutions.
fn render_inline<'src>(parser: &Parser, span: Span<'src>) -> AttributionText<'src> {
    let mut content = Content::from_span(span);
    SubstitutionGroup::Normal.apply_without_ids(&mut content, parser, None);
    AttributionText::Line(Box::new(content))
}

/// Returns `span` with leading and trailing whitespace removed (as
/// [`str::trim`] would).
fn trim_span(span: Span<'_>) -> Span<'_> {
    let data = span.data();
    let start = data.len() - data.trim_start().len();
    let end = start + data.trim().len();
    span.slice(start..end)
}

/// Extracts the attribution and citation from a block's attribute list.
///
/// The attribution is the second positional attribute or, if there is none, the
/// `attribution` named attribute; the citation is the third positional
/// attribute or the `citetitle` named attribute. As in Asciidoctor, which maps
/// the positions to the names once it has read every attribute line above the
/// block, the positional value is the one in effect wherever each was written.
/// An empty value is treated as absent, but still takes the place of a named
/// one.
///
/// The values are used as-is: an attribute list value already has its
/// substitutions applied (e.g. a single-quoted value is rendered when the
/// attribute list is parsed), so they must not be re-rendered here. A value
/// that was substituted keeps the content it was rendered from; any other value
/// is literal text.
fn extract_attribution<'src>(
    attrlist: Option<&Attrlist<'_>>,
) -> (Option<AttributionText<'src>>, Option<AttributionText<'src>>) {
    let Some(attrlist) = attrlist else {
        return (None, None);
    };

    let text_of = |name: &str, index: usize| {
        let attribute = attrlist
            .nth_attribute(index)
            .or_else(|| attrlist.named_attribute(name))
            .filter(|a| !a.value().is_empty())?;

        let content = match attribute.value_content() {
            Some(content) => content.clone(),
            None => Arc::new(OwnedContent::literal(attribute.value().to_string())),
        };

        Some(AttributionText::Attribute(content))
    };

    (text_of("attribution", 2), text_of("citetitle", 3))
}

/// Splits an attribution line's text (everything after the leading `-- `) into
/// the attribution and the optional citation, separated by the first comma that
/// a space follows. As in Asciidoctor, any other comma is part of the text
/// (`Acme,Inc`).
fn split_attribution_line<'src>(
    text: Span<'src>,
    parser: &Parser,
) -> (Option<AttributionText<'src>>, Option<AttributionText<'src>>) {
    match text.data().find(", ") {
        Some(comma) => (
            non_empty(trim_span(text.slice(0..comma))).map(|v| render_inline(parser, v)),
            non_empty(trim_span(text.slice_from(comma + 1..))).map(|v| render_inline(parser, v)),
        ),
        None => (
            non_empty(trim_span(text)).map(|v| render_inline(parser, v)),
            None,
        ),
    }
}

fn non_empty(span: Span<'_>) -> Option<Span<'_>> {
    if span.is_empty() { None } else { Some(span) }
}

/// Returns `line` without its trailing whitespace, as Asciidoctor's reader
/// leaves it. A no-break space, or any other whitespace outside ASCII, is text.
fn trim_line_end(line: &str) -> &str {
    Span::new(line).trim_trailing_whitespace().data()
}

/// Reports whether `line` is an attribution line: `--`, a space or tab, and
/// then some text. (Trailing whitespace is not text, as Asciidoctor's reader
/// drops it.)
fn is_attribution_line(line: &str) -> bool {
    trim_line_end(line)
        .strip_prefix("--")
        .is_some_and(|rest| rest.starts_with([' ', '\t']))
}

/// Splits a quoted paragraph into the text inside its double quotes and the
/// byte range within `data` of the text of its attribution line. Returns `None`
/// if `data`, a full paragraph, does not have this shape.
///
/// As in Asciidoctor, the attribution line must be the paragraph's **last**
/// line, and the line above it must end with the closing quote. Any text below
/// a `-- …` line therefore makes the whole an ordinary paragraph (or, if a
/// later line is the attribution, makes that `-- …` line part of the quoted
/// text). Comment lines don't count, as they are not part of the paragraph.
fn split_quoted_paragraph(data: &str) -> Option<(&str, Range<usize>)> {
    let mut line_end = data.len();

    // The byte range of each line, last line first.
    let mut lines = data
        .rsplit('\n')
        .map(|line| {
            let start = line_end - line.len();
            line_end = start.saturating_sub(1);
            (start, line)
        })
        .filter(|(_, line)| !trim_line_end(line).is_empty() && !is_comment_line(line));

    let ((attribution_start, attribution), (last_start, last_quoted)) = lines
        .next()
        .filter(|(_, line)| is_attribution_line(line))
        .zip(lines.next())?;

    let inner = data
        .split_at(last_start + trim_line_end(last_quoted).len())
        .0
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .filter(|inner| !inner.is_empty())?;

    Some((
        inner,
        attribution_start + "--".len()..attribution_start + attribution.len(),
    ))
}

/// The lines of `inner`, the text inside a quoted paragraph's double quotes, as
/// Asciidoctor reads them: without comment lines or trailing whitespace.
///
/// The first line follows the opening quote, so it is never a comment line, and
/// whitespace at the end of the last line precedes the closing quote, so it is
/// kept.
fn quoted_lines(inner: &str) -> Vec<&str> {
    let (above, last) = match inner.rsplit_once('\n') {
        Some((above, last)) => (Some(above), last),
        None => (None, inner),
    };

    above
        .into_iter()
        .flat_map(|above| above.split('\n'))
        .enumerate()
        .filter(|(index, line)| *index == 0 || !is_comment_line(line))
        .map(|(_, line)| trim_line_end(line))
        .chain([last])
        .collect()
}

/// Returns `true` if `source` begins a blockquote that is recognized by its
/// text alone: a Markdown-style blockquote or a quoted paragraph.
pub(crate) fn starts_unstyled_quote(
    source: Span<'_>,
    parser: &Parser,
    parent_list_markers: Option<&[ListItemMarker<'_>]>,
) -> bool {
    is_markdown_marker_line(source.take_normalized_line().item.data())
        || (source.starts_with('"')
            && split_quoted_paragraph(
                source
                    .trim_remainder(read_paragraph_after(source, parser, parent_list_markers))
                    .data(),
            )
            .is_some())
}

/// Returns the span that follows the quoted paragraph or Markdown-style
/// blockquote beginning at `source`. Like any other paragraph, it ends at a
/// blank line, at a list continuation, or at a line that begins another block.
/// Inside a list item (if `parent_list_markers` is given), it also ends at an
/// item of any enclosing list.
///
/// Stopping at those lines also keeps the parse linear: the text scanned here
/// is the same text that is consumed as an ordinary paragraph if it turns out
/// not to be a quoted one, so it isn't scanned again for each block that
/// follows.
fn read_paragraph_after<'src>(
    source: Span<'src>,
    parser: &Parser,
    parent_list_markers: Option<&[ListItemMarker<'_>]>,
) -> Span<'src> {
    let mut next = source.take_normalized_line().after;
    while let Some(line) = next.take_non_empty_line() {
        let is_enclosing_list_item = parent_list_markers.is_some_and(|markers| {
            ListItemMarker::parse(line.item, parser)
                .is_some_and(|mi| markers.iter().any(|marker| marker.is_match_for(&mi.item)))
        });

        if line.item.data() == "+" || is_enclosing_list_item || interrupts_paragraph(&line.item) {
            break;
        }

        next = line.after;
    }
    next
}

/// Discards the blank lines that follow a block, unless the block is inside a
/// list item (if `parent_list_markers` is given). There, the list item needs to
/// see them, because they determine what the lines below them belong to.
fn discard_empty_lines_outside_list<'src>(
    after: Span<'src>,
    parent_list_markers: Option<&[ListItemMarker<'src>]>,
) -> Span<'src> {
    if parent_list_markers.is_some() {
        after
    } else {
        after.discard_empty_lines()
    }
}

impl<'src> IsBlockSealed<'src> for QuoteBlock<'src> {}

impl<'src> QuoteBlock<'src> {
    /// Returns a mutable slice of the nested blocks of a `____`-delimited
    /// quote.
    ///
    /// **Note:** a Markdown-style blockquote's nested blocks borrow the block's
    /// own owned source rather than the document source, so they are not
    /// reachable through this `'src`-bound hook and this slice is empty for
    /// them. (Rendering and reference resolution go through
    /// [`blocks()`](Self::blocks) and an explicit crate-internal
    /// `resolve_references`, so this gap is internal to the crate.)
    pub(crate) fn child_blocks_mut(&mut self) -> &mut [Block<'src>] {
        &mut self.blocks
    }

    pub(crate) fn content_mut(&mut self) -> Option<&mut Content<'src>> {
        self.content.as_mut()
    }
}

impl<'src> IsBlock<'src> for QuoteBlock<'src> {
    fn content_model(&self) -> ContentModel {
        self.content_model
    }

    fn raw_context(&self) -> CowStr<'src> {
        self.kind.as_str().into()
    }

    fn declared_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        self.meta
            .attrlist()
            .and_then(|attrlist| attrlist.block_style())
    }

    fn rendered_content(&self) -> Option<&str> {
        self.content.as_ref().map(|content| content.rendered())
    }

    fn inlines(&self) -> Option<&[InlineNode<'src>]> {
        self.content.as_ref().map(|content| content.inlines())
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

    fn substitution_group(&self) -> SubstitutionGroup {
        // The group actually applied to this block's own content, `subs`
        // included. A quote that contains other blocks has no such content: as
        // in Asciidoctor, its `subs` attribute has no effect on them.
        self.substitution_group.clone()
    }
}

impl<'src> HasSpan<'src> for QuoteBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

impl std::fmt::Debug for QuoteBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuoteBlock")
            .field("kind", &self.kind)
            .field("content_model", &self.content_model)
            .field("content", &self.content)
            .field("blocks", &DebugSliceReference(&self.blocks))
            .field("attribution", &self.attribution())
            .field("citetitle", &self.citetitle())
            .field("source", &self.source)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    #![allow(clippy::panic)]

    use std::ops::Deref;

    use crate::{
        blocks::{Block, ContentModel, IsBlock, QuoteBlock, QuoteBlockType},
        tests::prelude::*,
    };

    fn parse_one(input: &'static str) -> Block<'static> {
        let mut parser = Parser::default();
        Block::parse(crate::Span::new(input), &mut parser)
            .unwrap_if_no_warnings()
            .unwrap()
            .item
    }

    /// Parses `input`, which declares a style that its delimited block does
    /// not accept, and returns the block's raw and resolved contexts. The only
    /// warning such a style may produce is the debug-level unknown-style
    /// diagnostic, as Asciidoctor logs it.
    fn contexts_ignoring_style(input: &'static str) -> (String, String) {
        let mut parser = Parser::default();
        let maw = Block::parse(crate::Span::new(input), &mut parser);

        assert!(
            maw.warnings
                .iter()
                .all(|w| matches!(w.kind, WarningKind::UnknownBlockStyle { .. })),
            "{:?}",
            maw.warnings
        );

        let block = maw.item.unwrap().item;
        (
            block.raw_context().to_string(),
            block.resolved_context().to_string(),
        )
    }

    fn as_quote<'a>(block: &'a Block<'a>) -> &'a QuoteBlock<'a> {
        match block {
            Block::Quote(quote) => quote,

            // Only reached if a test parses an input that is not a quote block;
            // it exists to fail that test loudly, so it is uncovered while the
            // tests pass.
            other => panic!("expected a quote block, got {other:?}"),
        }
    }

    mod quote_type {
        use crate::blocks::QuoteBlockType;

        #[test]
        fn as_str() {
            assert_eq!(QuoteBlockType::Quote.as_str(), "quote");
            assert_eq!(QuoteBlockType::Verse.as_str(), "verse");
        }

        #[test]
        fn impl_debug() {
            assert_eq!(
                format!("{:?}", QuoteBlockType::Quote),
                "QuoteBlockType::Quote"
            );
            assert_eq!(
                format!("{:?}", QuoteBlockType::Verse),
                "QuoteBlockType::Verse"
            );
        }

        #[test]
        fn impl_clone() {
            // Silly test to mark the #[derive(...)] line as covered.
            let v1 = QuoteBlockType::Quote;
            let v2 = v1;
            assert_eq!(v1, v2);
        }
    }

    #[test]
    fn delimited_quote_is_compound() {
        let block = parse_one("____\nA quote.\n\nWith two paragraphs.\n____");
        let quote = as_quote(&block);

        assert_eq!(quote.kind(), QuoteBlockType::Quote);
        assert_eq!(quote.content_model(), ContentModel::Compound);
        assert_eq!(quote.raw_context().deref(), "quote");
        assert!(quote.content().is_none());
        assert!(quote.attribution().is_none());
        assert!(quote.citetitle().is_none());
        assert_eq!(quote.blocks().len(), 2);
        assert_eq!(quote.child_blocks().count(), 2);
    }

    #[test]
    fn delimited_quote_with_attribution_and_citation() {
        let block =
            parse_one("[quote,Abraham Lincoln,Gettysburg Address]\n____\nFour score.\n____");
        let quote = as_quote(&block);

        assert_eq!(quote.attribution(), Some("Abraham Lincoln"));
        assert_eq!(quote.citetitle(), Some("Gettysburg Address"));
        assert_eq!(quote.declared_style(), Some("quote"));
    }

    /// Every expected value is what Asciidoctor 2.0.26 gives.
    #[test]
    fn positional_attribution_wins_over_named() {
        for (attrlist, attribution, citetitle) in [
            ("[STYLE,A,attribution=B]", Some("A"), None),
            ("[STYLE,A,attribution=\"None\"]", Some("A"), None),
            ("[STYLE,A,attribution=]", Some("A"), None),
            ("[STYLE,A,C,citetitle=D]", Some("A"), Some("C")),
            ("[STYLE,citetitle=D,C]", None, Some("C")),
            // The names are used where the position is blank or named.
            ("[STYLE,attribution=B,C]", Some("B"), Some("C")),
            ("[STYLE,,attribution=B,citetitle=D]", Some("B"), Some("D")),
            // The order of the lines makes no difference.
            ("[STYLE,A]\n[attribution=B]", Some("A"), None),
            ("[attribution=B]\n[STYLE,A]", Some("A"), None),
            ("[STYLE,A,attribution=B]\n[STYLE]", Some("A"), None),
            (
                "[STYLE,A,C]\n[attribution=B,citetitle=D]",
                Some("A"),
                Some("C"),
            ),
            ("[STYLE,A]\n[attribution=B]\n[.r,E]", Some("E"), None),
            // A position that a later line leaves blank is cleared, so the
            // name is used.
            (
                "[STYLE,A,C,attribution=B]\n[STYLE,,D]",
                Some("B"),
                Some("D"),
            ),
            ("[STYLE,A,C]\n[STYLE,E,]", Some("E"), None),
        ] {
            for style in ["quote", "verse"] {
                for body in ["____\nx\n____", "x"] {
                    let input = format!("{attrlist}\n{body}").replace("STYLE", style);
                    let doc = Parser::default().parse(&input);
                    let block = doc.child_blocks().next().unwrap();
                    let quote = as_quote(block);

                    assert_eq!(quote.kind().as_str(), style, "{input}");
                    assert_eq!(quote.attribution(), attribution, "{input}");
                    assert_eq!(quote.citetitle(), citetitle, "{input}");
                }
            }
        }
    }

    #[test]
    fn empty_positional_attribution_hides_the_named_one() {
        // Asciidoctor also uses the empty value here, but shows a dash with
        // nothing after it.
        let block = parse_one("[quote,\"\",attribution=B]\n____\nx\n____");
        assert!(as_quote(&block).attribution().is_none());
    }

    #[test]
    fn styled_paragraph_quote_is_simple() {
        let block = parse_one("[quote,Albert Einstein]\nA person who never made a mistake.");
        let quote = as_quote(&block);

        assert_eq!(quote.kind(), QuoteBlockType::Quote);
        assert_eq!(quote.content_model(), ContentModel::Simple);
        assert_eq!(
            quote.content().unwrap().rendered(),
            "A person who never made a mistake."
        );
        assert_eq!(
            quote.rendered_content(),
            Some("A person who never made a mistake.")
        );
        assert_eq!(quote.attribution(), Some("Albert Einstein"));
        assert!(quote.citetitle().is_none());
    }

    #[test]
    fn verse_paragraph_is_simple() {
        let block = parse_one("[verse,Carl Sandburg,Fog]\nThe fog comes\non little cat feet.");
        let quote = as_quote(&block);

        assert_eq!(quote.kind(), QuoteBlockType::Verse);
        assert_eq!(quote.content_model(), ContentModel::Simple);
        assert_eq!(quote.raw_context().deref(), "verse");
        assert_eq!(
            quote.content().unwrap().rendered(),
            "The fog comes\non little cat feet."
        );
        assert_eq!(quote.attribution(), Some("Carl Sandburg"));
        assert_eq!(quote.citetitle(), Some("Fog"));
    }

    #[test]
    fn verse_delimited_preserves_line_breaks() {
        let block = parse_one("[verse]\n____\nA verse\ndelimited block\n____");
        let quote = as_quote(&block);

        assert_eq!(quote.kind(), QuoteBlockType::Verse);
        assert_eq!(quote.content_model(), ContentModel::Simple);
        assert_eq!(
            quote.content().unwrap().rendered(),
            "A verse\ndelimited block"
        );
        assert!(quote.child_blocks().next().is_none());
    }

    #[test]
    fn verse_delimited_normalizes_crlf_line_endings() {
        let block = parse_one("[verse]\r\n____\r\na\r\nb\r\n____\r\n");
        let quote = as_quote(&block);

        assert_eq!(quote.kind(), QuoteBlockType::Verse);
        assert_eq!(quote.content().unwrap().rendered(), "a\nb");
    }

    #[test]
    fn verse_delimited_crlf_keeps_content_carriage_return() {
        // Each line loses exactly one line ending (Ruby's `String#chomp`), so a
        // carriage return before a line's CRLF is content and is kept.
        let block = parse_one("[verse]\r\n____\r\na\r\r\nb\r\n____\r\n");
        let quote = as_quote(&block);

        assert_eq!(quote.content().unwrap().rendered(), "a\r\nb");
    }

    #[test]
    fn quote_or_verse_style_over_other_container_is_not_a_quote() {
        // A `quote`/`verse` style over an example, sidebar, listing, literal,
        // or passthrough block keeps that container's own context.
        for (input, context) in [
            ("[quote]\n====\nx\n====", "example"),
            ("[verse]\n****\nx\n****", "sidebar"),
            ("[quote]\n----\nx\n----", "listing"),
        ] {
            assert_eq!(
                contexts_ignoring_style(input),
                (context.to_string(), context.to_string()),
                "{input:?}"
            );
        }
    }

    #[test]
    fn quoted_paragraph_with_attribution_and_citation() {
        let block = parse_one("\"A little rebellion is good.\"\n-- Thomas Jefferson, Volume 11");
        let quote = as_quote(&block);

        assert_eq!(quote.kind(), QuoteBlockType::Quote);
        assert_eq!(quote.content_model(), ContentModel::Simple);
        assert_eq!(
            quote.content().unwrap().rendered(),
            "A little rebellion is good."
        );
        assert_eq!(quote.attribution(), Some("Thomas Jefferson"));
        assert_eq!(quote.citetitle(), Some("Volume 11"));
    }

    #[test]
    fn quoted_paragraph_without_citation() {
        let block = parse_one("\"A quote.\"\n-- Anonymous");
        let quote = as_quote(&block);

        assert_eq!(quote.attribution(), Some("Anonymous"));
        assert!(quote.citetitle().is_none());
    }

    #[test]
    fn quoted_paragraph_requires_attribution_line() {
        // Without a `-- ` attribution line, a quoted sentence is just a
        // paragraph.
        let block = parse_one("\"Just a quoted sentence.\"");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn quoted_paragraph_requires_opening_quote() {
        // The attribution line alone, with no opening quote, is not a quoted
        // paragraph.
        let block = parse_one("Not quoted.\n-- Someone");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn empty_quoted_paragraph_is_not_a_quote() {
        // A pair of quotes wrapping no text is not a quoted paragraph.
        let block = parse_one("\"\"\n-- Someone");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn unclosed_quoted_paragraph_is_not_a_quote() {
        // An opening quote with no closing quote is not a quoted paragraph.
        let block = parse_one("\"no closing quote\n-- Someone");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn dash_line_without_attribution_text_is_not_a_quote() {
        // A `-- ` line with no attribution text after it is not an attribution
        // line, so this is an ordinary paragraph.
        let block = parse_one("\"A quote.\"\n--  ");
        assert_eq!(block.raw_context().deref(), "paragraph");

        // Unlike trailing spaces, a trailing tab does not make the line an open
        // block delimiter, so it remains part of the paragraph.
        let block = parse_one("\"A quote.\"\n--\t");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn quoted_paragraph_tab_separated_attribution() {
        // The `--` attribution marker may be separated from the text by a tab.
        let block = parse_one("\"A quote.\"\n--\tSomeone");
        let quote = as_quote(&block);
        assert_eq!(quote.attribution(), Some("Someone"));
    }

    #[test]
    fn quoted_paragraph_uses_last_attribution_line() {
        // A `-- …` that appears earlier in the quoted body does not terminate
        // the quote; the last attribution line wins (matching Asciidoctor).
        let block =
            parse_one("\"line one\n-- not really an attribution\nline two\"\n-- Real Attribution");
        let quote = as_quote(&block);
        assert_eq!(quote.attribution(), Some("Real Attribution"));
        let rendered = quote.content().unwrap().rendered();
        assert!(
            rendered.contains("line one") && rendered.contains("line two"),
            "content was: {rendered}"
        );
    }

    #[test]
    fn quoted_paragraph_attribution_must_be_last_line() {
        // Text below the `-- …` line belongs to the paragraph, so the whole is
        // an ordinary paragraph and none of it is lost (Asciidoctor 2.0.26).
        for (source, expected) in [
            (
                "\"Be brief.\"\n-- Ann\nmore text",
                "\"Be brief.\"&#8201;&#8212;&#8201;Ann\nmore text",
            ),
            (
                "\"Be\nbrief.\"\n-- Ann\nmore\ntext",
                "\"Be\nbrief.\"&#8201;&#8212;&#8201;Ann\nmore\ntext",
            ),
            // The line above the last `-- …` line doesn't end with a quote.
            (
                "\"Be brief.\"\n-- Ann\n-- Bob",
                "\"Be brief.\"&#8201;&#8212;&#8201;Ann&#8201;&#8212;&#8201;Bob",
            ),
            // A no-break space is text, so it comes after the closing quote.
            (
                "\"Be brief.\"\u{a0}\n-- Ann",
                "\"Be brief.\"\u{a0}&#8201;&#8212;&#8201;Ann",
            ),
        ] {
            let block = parse_one(source);
            assert_eq!(block.raw_context().deref(), "paragraph", "{source:?}");
            assert_eq!(block.rendered_content(), Some(expected), "{source:?}");
        }
    }

    #[test]
    fn quoted_paragraph_ignores_comment_lines_around_attribution() {
        for source in [
            "\"Be brief.\"\n-- Ann\n// c",
            "\"Be brief.\"\n// c\n-- Ann",
            "\"Be brief.\"\r\n// c\r\n-- Ann\r\n// d\r\n",
        ] {
            let block = parse_one(source);
            let quote = as_quote(&block);
            assert_eq!(quote.content().unwrap().rendered(), "Be brief.");
            assert_eq!(quote.attribution(), Some("Ann"), "{source:?}");
        }
    }

    #[test]
    fn quoted_paragraph_drops_comment_lines_in_quoted_text() {
        // Every expected value is Asciidoctor 2.0.26's.
        for (source, expected) in [
            ("\"a\n// c\nb\"\n-- Ann", "a\nb"),
            ("\"a\n// c\n// d\nb\n//\ne\"\n-- Ann", "a\nb\ne"),
            ("\"a\r\n// c\r\nb\"\r\n-- Ann\r\n", "a\nb"),
            // A comment line doesn't end the quoted text, even if it ends with
            // a quote.
            ("\"a\n// c\"\nb\"\n-- Ann", "a\nb"),
            // Three slashes don't make a comment line, and nor do two that
            // follow the opening quote.
            ("\"a\n/// c\nb\"\n-- Ann", "a\n/// c\nb"),
            ("\"// a\nb\"\n-- Ann", "// a\nb"),
            ("\"a  \nb \"\n-- Ann", "a\nb "),
            // A no-break space is text, not trailing whitespace.
            ("\"a\u{a0}\nb\"\n-- Ann", "a\u{a0}\nb"),
        ] {
            let block = parse_one(source);
            let quote = as_quote(&block);
            assert_eq!(quote.content().unwrap().rendered(), expected, "{source:?}");
            assert_eq!(quote.attribution(), Some("Ann"), "{source:?}");
        }
    }

    #[test]
    fn attribution_line_splits_only_at_comma_and_space() {
        // As in Asciidoctor 2.0.26, for both forms of attribution line.
        for (line, attribution, citetitle) in [
            ("-- Acme,Inc", "Acme,Inc", None),
            ("-- Acme,Inc, Book", "Acme,Inc", Some("Book")),
            ("-- Ann, Book, ch,2", "Ann", Some("Book, ch,2")),
            ("-- Ann,", "Ann,", None),
        ] {
            for source in [
                format!("\"Quoted.\"\n{line}"),
                format!("> Quoted.\n> {line}"),
            ] {
                let doc = Parser::default().parse(&source);
                let quote = as_quote(doc.child_blocks().next().unwrap());
                assert_eq!(quote.attribution(), Some(attribution), "{source:?}");
                assert_eq!(quote.citetitle(), citetitle, "{source:?}");
            }
        }
    }

    #[test]
    fn attribution_with_empty_name_keeps_citation() {
        // A `--` line of the form `-- , citation` has no attribution but still
        // yields a citation.
        let block = parse_one("\"A quote.\"\n-- , Just a citation");
        let quote = as_quote(&block);
        assert!(quote.attribution().is_none());
        assert_eq!(quote.citetitle(), Some("Just a citation"));
    }

    #[test]
    fn styled_paragraph_with_no_content_is_not_a_quote() {
        // A `[quote]` style with no following content cannot form a styled
        // paragraph; the lone attribute list has no block, so it is dropped.
        let mut parser = Parser::default();
        let maw = Block::parse(crate::Span::new("[quote]\n"), &mut parser);
        assert!(maw.item.is_none());
    }

    #[test]
    fn markdown_blockquote_tab_attribution_after_blank() {
        // A trailing blank (`>`) line before the `--` attribution is discarded,
        // and the attribution marker may be tab-separated.
        let block = parse_one("> A quote.\n>\n> --\tSomeone");
        let quote = as_quote(&block);
        assert_eq!(quote.attribution(), Some("Someone"));
        assert_eq!(quote.blocks().len(), 1);
    }

    #[test]
    fn markdown_blockquote_propagates_nested_warning() {
        // A warning produced while parsing the (owned, `>`-stripped) body —
        // here an unterminated nested delimited block — is re-anchored
        // at the line it is about and surfaced to the caller,
        // rather than being dropped (or panicking a debug build).
        let mut parser = Parser::default();
        let maw = Block::parse(crate::Span::new("> ____\n> unclosed"), &mut parser);

        let block = maw.item.unwrap().item;
        assert_eq!(block.raw_context().deref(), "quote");
        assert_eq!(
            maw.warnings.first().unwrap().kind,
            WarningKind::UnterminatedDelimitedBlock
        );

        // The warning is anchored at the line's text in the document source.
        let location = maw.warnings.first().unwrap().location;
        assert_eq!(location.data(), "____");
        assert_eq!((location.line(), location.col()), (1, 3));
    }

    #[test]
    fn markdown_blockquote_double_dash_without_space_is_content() {
        // A trailing `--` not followed by whitespace is content, not an
        // attribution.
        let block = parse_one("> A quote.\n> --nospace");
        let quote = as_quote(&block);
        assert!(quote.attribution().is_none());
    }

    #[test]
    fn markdown_blockquote_basic() {
        let block = parse_one("> A markdown quote.");
        let quote = as_quote(&block);

        assert_eq!(quote.kind(), QuoteBlockType::Quote);
        assert_eq!(quote.content_model(), ContentModel::Compound);
        assert_eq!(quote.blocks().len(), 1);

        // A Markdown blockquote's nested blocks borrow the block's owned
        // source, but `child_blocks()` still exposes them (matching
        // `blocks()`).
        assert_eq!(quote.child_blocks().count(), 1);
    }

    #[test]
    fn markdown_blockquote_with_attribution() {
        let block = parse_one("> A quote.\n> -- Someone");
        let quote = as_quote(&block);

        assert_eq!(quote.attribution(), Some("Someone"));
        assert_eq!(quote.blocks().len(), 1);
    }

    #[test]
    fn markdown_blockquote_lazy_continuation() {
        // A line without a `>` marker continues the current paragraph.
        let block = parse_one("> line one\nline two");
        let quote = as_quote(&block);

        assert_eq!(quote.blocks().len(), 1);
        let inner = quote.blocks().first().unwrap();
        assert_eq!(inner.rendered_content(), Some("line one\nline two"));
    }

    #[test]
    fn markdown_marker_requires_space() {
        // A `>` immediately followed by other text is not a blockquote.
        let block = parse_one(">foo bar");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn markdown_yields_to_description_list() {
        // A `>`-prefixed description-list term is a description list, not a
        // Markdown-style blockquote.
        let block = parse_one("> term:: definition");
        assert_eq!(block.raw_context().deref(), "list");
    }

    #[test]
    fn unterminated_delimited_quote_warns() {
        let mut parser = Parser::default();
        let maw = Block::parse(crate::Span::new("____\nunclosed"), &mut parser);

        let block = maw.item.unwrap().item;
        assert_eq!(block.raw_context().deref(), "quote");
        assert_eq!(maw.warnings.len(), 1);
        assert_eq!(
            maw.warnings.first().unwrap().kind,
            WarningKind::UnterminatedDelimitedBlock
        );
    }

    #[test]
    fn citation_receives_inline_substitutions() {
        // A link in the citation is rendered to an anchor.
        let block = parse_one(
            "[quote,Lewis Carroll,'See https://example.com/lc[the bio]']\n____\nAny road.\n____",
        );
        let quote = as_quote(&block);
        let citetitle = quote.citetitle().unwrap();
        assert!(
            citetitle.contains("<a href=\"https://example.com/lc\">the bio</a>"),
            "citation was: {citetitle}"
        );
    }

    #[test]
    fn block_enum_delegates_to_quote() {
        // Exercise the `Block`-level `IsBlock`/`Debug` arms for a quote block.
        let compound = parse_one("____\nx\n____");
        assert_eq!(compound.content_model(), ContentModel::Compound);
        assert_eq!(compound.raw_context().deref(), "quote");
        assert!(compound.title_source().is_none());
        assert!(compound.anchor().is_none());
        assert!(compound.anchor_reftext().is_none());
        assert!(compound.attrlist().is_none());
        assert_eq!(compound.substitution_group(), SubstitutionGroup::Normal);
        assert_eq!(compound.child_blocks().count(), 1);
        assert!(compound.title().is_none());
        assert!(compound.declared_style().is_none());
        assert!(format!("{compound:?}").starts_with("Block::Quote"));

        let simple = parse_one("[verse]\nverse text");
        assert_eq!(simple.rendered_content(), Some("verse text"));
        assert_eq!(simple.content_model(), ContentModel::Simple);
    }

    #[test]
    fn impl_debug() {
        let block = parse_one("____\nx\n____");
        let quote = as_quote(&block);
        let debug = format!("{quote:?}");
        assert!(debug.starts_with("QuoteBlock {"));
        assert!(debug.contains("kind: QuoteBlockType::Quote"));
    }

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let block = parse_one("____\nclone me\n____");
        let quote = as_quote(&block).clone();
        assert_eq!(quote.kind(), QuoteBlockType::Quote);
    }

    #[test]
    fn title_renders_inside_quote_block() {
        let doc = Parser::default()
            .parse(".A title\n[quote,Captain Kirk]\nEverybody remember where we parked.");
        let block = doc.child_blocks().next().unwrap();
        let quote = as_quote(block);
        assert_eq!(quote.title(), Some("A title"));
    }

    /// The quoted-paragraph parser must reject a non-quote paragraph on its
    /// first byte, before scanning the paragraph to the next blank line. A
    /// document of many consecutive delimiter lines with no blank line between
    /// them otherwise makes every block rescan the entire remaining input,
    /// giving quadratic (O(n²)) parse time and a practical denial of service on
    /// modestly-sized input. This guards that the parse stays roughly linear.
    ///
    /// The test compares the time for a run against the time for a run a
    /// quarter as long, rather than against a fixed budget, so that it measures
    /// how the parse grows and not how fast the machine is (issue #1514).
    #[test]
    fn many_consecutive_delimiters_parse_in_roughly_linear_time() {
        use crate::tests::linear_time::{assert_roughly_linear, timed_parse};

        // Each of these patterns previously exercised the quadratic path: none
        // contains a blank line, so the quoted-paragraph scan ran to end of
        // input on every block.
        for (name, build) in [
            (
                "example delimiters",
                (|n: usize| "====\n".repeat(n)) as fn(usize) -> String,
            ),
            ("example delimiters around text", |n| {
                format!("{}text\n{}", "====\n".repeat(n / 2), "====\n".repeat(n / 2))
            }),
            ("open block delimiters", |n| "--\n".repeat(n)),
        ] {
            assert_roughly_linear(name, 5_000, |lines| timed_parse(&build(lines)).1);
        }
    }

    /// Checking whether a paragraph that starts with `"` is a quoted paragraph
    /// must not scan past the block that interrupts it. Otherwise, each such
    /// paragraph rescans the rest of the input when there are no blank lines.
    /// See the test above regarding how the time is checked.
    #[test]
    fn many_interrupted_quote_openers_parse_in_roughly_linear_time() {
        use crate::tests::linear_time::{assert_roughly_linear, timed_parse};

        for unit in [
            "* z\n+\n// c\n\"a\n",
            "* z\n+\n\"a\n",
            "+\n// c\n\"a\n",
            "// c\n\"a\n----\nx\n----\n",
            "\"a\n----\nx\n----\n",
            "// c\n\"a\n[.r]\n",
        ] {
            assert_roughly_linear(&format!("repeated {unit:?}"), 5_000, |units| {
                timed_parse(&format!("Text\n\n* z\n{}", unit.repeat(units))).1
            });
        }
    }

    #[test]
    fn long_markdown_blockquote_parses_in_roughly_linear_time() {
        use crate::tests::linear_time::{assert_roughly_linear, timed_parse};

        // Each `>` line is located in the document source; locating each one
        // from the start of the blockquote would make this quadratic.
        assert_roughly_linear("repeated \"> text\\n\"", 5_000, |units| {
            timed_parse(&format!("{}> -- Somebody\n", "> text\n".repeat(units))).1
        });
    }

    #[test]
    fn quoted_paragraph_ends_at_start_of_another_block() {
        // The block below the attribution line is not part of the quote.
        let doc = Parser::default().parse("\"a\nb\"\n-- me\n----\nx\n----");
        let mut blocks = doc.child_blocks();

        let quote = blocks.next().unwrap();
        assert_eq!(as_quote(quote).attribution(), Some("me"));
        assert_eq!(quote.rendered_content(), Some("a\nb"));

        let listing = blocks.next().unwrap();
        assert_eq!(listing.raw_context().as_ref(), "listing");
        assert!(blocks.next().is_none());

        // Nor can the quoted text continue past another block.
        let doc = Parser::default().parse("\"a\n[.r]\nb\"\n-- me");
        let contexts: Vec<_> = doc.child_blocks().map(|b| b.raw_context()).collect();

        assert_eq!(contexts, ["paragraph".into(), "paragraph".into()]);
    }

    #[test]
    fn quoted_paragraph_in_list_item_ends_with_the_item() {
        // The quoted text can't extend into the next item ...
        let doc = Parser::default().parse("* z\n+\n\"a\n* b\"\n-- me");
        let list = doc.child_blocks().next().unwrap();
        assert_eq!(list.child_blocks().count(), 2);

        // ... and a continuation below the attribution line attaches another
        // block to the same item.
        let doc = Parser::default().parse("* z\n+\n\"a\"\n-- me\n+\nb");
        let list = doc.child_blocks().next().unwrap();
        let item = list.child_blocks().next().unwrap();

        let contexts: Vec<_> = item.child_blocks().map(|b| b.raw_context()).collect();

        assert_eq!(
            contexts,
            ["paragraph".into(), "quote".into(), "paragraph".into()]
        );
    }

    mod section_heading_suppressed {
        //! A `== …` line inside a quote block or a Markdown-style blockquote is
        //! literal content — a paragraph — not a section heading (matching
        //! Asciidoctor, which only creates sections at the document level or
        //! within a section body).

        use crate::tests::prelude::*;

        fn assert_literal_heading(input: &str) {
            let doc = Parser::default().parse(input);

            // No section heading was recognized, so nothing renders as an
            // `<h2>`.
            assert_xpath(&doc, "//h2", 0);

            // The line survives as ordinary paragraph content.
            assert!(rendered_paragraphs(&doc).contains(&"== not a heading".to_string()));
        }

        #[test]
        fn quote_block() {
            assert_literal_heading("____\n== not a heading\n____\n");
        }

        #[test]
        fn markdown_blockquote() {
            assert_literal_heading("> == not a heading\n");
        }
    }

    mod inline_trees {
        #![allow(clippy::unwrap_used)]
        #![allow(clippy::panic)]

        use crate::{
            HasSpan, Parser, Span,
            blocks::{Block, QuoteBlock},
            inlines::{CharRef, InlineNode},
        };

        /// Prints an inline tree compactly: `Strong[Text("Abraham")]`, etc.
        fn tree(nodes: &[InlineNode<'_>]) -> String {
            nodes
                .iter()
                .map(|node| match node {
                    InlineNode::Text { value, .. } => format!("Text({:?})", value.as_ref()),
                    InlineNode::CharRef {
                        value: CharRef::Special(c),
                        ..
                    } => format!("Special({c:?})"),
                    InlineNode::CharRef {
                        value: CharRef::Replacement(r),
                        ..
                    } => format!("Replacement({r:?})"),
                    InlineNode::Styled(styled) => {
                        format!("{:?}[{}]", styled.variant, tree(&styled.children))
                    }
                    // Only reached if a test meets a node kind it does not
                    // expect; it exists to fail that test loudly.
                    other => panic!("unexpected inline node {other:?}"),
                })
                .collect::<Vec<_>>()
                .join(", ")
        }

        fn with_quote(input: &str, check: impl FnOnce(&QuoteBlock<'_>)) {
            let mut parser = Parser::default();
            let block = Block::parse(Span::new(input), &mut parser)
                .unwrap_if_no_warnings()
                .unwrap()
                .item;

            match &block {
                Block::Quote(quote) => check(quote),
                other => panic!("expected a quote block, got {other:?}"),
            }
        }

        /// Asserts the attribution and citation trees of the quote parsed from
        /// `input`.
        fn assert_trees(input: &str, attribution: Option<&str>, citetitle: Option<&str>) {
            with_quote(input, |quote| {
                assert_eq!(
                    quote.attribution_inlines().map(tree).as_deref(),
                    attribution
                );
                assert_eq!(quote.citetitle_inlines().map(tree).as_deref(), citetitle);
            });
        }

        #[test]
        fn quoted_paragraph_attribution_line() {
            assert_trees(
                "\"Four score and seven years ago...\"\n-- *Abraham* Lincoln, _Gettysburg Address_",
                Some(r#"Strong[Text("Abraham")], Text(" Lincoln")"#),
                Some(r#"Emphasis[Text("Gettysburg Address")]"#),
            );
        }

        #[test]
        fn markdown_attribution_line() {
            assert_trees(
                "> Four score and seven years ago...\n> -- *Abraham* Lincoln, _Gettysburg Address_",
                Some(r#"Strong[Text("Abraham")], Text(" Lincoln")"#),
                Some(r#"Emphasis[Text("Gettysburg Address")]"#),
            );
        }

        #[test]
        fn unquoted_attribute_values_are_literal_text() {
            assert_trees(
                "[quote, *Abraham* Lincoln, _Gettysburg Address_]\n____\nFour score...\n____",
                Some(r#"Text("*Abraham* Lincoln")"#),
                Some(r#"Text("_Gettysburg Address_")"#),
            );

            assert_trees(
                "[quote, Tom & Jerry <cartoon>, Looney Tunes]\n____\nThat's all folks!\n____",
                Some(r#"Text("Tom & Jerry <cartoon>")"#),
                Some(r#"Text("Looney Tunes")"#),
            );
        }

        #[test]
        fn double_quoted_attribute_value_is_literal_text() {
            assert_trees(
                "[quote, \"*Abraham* Lincoln\"]\n____\nFour score...\n____",
                Some(r#"Text("*Abraham* Lincoln")"#),
                None,
            );
        }

        #[test]
        fn single_quoted_attribute_values_are_substituted() {
            assert_trees(
                "[quote, '*Abraham* Lincoln', '_Gettysburg Address_']\n____\nFour score...\n____",
                Some(r#"Strong[Text("Abraham")], Text(" Lincoln")"#),
                Some(r#"Emphasis[Text("Gettysburg Address")]"#),
            );
        }

        #[test]
        fn single_quoted_attribute_value_with_escaped_quote() {
            with_quote(
                "[quote, 'Mother O\\'Brien & *co*']\n____\nx\n____",
                |quote| {
                    assert_eq!(
                        quote.attribution(),
                        Some("Mother O&#8217;Brien &amp; <strong>co</strong>")
                    );
                    assert_eq!(
                        quote.attribution_inlines().map(tree).as_deref(),
                        Some(
                            r#"Text("Mother O"), Replacement("’"), Text("Brien "), Special('&'), Text(" "), Strong[Text("co")]"#
                        )
                    );
                },
            );
        }

        #[test]
        fn named_attribute_values() {
            assert_trees(
                "[quote, attribution='*Abraham* Lincoln', citetitle=Gettysburg Address]\n____\nx\n____",
                Some(r#"Strong[Text("Abraham")], Text(" Lincoln")"#),
                Some(r#"Text("Gettysburg Address")"#),
            );
        }

        #[test]
        fn special_characters_in_attribution_line() {
            assert_trees(
                "\"That's all folks!\"\n-- Tom & Jerry <cartoon>, Looney Tunes",
                Some(
                    r#"Text("Tom "), Special('&'), Text(" Jerry "), Special('<'), Text("cartoon"), Special('>')"#,
                ),
                Some(r#"Text("Looney Tunes")"#),
            );
        }

        #[test]
        fn attribution_without_citation() {
            assert_trees(
                "\"Quoted.\"\n-- *Somebody*",
                Some(r#"Strong[Text("Somebody")]"#),
                None,
            );
        }

        #[test]
        fn no_attribution_or_citation() {
            assert_trees("____\nx\n____", None, None);
            assert_trees("[quote]\n____\nx\n____", None, None);
            assert_trees("> just a quote", None, None);
        }

        #[test]
        fn rendered_text_is_the_rendered_form_of_the_tree() {
            with_quote(
                "\"Four score...\"\n-- *Abraham* Lincoln, _Gettysburg Address_",
                |quote| {
                    assert_eq!(
                        quote.attribution(),
                        Some("<strong>Abraham</strong> Lincoln")
                    );
                    assert_eq!(quote.citetitle(), Some("<em>Gettysburg Address</em>"));
                },
            );
        }

        #[test]
        fn quoted_paragraph_tree_carries_document_spans() {
            with_quote("\"Quoted.\"\n--  Abe _Lincoln_ ,  Address\n", |quote| {
                let attribution = quote.attribution_inlines().unwrap();
                let first = attribution.first().unwrap().span();
                assert_eq!(first.data(), "Abe ");
                assert_eq!((first.line(), first.col(), first.byte_offset()), (2, 5, 14));

                let citetitle = quote.citetitle_inlines().unwrap();
                let first = citetitle.first().unwrap().span();
                assert_eq!(first.data(), "Address");
                assert_eq!(
                    (first.line(), first.col(), first.byte_offset()),
                    (2, 22, 31)
                );
            });
        }

        #[test]
        fn markdown_tree_carries_document_spans() {
            with_quote("> Quoted.\n>\n> -- Abe, _Address_\n", |quote| {
                let attribution = quote.attribution_inlines().unwrap();
                let first = attribution.first().unwrap().span();
                assert_eq!(first.data(), "Abe");
                assert_eq!((first.line(), first.col(), first.byte_offset()), (3, 6, 17));

                let citetitle = quote.citetitle_inlines().unwrap();
                let first = citetitle.first().unwrap().span();
                assert_eq!(first.data(), "_Address_");
                assert_eq!(
                    (first.line(), first.col(), first.byte_offset()),
                    (3, 11, 22)
                );
            });
        }

        #[test]
        fn markdown_lazy_continuation_attribution_line() {
            // A line with no `>` marker is a lazy continuation; an attribution
            // line written that way is still recognized.
            assert_trees(
                "> Quoted.\n-- *Abe*, Address",
                Some(r#"Strong[Text("Abe")]"#),
                Some(r#"Text("Address")"#),
            );
        }
    }

    /// `substitution_group()` reports the group the block's own content got
    /// (issue #1769).
    mod substitution_group {
        use pretty_assertions_sorted::assert_eq;

        use crate::{content::SubstitutionStep, tests::prelude::*};

        #[track_caller]
        fn check(source: &str, context: &str, expected: SubstitutionGroup, rendered: Option<&str>) {
            let doc = Parser::default().parse(source);
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.resolved_context().as_ref(), context);
            assert_eq!(block.substitution_group(), expected);
            assert_eq!(block.rendered_content(), rendered);
        }

        fn quotes_only() -> SubstitutionGroup {
            SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes])
        }

        #[test]
        fn styled_paragraph() {
            check(
                "[quote]\n*a* <b>",
                "quote",
                SubstitutionGroup::Normal,
                Some("<strong>a</strong> &lt;b&gt;"),
            );
            check(
                "[quote,subs=none]\n*a* <b>",
                "quote",
                SubstitutionGroup::None,
                Some("*a* <b>"),
            );
            check(
                "[verse,subs=none]\n*a* <b>",
                "verse",
                SubstitutionGroup::None,
                Some("*a* <b>"),
            );
            check(
                "[quote,subs=quotes]\n*a* <b>",
                "quote",
                quotes_only(),
                Some("<strong>a</strong> <b>"),
            );
        }

        #[test]
        fn quoted_paragraph() {
            check(
                "\"*a* <b>\"\n-- me",
                "quote",
                SubstitutionGroup::Normal,
                Some("<strong>a</strong> &lt;b&gt;"),
            );
            check(
                "[subs=none]\n\"*a* <b>\"\n-- me",
                "quote",
                SubstitutionGroup::None,
                Some("*a* <b>"),
            );
        }

        #[test]
        fn delimited_verse() {
            check(
                "[verse]\n____\n*a* <b>\n____",
                "verse",
                SubstitutionGroup::Normal,
                Some("<strong>a</strong> &lt;b&gt;"),
            );
            check(
                "[verse,subs=none]\n____\n*a* <b>\n____",
                "verse",
                SubstitutionGroup::None,
                Some("*a* <b>"),
            );
            check(
                "[verse,subs=quotes]\n--\n*a* <b>\n--",
                "verse",
                quotes_only(),
                Some("<strong>a</strong> <b>"),
            );
        }

        #[test]
        fn callouts_step_with_no_callout_is_dropped() {
            // Asciidoctor's parser drops it too (compare issue #1583).
            check(
                "[verse,subs=\"quotes,callouts\"]\n____\n*a* <b>\n____",
                "verse",
                quotes_only(),
                Some("<strong>a</strong> <b>"),
            );
            check(
                "[subs=\"quotes,callouts\"]\n\"*a* <b>\"\n-- me",
                "quote",
                quotes_only(),
                Some("<strong>a</strong> <b>"),
            );
            check(
                "[quote,subs=\"quotes,callouts\"]\n*a* <b>",
                "quote",
                quotes_only(),
                Some("<strong>a</strong> <b>"),
            );
        }

        #[test]
        fn quote_that_contains_blocks_reports_normal() {
            // `subs` has no effect on the blocks inside, which are converted
            // normally, as in Asciidoctor.
            for source in [
                "[subs=none]\n____\n*a* <b>\n____",
                "[quote,subs=none]\n____\n*a* <b>\n____",
                "[quote,subs=none]\n--\n*a* <b>\n--",
                "[subs=none]\n> *a* <b>",
            ] {
                check(source, "quote", SubstitutionGroup::Normal, None);

                let doc = Parser::default().parse(source);
                let quote = doc.child_blocks().next().unwrap();
                let inner = quote.child_blocks().next().unwrap();
                assert_eq!(inner.substitution_group(), SubstitutionGroup::Normal);
                assert_eq!(
                    inner.rendered_content(),
                    Some("<strong>a</strong> &lt;b&gt;")
                );
            }
        }
    }
}
