//! Parse-time, demand-driven title cross-reference resolution.
//!
//! [`document::title_refs`](super::title_refs) resolves every title's
//! cross-references once, in document order, against the *complete* catalog —
//! which is correct for a title nothing forces to convert any earlier. It is
//! not the whole story: Asciidoctor also converts a section's title *eagerly*,
//! during parsing, whenever generating *another* section's auto-id needs this
//! title's reference text (`Section#id` calls `generate_id`, which reads the
//! referenced section's converted `title` when building the id string from a
//! title that embeds a cross-reference to it).
//!
//! Asciidoctor memoizes a section's converted title the first time anything
//! reads it, and never recomputes it afterward. When that first read happens
//! *during parsing* — because some auto-generated id demanded it — a forward
//! cross-reference embedded in the title that is not yet resolvable at that
//! moment is frozen as its bracketed `[target]` fallback forever: not just
//! for whoever demanded it, but for the title's own final rendering too, even
//! once the real target is parsed moments later. See issue #1110.
//!
//! This module is the parse-time half of that behavior, called from
//! [`SectionBlock::parse`](crate::blocks::SectionBlock::parse) exactly when a
//! section is about to auto-generate its own id — the one parse-time trigger
//! for eager conversion. [`resolve_now`] resolves and folds *that* section's
//! own title against the catalog as it currently stands (which is also what
//! its id gets built from), [`demand`]-ing (and permanently freezing) any
//! *earlier* title it depends on. Freezing records a
//! [`Resolution`] on the [`Parser`] for the rest of the parse, after which the
//! [`Document`](crate::Document) the parse produced takes the whole set over
//! as its [`FrozenTitles`], so that:
//!
//! - [`document::title_refs`](super::title_refs)'s post-parse pass, which
//!   otherwise treats every title as freely recomputable, seeds its memo from
//!   the document's [`FrozenTitles`] first and skips recomputing whatever it
//!   finds already frozen — installing the very same rendering (and resolved
//!   destinations) this module computed, for both the frozen section's own
//!   heading and anyone else's reference to it.
//! - A plain (non-title) cross-reference — resolved separately, and never
//!   re-resolved against a title's tree the way a title-to-title one is — sees
//!   the same frozen text too, because freezing installs it as the section's
//!   registered catalog reference text (`Catalog::set_reftext`).
//!
//! # It is the *target*, never the demander, that freezes
//!
//! Generating a section's own auto-id is what *triggers* this module, but it
//! is never what gets frozen: the id-generating section's own title is
//! resolved once more, fresh, by the ordinary post-parse pass — through that
//! sweep's own resolver — and it stays open to a target of its own, should a
//! still-later section's id happen to demand it. Only a title reached through
//! [`demand`] — an *earlier*, already-registered section this title embeds a
//! cross-reference to — is ever frozen.
//!
//! Asciidoctor goes further. `Section.generate_id` reads the section's
//! converted `title`, which caches that conversion, so the id-generating
//! section's own heading keeps it too: a reference in it to a target parsed
//! later shows in brackets (`== See <<later>>` gives `See [later]` there,
//! where the post-parse pass here resolves it). This module keeps that
//! conversion for one purpose only ([`register_converted_title`]): a
//! still-later section whose id demands this one freezes it *as converted
//! then*, rather than resolving it again as a demanded title.
//!
//! A title nothing ever demands this way is untouched by this module: it
//! stays exactly as recomputable as it always was, resolved once the whole
//! document is known, by the ordinary post-parse pass — which is also what
//! ultimately resolves an id-generating section's own title, per the above.
//!
//! # A cross-document reference is never frozen
//!
//! A demanded title's own resolution is only actually installed as frozen
//! when it is *safe* to — see [`resolve_now`]'s own docs. A cross-document
//! target (`xref:other.adoc#topic[]`) can only ever be resolved by a host
//! supplied later, explicitly, to `Document::resolve_references` — arbitrarily
//! many times, each an independent sweep, per that method's own contract —
//! never by this module, which only ever consults the built-in,
//! same-document [`CatalogResolver`]. Freezing such a title anyway would
//! permanently bake in today's local-only fallback and deny every later sweep
//! the chance to do better. So a title reached through a cross-document
//! segment — its own, or one embedded (transitively) in a title it demands —
//! is resolved for this one demand and then left exactly as recomputable as
//! it was, open to a later demand that might find the catalog (or the
//! resolver) different next time.
//!
//! # A demanded title shows every reference in brackets
//!
//! A demanded title is converted *while the demanding reference's own text is
//! being worked out*. Asciidoctor gives every reference it meets in that state
//! the bracketed `[target]` fallback, whether its target is known or not (the
//! converter's `@resolving_xref` guard, which
//! [`document::title_refs`](super::title_refs) follows as well). So every
//! reference in a frozen title shows its target in brackets, and none is
//! demanded in turn. Only its destination is looked up, against the catalog
//! as it stands (see [`resolve_demanded`]). `[#s0]` `== Zero`, `[#s1]`
//! `== One <<s0>>`, `== Auto <<s1>>` freezes `s1` as `One [s0]`, though `s0`
//! is known by then, and gives the auto-generated id `_auto_one_s0`.
//!
//! # The document title is demanded too
//!
//! A reference to the document — to its ID, or to the document as a whole
//! (`<<#>>`) — whose text is the document title demands that title the same
//! way, and an id-generating section heading that holds one freezes it.
//! (Not while the `title` attribute is set: Asciidoctor shows the attribute for
//! such a reference instead, so the title itself is not demanded.) Every
//! reference in it shows its target in brackets, as in any demanded title. See
//! [`demand_document_title`].
//!
//! In a document without a title, the title of its first section takes that
//! place, once the section has been parsed in full: only then has Asciidoctor
//! added it to the document. See [`demand_first_section`].
//!
//! A document title that is not frozen (one holding a cross-document
//! reference) keeps every heading that shows it from being frozen too, as a
//! section target that is not frozen does: a later sweep with a host's
//! resolver can change the title, and the heading must change with it.
//!
//! # A demanded title renders from a template
//!
//! The *id-generating* section's title is converted while its inline tree is
//! at hand, so [`resolve_now`] folds that tree, and a cross-reference shows its
//! target's text wherever it is written (`== See *<<s1>>*` generates
//! `_see_first`).
//!
//! A *demanded* title is converted later. [`Parser`] cannot itself be generic
//! over the source lifetime (see [`OwnedTitle`](crate::content::OwnedTitle)'s
//! own docs for why), so the per-id state this module retains
//! ([`RecomputableTitle`]) cannot hold a borrowed inline tree. It renders
//! through [`render_xref_template`] instead, where only a **top-level**
//! reference is a splice point: one **nested** inside another construct
//! (`*<<tgt>>*`) is part of its enclosing literal, rendered when the title was
//! registered.
//!
//! That is no loss for most references. Every reference in a demanded title
//! shows its target in brackets, so the nested one is rendered that way, and
//! only its destination could change by the time of the demand. It does so
//! when a natural reference (`*<<Section Title>>*`) names a title parsed in
//! between. Such a title is not frozen, so that the post-parse pass, which has
//! the tree, gives its heading the right destination (see
//! [`resolve_demanded`]).

