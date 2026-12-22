//! The quoted-text substitution step.

use std::{borrow::Cow, ops::Range, sync::LazyLock};

use regex::Regex;

use super::{
    line_map::{self, Line},
    macros::image::{range_has_no_opaque_piece, range_is_verbatim},
    special_chars::Masked,
};
use crate::{
    HasSpan, Parser, Span,
    attributes::{Attrlist, AttrlistContext},
    inlines::{CharRef, InlineNode, RawForm, RawOrigin, SpanForm, StyleVariant, Styled},
    parser::{HtmlInlineRenderer, InlineRenderer, RenderContext},
    span::SpanCursor,
    strings::CowStr,
};

/// One quoted-text recognition rule: a [`StyleVariant`]/[`SpanForm`] pairing
/// and the pattern that recognizes it.
///
/// The pattern is compiled through `regex-automata`'s meta engine rather than
/// the `regex` crate's own wrapper of it, because the recognition sink's
/// candidate scan needs the one thing the wrapper does not expose: an
/// **anchored** search at an arbitrary offset (see [`find_matches`] below).
/// The syntax and match semantics are the `regex` crate's own — the wrapper is
/// a thin layer over this very engine. [`source`](Self::source) keeps the
/// pattern's text so the differential pin in this module's own tests can
/// compile the reference `regex::Regex` these matchers replaced and compare
/// the two match-for-match.
pub(crate) struct QuoteSub {
    pub(crate) variant: StyleVariant,
    pub(crate) form: SpanForm,
    pub(crate) pattern: regex_automata::meta::Regex,
    /// Read only by the differential pin in this module's own tests; the
    /// production matcher is [`pattern`](Self::pattern).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) source: &'static str,
}

/// Builds one [`QuoteSub`], compiling `source` with the same
/// `dot_matches_new_line` semantics `RegexBuilder` gave every quote pattern.
/// (The superscript and subscript patterns were built without the flag, but
/// neither contains a `.` metacharacter, so the flag is inert for them and
/// one shared configuration serves all twelve.)
fn quote_sub(variant: StyleVariant, form: SpanForm, source: &'static str) -> QuoteSub {
    #[allow(clippy::unwrap_used)]
    let pattern = regex_automata::meta::Regex::builder()
        .syntax(regex_automata::util::syntax::Config::new().dot_matches_new_line(true))
        .build(source)
        .unwrap();

    QuoteSub {
        variant,
        form,
        pattern,
        source,
    }
}

/// The ordered quoted-text recognition rules. The order is significant: it
/// encodes Asciidoctor's precedence (see [`QUOTE_SUBS`]).
pub(crate) fn quote_subs() -> &'static [QuoteSub] {
    &QUOTE_SUBS
}

// Adapted from QUOTE_SUBS in Ruby Asciidoctor implementation,
// found in https://github.com/asciidoctor/asciidoctor/blob/main/lib/asciidoctor.rb#L440.
//
// Translation notes:
// * The `\m` modifier on Ruby regex means the `.` pattern *can* match a new
//   line. We use the `.dot_matches_new_line(true)` option on `RegexBuilder` to
//   implement this instead.
// * The `(?!#{CG_WORD})` look-ahead syntax is not available in Rust regex. It
//   looks like the `\b{end-half}` pattern can take its place. (This pattern
//   requires that a non-word character or end of haystack follow the match
//   point.)
// * The constrained monospace sub's look-ahead `(?![#{CC_WORD}"'`])` is wider
//   than `\b{end-half}`, so its pattern *consumes* the one character after the
//   closing backtick instead, `(?:\z|[^\w"'`])`, and [`find_matches`] gives
//   that character back before using the match (see [`trailing_context_len`]).
//   Matching the character rather than rejecting the match afterward is what
//   lets the lazy body run on to a later backtick, as the look-ahead does: in
//   `` `foo`'s value and `bar` `` the span closes at the last backtick.
// * `#{CC_ALL}` just means any character (`.`).
// * Replace `#{QuoteAttributeListRxt}` with `\\[([^\\[\\]]+)\\]`. (This seems
//   preferable to having yet another level of backslash escaping.)
//
// Notes from the original Ruby implementation:
// * Unconstrained quotes can appear anywhere.
// * Constrained quotes must be bordered by non-word characters.
// * NOTE: These substitutions are processed in the order they appear here and
//   the order in which they are replaced is important.
static QUOTE_SUBS: LazyLock<Vec<QuoteSub>> = LazyLock::new(|| {
    vec![
        // **strong**
        quote_sub(
            StyleVariant::Strong,
            SpanForm::Unconstrained,
            r#"\\?(?:\[([^\[\]]+)\])?\*\*(.+?)\*\*"#,
        ),
        // *strong*
        quote_sub(
            StyleVariant::Strong,
            SpanForm::Constrained,
            r#"(^|[^\w&;:}])(?:\[([^\[\]]+)\])?\*(\S|\S.*?\S)\*\b{end-half}"#,
        ),
        // "`double-quoted`"
        quote_sub(
            StyleVariant::DoubleQuote,
            SpanForm::Constrained,
            r#"(^|[^\w&;:}])(?:\[([^\[\]]+)\])?"`(\S|\S.*?\S)`"\b{end-half}"#,
        ),
        // '`single-quoted`'
        //
        // Unlike its siblings, the boundary class excludes a backtick, as
        // Asciidoctor's does: `` `'`y`'` `` is monospace, not a quote.
        quote_sub(
            StyleVariant::SingleQuote,
            SpanForm::Constrained,
            r#"(^|[^\w&;:`}])(?:\[([^\[\]]+)\])?'`(\S|\S.*?\S)`'\b{end-half}"#,
        ),
        // ``monospaced``
        quote_sub(
            StyleVariant::Code,
            SpanForm::Unconstrained,
            r#"\\?(?:\[([^\[\]]+)\])?``(.+?)``"#,
        ),
        // `monospaced`
        //
        // Ruby's version ends in the look-ahead `(?![#{CC_WORD}"'`])`, which
        // the trailing `(?:\z|[^\w"'`])` stands in for by consuming the
        // character it inspects (see the translation notes above).
        quote_sub(
            StyleVariant::Code,
            SpanForm::Constrained,
            r#"(^|[^\w&;:"'`}])(?:\[([^\[\]]+)\])?`(\S|\S.*?\S)`(?:\z|[^\w"'`])"#,
        ),
        // __emphasis__
        quote_sub(
            StyleVariant::Emphasis,
            SpanForm::Unconstrained,
            r#"\\?(?:\[([^\[\]]+)\])?__(.+?)__"#,
        ),
        // _emphasis_
        quote_sub(
            StyleVariant::Emphasis,
            SpanForm::Constrained,
            r#"(^|[^\w&;:}])(?:\[([^\[\]]+)\])?_(\S|\S.*?\S)_\b{end-half}"#,
        ),
        // ##mark##
        quote_sub(
            StyleVariant::Mark,
            SpanForm::Unconstrained,
            r#"\\?(?:\[([^\[\]]+)\])?##(.+?)##"#,
        ),
        // #mark#
        quote_sub(
            StyleVariant::Mark,
            SpanForm::Constrained,
            r#"(^|[^\w&;:}])(?:\[([^\[\]]+)\])?#(\S|\S.*?\S)#\b{end-half}"#,
        ),
        // ^superscript^
        quote_sub(
            StyleVariant::Superscript,
            SpanForm::Unconstrained,
            r#"\\?(?:\[([^\[\]]+)\])?\^(\S+?)\^"#,
        ),
        // ~subscript~
        quote_sub(
            StyleVariant::Subscript,
            SpanForm::Unconstrained,
            r#"\\?(?:\[([^\[\]]+)\])?~(\S+?)~"#,
        ),
    ]
});

/// Reports whether `text` contains any character that could open a
/// character-replacement construct. A cheap pre-filter that lets a caller
/// skip the full pattern sweep when nothing replaceable is present.
pub(crate) fn maybe_has_replacements(text: &str) -> bool {
    REPLACEABLE_TEXT_SNIFF.is_match(text)
}

static REPLACEABLE_TEXT_SNIFF: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(r#"[&']|--|\.\.\.|\([CRT]M?\)"#).unwrap()
});

/// A single opaque codepoint standing in for a whole [`Styled`] span (produced
/// by an earlier sub) while a later sub matches at that span's level. Like the
/// `<strong>…</strong>` markup a completed span folds to, it is a single
/// non-word, non-space boundary character that a quote pattern treats as
/// opaque content.
///
/// The codepoint is an **ASCII** control character (U+0010 DATA LINK ESCAPE),
/// not a Private Use Area one, and the choice is load-bearing for throughput:
/// several shared patterns carry Unicode word-boundary assertions
/// (`\b{start-half}` / `\b{end-half}`), which the regex crate's lazy DFA
/// supports only while the haystack is pure ASCII — its first non-ASCII byte
/// makes the DFA quit and the whole search rerun on an engine that is more
/// than an order of magnitude slower. A PUA placeholder (three UTF-8 bytes)
/// put that byte in every level that contained any recognized construct, which
/// is exactly the text these patterns sweep hardest. Semantically the two are
/// interchangeable — the placeholder is located through each level's
/// [`Piece`] table, never by scanning for it, and both codepoints are
/// non-word, non-space, and match no pattern's own character classes — so the
/// ASCII pick costs nothing and keeps the sweep on the fast engine.
pub(super) const SPAN_PLACEHOLDER: char = '\u{10}';

/// The characters an enclosing construct's own rendering presents to the level
/// nested inside it — the bytes immediately before and after that level's own
/// text once the enclosing markup is rendered.
///
/// A quote pattern's boundary classes (`^`, `$`, and a `(^|[^\w&;:}])`-style
/// group) need to read the same characters a whole-content match would see at
/// that position, but a transducer matches one level at a time, where the same
/// position is instead the very start (or end) of that level's own haystack.
/// The two agree for a construct written at the content's own top level and
/// diverge for one written *inside* a span, where the enclosing rendering is
/// the span's opening `<strong>` (or `&#8220;`) rather than a start anchor:
/// ``` `"``end points``"` ``` renders
/// ``` `&#8220;`end points`&#8221;` ``` there — the inner backticks stay
/// literal, because the `;` ending the entity fails the monospace sub's own
/// boundary class — where a level matched in isolation sees `^` and wraps them
/// in a `<code>` span.
///
/// A `LevelContext` restores those two characters: the level's match string is
/// wrapped in them before a pattern is run over it, and every resulting offset
/// is mapped back with [`LevelContext::unshift`], so only *recognition*
/// changes and every range a caller goes on to slice stays in the level's own
/// coordinates.
///
/// [`post_replacements`](super::post_replacements) already reasoned this way
/// for its own `$` — a nested level "is always followed by its own closing
/// markup … so a ` +` ending a span is not at a line end there" — with a
/// boolean; this generalizes that one step's flag into the pair of characters
/// every step's patterns can read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LevelContext {
    /// The last character of the enclosing construct's *opening* markup, or
    /// `None` at the content's own top level (where a pattern's `^` is
    /// exactly right).
    before: Option<char>,

    /// The first character of the enclosing construct's *closing* markup, or
    /// `None` at the content's own top level.
    after: Option<char>,
}

impl LevelContext {
    /// The context a [`Ref`](InlineNode::Ref) node presents to its own display
    /// children: every reference the fold renders — a link, and a
    /// cross-reference in each of its resolved and unresolved forms — wraps
    /// them in an `<a …>…</a>` element.
    ///
    /// Only an order that runs `macros` *before* a step that descends into a
    /// reference's children reaches this at all (the built-in orders run it
    /// last but one, ahead of `post_replacements` alone). A deferred
    /// cross-reference — one whose target resolution has not yet filled the
    /// node's rendered text in — presents its own placeholder characters at
    /// that moment rather than the element's, which read the same to every
    /// boundary class in play: both are non-word, and neither is one of the
    /// `&;:}` a constrained quote excludes nor the space or line end a spaced
    /// em dash requires.
    pub(super) const INSIDE_REF: Self = Self {
        before: Some('>'),
        after: Some('<'),
    };
    /// The content's own top level: nothing encloses it, so a pattern's `^`
    /// and `$` anchor exactly where they should.
    pub(super) const ROOT: Self = Self {
        before: None,
        after: None,
    };

    /// The context a [`Styled`] span presents to its own children, given the
    /// context that span itself sits in.
    ///
    /// A span the built-in backend renders with **no markup of its own** — an
    /// unquoted span that ends up carrying neither a role nor an id, whose
    /// rendering is its body and nothing else — is transparent, so its
    /// children see whatever the span itself sees. That is right whenever the
    /// span is all its level holds; [`child_contexts`](Self::child_contexts)
    /// is the same answer sharpened by what stands *beside* it, for the two
    /// steps that can take it.
    pub(super) fn inside_styled(styled: &Styled<'_>, enclosing: Self) -> Self {
        match styled_boundaries(styled) {
            Some((before, after)) => Self {
                before: Some(before),
                after: Some(after),
            },

            None => enclosing,
        }
    }

    /// The context each node in `nodes` presents to its own children, one
    /// entry per node, given the context the level itself sits in.
    ///
    /// A [`Ref`](InlineNode::Ref) always presents
    /// [`INSIDE_REF`](Self::INSIDE_REF) and a [`Styled`] span whatever
    /// [`inside_styled`](Self::inside_styled) says; every other node kind has
    /// no children to match, and its entry — the enclosing context, unchanged
    /// — is never read.
    ///
    /// # A transparent span reads its siblings
    ///
    /// A **transparent** span wraps its children in nothing, so what they read
    /// is not the enclosing construct's markup but whatever stands *beside the
    /// span itself* once this level is rendered. Inheriting the
    /// enclosing context — what [`inside_styled`](Self::inside_styled) does on
    /// its own — is right only while the span is all its level holds; the
    /// moment a sibling precedes it, the haystack shows what that sibling
    /// rendered (`*x [width=10]#doc@example.org#*` presents the space `x `
    /// ends with, where the enclosing `<strong>`'s own `>` is one of the bare
    /// e-mail pattern's mismatch characters).
    ///
    /// The level's own **match string** already spells out what every node
    /// kind presents — a text run's bytes, a [`CharRef`]'s entity, and, for an
    /// opaque node, the [`SPAN_PLACEHOLDER`] wrapped in whatever
    /// [`styled_sibling_boundaries`] can say — so the character beside the
    /// span's own [`Piece`] is read straight out of it rather than recomputed
    /// per node kind, and the two cannot drift. Building that match string is
    /// worth it only when such a span is there, so it is built on demand:
    /// every other level answers from [`styled_boundaries`] alone, exactly as
    /// before.
    ///
    /// # Only the opening character
    ///
    /// A sibling supplies the **opening** character alone, for the reason
    /// [`shift`](Self::shift) gives one level in and then some. A pattern's
    /// *boundary* class reads one character and — where it consumes one, as a
    /// constrained quote's `(^|[^\w&;:}])` does — the replacer writes it back,
    /// which [`unshift`](Self::unshift)'s own clip reproduces by leaving the
    /// character with the sibling that owns it. A *delimiter* or a greedy body
    /// class swallows it instead, and what the replacer swallows it **deletes**
    /// — a character another level's node owns, which this level's rebuild
    /// cannot delete. So the closing half is dropped rather than
    /// half-supplied, leaving a construct whose own closing delimiter fell
    /// beside the span (`x[width=10]##d #c###`) exactly as divergent as it
    /// already was, never newly wrong.
    ///
    /// The same reasoning keeps the
    /// [`character replacements`](super::char_replacements) step off this
    /// entirely: its one boundary-reading rule is the spaced em dash, whose
    /// replacement *consumes* the spaces it matches on both sides, so even an
    /// opening character a sibling owns would be deleted here and written
    /// twice there. That step goes on inheriting through
    /// [`inside_styled`](Self::inside_styled), and
    /// `a_replacement_beside_a_transparent_span_is_a_documented_divergence`
    /// keeps its shape.
    ///
    /// # What a neighbour can be read as
    ///
    /// Because the answer is read out of the match string, it is exactly as
    /// good as what [`build_match_string`] could write there — so `masked` is
    /// passed straight through. A caller holding the extraction pass's
    /// identity gets the `>` a tag-rendered neighbour's own closing markup
    /// ends with, or the last character of a **transparent** neighbour's own
    /// body ([`transparent_sibling_boundaries`]); one that does not gets the
    /// bare [`SPAN_PLACEHOLDER`], which [`preceding_character`] reports as
    /// *nothing* rather than as a character. Both are right for what their
    /// caller knows, and the second is what this function answered before the
    /// identity reached it at all.
    pub(super) fn child_contexts(
        nodes: &[InlineNode<'_>],
        enclosing: Self,
        masked: Masked<'_>,
    ) -> Vec<Self> {
        // Which nodes are transparent spans, recorded as the first pass meets
        // them so that each span is probed ([`styled_boundaries`] renders an
        // unquoted one) once rather than once per question.
        let mut transparent = vec![false; nodes.len()];

        let mut contexts: Vec<Self> = nodes
            .iter()
            .zip(&mut transparent)
            .map(|(node, transparent)| match node {
                InlineNode::Styled(styled) => match styled_boundaries(styled) {
                    Some((before, after)) => Self {
                        before: Some(before),
                        after: Some(after),
                    },

                    // What [`inside_styled`](Self::inside_styled) answers for
                    // a span with no markup of its own.
                    None => {
                        *transparent = true;
                        enclosing
                    }
                },

                InlineNode::Ref(_) => Self::INSIDE_REF,

                _ => enclosing,
            })
            .collect();

        if !transparent.contains(&true) {
            return contexts;
        }

        let (s, pieces) = build_match_string(nodes, masked);

        // `build_match_string` contributes exactly one [`Piece`] per span (a
        // text run can contribute one per line), so each span's piece names
        // the span.
        for piece in &pieces {
            let (Some(InlineNode::Styled(styled)), Some(true), Some(context)) = (
                nodes.get(piece.node_index),
                transparent.get(piece.node_index).copied(),
                contexts.get_mut(piece.node_index),
            ) else {
                continue;
            };

            // Read from before the span's **own** opening character. A
            // transparent span presents its body's first character to whatever
            // precedes it ([`transparent_sibling_boundaries`]), and that
            // character sits between the neighbour and this piece — so the
            // lookup steps back over it to reach what the span's *children*
            // read, which is what precedes the span itself.
            let own = styled_sibling_boundaries(styled, masked)
                .0
                .map_or(0, char::len_utf8);

            context.before =
                preceding_character(&s, piece.s_start.saturating_sub(own)).or(context.before);
        }

        contexts
    }

    /// The haystack a pattern should be matched against for a level whose own
    /// match string is `s`, together with the byte length of the prefix
    /// [`unshift`](Self::unshift) removes again.
    ///
    /// At the top level this borrows `s` untouched, so the overwhelmingly
    /// common case allocates nothing.
    ///
    /// The two halves are applied independently, because a level can have an
    /// opening character without a closing one: an enclosing construct always
    /// presents both of its own or neither, but a **transparent** span's
    /// opening character comes from a *sibling*
    /// ([`child_contexts`](Self::child_contexts)) while its closing one stays
    /// the enclosing construct's — so `x[width=10]###c# d##` at the content's
    /// own top level carries the `x` its sibling ends with and still anchors
    /// `$` where the content itself ends. The reverse never arises, which is
    /// what lets the opening character gate the wrap.
    pub(super) fn haystack<'a>(&self, s: &'a str) -> (Cow<'a, str>, usize) {
        let Some(before) = self.before else {
            return (Cow::Borrowed(s), 0);
        };

        let prefix = before.len_utf8();

        let mut hay =
            String::with_capacity(s.len() + prefix + self.after.map_or(0, char::len_utf8));

        hay.push(before);
        hay.push_str(s);

        if let Some(after) = self.after {
            hay.push(after);
        }

        (Cow::Owned(hay), prefix)
    }

    /// [`haystack`](Self::haystack)'s counterpart for a step that maps no
    /// offsets back: it moves the level's own **pieces** into the haystack's
    /// coordinates instead, so every offset a caller goes on to use — a match
    /// range, a gate, a slice — is already in the one coordinate system the
    /// haystack itself is in.
    ///
    /// This is what the [`macros`](super::macros) step takes, where
    /// [`unshift`](Self::unshift) would not do: a macro family does not merely
    /// *report* ranges, it reads the match string's own bytes through
    /// [`Piece`]s ([`emit_range`], [`source_slice`],
    /// [`range_has_no_opaque_piece`]), so haystack offsets and level offsets
    /// cannot be allowed to coexist. Shifting the pieces removes the second
    /// coordinate system rather than translating between them.
    ///
    /// The context character belongs to no piece — it is the *enclosing*
    /// construct's, not this level's — so a range reaching it contributes
    /// nothing: [`emit_range`] finds no piece overlapping it (which is exactly
    /// [`unshift`](Self::unshift)'s own clip: a boundary prefix is text the
    /// enclosing span already carries), and every gate skips it as
    /// non-overlapping.
    ///
    /// # Only the opening character
    ///
    /// Unlike [`haystack`](Self::haystack), this applies the **opening** half
    /// alone, and the asymmetry is the point. A pattern's *boundary class*
    /// reads exactly one character, so one is all a level needs to answer it:
    /// `<strong>` ends in `>` and `&#8220;` in `;`, which is precisely what
    /// the auto-link's own `( ^ | [\ \t\p{Zs}] | [>\(\)\[\];"'] )` prefix
    /// group and the bare e-mail's `([\\>:/]?)` mismatch-prefix group inspect
    /// there.
    ///
    /// A macro *body* class, by contrast, consumes greedily rather than
    /// reading one character: the auto-link's own bare-URL body
    /// (`[^\s\[\]<]*`) excludes a `<` but not an `&`, so where the string
    /// pipeline's haystack presents a whole closing `&#8221;` for it to
    /// swallow, a level carrying one `&` would build a *different* wrong
    /// target rather than the same one. The closing character is therefore
    /// dropped rather than half-supplied — leaving that shape exactly as
    /// divergent as it already is (see
    /// `a_bare_url_at_an_entity_rendered_spans_closing_edge_is_a_documented_divergence`),
    /// never newly wrong.
    pub(super) fn shift(self, mut s: String, mut pieces: Vec<Piece>) -> (String, Vec<Piece>) {
        let Some(before) = self.before else {
            return (s, pieces);
        };

        // Wrapped in place rather than into a second string: the level owns
        // its match string here, so this reuses that allocation.
        s.insert(0, before);

        for piece in &mut pieces {
            piece.s_start += before.len_utf8();
        }

        (s, pieces)
    }

    /// Maps a range of the [`haystack`](Self::haystack) back into the level's
    /// own match string, clamping it to the level.
    ///
    /// A pattern may legitimately *consume* a context character — a
    /// constrained sub's boundary group is exactly that — but the character is
    /// not part of the level and has no node behind it, so it is clipped away
    /// rather than emitted: the boundary group is text the sub keeps anyway,
    /// and here the enclosing span already carries it.
    pub(super) fn unshift(prefix: usize, len: usize, range: Range<usize>) -> Range<usize> {
        let start = range.start.saturating_sub(prefix).min(len);
        let end = range.end.saturating_sub(prefix).min(len);

        start..end
    }
}

/// The two characters the **built-in** HTML backend places immediately around
/// a [`Styled`] span's body, or `None` when it wraps the body in nothing at
/// all.
///
/// Reading the *built-in* backend here is the same deliberate compromise
/// [`special_entity`] and [`replacement_entity`] already make: a custom
/// backend changes what the fold *emits*, not the recognition the AsciiDoc
/// patterns were written against, so recognition stays backend-independent.
/// Every variant but the unquoted one is decided by its own rendering shape —
/// a tag (`<strong>…</strong>`) or an entity pair (`&#8220;…&#8221;`) — rather
/// than by rendering it, which `styled_boundaries_match_the_built_in_renderer`
/// pins against the renderer itself; an unquoted span is the one whose shape
/// depends on what its attribute list resolves to, so it is rendered.
fn styled_boundaries(styled: &Styled<'_>) -> Option<(char, char)> {
    match styled.variant {
        // `&#8220;…&#8221;` / `&#8216;…&#8217;`.
        StyleVariant::DoubleQuote | StyleVariant::SingleQuote => Some((';', '&')),

        // A `<span …>` when the attribute list resolves to a role or an id,
        // and the body alone when it does not.
        StyleVariant::Unquoted => probe_styled_boundaries(styled),

        // Every other variant wraps the body in an HTML tag.
        _ => Some(('>', '<')),
    }
}

/// The two characters a [`Styled`] span's own rendering presents to its
/// **siblings** — the first character of its opening markup and the last of
/// its closing markup — or `None` when this module cannot say what a sibling
/// reads there.
///
/// This is [`styled_boundaries`]'s mirror image, one level out. That function
/// answers what a span presents to the level *inside* it (the last character
/// of its opening markup and the first of its closing one, carried by a
/// [`LevelContext`]); this one answers what the same span presents to the
/// nodes *beside* it at its own level, where
/// [`build_match_string`] otherwise stands the whole span in as one opaque
/// [`SPAN_PLACEHOLDER`] belonging to no boundary class at all. A rendered
/// span's own markup is what a following/preceding construct actually reads
/// there — a following one reads `>` where the span rendered a tag and `;`
/// where it rendered a smart quote's `&#8221;`, and a preceding one reads `<`
/// or `&`.
///
/// # An extraction-pass wrapper is not a rendered span
///
/// A [`Styled`] node reaching [`build_match_string`] is not necessarily one
/// whose markup has actually been rendered: the passthrough-extraction pass
/// builds one of its own for an attribute-list-prefixed passthrough
/// (`[quotes]++text++`, `` [x-]`text` ``), standing in as a **placeholder**
/// for content masked out and restored later, rather than as markup, for
/// every step this module runs. A sibling reads that placeholder's own
/// characters, which are exactly what the bare [`SPAN_PLACEHOLDER`] already
/// reads as to every class in play (both are non-word, in none of `&;:}`,
/// `[>\(\)\[\];"']`, or `[\\>:/]`), so such a wrapper keeps the bare
/// placeholder — not as an approximation, but because that is the right
/// answer.
///
/// Telling one apart from a genuinely rendered span needs the *identity*
/// [`masked_locations`](super::special_chars::masked_locations) collects
/// before any step runs, which `masked` carries here. Where a caller does not
/// hold it ([`Masked::UNKNOWN`]), no tag-rendered span is classified — the
/// answer this function gave before the identity reached it.
///
/// The two **entity**-rendered variants need no such check and are answered
/// either way: the extraction pass builds neither smart-quote variant, so a
/// [`DoubleQuote`](StyleVariant::DoubleQuote) or
/// [`SingleQuote`](StyleVariant::SingleQuote) node can only have come from the
/// quotes step, which really does render `&#8220;…&#8221;`.
///
/// # A transparent span presents its own body
///
/// A span the built-in backend renders with **no markup of its own** — an
/// unquoted span whose attribute list resolves to neither a role nor an id —
/// wraps its body in nothing, so what a sibling reads there is that *body*:
/// rendering `[width=10]##x ##https://example.org` holds `x ` where the span
/// stands as one opaque placeholder, and links on the space the body ends
/// with.
/// [`transparent_sibling_boundaries`] answers that pair from the span's own
/// children, and the identity gates it for exactly the reason it gates a tag:
/// `[width=10]++x ++` is an extraction wrapper that renders its body and
/// nothing else, and what a sibling reads *there* is the same placeholder a
/// bare, unclassified span already reads as.
///
/// # Two halves, answered independently
///
/// The pair is two [`Option`]s rather than one option of a pair, because a
/// transparent span's halves are read from opposite ends of its body and
/// either can be a character this module cannot describe while the other is
/// not. Every markup-rendering variant goes on answering both or neither.
fn styled_sibling_boundaries(
    styled: &Styled<'_>,
    masked: Masked<'_>,
) -> (Option<char>, Option<char>) {
    match styled.variant {
        // `&#8220;…&#8221;` / `&#8216;…&#8217;`, whichever step built them —
        // and only the quotes step can. See this function's own scope note.
        StyleVariant::DoubleQuote | StyleVariant::SingleQuote => (Some('&'), Some(';')),

        // Every other variant wraps its body in a tag, which is also the shape
        // the passthrough-extraction pass's own wrapper takes — so answering
        // one turns on whether this node is such a wrapper, which only the
        // identity `masked` carries can say. A wrapper that renders its body
        // and nothing else is covered by the same guard, for the same reason.
        _ if !masked.renders_to_its_siblings(styled.location) => (None, None),

        // The one variant whose rendering shape its attribute list decides:
        // a `<span …>` when that resolves to a role or an id, and the body
        // alone when it does not — which presents the body's own two outer
        // characters.
        StyleVariant::Unquoted => match probe_styled_sibling_boundaries(styled) {
            Some((before, after)) => (Some(before), Some(after)),

            None => transparent_sibling_boundaries(&styled.children, masked),
        },

        _ => (Some('<'), Some('>')),
    }
}

/// The two characters an opaque node's rendering presents to its siblings, as
/// [`build_match_string`] wraps them around the node's [`SPAN_PLACEHOLDER`]:
/// a [`Styled`] span's come from [`styled_sibling_boundaries`], and a node an
/// **earlier macro family** built — an inline image or icon, a UI macro, a
/// link or cross reference, an inline anchor — always renders as a tag in the
/// built-in backend, so it presents `<` and `>` exactly as the rendered markup
/// Asciidoctor's later macro patterns match over does. That is what lets
/// `image:a.png[]https://x.y` auto-link the URL on the image's closing `>`, and
/// what keeps the bare e-mail pattern's `>` mismatch prefix in force after a
/// link (`https://a.b[x]doc@example.org`).
///
/// Every other node kind (an index term, which may render nothing, a `Raw`
/// leaf, a footnote, …) keeps the bare placeholder.
fn opaque_sibling_boundaries(
    node: &InlineNode<'_>,
    masked: Masked<'_>,
) -> (Option<char>, Option<char>) {
    match node {
        InlineNode::Styled(styled) => styled_sibling_boundaries(styled, masked),

        InlineNode::Image(_) | InlineNode::Ui(_) | InlineNode::Ref(_) | InlineNode::Anchor(_) => {
            (Some('<'), Some('>'))
        }

        _ => (None, None),
    }
}

