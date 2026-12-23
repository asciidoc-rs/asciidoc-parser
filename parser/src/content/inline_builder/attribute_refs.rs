//! The attribute-references substitution step.

use std::collections::{HashMap, HashSet};

use super::{
    passthrough_step::is_special,
    quotes::{LevelSlicer, Piece, build_match_string, single_text_value, source_slice},
    special_chars::Masked,
};
use crate::{
    Parser, Span,
    content::{ATTRIBUTE_REFERENCE, AttributeMissing},
    document::InterpretedValue,
    inlines::{CharRef, InlineNode, RawForm, RawOrigin},
    parser::{ExpansionCharge, attribute_lookup_name},
    strings::CowStr,
    warnings::WarningKind,
};

/// The attribute-references substitution, as a node transducer: descends into
/// [`Styled`](crate::inlines::Styled) children (a reference inside a rendered
/// span is recognized just as one inside rendered markup would be),
/// then matches and splices at this level.
///
/// It matches with [`ATTRIBUTE_REFERENCE`], the crate's shared,
/// `pub(crate)` recognition pattern for this construct — so only the
/// recognition *sink* differs: a resolved reference's value is spliced
/// into the node stream, classified by [`split_attribute_value`] rather
/// than written into a `&mut String`.
///
/// A `counter`/`counter2` directive (`{counter:name}`, `{counter2:name:seed}`)
/// is recognized like any other reference: it resolves *and advances* the
/// named document counter via [`Parser::counter`] — the same required side
/// effect [`apply_footnotes`](super::footnotes::apply_footnotes) performs for
/// footnote numbering, and for the same reason it cannot be deferred to the
/// post-fold side-effect pass the way every other macro family's
/// catalog/warning side effect is
/// (skipping it would leave the directive's own digits wrong, not just an
/// absent catalog entry). `counter` splices the advanced value in (classified
/// by [`split_attribute_value`] exactly like a plain reference's value);
/// `counter2` advances silently and splices nothing.
///
/// A reference to a **missing** attribute is handled per the document's
/// [`attribute-missing`] mode, exactly as `AttributeReplacer` handles it.
/// [`AttributeMissing::Skip`] (the default) and [`AttributeMissing::Warn`]
/// leave the reference literal, which this step reproduces by recording no
/// match at all — the surrounding gap logic then emits the source text
/// unchanged. [`AttributeMissing::Drop`] and [`AttributeMissing::DropLine`]
/// *remove* content instead, so they need the line granularity
/// `AttributeReplacer`'s own `apply_attributes` gets from its line loop: see
/// [`MissingHandling`] and [`surviving_lines`] for how this transducer
/// reproduces it, and for the two shapes it defers.
///
/// Both diagnosing modes' own diagnostic — Asciidoctor's "skipping reference to
/// missing attribute" under `Warn`, and "dropping line containing reference to
/// missing attribute" under `DropLine`, each recorded as a
/// [`SkippingReferenceToMissingAttribute`] warning — **is** raised here, by
/// [`record_missing_reference_warnings`], because a dropped or warned-about
/// reference leaves no node in the tree to hang a diagnostic on: unlike a
/// macro family's diagnostics, which the post-fold side-effect pass replays
/// from the finished tree, this one is recorded where it is *recognized* and
/// carried onto the real parser afterwards.
///
/// Two things about it are easy to get wrong, and both have their reasons on
/// [`record_missing_reference_warnings`]: the mode is read from
/// [`AttributeMissing`] directly rather than through [`MissingHandling`] (which
/// deliberately collapses `Skip` with `Warn`, and falls back to `Literal` for
/// the two shapes above — deferrals about output *bytes*, which are no reason
/// to stop diagnosing), and the diagnostics are ordered by source offset rather
/// than raised where they are found (the splicing recursion visits a `Styled`
/// child's content before its own level).
///
/// A literal `<`, `>`, or `&` **in the expanded value** is classified by
/// this rule: the kind a fragment becomes is decided by which
/// substitution steps still act on it under the group's effective order —
/// which for this step means one question: does a
/// [`SpecialCharacters`](crate::content::SubstitutionStep::SpecialCharacters)
/// step still run *after* this one? [`SplicedSpecials`] carries the answer,
/// and [`split_attribute_value`] acts on it.
///
/// A **character replacement** *inside* an expanded value ((C) → © and
/// friends) is, by contrast, recognized: [`build_match_string`] (shared by
/// [`apply_character_replacements`](super::char_replacements::apply_character_replacements),
/// [`apply_macros`](super::macros::apply_macros), and
/// [`apply_quotes`](super::quotes::apply_quotes)) now contributes a
/// synthesized run's own `value` to the match string too — flagged
/// [`synthesized`](super::quotes::Piece::synthesized) rather than opaque —
/// so `apply_character_replacements`'s pattern sweep, still ahead in the
/// effective order, can match inside it exactly as it would over any other run.
/// Most **macro** families are recognized inside an expanded value too, for the
/// same reason and by the same mechanism: a family that computes every value it
/// holds from the match string gates recognition on
/// [`range_is_verbatim_or_synthesized`](super::macros::image::range_is_verbatim_or_synthesized)
/// rather than
/// [`range_is_verbatim`](super::macros::image::range_is_verbatim), rejecting
/// only an [`atomic`](super::quotes::Piece::atomic) piece. An
/// [`Attrlist`](crate::attributes::Attrlist) needs no honest `'src` slice
/// either, since it is parsed from the match string where its text is not
/// verbatim. So an image macro's non-empty attribute list
/// (`image:sunset.jpg[{caption}]`), a link's attribute-list-bearing display
/// text (`link:x[{text},role=hl]`), and a *wholly* expanded `link:`/`mailto:`
/// macro are all recognized too.
///
/// [`AttributeMissing::Drop`]: crate::content::AttributeMissing::Drop
/// [`AttributeMissing::DropLine`]: crate::content::AttributeMissing::DropLine
/// [`AttributeMissing::Skip`]: crate::content::AttributeMissing::Skip
/// [`AttributeMissing::Warn`]: crate::content::AttributeMissing::Warn
/// [`attribute-missing`]: https://docs.asciidoctor.org/asciidoc/latest/attributes/unresolved-references/#missing
/// [`SkippingReferenceToMissingAttribute`]: crate::warnings::WarningKind::SkippingReferenceToMissingAttribute
///
/// A `counter`/`counter2` directive's advance must happen in true left-to-right
/// *document* order even though the splicing recursion below visits a
/// [`Styled`](crate::inlines::Styled) child's content *before* its own level
/// (so a later sub can match *inside* an earlier span — design note on
/// [`apply_quotes`](super::quotes::apply_quotes)). Left uncorrected, that
/// would advance a directive nested in an earlier-positioned span *after* one
/// that sits later in the same source but outside any span. Charging the
/// attribute-expansion budget has the same need: the reference that runs it
/// out must be the first one in the source. [`resolve_in_document_order`]
/// runs first, as a dedicated pass that interleaves this level's own matches
/// with a `Styled` sibling's nested ones by source position, and records each
/// directive's resolved value, and each reference the budget refused, keyed by
/// its absolute source byte offset; the splicing recursion then looks them up
/// by that same key regardless of the order it happens to visit levels in.
pub(super) fn apply_attribute_references<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    specials: SplicedSpecials,
) -> Vec<InlineNode<'src>> {
    let mut order = DocumentOrder::default();
    resolve_in_document_order(&nodes, root, parser, &mut order);

    let missing = MissingHandling::for_content(&nodes, parser);

    // Which top-level nodes carry a missing reference *inside a span* — found
    // here, ahead of the recursion below, precisely because it must read the
    // content's own **pre-expansion** text (see [`styled_drop_indices`]).
    let span_drops = if missing == MissingHandling::DropLine {
        styled_drop_indices(&nodes, parser, &order)
    } else {
        Vec::new()
    };

    // The `attribute-missing` diagnostic, collected across every level and
    // raised **after** the recursion — see `record_missing_reference_warnings`
    // for why it cannot be raised where it is found.
    let mut diagnostics: Vec<(Span<'src>, String)> = Vec::new();

    let nodes = apply_attribute_references_recursive(
        nodes,
        root,
        parser,
        &order,
        missing,
        &span_drops,
        specials,
        &mut diagnostics,
        &mut Vec::new(),
    );

    record_missing_reference_warnings(diagnostics, parser);

    nodes
}

/// Raises the `attribute-missing` diagnostic — Asciidoctor's "skipping
/// reference to missing attribute", and under `drop-line` its "dropping line
/// containing reference to missing attribute" — for every missing reference
/// the levels found, in **source order**.
///
/// # Why the mode is read here rather than from [`MissingHandling`]
///
/// [`MissingHandling`] answers what a missing reference *renders* as, and it
/// deliberately collapses distinctions the diagnostic needs: `skip` and `warn`
/// both become [`Literal`](MissingHandling::Literal) because they emit the same
/// bytes, and [`for_content`](MissingHandling::for_content) and
/// [`nested`](MissingHandling::nested) both fall back to `Literal` for the two
/// shapes whose *line* correspondence this transducer cannot reproduce. None of
/// that is a reason to stop diagnosing: Asciidoctor's own attribute-reference
/// scan treats a span's contents as ordinary text in one flat rendered
/// string, so it warns for a nested reference and for a line-straddling span
/// alike. Reading
/// [`AttributeMissing`] directly keeps the deferrals about output bytes, where
/// they belong.
///
/// # Why the order is restored here rather than kept as found
///
/// The splicing recursion visits a [`Styled`](crate::inlines::Styled) child's
/// content *before* its own level, so a reference nested in an earlier span is
/// found before one that sits earlier still at the top level. That is the same
/// hazard [`resolve_in_document_order`] exists to correct for counter
/// directives, and it matters here for the same reason: a warning list is
/// compared in order (see `inline_builder_side_effect_parity`). Sorting by
/// source offset restores left-to-right document order.
/// The sort is **stable**, so two references that snap to one coarse span
/// (both inside a single expanded value) keep the order they were
/// found in rather than being reordered arbitrarily.
fn record_missing_reference_warnings(mut diagnostics: Vec<(Span<'_>, String)>, parser: &Parser) {
    if diagnostics.is_empty() {
        return;
    }

    if !matches!(
        AttributeMissing::from_parser(parser),
        AttributeMissing::Warn | AttributeMissing::DropLine
    ) {
        return;
    }

    diagnostics.sort_by_key(|(source, _)| source.byte_offset());

    for (source, name) in diagnostics {
        parser.record_builder_diagnostic(
            source,
            WarningKind::SkippingReferenceToMissingAttribute { name },
        );
    }
}

/// Whether a
/// [`SpecialCharacters`](crate::content::SubstitutionStep::SpecialCharacters)
/// step still runs **after** the attribute-references step under the group's
/// effective order — the one thing that decides what a literal `<`, `>`, or
/// `&` in a spliced attribute value becomes.
///
/// In every *built-in* group that runs both steps the answer is
/// [`Verbatim`](Self::Verbatim):
/// [`Normal`](crate::content::SubstitutionGroup::Normal),
/// [`Title`](crate::content::SubstitutionGroup::Title),
/// [`Header`](crate::content::SubstitutionGroup::Header), and
/// [`AttributeEntryValue`](crate::content::SubstitutionGroup::AttributeEntryValue)
/// all escape first and expand later. Only a
/// [`Custom`](crate::content::SubstitutionGroup::Custom) `subs=` list can put
/// the two the other way round — and the shorthand `subs=attributes+`, which
/// *prepends* the step, is the documented AsciiDoc idiom for inspecting a
/// stored attribute value ("Internally, the value is stored as
/// `MyApp<sup>2</sup>`"), so this is a real order, not a corner case.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SplicedSpecials {
    /// A `SpecialCharacters` step is still ahead, so it will escape the
    /// spliced value exactly as it escapes the author's own text: the value is
    /// spliced as one ordinary [`Text`](InlineNode::Text) run and left for that
    /// step to split.
    EscapedLater,

    /// No `SpecialCharacters` step runs after this one — because it already
    /// ran (the built-in orders) or because the group never runs it at all —
    /// so this step's splice leaves the value's specials untouched. An escaped
    /// special in the value (`&lt;`, `&gt;`, `&amp;`) becomes the
    /// [`CharRef::Special`] the escaping step makes of the same character
    /// typed in place, and any other `<`, `>` or `&` a
    /// [`Raw`](InlineNode::Raw) leaf the fold emits verbatim (see
    /// [`split_attribute_value`]).
    Verbatim,
}

