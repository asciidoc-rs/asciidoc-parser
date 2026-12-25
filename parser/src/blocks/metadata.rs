use std::ops::{RangeFrom, RangeTo};

use crate::{
    Parser, Span,
    attributes::{Attrlist, BlockAttributeLines},
    blocks::{CompoundDelimitedBlock, ListItemMarker, RawDelimitedBlock},
    content::{Content, SubstitutionGroup, substitute_attributes_in_reftext},
    document::Attribute,
    internal::chars::is_word_char,
    parser::{CAPTION_NUMBERS, LookAheadCheckpoint, TitleReplay, TitleTiming},
    span::MatchedItem,
    strings::CowStr,
    warnings::{MatchAndWarnings, Warning, WarningKind},
};

/// `BlockMetadata` represents the common elements that can precede any block
/// type (such as title and attribute list). It is used internally to track
/// those values before the specific block type is fully formed.
/// What a block's first line directly follows on its source line (see
/// [`BlockMetadata::follows_marker`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FollowsMarker {
    /// Nothing: the block begins a source line (or a table cell).
    Nothing,

    /// A list item marker. Lines after the first are the item's wrapped text,
    /// which loses the indent those lines share.
    ListMarker {
        /// Whether an inline anchor that leads the text is cataloged, as
        /// Asciidoctor catalogs one that leads an outline, ordered or callout
        /// list item's text, but not a checklist item's, a bibliography
        /// entry's or a description-list item's (see
        /// [`CatalogedAnchors::ListItemText`]).
        ///
        /// [`CatalogedAnchors::ListItemText`]: crate::content::inline_builder::CatalogedAnchors::ListItemText
        catalogs_leading_anchor: bool,
    },

    /// An admonition label (`NOTE:` and the like). The paragraph's later lines
    /// keep their indent, as Asciidoctor reads them unchanged.
    AdmonitionLabel,
}

#[derive(Debug)]
pub(crate) struct BlockMetadata<'src> {
    /// The block's raw title, if any.
    pub(crate) title_source: Option<Span<'src>>,

    /// The block's title, if any, retained as a [`Content`] so a
    /// cross-reference embedded in the title can be resolved once the
    /// catalog is complete (by the document-order title pass). Its rendered
    /// text is the block's title string.
    pub(crate) title: Option<Content<'src>>,

    /// The text that [`title`](Self::title) comes from, if the title was
    /// carried here past a section heading.
    pub(crate) carried_title: Option<CarriedTitle>,

    /// The parser's state before the title was substituted, if the title may
    /// read differently once the block is parsed. There are two such cases:
    ///
    /// * The title refers to a caption number (`{example-number}`). Asciidoctor
    ///   assigns a block's number before it converts the title, so a title can
    ///   refer to the block's own number.
    /// * The block has an ID and the title has a `{` in it. Asciidoctor
    ///   converts such a title right after it parses the block, so the title
    ///   sees the attribute entries inside the block.
    ///
    /// [`Block`](crate::blocks::Block) then substitutes the title once more,
    /// with [`substitute_title`](Self::substitute_title). This state makes sure
    /// that nothing else inside the block affects the title.
    pub(crate) title_replay: Option<TitleReplay>,

    /// The parser's state before the title was substituted, if the block below
    /// looks like a section heading. A section hands its title on to the block
    /// below it unsubstituted, so it undoes what substituting it here did.
    pub(crate) title_checkpoint: Option<LookAheadCheckpoint>,

    /// The block's anchor, if any. The span does not include the opening or
    /// closing square brace pair, nor reftext if it exists.
    pub(crate) anchor: Option<Span<'src>>,

    /// The block anchor's reftext, if any. The span covers the portion from
    /// just after the first comma to just inside the closing square brace
    /// pair, with any leading or trailing whitespace trimmed.
    pub(crate) anchor_reftext: Option<Span<'src>>,

    /// Whether the block anchor line that supplied
    /// [`anchor_reftext`](Self::anchor_reftext) comes after every attribute
    /// list line that sets a `reftext` attribute.
    ///
    /// Asciidoctor writes both forms into the same `reftext` attribute, so
    /// whichever line comes last wins. This keeps that order while
    /// `anchor_reftext` still reports the anchor's own text. It is `false`
    /// when there is no anchor reftext.
    pub(crate) anchor_reftext_is_last: bool,

    /// The block's attribute list, if any.
    pub(crate) attrlist: Option<Attrlist<'src>>,

    /// The first positional attribute in effect after the block's attribute
    /// lines, without any shorthand it holds: the value that Asciidoctor keeps
    /// at `attributes[1]`. It is the alt text of an image that has no `alt`.
    ///
    /// The merged [`attrlist`](Self::attrlist) does not say. It keeps a block
    /// style that a later line blanks out (`[Alt]` above `[,200]`), and drops
    /// a text with a space in it, which is no block style, when it merges that
    /// text with another line's.
    pub(crate) first_positional: Option<CowStr<'src>>,

    /// The source span as understood when the block metadata was first
    /// encountered. Does not necessarily end at the end of the block.
    pub(crate) source: Span<'src>,

    /// The source span after reading the optional title and attribute list.
    /// This is the beginning of content for the specific block type.
    pub(crate) block_start: Span<'src>,

    /// What, if anything, `block_start` directly follows on the same source
    /// line.
    ///
    /// Text that follows a list marker or admonition label is never a comment
    /// line, even if it begins with `//`. The column of `block_start` can't be
    /// used to detect this because the content of an AsciiDoc table cell can
    /// also start partway through a source line, and `//` does introduce a
    /// comment line there.
    pub(crate) follows_marker: FollowsMarker,

    /// Attribute entries (`:name: value`) found between the metadata lines and
    /// the block they decorate, in source order.
    ///
    /// Asciidoctor processes an attribute entry in that position and carries
    /// the metadata on to the next block. This is only collected by
    /// [`BlockMetadata::parse_with_attribute_entries`], which has already
    /// applied each entry to the parser by the time it returns.
    pub(crate) attribute_entries: Vec<Attribute<'src>>,
}

/// Whether [`BlockMetadata::parse_impl`] is looking ahead or parsing metadata
/// that is kept.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// A speculative look-ahead: see [`BlockMetadata::parse`].
    LookAhead,

    /// Metadata that is kept, treating attribute entries as given.
    Keep(AttributeEntries),
}

/// How [`BlockMetadata::parse_impl`] treats an attribute entry that follows
/// collected block metadata.
#[derive(Clone, Copy, PartialEq)]
enum AttributeEntries {
    /// Stop collecting metadata at the attribute entry, leaving it for normal
    /// block dispatch. This scan has no side effects on the parser.
    Stop,

    /// Apply the attribute entry to the parser and keep collecting metadata
    /// after it.
    Apply,
}

/// Describes where block metadata was found, which determines whether the
/// metadata can be carried across a comment to the block below it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum MetadataContext {
    /// The metadata isn't inside a list item.
    Block,

    /// The metadata is inside (or directly below) a list item.
    ListItem {
        /// Whether a list continuation (`+`) precedes the metadata.
        is_continuation: bool,

        /// Whether the item, or any item that contains it, belongs to a
        /// description list.
        in_description_list: bool,
    },

    /// The metadata that heads the lines below a list item's marker line, with
    /// only comment lines above it, which Asciidoctor reads as metadata of the
    /// item's own text (its `next_block` with `text_only`; see
    /// `ListItem::parse`).
    ///
    /// Only block anchors, attribute lists, and comment lines are metadata
    /// there; a `.Title` line or an attribute entry below them is the item's
    /// text. A blank line or a list continuation (`+`) between them is looked
    /// past, as Asciidoctor reads one there as a blank line. So the caller
    /// passes only lines that the item reads: either just the metadata lines,
    /// or those lines and the nested list that they decorate (see
    /// `scan_leading_metadata` in `list_item.rs`).
    ListItemText,
}