use std::collections::HashMap;

use crate::{
    Parser,
    content::{
        Content, XrefSegment, XrefTemplatePiece, demanded_title_template,
        inline_builder::fold_html, render_xref_template, resolved_destinations,
        resolved_title_tree,
    },
    document::title_refs::{DocumentReference, resolved_while_resolving_xref},
    parser::{
        CatalogResolver, ReferenceResolver, RenderSnapshot, ResolutionContext, ResolvedReference,
        drop_anchor_tags,
    },
};

/// The resolved outcome of one title: its final rendering, plus the resolved
/// destinations of its cross-references in placeholder order.
///
/// Shared between this module and
/// [`document::title_refs`](super::title_refs), which is the only reason it
/// is [`Clone`]: a frozen resolution computed here is cloned into that pass's
/// memo, once per document, rather than recomputed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Resolution {
    /// The title's final rendered form, with cross-title references
    /// coordinated.
    pub(crate) rendered: String,

    /// The resolved destination of each title-level cross-reference, in
    /// document order, ready for mirroring into the title tree.
    pub(crate) block_ordered: Vec<Option<ResolvedReference>>,

    /// The resolved destination of each cross-reference embedded in a
    /// footnote the title carries, in segment order, ready for mirroring into
    /// the title tree's footnote subtrees.
    pub(crate) footnote_ordered: Vec<Option<ResolvedReference>>,
}