/// `span_drops` names this level's own [`Styled`](crate::inlines::Styled)
/// nodes that force a line drop (see [`styled_drop_indices`]); a nested level
/// never has any of its own, since a drop is only ever decided at the
/// content's top level.
#[allow(clippy::too_many_arguments)]
fn apply_attribute_references_recursive<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    order: &DocumentOrder,
    missing: MissingHandling,
    span_drops: &[usize],
    specials: SplicedSpecials,
    diagnostics: &mut Vec<(Span<'src>, String)>,
    path: &mut Vec<usize>,
) -> Vec<InlineNode<'src>> {
    // A level with no `Styled` child — the common leaf-only case — has
    // nothing to descend into, so it skips the walk over its nodes entirely.
    // The descent mutates each span's children in place rather than moving
    // every node through a rebuild of the level's vector: only the one field
    // the recursion refines changes hands.
    let mut nodes = nodes;

    if nodes
        .iter()
        .any(|node| matches!(node, InlineNode::Styled(_)))
    {
        for (index, node) in nodes.iter_mut().enumerate() {
            if let InlineNode::Styled(styled) = node {
                let children = std::mem::take(&mut styled.children);
                path.push(index);
                styled.children = apply_attribute_references_recursive(
                    children,
                    root,
                    parser,
                    order,
                    missing.nested(),
                    &[],
                    specials,
                    diagnostics,
                    path,
                );
                path.pop();
            }
        }
    }

    attribute_references_level(
        nodes,
        root,
        parser,
        order.level(path),
        missing,
        span_drops,
        specials,
        diagnostics,
    )
}

/// How a level treats a reference to a **missing** attribute — this module's
/// node-transducer counterpart of the [`AttributeMissing`] mode
/// `AttributeReplacer` reads.
///
/// The two modes that *remove* content need line granularity the node stream
/// does not have on its own: `AttributeReplacer` gets it by splitting
/// `content.rendered` on `\n` and processing (and possibly discarding) one
/// line at a time. [`surviving_lines`] reproduces that split over a level's
/// own match string, whose `\n` bytes are the same ones the rendered string
/// carries — for the two shapes below, and only those.
///
/// # The shapes this defers
///
/// Both are pinned by their own divergence tests, and both fall back to
/// [`Literal`](Self::Literal) — the reference stays in place as literal text.
///
/// - A **`Styled` span straddling a line break** at the content's top level. A
///   span is one opaque [`SPAN_PLACEHOLDER`](super::quotes::SPAN_PLACEHOLDER)
///   piece in the match string, so its interior `\n`s are invisible here —
///   while a flat rendered string, which by this point holds the span's
///   rendered markup inline, still shows them and splits on them. The line
///   correspondence the drop rests on would therefore be wrong, so
///   [`for_content`](Self::for_content) disables dropping for the whole content
///   when it finds one. (A masked passthrough or STEM expression is *not*
///   affected: it too sits in the match string as a single opaque piece with no
///   embedded `\n`s, so a multi-line one collapses its lines there too, exactly
///   as the placeholder does here.)
///
/// - A missing reference nested inside a `Styled` span, under
///   [`DropLine`](Self::DropLine). Dropping the *enclosing* line is what
///   line-based processing does, which this level cannot see from inside the
///   span; [`nested`](Self::nested) therefore leaves such a reference literal.
///   Under [`DropReference`](Self::DropReference) the nested case *is* handled,
///   because removing the reference is a purely local edit and the span keeps
///   its enclosing line non-empty either way.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MissingHandling {
    /// Leave the reference in place, recording no match at all
    /// ([`AttributeMissing::Skip`], [`AttributeMissing::Warn`], and every
    /// deferred shape above).
    Literal,

    /// Drop the reference ([`AttributeMissing::Drop`]), and with it the whole
    /// line when the drop is all the line contained (Asciidoctor's
    /// `reject_if_empty`).
    DropReference,

    /// Drop the whole line the reference sits on
    /// ([`AttributeMissing::DropLine`]).
    DropLine,
}

impl MissingHandling {
    /// The handling the **content's own top level** takes: the document's
    /// [`AttributeMissing`] mode, unless one of `nodes`'s spans straddles a
    /// line break (see the type-level docs).
    fn for_content(nodes: &[InlineNode<'_>], parser: &Parser) -> Self {
        let mode = match AttributeMissing::from_parser(parser) {
            AttributeMissing::Skip | AttributeMissing::Warn => Self::Literal,
            AttributeMissing::Drop => Self::DropReference,
            AttributeMissing::DropLine => Self::DropLine,
        };

        if mode.drops_missing() && !line_structure_is_faithful(nodes) {
            return Self::Literal;
        }

        mode
    }

    /// The handling a `Styled` span's own children take (see the type-level
    /// docs).
    fn nested(self) -> Self {
        match self {
            Self::DropLine => Self::Literal,
            other => other,
        }
    }

    /// Whether a missing reference is removed rather than left literal.
    fn drops_missing(self) -> bool {
        self != Self::Literal
    }
}

/// Reports whether the match string of a level made of `nodes` preserves the
/// content's own line structure — i.e. no [`Styled`](crate::inlines::Styled)
/// span at this level straddles a line break. See [`MissingHandling`]'s own
/// docs for why a span that does disables the line-dropping modes.
///
/// The check is on the span's *source* span rather than on what it renders to,
/// which is sound in the direction that matters: a span whose source carries
/// no `\n` cannot render one, and building the tree does not fold a span to
/// find out. (The build runs exactly one fold, and it is not an inspection: a
/// footnote's catalog entry, which is a required recognition side effect whose
/// payload is a rendered string — see
/// [`fold_deferring_xrefs`](super::fold_deferring_xrefs).)
fn line_structure_is_faithful(nodes: &[InlineNode<'_>]) -> bool {
    !nodes.iter().any(|node| match node {
        InlineNode::Styled(styled) => styled.location.data().contains('\n'),
        _ => false,
    })
}

/// Where a reference or directive sits: the level it was matched at (see
/// [`DocumentOrder::levels`]) and its byte offset in that level's match
/// string.
///
/// The key cannot be the match's absolute source byte offset. A
/// [`synthesized`](super::quotes::Piece::synthesized) piece, such as the
/// joined text of a paragraph that a line comment was removed from, maps every
/// offset inside it back to one coarse source position, so every reference and
/// directive in it would share a key.
type MatchKey = (usize, usize);

/// What [`resolve_in_document_order`] decided for one content's references,
/// keyed by [`MatchKey`].
#[derive(Default)]
struct DocumentOrder {
    /// The levels the walk visited, by the path of node indices that leads to
    /// each from the content's top level (empty for the top level itself):
    /// the first component of a [`MatchKey`].
    ///
    /// Every pass over the content walks the same tree and builds each level's
    /// match string the same way, so a path and an offset in that level's
    /// match string name the same match in every pass.
    levels: HashMap<Vec<usize>, usize>,

    /// Each displayed `counter` directive's advanced value, for the directives
    /// the attribute-expansion budget admitted.
    counters: HashMap<MatchKey, String>,

    /// The plain references and displayed `counter` directives the
    /// attribute-expansion budget refused. Each stays literal.
    refused: HashSet<MatchKey>,

    /// The value a plain reference had where it sits, for each reference that
    /// a later `counter`/`counter2` directive in the same content changes:
    /// an index into [`snapshot_values`](Self::snapshot_values).
    ///
    /// Asciidoctor resolves a content's references and directives in one
    /// left-to-right pass, so `{counter:s} … {s}` reads the value the counter
    /// had just reached and `{s} … {counter:s}` reads the value from before
    /// it (or finds the attribute missing). The rebuild runs after every
    /// directive has advanced, so a reference with no entry here reads the
    /// attribute's final value, which is right for every reference that no
    /// later directive changes, and this map records the others.
    snapshots: HashMap<MatchKey, usize>,

    /// The values [`snapshots`](Self::snapshots) points into: one per
    /// directive that changed an attribute an earlier reference read, shared
    /// by every such reference, so a long value referenced many times is held
    /// once per directive rather than once per reference.
    ///
    /// Only a reference the budget admitted (or a missing one, whose value is
    /// empty) is snapshotted, and the budget charged that reference for the
    /// very value its snapshot holds, so these values never add up to more
    /// than the budget allows.
    snapshot_values: Vec<InterpretedValue>,
}

impl DocumentOrder {
    /// Records the level at `path`, which the walk visits exactly once (a
    /// `Styled` node is recursed into once, from its own level), and returns
    /// its number.
    fn intern_level(&mut self, path: &[usize]) -> usize {
        let level = self.levels.len();
        self.levels.insert(path.to_vec(), level);
        level
    }

    /// The decisions for the level at `path`. A level the walk did not visit
    /// gets [`UNVISITED_LEVEL`], which no recorded key uses, so it has none.
    fn level(&self, path: &[usize]) -> LevelOrder<'_> {
        LevelOrder {
            order: self,
            level: self.levels.get(path).copied().unwrap_or(UNVISITED_LEVEL),
        }
    }
}

/// The level number [`DocumentOrder::level`] gives a level the walk did not
/// visit. Levels are numbered from 0 in the order they are visited, so no
/// visited level has it.
const UNVISITED_LEVEL: usize = usize::MAX;

/// The [`DocumentOrder`] decisions for one level, looked up by a match's
/// offset in that level's match string.
#[derive(Clone, Copy)]
struct LevelOrder<'o> {
    order: &'o DocumentOrder,

    /// The level's number (see [`DocumentOrder::levels`]).
    level: usize,
}

impl<'o> LevelOrder<'o> {
    /// Whether the budget refused the reference matched at `start`.
    fn is_refused(self, start: usize) -> bool {
        self.order.refused.contains(&(self.level, start))
    }

    /// The value the plain reference matched at `start` had where it sits,
    /// when a later directive changed it (see
    /// [`DocumentOrder::snapshots`]); `None` when the attribute's current value
    /// is the one to read.
    fn snapshot(self, start: usize) -> Option<&'o InterpretedValue> {
        self.order
            .snapshots
            .get(&(self.level, start))
            .and_then(|index| self.order.snapshot_values.get(*index))
    }

    /// The value the displayed `counter` directive matched at `start` advanced
    /// to.
    ///
    /// A value is recorded for every displayed counter match this module's own
    /// regex sweep finds that the budget admitted, under this exact key, and
    /// only an admitted one is ever looked up; the empty fallback only guards
    /// against the two passes somehow disagreeing, which would itself be a bug.
    fn counter(self, start: usize) -> &'o str {
        self.order
            .counters
            .get(&(self.level, start))
            .map_or("", String::as_str)
    }
}

/// Walks every attribute reference and `counter`/`counter2` directive in
/// `nodes` (recursively, including inside a [`Styled`](crate::inlines::Styled)
/// child's own content) in genuine left-to-right document order, doing the two
/// things that must happen in that order:
///
/// - Each directive advances its counter via [`Parser::counter`], first
///   recording, for every earlier plain reference to the same attribute, the
///   value that reference reads (see [`DocumentOrder::snapshots`]).
/// - Each plain reference to a present attribute, and each displayed `counter`
///   directive, is charged against the parse's attribute-expansion budget. A
///   refused one is recorded in [`DocumentOrder::refused`], and the first
///   refusal records the limit's warning. Charging here, rather than when the
///   rebuild splices a value, is what makes the *first* reference past the
///   limit, and every later one, stay literal, whatever order the rebuild
///   visits levels in.
///
/// A reference on a line that `attribute-missing=drop-line` later drops is
/// charged too, although nothing of it is emitted: a conservative
/// overcharge, in a case that needs both that mode and a document near its
/// limit.
///
/// At each level this merges two kinds of event by source position — a
/// reference or directive found directly at this level, and a `Styled`
/// sibling's own placeholder position (a recursion point) — so a reference
/// nested inside an *earlier* sibling span is handled before a *later*
/// plain-text one at this same level, and vice versa. See
/// [`apply_attribute_references`]'s doc comment for why this must be a
/// separate pass from the splicing recursion.
fn resolve_in_document_order<'src>(
    nodes: &[InlineNode<'src>],
    root: Span<'src>,
    parser: &Parser,
    out: &mut DocumentOrder,
) {
    // References are only worth tracking for a directive to snapshot when
    // the content can hold a directive at all.
    let mut pending = may_hold_a_directive(nodes).then(HashMap::new);
    resolve_level_in_document_order(nodes, root, parser, out, &mut pending, &mut Vec::new());
}

