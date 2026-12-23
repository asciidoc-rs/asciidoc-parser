use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        AdmonitionVariant, BreakType, ChildBlocks, CommonMetadata, CompoundDelimitedBlock,
        ContentModel, IsBlock, IsBlockSealed, ListItemMarker, RawDelimitedBlock, TableBlock,
        adjust_verbatim_indentation,
        caption::assign_block_caption,
        metadata::{BlockMetadata, FollowsMarker, block_title_text, is_block_attrlist_body},
        quote::starts_unstyled_quote,
        source_block_attrlist, starts_with_admonition_label,
    },
    content::{Content, SubstitutionGroup, inline_builder::CatalogedAnchors},
    document::Attribute,
    inlines::InlineNode,
    internal::chars::is_word_char,
    span::MatchedItem,
    strings::CowStr,
};

/// The style of a simple block.
///
/// This enum is `non_exhaustive`: further styles may be distinguished as the
/// parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum SimpleBlockStyle {
    /// A paragraph block with normal substitutions.
    Paragraph,

    /// A literal block with no substitutions.
    Literal,

    /// Blocks and paragraphs assigned the listing style display their rendered
    /// content exactly as you see it in the source. Listing content is
    /// converted to preformatted text (i.e., `<pre>`). The content is presented
    /// in a fixed-width font and endlines are preserved. Only [special
    /// characters] and callouts are replaced when the document is converted.
    ///
    /// [special characters]: https://docs.asciidoctor.org/asciidoc/latest/subs/special-characters/
    Listing,

    /// A source block is a specialization of a listing block. Developers are
    /// accustomed to seeing source code colorized to emphasize the code’s
    /// structure (i.e., keywords, types, delimiters, etc.).
    Source,
}

impl std::fmt::Debug for SimpleBlockStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SimpleBlockStyle::Paragraph => write!(f, "SimpleBlockStyle::Paragraph"),
            SimpleBlockStyle::Literal => write!(f, "SimpleBlockStyle::Literal"),
            SimpleBlockStyle::Listing => write!(f, "SimpleBlockStyle::Listing"),
            SimpleBlockStyle::Source => write!(f, "SimpleBlockStyle::Source"),
        }
    }
}

/// A block that's treated as contiguous lines of paragraph text (and subject to
/// normal substitutions) (e.g., a paragraph block).
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct SimpleBlock<'src> {
    content: Content<'src>,
    source: Span<'src>,
    style: SimpleBlockStyle,
    meta: CommonMetadata<'src>,

    /// The substitution group applied to `content` when it was parsed.
    substitution_group: SubstitutionGroup,
}

impl std::fmt::Debug for SimpleBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimpleBlock")
            .field("content", &self.content)
            .field("source", &self.source)
            .field("style", &self.style)
            .field("title_source", &self.meta.title_source())
            .field("title", &self.meta.title())
            .field("caption", &self.meta.caption())
            .field("number", &self.meta.number())
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .finish()
    }
}

impl<'src> SimpleBlock<'src> {
    /// Returns a document-order iterator over this block's direct child blocks.
    ///
    /// A simple (paragraph) block never has child blocks, so this iterator is
    /// always empty. See [`FindBlocks`](crate::blocks::FindBlocks) to search
    /// from a [`Block`](crate::blocks::Block) or [`Document`](crate::Document).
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
    ) -> Option<MatchedItem<'src, Self>> {
        let MatchedItem {
            item: (content, style, substitution_group),
            after,
        } = parse_lines(
            metadata.block_start,
            metadata.follows_marker,
            &metadata.attrlist,
            false,
            false,
            false,
            false,
            parser,
            &[],
            None,
        )?;

        // A paragraph carrying a captionable block style (e.g. `[example]`) is
        // captioned and numbered just like its delimited counterpart. The raw
        // context is `paragraph`; `assign_block_caption` resolves the block
        // style to the captioning context.
        let caption = assign_block_caption(
            parser,
            "paragraph",
            metadata.attrlist.as_ref(),
            metadata.title.is_some(),
        );
        let number = caption.as_ref().and_then(|caption| caption.number);
        let caption = caption.map(|caption| caption.prefix);

        Some(MatchedItem {
            item: Self {
                content,
                source: metadata
                    .source
                    .trim_remainder(after)
                    .trim_trailing_whitespace(),
                style,
                meta: simple_block_meta(metadata, style, parser).with_caption(caption, number),
                substitution_group,
            },
            after: after.discard_empty_lines(),
        })
    }

    /// Parse a simple block that could be inside a list item.
    ///
    /// If `parent_list_markers` is given, the block is inside a list item and
    /// ends where that item does (see
    /// [`parse_for_list_item`](Self::parse_for_list_item)). Otherwise, a line
    /// that looks like a list item is part of the block's text, and
    /// `is_continuation` has no effect.
    pub(crate) fn parse_in_context(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
        is_continuation: bool,
    ) -> Option<MatchedItem<'src, Self>> {
        if let Some(parent_list_markers) = parent_list_markers {
            Self::parse_for_list_item(metadata, parser, is_continuation, parent_list_markers, None)
        } else {
            Self::parse(metadata, parser)
        }
    }

    /// Parse a simple block inside a list item, which may be the item's own
    /// text (`metadata.follows_marker` is then a list marker).
    ///
    /// `resume_text_at` is set for an item's own text when the item folds
    /// block metadata below its marker line into that text: the text then
    /// resumes at `resume_text_at`, below the metadata lines. See
    /// `LeadingMetadata` in `list_item.rs`.
    pub(crate) fn parse_for_list_item(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        is_continuation: bool,
        parent_list_markers: &[ListItemMarker<'src>],
        resume_text_at: Option<Span<'src>>,
    ) -> Option<MatchedItem<'src, Self>> {
        let MatchedItem {
            item: (content, style, substitution_group),
            after,
        } = parse_lines(
            metadata.block_start,
            metadata.follows_marker,
            &metadata.attrlist,
            true,
            false,
            is_continuation,
            false,
            parser,
            parent_list_markers,
            resume_text_at,
        )?;

        // A paragraph carrying a captionable block style (e.g. `[example]`) is
        // captioned and numbered just like its delimited counterpart. The raw
        // context is `paragraph`; `assign_block_caption` resolves the block
        // style to the captioning context.
        let caption = assign_block_caption(
            parser,
            "paragraph",
            metadata.attrlist.as_ref(),
            metadata.title.is_some(),
        );
        let number = caption.as_ref().and_then(|caption| caption.number);
        let caption = caption.map(|caption| caption.prefix);

        Some(MatchedItem {
            item: Self {
                content,
                source: metadata
                    .source
                    .trim_remainder(after)
                    .trim_trailing_whitespace(),
                style,
                meta: simple_block_meta(metadata, style, parser).with_caption(caption, number),
                substitution_group,
            },
            after,
        })
    }

    /// Parse a simple block for use in a definition list item.
    ///
    /// In definition lists, indented content is treated as a paragraph
    /// with the indentation stripped, not as a literal block.
    pub(crate) fn parse_for_definition_list(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
    ) -> Option<MatchedItem<'src, Self>> {
        let MatchedItem {
            item: (content, style, substitution_group),
            after,
        } = parse_lines(
            metadata.block_start,
            metadata.follows_marker,
            &metadata.attrlist,
            true,
            true,
            false,
            false,
            parser,
            &[],
            None,
        )?;

        // A paragraph carrying a captionable block style (e.g. `[example]`) is
        // captioned and numbered just like its delimited counterpart. The raw
        // context is `paragraph`; `assign_block_caption` resolves the block
        // style to the captioning context.
        let caption = assign_block_caption(
            parser,
            "paragraph",
            metadata.attrlist.as_ref(),
            metadata.title.is_some(),
        );
        let number = caption.as_ref().and_then(|caption| caption.number);
        let caption = caption.map(|caption| caption.prefix);

        Some(MatchedItem {
            item: Self {
                content,
                source: metadata
                    .source
                    .trim_remainder(after)
                    .trim_trailing_whitespace(),
                style,
                meta: simple_block_meta(metadata, style, parser).with_caption(caption, number),
                substitution_group,
            },
            after,
        })
    }

    /// Parse an indented block that sits directly below a block attached to a
    /// list item, with no blank line or `+` continuation between them.
    ///
    /// Asciidoctor reads such a block with `read_paragraph_lines` set to break
    /// at lists: every line that starts a list item, however far it is
    /// indented, ends the block (as a blank line, a `+`, a delimiter, or a
    /// block attribute line does), and comment lines are kept as text.
    /// The block is a literal paragraph, except in a description list
    /// (`in_description_list`), where Asciidoctor makes it a normal
    /// paragraph instead. Either way, the indentation is removed.
    pub(crate) fn parse_below_list_item_block(
        source: Span<'src>,
        parser: &Parser,
        in_description_list: bool,
    ) -> Option<MatchedItem<'src, Self>> {
        parse_lines(
            source,
            FollowsMarker::Nothing,
            &None,
            true,
            in_description_list,
            false,
            true,
            parser,
            &[],
            None,
        )
        .map(
            |MatchedItem {
                 item: (content, style, substitution_group),
                 after,
             }| MatchedItem {
                item: Self {
                    content,
                    source: source.trim_remainder(after).trim_trailing_whitespace(),
                    style,
                    meta: CommonMetadata::default(),
                    substitution_group,
                },
                after,
            },
        )
    }

    pub(crate) fn parse_fast(
        source: Span<'src>,
        parser: &Parser,
    ) -> Option<MatchedItem<'src, Self>> {
        let MatchedItem {
            item: (content, style, substitution_group),
            after,
        } = parse_lines(
            source,
            FollowsMarker::Nothing,
            &None,
            false,
            false,
            false,
            false,
            parser,
            &[],
            None,
        )?;

        let source = content.original();

        Some(MatchedItem {
            item: Self {
                content,
                source,
                style,
                meta: CommonMetadata::default(),
                substitution_group,
            },
            after: after.discard_empty_lines(),
        })
    }

    /// Return the interpreted content of this block.
    pub fn content(&self) -> &Content<'src> {
        &self.content
    }

    /// Return the style of this block.
    pub fn style(&self) -> SimpleBlockStyle {
        self.style
    }

    /// Reports whether this block consists of nothing but comment lines.
    ///
    /// This parser reads such a comment as a paragraph with no content. A
    /// block sequence drops it unless it carries metadata (see
    /// `parse_blocks_until`); a list item keeps it.
    pub(crate) fn is_comment_only(&self) -> bool {
        self.style == SimpleBlockStyle::Paragraph
            && self.content.is_empty()
            && self
                .content
                .original()
                .data()
                .lines()
                .all(|line| line.starts_with("//") && !line.starts_with("///"))
    }
}

