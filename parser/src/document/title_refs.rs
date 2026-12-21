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
//! # References from the body
//!
//! A cross-reference in ordinary content (a paragraph, a table cell, a
//! footnote) to a title shows that title's resolved text too, as Asciidoctor's
//! does: it converts the target's title once and every reference reuses it.
//! The catalog cannot supply that text, because it records each title as it was
//! rendered at parse time, before its own cross-references resolved. So this
//! pass runs in two steps around the per-content one.
//! [`resolve_titles`] computes every title first and hands back the text a
//! reference to each one shows. The per-content pass then resolves through a
//! [`TitleTextResolver`], which substitutes that text wherever the resolver's
//! answer was the catalog's own. Finally [`ResolvedTitles::install`] writes the
//! titles back, after the content, in the order the single pass used to.
//!
//! Asciidoctor converts a title the first time anything needs it, and a
//! reference converts its target's title with every reference nested in that
//! title shown as `[id]`. So where a reference comes *before* its target's
//! heading, with no table of contents converting the headings first, that
//! reference and the heading itself both show the nested references
//! bracketed. This pass converts headings in document order only, so such a
//! document still differs.

use std::collections::HashMap;

use crate::{
    HasSpan, Span,
    blocks::{Block, IsBlock},
    content::{
        XrefSegment, XrefTemplatePiece,
        inline_builder::{fold_html, fold_reference_text},
        render_xref_template, resolved_destinations, resolved_title_tree,
    },
    document::{
        Catalog,
        title_freeze::{FrozenTitles, Resolution},
    },
    inlines::InlineNode,
    parser::{
        InlineRenderer, ReferenceResolver, ReferenceWarnings, RenderSnapshot, ResolutionContext,
        ResolvedReference,
    },
};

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
    /// a cross-reference to it should render this resolved title. The catalog
    /// says so ([`Catalog::is_title_reftext`]). `None` for a title that is not
    /// referenceable this way: no ID, a duplicate ID that another element
    /// owns, or an explicit reftext that shadows the title.
    map_id: Option<String>,

    /// Whether a reference to this title shows it without its footnote
    /// markers. A section heading's reference text omits them (issue #594),
    /// while a block title's keeps them, as each one's parse-time reference
    /// text does.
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

/// What [`compute`] produces for one title.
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

/// Every title's resolution for one sweep, computed by [`resolve_titles`] and
/// written back to the titles by [`install`](Self::install).
pub(crate) struct ResolvedTitles<'src> {
    /// One entry per title [`collect`] found, in the same document order.
    computed: Vec<Computed>,

    /// What computing the titles reported, held until they are installed so
    /// the sweep reports it in the order the single pass used to: after the
    /// content's own warnings.
    warnings: ReferenceWarnings<'src>,
}

/// The text a reference to each referenceable title shows, keyed by the ID it
/// is the reference text of. [`TitleTextResolver`] reads it.
#[derive(Default)]
pub(crate) struct TitleReferenceTexts(HashMap<String, String>);

