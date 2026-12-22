//! Inline anchor recognition (`[[id]]`, `[[id,reftext]]`, `anchor:id[…]`), and
//! the bibliography anchor (`[[[label]]]`) that prefixes a bibliography list
//! item.

use std::sync::LazyLock;

use regex::Regex;

use super::{
    ANCHOR_DIGRAMS, LevelSniff, MacroMatch, MacroMatchKind, emit_range_unescaping_brackets,
    image::range_is_verbatim_or_synthesized, rebuild_macro_level,
};
use crate::{
    HasSpan, Parser, Span,
    content::{
        apply_reftext_subs, apply_reftext_subs_reporting,
        inline_builder::{
            passthrough_step::apply_passthroughs,
            quotes::{
                LevelContext, LevelSlicer, Piece, SPAN_PLACEHOLDER, build_match_string, emit_range,
                range_overlaps_synthesized, single_text_value, source_slice, text_slice,
            },
            special_chars::Masked,
            stem_step::apply_stem,
        },
        substitute_attributes_in_reftext,
    },
    document::RefType,
    inlines::{Anchor, InlineNode},
    strings::CowStr,
    warnings::WarningKind,
};

/// Matches a bibliography anchor that prefixes a bibliography list item.
///
/// The anchor is matched only at the very start of the entry (`^`), mirroring
/// Asciidoctor: a `[[[…]]]` appearing later in the text is left to the regular
/// inline-anchor pass. The label must be _non-numeric_ (it may contain digits,
/// but must not begin with one), so an entry that opens with something like
/// `[[[1984]]]` is left untouched. An optional xreftext follows a comma.
///
/// A leading backslash is deliberately *not* accepted as an escape: `\[[[id]]]`
/// does not begin with `[[[`, so it simply isn't a bibliography anchor (the
/// backslash and inner `[[id]]` are handled by the inline-anchor pass, matching
/// Asciidoctor). The documented escape `[\[[id]]]` likewise does not start with
/// `[[[` and is handled there.
///
/// Group 1 is the label and group 2 its optional xreftext.
///
/// ## Examples
///
/// * `[[[label]]]`
/// * `[[[label,xreftext]]]`
static INLINE_BIBLIO_ANCHOR: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r#"(?x)
        ^                               # the anchor must prefix the entry
        \[\[\[                          # opening triple bracket
          (                             # (1) bibliography label
            [\p{Alphabetic}_:]              # first char: letter, '_' or ':' (never a digit)
            [\p{Alphabetic}\p{Nd}_\-:.]*    # rest: letters/digits/_/-/:/.
          )
          (?: , \s* (.+?) )?            # (2) optional xreftext after a comma
        \]\]\]                          # closing triple bracket
        "#,
    )
    .unwrap()
});

/// Matches an anchor (i.e., id + optional reference text) in the flow of text.
///
/// ##Examples
///
/// * `[[idname]]`
/// * `[[idname,Reference Text]]`
/// * `anchor:idname[]`
/// * `anchor:idname[Reference Text]`
///
/// Group 1 is the optional escape backslash, groups 2/3 the shorthand id and
/// its optional reference text, and groups 4/5 the `anchor:id[…]` macro id
/// and its optional reference text.
static INLINE_ANCHOR: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r#"(?x)
    (\\)?                           # (1) optional escape backslash before the anchor

    (?:                             # either [[id[, reftext]]] OR anchor:id[reftext]
      \[\[                          # [[
        (                           # (2) anchor id for [[...]]
          [\p{Alphabetic}_:]        #     first char: letter, '_' or ':'
          [\p{Alphabetic}\p{Nd}_\-:.]*  # rest: letters/digits/_ or '-', ':', '.'
        )
        (?: , [\ ]* (.+?) )?        # (3) optional reftext after comma (lazy)
        [\ ]?                       #     one optional space before the ]]
        \]\]                        # ]]
      |
        anchor:                     # 'anchor:' prefix
        (                           # (4) anchor id for anchor:...[]
          [\p{Alphabetic}_:]        #     first char: letter, '_' or ':'
          [\p{Alphabetic}\p{Nd}_\-:.]*  # rest: letters/digits/_ or '-', ':', '.'
        )                           # end (4)
        \[                          # opening '[' for reftext
          (?:                       # either empty [] or a non-empty reftext
            \]                      #   empty -> immediate ']'
          |                         #   OR
            (.*?[^\\])              # (5) non-empty reftext (ends with a non-escaped char)
            \]                      #   closing ']'
          )
    )                               # end alternation
        "#,
    )
    .unwrap()
});

/// Matches an inline anchor at the very start of a list item's text, of a
/// description-list term, or of a table cell's text: Asciidoctor's
/// `LeadingInlineAnchorRx`, which is what it catalogs such an anchor by.
///
/// Only the `[[id]]` / `[[id,reftext]]` shorthand counts; an `anchor:id[]`
/// macro there is not a leading anchor. Unlike [`INLINE_ANCHOR`], the pattern
/// takes no optional space before the closing `]]`, so the reference text
/// keeps a trailing space: `* [[x,LBL ]]item` catalogs `LBL `, where
/// `para [[x,LBL ]]` catalogs `LBL`.
///
/// Group 1 is the id and group 2 the reference text.
static LEADING_INLINE_ANCHOR: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r#"(?x)
        ^                               # the anchor must lead the text
        \[\[                            # [[
          (                             # (1) id
            [\p{Alphabetic}_:]          #     first char: letter, '_' or ':'
            [\p{Alphabetic}\p{Nd}_\-:.]*  # rest: letters/digits/_ or '-', ':', '.'
          )
          (?: , [\ ]* (.+?) )?          # (2) optional reftext after a comma
        \]\]                            # ]]
        "#,
    )
    .unwrap()
});

/// Returns the inline anchor that leads `source`, the text a list item, a
/// description-list term, or a table cell was built from, as `nodes`, the tree
/// built from it.
///
/// The anchor is the tree's first node, and `source` begins with it in the
/// shorthand spelling ([`LEADING_INLINE_ANCHOR`]). The test is made on the
/// source rather than on the node's `location`, which a text that is not a
/// verbatim slice of its source can know only as the whole text's span. It
/// also keeps out an anchor that only became the first node
/// because something before it expanded to nothing (`{empty}[[id]]`), which
/// Asciidoctor, reading the source, does not take as leading either.
pub(crate) fn leading_anchor<'a, 'src>(
    nodes: &'a [InlineNode<'src>],
    source: Span<'_>,
) -> Option<&'a Anchor<'src>> {
    let Some(InlineNode::Anchor(anchor)) = nodes.first() else {
        return None;
    };

    LEADING_INLINE_ANCHOR
        .is_match(source.data())
        .then_some(&**anchor)
}

/// Matches `INLINE_BIBLIO_ANCHOR` at the **content's own top level**, replacing
/// a bibliography anchor (`[[[label]]]` / `[[[label,xreftext]]]`) with the
/// [`Anchor`](InlineNode::Anchor) node it produces — `is_bibliography` set —
/// followed by the bracketed label pushed into the flow, matching
/// Asciidoctor's own rendering.
///
/// # Where this runs, and why only here
///
/// This pass runs **first**, ahead of every other macro
/// family, and only when the parser flags that it is substituting the principal
/// text of a bibliography list item
/// ([`in_bibliography_list_item`](Parser::in_bibliography_list_item), set in
/// `blocks::list_item`) — matching Asciidoctor on both counts. The pattern is
/// `^`-anchored — a
/// `[[[…]]]` appearing later in the entry is left to the ordinary inline-anchor
/// pass, which renders it but never catalogs its id (the catalog scan skips
/// an `[[` that a `[` precedes) — so this level pass runs once, at the top
/// level [`apply_macros`](super::apply_macros) is called with, and never descends
/// into a span's children: `^` matches only the very start of the *whole*
/// content, matching Asciidoctor's own anchoring.
///
/// # The bracketed label stays in the flow
///
/// The anchor renders from its id alone (`render_anchor` receives no
/// reference text for it), and the bracketed label (`[label]`, or `[xreftext]`
/// when one was supplied) is pushed into the output as ordinary text — text
/// every *later* step then scans. So the label is emitted here as the sibling
/// nodes that follow the anchor node (sliced from the match's own outer
/// brackets and its label range with [`emit_range`], so each keeps its exact
/// `'src` provenance), rather than as the anchor's own children: that is what
/// lets every family after this one see the label as ordinary flow text (an
/// auto-link written in an xreftext is linked),
/// with no container to descend into.
///
/// The node's own `reftext` instead carries the bracketed label as the
/// **registered** reference text — what a cross-reference to the entry
/// displays, and what [`apply_biblio_side_effects`] hands
/// [`register_ref`](Parser::register_ref) — one
/// `format!("[{label}]")` serving both the displayed and the registered
/// purpose.
///
/// # The registered label is already-substituted text
///
/// The registered label is captured in *escaped,
/// already-substituted* form (`[[[gof,A & B]]]`
/// catalogs `[A &amp; B]`), so the node's `reftext` holds the label in that
/// same already-substituted form — the contract an
/// [`IndexTerm`](InlineNode::IndexTerm)'s own `terms` already uses — taken
/// straight from this level's match string (a [`CharRef`](InlineNode::CharRef)
/// contributes its
/// canonical entity, so an escaped special and a character replacement alike
/// come out byte-identical to what Asciidoctor captures). Nothing re-escapes
/// it: the fold hands `render_anchor` `None` for a bibliography anchor (see
/// `fold_anchor`), matching Asciidoctor's own rendering.
///
/// # A label crossing an opaque piece
///
/// What the match string cannot reconstruct is an opaque piece — a rendered
/// [`Styled`](crate::inlines::Styled) span (`[[[gof,*G*]]]`), or a passthrough
/// or STEM expression (not even restored yet) — which stands in as a single
/// [`SPAN_PLACEHOLDER`] here rather than as the markup itself. The label is
/// pushed into the flow all the same, since its nodes are there to emit. Only
/// the registered text has to come from somewhere else: the label as written,
/// with the reference text substitutions applied (see
/// [`biblio_reftext_from_source`]), which is how Asciidoctor obtains it for
/// every label.
///
/// The entry shows such a label as it is rendered (`[<em>TAOCP</em>]`).
/// Asciidoctor escapes the rendered markup once more, so that a reader sees
/// the tags (`[&lt;em&gt;TAOCP&lt;/em&gt;]`); that is not copied.
///
/// As in the builder generally, this performs *no* recognition side effect
/// itself; [`apply_biblio_side_effects`] performs the `register_ref` call once
/// per parse, after the tree is built and folded.
pub(super) fn biblio_anchor_level<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    masked: Masked<'_>,
) -> Vec<InlineNode<'src>> {
    if !parser.in_bibliography_list_item.get() {
        return nodes;
    }

    // Cheap pre-filter, taken *before* the match string is materialized: a
    // single, unsplit `Text` node's match string is its own value, so the
    // check below can run against that directly. A level already split by
    // an earlier step falls back to the build, exactly as before.
    if single_text_value(&nodes).is_some_and(|value| !value.starts_with("[[[")) {
        return nodes;
    }

    let (s, pieces) = build_match_string(&nodes, masked);

    // Cheap pre-filter: the pattern is `^`-anchored, so only content *starting*
    // with the triple bracket can match at all.
    if !s.starts_with("[[[") {
        return nodes;
    }

    let Some(caps) = INLINE_BIBLIO_ANCHOR.captures(&s) else {
        return nodes;
    };

    // `unwrap` on groups 0 and 1 is safe: a capture always has an overall
    // match, and the label is not optional in the pattern.
    #[allow(clippy::unwrap_used)]
    let full = {
        let whole = caps.get(0).unwrap();
        whole.start()..whole.end()
    };

    #[allow(clippy::unwrap_used)]
    let id_match = caps.get(1).unwrap();

    // The displayed (and registered) label is the xreftext when one was
    // supplied, else the id itself — `caps.get(2)…unwrap_or(id)`.
    let label_match = caps.get(2).unwrap_or(id_match);

    let id_range = id_match.start()..id_match.end();
    let label_range = label_match.start()..label_match.end();

    // The label is registered as already-substituted text, which this level's
    // match string reproduces for every piece except an opaque one — a rendered
    // span, a passthrough, or a STEM expression — which stands in as a single
    // placeholder.
    let reftext = if label_match.as_str().contains(SPAN_PLACEHOLDER) {
        let mut label = vec![];
        emit_range(&nodes, &pieces, label_range.clone(), &mut label);
        biblio_reftext_from_source(root, id_match.as_str(), &label, parser)
    } else {
        format!("[{}]", label_match.as_str())
    };

    // The id, by contrast, rides on the node as logical text, so it is sliced
    // back to `'src` (borrowing where it can) exactly as an ordinary anchor's
    // own id is. Its character class admits neither a special nor a
    // placeholder, so the two readings coincide — and, for the same reason,
    // the `None` arm (the id crossing an atomic piece) is not actually
    // reachable, kept only for symmetry with [`build_anchor_node`]'s own
    // gate.
    let Some(id) = text_slice(&nodes, &pieces, id_range) else {
        return nodes;
    };

    let location = source_slice(&pieces, full.clone(), root);

    let mut out = vec![InlineNode::Anchor(Box::new(Anchor {
        id,
        reftext: Some(vec![InlineNode::Text {
            value: CowStr::from(reftext),
            location,
        }]),
        is_bibliography: true,
        location,
    }))];

    // The bracketed label pushed into the flow. Its brackets are
    // the match's own outer `[` and `]` (the very characters the triple bracket
    // opens and closes with), so each emitted piece keeps an honest `'src`
    // slice instead of a synthesized value.
    emit_range(&nodes, &pieces, full.start..full.start + 1, &mut out);
    emit_range(&nodes, &pieces, label_range, &mut out);
    emit_range(&nodes, &pieces, full.end - 1..full.end, &mut out);

    // Everything after the anchor is untouched.
    emit_range(&nodes, &pieces, full.end..s.len(), &mut out);

    out
}