/// A fully-owned (`'static`-shaped) snapshot of a section heading's own
/// deferred cross-references — everything [`resolve_demanded`] needs to resolve
/// and render it later, without the borrowed inline tree
/// [`Content::deferred_parts`](crate::content::Content::deferred_parts)
/// itself cannot outlive.
///
/// Registered under the section's id as soon as it is known, so a *later*
/// section's own demand can still reach it, unless the section's title was
/// converted to generate that id (see [`register_converted_title`]).
#[derive(Clone, Debug)]
pub(crate) struct RecomputableTitle {
    /// The title's block-level cross-references, in document order, each with
    /// the destination it had when the title was registered, which a nested
    /// one is rendered with in `template`.
    block: Vec<XrefSegment>,

    /// The cross-references the title's footnotes carry.
    footnote: Vec<XrefSegment>,

    /// The template this title renders from — see the module docs' "A demanded
    /// title renders from a template" section.
    template: Vec<XrefTemplatePiece>,

    /// The document state where the title was written, which its
    /// cross-references are rendered under when it is computed — later in the
    /// parse, once a section's demand reaches it.
    render_snapshot: RenderSnapshot,
}

impl RecomputableTitle {
    /// The snapshot of `title`, or `None` when it holds no cross-reference.
    pub(crate) fn new(title: &Content<'_>, parser: &Parser) -> Option<Self> {
        title
            .deferred_parts()
            .zip(title.render_snapshot())
            .and_then(|(deferred, render_snapshot)| {
                let mut block = deferred.block.to_vec();
                resolve_bracketed(&mut block, parser);

                resolved_title_tree(title.inlines(), &resolved_destinations(&block)).map(|tree| {
                    Self {
                        template: demanded_title_template(
                            &tree,
                            &*parser.renderer,
                            &render_snapshot.context(),
                        ),
                        block,
                        footnote: deferred.footnote.to_vec(),
                        render_snapshot: render_snapshot.clone(),
                    }
                })
            })
    }

    /// The indices into `block` of the cross-references that are the template's
    /// splice points, in ascending order. Every other one is nested in one of
    /// its literals.
    fn spliced(&self) -> impl Iterator<Item = usize> + '_ {
        self.template.iter().filter_map(|piece| match piece {
            XrefTemplatePiece::Xref(index) => Some(*index),
            XrefTemplatePiece::Literal(_) => None,
        })
    }
}

/// The document title's own deferred cross-references, retained for a demand
/// the way a section heading's are, together with what a reference to the
/// document is recognized by.
///
/// Registered by the header of the outermost document only, and only when its
/// title holds a cross-reference.
#[derive(Clone, Debug)]
pub(crate) struct RecomputableDocumentTitle {
    /// The title's deferred cross-references.
    pub(crate) title: RecomputableTitle,

    /// What a reference that shows the title is recognized by.
    pub(crate) reference: DocumentReference,
}

