use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        Block, ChildBlocks, CommonMetadata, CompoundDelimitedBlock, ContentModel, IsBlock,
        IsBlockSealed, ListBlock, ListItemMarker, RawDelimitedBlock, SimpleBlock, TableBlock,
        block::{BlockParseOutcome, unknown_block_macro_warning},
        list::first_block_attribute_line,
        metadata::{
            AnchorReftext, BlockMetadata, FollowsMarker, MetadataContext, block_title_text,
            last_adjacent_continuation,
        },
        simple::{
            blank_line_directly_above, blank_lines_directly_above, interrupts_paragraph,
            is_block_attribute_line, is_comment_line, is_section_header, is_styled_paragraph_style,
            leads_to_nested_list, line_continuing_description_text, skip_attribute_lines,
            starts_block_below_description_text,
        },
    },
    content::{Content, apply_reftext_subs},
    document::{Attribute, RefType},
    internal::debug::DebugSliceReference,
    span::MatchedItem,
    strings::CowStr,
    warnings::{Warning, WarningKind},
};

/// A list item is a special kind of block that contains one or more blocks
/// attached to it. In the simplest case, this will be a single [`SimpleBlock`]
/// with the principal text for the list item. In other cases, it may be any
/// number of blocks of any type which, together, form an entry in a list which
/// is the immediate parent of this block.
///
/// [`SimpleBlock`]: crate::blocks::SimpleBlock
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct ListItem<'src> {
    marker: ListItemMarker<'src>,
    blocks: Vec<Block<'src>>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,
    checkbox: Option<bool>,
    has_empty_principal_text: bool,
}

impl<'src> ListItem<'src> {
    /// Returns a document-order iterator over this list item's direct child
    /// blocks.
    ///
    /// For the full subtree, or to search from a [`Block`] or [`Document`], use
    /// [`FindBlocks`](crate::blocks::FindBlocks).
    ///
    /// [`Document`]: crate::Document
    pub fn child_blocks(&self) -> ChildBlocks<'_, 'src> {
        ChildBlocks::from_slice(&self.blocks)
    }

