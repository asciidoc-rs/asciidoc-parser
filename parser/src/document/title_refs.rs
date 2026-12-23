//! Document-order resolution of cross-references embedded in titles.
//!
//! A cross-reference in a section (or block) title renders the *target's*
//! reference text as its link text. When targets reference each other — a
//! forward reference, or a circular one — the reference text of one title
//! depends on another, so the per-content resolution pass (which resolves each
//! [`Content`] in isolation) cannot get this right on its own: it would resolve
//! every title's cross-references independently, against each target's
//! *parse-time* reference text.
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
//! [`Coordination::compute`] does the same. A title computed for its own
//! heading computes each title it references for that reference's link text,
//! which brackets every reference *that* title holds. Its memo holds whichever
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
//! isolation, so this pass runs first and those references are given the title
//! it resolved (see [`DocumentTitleResolver`]). Asciidoctor has converted, and
//! cached, the document title by the time it converts any of them.
//!
//! In a document without a title, a reference to the document as a whole shows
//! the title of its first section, as in Asciidoctor's `Document#doctitle`. It
//! needs that heading's title just as a reference to the section does, so all
//! of the above applies to it.
//!
//! # References from the body
//!
//! A reference in that content to a section heading or a block title shows
//! the title as resolved too, as it does in Asciidoctor. The catalog cannot
//! supply that text, because it records each title as rendered while the
//! document was parsed, before the title's own cross-references resolved. So
//! those references are given the text this pass resolved (see
//! [`TitleTextResolver`]).
//!
//! Asciidoctor converts a title the first time anything needs it, and a
//! reference that comes *before* its target's heading needs it first: it
//! converts the target's title for its link text (see "Link text taken from a
//! title"), and the heading then shows that conversion as well. `See <<s>>.`
//! above `[#s]` `== First <<t>>` gives `First [t]` in both places. So the pass
//! walks the whole document, not only its titles, in the order Asciidoctor's
//! HTML converter does (see [`TitlePass::walk`]):
//!
//! - A table of contents converts the headings it lists, for themselves, where
//!   it is generated. An automatically placed one comes before the body.
//! - An AsciiDoc table cell is walked where its table is, with the table of
//!   contents its nested document generates.
//! - A heading whose ID was generated from its title was converted while the
//!   document was parsed, before any reference in the body.
//!
//! A forward reference in such a heading is a deliberate departure: Asciidoctor
//! cannot resolve it yet, and keeps its brackets, where this pass resolves it
//! (see [`title_freeze`](super::title_freeze)). So is a natural reference in a
//! title (see `TitlePass::convert_targets`).

use std::collections::HashMap;