/// [`styled_sibling_boundaries`] for a **transparent** span — one whose
/// rendering is its body and nothing else — whose two outer characters are its
/// children's rather than any markup of its own.
///
/// Those characters are already spelled out in the children's own **match
/// string**, which is the one place every node kind's presented bytes are
/// written down (a text run's, a [`CharRef`]'s entity, and a nested opaque
/// node's placeholder wrapped in whatever this function's own caller can say)
/// — the same reason [`LevelContext::child_contexts`] reads a level's siblings
/// out of it rather than recomputing them per node kind, and the reason the two
/// cannot drift. The recursion terminates on the tree: a transparent span
/// nested inside this one answers from *its* children.
///
/// A [`SPAN_PLACEHOLDER`] at either edge reports **nothing** rather than a
/// character, the line [`preceding_character`] draws for the same reason: it is
/// what [`build_match_string`] writes for a node this module cannot describe,
/// so reporting it would manufacture an answer rather than sharpen one.
fn transparent_sibling_boundaries(
    children: &[InlineNode<'_>],
    masked: Masked<'_>,
) -> (Option<char>, Option<char>) {
    let (s, _) = build_match_string(children, masked);

    let mut chars = s.chars();

    let before = chars.next().filter(|ch| *ch != SPAN_PLACEHOLDER);

    // A one-character body presents that same character on both sides: `next`
    // has already consumed it, so the closing half falls back to what the
    // opening one read.
    let after = chars
        .next_back()
        .filter(|ch| *ch != SPAN_PLACEHOLDER)
        .or(before);

    (before, after)
}

/// [`styled_sibling_boundaries`] for a span whose rendering shape is not
/// decided by its variant alone: renders it through the built-in backend
/// around a probe body and reads the characters that land at the two outer
/// edges. A span that wraps its body in nothing has neither.
fn probe_styled_sibling_boundaries(styled: &Styled<'_>) -> Option<(char, char)> {
    let (before, after) = probe_styled_boundaries_markup(styled);

    before.chars().next().zip(after.chars().next_back())
}

/// The character a level's own match string `s` holds immediately before byte
/// offset `at`, or `None` where this module cannot say what character is
/// there — because nothing precedes that offset, or because what does is
/// an unclassified opaque node.
///
/// This is how a **transparent** span's children learn what precedes the span
/// (see [`LevelContext::child_contexts`]): the match string is the one place
/// every node kind's presented bytes are already spelled out, so reading the
/// character out of it cannot drift from what a pattern matching at this level
/// would read there.
///
/// # A bare placeholder is not an answer
///
/// [`SPAN_PLACEHOLDER`] is what [`build_match_string`] writes for a node whose
/// rendering this module cannot describe — everything
/// [`styled_sibling_boundaries`] declines to classify, which with the
/// extraction pass's identity in hand is the pass's own wrapper (tag-rendered
/// or transparent alike) and, without it, every span but the two
/// entity-rendered ones. Reporting it here would *manufacture* a
/// character where the level previously read its own start anchor, which is a
/// different answer rather than a better one — and for a wrapper it would be
/// the wrong one, since a sibling there reads the wrapper's own placeholder
/// character, which the auto-link's own prefix group rejects exactly as `^`
/// is accepted.
/// So an unclassified neighbour reports nothing and the span goes on
/// inheriting, leaving that shape exactly as it already was — the same line
/// [`styled_sibling_boundaries`] draws, for the same reason.
fn preceding_character(s: &str, at: usize) -> Option<char> {
    // Every offset a caller passes is one this module itself pushed into `s`,
    // so the lookup always lands on a character boundary within it; the crate
    // forbids `unwrap`, so that is spelled `unwrap_or_default` rather than as a
    // branch no input reaches.
    s.get(..at)
        .unwrap_or_default()
        .chars()
        .next_back()
        .filter(|ch| *ch != SPAN_PLACEHOLDER)
}

/// [`styled_boundaries`] for a span whose rendering shape is not decided by
/// its variant alone: renders it through the built-in backend around a probe
/// body and reads the characters that land beside it.
fn probe_styled_boundaries(styled: &Styled<'_>) -> Option<(char, char)> {
    let (before, after) = probe_styled_boundaries_markup(styled);

    before.chars().next_back().zip(after.chars().next())
}

/// The **opening** and **closing** markup the built-in backend places around a
/// [`Styled`] span's body, recovered by rendering the span around a probe body
/// and splitting on it.
///
/// Both boundary functions read this one pair from opposite ends:
/// [`styled_boundaries`] takes the last character of the opening run and the
/// first of the closing one (what the level *inside* the span sees), and
/// [`styled_sibling_boundaries`] takes the first character of the opening run
/// and the last of the closing one (what a *sibling* sees).
fn probe_styled_boundaries_markup(styled: &Styled<'_>) -> (String, String) {
    // A NUL never appears in a rendered attribute value, so the probe is
    // unambiguous.
    const PROBE: &str = "\u{0}";

    // The built-in backend's `render_styled` reads nothing off the context, so
    // any context will do; one taken from a default parser, once, saves taking
    // a fresh one per probe.
    static PROBE_CONTEXT: LazyLock<RenderContext> =
        LazyLock::new(|| crate::Parser::default().render_context());

    let mut rendered = String::new();

    HtmlInlineRenderer::new().render_styled(styled, PROBE, &PROBE_CONTEXT, &mut rendered);

    // The renderer always emits the body, so the probe is always there; the
    // `unwrap_or_default` spells that lookup without a branch no input reaches,
    // and an absent probe would read as "no markup of its own" — the same
    // answer a span that wraps its body in nothing already gives.
    let (before, after) = rendered.split_once(PROBE).unwrap_or_default();

    (before.to_string(), after.to_string())
}

/// The quoted-text substitution, as a node transducer: each shared
/// [`quote_subs`] rule is applied to the tree in order (its order encodes
/// Asciidoctor's precedence), wrapping every matched run in a [`Styled`] span.
///
/// `root` is the whole-content source span; every node's precise `location` is
/// sliced from it. `parser` parses an attributed quote's attribute list.
///
/// While the content is one lone [`Text`](InlineNode::Text) node — every
/// level's shape until some sub first matches, and a plain paragraph's shape
/// through the whole loop — the per-sub [`level_may_match_sub`] answer is
/// read off a [`marker_mask`] computed **once** from that node's value
/// instead of one `contains` scan per marker per sub: thirteen subs re-answer
/// "is my marker byte present?" from one pass over the text. The mask is
/// keyed to the value's own address and length, so a sub that changes the
/// level (or replaces the value, as an unescape does) simply misses the key
/// and the next sub's turn recomputes it.
///
/// The top level's **match string** is likewise built once and reused across
/// subs while nothing has changed it — the same one-build-serves-every-rule
/// idea the character-replacements step's rule loop already applies — through
/// the [`LevelStrings`] slot [`match_level`] fills and invalidates; see
/// [`apply_quote_sub`] for how a nested change stales it.
pub(super) fn apply_quotes<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    level: &mut Option<LevelStrings>,
) -> Vec<InlineNode<'src>> {
    let mut nodes = nodes;
    let mut cached_mask: Option<(usize, usize, u8)> = None;

    for sub in quote_subs() {
        if let Some(value) = single_text_value(&nodes) {
            let key = (value.as_ptr() as usize, value.len());

            let mask = match cached_mask {
                Some((ptr, len, mask)) if (ptr, len) == key => mask,
                _ => {
                    let mask = marker_mask(value);
                    cached_mask = Some((key.0, key.1, mask));
                    mask
                }
            };

            // The same answer `level_may_match_sub` gives for a lone `Text`
            // node — every marker byte present somewhere in the value — read
            // off the mask. A sub ruled out here matches nothing and has
            // nothing to descend into, so its whole turn is skipped, and the
            // level (and with it the cached match string) is untouched.
            if !sub_markers(sub.variant)
                .iter()
                .all(|&marker| mask & marker_bit(marker) != 0)
            {
                continue;
            }
        }

        apply_quote_sub(sub, &mut nodes, root, parser, LevelContext::ROOT, level);
    }

    nodes
}

/// A level's reconstructed match string and its [`Piece`] map — one
/// [`build_match_string`] result (under [`Masked::UNKNOWN`]), held so a rule
/// loop — or, for the **root** level, the whole run of step families that
/// build under that same mask (see `build_for_group`'s shared slot) — can
/// reuse it while nothing has changed the level it describes. Whoever
/// changes the level it describes empties (or refreshes) the slot.
pub(super) type LevelStrings = (String, Vec<Piece>);

/// The bit [`marker_mask`] records the presence of `marker` under, or `0` for
/// a character that is not one of the eight [`sub_markers`] characters (which
/// no [`QuoteSub`] then asks about; `every_quote_sub_marker_has_a_mask_bit`
/// pins that no marker answers `0` here).
fn marker_bit(marker: char) -> u8 {
    match marker {
        '*' => 1 << 0,
        '"' => 1 << 1,
        '\'' => 1 << 2,
        '`' => 1 << 3,
        '_' => 1 << 4,
        '#' => 1 << 5,
        '^' => 1 << 6,
        '~' => 1 << 7,
        _ => 0,
    }
}

/// One pass over `text` recording which of the eight [`sub_markers`]
/// characters occur in it, as a bitmask of [`marker_bit`]s. Each marker is a
/// single ASCII character, so byte presence and character presence coincide —
/// which is also why probing byte-by-byte cannot miss one: a marker byte
/// never occurs inside a multi-byte character's encoding, and a non-ASCII
/// byte read as a `char` is a Latin-1 character no marker equals.
fn marker_mask(text: &str) -> u8 {
    let mut mask = 0u8;

    for b in text.bytes() {
        mask |= marker_bit(b as char);
    }

    mask
}

/// Applies one [`QuoteSub`] to `nodes`, first descending into the [`Styled`]
/// spans earlier subs created (so this sub can match *inside* them — the
/// nesting case), then matching and wrapping at this level.
///
/// `ctx` is the boundary context this level sits in (see [`LevelContext`]);
/// a span's own children are matched in the context that span's rendering
/// presents — or, for a span that renders no markup of its own, the one its
/// **siblings** present ([`LevelContext::child_contexts`]) — which is what
/// keeps a sub matching *inside* an earlier sub's span reading the same
/// characters a whole-content match would see there.
///
/// `level` is this level's [`LevelStrings`] slot, and the returned flag says
/// whether anything in this level's subtree changed. A **child's** change can
/// reshape what this level's match string holds — a transparent span's
/// placeholder is wrapped in its body's own outer characters — so a changed
/// descent stales the slot before [`match_level`] reads it; each child level
/// gets a fresh throwaway slot, since nothing outlives one sub's visit there.
fn apply_quote_sub<'src>(
    sub: &QuoteSub,
    nodes: &mut Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    ctx: LevelContext,
    level: &mut Option<LevelStrings>,
) -> bool {
    // Recurse into the spans produced by earlier subs *before* matching at this
    // level. A span this sub itself creates below is therefore never revisited
    // by the same sub (a sub runs once per level). A level
    // with no such span — the common leaf-only case, visited once per sub —
    // has nothing to descend into, so it skips the context derivation and the
    // walk over its nodes entirely.
    //
    // The descent mutates each span's children in place rather than moving
    // every node through a rebuild of the level's vector: only the one field
    // the recursion refines changes hands, and the level's other nodes are
    // never touched. This loop runs once per sub, so what it avoids is
    // moving every node of every span-bearing level once per sub in
    // `quote_subs`'s list.
    //
    // A span whose children this sub cannot change is not descended into at
    // all ([`sub_may_change_span`]), and a level holding no other kind of span
    // skips the context derivation too. That derivation renders every span
    // through the built-in backend ([`styled_boundaries`]), once per sub, so a
    // level dense with spans whose bodies hold none of this sub's markers
    // (`[x]+a+ ` repeated, whose bodies are masked placeholders) would
    // otherwise pay a render per span per sub for descents that each return
    // at once.
    let mut changed = false;

    if nodes
        .iter()
        .any(|node| matches!(node, InlineNode::Styled(styled) if sub_may_change_span(styled, sub)))
    {
        let contexts = LevelContext::child_contexts(nodes, ctx, Masked::UNKNOWN);

        for (node, inner) in nodes.iter_mut().zip(contexts) {
            if let InlineNode::Styled(styled) = node
                && sub_may_change_span(styled, sub)
            {
                let mut child_level = None;
                changed |= apply_quote_sub(
                    sub,
                    &mut styled.children,
                    root,
                    parser,
                    inner,
                    &mut child_level,
                );
            }
        }
    }

    if changed {
        *level = None;
    }

    changed | match_level(sub, nodes, root, parser, ctx, level)
}

/// Reports whether [`apply_quote_sub`] descending into `styled` with `sub`
/// could change anything — `false` only where that descent provably returns
/// at once, unchanged, so skipping it is exact rather than a heuristic.
///
/// A child level holding a span of its own is always descended into (that
/// span's children are a further level this answer does not look at). One
/// holding none has nothing to descend into, so its whole visit is
/// [`match_level`], whose first act is the [`level_may_match_sub`] gate tested
/// here: the children's own context — the one input this skips computing —
/// is never read before it.
fn sub_may_change_span(styled: &Styled<'_>, sub: &QuoteSub) -> bool {
    styled
        .children
        .iter()
        .any(|child| matches!(child, InlineNode::Styled(_)))
        || level_may_match_sub(&styled.children, sub)
}

/// One leaf/opaque node's placement in a level's reconstructed match string.
#[derive(Clone)]
pub(super) struct Piece {
    /// Index of the node in the level's node vector.
    pub(super) node_index: usize,

    /// Byte offset where this piece begins in the match string.
    pub(super) s_start: usize,

    /// Byte length of this piece in the match string.
    pub(super) s_len: usize,

    /// Absolute source byte offset of the node's `location`.
    pub(super) src_offset: usize,

    /// Byte length of the node's `location` source.
    pub(super) src_len: usize,

    /// Whether the piece is indivisible. Only a verbatim
    /// [`Text`](InlineNode::Text) run or a [`synthesized`](Self::synthesized)
    /// one can be split by a match boundary; everything else
    /// ([`CharRef`](InlineNode::CharRef) entities, opaque spans) is atomic.
    pub(super) atomic: bool,

    /// Whether the piece is a [`Text`](InlineNode::Text) run whose `value`
    /// was synthesized (an attribute expansion, a `counter` directive, …) —
    /// its `value` differs from `location.data()`, so unlike a verbatim run
    /// its match-string bytes do **not** correspond one-to-one with source
    /// bytes. It contributes its `value` to the match string so a later step
    /// (character replacements, macros) can still recognize a
    /// construct inside it, but a match landing here has no honest `'src`
    /// slice: [`emit_range`] slices the node's *value* instead of its
    /// location, and [`s_to_src`] falls back to the piece's whole node span
    /// (its coarse fallback) rather than a proportional one.
    ///
    /// The exception is a run that lines up with its source line by line (see
    /// [`line_map`]): a CRLF source, lines that lost a comment line or their
    /// indent, or a single line that lost its indent or whose source runs on
    /// over a comment line below it. Such a run is laid down as one
    /// [`exact`](Self::exact) piece per line, with a one-byte piece for each
    /// line feed between them, so its boundaries do map back honestly. Each of
    /// those pieces is still `synthesized`, as its node is.
    pub(super) synthesized: bool,

    /// Whether this [`synthesized`](Self::synthesized) piece is one line of a
    /// run that lines up with its source line by line, so its match-string
    /// bytes *do* correspond one-to-one with its `src_len` source bytes:
    /// [`s_to_src`] maps a boundary inside it as it does one inside a verbatim
    /// run. A gate that rejects a synthesized piece still rejects it, so
    /// whether a construct inside the run is recognized is unchanged; only
    /// where its nodes say they are is.
    pub(super) exact: bool,
}

/// The run of `pieces` that overlaps the match-string range `range` — exactly
/// the pieces with `s_start + s_len > range.start && s_start < range.end`, in
/// order — found by binary search rather than by walking the whole level.
///
/// The macro families' gates and value rebuilds (`range_is_restorable` and its
/// siblings, `restore_masked_passthroughs`, the tokened-bracket walks) each
/// ask about one match's own range, so a walk that visits every piece of the
/// level and skips the ones outside that range makes a level of *n* matches
/// cost O(*n*²). A paragraph dense with `<<id>>` shorthands is the worst case:
/// each one contributes four [`CharRef`](InlineNode::CharRef) pieces
/// (`&lt;&lt;` … `&gt;&gt;`) of its own, so the piece count grows with the
/// match count.
///
/// Sound because a level's pieces are **ordered and disjoint** in the match
/// string: [`build_match_string`] appends each at the string's current end
/// (only an opaque span's boundary characters, which belong to no piece, ever
/// fall between two), and every later rewrite — `LevelContext::shift`, the
/// `image:` family's `widen_masked_pieces` — moves them in order. So both
/// `s_start` and `s_start + s_len` are non-decreasing along the slice, and
/// each half of the overlap test is a prefix predicate `partition_point`
/// answers. That holds for an empty or inverted range too, so the result is
/// always exactly the set the linear test selects — which
/// [`emit_range_from`] and `emit_range_recursing_footnotes` rely on in the
/// same way.
pub(super) fn overlapping_pieces<'p>(pieces: &'p [Piece], range: &Range<usize>) -> &'p [Piece] {
    let lo = pieces.partition_point(|piece| piece.s_start + piece.s_len <= range.start);
    let rest = pieces.get(lo..).unwrap_or_default();

    let hi = rest.partition_point(|piece| piece.s_start < range.end);
    rest.get(..hi).unwrap_or_default()
}

/// Matches `sub` once at this level, wrapping each accepted match in a
/// [`Styled`] span and leaving everything else in place. Returns whether the
/// level changed.
///
/// `level` is the level's [`LevelStrings`] slot: an empty slot is filled by
/// building the match string, a filled one is reused as-is — the caller
/// guarantees it still describes `nodes` — and a rebuild empties it again,
/// since the rebuilt level is no longer the one it described. A sub that
/// matches nothing therefore leaves a *filled* slot behind for the next sub's
/// turn, which is the whole point: most subs match nothing.
fn match_level<'src>(
    sub: &QuoteSub,
    nodes: &mut Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    ctx: LevelContext,
    level: &mut Option<LevelStrings>,
) -> bool {
    // Cheap pre-filter, taken *before* the match string is materialized: if
    // this sub's own marker character(s) (see `sub_markers`) are not present
    // anywhere at this level, `sub` cannot possibly match, so skip the build
    // (and its allocations) entirely — see `level_may_match_sub`'s own doc
    // comment for why this is sub-specific rather than one gate shared by
    // every sub in `quote_subs`.
    if !level_may_match_sub(nodes, sub) {
        return false;
    }

    let (s, pieces) = {
        let entry = level.get_or_insert_with(|| build_match_string(nodes, Masked::UNKNOWN));
        (&entry.0, &entry.1)
    };

    // The pattern runs over the level wrapped in its enclosing construct's own
    // boundary characters, and every offset it reports is mapped back into the
    // level's own coordinates (see [`LevelContext`]).
    let (haystack, prefix) = ctx.haystack(s);

    let accept = |m: QuoteMatch| {
        let m = m.unshift(prefix, s.len());
        attrlist_is_readable(nodes, pieces, &m).then_some(m)
    };

    // The hosts' rebuilt children, for the matches that open inside one of
    // this level's spans ([`reopening_matches`]).
    let mut reopened = Vec::new();

    let matches: Vec<QuoteMatch> = if nodes.iter().any(|node| may_host_reopening(node, sub)) {
        reopening_matches(
            sub,
            nodes,
            pieces,
            (&haystack, prefix),
            (&mut MatchScan::new(sub, &haystack), &accept),
            parser,
            &mut reopened,
        )
    } else {
        find_matches(sub, &haystack)
            .into_iter()
            .filter_map(accept)
            .collect()
    };

    if matches.is_empty() && reopened.is_empty() {
        return false;
    }

    for (index, children) in reopened {
        if let Some(InlineNode::Styled(host)) = nodes.get_mut(index) {
            host.children = children;
        }
    }

    if !matches.is_empty() {
        *nodes = rebuild_level(std::mem::take(nodes), pieces, s, &matches, root, parser);
    }

    *level = None;

    true
}

/// Reports whether `node` is a span a match of `sub` could open inside and
/// close after, at the level holding it ([`reopening_matches`]) — a cheap,
/// necessary condition only.
///
/// The span must render the same closing markup as the span `sub` builds,
/// which only its own variant can (an attributed `mark` becomes an unquoted
/// `<span>`, so either may host a `mark`); it must render markup at all; it
/// must not be the extraction pass's passthrough wrapper, whose body is a
/// placeholder; and one of its own text children must hold `sub`'s opening
/// delimiter.
fn may_host_reopening(node: &InlineNode<'_>, sub: &QuoteSub) -> bool {
    let InlineNode::Styled(host) = node else {
        return false;
    };

    let variant_fits = host.variant == sub.variant
        || (sub.variant == StyleVariant::Mark && host.variant == StyleVariant::Unquoted);

    let delim = candidate_needle(sub.variant, sub.form);

    variant_fits
        && host.passthrough.is_none()
        && styled_boundaries(host).is_some()
        && host.children.iter().any(|child| {
            matches!(child, InlineNode::Text { value, .. }
                    if memchr::memmem::find(value.as_bytes(), delim).is_some())
        })
}

/// Merges into `scan`'s matches at this level the ones that open **inside** a
/// span at this level and close **after** it, as Asciidoctor's own pass over
/// the rendered string makes them (#1669, item 4).
///
/// Asciidoctor runs each quote pattern over the text earlier patterns have
/// already rewritten. In `***x***`, the unconstrained `**…**` gives
/// `<strong>*x</strong>*`, and the constrained `*…*` then matches
/// `*x</strong>*`: its boundary class accepts the `>` ending `<strong>`, and
/// its lazy body runs on through `</strong>` to the last `*`. That match opens
/// inside the first span and closes in the level around it, so a pass that
/// matches one level at a time, with the span as one placeholder, never sees
/// it.
///
/// The text Asciidoctor gives is `<strong>` `<strong>` `x` `</strong>`
/// `</strong>` — and, in general, the host's opening markup, the host's
/// children before the new opening delimiter, the new span's opening markup,
/// the host's remaining children, the **host's** closing markup, this level's
/// nodes up to the closing delimiter, and the **new span's** closing markup.
/// That is a well-nested tree exactly when the two closing markups are the
/// same: then the first closes the new span, the second closes the host, and
/// the tree is the host, extended over this level's nodes up to the closing
/// delimiter, holding the new span over its own children after the opening
/// one. So that is what this builds, and only then: where the two differ
/// (`**_a** b_` gives `<strong><em>a</strong> b</em>`), Asciidoctor's markup
/// is mis-nested, no tree can hold it, and the match is not made — the same
/// boundary `crossed_delimiters_are_a_documented_divergence` draws. An escaped
/// match (`**\*x***`) wraps nothing and only drops its backslash, so it needs
/// no such check.
///
/// The new span's location runs from its opening delimiter to the end of the
/// host's own children, and the host's grows to the end of the closing
/// delimiter, so every node stays inside its parent and beside its siblings;
/// the host's own closing delimiter, between the two, belongs to neither.
///
/// Matches are merged in Asciidoctor's left-to-right order. A span that an
/// ordinary match at this level already covers hosts nothing. A reopening
/// match takes precedence over an ordinary one that starts after the host
/// (it starts earlier, inside the host), and the scan then resumes where it
/// ends, as `gsub` does: in `***a** *b* c` it closes on the `*` ending `*b`.
///
/// The host's children are rebuilt here, into `reopened`; the caller installs
/// them before the level's own rebuild extends the host.
fn reopening_matches<'src>(
    sub: &QuoteSub,
    nodes: &[InlineNode<'src>],
    pieces: &[Piece],
    (haystack, prefix): (&str, usize),
    (scan, accept): (
        &mut MatchScan<'_>,
        &dyn Fn(QuoteMatch) -> Option<QuoteMatch>,
    ),
    parser: &Parser,
    reopened: &mut Vec<(usize, Vec<InlineNode<'src>>)>,
) -> Vec<QuoteMatch> {
    let close = closing_needle(sub.variant, sub.form);

    let mut out = Vec::new();
    let mut next = scan.find_map(accept);

    // Nothing at this level before `resume` can start a match.
    let mut resume = 0usize;

    // The last closing-delimiter search: where it started, and what it found.
    let mut closer_cache: Option<(usize, usize)> = None;

    for piece in pieces {
        let Some(node @ InlineNode::Styled(host)) = nodes.get(piece.node_index) else {
            continue;
        };

        let (start, end) = (piece.s_start, piece.s_start + piece.s_len);

        if start < resume || !may_host_reopening(node, sub) {
            continue;
        }

        // Every ordinary match ending before the host comes first.
        while let Some(m) = next.take_if(|m| m.full.end <= start) {
            out.push(m);
            next = scan.find_map(accept);
        }

        // An ordinary match covering the host starts before it, so it wins.
        // What counts is where its construct starts, not its kept boundary
        // character: in `***a***b*`, the ordinary `*b*` keeps the host's own
        // placeholder as its boundary, but its delimiter follows the host, so
        // the opener inside the host comes first, as it does in Asciidoctor's
        // left-to-right pass (`<strong><strong>a</strong>*b</strong>`).
        if next.as_ref().is_some_and(|m| m.construct_start() < end) {
            continue;
        }

        let Some((child, (child_s, child_pieces))) = match_opening_in(sub, host) else {
            continue;
        };

        // The closing delimiter is the first one after the host the pattern
        // can close on: once the lazy body has run past the host's own end,
        // nothing but [`next_closer`]'s conditions can stop it. With none
        // left, no later host can close either.
        //
        // Whether a position can close depends on that position alone, and
        // hosts are visited left to right, so the last search's answer still
        // holds for any later host that ends at or before it. Reusing it keeps
        // a run of hosts that all fail below (`[.r]###a## ` repeated, then
        // `z#`) from searching the same stretch once per host.
        let min = prefix + end;

        let closer = match closer_cache {
            Some((from, found)) if from <= min && found >= min => found,
            _ => {
                let Some(found) = next_closer(sub, haystack, close, min) else {
                    break;
                };

                closer_cache = Some((min, found));
                found
            }
        };

        let closer = closer - prefix;
        let closed = closer + close.len();

        // The delimiter is always this level's own text: the haystack is the
        // match string with a context character in front of it only, and no
        // atomic piece (an entity) holds a closing delimiter the pattern
        // accepts — the one delimiter an entity can hold is the `#` of `&#…;`,
        // which a word character follows, so no constrained match ends on it.

        let escaped = matches!(child.kind, QuoteMatchKind::Unescape);

        // Sliced from the host's own location rather than the content's
        // root, which every child lies inside: a rebuild slices through a
        // cursor that starts at its root, so rooting each host's rebuild at
        // the content's start would rescan the whole prefix per host.
        let children = rebuild_level(
            host.children.clone(),
            &child_pieces,
            &child_s,
            std::slice::from_ref(&child),
            host.location,
            parser,
        );

        if !escaped {
            // The rebuild's last node is the new span: its match runs to the
            // end of the host's children.
            let same_markup = matches!(
                children.last(),
                Some(InlineNode::Styled(new))
                    if probe_styled_boundaries_markup(new).1
                        == probe_styled_boundaries_markup(host).1
            );

            if !same_markup {
                continue;
            }

            out.push(QuoteMatch {
                full: start..closed,
                kind: QuoteMatchKind::Reopen {
                    host: piece.node_index,
                    body: end..closer,
                },
            });
        }

        reopened.push((piece.node_index, children));
        resume = closed;

        // An ordinary match the reopening one overlaps is not made, and the
        // scan resumes past it, as `gsub` does.
        if next.as_ref().is_some_and(|m| m.full.start < closed) {
            scan.restart_at(prefix + closed);
            next = scan.find_map(accept);
        }
    }

    out.extend(next);
    out.extend(scan.filter_map(accept));

    out
}

/// The first match of `sub` that opens among `host`'s own children and runs
/// past their end, in the coordinates of the children's match string (which
/// is returned with its pieces), and clipped to it — so that rebuilding the
/// children over it wraps everything from the opening delimiter on.
///
/// The children are matched as [`match_level`] matches them, inside the
/// host's own boundary characters, followed by a stand-in for a closing
/// delimiter beyond the host: a placeholder (non-space, like the host's own
/// closing markup) and the closing delimiter, then a space. A match reaching
/// it is one whose lazy body ran past the host's children without closing,
/// which is exactly a match the caller can close at its own level.
fn match_opening_in(
    sub: &QuoteSub,
    host: &Styled<'_>,
) -> Option<(QuoteMatch, (String, Vec<Piece>))> {
    let (before, _) = styled_boundaries(host)?;
    let (s, pieces) = build_match_string(&host.children, Masked::UNKNOWN);

    // Every needle is ASCII, so the conversion cannot fail.
    let close = std::str::from_utf8(closing_needle(sub.variant, sub.form)).unwrap_or_default();

    let prefix = before.len_utf8();
    let past = prefix + s.len();

    let mut hay = String::with_capacity(past + close.len() + 2);
    hay.push(before);
    hay.push_str(&s);
    hay.push(SPAN_PLACEHOLDER);
    hay.push_str(close);
    hay.push(' ');

    let m = MatchScan::new(sub, &hay)
        .find(|m| m.full.start < past && m.full.end > past)?
        .unshift(prefix, s.len());

    attrlist_is_readable(&host.children, &pieces, &m).then_some((m, (s, pieces)))
}

/// Reports whether a match's attribute list, if it has one, is readable from
/// the level's own match string without crossing an **opaque** piece (see
/// [`range_has_no_opaque_piece`]).
///
/// A match with no attribute list is always readable, which is the
/// overwhelmingly common case.
///
/// The one shape this rejects is an attribute list crossing a piece whose
/// bytes exist only at fold time or behind a placeholder — a rendered span
/// from an earlier sub, or a masked passthrough or STEM expression
/// (`[.a+++x+++b]#y#`). A passthrough's own placeholder holds no bytes to
/// splice an attribute list around: reading the passthrough's real text back
/// through the placeholder and splicing it into the parsed attribute list
/// would let a comma inside that text split the list, since the placeholder
/// is one atomic piece and cannot be read into partway. Leaving the whole
/// construct unrecognized — literal text, never a *wrong* node — is the same
/// boundary
/// every macro family draws, and puts this match back in the same position a
/// rejected look-ahead leaves one: out of the match list, so the surrounding
/// gap reproduces its original nodes and a later sub may still match there.
fn attrlist_is_readable(nodes: &[InlineNode<'_>], pieces: &[Piece], m: &QuoteMatch) -> bool {
    let QuoteMatchKind::Wrap {
        attrlist: Some(range),
        ..
    } = &m.kind
    else {
        return true;
    };

    range_has_no_opaque_piece(nodes, pieces, range)
}

/// Reconstructs the escaped match string for a level and the [`Piece`] map back
/// to its nodes.
///
/// A verbatim [`Text`](InlineNode::Text) run contributes its (special-free)
/// value; a [`CharRef`](InlineNode::CharRef) contributes its canonical entity
/// (a [`Special`](CharRef::Special)), the entity itself (a *restored*
/// [`Entity`](CharRef::Entity)), or the entity the built-in backend renders it
/// as (a typographic [`Replacement`](CharRef::Replacement), via
/// [`replacement_entity`]), so the boundary classes the quote patterns key off
/// (`&`, `;`) see exactly the bytes this content's own escaped rendering
/// presents — and so does a later step reading a value across one; a
/// *synthesized* `Text` run (an attribute expansion, a `counter` directive)
/// contributes its `value` too, so [`apply_character_replacements`]
/// (character replacements still runs over an expanded value) can
/// recognize a construct inside it, but is flagged
/// [`synthesized`](Piece::synthesized) since those bytes have no honest
/// `'src` counterpart; every other node contributes a single opaque
/// [`SPAN_PLACEHOLDER`], wrapped in the two characters its own rendering
/// presents to a sibling wherever [`styled_sibling_boundaries`] can say what
/// those are — which for a span rendering to its body and nothing else is that
/// **body**'s own two outer characters, since it wraps them in no markup.
///
/// `masked` is what the caller can say about which [`Styled`] nodes are the
/// passthrough-extraction pass's own wrappers, which is what that last
/// question turns on for every tag-rendered span; see [`Masked`].
///
/// [`apply_character_replacements`]: super::char_replacements::apply_character_replacements
/// Reports whether this level's match string *could* satisfy `predicate`,
/// without materializing the string.
///
/// This probes exactly the contributions [`build_match_string`] would write —
/// a `Text` run's value, a `CharRef`'s entity bytes ([`charref_entity`]), and
/// the up-to-two sibling-boundary characters wrapped around an opaque node's
/// placeholder (the placeholder itself matches no predicate a caller here
/// passes) — so its answer equals testing the built string with `predicate`,
/// *provided* `predicate` cannot itself be satisfied by two contributions
/// straddled together (single-character predicates never can; see
/// [`level_may_have_replacements`] for the one caller whose predicate can, and
/// how it stays conservative instead). Probing under [`Masked::UNKNOWN`]
/// mirrors the build [`match_level`] would do.
fn level_may_contain(nodes: &[InlineNode<'_>], predicate: impl Fn(&str) -> bool) -> bool {
    let mut buf = [0u8; 4];

    nodes.iter().any(|node| match node {
        InlineNode::Text { value, .. } => predicate(value),

        node => {
            if let Some(entity) = charref_entity(node) {
                predicate(entity)
            } else {
                let (before, after) = opaque_sibling_boundaries(node, Masked::UNKNOWN);

                before.is_some_and(|ch| predicate(ch.encode_utf8(&mut buf)))
                    || after.is_some_and(|ch| predicate(ch.encode_utf8(&mut buf)))
            }
        }
    })
}

/// The character(s) a [`QuoteSub`] of the given [`StyleVariant`] requires
/// *somewhere* in its match to have any chance of matching — [`Strong`]'s
/// `*`, [`Code`]'s `` ` ``, and so on — read straight off `QUOTE_SUBS`'s
/// own patterns. [`DoubleQuote`] and [`SingleQuote`] need *two*: their quote
/// character and the backtick immediately beside it.
///
/// [`Strong`]: StyleVariant::Strong
/// [`Code`]: StyleVariant::Code
/// [`DoubleQuote`]: StyleVariant::DoubleQuote
/// [`SingleQuote`]: StyleVariant::SingleQuote
fn sub_markers(variant: StyleVariant) -> &'static [char] {
    match variant {
        StyleVariant::Strong => &['*'],
        StyleVariant::DoubleQuote => &['"', '`'],
        StyleVariant::SingleQuote => &['\'', '`'],
        StyleVariant::Code => &['`'],
        StyleVariant::Emphasis => &['_'],
        StyleVariant::Mark => &['#'],
        StyleVariant::Superscript => &['^'],
        StyleVariant::Subscript => &['~'],

        // `Unquoted` is never a `QuoteSub`'s own `variant`: it is a rendering
        // variant [`style_variant`] maps an attributed `Mark` to, never a
        // recognition rule of its own. An empty marker list is a safe (if
        // unhelpful) answer for a caller that somehow asked anyway — spelled
        // out, rather than behind a wildcard, so a new variant stays a choice
        // a future match-exhaustiveness error surfaces rather than a case
        // silently falling through; see
        // `every_quote_sub_has_specific_markers`.
        StyleVariant::Unquoted => &[],
    }
}

/// Reports whether this level could possibly satisfy `sub`'s own pattern —
/// every one of its [`sub_markers`] present *somewhere* at this level (not
/// necessarily adjacent, nor in one node: each is a single ASCII character,
/// so none can be split across two contributions) — without materializing the
/// match string.
///
/// A sub-specific tightening of what used to be one gate shared by every sub
/// ("could *any* quoted-text construct start here?"): a level containing only
/// `*bold*` still has every other sub in [`quote_subs`] pay for that shared
/// sniff passing, and, worse, for the match-string build it could not by
/// itself prevent. Checking the one or two characters *this* sub's own
/// pattern needs — instead of the six-character union the group's own shared
/// `maybe_has_quotes` sniff answers for as a whole — lets a level using only
/// a couple of quote families skip the build for every sub that could never
/// have matched there in the first place.
fn level_may_match_sub(nodes: &[InlineNode<'_>], sub: &QuoteSub) -> bool {
    sub_markers(sub.variant)
        .iter()
        .all(|&marker| level_may_contain(nodes, |s| s.contains(marker)))
}

/// Reports whether this level's match string *could* contain text the
/// character-replacements sniff ([`maybe_has_replacements`]) looks for,
/// without materializing the string — the replacements counterpart of
/// [`level_may_match_sub`], probing the same contributions.
///
/// Unlike the quotes sniff, this one holds multi-character alternatives
/// (`--`, `...`, `(C)`…), which *can* straddle two adjacent contributions the
/// piecewise probe checks separately. The probe stays conservative rather
/// than exact: any non-final contribution whose last character could end a
/// proper prefix of such an alternative (`-`, `.`, `(`, `C`, `R`, `T`, `M`)
/// reports `true`, since a straddling match necessarily consumes that
/// character. A false positive only means the level builds its match string
/// and sniffs it exactly as before; a miss is impossible, because a match
/// lying inside one contribution is found by that contribution's own sniff
/// and a straddling one trips the last-character rule.
///
/// Lives here rather than beside its caller
/// ([`apply_character_replacements`](super::char_replacements)) because the
/// probe reads [`styled_sibling_boundaries`], which is this module's own.
pub(super) fn level_may_have_replacements(nodes: &[InlineNode<'_>]) -> bool {
    // The last characters of every proper prefix of the sniff's
    // multi-character alternatives; see the doc comment.
    const STRADDLE_ENDINGS: [char; 7] = ['-', '.', '(', 'C', 'R', 'T', 'M'];

    let mut buf = [0u8; 4];

    for (index, node) in nodes.iter().enumerate() {
        // Whether some contribution follows this node's own, making a
        // straddling match possible.
        let followed = index + 1 != nodes.len();

        match node {
            InlineNode::Text { value, .. } => {
                if maybe_has_replacements(value) || (followed && value.ends_with(STRADDLE_ENDINGS))
                {
                    return true;
                }
            }

            node => {
                if let Some(entity) = charref_entity(node) {
                    // Every entity's own `&` is in the sniff's class, so this
                    // arm always reports `true` in practice; it is spelled as
                    // the sniff itself for the same no-drift reason the rest
                    // of the probe is. It takes no straddle clause: an entity
                    // always ends with `;`, which ends no alternative's
                    // proper prefix.
                    if maybe_has_replacements(entity) {
                        return true;
                    }
                } else {
                    let (before, after) = match node {
                        InlineNode::Styled(styled) => {
                            styled_sibling_boundaries(styled, Masked::UNKNOWN)
                        }
                        _ => (None, None),
                    };

                    // A boundary character takes the sniff alone, no straddle
                    // rule: under [`Masked::UNKNOWN`] — the identity-less
                    // answer this probe's callers run with — the only pair
                    // [`styled_sibling_boundaries`] classifies is the
                    // smart-quote span's `&`/`;` (its `&#8220;`/`&#8221;`
                    // edges), and neither character ends an alternative's
                    // proper prefix (pinned by
                    // `the_replacements_pre_filter_reads_every_contribution_kind`).
                    let mut hits = |ch: char| maybe_has_replacements(ch.encode_utf8(&mut buf));

                    if before.is_some_and(&mut hits) || after.is_some_and(&mut hits) {
                        return true;
                    }
                }
            }
        }
    }

    false
}

/// The level's own text, when `nodes` is *exactly* one verbatim or
/// synthesized [`Text`](InlineNode::Text) node — the shape
/// [`build_match_string`] leaves untouched: with nothing else in the level to
/// contribute a boundary character or a placeholder, its match string is that
/// one node's `value`, byte for byte (see `build_match_string`'s own `Text`
/// arms, which just `push_str` it either way).
///
/// This is the shape a paragraph is in until *something* has split it —
/// `specialcharacters` finding a `<`/`>`/`&`, `quotes` wrapping a span,
/// `attributes` splicing in an expanded value — so a family whose own cheap
/// `.contains(...)` sniff would otherwise run against the *built* string can
/// run it against this instead and skip the build (and its `String`/`Vec`
/// allocations) for the overwhelmingly common level that has nothing for it
/// to find. A level already split into more than one node falls back to
/// `None`: multiple nodes are exactly the case a caller's needle can straddle
/// a boundary the single-node case cannot, so nothing here tries to answer
/// for it — see each caller's own site for how it stays safe there instead.
pub(super) fn single_text_value<'src, 'a>(nodes: &'a [InlineNode<'src>]) -> Option<&'a str> {
    match nodes {
        [InlineNode::Text { value, .. }] => Some(value.as_ref()),
        _ => None,
    }
}

pub(super) fn build_match_string(
    nodes: &[InlineNode<'_>],
    masked: Masked<'_>,
) -> (String, Vec<Piece>) {
    // Sized for the common all-text case (each node's own value), plus the
    // few bytes an entity or a boundary-wrapped placeholder adds, so the
    // build appends without growth reallocations.
    let capacity: usize = nodes
        .iter()
        .map(|node| match node {
            InlineNode::Text { value, .. } => value.len(),
            _ => 8,
        })
        .sum();

    let mut s = String::with_capacity(capacity);
    let mut pieces = Vec::with_capacity(nodes.len());

    for (node_index, node) in nodes.iter().enumerate() {
        let s_start = s.len();

        match node {
            InlineNode::Text { value, location } if value.as_ref() == location.data() => {
                s.push_str(value);

                pieces.push(Piece {
                    node_index,
                    s_start,
                    s_len: value.len(),
                    src_offset: location.byte_offset(),
                    src_len: location.data().len(),
                    atomic: false,
                    synthesized: false,
                    exact: false,
                });
            }

            InlineNode::Text { value, location } => {
                // A synthesized run (its value has no `'src` slice of its
                // own): still splittable for matching purposes, but any
                // resulting node falls back to this node's whole `location`
                // (its coarse fallback) rather than a proportional slice of it
                // — unless the run's lines line up with their source's, which
                // maps it back line by line.
                s.push_str(value);

                match line_map::line_up(value, location.data()) {
                    Some(lines) => push_line_pieces(
                        &mut pieces,
                        node_index,
                        s_start,
                        location.byte_offset(),
                        &lines,
                    ),

                    None => pieces.push(Piece {
                        node_index,
                        s_start,
                        s_len: value.len(),
                        src_offset: location.byte_offset(),
                        src_len: location.data().len(),
                        atomic: false,
                        synthesized: true,
                        exact: false,
                    }),
                }
            }

            InlineNode::CharRef {
                value: CharRef::Special(ch),
                location,
            } => {
                let entity = special_entity(*ch);
                s.push_str(entity);

                pieces.push(Piece {
                    node_index,
                    s_start,
                    s_len: entity.len(),
                    src_offset: location.byte_offset(),
                    src_len: location.data().len(),
                    atomic: true,
                    synthesized: false,
                    exact: false,
                });
            }

            InlineNode::CharRef {
                value: CharRef::Entity(entity),
                location,
            } => {
                // A *restored* entity (`&amp;copy;` un-escaped back to
                // `&copy;` by the character-replacements step) contributes its
                // own bytes for the same reason a `Special` contributes its
                // canonical entity: those are the bytes this position holds
                // from the replacements step onward, and the fold emits them
                // verbatim (see `fold`'s `CharRef::Entity`
                // arm), so the two agree with no renderer
                // involved. It stays `atomic` — the leaf is one
                // indivisible node, never sliced — but is *recoverable*, which
                // is the distinction
                // [`range_has_no_opaque_piece`](super::macros::image::range_has_no_opaque_piece)
                // draws.
                s.push_str(entity);

                pieces.push(Piece {
                    node_index,
                    s_start,
                    s_len: entity.len(),
                    src_offset: location.byte_offset(),
                    src_len: location.data().len(),
                    atomic: true,
                    synthesized: false,
                    exact: false,
                });
            }

            InlineNode::CharRef {
                value: CharRef::Replacement(value),
                location,
            } if replacement_entity(value).is_some() => {
                // A *typographic replacement* (`(C)` and `'`, which the
                // replacements step turned into a copyright sign and a
                // typographic apostrophe) contributes the entity the built-in
                // backend renders it as, for the same reason the two other
                // `CharRef` leaves contribute theirs: those are the bytes this
                // position holds from the replacements step onward (`&#169;`,
                // `&#8217;`), so a later step matching across one — or reading
                // a value out of the match string — sees exactly the same
                // bytes. It stays `atomic` (the leaf is one indivisible node,
                // never sliced) but is *recoverable*, which is the distinction
                // [`range_has_no_opaque_piece`](super::macros::image::range_has_no_opaque_piece)
                // draws.
                //
                // The guard has already established `Some`; the crate forbids
                // `unwrap`, so the same lookup is spelled `unwrap_or_default`.
                let entity = replacement_entity(value).unwrap_or_default();
                s.push_str(entity);

                pieces.push(Piece {
                    node_index,
                    s_start,
                    s_len: entity.len(),
                    src_offset: location.byte_offset(),
                    src_len: location.data().len(),
                    atomic: true,
                    synthesized: false,
                    exact: false,
                });
            }

            other => {
                // A span from an earlier sub (or any other synthesized-value
                // node, e.g. a `Raw` leaf) is opaque: a single placeholder
                // that a quote pattern sees as one boundary character —
                // wrapped, when this module can say what the string
                // pipeline's own haystack holds *beside* the construct, in
                // the two characters its rendering presents to a sibling (see
                // [`styled_sibling_boundaries`]).
                //
                // Those two characters belong to no piece — they are the
                // opaque node's own markup, and the node is already
                // represented by the placeholder's piece — so a range
                // reaching one contributes nothing, exactly as a
                // [`LevelContext`]'s do: [`emit_range`] finds no piece
                // overlapping it (which is right, since a boundary character
                // a pattern keeps is markup the span itself carries), and
                // every gate skips it as non-overlapping.
                let (before, after) = opaque_sibling_boundaries(other, masked);

                if let Some(before) = before {
                    s.push(before);
                }

                // Re-taken after the opening character: the piece covers the
                // placeholder alone.
                let s_start = s.len();
                s.push(SPAN_PLACEHOLDER);

                let location = other.span();

                pieces.push(Piece {
                    node_index,
                    s_start,
                    s_len: SPAN_PLACEHOLDER.len_utf8(),
                    src_offset: location.byte_offset(),
                    src_len: location.data().len(),
                    atomic: true,
                    synthesized: false,
                    exact: false,
                });

                if let Some(after) = after {
                    s.push(after);
                }
            }
        }
    }

    (s, pieces)
}

/// Lays down the [`synthesized`](Piece::synthesized) run of node `node_index`,
/// starting at `s_start` in the match string and at `src_offset` in the
/// source, whose text lines up with that source as `lines` say (see
/// [`line_map::line_up`]): one [`exact`](Piece::exact) piece per line, and
/// between each two a one-byte piece for the line feed, covering the source
/// that lies between the two lines (a carriage return, a dropped line, an
/// indent). An empty line, which only the first and the last of several can
/// be, has no piece of its own: the line feed beside it already maps its one
/// offset. A run of one line is never empty (an empty text does not line up),
/// so it is laid down as that line's one piece.
fn push_line_pieces(
    pieces: &mut Vec<Piece>,
    node_index: usize,
    s_start: usize,
    src_offset: usize,
    lines: &[Line],
) {
    for (index, line) in lines.iter().enumerate() {
        if line.len > 0 {
            pieces.push(Piece {
                node_index,
                s_start: s_start + line.text,
                s_len: line.len,
                src_offset: src_offset + line.src,
                src_len: line.len,
                atomic: false,
                synthesized: true,
                exact: true,
            });
        }

        if let Some(next) = lines.get(index + 1) {
            pieces.push(Piece {
                node_index,
                s_start: s_start + line.text + line.len,
                s_len: 1,
                src_offset: src_offset + line.src + line.len,
                src_len: next.src.saturating_sub(line.src + line.len),
                atomic: false,
                synthesized: true,
                exact: false,
            });
        }
    }
}

/// Reports whether any piece overlapping the match-string range `range` is
/// [`synthesized`](Piece::synthesized). A macro family that reconstructs its
/// *shown* text straight from the match string (rather than needing an honest
/// `'src` slice — e.g. an index term's `arg`/`term_src`, already checked
/// against [`SPAN_PLACEHOLDER`] for a crossed span) still needs this check
/// too: a synthesized run's bytes have no source counterpart, so even once a
/// construct inside it is recognized, the match still needs the coarse
/// `location` fallback
/// [`apply_attribute_references`](super::attribute_refs::apply_attribute_references)'s
/// doc comment describes — distinct from
/// [`range_is_verbatim`],
/// which a family needing to *slice* `'src` (a target, an `Attrlist<'src>`)
/// uses instead and which already rejects a synthesized piece outright.
pub(in crate::content::inline_builder) fn range_overlaps_synthesized(
    pieces: &[Piece],
    range: &std::ops::Range<usize>,
) -> bool {
    overlapping_pieces(pieces, range)
        .iter()
        .any(|piece| piece.synthesized)
}

/// The canonical special-character entity a [`CharRef::Special`] contributes to
/// the match string. These are the AsciiDoc-standard escapes the quote patterns
/// were written against, independent of the render-time backend.
///
/// Shared with the macro families, which need the same mapping in reverse to
/// take an already-escaped *computed* value apart (see
/// `xref::escaped_value_children`), so the two directions cannot drift.
pub(super) fn special_entity(ch: char) -> &'static str {
    match ch {
        '<' => "&lt;",
        '>' => "&gt;",

        // `&` and any other special the step recognizes.
        _ => "&amp;",
    }
}

/// The entity a [`CharRef::Replacement`] contributes to the match string: the
/// bytes the **built-in** HTML backend renders that replacement as, which are
/// exactly what this position holds from the replacements
/// step onward. Returns `None` for a value no replacement rule produces (only a
/// hand-built node can carry one), which [`build_match_string`] then stands in
/// as one opaque [`SPAN_PLACEHOLDER`], as it did for every replacement before
/// this.
///
/// Like [`special_entity`], this is deliberately the *canonical* rendering
/// rather than a call into the configured renderer: a custom backend changes
/// what the fold emits, not the recognition the AsciiDoc patterns were written
/// against. `replacement_entity_matches_the_built_in_renderer` pins the two
/// against each other so they cannot drift.
pub(super) fn replacement_entity(value: &str) -> Option<&'static str> {
    // Keyed on the value rather than on
    // [`replacement_type_of`](super::callouts::replacement_type_of)'s type so
    // the two tables cover exactly the same set of values — this one's `None`
    // and that one's are the same case, a value no replacement rule produces.
    Some(match value {
        "\u{a9}" => "&#169;",
        "\u{ae}" => "&#174;",
        "\u{2122}" => "&#8482;",
        "\u{2009}\u{2014}\u{2009}" => "&#8201;&#8212;&#8201;",
        "\u{2014}\u{200b}" => "&#8212;&#8203;",
        "\u{2026}\u{200b}" => "&#8230;&#8203;",
        "\u{2019}" => "&#8217;",
        "\u{2190}" => "&#8592;",
        "\u{21d0}" => "&#8656;",
        "\u{2192}" => "&#8594;",
        "\u{21d2}" => "&#8658;",

        _ => return None,
    })
}

/// The match-string bytes a [`CharRef`] leaf contributes — a
/// [`Special`](CharRef::Special)'s canonical entity, a restored
/// [`Entity`](CharRef::Entity)'s own text, or a typographic
/// [`Replacement`](CharRef::Replacement)'s built-in rendering — or `None` for
/// every other node, whose output bytes exist only at fold time and which
/// [`build_match_string`] therefore stands in as one [`SPAN_PLACEHOLDER`].
///
/// These are the leaves whose match-string bytes are *exactly* the bytes their
/// own fold emits, which is what lets a caller read them as bytes:
/// [`range_has_no_opaque_piece`] admits a range crossing one, and
/// [`emit_range`] slices one a range only partly covers. That equality is the
/// whole content of this function, so it reads the same three arms
/// [`build_match_string`] writes them with;
/// `charref_entity_matches_the_match_strings_own_bytes` pins the two against
/// each other so they cannot drift.
///
/// [`range_has_no_opaque_piece`]: super::macros::image::range_has_no_opaque_piece
pub(super) fn charref_entity<'a>(node: &'a InlineNode<'_>) -> Option<&'a str> {
    match node {
        InlineNode::CharRef {
            value: CharRef::Special(ch),
            ..
        } => Some(special_entity(*ch)),

        InlineNode::CharRef {
            value: CharRef::Entity(entity),
            ..
        } => Some(entity.as_ref()),

        InlineNode::CharRef {
            value: CharRef::Replacement(value),
            ..
        } => replacement_entity(value),

        _ => None,
    }
}

/// One accepted quote match at a level, in absolute match-string byte offsets.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(crate) struct QuoteMatch {
    /// The whole match, `[start, end)`.
    full: Range<usize>,

    /// What to emit in place of `full`.
    kind: QuoteMatchKind,
}