    pub(crate) fn parse(
        metadata: &BlockMetadata<'src>,
        parent_list_markers: &[ListItemMarker<'src>],
        is_bibliography: bool,
        allows_checkbox: bool,
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) -> Option<MatchedItem<'src, Self>> {
        let source = metadata.block_start.discard_empty_lines();

        let marker_mi = ListItemMarker::parse_for_item(source, parser)?;
        let mut marker = marker_mi.item;

        // Register any leading inline anchors in the description list term and
        // apply macros substitution to render the anchor.
        marker.register_leading_anchors(parser, warnings);

        let mut list_markers_including_peer = parent_list_markers.to_vec();
        list_markers_including_peer.push(marker.clone());

        let mut blocks: Vec<Block<'src>> = vec![];

        // Detect checklist (i.e. task list) syntax on unordered list items.
        // When the principal text begins with `[ ] `, `[x] `, or `[*] `
        // (the closing bracket immediately followed by a single space
        // character), the item is a checklist item. `[ ]` is unchecked;
        // `[x]`/`[*]` are checked. The four-character checkbox marker
        // is then stripped from the principal text. This mirrors
        // Asciidoctor's `parse_list_item`.
        let checkbox: Option<bool> = if allows_checkbox
            && matches!(
                marker,
                ListItemMarker::Hyphen(_)
                    | ListItemMarker::Asterisks(_)
                    | ListItemMarker::Bullet(_)
            ) {
            let text = marker_mi.after.data();
            if text.starts_with("[ ] ") {
                Some(false)
            } else if text.starts_with("[x] ") || text.starts_with("[*] ") {
                Some(true)
            } else {
                None
            }
        } else {
            None
        };

        // When a checkbox marker is present, the principal text begins four
        // characters later (after `[x] `). Any further whitespace is part of
        // the text, as in Asciidoctor.
        let principal_start = if checkbox.is_some() {
            marker_mi.after.slice_from(4..)
        } else {
            marker_mi.after
        };

        // An inline anchor that leads the principal text is cataloged, as in
        // Asciidoctor's `parse_list_item`, unless the text is a checklist
        // item's (it begins with the checkbox), a bibliography entry's (only a
        // bibliography anchor is looked for there), or a description's.
        let catalogs_leading_anchor = checkbox.is_none()
            && !is_bibliography
            && !matches!(marker, ListItemMarker::DefinedTerm { .. });

        // Text after list item marker is always a simple block with no
        // metadata.
        let no_metadata = BlockMetadata {
            follows_marker: FollowsMarker::ListMarker {
                catalogs_leading_anchor,
            },
            ..BlockMetadata::empty(principal_start)
        };

        // `true` if this item reads a block attribute line or block anchor
        // below its content as one of its own lines, whether or not a list
        // continuation attaches it. Asciidoctor's `read_lines_for_list_item`
        // does so in an item of any list but a description list. The line then
        // decorates the next block that the item holds or, if the item holds no
        // block after it, nothing: it is dropped rather than reach a block
        // below the list. A description list's item gives such a line back to
        // the lines around the list (unless another list follows it), and it
        // reads its lines before any item nested in it does, so an item inside
        // one leaves the line to that list.
        let keeps_attribute_lines = !list_markers_including_peer
            .iter()
            .any(|marker| matches!(marker, ListItemMarker::DefinedTerm { .. }));

        // Block metadata that heads the lines below the marker line is
        // metadata of the item's own text (see `LeadingMetadata`). It is
        // evaluated before that text is parsed: Asciidoctor evaluates it as it
        // parses the item, but the text only once it converts it.
        let leading_metadata = if keeps_attribute_lines {
            scan_leading_metadata(
                principal_start.take_normalized_line().after,
                parser,
                &list_markers_including_peer,
            )
        } else {
            None
        };

        let mut folded_text_metadata = None;
        let mut resume_text_at = None;
        let mut lines_resume_at = None;

        // `true` if a list continuation attaches the text that the item folds
        // into its own text (see `LeadingMetadata::FoldsText`).
        let mut folded_text_is_attached = false;

        // `true` until the first block below the item's own text is read, if
        // that block is a nested list that the leading metadata decorates. The
        // metadata is then read as the item's text reads it.
        let mut reads_leading_metadata = false;

        // `true` if the blank lines below the leading metadata end the item
        // (see `LeadingMetadata::EndsItem`).
        let mut ends_at_leading_metadata = false;

        // Where the text of a paragraph with a block style that sits directly
        // below the item's own text (see `LeadingMetadata::StylesParagraph`).
        let mut styled_text_offset = None;

        match leading_metadata {
            Some(LeadingMetadata::FoldsText {
                metadata,
                text,
                attached,
            }) => {
                folded_text_is_attached = attached;

                let metadata_maw =
                    BlockMetadata::parse_to_keep(metadata, MetadataContext::ListItemText, parser);
                warnings.extend(metadata_maw.warnings);

                let anchor_reftext = metadata_maw.item.resolve_anchor_reftext(parser);
                folded_text_metadata = Some((metadata_maw.item, anchor_reftext));
                resume_text_at = Some(text);
            }

            Some(LeadingMetadata::DecoratesNothing { metadata, after }) => {
                drop_metadata(metadata, MetadataContext::ListItemText, parser, warnings);
                lines_resume_at = Some(after);
            }

            Some(LeadingMetadata::EndsItem { metadata, at }) => {
                drop_metadata(metadata, MetadataContext::ListItemText, parser, warnings);
                lines_resume_at = Some(at);
                ends_at_leading_metadata = true;
            }

            Some(LeadingMetadata::DecoratesNestedList) => reads_leading_metadata = true,

            Some(LeadingMetadata::StylesParagraph { text }) => {
                styled_text_offset = Some(text.byte_offset())
            }

            None => {}
        }

        // In a bibliography list, the principal text may begin with a
        // bibliography anchor (`[[[id]]]`). Flag the parser so the inline
        // macros substitution applied while parsing this principal text
        // recognizes it. The flag is cleared immediately afterward so
        // it never leaks into any nested blocks (e.g. a nested list)
        // attached to this item.
        parser.in_bibliography_list_item.set(is_bibliography);

        // For description lists, the content after the marker can be empty.
        // For other list types, we require content.
        let simple_block_for_list_item = SimpleBlock::parse_for_list_item(
            &no_metadata,
            parser,
            false,
            &list_markers_including_peer,
            resume_text_at,
        );

        parser.in_bibliography_list_item.set(false);

        if let Some((metadata, anchor_reftext)) = folded_text_metadata {
            register_folded_text_id(&metadata, anchor_reftext.as_ref(), parser, warnings);
        }

        let mut has_empty_principal_text = false;

        // `true` if a block attribute line stands in for the text of a
        // description list's term (see `below_attribute_line_read_as_text`).
        let mut has_attribute_line_as_text = false;

        // `true` until the first block below a term with no text is read, if
        // that block is a nested list that a block attribute line standing in
        // for the text decorates past a comment line.
        let mut attribute_line_decorates_nested_list = false;

        // `true` if a description-list item's own text ended at a line that
        // starts a block of its own; see below.
        let mut description_text_ends_at_block = false;

        // `true` if a list continuation is still active below the item's own
        // text; see below.
        let mut continuation_survives_folded_text = false;

        let mut next = if let Some(simple_block_mi) = simple_block_for_list_item {
            has_empty_principal_text = push_principal_text(simple_block_mi.item, &mut blocks);

            // Asciidoctor tries the block macros on the first line below a
            // description-list item's own text, although it folds that line
            // into the text if it turns out to be a paragraph.
            if matches!(marker, ListItemMarker::DefinedTerm { .. })
                && let Some(line) = line_continuing_description_text(
                    principal_start.take_normalized_line().after,
                    parser,
                    &list_markers_including_peer,
                )
                && line.byte_offset() < simple_block_mi.after.byte_offset()
            {
                warnings.extend(unknown_block_macro_warning(line));
            }

            // Asciidoctor reads the lines below a description-list item's own
            // text as a block of their own, so a line there that starts a block
            // other than a paragraph (such as `NOTE: x`, or a title above a
            // nested list) is read into this item as that block, as if a
            // continuation had attached it.
            description_text_ends_at_block = matches!(marker, ListItemMarker::DefinedTerm { .. })
                && starts_block_below_description_text(
                    simple_block_mi.after,
                    parser,
                    &list_markers_including_peer,
                );

            // A list continuation that attaches the folded text is still
            // active below it if that text is all `.Title` lines and attribute
            // entries, which Asciidoctor's `read_lines_for_list_item` reads
            // past as it does metadata.
            continuation_survives_folded_text = folded_text_is_attached
                && resume_text_at.is_some_and(|text| {
                    is_all_titles_and_attribute_entries(text, simple_block_mi.after)
                });

            // Metadata below the marker line that decorates nothing is left
            // behind (see `LeadingMetadata::DecoratesNothing`).
            lines_resume_at.unwrap_or(simple_block_mi.after)
        } else if matches!(marker, ListItemMarker::DefinedTerm { .. }) {
            // Description list items can have empty content on the same line as
            // the marker. The content may be on subsequent lines,
            // so we try to parse from the next non-empty line.
            let mut next_source = marker_mi.after.discard_empty_lines();
            let mut skipped_comment_line = false;

            // Skip comment lines (// but not ///) between term and
            // continuation/content.
            loop {
                let peek = next_source.take_normalized_line();
                if peek.item.data().starts_with("//") && !peek.item.data().starts_with("///") {
                    next_source = peek.after.discard_empty_lines();
                    skipped_comment_line = true;
                } else {
                    break;
                }
            }

            // Check for continuation marker before parsing. If a continuation
            // marker is present, skip directly to the main loop
            // which handles continuations properly.
            let next_line_mi = next_source.take_normalized_line();

            if next_line_mi.item.data() == "+" {
                // Continuation marker found; skip straight to the main loop.
                // Use next_source (not marker_mi.after) since we already
                // skipped empty lines.
                next_source
            } else if ListItemMarker::parse(next_source, parser).is_some() {
                // Next line is another list item marker (possibly a sibling
                // term). Don't parse it as content; let the
                // list parser handle it. Any comment lines above it
                // have been dealt with, so don't make the list parser
                // look at them again.
                if skipped_comment_line {
                    next_source
                } else {
                    marker_mi.after
                }
            } else if RawDelimitedBlock::is_valid_delimiter(&next_line_mi.item)
                || CompoundDelimitedBlock::is_valid_delimiter(&next_line_mi.item)
                || TableBlock::is_table_delimiter(&next_line_mi.item)
            {
                // Delimited block breaks the list.
                marker_mi.after
            } else if parent_list_markers.is_empty()
                && !skipped_comment_line
                && let Some(below) =
                    below_attribute_line_read_as_text(marker_mi.after, &marker, parser)
            {
                if leads_to_nested_list(below, parser, std::slice::from_ref(&marker)) {
                    // The comment lines below the block attribute line don't
                    // come between it and the nested list that it decorates, so
                    // the rest of the item reads both.
                    attribute_line_decorates_nested_list = true;
                    next_source
                } else {
                    // The block attribute line is the term's own, and decorates
                    // the text below it, if there is any.
                    has_attribute_line_as_text = true;

                    let metadata = next_source.trim_remainder(below);
                    let metadata_maw = BlockMetadata::parse_to_keep(
                        metadata,
                        MetadataContext::ListItemText,
                        parser,
                    );
                    warnings.extend(metadata_maw.warnings);

                    let text_metadata = BlockMetadata {
                        source: below,
                        block_start: below,
                        follows_marker: FollowsMarker::Nothing,
                        ..no_metadata
                    };

                    let below_line = below.take_normalized_line().item;

                    if below_line.data() != "+"
                        && ListItemMarker::parse(below, parser).is_none()
                        && !interrupts_paragraph(&below_line)
                        && let Some(simple_block_mi) =
                            SimpleBlock::parse_for_definition_list(&text_metadata, parser)
                    {
                        let anchor_reftext = metadata_maw.item.resolve_anchor_reftext(parser);
                        register_folded_text_id(
                            &metadata_maw.item,
                            anchor_reftext.as_ref(),
                            parser,
                            warnings,
                        );
                        has_empty_principal_text =
                            push_principal_text(simple_block_mi.item, &mut blocks);
                        simple_block_mi.after
                    } else {
                        below
                    }
                }
            } else if is_block_attribute_line(next_line_mi.item.data()) {
                // A block attribute line or block anchor breaks the list, as
                // Asciidoctor's `BlockAttributeLineRx` decides. Any other
                // bracketed line, such as `[-x]` or `[[1bad]]`, is the term's
                // description text.
                marker_mi.after
            } else {
                let next_line_metadata = BlockMetadata::empty(next_source);

                // For definition lists, indented content is treated as a
                // paragraph (not literal), with the indentation
                // stripped.
                if let Some(simple_block_mi) =
                    SimpleBlock::parse_for_definition_list(&next_line_metadata, parser)
                {
                    has_empty_principal_text =
                        push_principal_text(simple_block_mi.item, &mut blocks);
                    simple_block_mi.after
                } else {
                    marker_mi.after
                }
            }
        } else {
            // Other list types require content after the marker.
            return None;
        };

        let mut next_block_must_be_indented = false;
        let mut continuation_active = continuation_survives_folded_text;

        // `true` if the previous block was a comment that used up a
        // continuation and nothing separates it from the next block, which is
        // then attached by that same continuation.
        let mut directly_below_attached_comment = false;

        // `true` if the previous line ended a block that this item holds after
        // its principal text, with no blank line or `+` since. (A document
        // attribute or a comment in between doesn't count as either.) An
        // indented block right there is read as Asciidoctor reads it there; see
        // `SimpleBlock::parse_below_list_item_block`.
        let mut directly_below_block = false;

        // `true` if the previous block was attached by a continuation (or is a
        // comment or attribute entry directly below such a block) and nothing
        // separates it from the next line. Asciidoctor reads that line into
        // this item too, as it does every line up to a blank line or another
        // list boundary, so it needn't be indented or reintroduced with a `+`.
        let mut directly_below_attached_block = description_text_ends_at_block;

        let mut had_content_starting_with_plus = false;

        // `true` if the previous line was a document attribute entry read while
        // a continuation was active. A `+` directly below it is a continuation
        // again (rather than a second, adjacent `+`), as in Asciidoctor.
        let mut directly_below_attached_attribute_entry = false;

        // `true` if the previous line was the single blank line that an active
        // continuation survives. A `+` directly below it is a continuation
        // again too: Asciidoctor reads it as a line that the first continuation
        // attaches, and then as a continuation for the line below it.
        let mut directly_below_skipped_blank_line = false;

        // `true` if the previous line was a blank line that this (outermost
        // description-list) item keeps, together with the attribute or anchor
        // lines below it, rather than ending the list there.
        let mut keeps_blank_separated_metadata = false;

        // Where the run of lines that begins with the last literal paragraph
        // read below a list continuation or a blank line ends. Asciidoctor
        // reads all of them into this item; see `literal_run_end`.
        let mut literal_run_end_offset = 0;

        // The same, if a blank line rather than a list continuation is above
        // that paragraph.
        let mut blank_offset_literal_run_end = 0;

        // `true` if the previous line was a blank line that this item reads
        // past.
        let mut directly_below_blank_line = false;

        // `true` once this item holds a nested list, other than one whose first
        // line is indented directly below a list continuation (which
        // Asciidoctor's `read_lines_for_list_item` takes for a literal
        // paragraph). It leaves any list continuation from there on for that
        // list to read, so one that the list doesn't read is text.
        let mut within_nested_list = false;

        loop {
            if next.is_empty() || std::mem::take(&mut ends_at_leading_metadata) {
                break;
            }

            // How many blocks this item has read so far. Principal text that
            // renders empty (e.g. `{empty}`) is not kept in `blocks`, but it is
            // content all the same.
            let blocks_read = blocks.len() + usize::from(has_empty_principal_text);

            let after_kept_blank_line = keeps_blank_separated_metadata;
            keeps_blank_separated_metadata = false;

            let mut next_line_mi: MatchedItem<'_, Span<'_>> = next.take_normalized_line();
            let is_attached = continuation_active || directly_below_attached_comment;
            directly_below_attached_comment = false;
            let after_attached_attribute_entry = directly_below_attached_attribute_entry;
            directly_below_attached_attribute_entry = false;
            let after_skipped_blank_line = directly_below_skipped_blank_line;
            directly_below_skipped_blank_line = false;
            let below_block = directly_below_block;
            directly_below_block = false;

            let below_blank_line = directly_below_blank_line;
            directly_below_blank_line = false;

            let after_attached_block =
                directly_below_attached_block || next.byte_offset() < literal_run_end_offset;
            directly_below_attached_block = false;

            let metadata_context = if std::mem::take(&mut reads_leading_metadata) {
                MetadataContext::ListItemText
            } else {
                MetadataContext::list_item(&list_markers_including_peer, continuation_active)
            };

            // Don't consume `+` as continuation if:
            // - A continuation is already active (consecutive `+`; see below),
            //   unless only an attribute entry has been read since it was
            // - We've already had a block that started with `+` as content
            //   (trailing `+` markers)
            if next_line_mi.item.data() == "+"
                && (!continuation_active
                    || after_attached_attribute_entry
                    || after_skipped_blank_line)
                && !had_content_starting_with_plus
            {
                next = next_line_mi.after;
                next_block_must_be_indented = false;
                continuation_active = true;
                continue;
            }

            // A `+` directly below another one is a line of text, and so is any
            // later `+` that this item reads. Asciidoctor's
            // `read_lines_for_list_item` folds a run of them into one, and
            // drops that one if it is the last line of the item.
            if next_line_mi.item.data() == "+" && (continuation_active || after_attached_block) {
                let last = last_adjacent_continuation(next).unwrap_or(next);
                let below = last.take_normalized_line().after;

                if item_ends_below_continuation_text(below, &list_markers_including_peer, parser) {
                    next = below;
                    had_content_starting_with_plus = true;
                    continuation_active = false;
                    next_block_must_be_indented = true;
                    continue;
                }

                next = last;
                next_line_mi = next.take_normalized_line();
                had_content_starting_with_plus = true;
            }

            if next_line_mi.item.data().is_empty() {
                // An active continuation survives a single blank line, as in
                // Asciidoctor's `read_lines_for_list_item`: the block below it
                // is still attached to this item. A second blank line ends the
                // continuation (handled below).
                if continuation_active
                    && !next_line_mi
                        .after
                        .take_normalized_line()
                        .item
                        .data()
                        .is_empty()
                {
                    next = next_line_mi.after;
                    directly_below_skipped_blank_line = true;
                    continue;
                }

                let after_blanks = next.discard_empty_lines();

                // A blank line that genuinely separates this item's content
                // from following block metadata (a title, anchor, or attribute
                // list) ends the list, and every list it is nested in: that
                // metadata decorates a new, separate block rather than the next
                // item (matching Asciidoctor). Leave `next` at the blank line
                // so that `ListBlock::parse` stops here and each enclosing item
                // sees the same blank line in turn.
                //
                // Existing content is required so the phantom line-end after an
                // empty description-list term — not a real blank line — still
                // lets that term's own metadata-prefixed nested list attach.
                //
                // A list continuation makes no difference: one that is still
                // active here is above two or more blank lines, which end it.
                if blocks_read > 0 || has_attribute_line_as_text {
                    // A callout list is not one of the list types that nest
                    // after a blank line (Asciidoctor's
                    // `NESTABLE_LIST_CONTEXTS`), so one that begins below the
                    // blank lines ends this list, and every list it is nested
                    // in, unless the outermost of them is a callout list, which
                    // it continues.
                    if starts_unnested_callout_list(
                        after_blanks,
                        &list_markers_including_peer,
                        parser,
                    ) {
                        break;
                    }

                    let following_metadata =
                        BlockMetadata::parse(after_blanks, metadata_context, parser).item;

                    if following_metadata.block_start.byte_offset() != after_blanks.byte_offset() {
                        // The one exception is an outermost description list,
                        // which keeps attribute and anchor lines (but not a
                        // title) when they lead into a list that is not one of
                        // its own siblings. That list then becomes a new block
                        // in this item, after any list nested above it. Two or
                        // more blank lines end the list all the same, unless
                        // the line above them is a term that has yet to find
                        // its text.
                        let is_single_blank_line =
                            next_line_mi.after.byte_offset() == after_blanks.byte_offset();

                        if parent_list_markers.is_empty()
                            && (is_single_blank_line
                                || ends_in_term_line(source.trim_remainder(next), parser))
                            && description_list_keeps_metadata(&marker, &following_metadata, parser)
                        {
                            next = after_blanks;
                            next_block_must_be_indented = true;
                            keeps_blank_separated_metadata = true;
                            continue;
                        }

                        break;
                    }
                }

                directly_below_blank_line = true;

                if parent_list_markers.is_empty() {
                    next = after_blanks;
                    next_block_must_be_indented = true;
                    continue;
                }

                let continues_item = match ListItemMarker::parse(after_blanks, parser) {
                    // A marker that isn't used by any list in the hierarchy yet
                    // starts a list that is nested in this item (matching
                    // Asciidoctor).
                    Some(new_item_marker) => !list_markers_including_peer
                        .iter()
                        .any(|marker| marker.is_match_for(&new_item_marker.item)),

                    // An indented line starts a literal paragraph, which
                    // belongs to the innermost item above it: Asciidoctor's
                    // `read_lines_for_list_item` reads it into each enclosing
                    // item, and then into this one (issue #1806).
                    None => after_blanks.starts_with([' ', '\t']),
                };

                if continues_item {
                    next = after_blanks;
                    next_block_must_be_indented = true;
                    continue;
                } else if blocks_read == 0 && matches!(marker, ListItemMarker::DefinedTerm { .. }) {
                    // An empty description-list term carries its content on the
                    // following (indented) lines, so this "blank line" is the
                    // phantom line-end after the term rather than a real
                    // separator. Discard it and continue so a nested list (or
                    // nested description list) attaches to the term instead of
                    // being folded into the parent list as a sibling. This
                    // mirrors the top-level branch above, which already lets
                    // such content attach. If the following content is instead
                    // a sibling or ancestor marker, the marker checks below
                    // break correctly on the next iteration.
                    next = next.discard_empty_lines();
                    next_block_must_be_indented = true;
                    continue;
                } else if after_blanks.take_normalized_line().item.data() == "+"
                    && (blocks_read <= 1 || next.byte_offset() == blank_offset_literal_run_end)
                {
                    // A list continuation follows the blank lines, and this
                    // item has only principal text or ends in a literal
                    // paragraph offset by blank lines (below which the
                    // continuation goes where it would without that paragraph).
                    // Consume one blank line per level to support ancestor list
                    // continuation, where each blank line signals moving up one
                    // nesting level.
                    next = next_line_mi.after;
                    break;
                } else {
                    // The number of blank lines matters only above a list
                    // continuation. Consume all of them, so that a later item
                    // of this list, or of one that contains it, continues that
                    // list (issue #1819).
                    next = after_blanks;
                    break;
                }
            }

            // Directly below an attached block, skip a line comment here so
            // that the line below it gets the list-boundary checks that follow
            // (a sibling marker still ends this item). Parsed as a block
            // instead, the comment would draw that line into a paragraph.
            if after_attached_block
                && let line = next_line_mi.item.data()
                && line.starts_with("//")
                && !line.starts_with("///")
            {
                next = next_line_mi.after;
                directly_below_attached_block = true;
                directly_below_block = below_block;
                continue;
            }

            let is_indented = next.starts_with(' ') || next.starts_with('\t');
            let metadata = BlockMetadata::parse(next, metadata_context, parser);

            // `true` if there is any metadata line here, even one that supplies
            // nothing (`[[]]`).
            let has_metadata_lines = metadata.item.block_start.byte_offset() != next.byte_offset();

            // `true` if the metadata lines here decorate a paragraph that
            // begins with a list continuation read as text, because another one
            // is directly above it or was above another one further up.
            let mut decorates_text_continuation = false;

            // `true` if there are attribute entries below the metadata lines,
            // and then a list continuation that attaches the block that the
            // lines decorate.
            let mut is_attached_below_entries = false;

            // `true` if that text continuation is directly below another one.
            let mut ends_at_adjacent_continuation = false;

            if has_metadata_lines && (is_attached || (keeps_attribute_lines && !within_nested_list))
            {
                let run = MetadataRun::scan(
                    next,
                    metadata.item.block_start,
                    metadata_context,
                    continuation_active,
                    had_content_starting_with_plus,
                    parser,
                );

                let end_line = run.end.take_normalized_line();

                if run.ends_at_text_continuation {
                    // The item drops the list continuation if it is the last
                    // line, and then nothing is left to decorate.
                    if item_ends_below_continuation_text(
                        end_line.after,
                        &list_markers_including_peer,
                        parser,
                    ) {
                        run.drop_lines(next, metadata_context, parser, warnings);
                        next = end_line.after;
                        had_content_starting_with_plus = true;
                        continuation_active = false;
                        next_block_must_be_indented = true;
                        continue;
                    }

                    had_content_starting_with_plus = true;
                    decorates_text_continuation = true;
                    ends_at_adjacent_continuation = run.ends_at_adjacent_continuation;
                } else if run.has_attribute_entries
                    && (is_list_item_of(run.end, &list_markers_including_peer, parser)
                        || (!run.is_attached
                            && next.byte_offset() >= literal_run_end_offset
                            && starts_delimited_block(&end_line.item)))
                {
                    // The item ends below the attribute entries, so there is
                    // nothing to decorate either.
                    run.drop_lines(next, metadata_context, parser, warnings);
                    next = run.end;
                    break;
                } else {
                    is_attached_below_entries = run.is_attached && !continuation_active;
                }
            }

            // An item of a description list gives a block attribute line or
            // block anchor that no list continuation attaches back to the lines
            // around the list, unless only more of them and blank lines
            // separate it from a list item.
            if !std::mem::take(&mut attribute_line_decorates_nested_list)
                && matches!(marker, ListItemMarker::DefinedTerm { .. })
                && !continuation_active
                && next.byte_offset() >= literal_run_end_offset
                && let Some(attribute_line) =
                    first_block_attribute_line(next, metadata.item.block_start)
            {
                let below = skip_attribute_lines(attribute_line);

                // An item of the outermost description list also reads for the
                // text of a term nested in it, so it keeps the line if two or
                // more blank lines separate it from such a term.
                let is_nested_terms_text = parent_list_markers.is_empty()
                    && blocks.last().is_some_and(ends_in_term_without_text)
                    && blank_lines_directly_above(attribute_line, source)
                        .nth(1)
                        .is_some();

                if ListItemMarker::parse(below, parser).is_none() && !is_nested_terms_text {
                    next = attribute_line;
                    break;
                }

                // A callout list directly below a blank line ends this list and
                // every list it is nested in (see
                // `starts_unnested_callout_list`), so the attribute lines
                // decorate nothing. If the outermost list is a description list
                // too, though, a term with no text of its own reads on for
                // some, and takes the callout list.
                let reads_on_for_text = matches!(
                    list_markers_including_peer.first(),
                    Some(ListItemMarker::DefinedTerm { .. })
                ) && blocks_read == 0;

                if !reads_on_for_text
                    && let Some(blank_line) = blank_line_directly_above(below, attribute_line)
                    && starts_unnested_callout_list(below, &list_markers_including_peer, parser)
                {
                    drop_metadata(next, MetadataContext::Block, parser, warnings);
                    next = blank_line;
                    break;
                }
            }

            if let Some(list_item_marker_mi) =
                ListItemMarker::parse(metadata.item.block_start, parser)
            {
                // We've found a new list item. How does it compare with the
                // existing item in the hierarchy?
                let new_item_marker = list_item_marker_mi.item;

                let continued_marker = std::iter::once(&marker)
                    .chain(parent_list_markers)
                    .find(|list_marker| list_marker.is_match_for(&new_item_marker));

                if let Some(continued_marker) = continued_marker {
                    // The new item is a peer of this item, or of an item that
                    // this one is nested in. Either way, there is nothing
                    // further for this item.

                    // Metadata that a list continuation attaches to this item,
                    // or that this item reads as its own lines whether or not
                    // one does (`keeps_attribute_lines`), decorates nothing
                    // here: Asciidoctor reads it as the last lines of this
                    // item, where it dangles and is dropped.
                    let mut drops_metadata =
                        (continuation_active || keeps_attribute_lines) && has_metadata_lines;

                    // The same goes for a block attribute line or block anchor
                    // in a list nested in a description list, if only more of
                    // them separate it from the new item, unless that item is
                    // a term. Below any other line, it ends the description
                    // list and every list nested in it (see
                    // `ListBlock::parse_inside_list`).
                    if !drops_metadata
                        && !matches!(continued_marker, ListItemMarker::DefinedTerm { .. })
                        && let Some(attribute_line) =
                            first_block_attribute_line(next, metadata.item.block_start)
                    {
                        drops_metadata = skip_attribute_lines(attribute_line).byte_offset()
                            == metadata.item.block_start.byte_offset();

                        if !drops_metadata {
                            next = attribute_line;
                        }
                    }

                    if drops_metadata {
                        drop_metadata(next, metadata_context, parser, warnings);
                        next = metadata.item.block_start;
                    }

                    break;
                }

                // We haven't encountered this marker before. Add a new nesting
                // level. The new list will be a child block of
                // this list item.

                // But if a nested list has just ended here (and the block is
                // not indented, and no continuation is active), and there is
                // block metadata before the new list marker, break the list
                // instead of nesting. A blank line followed by such metadata
                // has already ended the list above, unless an outermost
                // description list keeps it (`after_kept_blank_line`), so this
                // is reached when the nested list's item refused to nest a list
                // below the metadata at the block-nesting limit. Leaving that
                // list to the enclosing lists, rather than nesting it here one
                // level up, keeps it with its metadata as a new, separate list.
                // Directly below an attached block, though, the metadata and
                // the list are read into this item (`after_attached_block`).
                // So are they below a nested description list that the metadata
                // ended above one of its own terms (see
                // `ListBlock::parse_inside_list`).
                let restarts_nested_list = matches!(
                    blocks.last(),
                    Some(Block::List(list)) if list.is_match_for(&new_item_marker)
                );

                if next_block_must_be_indented
                    && !is_indented
                    && !continuation_active
                    && !after_kept_blank_line
                    && !after_attached_block
                    && !restarts_nested_list
                    && blocks_read > 0
                    && (metadata.item.title.is_some()
                        || metadata.item.attrlist.is_some()
                        || metadata.item.anchor.is_some())
                {
                    break;
                }

                // Bound native recursion before descending into a nested list
                // (issue #885). If the nesting limit is already reached, stop
                // here and warn: this list item is finalized without the nested
                // list, and the deeper markers bubble up to be reparsed as
                // shallower siblings rather than overflow the stack.
                if parser.block_nesting_limit_reached() {
                    parser.warn_block_nesting_exceeded(new_item_marker.span(), warnings);
                    break;
                }

                let mut nested_list_markers = parent_list_markers.to_owned();
                nested_list_markers.push(marker.clone());

                // The metadata above was only a look-ahead. Now that it
                // decorates the nested list, parse it again so that its title
                // is substituted and evaluating it takes effect (once).
                let checkpoint = parser.look_ahead_checkpoint();

                let nested_list_metadata = if metadata.item.is_empty() {
                    metadata.item
                } else {
                    BlockMetadata::parse_to_keep(next, metadata_context, parser).item
                };

                let anchor_reftext = nested_list_metadata.resolve_anchor_reftext(parser);

                parser.block_nesting_depth += 1;
                let nested_list_result = ListBlock::parse_inside_list(
                    &nested_list_metadata,
                    &nested_list_markers,
                    parser,
                    warnings,
                );
                parser.block_nesting_depth -= 1;

                // A marker with no text after it (e.g. `. `) doesn't start a
                // list. End this item before the marker, keeping the content
                // that has already been parsed. Nothing of the attempt is kept.
                let Some(nested_list_mi) = nested_list_result else {
                    parser.roll_back_look_ahead(checkpoint);
                    break;
                };

                // Registered once its items are parsed, as a top-level list is
                // (see `Block::parse_internal_inner`).
                let mut nested_list = Block::List(nested_list_mi.item);
                nested_list.finish(
                    &nested_list_metadata,
                    anchor_reftext.as_ref(),
                    parser,
                    warnings,
                );
                blocks.push(nested_list);

                within_nested_list |= !(continuation_active
                    && nested_list_metadata.block_start.starts_with([' ', '\t']));

                next = nested_list_mi.after;
                continuation_active = false;
                next_block_must_be_indented = true;
                continue;
            }

            // If no list marker found directly after metadata, try extending
            // metadata past empty lines. This handles block attribute lines
            // (anchors, attrlists) separated by empty lines above nested lists.
            if has_metadata_lines {
                // Asciidoctor reads this metadata as the last lines of this
                // item, which ends at the blank lines below it unless a list
                // item or an indented line follows them. The metadata then
                // decorates nothing and is dropped, and what follows the blank
                // lines, including any metadata of its own, is a new block
                // after this list and every list it is nested in. Leave `next`
                // at the blank line so that each enclosing item sees it, as
                // above.
                //
                // A list continuation attaches metadata across a single blank
                // line, which `BlockMetadata::parse` has already skipped, so
                // any blank line left here is one of two or more, which detach
                // what follows from the item as well. (An item of a description
                // list reads on past the blank lines instead.)
                if !matches!(marker, ListItemMarker::DefinedTerm { .. })
                    && blank_lines_end_item(
                        metadata.item.block_start,
                        &list_markers_including_peer,
                        parser,
                    )
                {
                    // Asciidoctor still evaluates the attribute list (a
                    // `{counter:…}`, for example) as it reads the lines, so
                    // evaluate it here, once, as it is dropped.
                    BlockMetadata::parse_to_drop(next, metadata_context, parser);
                    next = metadata.item.block_start;
                    break;
                }

                // Below an item of a description list, those empty lines may
                // separate runs of metadata, all of which decorate the list.
                let ext_context = if matches!(marker, ListItemMarker::DefinedTerm { .. })
                    && !continuation_active
                {
                    MetadataContext::Block
                } else {
                    metadata_context
                };

                let ext_block_start = BlockMetadata::parse(next, ext_context, parser)
                    .item
                    .block_start
                    .discard_empty_lines();

                if let Some(ext_marker_mi) = ListItemMarker::parse(ext_block_start, parser) {
                    let new_item_marker = ext_marker_mi.item;

                    if let Some(continued_marker) = std::iter::once(&marker)
                        .chain(parent_list_markers)
                        .find(|list_marker| list_marker.is_match_for(&new_item_marker))
                    {
                        // A block attribute line or block anchor ends a
                        // description list, and decorates the new list that the
                        // term starts (see `ListBlock::parse_inside_list`), so
                        // leave it there. In any other list, or if a list
                        // continuation attaches it to this item, it decorates
                        // nothing.
                        let attribute_line = match continued_marker {
                            ListItemMarker::DefinedTerm { .. } if !continuation_active => {
                                first_block_attribute_line(next, ext_block_start)
                            }
                            _ => None,
                        };

                        next = attribute_line.unwrap_or(ext_block_start);
                        break;
                    }

                    // Found a nested list after metadata separated by empty
                    // lines.

                    // Bound native recursion before descending into a nested
                    // list (issue #885); see the matching guard above.
                    if parser.block_nesting_limit_reached() {
                        parser.warn_block_nesting_exceeded(new_item_marker.span(), warnings);
                        break;
                    }

                    let mut nested_list_markers = parent_list_markers.to_owned();
                    nested_list_markers.push(marker.clone());

                    // As above, parse the metadata again now that it is kept.
                    let checkpoint = parser.look_ahead_checkpoint();
                    let ext_metadata = BlockMetadata {
                        block_start: ext_block_start,
                        ..BlockMetadata::parse_to_keep(next, ext_context, parser).item
                    };

                    let anchor_reftext = ext_metadata.resolve_anchor_reftext(parser);

                    parser.block_nesting_depth += 1;
                    let nested_list_result = ListBlock::parse_inside_list(
                        &ext_metadata,
                        &nested_list_markers,
                        parser,
                        warnings,
                    );
                    parser.block_nesting_depth -= 1;

                    // As above, a marker with no text doesn't start a list.
                    let Some(nested_list_mi) = nested_list_result else {
                        parser.roll_back_look_ahead(checkpoint);
                        break;
                    };

                    // As above, registered once its items are parsed.
                    let mut nested_list = Block::List(nested_list_mi.item);
                    nested_list.finish(&ext_metadata, anchor_reftext.as_ref(), parser, warnings);
                    blocks.push(nested_list);
                    within_nested_list = true;

                    next = nested_list_mi.after;
                    continuation_active = false;
                    next_block_must_be_indented = true;
                    continue;
                }
            }

            let next_block_line = metadata.item.block_start.take_normalized_line().item;
            let metadata_without_block = next_block_line.is_empty();

            let starts_delimited_block = RawDelimitedBlock::is_valid_delimiter(&next_block_line)
                || CompoundDelimitedBlock::is_valid_delimiter(&next_block_line)
                || TableBlock::is_table_delimiter(&next_block_line);

            // `true` if this line is one that the item reads along with the
            // literal paragraph above it (see `literal_run_end`), so that a
            // delimited block here is attached as that paragraph is.
            let in_literal_run = next.byte_offset() < literal_run_end_offset
                && (!starts_delimited_block
                    || closes_before(metadata.item.block_start, literal_run_end_offset));

            // A block attribute line or block anchor that no list continuation
            // attaches, read here as one of this item's own lines (see
            // `keeps_attribute_lines`). No blank line separates it from the
            // item's content above it: a blank line followed by block metadata
            // has already ended the list.
            let reads_attribute_lines = (keeps_attribute_lines || in_literal_run)
                && !continuation_active
                && (metadata.item.attrlist.is_some() || metadata.item.anchor.is_some());

            // `true` if a list continuation attaches the block that those lines
            // decorate, as it does when one follows them; see below.
            let mut attaches_decorated_block = false;

            // `true` if those lines decorate a paragraph that begins with a
            // list continuation read as text; see below.
            let mut decorates_continuation_text = false;

            if reads_attribute_lines {
                // A delimited block that no continuation attaches ends the
                // list, and every list it is nested in, so the lines above it
                // decorate nothing.
                if starts_delimited_block && !in_literal_run {
                    drop_metadata(next, metadata_context, parser, warnings);
                    next = metadata.item.block_start;
                    break;
                }

                if decorates_text_continuation {
                    // The paragraph begins with the last of several adjacent
                    // continuations, which the metadata lines go on up to if
                    // they are attached.
                    attaches_decorated_block = ends_at_adjacent_continuation;
                } else if is_attached_below_entries {
                    attaches_decorated_block = true;
                } else if next_block_line.data() == "+" && within_nested_list {
                    // The attribute lines ended a description list nested in
                    // this item. Asciidoctor leaves a list continuation below
                    // a nested list for that list to read, so one that is
                    // below the end of it is still a line of text here. It
                    // attaches what follows it to this item all the same. As
                    // the last line of the item, it is dropped.
                    let below = metadata.item.block_start.take_normalized_line().after;

                    if item_ends_below_continuation(below, &list_markers_including_peer, parser) {
                        drop_metadata(next, metadata_context, parser, warnings);
                        next = below;
                        continue;
                    }

                    decorates_continuation_text = true;
                } else if next_block_line.data() == "+" {
                    attaches_decorated_block = true;
                } else if metadata_without_block {
                    // Past a blank line, Asciidoctor reads only an indented
                    // (literal) line, a `+`, or a list into this item (a list
                    // there has been dealt with above). Anything else is left
                    // to the lines around the list, so the attribute lines
                    // decorate nothing: they are dropped, and the item goes on
                    // from the blank line as if they weren't there.
                    let below_blank_lines = metadata.item.block_start.discard_empty_lines();

                    if !below_blank_lines.starts_with(' ')
                        && !below_blank_lines.starts_with('\t')
                        && below_blank_lines.take_normalized_line().item.data() != "+"
                    {
                        drop_metadata(next, metadata_context, parser, warnings);
                        next = metadata.item.block_start;
                        continue;
                    }

                    // The block read there is the one that the attribute lines
                    // decorate, and reading the lines as attached finds it
                    // below any number of blank lines.
                    attaches_decorated_block = true;
                }
            }

            // Whether a block read on this line keeps the item reading the line
            // directly below it.
            let keeps_reading = is_attached || after_attached_block || reads_attribute_lines;

            if next_block_must_be_indented
                && !is_indented
                && !after_attached_block
                && !reads_attribute_lines
            {
                break;
            }

            // A delimited block without a continuation marker breaks the list.
            if !continuation_active && starts_delimited_block && !in_literal_run {
                break;
            }

            // A block attribute line or block anchor without a continuation
            // marker that this item doesn't read as one of its own lines breaks
            // the list, leaving it to the enclosing description list. That list
            // gives it back to the lines around the list.
            if !continuation_active
                && !reads_attribute_lines
                && (metadata.item.attrlist.is_some() || metadata.item.anchor.is_some())
            {
                break;
            }

            // If there's block metadata but no block, just discard it and
            // continue. Metadata that a list continuation attaches is
            // separated from what follows by two or more blank lines (one is
            // skipped as it is read), which detach that from the item, as in
            // Asciidoctor: the metadata is dropped and the item ends.
            if metadata_without_block && !attaches_decorated_block {
                drop_metadata(next, metadata_context, parser, warnings);
                next = metadata.item.block_start.discard_empty_lines();

                if continuation_active && !metadata.item.is_empty() {
                    break;
                }

                continue;
            }

            // An indented block directly below a block of this item stays in
            // the item, but it ends at any list item line, and in a description
            // list it is a paragraph rather than a literal, as in Asciidoctor.
            // (No block metadata is ever read from an indented line, so there
            // is none to keep.)
            if below_block
                && is_indented
                && let Some(simple_block_mi) = SimpleBlock::parse_below_list_item_block(
                    next,
                    parser,
                    matches!(marker, ListItemMarker::DefinedTerm { .. }),
                )
            {
                blocks.push(Block::Simple(simple_block_mi.item));
                next = simple_block_mi.after;
                directly_below_block = true;
                directly_below_attached_block = keeps_reading;
                continue;
            }

            if (below_blank_line
                || attaches_decorated_block
                || (continuation_active
                    && !has_comment_line(next.trim_remainder(metadata.item.block_start))))
                && metadata
                    .item
                    .block_start
                    .discard_empty_lines()
                    .starts_with([' ', '\t'])
            {
                literal_run_end_offset =
                    literal_run_end(metadata.item.block_start, &marker, parser);

                if below_blank_line {
                    blank_offset_literal_run_end = literal_run_end_offset;
                }
            }

            // A list item does not terminate if subsequent blocks are indented
            // (i.e. use literal syntax).
            let indented_block_maw = Block::parse_for_list_item(
                next,
                parser,
                &list_markers_including_peer,
                is_attached,
                attaches_decorated_block,
                styled_text_offset == Some(metadata.item.block_start.byte_offset()),
            );
            warnings.extend(indented_block_maw.warnings);

            // Attribute entries between a block's metadata and the block have
            // already taken effect. Like any other attribute entry inside a
            // list item (see below), they don't become blocks of the item.
            let (_attribute_entries, indented_block_outcome) =
                indented_block_maw.item.split_attribute_entries();

            // A block dropped at parse time (`attribute-missing=drop-line` on a
            // block-macro target) attaches nothing, but — like a real block —
            // it consumes any active continuation and requires the next block
            // to be indented or reintroduced with a `+`. (A dropped block is
            // always a block macro, never `+`-prefixed content, so it can't set
            // `had_content_starting_with_plus`.)
            //
            // Progress guarantee (issue #1234): the drop is only followed when
            // it actually advanced past `next`. This loop is not otherwise
            // bounded by the source shrinking, so a `Dropped` reporting no
            // progress would spin here forever; one that did not advance falls
            // through to the `break` below instead, ending the list item the
            // same way an unparseable source does.
            if let BlockParseOutcome::Dropped(after) = indented_block_outcome
                && after.byte_offset() > next.byte_offset()
            {
                next = after;
                continuation_active = false;
                next_block_must_be_indented = true;
                directly_below_attached_block = keeps_reading;
                continue;
            }

            // Anything else ends the list item: `NoMatch` (no block could be
            // made of this source), or the non-advancing `Dropped` above.
            let BlockParseOutcome::Parsed(indented_block_mi) = indented_block_outcome else {
                break;
            };

            // After a continuation marker, subsequent blocks don't need to be
            // indented. However, document attributes don't consume
            // the continuation status.
            let is_document_attribute =
                matches!(indented_block_mi.item, Block::DocumentAttribute(_));

            let is_comment_only = matches!(
                &indented_block_mi.item,
                Block::Simple(simple_block) if simple_block.is_comment_only()
            );

            // Document attributes should not be added to the list item blocks.
            // They're processed for their side effects but don't appear in the
            // output. Similarly, orphaned metadata blocks shouldn't
            // be added; they'll be re-parsed on the next iteration
            // where they can attach to a real block.
            // Asciidoctor reads past a document attribute or a comment when it
            // looks for the next block, so neither ends or starts a run of
            // lines directly below a block. A blank line after the block does
            // end one, even if the block's parser consumed it.
            let ends_directly_above =
                ends_directly_above(&indented_block_mi.item, indented_block_mi.after);

            directly_below_block =
                ends_directly_above && (below_block || !(is_document_attribute || is_comment_only));

            // Metadata above a comment that no block of this item follows
            // decorates nothing. As in Asciidoctor, which reads the comment as
            // one more metadata line, it is dropped along with the comment.
            //
            // (`Block::parse_for_list_item` has not registered its ID either.)
            let is_dangling_comment = indented_block_mi.item.is_comment_with_metadata();

            if !is_document_attribute && !is_dangling_comment {
                blocks.push(indented_block_mi.item);
            }
            next = indented_block_mi.after;

            // Any metadata lines directly below such a comment are read into
            // this item as well, and so dangle with it rather than reach the
            // block that the comment detached. (The comment has used up the
            // continuation, so a blank line ends those lines: the metadata
            // scan below would otherwise read past one.)
            if is_dangling_comment
                && continuation_active
                && next.discard_empty_lines().byte_offset() == next.byte_offset()
            {
                let context = MetadataContext::list_item(&list_markers_including_peer, false);
                let below = BlockMetadata::parse(next, context, parser).item;
                if !below.is_empty() {
                    next = below.block_start;
                }
            }

            if decorates_continuation_text
                && next.byte_offset()
                    == metadata
                        .item
                        .block_start
                        .take_normalized_line()
                        .after
                        .byte_offset()
            {
                // The paragraph is the list continuation alone, which has yet
                // to attach a block.
                continuation_active = true;
                next_block_must_be_indented = false;
            } else if is_document_attribute {
                // Document attributes and orphaned metadata are transparent to
                // continuation logic. Keep continuation_active
                // and next_block_must_be_indented unchanged.
                directly_below_attached_comment = is_attached;
                directly_below_attached_attribute_entry = continuation_active;
            } else if is_comment_only && continuation_active {
                // A comment uses up the continuation, but a block directly
                // below the comment still attaches to this item. (If a blank
                // line follows instead, it sets `next_block_must_be_indented`.)
                continuation_active = false;
                directly_below_attached_comment = true;
                next_block_must_be_indented = false;
            } else if continuation_active {
                // This block consumed the continuation.
                // The next block after this one will need to be indented (or
                // have another continuation).
                continuation_active = false;
                next_block_must_be_indented = true;
            } else {
                // No active continuation; next block must be indented.
                next_block_must_be_indented = true;
            }

            // Unindented lines aren't read past a blank line, even one that the
            // block's parser consumed.
            directly_below_attached_block = keeps_reading && ends_directly_above;
        }

        let source = source.trim_remainder(next).trim_trailing_whitespace();

        // Most items hold a single block, but the first push into an empty
        // vector reserves room for four; give the slack back now that the
        // item's blocks are final.
        blocks.shrink_to_fit();

        Some(MatchedItem {
            item: Self {
                marker,
                blocks,
                source,
                meta: CommonMetadata::new(
                    None,
                    None,
                    metadata.anchor,
                    metadata.anchor_reftext,
                    metadata.attrlist.clone(),
                ),
                checkbox,
                has_empty_principal_text,
            },
            after: next,
        })
    }

