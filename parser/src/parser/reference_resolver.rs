//! Cross-reference resolution.
//!
//! Parsing leaves cross-references (`<<id>>`, `xref:id[…]`) unresolved so they
//! can be resolved later, once the full document — or, for multi-document
//! workflows such as Antora, the full corpus — has been parsed and its catalog
//! of referenceable elements is complete.
//!
//! Resolution is performed through the [`ReferenceResolver`] trait. This crate
//! ships [`CatalogResolver`], a single-document resolver backed by one
//! [`Catalog`]. A host that resolves references across many documents supplies
//! its own implementation (binding the "from" document when it constructs the
//! resolver), and this crate makes no attempt to merge catalogs.

use crate::{
    Span,
    document::Catalog,
    warnings::{Warning, WarningKind},
};

/// The cross-reference text style selected by the `xrefstyle` attribute.
///
/// The style is chosen from the `xrefstyle` value in effect for a reference:
/// the `xrefstyle=` attribute on the `xref:` macro if present, otherwise the
/// document-wide `xrefstyle` attribute. It controls how the automatic text of a
/// cross-reference is generated for a target that carries a reference number
/// (see [Cross reference styles]).
///
/// A reference whose `xrefstyle` is *unset* has no `XrefStyle`; it uses the
/// target's reference text verbatim. An unrecognized value is treated as
/// [`Basic`](Self::Basic), mirroring Asciidoctor.
///
/// [Cross reference styles]: https://docs.asciidoctor.org/asciidoc/latest/macros/xref-text-and-style/#cross-reference-styles
///
/// This enum is `non_exhaustive`: further cross-reference styles may be
/// recognized as the parser grows, so a host matching on it needs a catch-all
/// arm.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum XrefStyle {
    /// The signifier and number followed by the title, quoted (or emphasized
    /// for a chapter or appendix): e.g. `Section 2.3, “Installation”`.
    Full,

    /// The signifier and number only: e.g. `Section 2.3`.
    Short,

    /// The title only, emphasized for a chapter or appendix: e.g.
    /// `Installation`.
    Basic,
}

impl XrefStyle {
    /// Interprets an `xrefstyle` attribute value. `full` and `short` select
    /// those styles; every other value (including `basic` and any unrecognized
    /// value) yields [`Basic`](Self::Basic), mirroring Asciidoctor.
    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "full" => Self::Full,
            "short" => Self::Short,
            _ => Self::Basic,
        }
    }
}

/// A referenceable target's signifier and reference number, used to build the
/// automatic text of a cross-reference for the [`Full`](XrefStyle::Full) and
/// [`Short`](XrefStyle::Short) styles (and to emphasize a chapter or appendix
/// title under [`Basic`](XrefStyle::Basic)).
///
/// This carries only the target-derived pieces; how they are combined with the
/// target's title is decided by the reference's [`XrefStyle`] at render time.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct XrefSignifier {
    /// The signifier and reference number, already combined (e.g. `"Section
    /// 2.3"`, `"Chapter 1"`, `"Part II"`, `"Figure 1"`, or just `"2.3"` when
    /// the target's `*-refsig` attribute is unset).
    ///
    /// Empty when the target has no number to show: a chapter written while
    /// `sectnums` is unset carries a signifier only so that its title is
    /// emphasized. Every style then renders like [`Basic`](XrefStyle::Basic),
    /// as Asciidoctor does.
    pub label: String,

    /// Whether the target's title is emphasized (rendered inside `<em>`) rather
    /// than quoted. `true` for chapters and appendices.
    pub emphasize: bool,
}

impl XrefSignifier {
    /// Constructs a signifier from its parts.
    ///
    /// The type is `#[non_exhaustive]`, so a host [`ReferenceResolver`] that
    /// builds its own [`ResolvedReference`] uses this to attach a signifier
    /// via [`ResolvedReference::with_signifier`].
    #[must_use]
    pub fn new(label: String, emphasize: bool) -> Self {
        Self { label, emphasize }
    }
}

/// The resolved destination of a cross-reference.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct ResolvedReference {
    /// The hyperlink destination. For a same-document reference this is a
    /// fragment such as `#section-id`; a cross-document resolver may return a
    /// full or relative URL.
    pub href: String,

    /// The display text to use when the cross-reference did not specify its own
    /// text. This is typically the target's reference text (reftext).
    pub text: Option<String>,

    /// The target's signifier and number, when it carries one and has no
    /// explicit reftext. Present only for targets eligible for
    /// [`xrefstyle`](XrefStyle) formatting (numbered sections, chapters
    /// numbered or not, and captioned blocks); `None` otherwise. Ignored
    /// unless the reference selects a style.
    pub signifier: Option<XrefSignifier>,
}