use crate::{
    Span,
    blocks::{Block, IsBlock, SectionType, TableCellContent},
    content::{
        Content, SELF_REFERENCE_FALLBACK_TEXT, XrefSegment, XrefTemplatePiece,
        inline_builder::{fold_html, fold_reference_text},
        render_xref_template, resolved_destinations, resolved_title_tree,
    },
    document::{
        Catalog, Header,
        title_freeze::{FrozenTitles, Resolution},
        toc::{TocConfig, TocMode, levels_from_value},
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
/// cross-references unresolved. The parser marks one that does, which lets
/// resolution give it the resolved title instead.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DocumentReference {
    /// The document's ID. `None` for the nested document of an AsciiDoc table
    /// cell.
    pub(crate) id: Option<String>,

    /// Whether this is the outermost document, which is the one that a
    /// reference to the document names, even in an AsciiDoc table cell.
    pub(crate) outermost: bool,

    /// Whether the header left the document with a `reftext`, which a
    /// reference shows in place of the title. An entry in the body may unset
    /// it, and the references that follow show the title after all; they carry
    /// a destination of their own (see [`shows_title`](Self::shows_title)).
    pub(crate) header_sets_reftext: bool,

    /// Whether the header left the `title` attribute set. A reference to the
    /// document as a whole in the document title itself shows that attribute.
    pub(crate) header_sets_title_attribute: bool,
}

impl DocumentReference {
    /// Whether `href` leads to the document's ID, when a reference that the
    /// catalog resolves to that ID shows the title.
    pub(crate) fn is_document_href(&self, href: &str) -> bool {
        !self.header_sets_reftext && self.is_id_href(href)
    }

    /// Whether `href` leads to the document's ID.
    fn is_id_href(&self, href: &str) -> bool {
        self.id
            .as_deref()
            .is_some_and(|id| href.strip_prefix('#') == Some(id))
    }

    /// Whether `derived` is the destination of a reference to the document
    /// that shows the title as parsed (and not, say, the document's
    /// `reftext`). The reference is to the document as a whole, or to its ID
    /// where the body has changed the `reftext` that the header left.
    pub(crate) fn shows_title(&self, derived: &DerivedReference) -> bool {
        derived.shows_header_title && self.outermost
    }

    /// Whether `derived`, met in the document title itself, is the
    /// destination of a reference to the document as a whole that shows the
    /// title.
    ///
    /// Such a reference is parsed before the title it shows exists, so it was
    /// given the text for a document with no title (`[^top]`), not the title
    /// as parsed. It is recognized by its destination alone.
    pub(crate) fn shows_title_within_title(&self, derived: &DerivedReference) -> bool {
        derived.href == "#"
            && !self.header_sets_reftext
            && !self.header_sets_title_attribute
            && self.outermost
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
                if let Some(derived) = context
                    .derived
                    .filter(|derived| self.reference.shows_title(derived))
                {
                    resolved = Some(ResolvedReference::new(
                        derived.href.clone(),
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

    /// Whether the title was converted while the document was parsed, to
    /// generate its element's ID (see [`Catalog::is_title_converted`]).
    converted_at_parse: bool,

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

/// What [`compute`](Coordination::compute) produces for one title.
struct Computed {
    /// The title's own final rendering, plus the resolved destinations of its
    /// cross-references.
    resolution: Resolution,

    /// The text a reference to this title shows, where it differs from
    /// [`Resolution::rendered`]: a heading's, with its footnote markers
    /// omitted. `None` when the two are the same.
    reference_text: Option<String>,

    /// The targets of the title's own block-level cross-references that did
    /// not resolve, reported when the title is installed (see
    /// [`ResolvedTitles::install`]).
    unresolved: Vec<String>,
}

impl Computed {
    /// The text a reference to this title shows.
    fn reference_text(&self) -> &str {
        self.reference_text
            .as_deref()
            .unwrap_or(&self.resolution.rendered)
    }

    /// Reports the title's unresolved targets in `warnings`, against `source`.
    fn report_unresolved<'src>(&self, source: Span<'src>, warnings: &mut ReferenceWarnings<'src>) {
        for target in &self.unresolved {
            warnings.unresolved(target, source);
        }
    }
}

/// The document-order title pass over the document title and every section
/// heading and block title in a document, coordinating references between
/// titles (including circular ones) the way Asciidoctor does.
///
/// It covers every block the document holds, including those of its AsciiDoc
/// table cells and Markdown-style quotes, which share the document's catalog.
///
/// The pass only reads the document. [`resolve`](Self::resolve) gives the
/// titles as [`ResolvedTitles`], which the per-content pass installs as it
/// reaches each one (see [`Block::resolve_references`]).
pub(crate) struct TitlePass<'a> {
    /// What computing a title consults.
    coordination: Coordination<'a>,

    /// Each node's resolution, once computed (or seeded from a frozen one).
    memo: Vec<Option<Computed>>,

    /// The index of each section heading and block title among the nodes.
    title_index: HashMap<TitleKey, usize>,

    /// Whether a natural reference has converted every title (see
    /// [`convert_targets`](Self::convert_targets)).
    natural_reference_seen: bool,
}

/// Identifies a title in the document by where its [`Content`] is stored.
///
/// The document is not moved or rebuilt between the time the title pass reads
/// it and the time the per-content pass installs the result, so a title keeps
/// its address. Spans would not serve: the blocks of a Markdown-style quote
/// have a source of their own, whose offsets repeat the document's.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct TitleKey(usize);

impl TitleKey {
    fn of(title: &Content<'_>) -> Self {
        Self(std::ptr::from_ref(title).addr())
    }
}

/// A document, or the nested document of an AsciiDoc table cell, as the pass
/// walks it: its blocks and the table of contents it generates.
#[derive(Clone, Copy)]
struct DocumentScope<'a> {
    blocks: &'a [Block<'a>],
    toc: &'a TocConfig,
}

/// The titles that hold a cross-reference, as [`TitlePass::resolve`] resolved
/// them.
pub(crate) struct ResolvedTitles {
    /// The document title, when it holds a cross-reference.
    document: Option<Computed>,

    /// The section headings and block titles.
    titles: HashMap<TitleKey, Computed>,

    /// The text a reference to each referenceable section heading or block
    /// title shows, keyed by the ID it is the reference text of.
    /// [`TitleTextResolver`] reads it.
    texts: HashMap<String, String>,

    /// The text a reference to the document as a whole shows when the document
    /// has no title: the title of its first section, its anchors' tags
    /// dropped. `None` for a document that has a title or no section.
    first_section_text: Option<String>,
}

/// The first section of a document that has no title.
#[derive(Clone, Copy)]
struct FirstSection<'a> {
    /// The section's heading.
    title: &'a Content<'a>,

    /// The heading among the nodes, when it holds a cross-reference.
    node: Option<(usize, &'a TitleNode<'a>)>,
}

/// What [`compute`](Coordination::compute) consults and never changes.
struct Coordination<'a> {
    /// The titles carrying cross-references, in document order. When
    /// [`document`](Self::document) is `Some`, the first is the document
    /// title.
    nodes: &'a [TitleNode<'a>],

    /// Referenceable titles, keyed by ID (first registration wins, mirroring
    /// the catalog's own duplicate handling). Each entry carries the node
    /// itself alongside its index, so the recursion never has to look a node
    /// up by index.
    id_to_node: HashMap<&'a str, (usize, &'a TitleNode<'a>)>,

    /// What a reference to the document is recognized by, and the first node,
    /// the document title, when the document title is a node.
    document: Option<(&'a DocumentReference, &'a TitleNode<'a>)>,

    /// The section whose title a reference to the document as a whole shows,
    /// when the document has no title.
    first_section: Option<FirstSection<'a>>,
    catalog: &'a Catalog,
    resolver: &'a dyn ReferenceResolver,
    renderer: &'a dyn InlineRenderer,
}