    /// Returns the list item marker that was used for this item.
    pub fn list_item_marker(&self) -> ListItemMarker<'src> {
        self.marker.clone()
    }

    /// Returns the checklist (i.e. task list) state of this item.
    ///
    /// An unordered list item whose principal text begins with a checkbox
    /// marker (`[ ] `, `[x] `, or `[*] `) is a checklist item. The returned
    /// value is `Some(true)` for a checked item (`[x]`/`[*]`), `Some(false)`
    /// for an unchecked item (`[ ]`), or `None` if the item is not a checklist
    /// item.
    pub fn checkbox(&self) -> Option<bool> {
        self.checkbox
    }

    /// Reports whether this item has principal text that is present in the
    /// source but renders empty (for example, principal text written as the
    /// `{empty}` attribute reference).
    ///
    /// Such an empty principal text node is not emitted as a child block (see
    /// [`child_blocks`](Self::child_blocks)); this flag preserves the fact that
    /// it was there. It distinguishes an item whose principal text is empty —
    /// so a renderer emits an empty principal paragraph ahead of any
    /// continuation-attached blocks (as Asciidoctor does) — from an item that
    /// simply has no principal text. When it is `true`, the item's first child
    /// block is an attached block rather than the principal text.
    pub fn has_empty_principal_text(&self) -> bool {
        self.has_empty_principal_text
    }
}

