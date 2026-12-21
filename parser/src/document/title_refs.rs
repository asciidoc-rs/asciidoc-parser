//! Document-order resolution of cross-references embedded in titles.
//!
//! A cross-reference in a section (or block) title renders the *target's*
//! reference text as its link text. When targets reference each other — a
//! forward reference, or a circular one — the reference text of one title
//! depends on another, so the per-content resolution pass (which resolves each
//! [`Content`](crate::content::Content) in isolation) cannot get this right on
//! its own: it would resolve every title's cross-references independently,
//! against each target's *parse-time* reference text.
//!
//! This pass mirrors Asciidoctor, which converts each title once, the first
//! time anything needs it, and caches the result. A title is needed for its own
//! heading, in document order, and as the link text of a cross-reference to
//! it. When a resolved reference text is spliced into another reference as its
//! link text, any nested anchor is dropped (handled in the renderer's
//! `render_xref`).
//!
//! # Link text taken from a title
//!
//! Asciidoctor's HTML converter works out a cross-reference's link text from
//! its target's title under a guard (`@resolving_xref`). While that guard is
//! set, every cross-reference the converter meets shows its target in brackets
//! (`[id]`, or `[^top]` for the document as a whole) unless it supplies text of
//! its own. This happens whether the target is known or not, and the
//! converter does not follow it further. So a title converted to serve as link
//! text shows each of its own references bracketed, and since the title is
//! cached as it was first converted, its own heading does too:
//!
//! - `[#a]` `== A <<s2>>`, `[#s1]` `== First`, `[#s2]` `=== Nested <<s1>>`
//!   gives `A <a href="#s2">Nested [s1]</a>` and, for `s2`'s own heading,
//!   `Nested <a href="#s1">[s1]</a>`. `a`'s heading is converted first and
//!   converts `s2`'s title for its link text.
//! - `[#s]` `== Title <<s>>` gives `Title <a href="#s">Title [s]</a>`. The
//!   heading converts its own title for its link text, under the guard, and
//!   then caches the heading's own conversion over it.
//!
//! [`TitlePass::compute`] does the same. A title computed for its own heading
//! computes each title it references for that reference's link text, which
//! brackets every reference *that* title holds. Its memo holds whichever
//! conversion came first. No title is followed more than one reference deep,
//! so a cycle needs no special case.
//!
//! # The document title
//!
//! The document title takes part as well, as the first title in document
//! order: Asciidoctor converts it lazily too, once the catalog is complete,
//! and a standalone conversion converts it before anything else. A reference
//! to the document's ID, or to the document as a whole (`<<#>>`), that shows
//! the title is resolved against it the way a reference to a section heading
//! is resolved against that heading.
//!
//! Every other reference to the document — in a paragraph, a table cell, a
//! footnote — is resolved by the per-content pass, which sees each content in
//! isolation, so the document title is resolved first (see
//! [`TitlePass::resolve_document_title`]) and those references are given the
//! title it resolved to (see [`DocumentTitleResolver`]). Asciidoctor has
//! converted, and cached, the document title by the time it converts any of
//! them.
//!
//! # References from the body
//!
//! A reference in that content to a section heading or a block title shows
//! the title as resolved too, as it does in Asciidoctor once the title has
//! been converted: the reference reuses that conversion. The catalog cannot
//! supply that text, because it records each title as rendered while the
//! document was parsed, before the title's own cross-references resolved. So
//! the other titles are resolved ahead of the per-content pass as well (see
//! [`TitlePass::resolve_titles`]), and those references are given the text
//! each one resolved to (see [`TitleTextResolver`]). The titles are still
//! written back after the content, by [`ResolvedTitles::finish`].
//!
//! Asciidoctor converts a title the first time anything needs it, so a
//! reference that comes *before* its target's heading, with no table of
//! contents converting the headings first, converts the target's title for
//! its link text (see "Link text taken from a title"), and the heading then
//! shows that conversion as well. This pass converts titles in document order
//! only, as if the headings came first, so such a document still differs.

use std::collections::HashMap;

use crate::{
    HasSpan, Span,
    blocks::{Block, IsBlock},
    content::{
        SELF_REFERENCE_FALLBACK_TEXT, XrefSegment, XrefTemplatePiece,
        inline_builder::{fold_html, fold_reference_text},
        render_xref_template, resolved_destinations, resolved_title_tree,
    },
    document::{
        Catalog, Header,
        title_freeze::{FrozenTitles, Resolution},
    },
    inlines::InlineNode,
    parser::{
        DerivedReference, InlineRenderer, ReferenceResolver, ReferenceWarnings, RenderSnapshot,
        ResolutionContext, ResolvedReference, drop_anchor_tags,
    },
};