impl<'a> TitlePass<'a> {
    /// Resolves the cross-references of every title in the document with
    /// `header`, `blocks` and `toc`, through `resolver`. `catalog` is the
    /// document's own, which says which titles are their IDs' reference text,
    /// and `frozen_titles` are the titles already converted for good while the
    /// document was parsed.
    pub(crate) fn resolve(
        header: &'a Header<'_>,
        blocks: &'a [Block<'_>],
        toc: &'a TocConfig,
        catalog: &'a Catalog,
        frozen_titles: &FrozenTitles,
        resolver: &'a dyn ReferenceResolver,
        renderer: &'a dyn InlineRenderer,
    ) -> ResolvedTitles {
        let mut nodes: Vec<TitleNode<'a>> = Vec::new();
        let mut title_index: HashMap<TitleKey, usize> = HashMap::new();

        // The document title is first in document order. It is a node only
        // when it holds a cross-reference, which is also when the header has
        // a `DocumentReference` for it.
        let mut document = None;

        if let Some(reference) = header.document_reference()
            && let Some(title) = header.title_content()
            && let Some(node) = TitleNode::new(title)
        {
            nodes.push(TitleNode {
                map_id: reference.id.clone(),
                ..node
            });

            document = Some(reference);
        }

        collect(blocks, catalog, &mut nodes, &mut title_index);

        let first_section_title = match header.title() {
            Some(_) => None,
            None => first_section_title(blocks),
        };

        // Most documents have no title carrying a cross-reference, and then
        // there is nothing to walk them for.
        if nodes.is_empty() {
            return ResolvedTitles::unwalked(first_section_title);
        }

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
        // its title is its own. The first section's title may be demanded
        // without its ID, by a reference to a document that has no title.
        let first_index = first_section_title
            .and_then(|title| title_index.get(&TitleKey::of(title)))
            .copied();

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
                        .or_else(|| {
                            frozen_titles
                                .first_section()
                                .filter(|_| first_index == Some(index))
                        })
                };

                frozen.map(|resolution| Computed {
                    resolution: resolution.clone(),
                    reference_text: None,
                    unresolved: node.unresolved_in(resolution),
                })
            })
            .collect();

        let mut id_to_node: HashMap<&str, (usize, &TitleNode<'_>)> = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            if let Some(id) = &node.map_id {
                id_to_node.entry(id.as_str()).or_insert((index, node));
            }
        }

        // When the document title is a node, it is the first.
        let document = document.zip(nodes.first());

        let first_section = first_section_title.map(|title| FirstSection {
            title,
            node: first_index.and_then(|index| Some(index).zip(nodes.get(index))),
        });

        let mut pass = TitlePass {
            coordination: Coordination {
                nodes: &nodes,
                id_to_node,
                document,
                first_section,
                catalog,
                resolver,
                renderer,
            },
            memo,
            title_index,
            natural_reference_seen: false,
        };

        if let Some((_, node)) = document {
            pass.compute(0, node, false);
        }

        pass.convert_all(|node| node.converted_at_parse);

        pass.walk_document(DocumentScope { blocks, toc });

        // Every title is on the walk's path but the few that no conversion
        // reaches (a pass block's, say). They are still the block's title.
        pass.convert_all(|_| true);
        pass.finish()
    }

    /// Computes, in document order and each for its own heading, every title
    /// that `include` selects and nothing has computed yet.
    fn convert_all(&mut self, include: impl Fn(&TitleNode<'a>) -> bool) {
        let nodes = self.coordination.nodes;

        for (index, node) in nodes.iter().enumerate().filter(|(_, node)| include(node)) {
            self.compute(index, node, false);
        }
    }

    /// Hands over the computed titles, once every one has been.
    fn finish(self) -> ResolvedTitles {
        let has_document_title = self.coordination.document.is_some();
        let mut computed: Vec<Option<Computed>> = self.memo;

        // A reference to the document title is given its text by
        // `DocumentTitleResolver`, so only the blocks' titles are listed. Each
        // one's text is its memoized conversion, which is what Asciidoctor's
        // reference reuses once the title has been converted.
        let texts = self
            .coordination
            .nodes
            .iter()
            .zip(&computed)
            .skip(usize::from(has_document_title))
            .filter_map(|(node, computed)| {
                Some((
                    node.map_id.clone()?,
                    computed.as_ref()?.reference_text().to_owned(),
                ))
            })
            .collect();

        let first_section_text = self.coordination.first_section.map(|section| {
            let computed = section
                .node
                .and_then(|(index, _)| computed.get(index).and_then(Option::as_ref));

            drop_anchor_tags(computed.map_or_else(
                || section.title.rendered(),
                |computed| computed.resolution.rendered.as_str(),
            ))
        });

        let document = has_document_title
            .then(|| computed.first_mut().and_then(Option::take))
            .flatten();

        let titles = self
            .title_index
            .into_iter()
            .filter_map(|(key, index)| Some((key, computed.get_mut(index)?.take()?)))
            .collect();

        ResolvedTitles {
            document,
            titles,
            texts,
            first_section_text,
        }
    }

    /// Converts the titles of `scope` in the order Asciidoctor's HTML
    /// converter first needs each one: for its own heading, for an entry in the
    /// table of contents, or as the link text of a reference to it.
    fn walk_document(&mut self, scope: DocumentScope<'a>) {
        // The table of contents precedes the body for every placement but
        // these.
        if scope.toc.precedes_body() {
            self.convert_outline(scope.blocks, scope.toc.levels);
        }

        self.walk(scope.blocks, scope);
    }

    /// Converts the titles `blocks` need, in conversion order. `scope` is the
    /// document they are in.
    fn walk(&mut self, blocks: &'a [Block<'a>], scope: DocumentScope<'a>) {
        for block in blocks {
            // This table of contents follows the preamble, but is converted
            // ahead of it.
            if scope.toc.mode == TocMode::Preamble && matches!(block, Block::Preamble(_)) {
                self.convert_outline(scope.blocks, scope.toc.levels);
            }

            if let Block::Section(section) = block {
                self.convert_title(section.section_title_content());
            }

            if let Some(title) = block.title_content() {
                self.convert_title(title);
            }

            if let Some(content) = block.content() {
                self.convert_targets(content);
            }

            match block {
                Block::Table(table) => {
                    for cell in table.cells() {
                        match cell.content() {
                            TableCellContent::Simple(content) => self.convert_targets(content),

                            TableCellContent::AsciiDoc(cell) => {
                                if let Some(title) = cell.title_content() {
                                    self.convert_targets(title);
                                }

                                self.walk_document(DocumentScope {
                                    blocks: cell.blocks(),
                                    toc: cell.toc(),
                                });
                            }
                        }
                    }
                }

                Block::Toc(toc) if scope.toc.mode == TocMode::Macro => {
                    let levels = toc
                        .macro_attrlist()
                        .named_attribute("levels")
                        .or_else(|| {
                            toc.attrlist()
                                .and_then(|attrlist| attrlist.named_attribute("levels"))
                        })
                        .map_or(scope.toc.levels, |levels| levels_from_value(levels.value()));

                    self.convert_outline(scope.blocks, levels);
                }

                _ => self.walk(block.nested_blocks(), scope),
            }
        }
    }

    /// Converts the headings a table of contents `levels` deep lists for the
    /// sections in `blocks`. The first level of sections is always listed.
    fn convert_outline(&mut self, blocks: &'a [Block<'a>], levels: usize) {
        for block in blocks {
            if let Block::Section(section) = block
                && section.section_type() != SectionType::Discrete
            {
                self.convert_title(section.section_title_content());

                if section.level() < levels {
                    self.convert_outline(block.nested_blocks(), levels);
                }
            }
        }
    }

    /// Computes `node`, the title at `index`, if nothing has yet (see
    /// [`Coordination::compute`]).
    fn compute(&mut self, index: usize, node: &TitleNode<'a>, resolving_xref: bool) {
        self.coordination
            .compute(index, node, &mut self.memo, resolving_xref);
    }

    /// Converts `title` for its own heading, if it holds a cross-reference.
    fn convert_title(&mut self, title: &Content<'_>) {
        if let Some(&index) = self.title_index.get(&TitleKey::of(title))
            && let Some(node) = self.coordination.nodes.get(index)
        {
            self.compute(index, node, false);
        }
    }

    /// Converts the titles that the references in `content`, which is not a
    /// title, need for their link text.
    ///
    /// A reference whose target could be a title's text rather than an ID (a
    /// natural reference: the target is no ID, and has a space or a capital
    /// letter in it) makes Asciidoctor compare it with every element's
    /// reference text. The first one therefore converts every title, before
    /// any is needed for link text.
    ///
    /// Asciidoctor does the same on meeting a natural reference in a title,
    /// in the middle of converting that title, so that others keep `[id]` for
    /// their references. That is deliberately not copied: a title's natural
    /// reference converts only its own target.
    fn convert_targets(&mut self, content: &Content<'_>) {
        let Some(deferred) = content.deferred_parts() else {
            return;
        };

        for xref in deferred.block.iter().chain(deferred.footnote) {
            let catalog = self.coordination.catalog;

            if !self.natural_reference_seen
                && xref.derived.is_none()
                && !catalog.contains_id(&xref.target)
                && xref.target.contains(|c: char| c == ' ' || c.is_uppercase())
            {
                self.natural_reference_seen = true;
                self.convert_all(|_| true);
            }

            let context = ResolutionContext {
                target: &xref.target,
                provided_text: xref.provided_text.as_deref(),
                derived: xref.derived.as_ref(),
            };

            // The same goes for a reference to a document without a title.
            if shows_first_section(xref)
                && let Some((index, node)) = self
                    .coordination
                    .first_section
                    .and_then(|section| section.node)
                && self.memo.get(index).is_some_and(Option::is_none)
                && self.coordination.resolver.resolve(&context).is_none()
            {
                self.compute(index, node, true);
            }

            // The resolver is asked only about a title still to be converted.
            if let Some(id) = catalog.same_document_id(&xref.target)
                && let Some(&(index, node)) = self.coordination.id_to_node.get(id.as_str())
                && self.memo.get(index).is_some_and(Option::is_none)
                && let Some(reference) = self.coordination.resolver.resolve(&context)
                && local_title_target(catalog, &context, &reference).is_some()
            {
                self.compute(index, node, true);
            }
        }
    }
}