/// Adds `text`, the principal text of a list item, to the item's `blocks`,
/// unless it renders empty (e.g. from an `{empty}` attribute reference).
/// Returns whether it does.
///
/// The node for such a text is dropped from the parse tree rather than emitted
/// as an empty child block. The caller records that it was present, however:
/// the item still has an (empty) principal text, distinct from a list item that
/// carries no principal text at all. A renderer uses this to emit the empty
/// principal paragraph ahead of any continuation-attached blocks, matching
/// Asciidoctor (whose `text?` is true with `text` empty).
fn push_principal_text<'src>(text: SimpleBlock<'src>, blocks: &mut Vec<Block<'src>>) -> bool {
    let is_empty = text.content().is_empty();

    if !is_empty {
        blocks.push(Block::Simple(text));
    }

    is_empty
}

/// Reports whether `after`, where parsing resumes after `block`, begins on the
/// line directly below the block's last line, with no blank line between them.
///
/// Some block parsers (a block macro, a thematic break, or a discrete heading,
/// for example) consume the blank lines after their block, so the list item
/// loop never sees such a blank line for itself.
fn ends_directly_above(block: &Block<'_>, after: Span<'_>) -> bool {
    let span = block.span();
    let last_line = span.line() + span.data().matches('\n').count();

    after.line() <= last_line + 1
}