impl ResolvedReference {
    /// Constructs a resolved reference with no [`signifier`](Self::signifier).
    ///
    /// Use this when the target is not a numbered/captioned element, or when
    /// the resolver builds the display `text` from scratch. When the target
    /// came from a [`Catalog`] (the usual case, including cross-document
    /// resolution), prefer [`from_entry`](Self::from_entry) so
    /// `full`/`short` `xrefstyle` formatting keeps working; or attach a
    /// signifier explicitly with [`with_signifier`](Self::with_signifier).
    pub fn new(href: String, text: Option<String>) -> Self {
        Self {
            href,
            text,
            signifier: None,
        }
    }

    /// Constructs a resolved reference to a catalog element at `href`, carrying
    /// the element's reference text **and** its
    /// [`signifier`](Self::signifier).
    ///
    /// This is the seam that makes `full`/`short` `xrefstyle` formatting work
    /// across documents: a multi-document (Antora-style) resolver that has
    /// located the target's [`RefEntry`] in some document's [`Catalog`] passes
    /// the `href` it computed for that document, and the target's signifier and
    /// number — computed while *that* document was parsed — ride along. The
    /// style itself comes from the *referencing* document and is applied later,
    /// so the resolver need not know it. The single-document
    /// [`CatalogResolver`] is built on this same helper.
    ///
    /// [`RefEntry`]: crate::document::RefEntry
    pub fn from_entry(href: String, entry: &crate::document::RefEntry) -> Self {
        Self {
            href,
            text: entry.reftext.clone(),
            signifier: entry.signifier.clone(),
        }
    }

    /// Attaches a [`signifier`](Self::signifier), returning `self` for
    /// chaining.
    ///
    /// For a host resolver that builds its `href`/`text` from scratch but still
    /// wants `full`/`short` `xrefstyle` formatting for a numbered or captioned
    /// target.
    pub fn with_signifier(mut self, signifier: XrefSignifier) -> Self {
        self.signifier = Some(signifier);
        self
    }
}

/// The destination a cross-reference target resolves to on its own, without
/// consulting any catalog.
///
/// A target that names a document — another one (an [inter-document cross
/// reference]) or the current one — carries its own destination. The parser
/// derives it while substituting the reference, rewriting the path with the
/// `relfileprefix`, `relfilesuffix`, and `outfilesuffix` attributes in effect
/// at that point in the document.
///
/// This is a *default*: a [`ReferenceResolver`] that knows better (an
/// Antora-style host that resolves targets across a corpus) may still return
/// its own [`ResolvedReference`], which takes precedence. This is what is used
/// when it does not.
///
/// [inter-document cross reference]: https://docs.asciidoctor.org/asciidoc/latest/macros/inter-document-xref/
#[derive(Clone, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct DerivedReference {
    /// The hyperlink destination: the rewritten output path plus the target's
    /// fragment, if it had one (e.g. `tigers.html#about`), or `#` for a
    /// reference to the current document.
    ///
    /// It is `#` and the current document's ID for a reference to that ID where
    /// the document's `reftext` or `title` attribute gives it other text than
    /// its header did. The catalog holds the text from the header, so such a
    /// reference carries the one in effect where it is written.
    pub href: String,

    /// The display text to use when the cross-reference did not supply its
    /// own.
    ///
    /// For another document this is its output path (e.g. `tigers.html`),
    /// since that document's reference text is not available to a
    /// single-document parse. For the current document it is the document's
    /// `reftext` or, failing that, its title: the `title` attribute while that
    /// is set, and otherwise the title from the header.
    ///
    /// A document with no title at all is named by the title of its first
    /// section, which is generally not known where the reference is parsed. The
    /// text is then `[^top]`, and the parser shows the section's title instead
    /// when it resolves the reference, unless the resolver claims it.
    ///
    /// Either way this is rendered markup, ready to place inside the link: a
    /// title keeps its formatting, with only its anchors dropped (their text
    /// stays), since one link cannot hold another.
    pub text: String,

    /// Whether this is a reference to the current document that shows the
    /// title of the document's first section, if it has one: it has no title
    /// of its own to show.
    pub(crate) shows_first_section: bool,

    /// Whether [`text`](Self::text) is the document title from the header, as
    /// parsed, and not a `reftext` or `title` attribute, which may well hold
    /// the same text. Resolution may change that title, and a reference that
    /// shows it follows.
    pub(crate) shows_header_title: bool,
}

