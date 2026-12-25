use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        AdmonitionVariant, Block, ChildBlocks, CommonMetadata, CompoundDelimitedBlock,
        ContentModel, IsBlock, IsBlockSealed, ListItemMarker, RawDelimitedBlock, SimpleBlock,
        TableBlock, is_paragraph_style,
        metadata::{BlockMetadata, FollowsMarker},
    },
    content::{Content, SubstitutionGroup},
    document::InterpretedValue,
    inlines::InlineNode,
    internal::debug::DebugSliceReference,
    span::MatchedItem,
    strings::CowStr,
    warnings::MatchAndWarnings,
};

/// An admonition draws attention to a statement by taking it out of the
/// content's flow and labeling it with a priority (its type).
///
/// An admonition can be written in two ways:
///
/// * As a **paragraph** whose first line begins with one of the five admonition
///   labels followed by a colon (e.g., `NOTE: This is a note.`). This produces
///   an admonition with the [`Simple`] content model.
/// * As a **block** by setting one of the labels as the block style in an
///   attribute list (e.g., `[NOTE]`). This is referred to as *masquerading*.
///   When the style is set on a delimited block that can contain other blocks
///   (such as an example block), the admonition uses the [`Compound`] content
///   model; otherwise it uses the [`Simple`] content model.
///
/// [`Simple`]: ContentModel::Simple
/// [`Compound`]: ContentModel::Compound
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct AdmonitionBlock<'src> {
    variant: AdmonitionVariant,
    label: String,
    icons_font: bool,
    content_model: ContentModel,
    content: Option<Content<'src>>,
    blocks: Vec<Block<'src>>,
    source: Span<'src>,
    meta: CommonMetadata<'src>,

    /// The substitution group applied to `content` when it was parsed, or
    /// [`Normal`](SubstitutionGroup::Normal) if this block has no content of
    /// its own (it contains other blocks).
    substitution_group: SubstitutionGroup,
}

impl<'src> AdmonitionBlock<'src> {
    /// Returns a document-order iterator over this block's direct child blocks.
    ///
    /// For the full subtree, or to search from a [`Block`] or [`Document`], use
    /// [`FindBlocks`](crate::blocks::FindBlocks).
    ///
    /// [`Document`]: crate::Document
    pub fn child_blocks(&self) -> ChildBlocks<'_, 'src> {
        ChildBlocks::from_slice(&self.blocks)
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

    /// Parse an admonition block, if the given metadata and content describe
    /// one.
    ///
    /// Returns `None` (without consuming the block) when the content is not an
    /// admonition, so that the caller can fall through to other block parsers.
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
        // Masquerade form: the block style names an admonition type.
        if let Some(style) = metadata.attrlist.as_ref().and_then(|a| a.block_style())
            && let Some(variant) = AdmonitionVariant::from_style(style)
        {
            return Some(Self::parse_masquerade(
                metadata,
                parser,
                variant,
                parent_list_markers,
                is_continuation,
            ));
        }

        // Paragraph form: the first line begins with `LABEL: `. A declared
        // paragraph style (`[example]`, `[quote]`, …) rules this form out, but
        // as in Asciidoctor, `normal` and a style it does not recognize for a
        // paragraph (which it resets) leave the label in effect.
        if metadata
            .attrlist
            .as_ref()
            .and_then(|a| a.block_style())
            .is_none_or(|style| style == "normal" || !is_paragraph_style(style))
            && let Some((variant, content_start)) =
                admonition_paragraph_prefix(metadata.block_start)
        {
            return Some(Self::parse_paragraph(
                metadata,
                parser,
                variant,
                content_start,
                parent_list_markers,
                is_continuation,
            ));
        }

        None
    }