/// The reference text to register for the bibliography anchor `id` that leads
/// `source`, when its label holds a piece that has no text to read yet: the
/// label as written, in brackets, with its attribute references resolved and
/// the reference text substitutions applied.
///
/// A label with a counter in it is registered as `built`, the label's own
/// nodes, renders instead: the counter has advanced already, so that reading it
/// again would give a number other than the one the entry shows.
///
/// An anchor that `source` doesn't begin with, because an attribute reference
/// expanded to it, has no label as written, and is registered as `[id]`.
fn biblio_reftext_from_source(
    source: Span<'_>,
    id: &str,
    built: &[InlineNode<'_>],
    parser: &Parser,
) -> String {
    let Some(label) = INLINE_BIBLIO_ANCHOR
        .captures(source.data())
        .and_then(|caps| caps.get(2))
    else {
        return format!("[{id}]");
    };

    if label.as_str().contains("{counter") {
        return format!(
            "[{}]",
            crate::content::inline_builder::fold_html(
                built,
                &*parser.renderer,
                &parser.render_context()
            )
        );
    }

    // The entry's own text has resolved these references already, so resolving
    // them again must not report a missing attribute a second time.
    let checkpoint = parser.look_ahead_checkpoint();
    let label = substitute_attributes_in_reftext(source.slice(label.range()), parser);
    parser.roll_back_look_ahead(checkpoint);

    apply_reftext_subs_reporting(&format!("[{label}]"), parser, |warning| {
        parser.record_builder_diagnostic(source, warning);
    })
}

/// An anchor needs either the shorthand `[[` opener or the `anchor:` macro
/// prefix. The `[` characters are not special, so a shorthand reaches the
/// macros step with its `[[` intact. Shared between
/// [`anchor_macros_level`]'s pre-build sniff and its post-build one, so the
/// two answers cannot drift apart.
fn anchor_prefilter(s: &str) -> bool {
    s.contains("[[") || s.contains("anchor:")
}

/// Matches `INLINE_ANCHOR` at this level's escaped text, replacing each
/// recognized inline anchor — the `[[id]]` / `[[id,reftext]]` shorthand and the
/// `anchor:id[reftext]` macro — with the [`Anchor`](InlineNode::Anchor) node it
/// produces and leaving everything else in place.
pub(super) fn anchor_macros_level<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    ctx: LevelContext,
    masked: Masked<'_>,
    level: &mut LevelSniff,
) -> Vec<InlineNode<'src>> {
    let (s, pieces, digrams) = level.shifted(&nodes, ctx, masked);

    // Cheap pre-filter: an anchor needs either the shorthand `[[` opener or the
    // `anchor:` macro prefix. The `[` characters are not special, so a
    // shorthand reaches the macros step with its `[[` intact. The digram
    // gate fronts the exact needle sweep.
    if digrams & ANCHOR_DIGRAMS == 0 || !anchor_prefilter(s) {
        return nodes;
    }

    let matches = find_anchor_matches(&nodes, s, pieces, &mut LevelSlicer::new(root));

    if matches.is_empty() {
        return nodes;
    }

    let rebuilt = rebuild_macro_level(nodes, pieces, s, matches);
    level.invalidate();
    rebuilt
}

/// Finds every recognized inline anchor at this level — both spellings — as a
/// [`MacroMatch`].
///
/// An anchor's HTML rendering (`<a id="…"></a>`) is a function of its **id
/// alone**, and an id admits no special character (the pattern's id class is
/// letters/digits/`_`/`-`/`:`/`.`), so an id crossing an *escaped special* or a
/// *rendered span* can never occur — unlike the link/xref families, an anchor
/// is never deferred on *that* boundary. An id's characters can, though, come
/// from a [`synthesized`](Piece::synthesized) run (an attribute reference whose
/// expanded value happens to contain `[[id]]`, or — reached at a tree's root —
/// a filtered multi-line block's own joined seed): [`build_anchor_node`] no
/// longer defers on that alone, recovering the id's exact text via
/// [`text_slice`] even though it has no honest `'src` slice of its own (the
/// "a macro inside an expanded value" boundary, reached here
/// through the id rather than a target/attribute list) — the node's
/// `location` still falls back to the coarse enclosing span used when a
/// construct has no `Span`-typed field of its own (unless the run is a joined
/// seed whose lines map back to their source one by one, which locates it
/// exactly), since only the *text* needed the precision. A non-verbatim
/// *reference text* (one carrying a rendered span or an escaped special) is a
/// narrower case that does not reach the flow at all, so it only leaves the
/// node's `reftext` unpopulated rather than deferring the whole anchor (see
/// [`build_anchor_reftext`]).
pub(super) fn find_anchor_matches<'src>(
    nodes: &[InlineNode<'src>],
    s: &str,
    pieces: &[Piece],
    slicer: &mut LevelSlicer<'src>,
) -> Vec<MacroMatch<'src>> {
    let mut matches = Vec::new();

    for caps in INLINE_ANCHOR.captures_iter(s) {
        // `unwrap` on group 0 is safe: a capture always has an overall match.
        #[allow(clippy::unwrap_used)]
        let whole = caps.get(0).unwrap();

        let full = whole.start()..whole.end();

        // An escape (`\[[…` / `\anchor:…`) is honored by dropping the backslash
        // and keeping the rest literal, checked *before* anything else via a
        // leading `caps.get(1)` check. [`rebuild_macro_level`] emits the kept
        // range with [`emit_range`], which clones an atomic piece (a
        // rendered-span reference text) whole, so the unescape works
        // even across a non-verbatim reference text — just as the id
        // itself is always verbatim, the whole anchor
        // unescapes regardless.
        if caps.get(1).is_some() {
            matches.push(MacroMatch {
                kind: MacroMatchKind::Unescape {
                    backslash: full.start,
                },
                full,
            });

            continue;
        }

        let node = match build_anchor_node(&caps, &full, pieces, slicer, nodes) {
            Some(node) => node,

            // The id itself crosses an atomic piece (an escaped special or a
            // rendered span — never actually reachable given the id's own
            // character class, kept for symmetry with every other macro
            // family's own gate); left as literal source, exactly as every
            // other macro family defers a match it cannot slice at all.
            None => continue,
        };

        matches.push(MacroMatch {
            kind: MacroMatchKind::Node {
                consumed: full.clone(),
                node: Box::new(node),
            },
            full,
        });
    }

    matches
}

/// Builds one [`Anchor`](InlineNode::Anchor) node from an inline-anchor match,
/// recovering the id's exact text via [`text_slice`] so the fold reproduces
/// `<a id="…"></a>` exactly. Returns `None` only when
/// the id crosses an [`atomic`](Piece::atomic) piece (see below) — a form that
/// stays deferred.
///
/// Two spellings share this builder: the `[[id,reftext]]` shorthand (groups
/// 2/3) and the `anchor:id[reftext]` macro (groups 4/5). Exactly one id group
/// matches.
///
/// An id's character class (letters/digits/`_`/`-`/`:`/`.`) admits no escaped
/// special or rendered span, so [`range_is_verbatim_or_synthesized`]'s atomic
/// check can in practice never fail for an id — it is kept for symmetry with
/// every other macro family's own gate. Its bytes *can* come from a
/// [`synthesized`](Piece::synthesized) run — an attribute reference whose
/// expanded value happens to contain `[[id]]`, or — reached at a tree's root —
/// a filtered multi-line block's own joined seed (the "a macro
/// inside an expanded value" boundary) — and [`text_slice`] recovers the exact
/// id text for that case too, unlike [`source_slice`], which would silently
/// fall back to the enclosing synthesized run's *coarse* span
/// for both the id and the node's `location`. Only `location` keeps that
/// coarse fallback here (and not even it in a seed whose lines map back to
/// their source one by one); the id text itself is always precise.
///
/// The optional reference text is captured as the node's `reftext` — a single
/// [`Text`](InlineNode::Text) child — whenever it does not cross an atomic
/// piece (the common verbatim case borrows `'src`; a synthesized one is
/// recovered via [`text_slice`] into an owned value, `location` falling back
/// to the coarse span exactly as the id's own does). A shorthand's trailing
/// whitespace is trimmed and a macro's escaped `\]` is unescaped, matching
/// Asciidoctor. A reference text that carries a rendered span or an
/// escaped special is left non-verbatim; because it never reaches the flow
/// (the anchor renders from its id alone), the anchor is still recognized but
/// its `reftext` is left `None` rather than sliced wrongly — a narrower
/// boundary than the id's own, and a shape a re-flow consumer can refine later.
///
/// As in the builder generally, this performs *no* recognition side effect
/// itself — notably it does **not** `register_ref` the id in the catalog (so a
/// cross-reference can resolve against it), nor emit the duplicate-id warning;
/// [`register_cataloged_anchors`] performs both once per parse, from the
/// content's source rather than from this node.
fn build_anchor_node<'src>(
    caps: &regex::Captures<'_>,
    full: &std::ops::Range<usize>,
    pieces: &[Piece],
    slicer: &mut LevelSlicer<'src>,
    nodes: &[InlineNode<'src>],
) -> Option<InlineNode<'src>> {
    let location = slicer.source_slice(pieces, full.clone());

    // Exactly one id group matches: group 2 for the `[[…]]` shorthand (with its
    // reference text in group 3), else group 4 for the `anchor:…[…]` macro
    // (with its reference text in group 5).
    #[allow(clippy::unwrap_used)]
    let (id_match, reftext_match, is_shorthand) = if let Some(id) = caps.get(2) {
        (id, caps.get(3), true)
    } else {
        // Group 4 always matches when group 2 does not; the alternation admits
        // no third form.
        (caps.get(4).unwrap(), caps.get(5), false)
    };

    let id_range = id_match.start()..id_match.end();

    if !range_is_verbatim_or_synthesized(pieces, &id_range) {
        return None;
    }

    let id = slicer.text_slice(nodes, pieces, id_range)?;

    let reftext = reftext_match.and_then(|m| {
        build_anchor_reftext(
            m.as_str(),
            m.start()..m.end(),
            pieces,
            slicer,
            nodes,
            is_shorthand,
        )
    });

    Some(InlineNode::Anchor(Box::new(Anchor {
        id,
        reftext,
        is_bibliography: false,
        location,
    })))
}

/// Builds an inline anchor's `reftext` — a single [`Text`](InlineNode::Text)
/// child — from the reference-text capture's match-string `range`, or `None`
/// when the reference text crosses an atomic piece or trims to empty (see
/// [`build_anchor_node`] for why crossing an atomic piece is not an error for
/// the anchor as a whole).
///
/// A `shorthand` reference text has its trailing whitespace stripped
/// (`trim_end`; the pattern's optional space before `]]` takes one, as
/// Asciidoctor's does, and leading spaces were already excluded by the
/// pattern's `, *`). A macro reference text unescapes an escaped `\]`
/// into an owned value, matching Asciidoctor's `replace("\\]", "]")`.
///
/// The verbatim case (the common one) keeps its exact prior shape: the value
/// borrows `'src`, and a shorthand's `location` is sliced down to the trimmed
/// text precisely. A [`synthesized`](Piece::synthesized) range instead
/// recovers its exact text via [`text_slice`] but keeps the whole range's
/// coarse `location` regardless of trimming or unescaping —
/// sub-slicing a location has no honest meaning for bytes with no `'src`
/// counterpart of their own, the same policy
/// [`emit_range`] already applies to every fragment of an expanded value.
fn build_anchor_reftext<'src>(
    raw_text: &str,
    range: std::ops::Range<usize>,
    pieces: &[Piece],
    slicer: &mut LevelSlicer<'src>,
    nodes: &[InlineNode<'src>],
    shorthand: bool,
) -> Option<Vec<InlineNode<'src>>> {
    if !range_is_verbatim_or_synthesized(pieces, &range) {
        return structural_anchor_reftext(raw_text, range, pieces, nodes, slicer, shorthand);
    }

    let synthesized = range_overlaps_synthesized(pieces, &range);
    let location = slicer.source_slice(pieces, range.clone());
    let text = slicer.text_slice(nodes, pieces, range)?;

    let child = if shorthand {
        let trimmed = text.trim_end();

        if trimmed.is_empty() {
            return None;
        }

        // A verbatim run's source bytes are not always its text: an escaped
        // attribute reference (`\{name}`) is verbatim, but the attributes step
        // has already unescaped it (`{name}`). Only a byte-identical slice may
        // stand for the text; any other keeps the text, owned, at the coarse
        // location.
        if synthesized || location.data() != text.as_ref() {
            InlineNode::Text {
                value: CowStr::from(trimmed.to_string()),
                location,
            }
        } else {
            let text_location = location.slice(0..trimmed.len());

            InlineNode::Text {
                value: CowStr::from(text_location.data()),
                location: text_location,
            }
        }
    } else if text.contains("\\]") {
        // An escaped bracket makes the logical text an owned value whose
        // `location` still covers the raw source (or its coarse fallback) it
        // derives from.
        InlineNode::Text {
            value: CowStr::from(text.replace("\\]", "]")),
            location,
        }
    } else {
        InlineNode::Text {
            value: text,
            location,
        }
    };

    Some(vec![child])
}

/// An anchor's reference text that crosses an **atomic** piece — an
/// earlier-recognized construct the reference text encloses
/// (`[[id,see image:t.png[T]]]`), carried here as one
/// [`SPAN_PLACEHOLDER`] rather than as the bytes it renders to.
///
/// No string built now can spell such a text: the construct's markup exists
/// only at fold time. So it is carried **structurally**, as the nodes the
/// range covers, which is what the field's own type has always allowed and
/// what the sibling families already do for a display text
/// ([`IndexTerm::children`](crate::inlines::IndexTerm), a link's or a
/// cross-reference's own children). Nothing about the anchor's *rendering*
/// changes — `render_anchor` emits the id and nothing else — but the asset
/// registration walk descends into it to find a construct hiding there (an
/// image's or a link's target). What a cross-reference to this anchor shows is
/// not read from here: it is the source text (see
/// [`CatalogedAnchor::registered_reftext`]).
///
/// The two byte rewrites the verbatim path performs with `str` methods are
/// performed as ranges instead: a shorthand's `trim_end` narrows the range
/// (trailing whitespace is ordinary text, never a placeholder), and a macro's
/// escaped `\]` drops its backslash as a *gap* between two emitted ranges —
/// the same structural unescape
/// [`emit_range_unescaping_brackets`] performs for the reference-bearing
/// families.
fn structural_anchor_reftext<'src>(
    raw_text: &str,
    range: std::ops::Range<usize>,
    pieces: &[Piece],
    nodes: &[InlineNode<'src>],
    slicer: &mut LevelSlicer<'src>,
    shorthand: bool,
) -> Option<Vec<InlineNode<'src>>> {
    let mut out = Vec::new();

    if shorthand {
        // Trailing whitespace is ordinary text, never a placeholder, so
        // trimming it off the *text* trims exactly the same bytes off the
        // range. It cannot trim the range away entirely: this path is reached
        // only for a text crossing an **atomic** piece, which is not
        // whitespace — so the emptiness the verbatim path has to guard
        // against is unreachable here, and the `is_empty` check below covers
        // it anyway without a branch of its own.
        let trimmed = raw_text.trim_end();

        slicer.emit_range(
            nodes,
            pieces,
            range.start..(range.start + trimmed.len()),
            &mut out,
        );
    } else {
        emit_range_unescaping_brackets(raw_text, range, nodes, pieces, slicer, &mut out);
    }

    (!out.is_empty()).then_some(out)
}