/// Parse the content-bearing lines for this block.
///
/// `follows_marker` says whether `source` begins directly after a list marker
/// or admonition label. If it does, its first line is text even if it begins
/// with `//`.
///
/// If `force_paragraph_style` is true, indented content is treated as a
/// paragraph (with indentation stripped) rather than as a literal block. This
/// is used for definition list items where indentation is purely visual
/// formatting.
///
/// If `preserve_literal_indent` is true and the content is a literal block,
/// indentation is preserved as-is (used for `+` continuation content).
///
/// If `break_at_list` is true, any line that starts a list item ends the block,
/// however far it is indented, and comment lines are kept as text. This is how
/// Asciidoctor's `read_paragraph_lines` reads an indented block directly below
/// a block attached to a list item (see
/// [`SimpleBlock::parse_below_list_item_block`]).
///
/// `resume_text_at` is for a list item's own text whose marker line is
/// directly above block metadata that the item folds into that text: the
/// text skips the metadata lines and resumes at `resume_text_at` (see
/// [`SimpleBlock::parse_for_list_item`]).
#[allow(clippy::too_many_arguments)]
fn parse_lines<'src>(
    source: Span<'src>,
    follows_marker: FollowsMarker,
    attrlist: &Option<Attrlist<'src>>,
    mut stop_for_list_items: bool,
    force_paragraph_style: bool,
    preserve_literal_indent: bool,
    break_at_list: bool,
    parser: &Parser,
    parent_list_markers: &[ListItemMarker<'src>],
    mut resume_text_at: Option<Span<'src>>,
) -> Option<MatchedItem<'src, (Content<'src>, SimpleBlockStyle, SubstitutionGroup)>> {
    let source_after_whitespace = source.discard_whitespace();
    let first_line_indent = source_after_whitespace.col() - 1;

    // Track if we're in "indented literal" mode (literal style from
    // indentation). In this mode, we should still stop for list markers
    // that are NOT indented.
    let mut indented_literal_mode = false;

    let block_style = attrlist
        .as_ref()
        .and_then(|attrlist| attrlist.block_style());

    // A paragraph with a style that builds a block of its own (`[example]`,
    // `[verse]`, `[NOTE]`, …) is never a literal paragraph, however its first
    // line is indented: Asciidoctor makes a literal paragraph of indented
    // lines only when no such style is declared, and hands the styled block
    // its lines as written.
    let styled_paragraph = block_style.is_some_and(is_styled_paragraph_style);

    let indented = source_after_whitespace.col() != source.col();

    // Indented content (outside a description list) runs to the next blank
    // line: don't stop for list markers (they become part of its text). This
    // holds for a styled paragraph too; Asciidoctor reads an indented run
    // below a list continuation that way before it looks at the style.
    if indented && !force_paragraph_style {
        stop_for_list_items = false;
    }

    // When force_paragraph_style is true, we still need to track that the
    // content is indented so we can properly stop at unindented list markers.
    if indented && force_paragraph_style {
        indented_literal_mode = true;
    }

    let mut style = if !indented || force_paragraph_style || styled_paragraph {
        SimpleBlockStyle::Paragraph
    } else {
        SimpleBlockStyle::Literal
    };

    // Block style can override the interpretation of literal from reading
    // indentation.
    //
    // A paragraph styled `literal`, `listing`, or `source` is a verbatim
    // block, not an indented literal paragraph. Asciidoctor reads its lines
    // as they are (`build_block` with the `:verbatim` content model), so its
    // indentation is kept unless the `indent` attribute (or `source-indent`)
    // says otherwise.
    let mut explicit_verbatim_style = false;

    // A `verse` paragraph is read like the verbatim styles (Asciidoctor's
    // `VERBATIM_STYLES` include it, and builds it with the `:verbatim` content
    // model): every line up to the next blank line is text, comment lines and
    // block attribute or delimiter lines included, and its `indent` and
    // `tabsize` attributes apply. Unlike those styles, it keeps the normal
    // substitutions.
    let verse_style = block_style == Some("verse");

    match block_style {
        Some("normal") => {
            style = SimpleBlockStyle::Paragraph;
        }

        Some("verse") => {
            stop_for_list_items = false;
            indented_literal_mode = false;
        }

        Some("literal") => {
            stop_for_list_items = false;
            indented_literal_mode = false;
            explicit_verbatim_style = true;
            style = SimpleBlockStyle::Literal;
        }

        Some("listing") => {
            stop_for_list_items = false;
            indented_literal_mode = false;
            explicit_verbatim_style = true;
            style = SimpleBlockStyle::Listing;
        }

        Some("source") => {
            stop_for_list_items = false;
            indented_literal_mode = false;
            explicit_verbatim_style = true;
            style = SimpleBlockStyle::Source;
        }

        _ => {}
    }

    // Whether the lines are read verbatim (see `verse_style` above).
    let reads_verbatim = explicit_verbatim_style || verse_style;

    // A `[comment]` paragraph is raw: its content is retained verbatim and not
    // interpreted, so (like the `////` and `[comment]` open-block forms) inner
    // `//` lines must be preserved rather than stripped as line comments.
    let comment_style = is_comment_style(attrlist.as_ref());

    let mut next = source;
    let mut filtered_lines: Vec<&'src str> = vec![];

    // `true` while the next line is the first of a list item's text below the
    // metadata that `resume_text_at` skips.
    let mut resumes_text = false;

    // Source span of each surviving line, kept in lockstep with
    // `filtered_lines` so the attribute-references substitution can locate
    // an `attribute-missing=warn` warning at the precise source offset of
    // the offending reference (see `Content::from_filtered_lines`).
    let mut skipped_comment_line = false;

    // `true` until the first line below a description-list item's own text
    // (the text on the term's line) has been looked at.
    let mut description_text_line_pending =
        matches!(follows_marker, FollowsMarker::ListMarker { .. })
            && matches!(
                parent_list_markers.last(),
                Some(ListItemMarker::DefinedTerm { .. })
            );

    while let Some(line_mi) = next.take_non_empty_line() {
        let line = line_mi.item;

        // If we've skipped a comment line and this is a section header, stop
        // here so the section can be parsed as a separate block. Only
        // do this at the top level (not inside lists), indicated by
        // stop_for_list_items being false.
        if !stop_for_list_items
            && skipped_comment_line
            && style == SimpleBlockStyle::Paragraph
            && is_section_header(line.data(), parser.level_offset())
        {
            break;
        }

        // A leading line comment sitting directly above a line that begins a
        // new block must not absorb that line as paragraph content. Terminate
        // the comment-only block here so the following line gets a fresh
        // dispatch. This is scoped to the case where only comment lines have
        // been consumed so far (`filtered_lines` still empty); once real
        // content has accumulated, the general stop conditions below take over.
        //
        // Inside a list, this applies only to a block attached by a `+`
        // continuation (`preserve_literal_indent`). An item's principal text
        // begins after the marker on the marker's own line, so a leading `//`
        // there is not a comment line.
        if (!stop_for_list_items || preserve_literal_indent)
            && skipped_comment_line
            && filtered_lines.is_empty()
            && style == SimpleBlockStyle::Paragraph
            && (starts_new_block(
                next,
                parser,
                stop_for_list_items.then_some(parent_list_markers),
            ) || (stop_for_list_items && line.data() == "+"))
        {
            break;
        }

        // There are several stop conditions for simple paragraph blocks. These
        // "shouldn't" be encountered on the first line (we shouldn't be calling
        // `SimpleBlock::parse` in these conditions), but in case it is, we
        // simply ignore them on the first line.
        if !filtered_lines.is_empty() && !std::mem::take(&mut resumes_text) {
            // The first line below a description-list item's own text (past
            // any comment lines) may start a block of its own, or carry a
            // title that Asciidoctor drops; see
            // `classify_line_below_description_text`.
            if description_text_line_pending && !is_comment_line(line.data()) {
                description_text_line_pending = false;

                match classify_line_below_description_text(next, parser, parent_list_markers) {
                    LineBelowDescriptionText::StartsBlock => break,
                    LineBelowDescriptionText::Text(after_titles) => {
                        if after_titles.byte_offset() != next.byte_offset() {
                            next = after_titles;
                            continue;
                        }
                    }
                }
            }

            // In indented literal mode, only stop for list markers that are NOT
            // indented (at column 1). This allows definition list
            // items to be properly separated.
            let should_check_for_list_marker =
                stop_for_list_items && (!indented_literal_mode || line.col() == 1);

            // If we've already started accumulating content for this list item
            // paragraph, we don't stop for list markers at any
            // level other than our own or a parent level.
            if should_check_for_list_marker
                && let Some(marker_mi) = ListItemMarker::parse(line, parser)
            {
                // In description list continuation context, don't stop for
                // deeper-nested description list markers (e.g., ::: when the
                // current context is ::). They are treated as paragraph text.
                let is_ancestor_list = parent_list_markers
                    .iter()
                    .any(|p| p.is_match_for(&marker_mi.item));

                if is_ancestor_list || !preserve_literal_indent {
                    break;
                }
            }

            if break_at_list && ListItemMarker::parse(line, parser).is_some() {
                break;
            }

            // A verbatim paragraph attached to a list item by a `+`
            // continuation ends at a sibling or ancestor list marker, because
            // the list item ends there: Asciidoctor's
            // `read_lines_for_list_item` stops at that marker before the
            // paragraph is read. Indented content is read as one literal run up
            // to the next blank line, so a marker inside it is text.
            if reads_verbatim
                && preserve_literal_indent
                && first_line_indent == 0
                && let Some(marker_mi) = ListItemMarker::parse(line, parser)
                && parent_list_markers
                    .iter()
                    .any(|p| p.is_match_for(&marker_mi.item))
            {
                break;
            }

            // A literal paragraph read from indentation inside a description
            // list ends at a term of that list (or of an enclosing description
            // list), however far it is indented: Asciidoctor's
            // `read_lines_for_list_item` reads such a paragraph only up to the
            // next sibling item in a description list. In other list types the
            // marker line is part of the literal text.
            if style == SimpleBlockStyle::Literal
                && !explicit_verbatim_style
                && let Some(marker_mi) = ListItemMarker::parse(line, parser)
                && matches!(marker_mi.item, ListItemMarker::DefinedTerm { .. })
                && parent_list_markers
                    .iter()
                    .any(|p| p.is_match_for(&marker_mi.item))
            {
                break;
            }

            if line.data() == "+" {
                break;
            }

            // A paragraph with an explicit verbatim style (or the `verse`
            // style) reads every line up to the next blank line (or `+`) as
            // text, as Asciidoctor's `build_block` with the `:verbatim`
            // content model does, so an attribute list, an anchor, or a
            // delimiter line is kept.
            if !reads_verbatim && interrupts_paragraph(&line) {
                // The block metadata below a list item's marker line, which the
                // item folds into its text, is skipped like a comment line.
                // Its first line is text, whatever it holds (even a `+`).
                if let Some(text_start) = resume_text_at.take()
                    && filtered_lines.len() == 1
                {
                    next = text_start;
                    resumes_text = true;
                    continue;
                }

                break;
            }
        }

        let line_follows_marker =
            follows_marker != FollowsMarker::Nothing && next.byte_offset() == source.byte_offset();
        next = line_mi.after;

        // Only strip comment lines in paragraph style. In
        // literal/listing/source blocks and verse paragraphs, "//" lines are
        // preserved as content; likewise a `[comment]` paragraph retains its
        // content
        // verbatim (raw). Text that follows a marker is not at the start of its
        // source line, so it isn't a comment line either. Nor are comment lines
        // stripped when breaking at lists: Asciidoctor reads those lines
        // verbatim, even when it then makes a paragraph of them.
        if !comment_style
            && !line_follows_marker
            && !break_at_list
            && !verse_style
            && style == SimpleBlockStyle::Paragraph
            && line.starts_with("//")
            && !line.starts_with("///")
        {
            skipped_comment_line = true;
            continue;
        }

        filtered_lines.push(line.trim_trailing_whitespace().data());
    }

    // Which of the content's inline anchors are cataloged, decided before the
    // lines below lose their indent, since an indented paragraph's are not.
    //
    // Asciidoctor scans only what its `next_block` reads in the
    // normal-paragraph branch, which a block reaches with no style, `normal`,
    // or a style it does not know (`[stem]`, say). A verbatim style, `verse`,
    // `comment`, or another style that builds a block of its own (`[quote]`,
    // `[example]`, `[NOTE]`, … — see `is_styled_paragraph_style`) never
    // reaches it, nor do indented lines, which take the literal branch unless
    // the style is `normal` (an unknown style is dropped first).
    let not_a_paragraph = comment_style
        || reads_verbatim
        || styled_paragraph
        || style != SimpleBlockStyle::Paragraph
        || (indented && block_style != Some("normal"));

    let cataloged = match follows_marker {
        _ if not_a_paragraph => CatalogedAnchors::Nothing,

        // A list item's own text: the line with the marker, and the lines
        // below, which Asciidoctor reads as a paragraph of their own and
        // catalogs only if the first of them is not indented.
        FollowsMarker::ListMarker {
            catalogs_leading_anchor,
        } => CatalogedAnchors::ListItemText {
            leading: catalogs_leading_anchor,
            below_first_line: filtered_lines
                .get(1)
                .is_some_and(|line| !line.starts_with([' ', '\t'])),
        },

        FollowsMarker::Nothing | FollowsMarker::AdmonitionLabel => CatalogedAnchors::All,
    };

    // Lines lose the indentation they share, as Asciidoctor's
    // `adjust_indentation!` removes the *minimum* indent across them: `"  a\n
    // b"` reads as `" a\nb"`, and an unindented line anywhere among them leaves
    // every line as written. A paragraph with an explicit verbatim style (or
    // the `verse` style) strips nothing here; any indent adjustment comes from
    // `adjust_verbatim_indentation` once all lines are read. Nor does any
    // other styled paragraph, which keeps its lines as written.
    if !reads_verbatim {
        match follows_marker {
            // An indented paragraph: a literal paragraph, or the paragraph
            // text of a description list item.
            FollowsMarker::Nothing if first_line_indent > 0 && !styled_paragraph => {
                strip_common_indent(&mut filtered_lines);
            }

            // A list item's wrapped text, after the line with the marker.
            // Asciidoctor reads these lines as a block of their own, so the
            // first line's position plays no part.
            FollowsMarker::ListMarker { .. } => {
                if let Some(wrapped_lines) = filtered_lines.get_mut(1..) {
                    strip_common_indent(wrapped_lines);
                }
            }

            // An admonition paragraph keeps its lines as written.
            FollowsMarker::Nothing | FollowsMarker::AdmonitionLabel => {}
        }
    }

    let source = source.trim_remainder(next).trim_trailing_whitespace();
    if source.is_empty() {
        return None;
    }

    let mut content = if reads_verbatim {
        verbatim_content(source, &filtered_lines, attrlist.as_ref(), style, parser)
    } else {
        Content::from_filtered_lines(source, &filtered_lines)
    };

    // A `[comment]`-styled paragraph is the single-paragraph form of a comment
    // block. Its content is retained in the parsed model (this parser does not
    // discard comments) but is not interpreted: no substitutions are applied,
    // matching the raw content model of a `////` comment block.
    let sub_group = if comment_style {
        SubstitutionGroup::None
    } else {
        base_substitution_group(style)
            .override_via_attrlist(attrlist.as_ref(), Some(parser))
            .without_unused_callouts(&content.rendered)
    };

    sub_group.apply_cataloging(&mut content, parser, attrlist.as_ref(), cataloged);

    Some(MatchedItem {
        item: (content, style, sub_group),
        after: next,
    })
}