/// What a reference to the document is recognized by when it shows the
/// document title, for a document whose title holds a cross-reference (the
/// only kind of title that resolution can change).
///
/// A reference shows the title it was given while the document was parsed,
/// which for such a title is the title as parsed, with its own
/// cross-references unresolved. Recognizing one by that text is what lets
/// resolution give it the resolved title instead.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DocumentReference {
    /// The document's ID, when a reference to it shows the title: the
    /// document has no `reftext`.
    pub(crate) id: Option<String>,

    /// The text a reference to the document as a whole (`<<#>>`) was given
    /// for the title as parsed — that title, with its anchors' tags dropped —
    /// when such a reference shows the title: the document has no `reftext`.
    pub(crate) self_reference_text: Option<String>,
}

impl DocumentReference {
    /// Whether `href` leads to the document's ID, when a reference to that ID
    /// shows the title.
    pub(crate) fn is_document_href(&self, href: &str) -> bool {
        self.id
            .as_deref()
            .is_some_and(|id| href.strip_prefix('#') == Some(id))
    }

    /// Whether `derived` is the destination of a reference to the document
    /// as a whole that shows the title as parsed (and not, say, the
    /// document's `reftext`).
    pub(crate) fn shows_title(&self, derived: &DerivedReference) -> bool {
        derived.href == "#" && self.self_reference_text.as_deref() == Some(derived.text.as_str())
    }

    /// Whether `derived`, met in the document title itself, is the
    /// destination of a reference to the document as a whole that shows the
    /// title.
    ///
    /// Such a reference is parsed before the title it shows exists, so it was
    /// given the text for a document with no title (`[^top]`), not the title
    /// as parsed. It is recognized by its destination alone.
    pub(crate) fn shows_title_within_title(&self, derived: &DerivedReference) -> bool {
        derived.href == "#" && self.self_reference_text.is_some()
    }
}

/// A [`ReferenceResolver`] that gives each reference to the document that
/// shows the document title the title it resolved to, and otherwise defers to
/// `inner`.
///
/// It is used by the per-content pass and the footnote pass of a document
/// whose title holds a cross-reference, once the title pass has resolved that
/// title. A reference to the document's ID shows the title when `inner`
/// resolves it to that ID with the catalog's reference text, which is the
/// title as parsed; a resolver that chose other text keeps it, as in the
/// title pass. A reference to the document as a whole carries its own
/// destination, which `inner` normally leaves in place: this resolves it to
/// that destination with the resolved title, its anchors' tags dropped as the
/// parsed one's were.
pub(crate) struct DocumentTitleResolver<'a> {
    inner: &'a dyn ReferenceResolver,
    reference: &'a DocumentReference,

    /// The catalog's reference text for the document's ID, copied so that
    /// this borrows nothing from the catalog.
    id_reftext: Option<String>,

    /// The resolved title.
    title: &'a str,

    /// The resolved title, as a reference to the document as a whole shows
    /// it: with its anchors' tags dropped.
    self_reference_text: String,
}

impl<'a> DocumentTitleResolver<'a> {
    /// The resolver for the document with `header`, when its title holds a
    /// cross-reference; `None` otherwise, when `inner` serves as it is.
    pub(crate) fn for_header(
        inner: &'a dyn ReferenceResolver,
        header: &'a Header<'_>,
        catalog: &Catalog,
    ) -> Option<Self> {
        if let Some(reference) = header.document_reference()
            && let Some(title) = header.title()
        {
            let id_reftext = reference
                .id
                .as_deref()
                .and_then(|id| catalog.entry(id))
                .and_then(|entry| entry.reftext.clone());

            Some(Self {
                inner,
                reference,
                id_reftext,
                title,
                self_reference_text: drop_anchor_tags(title),
            })
        } else {
            None
        }
    }
}

impl ReferenceResolver for DocumentTitleResolver<'_> {
    fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
        let mut resolved = self.inner.resolve(context);

        if context.provided_text.is_some_and(|text| !text.is_empty()) {
            return resolved;
        }

        match resolved.as_mut() {
            Some(reference) => {
                if self.reference.is_document_href(&reference.href)
                    && reference.text == self.id_reftext
                {
                    reference.text = Some(self.title.to_owned());
                }
            }

            None => {
                if context
                    .derived
                    .is_some_and(|derived| self.reference.shows_title(derived))
                {
                    resolved = Some(ResolvedReference::new(
                        "#".to_owned(),
                        Some(self.self_reference_text.clone()),
                    ));
                }
            }
        }

        resolved
    }
}