    /// Parse the masquerade form, where the admonition style is set on a block.
    fn parse_masquerade(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        variant: AdmonitionVariant,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
        is_continuation: bool,
    ) -> MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>> {
        let first_line = metadata.block_start.take_normalized_line().item;

        // An admonition style masquerades only over an example block, an open
        // block, or a paragraph. Over an example or open block it yields
        // compound content.
        //
        // For a valid example/open delimiter, `CompoundDelimitedBlock::parse`
        // always returns `item: Some(..)` — even for an unterminated block, in
        // which case it also reports an `UnterminatedDelimitedBlock` warning.
        // Those `warnings` are bound here and forwarded through `finish`, so no
        // diagnostic is lost on the masquerade path.
        if is_example_or_open_delimiter(&first_line)
            && let Some(MatchAndWarnings {
                item: Some(inner),
                warnings,
            }) = CompoundDelimitedBlock::parse(metadata, parser)
        {
            let after = inner.after;
            let blocks = inner.item.into_nested_blocks();
            return Self::finish(
                metadata,
                parser,
                variant,
                ContentModel::Compound,
                None,
                SubstitutionGroup::Normal,
                blocks,
                after,
                warnings,
            );
        }

        // Any other structural container (sidebar, quote, listing, literal,
        // passthrough, table, comment) keeps its own context and ignores the
        // admonition style, so this is not an admonition.
        if RawDelimitedBlock::is_valid_delimiter(&first_line)
            || CompoundDelimitedBlock::is_valid_delimiter(&first_line)
            || TableBlock::is_table_delimiter(&first_line)
        {
            return MatchAndWarnings {
                item: None,
                warnings: vec![],
            };
        }

        // Otherwise the style is applied to a paragraph: simple content.
        if let Some(inner) =
            SimpleBlock::parse_in_context(metadata, parser, parent_list_markers, is_continuation)
        {
            return Self::finish(
                metadata,
                parser,
                variant,
                ContentModel::Simple,
                Some(inner.item.content().clone()),
                inner.item.substitution_group(),
                vec![],
                inner.after,
                vec![],
            );
        }

        MatchAndWarnings {
            item: None,
            warnings: vec![],
        }
    }

    /// Parse the paragraph form, where the first line begins with `LABEL: `.
    fn parse_paragraph(
        metadata: &BlockMetadata<'src>,
        parser: &mut Parser,
        variant: AdmonitionVariant,
        content_start: Span<'src>,
        parent_list_markers: Option<&[ListItemMarker<'src>]>,
        is_continuation: bool,
    ) -> MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>> {
        // Build a metadata that begins after the stripped label so that the
        // paragraph content is parsed without it. The admonition retains the
        // outer block's title, anchor, and attribute list. The attribute list
        // is also passed to the paragraph, since it decides how the text is
        // substituted: a `subs` attribute and the `hardbreaks` option apply
        // to an admonition paragraph as to any other paragraph. (It declares
        // no style: a style rules out the paragraph form.)
        let inner_metadata = BlockMetadata {
            title_source: None,
            title: None,
            title_awaits_number: false,
            anchor: None,
            anchor_reftext: None,
            anchor_reftext_is_last: false,
            attrlist: metadata.attrlist.clone(),
            first_positional: None,
            source: content_start,
            block_start: content_start,
            follows_marker: FollowsMarker::AdmonitionLabel,
            attribute_entries: vec![],
        };

        if let Some(inner) = SimpleBlock::parse_in_context(
            &inner_metadata,
            parser,
            parent_list_markers,
            is_continuation,
        ) {
            return Self::finish(
                metadata,
                parser,
                variant,
                ContentModel::Simple,
                Some(inner.item.content().clone()),
                inner.item.substitution_group(),
                vec![],
                inner.after,
                vec![],
            );
        }

        // Unreachable in practice: `parse_paragraph` is only called after
        // `admonition_paragraph_prefix` matched, which requires a
        // non-whitespace character after the label on the first line
        // (trailing whitespace is trimmed before the match).
        // `content_start` therefore points at non-empty content, so
        // `SimpleBlock::parse_in_context` always returns `Some`. This
        // fall-through is kept as a defensive default that mirrors
        // `parse_masquerade`.
        MatchAndWarnings {
            item: None,
            warnings: vec![],
        }
    }

    /// Assemble the final admonition block from its parsed parts, resolving the
    /// caption and icon state from the current document attributes.
    #[allow(clippy::too_many_arguments)]
    fn finish(
        metadata: &BlockMetadata<'src>,
        parser: &Parser,
        variant: AdmonitionVariant,
        content_model: ContentModel,
        content: Option<Content<'src>>,
        substitution_group: SubstitutionGroup,
        blocks: Vec<Block<'src>>,
        after: Span<'src>,
        warnings: Vec<crate::warnings::Warning<'src>>,
    ) -> MatchAndWarnings<'src, Option<MatchedItem<'src, Self>>> {
        let source = metadata
            .source
            .trim_remainder(after)
            .trim_trailing_whitespace();

        MatchAndWarnings {
            item: Some(MatchedItem {
                item: Self {
                    variant,
                    label: resolve_caption(variant, metadata, parser),
                    icons_font: icons_are_font(parser),
                    content_model,
                    content,
                    blocks,
                    source,
                    meta: CommonMetadata::from_metadata(metadata),
                    substitution_group,
                },
                after,
            }),
            warnings,
        }
    }

    /// Returns the admonition type (e.g., [`AdmonitionVariant::Note`]).
    pub fn variant(&self) -> AdmonitionVariant {
        self.variant
    }

    /// Returns the caption (label) text shown for this admonition (e.g.,
    /// `Note`).
    ///
    /// This is the block's own `caption` attribute if it has one
    /// (`[caption="Heads up"]`), and otherwise the value of the
    /// `<type>-caption` document attribute (`Note` by default). As in
    /// Asciidoctor, the label is empty if that attribute is unset or empty.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns `true` if font-based icons are enabled (i.e., the `icons`
    /// document attribute is set to `font`).
    pub fn icons_font(&self) -> bool {
        self.icons_font
    }

    /// Returns the simple content of this admonition, if it has the
    /// [`Simple`](ContentModel::Simple) content model.
    pub fn content(&self) -> Option<&Content<'src>> {
        self.content.as_ref()
    }
}

