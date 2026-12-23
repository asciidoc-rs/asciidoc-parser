//! Constrained quotes that open or close inside an earlier span of the same
//! kind.
//!
//! Asciidoctor runs each quote pattern over the text earlier patterns have
//! already rewritten, so the constrained `*…*` sees the tags the unconstrained
//! `**…**` wrote and can match across them. There are three ways to do so:
//!
//! | source | after `**…**` | the constrained match | result |
//! | --- | --- | --- | --- |
//! | `***a** b*` | `<strong>*a</strong> b*` | opens in a span, closes after it | `<strong><strong>a</strong> b</strong>` |
//! | `*a **b* c**` | `*a <strong>b* c</strong>` | opens before a span, closes in it | `<strong>a <strong>b</strong> c</strong>` |
//! | `*****x*****` | `<strong>*</strong>x<strong>*</strong>` | opens in one span, closes in a later one | `<strong><strong></strong>x<strong></strong></strong>` |
//!
//! A pass that matches one level at a time, with each span as one opaque
//! placeholder, sees none of these. So a level that holds such a span (a
//! **host**, [`may_host_crossing`]) is matched here instead: the host's
//! children are laid out in the level's own match string, between two
//! **markers** that stand for its opening and closing tags, and the pattern
//! runs once over the lot, as Asciidoctor's does.
//!
//! # Which tag closes what
//!
//! A closing tag closes whatever is open innermost, not the span that wrote
//! it. In `*a **b* c**` the new `</strong>` closes the span that `**` opened,
//! and the `</strong>` that `**` wrote closes the new one. [`rebuild`] replays
//! the tags in order with a stack to find out which nodes each span holds.
//!
//! That is only right where every closing tag that changes hands is the same
//! text. Where they differ, Asciidoctor's markup is mis-nested
//! (`[.r]##a #b## c#` gives `<span class="r">a <mark>b</span> c</mark>`), no
//! tree can hold it, and the match is not made: the same line
//! `crossed_delimiters_are_a_documented_divergence` draws. A span of another
//! kind is never a host, so it stays one placeholder; the only hosts whose
//! tags can differ from the new span's are those of the `mark` rule, whose
//! spans are `<mark>` without an attribute list and `<span>` with one. A
//! closing delimiter in a host with the other tag is passed over for a later
//! one ([`Level::next_legal_closer`]), and an opening one in such a host has to
//! close there or not at all.

use std::{ops::Range, sync::LazyLock};

use regex_automata::meta::Regex;

use super::{
    Bias, BracketTracker, LevelContext, Piece, QuoteMatch, QuoteMatchKind, QuoteSub,
    SPAN_PLACEHOLDER, TakenNodes, attributes_of_attrlist, attrlist_is_readable, build_match_string,
    candidate_needle, candidate_starts, classify_match, closing_needle, derive_groups,
    emit_range_from, level_cursor, match_level, new_span, next_closer, parse_attrlist,
    prev_char_start, probe_styled_boundaries, quote_pattern, quote_subs, s_to_src,
    styled_boundaries,
};
use crate::{
    HasSpan, Parser, Span,
    content::inline_builder::special_chars::Masked,
    inlines::{InlineNode, RawForm, RawOrigin, SpanForm, StyleVariant, Styled},
    span::SpanCursor,
    strings::CowStr,
};

/// The part of each constrained pattern before its lazy body, and the body's
/// first character: everything that decides whether a span can *open* at a
/// position. Where it closes is then the first position [`next_closer`]
/// accepts, whose conditions are the rest of the pattern.
///
/// [`Scan`] matches the two halves apart because it has to choose the closing
/// delimiter itself, and because running the whole pattern would sweep the
/// body up to a closer that may then be refused, once per opener.
static OPENERS: LazyLock<Vec<(StyleVariant, Regex)>> = LazyLock::new(|| {
    quote_subs()
        .iter()
        .filter(|sub| sub.form == SpanForm::Constrained)
        .filter_map(|sub| {
            let (head, _) = sub.source.split_once(r"(\S|")?;
            Some((sub.variant, quote_pattern(&format!(r"{head}\S"))))
        })
        .collect()
});

