//! Describes the top-level document structure.

use std::{borrow::Cow, sync::Arc};

use self_cell::self_cell;

use crate::{
    HasSpan, Parser, Span,
    attributes::Attrlist,
    blocks::{
        Block, ContentModel, IsBlock, IsBlockSealed, Preamble, SectionType,
        parse_utils::parse_blocks_until,
    },
    content::{OwnedContent, SubstitutionGroup},
    document::{
        AttributeInlines, Author, Catalog, Docinfo, DocinfoLocation, Header, InterpretedValue,
        TocConfig, TocMode,
        title_freeze::FrozenTitles,
        title_refs::{DocumentTitleResolver, TitlePass, TitleTextResolver},
    },
    internal::{debug::DebugSliceReference, opaque_iter::opaque_slice_iter},
    parser::{
        AttrMap, CatalogResolver, DeferredWarning, InlineRenderer, Origin, ReferenceResolver,
        ReferenceWarning, ReferenceWarnings, ResolvedAttributes, SourceMap, remap_attr_name,
    },
    strings::CowStr,
    warnings::{Warning, WarningKind},
};

opaque_slice_iter! {
    /// An iterator over a [`Document`]'s parse-time [`Warning`]s, returned by
    /// [`Document::warnings`].
    pub struct Warnings<'a> yielding Warning<'a>;
}

/// A document represents the top-level block element in AsciiDoc. It consists
/// of an optional document header and either a) one or more sections preceded
/// by an optional preamble or b) a sequence of top-level blocks only.
///
/// The document can be configured using a document header. The header is not a
/// block itself, but contributes metadata to the document, such as the document
/// title and document attributes.
///
/// The `Document` structure is a self-contained package of the original content
/// that was parsed and the data structures that describe that parsed content.
/// The API functions on this struct can be used to understand the parse
/// results.
///
/// # Example
///
/// A `Document` is produced by [`Parser::parse`]. Its header metadata is
/// available directly; its blocks form a tree that the [`FindBlocks`] trait
/// walks, either one level at a time ([`child_blocks`]) or in full, depth
/// first ([`descendant_blocks`]).
///
/// ```
/// use asciidoc_parser::{
///     Parser,
///     blocks::{Block, FindBlocks, IsBlock},
/// };
///
/// let doc = Parser::default().parse(
///     "= User Guide\n\
///      Jane Doe <jane@example.com>\n\
///      \n\
///      [#install]\n\
///      == Installation\n\
///      \n\
///      Run the _installer_.\n\
///      \n\
///      === Upgrading\n\
///      \n\
///      Run it again.\n",
/// );
///
/// // Header metadata.
/// assert_eq!(doc.doctitle(), Some("User Guide"));
/// assert_eq!(doc.authors()[0].name(), "Jane Doe");
/// assert_eq!(doc.authors()[0].email(), Some("jane@example.com"));
///
/// // The top level holds only the level-1 section; nested blocks are its
/// // children.
/// let top: Vec<_> = doc.child_blocks().collect();
/// assert_eq!(top.len(), 1);
/// let Block::Section(install) = top[0] else {
///     panic!("expected a section");
/// };
/// assert_eq!(install.section_title(), "Installation");
/// assert_eq!(install.id(), Some("install"));
///
/// // A depth-first walk visits every block in document order.
/// let contexts: Vec<_> = doc
///     .descendant_blocks()
///     .map(|b| b.resolved_context().to_string())
///     .collect();
/// assert_eq!(contexts, ["section", "paragraph", "section", "paragraph"]);
///
/// // Blocks can also be looked up by ID.
/// let found = doc.find_block_by_id("install");
/// assert!(found.is_some_and(|b| matches!(b, Block::Section(_))));
///
/// // Each content-bearing block carries its inline content rendered to HTML.
/// let html: Vec<_> = doc
///     .descendant_blocks()
///     .filter_map(|b| b.rendered_content())
///     .collect();
/// assert_eq!(html, ["Run the <em>installer</em>.", "Run it again."]);
/// ```
///
/// [`Parser::parse`]: crate::Parser::parse
/// [`FindBlocks`]: crate::blocks::FindBlocks
/// [`child_blocks`]: crate::blocks::FindBlocks::child_blocks
/// [`descendant_blocks`]: crate::blocks::FindBlocks::descendant_blocks
#[derive(Eq, PartialEq)]
pub struct Document {
    internal: Internal,
}

/// Internal dependent struct containing the actual data members that reference
/// the owned source.
#[derive(Debug, Eq, PartialEq)]
struct InternalDependent<'src> {
    header: Header<'src>,
    blocks: Vec<Block<'src>>,
    source: Span<'src>,
    warnings: Vec<Warning<'src>>,
    source_map: SourceMap,
    catalog: Catalog,
    frozen_titles: FrozenTitles,
    attributes: ResolvedAttributes,

    /// See [`Parser::attribute_contents`].
    attribute_contents: AttrMap<Arc<OwnedContent>>,
    toc: TocConfig,
    docinfo: Docinfo,
}

self_cell! {
    /// Internal implementation struct containing the actual data members.
    struct Internal {
        owner: String,
        #[covariant]
        dependent: InternalDependent,
    }
    impl {Debug, Eq, PartialEq}
}

impl Document {
    pub(crate) fn parse(
        source: &str,
        source_map: SourceMap,
        preprocessor_warnings: Vec<DeferredWarning>,
        parser: &mut Parser,
    ) -> Self {
        let owned_source = source.to_string();

        // Publish the source map on the parser for the duration of the parse so
        // an AsciiDoc table cell can map a position in this (preprocessed)
        // source back to the file and line it originally came from — needed to
        // report an unresolved `include::` directive inside such a cell against
        // the correct cursor. The document keeps its own copy of the map, so
        // clear the parser's reference once parsing completes.
        let source_map = Arc::new(source_map);
        parser.source_map = Some(Arc::clone(&source_map));

        let internal = Internal::new(owned_source, |owned_src| {
            let source = Span::new(owned_src);

            let mi = Header::parse(source, parser);
            let after_header = mi.item.after;

            parser.sectnumlevels = parser.resolve_sectnumlevels();

            let header = mi.item.item;
            let mut warnings = mi.warnings;

            // Derive the `iconsdir` default from `imagesdir`
            // (`{imagesdir}/icons`) now that the header is fully
            // parsed, unless the author set `iconsdir` explicitly
            // in the header (in which case it wins). An entry sets the
            // attribute its name is stored under, so `:Icons Dir:` is such
            // an entry too.
            let iconsdir_set_in_header = header
                .attributes()
                .any(|a| remap_attr_name(a.name().data()) == "iconsdir");

            parser.apply_iconsdir_default(iconsdir_set_in_header);

            // Unfreeze any "flexible" attribute (`sectnums`) that was supplied
            // *set* through the API, now that the header is parsed, so the body
            // may still toggle it. An API-supplied *unset* stays locked. This
            // mirrors the timing of Asciidoctor's `finalize_header` (see
            // `Parser::unlock_flexible_attributes`).
            parser.unlock_flexible_attributes();

            // The document title has been derived from any `title` entry, so
            // the body no longer sees the attribute (Asciidoctor deletes it
            // before converting the body).
            parser.remove_title_attribute();

            let mut maw_blocks = parse_blocks_until(after_header, |_, _| false, parser);

            if !maw_blocks.warnings.is_empty() {
                warnings.append(&mut maw_blocks.warnings);
            }

            // A top-level section that skips level 1 (e.g. a `= Document Title`
            // followed directly by a level-2 heading) is out of sequence, but
            // the section-child boundary check only sees sections nested under
            // another section; flag the document-root case here.
            //
            // Skipped for a title-less document or when `fragment` is set —
            // both are treated as section fragments with no level-0
            // root to sequence against — and when `leveloffset` is
            // in effect, since a shifted (or clamped) effective
            // level no longer reflects the authored level
            // relationship and any degenerate offset is reported on its own.
            if header.title_source().is_some()
                && !parser.is_attribute_set("fragment")
                && parser.level_offset() == 0
            {
                warnings.append(&mut crate::blocks::root_section_sequence_warnings(
                    &maw_blocks.item.item,
                ));
            }

            // Warnings recorded while replacing attribute references (e.g. a
            // reference to a missing attribute under `attribute-missing=warn`)
            // are collected on the parser, where only owned offsets — not
            // borrowed spans — can live. Now that the document's owned source
            // is available, turn each one back into a spanned
            // `Warning`.
            let root = Span::new(owned_src);

            // Warnings raised during preprocessing (e.g. an unresolved include
            // directive) are carried the same way and reconstituted here.
            // Both lists are sliced in one batch each: a document can carry a
            // great many of them, and slicing each from the root on its own
            // would rescan the source for every one.
            let ranges: Vec<_> = preprocessor_warnings
                .iter()
                .map(|pw| pw.offset..pw.offset + pw.len)
                .collect();

            for (pw, source) in preprocessor_warnings
                .into_iter()
                .zip(root.slice_many(&ranges))
            {
                warnings.push(Warning::with_origin(source, pw.warning, pw.origin));
            }

            let substitution_warnings = parser.take_substitution_warnings();
            let ranges: Vec<_> = substitution_warnings
                .iter()
                .map(|sw| sw.offset..sw.offset + sw.len)
                .collect();

            for (sw, source) in substitution_warnings
                .into_iter()
                .zip(root.slice_many(&ranges))
            {
                warnings.push(Warning::new(source, sw.warning));
            }

            let mut blocks = maw_blocks.item.item;
            let mut has_content_blocks = false;
            let mut preamble_split_index: Option<usize> = None;

            // Only look for preamble content if document has a title.
            // Asciidoctor only creates a preamble when there's a document
            // title.
            if header.title().is_some() {
                for (index, block) in blocks.iter().enumerate() {
                    match block {
                        Block::DocumentAttribute(_) => (),

                        // A discrete heading is an ordinary block, not a
                        // section: it neither ends the preamble nor, on its
                        // own, causes one to be created (Asciidoctor keeps a
                        // preamble only when a real section follows it).
                        Block::Section(section)
                            if section.section_type() != SectionType::Discrete =>
                        {
                            if has_content_blocks {
                                preamble_split_index = Some(index);
                            }
                            break;
                        }
                        _ => {
                            has_content_blocks = true;
                        }
                    }
                }
            }

            if let Some(index) = preamble_split_index {
                let mut section_blocks = blocks.split_off(index);

                let preamble = Preamble::from_blocks(blocks, after_header);

                section_blocks.insert(0, Block::Preamble(preamble));
                blocks = section_blocks;
            }

            // An abstract block is not permitted as a direct child of a book
            // document without a doctitle. Asciidoctor's converter excludes
            // such a block's content and warns; the parser keeps the block in
            // the AST (as Asciidoctor does) and records the warning here, for
            // a renderer to act on.
            if matches!(
                &*parser.attribute_value("doctype"),
                InterpretedValue::Value(v) if v == "book"
            ) && header.title().is_none()
            {
                for block in &blocks {
                    if block.declared_style() == Some("abstract")
                        && block.resolved_context().as_ref() == "open"
                    {
                        warnings.push(Warning::new(
                            block.span(),
                            WarningKind::AbstractBlockInBookWithoutDoctitle,
                        ));
                    }
                }
            }

            // Under `doctype: inline`, only the first eligible block is
            // converted, as bare inline content, and everything
            // after it is dropped (the rendering lives on the embed
            // path). A compound or empty candidate has no inline
            // content to emit, so warn here — matching Asciidoctor'
            // s `Document#convert` — and let the embed path render
            // nothing. This runs on the final block list (after any preamble
            // split) and uses the same candidate selection as the renderer, so
            // the two always agree on which block is the candidate.
            if matches!(
                &*parser.attribute_value("doctype"),
                InterpretedValue::Value(v) if v == "inline"
            ) && let Some(first) = first_inline_candidate(blocks.iter())
                && matches!(
                    first.content_model(),
                    ContentModel::Compound | ContentModel::Empty
                )
            {
                warnings.push(Warning::new(
                    first.span(),
                    WarningKind::NoInlineDoctypeCandidate,
                ));
            }

            // The `toc` family of attributes is header-only, so the resolved
            // placement, depth, title, and class are fixed once the header (and
            // body) have been processed. Capture them here, while the parser
            // still holds the document's resolved attribute state.
            let toc = TocConfig::from_parser(parser);

            // Capture the parser's fully-resolved attribute state so it can be
            // read back through the `Document` (via `attribute_value`,
            // `has_attribute`, and `is_attribute_set`) without a `Parser` in
            // hand — the embed path a renderer uses for `convert_document`.
            let mut attributes = parser.snapshot_attributes();

            // Materialize the derived `toc-position` / `toc-placement` /
            // `toc-class` document attributes from the resolved placement into
            // the snapshot (matching Asciidoctor), so they are queryable via
            // `attribute_value` without perturbing the parser's own attribute
            // state — a reused parser must not carry this document's derived
            // TOC values into the next parse, where they would
            // change what `TocMode::from_parser` observes.
            attributes.materialize_toc_attributes(toc.mode);

            // Resolve docinfo from the final attribute state and the parser's
            // configured docinfo file handler (empty when no handler is set).
            let docinfo = Docinfo::resolve(parser);

            // The attribute-expansion limit warns where the first reference
            // is refused, through the same channel as the step's other
            // diagnostics. One channel discards what it records: an attribute
            // list parsed *during* an inline build (a macro's brackets under a
            // `subs=` list without `attributes`) expands references of its own,
            // and the build throws that parse's warnings away as incidental.
            // Should the limit run out there, nothing would be left to say so,
            // so make sure the document still carries the warning, anchored at
            // its start. Docinfo is substituted on the same budget and also
            // discards its warnings, which is why this runs after it.
            if parser.attribute_expansion_exhausted()
                && !warnings
                    .iter()
                    .any(|w| matches!(w.kind, WarningKind::MaxAttributeExpansionExceeded { .. }))
            {
                warnings.push(Warning::new(
                    root.slice(0..0),
                    WarningKind::MaxAttributeExpansionExceeded {
                        limit: parser.attribute_expansion_limit().unwrap_or_default(),
                    },
                ));
            }

            // Warnings are collected in assembly order (header, then blocks,
            // then preprocessor, substitution, and post-parse
            // checks), which is not source order. Put them into
            // source order now so a host can rely on `warnings()`
            // yielding line-ordered diagnostics. See
            // `sort_warnings` for the ordering and its determinism.
            sort_warnings(&mut warnings);

            InternalDependent {
                header,
                blocks,
                source: source.trim_trailing_whitespace(),
                warnings,
                source_map: (*source_map).clone(),
                catalog: parser.take_catalog(),
                frozen_titles: parser.take_frozen_titles(),
                attributes,
                attribute_contents: parser.attribute_contents.clone(),
                toc,
                docinfo,
            }
        });

        // The parse is complete; the document now owns its source map.
        parser.source_map = None;

        Self { internal }
    }