impl std::fmt::Debug for DerivedReference {
    /// Shows the public fields, and the crate's own marks only where they are
    /// set.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("DerivedReference");
        debug.field("href", &self.href).field("text", &self.text);

        if self.shows_first_section {
            debug.field("shows_first_section", &true);
        }

        if self.shows_header_title {
            debug.field("shows_header_title", &true);
        }

        debug.finish()
    }
}

impl DerivedReference {
    /// Constructs a derived reference from its parts.
    ///
    /// The crate itself builds these values internally; this constructor exists
    /// so a downstream [`ReferenceResolver`] implementation can build its own
    /// [`ResolutionContext`]s in unit tests despite the type being
    /// `#[non_exhaustive]`.
    #[must_use]
    pub fn new(href: String, text: String) -> Self {
        Self {
            href,
            text,
            shows_first_section: false,
            shows_header_title: false,
        }
    }
}

/// A warning produced while resolving cross-references.
///
/// This struct is `non_exhaustive`: further fields may be added, so a host
/// reads its fields rather than destructuring it exhaustively.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ReferenceWarning {
    /// The cross-reference target that could not be resolved, exactly as
    /// written in the source.
    pub target: String,

    /// The kind of problem encountered.
    pub kind: ReferenceWarningKind,
}

impl std::fmt::Display for ReferenceWarning {
    /// Formats the warning as a short human-readable message naming the
    /// target, e.g. `possible invalid reference: tigers.adoc#_cubs`.
    ///
    /// A `ReferenceWarning` carries no position of its own; the same condition
    /// is also recorded, with its location, among the document's
    /// [warnings](crate::Document::warnings).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            ReferenceWarningKind::Unresolved => {
                write!(f, "possible invalid reference: {}", self.target)
            }
        }
    }
}

/// The kind of problem described by a [`ReferenceWarning`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ReferenceWarningKind {
    /// The target could not be resolved to any destination.
    Unresolved,
}

/// Accumulates what a cross-reference resolution sweep found, in the two forms
/// the crate needs to report it.
///
/// Both lists describe the same conditions: [`host`](Self::host) is handed back
/// to whoever drove the sweep (and is the crate's public resolution API), while
/// [`doc`](Self::doc) is folded into the document's own
/// [warnings](crate::Document::warnings) so an unresolved reference shows up
/// alongside every other parse-time diagnostic.
#[derive(Default)]
pub(crate) struct ReferenceWarnings<'src> {
    /// The warnings returned from the resolution pass.
    pub(crate) host: Vec<ReferenceWarning>,

    /// The same warnings, anchored to the source they were found in.
    pub(crate) doc: Vec<Warning<'src>>,

    /// Each defining footnote's rendering, **folded from its own subtree**,
    /// as `(footnote index, rendered text)` — the tree's answer to the
    /// question the catalog entry's placeholder template used to answer.
    ///
    /// It rides on this accumulator rather than on a walker of its own for a
    /// specific reason: this struct is already threaded through *exactly* the
    /// traversal that reaches every [`Content`](crate::content::Content),
    /// including the two privately-owned sub-parses a generic
    /// `child_blocks_mut()` walk misses — a Markdown-style blockquote's blocks
    /// and an AsciiDoc table cell's. A parallel walker would have to
    /// rediscover both, and a walker that missed one would silently leave the
    /// affected footnotes rendering from a template while every other footnote
    /// folded. (Measured while scoping this step: a first-cut walker that
    /// omitted the blockquote case reported exactly one unreachable footnote
    /// across the whole suite — small enough to look like a boundary and
    /// mistake for one.)
    ///
    /// **Crossing an owned sub-parse is not automatic**, and must not be:
    /// [`rehome_into`](Self::rehome_into) deliberately leaves this field
    /// behind, because whether these entries belong to the enclosing catalog
    /// depends on the sub-parse. A Markdown-style blockquote's blocks register
    /// their footnotes on the *document's* catalog, so its site carries them
    /// out explicitly; an AsciiDoc table cell keeps a footnote list of its
    /// own, so its site installs them there and carries nothing out. Carrying
    /// a cell's entries outward would not merely waste them — footnote indices
    /// restart per catalog, so a cell's footnote `1` would overwrite the
    /// document's footnote `1`.
    pub(crate) footnote_texts: Vec<(String, String)>,
}

