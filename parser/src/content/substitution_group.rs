use crate::{
    HasSpan, Parser,
    attributes::Attrlist,
    content::{
        Content, Passthrough, SubstitutionStep,
        inline_builder::{
            CatalogedAnchors, cataloged_anchors, extracts_passthroughs, leading_anchor,
            leading_source_anchor, resolve_cataloged_anchors, source_has_callouts,
        },
    },
    document::RefType,
    inlines::InlineNode,
    warnings::{Warning, WarningKind},
};

/// Each block and inline element has a default substitution group that is
/// applied unless you customize the substitutions for a particular element.
///
/// `SubstitutionGroup` specifies the default or overridden substitution group
/// to be applied.
///
/// This enum is `non_exhaustive`: further substitution groups may be recognized
/// as the parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum SubstitutionGroup {
    /// The normal substitution group is applied to the majority of the AsciiDoc
    /// block and inline elements except for specific elements described in the
    /// next sections.
    Normal,

    /// The title substitution group is applied to section and block titles.
    /// It uses the same substitution steps as Normal.
    Title,

    /// The header substitution group is applied to metadata lines (author and
    /// revision information) in the document header. It’s also applied to the
    /// values of attribute entries, regardless of whether those entries are
    /// defined in the document header or body. Only special characters and
    /// attribute references are replaced in elements that fall under the header
    /// group; any other markup, an inline passthrough included, is left as
    /// written.
    ///
    /// An attribute entry whose value is *entirely* an inline pass macro
    /// (`:name: pass:q[…]`) can customize the substitution types applied to
    /// the attribute’s value. The attribute entry handles that form itself,
    /// not this group.
    Header,

    /// Literal, listing, and source blocks are processed using the verbatim
    /// substitution group. Only special characters are replaced in these
    /// blocks.
    Verbatim,

    /// No substitutions are applied to three of the elements in the pass
    /// substitution group. These elements include the passthrough block, inline
    /// pass macro, and triple plus macro.
    ///
    /// The inline single plus and double plus macros also belong to the pass
    /// group. Only the special characters substitution is applied to these
    /// elements.
    Pass,

    /// The none substitution group is applied to comment blocks. No
    /// substitutions are applied to comments.
    None,

    /// The attribute entry value substitution group is applied to attribute
    /// values. Only special characters and attribute references are applied to
    /// these values.
    AttributeEntryValue,

    /// The STEM substitution group is applied to STEM (`stem`, `asciimath`, and
    /// `latexmath`) content when no explicit substitution list is given. Only
    /// the special characters substitution is applied (Asciidoctor's basic subs
    /// for HTML output). Used by both the inline STEM macro and the STEM block.
    Stem,

    /// You can customize the substitutions applied to the content of an inline
    /// pass macro by specifying one or more substitution values. Multiple
    /// values must be separated by commas and may not contain any spaces. The
    /// substitution value is either the formal name of a substitution type or
    /// group, or its shorthand.
    ///
    /// See [Custom substitutions].
    ///
    /// [Custom substitutions]: https://docs.asciidoctor.org/asciidoc/latest/pass/pass-macro/#custom-substitutions
    Custom(Vec<SubstitutionStep>),
}

/// The substitution steps applied by the normal substitution group.
const NORMAL_STEPS: &[SubstitutionStep] = &[
    SubstitutionStep::SpecialCharacters,
    SubstitutionStep::Quotes,
    SubstitutionStep::AttributeReferences,
    SubstitutionStep::CharacterReplacements,
    SubstitutionStep::Macros,
    SubstitutionStep::PostReplacement,
];

/// The substitution steps applied by the verbatim substitution group.
const VERBATIM_STEPS: &[SubstitutionStep] = &[
    SubstitutionStep::SpecialCharacters,
    SubstitutionStep::Callouts,
];

impl SubstitutionGroup {
    /// Parse the custom substitution group syntax defined in [Custom
    /// substitutions].
    ///
    /// Returns the resolved substitution group and the list of substitution
    /// names that were not recognized. Mirroring Asciidoctor's `resolve_subs`,
    /// an unrecognized name is skipped rather than invalidating the whole
    /// list; callers that can record warnings should report the returned
    /// invalid names.
    ///
    /// [Custom substitutions]: https://docs.asciidoctor.org/asciidoc/latest/pass/pass-macro/#custom-substitutions
    pub(crate) fn from_custom_string(
        start_from: Option<&Self>,
        custom: &str,
    ) -> (Self, Vec<String>) {
        Self::resolve_custom(start_from, custom, false)
    }

    /// [`from_custom_string`](Self::from_custom_string) for a **block**'s
    /// `subs` attribute.
    ///
    /// The one difference is the single-letter shorthands (`q`, `a`, `n`, `v`,
    /// …): Asciidoctor's `resolve_subs` recognizes them only for inline
    /// passthroughs (`type == :inline`), so on a block each one is an
    /// unrecognized name, reported and skipped like any other.
    pub(crate) fn from_custom_block_string(
        start_from: Option<&Self>,
        custom: &str,
    ) -> (Self, Vec<String>) {
        Self::resolve_custom(start_from, custom, true)
    }