/// Performs the recognition side effect an inline anchor (`[[id]]` /
/// `anchor:id[…]`) needs: it registers each anchor `cataloged` names in the
/// document's reference catalog under [`RefType::Anchor`], so a later
/// cross-reference can resolve against it, and raises a duplicate-id warning
/// when the id is already taken.
///
/// `cataloged` is what [`cataloged_anchors`] found in the content's source
/// text under its [`CatalogedAnchors`] rule. The anchors are registered from
/// that text, not from the tree's [`Anchor`](InlineNode::Anchor) nodes, as
/// Asciidoctor registers them from its own scan of the source
/// (`catalog_inline_anchors`, `catalog_inline_anchor`). So:
///
/// - an anchor with no node is registered all the same: one in a paragraph
///   whose macros substitution is off (`[subs=-macros]`) — though not one
///   inside a passthrough (`+[[x,L]]+`), a deliberate divergence that
///   [`cataloged_anchors`] makes;
/// - an anchor with a node but not in the source is not: one spliced in from an
///   attribute value (`{a}` with `:a: [[x]]`), or the inner `[[id]]` of a
///   `[[[id]]]`, which the scan skips because a `[` precedes it;
/// - of two anchors with one id, the one the scan sees is registered, with its
///   own reference text: in `[[a]][[b,First]] [[b,Second]]` the scan consumes
///   the `]` before `[[b,First]]`, so `b` is registered as `Second`;
/// - the reference text is the one [`CatalogedAnchor::registered_reftext`]
///   makes of the source text, not the anchor node's rendering of it.
///
/// The id a [`Styled`](crate::inlines::Styled) span is assigned (`[#id]#…#`)
/// is **not** registered. It renders, but Asciidoctor never catalogs it:
/// `convert_quoted_text` only passes the id to the span's node, and
/// `catalog_inline_anchors` scans for the anchor forms alone. So `[#sid]#T#`
/// followed by `<<sid>>` is a possible invalid reference, and
/// `[#sid]#T# [[sid]]x` defines `sid` once, through the anchor.
///
/// `cataloged` comes from [`resolve_cataloged_anchors`], which a caller runs
/// **before** it builds the content's tree, as Asciidoctor substitutes a
/// reference text as it catalogs the anchor, before the content's own
/// substitutions run. So a counter the content advances (`[[x,{n}]]
/// {counter:n}`) gives the reference text its earlier value.
///
/// `source` is the whole original content span being processed, which the
/// duplicate-id warning is located at, as `InlineAnchorReplacer` locates it.
pub(crate) fn register_cataloged_anchors(
    cataloged: &[ResolvedAnchor],
    parser: &Parser,
    source: Span<'_>,
) {
    for anchor in cataloged {
        if parser
            .register_ref(&anchor.id, anchor.reftext.as_deref(), RefType::Anchor)
            .is_err()
        {
            parser.record_substitution_warning(
                source,
                WarningKind::DuplicateId {
                    id: anchor.id.clone(),
                },
            );
        }
    }
}

/// An anchor [`cataloged_anchors`] found, with the reference text it is to be
/// registered with, ready for [`register_cataloged_anchors`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedAnchor {
    /// The anchor's id.
    id: String,

    /// The reference text it is registered with, if it has one.
    reftext: Option<String>,
}

/// Resolves each of `cataloged` to the reference text it is registered with
/// ([`CatalogedAnchor::registered_reftext`]), leaving out one that is not
/// registered at all. Any warning substituting a reference text raises is
/// located at `source`, the whole original content span.
pub(crate) fn resolve_cataloged_anchors(
    cataloged: &[CatalogedAnchor],
    parser: &Parser,
    source: Span<'_>,
) -> Vec<ResolvedAnchor> {
    cataloged
        .iter()
        .filter_map(|anchor| {
            Some(ResolvedAnchor {
                id: anchor.id.clone(),
                reftext: anchor.registered_reftext(parser, source)?,
            })
        })
        .collect()
}

/// Asciidoctor's `InlineAnchorScanRx`, the scan `catalog_inline_anchors` runs
/// over a paragraph's **source** text to find the anchors it catalogs.
///
/// Each alternative consumes the character before the anchor (or matches at a
/// line start), which is how a backslash escape, the inner `[[id]]` of a
/// `[[[id]]]`, and an anchor written directly after another one
/// (`[[a]][[b]]`) all go uncataloged in Asciidoctor. Groups 1 and 2 are the
/// shorthand's id and reference text, groups 3 and 4 the macro's.
static INLINE_ANCHOR_SCAN: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(
        r#"(?xm)
        (?: ^ | [^\\\[] )
        \[\[
          ( [\p{Alphabetic}_:] [\p{Alphabetic}\p{Nd}_\-:.]* )   # (1) id
          (?: , [\ ]* (.+?) )?                                 # (2) reftext
          [\ ]?
        \]\]
      |
        (?: ^ | [^\\] )
        anchor:
          ( [\p{Alphabetic}_:] [\p{Alphabetic}\p{Nd}_\-:.]* )   # (3) id
        \[ (?: \] | (.*?[^\\]) \] )                             # (4) reftext
        "#,
    )
    .unwrap()
});

/// Which of a content's inline anchors (`[[id]]`, `anchor:id[]`)
/// [`cataloged_anchors`] finds in its source text, for
/// [`register_cataloged_anchors`] to register. A quoted span's id
/// (`[#id]#…#`) is registered in none of them (see that function).
///
/// Asciidoctor catalogs the inline anchors of a **paragraph** as it reads one,
/// and those of no other block. A list item's own text is not a paragraph:
/// Asciidoctor reads the item's first line as the item's text and catalogs
/// only an anchor that leads it (`parse_list_item`), and it reads the lines
/// below as a paragraph of their own, cataloged like any other, which it then
/// folds into the item's text. This crate reads all those lines as one
/// content, so it says which part of that content is which.
///
/// Nor is a table cell's text a paragraph: Asciidoctor catalogs only an anchor
/// that leads it (`Table::Cell#catalog_inline_anchor`), see
/// [`Leading`](Self::Leading).
///
/// Whichever is chosen, the anchors are read from the content's own text
/// before any substitution ([`cataloged_anchors`]), as Asciidoctor reads them,
/// so one that only an attribute reference puts into the text is not among
/// them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CatalogedAnchors {
    /// Every one Asciidoctor's scan of the source finds: a paragraph, and
    /// every content that is not one of the cases below.
    All,

    /// None at all, for a content Asciidoctor only converts:
    ///
    /// - a description-list term, whose leading anchor is registered by the
    ///   term's own rule before this function runs (see
    ///   `SubstitutionGroup::apply_to_description_list_term`);
    /// - a section title, a block title, a single-quoted block attribute value,
    ///   an attribute entry's value, docinfo, the revision line, or a text
    ///   `Parser::apply_substitutions` is given, none of which Asciidoctor
    ///   scans for an anchor at all (see
    ///   `SubstitutionGroup::apply_without_ids`);
    /// - a paragraph that a style makes into a block of its own (`[quote]`,
    ///   `[sidebar]`, `[NOTE]`, `[listing]`, …), which Asciidoctor builds with
    ///   `build_block` rather than as a paragraph;
    /// - a literal paragraph, read from indented lines, and a paragraph read
    ///   from indented lines inside a description list, which Asciidoctor reads
    ///   as a literal paragraph that it turns into a normal one;
    /// - the text of a delimited verbatim block (listing, literal, passthrough,
    ///   verse), whose anchors only a `subs` attribute adding `macros` renders;
    /// - the `-- Who` line of a quoted paragraph or a Markdown quote, which
    ///   Asciidoctor takes off the paragraph's lines before it catalogs them.
    /// - the text of a cell in a table of a delimiter-separated format (`csv`,
    ///   `tsv`, `dsv`), where Asciidoctor catalogs no anchor, and the text of a
    ///   header cell in the default `psv` format until the rest of its table
    ///   has been read (see [`Leading`](Self::Leading)).
    Nothing,

    /// A list item's own text, read from the line with its marker and any
    /// lines below that are not attached by a list continuation.
    ListItemText {
        /// Whether an inline anchor that leads the text is registered.
        /// Asciidoctor registers one at the start of an outline, ordered or
        /// callout list item, but not of a checklist item (whose text starts
        /// with its checkbox), of a bibliography entry (whose text it reads
        /// only for a bibliography anchor), or of a description-list item's
        /// text.
        leading: bool,

        /// Whether the lines below the first are registered like a
        /// paragraph's. They are unless the first of them is indented:
        /// Asciidoctor then reads them as a literal paragraph, like
        /// [`Nothing`](Self::Nothing)'s indented lines.
        below_first_line: bool,
    },

    /// Only an inline anchor that leads the content, spelled `[[id]]` or
    /// `[[id,reftext]]` (see [`leading_anchor`]): the text of a table cell in
    /// the default `psv` format, which Asciidoctor scans only for that
    /// (`Table::Cell#catalog_inline_anchor`).
    ///
    /// Asciidoctor catalogs that one anchor whatever the cell's style, header
    /// cells included, but no other anchor in the cell, on its first line or
    /// any line below. An `anchor:id[]` macro and an anchor after other text
    /// are rendered but not cataloged. (A `literal` cell is not scanned for
    /// anchors at all, and an `asciidoc` cell is a nested document, whose
    /// paragraphs catalog their own.)
    ///
    /// Asciidoctor catalogs a header cell's anchor only once it has read the
    /// rest of the table, so the table's header cells take
    /// [`Nothing`](Self::Nothing) and have their leading anchor registered
    /// afterwards, from their source text (`blocks::table`).
    ///
    /// The cell's text must start with the anchor. Asciidoctor finds it with
    /// Ruby's `^`, which matches at the start of any line, once the text
    /// starts with `[[`; so where the first line starts with `[[` but no
    /// anchor (`[[ x`), an anchor that starts a later line is cataloged in its
    /// place. That is an accident of the pattern, not a rule of the cell, and
    /// this crate does not copy it.
    Leading,
}

/// One inline anchor a content's source text catalogs, as Asciidoctor's scan
/// reads it: the id, and the reference text exactly as written.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CatalogedAnchor {
    /// The anchor's id.
    pub(crate) id: String,

    /// The reference text as written, before any substitution.
    reftext: Option<String>,

    /// Which pattern found the anchor, which decides how its reference text
    /// is substituted.
    form: AnchorForm,
}

/// Which of Asciidoctor's patterns found a [`CatalogedAnchor`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AnchorForm {
    /// `[[id,reftext]]`, found by [`INLINE_ANCHOR_SCAN`].
    Shorthand,

    /// `anchor:id[reftext]`, found by [`INLINE_ANCHOR_SCAN`].
    Macro,

    /// `[[id,reftext]]` at the start of a list item, term or cell, found by
    /// [`LEADING_INLINE_ANCHOR`].
    Leading,
}

impl CatalogedAnchor {
    /// The reference text this anchor is registered with, or `None` (the
    /// outer one) when it is not registered at all.
    ///
    /// Asciidoctor stores the reference text as written, with only its
    /// attribute references substituted (and, for the macro form, an escaped
    /// `\]` unescaped), and applies the reference-text substitutions —
    /// special characters, quotes and replacements — when a cross-reference
    /// shows it. The catalog here holds what a cross-reference shows, so both
    /// happen now. Nothing else is applied: a macro or a passthrough written
    /// in the reference text stays as written (`[[x,see image:t.png[T] y]]`
    /// shows `see image:t.png[T] y`, `[[x,+a+]]` shows `+a+`).
    ///
    /// The forms differ where `catalog_inline_anchors` and
    /// `catalog_inline_anchor` do. A shorthand whose reference text
    /// substitutes to nothing (`[[x,{empty}]]`) is skipped, so `<<x>>` is a
    /// possible invalid reference; a macro's becomes no reference text; a
    /// leading anchor's stays empty.
    ///
    /// Substituting the attribute references reports a missing one as the
    /// content's own substitutions do, at `source`. So, as in Asciidoctor, an
    /// anchor in a paragraph's text reports it twice — once here and once
    /// where the paragraph is substituted.
    pub(crate) fn registered_reftext(
        &self,
        parser: &Parser,
        source: Span<'_>,
    ) -> Option<Option<String>> {
        let Some(raw) = self.reftext.as_deref() else {
            return Some(None);
        };

        let unescaped = match self.form {
            AnchorForm::Macro => raw.replace("\\]", "]"),
            AnchorForm::Shorthand | AnchorForm::Leading => raw.to_string(),
        };

        let substituted = if unescaped.contains('{') {
            substitute_attributes_reporting(&unescaped, parser, source)
        } else {
            unescaped
        };

        if substituted.is_empty() {
            match self.form {
                AnchorForm::Shorthand => return None,
                AnchorForm::Macro if !raw.contains(']') => return Some(None),
                AnchorForm::Macro | AnchorForm::Leading => {}
            }
        }

        Some(Some(apply_reftext_subs(&substituted, source, parser)))
    }

    /// The reference text this anchor is registered with when it was read from
    /// a text whose attribute references are already substituted: only the
    /// reference-text substitutions are left to apply (see
    /// [`registered_reftext`](Self::registered_reftext)). A description-list
    /// term is such a text, its references substituted in order as its marker
    /// was parsed.
    pub(crate) fn substituted_reftext(&self, parser: &Parser, source: Span<'_>) -> Option<String> {
        self.reftext
            .as_deref()
            .map(|reftext| apply_reftext_subs(reftext, source, parser))
    }
}

/// Substitutes the attribute references in `text`, recording any warning that
/// raises at `source`: `text` is a copy, whose own offsets are no position in
/// the document.
fn substitute_attributes_reporting(text: &str, parser: &Parser, source: Span<'_>) -> String {
    let before = parser.substitution_warnings_len();
    let substituted = substitute_attributes_in_reftext(Span::new(text), parser).to_string();

    for warning in parser.drain_substitution_warnings_since(before) {
        parser.record_substitution_warning(source, warning.warning);
    }

    substituted
}

