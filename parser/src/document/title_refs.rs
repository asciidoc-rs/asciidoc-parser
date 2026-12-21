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
//! This pass mirrors Asciidoctor, which converts each title exactly once, in
//! document order, and caches the result. While a title is being converted, a
//! cross-reference back to a title that is *already being converted* (a cycle)
//! falls back to the bracketed `[id]` form rather than recursing forever. When
//! a resolved reference text is spliced into another reference as its link
//! text, any nested anchor is dropped (handled in the renderer's
//! `render_xref`).
//!
//! The result is that a title's rendered form and the reference text every
//! other reference sees for it are computed together, with cycles broken the
//! same way Asciidoctor breaks them.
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

use std::collections::HashMap;

use crate::{
    HasSpan, Span,
    blocks::Block,
    content::{
        SELF_REFERENCE_FALLBACK_TEXT, XrefSegment, XrefTemplatePiece, fold_resolved_title,
        render_xref_template, resolved_destinations,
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
    /// this borrows nothing from the catalog: the footnotes the catalog holds
    /// are resolved with it.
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
    /// text — present only when the title *is* the target's reference text (no
    /// explicit `reftext`), so a cross-reference to it should render this
    /// resolved title. `None` for a title that is not referenceable this way
    /// (no ID, or an explicit reftext that shadows the title).
    map_id: Option<String>,

    /// The title's source span, for anchoring an unresolved-reference warning.
    source: Span<'src>,

    /// A copy of the title's inline tree, which the pass folds to produce
    /// `rendered` — see [`fold_resolved_title`] for why it is a copy.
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
/// The pass runs in two steps, around the per-content pass:
/// [`resolve_document_title`](Self::resolve_document_title) resolves the
/// document title (and whatever titles it reaches), which the per-content pass
/// then gives to the references that show it, and [`finish`](Self::finish)
/// resolves the rest. A document whose title holds no cross-reference has
/// nothing for the first step to do, so its titles are resolved after the
/// per-content pass, as they always were.
pub(crate) struct TitlePass<'src> {
    /// The titles carrying cross-references, in document order. When
    /// [`document`](Self::document) is `Some`, the first is the document
    /// title.
    nodes: Vec<TitleNode<'src>>,

    /// Each node's resolution, once computed (or seeded from a frozen one).
    memo: Vec<Option<Resolution>>,

    /// Which nodes are being computed, further up the recursion.
    in_progress: Vec<bool>,

    /// What a reference to the document is recognized by, when the first
    /// node is the document title.
    document: Option<DocumentReference>,
}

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
    /// `warnings`.
    pub(crate) fn collect(
        header: &Header<'src>,
        blocks: &mut [Block<'src>],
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
                source: title.original(),
                inlines: title.inlines().to_vec(),
                render_snapshot: render_snapshot.clone(),
            });

            document = Some(reference.clone());
        }

        collect(blocks, &mut nodes);

        // A title whose reference text was already demanded (and so frozen)
        // during parsing — see `document::title_freeze`, issue #1110 — is
        // seeded here rather than left for `compute` to derive: `compute`'s
        // own memo check short-circuits on a `Some` entry before it would
        // otherwise recompute the title fresh against the now-complete
        // catalog, so this is the one hook this pass needs to install the
        // frozen answer everywhere that answer belongs — the title's own final
        // rendering as much as any other reference to it.
        let memo: Vec<Option<Resolution>> = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                if index == 0 && document.is_some() {
                    frozen_titles.document().cloned()
                } else {
                    node.map_id
                        .as_deref()
                        .and_then(|id| frozen_titles.resolution(id))
                        .cloned()
                }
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

            for (segment, destination) in node.block.iter().zip(frozen.block_ordered.iter()) {
                if destination.is_none() && segment.derived.is_none() {
                    warnings.unresolved(&segment.target, node.source);
                }
            }
        }

        let in_progress = vec![false; nodes.len()];

        Self {
            nodes,
            memo,
            in_progress,
            document,
        }
    }

    /// Resolves the document title, when it holds a cross-reference, and
    /// installs the result in `header` (see
    /// [`Header::install_resolved_title`]). The titles it reaches through its
    /// references are resolved along the way and kept for [`finish`](Self::finish).
    /// Called for every document, whether or not its title is a node.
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
            Self::compute(
                &coordination,
                0,
                node,
                &mut self.memo,
                &mut self.in_progress,
                warnings,
            );
        }

        // The first node's resolution, when it is the document title's.
        let resolution = self
            .document
            .as_ref()
            .and(self.memo.first())
            .and_then(Option::as_ref);

        header.install_resolved_title(resolution, renderer, warnings);
    }

    /// Resolves every title not yet resolved, in document order, and installs
    /// each one's final rendering in `blocks`.
    pub(crate) fn finish(
        mut self,
        blocks: &mut [Block<'src>],
        catalog: &Catalog,
        resolver: &dyn ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        if self.nodes.is_empty() {
            return;
        }

        let coordination = Coordination::new(
            &self.nodes,
            self.document.as_ref(),
            catalog,
            resolver,
            renderer,
        );

        for (index, node) in self.nodes.iter().enumerate() {
            Self::compute(
                &coordination,
                index,
                node,
                &mut self.memo,
                &mut self.in_progress,
                warnings,
            );
        }

        // The document title, if it is a node, was installed by
        // `resolve_document_title`; the blocks' titles follow it.
        let mut index = usize::from(self.document.is_some());
        write_back(blocks, &self.memo, &mut index, renderer, warnings);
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
fn collect<'src>(blocks: &mut [Block<'src>], nodes: &mut Vec<TitleNode<'src>>) {
    for block in blocks.iter_mut() {
        if let Block::Section(section) = block {
            // A section's resolvable title is its heading.
            if let Some(deferred) = section.section_title_deferred_parts()
                && let Some(render_snapshot) = section.section_title_render_snapshot()
            {
                let map_id = if section.has_explicit_reftext() {
                    None
                } else {
                    section.reference_id()
                };

                let block = deferred.block.to_vec();
                let footnote = deferred.footnote.to_vec();
                let template = deferred.template.to_vec();

                nodes.push(TitleNode {
                    block,
                    footnote,
                    template,
                    map_id,
                    source: section.section_title_source(),
                    inlines: section.section_title_inlines().to_vec(),
                    render_snapshot: render_snapshot.clone(),
                });
            }
        }

        // A block's `.Title` decoration — a *discrete* heading's included,
        // which is the one section kind that keeps its own (a non-discrete
        // section's is carried into its first block; its heading was collected
        // above). A block title is not treated as a recomputable reference
        // target (`map_id` is `None`): its own cross-references are resolved,
        // but a reference *to* the block still uses the block's parse-time
        // reference text.
        //
        // The span is taken before the title borrow: `block` stays mutably
        // borrowed while the template is in scope.
        {
            let source = block.span();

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
                    map_id: None,
                    source,
                    inlines: title.inlines().to_vec(),
                    render_snapshot: render_snapshot.clone(),
                });
            }
        }

        collect(block.child_blocks_mut(), nodes);
    }
}