/// One title carrying cross-references, captured for the resolution pass.
struct TitleNode<'src> {
    /// The title's **block-level** cross-references, in the document order its
    /// own inline tree holds them.
    block: Vec<XrefSegment>,

    /// The cross-references the title's footnotes carry.
    footnote: Vec<XrefSegment>,

    /// The deferred template, which a title renders from when it cannot
    /// fold: one whose nodes did not survive the `'src`-erasing hop a carried
    /// block title travels on (see `carried_title_template`).
    template: Vec<XrefTemplatePiece>,

    /// The ID under which other cross-references reach this title's reference
    /// text — present only when the title *is* the target's reference text, so
    /// a cross-reference to it should render this resolved title. For a
    /// section heading or a block title the catalog says so
    /// ([`Catalog::is_title_reftext`]); for the document title its
    /// [`DocumentReference`] does. `None` for a title that is not
    /// referenceable this way: no ID, a duplicate ID that another element
    /// owns, or an explicit reftext that shadows the title.
    map_id: Option<String>,

    /// Whether a reference to this title from the body shows it without its
    /// footnote markers. A section heading's reference text omits them (issue
    /// #594), while a block title's keeps them, as each one's parse-time
    /// reference text does. The document title's references are given their
    /// text by [`DocumentTitleResolver`] instead.
    reference_text_omits_footnotes: bool,

    /// The title's source span, for anchoring an unresolved-reference warning.
    source: Span<'src>,

    /// A copy of the title's inline tree, which the pass folds to produce
    /// `rendered` — see [`resolved_title_tree`] for why it is a copy.
    inlines: Vec<InlineNode<'src>>,

    /// The render snapshot (document attributes in force where this title was
    /// written, plus the parse's path resolver and file handlers) retained on
    /// its content, so it can be folded later than its parse without the
    /// parser.
    ///
    /// Always present: a content's deferred cross-references and its snapshot
    /// are both recorded by the one substitution pass that builds its tree, so
    /// a title [`collect`] finds deferred parts on has a snapshot too. The
    /// template path renders under it as well.
    render_snapshot: RenderSnapshot,
}

/// What [`compute`](TitlePass::compute) produces for one title.
struct Computed {
    /// The title's own final rendering, plus the resolved destinations of its
    /// cross-references.
    resolution: Resolution,

    /// The text a reference to this title shows, where it differs from
    /// [`Resolution::rendered`]: a heading's, with its footnote markers
    /// omitted. `None` when the two are the same.
    reference_text: Option<String>,
}

impl Computed {
    /// The text a reference to this title shows.
    fn reference_text(&self) -> &str {
        self.reference_text
            .as_deref()
            .unwrap_or(&self.resolution.rendered)
    }
}

/// The document-order title pass over the document title and every section
/// heading and block title in a document's blocks, coordinating references
/// between titles (including circular ones) the way Asciidoctor does.
///
/// The per-content pass skips section headings (see
/// [`Block::resolve_references`]) and does not resolve block titles or the
/// document title at all; this pass owns them. It installs each title's final
/// rendering directly and reports any unresolved target in the sweep's
/// warnings.
///
/// The pass runs in three steps, around the per-content pass:
/// [`resolve_document_title`](Self::resolve_document_title) resolves the
/// document title (and whatever titles it reaches), which the per-content pass
/// then gives to the references that show it;
/// [`resolve_titles`](Self::resolve_titles) resolves the rest, which the
/// per-content pass gives to the references to them; and
/// [`ResolvedTitles::finish`] installs those, after the per-content pass, as
/// they always were. A document whose title holds no cross-reference has
/// nothing for the first step to do.
pub(crate) struct TitlePass<'src> {
    /// The titles carrying cross-references, in document order. When
    /// [`document`](Self::document) is `Some`, the first is the document
    /// title.
    nodes: Vec<TitleNode<'src>>,

    /// Each node's resolution, once computed (or seeded from a frozen one).
    memo: Vec<Option<Computed>>,

    /// What a reference to the document is recognized by, when the first
    /// node is the document title.
    document: Option<DocumentReference>,
}

/// The titles of the blocks, as [`TitlePass::resolve_titles`] resolved them,
/// waiting to be installed by [`finish`](Self::finish).
pub(crate) struct ResolvedTitles<'src> {
    /// One entry per title [`TitlePass::collect`] found, in the same document
    /// order.
    computed: Vec<Computed>,

    /// Whether the first entry is the document title's, which
    /// [`TitlePass::resolve_document_title`] has already installed.
    has_document_title: bool,

    /// What resolving them reported, held so that the sweep reports it in the
    /// order it always has: after the content's own warnings.
    warnings: ReferenceWarnings<'src>,
}

/// The text a reference to each referenceable section heading or block title
/// shows, keyed by the ID it is the reference text of. [`TitleTextResolver`]
/// reads it.
pub(crate) struct TitleReferenceTexts(HashMap<String, String>);

/// What [`compute`](TitlePass::compute) consults and never changes.
struct Coordination<'a, 'src> {
    /// Referenceable titles, keyed by ID (first registration wins, mirroring
    /// the catalog's own duplicate handling). Each entry carries the node
    /// itself alongside its index, so the recursion never has to look a node
    /// up by index.
    id_to_node: HashMap<&'a str, (usize, &'a TitleNode<'src>)>,