/// Remove the indentation (spaces and tabs) that every line in `lines` shares.
///
/// This mirrors Asciidoctor's `Parser.adjust_indentation!` with no `indent`
/// target: it measures each line's leading whitespace, takes the minimum, and
/// strips that many characters from every line. If any line is unindented,
/// nothing changes. `lines` holds no blank lines (a blank line ends the
/// paragraph), so every line counts toward the minimum.
fn strip_common_indent(lines: &mut [&str]) {
    let indent_of = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();

    let min_indent = lines.iter().map(|line| indent_of(line)).min().unwrap_or(0);

    if min_indent > 0 {
        for line in lines.iter_mut() {
            *line = line.get(min_indent..).unwrap_or(line);
        }
    }
}

/// Take a simple block's metadata from the metadata lines parsed ahead of it.
///
/// A `source` paragraph with no language of its own takes its language from
/// the `source-language` document attribute, as a `[source]` listing block
/// does. (A paragraph is never *promoted* to a source block: only a `source`
/// style makes one.)
fn simple_block_meta<'src>(
    metadata: &BlockMetadata<'src>,
    style: SimpleBlockStyle,
    parser: &Parser,
) -> CommonMetadata<'src> {
    CommonMetadata::from_metadata(metadata).map_attrlist(|attrlist| {
        if style == SimpleBlockStyle::Source {
            source_block_attrlist(attrlist, parser)
        } else {
            attrlist
        }
    })
}

