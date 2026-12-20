use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        AdmonitionBlock, Break, CompoundDelimitedBlock, ContentModel, IsBlock, IsBlockSealed,
        ListBlock, ListItem, ListItemMarker, MediaBlock, Preamble, QuoteBlock, RawDelimitedBlock,
        SectionBlock, SimpleBlock, TableBlock, TocBlock, is_built_in_context,
        media::TargetResolution,
        metadata::{BlockMetadata, DanglingMetadataRun, FollowsMarker, MetadataContext},
        starts_with_admonition_label,
    },
    content::{Content, SubstitutionGroup, SubstitutionStep, substitute_attributes_in_reftext},
    document::{Attribute, InterpretedValue, RefType},
    inlines::InlineNode,
    parser::{InlineRenderer, ReferenceResolver, ReferenceWarnings, XrefSignifier},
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
        let MatchAndWarnings { item, warnings } = Self::parse_internal(source, parser, None, false);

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
        Self::parse_internal(source, parser, None, false)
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
    pub(crate) fn parse_for_list_item(
        source: Span<'src>,
        parser: &mut Parser,
        parent_list_markers: &[ListItemMarker<'src>],
        is_continuation: bool,
    ) -> MatchAndWarnings<'src, BlockParseOutcome<'src>> {
        Self::parse_internal(source, parser, Some(parent_list_markers), is_continuation)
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
    fn parse_internal_inner(
        source: Span<'src>,
        parser: &mut Parser,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
        is_continuation: bool,
        content_start: &mut Option<Span<'src>>,
        attribute_entries: &mut Vec<Attribute<'src>>,
    ) -> MatchAndWarnings<'src, BlockParseOutcome<'src>> {
        // A dangling metadata run found by the previous block parse applies
        // only to the parse that immediately follows it.
        let dangling_run = parser.dangling_metadata_run.take();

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
            Self::register_block_id(
                block.id(),
                Self::block_reftext(&block, None, parser).as_deref(),
                Self::block_signifier(&block, parser),
                block.span(),
                parser,
                &mut warnings,
            );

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

        // Resume a run of block metadata lines with nothing below it, found by
        // the previous block parse, without scanning the rest of it again.
        if parent_list_markers.is_none()
            && !is_continuation
            && let Some(run) = dangling_run
            && run.resumes_at(source)
        {
            return Self::parse_dangling_metadata_line(source, run, parser);
        }

        // Optimization not possible; start by looking for block metadata
        // (title, attrlist, etc.). An attribute entry between the metadata and
        // its block is applied here, and the metadata moves on to the block
        // after it.
        let metadata_context = match parent_list_markers {
            Some(markers) => MetadataContext::list_item(markers, is_continuation),
            None => MetadataContext::Block,
        };

        let (
            MatchAndWarnings {
                item: mut metadata,
                mut warnings,
            },
            last_item_line,
        ) = BlockMetadata::parse_noting_last_item_line(source, metadata_context, parser);

        *attribute_entries = std::mem::take(&mut metadata.attribute_entries);

        // A block title stashed by an enclosing section heading (see
        // `SectionBlock::parse`) is claimed by the next block parsed — this
        // one. A title of the block's own wins, discarding the carried title.
        // The carried title has no source line adjacent to this block, so
        // `title_source` stays `None` (the same shape as a `title=` attribute).
        if let Some(pending_title) = parser.pending_block_title.take()
            && metadata.title.is_none()
        {
            // The carried title arrives as an owned snapshot; rebuild it as a
            // `Content` anchored at the block's start, restoring any deferred
            // cross-references so the title pass can still resolve them.
            metadata.title = Some(crate::content::Content::from_owned_title(
                metadata.block_start,
                pending_title,
            ));
        }

        // Tolerate a blank line between a block's metadata (title, anchor, or
        // attribute list) and the block it decorates. Asciidoctor's
        // `parse_block_metadata_lines` skips blank lines after each metadata
        // line, so metadata separated from its block by one or more blank lines
        // still attaches to that block rather than dangling as a spurious
        // `MissingBlockAfterTitleOrAttributeList`. Advancing `block_start` past
        // the gap lets the block-type dispatch below see the content directly.
        //
        // This applies at the block level only. Inside a list item,
        // blank-separated metadata follows the list-continuation rules handled
        // in `ListItem::parse` (where such metadata is discarded), so leave
        // `block_start` pointing at the blank line for those callers. Likewise,
        // if only blank lines follow (no block content), leave it untouched so
        // the genuinely-dangling-metadata warning still fires.
        if parent_list_markers.is_none() && !metadata.is_empty() {
            let after_blanks = metadata.block_start.discard_empty_lines();
            if after_blanks != metadata.block_start && !after_blanks.is_empty() {
                metadata.block_start = after_blanks;
            }
        }

        // Expose the content start (past the metadata) so `parse_internal` can
        // anchor an unknown-style diagnostic at the block's delimiter or first
        // content line. Every block-type dispatch below reads its content from
        // here, so this is the block's true starting line whichever branch
        // wins.
        *content_start = Some(metadata.block_start);

        // Resolve attribute references in a `[[id,reftext]]` anchor reftext
        // now, while the parser still holds the attributes in effect
        // where the anchor appears. A compound block's body (parsed
        // below) can redefine those attributes, so deferring this to
        // registration — after the body — would record the wrong value.
        // The result is threaded into `block_reftext`.
        let anchor_reftext = metadata
            .anchor_reftext
            .as_ref()
            .map(|span| substitute_attributes_in_reftext(*span, parser));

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

        // Set when the metadata turns out to dangle at the end of its source:
        // the start of its last line that supplies a title, anchor, or
        // attribute list.
        let mut dangling_run_last_item = None;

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

        if !is_verbatim_paragraph {
            if let Some(mut adm_maw) =
                AdmonitionBlock::parse(&metadata, parser, parent_list_markers, is_continuation)
                && let Some(adm) = adm_maw.item
            {
                if !adm_maw.warnings.is_empty() {
                    warnings.append(&mut adm_maw.warnings);
                }

                let block = Self::Admonition(adm.item);

                Self::register_block_id(
                    block.id(),
                    Self::block_reftext(&block, anchor_reftext.as_deref(), parser).as_deref(),
                    Self::block_signifier(&block, parser),
                    block.span(),
                    parser,
                    &mut warnings,
                );

                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: block,
                        after: adm.after,
                    }),
                    warnings,
                };
            }

            if let Some(mut quote_maw) =
                QuoteBlock::parse(&metadata, parser, parent_list_markers, is_continuation)
                && let Some(quote) = quote_maw.item
            {
                if !quote_maw.warnings.is_empty() {
                    warnings.append(&mut quote_maw.warnings);
                }

                let block = Self::Quote(quote.item);

                Self::register_block_id(
                    block.id(),
                    Self::block_reftext(&block, anchor_reftext.as_deref(), parser).as_deref(),
                    Self::block_signifier(&block, parser),
                    block.span(),
                    parser,
                    &mut warnings,
                );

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

                let block = Self::RawDelimited(rdb.item);

                Self::register_block_id(
                    block.id(),
                    Self::block_reftext(&block, anchor_reftext.as_deref(), parser).as_deref(),
                    Self::block_signifier(&block, parser),
                    block.span(),
                    parser,
                    &mut warnings,
                );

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

                let block = Self::CompoundDelimited(cdb.item);

                Self::register_block_id(
                    block.id(),
                    Self::block_reftext(&block, anchor_reftext.as_deref(), parser).as_deref(),
                    Self::block_signifier(&block, parser),
                    block.span(),
                    parser,
                    &mut warnings,
                );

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

                let block = Self::Table(table.item);

                Self::register_block_id(
                    block.id(),
                    Self::block_reftext(&block, anchor_reftext.as_deref(), parser).as_deref(),
                    Self::block_signifier(&block, parser),
                    block.span(),
                    parser,
                    &mut warnings,
                );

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

        if !is_verbatim_paragraph {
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

                    let block = Self::Media(media_block.item);

                    Self::register_block_id(
                        block.id(),
                        Self::block_reftext(&block, anchor_reftext.as_deref(), parser).as_deref(),
                        Self::block_signifier(&block, parser),
                        block.span(),
                        parser,
                        &mut warnings,
                    );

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

                    let block = Self::Toc(toc_block.item);

                    Self::register_block_id(
                        block.id(),
                        Self::block_reftext(&block, anchor_reftext.as_deref(), parser).as_deref(),
                        Self::block_signifier(&block, parser),
                        block.span(),
                        parser,
                        &mut warnings,
                    );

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
            if (line.item.starts_with('\'')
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
                return MatchAndWarnings {
                    item: BlockParseOutcome::Parsed(MatchedItem {
                        item: Self::List(mi_list.item),
                        after: mi_list.after,
                    }),
                    warnings,
                };
            }
        }

        // First, let's look for a fun edge case. Perhaps the text contains
        // block metadata but no block immediately following. If
        // we're not careful, we could spin in a loop (for
        // example, `parse_blocks_until`) thinking there will be
        // another block, but there isn't.

        // The following check disables that spin loop. When this parse
        // succeeds it is reused as the final result rather than re-parsed, so
        // that the captioning side effect of `SimpleBlock::parse` (which can
        // consume a caption counter) happens at most once per block.
        let simple_block_mi =
            SimpleBlock::parse_in_context(&metadata, parser, parent_list_markers, is_continuation);

        if simple_block_mi.is_none() {
            if !attribute_entries.is_empty() {
                // The metadata decorates no block, but the attribute
                // entries after it have already taken effect and must not
                // be re-read as paragraph text, so the metadata is dropped
                // rather than rendered. Asciidoctor drops it the same way.
                return MatchAndWarnings {
                    item: BlockParseOutcome::Dropped(metadata.block_start),
                    warnings,
                };
            } else if !metadata.is_empty() {
                // We have a metadata with no block. Treat it as a simple
                // block but issue a warning.

                warnings.push(Warning::new(
                    metadata.source,
                    WarningKind::MissingBlockAfterTitleOrAttributeList,
                ));

                // If only blank lines follow the metadata, every later line
                // of it that supplies metadata dangles in the same way.
                // Remember the run (once its first line has been read
                // below) so those lines need not be scanned again.
                let dangles_to_end = parent_list_markers.is_none()
                    && !is_continuation
                    && metadata.block_start.discard_empty_lines().is_empty();

                dangling_run_last_item = last_item_line.filter(|_| dangles_to_end);

                // Remove the metadata content so that SimpleBlock will read
                // the title/attrlist line(s) as regular
                // content. The speculative parse failed, so the
                // block is re-parsed below with this stripped metadata.
                metadata.title_source = None;
                metadata.title = None;
                metadata.anchor = None;
                metadata.anchor_reftext = None;
                metadata.attrlist = None;
                metadata.block_start = metadata.source;
            } else if metadata.block_start.byte_offset() > source.byte_offset() {
                // The metadata scan consumed one or more do-nothing lines
                // (e.g. a lone empty `[[]]` anchor) that produced no title,
                // anchor, or attribute list, and no block follows them. The
                // lines are still consumed, so report the source as dropped
                // (resuming at `block_start`) rather than falling through
                // to `NoMatch`: a non-blank source left
                // unadvanced would spin
                // the block-collection loop.
                //
                // The test is that `block_start` actually moved past the
                // `source` this call was given, not merely that the source
                // is non-empty. A non-empty source from which the scan
                // consumed *nothing* leaves `block_start == source`, so
                // reporting it as dropped resumes exactly where this call
                // began — the very spin this branch exists to prevent
                // (issue #1234). Such a source falls through to `NoMatch`
                // below, along with genuinely empty/blank input, and the
                // block-collection loops skip its first line.
                return MatchAndWarnings {
                    item: BlockParseOutcome::Dropped(metadata.block_start),
                    warnings,
                };
            }
        }

        // If no other block kind matches, we can always use SimpleBlock. Reuse
        // the speculative parse above when it succeeded; otherwise (metadata
        // stripped above) parse now.
        let simple_block_mi = match simple_block_mi {
            Some(mi) => Some(mi),
            None => SimpleBlock::parse_in_context(
                &metadata,
                parser,
                parent_list_markers,
                is_continuation,
            ),
        };

        parser.dangling_metadata_run = dangling_run_last_item
            .zip(simple_block_mi.as_ref())
            .and_then(|(last_item_line, mi)| DanglingMetadataRun::new(mi.after, last_item_line));

        let mut result = MatchAndWarnings {
            item: match simple_block_mi {
                Some(mi) => BlockParseOutcome::Parsed(MatchedItem {
                    item: Self::Simple(mi.item),
                    after: mi.after,
                }),
                // Dangling metadata (including metadata whose attribute
                // entries have taken effect) was handled above, so nothing at
                // all is left to read here.
                None => BlockParseOutcome::NoMatch,
            },
            warnings,
        };

        if let BlockParseOutcome::Parsed(ref matched_item) = result.item {
            Self::register_block_id(
                matched_item.item.id(),
                Self::block_reftext(&matched_item.item, anchor_reftext.as_deref(), parser)
                    .as_deref(),
                Self::block_signifier(&matched_item.item, parser),
                matched_item.item.span(),
                parser,
                &mut result.warnings,
            );
        }

        result
    }

    /// Parse the next line of a [`DanglingMetadataRun`] found by the previous
    /// block parse. `source` starts on that line.
    ///
    /// The result is the one a full parse would reach: scanning from this line
    /// finds metadata (the line is at or before the run's last line that
    /// supplies any), which reaches the same end of source with no block below
    /// it. So the metadata is reported as missing its block, and the line is
    /// then read as a paragraph without it. That paragraph carries no ID to
    /// register.
    ///
    /// Warnings found while scanning the metadata are not repeated: the scan
    /// that found the run already reported them for every line in it.
    fn parse_dangling_metadata_line(
        source: Span<'src>,
        run: DanglingMetadataRun,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, BlockParseOutcome<'src>> {
        let source = source.discard_empty_lines();

        let metadata = BlockMetadata {
            title_source: None,
            title: None,
            anchor: None,
            anchor_reftext: None,
            attrlist: None,
            source,
            block_start: source,
            follows_marker: FollowsMarker::Nothing,
            attribute_entries: vec![],
        };

        let warnings = vec![Warning::new(
            source,
            WarningKind::MissingBlockAfterTitleOrAttributeList,
        )];

        let item = SimpleBlock::parse(&metadata, parser).map_or(BlockParseOutcome::NoMatch, |mi| {
            parser.dangling_metadata_run =
                DanglingMetadataRun::resume_after(mi.after, run.last_item_line());

            BlockParseOutcome::Parsed(MatchedItem {
                item: Self::Simple(mi.item),
                after: mi.after,
            })
        });

        MatchAndWarnings { item, warnings }
    }

    /// Determine the [`XrefSignifier`] a cross-reference uses to build
    /// `full`/`short` [`xrefstyle`](crate::parser::XrefStyle) text when this
    /// block is the target.
    ///
    /// A signifier is produced only for an auto-numbered captioned block (e.g.
    /// an image → "Figure 1", a titled table → "Table 1") that has no explicit
    /// reftext. A block with an explicit `reftext` attribute or a
    /// `[[id,reftext]]` anchor reftext uses that text verbatim, so it gets no
    /// signifier; neither does an uncaptioned block or one whose caption was
    /// overridden with `[caption=...]` (which is not numbered).
    fn block_signifier<'a>(block: &'a Block<'a>, parser: &Parser) -> Option<XrefSignifier> {
        // Only captioned blocks are eligible.
        let caption = block.caption()?;

        let has_explicit_reftext = block
            .attrlist()
            .and_then(|attrlist| attrlist.named_attribute("reftext"))
            .is_some()
            || block.anchor_reftext().is_some();
        if has_explicit_reftext {
            return None;
        }

        // Exclude explicit caption overrides, which are not numbered. This is
        // *not* the same as `block.number().is_none()`: an auto-numbered block
        // whose context counter holds a non-integer value (e.g.
        // `:figure-number: A`, rendering "Figure B") also has no bare
        // integer number, yet it is genuinely numbered and must keep
        // its signifier ("Figure B").
        if Self::has_caption_override(block, parser) {
            return None;
        }

        // The caption prefix is "<label> <n>. "; the xrefstyle label is that
        // prefix without its trailing ". " separator (e.g. "Figure 1").
        let label = caption.strip_suffix(". ").unwrap_or(caption).to_string();
        Some(XrefSignifier {
            label,
            emphasize: false,
        })
    }

    /// Whether a captioned block's caption comes from an explicit override
    /// rather than automatic numbering.
    ///
    /// An override is a `caption` attribute on the block (or, for an image, on
    /// the image macro), or a non-empty document-wide `caption` attribute. This
    /// mirrors the override detection in
    /// [`caption::assign_block_caption`](crate::blocks::caption) and
    /// [`MediaBlock::assign_caption`], so the two agree on which blocks are
    /// numbered.
    fn has_caption_override<'a>(block: &'a Block<'a>, parser: &Parser) -> bool {
        let attribute_override = block
            .attrlist()
            .and_then(|attrlist| attrlist.named_attribute("caption"))
            .is_some()
            || matches!(block, Block::Media(media)
                if media.macro_attrlist().named_attribute("caption").is_some());

        attribute_override
            || matches!(
                &*parser.attribute_value("caption"),
                InterpretedValue::Value(value) if !value.is_empty(),
            )
    }

    /// Determine the reftext (a.k.a. xreflabel) used as the link text when a
    /// block is the target of a cross reference. Asciidoctor's precedence is:
    /// an explicit `reftext` attribute, then the reftext supplied with a
    /// block anchor (`[[id,reftext]]`), and finally the block title.
    ///
    /// `anchor_reftext` is the block's `[[id,reftext]]` anchor reftext with its
    /// attribute references already resolved (by the caller, against the
    /// attributes in effect where the anchor appears — captured before the
    /// block's body is parsed, since a compound block's body may itself
    /// redefine those attributes). This matches how the anchor ID and a
    /// `reftext=` attribute (both substituted when the attribute list is
    /// parsed) are handled.
    ///
    /// An explicit reftext — either of the first two — is then run through
    /// [`apply_reftext_subs`], as Asciidoctor's own `reftext` reader does, so
    /// the text a cross reference shows is escaped (and formatted) like any
    /// other inline text. The title branch is already fully substituted.
    fn block_reftext<'a>(
        block: &'a Block<'a>,
        anchor_reftext: Option<&str>,
        parser: &Parser,
    ) -> Option<CowStr<'a>> {
        if let Some(attr) = block
            .attrlist()
            .and_then(|attrlist| attrlist.named_attribute("reftext"))
        {
            return Some(CowStr::from(apply_reftext_subs(attr.value(), parser)));
        }

        if let Some(anchor_reftext) = anchor_reftext {
            return Some(CowStr::from(apply_reftext_subs(anchor_reftext, parser)));
        }

        block.title().map(CowStr::from)
    }

    /// Register a block's ID with the catalog if the block has an ID.
    ///
    /// This should be called for all block types except `SectionBlock`,
    /// which handles its own catalog registration.
    fn register_block_id(
        id: Option<&str>,
        reftext: Option<&str>,
        signifier: Option<XrefSignifier>,
        span: Span<'src>,
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) {
        if let Some(id) = id {
            match parser.register_ref(id, reftext, RefType::Anchor) {
                Ok(()) => {
                    if let Some(signifier) = signifier {
                        parser.set_ref_signifier(id, signifier);
                    }
                }
                Err(_duplicate_error) => {
                    // If registration fails due to duplicate ID, issue a
                    // warning.
                    warnings.push(Warning::new(
                        span,
                        WarningKind::DuplicateId { id: id.to_string() },
                    ));
                }
            }
        }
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
    /// This drives the recursion uniformly via the
    /// [`content_mut`](Self::content_mut) and [`child_blocks_mut`](Self::child_blocks_mut)
    /// accessors, so it needs no per-block-type special casing.
    pub(crate) fn resolve_references(
        &mut self,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        // A section is not resolved here: its resolvable content is its
        // heading, which `content_mut` deliberately does not expose (see
        // `SectionBlock`). Headings are resolved by the document-order title
        // pass (`title_refs::resolve_title_references`), which coordinates
        // cross-references *between* titles (forward and circular) — something
        // per-content resolution cannot see.
        if let Some(content) = self.content_mut() {
            content.resolve_references(resolver, renderer, warnings);
        }

        // Tables hold their resolvable content in cells rather than in a single
        // `content_mut()` value, so they are resolved explicitly here.
        if let Self::Table(table) = self {
            table.resolve_references(resolver, renderer, warnings);
        }

        // A Markdown-style blockquote holds its nested blocks in its own owned
        // source, which the generic `child_blocks_mut()` walk below does not
        // reach, so they are resolved explicitly here.
        if let Self::Quote(quote) = self {
            quote.resolve_references(resolver, renderer, warnings);
        }

        for child in self.child_blocks_mut() {
            child.resolve_references(resolver, renderer, warnings);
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

    if is_built_in_context(style)
        || KNOWN_STYLE_KEYWORDS.contains(&style)
        || ADMONITION_STYLES.contains(&style)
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

/// Applies the substitutions Asciidoctor applies to an **explicit** reference
/// text — a `reftext=` attribute or the reftext of a `[[id,reftext]]` block
/// anchor, on a block or a section — before a cross reference shows it:
/// special characters, quotes, and character replacements (Asciidoctor's
/// `apply_reftext_subs`, over its `REFTEXT_SUBS`).
///
/// The result is HTML, as a title used as the reference text already is, so a
/// cross reference can write either into its link text as is. Without this,
/// `[[a,<b>]]` would put a live `<b>` element in every `<<a>>`.
///
/// The tree is folded directly rather than through
/// [`SubstitutionGroup::apply`], whose recognition side effects (registering
/// an attributed span's id, say) belong to the content the text is written in,
/// not to this copy of it.
pub(crate) fn apply_reftext_subs(text: &str, parser: &Parser) -> String {
    let group = SubstitutionGroup::Custom(vec![
        SubstitutionStep::SpecialCharacters,
        SubstitutionStep::Quotes,
        SubstitutionStep::CharacterReplacements,
    ]);

    let source = Span::new(text);

    let tree = crate::content::inline_builder::build_for_group(
        &group,
        CowStr::from(text),
        source,
        parser,
        None,
    );

    crate::content::inline_builder::fold_html(&tree, &*parser.renderer, &parser.render_context())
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
            // Every built-in context this parser can adopt as a block's context
            // (via `resolved_context`) is a recognized style, even one it does
            // not otherwise treat as a masquerade keyword (e.g. `image`,
            // `audio`, `video`, `table`). Reporting these would contradict the
            // context the parser actually resolved.
            assert_eq!(only_warning("[image]\nbar\n"), None);
            assert_eq!(only_warning("[audio]\n--\nx\n--\n"), None);
            assert_eq!(only_warning("[video]\nbar\n"), None);
            assert_eq!(only_warning("[table]\nbar\n"), None);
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