impl MetadataContext {
    /// Returns the context for metadata inside the innermost of the list items
    /// described by `markers`.
    pub(crate) fn list_item<'a, 'src: 'a>(
        markers: impl IntoIterator<Item = &'a ListItemMarker<'src>>,
        is_continuation: bool,
    ) -> Self {
        Self::ListItem {
            is_continuation,
            in_description_list: markers
                .into_iter()
                .any(|marker| matches!(marker, ListItemMarker::DefinedTerm { .. })),
        }
    }
}

/// A block title that is carried past a section heading to the first block
/// below it, as text yet to be substituted. See
/// [`Parser::pending_block_title`].
#[derive(Clone, Debug)]
pub(crate) enum CarriedTitle {
    /// The text of a `.Title` line, at byte `offset` of the document source.
    Line { text: String, offset: usize },

    /// The value of a `title=` attribute, and whether it is already
    /// substituted (see [`title_from_attribute`]).
    Attribute { value: String, is_substituted: bool },
}

impl<'src> BlockMetadata<'src> {
    /// Returns metadata without any content, for a block that begins at
    /// `source`.
    pub(crate) fn empty(source: Span<'src>) -> Self {
        Self {
            title_source: None,
            title: None,
            carried_title: None,
            title_replay: None,
            title_checkpoint: None,
            anchor: None,
            anchor_reftext: None,
            anchor_reftext_is_last: false,
            attrlist: None,
            first_positional: None,
            source,
            block_start: source,
            follows_marker: FollowsMarker::Nothing,
            attribute_entries: vec![],
        }
    }

    /// (For testing only) Parse the block metadata from a raw text constant.
    #[cfg(test)]
    pub(crate) fn new(data: &'src str) -> Self {
        let mut temp_parser = Parser::default();
        Self::parse_to_keep(Span::new(data), MetadataContext::Block, &mut temp_parser).item
    }