/// Build the content of a paragraph with an explicit verbatim style (`literal`,
/// `listing`, or `source`), applying the block's `indent` and `tabsize`
/// attributes as a delimited verbatim block does.
///
/// Only a `source` paragraph falls back to the `source-indent` document
/// attribute. An [`IndentWidthClamped`] warning for a width that exceeded the
/// cap is reported on the paragraph's first line.
///
/// [`IndentWidthClamped`]: crate::warnings::WarningKind::IndentWidthClamped
fn verbatim_content<'src>(
    source: Span<'src>,
    filtered_lines: &[&'src str],
    attrlist: Option<&Attrlist<'src>>,
    style: SimpleBlockStyle,
    parser: &Parser,
) -> Content<'src> {
    // Join the lines once: the joined text is the content as it stands when
    // no adjustment applies.
    let text = Content::join_filtered_lines(filtered_lines);

    let Some((adjusted, clamped)) = adjust_verbatim_indentation(
        text.as_ref(),
        attrlist,
        style == SimpleBlockStyle::Source,
        parser,
    ) else {
        return Content::from_filtered_text(source, text);
    };

    let first_line = source.take_line().item;
    for warning in clamped {
        parser.record_substitution_warning(first_line, warning);
    }

    Content::from_filtered_text(source, adjusted.into())
}

/// The base substitution group for a simple block of the given style, before
/// any `subs` override from the attribute list is applied.
///
/// Only literal paragraphs (detected by indentation) use verbatim
/// substitutions; the listing and source styles declared via an attribute list
/// still use normal substitutions.
fn base_substitution_group(style: SimpleBlockStyle) -> SubstitutionGroup {
    match style {
        SimpleBlockStyle::Literal => SubstitutionGroup::Verbatim,
        SimpleBlockStyle::Listing | SimpleBlockStyle::Source | SimpleBlockStyle::Paragraph => {
            SubstitutionGroup::Normal
        }
    }
}

/// Reports whether `style`, declared on a paragraph, makes it a block of its
/// own whose lines are kept as written — any style in Asciidoctor's
/// `PARAGRAPH_STYLES` other than `normal`, or an admonition style.
///
/// Such a paragraph is never a literal paragraph, even when its first line is
/// indented (`Parser.next_block` builds a literal paragraph only when `indented
/// && !style`). A `normal` or unrecognized style does not count: Asciidoctor
/// resets an unrecognized style, so an indented paragraph carrying one is a
/// literal paragraph, and an indented `[normal]` paragraph loses its common
/// indentation.
pub(crate) fn is_styled_paragraph_style(style: &str) -> bool {
    matches!(
        style,
        "abstract"
            | "comment"
            | "example"
            | "listing"
            | "literal"
            | "open"
            | "partintro"
            | "pass"
            | "quote"
            | "sidebar"
            | "source"
            | "verse"
    ) || AdmonitionVariant::from_style(style).is_some()
}