    /// Return the document header.
    pub fn header(&self) -> &Header<'_> {
        &self.internal.borrow_dependent().header
    }

    /// Return the document's authors.
    ///
    /// Authors may be declared on the [author line] or via the `author` /
    /// `author_N` document attributes; this returns the resolved list
    /// regardless of which mechanism was used. The list agrees with the
    /// attributes that describe the authors (`author`, `firstname`, …) as they
    /// stand at the end of the header; see [`Header::authors`].
    ///
    /// [author line]: https://docs.asciidoctor.org/asciidoc/latest/document/author-line/
    pub fn authors(&self) -> &[Author] {
        self.header().authors()
    }

    /// Return the document title, if there was one.
    ///
    /// The title may be the implicit level-0 `= Title`, or it may be supplied
    /// or overridden by a `:doctitle:` or `:title:` [attribute entry],
    /// following Asciidoctor's `Document#doctitle` precedence: a `title`
    /// attribute entry wins over the section title, which a `:doctitle:`
    /// entry may itself supply or override. Consequently this can differ
    /// from [`Header::title`] (the section title): given `= Document Title`
    /// then `:title: Override`, this returns `Override` while
    /// [`Header::title`] returns `Document Title`.
    ///
    /// If the title contains a subtitle, this returns the full, combined title.
    /// Use [`Header::main_title`] and [`Header::subtitle`] (via [`header`]) to
    /// access the partitioned section title.
    ///
    /// This is `None` when the document has no title of its own, where
    /// Asciidoctor's `Document#doctitle` goes on to return the title of the
    /// first section. That is deliberate: a caller that shows this title above
    /// the body would otherwise repeat the section's heading there. A reference
    /// to the document (`<<#>>`) does show the first section's title, as in
    /// Asciidoctor. To get that title, for the HTML `<title>` element say,
    /// read the first [`Block::Section`] among
    /// [`child_blocks`](crate::blocks::FindBlocks::child_blocks) that is not a
    /// [discrete](SectionType::Discrete) heading.
    ///
    /// The title is the output of the parser's inline renderer (HTML by
    /// default; see
    /// [`Parser::with_inline_renderer`](crate::Parser::with_inline_renderer)).
    ///
    /// [attribute entry]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    /// [`header`]: Self::header
    pub fn doctitle(&self) -> Option<&str> {
        self.header().doctitle()
    }

    /// Return the document title (see [`doctitle`]) with any rendered markup
    /// stripped down to plain text, mirroring Ruby Asciidoctor's
    /// `Document#doctitle(sanitize: true)`.
    ///
    /// Use this in contexts where markup is not allowed, such as the text of
    /// a standalone HTML `<title>` element: a title rendered with formatting
    /// (`*bold*`) or an inline macro (`image:...[]`) has that markup removed
    /// rather than passed through verbatim. Returns `None` when there is no
    /// title, matching [`doctitle`].
    ///
    /// [`doctitle`]: Self::doctitle
    pub fn doctitle_sanitized(&self) -> Option<String> {
        self.header().doctitle_sanitized()
    }

    /// Return the document subtitle, if the document title contained one.
    ///
    /// A subtitle is the text following the final subtitle separator (a colon
    /// followed by a space, by default) in the document title. See
    /// [`Header::subtitle`].
    pub fn subtitle(&self) -> Option<&str> {
        self.header().subtitle()
    }

    /// Returns the resolved interpreted value of the named [document
    /// attribute], as of the end of parsing.
    ///
    /// This mirrors [`Parser::attribute_value`] and is the accessor to use for
    /// a parsed document's attributes: the parser reports only its configured
    /// attributes, and this needs no [`Parser`] in hand. The value reflects the
    /// document's final attribute state: built-in defaults, values set in the
    /// header or body, and the current value of any counter of the same name.
    /// An attribute that is not present, or is present but explicitly [unset],
    /// resolves to [`InterpretedValue::Unset`].
    ///
    /// [document attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    /// [`Parser::attribute_value`]: crate::Parser::attribute_value
    pub fn attribute_value(&self, name: &str) -> Cow<'_, InterpretedValue> {
        self.internal
            .borrow_dependent()
            .attributes
            .attribute_value(name)
    }

    /// Returns the inline tree of the named [document attribute]'s value, as of
    /// the end of parsing: the structured form of the text that
    /// [`attribute_value`](Self::attribute_value) returns.
    ///
    /// Author and revision details are document attributes too, so this also
    /// gives the tree of `author`, `author_2`, `email`, `revnumber`, `revdate`,
    /// `revremark` and so on, whether the author line, the revision line, an
    /// attribute entry or the API set them.
    ///
    /// `None` when the attribute has no textual value: it is absent, [unset],
    /// or set without a value.
    ///
    /// # What the tree holds
    ///
    /// The tree holds what the value's text says, and rendering it gives that
    /// text. An attribute value gets only the header substitutions (special
    /// characters and attribute references), so `*bold*` in one is literal
    /// text, as it is in Asciidoctor's output. Such a value is made of
    /// [`Text`] nodes, with a [`CharRef`] node for each escaped `<`, `>` or
    /// `&`.
    ///
    /// Inline formatting needs a value that is wholly a `pass:` macro with
    /// substitutions, such as `pass:q[*bold*]`. Its tree holds the nodes those
    /// substitutions produce. A cross-reference in it is not resolved, as it is
    /// not in the value's text.
    ///
    /// Any other `<`, `>` or `&` that the value holds as output (in a value set
    /// through the API, in `pass:[<b>]`, or taken from another attribute's
    /// formatted value) is a [`Raw`] node, as it is when the attribute is
    /// referenced in content.
    ///
    /// The `doctitle` attribute holds the title before its formatting is
    /// applied. For the title's tree, use [`Header::title_inlines`].
    ///
    /// The tree is built by this call, not by the parse, except that of a
    /// `pass:` macro with substitutions.
    ///
    /// # Example
    ///
    /// ```
    /// use asciidoc_parser::{Parser, inlines::InlineNode};
    ///
    /// let doc = Parser::default().parse("= Guide\n:toc-title: pass:q[*In* this guide]");
    ///
    /// let title = doc.attribute_inlines("toc-title").unwrap();
    /// let [InlineNode::Styled(strong), InlineNode::Text { value, .. }] = title.inlines() else {
    ///     panic!("expected bold text, then plain text");
    /// };
    ///
    /// assert_eq!(strong.children.len(), 1);
    /// assert_eq!(value.as_ref(), " this guide");
    /// ```
    ///
    /// [document attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    /// [`CharRef`]: crate::inlines::InlineNode::CharRef
    /// [`Raw`]: crate::inlines::InlineNode::Raw
    /// [`Text`]: crate::inlines::InlineNode::Text
    pub fn attribute_inlines(&self, name: &str) -> Option<AttributeInlines> {
        let internal = self.internal.borrow_dependent();
        let value = internal.attributes.attribute_value(name);

        Some(AttributeInlines::new(
            value.as_str()?,
            internal.attribute_contents.get(name),
        ))
    }

    /// Returns `true` if the document has a [document attribute] by this name
    /// (whether or not it is set), as of the end of parsing.
    ///
    /// This mirrors [`Parser::has_attribute`].
    ///
    /// [document attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    /// [`Parser::has_attribute`]: crate::Parser::has_attribute
    pub fn has_attribute(&self, name: &str) -> bool {
        self.internal
            .borrow_dependent()
            .attributes
            .has_attribute(name)
    }

    /// Returns `true` if the document has a [document attribute] by this name
    /// which has been set (i.e. is present and not [unset]), as of the end of
    /// parsing.
    ///
    /// This mirrors [`Parser::is_attribute_set`].
    ///
    /// [document attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    /// [unset]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unset-attributes/
    /// [`Parser::is_attribute_set`]: crate::Parser::is_attribute_set
    pub fn is_attribute_set(&self, name: &str) -> bool {
        self.internal
            .borrow_dependent()
            .attributes
            .is_attribute_set(name)
    }

    /// Resolves whether this document's title should be displayed, from the
    /// `showtitle`/`notitle` [document attribute] pair (which are
    /// complements), as of the end of parsing.
    ///
    /// This is the accessor to use on the *embed* path -- rendering a
    /// [`Document`] you already hold, without a [`Parser`] in hand. Use it
    /// instead of reading `notitle` or `showtitle` directly: `notitle` and
    /// `showtitle` are two spellings of one toggle (assigning either updates
    /// the other, per [Asciidoctor#3804]), and precedence between the two
    /// default-then-decide how a raw read of just one name resolves.
    /// Re-deriving that precedence from a direct attribute read is easy to get
    /// subtly wrong.
    ///
    /// `default_shown` decides the outcome when neither attribute is present:
    /// a standalone document shows its title by default, while embedded
    /// output does not.
    ///
    /// [document attribute]: https://docs.asciidoctor.org/asciidoc/latest/attributes/document-attributes/
    /// [Asciidoctor#3804]: https://github.com/asciidoctor/asciidoctor/issues/3804
    pub fn show_title(&self, default_shown: bool) -> bool {
        self.internal
            .borrow_dependent()
            .attributes
            .resolve_show_title(default_shown)
    }

    /// Applies a substitution group to a bare string, resolving `{name}`
    /// references against this document's attributes, and returns the
    /// substituted result.
    ///
    /// This is [`Parser::apply_substitutions`] for a parsed document: the
    /// attribute-references step sees this document's final attribute state —
    /// the same values [`attribute_value`](Self::attribute_value) reports,
    /// including attributes the document defined in its header or body and the
    /// current value of any counter — rather than the parser's configured
    /// attributes. A converter uses it to substitute a fragment the way the
    /// document's own content was substituted, for example a byline or a
    /// caption it assembles itself.
    ///
    /// Everything other than the attributes comes from `parser`: its inline
    /// renderer, safe mode, path resolver and file handlers. Pass the parser
    /// this document was parsed with (or one configured the same way). Neither
    /// `parser` nor this document is modified, and the parser may have parsed
    /// other documents since.
    ///
    /// # Example
    ///
    /// ```
    /// use asciidoc_parser::{Parser, content::SubstitutionGroup};
    ///
    /// let mut parser = Parser::default();
    /// let doc = parser.parse("= Release Notes\n:product: Widget\n\nBody.\n");
    ///
    /// assert_eq!(
    ///     doc.apply_substitutions(&parser, "{product} & more", &SubstitutionGroup::Normal),
    ///     "Widget &amp; more"
    /// );
    ///
    /// // Parsing another document does not change what this one substitutes.
    /// let _other = parser.parse(":product: Gadget\n\nBody.\n");
    /// assert_eq!(
    ///     doc.apply_substitutions(&parser, "{product}", &SubstitutionGroup::Normal),
    ///     "Widget"
    /// );
    /// ```
    ///
    /// [`Parser::apply_substitutions`]: crate::Parser::apply_substitutions
    #[must_use]
    pub fn apply_substitutions(
        &self,
        parser: &Parser,
        text: &str,
        group: &SubstitutionGroup,
    ) -> String {
        parser.apply_substitutions_with(&self.internal.borrow_dependent().attributes, text, group)
    }

    /// Return where (and whether) this document's table of contents is
    /// generated, resolved from the [`toc` attribute].
    ///
    /// [`toc` attribute]: https://docs.asciidoctor.org/asciidoc/latest/toc/
    pub fn toc_mode(&self) -> TocMode {
        self.internal.borrow_dependent().toc.mode
    }

    /// Return the depth of section levels included in this document's table of
    /// contents, resolved from the [`toclevels` attribute] (default `2`).
    ///
    /// [`toclevels` attribute]: https://docs.asciidoctor.org/asciidoc/latest/toc/levels/
    pub fn toc_levels(&self) -> usize {
        self.internal.borrow_dependent().toc.levels
    }

    /// Return the title of this document's table of contents, resolved from the
    /// [`toc-title` attribute] (default _Table of Contents_).
    ///
    /// [`toc-title` attribute]: https://docs.asciidoctor.org/asciidoc/latest/toc/title/
    pub fn toc_title(&self) -> &str {
        &self.internal.borrow_dependent().toc.title
    }

    /// Return the CSS class applied to this document's table of contents
    /// container, resolved from the [`toc-class` attribute]. An explicit,
    /// non-empty `toc-class` is used verbatim; otherwise the default is `toc2`
    /// for a `left`/`right` side-column placement (matching Asciidoctor) and
    /// `toc` for every other placement.
    ///
    /// [`toc-class` attribute]: https://docs.asciidoctor.org/asciidoc/latest/toc/
    pub fn toc_class(&self) -> &str {
        &self.internal.borrow_dependent().toc.class
    }

    /// Return this document's resolved [docinfo] content for `location`.
    ///
    /// [Docinfo] is custom content read from external *docinfo files* and
    /// injected into the head, header, or footer of the converted output. The
    /// returned string is the concatenation of the applicable shared and
    /// private docinfo files (shared first, matching Asciidoctor), with
    /// `docinfosubs` substitutions already applied.
    ///
    /// An empty string is returned when no docinfo applies to the location —
    /// for example when no [`DocinfoFileHandler`] was configured on the parser,
    /// the `docinfo` attribute did not enable that scope/location, or no
    /// matching file was found. Docinfo files are resolved through a
    /// caller-supplied [`DocinfoFileHandler`], since this crate does not read
    /// from the filesystem itself.
    ///
    /// [docinfo]: https://docs.asciidoctor.org/asciidoc/latest/docinfo/
    /// [Docinfo]: https://docs.asciidoctor.org/asciidoc/latest/docinfo/
    /// [`DocinfoFileHandler`]: crate::parser::DocinfoFileHandler
    pub fn docinfo(&self, location: DocinfoLocation) -> &str {
        self.internal.borrow_dependent().docinfo.content(location)
    }

    /// Returns this document's direct (top-level) child blocks.
    ///
    /// This is the internal seed for the
    /// [`FindBlocks`](crate::blocks::FindBlocks) traversal; the public
    /// accessor is
    /// [`FindBlocks::child_blocks`](crate::blocks::FindBlocks::child_blocks).
    pub(crate) fn top_level_blocks(&self) -> &[Block<'_>] {
        &self.internal.borrow_dependent().blocks
    }

    /// Return an iterator over any warnings found during parsing.
    ///
    /// Warnings are yielded in **source order**: by the byte offset of each
    /// warning's [`location`](Warning::location) span in the (preprocessed)
    /// document, so a host can render a line-ordered gutter or pick the "first"
    /// diagnostic without sorting them itself. The order is deterministic;
    /// warnings that share an offset keep a stable relative order. Resolving
    /// cross-references (via [`resolve_references`](Self::resolve_references))
    /// folds its unresolved-reference warnings into this same source order.
    pub fn warnings(&self) -> Warnings<'_> {
        Warnings::new(&self.internal.borrow_dependent().warnings)
    }

    /// Return a [`Span`] describing the entire document source.
    pub fn span(&self) -> Span<'_> {
        self.internal.borrow_dependent().source
    }

    /// Return the source map that tracks original file locations.
    pub fn source_map(&self) -> &SourceMap {
        &self.internal.borrow_dependent().source_map
    }

    /// Translate the start of `span` back to its [`Origin`] in the original
    /// input files: the file, line, and (on verbatim lines) column the author
    /// actually wrote, together with the [`Fidelity`] of the mapping.
    ///
    /// Because a `Span` covers preprocessed source, its own `line`/`col` are
    /// relative to the unified buffer, not any one input file; this resolves
    /// them through the document's [`source_map`](Self::source_map). Pass any
    /// element's span via [`HasSpan::span`], e.g.
    /// `doc.origin_of(block.span())`.
    ///
    /// [`Origin`]: crate::parser::Origin
    /// [`Fidelity`]: crate::parser::Fidelity
    /// [`HasSpan::span`]: crate::HasSpan::span
    pub fn origin_of(&self, span: Span<'_>) -> Origin<'_> {
        self.source_map().origin_of(span)
    }

    /// Return the document catalog for accessing referenceable elements.
    pub fn catalog(&self) -> &Catalog {
        &self.internal.borrow_dependent().catalog
    }

    /// Resolve the document's deferred cross-references using a caller-supplied
    /// [`ReferenceResolver`] and [`InlineRenderer`].
    ///
    /// This is the entry point for multi-document workflows: parse each
    /// document with [`Parser::parse_deferred`], then call this with a
    /// resolver that resolves targets against whatever combined index the
    /// caller has built (this crate does not merge catalogs). The resolver
    /// binds the "from" document, so a single shared resolver can be
    /// parametrized per call site.
    ///
    /// Resolution is non-destructive and may be repeated (e.g. for incremental
    /// builds or multiple output targets): the original target text is
    /// retained, so re-resolving is always possible.
    ///
    /// Each call is a **full, independent resolution sweep**. Every
    /// cross-reference is re-resolved against `resolver`, overwriting any
    /// result from a previous pass, and the returned [`ReferenceWarning`]s
    /// reflect only what *this* `resolver` could not resolve — a prior pass
    /// having resolved a target does not suppress a warning here.
    /// Consequently, resolving with a resolver that knows fewer targets
    /// than an earlier pass (for example, calling this after
    /// [`Parser::parse`] has already auto-resolved against the document's
    /// own catalog) will re-report those now-unknown targets as unresolved.
    /// Multi-document pipelines should therefore start from
    /// [`Parser::parse_deferred`], which does not auto-resolve.
    ///
    /// Each unresolved target is also recorded on the document as a
    /// [`WarningKind::PossibleInvalidReference`] warning, so a host that reads
    /// [`warnings()`](Self::warnings) sees it alongside every other parse-time
    /// diagnostic. Because each sweep is independent, those warnings replace
    /// (rather than accumulate on top of) any left by an earlier sweep.
    ///
    /// # No parser needed
    ///
    /// Resolving a cross-reference changes what its content renders to, so the
    /// affected content is re-rendered here. Everything that re-rendering needs
    /// comes from the document itself: each content retains the document
    /// attributes in force where it was written and the path resolver and
    /// image/SVG file handlers its parse was configured with, and the document
    /// keeps what the parse decided (its catalog, and any section title whose
    /// reference text was fixed while parsing). A document can therefore be
    /// resolved on any thread, after the parser that produced it has been
    /// reused, reconfigured or dropped.
    pub fn resolve_references(
        &mut self,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
    ) -> Vec<ReferenceWarning> {
        self.internal.with_dependent_mut(|_owner, dependent| {
            dependent.resolve_references(Some(resolver), renderer)
        })
    }

    /// Resolve the document's deferred cross-references against its own
    /// catalog.
    ///
    /// This is the single-document convenience path used by [`Parser::parse`].
    pub(crate) fn resolve_against_own_catalog(
        &mut self,
        renderer: &dyn InlineRenderer,
    ) -> Vec<ReferenceWarning> {
        self.internal
            .with_dependent_mut(|_owner, dependent| dependent.resolve_references(None, renderer))
    }
}