/// The titles frozen during one parse: section headings keyed by section id,
/// and the document title — the [`Resolution`] each was permanently fixed to
/// when something demanded its reference text before the parse was over. See
/// the module docs.
///
/// Collected on the [`Parser`] while the parse runs, then handed to the
/// [`Document`](crate::Document) that parse produced, which owns them from
/// then on: they describe that document, not the parser's configuration.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct FrozenTitles {
    sections: HashMap<String, Resolution>,
    document: Option<Resolution>,

    /// The first section's heading, where a reference to a document without a
    /// title demanded it and it is not in `sections`: it has no ID, or its ID
    /// has other reference text.
    first_section: Option<Resolution>,
}

impl FrozenTitles {
    /// Returns the frozen resolution for the section heading `id`, if it has
    /// one.
    pub(crate) fn resolution(&self, id: &str) -> Option<&Resolution> {
        self.sections.get(id)
    }

    /// Returns the frozen resolution of the document title, if it has one.
    pub(crate) fn document(&self) -> Option<&Resolution> {
        self.document.as_ref()
    }

    /// Returns the frozen resolution of the first section's heading, if a
    /// reference to the document demanded it and its ID could not.
    pub(crate) fn first_section(&self) -> Option<&Resolution> {
        self.first_section.as_ref()
    }
}

/// The first section of the document, whose title is what a reference to a
/// document without a title of its own shows.
#[derive(Clone, Debug)]
pub(crate) struct FirstSection {
    /// The section's ID, unless another element has it.
    pub(crate) id: Option<String>,

    /// The heading as rendered when it was parsed.
    pub(crate) text: String,

    /// The heading's deferred cross-references, when it has any.
    pub(crate) title: Option<RecomputableTitle>,

    /// The heading as converted to generate the section's ID, when it was and
    /// it holds a cross-reference, and whether that is safe to freeze.
    pub(crate) converted: Option<(Resolution, bool)>,

    /// Whether the section has been parsed in full.
    pub(crate) complete: bool,
}

/// Parse-time demand-driven title state, threaded on the [`Parser`] for the
/// life of one parse. See the module docs.
#[derive(Clone, Debug, Default)]
pub(crate) struct TitleFreezeState {
    /// The deferred title parts of every section without an explicit reftext
    /// or an entry in `converted`, keyed by its registered id — a potential
    /// demand *target*, whether or not anything ever actually demands it.
    recomputable: HashMap<String, RecomputableTitle>,

    /// The resolution an id-generating section's own title was given, keyed
    /// by the id it generated, alongside whether it is safe to freeze: what a
    /// later demand for that id gets (see the module docs' "It is the target,
    /// never the demander" section).
    converted: HashMap<String, (Resolution, bool)>,

    /// The document title's own deferred title parts, when it has any — a
    /// potential demand target like each entry of `recomputable`.
    document: Option<RecomputableDocumentTitle>,

    /// The first section of the outermost document, once its heading has been
    /// parsed.
    first_section: Option<FirstSection>,

    /// The frozen resolution for an id that was demanded during parsing, and
    /// for the document title if it was. Once set, never overwritten — that
    /// permanence is the freeze.
    frozen: FrozenTitles,
}

impl TitleFreezeState {
    /// Returns the frozen resolution for `id`, if it has one.
    pub(crate) fn frozen_resolution(&self, id: &str) -> Option<&Resolution> {
        self.frozen.resolution(id)
    }

    /// Whether the heading of the document's first section has been parsed.
    pub(crate) fn has_first_section(&self) -> bool {
        self.first_section.is_some()
    }

    /// Records the document's first section, as its heading is parsed.
    pub(crate) fn set_first_section(&mut self, section: FirstSection) {
        self.first_section = Some(section);
    }

    /// Records that the document's first section has been parsed in full.
    pub(crate) fn complete_first_section(&mut self) {
        self.first_section
            .iter_mut()
            .for_each(|section| section.complete = true);
    }