/// Returns `true` if this paragraph carries the `comment` block style (i.e.
/// `[comment]`), making it a comment paragraph whose content is retained but
/// not interpreted.
fn is_comment_style(attrlist: Option<&Attrlist<'_>>) -> bool {
    attrlist.and_then(|attrlist| attrlist.block_style()) == Some("comment")
}

impl<'src> IsBlockSealed<'src> for SimpleBlock<'src> {}

impl<'src> SimpleBlock<'src> {
    pub(crate) fn content_mut(&mut self) -> Option<&mut Content<'src>> {
        Some(&mut self.content)
    }
}

impl<'src> IsBlock<'src> for SimpleBlock<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Simple
    }

    fn rendered_content(&self) -> Option<&str> {
        Some(self.content.rendered())
    }

    fn inlines(&self) -> Option<&[InlineNode<'src>]> {
        Some(self.content.inlines())
    }

    fn raw_context(&self) -> CowStr<'src> {
        "paragraph".into()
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

    fn caption(&self) -> Option<&str> {
        self.meta.caption()
    }

    fn number(&self) -> Option<usize> {
        self.meta.number()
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
        self.attrlist().and_then(Attrlist::recorded_style)
    }

    fn substitution_group(&self) -> SubstitutionGroup {
        // The group actually applied to this block's content in `parse_lines`:
        // a `[comment]` paragraph is raw (no substitutions), otherwise the base
        // group derived from the style, then any `subs` override from the
        // attribute list, less a `callouts` step the content gives no work.
        self.substitution_group.clone()
    }
}

impl<'src> HasSpan<'src> for SimpleBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

/// Reports whether `line` ends the paragraph directly above it: a block
/// attribute line or anchor, or a block delimiter (a table delimiter such as
/// `|===` included, as in Asciidoctor's `is_delimited_block?`).
pub(crate) fn interrupts_paragraph(line: &Span<'_>) -> bool {
    is_block_attribute_line(line.data())
        || (line.starts_with(['/', '-', '.', '+', '=', '*', '_', '`'])
            && (RawDelimitedBlock::is_valid_delimiter(line)
                || CompoundDelimitedBlock::is_valid_delimiter(line)))
        || TableBlock::is_table_delimiter(line)
}

/// Reports whether `line` is shaped like a block attribute list or a block
/// anchor, as Asciidoctor's `BlockAttributeLineRx` decides when it ends a
/// paragraph:
///
/// ```text
/// ^\[(?:|[#{CC_WORD}.#%{,"']#{CC_ANY}*|\[(?:|[#{CC_ALPHA}_:][#{CC_WORD}\-:.]*(?:, *#{CC_ANY}+)?)\])\]$
/// ```
///
/// Any other bracketed line, such as `[[1bad]]` (an anchor whose ID cannot
/// start with a digit) or `[ x]`, is paragraph text, so a run of such lines
/// stays one paragraph rather than becoming a paragraph per line.
pub(crate) fn is_block_attribute_line(line: &str) -> bool {
    let Some(inner) = line
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return false;
    };

    match inner.strip_prefix('[') {
        // `[[]]`, `[[id]]`, or `[[id, reftext]]`
        Some(anchor) => anchor.strip_suffix(']').is_some_and(is_block_anchor_body),

        // `[]` or an attribute list
        None => is_block_attrlist_body(inner),
    }
}

/// Reports whether `body`, the text between `[[` and `]]`, is empty or an ID
/// optionally followed by a comma and reference text, per the anchor branch of
/// Asciidoctor's `BlockAttributeLineRx`.
fn is_block_anchor_body(body: &str) -> bool {
    if body.is_empty() {
        return true;
    }

    let (id, reftext) = match body.split_once(',') {
        Some((id, reftext)) => (id, Some(reftext)),
        None => (body, None),
    };

    let mut id_chars = id.chars();

    id_chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == ':')
        && id_chars.all(|c| is_word_char(c) || matches!(c, '-' | ':' | '.'))
        && reftext.is_none_or(|r| !r.is_empty())
}

/// Reports whether the first line of `source` begins something other than an
/// ordinary paragraph, so that a comment line directly above it must not draw
/// it into the comment's own block.
///
/// This mirrors the dispatch in [`Block::parse`](crate::blocks::Block), other
/// than section headings, which are subject to their own rule (see
/// [`is_section_header`]). It needs to be accurate only in one direction: a
/// line that is reported here but that the dispatch then declines is parsed as
/// a paragraph of its own, which renders the same as the merged form.
///
/// A style declared for the block that the comment is part of doesn't matter
/// here. Metadata carries across a comment (see [`BlockMetadata::parse`]), so
/// if the line is text that the style could claim, the comment has already been
/// skipped.
///
/// `parent_list_markers` is given if that block is inside a list item.
fn starts_new_block(
    source: Span<'_>,
    parser: &Parser,
    parent_list_markers: Option<&[ListItemMarker<'_>]>,
) -> bool {
    let line = source.take_normalized_line().item;

    // Block metadata and delimiters are block boundaries whatever the style.
    // Any bracketed line is taken as such, whether or not it is valid metadata;
    // as above, reporting a line that turns out to be paragraph text is
    // harmless here. (Directly below paragraph text, only a line shaped like
    // block metadata is a boundary; see `interrupts_paragraph`.)
    if block_title_text(line).is_some()
        || (line.starts_with('[') && line.ends_with(']'))
        || RawDelimitedBlock::is_valid_delimiter(&line)
        || CompoundDelimitedBlock::is_valid_delimiter(&line)
        || TableBlock::is_table_delimiter(&line)
    {
        return true;
    }

    is_block_macro_line(line)
        || BreakType::from_line(line.data()).is_some()
        || ListItemMarker::parse(line, parser).is_some()
        || line.starts_with([' ', '\t'])
        || starts_with_admonition_label(line)
        || starts_unstyled_quote(source, parser, parent_list_markers)
        || Attribute::is_entry(source)
}

/// Reports whether `line` is shaped like one of the block macros this parser
/// recognizes.
pub(crate) fn is_block_macro_line(line: Span<'_>) -> bool {
    line.ends_with(']')
        && ["image::", "video::", "audio::", "toc::"]
            .iter()
            .any(|name| line.starts_with(name))
}

/// Reports whether `line` is a line comment (`//`, but not `///`).
pub(crate) fn is_comment_line(line: &str) -> bool {
    line.starts_with("//") && !line.starts_with("///")
}

/// How the line directly below a description-list item's own text (the text
/// on the term's line) is read.
enum LineBelowDescriptionText<'src> {
    /// The line starts a block of its own, or is a title for one, so the
    /// item's text ends above it.
    StartsBlock,

    /// The item's text continues at the given span, which is past any block
    /// title lines and attribute entries that had nothing to decorate.
    Text(Span<'src>),
}

/// Decides how the line at the start of `source`, directly below a
/// description-list item's own text, is read.
///
/// Asciidoctor reads the lines below that text with `next_block`, as a block
/// of their own, and folds that block back into the text only if it is a
/// paragraph. So a line that starts any other block (an admonition paragraph,
/// a break, a block macro, a Markdown-style or quoted-paragraph quote, or a
/// nested list) ends the item's text. A block title above such a block (or
/// above a nested list) decorates it. A title above anything else has nothing
/// to decorate and is dropped: above paragraph text (which is folded into the
/// item's text without it), above a term or item of an enclosing list, or above
/// a blank line or a delimiter (either of which ends the item's text anyway).
///
/// An attribute entry is read like a title. Above a block of its own, it is
/// left for the list item to apply. Above anything else, it is skipped without
/// being applied: Asciidoctor applies an entry again as it converts the block
/// that the entry decorates, so one that decorates nothing, or a paragraph that
/// is folded into the item's text, has no effect on converted text.
///
/// Other list types fold every such line into the item's text, in Asciidoctor
/// as here.
fn classify_line_below_description_text<'src>(
    source: Span<'src>,
    parser: &Parser,
    parent_list_markers: &[ListItemMarker<'_>],
) -> LineBelowDescriptionText<'src> {
    let mut after_titles = source;
    let mut decorates_block = false;

    // Skip the block titles and attribute entries, and any line comments among
    // or after them, as Asciidoctor's `parse_block_metadata_lines` does: a
    // comment between a title and the block it decorates does not detach the
    // title.
    loop {
        let line_mi = after_titles.take_normalized_line();
        let line = line_mi.item.data();

        if block_title_text(line_mi.item).is_some() {
            decorates_block = true;
        } else if let Some(after_entry) = Attribute::skip_entry(after_titles) {
            decorates_block = true;
            after_titles = after_entry;
            continue;
        } else if !is_comment_line(line) {
            break;
        }

        after_titles = line_mi.after;
    }

    let line = after_titles.take_normalized_line().item;

    // Below a title or an attribute entry, a block attribute line or a blank
    // line matters only if it leads to a list nested in this item, which they
    // all decorate. Otherwise, it ends the item.
    if decorates_block && (line.is_empty() || is_block_attribute_line(line.data())) {
        return if leads_to_nested_list(after_titles, parser, parent_list_markers) {
            LineBelowDescriptionText::StartsBlock
        } else {
            LineBelowDescriptionText::Text(after_titles)
        };
    }

    if let Some(marker_mi) = ListItemMarker::parse(line, parser) {
        // A term or item of this or an enclosing list ends this item, and any
        // title above it is dropped. Any other marker starts a nested list.
        return if parent_list_markers
            .iter()
            .any(|marker| marker.is_match_for(&marker_mi.item))
        {
            LineBelowDescriptionText::Text(after_titles)
        } else {
            LineBelowDescriptionText::StartsBlock
        };
    }

    if is_block_macro_line(line)
        || BreakType::from_line(line.data()).is_some()
        || starts_with_admonition_label(line)
        || starts_unstyled_quote(after_titles, parser, Some(parent_list_markers))
    {
        LineBelowDescriptionText::StartsBlock
    } else {
        LineBelowDescriptionText::Text(after_titles)
    }
}