    /// What a reference to the document is recognized by, and the first node,
    /// the document title, when the document title is a node.
    document: Option<(&'a DocumentReference, &'a TitleNode<'src>)>,
    catalog: &'a Catalog,
    resolver: &'a dyn ReferenceResolver,
    renderer: &'a dyn InlineRenderer,
}

impl<'src> TitlePass<'src> {
    /// Collects the titles of `header` and `blocks` that carry
    /// cross-references, seeding those that were frozen while the document
    /// was parsed, and reports those frozen titles' unresolved targets in
    /// `warnings`. `catalog` is the document's own, which says which of those
    /// titles are their IDs' reference text.
    pub(crate) fn collect(
        header: &Header<'src>,
        blocks: &mut [Block<'src>],
        catalog: &Catalog,
        frozen_titles: &FrozenTitles,
        warnings: &mut ReferenceWarnings<'src>,
    ) -> Self {
        let mut nodes: Vec<TitleNode<'src>> = Vec::new();

        // The document title is first in document order. It is a node only
        // when it holds a cross-reference, which is also when the header has
        // a `DocumentReference` for it.
        let mut document = None;

        if let Some(reference) = header.document_reference()
            && let Some(title) = header.title_content()
            && let Some(deferred) = title.deferred_parts()
            && let Some(render_snapshot) = title.render_snapshot()
        {
            nodes.push(TitleNode {
                block: deferred.block.to_vec(),
                footnote: deferred.footnote.to_vec(),
                template: deferred.template.to_vec(),
                map_id: reference.id.clone(),
                reference_text_omits_footnotes: false,
                source: title.original(),
                inlines: title.inlines().to_vec(),
                render_snapshot: render_snapshot.clone(),
            });

            document = Some(reference.clone());
        }

        collect(blocks, catalog, &mut nodes);

        // A title whose reference text was already demanded (and so frozen)
        // during parsing — see `document::title_freeze`, issue #1110 — is
        // seeded here rather than left for `compute` to derive: `compute`'s
        // own memo check short-circuits on a `Some` entry before it would
        // otherwise recompute the title fresh against the now-complete
        // catalog, so this is the one hook this pass needs to install the
        // frozen answer everywhere that answer belongs — the title's own final
        // rendering as much as any other reference to it.
        //
        // Only the node that owns an ID has it as its `map_id` (see `collect`):
        // a later section that repeats the ID was rejected as a duplicate, and
        // its title is its own.
        let memo: Vec<Option<Computed>> = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let frozen = if index == 0 && document.is_some() {
                    frozen_titles.document()
                } else {
                    node.map_id
                        .as_deref()
                        .and_then(|id| frozen_titles.resolution(id))
                };

                frozen.map(|resolution| Computed {
                    resolution: resolution.clone(),
                    reference_text: None,
                })
            })
            .collect();

        // A frozen node's own segments are never walked by `compute` (its
        // memo entry short-circuits before that loop runs), so this is the one
        // chance to report whichever of them never resolved —
        // `document::title_freeze` deliberately reports none of its own,
        // precisely so it lands here: a `PossibleInvalidReference` warning
        // only survives as part of a resolution sweep's own output, and this
        // pre-seeding happens inside one. `frozen.block_ordered` already says
        // which segment never resolved (a `None` — computed once, at freeze
        // time, against whatever the catalog knew then, and never revisited);
        // zipped against this same node's freshly-collected segments, position
        // for position, that becomes the same `(target, source)` pair
        // `compute` would have reported. A footnote's segments are left to the
        // footnote pass, as in `compute`.
        for (node, frozen) in nodes.iter().zip(memo.iter()) {
            let Some(frozen) = frozen else { continue };

            for (segment, destination) in node
                .block
                .iter()
                .zip(frozen.resolution.block_ordered.iter())
            {
                if destination.is_none() && segment.derived.is_none() {
                    warnings.unresolved(&segment.target, node.source);
                }
            }
        }

        Self {
            nodes,
            memo,
            document,
        }
    }

    /// Resolves the document title, when it holds a cross-reference, and
    /// installs the result in `header` (see
    /// [`Header::install_resolved_title`]). The titles it reaches through its
    /// references are resolved along the way and kept for
    /// [`resolve_titles`](Self::resolve_titles). Called for every document,
    /// whether or not its title is a node.
    pub(crate) fn resolve_document_title(
        &mut self,
        header: &mut Header<'src>,
        catalog: &Catalog,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        let coordination = Coordination::new(
            &self.nodes,
            self.document.as_ref(),
            catalog,
            resolver,
            renderer,
        );

        if let Some((_, node)) = coordination.document {
            Self::compute(&coordination, 0, node, &mut self.memo, false, warnings);
        }

        // The first node's resolution, when it is the document title's.
        let resolution = self
            .document
            .as_ref()
            .and(self.memo.first())
            .and_then(Option::as_ref)
            .map(|computed| &computed.resolution);

        header.install_resolved_title(resolution, renderer, warnings);
    }

