use crate::{
    HasSpan, Span,
    attributes::Attrlist,
    inlines::InlineNode,
    parser::{DerivedReference, ResolvedReference, XrefStyle},
    strings::CowStr,
};

/// A link or cross-reference. ASG: `inlineRef`.
///
/// The display text is held as child [`InlineNode`]s, so a formatted link text
/// (`link:x[*bold*]`) is a tree. For a cross-reference, [`resolved`] is filled
/// in by the resolution pass and remains `None` while unresolved or for a
/// standalone (document-less) parse; [`derived`] is filled in at build time
/// instead, for a target that carries its own destination without any catalog.
///
/// [`resolved`]: Self::resolved
/// [`derived`]: Self::derived
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Ref<'src> {
    /// Whether this is a link or a cross-reference.
    pub variant: RefVariant,

    /// The reference target.
    ///
    /// For a [`Link`](RefVariant::Link) this is the raw target as written in
    /// the source (for example `https://example.org` or `index.html`).
    ///
    /// For an [`Xref`](RefVariant::Xref) this is the *interpreted* target that
    /// drives the rendered `href` and the catalog resolution, not the verbatim
    /// source spelling: a same-document reference's leading `#` is removed
    /// (`xref:#install[]` is stored as `install`), while an inter-document
    /// target is kept as written (`other.adoc#frag`). This mirrors the
    /// value the renderer and the resolution pass use, so the two
    /// representations cannot disagree.
    pub target: CowStr<'src>,

    /// The display text, as child inline nodes. Empty when none was supplied.
    ///
    /// "None was supplied" is a distinct state from "an empty one was": a
    /// `<<id,>>` cross-reference supplies a *present-but-empty* reference text
    /// — one [`Text`](InlineNode::Text) child whose value is empty — and
    /// renders an empty `<a>…</a>`, where a `<<id>>` with no text at all falls
    /// back to the target's own reference text (or a bracketed `[id]` when it
    /// resolves to none). A consumer that needs the distinction should test
    /// whether a child is *present*, not whether the text it carries is empty.
    ///
    /// The text of a link can hold a cross-reference
    /// (`https://example.org[see <<install>>]`), at any depth below formatted
    /// text. It is an ordinary [`Xref`](RefVariant::Xref) node, with a target
    /// and a resolution of its own. HTML does not allow a link in a link, so a
    /// consumer that writes links should show only the text of a reference
    /// that has a `Ref` above it, as
    /// [`render_xref_in_link`](crate::parser::InlineRenderer::render_xref_in_link)
    /// does.
    pub children: Vec<InlineNode<'src>>,

    /// The roles (CSS classes) assigned to the reference.
    pub roles: Vec<CowStr<'src>>,

    /// The target window selection (for example `_blank`), if any.
    pub window: Option<CowStr<'src>>,

    /// For a cross-reference, whether the macro has the `nofollow` option
    /// (`xref:other.adoc[text,opts=nofollow]`), which asks search engines not
    /// to follow the reference. Always `false` for a
    /// [`Link`](RefVariant::Link), which keeps its options in
    /// [`attrs`](Self::attrs).
    pub nofollow: bool,

    /// For a cross-reference, whether the macro has the `noopener` option
    /// (`xref:other.adoc[text,window=docs,opts=noopener]`). It has an effect
    /// only together with a [`window`](Self::window), and a window of `_blank`
    /// implies it. Always `false` for a [`Link`](RefVariant::Link), which keeps
    /// its options in [`attrs`](Self::attrs).
    pub noopener: bool,

    /// For a cross-reference, the resolved destination, filled in by the
    /// resolution pass. `None` while unresolved, or for a standalone parse with
    /// no catalog.
    pub resolved: Option<ResolvedReference>,

    /// For a cross-reference whose target names another document, or the
    /// empty target naming the current document as a whole, the destination
    /// derived from the target itself — computed once, at build time, without
    /// consulting any catalog. `None` for a same-document reference to a
    /// specific id, which resolves through [`resolved`](Self::resolved)
    /// instead, and always `None` for a [`Link`](RefVariant::Link).
    pub derived: Option<DerivedReference>,

    /// For a cross-reference, the **effective** `xrefstyle`: the
    /// `xrefstyle=` override supplied via the macro's own attribute-list text
    /// (`xref:id[text,xrefstyle=full]`) when there is one, and otherwise the
    /// document-wide `xrefstyle` attribute **in effect at this point in the
    /// document**. `None` means no style at all — the target's reference text
    /// is used verbatim — rather than "ask the document". Always `None` for a
    /// [`Link`](RefVariant::Link).
    ///
    /// It is resolved here, at build time, rather than read when the node is
    /// folded, because the effective style is a *document-order* fact: a
    /// `:xrefstyle:` line rebinds it for everything that follows, so the value
    /// in effect where the reference was written is not generally the value in
    /// effect at the end of the parse. Reading it at fold time would therefore
    /// re-style a reference whenever the fold runs later than the parse — which
    /// is precisely what a re-fold at reference-resolution time does. Resolving
    /// it into the node keeps rendering a pure fold, with every
    /// order-dependent fact already resolved into node values before the
    /// fold ever runs.
    ///
    /// The `<<id>>` shorthand carries no attribute-list text, so its effective
    /// style is always the document-wide one.
    pub xrefstyle: Option<XrefStyle>,

    /// For a [`Link`](RefVariant::Link) whose display text carried its own
    /// attribute list (`link:x[text,role=hl]`, `https://x[text,role=hl]`),
    /// the parsed list — needed because `render_link` reads more out of it
    /// than `roles`/`window` alone (an `id`, a `title`, the `nofollow` /
    /// `noopener` options), unlike a cross-reference's own attribute-list
    /// text, whose `window`/`role`/`xrefstyle` and options the plain fields
    /// above already cover in full.
    ///
    /// An empty list (no attributes) when the link carries no attribute-list
    /// text (or the `=` was incidental — see `extract_attributes_from_text`),
    /// and always empty for an [`Xref`](RefVariant::Xref), whose own
    /// attribute-list text is fully covered by the plain fields.
    pub attrs: Attrlist<'src>,

    /// For a [`Link`](RefVariant::Link), which of AsciiDoc's three link
    /// spellings the source used; `None` for a cross-reference.
    ///
    /// The three spellings render alike but are *written* differently — a
    /// `link:`/`mailto:` macro, a URL standing on its own (or carrying a
    /// bracketed text), and a bare e-mail address — so a consumer that writes
    /// AsciiDoc back out needs this to reproduce the source, and one that
    /// reports on a document can tell an explicit macro from an
    /// automatically-recognized URL. It is also what lets the asset catalog be
    /// filled in the order AsciiDoc's own substitution performs, which runs
    /// the three spellings as three separate passes over the whole content
    /// rather than in document order.
    pub link_form: Option<LinkForm>,

    /// The source location of the whole reference.
    pub location: Span<'src>,
}

impl<'src> HasSpan<'src> for Ref<'src> {
    fn span(&self) -> Span<'src> {
        self.location
    }
}

/// Which of AsciiDoc's three link spellings a [`Ref`]`{Link}` was written as
/// (see [`Ref::link_form`]).
///
/// This enum is `non_exhaustive`: further link forms may be recognized as the
/// parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum LinkForm {
    /// A URL written on its own (`https://example.org`), optionally carrying a
    /// bracketed display text (`https://example.org[Docs]`) or angle brackets
    /// (`<https://example.org>`).
    AutoOrFormal,

    /// A `link:`/`mailto:` macro (`link:index.html[Docs]`).
    Macro,

    /// A bare e-mail address written in the flow (`doc@example.org`).
    Email,
}

/// Whether a [`Ref`] is a link or a cross-reference. ASG: `variant`.
///
/// This enum is `non_exhaustive`: further reference variants may be recognized
/// as the parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum RefVariant {
    /// A link to an external target (`link:`, `https:`, and similar). ASG
    /// `variant="link"`.
    Link,

    /// A cross-reference to an element within the document set (`xref:` or
    /// `<<id>>`). ASG `variant="xref"`.
    Xref,
}