    /// Parse the title and attribute list for a block, if any, without
    /// changing the parser's state. This is for a speculative look-ahead (such
    /// as deciding whether a list item continues).
    ///
    /// Collection stops at an attribute entry, so this never changes the
    /// parser's attributes. The title is not substituted: a look-ahead only
    /// needs to know whether there is one, and substituting it could register
    /// a footnote or an image. Any other change from evaluating the attribute
    /// list (such as advancing a `{counter:…}`) is undone before returning, so
    /// that it happens only once, when the lines are parsed for real.
    ///
    /// The result is only good for that decision. To keep the metadata, parse
    /// it again with [`parse_to_keep`](Self::parse_to_keep).
    pub(crate) fn parse(
        source: Span<'src>,
        context: MetadataContext,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, Self> {
        let checkpoint = parser.look_ahead_checkpoint();
        let metadata = Self::parse_impl(source, context, Mode::LookAhead, parser);
        parser.roll_back_look_ahead(checkpoint);
        metadata
    }

    /// Parse the title and attribute list for a block, if any, as metadata that
    /// decorates nothing and is dropped.
    ///
    /// As in Asciidoctor, which evaluates an attribute list as it reads the
    /// line but substitutes a title only when it converts the block, evaluating
    /// the attribute list (such as advancing a `{counter:…}`) takes effect,
    /// but the title is not substituted. Like [`parse`](Self::parse),
    /// collection stops at an attribute entry.
    pub(crate) fn parse_to_drop(
        source: Span<'src>,
        context: MetadataContext,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, Self> {
        Self::parse_impl(source, context, Mode::LookAhead, parser)
    }

    /// Parse the title and attribute list for a block, if any, as metadata that
    /// is kept: the title is substituted, and evaluating the title and
    /// attribute list takes effect.
    ///
    /// Like [`parse`](Self::parse), collection stops at an attribute entry, so
    /// this never changes the parser's attributes.
    pub(crate) fn parse_to_keep(
        source: Span<'src>,
        context: MetadataContext,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, Self> {
        Self::parse_impl(source, context, Mode::Keep(AttributeEntries::Stop), parser)
    }

    /// Parse the title and attribute list for a block, if any, continuing past
    /// any attribute entry that follows already-collected metadata.
    ///
    /// Each such entry is applied to `parser` as it is read (so a later
    /// metadata line can refer to it) and recorded in
    /// [`attribute_entries`](Self::attribute_entries). The metadata then
    /// decorates the block that follows the entries, matching Asciidoctor.
    ///
    /// Because this changes the parser's attributes, call it only on the path
    /// that actually builds the block, never for a speculative look-ahead.
    pub(crate) fn parse_with_attribute_entries(
        source: Span<'src>,
        context: MetadataContext,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, Self> {
        Self::parse_impl(source, context, Mode::Keep(AttributeEntries::Apply), parser)
    }

    fn parse_impl(
        source: Span<'src>,
        context: MetadataContext,
        mode: Mode,
        parser: &mut Parser,
    ) -> MatchAndWarnings<'src, Self> {
        let mut warnings: Vec<Warning<'src>> = vec![];
        let source = source.discard_empty_lines();

        // Block metadata items (title, anchor, and attribute list) can appear
        // in any order. We loop through lines until we can't parse any
        // more metadata items.
        let mut title_source: Option<Span<'src>> = None;
        let mut anchor: Option<Span<'src>> = None;
        let mut reftext: Option<Span<'src>> = None;
        let mut reftext_is_last = false;
        let mut attrlist: Option<BlockAttributeLines<'src>> = None;
        let mut first_positional: Option<CowStr<'src>> = None;
        let mut attribute_entries: Vec<Attribute<'src>> = vec![];
        let mut block_start = source;

        loop {
            // Blank lines may separate one metadata line from the next, or from
            // the block, as Asciidoctor skips them after each one
            // (`parse_block_metadata_lines`). Inside a list item, a blank line
            // ends the item unless a list continuation attaches the metadata;
            // then a single blank line is skipped this way, while two or more
            // detach whatever follows (Asciidoctor's
            // `read_lines_for_list_item`), unless it is an indented line or a
            // list continuation. A further list continuation (`+`)
            // there is looked past as well, so the metadata still reaches the
            // block it attaches.
            match context {
                MetadataContext::Block => block_start = block_start.discard_empty_lines(),

                MetadataContext::ListItem {
                    is_continuation: true,
                    ..
                } if block_start.byte_offset() != source.byte_offset() => {
                    // A list continuation directly below another one is the
                    // text of the block (see `last_adjacent_continuation`).
                    if let Some(last) = last_adjacent_continuation(block_start) {
                        block_start = last;
                        break;
                    }

                    loop {
                        if let Some(blank) = block_start.take_empty_line() {
                            let below = blank.after.discard_empty_lines();

                            if !below.is_empty()
                                && (below.byte_offset() == blank.after.byte_offset()
                                    || below.starts_with([' ', '\t'])
                                    || below.take_normalized_line().item.data() == "+")
                            {
                                block_start = below;
                            }
                        }

                        let line = block_start.take_normalized_line();
                        if line.item.data() != "+" {
                            break;
                        }
                        block_start = line.after;
                    }
                }

                MetadataContext::ListItem { .. } => {}

                MetadataContext::ListItemText => loop {
                    block_start = block_start.discard_empty_lines();
                    let line = block_start.take_normalized_line();
                    if line.item.data() != "+" {
                        break;
                    }
                    block_start = line.after;
                },
            }

            let original_block_start = block_start;

            // Try to parse a title. A block title is a line introduced by a
            // single `.` marker followed by the title text. Per Asciidoctor's
            // `BlockTitleRx` (`^\.(\.?[^ \t.]…)$`), the title text may itself
            // begin with a single period as long as that period is not
            // followed by a space, tab, or another period — so `..gitignore`
            // is the block title `.gitignore`. As with anchors (below), the
            // last of several titles wins.
            let maybe_title = block_start.take_normalized_line();
            if !matches!(context, MetadataContext::ListItemText)
                && let Some(title) = block_title_text(maybe_title.item)
            {
                title_source = Some(title);
                block_start = maybe_title.after;
                continue;
            }

            // Try to parse a block anchor. Consecutive block anchors are
            // permitted and the last one wins (`[[bar]]` / `[[foo]]` → `foo`),
            // matching Asciidoctor, which simply overwrites the running `id`
            // (and its reftext) for each anchor line. There is deliberately no
            // `anchor.is_none()` guard: a later anchor overrides an earlier
            // one.
            let mut anchor_maw = parse_maybe_block_anchor(block_start);

            // Collect any warnings from the anchor parsing (e.g., empty
            // anchor).
            if !anchor_maw.warnings.is_empty() {
                warnings.append(&mut anchor_maw.warnings);
            }

            if let Some(mi) = anchor_maw.item {
                if let Some(anchor_content) = mi.item {
                    if let Some(comma_position) = anchor_content.position(|c| c == ',')
                        && comma_position < anchor_content.len() - 1
                    {
                        let anchor_span = anchor_content.slice_to(RangeTo {
                            end: comma_position,
                        });

                        let reftext_span = anchor_content
                            .slice_from(RangeFrom {
                                start: comma_position + 1,
                            })
                            .discard_whitespace()
                            .trim_trailing_whitespace();

                        // Validate anchor name.
                        if anchor_span.is_xml_name() {
                            anchor = Some(anchor_span);
                            reftext = Some(reftext_span);
                            reftext_is_last = true;
                            block_start = mi.after;
                        } else {
                            warnings.push(Warning::new(
                                anchor_span,
                                WarningKind::InvalidBlockAnchorName,
                            ));
                        }
                    } else {
                        // Validate anchor name.
                        if anchor_content.is_xml_name() {
                            // A later plain anchor (`[[foo]]`) replaces the
                            // ID but keeps any reftext of an earlier
                            // `[[bar,text]]`, as in Asciidoctor, which only
                            // sets the reftext when an anchor supplies one.
                            anchor = Some(anchor_content);
                            block_start = mi.after;
                        } else {
                            warnings.push(Warning::new(
                                anchor_content,
                                WarningKind::InvalidBlockAnchorName,
                            ));
                        }
                    }
                } else {
                    // An empty `[[]]` anchor names nothing. Consume the line so
                    // it is not emitted as a literal paragraph, but leave the
                    // running anchor untouched (matching Asciidoctor, which
                    // drops it). The empty-anchor warning was collected above.
                    block_start = mi.after;
                }

                // Comparing offsets rather than spans avoids comparing the
                // rest of the source text, which would make a long run of
                // lines cost quadratic time. Both spans are suffixes of the
                // same source, so the offsets differ exactly when the spans do.
                if block_start.byte_offset() != original_block_start.byte_offset() {
                    continue;
                }
            }

            // Try to parse an attribute list. A block may be preceded by more
            // than one attribute list line (optionally straddling the title);
            // Asciidoctor merges them into a single set of attributes, with a
            // later line winning on conflict and otherwise accumulating.
            if let Some(MatchAndWarnings {
                item:
                    MatchedItem {
                        item:
                            AttrlistLine {
                                attrlist: attrlist_item,
                                blank_positions,
                            },
                        after: new_block_start,
                    },
                warnings: mut attrlist_warnings,
            }) = parse_maybe_attrlist_line(block_start, parser)
            {
                if !attrlist_warnings.is_empty() {
                    warnings.append(&mut attrlist_warnings);
                }

                // The last metadata line to set the ID or the title wins, as in
                // Asciidoctor, so an ID (`[#two]`, `[id=two]`) or a `title=`
                // in this line replaces an anchor or a `.Title` line above it.
                // (An anchor or a `.Title` line below it wins in turn.)
                if attrlist_item.id().is_some() {
                    anchor = None;
                }

                if attrlist_item.named_attribute("title").is_some() {
                    title_source = None;
                }

                // Likewise for the reftext: a `reftext` attribute in this line
                // wins over an anchor's reftext above it, and an anchor's
                // reftext below it wins in turn.
                if attrlist_item.named_attribute("reftext").is_some() {
                    reftext_is_last = false;
                }

                if let Some(attr) = attrlist_item.nth_attribute(1) {
                    // An attribute with nothing but shorthand (`[#id]`) leaves
                    // the one above it in effect.
                    if let Some(text) = attr.without_shorthand() {
                        first_positional = Some(text);
                    }
                } else if blank_positions.contains(&1) {
                    // A blank first entry clears it. A line with no entries at
                    // all (`[]`) has no blank one.
                    first_positional = None;
                }

                match attrlist {
                    Some(ref mut existing) => {
                        existing.clear_positions(&blank_positions);
                        existing.push(attrlist_item);
                    }
                    None => attrlist = Some(BlockAttributeLines::new(attrlist_item)),
                }

                block_start = new_block_start;
                continue;
            }

            // Comments between metadata and the block that it decorates are
            // transparent: the metadata carries across them, as it does in
            // Asciidoctor. One that is skipped here becomes part of the
            // decorated block's source, like the metadata lines around it.
            //
            // This applies only once there is metadata to carry, so any other
            // comment is untouched.
            let has_metadata = title_source.is_some() || anchor.is_some() || attrlist.is_some();

            // A `[comment]` style makes a comment of whatever it decorates, so
            // the comment directly below it is the block that it decorates.
            let is_comment_style =
                attrlist.as_ref().and_then(BlockAttributeLines::block_style) == Some("comment");

            if has_metadata
                && !is_comment_style
                && let Some(after_comments) = skip_comments(
                    block_start,
                    context,
                    anchor.is_some() || attrlist.is_some(),
                    parser,
                )
            {
                block_start = after_comments;
                continue;
            }

            // An attribute entry between collected metadata and its block is
            // processed in place, and the metadata carries on past it to the
            // block that follows (as Asciidoctor does). The entry is recorded
            // so the caller can still emit it as a `Block::DocumentAttribute`.
            //
            // Blank lines may separate the metadata from the entry, except
            // inside a list item, where a blank line ends the item's
            // attached content.
            if mode == Mode::Keep(AttributeEntries::Apply) && has_metadata {
                let entry_start = match context {
                    MetadataContext::Block => block_start.discard_empty_lines(),
                    MetadataContext::ListItem { .. } | MetadataContext::ListItemText => block_start,
                };

                if let Some(entry) = parse_attribute_entry(entry_start, parser) {
                    parser.set_attribute_from_body(&entry.item, &mut warnings);
                    attribute_entries.push(entry.item);
                    block_start = entry.after;
                    continue;
                }
            }

            // No more metadata items found.
            break;
        }

        let mut metadata = Self {
            title_source,
            title: None,
            carried_title: None,
            title_replay: None,
            title_checkpoint: None,
            anchor,
            anchor_reftext: reftext,
            anchor_reftext_is_last: reftext_is_last,
            attrlist: attrlist.map(BlockAttributeLines::finish),
            first_positional,
            source,
            block_start,
            follows_marker: FollowsMarker::Nothing,
            attribute_entries,
        };

        if mode == Mode::LookAhead {
            // A look-ahead only asks whether there is a title, so it is left
            // unsubstituted (see `BlockMetadata::parse`).
            metadata.title = metadata.title_source.map(Content::from_span).or_else(|| {
                metadata
                    .attrlist
                    .as_ref()
                    .and_then(Attrlist::title_attribute)
                    .map(|(value, _)| title_from_attribute(value, true, source, parser))
            });
        } else {
            metadata.convert_title(parser);
        }

        MatchAndWarnings {
            item: metadata,
            warnings,
        }
    }

    /// Takes over a title that was carried here past a section heading.
    pub(crate) fn claim_title(&mut self, title: CarriedTitle, parser: &mut Parser) {
        self.carried_title = Some(title);
        self.convert_title(parser);
    }

    /// Returns the block's title in the form in which a section heading hands
    /// it on to the block below.
    pub(crate) fn title_to_carry(&self) -> Option<CarriedTitle> {
        if let Some(carried) = &self.carried_title {
            return Some(carried.clone());
        }

        if let Some(source) = self.title_source {
            return Some(CarriedTitle::Line {
                text: source.data().to_owned(),
                offset: source.byte_offset(),
            });
        }

        self.attrlist
            .as_ref()
            .and_then(Attrlist::title_attribute)
            .map(|(value, is_substituted)| CarriedTitle::Attribute {
                value: value.to_owned(),
                is_substituted,
            })
    }

    /// Substitutes the block's title, if it has one, and records what
    /// substituting it again, or undoing that, takes.
    fn convert_title(&mut self, parser: &mut Parser) {
        if self.carried_title.is_none()
            && self.title_source.is_none()
            && self
                .attrlist
                .as_ref()
                .and_then(Attrlist::title_attribute)
                .is_none()
        {
            return;
        }

        if self.block_start.starts_with(['=', '#']) {
            self.title_checkpoint = Some(parser.look_ahead_checkpoint());
        }

        let mut replay = (self.title_is_converted_with_block()
            || self.title_text().is_some_and(refers_to_caption_number))
        .then(|| parser.title_replay());

        self.title = self.substitute_title(parser);

        if let Some(replay) = &mut replay {
            parser.end_title(replay);
        }

        self.title_replay = replay;
    }

    /// Returns the text of the `.Title` line that gives the block its title, if
    /// one does.
    fn title_text(&self) -> Option<&str> {
        match &self.carried_title {
            Some(CarriedTitle::Line { text, .. }) => Some(text),
            Some(CarriedTitle::Attribute { .. }) => None,
            None => self.title_source.as_ref().map(Span::data),
        }
    }

    /// Whether Asciidoctor converts the block's title as soon as it has parsed
    /// the block, to resolve the attribute references in it: if the block has
    /// an ID and there is a `{` in the title (`Parser.next_block`).
    pub(crate) fn title_is_converted_with_block(&self) -> bool {
        self.title_text().is_some_and(|text| text.contains('{'))
            && (self.anchor.is_some()
                || self
                    .attrlist
                    .as_ref()
                    .is_some_and(|list| list.id().is_some()))
    }

    /// Substitutes the block's title, if it has one, with the parser's current
    /// state.
    ///
    /// A `.Title` line takes precedence. Failing that, a `title=` attribute in
    /// the block's attribute list supplies the title, as the two are equivalent
    /// in Asciidoctor. Either way the title registers none of its inline ids,
    /// since Asciidoctor never scans a block title for an anchor (see
    /// `SubstitutionGroup::apply_without_ids`).
    pub(crate) fn substitute_title(&self, parser: &mut Parser) -> Option<Content<'src>> {
        let timing = if self.title_is_converted_with_block() {
            TitleTiming::Parse
        } else {
            TitleTiming::Body
        };

        match &self.carried_title {
            Some(CarriedTitle::Line { text, offset }) => {
                let warnings_len = parser.substitution_warnings_len();
                let title = substitute_title_line(Span::new(text), timing, parser);
                parser.move_substitution_warnings_since(warnings_len, *offset);

                Some(title.into_owned(self.block_start))
            }

            Some(CarriedTitle::Attribute {
                value,
                is_substituted,
            }) => Some(title_from_attribute(
                value,
                *is_substituted,
                self.block_start,
                parser,
            )),

            None => match self.title_source {
                Some(source) => Some(substitute_title_line(source, timing, parser)),
                None => self
                    .attrlist
                    .as_ref()
                    .and_then(Attrlist::title_attribute)
                    .map(|(value, is_substituted)| {
                        title_from_attribute(value, is_substituted, self.source, parser)
                    }),
            },
        }
    }

    /// Resolves the attribute references in the block anchor's reftext, if
    /// any, against the attributes in effect now.
    ///
    /// Call this where the anchor appears, before the block's body is parsed:
    /// a compound block's body (or a list's items) can redefine those
    /// attributes. This matches how the anchor ID and a `reftext=` attribute
    /// (both substituted when the attribute list is parsed) are handled.
    pub(crate) fn resolve_anchor_reftext(&self, parser: &Parser) -> Option<AnchorReftext<'src>> {
        self.anchor_reftext.map(|span| AnchorReftext {
            text: substitute_attributes_in_reftext(span, parser),
            is_last: self.anchor_reftext_is_last,
        })
    }

    /// Returns the block's rendered title text, if any.
    #[cfg(test)]
    pub(crate) fn title_str(&self) -> Option<&str> {
        self.title.as_ref().map(Content::rendered_str)
    }

    /// Return `true` if title, anchor, and attrlist are all empty.
    pub(crate) fn is_empty(&self) -> bool {
        self.title.is_none() && self.anchor.is_none() && self.attrlist.is_none()
    }

    /// Return `true` if this block metadata has either the `discrete` or
    /// `float` block style.
    ///
    /// When used in the context of a section heading, this indicates that the
    /// heading should not mark the start of a new section.
    pub(crate) fn is_discrete(&self) -> bool {
        if let Some(ref attrlist) = self.attrlist
            && let Some(block_style) = attrlist.block_style()
        {
            block_style == "discrete" || block_style == "float"
        } else {
            false
        }
    }
}

/// A block anchor's reftext (`[[id,reftext]]`) with its attribute references
/// resolved, as [`BlockMetadata::resolve_anchor_reftext`] returns it.
#[derive(Debug)]
pub(crate) struct AnchorReftext<'src> {
    /// The reftext, with its attribute references resolved.
    pub(crate) text: CowStr<'src>,