impl<'src> ReferenceWarnings<'src> {
    /// Records a target that `resolver` could not resolve, found within
    /// `source`.
    pub(crate) fn unresolved(&mut self, target: &str, source: Span<'src>) {
        self.host.push(ReferenceWarning {
            target: target.to_string(),
            kind: ReferenceWarningKind::Unresolved,
        });

        self.doc.push(Warning::new(
            source,
            WarningKind::PossibleInvalidReference {
                target: target.to_string(),
            },
        ));
    }

    /// Folds warnings gathered from a privately-owned sub-parse — the blocks of
    /// a Markdown-style blockquote, or of an include-expanded AsciiDoc table
    /// cell — into `dest`.
    ///
    /// Those blocks borrow their own owned source, so their spans cannot be
    /// named in the enclosing document. Each document warning is re-anchored to
    /// `anchor`, the enclosing element's span in the document.
    ///
    /// [`footnote_texts`](Self::footnote_texts) is **not** carried across —
    /// see that field for why the choice belongs to each sub-parse rather than
    /// here. Take them with
    /// [`take_footnote_texts`](Self::take_footnote_texts) first if this
    /// sub-parse shares the enclosing catalog.
    pub(crate) fn rehome_into<'outer>(
        self,
        dest: &mut ReferenceWarnings<'outer>,
        anchor: Span<'outer>,
    ) {
        dest.host.extend(self.host);

        dest.doc.extend(
            self.doc
                .into_iter()
                .map(|warning| Warning::with_origin(anchor, warning.kind, warning.origin)),
        );
    }

    /// Takes the folded footnote renderings gathered so far, leaving the
    /// accumulator's own list empty.
    ///
    /// Used at the two ends of a footnote's journey: an owned sub-parse that
    /// shares the enclosing catalog hands its entries outward with this before
    /// [`rehome_into`](Self::rehome_into), and each resolution pass drains it
    /// to install the entries into the catalog it owns.
    pub(crate) fn take_footnote_texts(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.footnote_texts)
    }
}

/// Describes a single cross-reference that needs to be resolved.
///
/// This carries only information the crate itself knows about the reference. A
/// multi-document host that needs to know which document a reference originates
/// from binds that "from" context when it constructs its [`ReferenceResolver`],
/// rather than receiving it here — keeping this seam free of any host-specific
/// coordinate system.
#[non_exhaustive]
pub struct ResolutionContext<'a> {
    /// The raw, uninterpreted cross-reference target, exactly as written in the
    /// source (e.g. `"section-id"`, a reftext, or `"other-page.adoc#frag"`).
    pub target: &'a str,

    /// Explicit link text supplied in the cross-reference, if any.
    pub provided_text: Option<&'a str>,

    /// The destination the parser derived from the target itself, for a
    /// target that names a document; `None` for a reference to an element
    /// within the current document.
    ///
    /// A resolver that can do better is free to ignore this and return its own
    /// [`ResolvedReference`]; returning `None` leaves this default in place.
    pub derived: Option<&'a DerivedReference>,
}

impl<'a> ResolutionContext<'a> {
    /// Constructs a [`ResolutionContext`] from its parts.
    ///
    /// The crate itself builds these values internally; this constructor exists
    /// so a downstream [`ReferenceResolver`] implementation can build its own
    /// contexts in unit tests despite the type being `#[non_exhaustive]`.
    #[must_use]
    pub fn new(
        target: &'a str,
        provided_text: Option<&'a str>,
        derived: Option<&'a DerivedReference>,
    ) -> Self {
        Self {
            target,
            provided_text,
            derived,
        }
    }
}

/// Resolves cross-reference targets to their destinations.
///
/// Implementations map a [`ResolutionContext`] to a [`ResolvedReference`], or
/// return `None` when the target cannot be resolved (the caller then renders an
/// unresolved-reference fallback and may emit a warning).
pub trait ReferenceResolver {
    /// Resolve a single cross-reference.
    fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference>;
}

/// The default single-document [`ReferenceResolver`], backed by one
/// [`Catalog`].
///
/// It resolves bare IDs and natural cross-references (by reference text) to
/// `#id` fragments. A target that names a document (e.g.
/// `other-page.adoc#frag`) is left unresolved here, so it falls back to the
/// [`DerivedReference`] the parser built from the target's path; only a
/// host-supplied resolver, which can see the other document, can do better.
#[derive(Clone, Copy, Debug)]
pub struct CatalogResolver<'a> {
    catalog: &'a Catalog,
}