    /// The title of the document's first section as it was rendered when it
    /// was parsed, once that section has been parsed in full.
    pub(crate) fn first_section_text(&self) -> Option<&str> {
        self.first_section
            .as_ref()
            .filter(|section| section.complete)
            .map(|section| section.text.as_str())
    }

    /// Hands over the titles frozen during this parse, leaving none behind.
    ///
    /// Called once the parse is complete, so the [`Document`] it produced owns
    /// its frozen titles. A later `Document::resolve_references` sweep reads
    /// them from there rather than from whatever parser the caller supplies,
    /// which may be a clone taken before this parse or one that has since
    /// parsed another document.
    ///
    /// [`Document`]: crate::Document
    pub(crate) fn take_frozen(&mut self) -> FrozenTitles {
        std::mem::take(&mut self.frozen)
    }
}

/// Registers `id`'s own deferred title parts as a potential demand target —
/// called once the section's final id is known, for every section without an
/// explicit reftext whose title was not converted to generate that id.
///
/// Unconditional: nothing can have frozen `id` yet. Freezing only ever
/// reaches an id [`demand`] finds already registered here, and `id` itself
/// only becomes registered — atomically, within this same
/// [`SectionBlock::parse`](crate::blocks::SectionBlock::parse) call, with no
/// other section's parse interleaved — a few lines after the catalog
/// registration `Catalog::same_document_id` requires to resolve *to* it in
/// the first place. There is consequently no window in which some other,
/// still-parsing section could demand `id` before this call installs its
/// snapshot.
pub(crate) fn register_recomputable_title(parser: &mut Parser, id: &str, title: &Content<'_>) {
    let title = RecomputableTitle::new(title, parser);

    parser
        .title_freeze_state_mut()
        .recomputable
        .extend(title.map(|title| (id.to_string(), title)));
}

/// Records the resolution [`resolve_now`] gave an id-generating section's own
/// title, under the id it generated, for a later [`demand`] of that id: the
/// section's title was converted while its id was built, and Asciidoctor
/// caches that conversion. Called in place of [`register_recomputable_title`],
/// for a section without an explicit reftext.
pub(crate) fn register_converted_title(
    parser: &mut Parser,
    id: &str,
    resolution: Resolution,
    freezable: bool,
) {
    parser
        .title_freeze_state_mut()
        .converted
        .insert(id.to_string(), (resolution, freezable));
}

/// Registers the document title's own deferred title parts as a potential
/// demand target — called by the header of the outermost document, once its
/// title is built, when that title holds a cross-reference.
pub(crate) fn register_document_title(parser: &mut Parser, title: RecomputableDocumentTitle) {
    parser.title_freeze_state_mut().document = Some(title);
}