/// Returns the offset at which the run of lines that begins with the literal
/// paragraph at `source` (below any blank lines) ends: at a blank line, a list
/// continuation, or, in an item of a description list, a sibling of the item
/// (whose marker is `marker`).
///
/// Asciidoctor's `read_lines_for_list_item` reads such a paragraph, below a
/// list continuation or a blank line, along with every line directly below it,
/// whatever that line is. So a delimited block there, which would otherwise end
/// the list, belongs to the item.
fn literal_run_end<'src>(
    source: Span<'src>,
    marker: &ListItemMarker<'src>,
    parser: &Parser,
) -> usize {
    let mut cursor = source.discard_empty_lines();

    while let Some(line) = cursor.take_non_empty_line() {
        if line.item.data() == "+"
            || (matches!(marker, ListItemMarker::DefinedTerm { .. })
                && ListItemMarker::parse(line.item, parser)
                    .is_some_and(|line_marker| marker.is_match_for(&line_marker.item)))
        {
            break;
        }
        cursor = line.after;
    }

    cursor.byte_offset()
}

/// Reports whether an item of one of the lists that `list_markers` describes
/// begins at `source`.
fn is_list_item_of<'src>(
    source: Span<'src>,
    list_markers: &[ListItemMarker<'src>],
    parser: &Parser,
) -> bool {
    ListItemMarker::parse(source, parser).is_some_and(|below| {
        list_markers
            .iter()
            .any(|marker| marker.is_match_for(&below.item))
    })
}