/// Resolves the cross-references embedded in every section heading and block
/// title in `blocks`, in document order, coordinating references between titles
/// (including circular ones) the way Asciidoctor does.
///
/// The per-content pass skips section headings (see
/// [`Block::resolve_references`]) and never resolved block titles at all; this
/// pass owns both. Nothing is installed yet: the titles are written back by
/// [`ResolvedTitles::install`] once the per-content pass has used the returned
/// [`TitleReferenceTexts`] (see the module docs).
pub(crate) fn resolve_titles<'src>(
    blocks: &mut [Block<'src>],
    catalog: &Catalog,
    frozen_titles: &FrozenTitles,
    resolver: &dyn ReferenceResolver,
    renderer: &dyn InlineRenderer,
) -> (ResolvedTitles<'src>, TitleReferenceTexts) {
    let mut warnings = ReferenceWarnings::default();

    let mut nodes: Vec<TitleNode<'src>> = Vec::new();
    collect(blocks, catalog, &mut nodes);

    // Referenceable titles, keyed by ID. The catalog grants each ID to at most
    // one title (see `TitleNode::map_id`); were two to claim one, the first
    // would keep it, as the catalog's own duplicate handling does. Each entry
    // carries the node itself alongside its index, so the recursion in
    // `compute` never has to look a node up by index.
    let mut id_to_node: HashMap<&str, (usize, &TitleNode<'src>)> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        if let Some(id) = &node.map_id {
            id_to_node.entry(id.as_str()).or_insert((index, node));
        }
    }

    // A title whose reference text was already demanded (and so frozen)
    // during parsing — see `document::title_freeze`, issue #1110 — is seeded
    // here rather than left for `compute` to derive: `compute`'s own
    // memo check short-circuits on a `Some` entry before it would otherwise
    // recompute the title fresh against the now-complete catalog, so this is
    // the one hook this pass needs to install the frozen answer everywhere
    // that answer belongs — the title's own final rendering as much as any
    // other reference to it.
    //
    // A frozen title's reference text is its frozen rendering, which is also
    // what freezing registered in the catalog, so a reference from the body
    // shows the same text it did before this pass.
    let mut memo: Vec<Option<Computed>> = nodes
        .iter()
        .map(|node| {
            node.map_id
                .as_deref()
                .and_then(|id| frozen_titles.resolution(id))
                .map(|frozen| Computed {
                    resolution: frozen.clone(),
                    reference_text: None,
                })
        })
        .collect();

    // A frozen node's own segments are never walked by `compute` (its memo
    // entry short-circuits before that loop runs), so this is the one chance
    // to report whichever of them never resolved — `document::title_freeze`
    // deliberately reports none of its own, precisely so it lands here: a
    // `PossibleInvalidReference` warning only survives as part of a
    // resolution sweep's own output, and this pre-seeding happens inside one.
    // `frozen.block_ordered`/`footnote_ordered` already say which segment
    // never resolved (a `None` — computed once, at freeze time, against
    // whatever the catalog knew then, and never revisited); zipped against
    // this same node's freshly-collected segments, position for position,
    // that becomes the same `(target, source)` pair `compute` would have
    // reported.
    for (node, frozen) in nodes.iter().zip(memo.iter()) {
        let Some(frozen) = frozen else { continue };

        for (segment, destination) in node
            .block
            .iter()
            .zip(frozen.resolution.block_ordered.iter())
            .chain(
                node.footnote
                    .iter()
                    .zip(frozen.resolution.footnote_ordered.iter()),
            )
        {
            if destination.is_none() && segment.derived.is_none() {
                warnings.unresolved(&segment.target, node.source);
            }
        }
    }

    let mut in_progress: Vec<bool> = vec![false; nodes.len()];

    for (index, node) in nodes.iter().enumerate() {
        compute(
            index,
            node,
            &id_to_node,
            catalog,
            resolver,
            renderer,
            &mut memo,
            &mut in_progress,
            &mut warnings,
        );
    }

    // The loop above computed every title, so nothing is dropped here and the
    // entries stay aligned with `nodes`.
    let computed: Vec<Computed> = memo.into_iter().flatten().collect();

    let reference_texts = TitleReferenceTexts(
        nodes
            .iter()
            .zip(&computed)
            .filter_map(|(node, computed)| {
                node.map_id
                    .clone()
                    .map(|id| (id, computed.reference_text().to_owned()))
            })
            .collect(),
    );

    (ResolvedTitles { computed, warnings }, reference_texts)
}

impl<'src> ResolvedTitles<'src> {
    /// Writes each title's final rendering back into `blocks` (the blocks
    /// [`resolve_titles`] read them from), and folds into `warnings` what
    /// computing them reported.
    pub(crate) fn install(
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

        let mut index = 0;
        write_back(blocks, &self.computed, &mut index, renderer, warnings);
    }
}

/// A [`ReferenceResolver`] that shows a title as [`resolve_titles`] resolved
/// it, for the references in a document's content.
///
/// It defers to the resolver it wraps, and changes only the display text of a
/// reference that resolved to a referenceable title in this document. The same
/// rules apply as between titles (see [`local_title_target`]): explicit link
/// text wins, and so does a resolver that sent the reference elsewhere or
/// chose its own text.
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
/// own reference text need not be consulted (and cannot start a cycle). Empty
/// explicit text (`<<id,>>`) is treated as absent.
///
/// The resolver is authoritative: only a reference whose destination is the
/// local target itself (the `#id` fragment) is eligible for local title text.
/// A resolver that mapped the target anywhere else — e.g. an Antora-style
/// resolver pointing at another document — keeps its result untouched, even
/// when its display text happens to coincide with this document's reference
/// text.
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

    if reference.href.strip_prefix('#') != Some(id.as_str()) {
        return None;
    }

    let catalog_reftext = catalog
        .entry(&id)
        .and_then(|entry| entry.reftext.as_deref());

    let resolver_chose_text = reference
        .text
        .as_deref()
        .is_some_and(|text| Some(text) != catalog_reftext);

    (!resolver_chose_text).then_some(id)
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