impl<'src> InternalDependent<'src> {
    /// One resolution sweep, through `host` or, when there is none, a
    /// [`CatalogResolver`] over the document's own catalog. See
    /// [`Document::resolve_references`].
    fn resolve_references(
        &mut self,
        host: Option<&dyn ReferenceResolver>,
        renderer: &dyn InlineRenderer,
    ) -> Vec<ReferenceWarning> {
        let source = self.source;
        let mut warnings = ReferenceWarnings::default();

        // The footnotes are moved out of the catalog so they can be resolved
        // mutably while the resolvers below borrow the (footnote-free)
        // catalog. Footnotes are never cross-reference *targets*, so their
        // absence does not affect resolution.
        let mut footnotes = self.catalog.take_footnotes();

        let own = CatalogResolver::new(&self.catalog);
        let resolver = host.unwrap_or(&own);

        // Titles are resolved separately, in the order Asciidoctor converts
        // them, so cross-references between titles (forward and circular)
        // coordinate the way its converts-once-and-caches model does. They are
        // resolved ahead of the content, so that every reference that shows a
        // title shows it resolved: see `title_refs`' "The document title" and
        // "References from the body".
        let titles = TitlePass::resolve(
            &self.header,
            &self.blocks,
            &self.toc,
            &self.catalog,
            &self.frozen_titles,
            resolver,
            renderer,
        );

        titles.install_document_title(&mut self.header, renderer, &mut warnings);

        // Every reference in the content that shows a title is given the one
        // just resolved.
        let document_resolver =
            DocumentTitleResolver::for_header(resolver, &self.header, &self.catalog);
        let document_resolver: &dyn ReferenceResolver = match &document_resolver {
            Some(document_resolver) => document_resolver,
            None => resolver,
        };
        let content_resolver = TitleTextResolver::new(document_resolver, &self.catalog, &titles);

        for block in self.blocks.iter_mut() {
            block.resolve_references(&titles, &content_resolver, renderer, &mut warnings);
        }

        // Footnote text is extracted out of block content, so its
        // cross-references are resolved here rather than by the block pass
        // above.
        //
        // The tree's answer for each footnote, folded by the content that
        // defines it during the block walk above. A footnote with an entry
        // here renders from its subtree; one without falls back to its
        // placeholder template. See `FootnoteEntry::resolve_references`.
        let mut folded = crate::document::folds_by_index(warnings.take_footnote_texts());

        for footnote in footnotes.entries.iter_mut() {
            let mine = folded.remove(&footnote.index);
            footnote.resolve_references(&content_resolver, renderer, &mut warnings, source, mine);
        }

        self.catalog.restore_footnotes(footnotes);

        replace_reference_warnings(&mut self.warnings, &mut warnings.doc);

        warnings.host
    }
}

/// Folds the document warnings raised by a resolution sweep into the document's
/// own warning list.
///
/// Each sweep is a full, independent pass, so any unresolved-reference warning
/// left by an earlier sweep is discarded first; otherwise resolving a document
/// twice would report every still-unresolved reference twice.
fn replace_reference_warnings<'src>(
    document_warnings: &mut Vec<Warning<'src>>,
    sweep_warnings: &mut Vec<Warning<'src>>,
) {
    document_warnings
        .retain(|warning| !matches!(warning.kind, WarningKind::PossibleInvalidReference { .. }));

    document_warnings.append(sweep_warnings);

    // A resolution sweep appends its unresolved-reference warnings at the end,
    // so restore source order after folding them in — matching the order
    // established at the end of the parse.
    sort_warnings(document_warnings);
}

