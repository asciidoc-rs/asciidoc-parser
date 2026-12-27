use std::sync::LazyLock;

use regex::Regex;

use crate::{
    HasSpan, Parser, Span,
    attributes::{Attrlist, ElementAttribute},
    blocks::{
        AdmonitionBlock, Break, BreakType, CompoundDelimitedBlock, ContentModel, IsBlock,
        IsBlockSealed, ListBlock, ListItem, ListItemMarker, MediaBlock, Preamble, QuoteBlock,
        RawDelimitedBlock, SectionBlock, SimpleBlock, TableBlock, TocBlock, context_accepts_style,
        is_built_in_context,
        media::TargetResolution,
        metadata::{AnchorReftext, BlockMetadata, MetadataContext},
        simple::{is_comment_line, starts_new_block},
        starts_with_admonition_label,
    },
    content::{Content, SubstitutionGroup, apply_reftext_subs},
    document::{Attribute, InterpretedValue, RefType, title_refs::ResolvedTitles},
    inlines::InlineNode,
    parser::{InlineRenderer, ReferenceResolver, ReferenceWarnings, TitleValues, XrefSignifier},
    span::MatchedItem,
    strings::CowStr,
    warnings::{MatchAndWarnings, Warning, WarningKind},
};

/// **Block elements** form the main structure of an AsciiDoc document, starting
/// with the document itself.
///
/// A block element (aka **block**) is a discrete, line-oriented chunk of
/// content in an AsciiDoc document. Once parsed, that chunk of content becomes
/// a block element in the parsed document model. Certain blocks may contain
/// other blocks, so we say that blocks can be nested. The converter visits each
/// block in turn, in document order, converting it to a corresponding chunk of
/// output.
///
/// This enum represents all of the block types that are understood directly by
/// this parser and also implements the [`IsBlock`] trait.
#[derive(Clone, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum Block<'src> {
    /// A block that’s treated as contiguous lines of paragraph text (and
    /// subject to normal substitutions) (e.g., a paragraph block).
    Simple(SimpleBlock<'src>),

    /// A media block is used to represent an image, video, or audio block
    /// macro.
    Media(MediaBlock<'src>),

    /// A section helps to partition the document into a content hierarchy.
    /// May also be a part, chapter, or special section.
    Section(SectionBlock<'src>),

    /// A list contains a sequence of items prefixed with symbol, such as a disc
    /// (aka bullet). Each individual item in the list is represented by a
    /// [`ListItem`].
    List(ListBlock<'src>),

    /// A list item is a special kind of block that is a member of a
    /// [`ListBlock`] and contains one or more blocks attached to it.
    ListItem(ListItem<'src>),

    /// A delimited block that contains verbatim, raw, or comment text. The
    /// content between the matching delimiters is not parsed for block
    /// syntax.
    RawDelimited(RawDelimitedBlock<'src>),

    /// A delimited block that can contain other blocks.
    CompoundDelimited(CompoundDelimitedBlock<'src>),

    /// An admonition draws attention to a statement by taking it out of the
    /// content's flow and labeling it with a priority (e.g., a note or a
    /// warning).
    Admonition(AdmonitionBlock<'src>),

    /// A blockquote: a quote, prose excerpt, or verse, optionally attributed to
    /// a person and a source citation.
    Quote(QuoteBlock<'src>),

    /// A table block arranges content into a grid of rows and columns.
    Table(TableBlock<'src>),

    /// Content between the end of the document header and the first section
    /// title in the document body is called the preamble.
    Preamble(Preamble<'src>),

    /// A thematic or page break.
    Break(Break<'src>),

    /// The `toc::[]` block macro, marking where a table of contents should be
    /// rendered under `toc-placement: macro`.
    Toc(TocBlock<'src>),

    /// When an attribute is defined in the document body using an attribute
    /// entry, that’s simply referred to as a document attribute.
    DocumentAttribute(Attribute<'src>),
}

impl<'src> std::fmt::Debug for Block<'src> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Block::Simple(block) => f.debug_tuple("Block::Simple").field(block).finish(),
            Block::Media(block) => f.debug_tuple("Block::Media").field(block).finish(),
            Block::Section(block) => f.debug_tuple("Block::Section").field(block).finish(),
            Block::List(block) => f.debug_tuple("Block::List").field(block).finish(),
            Block::ListItem(block) => f.debug_tuple("Block::ListItem").field(block).finish(),

            Block::RawDelimited(block) => {
                f.debug_tuple("Block::RawDelimited").field(block).finish()
            }

            Block::CompoundDelimited(block) => f
                .debug_tuple("Block::CompoundDelimited")
                .field(block)
                .finish(),

            Block::Admonition(block) => f.debug_tuple("Block::Admonition").field(block).finish(),
            Block::Quote(block) => f.debug_tuple("Block::Quote").field(block).finish(),
            Block::Table(block) => f.debug_tuple("Block::Table").field(block).finish(),
            Block::Preamble(block) => f.debug_tuple("Block::Preamble").field(block).finish(),
            Block::Break(break_) => f.debug_tuple("Block::Break").field(break_).finish(),
            Block::Toc(block) => f.debug_tuple("Block::Toc").field(block).finish(),

            Block::DocumentAttribute(block) => f
                .debug_tuple("Block::DocumentAttribute")
                .field(block)
                .finish(),
        }
    }
}

/// Outcome of attempting to parse a single [`Block`].
///
/// Most blocks parse to [`Parsed`](Self::Parsed). [`Dropped`](Self::Dropped)
/// covers input that was consumed but yields no block — a drop-line block
/// macro, or block metadata (such as a lone empty `[[]]` anchor) that decorates
/// no block — which the parser must distinguish both from a successful parse
/// and from "no block matched" (so the block-collection loops advance past the
/// consumed source rather than spinning or mis-parsing it).
// `Parsed` embeds a `Block`, which is itself a large enum (see the matching
// allow on `Block`). This outcome is short-lived and returned by value on the
// hot parse path, so boxing it would just trade the size for an allocation.
#[allow(clippy::large_enum_variant)]
pub(crate) enum BlockParseOutcome<'src> {
    /// A block was parsed.
    Parsed(MatchedItem<'src, Block<'src>>),

    /// The input was consumed but yielded no block, so parsing must resume at
    /// the contained span (where the consumed input ends) rather than treat the
    /// source as unmatched. Two cases produce this:
    ///
    /// * A block macro whose target referenced a missing attribute under
    ///   `attribute-missing=drop-line`, which Asciidoctor discards entirely.
    ///
    /// * Block metadata that named nothing and decorates no block — notably a
    ///   lone empty `[[]]` anchor at the end of a block scope — which is
    ///   dropped rather than rendered.
    Dropped(Span<'src>),

    /// No block matched. This happens only for empty or all-blank input.
    NoMatch,

    /// Block metadata was followed by one or more attribute entries before the
    /// block it decorates (e.g. `.Title` / `:name: value` / paragraph).
    ///
    /// The entries have already been applied to the parser. They come first in
    /// document order, so a block-collection loop that keeps attribute entries
    /// emits each as a [`Block::DocumentAttribute`] ahead of `outcome`, which
    /// is the decorated block. Note that the decorated block's span starts at
    /// its metadata and so encloses the entries' spans.
    AfterAttributeEntries {
        /// The attribute entries, in source order.
        entries: Vec<Attribute<'src>>,

        /// The outcome for the block the metadata decorates. Never itself an
        /// `AfterAttributeEntries`.
        outcome: Box<BlockParseOutcome<'src>>,
    },
}

impl<'src> BlockParseOutcome<'src> {
    /// Separate any attribute entries that preceded the block from the
    /// outcome for the block itself.
    pub(crate) fn split_attribute_entries(self) -> (Vec<Attribute<'src>>, Self) {
        match self {
            Self::AfterAttributeEntries { entries, outcome } => (entries, *outcome),
            other => (vec![], other),
        }
    }
}

impl<'src> Block<'src> {
    /// Parse a block of any type and return a `Block` that describes it.
    ///
    /// Consumes any blank lines before and after the block.
    ///
    /// This is a test-only convenience wrapper over
    /// [`parse_with_outcome`](Self::parse_with_outcome) that flattens the
    /// drop-line outcome to an `Option`; production code uses
    /// `parse_with_outcome` so it can react to a dropped block.
    #[cfg(test)]
    pub(crate) fn parse(
        source: Span<'src>,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>> {
        let MatchAndWarnings { item, warnings } =
            Self::parse_internal(source, parser, None, false, false, false);

        MatchAndWarnings {
            item: match item.split_attribute_entries().1 {
                BlockParseOutcome::Parsed(mi) => Some(mi),
                _ => None,
            },
            warnings,
        }
    }

    /// Parse a block of any type, returning the full [`BlockParseOutcome`] so a
    /// block-collection loop can advance past a block that was dropped at parse
    /// time (`attribute-missing=drop-line`). Consumes any blank lines before
    /// and after the block.
    ///
    /// This is the entry point used by production block-collection loops.
    pub(crate) fn parse_with_outcome(
        source: Span<'src>,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, BlockParseOutcome<'src>> {
        Self::parse_internal(source, parser, None, false, false, false)
    }

    /// Parse a block of any type and return a `Block` that describes it.
    ///
    /// Will terminate early when parsing certain block types within a list
    /// context.
    ///
    /// Consumes any blank lines before and after the block.
    ///
    /// If `is_continuation` is true, this content was attached via a `+`
    /// continuation marker and literal blocks should preserve their
    /// indentation.
    ///
    /// If `is_continued_below_metadata` is true, `source` begins with block
    /// metadata that isn't attached itself, but the block is, by a continuation
    /// somewhere below the first of the metadata lines. A paragraph there still
    /// ends at any list item line, as an unattached one does.
    ///
    /// If `is_text_only` is true, the block is a paragraph with a block style
    /// that sits directly below the item's own text, with no continuation to
    /// attach it. A first line that looks like a block macro or a break is then
    /// text.
    pub(crate) fn parse_for_list_item(
        source: Span<'src>,
        parser: &mut Parser,
        parent_list_markers: &[ListItemMarker<'src>],
        is_continuation: bool,
        is_continued_below_metadata: bool,
        is_text_only: bool,
    ) -> MatchAndWarnings<'src, BlockParseOutcome<'src>> {
        Self::parse_internal(
            source,
            parser,
            Some(parent_list_markers),
            is_continuation,
            is_continued_below_metadata,
            is_text_only,
        )
    }

    /// Shared parser for [`parse_with_outcome`](Self::parse_with_outcome) and
    /// [`parse_for_list_item`](Self::parse_for_list_item).
    ///
    /// This wraps [`parse_internal_inner`](Self::parse_internal_inner) so that
    /// every parsed block — whichever branch produced it — passes through the
    /// unknown-block-style check on the way out. Every block is born here (the
    /// block-collection loops call one of the public `parse_*` entry points,
    /// which funnel into this), so this is the single point at which a declared
    /// style that this parser could not act on is diagnosed.
    fn parse_internal(
        source: Span<'src>,
        parser: &mut Parser,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
        is_continuation: bool,
        is_continued_below_metadata: bool,
        is_text_only: bool,
    ) -> MatchAndWarnings<'src, BlockParseOutcome<'src>> {
        // The span at which the block's content begins, once its metadata
        // (title, anchor, attribute list) has been read.
        // `parse_internal_inner` fills this in so an unknown-style
        // diagnostic can anchor at the block's delimiter or
        // first content line rather than at the preceding style-attribute line.
        let mut content_start: Option<Span<'src>> = None;

        // Attribute entries that sat between the block's metadata and its
        // content. `parse_internal_inner` has already applied them.
        let mut attribute_entries: Vec<Attribute<'src>> = vec![];

        let mut result = Self::parse_internal_inner(
            source,
            parser,
            parent_list_markers,
            is_continuation,
            is_continued_below_metadata,
            is_text_only,
            &mut content_start,
            &mut attribute_entries,
        );

        // Record a DEBUG-severity diagnostic when a block declared a style this
        // parser does not recognize for its context. The block keeps the
        // default context implied by its syntax (the style is retained but
        // otherwise ignored); Asciidoctor logs the same condition at debug
        // level (below its default WARN threshold), so this is surfaced only
        // for a host that opts in to low-severity diagnostics.
        if let BlockParseOutcome::Parsed(matched_item) = &result.item
            && let Some(warning) = unknown_block_style_warning(&matched_item.item)
        {
            // Anchor the diagnostic at the block's first content line — the
            // delimiter of a delimited block, or the opening line of a
            // paragraph — matching Asciidoctor, which reports
            // `unknown style for …` at that line rather than at the
            // `[style]` line above it. `content_start` is
            // always set when a block carries a declared style (that requires
            // an attribute list, which only the metadata path
            // parses).
            let span = content_start
                .unwrap_or_else(|| matched_item.item.span())
                .take_normalized_line()
                .item;

            result.warnings.push(Warning::new(span, warning));
        }

        if !attribute_entries.is_empty() {
            result.item = BlockParseOutcome::AfterAttributeEntries {
                entries: attribute_entries,
                outcome: Box::new(result.item),
            };
        }

        result
    }

    /// Shared parser body for [`parse_internal`](Self::parse_internal).
    #[allow(clippy::too_many_arguments)]
    fn parse_internal_inner(
        source: Span<'src>,
        parser: &mut Parser,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
        is_continuation: bool,
        is_continued_below_metadata: bool,
        is_text_only: bool,
        content_start: &mut Option<Span<'src>>,
        attribute_entries: &mut Vec<Attribute<'src>>,
    ) -> MatchAndWarnings<'src, BlockParseOutcome<'src>> {
        // Optimization: If the first line doesn't match any of the early
        // indications for delimited blocks, titles, or attrlists, we
        // can skip directly to treating this as a simple block. That
        // saves quite a bit of parsing time.
        let first_line = source.take_line().item.discard_whitespace();

        // If it does contain any of those markers, we fall through to the more
        // costly tests below which can more accurately classify the
        // upcoming block.
        if let Some(first_char) = first_line.chars().next()
            && !matches!(
                first_char,
                '.' | '#'
                    | '='
                    | '/'
                    | '-'
                    | '+'
                    | '*'
                    | '_'
                    | '`'
                    | '['
                    | ':'
                    | '\''
                    | '<'
                    | '>'
                    | '"'
                    | '•'
            )
            && !first_line.contains("::")
            && !first_line.contains(";;")
            && !TableBlock::is_table_delimiter(&first_line)
            && !ListItemMarker::starts_with_marker(first_line)
            && !starts_with_admonition_label(first_line)
            && parent_list_markers.is_none()
            && parser.pending_block_title.is_none()
            && let Some(MatchedItem {
                item: simple_block,
                after,
            }) = SimpleBlock::parse_fast(source, parser)
        {
            let mut warnings = vec![];
            let block = Self::Simple(simple_block);

            // This fast path only handles a metadata-free simple block, so
            // there is no `[[id,reftext]]` anchor reftext to
            // resolve.
            Self::register_block_id(&block, None, parser, &mut warnings);

            return MatchAndWarnings {
                item: BlockParseOutcome::Parsed(MatchedItem { item: block, after }),
                warnings,
            };
        }

        // Look for document attributes first since these don't support block
        // metadata.
        if first_line.starts_with(':')
            && (first_line.ends_with(':') || first_line.contains(": "))
            && let Some(attr) = Attribute::parse(source, parser)
        {
            let mut warnings: Vec<Warning<'src>> = vec![];
            parser.set_attribute_from_body(&attr.item, &mut warnings);

            return MatchAndWarnings {
                item: BlockParseOutcome::Parsed(MatchedItem {
                    item: Self::DocumentAttribute(attr.item),
                    after: attr.after,
                }),
                warnings,
            };
        }

        // Optimization not possible; start by looking for block metadata
        // (title, attrlist, etc.). An attribute entry between the metadata and
        // its block is applied here, and the metadata moves on to the block
        // after it.
        let metadata_context = match parent_list_markers {
            Some(markers) => {
                MetadataContext::list_item(markers, is_continuation || is_continued_below_metadata)
            }
            None => MetadataContext::Block,
        };

        let MatchAndWarnings {
            item: mut metadata,
            mut warnings,
        } = BlockMetadata::parse_with_attribute_entries(source, metadata_context, parser);

        *attribute_entries = std::mem::take(&mut metadata.attribute_entries);

        // A block title stashed by an enclosing section heading (see
        // `SectionBlock::parse`) is claimed by the next block parsed — this
        // one. A title of the block's own wins, discarding the carried title.
        // The carried title has no source line adjacent to this block, so
        // `title_source` stays `None` (the same shape as a `title=` attribute).
        if let Some(pending_title) = parser.pending_block_title.take()
            && metadata.title.is_none()
        {
            metadata.claim_title(pending_title, parser);
        }

        // Expose the content start (past the metadata) so `parse_internal` can
        // anchor an unknown-style diagnostic at the block's delimiter or first
        // content line. Every block-type dispatch below reads its content from
        // here, so this is the block's true starting line whichever branch
        // wins.
        *content_start = Some(metadata.block_start);

        // The comment lines between a list continuation and the block that it
        // attaches are read as they are if the continuation is above the
        // metadata.
        let is_continuation = is_continuation
            || (is_continued_below_metadata
                && is_comment_line(metadata.block_start.take_normalized_line().item.data()));

        // Resolve attribute references in a `[[id,reftext]]` anchor reftext
        // now, while the parser still holds the attributes in effect
        // where the anchor appears. A compound block's body (parsed
        // below) can redefine those attributes, so deferring this to
        // registration — after the body — would record the wrong value.
        // The result is threaded into `block_reftext`.
        let anchor_reftext = metadata.resolve_anchor_reftext(parser);

        // A `literal`, `listing`, or `source` block style with no delimited
        // block below it marks a verbatim *paragraph*. Asciidoctor reads its
        // lines raw, up to the next blank line (`build_block` with the
        // `:verbatim` content model, reached before any other block start is
        // tried), so a first line that looks like a list item, a break, an
        // admonition, a block macro, or a Markdown blockquote is just text.
        // Only a section title still takes precedence (checked first, below).
        // The
        // exception is a style set on the delimiter line of a structural
        // container, where it masquerades over that container (e.g.
        // `[literal]` on a `----` listing, on a `....` literal, or on a
        // `--` open block); those cases must fall through to the
        // delimited-block parsers.
        let is_verbatim_paragraph = matches!(
            metadata.attrlist.as_ref().and_then(|a| a.block_style()),
            Some("literal" | "listing" | "source")
        ) && {
            let first_line = metadata.block_start.take_normalized_line().item;
            !RawDelimitedBlock::is_valid_delimiter(&first_line)
                && !CompoundDelimitedBlock::is_valid_delimiter(&first_line)
                && !TableBlock::is_table_delimiter(&first_line)
        };

        // A section title wins over any block style the metadata declares.
        // Asciidoctor looks for a section (`is_next_line_section?`) before it
        // reads the next block, so `[verse]`, `[quote]`, `[NOTE]`, or
        // `[source]` above `== Title` decorates that section rather than
        // styling the title line as block text. Only `discrete` and `float`
        // differ: they make a discrete heading, which `SectionBlock` builds.
        //
        // This must run before the styled-block parsers below, since each
        // would otherwise claim the title line as its first line. A delimiter
        // line (`____`, `====`, and the rest) is never a section title (see
        // `may_start_section_title`), so delimited blocks are unaffected, and
        // inside one `SectionBlock` declines (it tracks `in_delimited_block`).
        // Asciidoctor never reads a section inside a list item, so the style
        // keeps its block there; a discrete heading is an ordinary block,
        // though, and is still read there.
        if may_start_section_title(metadata.block_start.data())
            && (parent_list_markers.is_none() || metadata.is_discrete())
            && let Some(mi_section_block) = SectionBlock::parse(&metadata, parser, &mut warnings)
        {
            // A line that looks like a section title might be some other kind
            // of block, so we continue quietly if `SectionBlock` rejects it.
            return MatchAndWarnings {
                item: BlockParseOutcome::Parsed(MatchedItem {
                    item: Self::Section(mi_section_block.item),
                    after: mi_section_block.after,
                }),
                warnings,
            };
        }

        // Asciidoctor tries the block macros on the first line of any block but
        // a delimited one or a verbatim paragraph (the `verse` style is
        // verbatim too), and before it applies a paragraph style. A line that
        // has the form of a block macro is never a delimiter.
        if !is_verbatim_paragraph
            && !is_text_only
            && metadata.attrlist.as_ref().and_then(|a| a.block_style()) != Some("verse")
        {
            // A paragraph reads past the comment lines above its text.
            let mut start = metadata.block_start;
            let mut line = start.take_normalized_line();
            while is_comment_line(line.item.data()) {
                start = line.after;
                line = start.take_normalized_line();
            }

            // It ends above a line that might start another kind of block,
            // though. That line is then parsed, and diagnosed, on its own.
            if let Some(warning) = unknown_block_macro_warning(line.item)
                && (start.byte_offset() == metadata.block_start.byte_offset()
                    || (parent_list_markers.is_some() && !is_continuation)
                    || !starts_new_block(start, parser, parent_list_markers))
            {
                warnings.push(warning);
            }
        }

        // A style is applied to a paragraph only once Asciidoctor has ruled out
        // a break, a block macro, and a list on the first line, so an
        // admonition or `quote` style above one of those styles that block
        // instead (`[NOTE]` above `* a` is a list with the style `NOTE`).
        // `verse` is the exception: as a verbatim style it reads the lines
        // raw before any of those is tried.
        let style_yields_to_block = !is_verbatim_paragraph
            && !is_text_only
            && metadata
                .attrlist
                .as_ref()
                .and_then(|a| a.block_style())
                .is_some_and(|style| style != "verse")
            && starts_break_macro_or_list(&metadata, parser, parent_list_markers.is_none());

        if !is_verbatim_paragraph {
            if !style_yields_to_block
                && let Some(mut adm_maw) =
                    AdmonitionBlock::parse(&metadata, parser, parent_list_markers, is_continuation)
                && let Some(adm) = adm_maw.item
            {
                if !adm_maw.warnings.is_empty() {
                    warnings.append(&mut adm_maw.warnings);
                }

                let mut block = Self::Admonition(adm.item);

                block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);

                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: block,
                        after: adm.after,
                    }),
                    warnings,
                };
            }

            if !style_yields_to_block
                && let Some(mut quote_maw) =
                    QuoteBlock::parse(&metadata, parser, parent_list_markers, is_continuation)
                && let Some(quote) = quote_maw.item
            {
                if !quote_maw.warnings.is_empty() {
                    warnings.append(&mut quote_maw.warnings);
                }

                let mut block = Self::Quote(quote.item);

                block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);

                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: block,
                        after: quote.after,
                    }),
                    warnings,
                };
            }

            if let Some(mut rdb_maw) = RawDelimitedBlock::parse(&metadata, parser)
                && let Some(rdb) = rdb_maw.item
            {
                if !rdb_maw.warnings.is_empty() {
                    warnings.append(&mut rdb_maw.warnings);
                }

                let mut block = Self::RawDelimited(rdb.item);

                block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);

                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: block,
                        after: rdb.after,
                    }),
                    warnings,
                };
            }

            if let Some(mut cdb_maw) = CompoundDelimitedBlock::parse(&metadata, parser)
                && let Some(cdb) = cdb_maw.item
            {
                if !cdb_maw.warnings.is_empty() {
                    warnings.append(&mut cdb_maw.warnings);
                }

                let mut block = Self::CompoundDelimited(cdb.item);

                block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);

                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: block,
                        after: cdb.after,
                    }),
                    warnings,
                };
            }

            if let Some(mut table_maw) = TableBlock::parse(&metadata, parser)
                && let Some(table) = table_maw.item
            {
                if !table_maw.warnings.is_empty() {
                    warnings.append(&mut table_maw.warnings);
                }

                let mut block = Self::Table(table.item);

                block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);

                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: block,
                        after: table.after,
                    }),
                    warnings,
                };
            }
        }

        // Try to discern the block type by scanning the first line.
        let line = metadata.block_start.take_normalized_line();

        if !is_verbatim_paragraph && !is_text_only {
            if line.item.starts_with("image::")
                || line.item.starts_with("video::")
                || line.item.starts_with("audio::")
            {
                let mut media_block_maw = MediaBlock::parse(&metadata, parser);

                if let Some(mut media_block) = media_block_maw.item {
                    // Only propagate warnings from media block parsing if we
                    // think this *is* a media block.
                    // Otherwise, there would likely be too many false
                    // positives.
                    if !media_block_maw.warnings.is_empty() {
                        warnings.append(&mut media_block_maw.warnings);
                    }

                    // Resolve attribute references in the macro target. Under
                    // `attribute-missing=drop-line`, a reference to a missing
                    // attribute drops the entire block (Asciidoctor behavior).
                    if media_block.item.resolve_target(parser) == TargetResolution::Drop {
                        return MatchAndWarnings {
                            item: BlockParseOutcome::Dropped(media_block.after),
                            warnings,
                        };
                    }

                    // Assign the caption only now that the block has survived
                    // `resolve_target`, so a dropped image does not consume the
                    // `figure-number` counter and leave a gap in the numbering.
                    media_block.item.assign_caption(parser);

                    let mut block = Self::Media(media_block.item);

                    block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);

                    return MatchAndWarnings {
                        item: BlockParseOutcome::Parsed(MatchedItem {
                            item: block,
                            after: media_block.after,
                        }),
                        warnings,
                    };
                }

                // This might be some other kind of block, so we don't
                // automatically error out on a parse failure.
            }

            if line.item.starts_with("toc::") {
                let mut toc_block_maw = TocBlock::parse(&metadata, parser);

                if let Some(toc_block) = toc_block_maw.item {
                    // Only propagate warnings from TOC block parsing if we
                    // think this *is* a TOC block.
                    // Otherwise, there would likely be too
                    // many false positives.
                    if !toc_block_maw.warnings.is_empty() {
                        warnings.append(&mut toc_block_maw.warnings);
                    }

                    let mut block = Self::Toc(toc_block.item);

                    block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);

                    return MatchAndWarnings {
                        item: BlockParseOutcome::Parsed(MatchedItem {
                            item: block,
                            after: toc_block.after,
                        }),
                        warnings,
                    };
                }

                // This might be some other kind of block, so we don't
                // automatically error out on a parse failure.
            }
        }

        if !is_verbatim_paragraph {
            if !is_text_only
                && (line.item.starts_with('\'')
                    || line.item.starts_with('-')
                    || line.item.starts_with('*')
                    || line.item.starts_with('_')
                    || line.item.starts_with('<'))
                && let Some(mi_break) = Break::parse(&metadata, parser)
            {
                // Continue quietly if `Break` parser rejects this block.

                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: Self::Break(mi_break.item),
                        after: mi_break.after,
                    }),
                    warnings,
                };
            }

            // Only try to parse as a new list if we're NOT inside a list item
            // context. If we are inside a list context, lists can
            // only be created when the first line is a list item
            // marker (handled above).
            if parent_list_markers.is_none()
                && let Some(mi_list) = ListBlock::parse(&metadata, parser, &mut warnings)
            {
                let mut block = Self::List(mi_list.item);

                // Registered only now that its items are parsed, as Asciidoctor
                // registers a list once `parse_list` has read them all. An ID
                // that something inside the list has already registered (a
                // leading anchor in an item, a block attached to an item, a
                // nested list) keeps that registration, and the list's ID is
                // the duplicate.
                block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);

                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: block,
                        after: mi_list.after,
                    }),
                    warnings,
                };
            }
        }

        // If no other block kind matches, we can always use SimpleBlock, unless
        // there is no text left for it: block metadata with no block below it
        // (at the end of the document or of an enclosing block), which must
        // not spin a block-collection loop that expects another block.
        let simple_block_mi =
            SimpleBlock::parse_in_context(&metadata, parser, parent_list_markers, is_continuation);

        let Some(simple_block_mi) = simple_block_mi else {
            if attribute_entries.is_empty() && !metadata.is_empty() {
                // Metadata that decorates no block is dropped, as Asciidoctor
                // drops it, but it is reported.
                warnings.push(Warning::new(
                    metadata.source,
                    WarningKind::MissingBlockAfterTitleOrAttributeList,
                ));
            }

            // The metadata scan consumed lines that decorate nothing: metadata
            // with no block below it, metadata whose attribute entries have
            // already taken effect (Asciidoctor drops that metadata too), or
            // do-nothing lines such as a lone empty `[[]]` anchor. They are
            // reported as dropped, resuming at `block_start`, so that a
            // block-collection loop advances past them.
            //
            // The test is that `block_start` actually moved past the `source`
            // this call was given, not merely that the source is non-empty. A
            // non-empty source from which the scan consumed *nothing* leaves
            // `block_start == source`, so reporting it as dropped would resume
            // exactly where this call began — a spin (issue #1234). Such a
            // source falls through to `NoMatch`, along with genuinely
            // empty/blank input, and the block-collection loops skip its first
            // line.
            let item = if metadata.block_start.byte_offset() > source.byte_offset() {
                BlockParseOutcome::Dropped(metadata.block_start)
            } else {
                BlockParseOutcome::NoMatch
            };

            return MatchAndWarnings { item, warnings };
        };

        let mut block = Self::Simple(simple_block_mi.item);

        // A list item drops a comment that carries metadata (see
        // `is_comment_with_metadata`), so that metadata decorates nothing and
        // its ID must not reach the catalog, where a cross reference would
        // resolve to it and a later block with the same ID would be reported
        // as a duplicate.
        if parent_list_markers.is_none() || !block.is_comment_with_metadata() {
            block.finish(&metadata, anchor_reftext.as_ref(), parser, &mut warnings);
        }

        MatchAndWarnings {
            item: BlockParseOutcome::Parsed(MatchedItem {
                item: block,
                after: simple_block_mi.after,
            }),
            warnings,
        }
    }

    /// Determine the [`XrefSignifier`] a cross-reference uses to build
    /// `full`/`short` [`xrefstyle`](crate::parser::XrefStyle) text when this
    /// block is the target.
    ///
    /// A signifier is produced only for a captioned block that has no explicit
    /// reftext. It is the block's caption without the trailing `". "`, whether
    /// the caption was numbered automatically (an image → "Figure 1", a titled
    /// table → "Table 1") or supplied by a `caption` attribute
    /// (`[caption="Table A. "]` → "Table A"). A block with an explicit
    /// `reftext` attribute or a `[[id,reftext]]` anchor reftext uses that text
    /// verbatim, so it gets no signifier; neither does an uncaptioned block.
    fn block_signifier<'a>(block: &'a Block<'a>) -> Option<XrefSignifier> {
        // Only captioned blocks are eligible.
        let caption = block.caption()?;

        let has_explicit_reftext =
            Self::reftext_attribute(block).is_some() || block.anchor_reftext().is_some();
        if has_explicit_reftext {
            return None;
        }

        // An automatic caption prefix is "<label> <n>. "; the xrefstyle label
        // is that prefix without its trailing ". " separator (e.g.
        // "Figure 1"). An explicit caption is treated the same way, as in
        // Asciidoctor (`@caption.chomp '. '`), and is otherwise used as it is
        // written.
        let label = caption.strip_suffix(". ").unwrap_or(caption).to_string();
        Some(XrefSignifier {
            label,
            emphasize: false,
        })
    }

    /// Determine the reftext (a.k.a. xreflabel) used as the link text when a
    /// block is the target of a cross reference. Asciidoctor's precedence is:
    /// an explicit reftext — a `reftext` attribute or the reftext supplied
    /// with a block anchor (`[[id,reftext]]`), whichever of the two metadata
    /// lines comes last — and failing that the block title. For a block media
    /// or `toc::[]` macro, a `reftext` inside the macro's brackets wins over
    /// both, as Asciidoctor merges the macro's attributes into the block's
    /// last.
    ///
    /// `anchor_reftext` is the block's `[[id,reftext]]` anchor reftext with its
    /// attribute references already resolved (see
    /// [`BlockMetadata::resolve_anchor_reftext`]).
    ///
    /// An explicit reftext is then run through [`apply_reftext_subs`], as
    /// Asciidoctor's own `reftext` reader does, so the text a cross reference
    /// shows is escaped (and formatted) like any other inline text. The title
    /// branch is already fully substituted. A warning those substitutions
    /// raise is reported at the block's span, where
    /// [`register_block_id`](Self::register_block_id) reports a duplicate ID.
    fn block_reftext<'a>(
        block: &'a Block<'a>,
        anchor_reftext: Option<&AnchorReftext<'_>>,
        parser: &Parser,
    ) -> Option<CowStr<'a>> {
        let macro_reftext = block
            .own_macro_attrlist()
            .and_then(|attrlist| attrlist.named_attribute("reftext"));

        let attribute_reftext = block
            .attrlist()
            .and_then(|attrlist| attrlist.named_attribute("reftext"));

        let explicit = match macro_reftext {
            Some(attr) => Some(attr.value()),
            None => {
                AnchorReftext::last_explicit(attribute_reftext.map(|a| a.value()), anchor_reftext)
            }
        };

        match explicit {
            Some(explicit) => Some(CowStr::from(apply_reftext_subs(
                explicit,
                block.span(),
                parser,
            ))),
            None => block.title().map(CowStr::from),
        }
    }

    /// Returns the attribute list inside the block's own brackets, if the block
    /// is a macro that has one.
    fn own_macro_attrlist(&self) -> Option<&Attrlist<'src>> {
        match self {
            Self::Media(media) => Some(media.macro_attrlist()),
            Self::Toc(toc) => Some(toc.macro_attrlist()),
            _ => None,
        }
    }

    /// Returns the block's `reftext` attribute, if any.
    ///
    /// For a block media or `toc::[]` macro, a `reftext` inside the macro's
    /// brackets wins over one in the attribute list above it, as Asciidoctor
    /// merges the macro's attributes into the block's last.
    fn reftext_attribute<'a>(block: &'a Block<'a>) -> Option<&'a ElementAttribute<'a>> {
        let macro_reftext = block
            .own_macro_attrlist()
            .and_then(|attrlist| attrlist.named_attribute("reftext"));

        macro_reftext.or_else(|| {
            block
                .attrlist()
                .and_then(|attrlist| attrlist.named_attribute("reftext"))
        })
    }

    /// Completes the block's title, now that the block is parsed, and then
    /// registers the block's ID, if it has one, with the catalog. Reports a
    /// duplicate ID in `warnings`.
    ///
    /// `anchor_reftext` is the block's `[[id,reftext]]` anchor reftext with
    /// its attribute references already resolved, as
    /// [`block_reftext`](Self::block_reftext) describes.
    ///
    /// Besides [`parse_internal_inner`](Self::parse_internal_inner), this is
    /// for a list nested in a list item, which [`ListItem`] parses itself.
    pub(crate) fn finish(
        &mut self,
        metadata: &BlockMetadata<'src>,
        anchor_reftext: Option<&AnchorReftext<'_>>,
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) {
        self.complete_title(metadata, parser);
        Self::register_block_id(self, anchor_reftext, parser, warnings);
    }

    /// Substitutes the block's title again if it depends on what is known once
    /// the block is parsed (see [`BlockMetadata::title_replay`]).
    fn complete_title(&mut self, metadata: &BlockMetadata<'src>, parser: &mut Parser) {
        let Some(replay) = &metadata.title_replay else {
            return;
        };

        let values = if metadata.title_is_converted_with_block() {
            TitleValues::Now
        } else {
            let context = match self {
                Self::Media(_) => "figure".to_owned(),
                _ => self.resolved_context().to_string(),
            };

            let name = format!("{context}-number");

            // The attribute holds the number of the latest block in this
            // context, which might be a nested one if this block isn't
            // numbered.
            match parser.attribute_value(&name).into_owned() {
                InterpretedValue::Value(number)
                    if self
                        .caption()
                        .is_some_and(|caption| caption.ends_with(&format!(" {number}. "))) =>
                {
                    TitleValues::Before { name, number }
                }
                _ => return,
            }
        };

        if let Some(title) = self.block_title_content_mut()
            && let Some(replayed) =
                parser.replay_title(replay, values, |parser| metadata.substitute_title(parser))
        {
            *title = replayed;
        }
    }

    /// Register a block's ID with the catalog if the block has an ID.
    ///
    /// `anchor_reftext` is as for [`block_reftext`](Self::block_reftext).
    ///
    /// This should be called for all block types except `SectionBlock`,
    /// which handles its own catalog registration.
    fn register_block_id(
        block: &Block<'src>,
        anchor_reftext: Option<&AnchorReftext<'_>>,
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) {
        let Some(id) = block.id() else {
            return;
        };

        let reftext = Self::block_reftext(block, anchor_reftext, parser);

        match parser.register_ref(id, reftext.as_deref(), RefType::Anchor) {
            Ok(()) => {
                if let Some(signifier) = Self::block_signifier(block) {
                    parser.set_ref_signifier(id, signifier);
                }

                // A title that is this block's reference text and defers a
                // cross-reference is resolved after the parse, and a reference
                // to the block shows it as resolved there — see
                // `document::title_refs`.
                if let Some(title) = Self::deferring_reftext_title(block, anchor_reftext) {
                    parser.set_ref_title_reftext(id, title);
                }
            }
            Err(_duplicate_error) => {
                // If registration fails due to duplicate ID, issue a
                // warning.
                warnings.push(Warning::new(
                    block.span(),
                    WarningKind::DuplicateId { id: id.to_string() },
                ));
            }
        }
    }

    /// The span of the block's title when that title is the block's reference
    /// text (no explicit reftext wins over it in
    /// [`block_reftext`](Self::block_reftext)) and defers a cross-reference.
    ///
    /// The title's own [`original`](Content::original) span rather than
    /// [`title_source`](IsBlock::title_source), which a title carried across a
    /// section heading does not have.
    fn deferring_reftext_title(
        block: &Block<'src>,
        anchor_reftext: Option<&AnchorReftext<'_>>,
    ) -> Option<Span<'src>> {
        if Self::reftext_attribute(block).is_some() || anchor_reftext.is_some() {
            return None;
        }

        block
            .title_content()
            .filter(|title| title.deferred_parts().is_some())
            .map(Content::original)
    }

    /// Whether this is a paragraph of nothing but comment lines that carries
    /// block metadata (a title, an anchor or an attribute list).
    ///
    /// In a list item, such metadata has no block below it to decorate: as in
    /// Asciidoctor, which reads the comment as one more metadata line, the
    /// list item drops it along with the comment.
    pub(crate) fn is_comment_with_metadata(&self) -> bool {
        matches!(self, Self::Simple(simple) if simple.is_comment_only())
            && (self.title_source().is_some()
                || self.anchor().is_some()
                || self.attrlist().is_some())
    }

    /// Returns a reference to the inner [`ListItem`] if this is a
    /// `Block::ListItem`, or `None` otherwise.
    pub(crate) fn as_list_item(&self) -> Option<&ListItem<'src>> {
        match self {
            Self::ListItem(li) => Some(li),
            _ => None,
        }
    }

    /// Resolve any deferred cross-references in this block and its descendants,
    /// using `resolver` to map targets to destinations and `renderer` to render
    /// the resulting links. Unresolved targets are reported in `warnings`.
    ///
    /// Section headings and block titles are not resolved here but installed,
    /// as the document-order title pass (`title_refs::TitlePass`) resolved
    /// them in `titles`: it coordinates cross-references *between* titles
    /// (forward and circular), which per-content resolution cannot see.
    ///
    /// This drives the recursion uniformly via the
    /// [`content_mut`](Self::content_mut) and [`child_blocks_mut`](Self::child_blocks_mut)
    /// accessors, so it needs no per-block-type special casing.
    pub(crate) fn resolve_references(
        &mut self,
        titles: &ResolvedTitles,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        if let Self::Section(section) = self {
            let title_source = section.section_title_source();
            titles.install(
                section.section_title_content_mut(),
                title_source,
                renderer,
                warnings,
            );
        }

        let source = self.span();
        if let Some(title) = self.block_title_content_mut() {
            titles.install(title, source, renderer, warnings);
        }

        if let Some(content) = self.content_mut() {
            content.resolve_references(resolver, renderer, warnings);
        }

        // Tables hold their resolvable content in cells rather than in a single
        // `content_mut()` value, so they are resolved explicitly here.
        if let Self::Table(table) = self {
            table.resolve_references(titles, resolver, renderer, warnings);
        }

        // A Markdown-style blockquote holds its nested blocks in its own owned
        // source, which the generic `child_blocks_mut()` walk below does not
        // reach, so they are resolved explicitly here.
        if let Self::Quote(quote) = self {
            quote.resolve_references(titles, resolver, renderer, warnings);
        }

        for child in self.child_blocks_mut() {
            child.resolve_references(titles, resolver, renderer, warnings);
        }
    }

    /// Returns this block's nested blocks, for the document-order title pass
    /// (`title_refs::TitlePass`): those that `child_blocks_mut()` returns, and
    /// a Markdown-style blockquote's as well. A table has none; its cells are
    /// documents of their own.
    pub(crate) fn nested_blocks(&self) -> &[Block<'_>] {
        match self {
            Self::Section(b) => b.child_blocks().as_slice(),
            Self::List(b) => b.child_blocks().as_slice(),
            Self::ListItem(b) => b.child_blocks().as_slice(),
            Self::CompoundDelimited(b) => b.child_blocks().as_slice(),
            Self::Admonition(b) => b.child_blocks().as_slice(),
            Self::Quote(b) => b.blocks(),
            Self::Preamble(b) => b.child_blocks().as_slice(),
            Self::Simple(_)
            | Self::Media(_)
            | Self::RawDelimited(_)
            | Self::Table(_)
            | Self::Break(_)
            | Self::Toc(_)
            | Self::DocumentAttribute(_) => &[],
        }
    }

    /// Returns a mutable slice of this block's direct child blocks, for
    /// in-place passes such as cross-reference resolution. Blocks with no
    /// children (and a Markdown-style blockquote, whose children borrow the
    /// block's own owned source) return an empty slice.
    pub(crate) fn child_blocks_mut(&mut self) -> &mut [Block<'src>] {
        match self {
            Self::Section(b) => b.child_blocks_mut(),
            Self::List(b) => b.child_blocks_mut(),
            Self::ListItem(b) => b.child_blocks_mut(),
            Self::CompoundDelimited(b) => b.child_blocks_mut(),
            Self::Admonition(b) => b.child_blocks_mut(),
            Self::Quote(b) => b.child_blocks_mut(),
            Self::Preamble(b) => b.child_blocks_mut(),
            Self::Simple(_)
            | Self::Media(_)
            | Self::RawDelimited(_)
            | Self::Table(_)
            | Self::Break(_)
            | Self::Toc(_)
            | Self::DocumentAttribute(_) => &mut [],
        }
    }

    /// Returns a mutable reference to this block's own resolvable content —
    /// its body or description-list term — if any, for in-place passes such
    /// as cross-reference resolution.
    ///
    /// A section returns `None`: its heading is resolved by the
    /// document-order title pass, not the per-content pass.
    pub(crate) fn content_mut(&mut self) -> Option<&mut Content<'src>> {
        match self {
            Self::Simple(b) => b.content_mut(),
            Self::ListItem(b) => b.content_mut(),
            Self::RawDelimited(b) => b.content_mut(),
            Self::Admonition(b) => b.content_mut(),
            Self::Quote(b) => b.content_mut(),
            Self::Section(_)
            | Self::Media(_)
            | Self::List(_)
            | Self::CompoundDelimited(_)
            | Self::Table(_)
            | Self::Preamble(_)
            | Self::Break(_)
            | Self::Toc(_)
            | Self::DocumentAttribute(_) => None,
        }
    }

    /// Returns this block's own resolvable content, as
    /// [`content_mut`](Self::content_mut) does.
    pub(crate) fn content(&self) -> Option<&Content<'src>> {
        match self {
            Self::Simple(b) => Some(b.content()),
            Self::ListItem(b) => b.term(),
            Self::RawDelimited(b) => Some(b.content()),
            Self::Admonition(b) => b.content(),
            Self::Quote(b) => b.content(),
            Self::Section(_)
            | Self::Media(_)
            | Self::List(_)
            | Self::CompoundDelimited(_)
            | Self::Table(_)
            | Self::Preamble(_)
            | Self::Break(_)
            | Self::Toc(_)
            | Self::DocumentAttribute(_) => None,
        }
    }

    /// Returns this block's *block title* (`.Title`) as a mutable [`Content`],
    /// when the block has one.
    ///
    /// This is the decorative title carried above a block, distinct from a
    /// section's heading. Used only by the document-order title resolution
    /// pass, which reads a title's deferred cross-references and installs the
    /// re-rendered title once they are resolved. Blocks that never carry a
    /// title return `None`.
    pub(crate) fn block_title_content_mut(&mut self) -> Option<&mut Content<'src>> {
        match self {
            Self::Simple(b) => b.title_content_mut(),
            // A section's `.Title` decoration, which only a *discrete* heading
            // keeps (a non-discrete section's is carried into its first block);
            // distinct from the section heading, which the title pass reaches
            // through its own `section_title_*` accessors.
            Self::Section(b) => b.title_content_mut(),
            Self::Media(b) => b.title_content_mut(),
            Self::List(b) => b.title_content_mut(),
            Self::RawDelimited(b) => b.title_content_mut(),
            Self::CompoundDelimited(b) => b.title_content_mut(),
            Self::Admonition(b) => b.title_content_mut(),
            Self::Quote(b) => b.title_content_mut(),
            Self::Table(b) => b.title_content_mut(),
            Self::Break(b) => b.title_content_mut(),
            Self::Toc(b) => b.title_content_mut(),
            _ => None,
        }
    }
}