    /// Resolves every title not yet resolved, in document order, ready to be
    /// installed by [`ResolvedTitles::finish`], and gives the text a
    /// reference to each referenceable one shows.
    pub(crate) fn resolve_titles(
        mut self,
        catalog: &Catalog,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
    ) -> (ResolvedTitles<'src>, TitleReferenceTexts) {
        let mut warnings = ReferenceWarnings::default();

        let coordination = Coordination::new(
            &self.nodes,
            self.document.as_ref(),
            catalog,
            resolver,
            renderer,
        );

        // Each title is computed for its own heading here, unless something
        // already computed it: a title before it, for a reference's link text.
        for (index, node) in self.nodes.iter().enumerate() {
            Self::compute(
                &coordination,
                index,
                node,
                &mut self.memo,
                false,
                &mut warnings,
            );
        }

        // The loop above computed every title, so nothing is dropped here and
        // the entries stay aligned with the nodes.
        let computed: Vec<Computed> = self.memo.into_iter().flatten().collect();

        // A reference to the document title is given its text by
        // `DocumentTitleResolver`, so only the blocks' titles are listed. Each
        // one's text is its memoized conversion, which is what Asciidoctor's
        // reference reuses once the title has been converted.
        let has_document_title = self.document.is_some();

        let texts = TitleReferenceTexts(
            self.nodes
                .iter()
                .zip(&computed)
                .skip(usize::from(has_document_title))
                .filter_map(|(node, computed)| {
                    node.map_id
                        .clone()
                        .map(|id| (id, computed.reference_text().to_owned()))
                })
                .collect(),
        );

        let titles = ResolvedTitles {
            computed,
            has_document_title,
            warnings,
        };

        (titles, texts)
    }
}

impl<'src> ResolvedTitles<'src> {
    /// Installs each title's final rendering in `blocks` (the blocks
    /// [`TitlePass::collect`] read them from), and reports in `warnings` what
    /// resolving them reported.
    pub(crate) fn finish(
        self,
        blocks: &mut [Block<'src>],
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        warnings.host.extend(self.warnings.host);
        warnings.doc.extend(self.warnings.doc);

        // Most documents have no title carrying a cross-reference, and then
        // there is nothing to walk the blocks for.
        if self.computed.is_empty() {
            return;
        }

        // The document title, if it is a node, was installed by
        // `resolve_document_title`; the blocks' titles follow it.
        let mut index = usize::from(self.has_document_title);
        write_back(blocks, &self.computed, &mut index, renderer, warnings);
    }
}

impl<'a, 'src> Coordination<'a, 'src> {
    fn new(
        nodes: &'a [TitleNode<'src>],
        document: Option<&'a DocumentReference>,
        catalog: &'a Catalog,
        resolver: &'a dyn ReferenceResolver,
        renderer: &'a dyn InlineRenderer,
    ) -> Self {
        let mut id_to_node: HashMap<&str, (usize, &TitleNode<'src>)> = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            if let Some(id) = &node.map_id {
                id_to_node.entry(id.as_str()).or_insert((index, node));
            }
        }

        // When the document title is a node, it is the first.
        let document = document.zip(nodes.first());

        Self {
            id_to_node,
            document,
            catalog,
            resolver,
            renderer,
        }
    }
}

/// Walks `blocks` in document order, collecting each section heading and block
/// title that carries cross-references.
fn collect<'src>(blocks: &mut [Block<'src>], catalog: &Catalog, nodes: &mut Vec<TitleNode<'src>>) {
    for block in blocks.iter_mut() {
        if let Block::Section(section) = block {
            // A section's resolvable title is its heading.
            if let Some(deferred) = section.section_title_deferred_parts()
                && let Some(render_snapshot) = section.section_title_render_snapshot()
            {
                let source = section.section_title_source();

                let map_id = section
                    .reference_id()
                    .filter(|id| catalog.is_title_reftext(id, source));

                let block = deferred.block.to_vec();
                let footnote = deferred.footnote.to_vec();
                let template = deferred.template.to_vec();

                nodes.push(TitleNode {
                    block,
                    footnote,
                    template,
                    map_id,
                    reference_text_omits_footnotes: true,
                    source,
                    inlines: section.section_title_inlines().to_vec(),
                    render_snapshot: render_snapshot.clone(),
                });
            }
        }

        // A block's `.Title` decoration — a *discrete* heading's included,
        // which is the one section kind that keeps its own (a non-discrete
        // section's is carried into its first block; its heading was collected
        // above). When the block's ID has the title as its reference text, a
        // reference to the block shows the title as resolved here.
        //
        // The span is taken before the title borrow: `block` stays mutably
        // borrowed while the template is in scope. The ID is checked before it
        // too, against the title's own span (a discrete heading's ID is its
        // heading's, never this decoration's).
        {
            let source = block.span();

            let map_id = block
                .block_title_content_mut()
                .filter(|title| title.deferred_parts().is_some())
                .map(|title| title.original())
                .and_then(|title| {
                    block
                        .id()
                        .filter(|id| catalog.is_title_reftext(id, title))
                        .map(str::to_owned)
                });

            if let Some(title) = block.block_title_content_mut()
                && let Some(deferred) = title.deferred_parts()
                && let Some(render_snapshot) = title.render_snapshot()
            {
                let block = deferred.block.to_vec();
                let footnote = deferred.footnote.to_vec();
                let template = deferred.template.to_vec();

                nodes.push(TitleNode {
                    block,
                    footnote,
                    template,
                    map_id,
                    reference_text_omits_footnotes: false,
                    source,
                    inlines: title.inlines().to_vec(),
                    render_snapshot: render_snapshot.clone(),
                });
            }
        }

        collect(block.child_blocks_mut(), catalog, nodes);
    }
}

