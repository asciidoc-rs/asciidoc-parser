use crate::{HasSpan, Span, inlines::InlineNode, strings::CowStr};

/// An index term (`((term))`, `(((primary, secondary, tertiary)))`,
/// `indexterm:[…]`, or `indexterm2:[…]`).
///
/// [`terms`](Self::terms) holds the levels an index is built from;
/// [`children`](Self::children) holds what a visible term shows in the flow.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct IndexTerm<'src> {
    /// The term's levels, from primary to secondary to tertiary, as
    /// already-substituted strings (`a&b` is `a&amp;b`, as it would be in the
    /// flow). These are the values Asciidoctor records as the term's `terms`.
    ///
    /// For a **concealed** term, the levels are read from the argument:
    ///
    /// - `(((p, s, t)))` and `indexterm:[p, s, t]` give `["p", "s", "t"]`. The
    ///   values are split at commas and trimmed; a double-quoted value keeps
    ///   its comma (`(((a, "b, c")))` gives `["a", "b, c"]`). As in
    ///   Asciidoctor, values past the third are kept, so an index builder that
    ///   models three levels should read the first three.
    /// - An `indexterm:[…]` argument that is an attribute list (it contains an
    ///   `=`) gives its first, second and third positional attributes, stopping
    ///   at the first one that is missing: `indexterm:[p, s, see=x]` gives
    ///   `["p", "s"]`. With no first positional attribute
    ///   (`indexterm:[see=x]`), the whole argument is the one term, as in
    ///   Asciidoctor.
    /// - A shorthand's `see` (`>>`) or `see-also` (`&>`) clause is not a level:
    ///   `(((p, s >> x)))` gives `["p", "s"]`.
    ///
    /// For a **visible** term, the one level is the shown text: `((tiger))` and
    /// `indexterm2:[tiger]` give `["tiger"]`. That text is the string
    /// [`render_index_term`](crate::parser::InlineRenderer::render_index_term)
    /// takes as its `visible_term`.
    ///
    /// `terms` is empty when the term's text encloses a construct whose
    /// rendering exists only at fold time, such as a formatted span or a
    /// passthrough (`((*tiger*))`, `(((*big* cats, tigers)))`), because no
    /// string built at parse time can hold it. For a visible term,
    /// [`children`](Self::children) then carries the shown text instead. A
    /// concealed term has no such fallback.
    pub terms: Vec<CowStr<'src>>,

    /// The shown text of a *visible* term, as the child inline nodes it
    /// encloses.
    ///
    /// This is what the fold renders, and it is the shown text's authoritative
    /// form: a term's text is a *region of the document*, not an opaque
    /// string, and anything written inside it — a link, an anchor, a
    /// cross-reference, an image, a formatted span — is a construct in its own
    /// right, recognized exactly as it would be outside the parentheses.
    ///
    /// [`terms`](Self::terms) carries the same text as the single
    /// already-substituted string
    /// [`render_index_term`](crate::parser::InlineRenderer::render_index_term)
    /// takes as its `visible_term`,
    /// whenever one can express it. One cannot when the term encloses a
    /// construct whose rendering exists only at fold time — `((*tiger*))`,
    /// whose primary term is a bold span — and `terms` is then empty. The two
    /// are built from the same source range and agree by construction, so a
    /// consumer wanting the plain text may read `terms` and fall back to
    /// folding these nodes.
    ///
    /// Empty for a concealed term, which shows nothing.
    pub children: Vec<InlineNode<'src>>,

    /// `true` for a *flow* term (`((term))` / `indexterm2:[…]`), whose primary
    /// term is also shown in the flow of text; `false` for a *concealed* term,
    /// which produces no visible output.
    pub visible: bool,

    /// The source location of the whole index term.
    pub location: Span<'src>,
}

impl<'src> HasSpan<'src> for IndexTerm<'src> {
    fn span(&self) -> Span<'src> {
        self.location
    }
}