    /// Whether the anchor line comes after every attribute list line that sets
    /// a `reftext` attribute (see [`BlockMetadata::anchor_reftext_is_last`]).
    is_last: bool,
}

impl<'src> AnchorReftext<'src> {
    /// Chooses between a block's `reftext` attribute and its anchor's
    /// reftext, either of which may be absent: whichever metadata line comes
    /// last wins, as Asciidoctor writes both into the same `reftext`
    /// attribute.
    pub(crate) fn last_explicit<'a>(
        attribute: Option<&'a str>,
        anchor: Option<&'a Self>,
    ) -> Option<&'a str> {
        match anchor {
            Some(anchor) if anchor.is_last => Some(anchor.text.as_ref()),
            _ => attribute.or(anchor.map(|anchor| anchor.text.as_ref())),
        }
    }
}

/// Substitutes the text of a `.Title` line.
fn substitute_title_line<'a>(
    source: Span<'a>,
    timing: TitleTiming,
    parser: &mut Parser,
) -> Content<'a> {
    let mut title = Content::from_span(source);
    parser.with_title_timing(timing, |parser| {
        SubstitutionGroup::Normal.apply_without_ids(&mut title, parser, None);
    });
    title
}

/// Returns `true` if `title` refers to an attribute that holds the number of
/// the latest captioned block of some context.
fn refers_to_caption_number(title: &str) -> bool {
    CAPTION_NUMBERS
        .iter()
        .any(|name| title.contains(&format!("{{{name}}}")))
}