    fn resolve_custom(
        start_from: Option<&Self>,
        mut custom: &str,
        block: bool,
    ) -> (Self, Vec<String>) {
        custom = custom.trim();

        if custom == "none" {
            return (Self::None, vec![]);
        }

        if custom == "normal" || (!block && custom == "n") {
            return (Self::Normal, vec![]);
        }

        if custom == "verbatim" || (!block && custom == "v") {
            return (Self::Verbatim, vec![]);
        }

        let mut tokens: Vec<&str> = custom.split(',').map(str::trim).collect();

        // Ruby's `split(',')` drops trailing empty entries, so an empty string
        // or a list of only separators (e.g. `subs=","`) yields no tokens at
        // all and resolves to an empty substitution list, matching
        // Asciidoctor's `resolve_subs` (which returns no subs without warning
        // in that case).
        while tokens.last() == Some(&"") {
            tokens.pop();
        }

        let mut steps: Vec<SubstitutionStep> = vec![];
        let mut invalid: Vec<String> = vec![];
        let mut first = true;

        for mut step in tokens {
            let is_first = first;
            first = false;

            let append = if step.starts_with('+') {
                step = &step[1..];
                true
            } else {
                false
            };

            let prepend = if !append && step.ends_with('+') {
                step = &step[0..step.len() - 1];
                true
            } else {
                false
            };

            let subtract = if !append && !prepend && step.starts_with('-') {
                step = &step[1..];
                true
            } else {
                false
            };

            if is_first
                && let Some(start_from) = start_from
                && (append || prepend || subtract)
            {
                steps = start_from.steps().to_owned();
            }

            // Each name resolves to a list of steps, so a group name mid-list
            // contributes its constituent steps like any other token. This
            // matches Asciidoctor's `resolve_subs`, where every key resolves
            // to an array of substitutions before the modifier is applied.
            //
            // A single-letter shorthand is not a substitution name on a block
            // (Asciidoctor resolves `SUB_HINTS` only for inline passthroughs),
            // so there it is treated like any other unrecognized name.
            let recognized: Option<&[SubstitutionStep]> = if block && step.len() == 1 {
                None
            } else {
                match step {
                    "none" => Some(&[]),
                    "n" | "normal" => Some(NORMAL_STEPS),
                    "v" | "verbatim" => Some(VERBATIM_STEPS),
                    "c" | "specialcharacters" | "specialchars" => {
                        Some(&[SubstitutionStep::SpecialCharacters])
                    }
                    "q" | "quotes" => Some(&[SubstitutionStep::Quotes]),
                    "a" | "attributes" => Some(&[SubstitutionStep::AttributeReferences]),
                    "r" | "replacements" => Some(&[SubstitutionStep::CharacterReplacements]),
                    "m" | "macros" => Some(&[SubstitutionStep::Macros]),
                    "p" | "post_replacements" => Some(&[SubstitutionStep::PostReplacement]),
                    "callouts" => Some(&[SubstitutionStep::Callouts]),
                    _ => None,
                }
            };

            let Some(resolved) = recognized else {
                // Removing an unrecognized name is a no-op rather than an
                // error: in Asciidoctor's `resolve_subs`, a `-` modifier
                // never adds the name to the candidate list, so it is
                // never reported as invalid.
                if !subtract {
                    invalid.push(step.to_owned());
                }

                continue;
            };

            if prepend {
                for (index, step) in resolved.iter().enumerate() {
                    steps.insert(index, *step);
                }
            } else if subtract {
                steps.retain(|s| !resolved.contains(s));
            } else {
                steps.extend_from_slice(resolved);
            }
        }

        // De-duplicate the final list, first occurrence winning. Asciidoctor
        // ensures each substitution runs at most once, so a step contributed by
        // more than one token (e.g. the `quotes` in `quotes,normal`) is kept
        // only in its earliest position.
        let mut deduped: Vec<SubstitutionStep> = Vec::with_capacity(steps.len());
        for step in steps {
            if !deduped.contains(&step) {
                deduped.push(step);
            }
        }

        (Self::Custom(deduped), invalid)
    }