impl<'a> TitleNode<'a> {
    /// The node for `title`, when it holds a cross-reference: one that no
    /// reference reaches, which the caller amends.
    fn new(title: &'a Content<'_>) -> Option<Self> {
        let deferred = title.deferred_parts()?;
        let render_snapshot = title.render_snapshot()?;

        Some(Self {
            block: deferred.block.to_vec(),
            footnote: deferred.footnote.to_vec(),
            template: deferred.template.to_vec(),
            map_id: None,
            reference_text_omits_footnotes: false,
            converted_at_parse: false,
            inlines: title.inlines().to_vec(),
            render_snapshot: render_snapshot.clone(),
        })
    }

    /// The targets that a frozen title's `resolution` left unresolved.
    ///
    /// `compute` never walks a frozen node's segments, and
    /// `document::title_freeze` deliberately reports nothing itself, because a
    /// `PossibleInvalidReference` warning only survives as part of a
    /// resolution sweep's own output. `resolution.block_ordered` already says
    /// which segment never resolved (a `None` — computed once, at freeze time,
    /// against whatever the catalog knew then, and never revisited). A
    /// footnote's segments are left to the footnote pass, as in `compute`.
    fn unresolved_in(&self, resolution: &Resolution) -> Vec<String> {
        self.block
            .iter()
            .zip(&resolution.block_ordered)
            .filter(|(segment, destination)| destination.is_none() && segment.derived.is_none())
            .map(|(segment, _)| segment.target.clone())
            .collect()
    }
}