/// Builds a block title from the value of a `title=` attribute, anchored at
/// `anchor`.
///
/// A single-quoted `title=` value in a block attribute list already had the
/// normal substitution group applied when the attribute list was parsed
/// (`value_is_substituted`); substituting it again would double-escape special
/// characters (and re-process inline markup), so it is used verbatim. Any other
/// value receives the title (normal) substitutions now, matching a `.Title`
/// line. (Attribute references in the value were resolved when the attribute
/// list was parsed, so they are not re-evaluated here.)
///
/// The rendered text is anchored at `anchor`, the block's source, rather than
/// at the attribute value, which is borrowed from its attribute list: any
/// cross-reference in it is rendered to its fallback here and not re-resolved
/// later.
pub(crate) fn title_from_attribute<'src>(
    value: &str,
    value_is_substituted: bool,
    anchor: Span<'src>,
    parser: &Parser,
) -> Content<'src> {
    let rendered = if value_is_substituted {
        value.to_string()
    } else {
        // A block title registers none of its inline ids (see
        // `SubstitutionGroup::apply_without_ids`).
        let mut content = Content::from_span(Span::new(value));
        SubstitutionGroup::Normal.apply_without_ids(&mut content, parser, None);
        content.rendered.into_string()
    };

    Content::from_filtered(anchor, rendered)
}

/// Looks past a run of comment lines (`//`) and comment blocks (`////`) to the
/// block below them. On success, returns the source span at that block (or at
/// further metadata or an attribute entry before it), so that the metadata
/// collected so far attaches to that block rather than to the comment.
///
/// An attribute entry is looked past like further metadata, since Asciidoctor
/// carries metadata across one (see
/// [`BlockMetadata::parse_with_attribute_entries`]). Only its syntax is
/// checked, so this has no side effects. A speculative
/// [`BlockMetadata::parse`] still stops at the entry once past the comments.
///
/// `has_attribute_line` is true if that metadata includes an anchor or an
/// attribute list.
///
/// The comments are looked past even if no block follows them (nothing does,
/// or only further metadata and attribute entries), so that the metadata
/// dangles and is dropped with them, as Asciidoctor reads the comments as
/// metadata lines.
///
/// Returns `None`, which leaves the comment in place as a block of its own that
/// owns the metadata, if there is no comment, or if, within a list item,
/// Asciidoctor wouldn't attach the block below the comment to that item. The
/// comment uses up any list continuation above it. So, as for a block that has
/// no continuation, a blank line detaches anything but another list, and a
/// delimited block is always detached.
fn skip_comments<'src>(
    source: Span<'src>,
    context: MetadataContext,
    has_attribute_line: bool,
    parser: &Parser,
) -> Option<Span<'src>> {
    // A comment, unlike a blank line, separates an attribute line from the rest
    // of a description list.
    if let MetadataContext::ListItem {
        is_continuation: false,
        in_description_list: true,
    } = context
        && has_attribute_line
    {
        return None;
    }

    // Within a list item, a blank line between the metadata and the comment
    // ends the item there, unless another list follows it (the list item
    // parser decides which). A list continuation's single blank line has
    // already been skipped (see the top of `parse_impl`).
    if matches!(context, MetadataContext::ListItem { .. }) && source.take_empty_line().is_some() {
        return None;
    }

    let mut cursor = source;
    let mut skipped_any = false;
    let mut skipped_blank_line = false;

    let first_line_below = loop {
        let probe = cursor.discard_empty_lines();
        if probe.is_empty() {
            // Metadata above nothing but comments dangles, and it is dropped
            // along with them (as Asciidoctor reads the comments as metadata
            // lines). Within a list item, the item's lines end there; at the
            // end of the metadata that heads a list item's text, so do the
            // metadata lines that its caller passes.
            return skipped_any.then_some(probe);
        }

        // Compare offsets rather than spans (here and below). Comparing spans
        // compares the rest of the source text, which makes a long run of
        // lines cost quadratic time.
        skipped_blank_line |= skipped_any && probe.byte_offset() != cursor.byte_offset();

        let line = probe.take_normalized_line();
        let data = line.item.data();

        // A comment block (`////`, or a longer run of slashes) is consumed
        // through its matching closing delimiter — or to end of input if it is
        // never closed, matching Asciidoctor's `read_lines_until terminator`.
        if data.len() >= 4 && data.chars().all(|c| c == '/') {
            // Like any delimited block, it ends a list item that it isn't
            // attached to.
            if let MetadataContext::ListItem {
                is_continuation: false,
                ..
            } = context
            {
                return None;
            }

            let mut next = line.after;
            while !next.is_empty() {
                let inner = next.take_normalized_line();
                next = inner.after;
                if inner.item.data() == data {
                    break;
                }
            }
            cursor = next;
            skipped_any = true;
            continue;
        }

        // A comment line begins with `//` but is not the `///` (or longer) run
        // that opens neither a comment line nor a valid comment block.
        if data.starts_with("//") && !data.starts_with("///") {
            cursor = line.after;
            skipped_any = true;
            continue;
        }

        // A non-comment line ends the run.
        break probe;
    };

    if !skipped_any {
        return None;
    }

    // Look past any further metadata and attribute entries to the block
    // itself. If another comment follows instead, it is subject to this same
    // check in its own right.
    let mut block = first_line_below;

    let block_line = loop {
        let line = block.take_normalized_line();

        let after = if block_title_text(line.item).is_some()
            || (line.item.starts_with('[') && line.item.ends_with(']'))
        {
            line.after
        } else if let Some(after_entry) = Attribute::skip_entry(block) {
            after_entry
        } else {
            break line.item;
        };

        block = after.discard_empty_lines();
        skipped_blank_line |= block.byte_offset() != after.byte_offset();
    };

    if block.is_empty() {
        return Some(first_line_below);
    }

    if matches!(context, MetadataContext::ListItem { .. }) {
        let is_detached = if skipped_blank_line {
            ListItemMarker::parse(block, parser).is_none()
        } else {
            // A further list continuation attaches a block of its own, unless
            // the metadata itself was attached by one: then the metadata
            // carries across it (see the top of `parse_impl`).
            (block_line.data() == "+"
                && !matches!(
                    context,
                    MetadataContext::ListItem {
                        is_continuation: true,
                        ..
                    }
                ))
                || RawDelimitedBlock::is_valid_delimiter(&block_line)
                || CompoundDelimitedBlock::is_valid_delimiter(&block_line)
        };

        if is_detached {
            return None;
        }
    }

    Some(first_line_below)
}

/// Returns the last line of the run of two or more list continuations (`+`)
/// that begins at `source`, if there is one.
///
/// Asciidoctor's `read_lines_for_list_item` folds the ones below the first into
/// one, which is a line of text.
pub(crate) fn last_adjacent_continuation(source: Span<'_>) -> Option<Span<'_>> {
    let mut last = None;
    let mut line = source.take_normalized_line();

    while line.item.data() == "+" {
        let below = line.after;
        line = below.take_normalized_line();

        if line.item.data() == "+" {
            last = Some(below);
        }
    }

    last
}

/// Parse an attribute entry (`:name: value`) at the start of `source`, if
/// there is one.
///
/// This applies the same first-line test as the attribute-entry dispatch in
/// `Block::parse_internal_inner`, so the two agree on what an entry is.
fn parse_attribute_entry<'src>(
    source: Span<'src>,
    parser: &Parser,
) -> Option<MatchedItem<'src, Attribute<'src>>> {
    let first_line = source.take_line().item.discard_whitespace();
    if !first_line.starts_with(':') || !(first_line.ends_with(':') || first_line.contains(": ")) {
        return None;
    }

    Attribute::parse(source, parser)
}