/// Returns `true` if `line` is the opening delimiter of an example block
/// (`====`) or an open block (`--`).
///
/// These are the only delimited blocks over which an admonition style may
/// masquerade.
fn is_example_or_open_delimiter(line: &Span<'_>) -> bool {
    let data = line.data();

    if data == "--" {
        return true;
    }

    data.len() >= 4 && data.chars().all(|c| c == '=')
}

/// Resolve the caption (label) text for an admonition.
///
/// As in Asciidoctor (`attributes.delete('caption') ||
/// doc_attrs["#{name}-caption"]`), the block's own `caption` attribute wins.
/// Otherwise the `<type>-caption` document attribute supplies the label, which
/// is empty when that attribute is unset or has an empty value.
fn resolve_caption(
    variant: AdmonitionVariant,
    metadata: &BlockMetadata<'_>,
    parser: &Parser,
) -> String {
    if let Some(caption) = metadata
        .attrlist
        .as_ref()
        .and_then(|attrlist| attrlist.named_attribute("caption"))
    {
        return caption.value().to_string();
    }

    let key = format!("{}-caption", variant.as_str());
    match &*parser.attribute_value(&key) {
        InterpretedValue::Value(value) => value.clone(),
        _ => String::new(),
    }
}

/// Returns `true` if the `icons` document attribute is set to `font`.
fn icons_are_font(parser: &Parser) -> bool {
    matches!(&*parser.attribute_value("icons"), InterpretedValue::Value(value) if value == "font")
}

/// If the first line of `block_start` begins with an admonition label followed
/// by a colon and at least one space (e.g., `NOTE: `), return the admonition
/// variant and a span positioned at the start of the paragraph content (after
/// the stripped label).
pub(crate) fn admonition_paragraph_prefix(
    block_start: Span<'_>,
) -> Option<(AdmonitionVariant, Span<'_>)> {
    let line = block_start.take_normalized_line().item;
    let data = line.data();

    for variant in [
        AdmonitionVariant::Note,
        AdmonitionVariant::Tip,
        AdmonitionVariant::Important,
        AdmonitionVariant::Caution,
        AdmonitionVariant::Warning,
    ] {
        if let Some(rest) = data.strip_prefix(variant.style())
            && let Some(rest) = rest.strip_prefix(':')
            && (rest.starts_with(' ') || rest.starts_with('\t'))
        {
            let whitespace_len = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            let prefix_len = variant.style().len() + 1 + whitespace_len;
            return Some((variant, block_start.discard(prefix_len)));
        }
    }

    None
}