impl ResolvedTitles {
    /// The result for a document with no title that holds a cross-reference,
    /// where `first_section` is the title of the first section if the document
    /// has none of its own.
    pub(crate) fn unwalked(first_section: Option<&Content<'_>>) -> Self {
        Self {
            document: None,
            titles: HashMap::new(),
            texts: HashMap::new(),
            first_section_text: first_section.map(|title| drop_anchor_tags(title.rendered())),
        }
    }

    /// Installs the document title in `header` (see
    /// [`Header::install_resolved_title`]), if it holds a cross-reference, and
    /// reports its unresolved targets in `warnings`.
    pub(crate) fn install_document_title<'src>(
        &self,
        header: &mut Header<'src>,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        if let Some(computed) = &self.document {
            if let Some(title) = header.title_content() {
                computed.report_unresolved(title.original(), warnings);
            }

            header.install_resolved_title(&computed.resolution, renderer, warnings);
        }
    }

    /// Installs the final rendering of `title`, a section heading or block
    /// title, if it holds a cross-reference, and reports its unresolved targets
    /// in `warnings` against `source`.
    ///
    /// This installs both views the resolution carries: the coordinated
    /// rendered string, and — mirrored into the title's inline tree — the
    /// resolved destinations of its cross-references.
    pub(crate) fn install<'src>(
        &self,
        title: &mut Content<'src>,
        source: Span<'src>,
        renderer: &dyn InlineRenderer,
        warnings: &mut ReferenceWarnings<'src>,
    ) {
        if let Some(computed) = self.titles.get(&TitleKey::of(title)) {
            computed.report_unresolved(source, warnings);

            let resolution = &computed.resolution;
            title.set_rendered(resolution.rendered.clone());
            title.mirror_tree_xref_resolution(
                &resolution.block_ordered,
                &resolution.footnote_ordered,
            );

            // **After** the mirror, not before: a footnote defined in this
            // title is folded from the title's own subtree, and that subtree
            // only carries the destinations just resolved once
            // `mirror_tree_xref_resolution` has installed them. The fold
            // `compute` took cannot serve — it ran on a *clone* holding only
            // the block-level list, because the pass only reads the document.
            title.collect_own_folded_footnotes(renderer, warnings);
        }
    }
}