/// Whether any text in `nodes`, at any depth of
/// [`Styled`](crate::inlines::Styled) span, spells `counter`: a necessary
/// condition for a `{counter:…}` or `{counter2:…}` directive anywhere in it.
fn may_hold_a_directive(nodes: &[InlineNode<'_>]) -> bool {
    nodes.iter().any(|node| match node {
        InlineNode::Text { value, .. } => value.contains("counter"),
        InlineNode::Styled(styled) => may_hold_a_directive(&styled.children),
        _ => false,
    })
}

/// One level of [`resolve_in_document_order`], the one at `path` (see
/// [`DocumentOrder::levels`]). `pending` holds, by lookup name, the keys of
/// the plain references found so far whose value no directive has changed
/// since: the references a directive for that name snapshots before it
/// advances. It is `None` when the content holds no directive (see
/// [`may_hold_a_directive`]).
fn resolve_level_in_document_order<'nodes, 'src>(
    nodes: &'nodes [InlineNode<'src>],
    root: Span<'src>,
    parser: &Parser,
    out: &mut DocumentOrder,
    pending: &mut Option<HashMap<String, Vec<MatchKey>>>,
    path: &mut Vec<usize>,
) {
    // Cheap pre-filter, taken *before* the match string is materialized: a
    // lone `Text` node has no `Styled` sibling to recurse into, so a `{`-free
    // one carries no reference, nested or not — there is nothing this call
    // could do.
    if single_text_value(nodes).is_some_and(|value| !value.contains('{')) {
        return;
    }

    let (s, pieces) = build_match_string(nodes, Masked::UNKNOWN);
    let level = out.intern_level(path);

    // A counter's `name`/`seed` are owned, and a reference's name is a range
    // into `s`, a local match string that does not outlive this call; a
    // `Recurse` event's `children` borrows from `nodes` itself (`'nodes`), a
    // distinct, longer-lived borrow.
    enum Event<'nodes, 'src> {
        Counter {
            full: std::ops::Range<usize>,
            name: String,
            seed: Option<String>,
            display: bool,
        },
        Reference {
            full: std::ops::Range<usize>,
            name: std::ops::Range<usize>,
        },
        Recurse {
            start: usize,
            index: usize,
            children: &'nodes [InlineNode<'src>],
        },
    }

    let mut events: Vec<Event<'nodes, 'src>> = Vec::new();

    if s.contains('{') {
        for caps in ATTRIBUTE_REFERENCE.captures_iter(&s) {
            // An escaped reference (`\{name}`, `\{counter:n}`) neither expands
            // nor advances.
            if caps.get(1).is_some() || caps.get(5).is_some() {
                continue;
            }

            // `unwrap` on group 0 is safe: a capture always has an overall
            // match.
            #[allow(clippy::unwrap_used)]
            let full = caps.get(0).unwrap().range();

            let Some(directive) = caps.get(2) else {
                // A plain reference (group 4): the only remaining alternation
                // branch once group 2 is absent.
                #[allow(clippy::unwrap_used)]
                let name = caps.get(4).unwrap().range();

                events.push(Event::Reference { full, name });

                continue;
            };

            // Group 3 is part of the same alternation branch as group 2
            // (`(counter2?):([^{}]+?)`), so it is always present once group 2
            // matched, per `ATTRIBUTE_REFERENCE`'s definition.
            #[allow(clippy::unwrap_used)]
            let expr = caps.get(3).unwrap().as_str();

            let mut parts = expr.splitn(2, ':');
            let name = parts.next().unwrap_or_default().to_string();
            let seed = parts.next().map(str::to_string);

            events.push(Event::Counter {
                full,
                name,
                seed,
                display: directive.as_str() == "counter",
            });
        }
    }

    // A span contributes exactly one piece (a text run can contribute one per
    // line), which names the span.
    for piece in &pieces {
        if let Some(InlineNode::Styled(styled)) = nodes.get(piece.node_index) {
            events.push(Event::Recurse {
                start: piece.s_start,
                index: piece.node_index,
                children: &styled.children,
            });
        }
    }

    // Both sources are already individually sorted by position (regex matches
    // are found left to right; a piece's `s_start` strictly increases as
    // `nodes` is walked in order), so this merges rather than reorders either.
    events.sort_by_key(|event| match event {
        Event::Counter { full, .. } | Event::Reference { full, .. } => full.start,
        Event::Recurse { start, .. } => *start,
    });

    // Charges `len` bytes for the reference matched at `full`, reporting
    // whether it may expand.
    let admit = |full: std::ops::Range<usize>, len: usize, out: &mut DocumentOrder| match parser
        .charge_attribute_expansion(len)
    {
        ExpansionCharge::Expand => true,

        ExpansionCharge::Refuse(warning) => {
            out.refused.insert((level, full.start));

            if let Some(warning) = warning {
                parser.record_builder_diagnostic(source_slice(&pieces, full, root), warning);
            }

            false
        }
    };

    for event in events {
        match event {
            Event::Counter {
                full,
                name,
                seed,
                display,
            } => {
                // Every earlier reference to this attribute reads the value
                // from before this directive, which the rebuild could not
                // otherwise recover once the counter has moved on.
                let lookup_name = attribute_lookup_name(&name);

                if let Some(offsets) = pending
                    .as_mut()
                    .and_then(|pending| pending.remove(lookup_name.as_ref()))
                {
                    let index = out.snapshot_values.len();
                    out.snapshot_values
                        .push(parser.attribute_value(&lookup_name).into_owned());

                    for key in offsets {
                        out.snapshots.insert(key, index);
                    }
                }

                let value = parser.counter(&name, seed.as_deref());

                // `counter2` advances silently, so only `counter` expands
                // anything, and only its value is ever read back.
                if display {
                    let key = (level, full.start);

                    if admit(full, value.len(), out) {
                        out.counters.insert(key, value);
                    }
                }
            }

            Event::Reference { full, name } => {
                let lookup_name = attribute_lookup_name(s.get(name).unwrap_or_default());

                // A missing reference expands to nothing, so it is never
                // charged.
                let key = (level, full.start);
                let expands = match expansion_len(parser, &lookup_name) {
                    Some(len) => admit(full, len, out),
                    None => true,
                };

                // Only a reference that will be spliced needs its value kept
                // for a later directive: a refused one stays literal. Keeping
                // a refused one would let a document hold any number of
                // copies of a long value without the budget ever charging
                // for them.
                if expands && let Some(pending) = pending.as_mut() {
                    pending
                        .entry(lookup_name.to_string())
                        .or_default()
                        .push(key);
                }
            }

            Event::Recurse {
                index, children, ..
            } => {
                path.push(index);
                resolve_level_in_document_order(children, root, parser, out, pending, path);
                path.pop();
            }
        }
    }
}

/// How many bytes a plain reference to `lookup_name` expands to, or `None` when
/// the attribute is missing. The value is measured, not copied.
///
/// This is the test [`find_attribute_matches`] applies, without its
/// [`Parser::has_attribute`] half: every way a name can resolve to a `Value` or
/// `Set` (a counter, a masked `docdir` or
/// `docfile`, a derived backend attribute, a stored attribute, a time-dependent
/// one) is also one `has_attribute` reports as present, so only `Unset` can be
/// missing. Skipping that second lookup matters here, on every reference.
fn expansion_len(parser: &Parser, lookup_name: &str) -> Option<usize> {
    match &*parser.attribute_value(lookup_name) {
        InterpretedValue::Value(value) => Some(value.len()),
        InterpretedValue::Set => Some(0),
        InterpretedValue::Unset => None,
    }
}

/// One attribute-reference match at a level, in absolute match-string byte
/// offsets.
struct AttributeMatch {
    /// The whole match, `[start, end)`.
    full: std::ops::Range<usize>,

    kind: AttributeMatchKind,
}

enum AttributeMatchKind {
    /// An escaped reference (`\{name}`, `{name\}`, `\{name\}`): drop the
    /// escaping backslash(es) and keep the rest of the match as literal
    /// text, replacing nothing — mirroring `AttributeReplacer`'s
    /// `caps[1]`/`caps[5]` branch. One or two absolute offsets, ascending.
    Unescape { backslashes: Vec<usize> },

    /// A reference to a set attribute: its value is spliced in, classified by
    /// [`split_attribute_value`]. A value-less `InterpretedValue::Set`
    /// attribute resolves to an empty value, mirroring `AttributeReplacer`;
    /// an `InterpretedValue::Unset` one never becomes an `Expand` at all,
    /// counting as missing instead.
    ///
    /// The match keeps the value's `len`, but the value itself only when it is
    /// at most [`KEPT_VALUE_MAX`] bytes; a longer one is `None`, and
    /// [`rebuild_attribute_level`] looks it up again by its lookup `name`
    /// only when it splices it, which is only once the attribute-expansion
    /// budget has admitted it (see [`resolve_in_document_order`]). Holding
    /// every value would hold all of a level's expansions at once, refused
    /// or not — a paragraph of 100,000 references to a 4 KiB attribute is
    /// 400 MB of matches — which is exactly the amplification the budget
    /// exists to bound. Nothing can redefine an attribute between the scan and
    /// the rebuild of one level, so the second lookup sees the same value.
    Expand {
        name: String,
        len: usize,
        value: Option<String>,
    },

    /// A `counter`/`counter2` directive: the named counter's advanced value is
    /// looked up from [`resolve_in_document_order`]'s output (keyed by this
    /// match's absolute source offset), *not* resolved here — see
    /// [`apply_attribute_references`]'s doc comment for why resolution must
    /// happen as a separate, document-order pass. `counter` splices the
    /// looked-up value in, classified by [`split_attribute_value`];
    /// `counter2` (`display: false`) advances silently and splices nothing.
    ///
    /// `empty` is whether a displayed directive splices nothing all the same:
    /// one the budget admitted whose value is empty, which an empty seed
    /// (`{counter:name:}`) gives. Only the emptied-line test reads it, so it
    /// is filled in by [`attribute_references_level`] once the level's pieces
    /// can locate the directive's resolved value.
    Counter { display: bool, empty: bool },

    /// A reference to a **missing** attribute under a line-dropping mode
    /// ([`MissingHandling::DropReference`] or
    /// [`MissingHandling::DropLine`]): the reference itself is replaced with
    /// nothing, and its presence is what marks its line as a drop candidate
    /// (see [`surviving_lines`]). Under [`MissingHandling::Literal`] no such
    /// match is recorded at all, so the reference survives as literal text.
    DropMissing,
}

/// Matches [`ATTRIBUTE_REFERENCE`] over this level's escaped text, replacing
/// each recognized match with the node(s) it produces and leaving everything
/// else in place. `counters` supplies each `counter`/`counter2` directive's
/// already-resolved value (see [`resolve_in_document_order`]); `missing`
/// decides what a reference to an unset attribute becomes (see
/// [`MissingHandling`]), and `span_drops` names the nodes whose spans force a
/// line drop (see [`styled_drop_indices`]).
#[allow(clippy::too_many_arguments)]
fn attribute_references_level<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    order: LevelOrder<'_>,
    missing: MissingHandling,
    span_drops: &[usize],
    specials: SplicedSpecials,
    diagnostics: &mut Vec<(Span<'src>, String)>,
) -> Vec<InlineNode<'src>> {
    // Cheap pre-filter, taken *before* the match string is materialized: a
    // lone `Text` node has no `Styled` sibling of its own, so `span_drops`
    // (which only ever names one) is necessarily empty here too — nothing to
    // splice and nothing to drop.
    if single_text_value(&nodes).is_some_and(|value| !value.contains('{')) {
        return nodes;
    }

    let (s, pieces) = build_match_string(&nodes, Masked::UNKNOWN);

    // A span that forces a line drop is named by node index; the line decision
    // works in match-string offsets. Translating here (rather than in
    // `styled_drop_indices`, which must run before the recursion) is safe
    // because that recursion only ever rewrites a `Styled` node's *children*,
    // and a `Styled` node contributes exactly one placeholder piece whatever
    // they are — so this level's piece layout is the same before and after it.
    let span_drop_offsets: Vec<usize> = pieces
        .iter()
        .filter(|piece| span_drops.binary_search(&piece.node_index).is_ok())
        .map(|piece| piece.s_start)
        .collect();

    // Cheap pre-filter: skip the pattern sweep when no reference can be
    // present at this level. A span drop is still work even with no reference
    // of this level's own.
    if !s.contains('{') && span_drop_offsets.is_empty() {
        return nodes;
    }

    let matches = if s.contains('{') {
        let scan = find_attribute_matches(&s, parser, missing, |start| order.snapshot(start));

        // Each level's own missing references, located against `'src` exactly
        // as every other node this step builds is (the coarse
        // fallback where a reference has no honest source of its own). Every
        // reference is seen at exactly one level — a `Styled` span is a single
        // opaque piece in its parent's match string, so its interior is only
        // ever scanned by its own level's call — which is what keeps this from
        // double-counting. `styled_drop_indices`' separate pre-scan reads
        // `find_attribute_matches` too and deliberately reports nothing.
        let mut slicer = LevelSlicer::new(root, &nodes);

        diagnostics.extend(
            scan.missing
                .into_iter()
                .map(|m| (slicer.source_slice(&pieces, m.full), m.name)),
        );

        let mut matches = scan.matches;

        for m in &mut matches {
            if let AttributeMatchKind::Counter {
                display: true,
                empty,
            } = &mut m.kind
            {
                *empty = !order.is_refused(m.full.start) && order.counter(m.full.start).is_empty();
            }
        }

        matches
    } else {
        Vec::new()
    };

    let lines = surviving_lines(&s, &matches, &span_drop_offsets, missing);

    if matches.is_empty() && lines.is_none() {
        return nodes;
    }

    // The whole level as one "line" when nothing was dropped: the rebuild's
    // flat, line-agnostic walk. (Spelled with `iter::once` rather than a
    // one-element `vec![…]`, which `clippy::single_range_in_vec_init` reads as
    // a mistyped `(0..n).collect()`.)
    let lines = lines.unwrap_or_else(|| std::iter::once(0..s.len()).collect());

    rebuild_attribute_level(
        &nodes,
        &pieces,
        &matches,
        &mut LevelSlicer::new(root, &nodes),
        parser,
        order,
        &lines,
        specials,
    )
}