/// Determine whether `line` is a block title — a line introduced by a single
/// `.` marker — and, if so, return the span of the title text that follows the
/// marker.
///
/// Mirrors Asciidoctor's `BlockTitleRx` (`^\.(\.?[^ \t.]…)$`): the marker `.`
/// must be followed by title text whose first character may itself be a single
/// `.`, provided that period is not followed by a space, tab, or a further `.`.
/// So `.Title` yields `Title` and `..gitignore` yields `.gitignore`, while a
/// leading `. ` (dot then space) or `..` alone is not a title.
pub(crate) fn block_title_text(line: Span<'_>) -> Option<Span<'_>> {
    if !line.starts_with('.') {
        return None;
    }

    // Drop the leading `.` marker; what remains is the candidate title text.
    let title = line.discard(1);

    // Skip the title's own optional leading period, then require a character
    // that is not a space, tab, or period.
    let rest = title.data();
    let after_optional_period = rest.strip_prefix('.').unwrap_or(rest);
    match after_optional_period.chars().next() {
        Some(c) if c != ' ' && c != '\t' && c != '.' => Some(title),
        _ => None,
    }
}

fn parse_maybe_block_anchor(
    source: Span<'_>,
) -> MatchAndWarnings<'_, Option<MatchedItem<'_, Option<Span<'_>>>>> {
    if !source.starts_with("[[") {
        return MatchAndWarnings {
            item: None,
            warnings: vec![],
        };
    }

    let MatchedItem {
        item: line,
        after: block_start,
    } = source.take_normalized_line();

    if !line.ends_with("]]") {
        return MatchAndWarnings {
            item: None,
            warnings: vec![],
        };
    }

    // Drop opening and closing brace pairs now that we know they are there.
    let anchor_src = line.slice(2..line.len() - 2);
    if anchor_src.is_empty() {
        // An empty `[[]]` anchor is still a recognized (if do-nothing) anchor
        // line: it names nothing, so the caller consumes it — setting no anchor
        // — rather than leaving it to render as a literal paragraph (matching
        // Asciidoctor, which drops it). The `None` payload signals the empty
        // form, and the warning notes that the anchor name was empty.
        return MatchAndWarnings {
            item: Some(MatchedItem {
                item: None,
                after: block_start,
            }),
            warnings: vec![Warning::new(anchor_src, WarningKind::EmptyBlockAnchorName)],
        };
    }

    MatchAndWarnings {
        item: Some(MatchedItem {
            item: Some(anchor_src),
            after: block_start,
        }),
        warnings: vec![],
    }
}

/// Reports whether `body`, the text between the brackets of a block attribute
/// line, can be a block attribute list: it is empty or starts with a word
/// character or one of `.#%{,"'`.
///
/// This is the second-character class of Asciidoctor's `BlockAttributeListRx`
/// and of the attribute-list branch of `BlockAttributeLineRx`:
///
/// ```text
/// ^\[(|[#{CC_WORD}.#%{,"']#{CC_ANY}*)\]$
/// ```
///
/// So `[` (a line that starts with `[[`, which is block metadata only as a
/// block anchor), a space, `-`, `<`, `!`, or `*` cannot start one.
pub(crate) fn is_block_attrlist_body(body: &str) -> bool {
    body.chars()
        .next()
        .is_none_or(|c| is_word_char(c) || matches!(c, '.' | '#' | '%' | '{' | ',' | '"' | '\''))
}

/// A block attribute line.
struct AttrlistLine<'src> {
    attrlist: Attrlist<'src>,

    /// The positions that the line leaves blank (see
    /// [`Attrlist::parse_block_line`]).
    blank_positions: Vec<usize>,
}