/// Stable-sorts `warnings` into source order.
///
/// Warnings are collected in assembly order during the parse (and a reference
/// resolution sweep appends more afterward), which does not match the order the
/// diagnostics appear in the source. The primary key is the byte offset of each
/// warning's [`location`](Warning::location) span in the (preprocessed) document,
/// so a host can render a line-ordered gutter or pick the "first" diagnostic.
///
/// The sort is *stable*, and the tiebreaker is the warning's
/// [`origin`](Warning::origin) line: two warnings anchored to the same document
/// span — several failing `include::` directives inside one AsciiDoc table
/// cell, whose `source` is the enclosing cell's directive line — order by where
/// they actually live, and any remaining ties keep their deterministic assembly
/// order. The result is therefore both source-ordered and stable across runs.
fn sort_warnings(warnings: &mut [Warning<'_>]) {
    warnings.sort_by_key(|warning| {
        (
            warning.location.byte_offset(),
            warning.origin.as_ref().map_or(0, |origin| origin.line),
        )
    });
}

impl<'src> IsBlockSealed<'src> for Document {}

impl<'src> IsBlock<'src> for Document {
    fn content_model(&self) -> ContentModel {
        ContentModel::Compound
    }

    fn raw_context(&self) -> CowStr<'src> {
        "document".into()
    }

    /// Always `None`; read the title line's source from
    /// [`Header::title_source`] instead.
    ///
    /// The trait promises a [`Span`] that outlives the block it was read from,
    /// which a block borrowed from the source can give. A [`Document`] owns
    /// its source, so a span into it cannot outlive the document; the
    /// [`Header`] borrowed through [`Document::header`] hands it out with the
    /// correct, shorter lifetime.
    fn title_source(&self) -> Option<Span<'src>> {
        None
    }

    /// Returns the document title as parsed from the header, as
    /// [`Header::title`] does: the full title (subtitle included) with the
    /// title substitutions applied, whether the title line or the `doctitle`
    /// attribute supplies it. `None` when the document has no title.
    ///
    /// This is the document's own title, matching Asciidoctor's
    /// `Document#title`. It can differ from [`doctitle`](Self::doctitle),
    /// which also honors a `:title:` attribute override: for `= Document
    /// Title` followed by `:title: Override`, this returns `Document Title`
    /// while `doctitle()` returns `Override`.
    fn title(&self) -> Option<&str> {
        self.internal.borrow_dependent().header.title()
    }

    // `title_content` keeps the trait's default of `None` for the same
    // reason as `title_source`: its `Content<'src>` cannot outlive the
    // document that owns the source. The title's inline tree is available
    // from `Header::title_inlines`.

    fn id<'a>(&'a self) -> Option<&'a str>
    where
        'src: 'a,
    {
        // A document ID is assigned with a block attribute line above the
        // document title and is reflected in the Header.
        self.internal.borrow_dependent().header.id()
    }

    fn roles<'a>(&'a self) -> Vec<&'a str>
    where
        'src: 'a,
    {
        // Document role(s) are assigned with a block attribute line above the
        // document title and are reflected in the Header (the default
        // implementation reads `attrlist()`, which a document does not have).
        self.internal.borrow_dependent().header.roles()
    }

    /// Always `None`: a document has no anchor of its own. An ID assigned
    /// above the document title is reported by [`id`](IsBlock::id).
    fn anchor(&self) -> Option<Span<'src>> {
        None
    }

    /// Always `None`: a document has no anchor of its own (see
    /// [`anchor`](IsBlock::anchor)).
    fn anchor_reftext(&self) -> Option<Span<'src>> {
        None
    }

    /// Always `None`: the block attribute line above the document title is
    /// folded into the [`Header`] — its ID into [`id`](IsBlock::id), its
    /// roles into [`roles`](IsBlock::roles) — and document attributes are
    /// read from [`Header::attributes`] or [`Document::attribute_value`].
    fn attrlist(&self) -> Option<&Attrlist<'src>> {
        None
    }
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let dependent = self.internal.borrow_dependent();
        f.debug_struct("Document")
            .field("header", &dependent.header)
            .field("blocks", &DebugSliceReference(&dependent.blocks))
            .field("source", &dependent.source)
            .field("warnings", &DebugSliceReference(&dependent.warnings))
            .field("source_map", &dependent.source_map)
            .field("catalog", &dependent.catalog)
            .finish()
    }
}