/// The indices into `nodes` of every [`Styled`](crate::inlines::Styled) span
/// whose own subtree carries a live reference to a missing attribute — the
/// spans that force their enclosing line to be dropped under
/// [`MissingHandling::DropLine`], since line-based dropping removes the line
/// the span's rendered markup sits on.
///
/// # Why this runs before the splicing recursion
///
/// It must read the content's **pre-expansion** text. `AttributeReplacer`
/// replaces every reference on a line in one `replace_all` pass, which never
/// re-scans its own replacements: a value that happens to expand *to*
/// `{something}` leaves that text in the output literally, and it neither is
/// nor arms a missing reference. Run after the recursion, this walk would see
/// the already-spliced value and read it as one — dropping a line
/// `AttributeReplacer` keeps. Hoisting the whole detection to
/// [`apply_attribute_references`], before anything is spliced, is what keeps
/// the two in step; it also means a synthesized *seed* (a filtered multi-line
/// block, reached through `build_from_value`) is still scanned, since its text
/// is pre-expansion content in its own right.
fn styled_drop_indices(
    nodes: &[InlineNode<'_>],
    parser: &Parser,
    order: &DocumentOrder,
) -> Vec<usize> {
    nodes
        .iter()
        .enumerate()
        .filter(|(index, node)| match node {
            InlineNode::Styled(styled) => {
                subtree_has_missing_reference(&styled.children, parser, order, &mut vec![*index])
            }
            _ => false,
        })
        .map(|(index, _)| index)
        .collect()
}

/// Reports whether `nodes` — at this level, or inside a
/// [`Styled`](crate::inlines::Styled) child at any depth — carries a live
/// (non-escaped, non-directive) reference to an attribute that is not set.
///
/// Recognition is [`find_attribute_matches`]'s own, so the two cannot disagree
/// about what counts as a missing reference.
///
/// `path` is the level's path from the content's top level (see
/// [`DocumentOrder::levels`]).
fn subtree_has_missing_reference(
    nodes: &[InlineNode<'_>],
    parser: &Parser,
    order: &DocumentOrder,
    path: &mut Vec<usize>,
) -> bool {
    // Cheap pre-filter, taken *before* the match string is materialized: a
    // lone `Text` node has no `Styled` child to recurse into either, so a
    // `{`-free one carries no missing reference at any depth.
    if single_text_value(nodes).is_some_and(|value| !value.contains('{')) {
        return false;
    }

    let (s, _) = build_match_string(nodes, Masked::UNKNOWN);
    let level = order.level(path);

    if s.contains('{')
        && find_attribute_matches(&s, parser, MissingHandling::DropLine, |start| {
            level.snapshot(start)
        })
        .matches
        .iter()
        .any(|m| matches!(m.kind, AttributeMatchKind::DropMissing))
    {
        return true;
    }

    nodes.iter().enumerate().any(|(index, node)| match node {
        InlineNode::Styled(styled) => {
            path.push(index);
            let found = subtree_has_missing_reference(&styled.children, parser, order, path);
            path.pop();
            found
        }
        _ => false,
    })
}

/// The ranges of `s` this level still emits, one per surviving line — or
/// `None` when no line is dropped, which is every level under
/// [`MissingHandling::Literal`] and the overwhelming majority of levels under
/// the other two.
///
/// This mirrors `apply_attributes`'s own line loop (it splits
/// `content.rendered` on `\n`, replaces within each line, and skips a
/// line the mode calls for). A returned range covers a line's *content* only:
/// [`rebuild_attribute_level`] re-emits one `\n` between consecutive
/// survivors, which reproduces the same "join the kept lines"
/// shape for a drop anywhere — first line, last line, or a run in the middle.
fn surviving_lines(
    s: &str,
    matches: &[AttributeMatch],
    span_drops: &[usize],
    missing: MissingHandling,
) -> Option<Vec<std::ops::Range<usize>>> {
    if !missing.drops_missing() {
        return None;
    }

    let mut kept = Vec::new();
    let mut dropped_any = false;
    let mut start = 0usize;

    for line in s.split('\n') {
        let range = start..start + line.len();

        // Past the last line this runs off the end, which is harmless: it is
        // never read again.
        start = range.end + 1;

        let dropped = line_is_dropped(
            s,
            &range,
            matches,
            span_drops,
            missing == MissingHandling::DropLine,
        );

        if dropped {
            dropped_any = true;
        } else {
            kept.push(range);
        }
    }

    dropped_any.then_some(kept)
}

/// Whether the line covering `range` is dropped whole: unconditionally when
/// `unconditional` ([`MissingHandling::DropLine`]) once it carries a missing
/// reference, and otherwise ([`MissingHandling::DropReference`]) only when
/// removing that reference is all it took to empty the line (Asciidoctor's
/// `reject_if_empty`, implemented in
/// `drop_emptied_line`).
///
/// Only [`surviving_lines`] calls this, and only once it has established that
/// the level drops missing references at all, so
/// [`MissingHandling::Literal`] never reaches here — hence the plain flag
/// rather than the mode itself.
fn line_is_dropped(
    s: &str,
    range: &std::ops::Range<usize>,
    matches: &[AttributeMatch],
    span_drops: &[usize],
    unconditional: bool,
) -> bool {
    let has_missing = matches_in(matches, range)
        .any(|m| matches!(m.kind, AttributeMatchKind::DropMissing))
        || span_drops
            .get(span_drops.partition_point(|start| *start < range.start))
            .is_some_and(|start| *start < range.end);

    if !has_missing {
        return false;
    }

    if unconditional {
        return true;
    }

    let replaced = line_replacement(s, range, matches);

    // A trailing `\r` left from a CRLF terminator is part of the line ending,
    // not content — the same guard `drop_emptied_line` applies on the string
    // side.
    replaced.strip_suffix('\r').unwrap_or(&replaced).is_empty()
}

/// The text the line covering `range` would become once every match in it is
/// replaced — `AttributeReplacer`'s `replaced` for that line, reconstructed
/// from this level's own matches so the emptied-line test above sees what
/// `apply_attributes` sees.
///
/// An opaque piece (a rendered span, a masked passthrough) contributes its
/// single [`SPAN_PLACEHOLDER`](super::quotes::SPAN_PLACEHOLDER) here where a
/// flat rendered string would hold its markup or masking token instead; the
/// two differ in length but
/// agree on the only thing this test asks, which is whether anything is left.
fn line_replacement(s: &str, range: &std::ops::Range<usize>, matches: &[AttributeMatch]) -> String {
    let mut out = String::new();
    let mut cursor = range.start;

    for m in matches_in(matches, range) {
        out.push_str(s.get(cursor..m.full.start).unwrap_or_default());

        match &m.kind {
            AttributeMatchKind::Unescape { backslashes } => {
                let mut piece_cursor = m.full.start;

                for &backslash in backslashes {
                    out.push_str(s.get(piece_cursor..backslash).unwrap_or_default());
                    piece_cursor = backslash + 1;
                }

                out.push_str(s.get(piece_cursor..m.full.end).unwrap_or_default());
            }

            // Only whether the line ends up empty is asked of this text, so a
            // non-empty value contributes a single stand-in byte rather than
            // being resolved again (see `AttributeMatchKind::Expand`). A
            // reference the budget refused stays literal, which is non-empty
            // too, so the answer is the same either way.
            AttributeMatchKind::Expand { len, .. } => {
                if *len > 0 {
                    out.push('x');
                }
            }

            // Likewise for a displayed counter, unless its value is empty
            // (see `AttributeMatchKind::Counter`). A refusal leaves it
            // literal, which is non-empty too.
            AttributeMatchKind::Counter { display, empty } => {
                if *display && !*empty {
                    out.push('x');
                }
            }

            AttributeMatchKind::DropMissing => {}
        }

        cursor = m.full.end;
    }

    out.push_str(s.get(cursor..range.end).unwrap_or_default());
    out
}

/// The matches falling wholly inside `range`. A match never straddles a line
/// break (an [`ATTRIBUTE_REFERENCE`] cannot contain one), so every match is
/// either wholly inside a line or wholly outside it.
///
/// The matches are in order and do not overlap, so a binary search finds the
/// first one. A walk over all of them for each line is quadratic in a content
/// of many lines that each hold a reference.
fn matches_in<'m>(
    matches: &'m [AttributeMatch],
    range: &'m std::ops::Range<usize>,
) -> impl Iterator<Item = &'m AttributeMatch> {
    let first = matches.partition_point(|m| m.full.start < range.start);

    matches
        .iter()
        .skip(first)
        .take_while(|m| m.full.end <= range.end)
}

/// One reference to a **missing** attribute, as this level's match string
/// holds it — the subject of the `attribute-missing` diagnostic, which is
/// decided separately from what the reference *renders* as.
///
/// Kept apart from [`AttributeMatch`] on purpose. A match says what the
/// rebuild emits, and under [`MissingHandling::Literal`] a missing reference
/// emits nothing at all (the surrounding gap logic carries its source text
/// through unchanged), so there is no match to hang a diagnostic on — while
/// `AttributeReplacer` warns in exactly that case. The two questions have
/// different answers and so travel separately.
struct MissingReference {
    /// The whole `{name}` match, in match-string offsets.
    full: std::ops::Range<usize>,

    /// The attribute's name **as written**, which is what the warning names
    /// (the case-folded lookup name is an implementation detail).
    name: String,
}

/// The longest value an [`Expand`](AttributeMatchKind::Expand) match keeps
/// from the scan; a longer one is looked up again when it is spliced.
///
/// Keeping a short value saves that second lookup on the common case (`{nbsp}`,
/// a product name) without giving back what not keeping values buys: every
/// match already spends more than this on its own bookkeeping, and a reference
/// is at least three bytes of source (`{a}`), so what short values hold stays
/// proportional to the input rather than to what the references expand to.
const KEPT_VALUE_MAX: usize = 64;

/// What one pass of [`find_attribute_matches`] found.
struct AttributeScan {
    matches: Vec<AttributeMatch>,

    /// Every missing reference the level holds, whatever the handling —
    /// see [`MissingReference`].
    missing: Vec<MissingReference>,
}

/// Finds every non-overlapping [`ATTRIBUTE_REFERENCE`] match in the escaped
/// match string `s`, left to right, exactly as `AttributeReplacer`'s
/// `replace_all` does. A `counter`/`counter2` directive is recorded as a
/// match here but not yet resolved (see [`AttributeMatchKind::Counter`]); a
/// reference to a missing attribute becomes a
/// [`DropMissing`](AttributeMatchKind::DropMissing) match under a
/// line-dropping `missing` handling, and is left out of the returned
/// **matches** entirely under [`MissingHandling::Literal`] — but is reported
/// either way in [`AttributeScan::missing`], which is what the diagnostic
/// reads.
///
/// `snapshot` answers, for a reference matched at a match-string offset, the
/// value it had where it sits when a later directive changed it (see
/// [`DocumentOrder::snapshots`]); a reference it has no answer for reads the
/// attribute's current value.
fn find_attribute_matches<'o>(
    s: &str,
    parser: &Parser,
    missing: MissingHandling,
    snapshot: impl Fn(usize) -> Option<&'o InterpretedValue>,
) -> AttributeScan {
    let mut matches = Vec::new();
    let mut missing_refs = Vec::new();

    for caps in ATTRIBUTE_REFERENCE.captures_iter(s) {
        // `unwrap` on group 0 is safe: a capture always has an overall match.
        #[allow(clippy::unwrap_used)]
        let whole = caps.get(0).unwrap();
        let full = whole.start()..whole.end();

        let backslashes: Vec<usize> = [caps.get(1), caps.get(5)]
            .into_iter()
            .flatten()
            .map(|m| m.start())
            .collect();

        if !backslashes.is_empty() {
            matches.push(AttributeMatch {
                full,
                kind: AttributeMatchKind::Unescape { backslashes },
            });

            continue;
        }

        // A `counter`/`counter2` directive resolves *and advances* the named
        // counter rather than looking up an existing attribute — mirroring
        // `AttributeReplacer`'s own counter branch exactly, including which
        // directive spelling displays the new value. The value itself was
        // already resolved by `resolve_in_document_order`.
        if let Some(directive) = caps.get(2) {
            matches.push(AttributeMatch {
                full,
                kind: AttributeMatchKind::Counter {
                    display: directive.as_str() == "counter",
                    empty: false,
                },
            });

            continue;
        }

        // Otherwise this is a plain attribute reference (group 4): the only
        // remaining alternation branch once group 2 (checked above) is absent,
        // so group 4 is always present here.
        #[allow(clippy::unwrap_used)]
        let attr_name = caps.get(4).unwrap().as_str();
        let lookup_name = attribute_lookup_name(attr_name);

        // A reference is "missing" for `attribute-missing` purposes both when
        // the attribute was never assigned at all and when it was explicitly
        // unset (a document `:name!:` entry or an API override that unsets
        // it) — both resolve to `InterpretedValue::Unset`. Only a value-less
        // `Set` attribute or a concrete `Value` counts as present, mirroring
        // `AttributeReplacer::replace_append`.
        //
        // As in `expansion_len`, a name that resolves to anything but `Unset`
        // is one `has_attribute` reports as present, so the value alone
        // decides. A present value is measured in place, and copied only when
        // short enough to keep (see `AttributeMatchKind::Expand`). A
        // value-less `Set` attribute substitutes to an empty string.
        let current;
        let value = match snapshot(full.start) {
            Some(value) => value,
            None => {
                current = parser.attribute_value(&lookup_name);
                &*current
            }
        };

        let present = match value {
            InterpretedValue::Value(value) => Some((
                value.len(),
                (value.len() <= KEPT_VALUE_MAX).then(|| value.clone()),
            )),
            InterpretedValue::Set => Some((0, Some(String::new()))),
            InterpretedValue::Unset => None,
        };

        let Some((len, value)) = present else {
            // Reported whatever the handling: whether the reference is dropped
            // or left literal decides its *bytes*, not whether the document's
            // `attribute-missing` mode diagnoses it.
            missing_refs.push(MissingReference {
                full: full.clone(),
                name: attr_name.to_string(),
            });

            if missing.drops_missing() {
                matches.push(AttributeMatch {
                    full,
                    kind: AttributeMatchKind::DropMissing,
                });
            }

            // Otherwise left unrecognized, so the surrounding gap logic emits
            // the reference as literal text — what `AttributeMissing::Skip`
            // (the default) and `AttributeMissing::Warn` both do, and what the
            // shapes `MissingHandling` defers fall back to.
            continue;
        };

        matches.push(AttributeMatch {
            full,
            kind: AttributeMatchKind::Expand {
                name: lookup_name.into_owned(),
                len,
                value,
            },
        });
    }

    AttributeScan {
        matches,
        missing: missing_refs,
    }
}