impl<'src> IsBlockSealed<'src> for Block<'src> {}

impl<'src> IsBlock<'src> for Block<'src> {
    fn content_model(&self) -> ContentModel {
        match self {
            Self::Simple(_) => ContentModel::Simple,
            Self::Media(b) => b.content_model(),
            Self::Section(_) => ContentModel::Compound,
            Self::List(b) => b.content_model(),
            Self::ListItem(b) => b.content_model(),
            Self::RawDelimited(b) => b.content_model(),
            Self::CompoundDelimited(b) => b.content_model(),
            Self::Admonition(b) => b.content_model(),
            Self::Quote(b) => b.content_model(),
            Self::Table(b) => b.content_model(),
            Self::Preamble(b) => b.content_model(),
            Self::Break(b) => b.content_model(),
            Self::Toc(b) => b.content_model(),
            Self::DocumentAttribute(b) => b.content_model(),
        }
    }

    fn declared_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        match self {
            Self::Simple(b) => b.declared_style(),
            Self::Media(b) => b.declared_style(),
            Self::Section(b) => b.declared_style(),
            Self::List(b) => b.declared_style(),
            Self::ListItem(b) => b.declared_style(),
            Self::RawDelimited(b) => b.declared_style(),
            Self::CompoundDelimited(b) => b.declared_style(),
            Self::Admonition(b) => b.declared_style(),
            Self::Quote(b) => b.declared_style(),
            Self::Table(b) => b.declared_style(),
            Self::Preamble(b) => b.declared_style(),
            Self::Break(b) => b.declared_style(),
            Self::Toc(b) => b.declared_style(),
            Self::DocumentAttribute(b) => b.declared_style(),
        }
    }

    fn resolved_context<'a>(&'a self) -> CowStr<'a>
    where
        'src: 'a,
    {
        match self {
            Self::Simple(b) => b.resolved_context(),
            Self::Media(b) => b.resolved_context(),
            Self::Section(b) => b.resolved_context(),
            Self::List(b) => b.resolved_context(),
            Self::ListItem(b) => b.resolved_context(),
            Self::RawDelimited(b) => b.resolved_context(),
            Self::CompoundDelimited(b) => b.resolved_context(),
            Self::Admonition(b) => b.resolved_context(),
            Self::Quote(b) => b.resolved_context(),
            Self::Table(b) => b.resolved_context(),
            Self::Preamble(b) => b.resolved_context(),
            Self::Break(b) => b.resolved_context(),
            Self::Toc(b) => b.resolved_context(),
            Self::DocumentAttribute(b) => b.resolved_context(),
        }
    }

    fn resolved_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        match self {
            Self::Simple(b) => b.resolved_style(),
            Self::Media(b) => b.resolved_style(),
            Self::Section(b) => b.resolved_style(),
            Self::List(b) => b.resolved_style(),
            Self::ListItem(b) => b.resolved_style(),
            Self::RawDelimited(b) => b.resolved_style(),
            Self::CompoundDelimited(b) => b.resolved_style(),
            Self::Admonition(b) => b.resolved_style(),
            Self::Quote(b) => b.resolved_style(),
            Self::Table(b) => b.resolved_style(),
            Self::Preamble(b) => b.resolved_style(),
            Self::Break(b) => b.resolved_style(),
            Self::Toc(b) => b.resolved_style(),
            Self::DocumentAttribute(b) => b.resolved_style(),
        }
    }

    fn rendered_content(&self) -> Option<&str> {
        match self {
            Self::Simple(b) => b.rendered_content(),
            Self::Media(b) => b.rendered_content(),
            Self::Section(b) => b.rendered_content(),
            Self::List(b) => b.rendered_content(),
            Self::ListItem(b) => b.rendered_content(),
            Self::RawDelimited(b) => b.rendered_content(),
            Self::CompoundDelimited(b) => b.rendered_content(),
            Self::Admonition(b) => b.rendered_content(),
            Self::Quote(b) => b.rendered_content(),
            Self::Table(b) => b.rendered_content(),
            Self::Preamble(b) => b.rendered_content(),
            Self::Break(b) => b.rendered_content(),
            Self::Toc(b) => b.rendered_content(),
            Self::DocumentAttribute(b) => b.rendered_content(),
        }
    }

    fn inlines(&self) -> Option<&[InlineNode<'src>]> {
        match self {
            Self::Simple(b) => b.inlines(),
            Self::Media(b) => b.inlines(),
            Self::Section(b) => b.inlines(),
            Self::List(b) => b.inlines(),
            Self::ListItem(b) => b.inlines(),
            Self::RawDelimited(b) => b.inlines(),
            Self::CompoundDelimited(b) => b.inlines(),
            Self::Admonition(b) => b.inlines(),
            Self::Quote(b) => b.inlines(),
            Self::Table(b) => b.inlines(),
            Self::Preamble(b) => b.inlines(),
            Self::Break(b) => b.inlines(),
            Self::Toc(b) => b.inlines(),
            Self::DocumentAttribute(b) => b.inlines(),
        }
    }

    fn raw_context(&self) -> CowStr<'src> {
        match self {
            Self::Simple(b) => b.raw_context(),
            Self::Media(b) => b.raw_context(),
            Self::Section(b) => b.raw_context(),
            Self::List(b) => b.raw_context(),
            Self::ListItem(b) => b.raw_context(),
            Self::RawDelimited(b) => b.raw_context(),
            Self::CompoundDelimited(b) => b.raw_context(),
            Self::Admonition(b) => b.raw_context(),
            Self::Quote(b) => b.raw_context(),
            Self::Table(b) => b.raw_context(),
            Self::Preamble(b) => b.raw_context(),
            Self::Break(b) => b.raw_context(),
            Self::Toc(b) => b.raw_context(),
            Self::DocumentAttribute(b) => b.raw_context(),
        }
    }

    fn title_source(&self) -> Option<Span<'src>> {
        match self {
            Self::Simple(b) => b.title_source(),
            Self::Media(b) => b.title_source(),
            Self::Section(b) => b.title_source(),
            Self::List(b) => b.title_source(),
            Self::ListItem(b) => b.title_source(),
            Self::RawDelimited(b) => b.title_source(),
            Self::CompoundDelimited(b) => b.title_source(),
            Self::Admonition(b) => b.title_source(),
            Self::Quote(b) => b.title_source(),
            Self::Table(b) => b.title_source(),
            Self::Preamble(b) => b.title_source(),
            Self::Break(b) => b.title_source(),
            Self::Toc(b) => b.title_source(),
            Self::DocumentAttribute(b) => b.title_source(),
        }
    }

    fn title(&self) -> Option<&str> {
        match self {
            Self::Simple(b) => b.title(),
            Self::Media(b) => b.title(),
            Self::Section(b) => b.title(),
            Self::List(b) => b.title(),
            Self::ListItem(b) => b.title(),
            Self::RawDelimited(b) => b.title(),
            Self::CompoundDelimited(b) => b.title(),
            Self::Admonition(b) => b.title(),
            Self::Quote(b) => b.title(),
            Self::Table(b) => b.title(),
            Self::Preamble(b) => b.title(),
            Self::Break(b) => b.title(),
            Self::Toc(b) => b.title(),
            Self::DocumentAttribute(b) => b.title(),
        }
    }

    fn title_content(&self) -> Option<&Content<'src>> {
        match self {
            Self::Simple(b) => b.title_content(),
            Self::Media(b) => b.title_content(),
            Self::Section(b) => b.title_content(),
            Self::List(b) => b.title_content(),
            Self::ListItem(b) => b.title_content(),
            Self::RawDelimited(b) => b.title_content(),
            Self::CompoundDelimited(b) => b.title_content(),
            Self::Admonition(b) => b.title_content(),
            Self::Quote(b) => b.title_content(),
            Self::Table(b) => b.title_content(),
            Self::Preamble(b) => b.title_content(),
            Self::Break(b) => b.title_content(),
            Self::Toc(b) => b.title_content(),
            Self::DocumentAttribute(b) => b.title_content(),
        }
    }

    fn caption(&self) -> Option<&str> {
        match self {
            Self::Simple(b) => b.caption(),
            Self::Media(b) => b.caption(),
            Self::Section(b) => b.caption(),
            Self::List(b) => b.caption(),
            Self::ListItem(b) => b.caption(),
            Self::RawDelimited(b) => b.caption(),
            Self::CompoundDelimited(b) => b.caption(),
            Self::Admonition(b) => b.caption(),
            Self::Quote(b) => b.caption(),
            Self::Table(b) => b.caption(),
            Self::Preamble(b) => b.caption(),
            Self::Break(b) => b.caption(),
            Self::Toc(b) => b.caption(),
            Self::DocumentAttribute(b) => b.caption(),
        }
    }

    fn number(&self) -> Option<usize> {
        match self {
            Self::Simple(b) => b.number(),
            Self::Media(b) => b.number(),
            Self::Section(b) => b.number(),
            Self::List(b) => b.number(),
            Self::ListItem(b) => b.number(),
            Self::RawDelimited(b) => b.number(),
            Self::CompoundDelimited(b) => b.number(),
            Self::Admonition(b) => b.number(),
            Self::Quote(b) => b.number(),
            Self::Table(b) => b.number(),
            Self::Preamble(b) => b.number(),
            Self::Break(b) => b.number(),
            Self::Toc(b) => b.number(),
            Self::DocumentAttribute(b) => b.number(),
        }
    }

    fn id<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        // Three variants override the trait default:
        //
        // * A `MediaBlock` additionally recognizes a named `id=` _inside_ its
        //   macro attribute list (e.g. `image::sunset.jpg[id=sunset-img]`).
        //
        // * A `TocBlock` likewise recognizes a named `id=` _inside_ its macro
        //   attribute list (e.g. `toc::[id=contents]`).
        //
        // * A `SectionBlock` falls back to its auto-generated (`_slug`) ID when
        //   no explicit ID was supplied, so `block.id()` yields the same ID the
        //   section is registered and cross-referenced under. Delegating here
        //   (rather than applying the trait default) avoids the footgun of
        //   `block.id()` silently returning `None` for a section that plainly
        //   has an ID.
        //
        // Every other variant keeps the trait default (explicit anchor or block
        // attribute list only).
        match self {
            Self::Media(b) => b.id(),
            Self::Section(b) => b.id(),
            Self::Toc(b) => b.id(),
            _ => self
                .anchor()
                .map(|a| a.data())
                .or_else(|| self.attrlist().and_then(|attrlist| attrlist.id())),
        }
    }

    // `MediaBlock` and `TocBlock` are the only variants that override the trait
    // defaults of `roles`, `options` and `has_option`: they also read the
    // attribute list inside their macro's brackets. Every other variant takes
    // them from the block attribute list alone.

    fn roles<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        match self {
            Self::Media(b) => b.roles(),
            Self::Toc(b) => b.roles(),
            _ => self
                .attrlist()
                .map(Attrlist::block_roles)
                .unwrap_or_default(),
        }
    }

    fn options<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        match self {
            Self::Media(b) => b.options(),
            Self::Toc(b) => b.options(),
            _ => self.attrlist().map(Attrlist::options).unwrap_or_default(),
        }
    }

    fn has_option(&self, name: &str) -> bool {
        match self {
            Self::Media(b) => b.has_option(name),
            Self::Toc(b) => b.has_option(name),
            _ => self
                .attrlist()
                .is_some_and(|attrlist| attrlist.has_option(name)),
        }
    }

    fn anchor(&self) -> Option<Span<'src>> {
        match self {
            Self::Simple(b) => b.anchor(),
            Self::Media(b) => b.anchor(),
            Self::Section(b) => b.anchor(),
            Self::List(b) => b.anchor(),
            Self::ListItem(b) => b.anchor(),
            Self::RawDelimited(b) => b.anchor(),
            Self::CompoundDelimited(b) => b.anchor(),
            Self::Admonition(b) => b.anchor(),
            Self::Quote(b) => b.anchor(),
            Self::Table(b) => b.anchor(),
            Self::Preamble(b) => b.anchor(),
            Self::Break(b) => b.anchor(),
            Self::Toc(b) => b.anchor(),
            Self::DocumentAttribute(b) => b.anchor(),
        }
    }

    fn anchor_reftext(&self) -> Option<Span<'src>> {
        match self {
            Self::Simple(b) => b.anchor_reftext(),
            Self::Media(b) => b.anchor_reftext(),
            Self::Section(b) => b.anchor_reftext(),
            Self::List(b) => b.anchor_reftext(),
            Self::ListItem(b) => b.anchor_reftext(),
            Self::RawDelimited(b) => b.anchor_reftext(),
            Self::CompoundDelimited(b) => b.anchor_reftext(),
            Self::Admonition(b) => b.anchor_reftext(),
            Self::Quote(b) => b.anchor_reftext(),
            Self::Table(b) => b.anchor_reftext(),
            Self::Preamble(b) => b.anchor_reftext(),
            Self::Break(b) => b.anchor_reftext(),
            Self::Toc(b) => b.anchor_reftext(),
            Self::DocumentAttribute(b) => b.anchor_reftext(),
        }
    }

    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        match self {
            Self::Simple(b) => b.attrlist(),
            Self::Media(b) => b.attrlist(),
            Self::Section(b) => b.attrlist(),
            Self::List(b) => b.attrlist(),
            Self::ListItem(b) => b.attrlist(),
            Self::RawDelimited(b) => b.attrlist(),
            Self::CompoundDelimited(b) => b.attrlist(),
            Self::Admonition(b) => b.attrlist(),
            Self::Quote(b) => b.attrlist(),
            Self::Table(b) => b.attrlist(),
            Self::Preamble(b) => b.attrlist(),
            Self::Break(b) => b.attrlist(),
            Self::Toc(b) => b.attrlist(),
            Self::DocumentAttribute(b) => b.attrlist(),
        }
    }

    fn substitution_group(&self) -> SubstitutionGroup {
        match self {
            Self::Simple(b) => b.substitution_group(),
            Self::Media(b) => b.substitution_group(),
            Self::Section(b) => b.substitution_group(),
            Self::List(b) => b.substitution_group(),
            Self::ListItem(b) => b.substitution_group(),
            Self::RawDelimited(b) => b.substitution_group(),
            Self::CompoundDelimited(b) => b.substitution_group(),
            Self::Admonition(b) => b.substitution_group(),
            Self::Quote(b) => b.substitution_group(),
            Self::Table(b) => b.substitution_group(),
            Self::Preamble(b) => b.substitution_group(),
            Self::Break(b) => b.substitution_group(),
            Self::Toc(b) => b.substitution_group(),
            Self::DocumentAttribute(b) => b.substitution_group(),
        }
    }
}