/// Returns the first block eligible to be the sole rendered block of an
/// `inline` document.
///
/// A document-attribute entry and a comment (either a `[comment]`-styled block
/// or a `////` comment block) produce no output, so they are transparent here
/// and skipped, mirroring how Asciidoctor drops them before taking `blocks[0]`.
/// The returned block is the one an `inline` document renders (when it holds
/// inline content) or reports as having *no inline candidate* (when it is
/// compound or empty).
///
/// Both the parse-time `no inline candidate` check and the embed-path renderer
/// select the candidate through this function so the two never disagree about
/// which block is the candidate.
pub(crate) fn first_inline_candidate<'a, 'src>(
    blocks: impl Iterator<Item = &'a Block<'src>>,
) -> Option<&'a Block<'src>>
where
    'src: 'a,
{
    blocks.into_iter().find(|b| {
        !matches!(b, Block::DocumentAttribute(_))
            && b.resolved_context().as_ref() != "comment"
            && b.declared_style() != Some("comment")
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::{collections::HashMap, ops::Deref};

    use crate::{
        blocks::{ContentModel, MediaType},
        document::RefType,
        tests::prelude::*,
    };

    #[test]
    fn empty_source() {
        let doc = Parser::default().parse("");

        assert_eq!(doc.content_model(), ContentModel::Compound);
        assert_eq!(doc.raw_context().deref(), "document");
        assert_eq!(doc.resolved_context().deref(), "document");
        assert!(doc.declared_style().is_none());
        assert!(doc.id().is_none());
        assert!(doc.roles().is_empty());
        assert!(doc.title_source().is_none());
        assert!(doc.title().is_none());
        assert!(doc.anchor().is_none());
        assert!(doc.anchor_reftext().is_none());
        assert!(doc.attrlist().is_none());
        assert_eq!(doc.substitution_group(), SubstitutionGroup::Normal);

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
                        offset: 0
                    },
                },
                source: Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0
                },
                blocks: &[],
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    #[test]
    fn is_block_title_delegates_to_header() {
        let doc = Parser::default().parse("[#docid.role]\n= Title: *Sub*\n\nbody\n");

        assert_eq!(doc.doctitle(), Some("Title: <strong>Sub</strong>"));
        assert_eq!(doc.id(), Some("docid"));
        assert_eq!(doc.roles(), ["role"]);

        assert_eq!(doc.title(), Some("Title: <strong>Sub</strong>"));
        assert_eq!(doc.title(), doc.header().title());

        // The title's source and inline tree are read from the header; the
        // trait cannot hand them out from an owned document.
        assert!(IsBlock::title_source(&doc).is_none());
        assert!(doc.title_content().is_none());
        assert_eq!(doc.header().title_source().unwrap().data(), "Title: *Sub*");
        assert!(doc.header().title_inlines().is_some());

        // The block attribute line is folded into the header, not kept as an
        // attrlist or anchor on the document.
        assert!(doc.attrlist().is_none());
        assert!(doc.anchor().is_none());
        assert!(doc.anchor_reftext().is_none());
    }

    #[test]
    fn is_block_title_ignores_title_attribute_override() {
        // `:title:` overrides `doctitle()` but not the header's own title,
        // matching Asciidoctor's `Document#title` vs. `Document#doctitle`.
        let doc = Parser::default().parse("= Document Title\n:title: Override\n\nbody\n");

        assert_eq!(doc.doctitle(), Some("Override"));
        assert_eq!(doc.title(), Some("Document Title"));
    }

    #[test]
    fn is_block_title_from_doctitle_entry() {
        let doc = Parser::default().parse(":doctitle: From Attribute\n\nbody\n");

        assert_eq!(doc.title(), Some("From Attribute"));
        assert_eq!(doc.title(), doc.header().title());
    }

    #[test]
    fn is_block_title_none_without_title() {
        let doc = Parser::default().parse("body\n");

        assert!(doc.title().is_none());
    }

    #[test]
    fn only_spaces() {
        // Trailing whitespace is removed from every line before parsing, so a
        // document holding only spaces is an empty document.
        assert_eq!(
            Parser::default().parse("    "),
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
                        offset: 0
                    },
                },
                source: Span {
                    data: "",
                    line: 1,
                    col: 1,
                    offset: 0
                },
                blocks: &[],
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    #[test]
    fn one_simple_block() {
        let doc = Parser::default().parse("abc");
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
                        offset: 0
                    },
                },
                source: Span {
                    data: "abc",
                    line: 1,
                    col: 1,
                    offset: 0
                },
                blocks: &[Block::Simple(SimpleBlock {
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
                })],
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );

        assert!(doc.anchor().is_none());
        assert!(doc.anchor_reftext().is_none());
    }

    #[test]
    fn two_simple_blocks() {
        assert_eq!(
            Parser::default().parse("abc\n\ndef"),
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
                        offset: 0
                    },
                },
                source: Span {
                    data: "abc\n\ndef",
                    line: 1,
                    col: 1,
                    offset: 0
                },
                blocks: &[
                    Block::Simple(SimpleBlock {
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
                    }),
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "def",
                                line: 3,
                                col: 1,
                                offset: 5,
                            },
                            rendered: "def",
                        },
                        source: Span {
                            data: "def",
                            line: 3,
                            col: 1,
                            offset: 5,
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
                ],
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    #[test]
    fn two_blocks_and_title() {
        assert_eq!(
            Parser::default().parse("= Example Title\n\nabc\n\ndef"),
            Document {
                header: Header {
                    title_source: Some(Span {
                        data: "Example Title",
                        line: 1,
                        col: 3,
                        offset: 2,
                    }),
                    title: Some("Example Title"),
                    attributes: &[],
                    author_line: None,
                    revision_line: None,
                    comments: &[],
                    source: Span {
                        data: "= Example Title",
                        line: 1,
                        col: 1,
                        offset: 0,
                    }
                },
                blocks: &[
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 3,
                                col: 1,
                                offset: 17,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 17,
                        },
                        style: SimpleBlockStyle::Paragraph,
                        title_source: None,
                        title: None,
                        caption: None,
                        number: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                    }),
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "def",
                                line: 5,
                                col: 1,
                                offset: 22,
                            },
                            rendered: "def",
                        },
                        source: Span {
                            data: "def",
                            line: 5,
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
                    })
                ],
                source: Span {
                    data: "= Example Title\n\nabc\n\ndef",
                    line: 1,
                    col: 1,
                    offset: 0
                },
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    #[test]
    fn blank_lines_before_header() {
        let doc = Parser::default().parse("\n\n= Example Title\n\nabc\n\ndef");

        assert_eq!(
            doc,
            Document {
                header: Header {
                    title_source: Some(Span {
                        data: "Example Title",
                        line: 3,
                        col: 3,
                        offset: 4,
                    },),
                    title: Some("Example Title",),
                    attributes: &[],
                    author_line: None,
                    revision_line: None,
                    comments: &[],
                    source: Span {
                        data: "= Example Title",
                        line: 3,
                        col: 1,
                        offset: 2,
                    },
                },
                blocks: &[
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 5,
                                col: 1,
                                offset: 19,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 5,
                            col: 1,
                            offset: 19,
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
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "def",
                                line: 7,
                                col: 1,
                                offset: 24,
                            },
                            rendered: "def",
                        },
                        source: Span {
                            data: "def",
                            line: 7,
                            col: 1,
                            offset: 24,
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
                ],
                source: Span {
                    data: "\n\n= Example Title\n\nabc\n\ndef",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    #[test]
    fn a_discrete_heading_does_not_create_a_preamble() {
        // A discrete heading is an ordinary block: with no real section in the
        // document, the content before it is not wrapped in a preamble
        // (#1635).
        let doc = Parser::default().parse("= Title\n\nintro\n\n[discrete]\n== Not a section\n");

        let contexts: Vec<_> = doc
            .child_blocks()
            .map(|b| b.raw_context().to_string())
            .collect();

        assert_eq!(contexts, ["paragraph", "floating_title"]);
    }

    #[test]
    fn a_discrete_heading_stays_in_the_preamble() {
        // Nor does a discrete heading end the preamble: everything up to the
        // first real section belongs to it.
        let doc = Parser::default()
            .parse("= Title\n\nintro\n\n[discrete]\n== Heading\n\nmore\n\n== Section\n\nbody");

        let blocks: Vec<_> = doc.child_blocks().collect();
        assert_eq!(blocks.len(), 2);

        let preamble = blocks.first().unwrap();
        assert_eq!(preamble.raw_context().as_ref(), "preamble");
        assert_eq!(blocks.last().unwrap().raw_context().as_ref(), "section");

        let preamble: Vec<_> = preamble
            .child_blocks()
            .map(|b| b.raw_context().to_string())
            .collect();

        assert_eq!(preamble, ["paragraph", "floating_title", "paragraph"]);
    }

    #[test]
    fn title_attribute_is_removed_before_the_body() {
        // A `title` entry sets the document title, but Asciidoctor removes the
        // attribute before it converts the body, so `{title}` in body text is
        // unresolved unless the body sets it again (#1672, item 11).
        let doc =
            Parser::default().parse("= T\n:title: Override\n\n{title}\n\n:title: B\n\n{title}");

        assert_eq!(doc.doctitle(), Some("Override"));

        let texts: Vec<_> = doc
            .child_blocks()
            .filter_map(|b| b.rendered_content())
            .collect();

        assert_eq!(texts, ["{title}", "B"]);
        assert_eq!(doc.attribute_value("title"), InterpretedValue::Value("B"));
    }

    #[test]
    fn api_locked_title_attribute_is_removed_but_stays_locked() {
        let doc = Parser::default()
            .with_intrinsic_attribute("title", "API", ModificationContext::ApiOnly)
            .parse("= T\n\n{title}\n\n:title: B\n\n{title}");

        assert_eq!(doc.doctitle(), Some("API"));

        let texts: Vec<_> = doc
            .child_blocks()
            .filter_map(|b| b.rendered_content())
            .collect();

        assert_eq!(texts, ["{title}", "{title}"]);
        assert!(!doc.is_attribute_set("title"));
    }

    #[test]
    fn blank_lines_and_comment_before_header() {
        let doc =
            Parser::default().parse("\n// ignore this comment\n= Example Title\n\nabc\n\ndef");

        assert_eq!(
            doc,
            Document {
                header: Header {
                    title_source: Some(Span {
                        data: "Example Title",
                        line: 3,
                        col: 3,
                        offset: 26,
                    },),
                    title: Some("Example Title",),
                    attributes: &[],
                    author_line: None,
                    revision_line: None,
                    comments: &[Span {
                        data: "// ignore this comment",
                        line: 2,
                        col: 1,
                        offset: 1,
                    },],
                    source: Span {
                        data: "// ignore this comment\n= Example Title",
                        line: 2,
                        col: 1,
                        offset: 1,
                    },
                },
                blocks: &[
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "abc",
                                line: 5,
                                col: 1,
                                offset: 41,
                            },
                            rendered: "abc",
                        },
                        source: Span {
                            data: "abc",
                            line: 5,
                            col: 1,
                            offset: 41,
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
                    Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "def",
                                line: 7,
                                col: 1,
                                offset: 46,
                            },
                            rendered: "def",
                        },
                        source: Span {
                            data: "def",
                            line: 7,
                            col: 1,
                            offset: 46,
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
                ],
                source: Span {
                    data: "\n// ignore this comment\n= Example Title\n\nabc\n\ndef",
                    line: 1,
                    col: 1,
                    offset: 0,
                },
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    #[test]
    fn extra_space_before_title() {
        assert_eq!(
            Parser::default().parse("=   Example Title\n\nabc"),
            Document {
                header: Header {
                    title_source: Some(Span {
                        data: "Example Title",
                        line: 1,
                        col: 5,
                        offset: 4,
                    }),
                    title: Some("Example Title"),
                    attributes: &[],
                    author_line: None,
                    revision_line: None,
                    comments: &[],
                    source: Span {
                        data: "=   Example Title",
                        line: 1,
                        col: 1,
                        offset: 0,
                    }
                },
                blocks: &[Block::Simple(SimpleBlock {
                    content: Content {
                        original: Span {
                            data: "abc",
                            line: 3,
                            col: 1,
                            offset: 19,
                        },
                        rendered: "abc",
                    },
                    source: Span {
                        data: "abc",
                        line: 3,
                        col: 1,
                        offset: 19,
                    },
                    style: SimpleBlockStyle::Paragraph,
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                })],
                source: Span {
                    data: "=   Example Title\n\nabc",
                    line: 1,
                    col: 1,
                    offset: 0
                },
                warnings: &[],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    #[test]
    fn err_bad_header() {
        assert_eq!(
            Parser::default().parse(
                "= Title\nJane Smith <jane@example.com>\nv1, 2025-09-28\nnot an attribute\n"
            ),
            Document {
                header: Header {
                    title_source: Some(Span {
                        data: "Title",
                        line: 1,
                        col: 3,
                        offset: 2,
                    }),
                    title: Some("Title"),
                    attributes: &[],
                    author_line: Some(AuthorLine {
                        authors: &[Author {
                            name: "Jane Smith",
                            firstname: "Jane",
                            middlename: None,
                            lastname: Some("Smith"),
                            email: Some("jane@example.com"),
                        }],
                        source: Span {
                            data: "Jane Smith <jane@example.com>",
                            line: 2,
                            col: 1,
                            offset: 8,
                        },
                    }),
                    revision_line: Some(RevisionLine {
                        revnumber: Some("1",),
                        revdate: "2025-09-28",
                        revremark: None,
                        source: Span {
                            data: "v1, 2025-09-28",
                            line: 3,
                            col: 1,
                            offset: 38,
                        },
                    },),
                    comments: &[],
                    source: Span {
                        data: "= Title\nJane Smith <jane@example.com>\nv1, 2025-09-28",
                        line: 1,
                        col: 1,
                        offset: 0,
                    }
                },
                blocks: &[Block::Simple(SimpleBlock {
                    content: Content {
                        original: Span {
                            data: "not an attribute",
                            line: 4,
                            col: 1,
                            offset: 53,
                        },
                        rendered: "not an attribute",
                    },
                    source: Span {
                        data: "not an attribute",
                        line: 4,
                        col: 1,
                        offset: 53,
                    },
                    style: SimpleBlockStyle::Paragraph,
                    title_source: None,
                    title: None,
                    caption: None,
                    number: None,
                    anchor: None,
                    anchor_reftext: None,
                    attrlist: None,
                })],
                source: Span {
                    data: "= Title\nJane Smith <jane@example.com>\nv1, 2025-09-28\nnot an attribute",
                    line: 1,
                    col: 1,
                    offset: 0
                },
                warnings: &[Warning {
                    location: Span {
                        data: "not an attribute",
                        line: 4,
                        col: 1,
                        offset: 53,
                    },
                    kind: WarningKind::DocumentHeaderNotTerminated,
                },],
                source_map: SourceMap(&[]),
                catalog: Catalog::default(),
            }
        );
    }

    #[test]
    fn err_bad_header_and_bad_macro() {
        let doc = Parser::default().parse("= Title\nJane Smith <jane@example.com>\nv1, 2025-09-28\nnot an attribute\n\n== Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]");

        assert_eq!(
            Document {
                header: Header {
                    title_source: Some(Span {
                        data: "Title",
                        line: 1,
                        col: 3,
                        offset: 2,
                    }),
                    title: Some("Title"),
                    attributes: &[],
                    author_line: Some(AuthorLine {
                        authors: &[Author {
                            name: "Jane Smith",
                            firstname: "Jane",
                            middlename: None,
                            lastname: Some("Smith"),
                            email: Some("jane@example.com"),
                        }],
                        source: Span {
                            data: "Jane Smith <jane@example.com>",
                            line: 2,
                            col: 1,
                            offset: 8,
                        },
                    }),
                    revision_line: Some(RevisionLine {
                        revnumber: Some("1"),
                        revdate: "2025-09-28",
                        revremark: None,
                        source: Span {
                            data: "v1, 2025-09-28",
                            line: 3,
                            col: 1,
                            offset: 38,
                        },
                    },),
                    comments: &[],
                    source: Span {
                        data: "= Title\nJane Smith <jane@example.com>\nv1, 2025-09-28",
                        line: 1,
                        col: 1,
                        offset: 0,
                    }
                },
                blocks: &[
                    Block::Preamble(Preamble {
                        blocks: &[Block::Simple(SimpleBlock {
                            content: Content {
                                original: Span {
                                    data: "not an attribute",
                                    line: 4,
                                    col: 1,
                                    offset: 53,
                                },
                                rendered: "not an attribute",
                            },
                            source: Span {
                                data: "not an attribute",
                                line: 4,
                                col: 1,
                                offset: 53,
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
                            data: "not an attribute",
                            line: 4,
                            col: 1,
                            offset: 53,
                        },
                    },),
                    Block::Section(SectionBlock {
                        level: 1,
                        section_title: Content {
                            original: Span {
                                data: "Section Title",
                                line: 6,
                                col: 4,
                                offset: 74,
                            },
                            rendered: "Section Title",
                        },
                        blocks: &[Block::Media(MediaBlock {
                            kind: MediaType::Image,
                            target: Span {
                                data: "bar",
                                line: 8,
                                col: 8,
                                offset: 96,
                            },
                            macro_attrlist: Attrlist {
                                attributes: &[
                                    ElementAttribute {
                                        name: Some("alt"),
                                        shorthand_items: &[],
                                        value: "Sunset"
                                    },
                                    ElementAttribute {
                                        name: Some("width"),
                                        shorthand_items: &[],
                                        value: "300"
                                    },
                                    ElementAttribute {
                                        name: Some("height"),
                                        shorthand_items: &[],
                                        value: "\"400"
                                    },
                                ],
                                anchor: None,
                                source: Span {
                                    data: "alt=Sunset,width=300,height=\"400",
                                    line: 8,
                                    col: 12,
                                    offset: 100,
                                },
                            },
                            source: Span {
                                data: "image::bar[alt=Sunset,width=300,height=\"400]",
                                line: 8,
                                col: 1,
                                offset: 89,
                            },
                            title_source: None,
                            title: None,
                            caption: None,
                            number: None,
                            anchor: None,
                            anchor_reftext: None,
                            attrlist: None,
                        },),],
                        source: Span {
                            data: "== Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]",
                            line: 6,
                            col: 1,
                            offset: 71,
                        },
                        title_source: None,
                        title: None,
                        anchor: None,
                        anchor_reftext: None,
                        attrlist: None,
                        section_type: SectionType::Normal,
                        section_id: Some("_section_title"),
                        caption: None,
                        section_number: None,
                    },)
                ],
                source: Span {
                    data: "= Title\nJane Smith <jane@example.com>\nv1, 2025-09-28\nnot an attribute\n\n== Section Title\n\nimage::bar[alt=Sunset,width=300,height=\"400]",
                    line: 1,
                    col: 1,
                    offset: 0
                },
                warnings: &[
                    Warning {
                        location: Span {
                            data: "not an attribute",
                            line: 4,
                            col: 1,
                            offset: 53,
                        },
                        kind: WarningKind::DocumentHeaderNotTerminated,
                    },
                    Warning {
                        location: Span {
                            data: "alt=Sunset,width=300,height=\"400",
                            line: 8,
                            col: 12,
                            offset: 100,
                        },
                        kind: WarningKind::AttributeValueMissingTerminatingQuote,
                    },
                ],
                source_map: SourceMap(&[]),
                catalog: Catalog {
                    refs: HashMap::from([(
                        "_section_title",
                        RefEntry {
                            id: "_section_title",
                            reftext: Some("Section Title",),
                            ref_type: RefType::Section,
                        }
                    ),]),
                    reftext_to_id: HashMap::from([("Section Title", "_section_title"),]),
                }
            },
            doc
        );
    }

    #[test]
    fn impl_debug() {
        let doc = Parser::default().parse("= Example Title\n\nabc\n\ndef");

        assert_eq!(
            format!("{doc:#?}"),
            r#"Document {
    header: Header {
        title_source: Some(
            Span {
                data: "Example Title",
                line: 1,
                col: 3,
                offset: 2,
            },
        ),
        title: Some(
            "Example Title",
        ),
        doctitle: Some(
            "Example Title",
        ),
        main_title: Some(
            "Example Title",
        ),
        subtitle: None,
        id: None,
        roles: [],
        attributes: &[],
        author_line: None,
        authors: [],
        revision_line: None,
        comments: &[],
        source: Span {
            data: "= Example Title",
            line: 1,
            col: 1,
            offset: 0,
        },
    },
    blocks: &[
        Block::Simple(
            SimpleBlock {
                content: Content {
                    original: Span {
                        data: "abc",
                        line: 3,
                        col: 1,
                        offset: 17,
                    },
                    rendered: "abc",
                },
                source: Span {
                    data: "abc",
                    line: 3,
                    col: 1,
                    offset: 17,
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
        ),
        Block::Simple(
            SimpleBlock {
                content: Content {
                    original: Span {
                        data: "def",
                        line: 5,
                        col: 1,
                        offset: 22,
                    },
                    rendered: "def",
                },
                source: Span {
                    data: "def",
                    line: 5,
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
            },
        ),
    ],
    source: Span {
        data: "= Example Title\n\nabc\n\ndef",
        line: 1,
        col: 1,
        offset: 0,
    },
    warnings: &[],
    source_map: SourceMap(&[]),
    catalog: Catalog {
        refs: HashMap::from([]),
        reftext_to_id: HashMap::from([]),
        footnotes: [],
        images: [],
        links: [],
        includes: HashMap::from([]),
    },
}"#
        );
    }

    mod attribute_access {
        use crate::{document::InterpretedValue, tests::prelude::*};

        #[test]
        fn built_in_default() {
            // `doctype` is a built-in attribute with a default of `article`; it
            // should read back through the `Document` even though the source
            // never sets it.
            let doc = Parser::default().parse("Hello.");

            assert!(doc.has_attribute("doctype"));
            assert!(doc.is_attribute_set("doctype"));
            assert_eq!(
                doc.attribute_value("doctype"),
                InterpretedValue::Value("article".to_string())
            );
        }

        #[test]
        fn header_set_attribute() {
            let doc = Parser::default().parse("= Title\n:lang: fr\n\nBonjour.");

            assert!(doc.has_attribute("lang"));
            assert!(doc.is_attribute_set("lang"));
            assert_eq!(
                doc.attribute_value("lang"),
                InterpretedValue::Value("fr".to_string())
            );
        }

        #[test]
        fn body_set_attribute() {
            // An attribute set in the document body (not the header) is part of
            // the final resolved state and must be visible on the `Document`.
            let doc = Parser::default().parse("First paragraph.\n\n:foo: bar\n\nSecond paragraph.");

            assert!(doc.has_attribute("foo"));
            assert!(doc.is_attribute_set("foo"));
            assert_eq!(
                doc.attribute_value("foo"),
                InterpretedValue::Value("bar".to_string())
            );
        }

        #[test]
        fn set_flag_attribute() {
            // A bare `:sectnums:` turns the attribute on without a value, which
            // keeps it distinct from `:sectnums: all` (that one also numbers
            // special sections).
            let doc = Parser::default().parse("= Title\n:sectnums:\n\nBody.");

            assert!(doc.has_attribute("sectnums"));
            assert!(doc.is_attribute_set("sectnums"));
            assert_eq!(doc.attribute_value("sectnums"), InterpretedValue::Set);

            let doc = Parser::default().parse("= Title\n:sectnums: all\n\nBody.");

            assert_eq!(
                doc.attribute_value("sectnums"),
                InterpretedValue::Value("all".to_string())
            );
        }

        #[test]
        fn unset_attribute() {
            // `sectnums` exists in the built-in table but is unset by default.
            let doc = Parser::default().parse("Hello.");

            assert!(doc.has_attribute("sectnums"));
            assert!(!doc.is_attribute_set("sectnums"));
            assert_eq!(doc.attribute_value("sectnums"), InterpretedValue::Unset);
        }

        #[test]
        fn explicitly_unset_attribute() {
            // `:!sectnums:` explicitly unsets an otherwise-set attribute: it is
            // present but not set.
            let doc = Parser::default().parse("= Title\n:sectnums:\n:!sectnums:\n\nBody.");

            assert!(doc.has_attribute("sectnums"));
            assert!(!doc.is_attribute_set("sectnums"));
            assert_eq!(doc.attribute_value("sectnums"), InterpretedValue::Unset);
        }

        #[test]
        fn absent_attribute() {
            let doc = Parser::default().parse("Hello.");

            assert!(!doc.has_attribute("no-such-attribute"));
            assert!(!doc.is_attribute_set("no-such-attribute"));
            assert_eq!(
                doc.attribute_value("no-such-attribute"),
                InterpretedValue::Unset
            );
        }

        #[test]
        fn matches_parser_state() {
            // The values read back through the `Document` must equal what the
            // `Parser` itself reports after `parse`.
            let mut parser = Parser::default();
            let doc = parser.parse("= Title\n:lang: de\n:sectnums:\n\nBody.");

            for name in [
                "lang",
                "sectnums",
                "doctype",
                "notitle",
                "no-such-attribute",
            ] {
                assert_eq!(doc.attribute_value(name), parser.attribute_value(name));
                assert_eq!(doc.has_attribute(name), parser.has_attribute(name));
                assert_eq!(doc.is_attribute_set(name), parser.is_attribute_set(name));
            }
        }

        #[test]
        fn matches_parser_state_for_masked_docdir_and_docfile() {
            // Under `SafeMode::Server` the `Document` snapshot must report the
            // same masked `docdir` / `docfile` the parser does, so the host
            // path never leaks through the public
            // `Document::attribute_value` (#735).
            let mut parser = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_intrinsic_attribute("docdir", "/some/dir", ModificationContext::ApiOnly)
                .with_intrinsic_attribute(
                    "docfile",
                    "/some/dir/sample.adoc",
                    ModificationContext::ApiOnly,
                );
            let doc = parser.parse("Body.");

            for name in ["docdir", "docfile"] {
                assert_eq!(doc.attribute_value(name), parser.attribute_value(name));
                assert_eq!(doc.has_attribute(name), parser.has_attribute(name));
                assert_eq!(doc.is_attribute_set(name), parser.is_attribute_set(name));
            }

            assert_eq!(
                doc.attribute_value("docdir"),
                InterpretedValue::Value(String::new())
            );
            assert_eq!(
                doc.attribute_value("docfile"),
                InterpretedValue::Value("sample.adoc".to_string())
            );
        }

        #[test]
        fn counter_value() {
            // A counter's current value is part of the resolved attribute state
            // and supersedes any like-named attribute.
            let doc = Parser::default().parse("{counter:my-counter}\n\n{counter:my-counter}");

            assert!(doc.has_attribute("my-counter"));
            assert!(doc.is_attribute_set("my-counter"));
            assert_eq!(
                doc.attribute_value("my-counter"),
                InterpretedValue::Value("2".to_string())
            );
        }
    }

    mod show_title {
        use crate::{parser::ModificationContext, tests::prelude::*};

        #[test]
        fn default_shown_decides_when_neither_attribute_is_present() {
            let doc = Parser::default().parse("= Title\n\nBody.");

            assert!(doc.show_title(true));
            assert!(!doc.show_title(false));
        }

        #[test]
        fn header_notitle_hides_the_title() {
            let doc = Parser::default().parse("= Title\n:notitle:\n\nBody.");

            assert!(!doc.show_title(true));
        }

        #[test]
        fn header_notitle_entry_shows_title_when_showtitle_is_api_hard_unset() {
            // Issue #1148 (reopened): a hard-unset `showtitle` lock
            // (`Options::unset("showtitle")`) combined with an unrelated
            // document `:!notitle:` entry must still resolve to showing the
            // title end-to-end through the `Document` accessor (parity
            // oracle: `test/document_test.rb`, "should be able to enable
            // doctitle for embedded document", case
            // `[{ 'showtitle' => false }, [':!notitle:']]`).
            let doc = Parser::default()
                .with_intrinsic_attribute_bool("showtitle", false, ModificationContext::ApiOnly)
                .parse("= Document Title\n:!notitle:\n\nBody.");

            assert!(doc.show_title(false));
        }

        #[test]
        fn header_showtitle_entry_shows_title_when_notitle_is_api_hard_unset() {
            // Mirror of the above, in the other direction (same Ruby test,
            // case `[{ 'notitle' => nil }, [':!showtitle:']]`).
            let doc = Parser::default()
                .with_intrinsic_attribute_bool("notitle", false, ModificationContext::ApiOnly)
                .parse("= Document Title\n:!showtitle:\n\nBody.");

            assert!(doc.show_title(false));
        }

        #[test]
        fn matches_parser_state() {
            let mut parser = Parser::default().with_intrinsic_attribute_bool(
                "showtitle",
                false,
                ModificationContext::ApiOnly,
            );
            let doc = parser.parse("= Title\n:!notitle:\n\nBody.");

            assert_eq!(doc.show_title(false), parser.resolve_show_title(false));
            assert_eq!(doc.show_title(true), parser.resolve_show_title(true));
        }
    }

    mod apply_substitutions {
        use crate::{
            Parser,
            content::{SubstitutionGroup, SubstitutionStep},
            parser::ModificationContext,
        };

        #[test]
        fn resolves_attributes_the_document_defined() {
            let mut parser = Parser::default();
            let doc = parser.parse(":product: Widget\n\nBody.");

            assert_eq!(
                doc.apply_substitutions(&parser, "{product} & more", &SubstitutionGroup::Normal),
                "Widget &amp; more"
            );
        }

        #[test]
        fn sees_the_configured_baseline_too() {
            let mut parser = Parser::default().with_intrinsic_attribute(
                "vendor",
                "Acme",
                ModificationContext::Anywhere,
            );
            let doc = parser.parse(":product: Widget\n\nBody.");

            assert_eq!(
                doc.apply_substitutions(&parser, "{vendor} {product}", &SubstitutionGroup::Normal),
                "Acme Widget"
            );
        }

        #[test]
        fn is_unaffected_by_a_later_parse() {
            let mut parser = Parser::default();
            let first = parser.parse(":product: Widget\n\nBody.");
            let second = parser.parse(":product: Gadget\n\nBody.");

            assert_eq!(
                first.apply_substitutions(&parser, "{product}", &SubstitutionGroup::Normal),
                "Widget"
            );
            assert_eq!(
                second.apply_substitutions(&parser, "{product}", &SubstitutionGroup::Normal),
                "Gadget"
            );
        }

        #[test]
        fn does_not_need_the_parser_that_parsed_it() {
            let doc = Parser::default().parse(":product: Widget\n\nBody.");

            assert_eq!(
                doc.apply_substitutions(
                    &Parser::default(),
                    "{product}",
                    &SubstitutionGroup::Normal
                ),
                "Widget"
            );
        }

        #[test]
        fn sees_the_document_counter_values() {
            let mut parser = Parser::default();
            let doc = parser.parse("{counter:step}{counter:step}\n");

            assert_eq!(
                doc.apply_substitutions(&parser, "{step}", &SubstitutionGroup::Normal),
                "2"
            );

            // Advancing a counter in the fragment changes neither the
            // document nor the parser.
            assert_eq!(
                doc.apply_substitutions(&parser, "{counter:step}", &SubstitutionGroup::Normal),
                "3"
            );
            assert_eq!(
                doc.apply_substitutions(&parser, "{counter:step}", &SubstitutionGroup::Normal),
                "3"
            );
            assert_eq!(
                doc.attribute_value("step"),
                crate::document::InterpretedValue::Value("2".to_owned())
            );
        }

        #[test]
        fn does_not_modify_the_parser() {
            let mut parser = Parser::default();
            let doc = parser.parse("= Title\n\nBody.");
            let other = Parser::default().parse(":product: Widget\n\nBody.");

            assert_eq!(
                other.apply_substitutions(&parser, "{product}", &SubstitutionGroup::Normal),
                "Widget"
            );
            assert!(!parser.has_attribute("product"));
            assert!(!doc.has_attribute("product"));
        }

        #[test]
        fn uses_the_parser_configuration_for_the_steps() {
            let doc = Parser::default().parse(":name: O'Brien (C)\n\nBody.");
            let replacements = SubstitutionGroup::Custom(vec![
                SubstitutionStep::AttributeReferences,
                SubstitutionStep::CharacterReplacements,
            ]);

            assert_eq!(
                doc.apply_substitutions(&Parser::default(), "{name}", &replacements),
                "O&#8217;Brien &#169;"
            );
        }

        #[test]
        fn locked_counter_is_unaffected_by_a_later_parse() {
            // A counter whose attribute is locked runs on parser-private state
            // the document does not snapshot; a later parse must not advance
            // where a fragment's counter starts.
            let mut parser = Parser::default().with_intrinsic_attribute(
                "step",
                "0",
                ModificationContext::ApiOnly,
            );
            let doc = parser.parse("Body.");

            assert_eq!(
                doc.apply_substitutions(&parser, "{counter:step}", &SubstitutionGroup::Normal),
                "1"
            );

            let _ = parser.parse("{counter:step}\n");

            assert_eq!(
                doc.apply_substitutions(&parser, "{counter:step}", &SubstitutionGroup::Normal),
                "1"
            );
        }
    }

    /// The document title takes part in both resolution passes: it is
    /// resolved ahead of everything else, as a standalone conversion in
    /// Asciidoctor converts it first, and every other reference that shows
    /// it shows it resolved. The expected values are Asciidoctor 2.0.26's
    /// (standalone conversion).
    mod document_title_references {
        #![allow(clippy::indexing_slicing)]
        #![allow(clippy::panic)]

        use std::collections::HashMap;

        use crate::{
            blocks::{Block, TableCellContent},
            inlines::InlineNode,
            parser::{
                CatalogResolver, HtmlInlineRenderer, ReferenceResolver, ResolutionContext,
                ResolvedReference,
            },
            tests::prelude::*,
        };

        /// The `(id, title)` of every section, in document order.
        fn section_titles(doc: &crate::Document) -> Vec<(Option<&str>, &str)> {
            all_sections(doc)
                .into_iter()
                .map(|section| (section.id(), section.section_title()))
                .collect()
        }

        /// The first block in document order whose context is `context`,
        /// recursing into nested blocks.
        fn first_block<'a>(doc: &'a crate::Document, context: &str) -> &'a Block<'a> {
            fn walk<'a>(
                mut blocks: impl Iterator<Item = &'a Block<'a>>,
                context: &str,
            ) -> Option<&'a Block<'a>> {
                blocks.find_map(|block| {
                    if block.resolved_context().as_ref() == context {
                        Some(block)
                    } else {
                        walk(block.child_blocks(), context)
                    }
                })
            }

            walk(doc.child_blocks(), context).unwrap()
        }

        /// The first AsciiDoc table cell's shown title and the rendered text
        /// of its paragraphs.
        fn first_cell(doc: &crate::Document) -> (Option<&str>, Vec<&str>) {
            let Block::Table(table) = first_block(doc, "table") else {
                panic!("expected a table");
            };

            let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
                panic!("expected an AsciiDoc cell");
            };

            let paragraphs = cell
                .blocks()
                .iter()
                .filter_map(Block::rendered_content)
                .collect();

            (cell.title(), paragraphs)
        }

        fn unresolved_targets(doc: &crate::Document) -> Vec<String> {
            doc.warnings()
                .filter_map(|warning| match &warning.kind {
                    WarningKind::PossibleInvalidReference { target } => Some(target.clone()),
                    _ => None,
                })
                .collect()
        }

        #[test]
        fn a_reference_to_the_whole_document_shows_the_resolved_title() {
            let doc =
                Parser::default().parse("= Doc <<later>>\n\nSee <<#>>.\n\n[#later]\n== Later");

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#">Doc Later</a>."##]
            );
            assert!(unresolved_targets(&doc).is_empty());
        }

        #[test]
        fn a_reference_to_the_document_id_shows_the_resolved_title() {
            let doc = Parser::default().parse(
                "[#top]\n= Doc <<later>>\n\nSee xref:top[] and xref:top[Shown].\n\n[#later]\n== Later",
            );

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#top">Doc Later</a> and <a href="#top">Shown</a>."##]
            );
        }

        #[test]
        fn the_documents_reftext_is_shown_in_place_of_the_title() {
            let doc = Parser::default()
                .parse("[reftext=Ref]\n= Doc <<later>>\n\nSee <<#>>.\n\n[#later]\n== Later");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">Later</a>"##)
            );
            assert_eq!(rendered_paragraphs(&doc), [r##"See <a href="#">Ref</a>."##]);
        }

        #[test]
        fn a_reference_to_the_document_keeps_the_resolved_title_markup() {
            // As in Asciidoctor 2.0.26, the resolved title keeps its markup;
            // only the anchors' tags are dropped.
            let doc = Parser::default().parse(
                "[#top]\n= *Bold* <<later>> https://example.org\n\nSee <<#>> and <<top>>.\n\n[#later]\n== Later",
            );

            assert_eq!(
                rendered_paragraphs(&doc),
                [concat!(
                    r##"See <a href="#"><strong>Bold</strong> Later https://example.org</a>"##,
                    r##" and <a href="#top"><strong>Bold</strong> Later https://example.org</a>."##,
                )]
            );
        }

        #[test]
        fn a_title_entry_leaves_references_to_the_document_on_the_title() {
            // The body is converted once the `title` attribute is gone, so a
            // reference to the document, as a whole or by its ID, shows the
            // header title.
            let doc = Parser::default().parse(
                "[#top]\n= Doc <<later>>\n:title: Over\n\nSee <<top>> and <<#>>.\n\n[#later]\n== Later",
            );

            assert_eq!(doc.doctitle(), Some("Over"));
            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#top">Doc Later</a> and <a href="#">Doc Later</a>."##]
            );
        }

        #[test]
        fn a_title_entry_keeps_a_generated_id_from_freezing_the_title() {
            // While Asciidoctor parses the document, a reference to it shows
            // the `title` attribute, so generating the heading's ID never
            // converts the header title: it resolves once the catalog is
            // complete, with no warning, as do the body's references. (The
            // heading itself shows `Over` there, giving `_intro_over`; here a
            // reference to the document shows its title at parse time too.)
            for source in [
                "[#top]\n= Doc <<later>>\n:title: Over\n\n== Intro <<top>>\n\nSee <<top>>.\n\n[#later]\n== Later",
                "= Doc <<later>>\n:title: Over\n\n== Intro <<#>>\n\nSee <<#>>.\n\n[#later]\n== Later",
            ] {
                let doc = Parser::default().parse(source);

                assert_eq!(
                    doc.header().title(),
                    Some(r##"Doc <a href="#later">Later</a>"##),
                    "{source:?}"
                );
                assert_eq!(doc.doctitle(), Some("Over"));
                assert_eq!(rendered_paragraphs(&doc).len(), 1);
                assert!(rendered_paragraphs(&doc)[0].contains(">Doc Later</a>."));
                assert!(unresolved_targets(&doc).is_empty());
            }
        }

        #[test]
        fn a_section_title_referencing_the_document_shows_the_resolved_title() {
            let doc = Parser::default().parse(
                "[#top]\n= Doc <<later>>\n\n[#intro]\n== Intro <<top>>\n\n[#later]\n== Later",
            );

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">Later</a>"##)
            );
            assert_eq!(
                section_titles(&doc),
                [
                    (Some("intro"), r##"Intro <a href="#top">Doc Later</a>"##),
                    (Some("later"), "Later"),
                ]
            );
        }

        #[test]
        fn a_block_title_referencing_the_document_shows_the_resolved_title() {
            let doc = Parser::default()
                .parse("= Doc <<later>>\n\n.Block <<#>>\n====\nEx.\n====\n\n[#later]\n== Later");

            let example = first_block(&doc, "example");

            assert_eq!(
                example.title(),
                Some(r##"Block <a href="#">Doc Later</a>"##)
            );
        }

        #[test]
        fn a_footnote_referencing_the_document_shows_the_resolved_title() {
            let doc = Parser::default()
                .parse("= Doc <<later>>\n\nSee footnote:[In <<#>>.]\n\n[#later]\n== Later");

            let footnotes = doc.catalog().footnotes();
            assert_eq!(footnotes.len(), 1);
            assert_eq!(footnotes[0].text, r##"In <a href="#">Doc Later</a>."##);
        }

        #[test]
        fn a_cycle_through_the_document_id_is_bracketed() {
            let doc = Parser::default().parse("[#top]\n= Doc <<s>>\n\n[#s]\n== Section <<top>>");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#s">Section [top]</a>"##)
            );
            assert_eq!(
                section_titles(&doc),
                [(Some("s"), r##"Section <a href="#top">[top]</a>"##)]
            );
        }

        #[test]
        fn a_cycle_through_the_whole_document_falls_back_to_top() {
            let doc = Parser::default().parse("= Doc <<later>>\n\n[#later]\n== Later <<#>>");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">Later [^top]</a>"##)
            );
            assert_eq!(
                doc.doctitle_sanitized().as_deref(),
                Some("Doc Later [^top]")
            );
            assert_eq!(
                section_titles(&doc),
                [(Some("later"), r##"Later <a href="#">[^top]</a>"##)]
            );
        }

        // A reference in the title to the document itself takes the title,
        // converted for that link text, which shows the reference in brackets.
        // Asciidoctor caches the title's own conversion over that one.

        #[test]
        fn a_reference_to_the_document_id_in_its_title_shows_the_title() {
            let doc = Parser::default().parse("[#top]\n= Title <<top>>");

            assert_eq!(
                doc.header().title(),
                Some(r##"Title <a href="#top">Title [top]</a>"##)
            );
            assert_eq!(
                doc.doctitle_sanitized().as_deref(),
                Some("Title Title [top]")
            );
        }

        #[test]
        fn a_reference_to_the_whole_document_in_its_title_shows_the_title() {
            let doc = Parser::default().parse("= Doc <<#>>\n\nSee <<#>>.");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#">Doc [^top]</a>"##)
            );
            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#">Doc Doc [^top]</a>."##]
            );
        }

        #[test]
        fn a_second_reference_to_the_document_in_its_title_takes_the_same_text() {
            let doc = Parser::default().parse("= Doc <<#>> <<#>>");

            assert_eq!(
                doc.header().title(),
                Some(
                    r##"Doc <a href="#">Doc [^top] [^top]</a> <a href="#">Doc [^top] [^top]</a>"##
                )
            );
        }

        #[test]
        fn both_references_to_the_document_in_its_title_take_the_same_text() {
            let doc = Parser::default().parse("[#top]\n= Doc <<#>> and <<top>>");

            assert_eq!(
                doc.header().title(),
                Some(
                    r##"Doc <a href="#">Doc [^top] and [top]</a> and <a href="#top">Doc [^top] and [top]</a>"##
                )
            );
        }

        #[test]
        fn a_reference_to_the_document_in_its_title_shows_its_reftext() {
            let doc = Parser::default().parse("[reftext=R]\n= Doc <<#>>");

            assert_eq!(doc.header().title(), Some(r##"Doc <a href="#">R</a>"##));
        }

        // A title the document title references is converted for that link
        // text, so the references *it* holds are bracketed, in the document
        // title and in its own heading alike.

        #[test]
        fn a_chain_two_deep_through_the_title_shows_the_inner_reference_in_brackets() {
            let doc = Parser::default()
                .parse("= Doc <<s1>> <<s2>>\n\n[#s1]\n== First\n\n[#s2]\n=== Nested <<s1>>");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#s1">First</a> <a href="#s2">Nested [s1]</a>"##)
            );
            assert_eq!(
                section_titles(&doc),
                [
                    (Some("s1"), "First"),
                    (Some("s2"), r##"Nested <a href="#s1">[s1]</a>"##),
                ]
            );
        }

        #[test]
        fn what_shows_the_title_shows_the_inner_reference_in_brackets() {
            let doc = Parser::default()
                .parse("= Doc <<s2>>\n\nSee <<#>>.\n\n[#s1]\n== First\n\n[#s2]\n== S2 <<s1>>");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#s2">S2 [s1]</a>"##)
            );
            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#">Doc S2 [s1]</a>."##]
            );
            assert_eq!(
                section_titles(&doc)[1],
                (Some("s2"), r##"S2 <a href="#s1">[s1]</a>"##)
            );
        }

        #[test]
        fn a_later_reference_to_the_document_id_takes_the_title_as_first_converted() {
            let doc = Parser::default().parse(
                "[#top]\n= Doc <<s1>>\n\n[#s1]\n== First <<s2>>\n\n[#s2]\n== Second\n\n[#c]\n== C <<top>>",
            );

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#s1">First [s2]</a>"##)
            );
            assert_eq!(
                section_titles(&doc),
                [
                    (Some("s1"), r##"First <a href="#s2">[s2]</a>"##),
                    (Some("s2"), "Second"),
                    (Some("c"), r##"C <a href="#top">Doc First [s2]</a>"##),
                ]
            );
        }

        #[test]
        fn a_section_id_generated_from_the_title_freezes_it() {
            // The section's ID is generated while the document is parsed,
            // which converts the document title before `later` is known, and
            // while a reference's own text is being worked out, so its
            // reference is bracketed. That conversion is the one that stands.
            let doc =
                Parser::default().parse("= Doc <<later>>\n\n== Intro <<#>>\n\n[#later]\n== Later");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">[later]</a>"##)
            );
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Doc [later]"));
            assert_eq!(
                section_titles(&doc),
                [
                    (
                        Some("_intro_doc_later"),
                        r##"Intro <a href="#">Doc [later]</a>"##
                    ),
                    (Some("later"), "Later"),
                ]
            );
            assert_eq!(unresolved_targets(&doc), ["later"]);
        }

        #[test]
        fn a_section_id_generated_through_the_document_id_freezes_the_title() {
            let doc = Parser::default()
                .parse("[#top]\n= Doc <<later>>\n\n== Intro <<top>>\n\n[#later]\n== Later");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">[later]</a>"##)
            );
            assert_eq!(
                section_titles(&doc),
                [
                    (
                        Some("_intro_doc_later"),
                        r##"Intro <a href="#top">Doc [later]</a>"##
                    ),
                    (Some("later"), "Later"),
                ]
            );
            assert_eq!(unresolved_targets(&doc), ["later"]);
        }

        #[test]
        fn a_frozen_title_keeps_a_known_target_bracketed_everywhere() {
            let doc = Parser::default()
                .parse("= Doc <<s1>>\n\n[#s1]\n== First\n\n== Intro <<#>>\n\nSee <<#>>.");

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#s1">[s1]</a>"##)
            );
            assert_eq!(
                section_titles(&doc),
                [
                    (Some("s1"), "First"),
                    (Some("_intro_doc_s1"), r##"Intro <a href="#">Doc [s1]</a>"##),
                ]
            );
            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#">Doc [s1]</a>."##]
            );
            assert!(unresolved_targets(&doc).is_empty());
        }

        #[test]
        fn a_title_frozen_once_serves_every_later_demand() {
            let doc = Parser::default()
                .parse("= Doc <<s1>>\n\n[#s1]\n== First\n\n== Intro <<#>>\n\n== Again <<#>>");

            assert_eq!(
                section_titles(&doc),
                [
                    (Some("s1"), "First"),
                    (Some("_intro_doc_s1"), r##"Intro <a href="#">Doc [s1]</a>"##),
                    (Some("_again_doc_s1"), r##"Again <a href="#">Doc [s1]</a>"##),
                ]
            );
        }

        #[test]
        fn a_frozen_title_keeps_explicit_reference_text() {
            let doc =
                Parser::default().parse("= Doc <<s1,One>>\n\n[#s1]\n== First\n\n== Intro <<#>>");

            assert_eq!(doc.header().title(), Some(r##"Doc <a href="#s1">One</a>"##));
            assert_eq!(
                section_titles(&doc),
                [
                    (Some("s1"), "First"),
                    (Some("_intro_doc_one"), r##"Intro <a href="#">Doc One</a>"##),
                ]
            );
        }

        #[test]
        fn a_title_with_a_cross_document_reference_is_never_frozen() {
            // The section's ID is the one Asciidoctor generates. The title is
            // not frozen, as a section heading with a cross-document reference
            // is not (see `title_freeze`): only a host's resolver can resolve
            // that reference, so a later sweep must be free to. Asciidoctor,
            // which has no such resolver, keeps `[s1]` in both titles.
            let source = "= Doc xref:other.adoc[] <<s1>>\n\n[#s1]\n== First\n\n== Intro <<#>>";
            let mut doc = Parser::default().parse(source);

            assert_eq!(section_titles(&doc)[1].0, Some("_intro_doc_other_html_s1"));
            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="other.html">other.html</a> <a href="#s1">First</a>"##)
            );

            struct RewritingResolver(crate::document::Catalog);

            impl ReferenceResolver for RewritingResolver {
                fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
                    match context.derived {
                        Some(derived) => Some(ResolvedReference::new(
                            format!("/en/{}", derived.href),
                            Some(derived.text.clone()),
                        )),
                        None => CatalogResolver::new(&self.0).resolve(context),
                    }
                }
            }

            let resolver = RewritingResolver(doc.catalog().clone());
            doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="/en/other.html">other.html</a> <a href="#s1">First</a>"##)
            );
        }

        #[test]
        fn a_heading_that_shows_a_title_never_frozen_is_never_frozen() {
            // The first section's heading shows the document title, converted
            // as it generates the section's ID. Generating the second section's
            // ID demands the first, which is then given that conversion. The
            // document title is never frozen, since it holds a cross-document
            // reference, so the first section must not be either: a later
            // sweep that resolves the reference differently changes both. The
            // IDs are fixed at parse time. Asciidoctor 2.0.26 gives the same
            // headings and IDs.
            let source = "[#top]\n= Doc xref:other.adoc[]\n\n== First <<top>>\n\n== Second <<_first_doc_other_html>>\n\nSee <<top>>.";
            let mut doc = Parser::default().parse(source);

            assert_eq!(
                section_titles(&doc),
                [
                    (
                        Some("_first_doc_other_html"),
                        r##"First <a href="#top">Doc other.html</a>"##
                    ),
                    (
                        Some("_second_first_doc_other_html"),
                        r##"Second <a href="#_first_doc_other_html">First Doc other.html</a>"##
                    ),
                ]
            );

            struct RenamingResolver(crate::document::Catalog);

            impl ReferenceResolver for RenamingResolver {
                fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
                    match context.derived {
                        Some(_) => Some(ResolvedReference::new(
                            "/en/other.html".to_owned(),
                            Some("Other".to_owned()),
                        )),
                        None => CatalogResolver::new(&self.0).resolve(context),
                    }
                }
            }

            let resolver = RenamingResolver(doc.catalog().clone());
            doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="/en/other.html">Other</a>"##)
            );
            assert_eq!(
                section_titles(&doc),
                [
                    (
                        Some("_first_doc_other_html"),
                        r##"First <a href="#top">Doc Other</a>"##
                    ),
                    (
                        Some("_second_first_doc_other_html"),
                        r##"Second <a href="#_first_doc_other_html">First Doc Other</a>"##
                    ),
                ]
            );
            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#top">Doc Other</a>."##]
            );
        }

        #[test]
        fn a_title_demanded_for_link_text_shows_the_document_title_in_brackets() {
            // Generating the second section's ID demands `s` for link text, so
            // the reference in it to the document shows `[top]`, not the
            // document title. `s` is then frozen: what it shows no longer
            // depends on the title a later sweep can change. Asciidoctor
            // 2.0.26 gives the same headings and IDs.
            let source = "[#top]\n= Doc xref:other.adoc[]\n\n[#s]\n== First <<top>>\n\n== Second <<s>>\n\nSee <<top>>.";
            let mut doc = Parser::default().parse(source);

            let expected = [
                (Some("s"), r##"First <a href="#top">[top]</a>"##),
                (
                    Some("_second_first_top"),
                    r##"Second <a href="#s">First [top]</a>"##,
                ),
            ];

            assert_eq!(section_titles(&doc), expected);

            struct RenamingResolver(crate::document::Catalog);

            impl ReferenceResolver for RenamingResolver {
                fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
                    match context.derived {
                        Some(_) => Some(ResolvedReference::new(
                            "/en/other.html".to_owned(),
                            Some("Other".to_owned()),
                        )),
                        None => CatalogResolver::new(&self.0).resolve(context),
                    }
                }
            }

            let resolver = RenamingResolver(doc.catalog().clone());
            doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="/en/other.html">Other</a>"##)
            );
            assert_eq!(section_titles(&doc), expected);
            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#top">Doc Other</a>."##]
            );
        }

        #[test]
        fn a_reference_in_an_asciidoc_cell_shows_the_resolved_title() {
            let doc = Parser::default()
                .parse("= Doc <<later>>\n\n|===\na|see <<#>>\n|===\n\n[#later]\n== Later");

            assert_eq!(
                first_cell(&doc),
                (None, vec![r##"see <a href="#">Doc Later</a>"##])
            );
        }

        #[test]
        fn a_shown_cell_title_resolves_its_references() {
            let doc = Parser::default()
                .parse("|===\na|= Cell <<later>>\n:showtitle:\n\nText\n|===\n\n[#later]\n== Later");

            assert_eq!(
                first_cell(&doc),
                (Some(r##"Cell <a href="#later">Later</a>"##), vec!["Text"])
            );
            assert!(unresolved_targets(&doc).is_empty());
        }

        #[test]
        fn only_a_shown_cell_title_reports_an_unknown_target() {
            let hidden = Parser::default().parse("|===\na|= Cell <<nope>>\n\nText\n|===");
            assert_eq!(first_cell(&hidden), (None, vec!["Text"]));
            assert!(unresolved_targets(&hidden).is_empty());

            let shown =
                Parser::default().parse("|===\na|= Cell <<nope>>\n:showtitle:\n\nText\n|===");
            assert_eq!(
                first_cell(&shown),
                (Some(r##"Cell <a href="#nope">[nope]</a>"##), vec!["Text"])
            );
            assert_eq!(unresolved_targets(&shown), ["nope"]);
        }

        /// A host's resolver, which knows its targets by name.
        struct MapResolver(HashMap<&'static str, ResolvedReference>);

        impl ReferenceResolver for MapResolver {
            fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
                self.0.get(context.target).cloned()
            }
        }

        const SOURCE: &str = "= Doc <<later>>\n\nSee <<#>>.\n\n[#later]\n== Later";

        #[test]
        fn a_deferred_parse_leaves_the_title_unresolved() {
            let doc = Parser::default().parse_deferred(SOURCE);

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">[later]</a>"##)
            );
            assert!(doc.header().title_content().unwrap().has_unresolved_refs());
        }

        #[test]
        fn a_host_resolver_resolves_the_title_and_what_shows_it() {
            let mut doc = Parser::default().parse_deferred(SOURCE);

            let resolver = MapResolver(HashMap::from([(
                "later",
                ResolvedReference::new("other.html#later".to_owned(), Some("Elsewhere".to_owned())),
            )]));

            let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());
            assert!(warnings.is_empty());

            let header = doc.header();
            assert_eq!(
                header.title(),
                Some(r#"Doc <a href="other.html#later">Elsewhere</a>"#)
            );
            assert_eq!(
                header.main_title(),
                Some(r#"Doc <a href="other.html#later">Elsewhere</a>"#)
            );
            assert_eq!(
                doc.doctitle(),
                Some(r#"Doc <a href="other.html#later">Elsewhere</a>"#)
            );
            assert_eq!(doc.doctitle_sanitized().as_deref(), Some("Doc Elsewhere"));

            // The tree carries the destination the rendering shows.
            let Some(InlineNode::Ref(xref)) = header.title_inlines().unwrap().get(1) else {
                panic!("expected a cross reference: {:?}", header.title_inlines());
            };
            assert_eq!(
                xref.resolved.as_ref().map(|r| r.href.as_str()),
                Some("other.html#later")
            );

            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#">Doc Elsewhere</a>."##]
            );
        }

        #[test]
        fn a_resolver_that_knows_nothing_leaves_the_title_bracketed() {
            let mut doc = Parser::default().parse_deferred(SOURCE);

            let warnings =
                doc.resolve_references(&MapResolver(HashMap::new()), &HtmlInlineRenderer::new());

            assert_eq!(warnings.len(), 1);
            assert_eq!(warnings[0].target, "later");
            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">[later]</a>"##)
            );
            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#">Doc [later]</a>."##]
            );
            assert_eq!(unresolved_targets(&doc), ["later"]);
        }

        #[test]
        fn a_resolver_that_claims_the_whole_document_reference_keeps_its_answer() {
            struct HomeResolver;

            impl ReferenceResolver for HomeResolver {
                fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
                    match context.derived {
                        Some(_) => Some(ResolvedReference::new(
                            "/index.html".to_owned(),
                            Some("Home".to_owned()),
                        )),
                        None => Some(ResolvedReference::new(format!("#{}", context.target), None)),
                    }
                }
            }

            let mut doc = Parser::default().parse_deferred(SOURCE);
            doc.resolve_references(&HomeResolver, &HtmlInlineRenderer::new());

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">[later]</a>"##)
            );
            assert_eq!(
                rendered_paragraphs(&doc),
                [r#"See <a href="/index.html">Home</a>."#]
            );
        }

        #[test]
        fn each_resolution_sweep_starts_from_the_parsed_title() {
            let mut doc = Parser::default().parse_deferred(SOURCE);
            let renderer = HtmlInlineRenderer::new();

            let elsewhere = MapResolver(HashMap::from([(
                "later",
                ResolvedReference::new("other.html#later".to_owned(), Some("Elsewhere".to_owned())),
            )]));
            doc.resolve_references(&elsewhere, &renderer);

            let catalog = doc.catalog().clone();
            doc.resolve_references(&CatalogResolver::new(&catalog), &renderer);

            assert_eq!(
                doc.header().title(),
                Some(r##"Doc <a href="#later">Later</a>"##)
            );
            assert_eq!(
                rendered_paragraphs(&doc),
                [r##"See <a href="#">Doc Later</a>."##]
            );
        }
    }
}