/// Resolves and folds `title` right now, against the catalog as it currently
/// stands, [`demand`]-ing (and freezing) any earlier title it depends on.
/// Returns `None` when the title holds no cross-reference to resolve.
///
/// Called for the *id-generating* section's own title — the computation that
/// decides its id string — never installed as that section's own frozen
/// resolution (see the module docs' "It is the target, never the demander"
/// section): only what this walk reaches *through* [`demand`] ever freezes.
///
/// This reports no warnings of its own for a target it cannot resolve: a
/// `PossibleInvalidReference` warning only ever survives as part of a
/// resolution *sweep*'s own output (`Document::replace_reference_warnings`
/// discards every prior one whenever a new sweep runs, including the one
/// [`Parser::parse`] itself always performs right after parsing finishes), so
/// a warning pushed here would be silently wiped moments later. Instead, a
/// frozen node's [`Resolution::block_ordered`] carries a `None` for exactly
/// the segments that never resolved, which
/// [`document::title_refs`](super::title_refs)'s own sweep reads back to
/// report them itself — the one place a warning is safe from being
/// overwritten by the very sweep it's part of. (A footnote's segments are
/// reported by the sweep's footnote pass, from the footnote's own copy.)
///
/// The second element of the returned pair says whether this resolution is
/// safe to [`freeze`](demand): `false` when any segment reached — directly on
/// `title`, or through a [`demand`]ed target or the document title — carries
/// its own
/// [`DerivedReference`](crate::parser::DerivedReference) (a cross-document-
/// shaped target, e.g. `xref:other.adoc#topic[]`). A parse only ever consults
/// the built-in, same-document [`CatalogResolver`] (a host's own resolver, if
/// any, is supplied later, explicitly, to `Document::resolve_references`,
/// arbitrarily many times, each an independent sweep); permanently baking in
/// today's local-only fallback for such a target would deny every later sweep
/// the chance to resolve it properly, defeating that contract. A target this
/// walk simply cannot find yet (same-document-shaped, not `derived`, just not
/// registered) does *not* taint freezability — that is the ordinary, correct
/// case issue #1110 exists for, and Asciidoctor freezes it too.
pub(crate) fn resolve_now(title: &Content<'_>, parser: &mut Parser) -> Option<(Resolution, bool)> {
    let (deferred, render_snapshot) = title.deferred_parts().zip(title.render_snapshot())?;

    let mut block = deferred.block.to_vec();
    let mut footnote = deferred.footnote.to_vec();
    let mut freezable = true;

    for xref in block.iter_mut().chain(footnote.iter_mut()) {
        if xref.derived.is_some() {
            freezable = false;
        }

        let mut resolved = {
            let catalog = parser.catalog();
            CatalogResolver::new(&catalog).resolve(&ResolutionContext {
                target: &xref.target,
                provided_text: xref.provided_text.as_deref(),
                derived: xref.derived.as_ref(),
            })
        };

        // Explicit link text is used verbatim, so a target that only
        // supplies its own reference text need not be consulted — mirroring
        // `document::title_refs::compute`'s identical check.
        let has_explicit_text = xref.provided_text.as_deref().is_some_and(|t| !t.is_empty());

        let target_id = if has_explicit_text {
            None
        } else {
            parser.catalog().same_document_id(&xref.target)
        };

        // Unlike `document::title_refs::compute`, there is no check here that
        // the text echoes the catalog's: the only resolver a parse can ever
        // consult is the built-in `CatalogResolver` (a host's own resolver, if
        // any, is only ever supplied later, explicitly, to
        // `Document::resolve_references` — long after parsing finishes), and
        // `CatalogResolver`'s own text is always read from this same catalog
        // entry, so it can never disagree with it.
        //
        // `demand` answers only for a target with a title of its own to
        // resolve. Any other target's catalog reference text is final, and
        // stays.
        if let Some(reference) = resolved.as_mut()
            && let Some(target_id) = target_id.as_deref()
            && reference.href.strip_prefix('#') == Some(target_id)
            && let Some((text, target_freezable)) = demand(target_id, parser)
        {
            freezable &= target_freezable;
            reference.text = Some(text);
        }

        // A reference that shows the document title demands that title in
        // the same way: one to the document's ID, which the catalog has
        // resolved, or one to the document as a whole, which carries the
        // title as parsed for its text. See the module docs' "The document
        // title is demanded too" section.
        let document = parser
            .title_freeze_state()
            .document
            .as_ref()
            .filter(|document| {
                !has_explicit_text
                    && match resolved.as_ref() {
                        Some(reference) => document.reference.is_document_href(&reference.href),
                        None => xref
                            .derived
                            .as_ref()
                            .is_some_and(|derived| document.reference.shows_title(derived)),
                    }
            })
            .cloned();

        if let Some(document) = document {
            // A heading that shows a title left open must stay open with it,
            // or a later sweep would change the title and not the heading.
            let (title, title_freezable) = demand_document_title(&document, parser);
            freezable &= title_freezable;

            match resolved.as_mut() {
                Some(reference) => reference.text = Some(title),
                None => {
                    resolved = Some(ResolvedReference::new(
                        "#".to_owned(),
                        Some(drop_anchor_tags(&title)),
                    ));
                }
            }
        }

        // One that shows the title of the first section demands that title.
        if resolved.is_none()
            && !has_explicit_text
            && xref
                .derived
                .as_ref()
                .is_some_and(|derived| derived.shows_first_section)
            && let Some(title) = demand_first_section(parser)
        {
            resolved = Some(ResolvedReference::new(
                "#".to_owned(),
                Some(drop_anchor_tags(&title)),
            ));
        }

        xref.resolved = resolved;
    }

    let block_ordered = resolved_destinations(&block);
    let footnote_ordered = resolved_destinations(&footnote);

    resolved_title_tree(title.inlines(), &block_ordered).map(|tree| {
        (
            Resolution {
                rendered: fold_html(&tree, &*parser.renderer, &render_snapshot.context()),
                block_ordered,
                footnote_ordered,
            },
            freezable,
        )
    })
}