/// Reports whether `node` is a span that a match of `sub` could open or close
/// inside while its other end lies outside.
///
/// Its tags must be ones the span `sub` builds could have, which only its own
/// variant's can (an attributed `mark` becomes an unquoted `<span>`, so either
/// may host a `mark`), and one of its own text children must hold `sub`'s
/// delimiter. It must render markup at all, and must not be the extraction
/// pass's passthrough wrapper, whose body is a placeholder.
///
/// Only a constrained rule finds such spans: its unconstrained counterpart,
/// which writes them, always runs just before it.
pub(super) fn may_host_crossing(node: &InlineNode<'_>, sub: &QuoteSub) -> bool {
    let InlineNode::Styled(host) = node else {
        return false;
    };

    let variant_fits = host.variant == sub.variant
        || (sub.variant == StyleVariant::Mark && host.variant == StyleVariant::Unquoted);

    let delim = candidate_needle(sub.variant, sub.form);

    variant_fits
        && sub.form == SpanForm::Constrained
        && host.passthrough.is_none()
        && host.children.iter().any(|child| {
            matches!(child, InlineNode::Text { value, .. }
                    if memchr::memmem::find(value.as_bytes(), delim).is_some())
        })
        && styled_boundaries(host).is_some()
}

/// Matches `sub` over a level that holds at least one host, and over the
/// hosts' own children with it. Returns whether anything changed.
///
/// The caller must not have matched `sub` inside the hosts already: a match
/// that starts before one and closes inside it takes delimiters a match made
/// there first would have used.
pub(super) fn match_across_hosts<'src>(
    sub: &QuoteSub,
    nodes: &mut Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    ctx: LevelContext,
) -> bool {
    let (flat, mut hosts) = flatten(std::mem::take(nodes), sub);
    let (s, pieces) = build_match_string(&flat, Masked::UNKNOWN);

    // Pieces come in node order, and a marker has exactly one.
    let place = |node: usize| {
        let at = pieces.partition_point(|piece| piece.node_index < node);
        pieces.get(at).map_or(0, |piece| piece.s_start)
    };

    for host in &mut hosts {
        host.open = place(host.open_node);
        host.close = place(host.close_node);
    }

    // With a character in front of it, the level has one way to open at each
    // position: at the start of the content, the `[` of `[#i]#…` could be the
    // start of an attribute list or the boundary before a `#`, and the opener
    // patterns answer with only one of the two.
    let (haystack, prefix) = LevelContext {
        before: ctx.before.or(Some(SPAN_PLACEHOLDER)),
        after: ctx.after,
    }
    .haystack(&s);

    let level = Level {
        sub,
        haystack: &haystack,
        prefix,
        hosts: &hosts,
    };

    let matches: Vec<QuoteMatch> = Scan::new(level, parser)
        .run()
        .into_iter()
        .map(|m| m.unshift(prefix, s.len()))
        .filter(|m| attrlist_is_readable(&flat, &pieces, m))
        .collect();

    if matches.is_empty() {
        *nodes = unflatten(flat, hosts);
        return false;
    }

    *nodes = rebuild(sub, flat, (&s, &pieces), hosts, &matches, root, parser, ctx);

    true
}

/// A host laid out in the level that holds it.
struct Host<'src> {
    /// The host itself, without its children.
    span: Box<Styled<'src>>,

    /// Index of the opening marker in the flattened nodes. The host's children
    /// follow it.
    open_node: usize,

    /// Index of the closing marker in the flattened nodes.
    close_node: usize,

    /// Where the opening marker is in the level's match string.
    open: usize,

    /// Where the closing marker is in the level's match string.
    close: usize,
}

/// Lays every host's children out in the level itself, between its two
/// markers. Both markers are opaque nodes, so [`build_match_string`] gives
/// each one placeholder: a character that is neither a word character nor a
/// space, as the `>` and `<` of the tags it stands for are.
fn flatten<'src>(
    nodes: Vec<InlineNode<'src>>,
    sub: &QuoteSub,
) -> (Vec<InlineNode<'src>>, Vec<Host<'src>>) {
    let mut flat = Vec::with_capacity(nodes.len());
    let mut hosts = Vec::new();

    let marker = |location| InlineNode::Raw {
        value: CowStr::from(""),
        form: RawForm::AsIs,
        origin: RawOrigin::Substitution,
        location,
    };

    for node in nodes {
        let hosting = may_host_crossing(&node, sub);

        match node {
            InlineNode::Styled(mut span) if hosting => {
                let children = std::mem::take(&mut span.children);

                // The closing marker is where the children end in the source,
                // which is where a span that ends with them ends too.
                let last = children.last().map_or(span.location, HasSpan::span);

                let open_node = flat.len();
                flat.push(marker(span.location));
                flat.extend(children);

                let close_node = flat.len();
                flat.push(marker(last.slice_from(last.data().len()..)));

                hosts.push(Host {
                    span,
                    open_node,
                    close_node,
                    open: 0,
                    close: 0,
                });
            }

            node => flat.push(node),
        }
    }

    (flat, hosts)
}