/// Rebuilds a level's node list from its attribute-reference matches: each gap
/// keeps its original nodes; each match becomes its unescaped literal text (an
/// [`Unescape`](AttributeMatchKind::Unescape)) or its classified expansion (an
/// [`Expand`](AttributeMatchKind::Expand)). `counters` supplies each
/// [`Counter`](AttributeMatchKind::Counter) match's already-resolved value.
///
/// `lines` is the level's surviving line ranges (see [`surviving_lines`]).
/// When no line was dropped it is the single whole-level range `0..s.len()`,
/// which makes this the flat, line-agnostic walk it has always been; when
/// lines *were* dropped, each survivor is emitted in turn with one `\n` — the
/// very byte that terminated the previous *survivor* in the source — re-emitted
/// between consecutive survivors.
///
/// An [`Expand`](AttributeMatchKind::Expand) or displayed
/// [`Counter`](AttributeMatchKind::Counter) that the attribute-expansion budget
/// refused (see [`resolve_in_document_order`]) stays literal, exactly as a
/// missing reference does under [`MissingHandling::Literal`].
#[allow(clippy::too_many_arguments)]
fn rebuild_attribute_level<'src>(
    nodes: &[InlineNode<'src>],
    pieces: &[Piece],
    matches: &[AttributeMatch],
    slicer: &mut LevelSlicer<'src>,
    parser: &Parser,
    order: LevelOrder<'_>,
    lines: &[std::ops::Range<usize>],
    specials: SplicedSpecials,
) -> Vec<InlineNode<'src>> {
    let mut out = Vec::new();
    let mut previous_end: Option<usize> = None;

    for line in lines {
        // One separator between consecutive survivors — the same "join the
        // kept lines with `\n`" shape `apply_attributes` uses. The byte emitted
        // is the `\n` that terminated the *previous survivor*, which is
        // always a real one: a line range excludes its terminator, and
        // a line followed by another always has one. Whether lines were
        // dropped in between makes no difference; exactly one separator
        // belongs here either way.
        if let Some(end) = previous_end {
            slicer.emit_range(nodes, pieces, end..end + 1, &mut out);
        }

        previous_end = Some(line.end);

        let mut cursor = line.start;

        for m in matches_in(matches, line) {
            match &m.kind {
                AttributeMatchKind::Unescape { backslashes } => {
                    // Keep the match's literal text, dropping each escaping
                    // backslash in turn. `piece_cursor` starts at `cursor`
                    // (before the match), so the first `emit_range` call also
                    // absorbs the untouched gap ahead of it, exactly as
                    // `rebuild_replacements`'s `Unescape` arm does.
                    let mut piece_cursor = cursor;

                    for &backslash in backslashes {
                        slicer.emit_range(nodes, pieces, piece_cursor..backslash, &mut out);
                        piece_cursor = backslash + 1;
                    }

                    slicer.emit_range(nodes, pieces, piece_cursor..m.full.end, &mut out);
                }

                // A reference the budget refused (see
                // `resolve_in_document_order`) keeps its own text, gap and
                // all, as a missing reference keeps it.
                AttributeMatchKind::Expand { .. }
                | AttributeMatchKind::Counter { display: true, .. }
                    if order.is_refused(m.full.start) =>
                {
                    slicer.emit_range(nodes, pieces, cursor..m.full.end, &mut out);
                }

                AttributeMatchKind::Expand { name, value, .. } => {
                    slicer.emit_range(nodes, pieces, cursor..m.full.start, &mut out);

                    // A value too long to keep from the scan is looked up again
                    // now that it is to be spliced.
                    let looked_up;
                    let value = match value {
                        Some(value) => value.as_str(),
                        None => match order.snapshot(m.full.start) {
                            Some(snapshot) => snapshot.as_str().unwrap_or_default(),
                            None => {
                                looked_up = parser.attribute_value(name);
                                looked_up.as_str().unwrap_or_default()
                            }
                        },
                    };

                    let location = slicer.source_slice(pieces, m.full.clone());
                    split_attribute_value(value, location, specials, &mut out);
                }

                AttributeMatchKind::Counter { display, .. } => {
                    slicer.emit_range(nodes, pieces, cursor..m.full.start, &mut out);

                    // `counter2` advances silently: the match is consumed but
                    // splices no node, mirroring `AttributeReplacer`'s own
                    // directive-name check.
                    if *display {
                        let location = slicer.source_slice(pieces, m.full.clone());
                        let value = order.counter(m.full.start);
                        split_attribute_value(value, location, specials, &mut out);
                    }
                }

                // A missing reference under a line-dropping mode: the match is
                // consumed and splices nothing. Its line survived, so only the
                // reference itself goes (`AttributeMissing::Drop`'s own
                // behavior; under `DropLine` a line carrying one is never a
                // survivor in the first place).
                AttributeMatchKind::DropMissing => {
                    slicer.emit_range(nodes, pieces, cursor..m.full.start, &mut out);
                }
            }

            cursor = m.full.end;
        }

        if cursor < line.end {
            slicer.emit_range(nodes, pieces, cursor..line.end, &mut out);
        }
    }

    out
}

/// Builds the inline tree of an attribute's stored `value` on its own: the
/// nodes a reference to the attribute splices into content whose special
/// characters have already been escaped. Every node is located at `location`.
pub(crate) fn attribute_value_nodes<'src>(
    value: &str,
    location: Span<'src>,
) -> Vec<InlineNode<'src>> {
    let mut nodes = vec![];
    split_attribute_value(value, location, SplicedSpecials::Verbatim, &mut nodes);
    nodes
}

/// Splices a resolved attribute `value` into the node stream, classifying its
/// literal `<`, `>`, and `&` by which substitution steps still act on it
/// under the group's effective order — which, here, is exactly the
/// question [`SplicedSpecials`] answers.
///
/// Under [`SplicedSpecials::Verbatim`] — every built-in group that runs both
/// steps, plus any order that never runs `SpecialCharacters` at all —
/// [`apply_special_characters`](super::special_chars::apply_special_characters)
/// will not act on this spliced-in content, so a literal special must **not**
/// be escaped by the fold. The value is the text Asciidoctor splices into the
/// content at this point, and in Asciidoctor every later step (replacements,
/// macros, post replacements) runs over that text exactly as over the
/// author's own, its patterns written against the escaped forms: `-&gt;` is
/// an arrow, `&lt;&lt;id&gt;&gt;` a cross reference, and `&amp;#8211;` a
/// character reference to restore. So the three entities the escaping step
/// writes (`&lt;`, `&gt;`, `&amp;`) are spliced as the very
/// [`CharRef::Special`] leaves that step makes of a typed `<`, `>` or `&`,
/// which [`build_match_string`] reads back as those entities (#1629, #1666).
/// Any other `<`, `>` or `&` — markup a whole-value `pass:` macro stored
/// unescaped (`pass:q[MyApp^2^]` stores `MyApp<sup>2</sup>`), or the `&` of
/// some other entity — becomes a [`Raw`](InlineNode::Raw) leaf (verbatim),
/// and the runs between stay [`Text`](InlineNode::Text).
///
/// Under [`SplicedSpecials::EscapedLater`] the step is still ahead, so the
/// value *is* escaped later — `subs=attributes+` on a
/// verbatim block renders `pass:quotes[MyApp^2^]`'s stored
/// `MyApp<sup>2</sup>` as `MyApp&lt;sup&gt;2&lt;/sup&gt;`. The value is
/// therefore spliced as one ordinary `Text` run and **left unsplit**, for
/// `apply_special_characters` to split at its own position in the order. Doing
/// it there rather than here is what keeps the intervening steps faithful: the
/// `quotes`/`replacements`/`macros` steps match over
/// text whose specials are still literal, and a `Raw` leaf is *opaque* to
/// [`build_match_string`] where a `Text` run's bytes are not — the same
/// argument
/// [`classify_unescaped_specials`](super::special_chars::classify_unescaped_specials)
/// makes for running last.
///
/// Every node emitted carries the reference's own `location` as its coarse
/// fallback span (a synthesized value has no source of its own).
/// A run is never emitted empty, and an empty `value` (a value-less
/// `InterpretedValue::Set` attribute) emits no node at all.
///
/// A value spliced here needs no escaping of its own. It used to get one —
/// `escape_passthrough_sentinels`, a one-way guard against a resolved value
/// that happened to spell the masked-piece placeholder forging a bracket
/// restore downstream — but that covered only the one road a *spliced* value
/// took, and left the escape's own bytes in the output. The escape now lives
/// where the placeholder is written instead: `tokened_bracket`/`tokened_text`
/// escape every non-tokened byte they copy
/// ([`escape_masked_piece_bytes`](crate::attributes::element_attribute::escape_masked_piece_bytes)),
/// so a value's own copy of the pair is escaped there whether it arrived
/// through this splice or was typed in the clear — and, being two-way, comes
/// back out as the document wrote it.
///
/// This is the only attribute-reference splice an inline macro's bracket ever
/// sees: the parse that later splits a tokened bracket
/// ([`Attrlist::parse_substituted`](crate::attributes::Attrlist::parse_substituted))
/// substitutes nothing of its own, as Asciidoctor's inline macros do not.
fn split_attribute_value<'src>(
    value: &str,
    location: Span<'src>,
    specials: SplicedSpecials,
    out: &mut Vec<InlineNode<'src>>,
) {
    if specials == SplicedSpecials::EscapedLater {
        if !value.is_empty() {
            out.push(InlineNode::Text {
                value: CowStr::from(value.to_string()),
                location,
            });
        }

        return;
    }

    let mut rest = value;

    while let Some(pos) = rest.find(is_special) {
        if pos > 0 {
            out.push(InlineNode::Text {
                value: CowStr::from(rest[..pos].to_string()),
                location,
            });
        }

        let tail = &rest[pos..];

        if let Some((ch, entity_len)) = escaped_special_at(tail) {
            out.push(InlineNode::CharRef {
                value: CharRef::Special(ch),
                location,
            });

            rest = &tail[entity_len..];
            continue;
        }

        // The three specials are ASCII, so the match is exactly one byte
        // wide.
        let ch = tail.chars().next().unwrap_or('\u{FFFD}');

        out.push(InlineNode::Raw {
            value: CowStr::from(ch.to_string()),
            form: RawForm::AsIs,
            origin: RawOrigin::Substitution,
            location,
        });

        rest = &tail[1..];
    }

    if !rest.is_empty() {
        out.push(InlineNode::Text {
            value: CowStr::from(rest.to_string()),
            location,
        });
    }
}