/// Demands `target_id`'s reference text against the catalog as it currently
/// stands. When the result is safe to (see [`resolve_now`]'s own docs), it is
/// frozen — permanently, for every future reference, including `target_id`'s
/// own final rendered heading. See the module docs.
///
/// The title is resolved by [`resolve_demanded`], so every reference in it
/// shows its target in brackets and nothing is demanded in turn. A title
/// converted while its own id was built (see [`register_converted_title`]) is
/// not resolved again: that conversion is the one it is demanded as.
///
/// Returns `None` when `target_id` does not name a recomputable title: one
/// whose title holds no cross-reference, or that has an explicit reftext. Its
/// catalog reference text is final. Otherwise returns the resolved text
/// alongside whether it was frozen, so a caller folding this text into its
/// *own* title knows whether it, in turn, is still safe to freeze.
fn demand(target_id: &str, parser: &mut Parser) -> Option<(String, bool)> {
    if let Some(resolution) = parser.title_freeze_state().frozen_resolution(target_id) {
        return Some((resolution.rendered.clone(), true));
    }

    // A title converted while its own id was built is demanded as it was
    // converted then.
    let converted = parser
        .title_freeze_state()
        .converted
        .get(target_id)
        .cloned();

    let (resolution, freezable) = match converted {
        Some(converted) => converted,
        None => {
            let title = parser.title_freeze_state().recomputable.get(target_id)?;
            resolve_demanded(title, parser)
        }
    };

    let rendered = resolution.rendered.clone();

    if freezable {
        parser.set_ref_reftext(target_id, rendered.clone());
        parser
            .title_freeze_state_mut()
            .frozen
            .sections
            .insert(target_id.to_string(), resolution);
    }

    Some((rendered, freezable))
}

/// Demands the document title against the catalog as it currently stands and
/// returns its rendering, freezing it — permanently, for every future
/// reference and for the title itself — when that is safe, as [`demand`] does
/// for a section heading.
///
/// The rendering is returned alongside whether it was frozen, so a caller
/// folding it into its *own* title knows whether it, in turn, is still safe to
/// freeze.
fn demand_document_title(
    document: &RecomputableDocumentTitle,
    parser: &mut Parser,
) -> (String, bool) {
    if let Some(resolution) = parser.title_freeze_state().frozen.document() {
        return (resolution.rendered.clone(), true);
    }

    let (resolution, freezable) = resolve_demanded(&document.title, parser);
    let rendered = resolution.rendered.clone();

    if freezable {
        if let Some(id) = document.reference.id.as_deref() {
            parser.set_ref_reftext(id, rendered.clone());
        }

        parser.title_freeze_state_mut().frozen.document = Some(resolution);
    }

    (rendered, freezable)
}