impl QuoteMatch {
    /// Where the construct itself starts: past the kept boundary character an
    /// ordinary match begins with, which belongs to the text before it.
    fn construct_start(&self) -> usize {
        match &self.kind {
            QuoteMatchKind::Wrap {
                keep_literal: None,
                construct,
                ..
            } => construct.start,
            _ => self.full.start,
        }
    }

    /// Maps every range in this match out of the
    /// [`haystack`](LevelContext::haystack) it was found in and back into the
    /// level's own match string (see [`LevelContext::unshift`]).
    fn unshift(self, prefix: usize, len: usize) -> Self {
        let map = |range: Range<usize>| LevelContext::unshift(prefix, len, range);

        Self {
            full: map(self.full),

            kind: match self.kind {
                // A reopening match is built in the level's own coordinates
                // ([`reopening_matches`]), never found in a haystack, so it has
                // nothing to map and passes through with the escape.
                kind @ (QuoteMatchKind::Unescape | QuoteMatchKind::Reopen { .. }) => kind,

                QuoteMatchKind::Wrap {
                    keep_literal,
                    body,
                    construct,
                    attrlist,
                    variant,
                    form,
                } => QuoteMatchKind::Wrap {
                    keep_literal: keep_literal.map(map),
                    body: map(body),
                    construct: map(construct),
                    attrlist: attrlist.map(map),
                    variant,
                    form,
                },
            },
        }
    }
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(crate) enum QuoteMatchKind {
    /// An escaped construct (`\*x*`): drop the leading backslash, keep the rest
    /// as literal text, wrap nothing.
    Unescape,

    /// A recognized construct to wrap in a [`Styled`] span.
    Wrap {
        /// For the escaped-with-attributes case (`\[a]*x*`), the literal text
        /// (`[a]`) to keep before the span even though the construct is still
        /// wrapped. `None` for the ordinary case, where the text before the
        /// span (any boundary prefix) is emitted as part of the preceding gap.
        keep_literal: Option<std::ops::Range<usize>>,

        /// The span's body (its children), `[start, end)`.
        body: std::ops::Range<usize>,

        /// The full construct (delimiters included, boundary prefix excluded),
        /// used as the span's `location`. Its start is where the kept text
        /// ends, so a gap that runs to `construct.start` absorbs the
        /// prefix.
        construct: std::ops::Range<usize>,

        /// The attribute list's inner source range (`[…]` without brackets), if
        /// one was present.
        attrlist: Option<std::ops::Range<usize>>,

        variant: StyleVariant,
        form: SpanForm,
    },

    /// A match that opened *inside* the level's span at node index `host`
    /// and closes at this level (see [`reopening_matches`]): `full` runs from
    /// the host's own placeholder to the end of the closing delimiter. The
    /// host's children already hold the new span; the host itself is
    /// extended over `body`, the level's own nodes between the host and the
    /// closing delimiter, which is dropped.
    Reopen {
        host: usize,
        body: std::ops::Range<usize>,
    },
}

/// Drives `sub` over the match string `haystack`, left to right, returning
/// every match its pattern makes there.
pub(crate) fn find_matches(sub: &QuoteSub, haystack: &str) -> Vec<QuoteMatch> {
    MatchScan::new(sub, haystack).collect()
}

/// [`find_matches`] as an iterator: the same left-to-right candidate scan,
/// yielding one match at a time so that a caller can also
/// [`restart_at`](Self::restart_at) a later position — which
/// [`reopening_matches`] does when a match it builds across a span's own end
/// consumes text this scan had already matched in.
struct MatchScan<'a> {
    sub: &'a QuoteSub,
    haystack: &'a str,
    close: &'static [u8],

    /// One searcher for the whole scan rather than one per hop:
    /// `memmem::find` builds a fresh searcher on every call, which over a
    /// long run of candidates costs as much as the searches themselves.
    delim_finder: memchr::memmem::Finder<'static>,

    /// Where the next match may start: no match starts before it.
    at: usize,

    /// The last position known to hold a closing delimiter a match could
    /// end on ([`next_closer`]). Candidates are visited in ascending
    /// order, so the closer search only ever moves forward, and the whole
    /// scan costs one pass over the haystack however many candidates
    /// consult it.
    closer: Option<usize>,

    /// The bracket positions [`candidate_starts`] reads, maintained
    /// incrementally for the same reason.
    brackets: BracketTracker,
}

impl<'a> MatchScan<'a> {
    fn new(sub: &'a QuoteSub, haystack: &'a str) -> Self {
        Self {
            sub,
            haystack,
            close: closing_needle(sub.variant, sub.form),
            delim_finder: memchr::memmem::Finder::new(candidate_needle(sub.variant, sub.form)),
            at: 0,
            closer: None,
            brackets: BracketTracker::default(),
        }
    }

    /// Resumes the scan at `at`, as if every match it found so far had ended
    /// there: nothing starts before `at` from here on, which is what
    /// Asciidoctor's own `gsub` does after a replacement.
    ///
    /// `at` may lie *behind* where the scan had got to. The bracket tracker
    /// starts over from `at` with no brackets known, which is exact rather
    /// than a loss: a bracket before `at` only ever yields a start before
    /// `at` ([`candidate_starts`]), and such a start is skipped anyway.
    fn restart_at(&mut self, at: usize) {
        self.at = at;
        self.closer = None;
        self.brackets = BracketTracker {
            pos: at,
            ..BracketTracker::default()
        };
    }
}

impl Iterator for MatchScan<'_> {
    type Item = QuoteMatch;

    fn next(&mut self) -> Option<QuoteMatch> {
        let sub = self.sub;
        let haystack = self.haystack;
        let bytes = haystack.as_bytes();
        let delim_len = self.delim_finder.needle().len();

        // The candidate scan. Every match of a quote pattern contains its
        // whole opening delimiter — so instead of handing the whole haystack
        // to an unanchored search that spends most of its time sweeping text
        // between constructs, hop between occurrences of that delimiter with
        // `memmem` and run the pattern **anchored** at each position a match
        // containing that occurrence could start at ([`candidate_starts`]).
        // An anchored attempt either matches exactly there or fails within a
        // few bytes; the gaps are never swept by the regex engine at all.
        //
        // Left-to-right order is preserved: candidates are visited in
        // position order, each candidate's possible starts are tried in
        // ascending order, and `candidate_starts` enumerates every start a
        // match could structurally have — including one whose attribute list
        // *contains* this candidate's bytes, which is the one way a match can
        // begin well before the delimiter that anchors it.
        while self.at < haystack.len() {
            let found = self
                .delim_finder
                .find(bytes.get(self.at..).unwrap_or_default())?;

            let d = self.at + found;

            // Every match reachable from this candidate opens at `d` or
            // later and has a non-empty body, so it closes on a delimiter at
            // or beyond `min`. With no such delimiter left, neither this
            // candidate nor any later one can match — and without this
            // check each of them would hand the engine an attempt that
            // sweeps the lazy body to the end of the haystack before
            // failing, which is quadratic over a run of unclosed openers
            // (`*a *a *a …`).
            let min = d + delim_len + 1;

            if self.closer.is_none_or(|c| c < min) {
                self.closer = next_closer(sub, haystack, self.close, min);

                if self.closer.is_none() {
                    // Nothing can match from here on; park the scan at the
                    // end so a further call answers at once.
                    self.at = haystack.len();
                    return None;
                }
            }

            let mut starts = [0usize; 6];
            let count = candidate_starts(haystack, d, &mut starts, &mut self.brackets);

            for &start in starts.get(..count).unwrap_or_default() {
                if start < self.at {
                    continue;
                }

                let input = regex_automata::Input::new(haystack)
                    .anchored(regex_automata::Anchored::Yes)
                    .range(start..);

                // Bounds only: the groups are derived from the span below,
                // so the capture-resolving engine never runs on the hot path.
                let Some(found) = sub.pattern.search(&input) else {
                    continue;
                };

                // A character the pattern consumed only to inspect it (the
                // stand-in for a look-ahead) is not part of the match.
                let mut whole = found.range();
                whole.end -=
                    trailing_context_len(sub, haystack.get(whole.clone()).unwrap_or_default());

                // The span's own decomposition, with the capture engine as
                // the cold fallback for a span it cannot decompose; a match
                // neither can read (possible only for a synthetic pattern
                // whose body group can sit out a match — no shared quote
                // pattern's can) is skipped rather than mis-shaped.
                let Some(groups) = derive_groups(sub, haystack, whole.clone())
                    .or_else(|| derive_via_captures(sub, haystack, start))
                else {
                    continue;
                };

                // Every accepted match extends past `d` (its own delimiter
                // sits at or beyond it), so the cursor always advances; `max`
                // spells the guarantee out rather than trusting it.
                self.at = whole.end.max(self.at + 1);

                return Some(QuoteMatch {
                    full: whole.clone(),
                    kind: classify_match(sub, haystack, &whole, &groups)
                        .unwrap_or(QuoteMatchKind::Unescape),
                });
            }

            // No match can start at any position this candidate allows; move
            // to the next occurrence of the delimiter (which may overlap this
            // one from `d + 1` on — `***` holds two occurrences of `**`).
            self.at = d + 1;
        }

        None
    }
}

/// How many bytes at the end of `matched` (a match of `sub`'s pattern) are
/// trailing context rather than match: the one character the constrained
/// monospace pattern consumes after its closing backtick in place of
/// Asciidoctor's `(?![#{CC_WORD}"'`])` look-ahead, or nothing when the match
/// ends on that backtick itself (the `\z` alternative) and for every other
/// sub.
///
/// The consumed character can never be a backtick (the class excludes it), so
/// a match that ends on one ended on its own closing delimiter.
pub(crate) fn trailing_context_len(sub: &QuoteSub, matched: &str) -> usize {
    if sub.variant == StyleVariant::Code
        && sub.form == SpanForm::Constrained
        && !matched.ends_with('`')
    {
        matched.chars().next_back().map_or(0, char::len_utf8)
    } else {
        0
    }
}

/// `sub`'s **whole opening** delimiter — the literal byte string every match
/// of its pattern must contain at or after its start, which is what lets
/// [`find_matches`] enumerate candidate positions with `memmem` instead of
/// sweeping the gaps with the regex engine.
///
/// Using the whole delimiter rather than just its first byte matters most for
/// the two typographic-quote subs: their delimiters open with `"` and `'`,
/// bytes everyday prose is full of (`it's`, `the author's`), but the byte
/// *pair* (quote-then-backtick) almost never occurs outside a real
/// construct — exactly the discrimination the retired unanchored engine's own
/// literal prefilter had.
///
/// The one variant no [`QuoteSub`] carries (`Unquoted`) answers an empty
/// needle (the same shape as [`sub_markers`]'s empty answer for it;
/// `every_quote_sub_has_a_candidate_needle` pins that no real sub does).
pub(crate) fn candidate_needle(variant: StyleVariant, form: SpanForm) -> &'static [u8] {
    match (variant, form) {
        (StyleVariant::Strong, SpanForm::Unconstrained) => b"**",
        (StyleVariant::Strong, SpanForm::Constrained) => b"*",
        (StyleVariant::DoubleQuote, _) => b"\"`",
        (StyleVariant::SingleQuote, _) => b"'`",
        (StyleVariant::Code, SpanForm::Unconstrained) => b"``",
        (StyleVariant::Code, SpanForm::Constrained) => b"`",
        (StyleVariant::Emphasis, SpanForm::Unconstrained) => b"__",
        (StyleVariant::Emphasis, SpanForm::Constrained) => b"_",
        (StyleVariant::Mark, SpanForm::Unconstrained) => b"##",
        (StyleVariant::Mark, SpanForm::Constrained) => b"#",
        (StyleVariant::Superscript, _) => b"^",
        (StyleVariant::Subscript, _) => b"~",

        (StyleVariant::Unquoted, _) => b"",
    }
}

/// `sub`'s **whole closing** delimiter: the same bytes as the opening one for
/// every symmetric sub, and the mirrored pair for the two typographic-quote
/// subs (`"` + backtick closes as backtick + `"`).
/// `every_quote_sub_has_a_candidate_needle` pins this against each pattern's
/// own trailing literal, alongside the opening needle.
pub(crate) fn closing_needle(variant: StyleVariant, form: SpanForm) -> &'static [u8] {
    match (variant, form) {
        (StyleVariant::DoubleQuote, _) => b"`\"",
        (StyleVariant::SingleQuote, _) => b"`'",

        _ => candidate_needle(variant, form),
    }
}

/// The group spans [`derive_groups`] reads off one anchored match — exactly
/// what the pattern's own capture groups would report, in haystack-relative
/// offsets: where the boundary-prefix group ends (equal to the match start
/// for the `^` alternative and for every unconstrained sub), the attribute
/// list's interior when the optional group participated, and the body.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct DerivedGroups {
    prefix_end: usize,
    attrlist: Option<std::ops::Range<usize>>,
    body: std::ops::Range<usize>,
}

/// Reads the capture groups of one anchored match straight off its span,
/// without running the capture-resolving engine.
///
/// Sound because a quote pattern's shape admits exactly one decomposition of
/// a known `[start, end)` match, resolved in the same order the engine's own
/// leftmost-first semantics resolve it:
///
/// - The **boundary prefix** (constrained subs only): at any start past the
///   haystack's beginning, only the one-character class alternative can have
///   matched, so the prefix is the first character. At the beginning, the
///   engine tries the zero-width `^` alternative first and falls back to the
///   class only when the rest cannot complete from there — mirrored here by
///   trying the empty prefix first and validating the remainder against the
///   fixed end (the one case where validation, not bytes, decides — see
///   `parse_attrs_and_body`'s `validate_body_edges`).
/// - The **optional attribute list** is tried greedily before the bare
///   delimiter, exactly as the engine tries it; the two parses can never both
///   fit one span, because no delimiter opens with `[`.
/// - The **body** is whatever sits between the delimiters: the lazy `.+?` ends
///   at the first possible close, and the engine's reported *end* is that very
///   choice, so with the end in hand the body is fixed.
///
/// Answers `None` for a span it cannot decompose — no reachable match is one
/// (the differential pin runs this against the capture engine match for
/// match), and [`find_matches`] then falls back to that engine, so an anomaly
/// costs a slow path rather than a wrong group.
fn derive_groups(
    sub: &QuoteSub,
    haystack: &str,
    whole: std::ops::Range<usize>,
) -> Option<DerivedGroups> {
    let open = candidate_needle(sub.variant, sub.form);
    let close = closing_needle(sub.variant, sub.form);
    let m = haystack.get(whole.clone())?;

    match sub.form {
        SpanForm::Unconstrained => {
            // `\\?` — the optional escape is its own token here, not a prefix
            // class character.
            let after_escape = if m.as_bytes().first() == Some(&b'\\') {
                1
            } else {
                0
            };

            let (attrlist, body) = parse_attrs_and_body(m, after_escape, open, close, false)?;

            Some(DerivedGroups {
                prefix_end: whole.start,
                attrlist: attrlist.map(|r| (whole.start + r.start)..(whole.start + r.end)),
                body: (whole.start + body.start)..(whole.start + body.end),
            })
        }

        SpanForm::Constrained => {
            // At the haystack's beginning the engine prefers the zero-width
            // `^` alternative; everywhere else only the class alternative
            // can have consumed a character.
            if whole.start == 0
                && let Some((attrlist, body)) = parse_attrs_and_body(m, 0, open, close, true)
            {
                return Some(DerivedGroups {
                    prefix_end: 0,
                    attrlist,
                    body,
                });
            }

            let prefix_len = m.chars().next().map(char::len_utf8)?;
            let (attrlist, body) = parse_attrs_and_body(m, prefix_len, open, close, true)?;

            Some(DerivedGroups {
                prefix_end: whole.start + prefix_len,
                attrlist: attrlist.map(|r| (whole.start + r.start)..(whole.start + r.end)),
                body: (whole.start + body.start)..(whole.start + body.end),
            })
        }
    }
}

/// The tail every quote pattern shares, parsed off a match's remaining text:
/// an optional greedy `[attrs]` (its interior excludes both brackets), the
/// opening delimiter, the body, and the closing delimiter the match is known
/// to end with. Ranges are relative to `m`.
///
/// `validate_body_edges` applies the constrained body's `\S…\S` edge classes;
/// it is what lets [`derive_groups`]'s `^`-first probe reject a decomposition
/// the engine would have backtracked out of. An unconstrained body (`.+?`)
/// has no such class and skips it.
fn parse_attrs_and_body(
    m: &str,
    from: usize,
    open: &[u8],
    close: &[u8],
    validate_body_edges: bool,
) -> Option<(Option<std::ops::Range<usize>>, std::ops::Range<usize>)> {
    let close_start = m.len().checked_sub(close.len())?;

    let body_of = |body_start: usize| -> Option<std::ops::Range<usize>> {
        let body = m.get(body_start..close_start)?;

        if body.is_empty() {
            return None;
        }

        if validate_body_edges
            && (body.chars().next().is_some_and(char::is_whitespace)
                || body.chars().next_back().is_some_and(char::is_whitespace))
        {
            return None;
        }

        Some(body_start..close_start)
    };

    // The attribute list is tried greedily first, as the engine tries it.
    if m.as_bytes().get(from) == Some(&b'[')
        && let Some(interior_len) = memchr::memchr(b']', m.get(from + 1..)?.as_bytes())
        && interior_len > 0
        && memchr::memchr(b'[', m.get(from + 1..from + 1 + interior_len)?.as_bytes()).is_none()
    {
        let delim_start = from + 1 + interior_len + 1;

        if m.get(delim_start..)?.as_bytes().starts_with(open)
            && let Some(body) = body_of(delim_start + open.len())
        {
            return Some((Some((from + 1)..(from + 1 + interior_len)), body));
        }
    }

    if m.get(from..)?.as_bytes().starts_with(open) {
        let body = body_of(from + open.len())?;
        return Some((None, body));
    }

    None
}