/// Skips the block attribute lines and block anchors at the start of `source`,
/// and any blank lines below each of them.
pub(crate) fn skip_attribute_lines(source: Span<'_>) -> Span<'_> {
    let mut cursor = source;

    loop {
        let line = cursor.take_normalized_line();
        if !is_block_attribute_line(line.item.data()) {
            return cursor;
        }
        cursor = line.after.discard_empty_lines();
    }
}

/// Reports whether the blank lines and block attribute lines at the start of
/// `source`, in a description-list item, lead to a list that is nested in the
/// item. A callout list is not nested below a blank line.
pub(crate) fn leads_to_nested_list(
    source: Span<'_>,
    parser: &Parser,
    parent_list_markers: &[ListItemMarker<'_>],
) -> bool {
    let list_start = skip_attribute_lines(source.discard_empty_lines());

    ListItemMarker::parse(list_start, parser).is_some_and(|marker_mi| {
        !(matches!(marker_mi.item, ListItemMarker::Callout(_))
            && blank_lines_directly_above(list_start, source)
                .next()
                .is_some())
            && !parent_list_markers
                .iter()
                .any(|marker| marker.is_match_for(&marker_mi.item))
    })
}

/// Iterates over the blank lines directly above `line`, from the lowest one up,
/// that do not begin before `start`. Each item is the length of that line and
/// those below it, up to `line`.
///
/// This reads only those lines (and the one above them), however far away
/// `start` is.
pub(crate) fn blank_lines_directly_above<'src>(
    line: Span<'src>,
    start: Span<'src>,
) -> impl Iterator<Item = usize> + 'src {
    let mut above = start.trim_remainder(line).data();
    let len = above.len();

    std::iter::from_fn(move || {
        let lines_above = above.strip_suffix('\n')?;
        let line_start = lines_above.rfind('\n').map_or(0, |newline| newline + 1);
        let (rest, blank_line) = above.split_at(line_start);

        let is_blank = blank_line.trim_matches([' ', '\t', '\r', '\n']).is_empty();
        is_blank.then(|| {
            above = rest;
            len - line_start
        })
    })
}

/// Returns the source from the line directly above `line`, if that line is
/// blank and does not begin before `start`.
pub(crate) fn blank_line_directly_above<'src>(
    line: Span<'src>,
    start: Span<'src>,
) -> Option<Span<'src>> {
    let len = blank_lines_directly_above(line, start).next()?;
    Some(start.slice_from(line.byte_offset() - start.byte_offset() - len..))
}