/// Reports whether an item ends at `source`, directly below a list continuation
/// that it reads, so that no line of the item follows that continuation.
fn item_ends_below_continuation<'src>(
    source: Span<'src>,
    list_markers: &[ListItemMarker<'src>],
    parser: &Parser,
) -> bool {
    let below_blank_lines = source.discard_empty_lines();

    if below_blank_lines.is_empty() || is_list_item_of(below_blank_lines, list_markers, parser) {
        return true;
    }

    // The continuation survives a single blank line.
    source
        .take_empty_line()
        .is_some_and(|blank| blank.after.take_empty_line().is_some())
        && blank_lines_end_item(source, list_markers, parser)
}

/// A run of block metadata lines, attribute entries and list continuations that
/// an item reads. See [`MetadataRun::scan`].
struct MetadataRun<'src> {
    /// What follows the run.
    end: Span<'src>,

    /// Whether a list continuation that the item reads as text follows the run.
    ends_at_text_continuation: bool,

    /// Whether that list continuation is directly below another one.
    ends_at_adjacent_continuation: bool,

    /// Whether a list continuation attaches what follows the run to the item.
    is_attached: bool,

    /// Whether there is an attribute entry in the run.
    has_attribute_entries: bool,
}

impl<'src> MetadataRun<'src> {
    /// Looks past the metadata lines at the start of `source`, which end at
    /// `metadata_end` as far as [`BlockMetadata::parse`] goes, and any
    /// attribute entries and further metadata below them. This has no side
    /// effects.
    ///
    /// `is_attached` is whether a list continuation attaches the lines to the
    /// item, and `reads_continuations_as_text` whether the item reads every
    /// list continuation as text from here on. If not, only one that is
    /// directly below another one is text.
    fn scan(
        source: Span<'src>,
        metadata_end: Span<'src>,
        context: MetadataContext,
        is_attached: bool,
        reads_continuations_as_text: bool,
        parser: &mut Parser,
    ) -> Self {
        let mut run = Self {
            end: metadata_end,
            ends_at_text_continuation: false,
            ends_at_adjacent_continuation: false,
            is_attached,
            has_attribute_entries: false,
        };

        loop {
            if let Some(below) = Attribute::skip_entry(run.end) {
                run.has_attribute_entries = true;
                run.end = below;
                continue;
            }

            let line = run.end.take_normalized_line();

            if line.item.data() == "+" {
                // The metadata lines go on up to the last of several adjacent
                // continuations.
                let is_below_continuation = source
                    .trim_remainder(run.end)
                    .data()
                    .lines()
                    .next_back()
                    .is_some_and(|above| above.trim_end() == "+");

                let last_adjacent = last_adjacent_continuation(run.end);

                if reads_continuations_as_text || is_below_continuation || last_adjacent.is_some() {
                    run.end = last_adjacent.unwrap_or(run.end);
                    run.ends_at_text_continuation = true;
                    run.ends_at_adjacent_continuation =
                        is_below_continuation || last_adjacent.is_some();
                    break;
                }

                if !run.has_attribute_entries {
                    break;
                }

                run.is_attached = true;
                run.end = line.after;
                continue;
            }

            if !run.has_attribute_entries || line.item.is_empty() {
                break;
            }

            let below = BlockMetadata::parse(run.end, context, parser)
                .item
                .block_start;

            if below.byte_offset() == run.end.byte_offset() {
                break;
            }

            run.end = below;
        }

        run
    }

    /// Drops the run, which begins at `source` and decorates nothing. The
    /// attribute entries in it still take effect.
    fn drop_lines(
        &self,
        source: Span<'src>,
        context: MetadataContext,
        parser: &mut Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) {
        let mut next = source;

        while next.byte_offset() < self.end.byte_offset() {
            next = if let Some(entry) = Attribute::parse(next, parser) {
                parser.set_attribute_from_body(&entry.item, warnings);
                entry.after
            } else {
                let metadata = BlockMetadata::parse_to_drop(next, context, parser);
                warnings.extend(metadata.warnings);

                if metadata.item.block_start.byte_offset() > next.byte_offset() {
                    metadata.item.block_start
                } else {
                    // A list continuation.
                    next.take_normalized_line().after
                }
            };
        }
    }
}

/// Reports whether an item ends at `source`, directly below a `+` that it reads
/// as text because another one is directly above it. Such a `+` attaches
/// nothing, so (unlike below a list continuation) a delimited block or a blank
/// line ends the item too.
fn item_ends_below_continuation_text<'src>(
    source: Span<'src>,
    list_markers: &[ListItemMarker<'src>],
    parser: &Parser,
) -> bool {
    item_ends_below_continuation(source, list_markers, parser)
        || starts_delimited_block(&source.take_normalized_line().item)
        || blank_lines_end_item(source, list_markers, parser)
}

/// Reports whether any line of `source` is a line comment.
fn has_comment_line(source: Span<'_>) -> bool {
    source.data().lines().any(is_comment_line)
}

/// Reports whether the delimited block that opens at `source` is closed by a
/// line that begins before the offset `end`.
fn closes_before(source: Span<'_>, end: usize) -> bool {
    let opening = source.take_normalized_line();
    let closing_delimiter = RawDelimitedBlock::closing_delimiter(opening.item);
    let mut cursor = opening.after;

    while cursor.byte_offset() < end {
        let line = cursor.take_normalized_line();
        if line.item.data() == closing_delimiter {
            return true;
        }
        cursor = line.after;
    }

    false
}

/// Drops the block metadata at the start of `source`, which this item reads as
/// lines of its own but which decorates nothing.
///
/// Asciidoctor parses such lines before it finds that no block follows them, so
/// evaluating the attribute list still takes effect (once) and reports its
/// warnings; see [`BlockMetadata::parse_to_drop`].
fn drop_metadata<'src>(
    source: Span<'src>,
    context: MetadataContext,
    parser: &mut Parser,
    warnings: &mut Vec<Warning<'src>>,
) {
    warnings.extend(BlockMetadata::parse_to_drop(source, context, parser).warnings);
}