/// Installs each collected title's computed resolution, walking `blocks` in the
/// same document order as [`collect`] so `index` stays aligned. For every title
/// this installs both views the resolution carries: the coordinated rendered
/// string, and — mirrored into the title's inline tree — the resolved
/// destinations of its cross-references.
fn write_back<'src>(
    blocks: &mut [Block<'src>],
    computed: &[Computed],
    index: &mut usize,
    renderer: &dyn InlineRenderer,
    warnings: &mut ReferenceWarnings<'src>,
) {
    for block in blocks.iter_mut() {
        if let Block::Section(section) = block
            && section.section_title_deferred_parts().is_some()
        {
            if let Some(Computed { resolution, .. }) = computed.get(*index) {
                section.set_section_title_rendered(resolution.rendered.clone());
                section.mirror_section_title_tree_xrefs(
                    &resolution.block_ordered,
                    &resolution.footnote_ordered,
                );

                // **After** the mirror, not before: a footnote defined in
                // this heading is folded from the heading's own subtree, and
                // that subtree only carries the destinations just resolved
                // once `mirror_section_title_tree_xrefs` has installed them.
                // The fold `compute` took above cannot serve — it ran on a
                // *clone* holding only the block-level list, because the real
                // tree is not reachable while the pass is still computing.
                section
                    .section_title_content()
                    .collect_own_folded_footnotes(renderer, warnings);
            }
            *index += 1;
        }

        // The block-title decoration's write-back — the same order [`collect`]
        // pushed them in: a section's heading first, then any block's own
        // `.Title`, a discrete heading's included.
        if let Some(title) = block.block_title_content_mut()
            && title.deferred_parts().is_some()
        {
            if let Some(Computed { resolution, .. }) = computed.get(*index) {
                title.set_rendered(resolution.rendered.clone());
                title.mirror_tree_xref_resolution(
                    &resolution.block_ordered,
                    &resolution.footnote_ordered,
                );

                // After the mirror, for the reason given in the section arm.
                title.collect_own_folded_footnotes(renderer, warnings);
            }
            *index += 1;
        }

        write_back(
            block.child_blocks_mut(),
            computed,
            index,
            renderer,
            warnings,
        );
    }
}