/// Demands the title of the document's first section, for a reference to a
/// document without a title of its own, and returns its rendering. It is frozen
/// as any heading that is demanded by its ID is (see [`demand`]), even where
/// its ID cannot demand it.
///
/// Returns `None` when the title holds no cross-reference: the text that the
/// reference was given when it was parsed is final. The heading that shows the
/// title is never freezable itself, because a reference to the document as a
/// whole has a destination of its own (see [`resolve_now`]).
fn demand_first_section(parser: &mut Parser) -> Option<String> {
    if let Some(resolution) = parser.title_freeze_state().frozen.first_section() {
        return Some(resolution.rendered.clone());
    }

    let (id, title, converted) = parser
        .title_freeze_state()
        .first_section
        .as_ref()
        .and_then(|section| {
            let title = section.title.clone();
            title.map(|title| (section.id.clone(), title, section.converted.clone()))
        })?;

    if let Some((rendered, _)) = id.and_then(|id| demand(&id, parser)) {
        return Some(rendered);
    }

    // The heading has no ID to demand it by, or its ID has other reference
    // text.
    let (resolution, freezable) = converted.unwrap_or_else(|| resolve_demanded(&title, parser));
    let rendered = resolution.rendered.clone();

    if freezable {
        parser.title_freeze_state_mut().frozen.first_section = Some(resolution);
    }

    Some(rendered)
}

/// Resolves a demanded title against the catalog as it currently stands.
///
/// The title is converted while another reference's text is being worked
/// out, so each reference in it is resolved to its destination and shows its
/// target in brackets unless it supplies text of its own (see
/// [`resolved_while_resolving_xref`] and the module docs). Nothing is demanded
/// in turn, so there is no cycle to break.
///
/// The second element of the returned pair says whether the resolution is
/// safe to freeze: `false` for a title holding a reference with a destination
/// of its own (a cross-document one, or one to the document as a whole), for
/// the reason [`resolve_now`] gives, and for one holding a nested reference
/// whose destination has changed since the template was rendered (see the
/// module docs).
fn resolve_demanded(title: &RecomputableTitle, parser: &Parser) -> (Resolution, bool) {
    let mut block = title.block.clone();
    let mut footnote = title.footnote.clone();

    resolve_bracketed(&mut block, parser);
    resolve_bracketed(&mut footnote, parser);

    // Both lists are in document order, so one walk of each pairs them up.
    let mut spliced = title.spliced().peekable();

    let freezable = block
        .iter()
        .chain(footnote.iter())
        .all(|xref| xref.derived.is_none())
        && block
            .iter()
            .zip(&title.block)
            .enumerate()
            .all(|(index, (now, rendered))| {
                spliced.next_if_eq(&index).is_some()
                    || destination_id(now) == destination_id(rendered)
            });

    let rendered = render_xref_template(
        &title.template,
        &block,
        &*parser.renderer,
        &title.render_snapshot.context(),
    );

    (
        Resolution {
            rendered,
            block_ordered: resolved_destinations(&block),
            footnote_ordered: resolved_destinations(&footnote),
        },
        freezable,
    )
}

/// Resolves `xrefs` against the catalog as it currently stands, each to its
/// destination and with its target shown in brackets (see
/// [`resolved_while_resolving_xref`]).
fn resolve_bracketed(xrefs: &mut [XrefSegment], parser: &Parser) {
    let catalog = parser.catalog();
    let resolver = CatalogResolver::new(&catalog);

    for xref in xrefs {
        let resolved = resolver.resolve(&ResolutionContext {
            target: &xref.target,
            provided_text: xref.provided_text.as_deref(),
            derived: xref.derived.as_ref(),
        });

        xref.resolved = resolved_while_resolving_xref(xref, resolved, &catalog);
    }
}

/// The ID that a cross-reference without a destination of its own links to: the
/// one it resolved to, or its target as written while that is not known.
fn destination_id(xref: &XrefSegment) -> &str {
    xref.resolved
        .as_ref()
        .map_or(xref.target.as_str(), |resolved| {
            resolved.href.trim_start_matches('#')
        })
}