/// The anchors `text` — a content's source text, before any substitution —
/// catalogs under `cataloged`, in source order, one entry per anchor (so an id
/// written twice appears twice).
///
/// `passthroughs` says whether the content's substitutions extract
/// passthroughs. Where they do, an anchor written inside one (`+[[x]]+`,
/// `pass:[ [[x]]]`, …) is not cataloged, since the passthrough renders it as
/// text. That is a deliberate divergence: Asciidoctor scans the raw lines
/// before it extracts passthroughs, so it catalogs an id that no element has
/// (see `tests::anchor_cataloging::deliberate_divergence`). Where they do not
/// (`[subs=-macros]`), the passthrough is text as well, and an anchor in it is
/// cataloged like any other, as in Asciidoctor.
pub(crate) fn cataloged_anchors(
    text: &str,
    cataloged: CatalogedAnchors,
    passthroughs: bool,
) -> Vec<CatalogedAnchor> {
    match cataloged {
        CatalogedAnchors::All => scanned_anchors(text, passthroughs),
        CatalogedAnchors::Nothing => vec![],
        CatalogedAnchors::Leading => leading_source_anchor(text).into_iter().collect(),
        CatalogedAnchors::ListItemText {
            leading,
            below_first_line,
        } => {
            let mut anchors = vec![];

            if leading {
                let first_line = text.split('\n').next().unwrap_or_default();
                anchors.extend(leading_source_anchor(first_line));
            }

            if below_first_line && let Some(line_feed) = text.find('\n') {
                // The whole text is scanned, so that a passthrough that runs
                // across the line break is still recognized, and only the
                // anchors below it are kept.
                anchors.extend(
                    scanned_anchor_matches(text, passthroughs)
                        .filter(|(start, _)| *start > line_feed)
                        .map(|(_, anchor)| anchor),
                );
            }

            anchors
        }
    }
}

/// Every anchor [`INLINE_ANCHOR_SCAN`] finds in `text`, leaving out one written
/// inside a passthrough when `passthroughs` is set (see [`cataloged_anchors`]).
fn scanned_anchors(text: &str, passthroughs: bool) -> Vec<CatalogedAnchor> {
    scanned_anchor_matches(text, passthroughs)
        .map(|(_, anchor)| anchor)
        .collect()
}

/// The anchors [`scanned_anchors`] finds, each with the byte offset in `text`
/// where its match starts.
fn scanned_anchor_matches(
    text: &str,
    passthroughs: bool,
) -> impl Iterator<Item = (usize, CatalogedAnchor)> {
    // A pre-check, which spares most contents the scan: the pattern starts
    // with a character class, which the regex engine cannot search for as
    // quickly as a literal.
    let spells_anchor = text.contains("[[") || text.contains("anchor:");

    // The scan runs on a copy with each passthrough blanked out, which has the
    // same byte offsets as `text`, and reads each anchor back from `text`. So
    // an anchor that only encloses a passthrough (`[[x,+a+]]`) keeps it in its
    // reference text, as written.
    let scanned = match (spells_anchor, passthroughs) {
        (false, _) => String::new(),
        (true, true) => masking_passthroughs(text),
        (true, false) => text.to_owned(),
    };

    let matches: Vec<_> = INLINE_ANCHOR_SCAN
        .captures_iter(&scanned)
        .map(|caps| {
            let (id, reftext, form) = match caps.get(1) {
                Some(id) => (id, caps.get(2), AnchorForm::Shorthand),

                // Group 3 always matches when group 1 does not; the
                // alternation admits no third form.
                #[allow(clippy::unwrap_used)]
                None => (caps.get(3).unwrap(), caps.get(4), AnchorForm::Macro),
            };

            let as_written =
                |m: regex::Match<'_>| text.get(m.range()).unwrap_or_default().to_owned();

            (
                id.start(),
                CatalogedAnchor {
                    id: as_written(id),
                    reftext: reftext.map(as_written),
                    form,
                },
            )
        })
        .collect();

    matches.into_iter()
}

/// `text` with every passthrough the inline build would extract from it
/// replaced, byte for byte, by `\x01` (line feeds kept), which no anchor
/// pattern takes as part of an anchor's spelling.
///
/// The passthroughs are found by the build's own passthrough and inline-STEM
/// steps, run on `text` alone with a parser of their own, so that what they
/// substitute or report while recognizing one is not the document's.
fn masking_passthroughs(text: &str) -> String {
    // A cheap gate: every passthrough form is spelled with one of these.
    if !text.contains(['+', '$'])
        && !text.contains("pass:")
        && !text.contains("stem:")
        && !text.contains("math:")
    {
        return text.to_owned();
    }

    let span = Span::new(text);
    let parser = Parser::default();
    let seeded = vec![InlineNode::Text {
        value: CowStr::from(text),
        location: span,
    }];

    let nodes = apply_stem(apply_passthroughs(seeded, span, &parser), span, &parser);

    let masked: Vec<std::ops::Range<usize>> = nodes
        .iter()
        .filter(|node| !matches!(node, InlineNode::Text { .. }))
        .map(|node| {
            let location = node.span();
            location.byte_offset()..location.byte_offset() + location.len()
        })
        .collect();

    text.char_indices()
        .flat_map(|(at, c)| {
            let blank = c != '\n' && masked.iter().any(|range| range.contains(&at));
            let (c, count) = if blank {
                ('\x01', c.len_utf8())
            } else {
                (c, 1)
            };
            std::iter::repeat_n(c, count)
        })
        .collect()
}

/// The anchor [`LEADING_INLINE_ANCHOR`] finds at the start of `text`, as
/// `catalog_inline_anchor`'s callers find it.
pub(crate) fn leading_source_anchor(text: &str) -> Option<CatalogedAnchor> {
    let caps = LEADING_INLINE_ANCHOR.captures(text)?;

    // Group 1 always participates in a match.
    #[allow(clippy::unwrap_used)]
    let id = caps.get(1).unwrap();

    Some(CatalogedAnchor {
        id: id.as_str().to_string(),
        reftext: caps.get(2).map(|reftext| reftext.as_str().to_string()),
        form: AnchorForm::Leading,
    })
}