/// The capture-engine reading of one anchored match — [`derive_groups`]'s
/// cold fallback, and the reference `derived_groups_match_the_capture_engine`
/// compares the derivation against.
#[cold]
fn derive_via_captures(sub: &QuoteSub, haystack: &str, start: usize) -> Option<DerivedGroups> {
    let mut caps = sub.pattern.create_captures();

    let input = regex_automata::Input::new(haystack)
        .anchored(regex_automata::Anchored::Yes)
        .range(start..);

    sub.pattern.search_captures(&input, &mut caps);

    let whole = caps.get_match()?;
    let group = |i: usize| caps.get_group(i).map(|span| span.start..span.end);

    match sub.form {
        SpanForm::Constrained => Some(DerivedGroups {
            prefix_end: group(1).map_or(whole.start(), |r| r.end),
            attrlist: group(2),
            body: group(3)?,
        }),

        SpanForm::Unconstrained => Some(DerivedGroups {
            prefix_end: whole.start(),
            attrlist: group(1),
            body: group(2)?,
        }),
    }
}

/// The first position at or after `min` where `close` (`sub`'s closing
/// delimiter) sits such that a match of `sub` could end on it, or `None` if
/// there is none.
///
/// This is a *necessary* condition only, so it may admit a position the
/// pattern would still reject, but never rejects one it would accept: every
/// sub's match ends with its closing delimiter, and a constrained sub's body
/// ends in `\S` and its delimiter is followed by `\b{end-half}`, both of which
/// are checked here with the engine's own definitions (`char::is_whitespace`
/// is the same `White_Space` property `\s` reads). The constrained monospace
/// sub's delimiter must not be followed by a quote or backtick either (see
/// [`trailing_context_len`]); without that check every opener before a run of
/// `` `x`' `` would sweep its lazy body to the end of the haystack.
/// Unconstrained bodies have no edge classes, so for them any occurrence
/// counts.
fn next_closer(sub: &QuoteSub, haystack: &str, close: &[u8], min: usize) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let look = regex_automata::util::look::LookMatcher::new();
    let mut from = min;

    // One searcher for every hop below, as `match_level`'s candidate scan
    // keeps one for its delimiter.
    let close_finder = memchr::memmem::Finder::new(close);

    while let Some(found) = close_finder.find(bytes.get(from..).unwrap_or_default()) {
        let p = from + found;

        if sub.form == SpanForm::Unconstrained
            || (haystack
                .get(..p)
                .and_then(|before| before.chars().next_back())
                .is_some_and(|ch| !ch.is_whitespace())
                && look
                    .is_word_end_half_unicode(bytes, p + close.len())
                    .unwrap_or(true)
                && !(sub.variant == StyleVariant::Code
                    && matches!(bytes.get(p + close.len()), Some(b'"' | b'\'' | b'`'))))
        {
            return Some(p);
        }

        from = p + 1;
    }

    None
}

/// The nearest `[` and `]` before a position, maintained incrementally for
/// [`candidate_starts`] as [`find_matches`] visits candidates in ascending
/// order, so that locating them costs one pass over the haystack in total
/// rather than a backward scan to its start per candidate.
#[derive(Default)]
struct BracketTracker {
    /// Everything before this position has been scanned.
    pos: usize,

    /// The last `[` before `pos`.
    open: Option<usize>,

    /// The last `]` before `pos`.
    close: Option<usize>,
}

impl BracketTracker {
    /// The last `[` before `to` with no `]` after it (and before `to`): the
    /// opening bracket of an attribute list that is still unclosed at `to`.
    ///
    /// Queries must not move backward; `find_matches` only ever asks about
    /// positions at or beyond the previous candidate's.
    fn unclosed_open_before(&mut self, bytes: &[u8], to: usize) -> Option<usize> {
        let gap = bytes.get(self.pos..to).unwrap_or_default();

        if let Some(i) = memchr::memrchr(b'[', gap) {
            self.open = Some(self.pos + i);
        }

        if let Some(i) = memchr::memrchr(b']', gap) {
            self.close = Some(self.pos + i);
        }

        self.pos = self.pos.max(to);

        self.open
            .filter(|&open| self.close.is_none_or(|close| close < open))
    }
}

/// Writes into `starts` every position a match whose pattern contains its
/// opening delimiter at `d` could start at, returning how many were written.
///
/// A quote pattern's text before its opening delimiter is at most: an
/// optional escaping backslash *or* one boundary-prefix character (the `^`
/// alternative consumes nothing), then an optional `[attrs]` list whose
/// characters exclude both brackets. That gives three shapes, each
/// contributing the delimiter-relative start and the one a single preceding
/// character adds:
///
/// - **plain** — nothing between start and `d`: `d` itself and the character
///   before it;
/// - **closed attribute list** — `d` directly follows `]`: the matching `[` and
///   the character before it;
/// - **bracket interior** — `d` sits *inside* an unclosed `[…` run, meaning
///   this byte may be attribute-list content of a match whose own delimiter
///   comes later: that run's `[` and the character before it. This is the one
///   way a match can begin well before the candidate that led to it, and
///   enumerating it is what keeps the candidate scan leftmost-faithful.
///
/// A start the pattern cannot actually use (say, `[` with no construct after
/// the list) just fails its anchored attempt; over-enumeration costs a few
/// bytes of engine work, never a wrong match.
///
/// `brackets` locates the `[` either list shape needs; it must have been
/// asked about no position past `d - 1`.
fn candidate_starts(
    haystack: &str,
    d: usize,
    starts: &mut [usize; 6],
    brackets: &mut BracketTracker,
) -> usize {
    let bytes = haystack.as_bytes();
    let mut count = 0usize;

    let mut push = |position: usize, count: &mut usize| {
        if let Some(slot) = starts.get_mut(*count) {
            *slot = position;
            *count += 1;
        }
    };

    // Closed attribute list: `d` directly follows `]`; find its `[`. (Asked
    // before the bracket interior below, which queries the later position.)
    if d > 0
        && bytes.get(d - 1) == Some(&b']')
        && let Some(open) = brackets.unclosed_open_before(bytes, d - 1)
    {
        if let Some(before) = prev_char_start(haystack, open) {
            push(before, &mut count);
        }

        push(open, &mut count);
    }

    // Bracket interior: the nearest `[` before `d` with no `]` between.
    if let Some(open) = brackets.unclosed_open_before(bytes, d) {
        if let Some(before) = prev_char_start(haystack, open) {
            push(before, &mut count);
        }

        push(open, &mut count);
    }

    // Plain: the delimiter itself and the character before it.
    if let Some(before) = prev_char_start(haystack, d) {
        push(before, &mut count);
    }

    push(d, &mut count);

    let filled = starts.get_mut(..count).unwrap_or_default();
    filled.sort_unstable();

    // Dedup in place; the array is tiny.
    let mut kept = 0usize;

    for i in 0..count {
        let value = filled.get(i).copied().unwrap_or_default();

        if (kept == 0 || filled.get(kept - 1).copied() != Some(value))
            && let Some(slot) = filled.get_mut(kept)
        {
            *slot = value;
            kept += 1;
        }
    }

    kept
}

/// The byte position where the character ending at `i` begins, or `None` at
/// the start of the haystack. `i` is always the index of an ASCII byte a
/// `memchr` scan found, so it is in bounds and on a character boundary.
fn prev_char_start(haystack: &str, i: usize) -> Option<usize> {
    haystack
        .get(..i)
        .and_then(|before| before.chars().next_back())
        .map(|ch| i - ch.len_utf8())
}

/// Classifies one match into the [`Styled`] span it produces, or `None`
/// when it is an escaped construct that wraps nothing.
///
/// `groups` is the span decomposition [`derive_groups`] (or its capture
/// fallback) read for the match — the same offsets the pattern's own capture
/// groups report.
fn classify_match(
    sub: &QuoteSub,
    h: &str,
    whole: &std::ops::Range<usize>,
    groups: &DerivedGroups,
) -> Option<QuoteMatchKind> {
    // The first byte of the match; the escape marker is ASCII, so the byte
    // test and a `starts_with('\\')` over the matched text agree.
    let escaped = h.as_bytes().get(whole.start) == Some(&b'\\');

    match sub.form {
        SpanForm::Constrained => {
            let prefix_end = groups.prefix_end;
            let attrlist = groups.attrlist.clone();
            let body = groups.body.clone();

            if escaped {
                // `\[a]*x*`: the escape keeps `[a]` literal but still wraps the
                // body with no attribute list. `\*x*` (no attrs) wraps nothing.
                let attrlist = attrlist?;

                return Some(QuoteMatchKind::Wrap {
                    // `[a]` including the brackets: one byte before the inner
                    // capture through one byte after it.
                    keep_literal: Some((attrlist.start - 1)..(attrlist.end + 1)),
                    body,
                    construct: (attrlist.end + 1)..whole.end,
                    attrlist: None,
                    variant: style_variant(sub.variant, false),
                    form: SpanForm::Constrained,
                });
            }

            let has_attrs = attrlist.is_some();

            // The construct (for the span's `location`) is everything the match
            // consumed except the kept boundary prefix: `[attrs]delim body
            // delim`. Its start is `prefix_end`, so the preceding gap absorbs
            // the prefix into one contiguous run of kept text.
            Some(QuoteMatchKind::Wrap {
                keep_literal: None,
                construct: prefix_end..whole.end,
                body,
                attrlist,
                variant: style_variant(sub.variant, has_attrs),
                form: SpanForm::Constrained,
            })
        }

        SpanForm::Unconstrained => {
            // An escaped unconstrained construct always wraps nothing (the
            // attribute-list group is never treated as attrs here).
            if escaped {
                return None;
            }

            let attrlist = groups.attrlist.clone();
            let body = groups.body.clone();
            let has_attrs = attrlist.is_some();

            Some(QuoteMatchKind::Wrap {
                keep_literal: None,
                construct: whole.clone(),
                body,
                attrlist,
                variant: style_variant(sub.variant, has_attrs),
                form: SpanForm::Unconstrained,
            })
        }
    }
}

/// Rebuilds a level's node list from its matches: unmatched gaps keep their
/// original nodes; each match becomes kept prefix/literal text plus (for a
/// wrap) a [`Styled`] span over the mapped-back body nodes.
fn rebuild_level<'src>(
    nodes: Vec<InlineNode<'src>>,
    pieces: &[Piece],
    s: &str,
    matches: &[QuoteMatch],
    root: Span<'src>,
    parser: &Parser,
) -> Vec<InlineNode<'src>> {
    // The level is taken by value: the caller replaces it with the rebuilt
    // vector, so each node re-emitted whole is **moved** out rather than
    // deep-cloned and then dropped with the old vector (see [`NodeSupply`]).
    let mut supply = TakenNodes::new(nodes);

    // Sized for the usual shape of a rebuild: every piece re-emitted about
    // once (a gap slice or a clone), plus each match's own `Styled` node and
    // the extra slice its cut can leave on either side. An estimate, not a
    // bound — a piece overlapping many ranges can emit more — but it removes
    // the one-at-a-time growth of the common case.
    let mut out = Vec::with_capacity(pieces.len() + 2 * matches.len());
    let mut cursor = 0usize;

    // The matches ascend, and each one's construct (and the attribute list
    // inside it) starts at or after the previous match's end, so their source
    // spans ascend too: slicing them all through one forward-moving cursor
    // over `root` scans it once, where slicing each from `root` itself
    // rescanned its whole prefix per match (issue #1462).
    let mut root = SpanCursor::new(root);

    for m in matches {
        match &m.kind {
            QuoteMatchKind::Unescape => {
                // Emit the gap, then drop the leading backslash and keep the
                // remainder as literal text.
                emit_range_from(&mut supply, pieces, cursor..m.full.start, &mut out);
                emit_range_from(
                    &mut supply,
                    pieces,
                    (m.full.start + 1)..m.full.end,
                    &mut out,
                );
            }

            QuoteMatchKind::Wrap {
                keep_literal,
                body,
                construct,
                attrlist,
                variant,
                form,
            } => {
                match keep_literal {
                    // Ordinary case: the gap runs all the way to the construct,
                    // absorbing any boundary prefix into one contiguous run of
                    // kept text.
                    None => emit_range_from(&mut supply, pieces, cursor..construct.start, &mut out),

                    // Escaped-with-attributes: the gap stops at the backslash,
                    // then the `[a]` literal (skipping the backslash) is kept.
                    Some(literal) => {
                        emit_range_from(&mut supply, pieces, cursor..m.full.start, &mut out);
                        emit_range_from(&mut supply, pieces, literal.clone(), &mut out);
                    }
                }

                // A span's body is one sliced text run in the overwhelmingly
                // common case.
                let mut children = Vec::with_capacity(1);
                emit_range_from(&mut supply, pieces, body.clone(), &mut children);

                let location = source_slice_at(pieces, construct.clone(), &mut root);

                let (id, roles, attrs) = match attrlist {
                    Some(range) => quote_attributes(s, range.clone(), pieces, &mut root, parser),

                    None => (None, Vec::new(), Attrlist::empty(location.slice(0..0))),
                };

                out.push(InlineNode::Styled(Box::new(Styled {
                    variant: *variant,
                    form: *form,
                    id,
                    roles,
                    attrs,
                    children,
                    passthrough: None,
                    location,
                })));
            }

            QuoteMatchKind::Reopen { host, body } => {
                emit_range_from(&mut supply, pieces, cursor..m.full.start, &mut out);

                // The host is the opaque piece `full` starts on, so the gap
                // just emitted stopped short of it and it is still in the
                // supply; it moves into its own extended self.
                if let Some(InlineNode::Styled(mut styled)) = supply.whole(*host) {
                    emit_range_from(&mut supply, pieces, body.clone(), &mut styled.children);
                    styled.location = source_slice_at(pieces, m.full.clone(), &mut root);
                    out.push(InlineNode::Styled(styled));
                }
            }
        }

        cursor = m.full.end;
    }

    // Emit the trailing gap.
    if cursor < s.len() {
        emit_range_from(&mut supply, pieces, cursor..s.len(), &mut out);
    }

    out
}

/// Parses an **attributed quote's** attribute list out of the level's own
/// match string, returning the id, roles, and the full [`Attrlist`] the
/// node's fold renders from.
///
/// By the time the quotes step runs, the match string holds the *escaped*
/// text (`['a&lt;b&amp;c']*bold*`), so the role parsed out of it — and
/// rendered into the `class` attribute verbatim — carries the entity, not the
/// author's raw `<`. Parsing the source slice instead would put an unescaped
/// `<`/`&` into rendered markup, which is both a divergence from
/// Asciidoctor's own output and, for a `"`-bearing value, exactly the
/// injection the escaping is there to prevent (pinned by
/// `quoted_positional_role_class_does_not_double_escape_special_characters` in
/// the crate's own security tests).
///
/// A **verbatim** range's match-string bytes *are* its source bytes, so it
/// parses straight from `'src` and its attribute names and values borrow —
/// the shape every ordinary `[.role]#text#` takes. Any other range
/// (an escaped special, a restored entity or typographic replacement, or a
/// [`synthesized`](Piece::synthesized) expansion under an order that runs
/// `attributes` before `quotes`) has no `'src` slice whose bytes are the
/// attrlist text, so it parses from a [`Span::new`] over the match-string
/// slice — whose `line`/`col`/`offset` are meaningless and never escape this
/// function — and [`into_owned`](Attrlist::into_owned)s the result onto the
/// range's coarse source span, exactly as
/// [`bracket_attrlist`](super::macros::image) does for an image's bracket and
/// [`text_attrlist`](super::macros::links) for a link's display text.
///
/// A range crossing an *opaque* piece never reaches here: such a match is
/// dropped by [`attrlist_is_readable`] before the rebuild.
fn quote_attributes<'src>(
    s: &str,
    range: std::ops::Range<usize>,
    pieces: &[Piece],
    root: &mut SpanCursor<'src>,
    parser: &Parser,
) -> (Option<CowStr<'src>>, Vec<CowStr<'src>>, Attrlist<'src>) {
    let source = source_slice_at(pieces, range.clone(), root);

    if range_is_verbatim(pieces, &range) {
        return attributes_of(source, parser);
    }

    // `s[range]` is in bounds and on char boundaries: every range here comes
    // from a capture over `s` itself.
    let escaped = s.get(range).unwrap_or_default();

    attributes_of_attrlist(parse_attrlist(Span::new(escaped), parser).into_owned(source))
}

/// Parses an attribute list from `source` and takes it apart, returning the
/// id, roles, and the full [`Attrlist`].
///
/// Shared with the attribute-list-prefixed passthrough forms
/// ([`passthrough_step`](super::passthrough_step)), which parse their own
/// attrlist the same way and fold through the same [`Styled`] node. Unlike an
/// attributed quote's (see [`quote_attributes`]), a passthrough's attrlist is
/// read from the source slice, and correctly so: the extraction pass that
/// recognizes it runs *before* the escaping step, so those are still the
/// author's raw bytes.
pub(super) fn attributes_of<'src>(
    source: Span<'src>,
    parser: &Parser,
) -> (Option<CowStr<'src>>, Vec<CowStr<'src>>, Attrlist<'src>) {
    attributes_of_attrlist(parse_attrlist(source, parser))
}

/// Parses one inline attribute list, discarding the warnings — the shared
/// spelling both of [`quote_attributes`]'s paths use.
fn parse_attrlist<'a>(source: Span<'a>, parser: &Parser) -> Attrlist<'a> {
    Attrlist::parse(source, parser, AttrlistContext::Inline)
        .item
        .item
}

/// Takes an already-parsed attribute list apart into the id, roles, and the
/// list itself.
fn attributes_of_attrlist<'src>(
    attrlist: Attrlist<'src>,
) -> (Option<CowStr<'src>>, Vec<CowStr<'src>>, Attrlist<'src>) {
    // Extract owned id/roles before the attrlist is moved into the node.
    //
    // An assigned id is never registered in the catalog, here or later:
    // Asciidoctor renders a span's id and never catalogs it (see
    // `register_cataloged_anchors` in `macros::anchors`).
    let id = attrlist.id().map(|id| CowStr::from(id.to_string()));

    // The same roles the HTML renderer writes into `class`, so a consumer
    // walking the tree sees a bare `[x]` or a quote-delimited `["q"]` as a
    // role too.
    let roles = attrlist
        .quoted_text_roles()
        .into_iter()
        .map(|role| CowStr::from(role.to_string()))
        .collect();

    (id, roles, attrlist)
}

/// Emits the original nodes covering the match-string range `[range.start,
/// range.end)` into `out`, slicing a verbatim [`Text`](InlineNode::Text) run at
/// the boundaries and cloning any atomic piece that falls inside.
///
/// An atomic piece a boundary *splits* is sliced too, but only for the leaves
/// [`charref_entity`] names — the three [`CharRef`](InlineNode::CharRef)
/// leaves, whose match-string bytes are exactly the bytes their own fold emits
/// — each half emitted as a [`Raw`](InlineNode::Raw) leaf carrying those bytes
/// verbatim. Every other atomic piece stands in for markup that exists only at
/// fold time, so a boundary splitting one still clones it whole.
pub(super) fn emit_range<'src>(
    nodes: &[InlineNode<'src>],
    pieces: &[Piece],
    range: std::ops::Range<usize>,
    out: &mut Vec<InlineNode<'src>>,
) {
    emit_range_from(&mut &*nodes, pieces, range, out);
}

/// A rebuild's supply of the level's existing nodes — how [`emit_range_from`]
/// reads a node it re-emits.
///
/// A borrowed slice is the ordinary supply: each whole-node emission clones,
/// and the caller keeps its level. [`TakenNodes`] is the owning one: a
/// rebuild that *replaces* the level it reads from — as every rule-loop
/// rebuild does, dropping the old vector the moment the new one exists — can
/// hand its nodes over and have each whole-node emission **move** the node
/// out instead of deep-cloning a subtree it is about to drop anyway.
pub(super) trait NodeSupply<'src> {
    /// A shared view of the node at `index`, for the reads that never
    /// re-emit it whole (slicing a text run, splitting an entity).
    fn peek(&self, index: usize) -> Option<&InlineNode<'src>>;

    /// The node at `index`, to re-emit whole. Sound for an owning supply
    /// exactly because the ranges one rebuild emits are disjoint, so a piece
    /// wholly inside one of them can be wholly inside no other — each node
    /// is asked for whole at most once.
    fn whole(&mut self, index: usize) -> Option<InlineNode<'src>>;

    /// `location.slice(range)`, where `location` is the
    /// [`location`](InlineNode::Text) of the verbatim text run at `index` —
    /// a hook an owning supply uses to slice one long run at ascending
    /// offsets without rescanning its prefix each time.
    fn slice_text(
        &mut self,
        index: usize,
        location: Span<'src>,
        range: Range<usize>,
    ) -> Span<'src> {
        let _ = index;
        location.slice(range)
    }
}

impl<'src> NodeSupply<'src> for &[InlineNode<'src>] {
    fn peek(&self, index: usize) -> Option<&InlineNode<'src>> {
        self.get(index)
    }

    fn whole(&mut self, index: usize) -> Option<InlineNode<'src>> {
        self.get(index).cloned()
    }
}

/// Slices verbatim text runs through a [`SpanCursor`] kept over the run it
/// last sliced.
///
/// A rebuild emits its ranges in ascending order, so a level that is one long
/// run with many matches in it is sliced once per gap and match, at ascending
/// offsets — and [`Span::slice`] alone would rescan the run's whole prefix for
/// each, quadratic in the number of matches. The cursor is keyed by the run's
/// own span (see [`SpanCursor::is_over`]), not by its index in some level, so
/// a slice is always exactly what `location.slice` would give, whichever
/// nodes it is handed.
#[derive(Default)]
pub(super) struct TextCursor<'src>(Option<SpanCursor<'src>>);

impl<'src> TextCursor<'src> {
    /// Returns what `location.slice(range)` returns.
    pub(super) fn slice(&mut self, location: Span<'src>, range: Range<usize>) -> Span<'src> {
        match &mut self.0 {
            Some(cursor) if cursor.is_over(location) => cursor.slice(range),
            slot => slot.insert(SpanCursor::new(location)).slice(range),
        }
    }
}

/// The owning [`NodeSupply`]: a level's nodes, each moved out at most once,
/// with its text runs sliced through a [`TextCursor`].
pub(super) struct TakenNodes<'src> {
    nodes: Vec<Option<InlineNode<'src>>>,
    text: TextCursor<'src>,
}

impl<'src> TakenNodes<'src> {
    pub(super) fn new(nodes: Vec<InlineNode<'src>>) -> Self {
        Self {
            nodes: nodes.into_iter().map(Some).collect(),
            text: TextCursor::default(),
        }
    }
}

impl<'src> NodeSupply<'src> for TakenNodes<'src> {
    fn peek(&self, index: usize) -> Option<&InlineNode<'src>> {
        self.nodes.get(index).and_then(Option::as_ref)
    }

    fn whole(&mut self, index: usize) -> Option<InlineNode<'src>> {
        self.nodes.get_mut(index).and_then(Option::take)
    }

    fn slice_text(
        &mut self,
        _index: usize,
        location: Span<'src>,
        range: Range<usize>,
    ) -> Span<'src> {
        self.text.slice(location, range)
    }
}

/// The borrowing [`NodeSupply`] with its text runs sliced through a
/// [`TextCursor`] — what [`LevelSlicer`] hands [`emit_range_from`].
struct CursoredNodes<'n, 'c, 'src> {
    nodes: &'n [InlineNode<'src>],
    text: &'c mut TextCursor<'src>,
}

impl<'src> NodeSupply<'src> for CursoredNodes<'_, '_, 'src> {
    fn peek(&self, index: usize) -> Option<&InlineNode<'src>> {
        self.nodes.get(index)
    }

    fn whole(&mut self, index: usize) -> Option<InlineNode<'src>> {
        self.nodes.get(index).cloned()
    }

    fn slice_text(
        &mut self,
        _index: usize,
        location: Span<'src>,
        range: Range<usize>,
    ) -> Span<'src> {
        self.text.slice(location, range)
    }
}

/// Forward-moving slicers for one level's pass over its matches: a
/// [`SpanCursor`] over `root` for [`source_slice`] and a [`TextCursor`] for
/// [`emit_range`] and [`text_slice`].
///
/// A pass that maps each of many ascending matches back to the source through
/// those free functions pays for the whole prefix of `root` (or of the text
/// run it lands in) at every match — quadratic in a level dense with them.
/// Through a `LevelSlicer` each answer is the same, but the scans resume where
/// the previous match's left off, so the pass scans the level once. A range
/// that goes back is still answered exactly, merely without the saving (see
/// [`SpanCursor`]), so a pass need only *mostly* ascend; and since a
/// recursion into a nested level runs its own pass, it takes a fresh
/// `LevelSlicer` over [`root`](Self::root) rather than this one.
pub(super) struct LevelSlicer<'src> {
    root: SpanCursor<'src>,
    text: TextCursor<'src>,
}

impl<'src> LevelSlicer<'src> {
    pub(super) fn new(root: Span<'src>) -> Self {
        Self {
            root: SpanCursor::new(root),
            text: TextCursor::default(),
        }
    }

    /// The span [`source_slice`](Self::source_slice) slices.
    pub(super) fn root(&self) -> Span<'src> {
        self.root.base()
    }

    /// What [`source_slice`](fn@source_slice) gives for `range` over
    /// [`root`](Self::root).
    pub(super) fn source_slice(&mut self, pieces: &[Piece], range: Range<usize>) -> Span<'src> {
        source_slice_at(pieces, range, &mut self.root)
    }

    /// What `location.slice(range)` gives, for a verbatim text run's
    /// `location` — for a pass that walks a level's pieces itself rather
    /// than through [`emit_range`](Self::emit_range).
    pub(super) fn slice_text(&mut self, location: Span<'src>, range: Range<usize>) -> Span<'src> {
        self.text.slice(location, range)
    }

    /// What [`emit_range`](fn@emit_range) emits for `range`.
    pub(super) fn emit_range(
        &mut self,
        nodes: &[InlineNode<'src>],
        pieces: &[Piece],
        range: Range<usize>,
        out: &mut Vec<InlineNode<'src>>,
    ) {
        let mut supply = CursoredNodes {
            nodes,
            text: &mut self.text,
        };

        emit_range_from(&mut supply, pieces, range, out);
    }

    /// What [`text_slice`](fn@text_slice) gives for `range`.
    pub(super) fn text_slice(
        &mut self,
        nodes: &[InlineNode<'src>],
        pieces: &[Piece],
        range: Range<usize>,
    ) -> Option<CowStr<'src>> {
        let mut supply = CursoredNodes {
            nodes,
            text: &mut self.text,
        };

        text_slice_from(&mut supply, pieces, range)
    }
}

/// [`emit_range`] over any [`NodeSupply`] — the shared implementation behind
/// the borrowed wrapper above and the owning rebuilds.
pub(super) fn emit_range_from<'src, S: NodeSupply<'src>>(
    supply: &mut S,
    pieces: &[Piece],
    range: std::ops::Range<usize>,
    out: &mut Vec<InlineNode<'src>>,
) {
    // An empty range (e.g. a macro whose node consumes its whole match, so the
    // kept-suffix range is zero-width) emits nothing — never a spurious empty
    // `Text` node sliced from a piece the range merely touches.
    if range.start >= range.end {
        return;
    }

    // Start at the first piece ending past `range.start` — found by binary
    // search, since [`build_match_string`] lays pieces down in match-string
    // order without overlap, so their ends ascend too — rather than scanning
    // the level from its first piece: a rebuild emits one range per gap and
    // match, so a linear scan per range made a level dense with matches
    // quadratic.
    let mut at = pieces.partition_point(|piece| piece.s_start + piece.s_len <= range.start);

    while let Some(piece) = pieces.get(at) {
        let p_start = piece.s_start;
        let p_end = piece.s_start + piece.s_len;

        // Every piece the scan reaches ends past `range.start`, so the only
        // way one can miss the range is to start at or past its end — and
        // then, pieces being in match-string order, so does every later one.
        if p_start >= range.end {
            break;
        }

        at += 1;

        if piece.atomic {
            // An atomic piece falling wholly inside the range is emitted as
            // its own node, which is the overwhelmingly common case.
            if p_start >= range.start && p_end <= range.end {
                if let Some(node) = supply.whole(piece.node_index) {
                    out.push(node);
                }
                continue;
            }

            let Some(node) = supply.peek(piece.node_index) else {
                continue;
            };

            // A boundary that *splits* one is answerable for exactly the
            // leaves [`charref_entity`] names — the three
            // [`CharRef`](InlineNode::CharRef) leaves, whose match-string
            // bytes are the very bytes their own fold emits — because there
            // either half **is** those bytes: a [`Raw`](InlineNode::Raw) leaf
            // carrying them folds verbatim, so every partition of the entity
            // folds to the entity, and a caller cutting one (a bare URL whose
            // trailing-punctuation strip lands on an entity's own `;` — see
            // `build_inline_link_node`) can split it cleanly rather than
            // declining to handle it. Neither half has an honest
            // `'src` slice of its own (the source holds one character, or
            // `(C)`, where the match string holds an entity), so both keep the
            // leaf's whole `location` — its coarse fallback, the
            // same one a synthesized run's slices already take.
            //
            // Every other atomic piece stands in for markup that exists only
            // at fold time, one `SPAN_PLACEHOLDER` character with no bytes to
            // slice, so a partial overlap there stays what it was: clone the
            // whole piece and let the differential corpus catch any real
            // divergence.
            let Some(entity) = charref_entity(node) else {
                out.push(node.clone());
                continue;
            };

            let lo = range.start.max(p_start) - p_start;
            let hi = range.end.min(p_end) - p_start;

            // Every entity is ASCII, so both offsets are character boundaries
            // within it; the crate forbids `unwrap`, so that lookup is spelled
            // `unwrap_or_default` rather than as a branch no input reaches.
            let sliced = entity.get(lo..hi).unwrap_or_default();

            out.push(InlineNode::Raw {
                value: CowStr::from(sliced.to_string()),
                form: RawForm::AsIs,
                origin: RawOrigin::Substitution,
                location: node.span(),
            });

            continue;
        }

        // A verbatim or synthesized text run: slice it to the overlap.
        let Some(InlineNode::Text { value, location }) = supply.peek(piece.node_index) else {
            continue;
        };

        if piece.synthesized {
            // No `'src` slice exists for these bytes: slice the node's
            // *value* instead (see `slice_synthesized_run`), resuming past
            // every piece the node has.
            let location = *location;
            let slice = slice_synthesized_run(pieces, piece.node_index, &range, location);
            at = slice.next;

            let Some(sliced) = value.get(slice.value) else {
                continue;
            };

            let value = CowStr::from(sliced.to_string());

            let location = match slice.source {
                Some(source) => supply.slice_text(piece.node_index, location, source),
                None => location,
            };

            out.push(InlineNode::Text { value, location });
        } else {
            let lo = range.start.max(p_start) - p_start;
            let hi = range.end.min(p_end) - p_start;

            let location = *location;
            let sliced = supply.slice_text(piece.node_index, location, lo..hi);

            out.push(InlineNode::Text {
                value: CowStr::from(sliced.data()),
                location: sliced,
            });
        }
    }
}

/// Where the [`Text`](InlineNode::Text) node that [`emit_range`] emits for a
/// [`synthesized`](Piece::synthesized) run's part of a range comes from, as
/// [`slice_synthesized_run`] finds it.
pub(super) struct SynthesizedSlice {
    /// The part of the run's *value* the node holds.
    pub(super) value: Range<usize>,

    /// The part of the run's `location` the node is located at, for a run laid
    /// down line by line; `None` for a run that does not line up, laid down as
    /// one piece, whose node keeps the whole `location`.
    pub(super) source: Option<Range<usize>>,

    /// The index of the first piece past the run's own, where the caller
    /// resumes.
    pub(super) next: usize,
}

/// Finds what [`emit_range`] emits for the part of `range` that the
/// [`synthesized`](Piece::synthesized) run of node `node_index`, located at
/// `location`, covers.
///
/// No `'src` slice exists for a synthesized run's bytes, so the node slices
/// the run's *value* rather than its location. A run that does not line up,
/// laid down as one piece, keeps its whole `location` as the slice's coarse
/// fallback span — the same policy `split_attribute_value` already applies to
/// every fragment of an expanded value. A run laid down line by line
/// ([`push_line_pieces`]), even a single line laid down as its one
/// [`exact`](Piece::exact) piece, maps the slice back through its own pieces
/// instead, so the slice's location is the source it was read from. The
/// caller slices `location` itself, through the cursor it keeps for a run
/// sliced at many ascending places.
///
/// A caller emits no node for a slice whose value range overruns the value,
/// which only a hand-built level can hold.
pub(super) fn slice_synthesized_run(
    pieces: &[Piece],
    node_index: usize,
    range: &Range<usize>,
    location: Span<'_>,
) -> SynthesizedSlice {
    // A run's pieces are consecutive, and pieces follow their nodes' order, so
    // both ends of the run are found by binary search: a scan for them made a
    // long run sliced at many places quadratic.
    let first = pieces.partition_point(|piece| piece.node_index < node_index);
    let next = pieces.partition_point(|piece| piece.node_index <= node_index);

    let run = pieces.get(first..next).unwrap_or_default();
    let run_start = run.first().map_or(0, |piece| piece.s_start);
    let run_end = run.last().map_or(0, |piece| piece.s_start + piece.s_len);

    let lo = range.start.max(run_start);
    let hi = range.end.min(run_end);
    let base = location.byte_offset();

    // Laid down line by line: as several pieces, or as the one `exact` piece
    // of a single line.
    let lined_up = run.len() > 1 || run.first().is_some_and(|piece| piece.exact);

    let source = lined_up.then(|| {
        let source = s_range_to_src(run, lo..hi);
        source.start.saturating_sub(base)..source.end.saturating_sub(base)
    });

    SynthesizedSlice {
        value: lo.saturating_sub(run_start)..hi.saturating_sub(run_start),
        source,
        next,
    }
}

/// Returns the literal text `range` covers, reusing [`emit_range`]'s own
/// verbatim/synthesized slicing to recover it *exactly* even when `range`
/// falls inside a [`synthesized`](Piece::synthesized) piece (an attribute
/// expansion, or — reached at a tree's root — a filtered multi-line block's
/// own joined seed): unlike [`source_slice`], which snaps a boundary landing
/// *inside* a synthesized piece to that piece's own coarse edge because it
/// must return an honest `'src` [`Span`], this slices the
/// piece's own `value` instead, so the returned text is precise rather than
/// approximate — the same recovery [`emit_range`] already gives a kept
/// [`Text`](InlineNode::Text) run, just concatenated into one value instead
/// of a node list. Still yields `None` when `range` touches an
/// [`atomic`](Piece::atomic) piece (an escaped special or a rendered span) —
/// that boundary is unchanged; a caller checks
/// [`range_is_verbatim_or_synthesized`](super::macros::image::range_is_verbatim_or_synthesized)
/// first and is expected to defer exactly as before when it fails.
pub(super) fn text_slice<'src>(
    nodes: &[InlineNode<'src>],
    pieces: &[Piece],
    range: std::ops::Range<usize>,
) -> Option<CowStr<'src>> {
    text_slice_from(&mut &*nodes, pieces, range)
}