impl<'a> CatalogResolver<'a> {
    /// Construct a resolver backed by the given catalog.
    pub fn new(catalog: &'a Catalog) -> Self {
        Self { catalog }
    }
}

impl ReferenceResolver for CatalogResolver<'_> {
    fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
        let target = context.target;

        // A target that names a document already carries its destination.
        if context.derived.is_some() {
            return None;
        }

        // Direct ID match.
        if let Some(entry) = self.catalog.entry(target) {
            return Some(ResolvedReference::from_entry(format!("#{target}"), entry));
        }

        // Natural cross-reference: match on reference text.
        if let Some(id) = self.catalog.resolve_id(target) {
            return self
                .catalog
                .entry(id)
                .map(|entry| ResolvedReference::from_entry(format!("#{id}"), entry));
        }

        None
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::document::RefType;

    #[test]
    fn reference_warning_impl_display() {
        let warning = ReferenceWarning {
            target: "tigers.adoc#_cubs".to_owned(),
            kind: ReferenceWarningKind::Unresolved,
        };

        assert_eq!(
            warning.to_string(),
            "possible invalid reference: tigers.adoc#_cubs"
        );
    }

    fn catalog_with(id: &str, reftext: Option<&str>, ref_type: RefType) -> Catalog {
        let mut catalog = Catalog::new();
        catalog.register_ref(id, reftext, ref_type).unwrap();
        catalog
    }

    #[test]
    fn resolves_by_id() {
        let catalog = catalog_with("later", Some("The Later Section"), RefType::Section);
        let resolver = CatalogResolver::new(&catalog);

        let resolved = resolver
            .resolve(&ResolutionContext {
                target: "later",
                provided_text: None,
                derived: None,
            })
            .unwrap();

        assert_eq!(resolved.href, "#later");
        assert_eq!(resolved.text.as_deref(), Some("The Later Section"));
    }

    #[test]
    fn new_builds_a_resolvable_context() {
        // The `new` constructor is the seam a downstream `ReferenceResolver`
        // uses to build its own contexts, since the type is
        // `#[non_exhaustive]`.
        let catalog = catalog_with("later", Some("The Later Section"), RefType::Section);
        let resolver = CatalogResolver::new(&catalog);

        let context = ResolutionContext::new("later", None, None);
        assert_eq!(context.target, "later");
        assert_eq!(context.provided_text, None);
        assert!(context.derived.is_none());

        let resolved = resolver.resolve(&context).unwrap();
        assert_eq!(resolved.href, "#later");
    }

    #[test]
    fn resolves_by_reftext() {
        let catalog = catalog_with("later", Some("The Later Section"), RefType::Section);
        let resolver = CatalogResolver::new(&catalog);

        let resolved = resolver
            .resolve(&ResolutionContext {
                target: "The Later Section",
                provided_text: None,
                derived: None,
            })
            .unwrap();

        assert_eq!(resolved.href, "#later");
        assert_eq!(resolved.text.as_deref(), Some("The Later Section"));
    }

    #[test]
    fn unresolved_returns_none() {
        let catalog = Catalog::new();
        let resolver = CatalogResolver::new(&catalog);

        assert!(
            resolver
                .resolve(&ResolutionContext {
                    target: "missing",
                    provided_text: None,
                    derived: None,
                })
                .is_none()
        );
    }

    #[test]
    fn path_bearing_target_left_unresolved() {
        let catalog = catalog_with("frag", Some("Fragment"), RefType::Anchor);
        let resolver = CatalogResolver::new(&catalog);

        assert!(
            resolver
                .resolve(&ResolutionContext::new(
                    "other-page.adoc#frag",
                    None,
                    Some(&DerivedReference::new(
                        "other-page.html#frag".to_string(),
                        "other-page.html".to_string(),
                    )),
                ))
                .is_none()
        );
    }

    #[test]
    fn numeric_character_reference_is_not_a_path_separator() {
        let catalog = catalog_with("_cub_tiger", Some("Cub &#8658; Tiger"), RefType::Section);
        let resolver = CatalogResolver::new(&catalog);

        let resolved = resolver
            .resolve(&ResolutionContext {
                target: "Cub &#8658; Tiger",
                provided_text: None,
                derived: None,
            })
            .unwrap();

        assert_eq!(resolved.href, "#_cub_tiger");
        assert_eq!(resolved.text.as_deref(), Some("Cub &#8658; Tiger"));
    }
}