/// Undoes [`flatten`].
fn unflatten<'src>(flat: Vec<InlineNode<'src>>, hosts: Vec<Host<'src>>) -> Vec<InlineNode<'src>> {
    let mut out = Vec::with_capacity(flat.len());
    let mut flat = flat.into_iter();
    let mut taken = 0usize;

    for mut host in hosts {
        out.extend(flat.by_ref().take(host.open_node - taken));

        // The markers are left out.
        flat.next();
        let children = host.close_node - host.open_node - 1;
        host.span.children = flat.by_ref().take(children).collect();
        flat.next();

        out.push(InlineNode::Styled(host.span));
        taken = host.close_node + 1;
    }

    out.extend(flat);
    out
}

/// The last answer to one kind of closing-delimiter search.
///
/// Whether a position can close depends on that position alone, so an answer
/// holds for every later start that is not past it. Openers are visited left
/// to right, so reusing it makes all searches of a kind cost one pass over the
/// level, however many openers share a distant closer or have none.
#[derive(Default)]
struct CloserSearch(Option<(usize, Option<usize>)>);

impl CloserSearch {
    fn find(&mut self, from: usize, search: impl FnOnce() -> Option<usize>) -> Option<usize> {
        match self.0 {
            Some((start, found)) if start <= from && found.is_none_or(|at| at >= from) => found,

            _ => {
                let found = search();
                self.0 = Some((from, found));
                found
            }
        }
    }
}

/// What an opener that the pattern accepts leads to.
enum Outcome {
    /// A match to make.
    Match(QuoteMatch),

    /// No match; the scan goes on from this position.
    Resume(usize),
}

/// A flattened level as [`Scan`] reads it.
#[derive(Clone, Copy)]
struct Level<'a, 'src> {
    sub: &'a QuoteSub,

    /// The level's match string inside its enclosing characters. `prefix` is
    /// the length of the first. Every offset a method takes or returns is into
    /// this string, while a [`Host`]'s own are into the match string.
    haystack: &'a str,
    prefix: usize,

    hosts: &'a [Host<'src>],
}

impl<'a, 'src> Level<'a, 'src> {
    /// The first closing delimiter from `from` on, wherever it lies.
    fn next_closer(&self, from: usize) -> Option<usize> {
        let close = closing_needle(self.sub.variant, self.sub.form);
        next_closer(self.sub, self.haystack, close, from)
    }

    /// The first closing delimiter from `from` on that a span with `tag`'s
    /// tags can close on: one in no host, or in a host with the same tags.
    fn next_legal_closer(&self, tag: Option<StyleVariant>, mut from: usize) -> Option<usize> {
        loop {
            let found = self.next_closer(from)?;

            match self.host_at(found) {
                Some(host) if Some(host.span.variant) != tag => from = self.prefix + host.close,
                _ => return Some(found),
            }
        }
    }

    /// The host whose children hold the offset `at`.
    fn host_at(&self, at: usize) -> Option<&'a Host<'src>> {
        let at = at.checked_sub(self.prefix)?;
        let after = self.hosts.partition_point(|host| host.close <= at);
        self.hosts.get(after).filter(|host| host.open < at)
    }

    /// The first marker in the range `from..to`.
    fn marker_between(&self, from: usize, to: usize) -> Option<usize> {
        let from = from.saturating_sub(self.prefix);
        let after = self.hosts.partition_point(|host| host.close < from);
        let host = self.hosts.get(after)?;

        let marker = if host.open >= from {
            host.open
        } else {
            host.close
        };

        Some(self.prefix + marker).filter(|marker| *marker < to)
    }
}

/// One left-to-right scan of a flattened level: what
/// [`find_matches`](super::find_matches) does, with the closing delimiter
/// chosen by where it lies.
struct Scan<'a, 'src> {
    level: Level<'a, 'src>,
    parser: &'a Parser,

    /// The nearest closing delimiter, wherever it lies.
    nearest: CloserSearch,

    /// The nearest one that is in no host.
    at_level: CloserSearch,

    /// The nearest one that is in no host or in one of the rule's own variant.
    in_same: CloserSearch,