/// Reports whether the line at the start of `source`, directly below a
/// description-list item's own text, starts a block of its own (or block
/// metadata for one) rather than continuing that text. See
/// `classify_line_below_description_text`.
pub(crate) fn starts_block_below_description_text(
    source: Span<'_>,
    parser: &Parser,
    parent_list_markers: &[ListItemMarker<'_>],
) -> bool {
    matches!(
        classify_line_below_description_text(source, parser, parent_list_markers),
        LineBelowDescriptionText::StartsBlock
    )
}

/// Reports whether `line` is a section heading (so a paragraph that has already
/// swallowed a leading comment line must stop before it, letting the heading be
/// parsed as its own section).
///
/// `level_offset` is the running `leveloffset` document attribute, which folds
/// into the heading's effective level exactly as in
/// [`SectionBlock::parse`](crate::blocks::SectionBlock). A heading of two or
/// more markers (`== `/`## `, effective level 1+, or clamped up to 1 under a
/// negative offset) is always a section. A single-marker heading (`= `/`# `) is
/// a document title rather than a section *unless* a positive offset lifts it
/// to level 1 or beyond — mirroring the level-0 rule in
/// [`parse_title_line`](crate::blocks::section).
pub(crate) fn is_section_header(line: &str, level_offset: i32) -> bool {
    // AsciiDoc `=` style or Markdown `#` style.
    let rest = if line.starts_with('=') {
        line.trim_start_matches('=')
    } else if line.starts_with('#') {
        line.trim_start_matches('#')
    } else {
        return false;
    };

    // A section marker is one to six characters followed by a blank (space or
    // tab), matching the whitespace `parse_title_line` requires after the
    // marker (`take_required_whitespace`).
    let count = line.len() - rest.len();
    if count == 0 || count > 6 || !rest.starts_with([' ', '\t']) {
        return false;
    }

    // A bare `=`/`#` (syntactic level 0) heads a section only when a positive
    // `leveloffset` promotes it to level 1 or deeper; otherwise it is a
    // document title, not a section. Any deeper marker is always a section (a
    // negative offset that would push it below level 1 is clamped, not
    // rejected).
    let syntactic_level = (count - 1) as i32;
    syntactic_level > 0 || syntactic_level.saturating_add(level_offset) >= 1
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::ops::Deref;

    use crate::{
        blocks::{ContentModel, SimpleBlockStyle, metadata::BlockMetadata},
        tests::prelude::*,
    };

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let mut parser = Parser::default();

        let b1 =
            crate::blocks::SimpleBlock::parse(&BlockMetadata::new("abc"), &mut parser).unwrap();

        let b2 = b1.item.clone();
        assert_eq!(b1.item, b2);
    }

    #[test]
    fn style_enum_impl_debug() {
        assert_eq!(
            format!("{:?}", SimpleBlockStyle::Paragraph),
            "SimpleBlockStyle::Paragraph"
        );

        assert_eq!(
            format!("{:?}", SimpleBlockStyle::Literal),
            "SimpleBlockStyle::Literal"
        );

        assert_eq!(
            format!("{:?}", SimpleBlockStyle::Listing),
            "SimpleBlockStyle::Listing"
        );

        assert_eq!(
            format!("{:?}", SimpleBlockStyle::Source),
            "SimpleBlockStyle::Source"
        );
    }

    #[test]
    fn empty_source() {
        let mut parser = Parser::default();
        assert!(crate::blocks::SimpleBlock::parse(&BlockMetadata::new(""), &mut parser).is_none());
    }

    #[test]
    fn only_spaces() {
        let mut parser = Parser::default();
        assert!(
            crate::blocks::SimpleBlock::parse(&BlockMetadata::new("    "), &mut parser).is_none()
        );
    }

    #[test]
    fn single_line() {
        let mut parser = Parser::default();
        let mi =
            crate::blocks::SimpleBlock::parse(&BlockMetadata::new("abc"), &mut parser).unwrap();

        assert_eq!(
            mi.item,
            SimpleBlock {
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
            },
        );

        assert_eq!(mi.item.content_model(), ContentModel::Simple);
        assert_eq!(mi.item.rendered_content().unwrap(), "abc");
        assert_eq!(mi.item.raw_context().deref(), "paragraph");
        assert_eq!(mi.item.resolved_context().deref(), "paragraph");
        assert!(mi.item.declared_style().is_none());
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
        let mi = crate::blocks::SimpleBlock::parse(&BlockMetadata::new("abc\ndef"), &mut parser)
            .unwrap();

        assert_eq!(
            mi.item,
            SimpleBlock {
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

        assert_eq!(mi.item.rendered_content().unwrap(), "abc\ndef");
    }

    #[test]
    fn consumes_blank_lines_after() {
        let mut parser = Parser::default();
        let mi = crate::blocks::SimpleBlock::parse(&BlockMetadata::new("abc\n\ndef"), &mut parser)
            .unwrap();

        assert_eq!(
            mi.item,
            SimpleBlock {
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
    fn overrides_sub_group_via_subs_attribute() {
        let mut parser = Parser::default();
        let mi = crate::blocks::SimpleBlock::parse(
            &BlockMetadata::new("[subs=quotes]\na<b>c *bold*\n\ndef"),
            &mut parser,
        )
        .unwrap();

        assert_eq!(
            mi.item,
            SimpleBlock {
                content: Content {
                    original: Span {
                        data: "a<b>c *bold*",
                        line: 2,
                        col: 1,
                        offset: 14,
                    },
                    rendered: "a<b>c <strong>bold</strong>",
                },
                source: Span {
                    data: "[subs=quotes]\na<b>c *bold*",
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
                        name: Some("subs"),
                        value: "quotes",
                        shorthand_items: &[],
                    },],
                    anchor: None,
                    source: Span {
                        data: "subs=quotes",
                        line: 1,
                        col: 2,
                        offset: 1,
                    },
                },),
            }
        );

        assert_eq!(
            mi.after,
            Span {
                data: "def",
                line: 4,
                col: 1,
                offset: 28
            }
        );

        assert_eq!(
            mi.item.rendered_content().unwrap(),
            "a<b>c <strong>bold</strong>"
        );
    }

    /// A literal paragraph whose modified substitution list has no callout
    /// to find drops `callouts`, as Asciidoctor's parser does (issue #1583).
    mod unused_callouts {
        use crate::{content::SubstitutionStep, tests::prelude::*};

        #[test]
        fn indented_literal_paragraph_without_callouts() {
            let doc = Parser::default().parse("[subs=\"+attributes\"]\n {empty}a < b\n");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(
                block.substitution_group(),
                SubstitutionGroup::Custom(vec![
                    SubstitutionStep::SpecialCharacters,
                    SubstitutionStep::AttributeReferences,
                ])
            );
            assert_eq!(block.rendered_content(), Some("a &lt; b"));
        }

        #[test]
        fn literal_style_paragraph_with_a_callout() {
            let doc = Parser::default().parse("[literal,subs=\"attributes+\"]\na <1>\n");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(
                block.substitution_group(),
                SubstitutionGroup::Custom(vec![
                    SubstitutionStep::AttributeReferences,
                    SubstitutionStep::SpecialCharacters,
                    SubstitutionStep::Callouts,
                ])
            );
        }

        #[test]
        fn comment_paragraph_reports_no_substitutions() {
            let doc = Parser::default().parse("[comment]\na <1>\n");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.substitution_group(), SubstitutionGroup::None);
        }
    }

    mod is_section_header {
        use super::super::is_section_header;

        #[test]
        fn multi_marker_is_always_a_section_regardless_of_offset() {
            // Two or more markers followed by a space are always a section, at
            // any offset (a negative offset that would push the level below 1
            // is clamped in `parse_title_line`, not rejected).
            assert!(is_section_header("== Section", 0));
            assert!(is_section_header("=== Section", 0));
            assert!(is_section_header("## Section", 0));
            assert!(is_section_header("== Section", -1));
        }

        #[test]
        fn single_marker_is_a_section_only_under_positive_offset() {
            // A bare `=`/`#` is a document title, not a section, unless a
            // positive `leveloffset` promotes it to level 1 or beyond.
            assert!(!is_section_header("= Title", 0));
            assert!(!is_section_header("# Title", 0));
            assert!(is_section_header("= Title", 1));
            assert!(is_section_header("# Title", 1));
            assert!(is_section_header("= Title", 2));
        }

        #[test]
        fn requires_a_blank_after_the_marker() {
            assert!(!is_section_header("==nospace", 0));
            assert!(!is_section_header("=nospace", 1));
            assert!(!is_section_header("##nospace", 0));
        }

        #[test]
        fn accepts_a_tab_after_the_marker() {
            // `parse_title_line` accepts a tab (not just a space) after the
            // marker, so the lookahead must too, or a valid tab-delimited
            // heading would be swallowed as paragraph text.
            assert!(is_section_header("==\tSection", 0));
            assert!(is_section_header("=\tSection", 1));
            assert!(!is_section_header("=\tSection", 0));
        }

        #[test]
        fn non_marker_and_over_long_marker_are_not_sections() {
            assert!(!is_section_header("paragraph", 1));

            // Seven markers exceed the level-5 maximum, so this is not a
            // heading.
            assert!(!is_section_header("======= Too deep", 0));
        }
    }

    /// An indented paragraph loses the *minimum* indent across its lines, as
    /// Asciidoctor's `Parser.adjust_indentation!` does. Each expected value is
    /// what Asciidoctor 2.0.26 gives for the same source
    /// (`Asciidoctor.load(src, safe: :safe)`, then the block's `lines` or the
    /// item's text).
    mod indented_paragraph_strips_min_indent {
        use crate::{
            Parser,
            blocks::{FindBlocks, IsBlock},
            tests::assert_dom::assert_xpath,
        };

        #[test]
        fn literal_keeps_indent_relative_to_least_indented_line() {
            // Asciidoctor: literal `[" a", "b"]`.
            let doc = Parser::default().parse("  a\n b\n");
            assert_xpath(
                &doc,
                r#"//div[@class="literalblock"]//pre[text() = " a\nb"]"#,
                1,
            );
        }

        #[test]
        fn unindented_line_leaves_every_line_as_written() {
            // Asciidoctor: literal `[" indented", "plain"]`.
            let doc = Parser::default().parse(" indented\nplain\n");

            assert_xpath(
                &doc,
                r#"//div[@class="literalblock"]//pre[text() = " indented\nplain"]"#,
                1,
            );
        }

        #[test]
        fn tab_counts_as_one_indent_character() {
            // Asciidoctor: literal `["a", "b"]`; a tab is one character of
            // indent, as `line.lstrip` measures it.
            let doc = Parser::default().parse("\t a\n  b\n");
            assert_xpath(
                &doc,
                r#"//div[@class="literalblock"]//pre[text() = "a\nb"]"#,
                1,
            );
        }

        #[test]
        fn literal_after_attached_block_in_list_item() {
            // Asciidoctor: literal `[" indented", "* next"]`.
            let doc = Parser::default().parse("* item\n+\n----\nx\n----\n\n indented\n* next\n");

            assert_xpath(&doc, "//ul/li", 1);

            assert_xpath(
                &doc,
                r#"//ul/li/div[@class="literalblock"]//pre[text() = " indented\n* next"]"#,
                1,
            );
        }

        #[test]
        fn literal_attached_to_outline_list_item() {
            // Asciidoctor: literal `[" a", "b"]`.
            let doc = Parser::default().parse("* foo\n+\n  a\n b\n");

            assert_xpath(
                &doc,
                r#"//ul/li/div[@class="literalblock"]//pre[text() = " a\nb"]"#,
                1,
            );
        }

        #[test]
        fn literal_attached_to_description_list_item() {
            // Asciidoctor: literal `[" a", "b"]`.
            let doc = Parser::default().parse("term:: foo\n+\n  a\n b\n");

            assert_xpath(
                &doc,
                r#"//dd/div[@class="literalblock"]//pre[text() = " a\nb"]"#,
                1,
            );
        }

        #[test]
        fn description_list_principal_text() {
            // Asciidoctor: the item's text is `" a\nb"`.
            let doc = Parser::default().parse("term::\n  a\n b\n");
            assert_xpath(&doc, "//dd/p[text() = \" a\nb\"]", 1);
        }

        #[test]
        fn description_list_paragraph_after_attached_block() {
            // Asciidoctor: paragraph `[" a", "b"]`.
            let doc = Parser::default().parse("term::\n+\n----\nx\n----\n  a\n b\n");

            assert_xpath(&doc, r#"//dd/div[@class="paragraph"]/p"#, 1);

            let list = doc.child_blocks().next().unwrap();
            let item = list.child_blocks().next().unwrap();
            let block = item.child_blocks().nth(1).unwrap();

            assert_eq!(block.rendered_content().unwrap(), " a\nb");
        }

        #[test]
        fn unindented_comment_line_below_attached_block_keeps_indent() {
            // Asciidoctor: paragraph `["  a", "// c", "  b"]`. Below an
            // attached block, comment lines are kept as text, so an unindented
            // one counts toward the minimum indent.
            let doc = Parser::default().parse("term::\n+\n----\nx\n----\n  a\n// c\n  b\n");

            let list = doc.child_blocks().next().unwrap();
            let item = list.child_blocks().next().unwrap();
            let block = item.child_blocks().nth(1).unwrap();

            assert_eq!(block.resolved_context().as_ref(), "paragraph");
            assert_eq!(block.rendered_content().unwrap(), "  a\n// c\n  b");
        }

        #[test]
        fn normal_style_over_indented_paragraph() {
            // Asciidoctor: paragraph `[" a", "b"]`.
            let doc = Parser::default().parse("[normal]\n  a\n b\n");
            let block = doc.child_blocks().next().unwrap();

            assert_eq!(block.resolved_context().as_ref(), "paragraph");
            assert_eq!(block.rendered_content().unwrap(), " a\nb");
        }
    }

    /// A list item's wrapped text (the lines after the one with the marker)
    /// loses the indent those lines share, but an admonition paragraph keeps
    /// its lines as written. Each expected value is what Asciidoctor 2.0.26
    /// gives for the same source.
    mod text_after_marker {
        use crate::{
            Parser,
            blocks::{Block, FindBlocks, IsBlock},
        };

        /// The rendered text of the first simple block in the first item of
        /// the document's first list: the item's principal text.
        fn principal_text(source: &str) -> String {
            let doc = Parser::default().parse(source);
            let list = doc.child_blocks().next().unwrap();
            let item = list.child_blocks().next().unwrap();

            let Some(Block::Simple(simple)) = item.child_blocks().next() else {
                unreachable!("every list item here has principal text");
            };

            simple.content().rendered.to_string()
        }

        /// The rendered text of the document's first block.
        fn first_block_text(source: &str) -> String {
            let doc = Parser::default().parse(source);

            doc.child_blocks()
                .next()
                .and_then(|block| block.rendered_content())
                .unwrap()
                .to_owned()
        }

        #[test]
        fn wrapped_lines_strip_their_own_min_indent() {
            assert_eq!(principal_text("- Foo\n wrapped\n"), "Foo\nwrapped");
            assert_eq!(principal_text("- Foo\n    a\n   b\n"), "Foo\n a\nb");
            assert_eq!(principal_text(". Foo\n   a\n    b\n"), "Foo\na\n b");
        }

        #[test]
        fn unindented_wrapped_line_leaves_every_line_as_written() {
            assert_eq!(principal_text("- Foo\n  a\nb\n"), "Foo\n  a\nb");
            assert_eq!(principal_text("- Foo\nbar\n  baz\n"), "Foo\nbar\n  baz");
        }

        #[test]
        fn tab_counts_as_one_indent_character() {
            assert_eq!(principal_text("- Foo\n\ta\n  b\n"), "Foo\na\n b");
        }

        #[test]
        fn line_comment_plays_no_part() {
            assert_eq!(principal_text("- Foo\n  a\n// c\n   b\n"), "Foo\na\n b");
        }

        #[test]
        fn checklist_item() {
            assert_eq!(principal_text("* [x] Foo\n      a\n     b\n"), "Foo\n a\nb");
        }

        #[test]
        fn callout_list_item() {
            assert_eq!(principal_text("<1> Foo\n   a\n  b\n"), "Foo\n a\nb");
        }

        #[test]
        fn description_list_item() {
            assert_eq!(principal_text("term:: foo\n    a\n   b\n"), "foo\n a\nb");
            assert_eq!(principal_text("term:: foo\n  a\nb\n"), "foo\n  a\nb");
        }

        #[test]
        fn admonition_paragraph_keeps_indent() {
            // Asciidoctor: admonition `["foo", "    a", "   b"]`.
            assert_eq!(
                first_block_text("NOTE: foo\n    a\n   b\n"),
                "foo\n    a\n   b"
            );

            assert_eq!(
                first_block_text("NOTE: foo\nbar\n  baz\n"),
                "foo\nbar\n  baz"
            );
        }

        #[test]
        fn admonition_paragraph_in_list_item_keeps_indent() {
            // Asciidoctor: admonition `["foo", "   a", "  b"]`.
            let doc = Parser::default().parse("* item\n+\nNOTE: foo\n   a\n  b\n");
            let list = doc.child_blocks().next().unwrap();
            let item = list.child_blocks().next().unwrap();
            let admonition = item.child_blocks().nth(1).unwrap();

            assert_eq!(admonition.rendered_content().unwrap(), "foo\n   a\n  b");
        }
    }
}