/// Performs the recognition side effect a **bibliography** anchor needs: it
/// registers the entry's id under [`RefType::Bibliography`], with the bracketed
/// label the node carries as its `reftext` (so a cross-reference to the entry
/// renders identically to the label shown in the flow), and raises the same
/// duplicate-id warning against the whole content's `source` span when the id
/// is already taken.
///
/// Kept separate from [`register_cataloged_anchors`] — and read from the tree
/// rather than the source — because the bibliography-anchor pass runs
/// **first**, ahead of every other macro family, and
/// [`apply_macro_side_effects`](super::apply_macro_side_effects) must preserve
/// that order: a duplicate-id warning from a bibliography anchor precedes an
/// image's dangerous-link-scheme warning in the one shared warnings list, the
/// same ordering concern that function's own doc comment already records for
/// image-before-anchor.
///
/// The pattern is `^`-anchored, so a bibliography anchor is always the
/// content's *first* node and is never nested inside a container — hence no
/// recursion here (and none needed for the bracketed label either: it stays in
/// the flow as ordinary sibling nodes, see [`biblio_anchor_level`]).
///
/// As with every recognition side effect in this module, this now runs on the
/// real parse path — see
/// [`apply_macro_side_effects`](super::apply_macro_side_effects). It is also
/// exercised directly by this module's own
/// tests, against their own [`Parser`].
pub(crate) fn apply_biblio_side_effects(
    nodes: &[InlineNode<'_>],
    parser: &Parser,
    source: Span<'_>,
) {
    let Some(InlineNode::Anchor(anchor)) = nodes.first() else {
        return;
    };

    if !anchor.is_bibliography {
        return;
    }

    if parser
        .register_ref(
            &anchor.id,
            biblio_reftext_string(anchor),
            RefType::Bibliography,
        )
        .is_err()
    {
        parser.record_substitution_warning(
            source,
            WarningKind::DuplicateId {
                id: anchor.id.to_string(),
            },
        );
    }
}

/// The bracketed label a bibliography [`Anchor`] node's `reftext` carries, as
/// the **string** [`register_ref`](Parser::register_ref) takes.
///
/// [`biblio_anchor_level`] always builds that reference text as one
/// [`Text`](InlineNode::Text) run holding the already-substituted label, so
/// its value is registered as it stands.
fn biblio_reftext_string<'a>(anchor: &'a Anchor<'_>) -> Option<&'a str> {
    anchor.reftext.as_deref().and_then(single_text_value)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use super::super::super::test_support::{
        assert_styled, assert_text, build_src, fold_html, golden_macros, golden_macros_with,
        golden_passthroughs_with,
    };
    use crate::{
        Parser, Span,
        content::inline_builder::special_chars::Masked,
        inlines::{Anchor, InlineNode, SpanForm, StyleVariant},
        parser::HtmlInlineRenderer,
        strings::CowStr,
    };

    mod inline_anchor {
        use crate::tests::prelude::*;

        #[test]
        fn inline_ref_double_brackets() {
            let doc = Parser::default().parse("Here you can read about tigers.[[tigers]]");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "Here you can read about tigers.[[tigers]]",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: "Here you can read about tigers.<a id=\"tigers\"></a>",
                        },
                        source: Span {
                            data: "Here you can read about tigers.[[tigers]]",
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
                    },),],
                    source: Span {
                        data: "Here you can read about tigers.[[tigers]]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    warnings: &[],
                    source_map: SourceMap(&[]),
                    catalog: Catalog {
                        refs: HashMap::from([(
                            "tigers",
                            RefEntry {
                                id: "tigers",
                                reftext: None,
                                ref_type: crate::document::RefType::Anchor,
                            },
                        )]),
                        reftext_to_id: HashMap::new(),
                    },
                }
            );
        }

        #[test]
        fn duplicate_inline_anchor_records_warning() {
            let doc = Parser::default()
                .parse("[#in-use]\nA paragraph with an id.\n\nAnother paragraph\n[[in-use]]that uses an id\nwhich is already in use.\n");

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1);
            assert_eq!(
                warnings.first().unwrap().kind,
                WarningKind::DuplicateId {
                    id: "in-use".to_string()
                }
            );
        }

        #[test]
        fn inline_ref_macro() {
            let doc = Parser::default().parse("Here you can read about tigers.anchor:tigers[]");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "Here you can read about tigers.anchor:tigers[]",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: "Here you can read about tigers.<a id=\"tigers\"></a>",
                        },
                        source: Span {
                            data: "Here you can read about tigers.anchor:tigers[]",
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
                    },),],
                    source: Span {
                        data: "Here you can read about tigers.anchor:tigers[]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    warnings: &[],
                    source_map: SourceMap(&[]),
                    catalog: Catalog {
                        refs: HashMap::from([(
                            "tigers",
                            RefEntry {
                                id: "tigers",
                                reftext: None,
                                ref_type: crate::document::RefType::Anchor,
                            },
                        )]),
                        reftext_to_id: HashMap::new(),
                    },
                }
            );
        }

        #[test]
        fn inline_ref_with_reftext_double_brackets() {
            let doc = Parser::default().parse("Here you can read about tigers.[[tigers,Tigers]]");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "Here you can read about tigers.[[tigers,Tigers]]",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: "Here you can read about tigers.<a id=\"tigers\"></a>",
                        },
                        source: Span {
                            data: "Here you can read about tigers.[[tigers,Tigers]]",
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
                    },),],
                    source: Span {
                        data: "Here you can read about tigers.[[tigers,Tigers]]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    warnings: &[],
                    source_map: SourceMap(&[]),
                    catalog: Catalog {
                        refs: HashMap::from([(
                            "tigers",
                            RefEntry {
                                id: "tigers",
                                reftext: Some("Tigers"),
                                ref_type: crate::document::RefType::Anchor,
                            },
                        )]),
                        reftext_to_id: HashMap::from([("Tigers", "tigers")]),
                    },
                }
            );
        }

        #[test]
        fn inline_ref_with_reftext_macro() {
            let doc =
                Parser::default().parse("Here you can read about tigers.anchor:tigers[Tigers]");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "Here you can read about tigers.anchor:tigers[Tigers]",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: "Here you can read about tigers.<a id=\"tigers\"></a>",
                        },
                        source: Span {
                            data: "Here you can read about tigers.anchor:tigers[Tigers]",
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
                    },),],
                    source: Span {
                        data: "Here you can read about tigers.anchor:tigers[Tigers]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    warnings: &[],
                    source_map: SourceMap(&[]),
                    catalog: Catalog {
                        refs: HashMap::from([(
                            "tigers",
                            RefEntry {
                                id: "tigers",
                                reftext: Some("Tigers"),
                                ref_type: crate::document::RefType::Anchor,
                            },
                        )]),
                        reftext_to_id: HashMap::from([("Tigers", "tigers")]),
                    },
                }
            );
        }

        #[test]
        fn mixed_inline_anchor_macro_and_anchor_shorthand_with_empty_reftext() {
            // All five render as anchors, but only `one`, `three` and `five`
            // are cataloged: Asciidoctor's scan consumes the `]` in front of
            // each shorthand, so `[[two]]` and `[[four]]` go unseen. With
            // `<<two>>` and `<<four>>` after it, Asciidoctor 2.0.26 logs
            // `possible invalid reference` for those two only.
            let doc =
                Parser::default().parse("anchor:one[][[two]]anchor:three[][[four]]anchor:five[]");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "anchor:one[][[two]]anchor:three[][[four]]anchor:five[]",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: r#"<a id="one"></a><a id="two"></a><a id="three"></a><a id="four"></a><a id="five"></a>"#,
                        },
                        source: Span {
                            data: "anchor:one[][[two]]anchor:three[][[four]]anchor:five[]",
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
                    },),],
                    source: Span {
                        data: "anchor:one[][[two]]anchor:three[][[four]]anchor:five[]",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    warnings: &[],
                    source_map: SourceMap(&[]),
                    catalog: Catalog {
                        refs: HashMap::from([
                            (
                                "one",
                                RefEntry {
                                    id: "one",
                                    reftext: None,
                                    ref_type: crate::document::RefType::Anchor,
                                },
                            ),
                            (
                                "three",
                                RefEntry {
                                    id: "three",
                                    reftext: None,
                                    ref_type: crate::document::RefType::Anchor,
                                },
                            ),
                            (
                                "five",
                                RefEntry {
                                    id: "five",
                                    reftext: None,
                                    ref_type: crate::document::RefType::Anchor,
                                },
                            ),
                        ]),
                        reftext_to_id: HashMap::new(),
                    },
                }
            );
        }

        #[test]
        fn inline_ref_can_start_with_colon() {
            let doc = Parser::default().parse("[[:idname]] text");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "[[:idname]] text",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: "<a id=\":idname\"></a> text",
                        },
                        source: Span {
                            data: "[[:idname]] text",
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
                    },),],
                    source: Span {
                        data: "[[:idname]] text",
                        line: 1,
                        col: 1,
                        offset: 0,
                    },
                    warnings: &[],
                    source_map: SourceMap(&[]),
                    catalog: Catalog {
                        refs: HashMap::from([(
                            ":idname",
                            RefEntry {
                                id: ":idname",
                                reftext: None,
                                ref_type: crate::document::RefType::Anchor,
                            },
                        )]),
                        reftext_to_id: HashMap::new(),
                    },
                }
            );
        }

        #[test]
        fn inline_ref_cannot_start_with_digit() {
            let doc = Parser::default().parse("[[1-install]] text");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "[[1-install]] text",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: "[[1-install]] text",
                        },
                        source: Span {
                            data: "[[1-install]] text",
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
                    },),],
                    source: Span {
                        data: "[[1-install]] text",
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
        fn escaped_inline_ref_square_brackets() {
            let doc = Parser::default().parse("Here you can read about tigers.\\[[tigers]]");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "Here you can read about tigers.\\[[tigers]]",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: "Here you can read about tigers.[[tigers]]",
                        },
                        source: Span {
                            data: "Here you can read about tigers.\\[[tigers]]",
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
                    },),],
                    source: Span {
                        data: "Here you can read about tigers.\\[[tigers]]",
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
        fn escaped_inline_ref_macro() {
            let doc = Parser::default().parse("Here you can read about tigers.\\anchor:tigers[]");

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
                    blocks: &[Block::Simple(SimpleBlock {
                        content: Content {
                            original: Span {
                                data: "Here you can read about tigers.\\anchor:tigers[]",
                                line: 1,
                                col: 1,
                                offset: 0,
                            },
                            rendered: "Here you can read about tigers.anchor:tigers[]",
                        },
                        source: Span {
                            data: "Here you can read about tigers.\\anchor:tigers[]",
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
                    },),],
                    source: Span {
                        data: "Here you can read about tigers.\\anchor:tigers[]",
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
    }

    mod bibliography_anchor {
        #![allow(clippy::indexing_slicing)]

        use crate::tests::prelude::*;

        #[test]
        fn recognized_only_when_it_prefixes_the_entry() {
            // A `[[[id]]]` that does not prefix the entry is not a bibliography
            // anchor: it falls through to the regular inline-anchor pass
            // (matching Asciidoctor), rendering as `[<a
            // id="mid"></a>]` rather than the bibliography form `<a
            // id="mid"></a>[mid]`.
            let doc = Parser::default().parse("[bibliography]\n* Smith. See [[[mid]]] inline.\n");

            let rendered = &rendered_paragraphs(&doc)[0];
            assert!(
                rendered.contains("[<a id=\"mid\"></a>]"),
                "unexpected: {rendered}"
            );
            assert!(!rendered.contains("<a id=\"mid\"></a>[mid]"));

            // The inner `[[mid]]` is preceded by a `[`, so — like Asciidoctor's
            // inline-anchor scan (`InlineAnchorScanRx`) — the id is rendered
            // but not registered in the catalog, neither as a
            // bibliography anchor nor as a normal one. See #769.
            assert!(doc.catalog().entry("mid").is_none());
        }

        #[test]
        fn leading_backslash_is_not_a_bibliography_escape() {
            // A leading backslash does not escape a bibliography anchor (the
            // only documented escape is `[\[[id]]]`). `\[[[id]]]`
            // does not begin with `[[[`, so it is not a
            // bibliography anchor; the backslash stays literal and
            // the inner `[[id]]` becomes a normal inline anchor,
            // matching Asciidoctor's `\[<a id="x"></a>]`.
            let doc = Parser::default().parse("[bibliography]\n* \\[[[x]]] Leading backslash.\n");

            let rendered = &rendered_paragraphs(&doc)[0];
            assert!(
                rendered.starts_with("\\[<a id=\"x\"></a>]"),
                "unexpected: {rendered}"
            );
        }

        #[test]
        fn explicit_style_applies_to_an_ordered_list() {
            // An explicit `[bibliography]` attribute applies to any list type,
            // so an ordered list's entries are recognized as
            // bibliography anchors, matching Asciidoctor (`<div
            // class="olist bibliography">`).
            let doc = Parser::default().parse("[bibliography]\n. [[[ord]]] Ordered entry.\n");

            assert_css(&doc, ".olist.bibliography", 1);
            assert!(rendered_paragraphs(&doc)[0].starts_with("<a id=\"ord\"></a>[ord] "));
        }

        #[test]
        fn section_style_does_not_apply_to_an_ordered_list() {
            // The style inherited from a `bibliography` section applies only to
            // unordered lists, so an ordered list in that section is not a
            // bibliography list; its leading `[[[id]]]` is a regular inline
            // anchor.
            let doc = Parser::default()
                .parse("[bibliography]\n== References\n\n. [[[ord]]] Ordered entry.\n");

            assert_css(&doc, ".bibliography", 0);
            assert!(rendered_paragraphs(&doc)[0].starts_with("[<a id=\"ord\"></a>] "));
        }
    }

    /// Asserts that `node` is an [`Anchor`](InlineNode::Anchor), returning it.
    fn assert_anchor<'a, 'src>(node: &'a InlineNode<'src>) -> &'a Anchor<'src> {
        match node {
            InlineNode::Anchor(anchor) => anchor,

            other => panic!("expected an Anchor, got {other:?}"),
        }
    }

    #[test]
    fn fold_matches_the_string_pipeline_through_anchors() {
        // For each fixture, folding the single-pass tree (all five steps)
        // reproduces the frozen recording byte-for-byte. This is the
        // differential corpus that pins inline-anchor behavior. An anchor
        // renders from its id alone, so every fixture is
        // recognized (there is no deferred-output boundary for anchors); the
        // reference-text cases additionally exercise the node's `reftext`
        // population, which does not affect the flow.
        let fixtures = [
            // No anchor despite bracket/colon characters.
            "plain text without an anchor",
            "a lone [ bracket and a colon : apart",
            "an anchor without brackets anchor:foo stays literal",
            // Shorthand: bare id, and with a reference text.
            "[[install]]",
            "[[install,Installation]]",
            "[[sect-one,Section One]]",
            // Macro form: empty brackets, and with a reference text.
            "anchor:install[]",
            "anchor:install[Installation]",
            // Id character classes: `_`, `:`, `-`, `.`, digits.
            "[[_foo]]",
            "[[:bar]]",
            "[[a-b.c:d]]",
            "[[sect_1]]",
            "anchor:a.b-c:d[]",
            // A reference text with trailing whitespace (trimmed, matching
            // Asciidoctor) and an escaped `]` (unescaped by the macro form).
            "[[install, Installation ]]",
            "anchor:foo[a\\]b]",
            // A shorthand whose reference text is whitespace only trims to
            // empty: the node carries no reference text, exactly as the bare
            // form.
            "[[install, ]]",
            // Embedded in surrounding flow, and next to other constructs.
            "See [[here]] for details.",
            "text anchor:x[X] more",
            "*bold* then [[x]] and _em_",
            "a copyright (C) then [[x]]",
            "[[a]] and [[b]] and anchor:c[C]",
            // Escapes: the anchor stays literal, minus the backslash.
            "\\[[install]]",
            "\\[[install,Installation]]",
            "\\anchor:install[]",
            "\\anchor:foo[Ref]",
            // Recognized inside a rendered span.
            "*see [[x]]*",
            "_anchor:y[] in em_",
            // A reference text that is a rendered span or a special: the anchor
            // is still recognized (its id alone renders), and the reference
            // text — which never reaches the flow — is consumed with the match.
            "[[id,*bold*]]",
            "anchor:id[*bold*]",
            "[[id,A & B]]",
            // A triple-bracket `[[[id]]]` outside a bibliography list item is
            // not a bibliography anchor (that pass fires only inside such an
            // item); the inner `[[id]]` is a plain anchor with literal outer
            // brackets.
            "[[[id]]]",
        ];

        let renderer = HtmlInlineRenderer::new();

        for fixture in fixtures {
            let folded = fold_html(&build_src(Span::new(fixture)), &renderer);

            assert_eq!(
                folded,
                golden_macros(fixture),
                "fold diverged from the frozen recording for {fixture:?}"
            );
        }
    }

    #[test]
    fn an_anchor_shorthand_becomes_a_node() {
        let nodes = build_src(Span::new("[[install,Installation]]"));

        assert_eq!(nodes.len(), 1);
        let anchor = assert_anchor(&nodes[0]);

        // The id borrows from source (no allocation).
        assert!(anchor.id.is_borrowed());
        assert_eq!(anchor.id.as_ref(), "install");

        // Its location covers the whole anchor, the `[[` / `]]` included.
        assert_eq!(anchor.location.data(), "[[install,Installation]]");
        assert_eq!(anchor.location.line(), 1);
        assert_eq!(anchor.location.col(), 1);

        // The reference text is a single borrowed `Text` child located at its
        // source (`[[install,` is 10 characters, so it starts at column 11).
        let reftext = anchor.reftext.as_ref().unwrap();
        assert_eq!(reftext.len(), 1);
        assert_text(&reftext[0], "Installation", 1, 11);
    }

    #[test]
    fn an_anchor_macro_becomes_a_node() {
        let nodes = build_src(Span::new("anchor:install[Installation]"));

        let anchor = assert_anchor(&nodes[0]);
        assert!(anchor.id.is_borrowed());
        assert_eq!(anchor.id.as_ref(), "install");
        assert_eq!(anchor.location.data(), "anchor:install[Installation]");

        // `anchor:install[` is 15 characters, so the text starts at column 16.
        let reftext = anchor.reftext.as_ref().unwrap();
        assert_text(&reftext[0], "Installation", 1, 16);
    }

    #[test]
    fn a_bare_anchor_has_no_reftext() {
        // A shorthand without a `, reference text` and an empty-bracket macro
        // both leave `reftext` `None`.
        for source in ["[[install]]", "anchor:install[]"] {
            let nodes = build_src(Span::new(source));
            let anchor = assert_anchor(&nodes[0]);
            assert_eq!(anchor.id.as_ref(), "install");
            assert!(anchor.reftext.is_none(), "no reftext for {source:?}");
        }
    }

    #[test]
    fn an_anchor_shorthand_reftext_is_trimmed() {
        // A shorthand's trailing whitespace is stripped (`trim_end`; the
        // pattern's own optional space before `]]` takes one of them, as
        // Asciidoctor's does); leading spaces were already excluded by the
        // pattern's `, *`.
        let nodes = build_src(Span::new("[[install, Installation ]]"));

        let anchor = assert_anchor(&nodes[0]);
        let reftext = anchor.reftext.as_ref().unwrap();

        // `[[install, ` is 11 characters, so the trimmed text starts at column
        // 12.
        assert_text(&reftext[0], "Installation", 1, 12);
    }

    #[test]
    fn an_anchor_shorthand_allows_one_space_before_its_closing_brackets() {
        // Asciidoctor's `InlineAnchorRx` admits one optional space before the
        // `]]`, so `[[a ]]` is an anchor with the id `a`, not literal text.
        let source = "[[a ]]x";
        let nodes = build_src(Span::new(source));

        let anchor = assert_anchor(&nodes[0]);
        assert_eq!(anchor.id.as_ref(), "a");
        assert!(anchor.reftext.is_none());
        assert_eq!(anchor.location.data(), "[[a ]]");

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            r#"<a id="a"></a>x"#
        );

        // Only one: two spaces leave the shorthand literal, as they do in
        // Asciidoctor.
        let nodes = build_src(Span::new("[[a  ]]x"));
        assert!(
            nodes.iter().all(|n| !matches!(n, InlineNode::Anchor(_))),
            "{nodes:?}"
        );
    }

    #[test]
    fn an_anchor_shorthand_reftext_that_is_whitespace_only_has_no_reftext() {
        // A shorthand reference text that trims to empty (the pattern's `(.+?)`
        // matched only the whitespace `trim_end` strips)
        // leaves `reftext` `None`, the same shape as the bare `[[id]]` form —
        // and it still folds to the same `<a id="…"></a>`.
        let source = "[[install, ]]";
        let nodes = build_src(Span::new(source));

        let anchor = assert_anchor(&nodes[0]);
        assert_eq!(anchor.id.as_ref(), "install");
        assert!(
            anchor.reftext.is_none(),
            "a whitespace-only reftext trims away"
        );

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            golden_macros(source)
        );
    }

    #[test]
    fn an_anchor_macro_reftext_unescapes_a_bracket() {
        // A macro reference text unescapes `\]` into `]`, making the logical
        // text a synthesized (owned) value whose `location` still
        // covers the raw source it derives from.
        let nodes = build_src(Span::new("anchor:foo[a\\]b]"));

        let anchor = assert_anchor(&nodes[0]);
        let reftext = anchor.reftext.as_ref().unwrap();
        assert_eq!(reftext.len(), 1);

        match &reftext[0] {
            InlineNode::Text { value, location } => {
                assert_eq!(value.as_ref(), "a]b");
                assert!(
                    value.is_boxed(),
                    "an unescaped value is synthesized (owned), got {value:?}"
                );
                assert_eq!(location.data(), "a\\]b");
            }

            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn an_anchor_is_recognized_inside_a_span() {
        // An anchor can appear inside a rendered span; the transducer descends
        // into the span body and builds the node there.
        let nodes = build_src(Span::new("*see [[x]]*"));

        let children = assert_styled(&nodes[0], StyleVariant::Strong, SpanForm::Constrained);
        assert_eq!(children.len(), 2);
        assert_text(&children[0], "see ", 1, 2);

        let anchor = assert_anchor(&children[1]);
        assert_eq!(anchor.id.as_ref(), "x");
    }

    #[test]
    fn an_escaped_anchor_stays_literal() {
        // `\[[…]]` and `\anchor:…[…]` drop the backslash and keep the anchor as
        // literal text — no anchor node.
        for source in ["\\[[install]]", "\\anchor:install[Installation]"] {
            let nodes = build_src(Span::new(source));

            assert!(
                nodes.iter().all(|n| !matches!(n, InlineNode::Anchor(_))),
                "an escaped anchor must not produce an anchor node: {nodes:?}"
            );

            assert_eq!(
                fold_html(&nodes, &HtmlInlineRenderer::new()),
                golden_macros(source),
                "fold diverged for {source:?}"
            );
        }
    }

    #[test]
    fn a_cross_reference_shows_a_reference_text_enclosing_a_macro_as_written() {
        // A reference text enclosing an earlier-recognized construct is still
        // carried structurally on the node, and the tree folds to the rendered
        // string; but what a cross-reference shows comes from the source.
        // Driven through the real parse path, where the registration and the
        // resolution both happen.
        use crate::blocks::{FindBlocks, IsBlock};

        // The heading carries no content of its own, so the walk below also
        // reaches its `None` arm.
        let doc = crate::Parser::default().parse(concat!(
            "== A heading\n",
            "\n",
            "[[tgt,see image:t.png[T] there]]The target.\n",
            "\n",
            "Back to <<tgt>>.\n",
        ));

        let mut checked = 0;

        for block in doc.descendant_blocks() {
            let (Some(rendered), Some(inlines)) = (block.rendered_content(), block.inlines())
            else {
                continue;
            };

            assert_eq!(
                crate::content::inline_builder::fold_html(
                    inlines,
                    &HtmlInlineRenderer::new(),
                    &crate::Parser::default().render_context()
                ),
                rendered,
                "fold diverged from the rendered string for {inlines:?}"
            );

            checked += 1;
        }

        assert_eq!(checked, 2, "expected both paragraphs to carry a tree");

        // The catalog takes the reference text from the source, as
        // Asciidoctor's scan does, so the cross-reference shows the macro as
        // written: Asciidoctor 2.0.26 renders `<<tgt>>` here as
        // `see image:t.png[T] there`.
        assert_eq!(
            doc.catalog().entry("tgt").and_then(|e| e.reftext.clone()),
            Some("see image:t.png[T] there".to_string())
        );
    }

    #[test]
    fn an_anchor_reference_text_over_a_span_is_carried_structurally() {
        // A reference text enclosing a rendered span (`[[id,*bold*]]`) does not
        // reach the flow — the anchor's id alone renders, and the span is
        // consumed with the match — but it *is* what a cross-reference to this
        // anchor shows, so the node carries it: as the nodes the range covers,
        // since no string built at parse time can spell the span's markup.
        let source = "[[id,*bold*]]";
        let nodes = build_src(Span::new(source));

        assert_eq!(nodes.len(), 1);
        let anchor = assert_anchor(&nodes[0]);
        assert_eq!(anchor.id.as_ref(), "id");
        assert_eq!(anchor.location.data(), "[[id,*bold*]]");

        match anchor.reftext.as_deref() {
            Some([InlineNode::Styled(_)]) => {}

            other => panic!("expected a reference text of the span itself, got {other:?}"),
        }

        let folded = fold_html(&nodes, &HtmlInlineRenderer::new());
        assert_eq!(folded, golden_macros(source));

        // The consumed span does not render into the flow.
        assert!(!folded.contains("<strong>"), "folded: {folded}");
    }

    /// The frozen recording of `source`'s rendered output through the
    /// **attribute-references** step, run against `parser` — the six steps
    /// [`build`] runs, in order (special characters, quotes, attribute
    /// references, character replacements, macros, post replacement).
    /// Unlike [`golden_macros_with`], this exercises `AttributeReferences`
    /// too, so an attribute whose expanded value contains `[[id]]` is
    /// spliced in before `Macros` runs — the scenario the divergence test
    /// below needs.
    fn golden_attributes_with(source: &str, _parser: &Parser) -> String {
        crate::content::inline_builder::snapshot::recorded("anchors_attributes", source)
    }

    #[test]
    fn an_anchor_inside_an_expanded_attribute_value_is_now_recognized() {
        // An attribute reference whose resolved value happens to contain
        // `[[id]]` (the "a macro inside an expanded value" case,
        // reached here through an anchor's own id instead of a target/
        // attribute list). The value is spliced in during the
        // attribute-references step, then genuinely recognized as an anchor
        // once the macros step runs over the now-literal `[[custom-id]]`
        // text: [`text_slice`] recovers the id's exact text from the
        // synthesized run, so the fold matches the frozen recording
        // byte-for-byte. (Once this was a documented divergence — #1177 made
        // `build_anchor_node` defer here rather than build a wrongly-sourced
        // node.)
        use crate::parser::ModificationContext;

        let parser = Parser::default().with_intrinsic_attribute(
            "myattr",
            "[[custom-id]]",
            ModificationContext::Anywhere,
        );

        let source = "before {myattr} after";
        let nodes = build(Span::new(source), &parser, None);

        let anchor = nodes
            .iter()
            .find_map(|n| match n {
                InlineNode::Anchor(anchor) => Some(anchor),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected an Anchor node: {nodes:?}"));

        assert_eq!(anchor.id.as_ref(), "custom-id");
        // The id has no honest `'src` slice of its own (it comes from the
        // attribute's resolved value), so it is necessarily owned.
        assert!(anchor.id.is_boxed());

        let golden = golden_attributes_with(source, &parser);
        assert!(
            golden.contains(r##"id="custom-id""##),
            "golden fixture stopped recognizing the anchor: {golden:?}"
        );

        let folded = crate::content::inline_builder::fold_html(
            &nodes,
            &HtmlInlineRenderer::new(),
            &parser.render_context(),
        );

        assert_eq!(folded, golden, "fold diverged from the frozen recording");
    }

    #[test]
    fn an_anchor_is_recognized_when_the_whole_seed_is_synthesized() {
        // The same boundary as the test above, reached at the tree's root
        // instead of a nested splice: `build_from_value`'s synthesized-seed
        // path (the shape `Content::from_filtered_lines`
        // produces for a genuinely multi-line, filtered block) also recognizes
        // an anchor, mirroring `mod.rs`'s own
        // `a_macro_construct_is_recognized_when_the_whole_seed_is_synthesized`.
        use crate::content::inline_builder::build_from_value;

        let filtered = "see [[target]] here";
        let source = "  see [[target]] here";

        let parser = Parser::default();
        let nodes = build_from_value(
            CowStr::from(filtered.to_string()),
            Span::new(source),
            &parser,
            None,
        );

        let anchor = nodes
            .iter()
            .find_map(|n| match n {
                InlineNode::Anchor(anchor) => Some(anchor),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected an Anchor node: {nodes:?}"));

        assert_eq!(anchor.id.as_ref(), "target");

        let golden = golden_macros(filtered);
        assert!(
            golden.contains(r##"id="target""##),
            "golden fixture stopped recognizing the anchor: {golden:?}"
        );

        let folded = crate::content::inline_builder::fold_html(
            &nodes,
            &HtmlInlineRenderer::new(),
            &parser.render_context(),
        );
        assert_eq!(folded, golden, "fold diverged from the real pipeline");
    }

    #[test]
    fn an_anchors_reftext_inside_an_expanded_attribute_value_is_now_recognized() {
        // `build_anchor_reftext`'s own synthesized branch: the reference text
        // — not just the id — can come from a synthesized run too. Its
        // `location` falls back to the coarse enclosing span
        // rather than a sub-slice of it, since there is no honest source
        // position to slice for owned bytes; only the recovered `value` is
        // exact.
        use crate::parser::ModificationContext;

        let parser = Parser::default().with_intrinsic_attribute(
            "myattr",
            "[[custom-id,Custom Text]]",
            ModificationContext::Anywhere,
        );

        let source = "before {myattr} after";
        let nodes = build(Span::new(source), &parser, None);

        let anchor = nodes
            .iter()
            .find_map(|n| match n {
                InlineNode::Anchor(anchor) => Some(anchor),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected an Anchor node: {nodes:?}"));

        assert_eq!(anchor.id.as_ref(), "custom-id");

        let reftext = anchor.reftext.as_ref().unwrap();
        assert_eq!(reftext.len(), 1);
        match &reftext[0] {
            InlineNode::Text { value, .. } => {
                assert_eq!(value.as_ref(), "Custom Text");
                assert!(value.is_boxed());
            }
            other => panic!("expected Text, got {other:?}"),
        }

        let golden = golden_attributes_with(source, &parser);
        let folded = crate::content::inline_builder::fold_html(
            &nodes,
            &HtmlInlineRenderer::new(),
            &parser.render_context(),
        );
        assert_eq!(folded, golden, "fold diverged from the frozen recording");
    }

    // ---- `register_cataloged_anchors` -------

    use super::{
        CatalogedAnchors, cataloged_anchors, leading_source_anchor, register_cataloged_anchors,
        resolve_cataloged_anchors,
    };
    use crate::{content::inline_builder::build, document::RefType, warnings::WarningKind};

    /// Builds the single-pass tree for `source` against `parser` (unlike
    /// [`build_src`], which always uses its own fresh default parser).
    fn build_with<'src>(source: Span<'src>, parser: &Parser) -> Vec<InlineNode<'src>> {
        build(source, parser, None)
    }

    /// Registers what `source` catalogs under `cataloged` into `parser`.
    fn register(source: &str, parser: &Parser, cataloged: CatalogedAnchors) {
        let source = Span::new(source);
        register_cataloged_anchors(
            &resolve_cataloged_anchors(
                &cataloged_anchors(source.data(), cataloged, true),
                parser,
                source,
            ),
            parser,
            source,
        );
    }

    /// The reference text `parser`'s catalog entry for `id` holds once
    /// `source` is registered as a paragraph: the outer `None` when the id is
    /// not registered.
    fn paragraph_reftext(source: &str, parser: &Parser, id: &str) -> Option<Option<String>> {
        register(source, parser, CatalogedAnchors::All);
        parser
            .catalog()
            .entry(id)
            .map(|entry| entry.reftext.clone())
    }

    #[test]
    fn registers_an_anchor_id_in_the_catalog() {
        let parser = Parser::default();
        assert_eq!(
            paragraph_reftext("[[install]]", &parser, "install"),
            Some(None)
        );
    }

    #[test]
    fn registers_an_anchors_reftext() {
        let parser = Parser::default();
        assert_eq!(
            paragraph_reftext("[[install,Installation]]", &parser, "install"),
            Some(Some("Installation".to_string()))
        );
    }

    #[test]
    fn records_a_duplicate_id_warning_for_a_repeated_anchor() {
        let parser = Parser::default();

        let before = parser.substitution_warnings_len();
        register("[[a]] [[a]]", &parser, CatalogedAnchors::All);
        let warnings = parser.drain_substitution_warnings_since(before);

        // The first registration wins; the catalog holds one entry.
        assert_eq!(parser.catalog().ids().collect::<Vec<_>>(), ["a"]);

        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::DuplicateId {
                id: "a".to_string()
            }
        );
    }

    #[test]
    fn does_not_register_an_attributed_spans_id() {
        // `[#anchor]*bold*` assigns an id to the span via its attribute list,
        // which Asciidoctor renders and never catalogs.
        let source = "[#anchor]*bold*";
        let parser = Parser::default();
        let nodes = build_with(Span::new(source), &parser);

        assert!(matches!(
            nodes.as_slice(),
            [InlineNode::Styled(styled)] if styled.id.as_deref() == Some("anchor")
        ));

        register(source, &parser, CatalogedAnchors::All);
        assert_eq!(parser.catalog().ids().count(), 0);
    }

    #[test]
    fn an_attributed_spans_id_does_not_take_an_anchors() {
        // Neither a repeated span id nor an anchor that shares one is a
        // duplicate: the anchor is the id's one registration.
        let parser = Parser::default();

        let before = parser.substitution_warnings_len();
        register(
            "[#dup]*a* [#dup]*b* [[dup]]",
            &parser,
            CatalogedAnchors::All,
        );

        assert_eq!(parser.substitution_warnings_len(), before);
        assert_eq!(parser.catalog().ids().collect::<Vec<_>>(), ["dup"]);
    }

    #[test]
    fn does_not_register_the_inner_anchor_of_a_bibliography_style_triple_bracket() {
        // The `[[id]]` inside `[[[id]]]` is recognized as an `Anchor` node
        // (see the differential corpus above), but — outside a bibliography
        // list item — Asciidoctor renders it without cataloging its id: its
        // scan needs a character other than `[` before the `[[`.
        let parser = Parser::default();
        register("[[[id]]]", &parser, CatalogedAnchors::All);

        assert!(!parser.catalog().contains_id("id"));
    }

    #[test]
    fn an_anchor_spliced_in_from_an_attribute_value_is_not_registered() {
        // The anchor is in the tree, recognized from the attribute's value,
        // but not in the source, which is what Asciidoctor scans. That holds
        // for a `[[[id]]]` as much as for a plain anchor.
        use crate::parser::ModificationContext;

        for value in ["[[id,L]]", "[[[id]]]"] {
            let parser = Parser::default().with_intrinsic_attribute(
                "myattr",
                value,
                ModificationContext::Anywhere,
            );

            let source = "before {myattr} after";
            let nodes = build_with(Span::new(source), &parser);
            assert!(
                nodes.iter().any(|n| matches!(n, InlineNode::Anchor(_))),
                "{nodes:?}"
            );

            register(source, &parser, CatalogedAnchors::All);
            assert!(!parser.catalog().contains_id("id"), "{value:?}");
        }
    }

    /// The ids `source` registers under `cataloged`, in registration order.
    fn cataloged_ids(source: &str, cataloged: CatalogedAnchors) -> Vec<String> {
        let parser = Parser::default();
        register(source, &parser, cataloged);

        parser.catalog().ids().map(str::to_owned).collect()
    }

    const LIST_ITEM_TEXT: CatalogedAnchors = CatalogedAnchors::ListItemText {
        leading: true,
        below_first_line: true,
    };

    #[test]
    fn the_scan_finds_each_anchor_asciidoctors_scan_does() {
        // `e`, written directly after `d`, is not found; `f` is, since `e`
        // left the `]` before it unconsumed.
        assert_eq!(
            cataloged_ids(
                "[[a]] [[a2,Ref]] anchor:b[] anchor:c[x\\]y]\n[[d]][[e]]anchor:f[] [[g ]]",
                CatalogedAnchors::All
            ),
            ["a", "a2", "b", "c", "d", "f", "g"]
        );

        // An escaped anchor, of either spelling, and the inner `[[id]]` of a
        // `[[[id]]]` are not found; a macro may follow a `[`.
        assert_eq!(
            cataloged_ids(
                "\\[[a]] \\anchor:b[] [[[c]]] [anchor:d[]",
                CatalogedAnchors::All
            ),
            ["d"]
        );
    }

    #[test]
    fn the_scan_skips_an_anchor_written_inside_a_passthrough() {
        let sorted = |mut ids: Vec<String>| {
            ids.sort();
            ids
        };

        // Inside a passthrough of any form, the STEM macro's included, with
        // other text before it in the passthrough, of any width. An anchor that
        // only encloses one is still found.
        assert_eq!(
            sorted(cataloged_ids(
                "+é[[a]]+ [[b]] $$[[c]]$$ stem:[ [[d]]] pass:[ anchor:e[]] [[f,+g+]]",
                CatalogedAnchors::All
            )),
            ["b", "f"]
        );

        // A passthrough that runs across the end of a list item's first line
        // hides the anchor it holds below that line, and no other.
        assert_eq!(
            sorted(cataloged_ids("x +y\n[[a]] z+ [[b]]\n[[c]]", LIST_ITEM_TEXT)),
            ["b", "c"]
        );

        // Where the substitutions extract no passthrough, it is text, and the
        // anchor in it is found.
        let ids: Vec<String> = cataloged_anchors("+[[a]]+", CatalogedAnchors::All, false)
            .into_iter()
            .map(|anchor| anchor.id)
            .collect();
        assert_eq!(ids, ["a"]);
    }

    #[test]
    fn nothing_registers_no_id() {
        assert!(
            cataloged_ids(
                "[[a]] x [[b]] [#c]#y# anchor:d[]",
                CatalogedAnchors::Nothing
            )
            .is_empty()
        );
    }

    #[test]
    fn list_item_text_registers_only_the_leading_anchor_of_its_first_line() {
        assert_eq!(
            cataloged_ids("[[a]] x [[b]] [#c]#y# anchor:d[]", LIST_ITEM_TEXT),
            ["a"]
        );

        // The leading anchor is spelled as the shorthand: `anchor:a[]` is not
        // one, and neither is an anchor that does not begin the text.
        assert!(cataloged_ids("anchor:a[] x", LIST_ITEM_TEXT).is_empty());
        assert!(cataloged_ids("x [[a]]", LIST_ITEM_TEXT).is_empty());

        // Nor is one when the list item takes no leading anchor.
        assert!(
            cataloged_ids(
                "[[a]] x",
                CatalogedAnchors::ListItemText {
                    leading: false,
                    below_first_line: true,
                },
            )
            .is_empty()
        );
    }

    #[test]
    fn list_item_text_registers_every_anchor_below_its_first_line() {
        // The span's `d` is not among them, there or anywhere: as in
        // Asciidoctor 2.0.26, which catalogs `a`, `c` and `e` here and reports
        // `<<d>>` as a possible invalid reference.
        assert_eq!(
            cataloged_ids("[[a]] x [[b]]\ny [[c]] [#d]#z#\nanchor:e[]", LIST_ITEM_TEXT),
            ["a", "c", "e"]
        );

        // An anchor inside a span that runs onto the second line is on the
        // line it is on, not the line the span begins on.
        assert_eq!(
            cataloged_ids("x [#a]*b [[c]]\nd [[e]]*", LIST_ITEM_TEXT),
            ["e"]
        );

        // None of them when the lines below are not cataloged.
        assert_eq!(
            cataloged_ids(
                "[[a]] x\ny [[b]]",
                CatalogedAnchors::ListItemText {
                    leading: true,
                    below_first_line: false,
                },
            ),
            ["a"]
        );
    }

    #[test]
    fn leading_registers_only_the_anchor_that_leads_the_text() {
        assert_eq!(
            cataloged_ids("[[a]] x [[b]]\n[[c]]", CatalogedAnchors::Leading),
            ["a"]
        );
        assert!(cataloged_ids("x [[a]]", CatalogedAnchors::Leading).is_empty());
    }

    #[test]
    fn list_item_text_warns_only_for_a_duplicate_it_registers() {
        let parser = Parser::default();
        parser.register_ref("b", None, RefType::Anchor).unwrap();

        let before = parser.substitution_warnings_len();
        register("[[a]] x [[b]]\ny [[a]]", &parser, LIST_ITEM_TEXT);
        let warnings = parser.drain_substitution_warnings_since(before);

        // `b` is not registered, so it is no duplicate; the `a` below the first
        // line is.
        assert_eq!(
            warnings
                .iter()
                .map(|warning| warning.warning.clone())
                .collect::<Vec<_>>(),
            [WarningKind::DuplicateId {
                id: "a".to_string()
            }]
        );
    }

    #[test]
    fn of_two_anchors_with_one_id_the_one_the_scan_sees_registers() {
        // The scan consumes the `]` before `[[b,First]]`, so it never sees
        // that anchor, and registers the later one with its own reference
        // text: `<<b>>` renders `Second` in Asciidoctor 2.0.26, with no
        // duplicate-id warning. The same holds when the later one is on a
        // line of its own.
        for source in [
            "[[a]][[b,First]] [[b,Second]]",
            "[[a]][[b,First]]\nline [[b,Second]]",
        ] {
            let parser = Parser::default();

            let before = parser.substitution_warnings_len();
            let reftext = paragraph_reftext(source, &parser, "b");

            assert_eq!(parser.substitution_warnings_len(), before, "{source:?}");
            assert_eq!(reftext, Some(Some("Second".to_string())), "{source:?}");
        }
    }

    #[test]
    fn an_anchor_directly_after_another_is_not_cataloged() {
        // Asciidoctor's scan consumes the character in front of each anchor,
        // so in `[[a]][[b,B]]` the `]` the second anchor needs is already
        // taken: `<<b>>` renders `[b]` in Asciidoctor 2.0.26.
        assert_eq!(
            cataloged_ids("[[a]][[b,B]] x", CatalogedAnchors::All),
            ["a"]
        );
    }

    #[test]
    fn registers_ids_nested_inside_a_styled_span_and_a_footnote() {
        // The scan reads the source, so an anchor inside a span or a
        // footnote's text is one like any other.
        assert_eq!(
            cataloged_ids(
                "*see [[a]]* and footnote:[see [[b]]]",
                CatalogedAnchors::All
            ),
            ["a", "b"]
        );
    }

    #[test]
    fn registered_reference_texts_match_asciidoctor() {
        // `(text, how it is read, what Asciidoctor 2.0.26 shows for <<x>>)`,
        // from `asciidoctor -e` on the paragraph `para <text> y` (for the
        // leading form, the list item `* <text>`) followed by `see <<x>>`;
        // `None` where it renders `[x]`. Where one differs from what the
        // anchor's own node would render, the comment says so.
        let all = CatalogedAnchors::All;
        let leading = CatalogedAnchors::Leading;

        let cases: &[(&str, CatalogedAnchors, Option<&str>)] = &[
            (
                "[[x,*b* & <c>]]",
                all,
                Some("<strong>b</strong> &amp; &lt;c&gt;"),
            ),
            ("[[x,(C) it's]]", all, Some("&#169; it&#8217;s")),
            // No macro or passthrough is applied: the node renders `a` and
            // the image.
            ("[[x,+a+]]", all, Some("+a+")),
            (
                "[[x,see image:t.png[T] there]]",
                all,
                Some("see image:t.png[T] there"),
            ),
            // The pattern takes one space before the `]]`; a whitespace-only
            // reference text is kept. The node trims both.
            ("[[x,a  ]]", all, Some("a ")),
            ("[[x, ]]", all, Some(" ")),
            // A shorthand keeps an escaped bracket; the macro unescapes it.
            ("[[x,a\\]b]]", all, Some("a\\]b")),
            ("anchor:x[a\\]b]", all, Some("a]b")),
            ("anchor:x[]", all, None),
            // The leading form takes no space before the `]]`, so it keeps
            // every trailing space.
            ("[[x,LBL ]]item", leading, Some("LBL ")),
            ("[[x,LBL  ]]item", leading, Some("LBL  ")),
        ];

        for (text, cataloged, expected) in cases {
            let parser = Parser::default();
            register(text, &parser, *cataloged);

            assert_eq!(
                parser
                    .catalog()
                    .entry("x")
                    .map(|entry| entry.reftext.clone()),
                Some(expected.map(str::to_string)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_reference_text_takes_its_attribute_references() {
        // `(text, what Asciidoctor 2.0.26 shows for <<x>>)` with `:n: Nm` and
        // `:e:` (empty) set; the outer `None` where `x` is not registered at
        // all, so it renders `[x]` and logs `possible invalid reference: x`.
        use crate::parser::ModificationContext;

        let cases: &[(&str, Option<Option<&str>>)] = &[
            ("[[x,L {n}]]", Some(Some("L Nm"))),
            // A shorthand that substitutes to nothing is skipped; a macro's
            // has no reference text, unless it held an escaped bracket.
            ("[[x,{e}]]", None),
            ("anchor:x[{e}]", Some(None)),
            ("anchor:x[{e}\\]]", Some(Some("]"))),
            ("anchor:x[A\\]B {n}]", Some(Some("A]B Nm"))),
            // An undefined attribute is left as written.
            ("anchor:x[{undefined}]", Some(Some("{undefined}"))),
        ];

        for (text, expected) in cases {
            let parser = Parser::default()
                .with_intrinsic_attribute("n", "Nm", ModificationContext::Anywhere)
                .with_intrinsic_attribute("e", "", ModificationContext::Anywhere);

            assert_eq!(
                paragraph_reftext(text, &parser, "x"),
                expected.map(|reftext| reftext.map(str::to_string)),
                "{text:?}"
            );
        }

        // A leading anchor whose reference text substitutes to nothing is
        // still registered, with an empty one: `* [[x,{e}]]i` gives `<<x>>` no
        // text at all.
        let parser =
            Parser::default().with_intrinsic_attribute("e", "", ModificationContext::Anywhere);
        let text = "[[x,{e}]]i";
        register_cataloged_anchors(
            &resolve_cataloged_anchors(
                &leading_source_anchor(text).into_iter().collect::<Vec<_>>(),
                &parser,
                Span::new(text),
            ),
            &parser,
            Span::new(text),
        );
        assert_eq!(
            parser
                .catalog()
                .entry("x")
                .map(|entry| entry.reftext.clone()),
            Some(Some(String::new()))
        );
    }

    #[test]
    fn registers_the_recorded_ids_for_a_broad_fixture_set() {
        // Each expected set is **frozen at the last differentially-verified
        // parity**: while the crate's old string-rewriting implementation
        // existed, this test registered
        // each fixture through it on an independent parser and compared the
        // two catalogs, and the suite was green at the commit that deleted
        // it — so the literals below are that implementation's own answer,
        // recorded the same way every frozen corpus's bytes were.
        //
        // The two `[#id]` span fixtures are the exception. The implementation
        // registered a span's id, which Asciidoctor never does, so they now
        // expect nothing, and the set it recorded is kept beside each.
        let fixtures = [
            ("[[install]]", r#"["install"]"#),
            ("[[install,Installation]]", r#"["install"]"#),
            ("anchor:install[Installation]", r#"["install"]"#),
            // Recorded: `["free_the_world"]`.
            ("[#free_the_world]#free the world#", "[]"),
            // Recorded: `["a&amp;b"]`, the *escaped* id, since the attribute
            // list is parsed out of text the escaping step already ran over
            // (see [`quote_attributes`](crate::content::inline_builder::quotes)).
            ("[#a&b]#x#", "[]"),
            ("[[a]] [[a]]", r#"["a"]"#),
            ("[[[id]]]", "[]"),
            ("*see [[x]]* and footnote:[see [[y]]]", r#"["x", "y"]"#),
        ];

        for (fixture, expected) in fixtures {
            assert_eq!(
                format!("{:?}", cataloged_ids(fixture, CatalogedAnchors::All)),
                expected,
                "registered ids diverged for {fixture:?}"
            );
        }
    }

    // ---- the bibliography anchor (`[[[label]]]`) ------------------------

    use super::{apply_biblio_side_effects, biblio_anchor_level};

    /// A [`Parser`] flagged as substituting the principal text of a
    /// bibliography list item — the context `blocks::list_item` puts the parser
    /// in, and the only one in which either pipeline recognizes a bibliography
    /// anchor.
    fn biblio_parser() -> Parser {
        let parser = Parser::default();
        parser.in_bibliography_list_item.set(true);
        parser
    }

    #[test]
    fn fold_matches_the_string_pipeline_for_a_bibliography_anchor() {
        // The differential corpus pinning bibliography-anchor behavior: for
        // each fixture, folding the single-pass tree reproduces
        // the frozen recording byte-for-byte, with both run
        // against a parser flagged as being inside a bibliography list item.
        let fixtures = [
            // Both spellings, alone and prefixing a real entry.
            "[[[gof]]]",
            "[[[gof]]] Gamma, Erich et al. _Design Patterns_.",
            "[[[gof,GoF]]] Gamma, Erich et al. _Design Patterns_.",
            "[[[gof, GoF]]] leading space after the comma is dropped",
            // Label character classes (the pattern admits digits, but never a
            // leading one).
            "[[[_gof]]] leading underscore",
            "[[[:gof]]] leading colon",
            "[[[gof-2.a:b]]] punctuation in the label",
            "[[[gof1995]]] digits after the first character",
            // A label that must *not* be recognized: it starts with a digit,
            // so the entry keeps its literal brackets (and the inner `[[…]]`
            // falls through to the ordinary anchor pass, which renders it
            // without cataloging its id).
            "[[[1984]]] Orwell, George.",
            // Not at the start of the entry: the `^`-anchored pass declines it,
            // exactly as Asciidoctor does.
            "See [[[mid]]] inline.",
            // A backslash is not an escape here — `\\[[[x]]]` does not begin
            // with `[[[`, so it is not a bibliography anchor at all.
            "\\[[[gof]]] Gamma.",
            // An xreftext carrying flow constructs of its own: the label stays
            // in the flow, so every later family sees it as ordinary flow
            // text.
            "[[[gof,see https://example.org]]] auto-linked inside the label",
            "[[[gof,see link:x.html[X]]]] a link macro inside the label",
            // A label carrying an escaped special: a `CharRef::Special` piece
            // contributes its canonical entity to this level's match string, so
            // the label is reconstructed — and registered — in the same
            // already-substituted form Asciidoctor captures.
            "[[[gof,A & B]]] an escaped special inside the label",
            // Constructs after the entry's anchor.
            "[[[gof]]] *bold* and _em_ and https://example.org",
            "[[[gof]]] an inline [[mid]] anchor later in the entry",
        ];

        let parser = biblio_parser();
        let renderer = HtmlInlineRenderer::new();

        for fixture in fixtures {
            let folded = crate::content::inline_builder::fold_html(
                &build_with(Span::new(fixture), &parser),
                &renderer,
                &parser.render_context(),
            );

            assert_eq!(
                folded,
                golden_macros_with(fixture, &parser),
                "fold diverged from the frozen recording for {fixture:?}"
            );
        }
    }

    #[test]
    fn a_bibliography_anchor_becomes_a_node_followed_by_its_bracketed_label() {
        let parser = biblio_parser();
        let source = "[[[gof,GoF]]] Gamma.";
        let nodes = build_with(Span::new(source), &parser);

        let anchor = assert_anchor(&nodes[0]);
        assert!(anchor.is_bibliography);

        // The id borrows from source (no allocation).
        assert!(anchor.id.is_borrowed());
        assert_eq!(anchor.id.as_ref(), "gof");

        // Its location covers the whole anchor, the triple brackets included.
        assert_eq!(anchor.location.data(), "[[[gof,GoF]]]");
        assert_eq!(anchor.location.line(), 1);
        assert_eq!(anchor.location.col(), 1);

        // The node's own reference text is the *bracketed* label — what the
        // entry is registered with, and what a cross-reference to it displays.
        let reftext = anchor.reftext.as_ref().unwrap();
        assert_eq!(reftext.len(), 1);
        match &reftext[0] {
            InlineNode::Text { value, .. } => assert_eq!(value.as_ref(), "[GoF]"),
            other => panic!("expected Text, got {other:?}"),
        }

        // The same bracketed label is *also* in the flow, as the sibling nodes
        // that follow — each sliced from the match's own source characters (the
        // outer `[` at column 1, the label, and the outer `]` at column 13).
        assert_text(&nodes[1], "[", 1, 1);
        assert_text(&nodes[2], "GoF", 1, 8);
        assert_text(&nodes[3], "]", 1, 13);
        assert_text(&nodes[4], " Gamma.", 1, 14);
        assert_eq!(nodes.len(), 5);
    }

    #[test]
    fn a_bibliography_anchor_with_no_xreftext_shows_its_label() {
        let parser = biblio_parser();
        let source = "[[[gof]]]";
        let nodes = build_with(Span::new(source), &parser);

        let anchor = assert_anchor(&nodes[0]);
        assert!(anchor.is_bibliography);

        match &anchor.reftext.as_ref().unwrap()[0] {
            InlineNode::Text { value, .. } => assert_eq!(value.as_ref(), "[gof]"),
            other => panic!("expected Text, got {other:?}"),
        }

        assert_text(&nodes[1], "[", 1, 1);
        assert_text(&nodes[2], "gof", 1, 4);
        assert_text(&nodes[3], "]", 1, 9);
        assert_eq!(nodes.len(), 4);
    }

    #[test]
    fn a_bibliography_anchor_is_recognized_only_inside_a_bibliography_list_item() {
        // The same source, built against a parser that is *not* flagged: the
        // triple bracket falls through to the ordinary inline-anchor pass,
        // whose node carries no bibliography flag (and whose id the
        // side-effect pass deliberately does not catalog — see
        // `does_not_register_the_inner_anchor_of_a_bibliography_style_triple_bracket`).
        let nodes = build_src(Span::new("[[[gof]]]"));

        let anchor = nodes
            .iter()
            .find_map(|n| match n {
                InlineNode::Anchor(anchor) => Some(anchor),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected an Anchor node: {nodes:?}"));

        assert!(!anchor.is_bibliography);
    }

    #[test]
    fn a_bibliography_anchor_inside_a_synthesized_run_is_recognized() {
        // A whole bibliography anchor supplied by an attribute reference: its
        // id and label have no `'src` slice of their own, but — as with the
        // ordinary anchor family's id — `text_slice` recovers their exact text,
        // so the anchor is recognized (its `location` taking the coarse
        // fallback span), and the fold matches the frozen recording.
        use crate::parser::ModificationContext;

        let parser = biblio_parser().with_intrinsic_attribute(
            "entry",
            "[[[gof,GoF]]]",
            ModificationContext::Anywhere,
        );

        let source = "{entry} Gamma.";
        let nodes = build_with(Span::new(source), &parser);

        let anchor = assert_anchor(&nodes[0]);
        assert!(anchor.is_bibliography);
        assert_eq!(anchor.id.as_ref(), "gof");
        assert!(anchor.id.is_boxed(), "id is synthesized");

        let folded = crate::content::inline_builder::fold_html(
            &nodes,
            &HtmlInlineRenderer::new(),
            &parser.render_context(),
        );

        assert_eq!(folded, golden_attributes_with(source, &parser));
    }

    #[test]
    fn a_bibliography_label_crossing_a_character_replacement_is_recognized() {
        // A label crossing a *typographic replacement* — a `(C)` the
        // replacements step turned into a copyright sign, a smart apostrophe —
        // is recognized, because `build_match_string` gives such a leaf the
        // entity the built-in backend renders it as (`&#169;`, `&#8217;`);
        // `text_slice` therefore recovers exactly the
        // already-substituted label that gets registered and shown.
        // (Once a documented divergence — a replacement was one opaque
        // placeholder, like a rendered span — before the "third recoverable
        // piece" work lifted it for every family at once.)
        let parser = biblio_parser();

        for (source, id, label) in [
            ("[[[gof,(C) 1995]]] Gamma.", "gof", "&#169; 1995"),
            ("[[[oreilly,O'Reilly]]] Hunt.", "oreilly", "O&#8217;Reilly"),
        ] {
            let nodes = build_with(Span::new(source), &parser);

            let anchor = assert_anchor(&nodes[0]);
            assert!(anchor.is_bibliography);
            assert_eq!(anchor.id.as_ref(), id);

            let folded = crate::content::inline_builder::fold_html(
                &nodes,
                &HtmlInlineRenderer::new(),
                &parser.render_context(),
            );

            assert_eq!(folded, golden_passthroughs_with(source, &parser));

            // The registered reference text is the already-substituted label.
            let side_effect_parser = biblio_parser();
            apply_biblio_side_effects(&nodes, &side_effect_parser, Span::new(source));

            let catalog = side_effect_parser.catalog();
            let entry = catalog.entry(id).unwrap();
            assert_eq!(
                entry.reftext.as_deref(),
                Some(format!("[{label}]").as_str())
            );
        }
    }

    #[test]
    fn a_bibliography_label_over_an_opaque_piece_is_recognized() {
        // The label is shown as rendered, and registered as written with the
        // reference text substitutions applied. The registered texts are the
        // ones Asciidoctor 2.0.26 shows in a cross-reference, except that it
        // leaves an attribute reference (`{a}`) unresolved there.
        let parser = biblio_parser().with_intrinsic_attribute(
            "a",
            "AT",
            crate::parser::ModificationContext::Anywhere,
        );
        parser.in_bibliography_list_item.set(true);

        for (source, shown, registered) in [
            (
                "[[[it,_Italic_ Ref]]] C.",
                "<a id=\"it\"></a>[<em>Italic</em> Ref] C.",
                "[<em>Italic</em> Ref]",
            ),
            (
                "[[[gof,+++<b>GoF</b>+++]]] Gamma.",
                "<a id=\"gof\"></a>[<b>GoF</b>] Gamma.",
                "[+++&lt;b&gt;GoF&lt;/b&gt;+++]",
            ),
            (
                "[[[st,stem:[x] y]]] A",
                "<a id=\"st\"></a>[\\$x\\$ y] A",
                "[stem:[x] y]",
            ),
            (
                "[[[at,{a} *x* & y]]] A",
                "<a id=\"at\"></a>[AT <strong>x</strong> &amp; y] A",
                "[AT <strong>x</strong> &amp; y]",
            ),
        ] {
            let nodes = build_with(Span::new(source), &parser);

            let InlineNode::Anchor(anchor) = &nodes[0] else {
                panic!("expected an anchor first for {source:?}: {nodes:?}");
            };

            assert!(anchor.is_bibliography);
            assert_eq!(super::biblio_reftext_string(anchor), Some(registered));

            let folded = crate::content::inline_builder::fold_html(
                &nodes,
                &HtmlInlineRenderer::new(),
                &parser.render_context(),
            );

            assert_eq!(folded, shown);
        }
    }

    #[test]
    fn a_counter_in_a_formatted_bibliography_label_is_read_once() {
        // Asciidoctor 2.0.26 leaves the counter as written in a reference.
        let doc = Parser::default().parse(
            "[bibliography]\n* [[[a,*{counter:n}*]]] One.\n* [[[b,*{counter:n}* {counter:n}]]] Two.\n\nSee <<a>>, <<b>> and {n}.",
        );

        assert_eq!(
            crate::tests::prelude::rendered_paragraphs(&doc),
            [
                r#"<a id="a"></a>[<strong>1</strong>] One."#,
                r#"<a id="b"></a>[<strong>2</strong> 3] Two."#,
                r##"See <a href="#a">[<strong>1</strong>]</a>, <a href="#b">[<strong>2</strong> 3]</a> and 3."##,
            ]
        );
    }

    #[test]
    fn a_bibliography_label_from_an_expanded_attribute_falls_back_to_the_id() {
        // The source holds no label to register, only the attribute reference
        // that expands to it.
        let source = Span::new("{entry} A.");

        assert_eq!(
            super::biblio_reftext_from_source(source, "it", &[], &biblio_parser()),
            "[it]"
        );
    }

    #[test]
    fn the_bibliography_pass_declines_a_level_it_can_never_match() {
        // The pass is `^`-anchored to the whole content, so it is a no-op for a
        // level whose text merely *contains* a triple bracket, and for one that
        // starts with it but under a parser that is not inside a bibliography
        // list item. Driven directly, since `apply_macros` only ever calls it
        // at the content's top level.
        let root = Span::new("x [[[gof]]]");
        let nodes = vec![InlineNode::Text {
            value: CowStr::from(root.data()),
            location: root,
        }];

        let out = biblio_anchor_level(nodes, root, &biblio_parser(), Masked::UNKNOWN);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], InlineNode::Text { .. }));
    }

    #[test]
    fn the_bibliography_pass_declines_a_multi_node_level_it_can_never_match() {
        // The single-`Text`-node pre-filter (`single_text_value`) is silent
        // for a level already split into more than one node, so this level's
        // "does it start with `[[[`?" answer still has to come from the built
        // match string — the same declined answer as the single-node case
        // above, reached by a different path. Driven directly with two
        // adjoining `Text` nodes, for the same reason that test is.
        let root = Span::new("x [[[gof]]]");

        let nodes = vec![
            InlineNode::Text {
                value: CowStr::from("x "),
                location: root.slice(0..2),
            },
            InlineNode::Text {
                value: CowStr::from("[[[gof]]]"),
                location: root.slice(2..11),
            },
        ];

        let out = biblio_anchor_level(nodes, root, &biblio_parser(), Masked::UNKNOWN);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|n| matches!(n, InlineNode::Text { .. })));
    }

    #[test]
    fn registers_a_bibliography_entry() {
        let source = "[[[gof,GoF]]] Gamma.";
        let parser = biblio_parser();
        let nodes = build_with(Span::new(source), &parser);

        apply_biblio_side_effects(&nodes, &parser, Span::new(source));

        let catalog = parser.catalog();
        let entry = catalog.entry("gof").unwrap();

        // The bracketed label is the registered reference text, so a
        // cross-reference to the entry renders exactly as the label does.
        assert_eq!(entry.reftext.as_deref(), Some("[GoF]"));
        assert_eq!(entry.ref_type, RefType::Bibliography);
    }

    #[test]
    fn registers_the_recorded_bibliography_entries() {
        // Frozen at the last differentially-verified parity — see
        // `registers_the_recorded_ids_for_a_broad_fixture_set` for the
        // provenance of these literals (id, reference text, and `RefType`
        // alike were compared against the old string-rewriting
        // implementation's own registrations until the commit that deleted
        // it).
        let fixtures = [
            (
                "[[[gof]]] Gamma.",
                r#"[("gof", Some("[gof]"), RefType::Bibliography)]"#,
            ),
            (
                "[[[gof,GoF]]] Gamma.",
                r#"[("gof", Some("[GoF]"), RefType::Bibliography)]"#,
            ),
            (
                "[[[gof, GoF ]]] Gamma.",
                r#"[("gof", Some("[GoF ]"), RefType::Bibliography)]"#,
            ),
            (
                "[[[gof,A & B]]] Gamma.",
                r#"[("gof", Some("[A &amp; B]"), RefType::Bibliography)]"#,
            ),
            ("[[[1984]]] Orwell.", "[]"),
            ("See [[[mid]]] inline.", "[]"),
            (
                "[[[gof]]] and an inline [[extra]] anchor",
                r#"[("extra", None, RefType::Anchor), ("gof", Some("[gof]"), RefType::Bibliography)]"#,
            ),
            // An ordinary anchor at the very start of the content: the
            // bibliography pass leaves it to `register_cataloged_anchors`,
            // which catalogs it under `RefType::Anchor`.
            (
                "[[plain]] leads an entry that has no bibliography anchor",
                r#"[("plain", None, RefType::Anchor)]"#,
            ),
        ];

        for (fixture, expected) in fixtures {
            let builder_parser = biblio_parser();
            let nodes = build_with(Span::new(fixture), &builder_parser);
            apply_biblio_side_effects(&nodes, &builder_parser, Span::new(fixture));
            register(fixture, &builder_parser, CatalogedAnchors::All);

            let entries = {
                let catalog = builder_parser.catalog();

                catalog
                    .ids()
                    .map(|id| {
                        let entry = catalog.entry(id).unwrap();
                        (id.to_string(), entry.reftext.clone(), entry.ref_type)
                    })
                    .collect::<Vec<_>>()
            };

            assert_eq!(
                format!("{entries:?}"),
                expected,
                "registered references diverged for {fixture:?}"
            );
        }
    }

    #[test]
    fn records_a_duplicate_id_warning_for_a_repeated_bibliography_entry() {
        let source = "[[[gof]]] Gamma.";
        let parser = biblio_parser();
        parser
            .register_ref("gof", None, RefType::Bibliography)
            .unwrap();

        let nodes = build_with(Span::new(source), &parser);

        let before = parser.substitution_warnings_len();
        apply_biblio_side_effects(&nodes, &parser, Span::new(source));
        let warnings = parser.drain_substitution_warnings_since(before);

        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].warning,
            WarningKind::DuplicateId {
                id: "gof".to_string()
            }
        );
    }

    #[test]
    fn a_bibliography_anchor_is_registered_once_not_twice() {
        // `register_cataloged_anchors` never sees a bibliography anchor (the
        // scan skips the inner `[[gof]]`, whose `[[` a `[` precedes), so
        // composing the two — as
        // `apply_macro_side_effects` does — neither double-registers the entry
        // nor raises a spurious duplicate-id warning against itself.
        let source = "[[[gof]]] Gamma.";
        let parser = biblio_parser();
        let nodes = build_with(Span::new(source), &parser);

        let before = parser.substitution_warnings_len();
        apply_biblio_side_effects(&nodes, &parser, Span::new(source));
        register(source, &parser, CatalogedAnchors::All);

        assert_eq!(parser.substitution_warnings_len(), before);
        assert_eq!(
            parser.catalog().entry("gof").unwrap().ref_type,
            RefType::Bibliography
        );
    }

    #[test]
    fn a_real_bibliography_list_items_tree_folds_to_its_rendered_string() {
        // End-to-end, through the real parse path: the flag this pass reads is
        // set by `blocks::list_item` while the entry's principal text is
        // substituted, and `SubstitutionGroup::apply` clones the parser (flag
        // included) to build the tree — so a real bibliography entry's tree
        // folds to exactly its own rendered string.
        use crate::blocks::{FindBlocks, IsBlock};

        let doc = Parser::default().parse(
            "[bibliography]\n* [[[gof,GoF]]] Gamma, Erich et al.\n* [[[pp]]] Hunt, Andrew.\n",
        );

        let mut folded_blocks = 0;

        for block in doc.descendant_blocks() {
            let (Some(rendered), Some(inlines)) = (block.rendered_content(), block.inlines())
            else {
                continue;
            };

            assert_eq!(
                crate::content::inline_builder::fold_html(
                    inlines,
                    &HtmlInlineRenderer::new(),
                    &Parser::default().render_context(),
                ),
                rendered,
                "fold diverged from the rendered string for {inlines:?}"
            );

            folded_blocks += 1;
        }

        assert_eq!(folded_blocks, 2, "expected both entries to be checked");
    }
}