/// Walks `blocks` in document order, collecting each section heading and block
/// title that carries cross-references, along with its index.
fn collect<'a>(
    blocks: &'a [Block<'a>],
    catalog: &Catalog,
    nodes: &mut Vec<TitleNode<'a>>,
    title_index: &mut HashMap<TitleKey, usize>,
) {
    for block in blocks {
        // A section's resolvable title is its heading.
        if let Block::Section(section) = block {
            let title = section.section_title_content();

            if let Some(node) = TitleNode::new(title) {
                let id = section.reference_id();

                let converted_at_parse = id
                    .as_deref()
                    .is_some_and(|id| catalog.is_title_converted(id, title.original()));

                let map_id = id.filter(|id| catalog.is_title_reftext(id, title.original()));

                title_index.insert(TitleKey::of(title), nodes.len());

                nodes.push(TitleNode {
                    converted_at_parse,
                    map_id,
                    reference_text_omits_footnotes: true,
                    ..node
                });
            }
        }

        // A block's `.Title` decoration — a *discrete* heading's included,
        // which is the one section kind that keeps its own (a non-discrete
        // section's is carried into its first block; its heading was collected
        // above). When the block's ID has the title as its reference text, a
        // reference to the block shows the title as resolved here. The ID is
        // checked against the title's own span: a discrete heading's ID is its
        // heading's, never this decoration's.
        if let Some(title) = block.title_content()
            && let Some(node) = TitleNode::new(title)
        {
            title_index.insert(TitleKey::of(title), nodes.len());

            nodes.push(TitleNode {
                map_id: block
                    .id()
                    .filter(|id| catalog.is_title_reftext(id, title.original()))
                    .map(str::to_owned),
                ..node
            });
        }

        if let Block::Table(table) = block {
            for cell in table.cells() {
                if let TableCellContent::AsciiDoc(cell) = cell.content() {
                    collect(cell.blocks(), catalog, nodes, title_index);
                }
            }
        }

        collect(block.nested_blocks(), catalog, nodes, title_index);
    }
}