/// Returns `true` if the first line of `line` begins with an admonition
/// paragraph label (e.g., `NOTE: `).
pub(crate) fn starts_with_admonition_label(line: Span<'_>) -> bool {
    admonition_paragraph_prefix(line).is_some()
}

impl<'src> IsBlockSealed<'src> for AdmonitionBlock<'src> {}

impl<'src> AdmonitionBlock<'src> {
    pub(crate) fn child_blocks_mut(&mut self) -> &mut [Block<'src>] {
        &mut self.blocks
    }

    pub(crate) fn content_mut(&mut self) -> Option<&mut Content<'src>> {
        self.content.as_mut()
    }
}

impl<'src> IsBlock<'src> for AdmonitionBlock<'src> {
    fn content_model(&self) -> ContentModel {
        self.content_model
    }

    fn raw_context(&self) -> CowStr<'src> {
        "admonition".into()
    }

    fn declared_style<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        Some(self.variant.style())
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
        // included. An admonition that contains other blocks has no such
        // content: as in Asciidoctor, its `subs` attribute has no effect on
        // them.
        self.substitution_group.clone()
    }
}

impl<'src> HasSpan<'src> for AdmonitionBlock<'src> {
    fn span(&self) -> Span<'src> {
        self.source
    }
}

impl std::fmt::Debug for AdmonitionBlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdmonitionBlock")
            .field("variant", &self.variant)
            .field("label", &self.label)
            .field("icons_font", &self.icons_font)
            .field("content_model", &self.content_model)
            .field("content", &self.content)
            .field("blocks", &DebugSliceReference(&self.blocks))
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
        blocks::{AdmonitionBlock, AdmonitionVariant, Block, ContentModel, IsBlock},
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

    fn as_admonition<'a>(block: &'a Block<'a>) -> &'a AdmonitionBlock<'a> {
        match block {
            Block::Admonition(admonition) => admonition,

            // Only reached if a test parses an input that is not an admonition;
            // it exists to fail that test loudly, so it is uncovered while the
            // tests pass.
            other => panic!("expected an admonition block, got {other:?}"),
        }
    }

    mod admonition_variant {
        use crate::blocks::AdmonitionVariant;

        #[test]
        fn style() {
            assert_eq!(AdmonitionVariant::Note.style(), "NOTE");
            assert_eq!(AdmonitionVariant::Tip.style(), "TIP");
            assert_eq!(AdmonitionVariant::Important.style(), "IMPORTANT");
            assert_eq!(AdmonitionVariant::Caution.style(), "CAUTION");
            assert_eq!(AdmonitionVariant::Warning.style(), "WARNING");
        }

        #[test]
        fn as_str() {
            assert_eq!(AdmonitionVariant::Note.as_str(), "note");
            assert_eq!(AdmonitionVariant::Tip.as_str(), "tip");
            assert_eq!(AdmonitionVariant::Important.as_str(), "important");
            assert_eq!(AdmonitionVariant::Caution.as_str(), "caution");
            assert_eq!(AdmonitionVariant::Warning.as_str(), "warning");
        }

        #[test]
        fn default_caption() {
            assert_eq!(AdmonitionVariant::Note.default_caption(), "Note");
            assert_eq!(AdmonitionVariant::Tip.default_caption(), "Tip");
            assert_eq!(AdmonitionVariant::Important.default_caption(), "Important");
            assert_eq!(AdmonitionVariant::Caution.default_caption(), "Caution");
            assert_eq!(AdmonitionVariant::Warning.default_caption(), "Warning");
        }

        #[test]
        fn from_style() {
            assert_eq!(
                AdmonitionVariant::from_style("NOTE"),
                Some(AdmonitionVariant::Note)
            );
            assert_eq!(
                AdmonitionVariant::from_style("TIP"),
                Some(AdmonitionVariant::Tip)
            );
            assert_eq!(
                AdmonitionVariant::from_style("IMPORTANT"),
                Some(AdmonitionVariant::Important)
            );
            assert_eq!(
                AdmonitionVariant::from_style("CAUTION"),
                Some(AdmonitionVariant::Caution)
            );
            assert_eq!(
                AdmonitionVariant::from_style("WARNING"),
                Some(AdmonitionVariant::Warning)
            );

            // The match is case-sensitive and rejects non-labels.
            assert_eq!(AdmonitionVariant::from_style("note"), None);
            assert_eq!(AdmonitionVariant::from_style("Note"), None);
            assert_eq!(AdmonitionVariant::from_style("example"), None);
        }

        #[test]
        fn impl_debug() {
            assert_eq!(
                format!("{:?}", AdmonitionVariant::Note),
                "AdmonitionVariant::Note"
            );
            assert_eq!(
                format!("{:?}", AdmonitionVariant::Tip),
                "AdmonitionVariant::Tip"
            );
            assert_eq!(
                format!("{:?}", AdmonitionVariant::Important),
                "AdmonitionVariant::Important"
            );
            assert_eq!(
                format!("{:?}", AdmonitionVariant::Caution),
                "AdmonitionVariant::Caution"
            );
            assert_eq!(
                format!("{:?}", AdmonitionVariant::Warning),
                "AdmonitionVariant::Warning"
            );
        }

        #[test]
        fn impl_clone() {
            // Silly test to mark the #[derive(...)] line as covered.
            let v1 = AdmonitionVariant::Note;
            let v2 = v1;
            assert_eq!(v1, v2);
        }
    }

    #[test]
    fn paragraph_form() {
        let block = parse_one("NOTE: This is a note.");
        let admonition = as_admonition(&block);

        assert_eq!(admonition.variant(), AdmonitionVariant::Note);
        assert_eq!(admonition.variant().as_str(), "note");
        assert_eq!(admonition.label(), "Note");
        assert!(!admonition.icons_font());
        assert_eq!(admonition.content_model(), ContentModel::Simple);
        assert_eq!(admonition.content().unwrap().rendered(), "This is a note.");
        assert_eq!(admonition.rendered_content(), Some("This is a note."));
        assert_eq!(admonition.raw_context().deref(), "admonition");
        assert_eq!(admonition.resolved_context().deref(), "admonition");
        assert_eq!(admonition.declared_style(), Some("NOTE"));
        assert!(admonition.child_blocks().next().is_none());
        assert!(admonition.title().is_none());
        assert!(admonition.attrlist().is_none());
    }

    #[test]
    fn paragraph_form_all_variants() {
        for (input, variant, name) in [
            ("NOTE: x", AdmonitionVariant::Note, "note"),
            ("TIP: x", AdmonitionVariant::Tip, "tip"),
            ("IMPORTANT: x", AdmonitionVariant::Important, "important"),
            ("CAUTION: x", AdmonitionVariant::Caution, "caution"),
            ("WARNING: x", AdmonitionVariant::Warning, "warning"),
        ] {
            let block = parse_one(input);
            let admonition = as_admonition(&block);
            assert_eq!(admonition.variant(), variant);
            assert_eq!(admonition.variant().as_str(), name);
        }
    }

    #[test]
    fn paragraph_form_multiline() {
        let block = parse_one("NOTE: first line\nsecond line");
        let admonition = as_admonition(&block);
        assert_eq!(
            admonition.content().unwrap().rendered(),
            "first line\nsecond line"
        );
    }

    #[test]
    fn paragraph_form_tab_separator() {
        let block = parse_one("NOTE:\tindented with a tab");
        let admonition = as_admonition(&block);
        assert_eq!(admonition.variant(), AdmonitionVariant::Note);
        assert_eq!(
            admonition.content().unwrap().rendered(),
            "indented with a tab"
        );
    }

    #[test]
    fn not_an_admonition_when_lowercase_label() {
        let block = parse_one("note: not an admonition");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn not_an_admonition_without_separating_space() {
        let block = parse_one("NOTE:no space");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn not_an_admonition_for_partial_label() {
        let block = parse_one("NOTES: a longer word");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn indented_label_is_a_literal_block_not_an_admonition() {
        // Indented content is a literal block; the leading whitespace means the
        // line is not an admonition paragraph.
        let block = parse_one("  NOTE: indented text");
        assert_eq!(block.raw_context().deref(), "paragraph");
    }

    #[test]
    fn masquerade_on_example_block_is_compound() {
        let block = parse_one("[NOTE]\n====\nCompound content.\n====");
        let admonition = as_admonition(&block);
        assert_eq!(admonition.variant(), AdmonitionVariant::Note);
        assert_eq!(admonition.content_model(), ContentModel::Compound);
        assert!(admonition.content().is_none());
        assert!(admonition.rendered_content().is_none());
        assert_eq!(admonition.child_blocks().count(), 1);
    }

    #[test]
    fn masquerade_propagates_unterminated_warning() {
        // An unterminated example block under an admonition style still parses
        // as a (compound) admonition, and its `UnterminatedDelimitedBlock`
        // warning is not swallowed by the masquerade path.
        let mut parser = Parser::default();
        let maw = Block::parse(crate::Span::new("[NOTE]\n====\nunclosed"), &mut parser);

        let block = maw.item.unwrap().item;
        assert_eq!(block.raw_context().deref(), "admonition");
        assert_eq!(maw.warnings.len(), 1);
        assert_eq!(
            maw.warnings.first().unwrap().kind,
            crate::warnings::WarningKind::UnterminatedDelimitedBlock
        );
    }

    #[test]
    fn masquerade_on_open_block_is_compound() {
        let block = parse_one("[WARNING]\n--\npara one\n\npara two\n--");
        let admonition = as_admonition(&block);
        assert_eq!(admonition.variant(), AdmonitionVariant::Warning);
        assert_eq!(admonition.content_model(), ContentModel::Compound);
        assert_eq!(admonition.child_blocks().count(), 2);
    }

    #[test]
    fn masquerade_on_paragraph_is_simple() {
        let block = parse_one("[TIP]\nA single paragraph.");
        let admonition = as_admonition(&block);
        assert_eq!(admonition.variant(), AdmonitionVariant::Tip);
        assert_eq!(admonition.content_model(), ContentModel::Simple);
        assert_eq!(
            admonition.content().unwrap().rendered(),
            "A single paragraph."
        );
    }

    #[test]
    fn masquerade_with_title() {
        let block = parse_one("[NOTE]\n.A title\n====\nContent.\n====");
        let admonition = as_admonition(&block);
        assert_eq!(admonition.title(), Some("A title"));
    }

    #[test]
    fn masquerade_does_not_apply_to_other_containers() {
        // Sidebar, quote, listing, literal, and passthrough blocks keep their
        // own context; the admonition style is ignored.
        for (input, context) in [
            ("[NOTE]\n****\nx\n****", "sidebar"),
            ("[NOTE]\n____\nx\n____", "quote"),
            ("[NOTE]\n----\nx\n----", "listing"),
            ("[NOTE]\n....\nx\n....", "literal"),
            ("[NOTE]\n++++\nx\n++++", "pass"),
        ] {
            assert_eq!(
                contexts_ignoring_style(input),
                (context.to_string(), context.to_string()),
                "{input:?}"
            );
        }
    }

    #[test]
    fn impl_debug() {
        let block = parse_one("NOTE: hi");
        let admonition = as_admonition(&block);
        let debug = format!("{admonition:?}");
        assert!(debug.starts_with("AdmonitionBlock {"));
        assert!(debug.contains("variant: AdmonitionVariant::Note"));
    }

    #[test]
    fn impl_clone() {
        // Silly test to mark the #[derive(...)] line as covered.
        let block = parse_one("NOTE: clone me");
        let admonition = as_admonition(&block).clone();
        assert_eq!(admonition.variant(), AdmonitionVariant::Note);
    }

    #[test]
    fn masquerade_without_content_is_not_an_admonition() {
        // A masquerade style with no following block content cannot form an
        // admonition: the lone attribute list has no block to attach to, so it
        // is dropped with a missing-block warning.
        let mut parser = Parser::default();
        let maw = Block::parse(crate::Span::new("[NOTE]\n"), &mut parser);

        assert!(maw.item.is_none());
        assert_eq!(maw.warnings.len(), 1);
        assert_eq!(
            maw.warnings.first().unwrap().kind,
            crate::warnings::WarningKind::MissingBlockAfterTitleOrAttributeList
        );
    }

    #[test]
    fn block_enum_delegates_to_admonition() {
        // Exercise the `Block`-level `IsBlock`/`Debug` arms for an admonition
        // (rather than calling through the unwrapped `AdmonitionBlock`).
        let simple = parse_one("NOTE: text");
        assert_eq!(simple.content_model(), ContentModel::Simple);
        assert_eq!(simple.rendered_content(), Some("text"));
        assert_eq!(simple.raw_context().deref(), "admonition");
        assert_eq!(simple.declared_style(), Some("NOTE"));
        assert!(simple.title_source().is_none());
        assert!(simple.anchor_reftext().is_none());
        assert_eq!(simple.substitution_group(), SubstitutionGroup::Normal);
        assert!(simple.child_blocks().next().is_none());
        assert!(format!("{simple:?}").starts_with("Block::Admonition"));

        let compound = parse_one("[NOTE]\n====\nx\n====");
        assert_eq!(compound.content_model(), ContentModel::Compound);
        assert_eq!(compound.child_blocks().count(), 1);
    }

    #[test]
    fn block_declared_style_for_non_admonition_kinds() {
        // The `Block::declared_style` delegation returns `None` for block kinds
        // that have no positional style: a media block, a list item, and a
        // document-attribute block.
        let media = parse_one("image::a.png[]");
        assert_eq!(media.raw_context().deref(), "image");
        assert!(media.declared_style().is_none());

        let list = parse_one("* item");
        let item = list.child_blocks().next().unwrap();
        assert_eq!(item.raw_context().deref(), "list_item");
        assert!(item.declared_style().is_none());

        let attribute = parse_one(":foo: bar");
        assert_eq!(attribute.raw_context().deref(), "attribute");
        assert!(attribute.declared_style().is_none());
    }

    mod caption_and_icons {
        use crate::tests::prelude::*;

        #[test]
        fn default_caption_when_icons_unset() {
            let doc = Parser::default().parse("CAUTION: Slippery when wet.");
            assert_xpath(
                &doc,
                "//td[@class=\"icon\"]/div[@class=\"title\"][text()=\"Caution\"]",
                1,
            );
        }

        #[test]
        fn caption_override_via_attribute() {
            let doc = Parser::default().parse(":note-caption: Remarque\n\nNOTE: Bonjour.");
            assert_xpath(
                &doc,
                "//td[@class=\"icon\"]/div[@class=\"title\"][text()=\"Remarque\"]",
                1,
            );
        }

        #[test]
        fn font_icons_when_enabled() {
            let doc = Parser::default().parse(":icons: font\n\nNOTE: This is a note.");
            assert_css(&doc, "td.icon i.fa.icon-note", 1);
            assert_css(&doc, "td.icon .title", 0);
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
                "[NOTE]\n*a* <b>",
                "admonition",
                SubstitutionGroup::Normal,
                Some("<strong>a</strong> &lt;b&gt;"),
            );
            check(
                "[NOTE,subs=none]\n*a* <b>",
                "admonition",
                SubstitutionGroup::None,
                Some("*a* <b>"),
            );
            check(
                "[NOTE,subs=quotes]\n*a* <b>",
                "admonition",
                quotes_only(),
                Some("<strong>a</strong> <b>"),
            );
        }

        #[test]
        fn labeled_paragraph() {
            check(
                "NOTE: *a* <b>",
                "admonition",
                SubstitutionGroup::Normal,
                Some("<strong>a</strong> &lt;b&gt;"),
            );
            check(
                "[subs=none]\nNOTE: *a* <b>",
                "admonition",
                SubstitutionGroup::None,
                Some("*a* <b>"),
            );
        }

        #[test]
        fn admonition_that_contains_blocks_reports_normal() {
            // `subs` has no effect on the blocks inside, which are converted
            // normally, as in Asciidoctor.
            let source = "[NOTE,subs=none]\n====\n*a* <b>\n====";
            check(source, "admonition", SubstitutionGroup::Normal, None);

            let doc = Parser::default().parse(source);
            let admonition = doc.child_blocks().next().unwrap();
            let inner = admonition.child_blocks().next().unwrap();
            assert_eq!(
                inner.rendered_content(),
                Some("<strong>a</strong> &lt;b&gt;")
            );
        }
    }
}