    /// The nearest one that is in no host or in an unquoted one.
    in_unquoted: CloserSearch,

    /// The opening delimiter of a construct that is not recognized because its
    /// attribute list holds a host.
    barred: Option<usize>,

    /// The opening delimiter of the last construct that nothing legal closes.
    /// It is not tried again without its attribute list, which would turn a
    /// list the author wrote into text beside a span.
    declined: Option<usize>,
}

impl<'a, 'src> Scan<'a, 'src> {
    fn new(level: Level<'a, 'src>, parser: &'a Parser) -> Self {
        Self {
            level,
            parser,
            nearest: CloserSearch::default(),
            at_level: CloserSearch::default(),
            in_same: CloserSearch::default(),
            in_unquoted: CloserSearch::default(),
            barred: None,
            declined: None,
        }
    }

    /// Every match, in the haystack's coordinates.
    fn run(mut self) -> Vec<QuoteMatch> {
        let level = self.level;
        let bytes = level.haystack.as_bytes();
        let delim = candidate_needle(level.sub.variant, level.sub.form);
        let finder = memchr::memmem::Finder::new(delim);

        let mut matches = Vec::new();
        let mut brackets = BracketTracker::default();
        let mut first_closer = CloserSearch::default();
        let mut at = 0usize;

        // See `find_matches` for the candidate scan.
        'candidates: while let Some(found) = finder.find(bytes.get(at..).unwrap_or_default()) {
            let d = at + found;
            let min = d + delim.len() + 1;

            if first_closer.find(min, || level.next_closer(min)).is_none() {
                break;
            }

            let mut starts = [0usize; 6];
            let count = candidate_starts(level.haystack, d, &mut starts, &mut brackets);

            for &start in starts.get(..count).unwrap_or_default() {
                if start < at {
                    continue;
                }

                match self.open(start) {
                    None => continue,
                    Some(Outcome::Resume(resume)) => at = resume,

                    Some(Outcome::Match(m)) => {
                        at = m.full.end;
                        matches.push(m);
                    }
                }

                continue 'candidates;
            }

            at = d + 1;
        }

        matches
    }

    /// What the construct that opens at `start` leads to: `None` when none
    /// does, or when nothing closes it.
    fn open(&mut self, start: usize) -> Option<Outcome> {
        let level = self.level;
        let sub = level.sub;
        let delim_len = candidate_needle(sub.variant, sub.form).len();
        let close_len = closing_needle(sub.variant, sub.form).len();

        let input = regex_automata::Input::new(level.haystack)
            .anchored(regex_automata::Anchored::Yes)
            .range(start..);

        let (_, opener) = OPENERS
            .iter()
            .find(|(variant, _)| *variant == sub.variant)?;

        // The first position after the body's first character, which is the
        // first the construct could close at.
        let from = opener.search(&input)?.end();

        let delim_at = prev_char_start(level.haystack, from)?.checked_sub(delim_len)?;

        // An attribute list that holds a host's marker cannot be read. The
        // delimiters inside the host still can, so the scan goes on there. If
        // the list holds the whole host, the construct is left alone when the
        // scan comes back to it, as one with any other opaque piece in its
        // attribute list is.
        if let Some(marker) = level.marker_between(start + 1, delim_at) {
            if level.host_at(marker + 1).is_some() && level.host_at(delim_at).is_none() {
                self.barred = Some(delim_at);
            }

            return Some(Outcome::Resume(marker));
        }

        if self.declined == Some(delim_at) {
            return None;
        }

        let nearest = self.nearest.find(from, || level.next_closer(from))?;

        if self.barred == Some(delim_at) {
            return Some(Outcome::Resume(nearest + close_len));
        }

        let full = start..nearest + close_len;
        let groups = derive_groups(sub, level.haystack, full.clone())?;

        // An escaped construct wraps nothing, so it can end anywhere.
        let Some(kind) = classify_match(sub, level.haystack, &full, &groups) else {
            let kind = QuoteMatchKind::Unescape;
            return Some(Outcome::Match(QuoteMatch { full, kind }));
        };

        let opened_in = level.host_at(delim_at);
        let closed_in = level.host_at(nearest);

        if opened_in.map(|host| host.open) == closed_in.map(|host| host.open) {
            return Some(Outcome::Match(QuoteMatch { full, kind }));
        }

        let tag = self.tag_of(&kind);

        // A later opener in the same host could only close where this one
        // does, so the scan goes on after the host.
        if let Some(host) = opened_in.filter(|host| Some(host.span.variant) != tag) {
            return Some(Outcome::Resume(level.prefix + host.close));
        }

        let search = match tag {
            None => &mut self.at_level,
            Some(StyleVariant::Unquoted) => &mut self.in_unquoted,
            Some(_) => &mut self.in_same,
        };

        let Some(end) = search.find(from, || level.next_legal_closer(tag, from)) else {
            self.declined = Some(delim_at);
            return None;
        };

        Some(Outcome::Match(QuoteMatch {
            full: start..end + close_len,
            kind: kind.closing_at(end, close_len),
        }))
    }

    /// The variant whose tags the span that `kind` describes will have, or
    /// `None` when it will have none: an unquoted span whose attribute list
    /// gives neither a role nor an id.
    fn tag_of(&self, kind: &QuoteMatchKind) -> Option<StyleVariant> {
        // Without an attribute list a span has its own variant's tags, and with
        // one so does every span but a `mark`.
        let QuoteMatchKind::Wrap {
            variant: variant @ StyleVariant::Unquoted,
            form,
            attrlist: Some(range),
            ..
        } = kind
        else {
            return Some(self.level.sub.variant);
        };

        // Only the outcome matters here, so the list is read from the match
        // string; `rebuild` reads it again, with its place in the source.
        let location = Span::new(self.level.haystack.get(range.clone()).unwrap_or_default());
        let (id, roles, attrs) = attributes_of_attrlist(parse_attrlist(location, self.parser));

        probe_styled_boundaries(&Styled {
            variant: *variant,
            form: *form,
            id,
            roles,
            attrs,
            children: Vec::new(),
            passthrough: None,
            location,
        })
        .map(|_| *variant)
    }
}