impl<'a> Coordination<'a> {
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
        &self,
        index: usize,
        node: &TitleNode<'a>,
        memo: &mut [Option<Computed>],
        resolving_xref: bool,
    ) -> String {
        if let Some(Some(computed)) = memo.get(index) {
            return computed.resolution.rendered.clone();
        }

        let Coordination {
            id_to_node,
            document,
            first_section,
            catalog,
            resolver,
            renderer,
            ..
        } = self;

        // The targets this title cannot resolve, reported when it is installed.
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
                reference.text = Some(self.compute(target_index, target_node, memo, true));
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
                && let Some(derived) = xref.derived.as_ref().filter(|derived| {
                    document.shows_title(derived)
                        || (index == 0 && document.shows_title_within_title(derived))
                })
            {
                let text = drop_anchor_tags(&self.compute(0, document_node, memo, true));

                resolved = Some(ResolvedReference::new(derived.href.clone(), Some(text)));
            }

            // In a document without a title, such a reference shows the title
            // of the first section.
            if !resolving_xref
                && resolved.is_none()
                && shows_first_section(xref)
                && let Some(section) = first_section
            {
                let text = match section.node {
                    Some((index, node)) => drop_anchor_tags(&self.compute(index, node, memo, true)),
                    None => drop_anchor_tags(section.title.rendered()),
                };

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
        // (see [`ResolvedTitles::install`]). These are the very segments the
        // rendering below is computed from, so the tree cannot disagree with
        // the string.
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

        if let Some(slot) = memo.get_mut(index) {
            *slot = Some(Computed {
                resolution: Resolution {
                    rendered: rendered.clone(),
                    block_ordered,
                    footnote_ordered,
                },
                reference_text,
                unresolved,
            });
        }
        rendered
    }
}