/// Computes (and memoizes) the resolved rendering of the title at `index`.
///
/// A cross-reference in the title whose target is itself a referenceable title
/// renders that target's resolved title (recursively), unless the target is
/// currently being computed — a cycle — in which case its link text falls back
/// to the bracketed `[target]` form, exactly as Asciidoctor breaks the cycle.
/// The nested anchor that results when a resolved title is used as link text is
/// dropped by the renderer.
#[allow(clippy::too_many_arguments)]
fn compute<'src>(
    index: usize,
    node: &TitleNode<'src>,
    id_to_node: &HashMap<&str, (usize, &TitleNode<'src>)>,
    catalog: &Catalog,
    resolver: &dyn ReferenceResolver,
    renderer: &dyn InlineRenderer,
    memo: &mut [Option<Computed>],
    in_progress: &mut [bool],
    warnings: &mut ReferenceWarnings<'src>,
) -> String {
    if let Some(Some(computed)) = memo.get(index) {
        return computed.resolution.rendered.clone();
    }

    if let Some(flag) = in_progress.get_mut(index) {
        *flag = true;
    }

    let mut block = node.block.clone();
    let mut footnote = node.footnote.clone();

    // The block-level and footnote-embedded references are resolved by the same
    // rules here — including the local-title recursion below — where
    // `Content::resolve_references` reports only the block-level ones. That
    // difference is pre-existing: a title reports every unresolved target it
    // carries, wherever in the title it sits.
    for xref in block.iter_mut().chain(footnote.iter_mut()) {
        // The catalog holds the document's own text, which is exactly what a
        // tree-read segment's target carries — same as
        // `Content::resolve_references`.
        let context = ResolutionContext {
            target: &xref.target,
            provided_text: xref.provided_text.as_deref(),
            derived: xref.derived.as_ref(),
        };

        let mut resolved = resolver.resolve(&context);

        // When the target's reference text is its own (resolved) title, and
        // nothing else decides this reference's text (see
        // `local_title_target`), recurse — unless the target is
        // mid-computation, a cycle, in which case its link text is the
        // bracketed fallback.
        if let Some(reference) = resolved.as_mut()
            && let Some(target_id) = local_title_target(catalog, &context, reference)
            && let Some(&(target_index, target_node)) = id_to_node.get(target_id.as_str())
        {
            let target_in_progress = in_progress.get(target_index).copied().unwrap_or(false);
            reference.text = if target_in_progress {
                None
            } else {
                Some(compute(
                    target_index,
                    target_node,
                    id_to_node,
                    catalog,
                    resolver,
                    renderer,
                    memo,
                    in_progress,
                    warnings,
                ))
            };
        }

        // A target that resolved to nothing — and did not carry its own derived
        // destination — is an unresolved reference, reported against the title.
        if resolved.is_none() && xref.derived.is_none() {
            warnings.unresolved(&xref.target, node.source);
        }

        xref.resolved = resolved;
    }

    // The resolved destinations, in the document order the title's own tree
    // holds its cross-reference nodes in — which is the order the two lists
    // were read off that tree in, so they line up one-to-one when mirrored
    // (see `write_back`). These are the very segments the rendering below is
    // computed from, so the tree cannot disagree with the string.
    let block_ordered = resolved_destinations(&block);
    let footnote_ordered = resolved_destinations(&footnote);

    // The title's rendering is a **fold of its tree**, with the destinations
    // just resolved installed into it — the same answer `Content::refold` gives
    // a deferred paragraph, reached here rather than after the pass because
    // this string is also what a reference *to* this title splices in as its
    // link text. Rendering the template as well, and keeping only one, would
    // put every deferred title through a host renderer twice.
    //
    // The template is the fallback for a title with no tree to fold: a block
    // title carried across a section heading, whose inline nodes cannot cross
    // the `'src`-erasing hop it travels on. Every other title folds.
    //
    // Either way the rendering runs under the document state where the title
    // was written.
    //
    // A reference to a heading shows it without its footnote markers, so a
    // referenceable heading that has one is folded a second time, without
    // them. Only then: a title without one reaches the renderer once.
    let snapshot = &node.render_snapshot;
    let (rendered, reference_text) = match resolved_title_tree(&node.inlines, &block_ordered) {
        Some(tree) => {
            let context = snapshot.context();
            let rendered = fold_html(&tree, renderer, &context);

            let reference_text = (node.reference_text_omits_footnotes
                && node.map_id.is_some()
                && has_footnote(&tree))
            .then(|| fold_reference_text(&tree, renderer, &context));

            (rendered, reference_text)
        }
        None => (
            render_xref_template(&node.template, &block, renderer, &snapshot.context()),
            None,
        ),
    };

    if let Some(flag) = in_progress.get_mut(index) {
        *flag = false;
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