impl<'src> HasSpan<'src> for Block<'src> {
    fn span(&self) -> Span<'src> {
        match self {
            Self::Simple(b) => b.span(),
            Self::Media(b) => b.span(),
            Self::Section(b) => b.span(),
            Self::List(b) => b.span(),
            Self::ListItem(b) => b.span(),
            Self::RawDelimited(b) => b.span(),
            Self::CompoundDelimited(b) => b.span(),
            Self::Admonition(b) => b.span(),
            Self::Quote(b) => b.span(),
            Self::Table(b) => b.span(),
            Self::Preamble(b) => b.span(),
            Self::Break(b) => b.span(),
            Self::Toc(b) => b.span(),
            Self::DocumentAttribute(b) => b.span(),
        }
    }
}

/// Whether the first line of the block that `metadata` decorates is a thematic
/// or page break, a block media or `toc::` macro, or (if `lists` is true) the
/// start of a list: the blocks that Asciidoctor tries before it applies a
/// paragraph style.
///
/// This has no side effects on `parser`.
fn starts_break_macro_or_list(
    metadata: &BlockMetadata<'_>,
    parser: &mut Parser,
    lists: bool,
) -> bool {
    let line = metadata.block_start.take_normalized_line().item;

    if BreakType::from_line(line.data()).is_some()
        || (lists && ListItemMarker::parse(metadata.block_start, parser).is_some())
    {
        return true;
    }

    let is_media =
        line.starts_with("image::") || line.starts_with("video::") || line.starts_with("audio::");

    if !is_media && !line.starts_with("toc::") {
        return false;
    }

    // Parsing the macro evaluates its attribute list, so roll back anything
    // that did (such as a `{counter:…}`).
    let checkpoint = parser.look_ahead_checkpoint();

    let is_macro = if is_media {
        MediaBlock::parse(metadata, parser).item.is_some()
    } else {
        TocBlock::parse(metadata, parser).item.is_some()
    };

    parser.roll_back_look_ahead(checkpoint);
    is_macro
}