/// The block metadata that heads the lines below a list item's marker line,
/// with only comment lines above it, as Asciidoctor reads it.
///
/// Asciidoctor's `parse_list_item` reads the first block of an item whose
/// lines begin directly below the marker line as text only (`next_block` with
/// `text_only`): only block anchors, attribute lists, and comment lines are
/// metadata, and the paragraph below them is folded into the item's own text
/// (`fold_first`). That paragraph keeps none of its metadata, but its ID still
/// reaches the catalog.
enum LeadingMetadata<'src> {
    /// The metadata decorates text that the item folds into its own text,
    /// which resumes at `text`. `attached` is `true` if a list continuation
    /// (`+`) attaches that text.
    FoldsText {
        metadata: Span<'src>,
        text: Span<'src>,
        attached: bool,
    },

    /// The metadata decorates nothing, as the item reads no line below it
    /// that it could decorate. The item's lines resume (or end) at `after`.
    DecoratesNothing {
        metadata: Span<'src>,
        after: Span<'src>,
    },

    /// The metadata decorates nothing, and the blank lines at `at` below it
    /// end the item. As where other metadata above blank lines ends an item,
    /// each list that contains the item reads those blank lines in turn.
    EndsItem {
        metadata: Span<'src>,
        at: Span<'src>,
    },

    /// The metadata decorates a list nested in the item, which begins below
    /// it.
    DecoratesNestedList,

    /// The metadata has a block style that makes the paragraph at `text` a
    /// block of its own, such as an admonition or a quote, and no list
    /// continuation attaches it. As it is still read as text only, a first line
    /// that looks like a block macro or a break is part of that paragraph.
    StylesParagraph { text: Span<'src> },
}

/// Finds the block metadata that heads the lines below a list item's marker
/// line, which begin at `below_marker_line`, if it is one that Asciidoctor
/// reads as metadata of the item's own text (see [`LeadingMetadata`]).
///
/// Returns `None` if no block attribute line or block anchor heads those
/// lines, or if the metadata decorates a block other than a nested list: a
/// delimited block attached by a list continuation, a paragraph attached by one
/// whose style makes it some other block, or a discrete heading. The rest of
/// the item then reads it as it does any other metadata.
///
/// `list_markers` are the markers of this item and those that contain it.
fn scan_leading_metadata<'src>(
    below_marker_line: Span<'src>,
    parser: &mut Parser,
    list_markers: &[ListItemMarker<'src>],
) -> Option<LeadingMetadata<'src>> {
    let mut start = below_marker_line;
    loop {
        let line = start.take_normalized_line();
        if is_block_attribute_line(line.item.data()) {
            break;
        }
        if !is_comment_line(line.item.data()) {
            return None;
        }
        start = line.after;
    }

    // Asciidoctor's `read_lines_for_list_item` gives the item the lines below
    // the metadata up to a blank line, and replaces each list continuation in
    // them with a blank line, which the metadata looks past. Past a blank line,
    // only a list continuation, an indented line (read as a literal
    // paragraph), or a nested list is still the item's (see
    // `blank_lines_end_item`).
    let mut cursor = start;
    let mut attached = false;
    let mut below_continuation = false;

    let text = loop {
        let line = cursor.take_normalized_line();
        let data = line.item.data();

        // A second list continuation directly below a first is text (as
        // Asciidoctor reads adjacent ones), and attaches nothing.
        if data == "+" && below_continuation {
            if let Some(ends) = ends_below_trailing_continuation(
                start.trim_remainder(cursor),
                line.after,
                list_markers,
                parser,
            ) {
                return Some(ends);
            }

            attached = false;
            break cursor;
        }

        below_continuation = data == "+";

        if is_block_attribute_line(data) || is_comment_line(data) || data == "+" {
            // A comment line uses up the list continuation above it.
            attached = data == "+" || (attached && !is_comment_line(data));
            cursor = line.after;
            continue;
        }

        if !data.is_empty() || cursor.is_empty() {
            break cursor;
        }

        let below_blank_lines = cursor.discard_empty_lines();

        // A list continuation survives a single blank line: the line below it
        // is still attached.
        if attached
            && cursor.take_normalized_line().after.byte_offset() == below_blank_lines.byte_offset()
        {
            cursor = below_blank_lines;
            continue;
        }

        let below = below_blank_lines.take_normalized_line();

        // A list continuation below the blank lines attaches what follows it
        // to this item only if no other item contains it (see
        // `blank_lines_end_item`).
        if below.item.data() == "+" && list_markers.len() == 1 {
            attached = true;
            below_continuation = true;
            cursor = below.after;
            continue;
        }

        if !blank_lines_end_item(cursor, list_markers, parser) {
            break below_blank_lines;
        }

        return Some(LeadingMetadata::EndsItem {
            metadata: start.trim_remainder(cursor),
            at: cursor,
        });
    };

    let metadata = start.trim_remainder(text);
    let text_line = text.take_normalized_line().item;

    if text.is_empty() {
        return Some(LeadingMetadata::DecoratesNothing {
            metadata,
            after: text,
        });
    }

    if let Some(marker) = ListItemMarker::parse(text, parser) {
        // A later item of this list, or of a list that contains it, ends the
        // item; any other list is nested in it, and the metadata decorates
        // that list.
        return Some(
            if list_markers
                .iter()
                .any(|list_marker| list_marker.is_match_for(&marker.item))
            {
                LeadingMetadata::DecoratesNothing {
                    metadata,
                    after: text,
                }
            } else {
                LeadingMetadata::DecoratesNestedList
            },
        );
    }

    if starts_delimited_block(&text_line) {
        // A delimited block is the item's only if a list continuation attaches
        // it; otherwise it ends the list.
        return (!attached).then_some(LeadingMetadata::DecoratesNothing {
            metadata,
            after: text,
        });
    }

    let style = BlockMetadata::parse(metadata, MetadataContext::ListItemText, parser)
        .item
        .attrlist
        .and_then(|attrlist| attrlist.block_style().map(str::to_owned));

    match style.as_deref() {
        Some(style) if is_styled_paragraph_style(style) => {
            (!attached).then_some(LeadingMetadata::StylesParagraph { text })
        }
        Some("discrete" | "float") if is_section_header(text_line.data()) => None,
        _ => Some(LeadingMetadata::FoldsText {
            metadata,
            text,
            attached,
        }),
    }
}

/// Reports how the item ends if its lines end at `rest`, below a list
/// continuation that is text, being the second of two adjacent ones; `None` if
/// the item reads on below it, so that the continuation is text that the
/// `metadata` above it decorates.
///
/// Asciidoctor drops a list continuation that ends an item's lines, so the
/// metadata then decorates nothing. Those lines end at the end of the input, a
/// later item of this list or of one that contains it, a delimited block (as
/// no continuation attaches it), or blank lines that end the item. Any further
/// list continuations directly below are not read into the item at all.
fn ends_below_trailing_continuation<'src>(
    metadata: Span<'src>,
    mut rest: Span<'src>,
    list_markers: &[ListItemMarker<'src>],
    parser: &Parser,
) -> Option<LeadingMetadata<'src>> {
    loop {
        let line = rest.take_normalized_line();
        if line.item.data() != "+" {
            break;
        }
        rest = line.after;
    }

    let is_later_item = |source: Span<'src>| {
        ListItemMarker::parse(source, parser).is_some_and(|marker| {
            list_markers
                .iter()
                .any(|list_marker| list_marker.is_match_for(&marker.item))
        })
    };

    let rest_line = rest.take_normalized_line().item;

    if rest.is_empty() || is_later_item(rest) || starts_delimited_block(&rest_line) {
        return Some(LeadingMetadata::DecoratesNothing {
            metadata,
            after: rest,
        });
    }

    let below_blank_lines = rest.discard_empty_lines();

    (rest_line.is_empty()
        && (below_blank_lines.is_empty()
            || blank_lines_end_item(rest, list_markers, parser)
            || is_later_item(below_blank_lines)))
    .then_some(LeadingMetadata::EndsItem { metadata, at: rest })
}

/// Reports whether every line from `source` up to `end` is a block title
/// (`.Title`) or an attribute entry.
fn is_all_titles_and_attribute_entries(source: Span<'_>, end: Span<'_>) -> bool {
    let mut cursor = source;

    while cursor.byte_offset() < end.byte_offset() {
        let line = cursor.take_normalized_line();
        if block_title_text(line.item).is_none() && !Attribute::is_entry(cursor) {
            return false;
        }
        cursor = line.after;
    }

    true
}

/// Returns the source below a block attribute line or block anchor (and any
/// comment lines directly below that) that two or
/// more blank lines separate from the term of an outermost description list,
/// which has no text of its own. `below_term` begins with the rest of the
/// term's line.
///
/// Asciidoctor's `read_lines_for_list_item` takes the first line below those
/// blank lines as the term's text, whatever it is, so such a line doesn't end
/// the list as it otherwise would. Returns `None` if there is no such line, or
/// if it decorates a block of its own, such as a nested list, which the rest of
/// the item reads.
fn below_attribute_line_read_as_text<'src>(
    below_term: Span<'src>,
    marker: &ListItemMarker<'src>,
    parser: &mut Parser,
) -> Option<Span<'src>> {
    let blank_line = below_term.take_empty_line()?.after.take_empty_line()?;
    blank_line.after.take_empty_line()?;

    let source = blank_line.after.discard_empty_lines();
    let attribute_line = source.take_normalized_line();

    if !is_block_attribute_line(attribute_line.item.data())
        || leads_to_nested_list(source, parser, std::slice::from_ref(marker))
    {
        return None;
    }

    let has_block_style =
        BlockMetadata::parse(attribute_line.item, MetadataContext::ListItemText, parser)
            .item
            .attrlist
            .and_then(|attrlist| attrlist.block_style().map(is_styled_paragraph_style))
            .unwrap_or(false);

    let mut below = attribute_line.after;
    loop {
        let line = below.take_normalized_line();
        if !is_comment_line(line.item.data()) {
            break;
        }
        below = line.after;
    }

    (!has_block_style).then_some(below)
}

/// Reports whether `block` is a list whose last item, or the last item of the
/// last list nested in that, is a description list's term with nothing below
/// it.
fn ends_in_term_without_text(block: &Block<'_>) -> bool {
    let Block::List(list) = block else {
        return false;
    };

    let last_item = list.child_blocks().last().and_then(Block::as_list_item);

    last_item.is_some_and(|item| match item.blocks.last() {
        Some(last_block) => ends_in_term_without_text(last_block),
        None => !item.has_empty_principal_text,
    })
}