impl<'src> TitlePass<'src> {
    /// Computes (and memoizes) the resolved rendering of `node`, the title at
    /// `index`.
    ///
    /// `resolving_xref` says what the title is computed for, as Asciidoctor's
    /// converter guard of that name does (see the module docs):
    ///
    /// - `false`, for its own heading. A cross-reference in it whose target is
    ///   itself a referenceable title takes that target's title as its link
    ///   text, computed with `resolving_xref` set unless it is memoized
    ///   already.
    /// - `true`, for another reference's link text. Every cross-reference in it
    ///   that supplies no text of its own shows its target in brackets (see
    ///   [`resolved_while_resolving_xref`]), and no target is computed in turn.
    ///
    /// The first computation of a title is memoized and returned from then on.
    /// A title that references itself is the one case computed twice: its
    /// heading's computation computes it for the reference's link text, and
    /// then memoizes its own result over that one, as Asciidoctor's
    /// `@converted_title ||=` does. The nested anchor that results when a
    /// resolved title is used as link text is dropped by the renderer.
    fn compute(
        coordination: &Coordination<'_, 'src>,
        index: usize,
        node: &TitleNode<'src>,
        memo: &mut [Option<Computed>],
        resolving_xref: bool,
        warnings: &mut ReferenceWarnings<'src>,
    ) -> String {
        if let Some(Some(computed)) = memo.get(index) {
            return computed.resolution.rendered.clone();
        }

        let Coordination {
            id_to_node,
            document,
            catalog,
            resolver,
            renderer,
        } = coordination;

        // The targets this title cannot resolve. They are reported once the
        // title is computed, and only by its first computation.
        let mut unresolved: Vec<String> = Vec::new();

        let mut block = node.block.clone();
        let mut footnote = node.footnote.clone();

        // The block-level and footnote-embedded references are resolved by the
        // same rules here — including the local-title recursion below — but,
        // as in `Content::resolve_references`, only the block-level ones are
        // reported. Every footnote a title defines is in the catalog, and the
        // footnote pass reports its references from its own copy; reporting
        // them here too would report each one twice, where Asciidoctor logs it
        // once.
        let segments = (block.iter_mut().map(|xref| (xref, true)))
            .chain(footnote.iter_mut().map(|xref| (xref, false)));

        for (xref, reported_here) in segments {
            // The catalog holds the document's own text, which is exactly what
            // a tree-read segment's target carries — same as
            // `Content::resolve_references`.
            let context = ResolutionContext {
                target: &xref.target,
                provided_text: xref.provided_text.as_deref(),
                derived: xref.derived.as_ref(),
            };

            let mut resolved = resolver.resolve(&context);

            // Explicit link text is used verbatim (see `local_title_target`).
            let has_explicit_text = xref.provided_text.as_deref().is_some_and(|t| !t.is_empty());

            if resolving_xref {
                resolved = resolved_while_resolving_xref(xref, resolved, catalog);
            }

            // When the target's reference text is its own title, and nothing
            // else decides this reference's text (see `local_title_target`),
            // the target's title is computed for this link text.
            if !resolving_xref
                && let Some(reference) = resolved.as_mut()
                && let Some(target_id) = local_title_target(catalog, &context, reference)
                && let Some(&(target_index, target_node)) = id_to_node.get(target_id.as_str())
            {
                // The target's reference text is its own title, computed for
                // this link text.
                reference.text = Some(Self::compute(
                    coordination,
                    target_index,
                    target_node,
                    memo,
                    true,
                    warnings,
                ));
            }

            // A reference to the document as a whole that shows the document
            // title is a reference to the first node, the document title. It
            // carries its own destination, which a resolver that claimed the
            // reference replaces and which is otherwise given the title
            // computed for this link text, its anchors' tags dropped as the
            // parsed one's were. In the document title itself (the first
            // node), it is recognized by its destination alone (see
            // `DocumentReference::shows_title_within_title`).
            if !resolving_xref
                && !has_explicit_text
                && resolved.is_none()
                && let Some((document, document_node)) = document
                && xref.derived.as_ref().is_some_and(|derived| {
                    document.shows_title(derived)
                        || (index == 0 && document.shows_title_within_title(derived))
                })
            {
                let text = drop_anchor_tags(&Self::compute(
                    coordination,
                    0,
                    document_node,
                    memo,
                    true,
                    warnings,
                ));

                resolved = Some(ResolvedReference::new("#".to_owned(), Some(text)));
            }

            // A target that resolved to nothing — and did not carry its own
            // derived destination — is an unresolved reference, reported
            // against the title.
            if reported_here && resolved.is_none() && xref.derived.is_none() {
                unresolved.push(xref.target.clone());
            }

            xref.resolved = resolved;
        }

        // The resolved destinations, in the document order the title's own tree
        // holds its cross-reference nodes in — which is the order the two lists
        // were read off that tree in, so they line up one-to-one when mirrored
        // (see `write_back`). These are the very segments the rendering below
        // is computed from, so the tree cannot disagree with the string.
        let block_ordered = resolved_destinations(&block);
        let footnote_ordered = resolved_destinations(&footnote);

        // The title's rendering is a **fold of its tree**, with the
        // destinations just resolved installed into it — the same answer
        // `Content::refold` gives a deferred paragraph, reached here rather
        // than after the pass because this string is also what a reference *to*
        // this title splices in as its link text. Rendering the template as
        // well, and keeping only one, would put every deferred title through a
        // host renderer twice.
        //
        // The template is the fallback for a title with no tree to fold: a
        // block title carried across a section heading, whose inline nodes
        // cannot cross the `'src`-erasing hop it travels on. Every other title
        // folds.
        //
        // Either way the rendering runs under the document state where the
        // title was written.
        //
        // A reference from the body to a heading shows it without its footnote
        // markers, so a referenceable heading that has one is folded a second
        // time, without them. Only then: a title without one reaches the
        // renderer once.
        let snapshot = &node.render_snapshot;
        let (rendered, reference_text) = match resolved_title_tree(&node.inlines, &block_ordered) {
            Some(tree) => {
                let context = snapshot.context();
                let rendered = fold_html(&tree, *renderer, &context);

                let reference_text = (node.reference_text_omits_footnotes
                    && node.map_id.is_some()
                    && has_footnote(&tree))
                .then(|| fold_reference_text(&tree, *renderer, &context));

                (rendered, reference_text)
            }
            None => (
                render_xref_template(&node.template, &block, *renderer, &snapshot.context()),
                None,
            ),
        };

        // A title that references itself was computed, and its targets
        // reported, for that reference's link text already.
        if memo.get(index).is_some_and(Option::is_none) {
            for target in &unresolved {
                warnings.unresolved(target, node.source);
            }
        }

        if let Some(slot) = memo.get_mut(index) {
            *slot = Some(Computed {
                resolution: Resolution {
                    rendered: rendered.clone(),
                    block_ordered,
                    footnote_ordered,
                },
                reference_text,
            });
        }
        rendered
    }
}

/// A [`ReferenceResolver`] that shows a section heading or block title as
/// [`TitlePass::resolve_titles`] resolved it, for the references in a
/// document's content, and otherwise defers to `inner`.
///
/// It changes only the display text of a reference that resolved to a
/// referenceable title in this document. The same rules apply as between
/// titles (see [`local_title_target`]): explicit link text wins, and so does
/// a resolver that sent the reference elsewhere or chose its own text.
pub(crate) struct TitleTextResolver<'a> {
    inner: &'a dyn ReferenceResolver,
    catalog: &'a Catalog,
    texts: &'a TitleReferenceTexts,
}

impl<'a> TitleTextResolver<'a> {
    /// Wraps `inner`, showing the titles in `texts`. `catalog` is the
    /// document's own, which those titles' IDs are registered in.
    pub(crate) fn new(
        inner: &'a dyn ReferenceResolver,
        catalog: &'a Catalog,
        texts: &'a TitleReferenceTexts,
    ) -> Self {
        Self {
            inner,
            catalog,
            texts,
        }
    }
}