/// Matches a line that has the form of a block macro, whatever its name. This
/// is Asciidoctor's `CustomBlockMacroRx`.
static BLOCK_MACRO: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r"(?x)
            ^(\w[\w-]*)          # Capture group 1: the macro name
            ::
            (|\S|\S.*?\S)       # Capture group 2: the target, which may be empty
            \[.*\]$              # The attribute list
        ",
    )
    .unwrap()
});

/// Diagnoses a `line` that has the form of a block macro but is not one that
/// Asciidoctor recognizes without an extension: `image`, `video`, or `audio`
/// with a target, or `toc` without one.
///
/// The caller must know that a block can start at `line`.
pub(crate) fn unknown_block_macro_warning(line: Span<'_>) -> Option<Warning<'_>> {
    // Few lines pass this cheap test, which spares the rest the regex.
    if !line.ends_with(']') || !line.contains("::") {
        return None;
    }

    let (_, [name, target]) = BLOCK_MACRO.captures(line.data())?.extract();

    let is_known = match name {
        "image" | "video" | "audio" => !target.is_empty(),
        "toc" => target.is_empty(),
        _ => false,
    };

    (!is_known).then(|| {
        Warning::new(
            line,
            WarningKind::UnknownBlockMacro {
                name: name.to_owned(),
            },
        )
    })
}

/// The five admonition labels (`NOTE`, `TIP`, …). A style naming one of these
/// is always recognized: it turns the block into an admonition.
const ADMONITION_STYLES: &[&str] = &["NOTE", "TIP", "IMPORTANT", "WARNING", "CAUTION"];

/// Block style keywords this parser understands that are *not* themselves
/// built-in contexts.
///
/// A declared block style (the first positional attribute, e.g. `[source]`) is
/// recognized when it names a built-in context this parser can adopt (any
/// [`is_built_in_context`] style — `example`, `listing`, `sidebar`, `image`,
/// `table`, and so on), one of these interpreting keywords, or — via
/// [`ADMONITION_STYLES`] — an admonition label. Anything else is an unknown
/// style.
///
/// Deferring the built-in contexts to [`is_built_in_context`] keeps this check
/// in lock-step with
/// [`resolved_context`](crate::blocks::IsBlock::resolved_context), which adopts
/// exactly those styles as the block's context: a style that
/// `resolved_context` acts on is never reported as unknown. These keywords are
/// the remaining styles this parser interprets without their being a context —
/// `source` specializes `listing`, `abstract` an open block, the `stem`
/// flavors a `stem` block, and `comment`/`normal`/`partintro` round out
/// Asciidoctor's `PARAGRAPH_STYLES`.
const KNOWN_STYLE_KEYWORDS: &[&str] = &[
    "abstract",
    "asciimath",
    "comment",
    "latexmath",
    "normal",
    "partintro",
    "source",
];

/// The block contexts for which an unknown declared style is diagnosed.
///
/// Asciidoctor reports an unknown style only for delimited blocks and
/// paragraphs; a style on a list, section, media macro, or thematic break is
/// interpreted differently (a list marker style, a discrete-heading style,
/// etc.) and is never reported this way. These are the corresponding
/// [`raw_context`](crate::blocks::IsBlock::raw_context) values.
///
/// [`raw_context`]: crate::blocks::IsBlock::raw_context
const STYLED_BLOCK_CONTEXTS: &[&str] = &[
    "comment",
    "example",
    "listing",
    "literal",
    "open",
    "paragraph",
    "pass",
    "quote",
    "sidebar",
    "stem",
    "table",
    "verse",
];

/// Diagnose a block that declared a style this parser does not recognize for
/// its context, returning the [`WarningKind`] to record or `None` when the
/// block has no style, the style is recognized, or the block's context is not
/// one for which an unknown style is reported.
///
/// The block keeps the default context implied by its syntax regardless; the
/// diagnostic only reports that the declared style had no effect. This mirrors
/// Asciidoctor, which logs `unknown style for <context> block: <style>` at
/// debug level and falls back to the block's context.
fn unknown_block_style_warning(block: &Block<'_>) -> Option<WarningKind> {
    let style = block.declared_style()?;
    let context = block.raw_context();
    let context = context.as_ref();

    // Only diagnose something that actually looks like a style name. A
    // malformed attribute list (for example a mangled `[[anchor]`, or a
    // positional whose value is `-foo = bar`) can leave debris in the first
    // positional slot that is not a plausible style; reporting it as an
    // "unknown style" would be noise. Asciidoctor only reaches this check
    // with a properly-parsed style token, so a value carrying spaces,
    // brackets, or other punctuation is not one this diagnostic is meant
    // for.
    if !is_plausible_style_name(style) {
        return None;
    }

    // Only delimited blocks and paragraphs report an unknown style; on any
    // other block a first positional attribute means something else.
    if !STYLED_BLOCK_CONTEXTS.contains(&context) {
        return None;
    }

    // A style this parser knows is still unknown to a delimited block that
    // does not accept it (`[quote]` above `----`), as in Asciidoctor.
    if (is_built_in_context(style)
        || KNOWN_STYLE_KEYWORDS.contains(&style)
        || ADMONITION_STYLES.contains(&style))
        && context_accepts_style(context, style)
    {
        return None;
    }

    Some(WarningKind::UnknownBlockStyle {
        context: context.to_string(),
        style: style.to_string(),
    })
}

/// Whether `style` looks like an authored block-style name — a non-empty token
/// of ASCII letters, digits, `_`, or `-`. This screens out the debris a
/// malformed attribute list can leave in the first positional slot (values
/// carrying spaces, brackets, `=`, quotes, and so on), which is not a style the
/// unknown-style diagnostic is meant to report.
fn is_plausible_style_name(style: &str) -> bool {
    !style.is_empty()
        && style
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Reports whether the line that `source` starts with might be a section title,
/// so that the costlier [`SectionBlock::parse`] is tried only on such lines.
/// Only the start of the line is read, so the line need not be split off first.
///
/// A section title (or a discrete heading) is a run of `=` or `#` markers
/// followed by a blank. A delimiter such as `====` is not, and is declined here
/// before `SectionBlock::parse` looks up `leveloffset`. A run of more than six
/// markers is still passed on, because `SectionBlock::parse` reports it as too
/// deep whatever follows it.
fn may_start_section_title(source: &str) -> bool {
    let Some(marker) = source.chars().next().filter(|c| matches!(c, '=' | '#')) else {
        return false;
    };

    let rest = source.trim_start_matches(marker);
    rest.starts_with([' ', '\t']) || source.len() - rest.len() > 6
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod memory {
        use crate::{Parser, Span, blocks::parse_utils::parse_blocks_until};

        /// `Block` is the element type of every child-block vector in the
        /// tree, so its size is paid once per block in a document. It is the
        /// size of its largest variant; keep the rarely-set metadata out of
        /// line (see `CommonMetadata`) so it stays small.
        #[test]
        #[cfg(target_pointer_width = "64")]
        fn block_stays_small() {
            let size = std::mem::size_of::<crate::blocks::Block>();
            assert!(size <= 296, "Block is {size} bytes");
        }

        #[test]
        fn parsed_blocks_hold_no_spare_capacity() {
            let mut parser = Parser::default();
            let blocks = parse_blocks_until(Span::new("a\n\nb\n\nc\n"), |_, _| false, &mut parser)
                .item
                .item;

            assert_eq!(blocks.len(), 3);
            assert_eq!(blocks.capacity(), blocks.len());
        }
    }

    mod unknown_block_macro {
        use crate::{Parser, warnings::WarningSeverity};

        /// Checks the warnings of a parse of `input`: each must report an
        /// unknown block macro, at the given line and with the given name.
        #[track_caller]
        fn assert_unknown(input: &str, expected: &[(usize, &str)]) {
            let doc = Parser::default().parse(input);

            let actual: Vec<_> = doc
                .warnings()
                .map(|w| (w.severity, w.location.line(), w.kind.to_string()))
                .collect();

            let expected: Vec<_> = expected
                .iter()
                .map(|(line, name)| {
                    (
                        WarningSeverity::Debug,
                        *line,
                        format!("unknown name for block macro: {name}"),
                    )
                })
                .collect();

            assert_eq!(actual, expected, "{input:?}");
        }

        #[test]
        fn is_reported_with_any_target() {
            assert_unknown("foo::bar[]", &[(1, "foo")]);
            assert_unknown("foo::[]", &[(1, "foo")]);
            assert_unknown("foo::a b[x]", &[(1, "foo")]);
            assert_unknown("foo::[a]b[c]", &[(1, "foo")]);
            assert_unknown("a-b::c[]", &[(1, "a-b")]);
            assert_unknown("1foo::bar[]", &[(1, "1foo")]);
            assert_unknown("\u{e9}a::bar[]", &[(1, "\u{e9}a")]);
        }

        #[test]
        fn known_name_is_reported_only_with_the_wrong_target() {
            assert_unknown(
                "image::a.png[]\n\nvideo::a.mp4[]\n\naudio::a.mp3[]\n\ntoc::[]",
                &[],
            );
            assert_unknown(
                "image::[]\n\nvideo::[]\n\naudio::[]\n\ntoc::a[]",
                &[(1, "image"), (3, "video"), (5, "audio"), (7, "toc")],
            );
        }

        #[test]
        fn is_reported_once_below_a_comment() {
            assert_unknown("a\n\n// c\nfoo::bar[]", &[(4, "foo")]);
            assert_unknown("a\n\n// c\nimage::[]", &[(4, "image")]);
            assert_unknown("a\n\n// c\ntoc::x[]", &[(4, "toc")]);
            assert_unknown("a\n\n// c\na::b:: c[x]", &[(4, "a")]);
            assert_unknown("* a\n+\n// c\nimage::[]", &[(4, "image")]);
            assert_unknown("a:: b\n\n// c\nimage::[]", &[(4, "image")]);
        }

        #[test]
        fn is_located_in_a_markdown_blockquote() {
            assert_unknown("> text\n>\n> foo::bar[]", &[(3, "foo")]);
            assert_unknown("> a\n>\n// c\n> > b\n> >\n> > foo::bar[]", &[(6, "foo")]);
        }

        #[test]
        fn other_lines_are_not_reported() {
            assert_unknown("text\nfoo::bar[]", &[]);
            assert_unknown("foo::bar[", &[]);
            assert_unknown("foo::a [x]", &[]);
            assert_unknown(" foo::bar[]", &[]);
            assert_unknown("//foo::bar[]", &[]);
            assert_unknown("NOTE: foo::bar[]", &[]);
            assert_unknown("* foo::bar[]", &[]);
            assert_unknown("* a\nfoo::bar[]", &[]);
            assert_unknown("foo:: a[]", &[]);
        }

        #[test]
        fn is_reported_in_a_list_item() {
            assert_unknown("* a\n+\nfoo::bar[]", &[(3, "foo")]);
            assert_unknown("* a\n+\n// c\nfoo::bar[]", &[(4, "foo")]);
            assert_unknown("a::\n+\nfoo::bar[]", &[(3, "foo")]);
        }

        #[test]
        fn is_reported_directly_below_description_text() {
            // Asciidoctor tries the block macros on this line, but not on one
            // that stands in for the text of the term.
            assert_unknown("a:: b\nfoo::bar[]", &[(2, "foo")]);
            assert_unknown("a:: b\n// c\nfoo::bar[]", &[(3, "foo")]);
            assert_unknown("a:: b\nc\nfoo::bar[]", &[]);
            assert_unknown("a:: b\n\nfoo::bar[]", &[(3, "foo")]);
            assert_unknown("a::\nfoo::bar[]", &[]);
        }

        #[test]
        fn is_reported_below_block_metadata() {
            assert_unknown(".Title\n[#id]\nfoo::bar[]", &[(3, "foo")]);
            assert_unknown("[NOTE]\nfoo::bar[]", &[(2, "foo")]);
            assert_unknown("[NOTE]\n// c\nfoo::bar[]", &[(3, "foo")]);
            assert_unknown("[quote]\nfoo::bar[]", &[(2, "foo")]);
        }

        #[test]
        fn is_not_reported_in_verbatim_text() {
            for style in ["verse", "listing", "literal", "source"] {
                assert_unknown(&format!("[{style}]\nfoo::bar[]"), &[]);
            }

            assert_unknown("----\nfoo::bar[]\n----", &[]);
            assert_unknown("[verse]\n____\nfoo::bar[]\n____", &[]);
        }

        #[test]
        fn is_reported_once_in_a_container() {
            assert_unknown("====\nfoo::bar[]\n====", &[(2, "foo")]);
            assert_unknown("[NOTE]\n====\nfoo::bar[]\n====", &[(3, "foo")]);
            assert_unknown("== S\n\nfoo::bar[]", &[(3, "foo")]);
            assert_unknown("|===\n|foo::a[]\na|foo::bar[]\n|===", &[(3, "foo")]);
        }
    }

    mod unknown_block_style {
        use crate::{
            Parser,
            warnings::{WarningKind, WarningSeverity},
        };

        /// The single warning a parse produced, or `None` if there were none.
        fn only_warning(input: &str) -> Option<(WarningSeverity, WarningKind)> {
            let doc = Parser::default().parse(input);
            let mut warnings = doc.warnings();
            let warning = warnings.next()?;
            assert!(
                warnings.next().is_none(),
                "expected at most one warning for {input:?}"
            );

            Some((warning.severity, warning.kind.clone()))
        }

        #[test]
        fn unknown_style_on_open_block_is_debug() {
            assert_eq!(
                only_warning("[foo]\n--\nbar\n--\n"),
                Some((
                    WarningSeverity::Debug,
                    WarningKind::UnknownBlockStyle {
                        context: "open".to_string(),
                        style: "foo".to_string()
                    }
                ))
            );
        }

        #[test]
        fn unknown_style_on_paragraph_is_debug() {
            assert_eq!(
                only_warning("[foo]\nbar\n"),
                Some((
                    WarningSeverity::Debug,
                    WarningKind::UnknownBlockStyle {
                        context: "paragraph".to_string(),
                        style: "foo".to_string()
                    }
                ))
            );
        }

        #[test]
        fn nested_unknown_style_is_reported() {
            assert_eq!(
                only_warning("====\n[bar]\n--\nx\n--\n====\n"),
                Some((
                    WarningSeverity::Debug,
                    WarningKind::UnknownBlockStyle {
                        context: "open".to_string(),
                        style: "bar".to_string()
                    }
                ))
            );
        }

        #[test]
        fn recognized_context_style_does_not_warn() {
            // A built-in context masquerading over a delimited block.
            assert_eq!(only_warning("[example]\n--\nx\n--\n"), None);
            assert_eq!(only_warning("[sidebar]\n--\nx\n--\n"), None);
        }

        #[test]
        fn recognized_keyword_style_does_not_warn() {
            assert_eq!(only_warning("[source]\n----\nx\n----\n"), None);
            assert_eq!(only_warning("[verse]\n____\nx\n____\n"), None);
            assert_eq!(only_warning("[abstract]\n--\nx\n--\n"), None);
            assert_eq!(only_warning("[asciimath]\n++++\nx\n++++\n"), None);
        }

        #[test]
        fn any_built_in_context_style_does_not_warn() {
            // Every built-in context this parser can adopt as a paragraph's
            // context (via `resolved_context`) is a recognized style, even one
            // it does not otherwise treat as a masquerade keyword (e.g.
            // `image`, `audio`, `video`, `table`). Reporting these would
            // contradict the context the parser actually resolved.
            assert_eq!(only_warning("[image]\nbar\n"), None);
            assert_eq!(only_warning("[audio]\nbar\n"), None);
            assert_eq!(only_warning("[video]\nbar\n"), None);
            assert_eq!(only_warning("[table]\nbar\n"), None);
        }

        #[test]
        fn style_the_delimiter_does_not_accept_warns() {
            // A delimited block accepts only some styles, as in Asciidoctor's
            // `DELIMITED_BLOCKS`; it keeps its own context under any other,
            // even one that names a built-in context.
            for (input, context, style) in [
                ("[quote]\n----\nx\n----\n", "listing", "quote"),
                ("[sidebar]\n====\nx\n====\n", "example", "sidebar"),
                ("[source]\n++++\nx\n++++\n", "pass", "source"),
                ("[audio]\n--\nx\n--\n", "open", "audio"),
                ("[example]\n|===\n|a\n|===\n", "table", "example"),
            ] {
                assert_eq!(
                    only_warning(input),
                    Some((
                        WarningSeverity::Debug,
                        WarningKind::UnknownBlockStyle {
                            context: context.to_string(),
                            style: style.to_string()
                        }
                    )),
                    "{input:?}"
                );
            }
        }

        #[test]
        fn admonition_style_does_not_warn() {
            assert_eq!(only_warning("[NOTE]\n--\nx\n--\n"), None);
        }

        #[test]
        fn style_naming_its_own_context_does_not_warn() {
            // A `[table]` style on a table names the block's own context.
            assert_eq!(only_warning("[table]\n|===\n| x\n|===\n"), None);
        }

        #[test]
        fn style_on_list_or_section_does_not_warn() {
            // A first positional on a list or a section heading is not a block
            // style (a list marker style, a discrete-heading flag, and so on).
            assert_eq!(only_warning("[square]\n* a\n* b\n"), None);
            assert_eq!(only_warning("[discrete]\n== Heading\n"), None);
        }

        #[test]
        fn malformed_attrlist_debris_does_not_warn() {
            // A mangled anchor (`[[notice]`) leaves `[notice` in the first
            // positional slot; it is not a plausible style name.
            assert_eq!(only_warning("[[notice]\nThis is a paragraph.\n"), None);
        }
    }

    mod is_plausible_style_name {
        use crate::blocks::block::is_plausible_style_name;

        #[test]
        fn accepts_style_tokens() {
            assert!(is_plausible_style_name("foo"));
            assert!(is_plausible_style_name("NOTE"));
            assert!(is_plausible_style_name("foo-bar"));
            assert!(is_plausible_style_name("foo_bar"));
            assert!(is_plausible_style_name("style2"));
        }

        #[test]
        fn rejects_debris_and_empty() {
            assert!(!is_plausible_style_name(""));
            assert!(!is_plausible_style_name("[notice"));
            assert!(!is_plausible_style_name("-foo = bar"));
            assert!(!is_plausible_style_name("a,b"));
            assert!(!is_plausible_style_name("has space"));
        }
    }

    mod resolved_style {
        use crate::{
            Parser,
            blocks::{FindBlocks, IsBlock},
        };

        #[test]
        fn forwards_to_every_block_variant() {
            // `Block::resolved_style` forwards to each variant. Exercise every
            // arm with a document that contains one of each block kind, and
            // confirm the forwarded value: none of these blocks acquires an
            // implicit style, so the resolved style equals the declared style
            // for every one. (The one case where the two differ — a
            // bibliography list that inherits its style from its
            // section — is covered by the list block's own tests.)
            let doc = Parser::default().parse(
                "= Doc Title\n\nPreamble para.\n\nimage::pic.png[]\n\n'''\n\ntoc::[]\n\n== Section One\n\n:body-attr: x\n\nA paragraph.\n\n* list item\n\n[quote]\n____\nA quote.\n____\n\n[NOTE]\n====\nAn admonition.\n====\n\n----\nlisting\n----\n\n|===\n| cell\n|===\n\n--\nopen block\n--\n",
            );

            let mut count = 0;
            for block in doc.descendant_blocks() {
                assert_eq!(block.resolved_style(), block.declared_style());
                count += 1;
            }

            // Guard against the document silently parsing into fewer blocks
            // than the variants it is meant to cover.
            assert!(
                count >= 14,
                "expected the sample document to yield every block variant, saw {count} blocks"
            );
        }
    }
}