/// The special character `tail` opens with an escaped spelling of — `&lt;`,
/// `&gt;`, or `&amp;`, the three entities the `SpecialCharacters` step writes —
/// and that entity's byte length, or `None` when `tail` does not start with
/// one.
fn escaped_special_at(tail: &str) -> Option<(char, usize)> {
    [('<', "&lt;"), ('>', "&gt;"), ('&', "&amp;")]
        .into_iter()
        .find(|(_, entity)| tail.starts_with(entity))
        .map(|(ch, entity)| (ch, entity.len()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use super::super::test_support::{
        assert_raw, assert_special_char, assert_styled, assert_text, fold_html,
    };
    use crate::{
        Parser, Span,
        content::{
            SubstitutionGroup, SubstitutionStep,
            inline_builder::{build, build_for_group},
        },
        inlines::{CharRef, InlineNode, SpanForm, StyleVariant},
        parser::HtmlInlineRenderer,
        strings::CowStr,
    };

    /// A default parser with `name` set to `value` (an
    /// [`InterpretedValue::Value`]).
    fn parser_with_attribute(name: &str, value: &str) -> Parser {
        use crate::parser::ModificationContext;

        Parser::default().with_intrinsic_attribute(name, value, ModificationContext::Anywhere)
    }

    /// The frozen golden recording of the
    /// **attribute-references** step's output for `source` — what the old
    /// string-substitution implementation produced
    /// while it existed: the six steps [`build`] runs, in order
    /// (special characters, quotes, attribute references, character
    /// replacements, macros, post replacement), frozen into
    /// `snapshots/attribute_refs.txt`. The `_parser` no longer participates —
    /// a recording is keyed by source alone — but the parameter stays so the
    /// call sites that configured one do not churn.
    fn golden_attributes_with(source: &str, parser: &Parser) -> String {
        golden_attributes_in("attribute_refs", source, parser)
    }

    /// [`golden_attributes_with`], recording into a named corpus.
    ///
    /// One corpus is keyed by source alone, so the
    /// `attribute-missing=drop-line` corpus — which renders a shared source
    /// to nothing where the default leaves the reference in place — names
    /// its own.
    fn golden_attributes_in(corpus: &str, source: &str, _parser: &Parser) -> String {
        crate::content::inline_builder::snapshot::recorded(corpus, source)
    }

    #[test]
    fn a_refused_reference_keeps_no_snapshot() {
        // A directive snapshots the value each earlier reference to its
        // attribute read, so the rebuild can splice that value after the
        // counter has moved on. A reference the expansion budget refused stays
        // literal and needs none: keeping one would let a document hold a copy
        // of a long value per `{n}{counter2:n}` pair, with nothing ever charged
        // for it.
        let long = "x".repeat(4096);
        let parser = parser_with_attribute("n", &long);

        // Spend the whole budget up front, so every reference below is refused.
        let limit = parser.attribute_expansion_limit().unwrap();
        let _ = parser.charge_attribute_expansion(limit);

        let source = "{n}{counter2:n}".repeat(100);
        let root = Span::new(&source);
        let nodes = vec![InlineNode::Text {
            value: CowStr::from(source.as_str()),
            location: root,
        }];

        let mut order = super::DocumentOrder::default();
        super::resolve_in_document_order(&nodes, root, &parser, &mut order);

        assert_eq!(order.refused.len(), 100);
        assert!(order.snapshots.is_empty());
        assert!(order.snapshot_values.is_empty());
    }

    #[test]
    fn an_admitted_reference_is_snapshotted_once_per_directive() {
        // With budget to spare, each `{n}` is admitted and the directive after
        // it snapshots the value it read: one snapshot per directive, shared
        // by the references before it.
        let parser = parser_with_attribute("n", "4");

        let source = "{n} {n} {counter2:n} {n}";
        let root = Span::new(source);
        let nodes = vec![InlineNode::Text {
            value: CowStr::from(source),
            location: root,
        }];

        let mut order = super::DocumentOrder::default();
        super::resolve_in_document_order(&nodes, root, &parser, &mut order);

        assert!(order.refused.is_empty());
        assert_eq!(order.snapshots.len(), 2);
        assert_eq!(order.snapshot_values.len(), 1);
    }

    #[test]
    fn fold_matches_the_string_pipeline_through_attribute_references() {
        // For each fixture, folding the single-pass tree (all six steps)
        // reproduces the golden recording's output byte-for-byte. This is the
        // differential corpus that pins the attribute-references
        // step.
        let fixtures = [
            // No reference despite brace-ish characters.
            "plain text without a reference",
            "a lone { brace and a lone } brace",
            "an empty pair {}",
            // A reference to a missing attribute, under the default
            // (`AttributeMissing::Skip`) mode, stays literal.
            "a reference to {undefined-thing} here",
            // Escapes: the reference stays literal, minus the backslash(es) —
            // whether or not the attribute is set.
            "\\{set-name} stays literal",
            "{set-name\\} stays literal",
            "\\{set-name\\} stays literal",
            "\\{undefined-thing} stays literal",
            // Multiple references on one run, and one next to plain text.
            "{greeting}, {greeting}!",
            "before{greeting}after",
            // A reference inside an already-recognized quoted span.
            "*{greeting}*",
            "_{greeting} text_",
            // Character-class coverage matching `ATTRIBUTE_REFERENCE`'s `\w`:
            // digits, `-`, and a non-ASCII (Unicode word) name.
            "{a-name-2}",
        ];

        for fixture in fixtures {
            let parser = parser_with_attribute("greeting", "Hello")
                .with_intrinsic_attribute(
                    "set-name",
                    "value",
                    crate::parser::ModificationContext::Anywhere,
                )
                .with_intrinsic_attribute(
                    "a-name-2",
                    "value",
                    crate::parser::ModificationContext::Anywhere,
                );

            let folded = fold_html(
                &build(Span::new(fixture), &parser, None),
                &HtmlInlineRenderer::new(),
            );

            assert_eq!(
                folded,
                golden_attributes_with(fixture, &parser),
                "fold diverged from the golden recording for {fixture:?}"
            );
        }

        // A reference expanding to a literal special character emits it
        // unescaped (`Raw`), exactly as this step's classification rule
        // requires.
        let special_fixtures = [("tag", "<b>", "a {tag} value"), ("amp", "A & B", "{amp}")];

        for (name, value, fixture) in special_fixtures {
            let parser = parser_with_attribute(name, value);

            let folded = fold_html(
                &build(Span::new(fixture), &parser, None),
                &HtmlInlineRenderer::new(),
            );

            assert_eq!(
                folded,
                golden_attributes_with(fixture, &parser),
                "fold diverged from the golden recording for {fixture:?}"
            );
        }

        // A value-less `Set` attribute expands to nothing, while an explicitly
        // *unset* one counts as missing — so under the default
        // (`AttributeMissing::Skip`) mode its reference stays literal rather
        // than vanishing (issue #1117).
        use crate::parser::ModificationContext;
        let bool_parser = Parser::default()
            .with_intrinsic_attribute_bool("flag-on", true, ModificationContext::Anywhere)
            .with_intrinsic_attribute_bool("flag-off", false, ModificationContext::Anywhere);

        for fixture in ["before{flag-on}after", "before{flag-off}after"] {
            let folded = fold_html(
                &build(Span::new(fixture), &bool_parser, None),
                &HtmlInlineRenderer::new(),
            );

            assert_eq!(
                folded,
                golden_attributes_with(fixture, &bool_parser),
                "fold diverged from the golden recording for {fixture:?}"
            );
        }
    }

    #[test]
    fn a_reference_to_a_set_attribute_expands_to_a_text_node() {
        let parser = parser_with_attribute("greeting", "Hello");
        let nodes = build(Span::new("say {greeting}!"), &parser, None);

        // [Text("say "), Text("Hello") (synthesized), Text("!")].
        assert_eq!(nodes.len(), 3);
        assert_text(&nodes[0], "say ", 1, 1);

        match &nodes[1] {
            InlineNode::Text { value, location } => {
                assert_eq!(value.as_ref(), "Hello");
                // A synthesized value has no source of its own, so it falls
                // back to the whole reference's span (its coarse fallback).
                assert_eq!(location.data(), "{greeting}");
            }

            other => panic!("expected Text(\"Hello\"), got {other:?}"),
        }

        assert_text(&nodes[2], "!", 1, 15);
    }

    #[test]
    fn a_reference_expanding_to_a_passthrough_sentinel_is_spliced_verbatim() {
        // A value carrying either codepoint of the masked-piece placeholder
        // pair — or a copy of the escape introducer the tokener's own escape
        // uses — is spliced in **as written**. This step used to escape all
        // three out (`escape_passthrough_sentinels`, retired), which was the
        // one-way guard on the one road a *spliced* value could forge a
        // bracket restore by. The escape now lives where the placeholder is
        // written, in `tokened_bracket`/`tokened_text`, so it covers a typed
        // pair too and — being two-way — leaves nothing of its own in the
        // output. Pinned end-to-end, over an actual `image:`/`link:` bracket,
        // by the `sentinels` test module's own
        // `a_placeholder_from_an_attribute_value_cannot_forge_*` tests.
        let parser = parser_with_attribute("v", "a\u{96}b\u{97}c\u{e005}d");
        let nodes = build(Span::new("{v}"), &parser, None);

        assert_eq!(nodes.len(), 1);

        match &nodes[0] {
            InlineNode::Text { value, .. } => {
                assert_eq!(value.as_ref(), "a\u{96}b\u{97}c\u{e005}d");
            }

            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn a_reference_to_a_missing_attribute_stays_literal() {
        let nodes = build(Span::new("{undefined-thing}"), &Parser::default(), None);

        assert_eq!(nodes.len(), 1);
        assert_text(&nodes[0], "{undefined-thing}", 1, 1);
    }

    #[test]
    fn an_escaped_reference_drops_the_backslash() {
        // The kept text is emitted as whatever nodes cover its (possibly
        // split, around the dropped backslash) source range, so this asserts
        // on the *fold*, not node count/shape — the same choice
        // `an_escaped_quote_wraps_nothing` makes for the quotes step.
        for (source, expected) in [
            ("\\{name}", "{name}"),
            ("{name\\}", "{name}"),
            ("\\{name\\}", "{name}"),
            ("\\{counter:x}", "{counter:x}"),
        ] {
            let nodes = build(Span::new(source), &Parser::default(), None);

            assert!(
                nodes.iter().all(|n| matches!(n, InlineNode::Text { .. })),
                "for {source:?}: {nodes:?}"
            );
            assert_eq!(
                fold_html(&nodes, &HtmlInlineRenderer::new()),
                expected,
                "for {source:?}"
            );
        }
    }

    #[test]
    fn a_reference_expanding_to_a_special_character_becomes_raw() {
        let parser = parser_with_attribute("tag", "<b>");
        let nodes = build(Span::new("{tag}"), &parser, None);

        // The expansion splits into `Raw("<")`, `Text("b")`, `Raw(">")` —
        // the mix of node kinds this classification rule produces, since
        // `specialcharacters` has already run and will not re-escape this
        // spliced-in content.
        assert_eq!(nodes.len(), 3);
        let raw_location = assert_raw(&nodes[0], "<");

        match &nodes[1] {
            InlineNode::Text { value, location } => {
                assert_eq!(value.as_ref(), "b");
                // A synthesized value has no source of its own, so every
                // sub-node falls back to the whole reference's span — the
                // same coarse fallback as `raw_location`.
                assert_eq!(*location, raw_location);
            }

            other => panic!("expected Text(\"b\"), got {other:?}"),
        }

        assert_raw(&nodes[2], ">");

        // The fold emits the tag verbatim, unescaped.
        assert_eq!(fold_html(&nodes, &HtmlInlineRenderer::new()), "<b>");
    }

    #[test]
    fn a_reference_expanding_to_an_escaped_special_becomes_a_charref() {
        // A stored value's escaped specials are what the special-characters
        // step would have made of the same text typed in place, so each is
        // spliced as the `CharRef::Special` that step produces: the later
        // steps then see `&lt;`/`&gt;`/`&amp;` in their match strings, as
        // they do for the author's own text. A bare `&` that starts no such
        // entity stays a `Raw` leaf.
        let parser = parser_with_attribute("v", "&lt;a&gt;&amp;#174; & b");
        let nodes = build(Span::new("{v}"), &parser, None);

        let specials: Vec<_> = nodes
            .iter()
            .filter_map(|node| match node {
                InlineNode::CharRef {
                    value: CharRef::Special(ch),
                    ..
                } => Some(*ch),
                _ => None,
            })
            .collect();

        assert_eq!(specials, ['<', '>']);

        // The `&amp;#174;` was restored by the replacements step, as one
        // typed in place is.
        assert!(
            nodes.iter().any(|node| matches!(
                node,
                InlineNode::CharRef { value: CharRef::Entity(entity), .. } if entity.as_ref() == "&#174;"
            )),
            "{nodes:?}"
        );

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            "&lt;a&gt;&#174; & b"
        );
    }

    #[test]
    fn a_reference_expanding_to_a_special_character_stays_text_when_escaping_follows() {
        // The mirror image of the test above, under the one order that
        // reverses the two steps: `subs=attributes+` on a verbatim block
        // resolves to `[attributes, specialcharacters, callouts]`, so the
        // `SpecialCharacters` step is still *ahead* when the value is spliced
        // and gets escaped like any other text.
        //
        // What the fragment becomes is decided by which steps
        // still act on it, so the value is spliced as one ordinary `Text` run
        // (`SplicedSpecials::EscapedLater`) and `apply_special_characters`
        // splits it at its own position in the order — leaving the `CharRef`
        // leaves an author-written `<b>` would get under the same order, not
        // the `Raw` leaves the built-in orders produce.
        let (group, invalid) = SubstitutionGroup::from_custom_string(
            Some(&SubstitutionGroup::Verbatim),
            "attributes+",
        );
        assert!(invalid.is_empty());
        assert_eq!(
            group,
            SubstitutionGroup::Custom(vec![
                SubstitutionStep::AttributeReferences,
                SubstitutionStep::SpecialCharacters,
                SubstitutionStep::Callouts,
            ])
        );

        let parser = parser_with_attribute("tag", "<b>");
        let source = "{tag}";

        // `build_for_group` directly, not `SubstitutionGroup::apply`: this
        // test wants to inspect the produced tree's node shape itself, with
        // no `Content` to store state on and no registration to replay (see
        // `build_for_group`'s own doc comment for that split).
        let nodes = build_for_group(
            &group,
            CowStr::from(source),
            Span::new(source),
            &parser,
            None,
        );

        // `CharRef("<")`, `Text("b")`, `CharRef(">")` — not the `Raw` mix the
        // normal order yields for the same value.
        assert_eq!(nodes.len(), 3);
        let char_ref_location = assert_special_char(&nodes[0], '<');

        match &nodes[1] {
            InlineNode::Text { value, location } => {
                assert_eq!(value.as_ref(), "b");
                // Still the coarse fallback: a synthesized value has no
                // source of its own, whichever leaf kind its specials take.
                assert_eq!(*location, char_ref_location);
            }

            other => panic!("expected Text(\"b\"), got {other:?}"),
        }

        assert_special_char(&nodes[2], '>');

        // And the fold escapes the tag, byte-for-byte as the old
        // string-substitution implementation did (`&lt;b&gt;`, its recorded
        // rendering for this order) — the
        // documented `subs=attributes+` trick for inspecting a stored
        // attribute value.
        assert_eq!(fold_html(&nodes, &HtmlInlineRenderer::new()), "&lt;b&gt;");
    }

    #[test]
    fn a_replacement_inside_an_expanded_value_is_recognized() {
        // `replacements` still runs over an expanded
        // value, so a `(C)` inside it becomes a `CharRef`: a synthesized `Text`
        // piece contributes its own `value` to the match string (flagged
        // [`synthesized`](super::super::quotes::Piece::synthesized) rather than
        // opaque), so `apply_character_replacements`'s pattern sweep can match
        // inside it exactly as it would over any other run.
        let parser = parser_with_attribute("note", "(C) 2024");
        let nodes = build(Span::new("{note}"), &parser, None);

        assert!(
            nodes
                .iter()
                .any(|n| matches!(n, InlineNode::CharRef { .. })),
            "a replacement inside a spliced value must be recognized: {nodes:?}"
        );

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            golden_attributes_with("{note}", &parser),
        );
    }

    #[test]
    fn a_replacement_straddling_a_synthesized_and_a_real_piece_is_recognized() {
        // The em-dash-without-space rule (`(\w)--`) needs its leading word
        // character from one piece and its `--` from the next — exercised
        // here across the boundary between a synthesized (attribute-expanded)
        // piece and the real, verbatim text that follows it, the case that
        // first exposed `s_to_src`'s own edge-vs-interior bug (see
        // `quotes::tests::s_to_src_resolves_a_synthesized_pieces_own_edges_exactly`).
        let parser = parser_with_attribute("word", "hello");
        let source = "{word}--world";
        let nodes = build(Span::new(source), &parser, None);

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            golden_attributes_with(source, &parser),
        );
    }

    #[test]
    fn a_replacement_split_one_character_per_piece_is_recognized() {
        // The same em-dash rule with its two dashes split one-per-piece
        // across the synthesized/verbatim junction, so *neither* piece's own
        // text holds a sniffable construct. This is the shape the piecewise
        // pre-filter (`level_may_have_replacements`) cannot see inside either
        // contribution and must admit through its straddle rule — a pre-filter
        // that probed pieces alone would skip the level and leave the em dash
        // unreplaced.
        let parser = parser_with_attribute("dashed", "hello-");
        let source = "{dashed}-world";
        let nodes = build(Span::new(source), &parser, None);

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            golden_attributes_with(source, &parser),
        );
    }

    #[test]
    fn a_construct_immediately_after_a_synthesized_run_keeps_its_own_location() {
        // Regression coverage for the bug the `{sp}`-then-`image:` fixture in
        // `macros::image::tests::matches_the_golden_pipelines_registration_for_a_broad_fixture_set`
        // first caught: a construct recognized by a *later* step
        // (`apply_character_replacements`, standing in for any step that
        // shares `build_match_string`) immediately after a synthesized piece
        // must not have its own location swallow the synthesized run's
        // source bytes.
        let parser = parser_with_attribute("word", "hello");
        let nodes = build(Span::new("{word}(C)"), &parser, None);

        let replacement = nodes
            .iter()
            .find(|n| matches!(n, InlineNode::CharRef { .. }))
            .unwrap_or_else(|| panic!("expected a CharRef among {nodes:?}"));

        match replacement {
            InlineNode::CharRef { location, .. } => {
                assert_eq!(location.data(), "(C)", "{nodes:?}");
            }

            other => panic!("expected CharRef, got {other:?}"),
        }
    }

    #[test]
    fn an_attrlist_bearing_display_text_inside_an_expanded_value_is_recognized() {
        // Every macro family is now recognized inside a spliced value (see
        // this module's own doc comment, and each family's own parity corpus),
        // and so is every attribute list one of them carries: a capture with no
        // `'src` slice is parsed from the level's match string — the same
        // escaped bytes an author-written attribute list would present — and
        // owned off it, for an image's own
        // bracket (`macros/image.rs`) and for a link's display text
        // (`macros/links.rs`) alike.
        let parser = parser_with_attribute("label", "Docs");
        let source = "see link:index.html[{label},role=hl] now";
        let nodes = build(Span::new(source), &parser, None);

        assert!(
            nodes.iter().any(|n| matches!(n, InlineNode::Ref(_))),
            "an attrlist-bearing display text inside a spliced value should be recognized: \
             {nodes:?}"
        );
    }

    #[test]
    fn an_attrlist_bearing_image_inside_an_expanded_value_is_recognized() {
        // The counterpart of the divergence above, and the case this test used
        // to pin: an image macro's non-empty attribute list no longer needs an
        // `'src` slice, so a wholly-spliced `image:…[…]` is recognized.
        let parser = parser_with_attribute("imgtext", "image:sunset.jpg[Sunset]");
        let nodes = build(Span::new("see {imgtext} now"), &parser, None);

        assert!(
            nodes.iter().any(|n| matches!(n, InlineNode::Image(_))),
            "an image inside a spliced value should be recognized: {nodes:?}"
        );
    }

    #[test]
    fn a_macro_inside_an_expanded_value_is_recognized() {
        // The counterpart of the divergence above: a family that computes
        // every value it holds from the level's match string — here the
        // `link:` macro, whose own marker is written in the source — is
        // recognized inside a spliced value, with only the node's `location`
        // taking the coarse fallback.
        let parser = parser_with_attribute("target", "https://example.org");
        let nodes = build(Span::new("see link:{target}[Example] now"), &parser, None);

        assert!(
            nodes.iter().any(|n| matches!(n, InlineNode::Ref(_))),
            "a link macro over a spliced target should be recognized: {nodes:?}"
        );
    }

    #[test]
    fn a_macro_crossing_a_replacement_from_an_expanded_value_is_recognized() {
        // The two lifts composed: the replacements step recognizes a `(C)`
        // *inside* a spliced value (above), and the macro families now read
        // across the `CharRef::Replacement` leaf it produces — so an image's
        // attribute list and a link's display text, each crossing a
        // replacement that exists only because an attribute expanded, are
        // recognized using the same canonical bytes the replacements step
        // contributes to the match string.
        let parser = parser_with_attribute("note", "Pause (C) Resume");

        for source in ["image:x.png[title={note}]", "link:x.html[{note}]"] {
            let nodes = build(Span::new(source), &parser, None);

            assert_eq!(
                fold_html(&nodes, &HtmlInlineRenderer::new()),
                golden_attributes_with(source, &parser),
                "fold diverged from the golden recording for {source:?}"
            );
        }
    }

    #[test]
    fn a_reference_inside_a_span_is_recognized() {
        let parser = parser_with_attribute("greeting", "Hello");
        let nodes = build(Span::new("*{greeting}*"), &parser, None);

        assert_eq!(nodes.len(), 1);
        let children = assert_styled(&nodes[0], StyleVariant::Strong, SpanForm::Constrained);

        assert_eq!(children.len(), 1);
        match &children[0] {
            InlineNode::Text { value, .. } => assert_eq!(value.as_ref(), "Hello"),
            other => panic!("expected Text(\"Hello\"), got {other:?}"),
        }
    }

    #[test]
    fn fold_matches_the_string_pipeline_through_counter_directives() {
        // For each fixture, folding the single-pass tree reproduces the
        // golden recording's output byte-for-byte. Each fixture uses its own
        // pair of *independent* default parsers (one for `build`, one for
        // `golden_attributes_with`), so the counter each one advances never
        // crosses over — the same test-independence footnote numbering needs
        // (see `fold_matches_the_string_pipeline_through_footnotes` in
        // `footnotes.rs`). As long as both recognize the same occurrences in
        // the same left-to-right order, their numbering stays in lockstep.
        let fixtures = [
            // `counter` displays the advanced value; a repeat reference to the
            // same name keeps advancing.
            "{counter:n}",
            "{counter:n}-{counter:n}",
            // `counter2` advances silently.
            "{counter2:n}{counter:n}",
            "{counter2:n}",
            // A seed supplies the first value; a later reference ignores it
            // (the counter is already set).
            "{counter:n:9}",
            "{counter:n:9}-{counter:n:1}",
            // Independent counter names track separately.
            "{counter:a}-{counter:b}-{counter:a}",
            // Next to plain text, and inside a rendered span.
            "page {counter:page} of many",
            "*{counter:n}*",
            // A directive outside a span and one nested inside it, in both
            // relative orders — regression coverage for
            // `resolve_in_document_order`'s document-order pass (see
            // `a_counter_directive_advances_in_true_document_order_across_a_span_boundary`).
            "{counter:n} *{counter:n}*",
            "*{counter:n}* {counter:n}",
            // An escaped directive stays literal and does not advance.
            "\\{counter:n} {counter:n}",
        ];

        for fixture in fixtures {
            let folded = fold_html(
                &build(Span::new(fixture), &Parser::default(), None),
                &HtmlInlineRenderer::new(),
            );

            assert_eq!(
                folded,
                golden_attributes_with(fixture, &Parser::default()),
                "fold diverged from the golden recording for {fixture:?}"
            );
        }
    }

    #[test]
    fn a_counter_directive_advances_and_displays_the_new_value() {
        let nodes = build(
            Span::new("{counter:n}-{counter:n}"),
            &Parser::default(),
            None,
        );

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            "1-2",
            "{nodes:?}"
        );
    }

    #[test]
    fn a_counter2_directive_advances_without_displaying() {
        let nodes = build(
            Span::new("{counter2:n}{counter:n}"),
            &Parser::default(),
            None,
        );

        // `counter2:n` advances the counter to `1` and splices no node;
        // `counter:n` then advances it again and displays `2`.
        assert_eq!(nodes.len(), 1);
        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            "2",
            "{nodes:?}"
        );
    }

    #[test]
    fn a_counter_directive_with_a_seed_starts_from_it() {
        let nodes = build(Span::new("{counter:n:9}"), &Parser::default(), None);

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            "9",
            "{nodes:?}"
        );
    }

    #[test]
    fn a_counter_directive_advances_in_true_document_order_across_a_span_boundary() {
        // Regression test: `apply_attribute_references` (called recursively
        // by `apply_attribute_references_recursive`) resolves a `Styled`
        // child's own content *before* its own level, so a naive
        // find-then-advance at match time would advance the directive nested
        // in the *later* span before the plain directive that precedes it in
        // the source — reversing the numbering. `resolve_in_document_order`
        // fixes this by resolving every directive, across the whole tree, in
        // one document-order pass first.
        let nodes = build(
            Span::new("{counter:n} *{counter:n}*"),
            &Parser::default(),
            None,
        );

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            "1 <strong>2</strong>",
            "{nodes:?}"
        );

        // The reverse arrangement (the span comes first in the source) must
        // stay correct too.
        let nodes = build(
            Span::new("*{counter:n}* {counter:n}"),
            &Parser::default(),
            None,
        );

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            "<strong>1</strong> 2",
            "{nodes:?}"
        );
    }

    // ---- `attribute-missing` drop / drop-line ------------------------------

    /// A default parser with `attribute-missing` set to `mode`, plus three
    /// resolvable attributes a fixture can mix with a missing reference:
    /// an ordinary one, one whose value carries a **newline**, and one whose
    /// value is itself **reference-shaped**.
    ///
    /// It also carries an explicitly **unset** attribute, which counts as
    /// missing just as a never-assigned one does (issue #1117), and a
    /// value-less **set** one, which does not.
    fn parser_with_missing_mode(mode: &str) -> Parser {
        use crate::parser::ModificationContext;

        Parser::default()
            .with_intrinsic_attribute("attribute-missing", mode, ModificationContext::Anywhere)
            .with_intrinsic_attribute("greeting", "Hello", ModificationContext::Anywhere)
            .with_intrinsic_attribute("two-lines", "a\nb", ModificationContext::Anywhere)
            .with_intrinsic_attribute("looks-like-a-ref", "{nope}", ModificationContext::Anywhere)
            .with_intrinsic_attribute_bool("unset-thing", false, ModificationContext::Anywhere)
            .with_intrinsic_attribute_bool("set-flag", true, ModificationContext::Anywhere)
    }

    /// Asserts that folding the single-pass tree for `source` reproduces the
    /// golden recording's output byte-for-byte under `attribute-missing=mode`.
    ///
    /// Each side gets its own independently-built parser: a fixture carrying a
    /// `counter` directive advances a real document counter on both, so
    /// sharing one would number them twice.
    fn assert_missing_mode_parity(source: &str, mode: &str) {
        let nodes = build(Span::new(source), &parser_with_missing_mode(mode), None);

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            golden_attributes_in(
                &format!("attribute_refs_missing_{mode}"),
                source,
                &parser_with_missing_mode(mode),
            ),
            "fold diverged under attribute-missing={mode} for {source:?}"
        );
    }

    #[test]
    fn fold_matches_the_string_pipeline_under_attribute_missing_drop() {
        // `AttributeMissing::Drop` removes the reference and, when that was
        // all the line contained, the line with it (Asciidoctor's
        // `reject_if_empty`).
        let fixtures = [
            // The reference goes; the rest of the line stays.
            "before {undefined-thing} after",
            "{undefined-thing} leads the line",
            "the line trails with {undefined-thing}",
            "two {undefined-thing} on {also-undefined} one line",
            // A resolvable reference beside a missing one.
            "{greeting}, {undefined-thing}!",
            // A reference-only line is dropped entirely, wherever it sits.
            "{undefined-thing}",
            "{undefined-thing}\nsecond line",
            "first line\n{undefined-thing}",
            "first line\n{undefined-thing}\nthird line",
            "first\n{undefined-thing}\n{also-undefined}\nlast",
            // A line the drop did *not* empty survives.
            "first line\nx{undefined-thing}\nthird line",
            "first line\n{undefined-thing} \nthird line",
            // A resolvable reference that empties a line does *not* drop it:
            // only a *missing* one arms the check.
            "first line\n{empty-value}\nthird line",
            // An escaped reference is never a missing reference, so it neither
            // drops nor arms the line check.
            "\\{undefined-thing}",
            "first\n\\{undefined-thing}\nlast",
            // An escaped reference on the *same* line as a missing one: the
            // literal text it leaves behind is what keeps the line from
            // counting as emptied.
            "\\{undefined-thing}{undefined-thing}",
            "first\n\\{a\\}{undefined-thing}\nlast",
            // A `counter` directive likewise leaves its digits behind, so the
            // line survives — while `counter2`, which displays nothing, leaves
            // the line as empty as the dropped reference did.
            "{counter:n}{undefined-thing}",
            "first\n{counter2:n}{undefined-thing}\nlast",
            // Beside other constructs on the same line.
            "*bold* and {undefined-thing} here",
            "a link:index.html[Docs] then {undefined-thing}",
            // Inside a single-line span: the reference goes, the span (and so
            // the line) stays.
            "*{undefined-thing}*",
            "_text {undefined-thing} more_",
            "a line with *{undefined-thing}* in it",
            // An expanded value carrying a newline of its own: both pipelines
            // split into lines *before* expanding, so the newline the value
            // introduces is never a line boundary either drop decision sees.
            "{two-lines} {undefined-thing}",
            "{two-lines}\n{undefined-thing}",
            "{undefined-thing}\n{two-lines}",
            "*{two-lines}* {undefined-thing}",
            // A value that is itself reference-shaped: neither pipeline
            // re-scans its own replacement, so the spliced `{nope}` stays
            // literal and arms nothing.
            "{looks-like-a-ref}",
            "_{looks-like-a-ref}_",
            "keep\n_{looks-like-a-ref}_\nkeep",
            "_{looks-like-a-ref}_ and {undefined-thing}",
            // An *explicitly unset* attribute is missing too, so it drops — and
            // empties its line — exactly as a never-assigned one does (issue
            // #1117). A value-less *set* attribute is not missing: it expands
            // to nothing without arming the line check.
            "before {unset-thing} after",
            "{unset-thing}",
            "first line\n{unset-thing}\nthird line",
            "{unset-thing} and {undefined-thing} on one line",
            "*{unset-thing}*",
            "first line\n{set-flag}\nthird line",
            "{set-flag}{unset-thing}",
        ];

        for fixture in fixtures {
            assert_missing_mode_parity(fixture, "drop");
        }
    }

    #[test]
    fn fold_matches_the_string_pipeline_under_attribute_missing_drop_line() {
        // `AttributeMissing::DropLine` removes the whole line a missing
        // reference sits on, whatever else the line carried.
        let fixtures = [
            "a line with {undefined-thing} in it",
            "{undefined-thing}",
            "{undefined-thing}\nsecond line",
            "first line\n{undefined-thing}",
            "first line\nblah blah {undefined-thing}\nall there is",
            "first\n{undefined-thing}\n{also-undefined}\nlast",
            "first\n{undefined-thing}\nmiddle\n{also-undefined}\nlast",
            // Two missing references on one line drop it once, not twice.
            "keep\n{undefined-thing} and {also-undefined}\nkeep",
            // A resolvable reference on a surviving line still expands.
            "{greeting}\n{undefined-thing}\n{greeting} again",
            // An escaped reference is not a missing reference: the line stays.
            "\\{undefined-thing} stays",
            "keep\n\\{undefined-thing}\nkeep too",
            // Other constructs on the dropped line go with it.
            "keep\n*bold* and {undefined-thing}\nkeep too",
            "keep\nlink:index.html[Docs] {undefined-thing}\nkeep too",
            // A missing reference nested in a *single-line* span drops the
            // enclosing line, exactly as line-based dropping removes the line
            // the span's rendered markup sits on.
            "*{undefined-thing}*",
            "keep\na *{undefined-thing}* span\nkeep too",
            "keep\n_outer *{undefined-thing}* inner_\nkeep too",
            // An expanded value carrying a newline of its own: both pipelines
            // split into lines *before* expanding, so the newline the value
            // introduces is never a line boundary either drop decision sees.
            "{two-lines} {undefined-thing}",
            "{two-lines}\n{undefined-thing}",
            "{undefined-thing}\n{two-lines}",
            "*{two-lines}* {undefined-thing}",
            "keep\n{two-lines} {undefined-thing}\nkeep too",
            // A value that is itself reference-shaped. Neither pipeline
            // re-scans its own replacement — `replace_all` never does — so the
            // spliced `{nope}` stays literal and is *not* a missing reference:
            // it neither drops its own line nor, from inside a span, the
            // enclosing one. This is why the span-drop detection runs ahead of
            // the splicing recursion (see `styled_drop_indices`).
            "{looks-like-a-ref}",
            "_{looks-like-a-ref}_",
            "keep\n_{looks-like-a-ref}_\nkeep",
            "keep\n{looks-like-a-ref}\nkeep",
            "_{looks-like-a-ref}_ and {undefined-thing}",
            "keep\n_a {looks-like-a-ref} b_\nkeep too",
            // An *explicitly unset* attribute is missing too, so it takes its
            // whole line with it exactly as a never-assigned one does (issue
            // #1117). A value-less *set* attribute is not missing: its line
            // survives, with the reference expanded to nothing.
            "keep\na line with {unset-thing} in it\nkeep too",
            "{unset-thing}",
            "keep\n*{unset-thing}*\nkeep too",
            "keep\n{unset-thing} and {undefined-thing}\nkeep too",
            "keep\n{set-flag}\nkeep too",
            "keep\n{set-flag} and {unset-thing}\nkeep too",
        ];

        for fixture in fixtures {
            assert_missing_mode_parity(fixture, "drop-line");
        }
    }

    #[test]
    fn a_reference_shaped_expansion_inside_a_span_does_not_drop_its_line() {
        // The regression the span-drop detection's own ordering guards
        // against, asserted directly rather than only through the corpus: the
        // spliced `{nope}` must reach the output literally, with its line
        // intact, exactly as `AttributeReplacer`'s single `replace_all` pass
        // leaves it.
        let source = "keep\n_{looks-like-a-ref}_\nkeep too";

        let nodes = build(
            Span::new(source),
            &parser_with_missing_mode("drop-line"),
            None,
        );

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            "keep\n<em>{nope}</em>\nkeep too",
            "{nodes:?}"
        );
    }

    #[test]
    fn a_counter_directive_survives_a_dropped_neighbouring_line() {
        // A `counter` directive advances during `resolve_in_document_order`,
        // which runs over the whole tree before any line is dropped — exactly
        // as `AttributeReplacer` advances a counter as its own line loop
        // reaches it. A directive on a *dropped* line has still advanced, so
        // the survivor after it numbers from there.
        let parser = parser_with_missing_mode("drop-line");
        let source = "{counter:n}\n{undefined-thing} {counter:n}\n{counter:n}";

        let nodes = build(Span::new(source), &parser, None);
        let folded = fold_html(&nodes, &HtmlInlineRenderer::new());

        assert_eq!(folded, "1\n3");

        // The golden recording, driven by its own independent parser (each
        // side advances the counter for real), agrees.
        assert_eq!(
            golden_attributes_in(
                "attribute_refs_missing_drop-line",
                source,
                &parser_with_missing_mode("drop-line"),
            ),
            folded
        );
    }

    #[test]
    fn a_dropped_line_leaves_honest_spans_on_the_survivors() {
        // Dropping a line is a matter of *which* source ranges are emitted:
        // every surviving node still borrows from `'src` with its own precise
        // line/col, including the re-emitted `\n` separator — which is the
        // byte that terminated the previous survivor (line 1 here), not the
        // one that terminated the dropped line — the honest per-node span a
        // post-hoc string recovery could not give.
        let parser = parser_with_missing_mode("drop-line");
        let source = "first\n{undefined-thing}\nthird";

        let nodes = build(Span::new(source), &parser, None);

        assert_eq!(nodes.len(), 3, "{nodes:?}");
        assert_text(&nodes[0], "first", 1, 1);
        assert_text(&nodes[1], "\n", 1, 6);
        assert_text(&nodes[2], "third", 3, 1);
    }

    #[test]
    fn a_real_documents_dropped_line_reaches_its_tree() {
        // End-to-end, through the real parse path: `attribute-missing` is read
        // off the document's own header, and `SubstitutionGroup::apply` clones
        // the parser to build each content's tree — so a real paragraph whose
        // middle line drop-line removes folds to exactly its golden
        // recording's rendered string. Golden tests elsewhere exercise the same
        // shape.
        use crate::blocks::{FindBlocks, IsBlock};

        let doc = Parser::default()
            .parse(":attribute-missing: drop-line\n\nFirst line.\nA {nope} line.\nThird line.\n");

        let blocks: Vec<_> = doc.descendant_blocks().collect();
        assert_eq!(blocks.len(), 1, "expected one paragraph: {blocks:?}");

        let rendered = blocks[0].rendered_content().unwrap();
        let inlines = blocks[0].inlines().unwrap();

        assert_eq!(rendered, "First line.\nThird line.");

        assert_eq!(
            super::super::fold_html(
                inlines,
                &HtmlInlineRenderer::new(),
                &Parser::default().render_context()
            ),
            rendered,
            "fold diverged from the rendered string for {inlines:?}"
        );
    }

    #[test]
    fn a_real_documents_prepended_attributes_step_reaches_its_tree() {
        // End-to-end, through the real parse path, for the AsciiDoc docs' own
        // `subs=attributes+` trick: a listing block whose substitution list
        // puts `attributes` *first* renders `pass:quotes[…]`'s stored markup
        // escaped, and the tree `SubstitutionGroup::apply` builds alongside it
        // must fold to exactly those bytes. A golden test exercises the same
        // shape (see `attribute_entry_substitutions`).
        use crate::blocks::{FindBlocks, IsBlock};

        let doc = Parser::default().parse(
            ":app-name: pass:quotes[MyApp^2^]\n\n[subs=attributes+]\n------\n{app-name}\n------\n",
        );

        let blocks: Vec<_> = doc.descendant_blocks().collect();
        assert_eq!(blocks.len(), 1, "expected one listing block: {blocks:?}");

        let rendered = blocks[0].rendered_content().unwrap();
        let inlines = blocks[0].inlines().unwrap();

        assert_eq!(rendered, "MyApp&lt;sup&gt;2&lt;/sup&gt;");

        assert_eq!(
            super::super::fold_html(
                inlines,
                &HtmlInlineRenderer::new(),
                &Parser::default().render_context()
            ),
            rendered,
            "fold diverged from the rendered string for {inlines:?}"
        );
    }

    #[test]
    fn a_missing_reference_inside_a_multi_line_span_is_a_documented_divergence() {
        // A `Styled` span is one opaque placeholder in the match string, so a
        // span straddling a line break hides the `\n`s a flat rendered string
        // would still show — and with them the line
        // correspondence a drop rests on. `MissingHandling::for_content`
        // therefore disables dropping for the whole content, leaving every
        // reference literal.
        let parser = parser_with_missing_mode("drop-line");
        let source = "_a\nb_ {undefined-thing}";

        let nodes = build(Span::new(source), &parser, None);
        let folded = fold_html(&nodes, &HtmlInlineRenderer::new());

        assert!(
            folded.contains("{undefined-thing}"),
            "the reference must be left literal: {folded:?}"
        );

        // The golden recording, by contrast, drops the line the reference sits
        // on — which here is the span's own second half.
        assert_eq!(
            golden_attributes_in("attribute_refs_missing_drop-line", source, &parser),
            "<em>a"
        );
    }

    #[test]
    fn a_missing_reference_inside_a_multi_line_span_diverges_under_drop_too() {
        // The same guard applies under `drop`: it is the line *correspondence*
        // that is unsound, not the drop rule, so both modes fall back.
        let parser = parser_with_missing_mode("drop");
        let source = "_a\n{undefined-thing}\nb_";

        let nodes = build(Span::new(source), &parser, None);
        let folded = fold_html(&nodes, &HtmlInlineRenderer::new());

        assert!(
            folded.contains("{undefined-thing}"),
            "the reference must be left literal: {folded:?}"
        );

        // The golden recording drops the (now empty) middle line from inside
        // the span's rendered markup.
        assert_eq!(
            golden_attributes_in("attribute_refs_missing_drop", source, &parser),
            "<em>a\nb</em>"
        );
    }
}