    /// Runs this group's substitution over `content`, making it reflect
    /// having gone through an **authoritative** substitution pass.
    ///
    /// The tree itself comes from one call to
    /// [`inline_builder::build_for_group`](crate::content::inline_builder::build_for_group)
    /// — this method does no recognition of its own. What it does beyond that
    /// one build is everything a real pass over a `Content` needs and a bare
    /// tree build does not:
    ///
    /// - discards the *incidental* diagnostics a build can produce (e.g. an
    ///   `Attrlist` parsed out of a match string) while keeping the deliberate
    ///   recognition diagnostics;
    /// - derives `content.rendered` by folding the finished tree
    ///   ([`Content::rendered`](crate::content::Content::rendered)'s own fold,
    ///   run once here);
    /// - replays every macro family's and the callouts step's registration side
    ///   effects (catalog entries, warnings) from the finished tree, **exactly
    ///   once** — see `apply_macro_side_effects` /
    ///   `apply_callout_side_effects`;
    /// - derives and stores the deferred cross-reference segments
    ///   ([`Content::set_tree_xrefs`](crate::content::Content::set_tree_xrefs));
    /// - stores the tree, the extracted passthroughs, and a snapshot of the
    ///   document attributes back onto `content` for later re-folding.
    ///
    /// The replay registers every inline anchor the content carries. A content
    /// Asciidoctor never scans for one, such as a section or block title, goes
    /// through [`apply_without_ids`](Self::apply_without_ids) instead.
    ///
    /// Because registration is stateful, `build_for_group` is deliberately
    /// *not* the place any of this lives: many other call sites (rebuilding
    /// an attribute value's tree fragment, a passthrough's own body, a
    /// footnote's macros-only rebuild, …) want just the tree, and would
    /// double-register catalog entries and warnings if this method's side
    /// effects ran on every such build. Those callers reach
    /// `build_for_group` directly and stay unregistered fragments; this
    /// method is the one caller that turns a build into the real thing.
    pub(crate) fn apply<'src>(
        &self,
        content: &mut Content<'src>,
        parser: &Parser,
        attrlist: Option<&Attrlist<'src>>,
    ) {
        self.apply_inner(content, parser, attrlist, None, CatalogedAnchors::All);
    }

    /// [`apply`](Self::apply) for a content that Asciidoctor only
    /// **converts**, which registers none of the ids it carries: an inline
    /// anchor (`[[id]]`, `anchor:id[]`, one nested in a footnote) is rendered
    /// and left out of the reference catalog, so it raises no duplicate-id
    /// warning against an anchor of the same name elsewhere, and a
    /// cross-reference to it is a possible invalid reference.
    ///
    /// Asciidoctor registers an inline anchor while it *parses* the few
    /// contents it scans for one: a paragraph (`Parser.catalog_inline_anchors`)
    /// and the *leading* anchor of a list item, a description-list term or a
    /// table cell (`Parser.catalog_inline_anchor`). A section title (a
    /// discrete heading's included), a block title, and a single-quoted value
    /// in a block attribute list are none of those, and it only converts them,
    /// so `== [[s]]Sec` followed by `[[s]]body` defines `s` once, in the body.
    /// A section title's *trailing* `[[id]]` is the section's id, which the
    /// section takes out of the title and registers itself.
    ///
    /// The content's images and links are still cataloged: Asciidoctor
    /// catalogs those while it converts, and [`CatalogedAnchors::Nothing`]
    /// withholds only the anchors. The document title builds its title on its
    /// own rather than through this method, and commits the same share
    /// through [`apply_asset_side_effects`] (`Header::parse`).
    ///
    /// [`apply_asset_side_effects`]: crate::content::inline_builder::apply_asset_side_effects
    pub(crate) fn apply_without_ids<'src>(
        &self,
        content: &mut Content<'src>,
        parser: &Parser,
        attrlist: Option<&Attrlist<'src>>,
    ) {
        self.apply_inner(content, parser, attrlist, None, CatalogedAnchors::Nothing);
    }

    /// [`apply`](Self::apply) for a content that catalogs only some of its
    /// inline anchors, as `cataloged` says: a list item's own text, a table
    /// cell's, or a block Asciidoctor does not read as a paragraph (see
    /// [`CatalogedAnchors`]).
    pub(crate) fn apply_cataloging<'src>(
        &self,
        content: &mut Content<'src>,
        parser: &Parser,
        attrlist: Option<&Attrlist<'src>>,
        cataloged: CatalogedAnchors,
    ) {
        self.apply_inner(content, parser, attrlist, None, cataloged);
    }

    /// [`apply`](Self::apply) for a description-list **term**, which is the one
    /// content with a registration rule of its own: a leading `[[id]]` /
    /// `[[id,reftext]]` at the very start of the term is registered with the
    /// **rest of the term** as its default reference text, so `[[cpu]]CPU::`
    /// makes `<<cpu>>` display *CPU*. No other inline anchor in a term is
    /// cataloged, as in Asciidoctor, which catalogs a term's anchors only by
    /// that rule (`parse_list_item`).
    ///
    /// That rule cannot live in
    /// `register_cataloged_anchors` (in `inline_builder::macros::anchors`): a
    /// leading anchor is only special because of where it sits in a *term*,
    /// which is a fact about the caller, not about the node. So the term passes
    /// its warnings list here, the rule runs between the tree build and the
    /// replay — the one point where the tree exists and nothing has registered
    /// from it yet — and the replay then registers none of the term's anchors
    /// ([`CatalogedAnchors::Nothing`]).
    pub(crate) fn apply_to_description_list_term<'src>(
        &self,
        content: &mut Content<'src>,
        parser: &Parser,
        warnings: &mut Vec<Warning<'src>>,
    ) {
        self.apply_inner(
            content,
            parser,
            None,
            Some(warnings),
            CatalogedAnchors::Nothing,
        );
    }

    fn apply_inner<'src>(
        &self,
        content: &mut Content<'src>,
        parser: &Parser,
        attrlist: Option<&Attrlist<'src>>,
        term_warnings: Option<&mut Vec<Warning<'src>>>,
        cataloged: CatalogedAnchors,
    ) {
        // The pre-substitution value the build is seeded from.
        //
        // Unconditional: every parse builds the tree, and nothing re-enters
        // this seam during a build — a passthrough carrying its own
        // substitution list was the only caller that ever did, and
        // `passthrough_text` builds and folds its body's own tree directly
        // through `build_for_group`. The seam is single-pass: nothing else
        // computes a rendered string here. Every differential corpus reads
        // its golden from the frozen recordings in `parser/snapshots/`
        // instead (see `inline_builder::snapshot` and that directory's
        // README for why).
        let value = content.rendered.clone();

        // The anchors this content catalogs, found in its source text as
        // Asciidoctor finds them (see `CatalogedAnchors`), and registered from
        // that text by the replay below. Their reference texts are resolved
        // now, before the build, as Asciidoctor resolves them as it catalogs
        // the anchors: a counter the content advances (`[[x,{n}]]
        // {counter:n}`) gives them its earlier value.
        let cataloged = resolve_cataloged_anchors(
            &cataloged_anchors(&value, cataloged, extracts_passthroughs(self)),
            parser,
            content.original(),
        );

        // A description-list term's own leading anchor, likewise read before
        // the build: the reference text it writes, if any (see
        // `register_term_leading_anchor`). It is read from the term's value,
        // whose attribute references were already substituted, in order, as
        // its marker was parsed, so a counter the term advances after the
        // anchor has not moved for it. (Where that substitution emptied the
        // reference text, `[[x,{empty}]]`, the value starts with no anchor, so
        // the tree does not either and nothing is registered.)
        let term_leading_reftext = term_warnings.as_ref().map(|_| {
            leading_source_anchor(&value)
                .and_then(|leading| leading.substituted_reftext(parser, content.original()))
        });

        {
            // Where this build's own diagnostics start — see
            // `Parser::drain_builder_diagnostics_since` for why a mark rather
            // than the whole buffer.
            let diagnostics_before_build = parser.builder_diagnostics_len();

            // And where the *substitution* warning buffer stands, so anything
            // the build records into it can be discarded below.
            //
            // The build's deliberate diagnostics go through
            // `record_builder_diagnostic`, never here. What reaches this buffer
            // during a build is incidental: an `Attrlist` parsed out of a match
            // string records its own `attribute-missing` warning at an offset
            // into that string, which is not a position in the document source
            // — `['{missing}']++x++` is the shape, and surfacing it would
            // anchor a warning nowhere. It is discarded below, using
            // the same `substitution_warnings_len`/`truncate` idiom every other
            // owned-source substitution in the crate uses.
            let warnings_before_build = parser.substitution_warnings_len();

            let tree = crate::content::inline_builder::build_for_group(
                self,
                value,
                content.original(),
                parser,
                attrlist,
            );

            // Everything this build recorded into the substitution-warning
            // buffer is incidental (see `warnings_before_build`), and all of it
            // is discarded.
            parser.truncate_substitution_warnings(warnings_before_build);

            // The recognition **diagnostics** a construct's recognition itself
            // raises, kept separately from the incidental buffer just
            // discarded above.
            //
            // A registration has a node to hang on, so it is replayed from the
            // tree below. These five do not: `attribute-missing` drops a
            // reference and leaves nothing behind, a `link:` macro with a
            // dangerous scheme stays literal, and an invalid substitution name
            // in a `pass:`/`stem:` list is simply skipped. So they are recorded
            // where they are *recognized* and carried across here — which is
            // what `Parser::record_builder_diagnostic` and
            // `push_substitution_warnings` are for. The builder's own buffer is
            // used rather than the parser's warning buffer for the reason that
            // is load-bearing: a warning the build
            // records merely *incidentally* (an `Attrlist` parse over a match
            // string) must not be swept up with them.
            //
            // Before `apply_macro_side_effects`, deliberately: recognition
            // raises these ahead of the registrations the replay performs, and
            // that relative order is what `inline_builder_side_effect_parity`
            // compares.
            parser.push_substitution_warnings(
                parser.drain_builder_diagnostics_since(diagnostics_before_build),
            );

            // The deferred cross-references are the **tree's**: the two walks
            // below read them off the tree, already partitioned into the
            // block-level ones and the ones this content's footnotes carry —
            // rather than a flat list that has to be split by asking which
            // placeholder survived. See `Content::set_tree_xrefs`.
            //
            // The fold below reads `content.deferred_parts()` for nothing, so
            // the order of these two is a matter of reading rather than of
            // correctness; deriving first keeps `rendered` and `deferred`
            // describing the same tree at every point in this function.
            let render_context = parser.render_context();

            content.set_tree_xrefs(&tree, &*parser.renderer, &render_context);

            // The tree is **authoritative** for the rendered string: what
            // `rendered()` returns is a fold of it.
            //
            // Unconditional, including for content carrying a deferred
            // cross-reference. Such a content's rendering is taken *again* at
            // the end of resolution (`Content::refold`), once the destinations
            // are known; what it holds until then is the fold of an unresolved
            // tree, which is the same unresolved-fallback answer the template
            // gave and is the honest one for a document that has not settled
            // its references yet.
            let folded = crate::content::inline_builder::fold_html(
                &tree,
                &*parser.renderer,
                &render_context,
            );

            content.rendered = crate::strings::CowStr::from(folded);

            // Every macro family's recognition side effect, replayed from the
            // finished tree. This runs here, after the whole
            // pipeline rather than during the macros step itself, which keeps
            // side effects in document order across contents and in the
            // crate's own family-pass order within one (see
            // `apply_macro_side_effects`).
            //
            // A description-list term's own leading-anchor rule runs first,
            // between the build and the replay — see
            // `apply_to_description_list_term`.
            if let (Some(warnings), Some(written)) = (term_warnings, term_leading_reftext) {
                Self::register_term_leading_anchor(&tree, written, parser, content, warnings);
            }

            crate::content::inline_builder::apply_macro_side_effects(
                &tree,
                parser,
                content.original(),
                &cataloged,
            );

            // The callouts step's own registration, replayed the same way. It
            // is not a macro family — callouts are recognized in verbatim
            // content, where the macros step does not run at all — so it is a
            // sibling call rather than part of the composition above.
            crate::content::inline_builder::apply_callout_side_effects(&tree, parser);

            // `Content::passthroughs()` is a **view over the tree**. The
            // extraction pass builds its own list to index into while
            // restoring, but that list is private to
            // this one pipeline run, and what a caller observes is read back
            // off the tree in document order. See `Passthrough::from_tree`.
            content.set_passthroughs(Passthrough::from_tree(&tree));

            content.set_inlines(tree);

            // A fold running later than this parse needs the document
            // attributes this content was written under, which by then the
            // parse has moved on from (`:imagesdir:`, `:icons:` and
            // `:data-uri:` all rebind for everything after them). Retain them
            // here, where "now" is still this point in the document, together
            // with the parse's path resolver and file handlers, so the fold
            // needs no parser.
            //
            // Retained for **every** content, not just the ones the crate
            // itself re-renders (a deferred cross-reference, via
            // `Content::refold`; a defined footnote, via
            // `Content::collect_folded_footnotes`). `Content::render_with` is
            // public and folds *any* content through a caller's renderer, so
            // narrowing this would make that API silently wrong — and wrong
            // only for the documents that rebind an attribute mid-flight,
            // which is the least forgivable shape for a bug to take. The
            // snapshot is `Arc`-shared internally, so retaining one allocates
            // nothing beyond its box.
            content.set_render_snapshot(parser.render_snapshot());
        }
    }

    /// Registers a description-list term's leading inline anchor, from the
    /// term's own tree.
    ///
    /// The anchor is the one [`leading_anchor`] finds: the tree's first node,
    /// spelled `[[id]]` / `[[id,reftext]]` at the term's own first byte, as
    /// Asciidoctor's `LeadingInlineAnchorRx` requires (an `anchor:id[]` macro
    /// there is not cataloged). That is "at the start of the term" because a
    /// term's own source begins at its first non-space character. There is no
    /// [`is_bibliography`](crate::inlines::Anchor) check: a bibliography anchor
    /// cannot lead a term, since a bibliography list item's principal text is
    /// never parsed as one.
    ///
    /// Its reference text is its own `[[id,reftext]]` text when it has one,
    /// read from the term's source and substituted as
    /// `CatalogedAnchor::registered_reftext`
    /// substitutes any leading anchor's (so `[[x,T ]]term::` keeps the
    /// trailing space, as in Asciidoctor), or else the **rest of the term**,
    /// trimmed. The written one is `written`, read before the term's tree was
    /// built, so a counter the term advances gives it its earlier value.
    ///
    /// Reading "the rest of the term" from the tree rather than from the term's
    /// half-substituted string, as a regex once did, is one deliberate
    /// difference. The regex ran *before* the macros step, so a term whose
    /// remainder held a macro registered the macro's **source** as its
    /// reference text (`[[x]]image:a.png[]Term` registered
    /// `image:a.png[]Term`); the fold of the same nodes gives the rendering
    /// instead, which is what every other reference text is.
    fn register_term_leading_anchor<'src>(
        tree: &[InlineNode<'src>],
        written: Option<String>,
        parser: &Parser,
        content: &Content<'src>,
        warnings: &mut Vec<Warning<'src>>,
    ) {
        let Some(anchor) = leading_anchor(tree, content.original()) else {
            return;
        };

        // `written` is the reference text the anchor writes, read from the
        // term's source before the build. `leading_anchor` found the same
        // pattern at the start of the same source, so the source reading
        // found it too; a leading anchor is always registered, so only
        // whether it wrote a reference text of its own is left.
        let reftext = match written {
            Some(reftext) => reftext,

            None => {
                let rest = crate::content::inline_builder::fold_html(
                    tree.get(1..).unwrap_or_default(),
                    parser.renderer.as_ref(),
                    &parser.render_context(),
                );

                rest.trim().to_string()
            }
        };

        if parser
            .register_ref(&anchor.id, Some(&reftext), RefType::Anchor)
            .is_err()
        {
            warnings.push(Warning::new(
                content.original(),
                WarningKind::DuplicateId {
                    id: anchor.id.to_string(),
                },
            ));
        }
    }

    /// Applies any block style masquerade and `subs` attribute override from
    /// the block's attribute list.
    ///
    /// When `parser` is provided, unrecognized substitution names in the
    /// `subs` attribute are recorded as warnings. Parse-time callers should
    /// pass the parser; accessors that re-derive the group after parsing
    /// should pass `None` so the warning is only recorded once.
    pub(crate) fn override_via_attrlist(
        &self,
        attrlist: Option<&Attrlist>,
        parser: Option<&Parser>,
    ) -> Self {
        let mut result = self.clone();

        if let Some(attrlist) = attrlist {
            // A declared block style reinterprets a simple-content (paragraph)
            // block as another context, which can change the substitution group
            // that applies. This masquerade only affects blocks whose default
            // group is `Normal`: a delimited block's delimiter already fixes
            // its group (verbatim, pass, stem, etc.), and
            // Asciidoctor does not let a style keyword override it.
            // So the mapping below is scoped to `Normal` blocks,
            // matching Asciidoctor's parser.
            if result == SubstitutionGroup::Normal
                && let Some(block_style) = attrlist.nth_attribute(1).and_then(|a| a.block_style())
            {
                result = match block_style {
                    // The verbatim masquerade styles (`literal`, `listing`, and
                    // `source`) apply only special characters and callouts.
                    "literal" | "listing" | "source" => SubstitutionGroup::Verbatim,

                    // The `pass` style excludes the content from all
                    // substitutions.
                    "pass" => SubstitutionGroup::None,

                    // Every other style (`normal`, `verse`, `quote`, `sidebar`,
                    // `example`, admonitions, …) keeps the normal substitution
                    // group.
                    _ => result,
                };
            }

            if let Some(subs) = attrlist.named_attribute("subs").map(|attr| attr.value()) {
                // Asciidoctor's `resolve_subs` starts an incremental list from
                // the block's own default substitutions, which are those of the
                // style it masquerades as (verbatim for `[source]`, none for
                // `[pass]`), not the paragraph's original normal group.
                let (sub_group, invalid) = Self::from_custom_block_string(Some(&result), subs);

                if !invalid.is_empty()
                    && let Some(parser) = parser
                {
                    parser.record_substitution_warning(
                        attrlist.span(),
                        WarningKind::InvalidSubstitutionTypeForBlock {
                            subs: invalid.join(", "),
                        },
                    );
                }

                result = sub_group;
            }
        }

        result
    }

    /// Drops the [`Callouts`](SubstitutionStep::Callouts) step from a
    /// [`Custom`](Self::Custom) group when the block's unsubstituted `source`
    /// contains no callout.
    ///
    /// This mirrors the end of Asciidoctor's `Parser.next_block`, which removes
    /// `callouts` from a block's committed subs unless `catalog_callouts`
    /// finds one in its source. So a literal block with
    /// `subs="+attributes,+macros"` and no callout reports
    /// `[specialcharacters, attributes, macros]`, not the verbatim default
    /// list with the two appended. Dropping the step changes no output: with
    /// no callout to find, it would have been a no-op.
    ///
    /// A named group is returned unchanged: an unmodified
    /// [`Verbatim`](Self::Verbatim) group keeps its name (and so its steps)
    /// whether or not its block has callouts.
    pub(crate) fn without_unused_callouts(self, source: &str) -> Self {
        match self {
            Self::Custom(mut steps)
                if steps.contains(&SubstitutionStep::Callouts) && !source_has_callouts(source) =>
            {
                steps.retain(|step| *step != SubstitutionStep::Callouts);
                Self::Custom(steps)
            }

            other => other,
        }
    }

    /// Returns the ordered list of substitution [steps](SubstitutionStep) this
    /// group applies, in the order they run.
    ///
    /// This is the resolved, expanded form of the group: a named group (e.g.
    /// [`Normal`](Self::Normal) or [`Verbatim`](Self::Verbatim)) expands to its
    /// fixed step sequence, and a [`Custom`](Self::Custom) group returns its
    /// own steps. Useful for inspecting the substitutions in effect for a
    /// block or an extracted [`Passthrough`].
    pub fn steps(&self) -> &[SubstitutionStep] {
        match self {
            Self::Normal | Self::Title => NORMAL_STEPS,

            Self::Header | Self::AttributeEntryValue => &[
                SubstitutionStep::SpecialCharacters,
                SubstitutionStep::AttributeReferences,
            ],

            Self::Verbatim => VERBATIM_STEPS,

            Self::Stem => &[SubstitutionStep::SpecialCharacters],

            Self::Pass | Self::None => &[],

            Self::Custom(steps) => steps,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    mod stem {
        use crate::{content::Content, strings::CowStr, tests::prelude::*};

        #[test]
        fn applies_special_characters_only() {
            // The `Stem` group applies only the special characters
            // substitution: `<` is escaped, but quotes (`*bold*`)
            // and attribute references (`{color}`) are left
            // untouched.
            let mut content = Content::from_span(crate::Span::new("*a* < {color}"));
            let p = Parser::default();
            SubstitutionGroup::Stem.apply(&mut content, &p, None);
            assert_eq!(
                content.rendered,
                CowStr::from("*a* &lt; {color}".to_string())
            );
        }
    }

    mod from_custom_string {
        use crate::{
            content::{Content, SubstitutionStep},
            strings::CowStr,
            tests::prelude::*,
        };

        #[test]
        fn block_rejects_single_letter_shorthands() {
            // Asciidoctor resolves the single-letter shorthands only for
            // inline passthroughs; on a block each is an unrecognized name.
            assert_eq!(
                SubstitutionGroup::from_custom_block_string(None, "q,attributes"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::AttributeReferences]),
                    vec!["q".to_owned()]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_block_string(None, "n"),
                (SubstitutionGroup::Custom(vec![]), vec!["n".to_owned()])
            );

            assert_eq!(
                SubstitutionGroup::from_custom_block_string(None, "v"),
                (SubstitutionGroup::Custom(vec![]), vec!["v".to_owned()])
            );

            // The full names still resolve.
            assert_eq!(
                SubstitutionGroup::from_custom_block_string(None, "normal"),
                (SubstitutionGroup::Normal, vec![])
            );

            assert_eq!(
                SubstitutionGroup::from_custom_block_string(None, "verbatim"),
                (SubstitutionGroup::Verbatim, vec![])
            );

            // Removing one is a quiet no-op.
            assert_eq!(
                SubstitutionGroup::from_custom_block_string(
                    Some(&SubstitutionGroup::Verbatim),
                    "-c"
                ),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts
                    ]),
                    vec![]
                )
            );
        }

        #[test]
        fn empty() {
            // An empty `subs` value resolves to an empty substitution list,
            // matching Asciidoctor's `resolve_subs` (which returns no subs for
            // a nil or empty string).
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, ""),
                (SubstitutionGroup::Custom(vec![]), vec![])
            );
        }

        #[test]
        fn empty_entries() {
            // A list containing only separators resolves to an empty
            // substitution list, without reporting any invalid names: Ruby's
            // `split(',')` drops trailing empty entries, so `","` yields no
            // tokens at all (issue #784).
            assert_eq!(
                SubstitutionGroup::from_custom_string(Some(&SubstitutionGroup::Verbatim), ","),
                (SubstitutionGroup::Custom(vec![]), vec![])
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, " , ,"),
                (SubstitutionGroup::Custom(vec![]), vec![])
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "quotes,"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]),
                    vec![]
                )
            );

            // A leading or interior empty entry is not dropped by Ruby's
            // `split(',')`; it resolves like any other unrecognized name, so
            // it is skipped and reported (with an empty name), matching
            // Asciidoctor's `resolve_subs`.
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "quotes,,macros"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::Quotes,
                        SubstitutionStep::Macros
                    ]),
                    vec!["".to_owned()]
                )
            );

            // A leading empty entry counts as a (failed) first token, so a
            // modifier that follows it does not start from the base group,
            // matching Asciidoctor (where the empty entry makes the candidate
            // list non-nil before the modifier is seen).
            assert_eq!(
                SubstitutionGroup::from_custom_string(
                    Some(&SubstitutionGroup::Verbatim),
                    ",+quotes"
                ),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]),
                    vec!["".to_owned()]
                )
            );
        }

        #[test]
        fn invalid_names() {
            // An unrecognized name is skipped and reported; recognized names
            // in the same list are still honored.
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "bogus"),
                (SubstitutionGroup::Custom(vec![]), vec!["bogus".to_owned()])
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "bogus,quotes"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]),
                    vec!["bogus".to_owned()]
                )
            );

            // An appended unrecognized name still seeds the list from the
            // base group before being skipped, matching Asciidoctor.
            assert_eq!(
                SubstitutionGroup::from_custom_string(
                    Some(&SubstitutionGroup::Verbatim),
                    "+bogus,quotes"
                ),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts,
                        SubstitutionStep::Quotes,
                    ]),
                    vec!["bogus".to_owned()]
                )
            );

            // Removing an unrecognized name is a no-op, not an error: in
            // Asciidoctor's `resolve_subs`, a `-` modifier never adds the
            // name to the candidate list, so it is never reported as invalid.
            assert_eq!(
                SubstitutionGroup::from_custom_string(Some(&SubstitutionGroup::Verbatim), "-bogus"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts,
                    ]),
                    vec![]
                )
            );
        }

        #[test]
        fn none() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "none"),
                (SubstitutionGroup::None, vec![])
            );

            // `none` mid-list resolves to an empty step list, like
            // Asciidoctor's `SUB_GROUPS[:none]`.
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "quotes,none"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "nermal"),
                (SubstitutionGroup::Custom(vec![]), vec!["nermal".to_owned()])
            );
        }

        #[test]
        fn normal() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "n"),
                (SubstitutionGroup::Normal, vec![])
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "normal"),
                (SubstitutionGroup::Normal, vec![])
            );
        }

        #[test]
        fn verbatim() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "v"),
                (SubstitutionGroup::Verbatim, vec![])
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "verbatim"),
                (SubstitutionGroup::Verbatim, vec![])
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "verboten"),
                (
                    SubstitutionGroup::Custom(vec![]),
                    vec!["verboten".to_owned()]
                )
            );
        }

        #[test]
        fn special_chars() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "c"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::SpecialCharacters]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "specialchars"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::SpecialCharacters]),
                    vec![]
                )
            );
        }

        #[test]
        fn quotes() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "q"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "quotes"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]),
                    vec![]
                )
            );
        }

        #[test]
        fn attributes() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "a"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::AttributeReferences]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "attributes"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::AttributeReferences]),
                    vec![]
                )
            );
        }

        #[test]
        fn replacements() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "r"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::CharacterReplacements]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "replacements"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::CharacterReplacements]),
                    vec![]
                )
            );
        }

        #[test]
        fn macros() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "m"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Macros]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "macros"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Macros]),
                    vec![]
                )
            );
        }

        #[test]
        fn post_replacements() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "p"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::PostReplacement]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "post_replacements"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::PostReplacement]),
                    vec![]
                )
            );
        }

        #[test]
        fn multiple() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "q,a"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::Quotes,
                        SubstitutionStep::AttributeReferences
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "q, a"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::Quotes,
                        SubstitutionStep::AttributeReferences
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "quotes,attributes"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::Quotes,
                        SubstitutionStep::AttributeReferences
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "x,bogus,no such step"),
                (
                    SubstitutionGroup::Custom(vec![]),
                    vec![
                        "x".to_owned(),
                        "bogus".to_owned(),
                        "no such step".to_owned()
                    ]
                )
            );
        }

        #[test]
        fn subtraction() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "n,-r"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Quotes,
                        SubstitutionStep::AttributeReferences,
                        SubstitutionStep::Macros,
                        SubstitutionStep::PostReplacement,
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "n,-r,-r,-m"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Quotes,
                        SubstitutionStep::AttributeReferences,
                        SubstitutionStep::PostReplacement,
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "v,-r"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts,
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "v,-c"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::Callouts]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "v,-callouts"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::SpecialCharacters,]),
                    vec![]
                )
            );
        }

        #[test]
        fn addition() {
            // `n` expands to normal's steps (which already include
            // replacements); the trailing `r` is de-duplicated away, matching
            // Asciidoctor.
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "n,r"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Quotes,
                        SubstitutionStep::AttributeReferences,
                        SubstitutionStep::CharacterReplacements,
                        SubstitutionStep::Macros,
                        SubstitutionStep::PostReplacement,
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "v,m"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts,
                        SubstitutionStep::Macros,
                    ]),
                    vec![]
                )
            );
        }

        #[test]
        fn incremental() {
            // `n` expands to normal's steps (which already include
            // replacements); the trailing `r` is de-duplicated away, matching
            // Asciidoctor.
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "n,r"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Quotes,
                        SubstitutionStep::AttributeReferences,
                        SubstitutionStep::CharacterReplacements,
                        SubstitutionStep::Macros,
                        SubstitutionStep::PostReplacement,
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "v,m"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts,
                        SubstitutionStep::Macros,
                    ]),
                    vec![]
                )
            );
        }

        #[test]
        fn group_name_mid_list_expands_in_place_and_dedups() {
            // A group name (`normal`) appearing mid-list is expanded in place
            // and appended to what came before, rather than resetting the
            // accumulated steps. The leading `quotes` is preserved, and the
            // redundant `quotes` from `normal`'s expansion is de-duplicated
            // away, matching Asciidoctor's `resolve_subs`.
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "quotes,normal"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::Quotes,
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::AttributeReferences,
                        SubstitutionStep::CharacterReplacements,
                        SubstitutionStep::Macros,
                        SubstitutionStep::PostReplacement,
                    ]),
                    vec![]
                )
            );

            // Same behavior for the shorthand `v` group name mid-list.
            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "m,v"),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::Macros,
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts,
                    ]),
                    vec![]
                )
            );
        }

        #[test]
        fn prepend() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(
                    Some(&SubstitutionGroup::Verbatim),
                    "attributes+"
                ),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::AttributeReferences,
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts,
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "attributes+"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::AttributeReferences,]),
                    vec![]
                )
            );
        }

        #[test]
        fn append() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(
                    Some(&SubstitutionGroup::Verbatim),
                    "+attributes"
                ),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Callouts,
                        SubstitutionStep::AttributeReferences,
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "attributes+"),
                (
                    SubstitutionGroup::Custom(vec![SubstitutionStep::AttributeReferences,]),
                    vec![]
                )
            );
        }

        #[test]
        fn subtract() {
            assert_eq!(
                SubstitutionGroup::from_custom_string(
                    Some(&SubstitutionGroup::Normal),
                    "-attributes"
                ),
                (
                    SubstitutionGroup::Custom(vec![
                        SubstitutionStep::SpecialCharacters,
                        SubstitutionStep::Quotes,
                        SubstitutionStep::CharacterReplacements,
                        SubstitutionStep::Macros,
                        SubstitutionStep::PostReplacement,
                    ]),
                    vec![]
                )
            );

            assert_eq!(
                SubstitutionGroup::from_custom_string(None, "-attributes"),
                (SubstitutionGroup::Custom(vec![]), vec![])
            );
        }

        #[test]
        fn custom_group_with_macros_preserves_passthroughs() {
            let custom_group = SubstitutionGroup::from_custom_string(None, "q,m").0;

            let mut content = Content::from_span(crate::Span::new(
                "Text with +++pass<through>+++ icon:github[] content.",
            ));
            let p = Parser::default();
            custom_group.apply(&mut content, &p, None);

            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from(
                    "Text with pass<through> <span class=\"icon\">[github&#93;</span> content."
                        .to_string()
                )
            );
        }
    }

    mod without_unused_callouts {
        use crate::{content::SubstitutionStep, tests::prelude::*};

        #[test]
        fn drops_callouts_when_source_has_none() {
            assert_eq!(
                SubstitutionGroup::Custom(vec![
                    SubstitutionStep::SpecialCharacters,
                    SubstitutionStep::Callouts,
                    SubstitutionStep::Macros,
                ])
                .without_unused_callouts("no callouts here"),
                SubstitutionGroup::Custom(vec![
                    SubstitutionStep::SpecialCharacters,
                    SubstitutionStep::Macros,
                ])
            );
        }

        #[test]
        fn keeps_callouts_when_source_has_one() {
            let group = SubstitutionGroup::Custom(vec![
                SubstitutionStep::SpecialCharacters,
                SubstitutionStep::Callouts,
            ]);

            assert_eq!(group.clone().without_unused_callouts("a <1>"), group);
        }

        #[test]
        fn leaves_custom_group_without_callouts_alone() {
            let group = SubstitutionGroup::Custom(vec![SubstitutionStep::Quotes]);
            assert_eq!(group.clone().without_unused_callouts("text"), group);
        }

        #[test]
        fn leaves_named_groups_alone() {
            assert_eq!(
                SubstitutionGroup::Verbatim.without_unused_callouts("text"),
                SubstitutionGroup::Verbatim
            );
        }
    }

    mod override_via_attrlist {
        use crate::{
            attributes::{Attrlist, AttrlistContext},
            tests::prelude::*,
        };

        /// Resolve the substitution group that `base` maps to when the given
        /// attribute list (block style, `subs=`, …) is applied.
        fn resolve(base: SubstitutionGroup, attrlist: &str) -> SubstitutionGroup {
            let p = Parser::default();
            let attrlist = Attrlist::parse(crate::Span::new(attrlist), &p, AttrlistContext::Block)
                .item
                .item;

            base.override_via_attrlist(Some(&attrlist), None)
        }

        #[test]
        fn verbatim_masquerade_styles_promote_normal_to_verbatim() {
            // On a simple-content (paragraph) block, the `literal`, `listing`,
            // and `source` styles switch the substitution group to verbatim.
            for style in ["literal", "listing", "source"] {
                assert_eq!(
                    resolve(SubstitutionGroup::Normal, style),
                    SubstitutionGroup::Verbatim,
                    "style `{style}` should map Normal to Verbatim"
                );
            }
        }

        #[test]
        fn pass_style_suppresses_substitutions_on_normal() {
            assert_eq!(
                resolve(SubstitutionGroup::Normal, "pass"),
                SubstitutionGroup::None
            );
        }

        #[test]
        fn non_masquerade_styles_keep_normal() {
            // Styles whose content model is simple (or compound) keep the
            // normal substitution group; e.g. `verse` uses normal
            // subs even though its content model is verbatim.
            for style in ["normal", "verse", "quote", "sidebar", "example"] {
                assert_eq!(
                    resolve(SubstitutionGroup::Normal, style),
                    SubstitutionGroup::Normal,
                    "style `{style}` should keep Normal"
                );
            }
        }

        #[test]
        fn style_does_not_override_a_delimited_block_group() {
            // A delimited block's delimiter fixes its substitution group; a
            // style keyword must not override it (matching
            // Asciidoctor). A `[pass]` style on a `----`/`....`
            // verbatim block keeps verbatim subs, and a `[source]`
            // style on a `++++` pass block keeps the pass group.
            assert_eq!(
                resolve(SubstitutionGroup::Verbatim, "pass"),
                SubstitutionGroup::Verbatim
            );

            assert_eq!(
                resolve(SubstitutionGroup::Pass, "source"),
                SubstitutionGroup::Pass
            );

            assert_eq!(
                resolve(SubstitutionGroup::Stem, "source"),
                SubstitutionGroup::Stem
            );
        }

        #[test]
        fn subs_attribute_still_overrides() {
            // An explicit `subs=` attribute overrides the group regardless of
            // the block style, and takes precedence over the style
            // masquerade.
            assert_eq!(
                resolve(SubstitutionGroup::Normal, "listing,subs=normal"),
                SubstitutionGroup::Normal
            );

            assert_eq!(
                resolve(SubstitutionGroup::Verbatim, "subs=none"),
                SubstitutionGroup::None
            );
        }

        #[test]
        fn warns_on_invalid_subs_name_and_honors_valid_names() {
            // Verified against Asciidoctor 2.0.26: the unrecognized name is
            // warned about and skipped, while the recognized `quotes` sub is
            // still applied. The `&` is left unescaped because
            // `specialchars` is not in the resolved list.
            let mut p = Parser::default();
            let doc = p.parse("[subs=\"bogus,quotes\"]\nabc *bold* &\ndef");

            let block = doc.child_blocks().next().unwrap();
            assert_eq!(
                block.rendered_content(),
                Some("abc <strong>bold</strong> &\ndef")
            );

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings.first().unwrap().kind,
                crate::warnings::WarningKind::InvalidSubstitutionTypeForBlock {
                    subs: "bogus".to_owned()
                }
            );
        }

        #[test]
        fn no_warning_for_empty_subs_list() {
            // An empty list (`subs=","`) resolves to no substitutions without
            // any warning, matching Asciidoctor (issue #784).
            let mut p = Parser::default();
            let doc = p.parse("[subs=\",\"]\n....\ncontent <here>\n....");

            let block = doc.child_blocks().next().unwrap();
            assert_eq!(block.rendered_content(), Some("content <here>"));

            assert_eq!(doc.warnings().count(), 0);
        }
    }

    mod normal {
        use crate::{content::Content, strings::CowStr, tests::prelude::*};

        #[test]
        fn empty() {
            let mut content = Content::from_span(crate::Span::default());
            let p = Parser::default();
            SubstitutionGroup::Normal.apply(&mut content, &p, None);
            assert!(content.is_empty());
            assert_eq!(content.rendered, CowStr::from(""));
        }

        #[test]
        fn basic_non_empty_span() {
            let mut content = Content::from_span(crate::Span::new("blah"));
            let p = Parser::default();
            SubstitutionGroup::Normal.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("blah"));
        }

        #[test]
        fn match_lt_and_gt() {
            let mut content = Content::from_span(crate::Span::new("bl<ah>"));
            let p = Parser::default();
            SubstitutionGroup::Normal.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl&lt;ah&gt;".to_string()));
        }

        #[test]
        fn match_amp() {
            let mut content = Content::from_span(crate::Span::new("bl<a&h>"));
            let p = Parser::default();
            SubstitutionGroup::Normal.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("bl&lt;a&amp;h&gt;".to_string())
            );
        }

        #[test]
        fn strong_word() {
            let mut content = Content::from_span(crate::Span::new("One *word* is strong."));
            let p = Parser::default();
            SubstitutionGroup::Normal.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("One <strong>word</strong> is strong.".to_string())
            );
        }

        #[test]
        fn strong_word_with_special_chars() {
            let mut content = Content::from_span(crate::Span::new("One *wo<r>d* is strong."));
            let p = Parser::default();
            SubstitutionGroup::Normal.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("One <strong>wo&lt;r&gt;d</strong> is strong.".to_string())
            );
        }

        #[test]
        fn marked_string_with_id() {
            let mut content = Content::from_span(crate::Span::new(r#"[#id]#a few words#"#));
            let p = Parser::default();
            SubstitutionGroup::Normal.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from(r#"<span id="id">a few words</span>"#.to_string())
            );
        }
    }

    mod attribute_entry_value {
        use crate::{
            content::Content, parser::ModificationContext, strings::CowStr, tests::prelude::*,
        };

        #[test]
        fn empty() {
            let mut content = Content::from_span(crate::Span::default());
            let p = Parser::default();
            SubstitutionGroup::AttributeEntryValue.apply(&mut content, &p, None);
            assert!(content.is_empty());
            assert_eq!(content.rendered, CowStr::from(""));
        }

        #[test]
        fn basic_non_empty_span() {
            let mut content = Content::from_span(crate::Span::new("blah"));
            let p = Parser::default();
            SubstitutionGroup::AttributeEntryValue.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("blah"));
        }

        #[test]
        fn match_lt_and_gt() {
            let mut content = Content::from_span(crate::Span::new("bl<ah>"));
            let p = Parser::default();
            SubstitutionGroup::Normal.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl&lt;ah&gt;".to_string()));
        }

        #[test]
        fn match_amp() {
            let mut content = Content::from_span(crate::Span::new("bl<a&h>"));
            let p = Parser::default();
            SubstitutionGroup::AttributeEntryValue.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("bl&lt;a&amp;h&gt;".to_string())
            );
        }

        #[test]
        fn ignores_strong_word() {
            let mut content = Content::from_span(crate::Span::new("One *word* is strong."));
            let p = Parser::default();
            SubstitutionGroup::AttributeEntryValue.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("One *word* is strong.".to_string())
            );
        }

        #[test]
        fn special_chars_and_attributes() {
            let mut content = Content::from_span(crate::Span::new("bl<ah> {color}"));

            let p = Parser::default().with_intrinsic_attribute(
                "color",
                "red",
                ModificationContext::Anywhere,
            );

            SubstitutionGroup::AttributeEntryValue.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("bl&lt;ah&gt; red".to_string())
            );
        }
    }

    mod header {
        use crate::{content::Content, strings::CowStr, tests::prelude::*};

        #[test]
        fn empty() {
            let mut content = Content::from_span(crate::Span::default());
            let p = Parser::default();
            SubstitutionGroup::Header.apply(&mut content, &p, None);
            assert!(content.is_empty());
            assert_eq!(content.rendered, CowStr::from(""));
        }

        #[test]
        fn basic_non_empty_span() {
            let mut content = Content::from_span(crate::Span::new("blah"));
            let p = Parser::default();
            SubstitutionGroup::Header.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("blah"));
        }

        #[test]
        fn match_lt_and_gt() {
            let mut content = Content::from_span(crate::Span::new("bl<ah>"));
            let p = Parser::default();
            SubstitutionGroup::Header.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl&lt;ah&gt;".to_string()));
        }

        #[test]
        fn match_amp() {
            let mut content = Content::from_span(crate::Span::new("bl<a&h>"));
            let p = Parser::default();
            SubstitutionGroup::Header.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("bl&lt;a&amp;h&gt;".to_string())
            );
        }

        #[test]
        fn ignores_strong_word() {
            let mut content = Content::from_span(crate::Span::new("One *word* is strong."));
            let p = Parser::default();
            SubstitutionGroup::Header.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("One *word* is strong."));
        }

        #[test]
        fn ignores_strong_word_with_special_chars() {
            let mut content = Content::from_span(crate::Span::new("One *wo<r>d* is strong."));
            let p = Parser::default();
            SubstitutionGroup::Header.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("One *wo&lt;r&gt;d* is strong.".to_string())
            );
        }

        #[test]
        fn ignores_marked_string_with_id() {
            let mut content = Content::from_span(crate::Span::new(r#"[#id]#a few words#"#));
            let p = Parser::default();
            SubstitutionGroup::Header.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("[#id]#a few words#"));
        }

        #[test]
        fn ignores_passthroughs() {
            // Asciidoctor's `HEADER_SUBS` are special characters and attribute
            // references only, so a passthrough is not extracted (#1661).
            let mut content = Content::from_span(crate::Span::new(
                "C++ and C++11, +++<br>+++, pass:[*b*], stem:[a]",
            ));
            let p = Parser::default();
            SubstitutionGroup::Header.apply(&mut content, &p, None);
            assert_eq!(
                content.rendered,
                CowStr::from("C++ and C++11, +++&lt;br&gt;+++, pass:[*b*], stem:[a]")
            );
        }
    }

    mod title {
        use crate::{content::Content, strings::CowStr, tests::prelude::*};

        #[test]
        fn empty() {
            let mut content = Content::from_span(crate::Span::default());
            let p = Parser::default();
            SubstitutionGroup::Title.apply(&mut content, &p, None);
            assert!(content.is_empty());
            assert_eq!(content.rendered, CowStr::from(""));
        }

        #[test]
        fn basic_non_empty_span() {
            let mut content = Content::from_span(crate::Span::new("blah"));
            let p = Parser::default();
            SubstitutionGroup::Title.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("blah"));
        }

        #[test]
        fn match_lt_and_gt() {
            let mut content = Content::from_span(crate::Span::new("bl<ah>"));
            let p = Parser::default();
            SubstitutionGroup::Title.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(content.rendered, CowStr::from("bl&lt;ah&gt;".to_string()));
        }

        #[test]
        fn match_amp() {
            let mut content = Content::from_span(crate::Span::new("bl<a&h>"));
            let p = Parser::default();
            SubstitutionGroup::Title.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("bl&lt;a&amp;h&gt;".to_string())
            );
        }

        #[test]
        fn strong_word() {
            let mut content = Content::from_span(crate::Span::new("One *word* is strong."));
            let p = Parser::default();
            SubstitutionGroup::Title.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("One <strong>word</strong> is strong.".to_string())
            );
        }

        #[test]
        fn strong_word_with_special_chars() {
            let mut content = Content::from_span(crate::Span::new("One *wo<r>d* is strong."));
            let p = Parser::default();
            SubstitutionGroup::Title.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from("One <strong>wo&lt;r&gt;d</strong> is strong.".to_string())
            );
        }

        #[test]
        fn marked_string_with_id() {
            let mut content = Content::from_span(crate::Span::new(r#"[#id]#a few words#"#));
            let p = Parser::default();
            SubstitutionGroup::Title.apply(&mut content, &p, None);
            assert!(!content.is_empty());
            assert_eq!(
                content.rendered,
                CowStr::from(r#"<span id="id">a few words</span>"#.to_string())
            );
        }

        #[test]
        fn title_behaves_same_as_normal() {
            let test_input = "One *wo<r>d* is strong with [#id]#marked text#.";

            let mut title_content = Content::from_span(crate::Span::new(test_input));
            let mut normal_content = Content::from_span(crate::Span::new(test_input));
            let p = Parser::default();

            SubstitutionGroup::Title.apply(&mut title_content, &p, None);
            SubstitutionGroup::Normal.apply(&mut normal_content, &p, None);

            // Title should produce exactly the same result as Normal.
            assert_eq!(title_content.rendered, normal_content.rendered);
        }
    }
}