/// [`text_slice`] over any [`NodeSupply`].
fn text_slice_from<'src, S: NodeSupply<'src>>(
    supply: &mut S,
    pieces: &[Piece],
    range: std::ops::Range<usize>,
) -> Option<CowStr<'src>> {
    if range.start >= range.end {
        return Some(CowStr::from(""));
    }

    let mut emitted = Vec::new();
    emit_range_from(supply, pieces, range, &mut emitted);

    let mut parts = emitted.into_iter();

    let first = parts.next()?;
    let InlineNode::Text { value: first, .. } = first else {
        return None;
    };

    match parts.next() {
        None => Some(first),

        Some(second) => {
            let InlineNode::Text { value: second, .. } = second else {
                return None;
            };

            let mut owned = first.into_string();
            owned.push_str(&second);

            for part in parts {
                let InlineNode::Text { value, .. } = part else {
                    return None;
                };
                owned.push_str(&value);
            }

            Some(CowStr::from(owned))
        }
    }
}

/// Maps a match-string range back to its source [`Span`], sliced from `root`.
///
/// A boundary inside a verbatim [`Text`](InlineNode::Text) run maps one-to-one
/// (its match text is its source text); a boundary inside an atomic or
/// [`synthesized`](Piece::synthesized) piece has no such honest source
/// position, so it falls back to that piece's own edges —
/// snapping to the *nearer* one for an atomic piece (it never legitimately
/// falls there), or to the edge [`Bias`] names for a synthesized one, so a
/// range wholly inside a synthesized run maps to that run's *whole* node span
/// regardless of exactly where the range's boundaries land in it — the same
/// coarse policy `split_attribute_value` (in
/// [`attribute_refs`](super::attribute_refs)) already gives every fragment of
/// an expanded value.
pub(super) fn source_slice<'src>(
    pieces: &[Piece],
    range: std::ops::Range<usize>,
    root: Span<'src>,
) -> Span<'src> {
    source_slice_at(pieces, range, &mut SpanCursor::new(root))
}

/// [`source_slice`] through a [`SpanCursor`] over `root`, for a rebuild that
/// maps many ascending ranges: each slice then scans `root` only from where
/// the previous one started, rather than from `root`'s own start.
pub(super) fn source_slice_at<'src>(
    pieces: &[Piece],
    range: std::ops::Range<usize>,
    root: &mut SpanCursor<'src>,
) -> Span<'src> {
    let source = s_range_to_src(pieces, range);

    let base = root.base().byte_offset();
    root.slice(source.start.saturating_sub(base)..source.end.saturating_sub(base))
}

/// Maps each of `ranges` back to its source [`Span`] as [`source_slice`]
/// does, slicing them from `root` in one batch so that many ranges cost one
/// scan of `root` rather than one each.
pub(super) fn source_slices<'src>(
    pieces: &[Piece],
    ranges: impl IntoIterator<Item = std::ops::Range<usize>>,
    root: Span<'src>,
) -> Vec<Span<'src>> {
    let base = root.byte_offset();

    let src_ranges: Vec<_> = ranges
        .into_iter()
        .map(|range| {
            let source = s_range_to_src(pieces, range);
            source.start.saturating_sub(base)..source.end.saturating_sub(base)
        })
        .collect();

    root.slice_many(&src_ranges)
}

/// Maps a match-string `range` back to an absolute source range: its start
/// through [`s_to_src`] with [`Bias::Start`], its end with [`Bias::End`].
///
/// The start is clamped to the end, so the range is never inverted. Only an
/// empty range could invert: a start at the end of a piece that an empty
/// attribute reference follows skips past that reference's source (see
/// [`s_to_src`]), while an end at the same offset stays before it.
fn s_range_to_src(pieces: &[Piece], range: Range<usize>) -> Range<usize> {
    let end = s_to_src(pieces, range.end, Bias::End);
    let start = s_to_src(pieces, range.start, Bias::Start).min(end);
    start..end
}

/// Which edge of a piece [`s_to_src`] falls back to when a boundary lands
/// inside a [`synthesized`](Piece::synthesized) piece, matching whether the
/// boundary is a range's start or end.
#[derive(Clone, Copy)]
enum Bias {
    Start,
    End,
}

/// Maps a single match-string byte offset back to an absolute source byte
/// offset. `bias` only matters for a boundary landing inside a `synthesized`
/// piece; an atomic piece's own interior nearer-edge snap ignores it too.
fn s_to_src(pieces: &[Piece], x: usize, bias: Bias) -> usize {
    // Every piece ending before `x` falls through both tests below untouched
    // (`x` is neither before its start nor within it), so the scan can start
    // at the first piece ending at or past `x` — found by binary search rather
    // than by walking the level from its first piece for every offset mapped.
    let first = pieces.partition_point(|piece| piece.s_start + piece.s_len < x);

    let rest = pieces.get(first..).unwrap_or_default();

    for (index, piece) in rest.iter().enumerate() {
        let p_start = piece.s_start;
        let p_end = piece.s_start + piece.s_len;

        // Before this piece begins: only a **boundary character** an opaque
        // node contributes (see [`build_match_string`]) lies outside every
        // piece, and only a leading one can be reached here — an offset
        // inside a trailing one still falls at or before its own placeholder
        // piece's end, and one between two pieces is resolved by the earlier
        // piece below. Such an offset belongs to this piece's own node, whose
        // source starts here.
        if x < p_start {
            return piece.src_offset;
        }

        // A boundary exactly at the *end* of a synthesized **or atomic**
        // piece belongs to whatever comes next, not to this piece: unlike a
        // verbatim or an `exact` piece (whose `s_len` and `src_len` always
        // agree, so its own end edge and the next piece's start edge are
        // numerically the same value either way), both a synthesized piece's
        // `value` and an atomic piece's single-character placeholder (and the
        // one-byte line feed between two `exact` pieces) generally have a
        // *different* byte length than the source span they stand for — for
        // an atomic piece built from a synthesized run (an opaque span
        // rebuilt from a filtered multi-line block's joined seed — see
        // [`build`](super::build)), that source span coarsely falls back to
        // the *whole* root, so its own trailing edge can land arbitrarily far
        // from the next piece's honest start. The plain linear mapping below
        // is only honest at this piece's own `p_start` (a zero delta) — never
        // at `p_end`. Skipping to the next piece (or the past-the-last-piece
        // fallback, if there is none) lets that boundary resolve correctly
        // instead.
        if ((piece.synthesized && !piece.exact) || piece.atomic) && x == p_end {
            continue;
        }

        // The *start* of a node at the end of a verbatim or `exact` piece
        // belongs to the next piece when that one starts at the same offset
        // in the match string but later in the source: source between them
        // that contributed nothing to the match string, which an attribute
        // reference that expanded to nothing leaves (it emits no node, so no
        // piece). `[[x]]` in `a{empty}[[x]]` then starts at `[[`, not at
        // `{empty}`. Elsewhere the two edges are the same source offset, so
        // skipping would change nothing. An end at this offset stays here,
        // so the node before ends before the reference; with no next piece
        // there is nothing to skip to, so a trailing empty reference changes
        // nothing.
        if matches!(bias, Bias::Start)
            && x == p_end
            && rest.get(index + 1).is_some_and(|next| {
                next.s_start == x && next.src_offset > piece.src_offset + piece.src_len
            })
        {
            continue;
        }

        // Every piece from `first` on ends at or past `x`, so `x` falls
        // within this one (`p_start <= x <= p_end`) from here on.
        if piece.atomic {
            // Snap to the nearer edge. `p_end` is already resolved above
            // (the defer-to-next-piece branch), so only `p_start` (where
            // the tie always favors this piece's own start, `x - p_start`
            // being zero) and a defensive, never-expected interior `x`
            // reach this snap.
            return if x - p_start <= p_end - x {
                piece.src_offset
            } else {
                piece.src_offset + piece.src_len
            };
        }

        // A boundary strictly *inside* a synthesized piece (not on its
        // `p_start` edge — already excluded `p_end` above, and `p_start`
        // is exact via the plain mapping just like a verbatim piece) has
        // no honest source position, so it falls back to the edge `bias`
        // names (its coarse fallback). One line of a run that lines up with
        // its source (an `exact` piece) maps one-to-one instead, as a
        // verbatim run does.
        if piece.synthesized && !piece.exact && x > p_start {
            return match bias {
                Bias::Start => piece.src_offset,
                Bias::End => piece.src_offset + piece.src_len,
            };
        }

        return piece.src_offset + (x - p_start);
    }

    // Past the last piece: the end of the source the pieces cover, or the
    // anchor for an empty level.
    pieces
        .last()
        .map_or(0, |last| last.src_offset + last.src_len)
}

/// The [`Styled`] variant a span recognized by a [`QuoteSub`] of `variant`
/// builds: the sub's own variant, except that an attributed `mark` is
/// downgraded to an unquoted span, matching Asciidoctor's own behavior.
fn style_variant(variant: StyleVariant, has_attrlist: bool) -> StyleVariant {
    if variant == StyleVariant::Mark && has_attrlist {
        StyleVariant::Unquoted
    } else {
        variant
    }
}