fn parse_maybe_attrlist_line<'src>(
    source: Span<'src>,
    parser: &Parser,
) -> Option<MatchAndWarnings<'src, MatchedItem<'src, AttrlistLine<'src>>>> {
    let first_char = source.chars().next()?;
    if first_char != '[' {
        return None;
    }

    let MatchedItem {
        item: line,
        after: block_start,
    } = source.take_normalized_line();

    if !line.ends_with(']') {
        return None;
    }

    // Drop opening and closing braces now that we know they are there.
    let attrlist_src = line.slice(1..line.len() - 1);

    // A line that starts with `[[` is block metadata only as a whole-line
    // block anchor, which `parse_maybe_block_anchor` has already tried, so
    // anything else, such as an inline anchor at the start of paragraph text
    // (`[[id]]text[x]`), is not metadata. Nor is a line such as `[-x]` or
    // `[ x]`, whose contents cannot start an attribute list.
    if !is_block_attrlist_body(attrlist_src.data()) {
        return None;
    }

    let (
        MatchAndWarnings {
            item:
                MatchedItem {
                    item: attrlist,
                    after: _,
                },
            warnings,
        },
        blank_positions,
    ) = Attrlist::parse_block_line(attrlist_src, parser);

    Some(MatchAndWarnings {
        item: MatchedItem {
            item: AttrlistLine {
                attrlist,
                blank_positions,
            },
            after: block_start,
        },
        warnings,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::tests::prelude::*;

    #[test]
    fn metadata_order_title_anchor_attrlist() {
        let input = ".My Title\n[[my-anchor]]\n[role=\"example\"]\nContent\n";
        let metadata = super::BlockMetadata::new(input);

        assert_eq!(metadata.title_str(), Some("My Title"));
        assert_eq!(
            metadata.anchor.unwrap(),
            Span {
                data: "my-anchor",
                line: 2,
                col: 3,
                offset: 12,
            }
        );
        assert!(metadata.attrlist.is_some());
    }

    #[test]
    fn metadata_order_anchor_title_attrlist() {
        let input = "[[another-anchor]]\n.Another Title\n[role=\"sidebar\"]\nContent\n";
        let metadata = super::BlockMetadata::new(input);

        assert_eq!(metadata.title_str(), Some("Another Title"));
        assert_eq!(
            metadata.anchor.unwrap(),
            Span {
                data: "another-anchor",
                line: 1,
                col: 3,
                offset: 2,
            }
        );
        assert!(metadata.attrlist.is_some());
    }

    #[test]
    fn metadata_order_attrlist_title_anchor() {
        let input = "[role=\"note\"]\n.Third Title\n[[third-anchor]]\nContent\n";
        let metadata = super::BlockMetadata::new(input);

        assert_eq!(metadata.title_str(), Some("Third Title"));
        assert_eq!(
            metadata.anchor.unwrap(),
            Span {
                data: "third-anchor",
                line: 3,
                col: 3,
                offset: 29,
            }
        );
        assert!(metadata.attrlist.is_some());
    }

    #[test]
    fn metadata_order_anchor_attrlist_title() {
        let input = "[[fourth-anchor]]\n[role=\"warning\"]\n.Fourth Title\nContent\n";
        let metadata = super::BlockMetadata::new(input);

        assert_eq!(metadata.title_str(), Some("Fourth Title"));
        assert_eq!(
            metadata.anchor.unwrap(),
            Span {
                data: "fourth-anchor",
                line: 1,
                col: 3,
                offset: 2,
            }
        );
        assert!(metadata.attrlist.is_some());
    }

    #[test]
    fn metadata_order_title_attrlist_only() {
        let input = ".Just Title\n[role=\"tip\"]\nContent\n";
        let metadata = super::BlockMetadata::new(input);

        assert_eq!(metadata.title_str(), Some("Just Title"));
        assert!(metadata.anchor.is_none());
        assert!(metadata.attrlist.is_some());
    }

    #[test]
    fn metadata_order_anchor_attrlist_only() {
        let input = "[[just-anchor]]\n[role=\"caution\"]\nContent\n";
        let metadata = super::BlockMetadata::new(input);

        assert!(metadata.title.is_none());
        assert_eq!(
            metadata.anchor.unwrap(),
            Span {
                data: "just-anchor",
                line: 1,
                col: 3,
                offset: 2,
            }
        );
        assert!(metadata.attrlist.is_some());
    }

    #[test]
    fn metadata_order_attrlist_anchor_only() {
        let input = "[role=\"important\"]\n[[attrlist-first]]\nContent\n";
        let metadata = super::BlockMetadata::new(input);

        assert!(metadata.title.is_none());
        assert_eq!(
            metadata.anchor.unwrap(),
            Span {
                data: "attrlist-first",
                line: 2,
                col: 3,
                offset: 21,
            }
        );
        assert!(metadata.attrlist.is_some());
    }

    #[test]
    fn title_does_not_extend_via_plus_syntax() {
        // A trailing ` +` on a block title does not join the following line
        // (`def`) into the title: the title is a single line and `def` remains
        // a separate paragraph. The ` +` is, however, still a hard line
        // break, so the post_replacements step renders it as `<br>`
        // within the title itself (the raw `title_source` keeps the
        // literal ` +`).
        let doc: crate::Document =
            Parser::default().parse(".Title abc +\ndef\n****\nStuff > nonsense\n****");

        assert_eq!(
            doc,
            Document {
                header: Header {
                    title_source: None,
                    title: None,
                    attributes: &[],
                    author_line: None,
                    revision_line: None,
                    comments: &[],
                    source: Span {
                        data: "",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                },
                blocks: &[
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "def",
                                line: 2,
                                col: 1,
                                offset: 13,
                            },
                            rendered: "def",
                        },
                        source: Span {
                            data: ".Title abc +\ndef",
                            line: 1,
                            col: 1,
                            offset: 0,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: Some(Span {
                            data: "Title abc +",
                            line: 1,
                            col: 2,
                            offset: 1,
                        },),
                        title: Some("Title abc<br>",),
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    },),
                    Block::CompoundDelimited(CompoundDelimitedBlock {
                        blocks: &[Block::Simple(SimpleBlock {
                            content: Content {
                                original: Span {
                                    data: "Stuff > nonsense",
                                    line: 4,
                                    col: 1,
                                    offset: 22,
                                },
                                rendered: "Stuff &gt; nonsense",
                            },
                            source: Span {
                                data: "Stuff > nonsense",
                                line: 4,
                                col: 1,
                                offset: 22,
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
                        context: "sidebar",
                        source: Span {
                            data: "****\nStuff > nonsense\n****",
                            line: 3,
                            col: 1,
                            offset: 17,
                        },
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    },),
                ],
                source: Span {
                    data: ".Title abc +\ndef\n****\nStuff > nonsense\n****",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog {
                    refs: HashMap::from([]),
                    reftext_to_id: HashMap::from([]),
                },
            }
        );
    }

    mod block_title {
        use crate::tests::prelude::*;

        #[test]
        fn plain_title() {
            let metadata = crate::blocks::metadata::BlockMetadata::new(".My Title\ncontent\n");
            assert_eq!(metadata.title_str(), Some("My Title"));
        }

        #[test]
        fn leading_period_title() {
            // A block title whose first character is a period (`..gitignore`)
            // is a title of `.gitignore`, not a paragraph.
            let metadata = crate::blocks::metadata::BlockMetadata::new("..gitignore\ncontent\n");
            assert_eq!(metadata.title_str(), Some(".gitignore"));
        }

        #[test]
        fn leading_period_title_attaches_to_following_block() {
            let doc = Parser::default().parse("..gitignore\n----\n/.bundle/\n----\n");

            let block = doc.child_blocks().next().unwrap();
            assert_eq!(block.title(), Some(".gitignore"));
        }

        #[test]
        fn period_followed_by_space_is_not_a_title() {
            // A leading `.` followed by a space is not a title marker, so the
            // line is an ordinary paragraph with no title.
            let metadata = crate::blocks::metadata::BlockMetadata::new(". not a title\ncontent\n");
            assert!(metadata.title.is_none());
        }

        #[test]
        fn double_period_alone_is_not_a_title() {
            // `..` with no following text (the second period is not followed by
            // a non-space, non-period character) is not a title.
            let metadata = crate::blocks::metadata::BlockMetadata::new("..\ncontent\n");
            assert!(metadata.title.is_none());
        }

        #[test]
        fn triple_period_is_not_a_title() {
            // After the marker `.`, the title's optional leading period must be
            // followed by a non-period character, so `...x` is not a title.
            let metadata = crate::blocks::metadata::BlockMetadata::new("...x\ncontent\n");
            assert!(metadata.title.is_none());
        }
    }

    mod merge_attribute_lines {
        use crate::tests::prelude::*;

        #[test]
        fn two_non_conflicting_named() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[foo=bar]\n[baz=qux]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.named_attribute("foo").unwrap().value(), "bar");
            assert_eq!(attrlist.named_attribute("baz").unwrap().value(), "qux");
        }

        #[test]
        fn conflicting_named_later_wins() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[foo=bar]\n[foo=qux]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.named_attribute("foo").unwrap().value(), "qux");

            // Only one `foo` attribute should remain.
            assert_eq!(
                attrlist
                    .attributes()
                    .filter(|a| a.name() == Some("foo"))
                    .count(),
                1
            );
        }

        #[test]
        fn lines_straddling_a_title() {
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[foo=bar]\n.My Title\n[baz=qux]\ncontent\n",
            );

            assert_eq!(metadata.title_str(), Some("My Title"));

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.named_attribute("foo").unwrap().value(), "bar");
            assert_eq!(attrlist.named_attribute("baz").unwrap().value(), "qux");
        }

        #[test]
        fn combined_with_anchor() {
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[foo=bar]\n[[my-anchor]]\n[baz=qux]\ncontent\n",
            );

            assert_eq!(
                metadata.anchor.unwrap(),
                Span {
                    data: "my-anchor",
                    line: 2,
                    col: 3,
                    offset: 12,
                }
            );

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.named_attribute("foo").unwrap().value(), "bar");
            assert_eq!(attrlist.named_attribute("baz").unwrap().value(), "qux");
        }

        #[test]
        fn block_style_later_wins() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[sidebar]\n[example]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.block_style().unwrap(), "example");
        }

        #[test]
        fn shorthand_id_and_role_across_lines() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[#myid]\n[.myrole]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.id().unwrap(), "myid");
            assert_eq!(attrlist.roles(), vec!["myrole"]);
        }

        #[test]
        fn shorthand_roles_accumulate() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[.role1]\n[.role2]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.roles(), vec!["role1", "role2"]);
        }

        #[test]
        fn formal_role_replaces_earlier_shorthand_roles() {
            // A formal `role=` entry replaces roles set by an earlier shorthand
            // `.role`; a shorthand `.role` on a still-later line then appends.
            // (Regression test for #732.)
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[.role1]\n[role=role2]\n[.role3]\ncontent\n",
            );

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.roles(), vec!["role2", "role3"]);
        }

        #[test]
        fn formal_role_replaces_and_multiple_values_are_kept() {
            // A multi-valued formal `role=` replaces every earlier role, in
            // order.
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[.role1.role2]\n[role=\"r3 r4\"]\ncontent\n",
            );

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.roles(), vec!["r3", "r4"]);
        }

        #[test]
        fn formal_role_values_split_on_any_html_whitespace_when_folded() {
            // A tab separates roles in a formal `role=` value just as a space
            // does, both when it is the first line that starts the fold and
            // when a later line's value replaces the running list
            // (Asciidoctor's `roles` splits on any whitespace; #1496).
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[role=\"r1\tr2\"]\n[.r3]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.roles(), vec!["r1", "r2", "r3"]);

            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[.r0]\n[role=\"r1\tr2\"]\n[.r3]\n[.r4]\ncontent\n",
            );

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.roles(), vec!["r1", "r2", "r3", "r4"]);
        }

        #[test]
        fn later_formal_role_replaces_earlier_formal_role() {
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[role=role1]\n[role=role2]\ncontent\n",
            );

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.roles(), vec!["role2"]);
        }

        #[test]
        fn shorthand_role_appends_to_earlier_formal_role() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[role=role1]\n[.role2]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.roles(), vec!["role1", "role2"]);
        }

        #[test]
        fn later_line_carrying_both_formal_and_shorthand_roles() {
            // When a single later line carries both a formal `role=` and a
            // shorthand `.role`, the formal value replaces the running roles
            // and that same line's shorthand then appends after it.
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[role=formal]\n[.sh,role=formal2]\ncontent\n",
            );

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.roles(), vec!["formal2", "sh"]);
        }

        #[test]
        fn empty_formal_role_clears_earlier_roles() {
            // An explicitly empty `role=` replaces the running role list with
            // nothing, clearing roles set by an earlier shorthand `.role`.
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[.role1]\n[role=]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert!(attrlist.roles().is_empty());
        }

        #[test]
        fn formal_role_replaces_but_preserves_id_and_options() {
            // Replacing roles must not disturb the ID or options carried on the
            // first positional.
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[#id1.role1%opt1]\n[role=role2]\ncontent\n",
            );

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.id().unwrap(), "id1");
            assert_eq!(attrlist.roles(), vec!["role2"]);
            assert_eq!(attrlist.options(), vec!["opt1"]);
        }

        #[test]
        fn shorthand_id_later_wins() {
            let metadata = crate::blocks::metadata::BlockMetadata::new("[#id1]\n[#id2]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.id().unwrap(), "id2");
        }

        #[test]
        fn shorthand_options_accumulate() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[%opt1]\n[%opt2]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.options(), vec!["opt1", "opt2"]);
        }

        #[test]
        fn second_positional_later_wins() {
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[quote,Author1]\n[quote,Author2]\ncontent\n",
            );

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.block_style().unwrap(), "quote");
            assert_eq!(attrlist.nth_attribute(2).unwrap().value(), "Author2");
        }

        #[test]
        fn first_positional_only_on_later_line() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[foo=bar]\n[sidebar]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.block_style().unwrap(), "sidebar");
            assert_eq!(attrlist.named_attribute("foo").unwrap().value(), "bar");
        }

        #[test]
        fn extra_positional_only_on_later_line() {
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[quote]\n[quote,Author]\ncontent\n");

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.block_style().unwrap(), "quote");
            assert_eq!(attrlist.nth_attribute(2).unwrap().value(), "Author");
        }

        #[test]
        fn three_lines_mixed_with_title() {
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[#id1]\n.Title\n[.r1.r2]\n[foo=bar]\ncontent\n",
            );

            assert_eq!(metadata.title_str(), Some("Title"));

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.id().unwrap(), "id1");
            assert_eq!(attrlist.roles(), vec!["r1", "r2"]);
            assert_eq!(attrlist.named_attribute("foo").unwrap().value(), "bar");
        }
    }

    mod title_attribute {
        use crate::tests::prelude::*;

        #[test]
        fn sets_title_from_attribute() {
            // A `title=` entry in a block's attribute list sets the block
            // title, equivalent to a `.Title` line.
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[title=\"My Title\"]\ncontent\n");

            assert_eq!(metadata.title_str(), Some("My Title"));

            // A title supplied through an attribute has no `.Title` source
            // line.
            assert!(metadata.title_source.is_none());
        }

        #[test]
        fn later_title_wins() {
            // When both a `.Title` line and a `title=` attribute are present,
            // the later one wins, as in Asciidoctor.
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                ".Line Title\n[title=\"Attr Title\"]\ncontent\n",
            );

            assert_eq!(metadata.title_str(), Some("Attr Title"));
            assert!(metadata.title_source.is_none());

            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[title=\"Attr Title\"]\n.Line Title\n[role=x]\ncontent\n",
            );

            assert_eq!(metadata.title_str(), Some("Line Title"));
            assert!(metadata.title_source.is_some());
        }

        #[test]
        fn applies_normal_substitutions() {
            // A double-quoted `title=` value is not substituted while the
            // attribute list is parsed, so the title (normal) substitutions run
            // here: `>` becomes `&gt;`.
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[title=\"a > b\"]\ncontent\n");

            assert_eq!(metadata.title_str(), Some("a &gt; b"));
        }

        #[test]
        fn single_quoted_value_is_not_double_substituted() {
            // A single-quoted value already had the normal substitutions
            // applied when the attribute list was parsed.
            // Substituting it again would double-escape the `>` to
            // `&amp;gt;`; the title must instead render `a &gt; b`,
            // matching the double-quoted form.
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[title='a > b']\ncontent\n");

            assert_eq!(metadata.title_str(), Some("a &gt; b"));
        }

        #[test]
        fn single_quoted_value_preserves_inline_markup() {
            // A single-quoted value's inline markup is rendered once (at
            // attribute-list parse time) and must not be re-escaped when the
            // title is formed.
            let metadata =
                crate::blocks::metadata::BlockMetadata::new("[title='*bold*']\ncontent\n");

            assert_eq!(metadata.title_str(), Some("<strong>bold</strong>"));
        }

        #[test]
        fn empty_title_attribute_yields_empty_title() {
            // An explicitly empty `title=` sets an empty (but present) title,
            // mirroring `.{empty}`.
            let metadata = crate::blocks::metadata::BlockMetadata::new("[title=]\ncontent\n");

            assert_eq!(metadata.title_str(), Some(""));
        }

        #[test]
        fn resolves_attribute_references_in_value() {
            // Attribute references in a `title=` value are resolved (when the
            // attribute list is parsed), then the title substitutions render
            // the result.
            let doc =
                Parser::default().parse(":who: World\n\n[title=\"Hello {who}\"]\n====\nbody\n====");

            let block = doc.child_blocks().next().unwrap();
            assert_eq!(block.title(), Some("Hello World"));
        }

        #[test]
        fn straddles_a_second_attribute_line() {
            // A `title=` attribute merges across multiple attribute lines just
            // like any other named attribute, so it still supplies the title
            // when it sits on a separate line from the block style.
            let metadata = crate::blocks::metadata::BlockMetadata::new(
                "[title=\"Merged Title\"]\n[sidebar]\ncontent\n",
            );

            assert_eq!(metadata.title_str(), Some("Merged Title"));

            let attrlist = metadata.attrlist.as_ref().unwrap();
            assert_eq!(attrlist.block_style().unwrap(), "sidebar");
        }
    }
}