/// A [`ReferenceResolver`] that shows a section heading or block title as
/// [`TitlePass::resolve`] resolved it, for the references in a
/// document's content, and otherwise defers to `inner`.
///
/// It changes only the display text of a reference that resolved to a
/// referenceable title in this document. The same rules apply as between
/// titles (see [`local_title_target`]): explicit link text wins, and so does
/// a resolver that sent the reference elsewhere or chose its own text.
pub(crate) struct TitleTextResolver<'a> {
    inner: &'a dyn ReferenceResolver,
    catalog: &'a Catalog,
    titles: &'a ResolvedTitles,
}

impl<'a> TitleTextResolver<'a> {
    /// Wraps `inner`, showing `titles`. `catalog` is the
    /// document's own, which those titles' IDs are registered in.
    pub(crate) fn new(
        inner: &'a dyn ReferenceResolver,
        catalog: &'a Catalog,
        titles: &'a ResolvedTitles,
    ) -> Self {
        Self {
            inner,
            catalog,
            titles,
        }
    }
}

impl ReferenceResolver for TitleTextResolver<'_> {
    fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
        let mut resolved = self.inner.resolve(context);

        if resolved.is_none()
            && context.provided_text.is_none_or(str::is_empty)
            && context
                .derived
                .is_some_and(|derived| derived.shows_first_section)
            && let Some(text) = &self.titles.first_section_text
        {
            return Some(ResolvedReference::new("#".to_owned(), Some(text.clone())));
        }

        if let Some(reference) = resolved.as_mut()
            && let Some(id) = local_title_target(self.catalog, context, reference)
            && let Some(text) = self.titles.texts.get(&id)
        {
            reference.text = Some(text.clone());
        }

        resolved
    }
}

/// The heading of the first section among a document's `blocks`.
fn first_section_title<'a>(blocks: &'a [Block<'a>]) -> Option<&'a Content<'a>> {
    blocks.iter().find_map(|block| match block {
        Block::Section(section) if section.section_type() != SectionType::Discrete => {
            Some(section.section_title_content())
        }
        _ => None,
    })
}

/// Whether `xref` shows the title of the document's first section, unless a
/// resolver claims it.
fn shows_first_section(xref: &XrefSegment) -> bool {
    xref.provided_text.as_deref().is_none_or(str::is_empty)
        && xref
            .derived
            .as_ref()
            .is_some_and(|derived| derived.shows_first_section)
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
///   `[^top]`, whether the document has a `reftext` or not. One to the
///   document's ID that carries its own text, because the body changed the
///   document's `reftext`, shows `[id]`.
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

        None => xref.derived.as_ref().and_then(|derived| {
            let text = if derived.href == "#" {
                SELF_REFERENCE_FALLBACK_TEXT.to_owned()
            } else if derived.href.strip_prefix('#') == Some(xref.target.as_str()) {
                format!("[{}]", xref.target)
            } else {
                return None;
            };

            Some(ResolvedReference::new(derived.href.clone(), Some(text)))
        }),
    }
}