/// Reports whether the last line of `source` reads as a description list's term
/// with no text after it.
///
/// Asciidoctor's `read_lines_for_list_item` looks at each line on its own, so
/// this is so even if the line is part of a paragraph.
fn ends_in_term_line(source: Span<'_>, parser: &Parser) -> bool {
    let last_line = source.data().lines().next_back().unwrap_or_default();

    ListItemMarker::parse(Span::new(last_line), parser).is_some_and(|marker| {
        matches!(marker.item, ListItemMarker::DefinedTerm { .. })
            && marker.after.data().trim().is_empty()
    })
}

/// Reports whether `line` opens a delimited block (or a table).
pub(crate) fn starts_delimited_block(line: &Span<'_>) -> bool {
    RawDelimitedBlock::is_valid_delimiter(line)
        || CompoundDelimitedBlock::is_valid_delimiter(line)
        || TableBlock::is_table_delimiter(line)
}

/// Registers the ID of block metadata that decorates text that a list item
/// folds into its own text (see [`LeadingMetadata::FoldsText`]).
///
/// Asciidoctor registers it for the paragraph that it then folds away, so the
/// ID reaches the catalog, with its reference text, although nothing in the
/// output carries it. As for that paragraph, it is registered after any
/// inline anchor in the text.
fn register_folded_text_id<'src>(
    metadata: &BlockMetadata<'src>,
    anchor_reftext: Option<&AnchorReftext<'_>>,
    parser: &mut Parser,
    warnings: &mut Vec<Warning<'src>>,
) {
    let Some(id) = metadata
        .anchor
        .map(|anchor| anchor.data())
        .or_else(|| metadata.attrlist.as_ref().and_then(Attrlist::id))
    else {
        return;
    };

    let attribute_reftext = metadata
        .attrlist
        .as_ref()
        .and_then(|attrlist| attrlist.named_attribute("reftext"))
        .map(|reftext| reftext.value());

    let reftext = AnchorReftext::last_explicit(attribute_reftext, anchor_reftext)
        .map(|reftext| apply_reftext_subs(reftext, metadata.source, parser));

    if parser
        .register_ref(id, reftext.as_deref(), RefType::Anchor)
        .is_err()
    {
        warnings.push(Warning::new(
            metadata.source,
            WarningKind::DuplicateId { id: id.to_string() },
        ));
    }
}

/// Reports whether `source` begins with one or more blank lines that end the
/// list item read so far: that is, whether the blank lines are followed by a
/// line that is neither indented nor the start of a list item, or by a callout
/// list item that does not continue the outermost of the `list_markers`.
///
/// This is the test that Asciidoctor's `read_lines_for_list_item` makes after a
/// blank line. Whether any other list item that follows is nested in the item
/// or ends it is left to the caller.
///
/// A list continuation (`+`) below the blank lines continues an item that no
/// other item contains, as Asciidoctor reads it. Below an item nested in
/// another, it ends that item, so that it attaches what follows it to an
/// ancestor item instead.
fn blank_lines_end_item<'src>(
    source: Span<'src>,
    list_markers: &[ListItemMarker<'src>],
    parser: &Parser,
) -> bool {
    let after_blanks = source.discard_empty_lines();

    after_blanks.byte_offset() != source.byte_offset()
        && !after_blanks.is_empty()
        && !after_blanks.starts_with(' ')
        && !after_blanks.starts_with('\t')
        && !(list_markers.len() == 1 && after_blanks.take_normalized_line().item.data() == "+")
        && (ListItemMarker::parse(after_blanks, parser).is_none()
            || starts_unnested_callout_list(after_blanks, list_markers, parser))
}

/// Returns `true` if `source` begins with a callout list item that does not
/// continue the outermost list, whose marker is the first of `list_markers`.
///
/// The outermost item reads its lines before any item nested in it does, so
/// below a blank line, such an item ends every list, even if one nested in the
/// outermost list is a callout list.
fn starts_unnested_callout_list<'src>(
    source: Span<'src>,
    list_markers: &[ListItemMarker<'src>],
    parser: &Parser,
) -> bool {
    ListItemMarker::parse(source, parser).is_some_and(|new_item_marker| {
        matches!(new_item_marker.item, ListItemMarker::Callout(_))
            && !matches!(list_markers.first(), Some(ListItemMarker::Callout(_)))
    })
}

/// Returns `true` if an item of an outermost description list (`marker`) keeps
/// the blank-separated block `metadata` that follows its content, rather than
/// ending the list there.
///
/// Asciidoctor reads attribute and anchor lines below a description-list item
/// as part of that item when the line after them starts a list that is not a
/// sibling of the item. A block title is not kept this way.
fn description_list_keeps_metadata<'src>(
    marker: &ListItemMarker<'src>,
    metadata: &BlockMetadata<'src>,
    parser: &mut Parser,
) -> bool {
    matches!(marker, ListItemMarker::DefinedTerm { .. })
        && metadata.title_source.is_none()
        && ListItemMarker::parse(
            skip_attribute_lines(metadata.block_start.discard_empty_lines()),
            parser,
        )
        .is_some_and(|new_item_marker| !marker.is_match_for(&new_item_marker.item))
}

impl<'src> IsBlockSealed<'src> for ListItem<'src> {}

impl<'src> ListItem<'src> {
    /// Returns the term of a description-list item.
    pub(crate) fn term(&self) -> Option<&Content<'src>> {
        self.marker.term()
    }

    pub(crate) fn content_mut(&mut self) -> Option<&mut Content<'src>> {
        // A description-list item's resolvable content is its term.
        self.marker.term_mut()
    }

    pub(crate) fn child_blocks_mut(&mut self) -> &mut [Block<'src>] {
        &mut self.blocks
    }
}

impl<'src> IsBlock<'src> for ListItem<'src> {
    fn content_model(&self) -> ContentModel {
        ContentModel::Compound
    }

    fn raw_context(&self) -> CowStr<'src> {
        "list_item".into()
    }

    fn title_source(&self) -> Option<Span<'src>> {
        None
    }

    fn title(&self) -> Option<&str> {
        None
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
}

impl<'src> HasSpan<'src> for ListItem<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

impl std::fmt::Debug for ListItem<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListItem")
            .field("marker", &self.marker)
            .field("blocks", &DebugSliceReference(&self.blocks))
            .field("source", &self.source)
            .field("anchor", &self.meta.anchor())
            .field("anchor_reftext", &self.meta.anchor_reftext())
            .field("attrlist", &self.meta.attrlist())
            .field("checkbox", &self.checkbox)
            .field("has_empty_principal_text", &self.has_empty_principal_text)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use crate::{
        blocks::{
            ContentModel,
            metadata::{BlockMetadata, MetadataContext},
        },
        span::MatchedItem,
        tests::prelude::*,
        warnings::Warning,
    };

    fn li_parse<'a>(source: &'a str) -> Option<MatchedItem<'a, crate::blocks::ListItem<'a>>> {
        let mut parser = crate::Parser::default();
        let mut warnings: Vec<Warning<'a>> = vec![];

        let metadata = BlockMetadata::parse(
            crate::Span::new(source),
            MetadataContext::Block,
            &mut parser,
        )
        .item;

        let result = crate::blocks::list_item::ListItem::parse(
            &metadata,
            &[],
            false,
            true,
            &mut parser,
            &mut warnings,
        );

        assert!(warnings.is_empty());

        result
    }

    #[test]
    fn blocks_hold_no_spare_capacity() {
        let li = li_parse("- blah").unwrap().item;
        assert_eq!(li.blocks.len(), 1);
        assert_eq!(li.blocks.capacity(), li.blocks.len());
    }

    #[test]
    fn hyphen() {
        assert!(li_parse("-xyz").is_none());
        assert!(li_parse("-- x").is_none());

        let li = li_parse("- blah").unwrap();

        assert_eq!(
            li.item,
            ListItem {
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
            }
        );

        assert_eq!(li.item.content_model(), ContentModel::Compound);
        assert_eq!(li.item.raw_context().as_ref(), "list_item");

        let mut li_blocks = li.item.child_blocks();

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

        assert!(li.item.title_source().is_none());
        assert!(li.item.title().is_none());
        assert!(li.item.anchor().is_none());
        assert!(li.item.anchor_reftext().is_none());
        assert!(li.item.attrlist().is_none());

        assert_eq!(
            li.item.span(),
            Span {
                data: "- blah",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert_eq!(
            li.after,
            Span {
                data: "",
                line: 1,
                col: 7,
                offset: 6,
            }
        );

        assert_eq!(
            format!("{:#?}", li.item),
            "ListItem {\n    marker: ListItemMarker::Hyphen(\n        Span {\n            data: \"-\",\n            line: 1,\n            col: 1,\n            offset: 0,\n        },\n    ),\n    blocks: &[\n        Block::Simple(\n            SimpleBlock {\n                content: Content {\n                    original: Span {\n                        data: \"blah\",\n                        line: 1,\n                        col: 3,\n                        offset: 2,\n                    },\n                    rendered: \"blah\",\n                },\n                source: Span {\n                    data: \"blah\",\n                    line: 1,\n                    col: 3,\n                    offset: 2,\n                },\n                style: SimpleBlockStyle::Paragraph,\n                title_source: None,\n                title: None,\n                caption: None,\n                number: None,\n                anchor: None,\n                anchor_reftext: None,\n                attrlist: None,\n            },\n        ),\n    ],\n    source: Span {\n        data: \"- blah\",\n        line: 1,\n        col: 1,\n        offset: 0,\n    },\n    anchor: None,\n    anchor_reftext: None,\n    attrlist: None,\n    checkbox: None,\n    has_empty_principal_text: false,\n}"
        );
    }

    #[test]
    fn non_description_list_marker_with_no_content() {
        // A non-description-list marker with no content after it returns None.
        assert!(li_parse("* ").is_none());
    }

    #[test]
    fn asterisks() {
        assert!(li_parse("*").is_none());
        assert!(li_parse("*xyz").is_none());
        assert!(li_parse("*- xyz").is_none());

        let li = li_parse("* blah").unwrap();

        assert_eq!(
            li.item,
            ListItem {
                marker: ListItemMarker::Asterisks(Span {
                    data: "*",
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
                    data: "* blah",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                anchor: None,
                anchor_reftext: None,
                attrlist: None,
            }
        );

        assert_eq!(
            li.item.span(),
            Span {
                data: "* blah",
                line: 1,
                col: 1,
                offset: 0,
            }
        );

        assert_eq!(
            li.after,
            Span {
                data: "",
                line: 1,
                col: 7,
                offset: 6,
            }
        );
    }
}