/// Which construct wrote a tag.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Tag {
    Host(usize),
    Match(usize),
}

/// What stands in place of a stretch of the match string.
enum Edit<'m> {
    /// Nothing: an escaping backslash.
    Drop,

    /// An opening tag: a new span's, or the next host's.
    Open(Tag, Option<NewSpan<'m>>),

    /// A closing tag.
    Close(Tag),
}

/// The parts of a [`QuoteMatchKind::Wrap`] that its span is built from.
struct NewSpan<'m> {
    variant: StyleVariant,
    form: SpanForm,
    construct: &'m Range<usize>,
    attrlist: &'m Option<Range<usize>>,
}

/// Rebuilds the level from its flattened nodes, its hosts and its matches.
///
/// # Locations
///
/// A span starts at its own opening delimiter (or attribute list). It ends
/// with its own closing delimiter where that is the one that closes it. Where
/// another span's does, the *outermost* span ends with that delimiter, so that
/// it covers all it holds, and a span inside it ends with its own children:
/// in `*a **b* c**` the outer span covers everything and the inner one covers
/// `**b`. The delimiter between two such spans belongs to neither, so every
/// node stays inside its parent and beside its siblings.
#[allow(clippy::too_many_arguments)]
fn rebuild<'src>(
    sub: &QuoteSub,
    flat: Vec<InlineNode<'src>>,
    (s, pieces): (&str, &[Piece]),
    hosts: Vec<Host<'src>>,
    matches: &[QuoteMatch],
    root: Span<'src>,
    parser: &Parser,
    ctx: LevelContext,
) -> Vec<InlineNode<'src>> {
    let edits = edits(&hosts, matches);
    let ends = span_ends(&edits, &hosts, pieces);

    // Spans are located as they open, in ascending order, so that one cursor
    // scans the content once.
    let mut cursor = level_cursor(root, &flat);

    let mut supply = TakenNodes::new(flat);
    let mut hosts = hosts.into_iter();

    let mut out = Vec::new();
    let mut open: Vec<(Tag, Styled<'src>)> = Vec::new();
    let mut at = 0usize;

    for ((range, edit), end) in edits.iter().zip(ends) {
        let siblings = open
            .last_mut()
            .map_or(&mut out, |(_, span)| &mut span.children);
        emit_range_from(&mut supply, pieces, at..range.start, siblings);
        at = range.end;

        match edit {
            Edit::Drop => {}

            Edit::Open(tag, None) => open.extend(hosts.next().map(|host| {
                let mut span = *host.span;

                // A host that its own closing delimiter closes keeps its
                // location as well.
                if let Some(end) = end {
                    span.location = locate(pieces, range.start, end, &mut cursor);
                }

                (*tag, span)
            })),

            Edit::Open(tag, Some(new)) => {
                let end = end.unwrap_or_else(|| s_to_src(pieces, new.construct.end, Bias::End));
                let location = locate(pieces, new.construct.start, end, &mut cursor);

                let span = new_span(
                    (new.variant, new.form),
                    location,
                    (s, pieces),
                    new.attrlist.clone(),
                    &mut cursor,
                    parser,
                );

                open.push((*tag, span));
            }

            Edit::Close(tag) => {
                let closed = open.pop().map(|(opened, mut span)| {
                    // No match was made in a host that a match runs past, so
                    // its children are still to be matched on their own.
                    if matches!(tag, Tag::Host(_)) && opened == *tag && !open.is_empty() {
                        let inner = LevelContext::inside_styled(&span, ctx);
                        let children = &mut span.children;
                        match_level(sub, children, span.location, parser, inner, &mut None);
                    }

                    InlineNode::Styled(Box::new(span))
                });

                open.last_mut()
                    .map_or(&mut out, |(_, parent)| &mut parent.children)
                    .extend(closed);
            }
        }
    }

    emit_range_from(&mut supply, pieces, at..s.len(), &mut out);

    out
}