impl ReferenceResolver for TitleTextResolver<'_> {
    fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
        let mut resolved = self.inner.resolve(context);

        if let Some(reference) = resolved.as_mut()
            && let Some(id) = local_title_target(self.catalog, context, reference)
            && let Some(text) = self.texts.0.get(&id)
        {
            reference.text = Some(text.clone());
        }

        resolved
    }
}

/// The ID of the local title whose text a reference should show, given what
/// the resolver made of it: `None` when the reference keeps that answer.
///
/// Explicit link text is used verbatim, so a target that only supplies its
/// own reference text need not be consulted. Empty explicit text (`<<id,>>`)
/// is treated as absent.
///
/// The resolver is authoritative: only a reference it resolved is eligible
/// for local title text, and then only when its destination is the local
/// target itself (the `#id` fragment). A resolver that mapped the target
/// anywhere else — e.g. an Antora-style resolver pointing at another document
/// — keeps its result untouched, even when its display text happens to
/// coincide with this document's reference text.
///
/// For a locally-resolved reference, a display text the resolver chose itself
/// is likewise kept; the locally computed title only replaces text that is
/// absent or that merely echoes the catalog's frozen (parse-time) reference
/// text — the stale value this pass exists to correct.
///
/// Whether the returned ID actually names a title is for the caller to look
/// up.
fn local_title_target(
    catalog: &Catalog,
    context: &ResolutionContext<'_>,
    reference: &ResolvedReference,
) -> Option<String> {
    if context.provided_text.is_some_and(|text| !text.is_empty()) {
        return None;
    }

    let id = catalog.same_document_id(context.target)?;

    (reference.href.strip_prefix('#') == Some(id.as_str())
        && echoes_catalog_reftext(reference, catalog, &id))
    .then_some(id)
}

/// Whether `nodes` hold a footnote anywhere [`fold_reference_text`] would omit
/// one from: at the top level, or inside a styled span, a link or
/// cross-reference's text, or a visible index term.
fn has_footnote(nodes: &[InlineNode<'_>]) -> bool {
    nodes.iter().any(|node| match node {
        InlineNode::Footnote(_) => true,
        InlineNode::Styled(styled) => has_footnote(&styled.children),
        InlineNode::Ref(reference) => has_footnote(&reference.children),
        InlineNode::IndexTerm(index_term) => has_footnote(&index_term.children),
        _ => false,
    })
}

/// Whether `reference`'s text is absent or the catalog's reference text for
/// `id`: the text a reference to `id` shows when the resolver chose none of its
/// own.
fn echoes_catalog_reftext(reference: &ResolvedReference, catalog: &Catalog, id: &str) -> bool {
    let catalog_reftext = catalog.entry(id).and_then(|entry| entry.reftext.as_deref());

    reference
        .text
        .as_deref()
        .is_none_or(|text| Some(text) == catalog_reftext)
}

/// The destination `xref` takes when it is converted while the link text of
/// another cross-reference is being worked out from a title: `resolved`, as
/// the resolver gave it, with its target shown in brackets when the reference
/// supplies no text of its own. Asciidoctor's HTML converter does this under
/// its `@resolving_xref` guard (see the module docs). The guard applies to:
///
/// - A reference the resolver resolved to its local target (`#id`) with no text
///   or the catalog's reference text. It shows `[id]`, with the ID the target
///   resolved to, so a natural reference (`<<Section Title>>`) shows
///   `[section-id]`. Its signifier is dropped, so no `xrefstyle` applies.
/// - A reference to the document as a whole that no resolver claimed. It shows
///   `[^top]`, whether the document has a `reftext` or not.
///
/// A reference with text of its own, one the resolver sent elsewhere or gave
/// text of its own, a reference to another document, and an unresolved one
/// (which shows `[target]` already) are left as they are.
///
/// The parse-time freeze applies this to every title it demands, too (see
/// [`document::title_freeze`](super::title_freeze)).
pub(crate) fn resolved_while_resolving_xref(
    xref: &XrefSegment,
    resolved: Option<ResolvedReference>,
    catalog: &Catalog,
) -> Option<ResolvedReference> {
    if xref.provided_text.as_deref().is_some_and(|t| !t.is_empty()) {
        return resolved;
    }

    match resolved {
        Some(reference) => {
            if let Some(id) = catalog.same_document_id(&xref.target)
                && reference.href.strip_prefix('#') == Some(id.as_str())
                && echoes_catalog_reftext(&reference, catalog, &id)
            {
                Some(ResolvedReference::new(
                    reference.href,
                    Some(format!("[{id}]")),
                ))
            } else {
                Some(reference)
            }
        }

        None => xref
            .derived
            .as_ref()
            .filter(|derived| derived.href == "#")
            .map(|_| {
                ResolvedReference::new(
                    "#".to_owned(),
                    Some(SELF_REFERENCE_FALLBACK_TEXT.to_owned()),
                )
            }),
    }
}