/// Installs each collected title's computed resolution, walking `blocks` in the
/// same document order as [`collect`] so `index` stays aligned. For every title
/// this installs both views the resolution carries: the coordinated rendered
/// string, and — mirrored into the title's inline tree — the resolved
/// destinations of its cross-references.
fn write_back<'src>(
    blocks: &mut [Block<'src>],
    memo: &[Option<Resolution>],
    index: &mut usize,
    renderer: &dyn InlineRenderer,
    warnings: &mut ReferenceWarnings<'src>,
) {
    for block in blocks.iter_mut() {
        if let Block::Section(section) = block
            && section.section_title_deferred_parts().is_some()
        {
            if let Some(resolution) = memo.get(*index).and_then(Option::as_ref) {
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
            if let Some(resolution) = memo.get(*index).and_then(Option::as_ref) {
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

        write_back(block.child_blocks_mut(), memo, index, renderer, warnings);
    }
}

impl<'src> TitlePass<'src> {
    /// Computes (and memoizes) the resolved rendering of `node`, the title at
    /// `index`.
    ///
    /// A cross-reference in the title whose target is itself a referenceable
    /// title renders that target's resolved title (recursively), unless the
    /// target is currently being computed — a cycle — in which case its link
    /// text falls back to the bracketed `[target]` form, exactly as Asciidoctor
    /// breaks the cycle. The nested anchor that results when a resolved title
    /// is used as link text is dropped by the renderer.
    fn compute(
        coordination: &Coordination<'_, 'src>,
        index: usize,
        node: &TitleNode<'src>,
        memo: &mut [Option<Resolution>],
        in_progress: &mut [bool],
        warnings: &mut ReferenceWarnings<'src>,
    ) -> String {
        if let Some(Some(resolution)) = memo.get(index) {
            return resolution.rendered.clone();
        }

        let Coordination {
            id_to_node,
            document,
            catalog,
            resolver,
            renderer,
        } = coordination;

        if let Some(flag) = in_progress.get_mut(index) {
            *flag = true;
        }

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
            let mut resolved = resolver.resolve(&ResolutionContext {
                target: &xref.target,
                provided_text: xref.provided_text.as_deref(),
                derived: xref.derived.as_ref(),
            });

            // Explicit link text is used verbatim, so a target that only
            // supplies its own reference text need not be consulted (and cannot
            // start a cycle). Empty explicit text (`<<id,>>`) is treated as
            // absent.
            let has_explicit_text = xref.provided_text.as_deref().is_some_and(|t| !t.is_empty());

            // The resolver is authoritative: only a reference it resolved is
            // eligible for local title text, and then only when its destination
            // is the local target itself (the `#id` fragment). A resolver that
            // mapped the target anywhere else — e.g. an Antora-style resolver
            // pointing at another document — keeps its result untouched, even
            // when its display text happens to coincide with this document's
            // reference text.
            //
            // For a locally-resolved reference, a display text the resolver
            // chose itself is likewise kept; the locally computed title only
            // replaces text that is absent or that merely echoes the catalog's
            // frozen (parse-time) reference text — the stale value this pass
            // exists to correct.
            if !has_explicit_text
                && let Some(reference) = resolved.as_mut()
                && let Some(target_id) = catalog.same_document_id(&xref.target)
                && let Some(&(target_index, target_node)) = id_to_node.get(target_id.as_str())
                && reference.href.strip_prefix('#') == Some(target_id.as_str())
            {
                let catalog_reftext = catalog
                    .entry(&target_id)
                    .and_then(|entry| entry.reftext.as_deref());

                let resolver_chose_text = reference
                    .text
                    .as_deref()
                    .is_some_and(|text| Some(text) != catalog_reftext);

                if !resolver_chose_text {
                    // The target's reference text is its own (resolved) title.
                    // Recurse, unless the target is mid-computation — a cycle —
                    // in which case its link text is the bracketed fallback.
                    let target_in_progress =
                        in_progress.get(target_index).copied().unwrap_or(false);

                    reference.text = if target_in_progress {
                        None
                    } else {
                        Some(Self::compute(
                            coordination,
                            target_index,
                            target_node,
                            memo,
                            in_progress,
                            warnings,
                        ))
                    };
                }
            }

            // A reference to the document as a whole that shows the document
            // title is a reference to the first node, the document title. It
            // carries its own destination, which a resolver that claimed the
            // reference replaces and which is otherwise given the resolved
            // title, its anchors' tags dropped as the parsed one's were. A
            // cycle falls back to `[^top]`, as it does in Asciidoctor.
            if !has_explicit_text
                && resolved.is_none()
                && let Some((document, document_node)) = document
                && xref
                    .derived
                    .as_ref()
                    .is_some_and(|derived| document.shows_title(derived))
            {
                let text = if in_progress.first().copied().unwrap_or(false) {
                    SELF_REFERENCE_FALLBACK_TEXT.to_owned()
                } else {
                    drop_anchor_tags(&Self::compute(
                        coordination,
                        0,
                        document_node,
                        memo,
                        in_progress,
                        warnings,
                    ))
                };

                resolved = Some(ResolvedReference::new("#".to_owned(), Some(text)));
            }

            // A target that resolved to nothing — and did not carry its own
            // derived destination — is an unresolved reference, reported
            // against the title.
            if reported_here && resolved.is_none() && xref.derived.is_none() {
                warnings.unresolved(&xref.target, node.source);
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
        let snapshot = &node.render_snapshot;
        let rendered = fold_resolved_title(&node.inlines, &block_ordered, snapshot, *renderer)
            .unwrap_or_else(|| {
                render_xref_template(&node.template, &block, *renderer, &snapshot.context())
            });

        if let Some(flag) = in_progress.get_mut(index) {
            *flag = false;
        }
        if let Some(slot) = memo.get_mut(index) {
            *slot = Some(Resolution {
                rendered: rendered.clone(),
                block_ordered,
                footnote_ordered,
            });
        }
        rendered
    }
}