/// The source from the match-string offset `start` to the source offset
/// `src_end`, sliced through `root`.
fn locate<'src>(
    pieces: &[Piece],
    start: usize,
    src_end: usize,
    root: &mut SpanCursor<'src>,
) -> Span<'src> {
    let base = root.base().byte_offset();
    let start = s_to_src(pieces, start, Bias::Start).min(src_end);

    root.slice(start.saturating_sub(base)..src_end.saturating_sub(base))
}

/// The tags that `hosts` and `matches` write, and the backslashes that
/// `matches` drop, each with the range of the match string it replaces, in
/// order.
fn edits<'m>(hosts: &[Host<'_>], matches: &'m [QuoteMatch]) -> Vec<(Range<usize>, Edit<'m>)> {
    let mut edits = Vec::with_capacity(2 * (hosts.len() + matches.len()));

    for (index, host) in hosts.iter().enumerate() {
        let tag = Tag::Host(index);
        edits.push((host.open..host.open + 1, Edit::Open(tag, None)));
        edits.push((host.close..host.close + 1, Edit::Close(tag)));
    }

    for (index, m) in matches.iter().enumerate() {
        let backslash = m.full.start..m.full.start + 1;

        match &m.kind {
            QuoteMatchKind::Unescape => edits.push((backslash, Edit::Drop)),

            QuoteMatchKind::Wrap {
                keep_literal,
                body,
                construct,
                attrlist,
                variant,
                form,
            } => {
                if keep_literal.is_some() {
                    edits.push((backslash, Edit::Drop));
                }

                let tag = Tag::Match(index);

                let new = NewSpan {
                    variant: *variant,
                    form: *form,
                    construct,
                    attrlist,
                };

                edits.push((construct.start..body.start, Edit::Open(tag, Some(new))));
                edits.push((body.end..construct.end, Edit::Close(tag)));
            }
        }
    }

    // Two ascending runs, which the sort merges in one pass.
    edits.sort_by_key(|(range, _)| range.start);

    edits
}

/// For each opening tag in `edits` that another construct's closing tag
/// closes, where in the source the span it opens ends (see [`rebuild`]);
/// `None` for every other edit.
fn span_ends(
    edits: &[(Range<usize>, Edit<'_>)],
    hosts: &[Host<'_>],
    pieces: &[Piece],
) -> Vec<Option<usize>> {
    let mut ends = vec![None; edits.len()];
    let mut open: Vec<(usize, Tag)> = Vec::new();

    for (index, (range, edit)) in edits.iter().enumerate() {
        match edit {
            Edit::Drop => {}
            Edit::Open(tag, _) => open.push((index, *tag)),

            Edit::Close(tag) => {
                if let Some((opened_at, opened)) = open.pop()
                    && opened != *tag
                    && let Some(end) = ends.get_mut(opened_at)
                {
                    *end = match tag {
                        _ if !open.is_empty() => Some(s_to_src(pieces, range.start, Bias::End)),
                        Tag::Host(host) => hosts.get(*host).map(|host| {
                            let own = host.span.location;
                            own.byte_offset() + own.data().len()
                        }),
                        Tag::Match(_) => Some(s_to_src(pieces, range.end, Bias::End)),
                    };
                }
            }
        }
    }

    ends
}