#[cfg(test)]
/// The unanchored `captures_iter` loop the candidate scan replaced,
/// compiled from each sub's own [`source`](QuoteSub::source)
/// through the `regex` crate exactly as the subs were built before — the
/// reference `candidate_scan_matches_the_unanchored_reference` (in
/// `crate::tests::inline_builder_quotes_candidate_scan`, kept outside this
/// module so its lines stay out of the coverage measurement on every
/// platform) pins [`find_matches`] against, match for match.
// Test-only code (see `#[cfg(test)]` above); the unwraps are the tests-module
// idiom, which the lint's own in-tests carve-out misses only because this fn
// sits outside a `mod tests`.
#[allow(clippy::unwrap_used)]
pub(crate) fn reference_find_matches(sub: &QuoteSub, s: &str) -> Vec<QuoteMatch> {
    // As every sub was compiled before the candidate scan: through
    // `RegexBuilder` with `dot_matches_new_line`. (The superscript and
    // subscript patterns were built without the flag, but contain no `.`
    // metacharacter, so this is the same matcher.)
    let pattern = regex::RegexBuilder::new(sub.source)
        .dot_matches_new_line(true)
        .build()
        .unwrap();

    let abs_kind = |caps: &regex::Captures<'_>, end: usize| -> Option<QuoteMatchKind> {
        let whole = caps.get(0).unwrap();
        let escaped = whole.as_str().starts_with('\\');

        match sub.form {
            SpanForm::Constrained => {
                let prefix_end = caps.get(1).map_or(whole.start(), |m| m.end());
                let attrlist = caps.get(2).map(|m| m.range());
                let body = caps.get(3).map(|m| m.range())?;

                if escaped {
                    let attrlist = attrlist?;

                    return Some(QuoteMatchKind::Wrap {
                        keep_literal: Some((attrlist.start - 1)..(attrlist.end + 1)),
                        body,
                        construct: (attrlist.end + 1)..end,
                        attrlist: None,
                        variant: style_variant(sub.variant, false),
                        form: crate::inlines::SpanForm::Constrained,
                    });
                }

                let has_attrs = attrlist.is_some();

                Some(QuoteMatchKind::Wrap {
                    keep_literal: None,
                    construct: prefix_end..end,
                    body,
                    attrlist,
                    variant: style_variant(sub.variant, has_attrs),
                    form: crate::inlines::SpanForm::Constrained,
                })
            }

            SpanForm::Unconstrained => {
                if escaped {
                    return None;
                }

                let attrlist = caps.get(1).map(|m| m.range());
                let body = caps.get(2).map(|m| m.range())?;
                let has_attrs = attrlist.is_some();

                Some(QuoteMatchKind::Wrap {
                    keep_literal: None,
                    construct: whole.start()..end,
                    body,
                    attrlist,
                    variant: style_variant(sub.variant, has_attrs),
                    form: crate::inlines::SpanForm::Unconstrained,
                })
            }
        }
    };

    let mut matches = Vec::new();
    let mut from = 0usize;

    // `captures_iter` would resume after the whole match, including the
    // trailing context character the constrained monospace pattern consumes
    // only to inspect it (see [`trailing_context_len`]); resume where the
    // match proper ends instead, as a look-ahead would.
    while let Some(caps) = pattern.captures_at(s, from) {
        let whole = caps.get(0).unwrap();
        let end = whole.end() - trailing_context_len(sub, whole.as_str());

        let full = whole.start()..end;
        let kind = abs_kind(&caps, end).unwrap_or(QuoteMatchKind::Unescape);

        matches.push(QuoteMatch { full, kind });

        // Every match is non-empty, so this always moves forward.
        from = end.max(from + 1);
    }

    matches
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use super::{
        super::test_support::{
            assert_raw, assert_special_char, assert_styled, assert_text, build_src,
            build_through_quotes, fold_html, golden_passthroughs,
        },
        Masked,
    };
    use crate::{
        HasSpan, Span,
        inlines::{CharRef, InlineNode, SpanForm, StyleVariant},
        parser::HtmlInlineRenderer,
        strings::CowStr,
    };

    #[test]
    fn single_text_value_answers_only_for_one_lone_text_node() {
        use super::single_text_value;

        let text = |value: &'static str| InlineNode::Text {
            value: CowStr::from(value),
            location: Span::new(value),
        };

        let charref = || InlineNode::CharRef {
            value: CharRef::Special('<'),
            location: Span::new("<"),
        };

        // The one shape it answers for: exactly one `Text` node.
        assert_eq!(single_text_value(&[text("abc")]), Some("abc"));

        // Every other shape — none, more than one (even two `Text` nodes),
        // or a single node of any other kind — answers `None`: a caller
        // must fall back to building the match string.
        assert_eq!(single_text_value(&[]), None);
        assert_eq!(single_text_value(&[text("a"), text("b")]), None);
        assert_eq!(single_text_value(&[charref()]), None);
        assert_eq!(single_text_value(&[text("a"), charref()]), None);
    }

    #[test]
    fn every_quote_sub_has_specific_markers() {
        // Every `StyleVariant` a real `QuoteSub` carries has its own non-empty
        // marker list — the one that never appears in `quote_subs` at all
        // (`Unquoted`) is the only one `sub_markers` answers "no markers" for,
        // which `sub_markers_answers_empty_for_the_variant_no_quote_sub_carries`
        // pins directly.
        use super::{quote_subs, sub_markers};

        for sub in quote_subs() {
            assert!(
                !sub_markers(sub.variant).is_empty(),
                "{:?} has no specific markers",
                sub.variant
            );
        }
    }

    #[test]
    fn sub_markers_answers_empty_for_the_variant_no_quote_sub_carries() {
        use super::sub_markers;

        assert!(sub_markers(StyleVariant::Unquoted).is_empty());
    }

    #[test]
    fn every_quote_sub_marker_has_a_mask_bit() {
        // `apply_quotes`'s single-text fast path answers `level_may_match_sub`
        // from `marker_mask`, so every marker a real sub asks about must have
        // its own bit — a marker `marker_bit` answered `0` for would make the
        // mask test `!= 0` fail even with the marker present, silently
        // skipping a sub that should run.
        use super::{marker_bit, quote_subs, sub_markers};

        for sub in quote_subs() {
            for &marker in sub_markers(sub.variant) {
                assert_ne!(
                    marker_bit(marker),
                    0,
                    "{:?}'s marker {marker:?} has no mask bit",
                    sub.variant
                );
            }
        }
    }

    #[test]
    fn the_marker_mask_agrees_with_a_contains_scan_per_marker() {
        // The mask is a one-pass restatement of "is this marker character
        // present?", so for any text the two must agree marker by marker —
        // including multi-byte text, where a marker byte can never be part of
        // another character's encoding.
        use super::{marker_bit, marker_mask};

        for text in [
            "",
            "plain prose, nothing quote-like at all",
            "*bold* and _italic_ and `mono`",
            "#mark# ^sup^ ~sub~",
            "\"`smart`\" and '`single`'",
            "unicode — with * one marker",
            "\u{201c}curly\u{201d} but no markers",
        ] {
            let mask = marker_mask(text);

            for marker in ['*', '"', '\'', '`', '_', '#', '^', '~'] {
                assert_eq!(
                    mask & marker_bit(marker) != 0,
                    text.contains(marker),
                    "mask disagrees with contains for {marker:?} in {text:?}"
                );
            }
        }
    }

    #[test]
    fn level_may_match_sub_rules_out_a_level_missing_the_subs_own_marker() {
        use super::{level_may_match_sub, quote_subs};

        let text = |value: &'static str| InlineNode::Text {
            value: CowStr::from(value),
            location: Span::new(value),
        };

        // Plain prose carries none of the eight marker characters any
        // `QuoteSub` needs, so every sub is correctly ruled out.
        let nodes = [text("plain prose, nothing quote-like at all")];

        for sub in quote_subs() {
            assert!(
                !level_may_match_sub(&nodes, sub),
                "{:?} should not match plain prose",
                sub.variant
            );
        }

        // A level carrying only `*`, on the other hand, still rules out
        // every sub whose own marker is not `*` — the whole point of a
        // sub-specific gate over the old shared one.
        let starred = [text("*bold*")];

        for sub in quote_subs() {
            assert_eq!(
                level_may_match_sub(&starred, sub),
                sub.variant == StyleVariant::Strong,
                "{:?} disagreed on `*bold*`",
                sub.variant
            );
        }
    }

    #[test]
    fn styled_boundaries_match_the_built_in_renderer() {
        // [`styled_boundaries`] decides all but one variant from its rendering
        // *shape* rather than by rendering it. This pins that shape against the
        // renderer itself, exactly as
        // `replacement_entity_matches_the_built_in_renderer` pins the
        // replacement table, so the two cannot drift.
        use super::{LevelContext, probe_styled_boundaries, styled_boundaries};
        use crate::inlines::Styled;

        let span = |variant| Styled {
            variant,
            form: SpanForm::Constrained,
            id: None,
            roles: vec![],
            attrs: crate::attributes::Attrlist::empty(Span::new("x").slice(0..0)),
            children: vec![],
            passthrough: None,
            location: Span::new("x"),
        };

        for variant in [
            StyleVariant::Strong,
            StyleVariant::Emphasis,
            StyleVariant::Code,
            StyleVariant::Mark,
            StyleVariant::Superscript,
            StyleVariant::Subscript,
            StyleVariant::DoubleQuote,
            StyleVariant::SingleQuote,
        ] {
            let styled = span(variant);

            assert_eq!(
                styled_boundaries(&styled),
                probe_styled_boundaries(&styled),
                "boundary characters drifted from the built-in rendering of {variant:?}"
            );
        }

        // An unquoted span carrying neither a role nor an id renders to its
        // body and nothing else, so it presents no boundary of its own — and,
        // when it is all its level holds, its children fall back to whatever
        // the span itself sees on both sides.
        let bare = span(StyleVariant::Unquoted);
        assert_eq!(styled_boundaries(&bare), None);
        assert_eq!(
            LevelContext::child_contexts(
                &[InlineNode::Styled(Box::new(bare))],
                LevelContext::INSIDE_REF,
                Masked::UNKNOWN
            ),
            vec![LevelContext::INSIDE_REF]
        );

        // One carrying an id renders a `<span …>`, like every other tag. (The
        // node's own `roles` are not consulted: the fold hands the renderer
        // the span's `attrs` and `id`, and the renderer derives its roles from
        // that attribute list — so the probe reads exactly what the fold
        // will.)
        let mut identified = span(StyleVariant::Unquoted);
        identified.id = Some(CowStr::from("anchor"));
        assert_eq!(styled_boundaries(&identified), Some(('>', '<')));
    }

    #[test]
    fn styled_sibling_boundaries_match_the_built_in_renderer() {
        // [`styled_sibling_boundaries`] is the mirror image of
        // [`styled_boundaries`], reading the *outer* end of the same two runs
        // of markup — the first character of the opening one and the last of
        // the closing one — so it is pinned against the same probe.
        use super::{probe_styled_boundaries_markup, styled_sibling_boundaries};
        use crate::inlines::Styled;

        let span = |variant| Styled {
            variant,
            form: SpanForm::Constrained,
            id: None,
            roles: vec![],
            attrs: crate::attributes::Attrlist::empty(Span::new("x").slice(0..0)),
            children: vec![],
            passthrough: None,
            location: Span::new("x"),
        };

        // With the identity in hand, every variant that renders markup of its
        // own is answered from that markup's two outer characters.
        for variant in [
            StyleVariant::DoubleQuote,
            StyleVariant::SingleQuote,
            StyleVariant::Strong,
            StyleVariant::Emphasis,
            StyleVariant::Code,
            StyleVariant::Mark,
            StyleVariant::Superscript,
            StyleVariant::Subscript,
        ] {
            let styled = span(variant);

            let (opening, closing) = probe_styled_boundaries_markup(&styled);

            assert_eq!(
                styled_sibling_boundaries(&styled, Masked::known(&[])),
                (opening.chars().next(), closing.chars().next_back()),
                "sibling boundary characters drifted from the built-in rendering of {variant:?}"
            );
        }

        // An unquoted span carrying neither a role nor an id renders to its
        // body and nothing else, so what a sibling reads is that body: its
        // first and last characters, read out of the children's own match
        // string. With no children there is nothing to read.
        assert_eq!(
            styled_sibling_boundaries(&span(StyleVariant::Unquoted), Masked::known(&[])),
            (None, None)
        );

        let mut transparent = span(StyleVariant::Unquoted);
        transparent.children = vec![InlineNode::Text {
            value: CowStr::from("ab "),
            location: Span::new("ab "),
        }];

        assert_eq!(
            styled_sibling_boundaries(&transparent, Masked::known(&[])),
            (Some('a'), Some(' '))
        );

        // A one-character body is the same character on both sides, and one
        // this module cannot describe — a nested span with no identity to
        // classify it by — is no character at all.
        transparent.children = vec![InlineNode::Text {
            value: CowStr::from("a"),
            location: Span::new("a"),
        }];

        assert_eq!(
            styled_sibling_boundaries(&transparent, Masked::known(&[])),
            (Some('a'), Some('a'))
        );

        transparent.children = vec![InlineNode::Styled(Box::new(span(StyleVariant::Strong)))];

        assert_eq!(
            styled_sibling_boundaries(&transparent, Masked::UNKNOWN),
            (None, None)
        );

        // The same body, with the identity in hand: the nested span's own
        // `<strong>…</strong>` is what a sibling reads at both edges.
        assert_eq!(
            styled_sibling_boundaries(&transparent, Masked::known(&[])),
            (Some('<'), Some('>'))
        );

        // One carrying an id renders a `<span …>`, like every other tag.
        let mut identified = span(StyleVariant::Unquoted);
        identified.id = Some(CowStr::from("anchor"));

        assert_eq!(
            styled_sibling_boundaries(&identified, Masked::known(&[])),
            (Some('<'), Some('>'))
        );

        // The two **entity**-rendered variants are answered whether or not the
        // caller holds the identity: the extraction pass builds neither, so a
        // smart-quote span can only have come from the quotes step.
        for variant in [StyleVariant::DoubleQuote, StyleVariant::SingleQuote] {
            assert_eq!(
                styled_sibling_boundaries(&span(variant), Masked::UNKNOWN),
                (Some('&'), Some(';'))
            );
        }

        // Every tag-rendered variant keeps the bare placeholder where the
        // identity is missing — not because its rendering has no outer
        // characters (it has `<` and `>`), but because such a node may be the
        // passthrough-extraction pass's own wrapper, which is standing in as
        // a placeholder rather than as markup. A **transparent** span takes
        // the same guard: `[width=10]++x ++` is a wrapper that renders its
        // body and nothing else. See [`styled_sibling_boundaries`]'s own
        // scope note.
        for variant in [
            StyleVariant::Strong,
            StyleVariant::Emphasis,
            StyleVariant::Code,
            StyleVariant::Mark,
            StyleVariant::Superscript,
            StyleVariant::Subscript,
            StyleVariant::Unquoted,
        ] {
            assert_eq!(
                styled_sibling_boundaries(&span(variant), Masked::UNKNOWN),
                (None, None)
            );
        }

        // And a node the identity *names* keeps it too, which is the whole
        // point of carrying the identity: `[quotes]++text++` renders a
        // `<span class="quotes">`, but this wrapper stands in as its own
        // placeholder for every step this module runs.
        let wrapper = span(StyleVariant::Code);
        let identity = (
            wrapper.location.byte_offset(),
            wrapper.location.data().len(),
        );

        assert_eq!(
            styled_sibling_boundaries(&wrapper, Masked::known(&[identity])),
            (None, None)
        );
    }

    #[test]
    fn level_context_wraps_and_unshifts() {
        use super::LevelContext;

        // At the content's own top level the haystack is the level's own match
        // string, borrowed rather than rebuilt, and every offset is its own.
        let (haystack, prefix) = LevelContext::ROOT.haystack("abc");
        assert!(matches!(haystack, std::borrow::Cow::Borrowed("abc")));
        assert_eq!(prefix, 0);
        assert_eq!(LevelContext::unshift(0, 3, 1..3), 1..3);

        // Inside a construct the level is wrapped in the two characters that
        // construct's rendering presents, and the prefix is mapped back off.
        let (haystack, prefix) = LevelContext::INSIDE_REF.haystack("abc");
        assert_eq!(haystack, ">abc<");
        assert_eq!(prefix, 1);
        assert_eq!(LevelContext::unshift(prefix, 3, 1..4), 0..3);

        // A range reaching into either context character is clipped to the
        // level: those characters belong to the enclosing construct, which
        // already carries them.
        assert_eq!(LevelContext::unshift(prefix, 3, 0..2), 0..1);
        assert_eq!(LevelContext::unshift(prefix, 3, 3..5), 2..3);
        assert_eq!(LevelContext::unshift(prefix, 3, 4..5), 3..3);
    }

    #[test]
    fn overlapping_pieces_selects_exactly_what_the_linear_overlap_test_does() {
        // The binary search must pick out the same pieces, in the same order,
        // as the per-piece test the macro families used to apply to the whole
        // level: `s_start + s_len > start && s_start < end`. Checked over every
        // range, empty and inverted ones included, on a hand-built level with a
        // zero-length piece, a byte that belongs to no piece (an opaque span's
        // boundary character), and a range running past the end. Then on a
        // real level the builder produced, both as built and once shifted.
        use super::{LevelContext, Piece, build_match_string, overlapping_pieces};
        use crate::Parser;

        fn piece(s_start: usize, s_len: usize) -> Piece {
            Piece {
                node_index: s_start,
                s_start,
                s_len,
                src_offset: s_start,
                src_len: s_len,
                atomic: false,
                synthesized: false,
                exact: false,
            }
        }

        fn assert_agrees(pieces: &[Piece], len: usize) {
            for start in 0..=len + 1 {
                for end in 0..=len + 1 {
                    let linear: Vec<(usize, usize)> = pieces
                        .iter()
                        .filter(|p| p.s_start + p.s_len > start && p.s_start < end)
                        .map(|p| (p.s_start, p.s_len))
                        .collect();

                    let searched: Vec<(usize, usize)> = overlapping_pieces(pieces, &(start..end))
                        .iter()
                        .map(|p| (p.s_start, p.s_len))
                        .collect();

                    assert_eq!(searched, linear, "range {start}..{end}");
                }
            }
        }

        assert_agrees(&[], 3);

        let hand_built = [
            piece(0, 2),
            piece(2, 0),
            piece(2, 1),
            piece(4, 1),
            piece(5, 3),
        ];
        assert_agrees(&hand_built, 8);

        let source = Span::new("x <<a>> *b* <<c,d>> `e` +f+ y");
        let nodes = super::super::build(source, &Parser::default(), None);
        let (s, pieces) = build_match_string(&nodes, Masked::UNKNOWN);
        // A real multi-piece level, not a lone `Text` run.
        assert!(pieces.len() > 5);
        assert_agrees(&pieces, s.len());

        let shifted_context = LevelContext {
            before: Some('>'),
            after: None,
        };
        let (s, pieces) = shifted_context.shift(s, pieces);
        assert_agrees(&pieces, s.len());
    }

    #[test]
    fn level_context_shifts_a_levels_pieces_into_the_haystack() {
        use super::{LevelContext, Piece};

        fn piece(s_start: usize, s_len: usize) -> Piece {
            Piece {
                node_index: 0,
                s_start,
                s_len,
                src_offset: 100,
                src_len: s_len,
                atomic: false,
                synthesized: false,
                exact: false,
            }
        }

        // The macros step maps no offsets back: it moves the level's own
        // pieces into the haystack's coordinates instead, so one coordinate
        // system reaches every gate and slice. Only the opening character is
        // applied there, since a macro body class would swallow a
        // half-supplied closing one.
        let (haystack, pieces) =
            LevelContext::INSIDE_REF.shift("abc".to_string(), vec![piece(0, 1), piece(1, 2)]);

        assert_eq!(haystack, ">abc");
        assert_eq!(pieces[0].s_start, 1);
        assert_eq!(pieces[1].s_start, 2);

        // At the content's own top level the level is its own haystack and no
        // piece moves.
        let (haystack, pieces) = LevelContext::ROOT.shift("abc".to_string(), vec![piece(0, 3)]);

        assert_eq!(haystack, "abc");
        assert_eq!(pieces[0].s_start, 0);
    }

    #[test]
    fn child_contexts_read_a_transparent_spans_siblings() {
        use super::LevelContext;
        use crate::inlines::Styled;

        const TAG: LevelContext = LevelContext::INSIDE_REF;

        fn styled(variant: StyleVariant) -> InlineNode<'static> {
            InlineNode::Styled(Box::new(Styled {
                variant,
                form: SpanForm::Constrained,
                id: None,
                roles: Vec::new(),
                attrs: crate::attributes::Attrlist::empty(Span::new("x").slice(0..0)),
                children: Vec::new(),
                passthrough: None,
                location: Span::new("x"),
            }))
        }

        fn text(value: &'static str) -> InlineNode<'static> {
            InlineNode::Text {
                value: CowStr::from(value),
                location: Span::new(value),
            }
        }

        // A span that renders markup of its own answers from that markup and
        // never reads a sibling: `>`/`<` are what its children see whatever
        // precedes the span. A node with no children of its own carries the
        // enclosing context, which nothing reads.
        assert_eq!(
            LevelContext::child_contexts(
                &[text("a "), styled(StyleVariant::Strong)],
                LevelContext::ROOT,
                Masked::UNKNOWN
            ),
            vec![LevelContext::ROOT, TAG]
        );

        // A transparent span takes the last character of what precedes it,
        // while the closing half stays the enclosing context's.
        assert_eq!(
            LevelContext::child_contexts(
                &[text("a "), styled(StyleVariant::Unquoted)],
                TAG,
                Masked::UNKNOWN
            ),
            vec![
                TAG,
                LevelContext {
                    before: Some(' '),
                    after: Some('<'),
                }
            ]
        );

        // With nothing before it, both halves fall back to the enclosing
        // context — the answer inheriting alone always gave.
        assert_eq!(
            LevelContext::child_contexts(
                &[styled(StyleVariant::Unquoted), text(" a")],
                TAG,
                Masked::UNKNOWN
            ),
            vec![TAG, TAG]
        );

        // At the content's own top level that fallback is `^`, and a sibling
        // supplies an opening character without a closing one.
        assert_eq!(
            LevelContext::child_contexts(
                &[text("ab"), styled(StyleVariant::Unquoted)],
                LevelContext::ROOT,
                Masked::UNKNOWN
            ),
            vec![
                LevelContext::ROOT,
                LevelContext {
                    before: Some('b'),
                    after: None,
                }
            ]
        );

        // An entity-rendered span beside it presents the `;` its own
        // `&#8221;` ends in.
        assert_eq!(
            LevelContext::child_contexts(
                &[
                    styled(StyleVariant::DoubleQuote),
                    styled(StyleVariant::Unquoted)
                ],
                LevelContext::ROOT,
                Masked::UNKNOWN
            ),
            vec![
                LevelContext {
                    before: Some(';'),
                    after: Some('&'),
                },
                LevelContext {
                    before: Some(';'),
                    after: None,
                }
            ]
        );

        // A tag-rendered one contributes the bare placeholder where the caller
        // cannot say whether it is an extraction-pass wrapper, and the bare
        // placeholder says *nothing* rather than a character: the span goes on
        // inheriting.
        assert_eq!(
            LevelContext::child_contexts(
                &[styled(StyleVariant::Strong), styled(StyleVariant::Unquoted)],
                LevelContext::ROOT,
                Masked::UNKNOWN
            ),
            vec![TAG, LevelContext::ROOT]
        );

        // With the identity in hand it presents the `>` its own `<strong>`
        // ends in, exactly as a whole-content match would see there.
        assert_eq!(
            LevelContext::child_contexts(
                &[styled(StyleVariant::Strong), styled(StyleVariant::Unquoted)],
                LevelContext::ROOT,
                Masked::known(&[])
            ),
            vec![
                TAG,
                LevelContext {
                    before: Some('>'),
                    after: None,
                }
            ]
        );

        // And a node that identity *names* is an extraction-pass wrapper that
        // still stands in as a placeholder rather than as rendered markup, so
        // it goes back to contributing the bare one.
        assert_eq!(
            LevelContext::child_contexts(
                &[styled(StyleVariant::Strong), styled(StyleVariant::Unquoted)],
                LevelContext::ROOT,
                Masked::known(&[(0, 1)])
            ),
            vec![TAG, LevelContext::ROOT]
        );

        // A **transparent** span presents no markup either, but it does
        // present its own *body*: the second span here reads the space the
        // first one's body ends with, which is what a whole-content match
        // would read between the two.
        fn transparent(children: Vec<InlineNode<'static>>) -> InlineNode<'static> {
            InlineNode::Styled(Box::new(Styled {
                variant: StyleVariant::Unquoted,
                form: SpanForm::Constrained,
                id: None,
                roles: Vec::new(),
                attrs: crate::attributes::Attrlist::empty(Span::new("x").slice(0..0)),
                children,
                passthrough: None,
                location: Span::new("x"),
            }))
        }

        assert_eq!(
            LevelContext::child_contexts(
                &[transparent(vec![text("y ")]), transparent(vec![text("z")])],
                LevelContext::ROOT,
                Masked::known(&[])
            ),
            vec![
                LevelContext::ROOT,
                LevelContext {
                    before: Some(' '),
                    after: None,
                }
            ]
        );

        // The character a transparent span presents to its *neighbour* is not
        // the one its own children read: what they read is whatever precedes
        // the span, so the lookup steps back over the body's own first
        // character rather than reporting it.
        assert_eq!(
            LevelContext::child_contexts(
                &[text("a "), transparent(vec![text("bc")])],
                LevelContext::ROOT,
                Masked::known(&[])
            ),
            vec![
                LevelContext::ROOT,
                LevelContext {
                    before: Some(' '),
                    after: None,
                }
            ]
        );
    }

    #[test]
    fn a_sub_inside_a_span_reads_that_spans_own_boundary_characters() {
        // The nesting cases the enclosing span's rendering decides, each
        // pinned against the frozen golden recording (see `golden_quotes`).
        for source in [
            // The shape that named this: the double-quote sub runs *before*
            // the monospace one, so by the time monospace matches, the
            // enclosing rendering holds `&#8220;` — whose `;` its boundary
            // class excludes — where the level alone would show `^`.
            r#""``end points``""#,
            r#""`_e_`""#,
            r#""`#m#`""#,
            r#"'`_e_`'"#,
            // The same span, where the sub *does* match on both sides: a
            // boundary character of its own precedes the construct.
            r#""`x `code` y`""#,
            r#""`a _b_ c`""#,
            // A sub that runs *before* the smart-quote subs is unaffected: it
            // matched over the raw source, where no entity had been written
            // yet.
            r#""`*b*`""#,
            // A tag-rendered span presents `>` and `<`, which read exactly as
            // the start and end anchors they replace for these classes — so
            // every ordinary nesting fixture is unchanged.
            "*a `b` c*",
            "*a _b_ c*",
            "_`code` in em_",
            "#a *b* c#",
            "[.r]#a `b` c#",
            // An unquoted span that renders to its body alone presents no
            // boundary of its own.
            "[width=10]#a `b` c#",
        ] {
            assert_eq!(
                golden_quotes(source),
                fold_html(
                    &build_through_quotes(Span::new(source)),
                    &HtmlInlineRenderer::new()
                ),
                "fold diverged from the golden recording for {source:?}"
            );
        }
    }

    #[test]
    fn a_sub_beside_a_span_reads_that_spans_own_sibling_boundary_characters() {
        // The mirror image of the fixtures above, one level out: a construct
        // written *beside* an entity-rendered span reads the last character of
        // that span's own closing markup
        // (`&#8221;`, whose `;` the monospace sub's boundary class excludes),
        // where [`build_match_string`] used to stand the whole span in as one
        // [`SPAN_PLACEHOLDER`] — a private-use codepoint that belongs to no
        // boundary class at all. It now wraps that placeholder in the two
        // characters the span's rendering presents to a sibling (see
        // [`styled_sibling_boundaries`]), so both pipelines read the same
        // character there.
        for source in [
            // A construct directly after a smart-quote span, which stays
            // literal.
            r#""`a`"`code`"#,
            r#"'`a`'`code`"#,
            r##""`a`"#mark#"##,
            r#""`a`"_em_"#,
            // The same, one character further out: a space intervenes, so
            // both pipelines match.
            r#""`a`" `code`"#,
            r#"'`a`' _em_"#,
            // A construct directly *before* a smart-quote span reads that
            // span's opening `&`, which is non-word exactly as the
            // placeholder it replaces is — so both pipelines match, as they
            // did before.
            r#"`code`"`a`""#,
            r#"_em_'`a`'"#,
            // Two smart-quote spans side by side: the second sub reads the
            // first span's own closing `;`.
            r#""`a`"'`b`'"#,
            // A tag-rendered span keeps the bare placeholder, which reads as
            // `>` does to every quote boundary class (both are non-word and
            // in none of `&;:}`), so these are unchanged either way.
            "*a*`code`",
            "`code`*a*",
            "[.r]#a#`code`",
            // The same constructs at the content's own top level, where no
            // span is involved at all.
            "`code`",
            "#mark#",
        ] {
            assert_eq!(
                golden_quotes(source),
                fold_html(
                    &build_through_quotes(Span::new(source)),
                    &HtmlInlineRenderer::new()
                ),
                "fold diverged from the golden recording for {source:?}"
            );
        }
    }

    #[test]
    fn a_sub_inside_a_transparent_span_reads_that_spans_own_siblings() {
        // The half both tests above name: a **transparent** span — an
        // unquoted span whose attribute list resolves to neither a role nor an
        // id — renders to its body and nothing else, so what its children read
        // is not the enclosing construct's markup but whatever stands *beside
        // the span itself*. Only one sub can reach this at all: the
        // constrained `#mark#` is the last boundary-reading sub in the list,
        // so the span it looks across must have been built by the
        // unconstrained `##mark##` one place ahead of it.
        //
        // `x[width=10]###c# d##` is the shape that names it. The string
        // pipeline's haystack after the unconstrained sub is `x#c# d`, where
        // the `#` is preceded by a word character and the constrained sub's
        // own `(^|[^\w&;:}])` rejects it; the level alone showed `^`, and
        // wrapped it.
        for source in [
            // A word character beside the span, which both pipelines now
            // reject.
            "x[width=10]###c# d##",
            "*x[width=10]###c# d##*",
            // The same sibling one character further out: a space, which both
            // pipelines accept.
            "x [width=10]###c# d##",
            "*x [width=10]###c# d##*",
            // No sibling at all, where the span really is all its level holds
            // and the enclosing context is the right answer — `^` at the
            // content's own top level, and the enclosing `<strong>`'s own `>`
            // inside one.
            "[width=10]###c# d##",
            "*[width=10]###c# d##*",
            // A tag-rendered span beside it contributes the bare placeholder,
            // which reads as its `>` does to this boundary class (both are
            // non-word and in none of `&;:}`).
            "*x*[width=10]###c# d##",
            // A construct away from the span's own edge, where the character
            // before it is the level's own text in both pipelines.
            "x[width=10]##d #c# e##",
            // And a sibling *after* the span, which supplies nothing: the
            // closing half is deliberately not carried (see
            // [`LevelContext::child_contexts`]).
            "[width=10]###c# d##x",
            "[width=10]###c# d## x",
        ] {
            assert_eq!(
                golden_quotes(source),
                fold_html(
                    &build_through_quotes(Span::new(source)),
                    &HtmlInlineRenderer::new()
                ),
                "fold diverged from the golden recording for {source:?}"
            );
        }
    }

    #[test]
    fn a_sub_closing_on_a_transparent_spans_sibling_is_a_documented_divergence() {
        // The closing half [`LevelContext::child_contexts`] deliberately does
        // not carry. A boundary class reads one character and, where it
        // consumes one, the replacer writes it back — which
        // [`LevelContext::unshift`]'s clip reproduces by leaving the character
        // with the sibling that owns it. A *delimiter* swallows it instead,
        // and what the replacer swallows it deletes: here the constrained
        // `#mark#` sub's own closing `#` is the sibling, so a level given it
        // would build a span and still emit the `#` a level out.
        //
        // Supplying it would make this shape differently wrong rather than
        // right; closing it means letting one level's rebuild consume a node
        // another level owns.
        let source = "x[width=10]##d #c###";

        let folded = fold_html(
            &build_through_quotes(Span::new(source)),
            &HtmlInlineRenderer::new(),
        );

        assert_ne!(
            golden_quotes(source),
            folded,
            "expected the documented divergence to still reproduce"
        );

        // A whole-content match sees `xd #c#`, all of it one flat
        // string, so the sub wraps `c`; the tree holds `d #c` inside the span
        // and the closing `#` beside it, and leaves both literal.
        assert_eq!(golden_quotes(source), "xd <mark>c</mark>");
        assert_eq!(folded, "xd #c#");
    }

    #[test]
    fn a_sub_beside_a_masked_passthrough_wrapper_keeps_the_bare_placeholder() {
        // The one tag-rendered span that presents *no* markup to a sibling.
        // The passthrough-extraction pass builds a [`Styled`] wrapper of its
        // own for an attribute-list-prefixed passthrough, standing in as its
        // own placeholder rather than as markup for every step this module
        // runs — so a sibling reads that placeholder, which is exactly what
        // the bare placeholder reads as. The
        // identity `masked` carries is what tells one from a genuinely
        // rendered span of the identical shape.
        //
        // Asserted directly on the match string, since a quote boundary class
        // cannot tell a `>` from the placeholder in the first place (which is
        // why the quotes step goes on passing `Masked::UNKNOWN`).
        use super::{SPAN_PLACEHOLDER, build_match_string, styled_sibling_boundaries};
        use crate::inlines::Styled;

        // An id rather than a role, so the probe sees a `<span …>`: the fold
        // hands the renderer the span's `attrs` and `id` and lets it derive
        // the roles, so a `roles` field with no attribute list behind it
        // renders nothing (see
        // `styled_boundaries_match_the_built_in_renderer`).
        let styled = Styled {
            variant: StyleVariant::Unquoted,
            form: SpanForm::Unconstrained,
            id: Some(CowStr::from("x")),
            roles: Vec::new(),
            attrs: crate::attributes::Attrlist::empty(Span::new("[#x]##y##").slice(0..0)),
            children: Vec::new(),
            passthrough: None,
            location: Span::new("[#x]##y##"),
        };

        let identity = (styled.location.byte_offset(), styled.location.data().len());

        assert_eq!(
            styled_sibling_boundaries(&styled, Masked::known(&[identity])),
            (None, None)
        );

        let (s, pieces) = build_match_string(
            &[InlineNode::Styled(Box::new(styled.clone()))],
            Masked::known(&[identity]),
        );

        assert_eq!(s, SPAN_PLACEHOLDER.to_string());
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].s_start, 0);

        // The same node, *not* named by the identity, is a span that really
        // has been rendered — and presents the two characters its
        // `<span class="x">…</span>` puts beside its siblings.
        let (s, pieces) =
            build_match_string(&[InlineNode::Styled(Box::new(styled))], Masked::known(&[]));

        assert_eq!(s, format!("<{SPAN_PLACEHOLDER}>"));
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].s_start, 1);
    }

    #[test]
    fn a_transparent_spans_placeholder_carries_its_own_body() {
        // A span that renders to its body and nothing else presents *that
        // body* to a sibling, where every other variant presents its markup —
        // so the placeholder standing in for it carries the body's own two
        // outer characters, read out of the children's own match string.
        //
        // Asserted directly on the match string for the reason the wrapper
        // test above is: the class that reads these characters is the macros
        // step's, and it is the only step holding the identity that gates
        // them.
        use super::{SPAN_PLACEHOLDER, build_match_string};
        use crate::inlines::Styled;

        let styled = |children| Styled {
            variant: StyleVariant::Unquoted,
            form: SpanForm::Unconstrained,
            id: None,
            roles: Vec::new(),
            attrs: crate::attributes::Attrlist::empty(Span::new("[width=10]##x ##").slice(0..0)),
            children,
            passthrough: None,
            location: Span::new("[width=10]##x ##"),
        };

        let text = |value: &'static str| InlineNode::Text {
            value: CowStr::from(value),
            location: Span::new(value),
        };

        let body = || vec![text("x ")];

        // With the identity in hand, the body's first and last characters land
        // on either side of the placeholder — and the piece still covers the
        // placeholder alone, so the two belong to no node and no range a
        // caller slices moves.
        let (s, pieces) = build_match_string(
            &[InlineNode::Styled(Box::new(styled(body())))],
            Masked::known(&[]),
        );

        assert_eq!(s, format!("x{SPAN_PLACEHOLDER} "));
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].s_start, 1);

        // Without it — every step but `macros` — the span this module cannot
        // rule out being an extraction wrapper keeps the bare placeholder,
        // byte for byte what it carried before.
        let (s, pieces) = build_match_string(
            &[InlineNode::Styled(Box::new(styled(body())))],
            Masked::UNKNOWN,
        );

        assert_eq!(s, SPAN_PLACEHOLDER.to_string());
        assert_eq!(pieces[0].s_start, 0);

        // And a node the identity *names* is such a wrapper — `[width=10]++x
        // ++` renders its body and nothing else too, and it stands in
        // as its own placeholder there, which
        // is exactly what a bare placeholder reads as.
        let wrapper = styled(body());

        let identity = (
            wrapper.location.byte_offset(),
            wrapper.location.data().len(),
        );

        let (s, _) = build_match_string(
            &[InlineNode::Styled(Box::new(wrapper))],
            Masked::known(&[identity]),
        );

        assert_eq!(s, SPAN_PLACEHOLDER.to_string());
    }

    #[test]
    fn the_replacements_pre_filter_reads_every_contribution_kind() {
        // The piecewise pre-filter (`level_may_have_replacements`) must answer
        // exactly as sniffing the built match string would, per contribution
        // kind: a `CharRef`'s entity bytes (whose `&` is in the sniff's
        // class), a smart-quote span's presented boundary `&`, a straddle
        // ending on a non-final text run, and — negatively — a tag-rendered
        // span under `Masked::UNKNOWN`, which stands as the bare placeholder
        // and can satisfy nothing.
        use super::level_may_have_replacements;
        use crate::inlines::{CharRef, Styled};

        let text = |value: &'static str| InlineNode::Text {
            value: CowStr::from(value),
            location: Span::new(value),
        };

        let styled = |variant| {
            InlineNode::Styled(Box::new(Styled {
                variant,
                form: SpanForm::Constrained,
                id: None,
                roles: Vec::new(),
                attrs: crate::attributes::Attrlist::empty(Span::new("").slice(0..0)),
                children: vec![text("x")],
                passthrough: None,
                location: Span::new("\"`x`\""),
            }))
        };

        // A `CharRef` contributes its entity, whose `&` sniffs.
        assert!(level_may_have_replacements(&[InlineNode::CharRef {
            value: CharRef::Special('<'),
            location: Span::new("<"),
        }]));

        // A smart-quote span presents `&#8220;`'s own `&` to its siblings.
        assert!(level_may_have_replacements(&[styled(
            StyleVariant::DoubleQuote
        )]));

        // A non-final text run ending a proper prefix of `--` admits the
        // level through the straddle rule; the same run standing last cannot
        // straddle anything.
        assert!(level_may_have_replacements(&[text("x-"), text("y")]));
        assert!(!level_may_have_replacements(&[text("x-")]));

        // A tag-rendered span is unclassified without the extraction pass's
        // identity: a bare placeholder, sniffing nothing.
        assert!(!level_may_have_replacements(&[styled(
            StyleVariant::Strong
        )]));

        // An entity that carries no sniffable byte — a shape no producer
        // builds, since a real entity is always `&…;` — falls through to the
        // nodes after it rather than answering for the level.
        assert!(!level_may_have_replacements(&[InlineNode::CharRef {
            value: CharRef::Entity(CowStr::from("x")),
            location: Span::new("x"),
        }]));
    }

    #[test]
    fn a_real_documents_nested_span_tree_folds_to_its_rendered_string() {
        // End-to-end, through the real parse path, on this shape: `"``end
        // points``"` is a golden fixture of its own
        // (`tests::asciidoc_lang::text::troubleshoot_unconstrained_formatting`
        // asserts the inner backticks stay literal), so a tree that recognized
        // a `<code>` span there would regress it.
        use crate::{
            Parser,
            blocks::{FindBlocks, IsBlock},
        };

        let doc = Parser::default().parse(concat!(
            "== A heading\n",
            "\n",
            "That only gives you \"``end points``\".\n",
            "\n",
            "A *span ending in --* here.\n",
        ));

        let mut folded_blocks = 0;

        for block in doc.descendant_blocks() {
            let (Some(rendered), Some(inlines)) = (block.rendered_content(), block.inlines())
            else {
                continue;
            };

            assert_eq!(
                super::super::fold_html(
                    inlines,
                    &HtmlInlineRenderer::new(),
                    &Parser::default().render_context()
                ),
                rendered,
                "fold diverged from the rendered string for {inlines:?}"
            );

            folded_blocks += 1;
        }

        // The two paragraphs; the section that contains them holds no inline
        // content of its own and is skipped.
        assert_eq!(folded_blocks, 2, "expected both paragraphs to be checked");
    }

    #[test]
    fn a_real_documents_sibling_span_tree_folds_to_its_rendered_string() {
        // End-to-end, through the real parse path, on the shape one level out
        // from the test above: a construct written *beside* an entity-rendered
        // span, whose rendering supplies a `;` from `&#8221;` where the
        // tree holds one placeholder.
        use crate::{
            Parser,
            blocks::{FindBlocks, IsBlock},
        };

        let doc = Parser::default().parse(concat!(
            "== A heading\n",
            "\n",
            "She said \"`hello`\"`code` and meant it.\n",
            "\n",
            "Then '`this`'`that` and \"`one`\"'`two`' in a row.\n",
            "\n",
            "And x[width=10]###c# d## beside x [width=10]###c# d## here.\n",
        ));

        let mut folded_blocks = 0;

        for block in doc.descendant_blocks() {
            let (Some(rendered), Some(inlines)) = (block.rendered_content(), block.inlines())
            else {
                continue;
            };

            assert_eq!(
                super::super::fold_html(
                    inlines,
                    &HtmlInlineRenderer::new(),
                    &Parser::default().render_context()
                ),
                rendered,
                "fold diverged from the rendered string for {inlines:?}"
            );

            folded_blocks += 1;
        }

        // The three paragraphs; the section that contains them holds no inline
        // content of its own and is skipped.
        assert_eq!(folded_blocks, 3, "expected every paragraph to be checked");
    }

    #[test]
    fn a_real_documents_tag_rendered_sibling_tree_folds_to_its_rendered_string() {
        // End-to-end, through the real parse path, on the **tag**-rendered half
        // of the shape above — the one the extraction pass's identity had to
        // reach recognition for. A URL written against a closing tag's own `>`
        // links; one written against the pass's own wrapper, which still
        // stands in as its own placeholder, stays literal.
        use crate::{
            Parser,
            blocks::{FindBlocks, IsBlock},
        };

        let doc = Parser::default().parse(concat!(
            "== A heading\n",
            "\n",
            "See **bold**https://example.org and __em__https://example.org here.\n",
            "\n",
            "But [quotes]++x++https://example.org stays literal.\n",
            "\n",
            "And *x*[width=10]#doc@example.org# beside *x [width=10]#doc@example.org#*.\n",
        ));

        let mut folded_blocks = 0;

        for block in doc.descendant_blocks() {
            let (Some(rendered), Some(inlines)) = (block.rendered_content(), block.inlines())
            else {
                continue;
            };

            assert_eq!(
                super::super::fold_html(
                    inlines,
                    &HtmlInlineRenderer::new(),
                    &Parser::default().render_context()
                ),
                rendered,
                "fold diverged from the rendered string for {inlines:?}"
            );

            folded_blocks += 1;
        }

        // The three paragraphs; the section that contains them holds no inline
        // content of its own and is skipped.
        assert_eq!(folded_blocks, 3, "expected every paragraph to be checked");
    }

    #[test]
    fn replacement_entity_matches_the_built_in_renderer() {
        // The table `build_match_string` reads is the built-in backend's own
        // rendering of each replacement — the bytes this position holds
        // from the replacements step onward — so the two cannot
        // be allowed to drift. Every value the classifier recognizes is
        // checked against the renderer that produces it, and a value no rule
        // produces has no entity at all (`build_match_string` stands such a
        // leaf in as one opaque placeholder, as it did for every replacement
        // before this).
        use super::super::callouts::replacement_type_of;
        use crate::parser::InlineRenderer;

        for value in [
            "\u{a9}",
            "\u{ae}",
            "\u{2122}",
            "\u{2009}\u{2014}\u{2009}",
            "\u{2014}\u{200b}",
            "\u{2026}\u{200b}",
            "\u{2019}",
            "\u{2190}",
            "\u{21d0}",
            "\u{2192}",
            "\u{21d2}",
        ] {
            let type_ = replacement_type_of(value).unwrap();

            let mut rendered = String::new();
            HtmlInlineRenderer::new().render_character_replacement(
                type_,
                &crate::Parser::default().render_context(),
                &mut rendered,
            );

            assert_eq!(
                super::replacement_entity(value),
                Some(rendered.as_str()),
                "match-string bytes drifted from the built-in rendering of {value:?}"
            );
        }

        assert!(super::replacement_entity("not a replacement").is_none());
    }

    /// The frozen golden recording through the **quotes** step for `source`,
    /// used as the oracle: `Content::from` then `SpecialCharacters` then
    /// `Quotes`, exactly the order [`build`] runs them.
    fn golden_quotes(source: &str) -> String {
        crate::content::inline_builder::snapshot::recorded("quotes", source)
    }

    #[test]
    fn fold_matches_the_string_pipeline_through_quotes() {
        // For each fixture, folding the single-pass tree (special characters +
        // quotes) reproduces the golden recording's output byte-for-byte. This
        // is the differential corpus that pins the quotes
        // step.
        let fixtures = [
            // No quotes.
            "plain text",
            "a < b & c > d",
            // Constrained, the core variants.
            "*bold*",
            "_italic_",
            "`code`",
            "#mark#",
            "a *bold* here",
            "punctuation: *bold*, and _more_.",
            // Unconstrained.
            "**bo**ld",
            "__it__alic",
            "##ma##rk",
            "un**con**strained",
            // Superscript / subscript (always unconstrained, single char).
            "H~2~O",
            "E = mc^2^",
            // Smart quotes.
            "\"`double`\"",
            "'`single`'",
            // Nesting: a later sub matches inside an earlier span's body.
            "*a _b_ c*",
            "*a `b` c*",
            "_*strong* in em_",
            "`*b* and _i_`",
            // Specials adjacent to quotes exercise the escaped-boundary
            // classes.
            "*a<b>c*",
            "before < *bold* > after",
            // Escapes: constrained, unconstrained, and escaped-with-attributes.
            "\\*not bold*",
            "\\_not italic_",
            "\\**not bold**",
            "\\[role]*bold*",
            // Escaped constrained quotes *after* a boundary character: the
            // backslash is the match's leading boundary group, so it is still
            // recognized as an escape (not wrapped).
            "a \\*x*",
            "foo \\_bar_",
            "x \\`code`",
            "word \\#m#",
            // Monospace-constrained followed by a quote character cannot close
            // there (the look-ahead), and closes on a later backtick if any.
            "a `b`\" c",
            "x `y`' z",
            "\\`m`\" n",
            // Roles / ids on a span.
            "[.lead]#tagline#",
            "[#anchor]*bold*",
            "[.a.b]_x_",
            "['quoted role']#x#",
            "[.role1.role2]#x#",
            // An attribute list carrying a special character. The escaping
            // step runs *before* this one, so `quote_attributes` parses the
            // already-escaped text and renders the entity straight into the
            // `class`/`id` attribute, in every spelling an attribute list has.
            "[.a<b]*bold*",
            "[#a&b]#x#",
            "[a<b]#x#",
            // The same, on the *unconstrained* branch, whose attribute list is
            // its own capture group.
            "[.role]##x##",
            "[.a<b]##x##",
            "[role=\"a<b\"]*bold*",
            "['a<b&c']*bold*",
            "[.a&b.c<d]_x_",
            "[#i&d.r<le]*bold*",
            // Shorthand names that name *nothing*. Both pipelines read a span's
            // attribute list through the same `Attrlist`, so the rule that a
            // whitespace-only name is dropped exactly as a missing one is
            // reaches the tree with it: the first `#` item here no longer
            // shadows the real id behind it.
            "[x#\t#realid]#x#",
            "[x% ]#x#",
            "[x%\t]#x#",
            "[.\t.role]#x#",
            "[%%%%]#x#",
            "[.role]#a < b#",
            // The `"`-escaping the built-in backend adds on top (a quoted
            // positional role and a `role=` value alike) composes with it: the
            // specials stay singly escaped either way.
            "['x\" onmouseover=\"y']*bold*",
            "[role='a\"b']#x#",
            // Escaped-with-attributes: the `[…]` is kept literal (and escaped
            // as ordinary text by the step before this one) while the body is
            // still wrapped with no attribute list at all.
            "\\[a<b]*bold*",
            // Deeper nesting and repeated spans.
            "nested *_`all three`_* here",
            "*a* *b* *c*",
            "*x*y*z*",
            "**a *b* c**",
            "a `b` `c` `d` e",
            // A run that spans a newline.
            "multi\nline *strong\nspan* end",
            // Monospace-before-quote look-ahead.
            "{leading}`code``",
            "a `b\"c` d",
            // Specials interacting with the escaped boundary classes.
            "`<code>&amp;</code>`",
            "*bold with ` backtick*",
            // No match despite a quote-like character.
            "1 * 2 * 3",
            "a_b_c",
            "* not a list *",
        ];

        let renderer = HtmlInlineRenderer::new();

        for fixture in fixtures {
            let folded = fold_html(&build_through_quotes(Span::new(fixture)), &renderer);

            assert_eq!(
                folded,
                golden_quotes(fixture),
                "fold diverged from the golden recording for {fixture:?}"
            );
        }
    }

    #[test]
    fn a_seed_whose_lines_line_up_with_its_source_locates_each_node_on_its_line() {
        use super::apply_quotes;
        use crate::Parser;

        // What a paragraph read from a CRLF source, with a line comment
        // dropped and an indent stripped, hands the builder: a value that is
        // not its source's text, but whose lines are its source's lines.
        let root = Span::new("a *b*\r\n// x\r\nc _d_\r\n  e");
        let seed = vec![InlineNode::Text {
            value: CowStr::from("a *b*\nc _d_\ne".to_string()),
            location: root,
        }];

        let nodes = apply_quotes(seed, root, &Parser::default(), &mut None);

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer {}),
            "a <strong>b</strong>\nc <em>d</em>\ne"
        );

        // Each node is located where it was read, and a line feed where the
        // source between its two lines is.
        let spans: Vec<&str> = nodes.iter().map(|node| node.span().data()).collect();
        assert_eq!(spans, ["a ", "*b*", "\r\n// x\r\nc ", "_d_", "\r\n  e"]);

        let strong = assert_styled(&nodes[1], StyleVariant::Strong, SpanForm::Constrained);
        assert_eq!(strong[0].span().data(), "b");

        let emphasis = assert_styled(&nodes[3], StyleVariant::Emphasis, SpanForm::Constrained);
        assert_eq!(emphasis[0].span().data(), "d");
        assert_eq!(emphasis[0].span().line(), 3);

        // A run that does not line up keeps its whole span, as before.
        let root = Span::new("{x}");
        let seed = vec![InlineNode::Text {
            value: CowStr::from("a *b*\nc".to_string()),
            location: root,
        }];

        let nodes = apply_quotes(seed, root, &Parser::default(), &mut None);
        assert!(nodes.iter().all(|node| node.span() == root));
    }

    #[test]
    fn a_seed_of_one_line_that_lines_up_with_its_source_locates_each_node() {
        use super::apply_quotes;
        use crate::Parser;

        // What a paragraph of one line hands the builder when it lost its
        // indent, or when its source runs on over a comment line below it.
        for root in ["  a *b* c", "a *b* c\r\n// x"] {
            let root = Span::new(root);
            let seed = vec![InlineNode::Text {
                value: CowStr::from("a *b* c".to_string()),
                location: root,
            }];

            let nodes = apply_quotes(seed, root, &Parser::default(), &mut None);

            assert_eq!(
                fold_html(&nodes, &HtmlInlineRenderer {}),
                "a <strong>b</strong> c"
            );

            // Each node is located where it was read, not at the whole seed.
            let spans: Vec<&str> = nodes.iter().map(|node| node.span().data()).collect();
            assert_eq!(spans, ["a ", "*b*", " c"], "{root:?}");

            let strong = assert_styled(&nodes[1], StyleVariant::Strong, SpanForm::Constrained);
            assert_eq!(strong[0].span().data(), "b");
        }

        // One that does not line up keeps its whole span, as before.
        let root = Span::new("{x}");
        let seed = vec![InlineNode::Text {
            value: CowStr::from("a *b* c".to_string()),
            location: root,
        }];

        let nodes = apply_quotes(seed, root, &Parser::default(), &mut None);
        assert!(nodes.iter().all(|node| node.span() == root));
    }

    #[test]
    fn a_node_right_after_an_attribute_reference_that_expands_to_nothing_starts_after_it() {
        use crate::{
            HasSpan, Parser,
            blocks::{FindBlocks, IsBlock},
        };

        // Each paragraph's inline spans, through the real parse path.
        fn spans(source: &str) -> Vec<String> {
            let doc = Parser::default().parse(source);

            doc.descendant_blocks()
                .filter_map(|block| block.inlines().map(<[_]>::to_vec))
                .flatten()
                .map(|node| node.span().data().to_string())
                .collect()
        }

        // The anchor starts at `[[`, not at `{empty}`: verbatim, lost-indent
        // and trailing-comment paragraphs alike.
        for source in [
            "a{empty}[[x]]",
            "[normal]\n  a{empty}[[x]]",
            "a{empty}[[x]]\n// c",
        ] {
            assert_eq!(spans(source), ["a", "[[x]]"], "{source:?}");
        }

        // So do other macros, and nodes after several empty references.
        assert_eq!(spans("a{empty}<<id>>"), ["a", "<<id>>"]);
        assert_eq!(spans("a{empty}image:x.png[]"), ["a", "image:x.png[]"]);
        assert_eq!(spans("a{empty}{empty}[[x]]"), ["a", "[[x]]"]);
        assert_eq!(spans("a{empty}[[x]]{empty}[[y]]"), ["a", "[[x]]", "[[y]]"]);

        // A span the quotes step recognizes was already right.
        assert_eq!(spans("a{empty}*b*"), ["a", "*b*"]);

        // A reference that expands to something keeps its own node.
        assert_eq!(spans(":x: v\n\na{x}[[y]]"), ["a", "{x}", "[[y]]"]);

        // A trailing empty reference has nothing after it to start.
        for source in ["a{empty}", "a{empty}\n// c", "[normal]\n  a{empty}"] {
            assert_eq!(spans(source), ["a"], "{source:?}");
        }
    }

    #[test]
    fn s_to_src_guards_are_defensive() {
        use super::{Bias, Piece, s_to_src};

        // In practice every boundary `s_to_src` maps falls on a literal
        // delimiter (a text position) or on a **boundary character** an opaque
        // node contributes, so the atomic-snap, before-first, and past-last
        // branches are defensive. Exercise them directly to document the
        // intended fallback. Bias is irrelevant to an atomic piece, so
        // `Bias::Start` is used throughout.
        let atomic = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 4,
            src_offset: 10,
            src_len: 1,
            atomic: true,
            synthesized: false,
            exact: false,
        };

        // A boundary inside an atomic piece snaps to the nearer edge.
        assert_eq!(s_to_src(std::slice::from_ref(&atomic), 1, Bias::Start), 10);
        assert_eq!(s_to_src(std::slice::from_ref(&atomic), 3, Bias::Start), 11);

        // A boundary past the last piece falls back to the source end.
        assert_eq!(s_to_src(std::slice::from_ref(&atomic), 9, Bias::Start), 11);

        // A boundary before the first piece begins — the leading boundary
        // character an opaque node contributes, the one position no piece
        // covers — resolves to that piece's own source start.
        let offset = Piece {
            s_start: 2,
            ..atomic
        };

        assert_eq!(s_to_src(std::slice::from_ref(&offset), 0, Bias::Start), 10);

        // No pieces (an empty level) anchors at the source start.
        assert_eq!(s_to_src(&[], 0, Bias::Start), 0);
    }

    #[test]
    fn s_to_src_biases_a_synthesized_piece_to_its_whole_node_span() {
        use super::{Bias, Piece, s_to_src};

        // A boundary landing *strictly inside* a synthesized piece (its
        // match-string bytes have no honest source counterpart, since its
        // `s_len` here — 9 — differs from its `src_len` — 10) falls back to
        // the whole node span: its start edge (100) for a `Bias::Start`
        // boundary, its end edge (110) for a `Bias::End` one.
        //
        // Its own two edges (`x == 0`, `x == 9`) are a distinct case, pinned
        // by `s_to_src_resolves_a_synthesized_pieces_own_edges_exactly`
        // below: `p_start` already has an honest position (delta zero) and
        // `p_end` is skipped to whatever comes next, so *neither* runs
        // through this bias fallback — only interior positions like `3` do.
        let synthesized = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 9,
            src_offset: 100,
            src_len: 10,
            atomic: false,
            synthesized: true,
            exact: false,
        };

        assert_eq!(
            s_to_src(std::slice::from_ref(&synthesized), 3, Bias::Start),
            100
        );
        assert_eq!(
            s_to_src(std::slice::from_ref(&synthesized), 3, Bias::End),
            110
        );
    }

    #[test]
    fn s_to_src_resolves_a_synthesized_pieces_own_edges_exactly() {
        use super::{Bias, Piece, s_to_src};

        // A boundary landing exactly on a synthesized piece's own start or
        // end edge has an honest position regardless of `bias` — unlike an
        // interior boundary (see the test above), it never falls back to the
        // coarse whole-node span. This is what keeps a construct recognized
        // *immediately after* a synthesized run (e.g. a second `image:` macro
        // right after an `{sp}` attribute reference) from having its node's
        // location wrongly swallow the synthesized run's own source bytes —
        // a real regression this test reproduces at the `Piece` level
        // (see `image::tests::matches_the_golden_pipelines_registration_for_a_broad_fixture_set`
        // for the end-to-end fixture that first caught it).
        fn synthesized_piece() -> Piece {
            Piece {
                node_index: 0,
                s_start: 5,
                s_len: 9, // match-string range [5, 14)
                src_offset: 100,
                src_len: 10, // source range [100, 110)
                atomic: false,
                synthesized: true,
                exact: false,
            }
        }

        // A lone synthesized piece: its own start edge is exact for both
        // biases; its own end edge has no *next* piece to defer to, so it
        // falls back to the past-the-last-piece anchor, which for this piece
        // alone is its own end — numerically the same as the whole-node-span
        // fallback here, but arrived at without going through `Bias` at all.
        let pieces = [synthesized_piece()];
        assert_eq!(s_to_src(&pieces, 5, Bias::Start), 100);
        assert_eq!(s_to_src(&pieces, 5, Bias::End), 100);
        assert_eq!(s_to_src(&pieces, 14, Bias::Start), 110);
        assert_eq!(s_to_src(&pieces, 14, Bias::End), 110);

        // With a verbatim piece immediately following (the common case — a
        // recognized construct starting right where the synthesized run
        // ends), the shared boundary (`x == 14`) resolves through the
        // *following* piece's own honest linear mapping instead, giving the
        // same edge value (110) as the piece-alone case above, but arrived
        // at correctly rather than by the synthesized piece's own (invalid,
        // since `s_len != src_len` for it) linear mapping.
        let following = Piece {
            node_index: 1,
            s_start: 14,
            s_len: 4,
            src_offset: 110,
            src_len: 4,
            atomic: false,
            synthesized: false,
            exact: false,
        };
        let pieces = [synthesized_piece(), following];
        assert_eq!(s_to_src(&pieces, 14, Bias::Start), 110);
        assert_eq!(s_to_src(&pieces, 14, Bias::End), 110);
        assert_eq!(s_to_src(&pieces, 16, Bias::Start), 112);
    }

    #[test]
    fn s_to_src_starts_past_source_that_contributed_nothing() {
        use super::{Bias, Piece, s_range_to_src, s_to_src};

        // The level `a{empty}[[x]]` builds once its empty reference is gone:
        // `a` and `[[x]]` meet at match offset 1, but `{empty}` lies between
        // them in the source.
        let a = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 1,
            src_offset: 0,
            src_len: 1,
            atomic: false,
            synthesized: false,
            exact: false,
        };
        let anchor = Piece {
            node_index: 1,
            s_start: 1,
            s_len: 5,
            src_offset: 8,
            src_len: 5,
            ..a
        };
        let pieces = [a.clone(), anchor.clone()];

        // A start there is the next piece's start; an end stays at `a`'s.
        assert_eq!(s_to_src(&pieces, 1, Bias::Start), 8);
        assert_eq!(s_to_src(&pieces, 1, Bias::End), 1);
        assert_eq!(s_range_to_src(&pieces, 0..1), 0..1);
        assert_eq!(s_range_to_src(&pieces, 1..6), 8..13);

        // An empty range there is not inverted.
        assert_eq!(s_range_to_src(&pieces, 1..1), 1..1);

        // The same for one line of a run that lines up with its source.
        let exact = Piece {
            synthesized: true,
            exact: true,
            ..a.clone()
        };
        assert_eq!(s_to_src(&[exact, anchor.clone()], 1, Bias::Start), 8);

        // Pieces whose sources meet are unchanged: the edges agree anyway.
        let adjacent = Piece {
            src_offset: 1,
            ..anchor
        };
        assert_eq!(s_to_src(&[a.clone(), adjacent], 1, Bias::Start), 1);

        // With nothing after (a trailing empty reference), a start stays.
        assert_eq!(s_to_src(std::slice::from_ref(&a), 1, Bias::Start), 1);
        assert_eq!(s_range_to_src(std::slice::from_ref(&a), 1..1), 1..1);
    }

    #[test]
    fn s_to_src_defers_an_atomic_pieces_own_trailing_edge_to_the_next_piece() {
        use super::{Bias, Piece, s_to_src};

        // Regression test for
        // <https://github.com/asciidoc-rs/asciidoc-parser/issues/1394>, at the
        // `Piece` level (see
        // `char_replacements::tests::a_spaced_em_dash_between_two_spans_in_a_wrapped_list_item_does_not_panic`
        // for the end-to-end fixture that first caught it): an atomic piece's
        // placeholder byte(s) generally have a *different* length than the
        // source span they stand for, exactly like a synthesized piece's
        // `value` — so a boundary landing on this piece's own trailing edge
        // must defer to whatever piece comes next, the same way
        // `s_to_src_resolves_a_synthesized_pieces_own_edges_exactly` already
        // pins for a synthesized piece. This matters most when the atomic
        // piece is itself built from a synthesized run (an opaque span
        // rebuilt from a filtered multi-line block's joined seed): its own
        // source span then coarsely falls back to the *whole* root, so its
        // own end (112, below) lands nowhere near the next piece's honest
        // start (100) — snapping to it instead of deferring produced an
        // inverted `start > end` range and panicked.
        fn atomic_piece() -> Piece {
            Piece {
                node_index: 0,
                s_start: 0,
                s_len: 1, // match-string range [0, 1)
                src_offset: 2,
                src_len: 110, // source range [2, 112) — a coarse whole-root span
                atomic: true,
                synthesized: false,
                exact: false,
            }
        }

        let following = Piece {
            node_index: 1,
            s_start: 1,
            s_len: 4,
            src_offset: 100,
            src_len: 4, // source range [100, 104)
            atomic: false,
            synthesized: false,
            exact: false,
        };

        let pieces = [atomic_piece(), following];

        // The shared boundary (`x == 1`) resolves through the *following*
        // piece's own honest linear mapping, not the atomic piece's own
        // (unrelated, coarse) trailing edge.
        assert_eq!(s_to_src(&pieces, 1, Bias::Start), 100);
        assert_eq!(s_to_src(&pieces, 1, Bias::End), 100);
        assert_eq!(s_to_src(&pieces, 5, Bias::Start), 104);

        // A lone atomic piece still has no *next* piece to defer to, so its
        // trailing edge falls back to the past-the-last-piece anchor — its
        // own end, same as before this fix.
        let pieces = [atomic_piece()];
        assert_eq!(s_to_src(&pieces, 1, Bias::Start), 112);
    }

    #[test]
    fn a_spans_contribution_under_an_unknown_mask_ignores_its_children() {
        // The invariant the shared root-level slot rests on (see
        // `build_for_group`): under [`Masked::UNKNOWN`] — the mask every
        // family that takes the slot builds with — a [`Styled`] span of
        // *every* variant contributes only its placeholder and, for the two
        // smart-quote variants, the fixed `&`/`;` its rendering always
        // presents. The child-reading probe
        // (`probe_styled_sibling_boundaries` / the transparent fallback) sits
        // behind the identity-mask guard and is unreachable here, so a
        // descent that rewrites a span's children cannot change the parent
        // level's match string — which is what lets a family reuse the slot
        // across its own child descent, and lets one family hand it to the
        // next.
        use super::{Masked, build_match_string};
        use crate::inlines::Styled;

        let variants = [
            StyleVariant::Strong,
            StyleVariant::Emphasis,
            StyleVariant::Code,
            StyleVariant::Mark,
            StyleVariant::Superscript,
            StyleVariant::Subscript,
            StyleVariant::DoubleQuote,
            StyleVariant::SingleQuote,
            StyleVariant::Unquoted,
        ];

        let source = Span::new("abcd");

        let with_children = |variant, children: Vec<InlineNode<'static>>| {
            vec![InlineNode::Styled(Box::new(Styled {
                variant,
                form: SpanForm::Constrained,
                id: None,
                roles: vec![],
                attrs: crate::attributes::Attrlist::empty(source.slice(0..0)),
                children,
                passthrough: None,
                location: source,
            }))]
        };

        for variant in variants {
            // Two child lists whose outer characters differ in every way the
            // probe could read them: different letters, and a child list
            // that is empty outright.
            let a = with_children(
                variant,
                vec![InlineNode::Text {
                    value: CowStr::from("xy"),
                    location: source,
                }],
            );
            let b = with_children(
                variant,
                vec![InlineNode::Text {
                    value: CowStr::from("qr"),
                    location: source,
                }],
            );
            let c = with_children(variant, vec![]);

            let s_a = build_match_string(&a, Masked::UNKNOWN).0;
            let s_b = build_match_string(&b, Masked::UNKNOWN).0;
            let s_c = build_match_string(&c, Masked::UNKNOWN).0;

            assert_eq!(
                s_a, s_b,
                "{variant:?}'s contribution read its children's bytes"
            );
            assert_eq!(
                s_a, s_c,
                "{variant:?}'s contribution read its children's shape"
            );
        }
    }

    #[test]
    fn an_owning_supply_moves_each_node_out_at_most_once() {
        // `TakenNodes` hands each node out whole exactly once — the contract
        // an owning rebuild relies on (its emitted ranges are disjoint, so a
        // second whole-emission of the same piece cannot happen; if it ever
        // did, the second ask comes back empty rather than duplicating a
        // node). `peek` keeps answering for a node not yet moved, and stops
        // for one that was.
        use super::{
            super::{special_chars::apply_special_characters, test_support::seed},
            Masked, NodeSupply, TakenNodes, build_match_string, emit_range_from,
        };

        // One `CharRef::Special` leaf: an atomic piece, so re-emitting its
        // whole range goes through `whole` rather than the slicing reads.
        let source = Span::new("&");
        let nodes = apply_special_characters(seed(source));

        let (s, pieces) = build_match_string(&nodes, Masked::UNKNOWN);

        let mut supply = TakenNodes::new(nodes);

        assert!(supply.peek(0).is_some());
        assert!(supply.whole(0).is_some());
        assert!(supply.whole(0).is_none());
        assert!(supply.peek(0).is_none());
        assert!(supply.whole(1).is_none());

        // An emission over a taken supply emits nothing rather than a
        // duplicate — the guard the whole-node path keeps for the shape the
        // disjointness argument rules out. The same holds for a *partial*
        // overlap (the entity-splitting read), whose peek also comes back
        // empty.
        let mut out = Vec::new();
        emit_range_from(&mut supply, &pieces, 0..s.len(), &mut out);
        emit_range_from(&mut supply, &pieces, 0..(s.len() - 1), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn emit_range_cuts_a_charref_leaf_into_raw_halves() {
        use super::{build_match_string, emit_range};

        // A boundary inside a `CharRef` leaf cuts it, because either half of
        // its match-string bytes is what that half's own fold emits. The three
        // leaves are cut alike; each half keeps the leaf's whole location
        // (its coarse fallback), and the two concatenate back to the entity.
        let source = Span::new("&(C)\u{a9}");

        let nodes = vec![
            InlineNode::CharRef {
                value: CharRef::Special('&'),
                location: source.slice(0..1),
            },
            InlineNode::CharRef {
                value: CharRef::Replacement("\u{a9}"),
                location: source.slice(1..4),
            },
            InlineNode::CharRef {
                value: CharRef::Entity(CowStr::from("&copy;")),
                location: source.slice(4..6),
            },
        ];

        let (s, pieces) = build_match_string(&nodes, Masked::UNKNOWN);
        assert_eq!(s, "&amp;&#169;&copy;");

        // One cut in each leaf, at its own final `;` — the boundary a bare
        // auto-link's trailing-punctuation strip lands on.
        for (range, head, tail, location) in [
            (0..4, "&amp", ";", "&"),
            (5..10, "&#169", ";", "(C)"),
            (11..16, "&copy", ";", "\u{a9}"),
        ] {
            let mut out = Vec::new();
            emit_range(&nodes, &pieces, range.clone(), &mut out);
            assert_eq!(out.len(), 1, "{out:?}");
            assert_eq!(assert_raw(&out[0], head).data(), location);

            let mut out = Vec::new();
            emit_range(&nodes, &pieces, range.end..range.end + 1, &mut out);
            assert_eq!(out.len(), 1, "{out:?}");
            assert_eq!(assert_raw(&out[0], tail).data(), location);
        }

        // A range covering a leaf whole still emits the leaf itself, which is
        // what every caller before this one gets.
        let mut out = Vec::new();
        emit_range(&nodes, &pieces, 0..5, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_special_char(&out[0], '&');
    }

    #[test]
    fn emit_range_keeps_an_opaque_piece_whole_at_a_cut() {
        use super::{build_match_string, emit_range};
        use crate::inlines::Styled;

        // The other half of the rule: a piece standing in for markup that
        // exists only at fold time has no bytes to cut, so a boundary
        // splitting one clones it whole, exactly as before.
        let source = Span::new("*x*");

        let nodes = vec![InlineNode::Styled(Box::new(Styled {
            variant: StyleVariant::Strong,
            form: SpanForm::Constrained,
            id: None,
            roles: vec![],
            attrs: crate::attributes::Attrlist::empty(source.slice(0..0)),
            children: vec![],
            passthrough: None,
            location: source,
        }))];

        let (_, pieces) = build_match_string(&nodes, Masked::UNKNOWN);

        // The placeholder is one three-byte character; a range covering its
        // first byte alone still emits the span itself.
        let mut out = Vec::new();
        emit_range(&nodes, &pieces, 0..1, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_styled(&out[0], StyleVariant::Strong, SpanForm::Constrained);
    }

    #[test]
    fn charref_entity_matches_the_match_strings_own_bytes() {
        use super::{build_match_string, charref_entity};

        // [`charref_entity`] answers the bytes [`build_match_string`] writes
        // for the same node — the equality every caller reading a leaf as
        // bytes rests on, and the one thing that could drift between the two
        // lists of `CharRef` arms.
        let source = Span::new("<>&(C)'\u{a9}x");

        let nodes = vec![
            InlineNode::CharRef {
                value: CharRef::Special('<'),
                location: source.slice(0..1),
            },
            InlineNode::CharRef {
                value: CharRef::Special('>'),
                location: source.slice(1..2),
            },
            InlineNode::CharRef {
                value: CharRef::Special('&'),
                location: source.slice(2..3),
            },
            InlineNode::CharRef {
                value: CharRef::Replacement("\u{a9}"),
                location: source.slice(3..6),
            },
            InlineNode::CharRef {
                value: CharRef::Replacement("\u{2019}"),
                location: source.slice(6..7),
            },
            InlineNode::CharRef {
                value: CharRef::Entity(CowStr::from("&copy;")),
                location: source.slice(7..9),
            },
            InlineNode::Text {
                value: CowStr::from("x"),
                location: source.slice(9..10),
            },
        ];

        let (s, pieces) = build_match_string(&nodes, Masked::UNKNOWN);

        for piece in &pieces {
            let node = &nodes[piece.node_index];
            let bytes = &s[piece.s_start..piece.s_start + piece.s_len];

            match charref_entity(node) {
                // A leaf: its entity is exactly the piece's own bytes, and the
                // piece is atomic (it is one indivisible node, cut only where
                // both halves are its own bytes).
                Some(entity) => {
                    assert_eq!(entity, bytes, "{node:?}");
                    assert!(piece.atomic, "{node:?}");
                }

                // Everything else is not a leaf — here the `Text` run, which
                // is not atomic either.
                None => assert!(!piece.atomic, "{node:?}"),
            }
        }

        // A replacement carrying a value no rule produces is not a leaf: the
        // one shape whose two answers agree by *exclusion*, since
        // `build_match_string` stands it in as a placeholder.
        assert!(
            charref_entity(&InlineNode::CharRef {
                value: CharRef::Replacement("\u{2603}"),
                location: source,
            })
            .is_none()
        );
    }

    #[test]
    fn emit_range_skips_a_stale_piece_index() {
        use super::{Piece, emit_range};

        // A piece whose `node_index` no longer resolves is skipped rather than
        // panicking (defensive against an internal invariant slip).
        let piece = Piece {
            node_index: 9,
            s_start: 0,
            s_len: 1,
            src_offset: 0,
            src_len: 1,
            atomic: true,
            synthesized: false,
            exact: false,
        };

        let mut out = Vec::new();
        emit_range(&[], std::slice::from_ref(&piece), 0..1, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn emit_range_skips_a_stale_text_piece_index() {
        use super::{Piece, emit_range};

        // The same defensive skip for a splittable (text-run) piece, which
        // takes the slicing branch rather than the atomic one.
        let piece = Piece {
            node_index: 9,
            s_start: 0,
            s_len: 2,
            src_offset: 0,
            src_len: 2,
            atomic: false,
            synthesized: false,
            exact: false,
        };

        let mut out = Vec::new();
        emit_range(&[], std::slice::from_ref(&piece), 0..1, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn emit_range_skips_a_synthesized_piece_whose_declared_length_overruns_its_value() {
        use super::{Piece, emit_range};
        use crate::{Span, inlines::InlineNode, strings::CowStr};

        // A synthesized piece's `s_len` is expected to equal its node's
        // `value.len()` (how `build_match_string` constructs one); a piece
        // declaring a longer `s_len` than its node's actual `value` — an
        // internal invariant slip — is skipped rather than panicking, the
        // same defensive posture as a stale `node_index` above.
        let location = Span::new("{x}");

        let node = InlineNode::Text {
            value: CowStr::from("ab"),
            location,
        };

        let piece = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 5, // overruns "ab"'s 2 bytes
            src_offset: location.byte_offset(),
            src_len: location.data().len(),
            atomic: false,
            synthesized: true,
            exact: false,
        };

        let mut out = Vec::new();
        emit_range(
            std::slice::from_ref(&node),
            std::slice::from_ref(&piece),
            0..5,
            &mut out,
        );
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn text_slice_of_an_empty_range_is_empty() {
        use super::text_slice;

        assert_eq!(text_slice(&[], &[], 3..3).unwrap().as_ref(), "");
    }

    #[test]
    fn text_slice_borrows_from_a_single_verbatim_piece() {
        use super::{Piece, text_slice};
        use crate::{Span, inlines::InlineNode, strings::CowStr};

        let location = Span::new("hello");
        let node = InlineNode::Text {
            value: CowStr::from("hello"),
            location,
        };
        let piece = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 5,
            src_offset: location.byte_offset(),
            src_len: location.data().len(),
            atomic: false,
            synthesized: false,
            exact: false,
        };

        let result = text_slice(
            std::slice::from_ref(&node),
            std::slice::from_ref(&piece),
            1..4,
        )
        .unwrap();

        assert_eq!(result.as_ref(), "ell");
        assert!(result.is_borrowed());
    }

    #[test]
    fn text_slice_recovers_exact_text_from_a_single_synthesized_piece() {
        use super::{Piece, text_slice};
        use crate::{Span, inlines::InlineNode, strings::CowStr};

        // The recovered text ("value") differs from `location`'s own source
        // bytes ("{x}") — the exact shape a spliced attribute expansion
        // produces — which is what `source_slice`'s coarse fallback cannot
        // recover but `text_slice` can.
        let location = Span::new("{x}");
        let node = InlineNode::Text {
            value: CowStr::from("expanded value"),
            location,
        };
        let piece = Piece {
            node_index: 0,
            s_start: 0,
            s_len: "expanded value".len(),
            src_offset: location.byte_offset(),
            src_len: location.data().len(),
            atomic: false,
            synthesized: true,
            exact: false,
        };

        let result = text_slice(
            std::slice::from_ref(&node),
            std::slice::from_ref(&piece),
            9..14,
        )
        .unwrap();

        assert_eq!(result.as_ref(), "value");
        assert!(result.is_boxed());
    }

    #[test]
    fn text_slice_concatenates_across_multiple_pieces() {
        use super::{Piece, text_slice};
        use crate::{Span, inlines::InlineNode, strings::CowStr};

        let loc_a = Span::new("ab");
        let node_a = InlineNode::Text {
            value: CowStr::from("ab"),
            location: loc_a,
        };
        let piece_a = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 2,
            src_offset: loc_a.byte_offset(),
            src_len: loc_a.data().len(),
            atomic: false,
            synthesized: false,
            exact: false,
        };

        let loc_b = Span::new("{y}");
        let node_b = InlineNode::Text {
            value: CowStr::from("cd"),
            location: loc_b,
        };
        let piece_b = Piece {
            node_index: 1,
            s_start: 2,
            s_len: 2,
            src_offset: loc_b.byte_offset(),
            src_len: loc_b.data().len(),
            atomic: false,
            synthesized: true,
            exact: false,
        };

        let nodes = [node_a, node_b];
        let pieces = [piece_a, piece_b];

        let result = text_slice(&nodes, &pieces, 0..4).unwrap();

        assert_eq!(result.as_ref(), "abcd");
        assert!(
            result.is_boxed(),
            "a multi-piece result is always owned, even when every piece is verbatim"
        );
    }

    #[test]
    fn text_slice_concatenates_across_three_or_more_pieces() {
        use super::{Piece, text_slice};
        use crate::{Span, inlines::InlineNode, strings::CowStr};

        // Exercises the tail of the concatenation loop (past the first two
        // pieces), which the two-piece test above cannot reach.
        let text_piece = |node_index, s_start, data: &'static str| {
            let location = Span::new(data);
            (
                InlineNode::Text {
                    value: CowStr::from(data),
                    location,
                },
                Piece {
                    node_index,
                    s_start,
                    s_len: data.len(),
                    src_offset: location.byte_offset(),
                    src_len: location.data().len(),
                    atomic: false,
                    synthesized: false,
                    exact: false,
                },
            )
        };

        let (node_a, piece_a) = text_piece(0, 0, "a");
        let (node_b, piece_b) = text_piece(1, 1, "b");
        let (node_c, piece_c) = text_piece(2, 2, "c");

        let nodes = [node_a, node_b, node_c];
        let pieces = [piece_a, piece_b, piece_c];

        let result = text_slice(&nodes, &pieces, 0..3).unwrap();
        assert_eq!(result.as_ref(), "abc");
    }

    #[test]
    fn text_slice_returns_none_when_a_third_piece_is_atomic() {
        use super::{Piece, text_slice};
        use crate::{
            Span,
            inlines::{CharRef, InlineNode},
            strings::CowStr,
        };

        // Covers the concatenation loop's own atomic check for a piece past
        // the *second* one — distinct from
        // `text_slice_returns_none_when_a_later_piece_is_atomic`, which stops
        // at the second.
        let loc_a = Span::new("a");
        let node_a = InlineNode::Text {
            value: CowStr::from("a"),
            location: loc_a,
        };
        let piece_a = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 1,
            src_offset: loc_a.byte_offset(),
            src_len: loc_a.data().len(),
            atomic: false,
            synthesized: false,
            exact: false,
        };

        let loc_b = Span::new("b");
        let node_b = InlineNode::Text {
            value: CowStr::from("b"),
            location: loc_b,
        };
        let piece_b = Piece {
            node_index: 1,
            s_start: 1,
            s_len: 1,
            src_offset: loc_b.byte_offset(),
            src_len: loc_b.data().len(),
            atomic: false,
            synthesized: false,
            exact: false,
        };

        let loc_c = Span::new("&amp;");
        let node_c = InlineNode::CharRef {
            value: CharRef::Special('&'),
            location: loc_c,
        };
        let piece_c = Piece {
            node_index: 2,
            s_start: 2,
            s_len: 5,
            src_offset: loc_c.byte_offset(),
            src_len: loc_c.data().len(),
            atomic: true,
            synthesized: false,
            exact: false,
        };

        let nodes = [node_a, node_b, node_c];
        let pieces = [piece_a, piece_b, piece_c];

        assert!(text_slice(&nodes, &pieces, 0..7).is_none());
    }

    #[test]
    fn text_slice_returns_none_when_a_later_piece_is_atomic() {
        use super::{Piece, text_slice};
        use crate::{
            Span,
            inlines::{CharRef, InlineNode},
            strings::CowStr,
        };

        // The atomic-rejection test above hits it on the *first* piece; this
        // covers the loop's own atomic check for a piece after the first.
        let loc_a = Span::new("a");
        let node_a = InlineNode::Text {
            value: CowStr::from("a"),
            location: loc_a,
        };
        let piece_a = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 1,
            src_offset: loc_a.byte_offset(),
            src_len: loc_a.data().len(),
            atomic: false,
            synthesized: false,
            exact: false,
        };

        let loc_b = Span::new("&amp;");
        let node_b = InlineNode::CharRef {
            value: CharRef::Special('&'),
            location: loc_b,
        };
        let piece_b = Piece {
            node_index: 1,
            s_start: 1,
            s_len: 5,
            src_offset: loc_b.byte_offset(),
            src_len: loc_b.data().len(),
            atomic: true,
            synthesized: false,
            exact: false,
        };

        let nodes = [node_a, node_b];
        let pieces = [piece_a, piece_b];

        assert!(text_slice(&nodes, &pieces, 0..6).is_none());
    }

    #[test]
    fn text_slice_returns_none_across_an_atomic_piece() {
        use super::{Piece, text_slice};
        use crate::{
            Span,
            inlines::{CharRef, InlineNode},
        };

        // Mirrors `range_is_verbatim_or_synthesized`'s own atomic rejection:
        // an escaped special (or a rendered span) is cloned whole by
        // `emit_range`, so it never reduces to a `Text` node `text_slice` can
        // return a value for.
        let location = Span::new("&amp;");
        let node = InlineNode::CharRef {
            value: CharRef::Special('&'),
            location,
        };
        let piece = Piece {
            node_index: 0,
            s_start: 0,
            s_len: 5,
            src_offset: location.byte_offset(),
            src_len: location.data().len(),
            atomic: true,
            synthesized: false,
            exact: false,
        };

        assert!(
            text_slice(
                std::slice::from_ref(&node),
                std::slice::from_ref(&piece),
                0..5
            )
            .is_none()
        );
    }

    #[test]
    fn style_variant_downgrades_only_an_attributed_mark() {
        use super::style_variant;

        assert_eq!(
            style_variant(StyleVariant::Mark, true),
            StyleVariant::Unquoted
        );
        assert_eq!(style_variant(StyleVariant::Mark, false), StyleVariant::Mark);
        assert_eq!(
            style_variant(StyleVariant::Strong, true),
            StyleVariant::Strong
        );
    }

    #[test]
    fn a_restored_entity_contributes_its_own_bytes_to_the_match_string() {
        // The two `CharRef` leaves are the atomic pieces `build_match_string`
        // gives real bytes to: a `Special` its canonical entity, and an
        // `Entity` the entity itself. Both are the bytes this position holds,
        // which is what lets a family read a
        // value across one; both stay `atomic`, since a leaf is one
        // indivisible node.
        let nodes = vec![
            InlineNode::Text {
                value: CowStr::from("a"),
                location: Span::new("a"),
            },
            InlineNode::CharRef {
                value: CharRef::Entity(CowStr::from("&copy;")),
                location: Span::new("&copy;"),
            },
            InlineNode::CharRef {
                value: CharRef::Special('&'),
                location: Span::new("&"),
            },
        ];

        let (s, pieces) = super::build_match_string(&nodes, Masked::UNKNOWN);

        assert_eq!(s, "a&copy;&amp;");
        assert_eq!(pieces.len(), 3);

        assert!(!pieces[0].atomic);

        assert_eq!(pieces[1].s_start, 1);
        assert_eq!(pieces[1].s_len, "&copy;".len());
        assert!(pieces[1].atomic);
        assert!(!pieces[1].synthesized);

        assert_eq!(pieces[2].s_start, "a&copy;".len());
        assert_eq!(pieces[2].s_len, "&amp;".len());
        assert!(pieces[2].atomic);
    }

    #[test]
    fn crossed_delimiters_are_a_documented_divergence() {
        // `` `a *b` c* `` interleaves a monospace and a strong span so their
        // ranges *overlap* rather than nest. The old string-substitution
        // implementation, rewriting a flat string, emitted crossed —
        // malformed — HTML tags (`<code>…<strong>…</code>…</strong>`) that no
        // tree can represent, and that recording is still this test's golden
        // oracle. The single-pass
        // builder instead treats an earlier span as opaque, so it produces a
        // well-formed tree (here, monospace wrapping a strong span). This is
        // the documented boundary of the single-pass recognition (see
        // the module docs): for pathological cross-span input the two
        // intentionally differ.
        let source = "`a *b` c*";

        let folded = fold_html(
            &build_through_quotes(Span::new(source)),
            &HtmlInlineRenderer::new(),
        );
        let golden = golden_quotes(source);

        // The golden recording's crossed tags: monospace matched *through* the
        // rendered `<strong>` tag, so `</code>` closes before `</strong>`.
        assert_eq!(golden, "<code>a <strong>b</code> c</strong>");

        // The builder sealed the inner backtick inside the opaque strong span,
        // so no monospace is recognized; the leading backtick stays literal and
        // the tree stays well-formed. It deliberately differs from the crossed
        // golden output.
        assert_ne!(folded, golden);
        assert_eq!(folded, "`a <strong>b` c</strong>");
    }

    #[test]
    fn constrained_strong_is_a_span_over_its_body() {
        let nodes = build_src(Span::new("*bold*"));

        assert_eq!(nodes.len(), 1);
        let children = assert_styled(&nodes[0], StyleVariant::Strong, SpanForm::Constrained);

        // The delimiters are consumed; the child is the borrowed body,
        // precisely located just past the opening `*`.
        assert_eq!(children.len(), 1);
        assert_text(&children[0], "bold", 1, 2);

        // The span's own location covers the whole construct, delimiters
        // included.
        assert_eq!(nodes[0].span().data(), "*bold*");
    }

    #[test]
    fn a_boundary_prefix_is_kept_before_the_span() {
        let nodes = build_src(Span::new("a *bold*"));

        // "a " is kept as text (the boundary prefix `[^\w…]` is not consumed),
        // then the span.
        assert_eq!(nodes.len(), 2);
        assert_text(&nodes[0], "a ", 1, 1);

        let children = assert_styled(&nodes[1], StyleVariant::Strong, SpanForm::Constrained);
        assert_text(&children[0], "bold", 1, 4);
    }

    #[test]
    fn emphasis_nests_inside_strong() {
        // The canonical nesting example: constrained emphasis matches inside
        // the body of the strong span an earlier sub created.
        let nodes = build_src(Span::new("*a _b_ c*"));

        assert_eq!(nodes.len(), 1);
        let children = assert_styled(&nodes[0], StyleVariant::Strong, SpanForm::Constrained);

        assert_eq!(children.len(), 3);
        assert_text(&children[0], "a ", 1, 2);

        let inner = assert_styled(&children[1], StyleVariant::Emphasis, SpanForm::Constrained);
        assert_eq!(inner.len(), 1);
        assert_text(&inner[0], "b", 1, 5);

        assert_text(&children[2], " c", 1, 7);
    }

    #[test]
    fn monospace_nests_inside_strong() {
        // A later sub (constrained monospace) matches inside the strong body.
        let nodes = build_src(Span::new("*a `b` c*"));

        let children = assert_styled(&nodes[0], StyleVariant::Strong, SpanForm::Constrained);
        assert_eq!(children.len(), 3);
        assert_text(&children[0], "a ", 1, 2);

        let inner = assert_styled(&children[1], StyleVariant::Code, SpanForm::Constrained);
        assert_text(&inner[0], "b", 1, 5);
    }

    #[test]
    fn unconstrained_strong_is_recognized() {
        let nodes = build_src(Span::new("**bo**ld"));

        assert_eq!(nodes.len(), 2);
        let children = assert_styled(&nodes[0], StyleVariant::Strong, SpanForm::Unconstrained);
        assert_text(&children[0], "bo", 1, 3);
        assert_text(&nodes[1], "ld", 1, 7);
    }

    #[test]
    fn a_char_ref_inside_a_span_is_preserved_as_a_child() {
        // The special character splits into a `CharRef` child of the span; the
        // fold re-escapes it, matching Asciidoctor's own output (covered by
        // the corpus) while the structure exposes the entity.
        let nodes = build_src(Span::new("*a<b*"));

        let children = assert_styled(&nodes[0], StyleVariant::Strong, SpanForm::Constrained);
        assert_eq!(children.len(), 3);
        assert_text(&children[0], "a", 1, 2);

        match &children[1] {
            InlineNode::CharRef {
                value: CharRef::Special('<'),
                ..
            } => {}

            other => panic!("expected CharRef::Special('<'), got {other:?}"),
        }

        assert_text(&children[2], "b", 1, 4);
    }

    #[test]
    fn an_escaped_quote_wraps_nothing() {
        // `\*x*` drops the backslash and keeps the delimiters as literal text.
        let nodes = build_src(Span::new("\\*x*"));

        assert!(
            nodes.iter().all(|n| !matches!(n, InlineNode::Styled(_))),
            "an escaped quote must not produce a span: {nodes:?}"
        );

        // The fold reproduces the literal text (also covered by the corpus).
        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            golden_quotes("\\*x*")
        );
    }

    #[test]
    fn an_escaped_quote_after_a_boundary_wraps_nothing() {
        // Regression guard for the escape-after-a-boundary case (`a \*x*`): the
        // backslash immediately before the delimiter is the constrained match's
        // *leading boundary group*, hence the first character of the whole
        // match, so it is still recognized as an escape. The construct must
        // stay literal rather than becoming a span.
        let nodes = build_src(Span::new("a \\*x*"));

        assert!(
            nodes.iter().all(|n| !matches!(n, InlineNode::Styled(_))),
            "an escaped quote after a boundary must not produce a span: {nodes:?}"
        );

        assert_eq!(
            fold_html(&nodes, &HtmlInlineRenderer::new()),
            golden_quotes("a \\*x*")
        );
    }

    #[test]
    fn an_attributed_span_captures_its_roles() {
        let nodes = build_src(Span::new("[.lead]#tagline#"));

        match &nodes[0] {
            InlineNode::Styled(styled) => {
                // `#…#` with an attribute list downgrades from mark to an
                // unquoted span, matching Asciidoctor's own behavior.
                assert_eq!(styled.variant, StyleVariant::Unquoted);
                assert_eq!(styled.roles, vec![CowStr::from("lead")]);
                assert_ne!(
                    styled.attrs.attributes().len(),
                    0,
                    "the attribute list is retained"
                );

                // A wholly verbatim attribute list is parsed from its own
                // `'src` slice, so the node's list is located exactly there
                // (its values borrow) rather than falling back to
                // the coarse span an owned one takes.
                let attrs = &styled.attrs;
                assert_eq!(attrs.span().data(), ".lead");
                assert_eq!(attrs.span().line(), 1);
                assert_eq!(attrs.span().col(), 2);
            }

            other => panic!("expected Styled, got {other:?}"),
        }
    }

    #[test]
    fn an_attributed_spans_attribute_list_is_parsed_from_the_escaped_text() {
        // The structural counterpart of the corpus fixtures above: the role
        // and id a special-carrying attribute list yields are the *escaped*
        // bytes — parsed out of the level's own (already-escaped) match
        // string and rendered verbatim into the `class`/`id` attribute — not
        // the author's raw `<`/`&`.
        let source = "[#a&b.c<d]*bold*";
        let nodes = build_src(Span::new(source));

        match &nodes[0] {
            InlineNode::Styled(styled) => {
                assert_eq!(styled.id, Some(CowStr::from("a&amp;b")));
                assert_eq!(styled.roles, vec![CowStr::from("c&lt;d")]);

                // Those bytes have no `'src` slice of their own, so the list
                // is owned and takes the bracket's coarse source span as its
                // location tag — the same fallback an image's
                // bracket and a link's display-text list already take.
                let attrs = &styled.attrs;
                assert_eq!(attrs.span().data(), "#a&b.c<d");
                assert_eq!(attrs.span().line(), 1);
                assert_eq!(attrs.span().col(), 2);

                // The span itself still covers the whole construct, sliced
                // from `'src`.
                assert_eq!(styled.location.data(), source);
            }

            other => panic!("expected Styled, got {other:?}"),
        }
    }

    #[test]
    fn an_attribute_list_crossing_an_opaque_piece_is_a_documented_divergence() {
        // An *opaque* piece inside an attribute list — a masked passthrough
        // (`[.a+++x+++b]#y#`) or a span an earlier sub already rendered
        // (`[.a**b**c]#y#`) — is the one shape `attrlist_is_readable` rejects.
        // Splicing a passthrough's real text back in at parse time would let
        // a comma inside it split the attribute list, where the placeholder —
        // one atomic character no comma can hide behind — never can; a
        // rendered span's markup, likewise, exists only at fold time and has
        // no source bytes to parse a list from. So the construct is left
        // unrecognized — literal text, never a *wrong* node (which is what
        // the raw source slice used to yield here: a `class` of `a**b**c`) —
        // exactly as every macro family leaves its own opaque-piece boundary.
        //
        // If that boundary is ever lifted, fold these fixtures into the
        // parity corpus above.
        let renderer = HtmlInlineRenderer::new();

        for (source, golden_html) in [
            ("[.a+++x+++b]#y#", "<span class=\"axb\">y</span>"),
            ("[.a$$x$$b]#y#", "<span class=\"axb\">y</span>"),
            (
                "[.a**b**c]#y#",
                "<span class=\"a<strong>b</strong>c\">y</span>",
            ),
            (
                "[role=\"a *b* c\"]#y#",
                "<span class=\"a <strong>b</strong> c\">y</span>",
            ),
        ] {
            let nodes = build_src(Span::new(source));
            let folded = super::super::fold_html(
                &nodes,
                &renderer,
                &crate::Parser::default().render_context(),
            );
            let golden = golden_passthroughs(source);

            assert_eq!(golden, golden_html);
            assert_ne!(folded, golden, "expected a divergence for {source:?}");

            // The attributed construct itself is gone from the tree: what the
            // golden recording renders as an attributed `<span>` is left as
            // literal text (an earlier sub's own span, or the passthrough's
            // `Raw` leaf, still sits inside it).
            assert!(
                !folded.contains("<span"),
                "expected no attributed span for {source:?}, got {folded:?}"
            );
        }
    }

    #[test]
    fn a_quoted_role_reads_the_attribute_lists_substituted_text() {
        // A quote-delimited first positional is the one thing an attribute
        // list yields from its own *text* rather than from a parsed attribute
        // (`quoted_text_fallback_role`, mirroring the `else` branch of
        // Asciidoctor's `parse_quoted_text_attributes`, which takes the role
        // verbatim — quote characters included). `Attrlist::parse` expands
        // attribute references over the whole list before splitting it, so
        // that accessor reads the *expanded* text, exactly as
        // `parse_quoted_text_attributes` reads the string its own
        // `sub_attributes` returned.
        //
        // Every family that parses an attribute list therefore agrees on a
        // quoted role, whichever step recognized it: the quotes step, whose
        // list is a slice of the buffer (`['{myrole}']*bold*`), and the
        // passthrough-extraction step, whose list is substituted at
        // *restore* time instead (`['{myrole}']++text++`, see
        // `substitute_and_restore`). The unquoted spellings — a bare
        // positional, a shorthand role, an id — never took this path at all,
        // and are here to pin that they still do not.
        let parser = crate::Parser::default().with_intrinsic_attribute(
            "myrole",
            "highlight",
            crate::parser::ModificationContext::Anywhere,
        );

        for (source, golden_html) in [
            // The quoted positional, in each family that parses a list.
            (
                "['{myrole}']*bold*",
                "<strong class=\"'highlight'\">bold</strong>",
            ),
            (
                "['{myrole}']#text#",
                "<span class=\"'highlight'\">text</span>",
            ),
            (
                "['{myrole}']`code`",
                "<code class=\"'highlight'\">code</code>",
            ),
            (
                "['{myrole}']++text++",
                "<span class=\"'highlight'\">text</span>",
            ),
            (
                "['{myrole}']+text+",
                "<span class=\"'highlight'\">text</span>",
            ),
            // A named attribute after the quoted positional: the role is the
            // source up to the first comma, so the tail changes nothing.
            (
                "['{myrole}',foo]++text++",
                "<span class=\"'highlight'\">text</span>",
            ),
            // A comma *inside* the quotes still truncates the role there
            // (Asciidoctor's `str.slice 0, (str.index ',')` runs after the
            // substitution, so an expansion introducing one truncates too).
            ("['a,{myrole}']#text#", "<span class=\"'a\">text</span>"),
            // A missing attribute leaves the reference alone under the default
            // `attribute-missing=skip`, so the expansion is a no-op and the
            // raw text is what the role was already reading.
            (
                "['{missing}']#text#",
                "<span class=\"'{missing}'\">text</span>",
            ),
            // The unquoted spellings, which read a parsed attribute instead.
            (
                "[{myrole}]++text++",
                "<span class=\"highlight\">text</span>",
            ),
            (
                "[.{myrole}]++text++",
                "<span class=\"highlight\">text</span>",
            ),
            ("[#{myrole}]++text++", "<span id=\"highlight\">text</span>"),
            (
                "[{myrole}]*bold*",
                "<strong class=\"highlight\">bold</strong>",
            ),
        ] {
            // `golden_html` is the golden recording's rendering,
            // frozen in the fixture at the last differentially-verified
            // parity.
            let folded = super::super::fold_html(
                &super::super::build(Span::new(source), &parser, None),
                &HtmlInlineRenderer::new(),
                &parser.render_context(),
            );

            assert_eq!(folded, golden_html, "mismatch for {source:?}");
        }
    }

    #[test]
    fn an_attribute_list_rewritten_by_a_later_step_is_a_documented_divergence() {
        // The complement of the boundary above, and not one this step can
        // draw: under the *normal* order the steps that run **after** quotes
        // (character replacements) used to go on matching over the whole
        // rendered string — the markup the quotes step just wrote
        // included — so they rewrote bytes that live only inside a rendered
        // `class`/`id` attribute. A later *sub* of this same step did it too
        // (`[.a~b~c]#y#`, whose subscript sub runs after the unquoted one that
        // consumed the attribute list). A tree's markup exists at fold time
        // alone, and its later transducers see the nodes, not the tags, so an
        // attribute list is whatever the sub that recognized it parsed, and
        // nothing rewrites it afterwards.
        //
        // This is the same class as `flatten_prior_markup`'s own case
        // — a step acting on
        // another step's emitted markup — seen from the other side, and it
        // costs three shapes: a typographic replacement, a *restored* entity
        // (whose escaped `&amp;amp;` the replacements step unwinds one level
        // in the rendered markup), and a later sub's own span.
        //
        // The **attribute-references** step used to cost a fourth
        // (`['{myrole}']*bold*`), and no longer does: that one was never
        // really about a later step reading emitted markup, but about
        // `Attrlist::parse` discarding the substituted text one accessor
        // needs — see
        // `a_quoted_role_reads_the_attribute_lists_substituted_text`
        // above. What is left here is genuinely markup-reading.
        let parser = crate::Parser::default();

        for (source, golden_html) in [
            ("[.a(C)c]#x#", "<span class=\"a&#169;c\">x</span>"),
            (
                "[.a&amp;b]*bold*",
                "<strong class=\"a&amp;b\">bold</strong>",
            ),
            ("[.a~b~c]#y#", "<span class=\"a<sub>b</sub>c\">y</span>"),
        ] {
            // `golden_html` is what the old string-substitution
            // implementation rendered — the recorded half of the divergence,
            // frozen in the fixture now that it is gone.
            let folded = super::super::fold_html(
                &super::super::build(Span::new(source), &parser, None),
                &HtmlInlineRenderer::new(),
                &parser.render_context(),
            );

            assert_ne!(folded, golden_html, "expected a divergence for {source:?}");
        }
    }

    #[test]
    fn derived_groups_match_the_capture_engine() {
        // `derive_groups` reads a match's capture groups off its span;
        // `derive_via_captures` is the engine's own reading and the
        // derivation's cold fallback. The two must agree at every anchored
        // match of every sub across the ambiguity shapes the derivation has
        // to re-decide (the `^`-versus-class choice at position zero, the
        // attrs-greedy backtrack, delimiter-charactered bodies).
        use super::{derive_groups, derive_via_captures, quote_subs};

        let fixtures = [
            "*b*",
            "**b**",
            "[a]*b*",
            "[a]**b**",
            "}*b*",
            " *b*",
            "**[a]**",
            "[[a]*b*",
            "***b***",
            "*a *b* c*",
            "\"`dq`\" '`sq`'",
            "[.role]#m#",
            "x[a#b]#body#",
            "é*ü*é",
            "^s^~t~",
            "`m`' `n`",
            r"\[a]*b*",
            r"\**b**",
        ];

        for sub in quote_subs() {
            for fixture in fixtures {
                for start in 0..=fixture.len() {
                    if !fixture.is_char_boundary(start) {
                        continue;
                    }

                    let input = regex_automata::Input::new(fixture)
                        .anchored(regex_automata::Anchored::Yes)
                        .range(start..);

                    let Some(found) = sub.pattern.search(&input) else {
                        continue;
                    };

                    assert_eq!(
                        derive_groups(sub, fixture, found.range()),
                        derive_via_captures(sub, fixture, start),
                        "derivation diverged for {:?}/{:?} on {fixture:?} at {start}",
                        sub.variant,
                        sub.form,
                    );
                }
            }
        }
    }

    #[test]
    fn parse_attrs_and_body_rejects_what_the_engine_would_backtrack_out_of() {
        // The guards inside the span parse are what let `derive_groups`'s
        // `^`-first probe reject a decomposition the engine would have
        // backtracked out of; they are pinned directly here because an
        // engine-produced span never reaches them on its accepted branch.
        use super::parse_attrs_and_body;

        // A span leaving no body between the delimiters.
        assert_eq!(parse_attrs_and_body("**", 0, b"*", b"*", false), None);

        // A body whose edge the constrained `\S` class rejects — leading and
        // trailing.
        assert_eq!(parse_attrs_and_body("*a *", 0, b"*", b"*", true), None);
        assert_eq!(parse_attrs_and_body("* a*", 0, b"*", b"*", true), None);

        // The same edge-whitespace body accepted where no edge class applies.
        assert_eq!(
            parse_attrs_and_body("*a *", 0, b"*", b"*", false),
            Some((None, 1..3))
        );

        // The greedy attribute-list branch, accepted and byte-precise.
        assert_eq!(
            parse_attrs_and_body("[r]*b*", 0, b"*", b"*", false),
            Some((Some(1..2), 4..5))
        );

        // An attribute list the class could not have matched (a `[` inside)
        // falls through, and with no delimiter at the front either, the
        // span does not decompose.
        assert_eq!(parse_attrs_and_body("[[r]*b*", 0, b"*", b"*", false), None);

        // A well-formed attribute list whose delimited remainder is empty:
        // the greedy attrs branch is entered but its body check fails, and
        // the span falls through to (and past) the bare-delimiter reading.
        assert_eq!(parse_attrs_and_body("[r]**", 0, b"*", b"*", false), None);
    }

    #[test]
    fn an_underivable_synthetic_match_is_skipped() {
        // No shared quote pattern's body group can sit out a match, so both
        // the span derivation and its capture fallback always read one — but
        // `find_matches` still has to do *something* total for a pattern
        // where neither can, and the answer is to skip the match rather than
        // mis-shape it. A synthetic sub whose body group is optional pins
        // that skip path (and, with it, the fallback's own miss arm).
        //
        // The synthetic pattern can also match an empty body, which no real
        // one can, so each haystack carries a later `**` as well: the
        // candidate scan only attempts a match once a closing delimiter past
        // a non-empty body exists.
        use super::{find_matches, quote_sub};
        let synthetic = quote_sub(
            StyleVariant::Strong,
            SpanForm::Unconstrained,
            r"\*\*(x)?\*\*",
        );

        assert!(find_matches(&synthetic, "**** **").is_empty());
        assert!(find_matches(&synthetic, "a**** b**").is_empty());
    }

    #[test]
    fn next_closer_finds_only_a_delimiter_a_match_could_end_on() {
        use super::{BracketTracker, next_closer, quote_subs};

        let sub = |variant, form| {
            quote_subs()
                .iter()
                .find(|sub| sub.variant == variant && sub.form == form)
                .unwrap()
        };

        let constrained = sub(StyleVariant::Strong, SpanForm::Constrained);
        let unconstrained = sub(StyleVariant::Strong, SpanForm::Unconstrained);

        // A constrained closer needs a non-space character before it and no
        // word character after it; `min` bounds the search from below.
        assert_eq!(next_closer(constrained, "*a *b* c", b"*", 2), Some(5));
        assert_eq!(next_closer(constrained, "*a *a *a ", b"*", 2), None);
        assert_eq!(next_closer(constrained, "*a*a*a", b"*", 2), None);
        assert_eq!(next_closer(constrained, "*a*a*", b"*", 2), Some(4));
        assert_eq!(next_closer(constrained, "*a*é *a*→", b"*", 2), Some(8));
        assert_eq!(next_closer(constrained, "*ab*", b"*", 9), None);

        // An unconstrained closer has no edge classes: any occurrence counts.
        assert_eq!(next_closer(unconstrained, "**a ** b", b"**", 3), Some(4));
        assert_eq!(next_closer(unconstrained, "**a b", b"**", 3), None);

        // The bracket tracker answers the last `[` still unclosed before a
        // position, carrying what it has scanned forward between queries.
        let bytes = b"[a] [b *c";
        let mut brackets = BracketTracker::default();

        assert_eq!(brackets.unclosed_open_before(bytes, 0), None);
        assert_eq!(brackets.unclosed_open_before(bytes, 2), Some(0));
        assert_eq!(brackets.unclosed_open_before(bytes, 4), None);
        assert_eq!(brackets.unclosed_open_before(bytes, 7), Some(4));
        assert_eq!(brackets.unclosed_open_before(bytes, 9), Some(4));
    }

    #[test]
    fn constrained_monospace_closes_past_a_backtick_followed_by_a_quote_issue_1665() {
        // Asciidoctor's constrained monospace pattern ends in the look-ahead
        // `(?![\p{Word}"'`])` behind a lazy body, so a closing backtick
        // followed by a quote or another backtick is passed over for a later
        // one rather than giving up on the opening backtick. Each expectation
        // is Asciidoctor 2.0.26's own rendering through the whole inline
        // pipeline.
        for (source, expected) in [
            (
                "The `foo`'s value and `bar` here.",
                "The <code>foo&#8217;s value and `bar</code> here.",
            ),
            ("`a`'s and `b`.", "<code>a&#8217;s and `b</code>."),
            (
                "`a`'s\nnext `b` line",
                "<code>a&#8217;s\nnext `b</code> line",
            ),
            ("`a`\"b` c", "<code>a`\"b</code> c"),
            ("`a``b` c", "<code>a``b</code> c"),
            // No later backtick to close on: nothing is wrapped, and the
            // `` `' `` is then a typographic apostrophe.
            ("`a`'s", "`a&#8217;s"),
            ("\\`code`\" n", "\\`code`\" n"),
            // The double-backslash escape of unconstrained monospace: the
            // unconstrained pass unescapes the inner pair, and the constrained
            // pass then reads the outer backslash as escaping the rest.
            ("\\\\``not mono``", "``not mono``"),
        ] {
            let nodes = build_src(Span::new(source));

            assert_eq!(
                fold_html(&nodes, &HtmlInlineRenderer::new()),
                expected,
                "{source:?}"
            );
        }
    }

    #[test]
    fn a_single_quoted_span_cannot_open_right_after_a_backtick_issue_1669_item_8() {
        // Asciidoctor's single-quote pattern excludes a backtick from its
        // boundary class, so `` `'`y`'` `` is a monospace span holding the
        // quote marks rather than a monospace span around a single-quoted
        // one. Each expectation is Asciidoctor 2.0.26's own rendering.
        for (source, expected) in [
            ("`'`y`'`", "<code>'`y&#8217;</code>"),
            ("x `'`y`'`", "x <code>'`y&#8217;</code>"),
            ("'`y`'", "&#8216;y&#8217;"),
            ("x '`y`' z", "x &#8216;y&#8217; z"),
        ] {
            let nodes = build_src(Span::new(source));

            assert_eq!(
                fold_html(&nodes, &HtmlInlineRenderer::new()),
                expected,
                "{source:?}"
            );
        }
    }

    #[test]
    fn a_run_of_unclosed_openers_is_scanned_in_linear_time() {
        // Each unclosed opener used to hand the engine an anchored attempt
        // that swept its lazy body to the end of the haystack before failing
        // (#1461), so a run of them took quadratic time: 100,000 took tens of
        // seconds. The scan now stops at the first candidate with no closer
        // left.
        use super::{find_matches, quote_subs};
        use crate::tests::linear_time::assert_roughly_linear;

        for unit in [
            "*a ", "_a ", "`a ", "#a ", "\"`a ", "*a b\n", "*a*a ", "[*a ",
            // A monospace closer followed by a quote is no closer at all, so
            // the scan must not hand every opener before it to the engine.
            "`a`' ", "`a`\" ",
        ] {
            assert_roughly_linear(&format!("runs of {unit:?}"), 10_000, |n| {
                let text = unit.repeat(n);
                let started = std::time::Instant::now();

                for sub in quote_subs() {
                    assert!(find_matches(sub, &text).is_empty(), "{unit:?}");
                }

                started.elapsed()
            });
        }
    }

    /// A level dense with quoted text — the shape that made the rebuild's
    /// per-construct source slicing, and the candidate scan's backward `[`
    /// search, quadratic — still carries, on every node it rebuilds (and on
    /// each span's attribute list), the line and column a direct slice of the
    /// source gives: the rebuild now slices through one forward-moving cursor
    /// (issue #1462).
    #[test]
    fn dense_level_rebuilds_locations_like_direct_slicing_issue_1462() {
        use super::super::test_support::assert_locations_slice_directly;

        let fixtures = [
            "*a* ".repeat(200),
            "x *bold* _em_ `mono` #mark# **u**__v__\n".repeat(40),
            "[.r]#a# [#id.s]*b* __[.t]#c#__\n".repeat(40),
            "é *ü* [x] _ö_ [ *y*\n".repeat(40),
            "\\*a* *b* [.r]\\#c# ^d^ ~e~ ".repeat(40),
        ];

        for source in &fixtures {
            let root = Span::new(source);
            let nodes = build_through_quotes(root);

            let spans = nodes
                .iter()
                .filter(|node| matches!(node, InlineNode::Styled(_)))
                .count();

            assert!(spans >= 50, "only {spans} spans for {source:?}");

            assert_locations_slice_directly(&nodes, root, source);
        }
    }

    /// A paragraph of many *closed* quoted spans parses in roughly linear
    /// time. Each match used to slice its location (and its text) from the
    /// start of the paragraph, and the candidate scan searched back to the
    /// start of the level for `[` behind every opening delimiter, so the
    /// parse grew with the square of the span count: `"*a* "` repeated
    /// 100,000 times took about 3 s in a release build.
    #[test]
    fn many_closed_quoted_spans_parse_in_roughly_linear_time() {
        use crate::{
            blocks::{FindBlocks, IsBlock},
            tests::linear_time::{assert_roughly_linear, timed_parse},
        };

        for unit in ["*a* ", "**a ", "__a ", "[.r]#a# "] {
            assert_roughly_linear(&format!("repeated {unit:?}"), 5_000, |units| {
                let (doc, time) = timed_parse(&unit.repeat(units));

                // The units really form spans: one per unit for `*a* ` and
                // `[.r]#a# `, one per pair for `**a ` and `__a `.
                let html = doc
                    .child_blocks()
                    .next()
                    .and_then(|block| block.rendered_content())
                    .unwrap_or_default();
                let spans = ["<strong>", "<em>", "<span class=\"r\">"]
                    .iter()
                    .map(|tag| html.matches(tag).count())
                    .sum::<usize>();

                // Kept on one line: coverage on Rust 1.88 counts a message on
                // a line of its own as a line that never runs.
                assert!(spans >= units / 2, "{unit:?} formed only {spans} spans");

                time
            });
        }
    }
    #[test]
    fn a_constrained_span_opens_inside_a_same_tag_span_issue_1669_item_4() {
        // Asciidoctor runs the constrained `*…*` over the string the
        // unconstrained `**…**` already rewrote, so in `***x***` it matches
        // `*x</strong>*`: it opens just inside the first span and closes after
        // it. With the same closing tag on both spans, that text is a
        // well-nested tree. Each expectation is Asciidoctor 2.0.26's own
        // rendering.
        for (source, expected) in [
            ("***x***", "<strong><strong>x</strong></strong>"),
            ("___x___", "<em><em>x</em></em>"),
            ("###x###", "<mark><mark>x</mark></mark>"),
            ("***a** b*", "<strong><strong>a</strong> b</strong>"),
            ("****x****", "<strong><strong>*x</strong></strong>*"),
            ("***a b***", "<strong><strong>a b</strong></strong>"),
            ("x ***a*** y", "x <strong><strong>a</strong></strong> y"),
            ("***a** b* c*", "<strong><strong>a</strong> b</strong> c*"),
            ("***x** y**", "<strong><strong>x</strong> y</strong>*"),
            ("***x ** y*", "<strong><strong>x </strong> y</strong>"),
            ("___a__ b_ c", "<em><em>a</em> b</em> c"),
            ("###a## b#", "<mark><mark>a</mark> b</mark>"),
            // The opening delimiter need not start the span's children.
            ("**a *b** c*", "<strong>a <strong>b</strong> c</strong>"),
            ("``a `b`` c`", "<code>a <code>b</code> c</code>"),
            ("**a\n*b** c*", "<strong>a\n<strong>b</strong> c</strong>"),
            // The boundary class reads the span's own `>`, whatever precedes
            // the span itself.
            ("a***x***b", "a<strong>*x</strong>*b"),
            ("x***a** b*", "x<strong><strong>a</strong> b</strong>"),
            (":***x***", ":<strong><strong>x</strong></strong>"),
            ("&***x***", "&amp;<strong><strong>x</strong></strong>"),
            // No closing delimiter after the span the pattern accepts.
            ("***x***y", "<strong>*x</strong>*y"),
            ("***x** *", "<strong>*x</strong> *"),
            // Attribute lists: the outer span's stays on the outer tag, the
            // inner one's (read inside the first span) on the inner tag.
            (
                "[.r]***x***",
                "<strong class=\"r\"><strong>x</strong></strong>",
            ),
            (
                "**[.r]*x***",
                "<strong><strong class=\"r\">x</strong></strong>",
            ),
            (
                "**[#i]*x***",
                "<strong><strong id=\"i\">x</strong></strong>",
            ),
            (
                "[.r]**[.s]*x***",
                "<strong class=\"r\"><strong class=\"s\">x</strong></strong>",
            ),
            (
                "[.r]##[.s]#x###",
                "<span class=\"r\"><span class=\"s\">x</span></span>",
            ),
            ("***[.r]x***", "<strong><strong>[.r]x</strong></strong>"),
            // Escapes: a backslash inside the span escapes the match, which
            // then only drops the backslash.
            ("**\\*x***", "<strong>*x</strong>*"),
            ("**\\[.r]*x***", "<strong>[.r]<strong>x</strong></strong>"),
            ("***x**\\*", "<strong><strong>x</strong>\\</strong>"),
            ("***x\\***", "<strong><strong>x\\</strong></strong>"),
            ("\\***x***", "<strong>**x</strong>**"),
            // The reopening match wins over an ordinary one it overlaps, and
            // the scan resumes where it ends.
            ("***a** *b* c", "<strong><strong>a</strong> *b</strong> c"),
            // An ordinary match whose kept boundary is the host's own
            // placeholder still starts after the host, so the opener inside
            // it comes first.
            ("***a***b*", "<strong><strong>a</strong>*b</strong>"),
            ("x ***a***b* c", "x <strong><strong>a</strong>*b</strong> c"),
            // So does an escaped match after the host, which starts at its
            // backslash.
            ("***a** \\*b*", "<strong><strong>a</strong> \\*b</strong>"),
            (
                "***a** \\[.r]*b*",
                "<strong><strong>a</strong> \\[.r]*b</strong>",
            ),
            (
                "***a** \\*b* c*",
                "<strong><strong>a</strong> \\*b</strong> c*",
            ),
            (
                "***a** b* *c*",
                "<strong><strong>a</strong> b</strong> <strong>c</strong>",
            ),
            (
                "***a** b* and ***c** d*",
                "<strong><strong>a</strong> b</strong> and <strong><strong>c</strong> d</strong>",
            ),
            // An ordinary match covering the span wins.
            ("*x ***a** b*", "<strong>x <strong>*a</strong> b</strong>"),
            // Later subs and other steps see the rebuilt tree.
            (
                "***`x`***",
                "<strong><strong><code>x</code></strong></strong>",
            ),
            (
                "`***x***`",
                "<code><strong><strong>x</strong></strong></code>",
            ),
            (
                "***a**_b_*",
                "<strong><strong>a</strong><em>b</em></strong>",
            ),
            ("+++a+++***x***", "a<strong><strong>x</strong></strong>"),
        ] {
            let nodes = build_src(Span::new(source));

            assert_eq!(
                fold_html(&nodes, &HtmlInlineRenderer::new()),
                expected,
                "{source:?}"
            );
        }
    }

    #[test]
    fn a_reopening_span_nests_inside_its_host_with_honest_locations() {
        // `***a** b*`: the host (the unconstrained span) grows to the end of
        // the closing `*`; the new span runs from its opening `*` to the end
        // of the host's own children, so the host's closing `**` sits between
        // it and ` b`, belonging to neither.
        let source = "***a** b*";
        let root = Span::new(source);
        let nodes = build_src(root);

        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].span().data(), source);

        let host = assert_styled(&nodes[0], StyleVariant::Strong, SpanForm::Unconstrained);
        assert_eq!(host.len(), 2);

        assert_eq!(host[0].span().data(), "*a");
        assert_eq!(host[0].span().col(), 3);

        let inner = assert_styled(&host[0], StyleVariant::Strong, SpanForm::Constrained);
        assert_eq!(inner.len(), 1);
        assert_text(&inner[0], "a", 1, 4);

        assert_text(&host[1], " b", 1, 7);

        super::super::test_support::assert_locations_slice_directly(&nodes, root, source);
    }

    #[test]
    fn a_reopening_span_with_a_different_closing_tag_is_a_documented_divergence() {
        // Where the span opening inside the first one closes with a different
        // tag, Asciidoctor 2.0.26's markup is mis-nested and no tree can hold
        // it, so the match is not made and the inner delimiters stay literal:
        // the same boundary `crossed_delimiters_are_a_documented_divergence`
        // draws. Each pair is Asciidoctor's rendering and the builder's.
        for (source, asciidoctor, ours) in [
            (
                "**_a** b_",
                "<strong><em>a</strong> b</em>",
                "<strong>_a</strong> b_",
            ),
            (
                "[.r]###x###",
                "<span class=\"r\"><mark>x</span></mark>",
                "<span class=\"r\">#x</span>#",
            ),
            (
                "##[.r]#x###",
                "<mark><span class=\"r\">x</mark></span>",
                "<mark>[.r]#x</mark>#",
            ),
        ] {
            let folded = fold_html(&build_src(Span::new(source)), &HtmlInlineRenderer::new());

            assert_ne!(folded, asciidoctor, "{source:?}");
            assert_eq!(folded, ours, "{source:?}");
        }
    }

    #[test]
    fn a_span_reopened_across_a_sibling_or_from_before_it_is_a_documented_divergence() {
        // Two neighbours of the reopening shape that stay as they were. A
        // match closing *inside* a later span (`*****x*****`, whose two empty
        // unconstrained spans hide the closing `*`), and the mirror image, a
        // match opening before a span and closing inside it (`*a **b* c**`),
        // are both well-nested in Asciidoctor 2.0.26's output too, but the
        // builder matches a level with each span as one placeholder and never
        // finds them. Each pair is Asciidoctor's rendering and the builder's.
        for (source, asciidoctor, ours) in [
            (
                "*****x*****",
                "<strong><strong></strong>x<strong></strong></strong>",
                "<strong>*</strong>x<strong>*</strong>",
            ),
            (
                "*a **b* c**",
                "<strong>a <strong>b</strong> c</strong>",
                "*a <strong>b* c</strong>",
            ),
            ("_a __b_ c__", "<em>a <em>b</em> c</em>", "_a <em>b_ c</em>"),
        ] {
            let folded = fold_html(&build_src(Span::new(source)), &HtmlInlineRenderer::new());

            assert_ne!(folded, asciidoctor, "{source:?}");
            assert_eq!(folded, ours, "{source:?}");
        }
    }

    #[test]
    fn many_reopening_spans_parse_in_roughly_linear_time() {
        // Each span that may host a reopening match is probed once, and the
        // scan for its closing delimiter stops at the first one (or, with
        // none left, gives up on every later span too), so a level dense with
        // hosts stays linear: reopened ones, ones with no closer, ones whose
        // opening delimiter cannot open, and ones whose match overlaps an
        // ordinary one.
        use crate::{
            blocks::{FindBlocks, IsBlock},
            tests::linear_time::{assert_roughly_linear, timed_parse},
        };

        for unit in ["***a** b* ", "***a** ", "**\\* a** ", "***a** *b* "] {
            assert_roughly_linear(&format!("repeated {unit:?}"), 5_000, |units| {
                let (doc, time) = timed_parse(&unit.repeat(units));

                let html = doc
                    .child_blocks()
                    .next()
                    .and_then(|block| block.rendered_content())
                    .unwrap_or_default();

                // Kept on one line: see
                // `many_closed_quoted_spans_parse_in_roughly_linear_time`.
                assert!(html.matches("<strong>").count() >= units, "{unit:?}");

                time
            });
        }

        // Hosts that each find the same distant closer and are then rejected
        // (a `<mark>` would close inside the host's `</span>`): the closer
        // search is not repeated per host. Each unit's lone ` #` is a `#`
        // that cannot close (it follows a space), so a search repeated per
        // host would stop at every later unit on its way to `z#`.
        assert_roughly_linear("repeated rejected hosts", 5_000, |units| {
            let (doc, time) = timed_parse(&format!("{}z#", "[.r]###a## # ".repeat(units)));

            let html = doc
                .child_blocks()
                .next()
                .and_then(|block| block.rendered_content())
                .unwrap_or_default();

            assert!(html.matches(r#"<span class="r">"#).count() >= units);

            time
        });
    }
}
