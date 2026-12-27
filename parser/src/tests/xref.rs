//! Integration tests for cross-reference resolution (issue #461).
//!
//! These exercise the parse/resolution split: parsing records cross-references
//! as deferred, and a later pass resolves them against a complete catalog —
//! including the cross-document (Antora-style) workflow via
//! [`Parser::parse_deferred`] and [`Document::resolve_references`].
//!
//! Expected outputs were verified against Ruby Asciidoctor 2.0.

use std::collections::HashMap;

use crate::{
    Document, Parser,
    blocks::{Block, FindBlocks, SimpleBlock},
    parser::{
        CatalogResolver, HtmlInlineRenderer, ReferenceResolver, ResolutionContext,
        ResolvedReference, XrefSignifier,
    },
};

/// Returns the first `SimpleBlock` found in document order (recursing into
/// nested blocks).
fn first_simple<'a>(doc: &'a Document) -> &'a SimpleBlock<'a> {
    fn walk<'a>(mut blocks: impl Iterator<Item = &'a Block<'a>>) -> Option<&'a SimpleBlock<'a>> {
        blocks.find_map(|block| {
            if let Block::Simple(simple) = block {
                Some(simple)
            } else {
                walk(block.child_blocks())
            }
        })
    }

    walk(doc.child_blocks()).expect("expected at least one simple block")
}

/// Returns the rendered text of the first paragraph in `doc`.
fn first_paragraph(doc: &Document) -> &str {
    first_simple(doc).content().rendered()
}

/// Returns the first `SectionBlock` found in document order (recursing into
/// nested blocks).
fn first_section<'a>(doc: &'a Document) -> &'a crate::blocks::SectionBlock<'a> {
    fn walk<'a>(
        mut blocks: impl Iterator<Item = &'a Block<'a>>,
    ) -> Option<&'a crate::blocks::SectionBlock<'a>> {
        blocks.find_map(|block| {
            if let Block::Section(section) = block {
                Some(section)
            } else {
                walk(block.child_blocks())
            }
        })
    }

    walk(doc.child_blocks()).expect("expected at least one section block")
}

#[test]
fn forward_reference_resolves() {
    let doc = Parser::default().parse("See <<later>>.\n\n[#later]\n== Later\n");
    assert_eq!(first_paragraph(&doc), "See <a href=\"#later\">Later</a>.");
}

#[test]
fn backward_reference_resolves() {
    let doc =
        Parser::default().parse("[#first]\n== First\n\nText.\n\n== Second\n\nBack to <<first>>.\n");

    // The "Back to ..." paragraph lives in the second section.
    let mut paragraphs = vec![];
    fn collect<'a>(blocks: impl Iterator<Item = &'a Block<'a>>, out: &mut Vec<String>) {
        for block in blocks {
            if let Block::Simple(simple) = block {
                out.push(simple.content().rendered().to_string());
            }
            collect(block.child_blocks(), out);
        }
    }
    collect(doc.child_blocks(), &mut paragraphs);

    assert!(
        paragraphs
            .iter()
            .any(|p| p == "Back to <a href=\"#first\">First</a>."),
        "paragraphs were {paragraphs:?}"
    );
}

#[test]
fn reference_with_explicit_text() {
    let doc = Parser::default().parse("<<sec,Custom Label>>\n\n[#sec]\n== Section\n");
    assert_eq!(first_paragraph(&doc), "<a href=\"#sec\">Custom Label</a>");
}

#[test]
fn natural_reference_by_reftext() {
    let doc = Parser::default().parse("See <<The Beginning>>.\n\n== The Beginning\n");
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#_the_beginning\">The Beginning</a>."
    );
}

#[test]
fn block_anchor_reftext_substitutes_attributes() {
    // A `[[id,reftext]]` block anchor may carry attribute references in its
    // reftext. They are resolved before the reftext is registered, so a natural
    // cross reference matches — and renders — the substituted text.
    let doc = Parser::default().parse(concat!(
        ":os: Linux\n",
        "\n",
        "See <<Notes for Linux>>.\n",
        "\n",
        "[[notes,Notes for {os}]]\n",
        "Some notes.\n",
    ));
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#notes\">Notes for Linux</a>."
    );
    assert_eq!(
        doc.catalog().entry("notes").unwrap().reftext.as_deref(),
        Some("Notes for Linux")
    );
}

#[test]
fn block_anchor_reftext_uses_attributes_at_anchor_not_after_body() {
    // The anchor reftext is resolved against the attributes in effect where the
    // anchor appears, not after the block's body is parsed. Here the example
    // block's body redefines `os`, but the reftext must still register with the
    // value at the anchor (`Linux`).
    let doc = Parser::default().parse(concat!(
        ":os: Linux\n",
        "\n",
        "[[notes,Notes for {os}]]\n",
        "====\n",
        ":os: Windows\n",
        "\n",
        "Body.\n",
        "====\n",
        "\n",
        "See <<Notes for Linux>>.\n",
    ));
    assert_eq!(
        doc.catalog().entry("notes").unwrap().reftext.as_deref(),
        Some("Notes for Linux")
    );
    assert_eq!(doc.catalog().resolve_id("Notes for Linux"), Some("notes"));
}

#[test]
fn xref_macro_form_resolves() {
    let doc = Parser::default().parse("See xref:later[].\n\n[#later]\n== Later\n");
    assert_eq!(first_paragraph(&doc), "See <a href=\"#later\">Later</a>.");
}

#[test]
fn footnote_in_heading_does_not_leak_into_xref_text() {
    // A footnote in a section title is still a real, document-order footnote,
    // but its marker must not appear in the reference text of an xref to that
    // heading. (Asciidoctor achieves this only via an explicit-ID-plus-reftext
    // workaround; the crate does it unconditionally. See issue #594.)
    let doc = Parser::default().parse(concat!(
        "See <<sect2>>.\n",
        "\n",
        "== Section 1\n",
        "\n",
        "para.footnote:[first footnote]\n",
        "\n",
        "[#sect2]\n",
        "== Section 2footnote:[second footnote]\n",
        "\n",
        "para.footnote:[third footnote]\n",
    ));

    // The xref link text is the bare title, with no footnote marker.
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#sect2\">Section 2</a>."
    );

    // The heading's footnote is nonetheless registered, numbered in document
    // order (1: first, 2: second/heading, 3: third).
    let footnotes = doc.catalog().footnotes();
    assert_eq!(
        footnotes
            .iter()
            .map(|f| (f.index.as_str(), f.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("1", "first footnote"),
            ("2", "second footnote"),
            ("3", "third footnote"),
        ]
    );
}

#[test]
fn footnote_in_heading_does_not_leak_into_generated_id() {
    // The auto-generated section ID is likewise derived from the footnote-free
    // title, so the footnote's number does not pollute the ID. A natural
    // reference (by the title's reference text) resolves to the clean ID.
    let doc = Parser::default().parse(concat!(
        "See <<Section 2>>.\n",
        "\n",
        "== Section 2footnote:[a note]\n",
    ));

    // Without the footnote-free derivation the ID would absorb the footnote
    // number (e.g. `_section_21`); it is instead the clean `_section_2`.
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#_section_2\">Section 2</a>."
    );
}

#[test]
fn footnote_reaching_a_heading_via_attribute_is_kept_out_of_xref_text() {
    // The footnote enters the title through an attribute reference, so it is
    // not visible in the raw title source. Because markers are annotated
    // during the single title render (not gated on the source text), the
    // footnote is still kept out of the reference text — and remains a
    // real, numbered footnote.
    let doc = Parser::default().parse(concat!(
        ":disclaimer: footnote:[Not legal advice.]\n",
        "\n",
        "See <<Terms>>.\n",
        "\n",
        "== Terms{disclaimer}\n",
    ));

    assert_eq!(first_paragraph(&doc), "See <a href=\"#_terms\">Terms</a>.");

    let footnotes = doc.catalog().footnotes();
    assert_eq!(footnotes.len(), 1);
    assert_eq!(footnotes[0].index, "1");
    assert_eq!(footnotes[0].text, "Not legal advice.");
}

#[test]
fn footnote_and_xref_in_the_same_heading_render_without_sentinels() {
    // A title containing both a footnote and a cross-reference exercises the
    // deferred-template path: the footnote marker's sentinels must be stripped
    // from the deferred template too, so resolving the xref (which rebuilds the
    // rendered text from that template) does not reintroduce them.
    let doc = Parser::default().parse(concat!(
        "== Title footnote:[a note] see <<other>>\n",
        "\n",
        "[#other]\n",
        "== Other\n",
    ));

    let title = first_section(&doc).section_title();

    // No Private-Use-Area marker sentinels survive into the rendered heading.
    assert!(
        !title.contains('\u{E002}') && !title.contains('\u{E003}'),
        "heading still contains marker sentinels: {title:?}"
    );

    // The heading keeps its footnote marker and its resolved cross-reference.
    assert!(title.contains(r#"class="footnote""#), "{title:?}");
    assert!(
        title.contains(r##"<a href="#other">Other</a>"##),
        "{title:?}"
    );

    // The footnote is registered exactly once.
    assert_eq!(doc.catalog().footnotes().len(), 1);
}

#[test]
fn footnote_in_heading_does_not_advance_a_counter_twice() {
    // Deriving the footnote-free reference text from the same single render
    // means a stateful `{counter:…}` in the title advances exactly once: the
    // heading, its reference text, and the following body all agree.
    let doc = Parser::default().parse(concat!(
        "See <<Chapter 1>>.\n",
        "\n",
        "== Chapter {counter:ch}footnote:[a note]\n",
        "\n",
        "Next is {counter:ch}.\n",
    ));

    // The reference text reflects the first (and only) counter value, `1`.
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#_chapter_1\">Chapter 1</a>."
    );

    // The body's counter is `2`, not `3`: the title render did not advance it a
    // second time.
    let mut paragraphs = vec![];
    fn collect<'a>(blocks: impl Iterator<Item = &'a Block<'a>>, out: &mut Vec<String>) {
        for block in blocks {
            if let Block::Simple(simple) = block {
                out.push(simple.content().rendered().to_string());
            }
            collect(block.child_blocks(), out);
        }
    }
    collect(doc.child_blocks(), &mut paragraphs);

    assert!(
        paragraphs.iter().any(|p| p == "Next is 2."),
        "paragraphs were {paragraphs:?}"
    );
}

#[test]
fn unresolved_reference_falls_back_and_warns() {
    // Parse without resolving, then resolve against the document's own catalog
    // (cloned so it does not alias the `&mut doc` borrow).
    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("See <<nope>>.\n");

    // Before resolution, the reference is pending.
    assert!(first_simple(&doc).content().has_unresolved_refs());

    let catalog = doc.catalog().clone();
    let resolver = CatalogResolver::new(&catalog);
    let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].target, "nope");

    // Unresolved references still render a sensible fallback.
    assert_eq!(first_paragraph(&doc), "See <a href=\"#nope\">[nope]</a>.");
}

#[test]
fn xrefstyle_survives_deferred_resolution() {
    // `xrefstyle` formatting is compatible with the two-phase resolve mechanism
    // used for forward (and cross-document) references. The two inputs it needs
    // are resolved at their natural points: the effective *style* is a property
    // of the reference site, captured during parsing (alongside
    // `provided_text`, `window`, and `roles`), while the target's
    // *signifier and number* live in the catalog and are read only when
    // references are resolved (alongside the target's `reftext`). So a
    // forward reference is an unresolved fallback until resolution, then
    // picks up its full styled text — the same lifecycle as a plain
    // reference.
    let src = ":sectnums:\n:xrefstyle: full\n\nSee <<install>>.\n\n\
              == One\n\n== Two\n\n=== Two-A\n\n=== Two-B\n\n\
              [#install]\n=== Installation\n";

    // Parse without resolving: the target section is parsed *after* the
    // reference, so it is still pending and renders the unresolved fallback.
    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred(src);
    assert!(first_simple(&doc).content().has_unresolved_refs());
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#install\">[install]</a>."
    );

    // Resolving against the now-complete catalog applies the full style,
    // drawing the signifier and number from the catalog entry registered
    // for the target.
    let catalog = doc.catalog().clone();
    let resolver = CatalogResolver::new(&catalog);
    let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());
    assert!(warnings.is_empty());
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#install\">Section 2.3, &#8220;Installation&#8221;</a>.",
    );
}

#[test]
fn host_resolver_can_attach_signifier() {
    // A host resolver that builds its `href`/`text` from scratch (rather than
    // from a catalog `RefEntry`) can still opt a target into `full`/`short`
    // formatting by attaching a signifier with `with_signifier`. The style
    // still comes from the referencing document.
    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred(":xrefstyle: full\n\nSee <<install>>.\n");

    let resolver = CrossDocResolver {
        index: HashMap::from([(
            "install".to_string(),
            ResolvedReference::new(
                "guide.html#install".to_string(),
                Some("Installation".to_string()),
            )
            .with_signifier(XrefSignifier::new("Section 2.3".to_string(), false)),
        )]),
    };

    let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());
    assert!(warnings.is_empty());
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"guide.html#install\">Section 2.3, &#8220;Installation&#8221;</a>.",
    );
}

#[test]
fn reference_to_this_document_by_name_resolves_within_it() {
    // A target that names the document being parsed is a reference *into* this
    // document after all, so its fragment resolves against this document's own
    // catalog — even though the target was written in inter-document form.
    let mut parser = Parser::default().with_primary_file_name("guide.adoc");
    let mut doc =
        parser.parse_deferred("See <<guide.adoc#install>>.\n\n[#install]\n== Installation\n");

    // The fragment names a section parsed after the reference, so it is pending
    // until resolution, exactly like a plain forward reference.
    assert!(first_simple(&doc).content().has_unresolved_refs());

    let catalog = doc.catalog().clone();
    let resolver = CatalogResolver::new(&catalog);
    let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

    assert!(warnings.is_empty());

    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#install\">Installation</a>."
    );
}

#[test]
fn reference_to_this_document_by_explicit_docname_attribute_resolves_within_it() {
    // Same as above, but the current document is identified by an
    // explicitly-set `docname` attribute rather than a primary file name.
    // Asciidoctor treats `doc.attributes['docname']` as the single source
    // of truth for the self-reference match, so an API-provided `docname`
    // must be honored too.
    let mut parser = Parser::default().with_intrinsic_attribute(
        "docname",
        "guide",
        crate::parser::ModificationContext::ApiOnly,
    );
    let mut doc =
        parser.parse_deferred("See <<guide.adoc#install>>.\n\n[#install]\n== Installation\n");

    assert!(first_simple(&doc).content().has_unresolved_refs());

    let catalog = doc.catalog().clone();
    let resolver = CatalogResolver::new(&catalog);
    let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

    assert!(warnings.is_empty());

    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"#install\">Installation</a>."
    );
}

#[test]
fn reference_to_document_title_resolves_to_its_title() {
    // A document title carrying an explicit ID is registered in the catalog
    // under that ID (mirroring Asciidoctor, which registers the document itself
    // under its ID). A cross-reference to it therefore renders the title's text
    // rather than the bracketed `[id]` fallback — matching the behavior of a
    // cross-reference to an ordinary section.
    let doc = Parser::default()
        .parse("[#manual]\n= Reference Manual\n:xrefstyle: full\n\nThis is the <<manual>>.\n");

    assert_eq!(
        first_paragraph(&doc),
        "This is the <a href=\"#manual\">Reference Manual</a>."
    );
}

#[test]
fn natural_reference_to_document_title_resolves() {
    // The document title's reference text (its title) also feeds the reverse
    // lookup, so a natural cross-reference by that text resolves to the same
    // destination.
    let doc = Parser::default()
        .parse("[#manual]\n= Reference Manual\n\nThis is the <<Reference Manual>>.\n");

    assert_eq!(
        first_paragraph(&doc),
        "This is the <a href=\"#manual\">Reference Manual</a>."
    );
}

#[test]
fn explicit_reftext_wins_for_document_title_reference() {
    // An explicit `reftext` attribute on the document takes precedence over the
    // title as the cross-reference text, mirroring a whole-document
    // self-reference.
    let doc = Parser::default()
        .parse("[#manual,reftext=The Manual]\n= Reference Manual\n\nThis is the <<manual>>.\n");

    assert_eq!(
        first_paragraph(&doc),
        "This is the <a href=\"#manual\">The Manual</a>."
    );
}

#[test]
fn reference_to_document_title_with_bracket_anchor_resolves() {
    // A document title whose ID comes from a `[[id]]` block anchor (rather than
    // the `[#id]` shorthand) is registered the same way, so a cross-reference
    // to it renders the title text.
    let doc =
        Parser::default().parse("[[manual]]\n= Reference Manual\n\nThis is the <<manual>>.\n");

    assert_eq!(
        first_paragraph(&doc),
        "This is the <a href=\"#manual\">Reference Manual</a>."
    );
}

#[test]
fn reference_to_document_title_uses_bracket_anchor_reftext() {
    // The reference text of a `[[id,reftext]]` block anchor on the document
    // title is used as the cross-reference text, taking precedence over the
    // title just as an explicit `reftext` attribute does.
    let doc = Parser::default()
        .parse("[[manual,The Manual]]\n= Reference Manual\n\nThis is the <<manual>>.\n");

    assert_eq!(
        first_paragraph(&doc),
        "This is the <a href=\"#manual\">The Manual</a>."
    );
}

#[test]
fn host_resolver_can_override_a_derived_destination() {
    // The destination the parser derives for a target that names a document is
    // only a default: it is offered to the resolver (as
    // `ResolutionContext::derived`) rather than imposed, so a host that
    // resolves targets across a corpus can answer with its own.
    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("See <<tigers#about,About Tigers>>.\n");

    // Until a resolver has run, the derived destination is what renders.
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"tigers.html#about\">About Tigers</a>."
    );

    let resolver = DerivedRewritingResolver;
    let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

    assert!(warnings.is_empty());

    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"/en/tigers.html#about\">About Tigers</a>."
    );
}

#[test]
fn derived_destination_stands_when_the_resolver_declines() {
    // A resolver that returns `None` for a target that names another document
    // leaves the derived destination in place, and — unlike a target it could
    // not resolve — that is not reported as an unresolved reference.
    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("See <<tigers#about>> and <<nope>>.\n");

    let catalog = doc.catalog().clone();
    let resolver = CatalogResolver::new(&catalog);
    let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].target, "nope");

    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"tigers.html#about\">tigers.html</a> and <a href=\"#nope\">[nope]</a>."
    );
}

#[test]
fn escaped_reference_is_not_a_cross_reference() {
    // A backslash-escaped shorthand is emitted literally and is not deferred.
    let doc = Parser::default().parse("See \\<<later>>.\n\n[#later]\n== Later\n");
    assert!(!first_simple(&doc).content().has_unresolved_refs());
    assert_eq!(first_paragraph(&doc), "See &lt;&lt;later&gt;&gt;.");
}

/// A resolver backed by a combined, cross-document index — the shape a host
/// such as Antora would supply. The crate itself never merges catalogs.
struct CrossDocResolver {
    index: HashMap<String, ResolvedReference>,
}

impl ReferenceResolver for CrossDocResolver {
    fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
        self.index.get(context.target).cloned()
    }
}

#[test]
fn cross_document_resolution() {
    let mut parser = Parser::default();

    // Two documents parsed independently; references left unresolved.
    let mut doc_a = parser.parse_deferred("See <<b-topic>> for details.\n");
    let doc_b = parser.parse_deferred("[#b-topic]\n== B Topic\n\nContent.\n");

    // The host builds a combined index from each document's catalog, assigning
    // its own cross-document hrefs. Building each entry with `from_entry`
    // carries the target's reftext and signifier, so cross-document
    // `xrefstyle` formatting keeps working (see
    // `xrefstyle_carries_across_documents`).
    let mut index = HashMap::new();
    if let Some(entry) = doc_b.catalog().entry("b-topic") {
        index.insert(
            entry.id.clone(),
            ResolvedReference::from_entry("doc-b.html#b-topic".to_string(), entry),
        );
    }

    let resolver = CrossDocResolver { index };

    // Document A still has the pending reference until we resolve it.
    assert!(first_simple(&doc_a).content().has_unresolved_refs());

    let warnings = doc_a.resolve_references(&resolver, &HtmlInlineRenderer::new());
    assert!(warnings.is_empty());

    assert_eq!(
        first_paragraph(&doc_a),
        "See <a href=\"doc-b.html#b-topic\">B Topic</a> for details."
    );
    assert!(!first_simple(&doc_a).content().has_unresolved_refs());
}

#[test]
fn xrefstyle_carries_across_documents() {
    // Cross-document `xrefstyle` formatting works when the host resolver
    // carries the target's signifier. The two inputs come from different
    // documents: the *style* (`full`) is a property of the referencing
    // document (doc A), while the *signifier and number* ("Section 2.3")
    // are computed in the target document (doc B) and travel on its catalog
    // entry. A host that builds its result with
    // `ResolvedReference::from_entry` carries the signifier through
    // automatically.
    let mut parser = Parser::default();

    let mut doc_a = parser.parse_deferred(":xrefstyle: full\n\nSee <<install>>.\n");
    let doc_b = parser.parse_deferred(
        ":sectnums:\n\n== One\n\n== Two\n\n=== Two-A\n\n=== Two-B\n\n[#install]\n=== Installation\n",
    );

    let mut index = HashMap::new();
    if let Some(entry) = doc_b.catalog().entry("install") {
        index.insert(
            "install".to_string(),
            ResolvedReference::from_entry("doc-b.html#install".to_string(), entry),
        );
    }
    let resolver = CrossDocResolver { index };

    let warnings = doc_a.resolve_references(&resolver, &HtmlInlineRenderer::new());
    assert!(warnings.is_empty());
    assert_eq!(
        first_paragraph(&doc_a),
        "See <a href=\"doc-b.html#install\">Section 2.3, &#8220;Installation&#8221;</a>.",
    );
}

#[test]
fn resolution_is_repeatable() {
    // Resolving twice against different resolvers yields the second result —
    // resolution is non-destructive.
    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("See <<topic>>.\n");

    let first = CrossDocResolver {
        index: HashMap::from([(
            "topic".to_string(),
            ResolvedReference::new("first.html#topic".to_string(), Some("First".to_string())),
        )]),
    };
    doc.resolve_references(&first, &HtmlInlineRenderer::new());
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"first.html#topic\">First</a>."
    );

    let second = CrossDocResolver {
        index: HashMap::from([(
            "topic".to_string(),
            ResolvedReference::new("second.html#topic".to_string(), Some("Second".to_string())),
        )]),
    };
    doc.resolve_references(&second, &HtmlInlineRenderer::new());
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"second.html#topic\">Second</a>."
    );
}

#[test]
fn re_resolution_is_a_full_independent_sweep() {
    // Each call re-resolves every reference against the given resolver. A
    // resolver that no longer knows a target re-reports it as unresolved and
    // reverts the rendering to the fallback, even though an earlier pass had
    // resolved it.
    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("See <<topic>>.\n");

    let knows_topic = CrossDocResolver {
        index: HashMap::from([(
            "topic".to_string(),
            ResolvedReference::new("first.html#topic".to_string(), Some("Topic".to_string())),
        )]),
    };
    let warnings = doc.resolve_references(&knows_topic, &HtmlInlineRenderer::new());
    assert!(warnings.is_empty());
    assert_eq!(
        first_paragraph(&doc),
        "See <a href=\"first.html#topic\">Topic</a>."
    );

    // A second pass with an empty resolver re-reports the target and reverts to
    // the unresolved fallback.
    let knows_nothing = CrossDocResolver {
        index: HashMap::new(),
    };
    let warnings = doc.resolve_references(&knows_nothing, &HtmlInlineRenderer::new());
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].target, "topic");
    assert_eq!(first_paragraph(&doc), "See <a href=\"#topic\">[topic]</a>.");
}

#[test]
fn footnote_cross_references_resolve_via_host_resolver() {
    // Cross-references inside a footnote are resolved through a host-supplied
    // resolver too (the multi-document path), and an unresolved one falls back
    // and is reported.
    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("Text.footnote:[See <<topic>> and <<missing>>.]\n");

    let resolver = CrossDocResolver {
        index: HashMap::from([(
            "topic".to_string(),
            ResolvedReference::new("other.html#topic".to_string(), Some("Topic".to_string())),
        )]),
    };
    let warnings = doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

    assert_eq!(
        doc.catalog().footnotes()[0].text,
        r##"See <a href="other.html#topic">Topic</a> and <a href="#missing">[missing]</a>."##
    );
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].target, "missing");
}

#[test]
fn footnote_debug_includes_deferred_cross_references() {
    let doc = Parser::default().parse("Text.footnote:[See <<sec>>.]\n\n[#sec]\n== Section\n");
    let footnote = &doc.catalog().footnotes()[0];
    let debug = format!("{footnote:?}");
    assert!(debug.contains("deferred"), "debug was: {debug}");
}

#[test]
fn xref_macro_honors_role_and_non_blank_window() {
    // A `role` attribute becomes a class, and a non-`_blank` window is emitted
    // as `target` without the automatic `rel="noopener"`.
    let doc = Parser::default().parse("xref:sec[Go,role=hint,window=_top]\n\n[#sec]\n== Section\n");

    assert_eq!(
        first_paragraph(&doc),
        r##"<a href="#sec" class="hint" target="_top">Go</a>"##
    );
}

#[test]
fn xrefstyle_value_interpretation() {
    // Whether `xrefstyle` is *set* matters, not just its value. An appendix
    // title is emphasized under any set style (its title is italicized rather
    // than shown verbatim), but when `xrefstyle` is unset the target's reftext
    // is used verbatim — no emphasis. This mirrors Ruby Asciidoctor, whose
    // default `xrefstyle` is nil (not `basic`).
    let with_xrefstyle = |header: &str| {
        Parser::default().parse(&format!(
            "{header}See <<data>>.\n\n[appendix]\n[#data]\n== Data\n"
        ))
    };

    // Unset: reftext verbatim, no emphasis.
    assert_eq!(
        first_paragraph(&with_xrefstyle("")),
        r##"See <a href="#data">Data</a>."##
    );

    // Explicit `basic`: the appendix title is emphasized.
    assert_eq!(
        first_paragraph(&with_xrefstyle(":xrefstyle: basic\n\n")),
        r##"See <a href="#data"><em>Data</em></a>."##
    );

    // Set but empty (`:xrefstyle:`) and any unrecognized value both behave as
    // `basic`.
    assert_eq!(
        first_paragraph(&with_xrefstyle(":xrefstyle:\n\n")),
        r##"See <a href="#data"><em>Data</em></a>."##
    );
    assert_eq!(
        first_paragraph(&with_xrefstyle(":xrefstyle: bogus\n\n")),
        r##"See <a href="#data"><em>Data</em></a>."##
    );
}

#[test]
fn xref_escapes_author_supplied_window_and_role() {
    // Author-supplied `window` and `role` values are escaped before they are
    // interpolated into HTML attributes, so a stray quote cannot break out of
    // the attribute and inject additional markup.
    let doc = Parser::default().parse(
        "xref:sec[Go,role=\"a\\\"b\",window=\"_top\\\" onclick=\\\"evil()\"]\n\n[#sec]\n== Section\n",
    );

    let rendered = first_paragraph(&doc);
    assert!(
        !rendered.contains("onclick=\"evil"),
        "attribute injection was not escaped: {rendered}"
    );
    assert!(
        rendered.contains("&quot;"),
        "expected escaped quotes in: {rendered}"
    );
}

/// A resolver that rewrites the destination the parser derived for a target
/// naming another document, the way a host with its own site layout would.
struct DerivedRewritingResolver;

impl ReferenceResolver for DerivedRewritingResolver {
    fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
        let derived = context.derived?;

        Some(ResolvedReference::new(
            format!("/en/{href}", href = derived.href),
            Some(derived.text.clone()),
        ))
    }
}

/// Issue #772: an unresolved cross-reference is reported on the document
/// alongside every other parse-time warning, not only through the resolution
/// pass's own return value.
mod unresolved_reference_warnings {
    use crate::{
        Parser,
        parser::SafeMode,
        tests::prelude::{inline_file_handler::InlineFileHandler, *},
    };

    #[test]
    fn reported_against_the_referencing_block() {
        let doc = Parser::default().parse("== Section\n\nSee <<nope>>.\n");

        let warnings: Vec<_> = doc.warnings().collect();
        assert_eq!(warnings.len(), 1);

        assert_eq!(
            warnings[0].kind,
            WarningKind::PossibleInvalidReference {
                target: "nope".to_string()
            }
        );

        assert_eq!(warnings[0].location.line(), 3);
    }

    #[test]
    fn sorted_into_source_order_across_categories() {
        // An unresolved-reference warning is folded into the document's warning
        // list *after* parsing (by the reference-resolution sweep), yet
        // `warnings()` is source-ordered: the reference on line 1 must precede
        // the dangling block-attribute-list warning raised on a later line,
        // rather than trailing it because of when it was recorded.
        let doc = Parser::default().parse("See <<nope>>.\n\n== Section\n\n[foo]\n");

        let warnings: Vec<_> = doc.warnings().collect();
        assert_eq!(warnings.len(), 2);

        assert_eq!(
            warnings[0].kind,
            WarningKind::PossibleInvalidReference {
                target: "nope".to_string()
            }
        );
        assert_eq!(warnings[0].location.line(), 1);

        assert_eq!(
            warnings[1].kind,
            WarningKind::MissingBlockAfterTitleOrAttributeList
        );
        assert_eq!(warnings[1].location.line(), 5);
    }

    #[test]
    fn reported_for_a_reference_inside_a_footnote() {
        // A footnote's text is lifted out of the block it was written in, but
        // the footnote records the location of its defining occurrence,
        // so the warning is anchored at that content rather than at the
        // whole document.
        let doc = Parser::default().parse("Intro.\n\nText.footnote:[See <<nope>>.]\n");

        let warnings: Vec<_> = doc.warnings().collect();
        assert_eq!(warnings.len(), 1);

        assert_eq!(
            warnings[0].kind,
            WarningKind::PossibleInvalidReference {
                target: "nope".to_string()
            }
        );

        assert_eq!(warnings[0].location.line(), 3);
    }

    #[test]
    fn reported_once_for_a_reference_inside_a_title_footnote() {
        // The title pass resolves a title's footnote references along with
        // the rest of the title, but only the footnote pass reports them:
        // Asciidoctor logs `possible invalid reference: nope` once for each
        // of these.
        for source in [
            "Intro.\n\n== Sec footnote:[See <<nope>>.]\n\nBody.\n",
            "Intro.\n\n.Block footnote:[See <<nope>>.]\nBody.\n",
        ] {
            let doc = Parser::default().parse(source);

            let warnings: Vec<_> = doc.warnings().collect();
            assert_eq!(warnings.len(), 1, "{source:?}");

            assert_eq!(
                warnings[0].kind,
                WarningKind::PossibleInvalidReference {
                    target: "nope".to_string()
                }
            );

            assert_eq!(warnings[0].location.line(), 3);
        }
    }

    #[test]
    fn distinguishes_two_footnotes_by_location() {
        // The whole point of #804: two unresolved references in two different
        // footnotes must be distinguishable by location, so a host can point
        // the author at the offending footnote.
        let doc = Parser::default()
            .parse("First.footnote:[See <<nope-a>>.]\n\nSecond.footnote:[See <<nope-b>>.]\n");

        let mut warnings: Vec<_> = doc.warnings().collect();
        warnings.sort_by_key(|w| w.location.line());
        assert_eq!(warnings.len(), 2);

        assert_eq!(
            warnings[0].kind,
            WarningKind::PossibleInvalidReference {
                target: "nope-a".to_string()
            }
        );
        assert_eq!(warnings[0].location.line(), 1);

        assert_eq!(
            warnings[1].kind,
            WarningKind::PossibleInvalidReference {
                target: "nope-b".to_string()
            }
        );
        assert_eq!(warnings[1].location.line(), 3);
    }

    #[test]
    fn reported_for_a_reference_inside_a_footnote_in_a_markdown_blockquote() {
        // A footnote defined inside a Markdown-style blockquote indexes the
        // quote's owned, `>`-stripped body, which is not contiguous in the
        // document source, so no precise location is recorded and the warning
        // falls back to the whole-document span rather than a misleading one.
        //
        // The footnote sits on a later line of the quote's owned body (offset >
        // 0 there); were that owned offset stored and applied to the
        // document source it would resolve to some unrelated line, so
        // asserting the fallback line 1 guards the owned-sub-source
        // guard specifically.
        let doc =
            Parser::default().parse("Intro.\n\n> Line one.\n>\n> Text.footnote:[See <<nope>>.]\n");

        let warnings: Vec<_> = doc.warnings().collect();
        assert_eq!(warnings.len(), 1);

        assert_eq!(
            warnings[0].kind,
            WarningKind::PossibleInvalidReference {
                target: "nope".to_string()
            }
        );

        // The fallback anchor is the whole document, which begins at line 1.
        assert_eq!(warnings[0].location.line(), 1);
    }

    #[test]
    fn reported_for_a_reference_inside_a_markdown_blockquote() {
        // A Markdown-style blockquote's blocks borrow the block's own owned
        // source, so the warning is re-anchored to the blockquote in the
        // document.
        let doc = Parser::default().parse("Intro.\n\n> See <<nope>>.\n");

        let warnings: Vec<_> = doc.warnings().collect();
        assert_eq!(warnings.len(), 1);

        assert_eq!(
            warnings[0].kind,
            WarningKind::PossibleInvalidReference {
                target: "nope".to_string()
            }
        );

        assert_eq!(warnings[0].location.line(), 3);
    }

    #[test]
    fn reported_for_a_reference_inside_an_include_expanded_table_cell() {
        // An include-expanded AsciiDoc table cell is parsed from its own owned
        // source, so the warning is re-anchored to the cell in the document.
        let handler = InlineFileHandler::from_pairs([("frag.adoc", "See <<nope>>.")]);

        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse("|===\na|include::frag.adoc[]\n|===");

        let warnings: Vec<_> = doc.warnings().collect();
        assert_eq!(warnings.len(), 1);

        assert_eq!(
            warnings[0].kind,
            WarningKind::PossibleInvalidReference {
                target: "nope".to_string()
            }
        );

        assert_eq!(warnings[0].location.line(), 2);
    }
}

/// Issue #808: an inter-document cross reference whose target names a file that
/// was included into this document collapses to a same-document reference — but
/// only when the file was included in full.
mod included_file_collapses_to_internal_anchor {
    use super::first_paragraph;
    use crate::{Parser, parser::SafeMode, tests::prelude::inline_file_handler::InlineFileHandler};

    /// `other-chapters.adoc`, defining the `ch2` section. It carries a `ch2`
    /// tagged region (so a partial include can select a portion of it) and a
    /// separate `ch2-noid` region (for the fully-and-partially-included case).
    const OTHER_CHAPTERS: &str = "[#ch2]\n== Chapter 2\n\n// tag::ch2[]\nThe second chapter.\n// end::ch2[]\n\n// tag::ch2-noid[]\nAn extra note.\n// end::ch2-noid[]\n";

    fn parse_book(body: &str) -> crate::Document {
        let handler = InlineFileHandler::from_pairs([("other-chapters.adoc", OTHER_CHAPTERS)]);
        let source = format!("= Book Title\n:doctype: book\n\n{body}");
        Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse(&source)
    }

    #[test]
    fn full_include_collapses_reference_with_fragment() {
        // The whole file is included, so `ch2` is now an anchor in this
        // document: `<<other-chapters.adoc#ch2>>` resolves to `#ch2`.
        let doc = parse_book(
            "Read <<other-chapters.adoc#ch2>> next!\n\ninclude::other-chapters.adoc[]\n",
        );

        assert!(doc.catalog().was_included("other-chapters"));
        assert!(doc.catalog().include_is_full("other-chapters"));

        assert_eq!(
            first_paragraph(&doc),
            r##"Read <a href="#ch2">Chapter 2</a> next!"##
        );
    }

    #[test]
    fn full_include_via_double_star_tag_collapses_reference() {
        // `tags=**` selects the entire file, so the include is full.
        let doc = parse_book(
            "Read <<other-chapters.adoc#ch2>> next!\n\ninclude::other-chapters.adoc[tags=**]\n",
        );

        assert!(doc.catalog().include_is_full("other-chapters"));

        assert_eq!(
            first_paragraph(&doc),
            r##"Read <a href="#ch2">Chapter 2</a> next!"##
        );
    }

    #[test]
    fn partial_include_does_not_collapse_reference() {
        // Only the `ch2` region is included, so the reference may point at an
        // anchor that never made it across: it stays an inter-document
        // reference and keeps its derived output path.
        let doc = parse_book(
            "Read <<other-chapters.adoc#ch2,the next chapter>> next!\n\ninclude::other-chapters.adoc[tags=ch2]\n",
        );

        assert!(doc.catalog().was_included("other-chapters"));
        assert!(!doc.catalog().include_is_full("other-chapters"));

        assert_eq!(
            first_paragraph(&doc),
            r#"Read <a href="other-chapters.html#ch2">the next chapter</a> next!"#
        );
    }

    #[test]
    fn full_and_partial_includes_collapse_reference() {
        // The file is included once in full and once partially; the full
        // include wins, so the reference collapses.
        let doc = parse_book(
            "Read <<other-chapters.adoc#ch2,the next chapter>> next!\n\ninclude::other-chapters.adoc[]\n\ninclude::other-chapters.adoc[tags=ch2-noid]\n",
        );

        assert!(doc.catalog().include_is_full("other-chapters"));

        assert_eq!(
            first_paragraph(&doc),
            r##"Read <a href="#ch2">the next chapter</a> next!"##
        );
    }

    #[test]
    fn include_outside_base_directory_still_registers_and_collapses() {
        // A file included from outside the base directory registers under its
        // path relative to that directory (`../section-a`), and an
        // inter-document reference to it collapses just the same.
        let handler =
            InlineFileHandler::from_pairs([("../section-a.adoc", "[#section-a]\n== Section A\n")]);
        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse("= Document Title\n\nSee <<../section-a.adoc#section-a>>.\n\ninclude::../section-a.adoc[]\n");

        assert!(doc.catalog().was_included("../section-a"));
        assert!(doc.catalog().include_is_full("../section-a"));

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#section-a">Section A</a>."##
        );
    }

    #[test]
    fn a_reference_to_a_file_that_was_not_included_is_unaffected() {
        // With no include of `other-chapters.adoc`, the reference keeps its
        // inter-document output path.
        let doc = parse_book("Read <<other-chapters.adoc#ch2,the next chapter>> next!\n");

        assert!(!doc.catalog().was_included("other-chapters"));

        assert_eq!(
            first_paragraph(&doc),
            r#"Read <a href="other-chapters.html#ch2">the next chapter</a> next!"#
        );
    }

    #[test]
    fn a_nested_include_registers_relative_to_the_root_document() {
        // The root document includes `part1/chapters.adoc`, which itself
        // includes `intro.adoc` — a target relative to *that* file, i.e.
        // `part1/intro.adoc` on disk. It registers under that path, so a
        // reference to `part1/intro.adoc` collapses to an internal anchor and
        // one to a root-level `intro.adoc`, a different file, does not
        // (issue #1876).
        let handler = InlineFileHandler::from_pairs([
            (
                "part1/chapters.adoc",
                "== Chapters\n\ninclude::intro.adoc[]\n",
            ),
            ("intro.adoc", "[#nested-intro]\n== Nested Intro\n"),
        ]);

        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse("See <<intro.adoc#other,root>>, <<part1/intro.adoc#nested-intro,nested>>, and <<part1/intro.adoc#,top>>.\n\ninclude::part1/chapters.adoc[]\n");

        assert!(doc.catalog().include_is_full("part1/chapters"));
        assert!(doc.catalog().include_is_full("part1/intro"));
        assert!(!doc.catalog().was_included("intro"));

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="intro.html#other">root</a>, <a href="#nested-intro">nested</a>, and <a href="#">top</a>."##
        );
    }

    #[test]
    fn a_partial_nested_include_does_not_collapse_reference() {
        let handler = InlineFileHandler::from_pairs([
            ("mid.adoc", "include::part.adoc[lines=1]\n"),
            ("part.adoc", "[[sec]]part\n\nmore\n"),
        ]);

        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse("<<part.adoc#sec,sec>>\n\ninclude::mid.adoc[]\n");

        assert!(doc.catalog().was_included("part"));
        assert!(!doc.catalog().include_is_full("part"));

        assert_eq!(first_paragraph(&doc), r#"<a href="part.html#sec">sec</a>"#);
    }

    #[test]
    fn an_include_registers_under_its_normalized_path() {
        // As in Asciidoctor, the path is normalized, but that of the reference
        // is not.
        let handler = InlineFileHandler::from_pairs([("./part.adoc", "[[sec]]part\n")]);

        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse("<<part.adoc#sec,a>> <<./part.adoc#sec,b>>\n\ninclude::./part.adoc[]\n");

        assert_eq!(
            first_paragraph(&doc),
            r##"<a href="#sec">a</a> <a href="./part.html#sec">b</a>"##
        );
    }

    #[test]
    fn a_nested_include_through_a_table_cell_registers_and_collapses() {
        // The second include can be in a cell of the included file, or the
        // first one in a cell of the root document (issue #1876).
        for (main, mid) in [
            (
                "include::sub/mid.adoc[]",
                "|===\na|include::part.adoc[]\n|===",
            ),
            (
                "|===\na|include::sub/mid.adoc[]\n|===",
                "include::part.adoc[]",
            ),
        ] {
            let handler = InlineFileHandler::from_pairs([
                ("sub/mid.adoc", mid),
                ("part.adoc", "[[sec]]part\n"),
            ]);

            let doc = Parser::default()
                .with_safe_mode(SafeMode::Server)
                .with_include_file_handler(handler)
                .parse(&format!(
                    "{main}\n\n<<sub/part.adoc#sec,nested>> <<part.adoc#sec,root>>\n"
                ));

            assert!(doc.catalog().include_is_full("sub/part"));
            assert!(!doc.catalog().was_included("part"));

            crate::tests::assert_dom::assert_xpath(
                &doc,
                r##"//a[@href="#sec"][text()="nested"]"##,
                1,
            );
            crate::tests::assert_dom::assert_xpath(
                &doc,
                r#"//a[@href="part.html#sec"][text()="root"]"#,
                1,
            );
        }
    }

    #[test]
    fn an_include_inside_a_table_cell_registers_and_collapses() {
        // An AsciiDoc table cell shares the enclosing document's catalog, so a
        // file the cell includes in full registers on the document's include
        // registry (as in Asciidoctor, where the cell's nested document shares
        // the parent's `catalog[:includes]`) and an inter-document reference in
        // that cell collapses to an internal anchor.
        let handler =
            InlineFileHandler::from_pairs([("chapter.adoc", "[#target]\n== Chapter\n\nBody.\n")]);

        let doc = Parser::default()
            .with_safe_mode(SafeMode::Server)
            .with_include_file_handler(handler)
            .parse("|===\na|See xref:chapter.adoc#target[].\n\ninclude::chapter.adoc[]\n|===\n");

        assert!(doc.catalog().include_is_full("chapter"));

        // The cell's blocks live in the cell's own owned sub-document, so the
        // rendered link is asserted through the converted output.
        crate::tests::assert_dom::assert_xpath(&doc, r##"//a[@href="#target"]"##, 1);
        crate::tests::assert_dom::assert_xpath(
            &doc,
            r##"//a[@href="#target"][text()="Chapter"]"##,
            1,
        );
    }
}

/// Cross-references embedded in section headings and block titles resolve to
/// the target's reference text via the document-order title resolution pass
/// (issue #770). These exercise the pass across the block types that carry a
/// title, plus the corners of how a title maps (or does not map) to a
/// referenceable target.
mod xrefs_in_titles {
    use super::DerivedRewritingResolver;
    use crate::{
        Parser,
        blocks::{FindBlocks, IsBlock},
        parser::{CatalogResolver, HtmlInlineRenderer},
    };

    /// Collects `(context, title)` for every titled block in the document, in
    /// document order.
    fn titled_blocks(doc: &crate::Document) -> Vec<(String, String)> {
        fn walk(block: &crate::blocks::Block<'_>, out: &mut Vec<(String, String)>) {
            if let Some(title) = block.title() {
                out.push((block.raw_context().to_string(), title.to_string()));
            }
            for child in block.child_blocks() {
                walk(child, out);
            }
        }

        let mut out = vec![];
        for block in doc.child_blocks() {
            walk(block, &mut out);
        }
        out
    }

    #[test]
    fn resolves_xref_in_title_of_every_titled_block_type() {
        // One document exercising an xref title on each block type that can
        // carry a `.Title`: paragraph, image (media), list, listing (raw
        // delimited), example (compound delimited), admonition, quote, table,
        // and thematic break. Every title resolves to the target section's
        // reference text.
        // The final paragraph's title has no cross-reference; it must pass
        // through the resolution pass untouched.
        let doc = Parser::default().parse(
            ".<<goal>>\npara\n\n\
             .<<goal>>\nimage::a.png[]\n\n\
             .<<goal>>\n* item\n\n\
             .<<goal>>\n----\ncode\n----\n\n\
             .<<goal>>\n====\nexample\n====\n\n\
             .<<goal>>\nNOTE: note\n\n\
             .<<goal>>\n[quote]\nquoted\n\n\
             .<<goal>>\n|===\n|cell\n|===\n\n\
             .<<goal>>\n'''\n\n\
             .Plain title\nplain para\n\n\
             [#goal]\n== Goal",
        );

        let mut titles = titled_blocks(&doc);

        // The xref-free title is untouched by the pass; the remaining titles
        // all resolve.
        let plain_position = titles
            .iter()
            .position(|(_, title)| title == "Plain title")
            .expect("expected the xref-free title to be present and untouched");
        titles.remove(plain_position);

        let resolved = r##"<a href="#goal">Goal</a>"##;

        let expected_contexts = [
            "paragraph",
            "image",
            "list",
            "listing",
            "example",
            "admonition",
            "quote",
            "thematic_break",
        ];

        // The table's context is checked separately below; contexts here are
        // asserted as a set because the exact list is not the point — each
        // titled block resolving its title is.
        assert_eq!(titles.len(), 9, "titles were: {titles:?}");

        for (context, title) in &titles {
            assert_eq!(
                title, resolved,
                "block with context {context} did not resolve its title"
            );
        }

        for context in expected_contexts {
            assert!(
                titles.iter().any(|(c, _)| c == context),
                "no titled block with context {context}; titles were: {titles:?}"
            );
        }

        assert!(
            titles.iter().any(|(c, _)| c == "table"),
            "no titled table; titles were: {titles:?}"
        );
    }

    #[test]
    fn section_with_explicit_reftext_still_resolves_its_own_title_xref() {
        // Section `a` carries an explicit `reftext`, so a reference *to* it
        // renders that reftext — not its (xref-bearing) title. The xref inside
        // `a`'s own title still resolves normally.
        let doc = Parser::default()
            .parse("[reftext=Custom Text]\n[#a]\n== A <<b>>\n\n[#b]\n== B\n\npara with <<a>>");

        let sections: Vec<_> = doc
            .child_blocks()
            .filter_map(|block| {
                if let crate::blocks::Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            })
            .collect();

        assert_eq!(sections[0].section_title(), r##"A <a href="#b">B</a>"##);

        // The paragraph reference to `a` uses the explicit reftext.
        let para = super::first_paragraph(&doc);
        assert_eq!(para, r##"para with <a href="#a">Custom Text</a>"##);
    }

    #[test]
    fn section_with_double_bracket_anchor_is_a_recomputable_target() {
        // The section's ID comes from a `[[a]]` block anchor (rather than a
        // `[#a]` attribute), and a forward reference to it from another title
        // renders its title, converted for that link text. The first heading
        // has an explicit ID, so nothing converts its title while the
        // document is parsed. Expected values are Asciidoctor 2.0.26's.
        let doc =
            Parser::default().parse("[#see]\n== See <<a>>\n\n[[a]]\n== A <<b>>\n\n[#b]\n== B");

        let sections: Vec<_> = doc
            .child_blocks()
            .filter_map(|block| {
                if let crate::blocks::Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            })
            .collect();

        // `a`'s title is converted for the first heading's link text, so its
        // own reference shows its target in brackets, and `a`'s heading keeps
        // that first conversion.
        assert_eq!(
            sections[0].section_title(),
            r##"See <a href="#a">A [b]</a>"##
        );
        assert_eq!(sections[1].section_title(), r##"A <a href="#b">[b]</a>"##);
    }

    #[test]
    fn title_carried_across_a_section_heading_still_resolves_its_xref() {
        // A `.Title` above a section heading does not become the section's
        // title; it is carried to the section's first child block. The carried
        // title keeps its deferred cross-reference, so the forward reference
        // still resolves once `goal` is defined.
        let doc = Parser::default().parse(".See <<goal>>\n== Section\n\npara\n\n[#goal]\n== Goal");

        let section = crate::tests::prelude::first_section(&doc);
        let para = section
            .child_blocks()
            .next()
            .expect("expected the section's first child block");

        assert_eq!(para.title(), Some(r##"See <a href="#goal">Goal</a>"##));
    }

    /// Issue #1110's own repro: a middle section's auto-generated id demands
    /// `s1`'s reference text *during parsing*, before `forward` — the target
    /// `s1`'s own title cross-references — is registered. Asciidoctor freezes
    /// `s1`'s reference text at that partial-catalog answer forever, so the
    /// forward reference stays the bracketed `[forward]` fallback even in
    /// `s1`'s own final heading, once `forward` exists.
    #[test]
    fn forward_reference_in_title_freezes_when_demanded_by_an_auto_id_section() {
        let doc =
            Parser::default().parse("[#s1]\n== <<forward>>\n\n== <<s1>>\n\n[#forward]\n== Forward");

        let sections: Vec<_> = sections(&doc);

        // `s1`'s own heading stays frozen at the bracketed fallback — not
        // resolved to `Forward`, even though `forward` is defined later in
        // the very same document.
        assert_eq!(
            sections[0].section_title(),
            r##"<a href="#forward">[forward]</a>"##
        );

        // The middle section's auto-generated id is derived from `s1`'s
        // *frozen* reference text (`[forward]`, sanitized to `forward`), not
        // from `s1`'s own id — the demand only ever reaches this through
        // `s1`'s reftext, which is exactly what freezes.
        assert_eq!(sections[1].id(), Some("_forward"));
        assert_eq!(
            sections[1].section_title(),
            r##"<a href="#s1">[forward]</a>"##
        );

        assert_eq!(sections[2].section_title(), "Forward");
    }

    /// The inverse confirmation from issue #1110: without a demanding
    /// auto-id section in between, the exact same forward reference resolves
    /// normally, against the complete catalog, once the whole document is
    /// parsed.
    #[test]
    fn forward_reference_in_title_resolves_without_a_demanding_section() {
        let doc = Parser::default()
            .parse("[#a]\n== See <<b>>\n\n[#b]\n== Consult https://google.com[Google]");

        let sections: Vec<_> = sections(&doc);

        assert_eq!(
            sections[0].section_title(),
            r##"See <a href="#b">Consult Google</a>"##
        );
    }

    /// A plain (non-title) cross-reference to a frozen section sees the same
    /// frozen text a title-to-title reference does: freezing installs it as
    /// the section's registered catalog reference text too
    /// (`Catalog::set_reftext`), which is what a paragraph's own reference
    /// resolution reads.
    #[test]
    fn a_plain_reference_to_a_frozen_title_sees_its_frozen_text() {
        let doc = Parser::default()
            .parse("[#s1]\n== <<forward>>\n\n== <<s1>>\n\n[#forward]\n== Forward\n\npara <<s1>>");

        let para = super::first_paragraph(&doc);
        assert_eq!(para, r##"para <a href="#s1">[forward]</a>"##);
    }

    /// A target genuinely absent from the whole document — not merely
    /// forward-referenced — still gets reported once, even when it is
    /// discovered while freezing a demanded title rather than by the
    /// ordinary post-parse pass (which never runs for a frozen title).
    #[test]
    fn a_target_that_never_resolves_in_a_frozen_title_is_still_a_warning() {
        let doc = Parser::default().parse("[#s1]\n== <<nowhere>>\n\n== <<s1>>");

        let sections: Vec<_> = sections(&doc);
        assert_eq!(
            sections[0].section_title(),
            r##"<a href="#nowhere">[nowhere]</a>"##
        );

        assert!(
            doc.warnings().any(|w| format!("{w:?}").contains("nowhere")),
            "expected an unresolved-reference warning naming \"nowhere\"; warnings were: {:?}",
            doc.warnings().collect::<Vec<_>>()
        );
    }

    /// Two titles that reference each other, the first reached through an
    /// auto-id section's demand. A demanded title is converted for the
    /// demanding reference's link text, so its own reference shows its target
    /// in brackets and demands nothing in turn: the cycle is never followed.
    /// Expected values are Asciidoctor 2.0.26's.
    #[test]
    fn a_cycle_reached_through_a_demand_chain_does_not_deadlock() {
        let doc = Parser::default().parse("[#x]\n== <<y>>\n\n[#y]\n== <<x>>\n\n== <<x>>");

        let sections: Vec<_> = sections(&doc);

        // The auto-id section demands `x`, which freezes with `[y]`; `y` is
        // never demanded. `y`'s own heading then takes `x`'s frozen title.
        assert_eq!(sections[0].section_title(), r##"<a href="#y">[y]</a>"##);
        assert_eq!(sections[1].section_title(), r##"<a href="#x">[y]</a>"##);
        assert_eq!(sections[2].id(), Some("_y"));
        assert_eq!(sections[2].section_title(), r##"<a href="#x">[y]</a>"##);
    }

    /// A cross-reference that supplies its own display text needs no
    /// reference text from its target, so demanding one is skipped entirely
    /// — mirroring `document::title_refs::compute`'s identical short-circuit.
    /// `earlier`'s own (otherwise-demandable) forward reference is left
    /// completely alone by the auto-id section referencing it with explicit
    /// text, and so resolves normally, later, against the full catalog.
    #[test]
    fn explicit_link_text_in_a_title_never_demands_its_target() {
        let doc = Parser::default()
            .parse("[#earlier]\n== <<later>>\n\n== Ref <<earlier,Custom>>\n\n[#later]\n== Later");

        let sections: Vec<_> = sections(&doc);

        // The auto-id section's own rendering uses the explicit text
        // verbatim.
        assert_eq!(
            sections[1].section_title(),
            r##"Ref <a href="#earlier">Custom</a>"##
        );

        // `earlier` itself was never demanded, so it stayed open for the
        // ordinary post-parse pass and resolved its own forward reference
        // fully, rather than freezing at the bracketed fallback.
        assert_eq!(
            sections[0].section_title(),
            r##"<a href="#later">Later</a>"##
        );
    }

    /// A second, later auto-id section demanding an id an earlier one already
    /// froze hits the frozen fast path directly, rather than re-resolving it
    /// — both see the exact same (already-frozen) text.
    #[test]
    fn a_second_demand_for_an_already_frozen_id_reuses_it() {
        let doc =
            Parser::default().parse("[#a]\n== <<b>>\n\n== <<a>>\n\n== Ref <<a>>\n\n[#b]\n== B");

        let sections: Vec<_> = sections(&doc);

        assert_eq!(sections[0].section_title(), r##"<a href="#b">[b]</a>"##);
        assert_eq!(sections[1].section_title(), r##"<a href="#a">[b]</a>"##);
        assert_eq!(sections[2].section_title(), r##"Ref <a href="#a">[b]</a>"##);
    }

    /// A manual id that collides with an already-registered one is rejected
    /// (and warned about) rather than claiming the id — so a later
    /// auto-id section's demand for that id must still reach the
    /// *legitimate* owner's title, not the rejected duplicate's. Registering
    /// the duplicate's own snapshot under the same id (as if it had won the
    /// id) would silently replace the original's, corrupting both the
    /// demand's answer and the original's own catalog reference text.
    #[test]
    fn a_duplicate_manual_id_does_not_replace_the_original_owners_recomputable_title() {
        // `b` and `c` are defined *before* either `a` section, so a stray
        // fold against a still-partial catalog is not what distinguishes
        // `B` from `C` here — only which of the two `a` titles the demand
        // actually reaches is.
        let doc = Parser::default()
            .parse("[#b]\n== B\n\n[#c]\n== C\n\n[#a]\n== <<b>>\n\n[#a]\n== <<c>>\n\n== <<a>>");

        let sections: Vec<_> = sections(&doc);

        // The demand reaches `a`'s own (first, legitimate) title — `<<b>>`,
        // shown in brackets because `a` was converted for the demanding
        // reference's link text — never the duplicate's `<<c>>`. The duplicate
        // keeps its own title. Expected values are Asciidoctor 2.0.26's.
        assert_eq!(sections[2].section_title(), r##"<a href="#b">[b]</a>"##);
        assert_eq!(sections[3].section_title(), r##"<a href="#c">C</a>"##);
        assert_eq!(sections[4].section_title(), r##"<a href="#a">[b]</a>"##);

        assert!(
            doc.warnings()
                .any(|w| format!("{w:?}").contains("DuplicateId"))
        );
    }

    /// The same corruption, reached through the *other* source `manual_id`
    /// can come from: an anchor embedded in the title itself (`== Title
    /// [[id]]`) rather than an attribute above the heading. `section_id` (the
    /// struct field) is set from `embedded_id` unconditionally — duplicate or
    /// not, mirroring how `id()` reads back a duplicate *attribute* id
    /// unconditionally too — so the id-ownership check must not simply trust
    /// it.
    #[test]
    fn a_duplicate_embedded_anchor_id_does_not_replace_the_original_owners_recomputable_title() {
        let doc = Parser::default()
            .parse("[#b]\n== B\n\n[#c]\n== C\n\n[#a]\n== <<b>>\n\n== <<c>> [[a]]\n\n== <<a>>");

        let sections: Vec<_> = sections(&doc);

        assert_eq!(sections[2].section_title(), r##"<a href="#b">[b]</a>"##);
        assert_eq!(sections[3].section_title(), r##"<a href="#c">C</a>"##);
        assert_eq!(sections[4].section_title(), r##"<a href="#a">[b]</a>"##);

        assert!(
            doc.warnings()
                .any(|w| format!("{w:?}").contains("DuplicateId"))
        );
    }

    /// A title's cross-document reference (`xref:other.adoc#topic[]`,
    /// unqualified so it needs the target's own reference text) can only ever
    /// be resolved by a host resolver supplied later, explicitly, to
    /// `Document::resolve_references` — never by this crate's own parse-time
    /// demand, which only ever consults the built-in, same-document
    /// `CatalogResolver`. Freezing such a title anyway would permanently deny
    /// that later, independent resolution sweep the chance to do better, so
    /// it must not freeze even when an auto-id section demands it.
    #[test]
    fn a_title_with_a_cross_document_reference_is_never_frozen() {
        let mut parser = Parser::default();
        let mut doc = parser.parse_deferred("[#a]\n== <<other.adoc#topic>>\n\n== <<a>>");

        // Resolve once with the built-in resolver (mirroring what `parse()`
        // would have done automatically) — this is the moment a title with a
        // same-document forward reference would have frozen, had `a`'s title
        // been eligible.
        {
            let catalog = doc.catalog().clone();
            let resolver = CatalogResolver::new(&catalog);
            doc.resolve_references(&resolver, &HtmlInlineRenderer::new());
        }

        // A *different*, later resolver sweep — exactly the repeatable-
        // resolution contract `Document::resolve_references` documents —
        // still changes `a`'s rendering. A frozen title could not do this.
        let resolver = DerivedRewritingResolver;
        doc.resolve_references(&resolver, &HtmlInlineRenderer::new());

        let sections: Vec<_> = sections(&doc);
        assert_eq!(
            sections[0].section_title(),
            r##"<a href="/en/other.html#topic">other.html</a>"##
        );
    }

    /// A `Parser` reused across documents must not let one document's frozen
    /// (or merely recomputable) titles leak into the next: a later document
    /// can easily reuse the same ids, and its own titles must be resolved
    /// against *its own* catalog, not contaminated by a different document's
    /// parse-time state.
    #[test]
    fn title_freeze_state_does_not_leak_between_reused_parses() {
        let mut parser = Parser::default();

        // First document: the auto-id middle section demands (and freezes)
        // `s1`'s reference text against a catalog that does not yet have
        // `forward` — the same shape as the issue's own repro.
        let _doc1 = parser.parse("[#s1]\n== <<forward>>\n\n== <<s1>>\n\n[#forward]\n== Forward");

        // Second document, parsed with the *same* `Parser`: it reuses the id
        // `s1`, again with an embedded forward reference — but with no
        // demanding section this time, so nothing should freeze it, and it
        // should resolve normally, exactly like
        // `forward_reference_in_title_resolves_without_a_demanding_section`.
        // A leaked freeze from `_doc1` would instead show the bracketed
        // fallback here.
        let doc2 = parser.parse("[#s1]\n== <<forward>>\n\n[#forward]\n== Forward");

        let sections: Vec<_> = sections(&doc2);
        assert_eq!(
            sections[0].section_title(),
            r##"<a href="#forward">Forward</a>"##
        );
    }

    /// Resolves `doc` against its own catalog, the way a multi-document
    /// pipeline resolves each document after parsing them all.
    fn resolve_against_own_catalog(doc: &mut crate::Document) {
        let catalog = doc.catalog().clone();
        let resolver = crate::parser::CatalogResolver::new(&catalog);
        doc.resolve_references(&resolver, &crate::parser::HtmlInlineRenderer::new());
    }

    /// The titles frozen during a parse belong to the document, not to the
    /// parser: a document parsed on a worker thread keeps them when it is
    /// resolved after that worker, and its parser, are gone.
    #[test]
    fn a_frozen_title_survives_resolution_after_its_parser_is_gone() {
        let template = Parser::default();

        let mut doc = std::thread::scope(|s| {
            let mut worker = template.clone();
            s.spawn(move || {
                worker
                    .parse_deferred("[#s1]\n== <<forward>>\n\n== <<s1>>\n\n[#forward]\n== Forward")
            })
            .join()
            .unwrap()
        });

        resolve_against_own_catalog(&mut doc);

        let sections: Vec<_> = sections(&doc);
        assert_eq!(
            sections[0].section_title(),
            r##"<a href="#forward">[forward]</a>"##
        );
        assert_eq!(
            sections[1].section_title(),
            r##"<a href="#s1">[forward]</a>"##
        );
        assert_eq!(sections[2].section_title(), "Forward");
    }

    /// Nor does a parser that has since parsed another document lend that
    /// document's frozen titles to this one, even under the same id: a
    /// document resolves from what it retained, never from its parser.
    #[test]
    fn a_reused_parser_does_not_lend_its_frozen_titles_to_an_earlier_document() {
        let mut parser = Parser::default();

        let mut doc1 =
            parser.parse_deferred("[#s1]\n== <<forward>>\n\n== <<s1>>\n\n[#forward]\n== Forward");

        // Freezes `s1` again, this time as `[other]`.
        let _doc2 = parser.parse("[#s1]\n== <<other>>\n\n== <<s1>>\n\n[#other]\n== Other");

        resolve_against_own_catalog(&mut doc1);

        let sections: Vec<_> = sections(&doc1);
        assert_eq!(
            sections[0].section_title(),
            r##"<a href="#forward">[forward]</a>"##
        );
        assert_eq!(
            sections[1].section_title(),
            r##"<a href="#s1">[forward]</a>"##
        );
    }

    fn sections<'a>(doc: &'a crate::Document) -> Vec<&'a crate::blocks::SectionBlock<'a>> {
        doc.child_blocks()
            .filter_map(|block| {
                if let crate::blocks::Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn two_references_in_a_carried_title_resolve_in_order() {
        // The carried title's inline tree and its list of deferred references
        // travel together (see `Content::into_owned`) and must line up: the
        // first reference takes the first one's destination, the second the
        // second's.
        let doc = Parser::default()
            .parse(".See <<goal>> then <<par>>\n== Section\n\n[[par]]para\n\n[#goal]\n== Goal");

        let section = crate::tests::prelude::first_section(&doc);
        let para = section
            .child_blocks()
            .next()
            .expect("expected the section's first child block");

        assert_eq!(
            para.title(),
            Some(r##"See <a href="#goal">Goal</a> then <a href="#par">[par]</a>"##)
        );
    }

    #[test]
    fn a_title_restashed_past_an_empty_section_keeps_its_references() {
        // A carried title that finds its section empty is re-stashed by the
        // sibling section that follows, for that section's own first block. The
        // second hop must keep what the first one did.
        let doc = Parser::default().parse(".See <<goal>>\n== Empty\n\n[#goal]\n== Goal\n\npara");

        let sections: Vec<_> = doc
            .child_blocks()
            .filter_map(|block| {
                if let crate::blocks::Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            })
            .collect();

        let para = sections[1]
            .child_blocks()
            .next()
            .expect("expected the second section's first child block");

        assert_eq!(para.title(), Some(r##"See <a href="#goal">Goal</a>"##));
    }

    /// The title of the first block with one, outside any section heading.
    fn first_title(doc: &crate::Document) -> String {
        doc.descendant_blocks()
            .find_map(|block| block.title())
            .expect("expected a titled block")
            .to_owned()
    }

    /// A reference inside formatting in a carried title shows its target's
    /// title (issue #1809). Every expected value is what Asciidoctor 2.0.26
    /// gives.
    #[test]
    fn a_reference_nested_in_a_carried_title_resolves() {
        for (title, expected) in [
            (
                "T *<<s1>>*",
                r##"T <strong><a href="#s1">One</a></strong>"##,
            ),
            (
                "T *a _<<late>>_* and <<s1>>",
                r##"T <strong>a <em><a href="#late">Later <strong>x</strong></a></em></strong> and <a href="#s1">One</a>"##,
            ),
            (
                "T [.r]#a <<s1,own>> b#",
                r##"T <span class="r">a <a href="#s1">own</a> b</span>"##,
            ),
            (
                "T ((a <<late>>))",
                r##"T a <a href="#late">Later <strong>x</strong></a>"##,
            ),
            (
                "T *<<nope>>*",
                r##"T <strong><a href="#nope">[nope]</a></strong>"##,
            ),
        ] {
            for below in [
                "== Second\n\ntext",
                "== Empty\n\n== Third\n\ntext",
                "== Second\n\n=== Sub\n\n* item",
            ] {
                let source =
                    format!("[#s1]\n== One\n\n.{title}\n{below}\n\n[#late]\n== Later *x*\n");

                assert_eq!(
                    first_title(&Parser::default().parse(&source)),
                    expected,
                    "{source}"
                );
            }
        }
    }

    #[test]
    fn an_unresolvable_reference_nested_in_a_carried_title_is_reported() {
        let doc = Parser::default().parse(".See *x <<nowhere>>* done\n== Section\n\npara");

        assert_eq!(
            doc.warnings().map(|w| w.to_string()).collect::<Vec<_>>(),
            ["line 4, column 1: possible invalid reference: nowhere"]
        );
    }

    #[test]
    fn a_carried_title_keeps_its_inline_tree() {
        let doc = Parser::default()
            .parse(".See *<<goal>>* +++<b>+++ footnote:[n *<<goal>>*]\n[#goal]\n== Goal\n\npara");

        let titled = doc
            .descendant_blocks()
            .find(|block| block.title().is_some())
            .expect("expected a titled block");

        let title = titled.title_content().expect("expected a title");

        assert_eq!(
            title.rendered(),
            concat!(
                r##"See <strong><a href="#goal">Goal</a></strong> <b> "##,
                r##"<sup class="footnote">[<a id="_footnoteref_1" class="footnote" "##,
                r##"href="#_footnotedef_1" title="View footnote.">1</a>]</sup>"##,
            )
        );

        // A host's renderer has the tree to work from.
        assert_eq!(
            title.render_with(&crate::parser::HtmlInlineRenderer::new()),
            title.rendered()
        );
        assert_eq!(title.passthroughs().len(), 1);

        // The nodes' own text is out of reach, so none claims to be anywhere
        // but where the title's block starts.
        for node in title.inlines() {
            let span = crate::HasSpan::span(node);
            assert_eq!((span.data(), span.line()), ("", 5));
        }

        assert_eq!(
            doc.catalog().footnotes()[0].text,
            r##"n <strong><a href="#goal">Goal</a></strong>"##
        );
    }

    #[test]
    fn a_reference_nested_in_a_span_of_a_footnote_stays_its_fallback() {
        // See `fold_deferring_xrefs`'s own docs: the deferring fold walks a
        // footnote's own children at the top level only, so a
        // cross-reference *nested* inside another construct — here a styled
        // span — folds with its enclosing node into one literal template
        // piece rather than contributing its own splice, and is baked as its
        // unresolved fallback rather than the target's (eventual) resolved
        // reference text.
        //
        // This is checked at *registration* time (`parse_deferred`, before
        // any reference is resolved), which is the only moment the template
        // narrowing is observable at all: every production footnote goes on
        // to fold from its own **tree** once resolution runs
        // (`Content::collect_own_folded_footnotes`), and the tree's nested
        // reference *does* pick up its resolved destination there (mirrored
        // onto the node by the enclosing content's own resolution pass,
        // independently of `FootnoteDeferred`) — see the complementary
        // `a_reference_nested_in_a_footnote_resolves_once_the_document_does`.
        let mut parser = Parser::default();
        let doc =
            parser.parse_deferred("See footnote:[x *<<goal>>* done] here.\n\n[#goal]\n== Goal");

        assert_eq!(
            doc.catalog().footnotes()[0].text,
            r##"x <strong><a href="#goal">[goal]</a></strong> done"##
        );
    }

    #[test]
    fn a_reference_nested_in_a_footnote_resolves_once_the_document_does() {
        // The complement of the fixture above: `FootnoteDeferred`'s own
        // narrowed template only governs the *registration-time* fallback.
        // Once the document is resolved, this footnote's `text` is folded
        // fresh from its own tree (`Content::collect_own_folded_footnotes`),
        // whose nested reference node was mirrored to its resolved
        // destination by the enclosing content's own resolution pass — so
        // the nested reference *does* end up resolved in the end.
        let doc =
            Parser::default().parse("See footnote:[x *<<goal>>* done] here.\n\n[#goal]\n== Goal");

        assert_eq!(
            doc.catalog().footnotes()[0].text,
            r##"x <strong><a href="#goal">Goal</a></strong> done"##
        );
    }

    #[test]
    fn an_unresolvable_reference_nested_in_a_footnote_is_still_warned_about() {
        // A footnote's nested reference keeps its segment: `FootnoteDeferred`'s
        // own `xrefs` records every cross-reference the footnote's text
        // carries, not only the ones its `template` can splice — see that
        // type's own docs — so it is still resolved, and still warned about
        // when unresolvable, exactly as a top-level one would be.
        let doc = Parser::default().parse("See footnote:[x *<<nowhere>>* done] here.\n");

        assert_eq!(doc.warnings().count(), 1);
    }

    #[test]
    fn resolver_chosen_text_wins_over_the_local_title() {
        // A caller-supplied resolver may resolve a target to its local `#id`
        // destination while choosing its own display text (e.g. a curated
        // index label). The resolver's choice wins; the locally computed title
        // only replaces text that echoes the catalog's frozen reference text.
        struct BespokeResolver;

        impl crate::parser::ReferenceResolver for BespokeResolver {
            fn resolve(
                &self,
                context: &crate::parser::ResolutionContext<'_>,
            ) -> Option<crate::parser::ResolvedReference> {
                (context.target == "b").then(|| {
                    crate::parser::ResolvedReference::new(
                        "#b".to_string(),
                        Some("Bespoke Text".to_string()),
                    )
                })
            }
        }

        let mut parser = Parser::default();

        let mut doc = parser.parse_deferred("== See <<b>>\n\n[#b]\n== B <<missing>>");

        doc.resolve_references(&BespokeResolver, &crate::parser::HtmlInlineRenderer::new());

        let sections: Vec<_> = doc
            .child_blocks()
            .filter_map(|block| {
                if let crate::blocks::Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            })
            .collect();

        assert_eq!(
            sections[0].section_title(),
            r##"See <a href="#b">Bespoke Text</a>"##
        );
    }

    #[test]
    fn a_target_the_resolver_does_not_know_stays_unresolved_in_a_title() {
        // When a caller-supplied resolver cannot resolve a target, the title's
        // reference stays a bracketed fallback and is reported — even though
        // this document's own catalog knows the ID. The resolver is
        // authoritative, matching how body content is resolved.
        struct KnowsNothing;

        impl crate::parser::ReferenceResolver for KnowsNothing {
            fn resolve(
                &self,
                _context: &crate::parser::ResolutionContext<'_>,
            ) -> Option<crate::parser::ResolvedReference> {
                None
            }
        }

        let mut parser = Parser::default();

        let mut doc = parser.parse_deferred("== See <<b>>\n\n[#b]\n== B <<c>>");

        let warnings =
            doc.resolve_references(&KnowsNothing, &crate::parser::HtmlInlineRenderer::new());

        let sections: Vec<_> = doc
            .child_blocks()
            .filter_map(|block| {
                if let crate::blocks::Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            })
            .collect();

        assert_eq!(sections[0].section_title(), r##"See <a href="#b">[b]</a>"##);

        // Both title references (`b` and `c`) are reported unresolved.
        let mut targets: Vec<_> = warnings.iter().map(|w| w.target.as_str()).collect();
        targets.sort_unstable();
        assert_eq!(targets, vec!["b", "c"]);
    }

    #[test]
    fn external_href_with_coinciding_text_is_not_given_the_local_title() {
        // A resolver may map a target to an *external* destination while
        // choosing display text that happens to equal this document's frozen
        // reference text for the same ID. Resolver ownership cannot be
        // inferred from text equality; the local title applies only when the
        // reference's destination is the local target itself, so the external
        // reference is kept exactly as the resolver returned it.
        struct ExternalResolver;

        impl crate::parser::ReferenceResolver for ExternalResolver {
            fn resolve(
                &self,
                context: &crate::parser::ResolutionContext<'_>,
            ) -> Option<crate::parser::ResolvedReference> {
                match context.target {
                    // The external destination, with text that coincides with
                    // this document's frozen (parse-time) reftext for `b`.
                    "b" => Some(crate::parser::ResolvedReference::new(
                        "other.html#b".to_string(),
                        Some(r##"B <a href="#c">[c]</a>"##.to_string()),
                    )),
                    "c" => Some(crate::parser::ResolvedReference::new(
                        "#c".to_string(),
                        Some("C".to_string()),
                    )),
                    _ => None,
                }
            }
        }

        let mut doc =
            Parser::default().parse_deferred("== See <<b>>\n\n[#b]\n== B <<c>>\n\n[#c]\n== C");

        doc.resolve_references(&ExternalResolver, &crate::parser::HtmlInlineRenderer::new());

        let sections: Vec<_> = doc
            .child_blocks()
            .filter_map(|block| {
                if let crate::blocks::Block::Section(section) = block {
                    Some(section)
                } else {
                    None
                }
            })
            .collect();

        // The resolver's text is kept (nested anchors dropped at render time);
        // had the local title been spliced in, the link text would instead be
        // the freshly computed `B C`.
        assert_eq!(
            sections[0].section_title(),
            r##"See <a href="other.html#b">B [c]</a>"##
        );
    }

    #[test]
    fn a_discrete_headings_own_title_resolves_its_xref() {
        // A discrete heading is the one section kind that *keeps* its `.Title`
        // decoration (a non-discrete section's is carried into its first
        // block), and its title's cross-references resolve like any other
        // block title's: the reference text below is the target section's
        // title, not the unresolved `[real]` fallback.
        let doc = Parser::default().parse(
            ".See <<real>> here\n[discrete]\n== Discrete heading\n\nbody\n\n[[real]]\n== Real Section\n",
        );

        let block = doc.child_blocks().next().unwrap();
        assert_eq!(block.raw_context().as_ref(), "floating_title");

        assert_eq!(
            block.title().unwrap(),
            r##"See <a href="#real">Real Section</a> here"##
        );
    }

    /// The link text a cross-reference takes from its target's title.
    /// Asciidoctor's HTML converter converts that title under its
    /// `@resolving_xref` guard, which shows every reference the title holds in
    /// brackets, and caches the title as it was first converted. Expected
    /// values are Asciidoctor 2.0.26's (a standalone conversion, and an
    /// embedded one gives the same here).
    mod link_text_from_a_title {
        use crate::{
            Parser,
            blocks::IsBlock,
            parser::{HtmlInlineRenderer, ReferenceResolver, ResolutionContext, ResolvedReference},
            tests::prelude::all_sections,
        };

        /// The `(id, title)` of every section, in document order.
        fn headings(doc: &crate::Document) -> Vec<(&str, &str)> {
            all_sections(doc)
                .into_iter()
                .map(|section| (section.id().unwrap_or_default(), section.section_title()))
                .collect()
        }

        #[test]
        fn a_heading_that_references_itself_shows_its_title_with_the_reference_bracketed() {
            let doc = Parser::default().parse("[#s]\n== Title <<s>>");

            assert_eq!(
                headings(&doc),
                [("s", r##"Title <a href="#s">Title [s]</a>"##)]
            );
        }

        #[test]
        fn a_second_reference_to_itself_takes_the_title_converted_for_the_first() {
            let doc = Parser::default().parse("[#s]\n== T <<s>> <<s>>");

            assert_eq!(
                headings(&doc),
                [(
                    "s",
                    r##"T <a href="#s">T [s] [s]</a> <a href="#s">T [s] [s]</a>"##
                )]
            );
        }

        #[test]
        fn a_chain_two_deep_shows_the_inner_reference_in_brackets() {
            let doc = Parser::default()
                .parse("[#a]\n== A <<s2>>\n\n[#s1]\n== First\n\n[#s2]\n=== Nested <<s1>>");

            // `s2`'s title is first converted for `a`'s link text, and its own
            // heading keeps that conversion.
            assert_eq!(
                headings(&doc),
                [
                    ("a", r##"A <a href="#s2">Nested [s1]</a>"##),
                    ("s1", "First"),
                    ("s2", r##"Nested <a href="#s1">[s1]</a>"##),
                ]
            );
        }

        #[test]
        fn a_target_converted_first_for_its_own_heading_resolves_its_references() {
            // `s2`'s heading comes before any reference to it, so its own
            // reference resolves, and a later reference takes that title.
            let doc = Parser::default()
                .parse("[#s1]\n== First\n\n[#s2]\n=== Nested <<s1>>\n\n[#b]\n== B <<s2>>");

            assert_eq!(
                headings(&doc),
                [
                    ("s1", "First"),
                    ("s2", r##"Nested <a href="#s1">First</a>"##),
                    ("b", r##"B <a href="#s2">Nested First</a>"##),
                ]
            );
        }

        #[test]
        fn a_cycle_shows_the_title_converted_first() {
            let doc = Parser::default().parse("[#x]\n== X <<y>>\n\n[#y]\n== Y <<x>>");

            assert_eq!(
                headings(&doc),
                [
                    ("x", r##"X <a href="#y">Y [x]</a>"##),
                    ("y", r##"Y <a href="#x">[x]</a>"##),
                ]
            );
        }

        #[test]
        fn a_target_with_a_reftext_is_bracketed() {
            let doc = Parser::default().parse(
                "[#a]\n== A <<s2>>\n\n[#s2]\n== S2 <<r>>\n\n[#r,reftext=Arr]\n== R\n\nSee <<r>>.",
            );

            assert_eq!(
                headings(&doc),
                [
                    ("a", r##"A <a href="#s2">S2 [r]</a>"##),
                    ("s2", r##"S2 <a href="#r">[r]</a>"##),
                    ("r", "R"),
                ]
            );

            // Outside a title converted for link text, the reftext shows.
            assert_eq!(
                crate::tests::prelude::rendered_paragraphs(&doc),
                [r##"See <a href="#r">Arr</a>."##]
            );
        }

        #[test]
        fn an_inline_anchor_is_bracketed() {
            let doc = Parser::default()
                .parse("[#a]\n== A <<s2>>\n\n[#s2]\n== S2 <<x>>\n\nText [[x,Ex]]here.");

            assert_eq!(
                headings(&doc),
                [
                    ("a", r##"A <a href="#s2">S2 [x]</a>"##),
                    ("s2", r##"S2 <a href="#x">[x]</a>"##),
                ]
            );
        }

        #[test]
        fn a_natural_reference_is_bracketed_with_the_id_it_resolved_to() {
            let doc = Parser::default()
                .parse("[#a]\n== A <<s2>>\n\n[#s1]\n== First\n\n[#s2]\n== S2 <<First>>");

            assert_eq!(
                headings(&doc),
                [
                    ("a", r##"A <a href="#s2">S2 [s1]</a>"##),
                    ("s1", "First"),
                    ("s2", r##"S2 <a href="#s1">[s1]</a>"##),
                ]
            );
        }

        #[test]
        fn a_reference_to_the_document_is_bracketed_even_with_a_reftext() {
            let doc = Parser::default()
                .parse("[reftext=DocRef]\n= Doc\n\n[#a]\n== A <<s2>>\n\n[#s2]\n== S2 <<#>>");

            assert_eq!(
                headings(&doc),
                [
                    ("a", r##"A <a href="#s2">S2 [^top]</a>"##),
                    ("s2", r##"S2 <a href="#">[^top]</a>"##),
                ]
            );
        }

        #[test]
        fn explicit_link_text_is_kept_and_empty_link_text_is_bracketed() {
            let doc = Parser::default().parse(
                "[#a]\n== A <<s2>> <<s3>>\n\n[#s1]\n== First\n\n[#s2]\n== S2 <<s1,Shown>>\n\n[#s3]\n== S3 <<s1,>>",
            );

            assert_eq!(
                headings(&doc),
                [
                    (
                        "a",
                        r##"A <a href="#s2">S2 Shown</a> <a href="#s3">S3 [s1]</a>"##
                    ),
                    ("s1", "First"),
                    ("s2", r##"S2 <a href="#s1">Shown</a>"##),
                    ("s3", r##"S3 <a href="#s1">[s1]</a>"##),
                ]
            );
        }

        #[test]
        fn a_bracketed_reference_takes_no_xrefstyle() {
            let doc = Parser::default().parse(
                ":sectnums:\n:xrefstyle: full\n\n[#a]\n== A <<s2>>\n\n[#s1]\n== First\n\n[#s2]\n== S2 <<s1>>",
            );

            // The outer reference is styled; the bracketed one is not.
            assert_eq!(
                headings(&doc),
                [
                    (
                        "a",
                        r##"A <a href="#s2">Section 3, &#8220;S2 [s1]&#8221;</a>"##
                    ),
                    ("s1", "First"),
                    ("s2", r##"S2 <a href="#s1">[s1]</a>"##),
                ]
            );
        }

        #[test]
        fn a_reference_in_a_titles_footnote_converts_its_target_for_link_text() {
            let doc = Parser::default().parse(
                "[#a]\n== A footnote:[See <<s2>>.]\n\n[#s2]\n== S2 <<s1>>\n\n[#s1]\n== First",
            );

            assert_eq!(headings(&doc)[1], ("s2", r##"S2 <a href="#s1">[s1]</a>"##));
            assert_eq!(
                doc.catalog().footnotes()[0].text,
                r##"See <a href="#s2">S2 [s1]</a>."##
            );
        }

        /// The title is converted twice, for its own reference's link text and
        /// for its heading. Asciidoctor logs the unknown target once for each
        /// conversion; the crate reports it once, against the title.
        #[test]
        fn an_unresolved_reference_in_a_title_that_references_itself_is_reported_once() {
            let doc = Parser::default().parse("[#s]\n== T <<s>> <<nope>>");

            assert_eq!(
                headings(&doc),
                [(
                    "s",
                    r##"T <a href="#s">T [s] [nope]</a> <a href="#nope">[nope]</a>"##
                )]
            );

            let unresolved: Vec<_> = doc
                .warnings()
                .filter(|warning| format!("{:?}", warning.kind).contains("nope"))
                .collect();

            assert_eq!(unresolved.len(), 1, "warnings were: {unresolved:?}");
        }

        /// A host resolver is authoritative in a title converted for link
        /// text too: text it chose itself, and a destination it chose, are
        /// kept. Only text that echoes the catalog's reference text is
        /// bracketed. (Asciidoctor has no host resolver; this is the crate's
        /// rule for one.)
        #[test]
        fn text_and_destinations_a_resolver_chose_are_kept() {
            struct ChoosingResolver;

            impl ReferenceResolver for ChoosingResolver {
                fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
                    match context.target {
                        "s2" => Some(ResolvedReference::new("#s2".to_owned(), None)),
                        "s1" => Some(ResolvedReference::new(
                            "#s1".to_owned(),
                            Some("Chosen".to_owned()),
                        )),
                        "ext" => Some(ResolvedReference::new(
                            "other.html#ext".to_owned(),
                            Some("Ext".to_owned()),
                        )),
                        "plain" => Some(ResolvedReference::new("#plain".to_owned(), None)),
                        _ => None,
                    }
                }
            }

            let mut doc = Parser::default().parse_deferred(
                "[#a]\n== A <<s2>>\n\n[#s1]\n== First\n\n[#plain]\n== Plain\n\n[#s2]\n== S2 <<s1>> <<ext>> <<plain>>",
            );

            doc.resolve_references(&ChoosingResolver, &HtmlInlineRenderer::new());

            assert_eq!(
                headings(&doc)[3],
                (
                    "s2",
                    r##"S2 <a href="#s1">Chosen</a> <a href="other.html#ext">Ext</a> <a href="#plain">[plain]</a>"##
                )
            );
        }

        /// A title demanded while the document is parsed (by an auto-id
        /// section, see `document::title_freeze`) is converted for the
        /// demanding reference's link text the same way, even though its
        /// target is known by then, and the auto-id is built from it.
        #[test]
        fn a_demanded_title_is_frozen_with_its_references_bracketed() {
            let doc =
                Parser::default().parse("[#s0]\n== Zero\n\n[#s1]\n== One <<s0>>\n\n== Auto <<s1>>");

            assert_eq!(
                headings(&doc),
                [
                    ("s0", "Zero"),
                    ("s1", r##"One <a href="#s0">[s0]</a>"##),
                    ("_auto_one_s0", r##"Auto <a href="#s1">One [s0]</a>"##),
                ]
            );
        }

        #[test]
        fn a_demanded_title_brackets_a_natural_reference_with_its_id() {
            let doc = Parser::default()
                .parse("[#s0]\n== Zero\n\n[#s1]\n== One <<Zero>>\n\n== Auto <<s1>>");

            assert_eq!(
                headings(&doc),
                [
                    ("s0", "Zero"),
                    ("s1", r##"One <a href="#s0">[s0]</a>"##),
                    ("_auto_one_s0", r##"Auto <a href="#s1">One [s0]</a>"##),
                ]
            );
        }

        /// An id-generating section's own title is converted while its id is
        /// built, and Asciidoctor caches that conversion, so a later section
        /// whose id demands it gets that one: its references resolved, not
        /// bracketed.
        #[test]
        fn a_title_converted_while_its_id_was_built_is_demanded_as_converted_then() {
            let doc = Parser::default()
                .parse("[#s1]\n== First\n\n== See <<s1>>\n\n== Again <<_see_first>>");

            assert_eq!(
                headings(&doc),
                [
                    ("s1", "First"),
                    ("_see_first", r##"See <a href="#s1">First</a>"##),
                    (
                        "_again_see_first",
                        r##"Again <a href="#_see_first">See First</a>"##
                    ),
                ]
            );

            let doc = Parser::default().parse(
                "[#s0]\n== Zero\n\n[#s1]\n== One <<s0>>\n\n== See <<s1>>\n\n== Again <<_see_one_s0>>",
            );

            assert_eq!(
                headings(&doc),
                [
                    ("s0", "Zero"),
                    ("s1", r##"One <a href="#s0">[s0]</a>"##),
                    ("_see_one_s0", r##"See <a href="#s1">One [s0]</a>"##),
                    (
                        "_again_see_one_s0",
                        r##"Again <a href="#_see_one_s0">See One [s0]</a>"##
                    ),
                ]
            );
        }

        #[test]
        fn a_demanded_title_two_deep_is_frozen_with_its_reference_bracketed() {
            let doc = Parser::default()
                .parse("[#s1]\n== First\n\n[#s2]\n== Second <<s1>>\n\n== See <<s2>>");

            assert_eq!(
                headings(&doc),
                [
                    ("s1", "First"),
                    ("s2", r##"Second <a href="#s1">[s1]</a>"##),
                    ("_see_second_s1", r##"See <a href="#s2">Second [s1]</a>"##),
                ]
            );
        }

        /// A reference inside other markup shows its target's text in the
        /// generated id as a top-level one does. Each expected value is
        /// Asciidoctor 2.0.26's output. (Issue #1775, item 3.)
        #[test]
        fn an_id_is_generated_from_the_text_of_a_nested_reference() {
            for (title, id, heading) in [
                (
                    "See *<<s1>>*",
                    "_see_first",
                    r##"See <strong><a href="#s1">First</a></strong>"##,
                ),
                (
                    "See _x *<<s1>>* y_ <<s1>>",
                    "_see_x_first_y_first",
                    r##"See <em>x <strong><a href="#s1">First</a></strong> y</em> <a href="#s1">First</a>"##,
                ),
                (
                    "See *<<s1,Tx>>* `<<First>>`",
                    "_see_tx_first",
                    r##"See <strong><a href="#s1">Tx</a></strong> <code><a href="#s1">First</a></code>"##,
                ),
                (
                    "See ((<<s1>>))",
                    "_see_first",
                    r##"See <a href="#s1">First</a>"##,
                ),
                (
                    "See *<<nope>>*",
                    "_see_nope",
                    r##"See <strong><a href="#nope">[nope]</a></strong>"##,
                ),
            ] {
                let doc = Parser::default().parse(&format!("[#s1]\n== First\n\n== {title}"));

                assert_eq!(headings(&doc), [("s1", "First"), (id, heading)]);
            }

            // The text is the one the `xrefstyle` gives it.
            let doc = Parser::default()
                .parse(":sectnums:\n:xrefstyle: full\n\n[#s1]\n== First\n\n== See *<<s1>>*");
            assert_eq!(headings(&doc)[1].0, "_see_section_1_first");

            // The document title is a target too, with its own reference in
            // brackets.
            let doc = Parser::default()
                .parse("[#top]\n= Doc *<<s1>>*\n\n[#s1]\n== First\n\n== One *<<top>>*");
            assert_eq!(
                headings(&doc)[1],
                (
                    "_one_doc_s1",
                    r##"One <strong><a href="#top">Doc <strong>[s1]</strong></a></strong>"##
                )
            );
        }

        /// A demanded title whose own reference is nested is frozen like any
        /// other, whether the reference is an id or a natural one, and its
        /// unresolved target is reported once.
        #[test]
        fn a_demanded_title_is_frozen_with_its_nested_references_bracketed() {
            for reference in ["s0", "Zero"] {
                let doc = Parser::default().parse(&format!(
                    "[#s0]\n== Zero\n\n[#s1]\n== One *<<{reference}>>*\n\n== Auto *<<s1>>*"
                ));

                assert_eq!(
                    headings(&doc),
                    [
                        ("s0", "Zero"),
                        ("s1", r##"One <strong><a href="#s0">[s0]</a></strong>"##),
                        (
                            "_auto_one_s0",
                            r##"Auto <strong><a href="#s1">One <strong>[s0]</strong></a></strong>"##
                        ),
                    ]
                );
            }

            // The nested target is parsed between the title and the demand.
            let doc = Parser::default()
                .parse("[#s1]\n== One *<<s0>>*\n\n[#s0]\n== Zero\n\n== Auto <<s1>>");
            assert_eq!(
                headings(&doc),
                [
                    ("s1", r##"One <strong><a href="#s0">[s0]</a></strong>"##),
                    ("s0", "Zero"),
                    (
                        "_auto_one_s0",
                        r##"Auto <a href="#s1">One <strong>[s0]</strong></a>"##
                    ),
                ]
            );

            let doc = Parser::default().parse("[#s1]\n== One *<<nope>>* <<s1>>\n\n== Auto <<s1>>");
            assert_eq!(
                headings(&doc)[0].1,
                r##"One <strong><a href="#nope">[nope]</a></strong> <a href="#s1">[s1]</a>"##
            );
            assert_eq!(
                doc.warnings().map(|w| w.kind.clone()).collect::<Vec<_>>(),
                [crate::warnings::WarningKind::PossibleInvalidReference {
                    target: "nope".to_string()
                }]
            );
        }

        /// The boundary of the demanded title's template (see
        /// `document::title_freeze`): a nested **natural** reference to a title
        /// parsed between this one and the demand was rendered before its
        /// target was known. The generated id has its text as written, where
        /// Asciidoctor's is `_auto_one_s0`, but the title is left open, so
        /// every heading links to the right section.
        #[test]
        fn a_nested_natural_reference_to_a_title_parsed_in_between_leaves_the_title_open() {
            let doc = Parser::default()
                .parse("[#s1]\n== One *<<Zero>>*\n\n[#s0]\n== Zero\n\n== Auto <<s1>>");

            assert_eq!(
                headings(&doc),
                [
                    ("s1", r##"One <strong><a href="#s0">[s0]</a></strong>"##),
                    ("s0", "Zero"),
                    (
                        "_auto_one_zero",
                        r##"Auto <a href="#s1">One <strong>[s0]</strong></a>"##
                    ),
                ]
            );
        }
    }
}

/// Whitespace after a shorthand reference's target is dropped, so the reference
/// links to its target. This is a deliberate difference (issue #1775, item 4):
/// Asciidoctor 2.0.26 keeps it in the target, so that each of these references
/// links to `#s ` (or `#My Title `), an ID that nothing can have.
#[test]
fn space_around_a_shorthand_target_is_dropped() {
    let rendered = |reference: &str| {
        let doc = Parser::default().parse(&format!("{reference}\n\n[#s]\n== My Title"));
        assert_eq!(doc.warnings().count(), 0, "for {reference:?}");
        first_paragraph(&doc).to_string()
    };

    for reference in ["<<s , t>>", "<<s  ,t>>", "<<s\n, t>>", "<<My Title , t>>"] {
        assert_eq!(
            rendered(reference),
            r##"<a href="#s">t</a>"##,
            "for {reference:?}"
        );
    }

    for reference in ["<<s >>", "<<s ,>>", "<<My Title >>"] {
        assert_eq!(
            rendered(reference),
            r##"<a href="#s">My Title</a>"##,
            "for {reference:?}"
        );
    }
}

#[test]
fn explicit_reftext_takes_the_reftext_substitutions() {
    // Asciidoctor's `apply_reftext_subs`: special characters, quotes and
    // replacements, applied to an explicit reftext before a cross reference
    // shows it. A natural cross reference still finds the target by its
    // (substituted) reference text.
    let doc = Parser::default().parse(concat!(
        "[[io,Input & Output]]\n",
        "para\n",
        "\n",
        "[#r,reftext=\"Don't (C) *it*\"]\n",
        "para\n",
        "\n",
        "<<io>> <<r>> <<Input & Output>>\n",
    ));

    let rendered: Vec<_> = doc
        .descendant_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content().rendered().to_string()),
            _ => None,
        })
        .collect();

    assert_eq!(
        rendered.last().map(String::as_str),
        Some(concat!(
            r##"<a href="#io">Input &amp; Output</a> "##,
            r##"<a href="#r">Don&#8217;t &#169; <strong>it</strong></a> "##,
            r##"<a href="#io">Input &amp; Output</a>"##,
        ))
    );

    assert_eq!(
        doc.catalog().entry("io").unwrap().reftext.as_deref(),
        Some("Input &amp; Output")
    );
}

/// A reference from a document's content to a heading (or block title) that
/// itself holds a cross-reference shows the heading's *resolved* text, not the
/// text it had when it was parsed, with the nested anchor dropped.
///
/// Expected outputs were verified against Ruby Asciidoctor 2.0.26
/// (`Asciidoctor.load(src, safe: :safe).convert`), except where a test says
/// otherwise.
mod references_to_resolved_titles {
    use std::collections::HashMap;

    use pretty_assertions_sorted::assert_eq;

    use super::{CrossDocResolver, first_paragraph};
    use crate::{
        Document, Parser,
        blocks::{Block, FindBlocks, SectionBlock, TableCellContent},
        parser::{
            CatalogResolver, HtmlInlineRenderer, ReferenceResolver, ResolutionContext,
            ResolvedReference,
        },
    };

    /// Every top-level section, in document order.
    fn sections<'a>(doc: &'a Document) -> Vec<&'a SectionBlock<'a>> {
        doc.child_blocks()
            .filter_map(|block| match block {
                Block::Section(section) => Some(section),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_reference_after_both_headings() {
        let doc = Parser::default().parse("[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s>>.");

        assert_eq!(first_paragraph(&doc), r##"See <a href="#s">First T</a>."##);

        // The heading itself was already right.
        assert_eq!(
            sections(&doc)[1].section_title(),
            r##"First <a href="#t">T</a>"##
        );
    }

    #[test]
    fn a_reference_to_a_heading_whose_target_comes_later() {
        let doc = Parser::default().parse("[#s]\n== First <<t>>\n\n[#t]\n== T\n\nSee <<s>>.");

        assert_eq!(first_paragraph(&doc), r##"See <a href="#s">First T</a>."##);
    }

    #[test]
    fn a_chain_of_headings() {
        let doc = Parser::default()
            .parse("[#u]\n== U\n\n[#t]\n== T <<u>>\n\n[#s]\n== First <<t>>\n\nSee <<s>>.");

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#s">First T U</a>."##
        );
    }

    #[test]
    fn a_chain_that_ends_in_a_cross_document_reference() {
        let doc = Parser::default()
            .parse("[#t]\n== T xref:other.adoc[]\n\n[#s]\n== First <<t>>\n\nSee <<s>>.");

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#s">First T other.html</a>."##
        );
    }

    /// A host that resolves the other document on its own: its answer for the
    /// reference inside `t` reaches a reference to `s` through both headings.
    /// (No Asciidoctor counterpart: the host resolver is this crate's API.)
    #[test]
    fn a_hosts_answer_for_a_cross_document_reference_reaches_the_body() {
        struct Host<'a>(CatalogResolver<'a>);

        impl ReferenceResolver for Host<'_> {
            fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
                if context.target == "other.adoc" {
                    Some(ResolvedReference::new(
                        "/docs/other/".to_owned(),
                        Some("The Other Page".to_owned()),
                    ))
                } else {
                    self.0.resolve(context)
                }
            }
        }

        let mut doc = Parser::default()
            .parse_deferred("[#t]\n== T xref:other.adoc[]\n\n[#s]\n== First <<t>>\n\nSee <<s>>.");

        let catalog = doc.catalog().clone();
        let warnings = doc.resolve_references(
            &Host(CatalogResolver::new(&catalog)),
            &HtmlInlineRenderer::new(),
        );

        assert!(warnings.is_empty());
        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#s">First T The Other Page</a>."##
        );
    }

    #[test]
    fn a_block_title_through_its_attribute_list_id() {
        let doc = Parser::default()
            .parse("[#t]\n== T\n\n[#b]\n.Title <<t>>\n----\ncode\n----\n\nSee <<b>>.");

        assert_eq!(first_paragraph(&doc), r##"See <a href="#b">Title T</a>."##);
    }

    #[test]
    fn a_block_title_through_its_block_anchor() {
        let doc = Parser::default()
            .parse("[#t]\n== T\n\n[[b]]\n.Title <<t>>\n----\ncode\n----\n\nSee <<b>>.");

        assert_eq!(first_paragraph(&doc), r##"See <a href="#b">Title T</a>."##);
    }

    /// A block title referenced by a heading: block titles are now targets of
    /// the title pass's own coordination too.
    #[test]
    fn a_block_title_from_a_heading() {
        let doc = Parser::default()
            .parse("[#t]\n== T\n\n[#b]\n.Title <<t>>\n----\ncode\n----\n\n[#r]\n== Ref <<b>>");

        assert_eq!(
            sections(&doc)[1].section_title(),
            r##"Ref <a href="#b">Title T</a>"##
        );
    }

    #[test]
    fn a_block_title_under_xrefstyle_full() {
        let doc = Parser::default().parse(
            ":xrefstyle: full\n\n[#t]\n== T\n\n[#b]\n.Title <<t>>\n====\nx\n====\n\nSee <<b>>.",
        );

        let paragraphs: Vec<_> = doc
            .descendant_blocks()
            .filter_map(|block| match block {
                Block::Simple(simple) => Some(simple.content().rendered()),
                _ => None,
            })
            .collect();

        assert_eq!(
            paragraphs.last().copied(),
            Some(r##"See <a href="#b">Example 1, &#8220;Title T&#8221;</a>."##)
        );
    }

    /// The nested reference takes the style too, inside the heading and so
    /// inside the reference to it.
    #[test]
    fn a_heading_under_xrefstyle_full() {
        let doc = Parser::default().parse(
            "= Doc\n:sectnums:\n:xrefstyle: full\n\n[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s>>.",
        );

        assert_eq!(
            first_paragraph(&doc),
            concat!(
                r##"See <a href="#s">Section 2, &#8220;First Section 1, "##,
                r##"&#8220;T&#8221;&#8221;</a>."##
            )
        );
    }

    #[test]
    fn a_footnote_that_references_the_heading() {
        let doc = Parser::default()
            .parse("[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee footnote:[Note <<s>>.] here.");

        let footnotes = doc.catalog().footnotes();
        assert_eq!(footnotes.len(), 1);
        assert_eq!(footnotes[0].text, r##"Note <a href="#s">First T</a>."##);
    }

    #[test]
    fn an_asciidoc_table_cell() {
        let doc = Parser::default()
            .parse("[#t]\n== T\n\n[#s]\n== First <<t>>\n\n[cols=\"1a\"]\n|===\n|See <<s>>.\n|===");

        let Some(Block::Table(table)) = doc
            .descendant_blocks()
            .find(|b| matches!(b, Block::Table(_)))
        else {
            panic!("expected a table");
        };

        let TableCellContent::AsciiDoc(cell) = table.body_rows()[0].cells()[0].content() else {
            panic!("expected an AsciiDoc cell");
        };

        let Block::Simple(paragraph) = &cell.blocks()[0] else {
            panic!("expected a paragraph in the cell");
        };

        assert_eq!(
            paragraph.content().rendered(),
            r##"See <a href="#s">First T</a>."##
        );
    }

    #[test]
    fn a_simple_table_cell() {
        let doc = Parser::default()
            .parse("[#t]\n== T\n\n[#s]\n== First <<t>>\n\n|===\n|See <<s>>.\n|===");

        let Some(Block::Table(table)) = doc
            .descendant_blocks()
            .find(|b| matches!(b, Block::Table(_)))
        else {
            panic!("expected a table");
        };

        let TableCellContent::Simple(content) = table.body_rows()[0].cells()[0].content() else {
            panic!("expected a simple cell");
        };

        assert_eq!(content.rendered(), r##"See <a href="#s">First T</a>."##);
    }

    #[test]
    fn a_markdown_style_blockquote() {
        let doc = Parser::default().parse("[#t]\n== T\n\n[#s]\n== First <<t>>\n\n> See <<s>>.");

        assert_eq!(first_paragraph(&doc), r##"See <a href="#s">First T</a>."##);
    }

    /// Explicit reftext wins over the title, for a reference from the body as
    /// from another heading.
    #[test]
    fn explicit_reftext_is_kept() {
        for src in [
            "[#t]\n== T\n\n[#s,reftext=Custom]\n== First <<t>>\n\n[#r]\n== Ref <<s>>\n\nSee <<s>>.",
            "[#t]\n== T\n\n[[s,Custom]]\n== First <<t>>\n\n[#r]\n== Ref <<s>>\n\nSee <<s>>.",
            // Embedded in the heading. Another heading's reference used to
            // show the title here instead.
            "[#t]\n== T\n\n== First <<t>> [[s,Custom]]\n\n[#r]\n== Ref <<s>>\n\nSee <<s>>.",
        ] {
            let doc = Parser::default().parse(src);

            assert_eq!(
                sections(&doc)[2].section_title(),
                r##"Ref <a href="#s">Custom</a>"##,
                "{src:?}"
            );
            assert_eq!(
                first_paragraph(&doc),
                r##"See <a href="#s">Custom</a>."##,
                "{src:?}"
            );
        }
    }

    #[test]
    fn explicit_link_text_is_kept() {
        let doc = Parser::default().parse("[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s,Mine>>.");

        assert_eq!(first_paragraph(&doc), r##"See <a href="#s">Mine</a>."##);
    }

    /// A duplicate ID belongs to the element that registered it first, here a
    /// heading with no cross-reference of its own, and a reference shows that
    /// heading. The duplicate keeps its own title.
    #[test]
    fn a_duplicate_id_does_not_lend_its_title() {
        let doc = Parser::default()
            .parse("[#t]\n== T\n\n[#a]\n== Plain\n\n[#a]\n== Dup <<t>>\n\nSee <<a>>.");

        assert_eq!(first_paragraph(&doc), r##"See <a href="#a">Plain</a>."##);
        assert_eq!(
            sections(&doc)[2].section_title(),
            r##"Dup <a href="#t">T</a>"##
        );
    }

    #[test]
    fn a_duplicate_block_id_does_not_lend_its_title() {
        let doc = Parser::default().parse(
            "[#t]\n== T\n\n[#b]\n.Plain\n----\none\n----\n\n[#b]\n.Dup <<t>>\n----\ntwo\n----\n\nSee <<b>>.",
        );

        assert_eq!(first_paragraph(&doc), r##"See <a href="#b">Plain</a>."##);
    }

    /// A heading's reference text leaves out its footnote markers, as it does
    /// for a heading without a cross-reference (issue #594, a deliberate
    /// difference: Asciidoctor shows `First T<sup class="footnote">[1]</sup>`).
    #[test]
    fn a_headings_footnote_marker_stays_out_of_the_reference() {
        let doc = Parser::default()
            .parse("[#t]\n== T\n\n[#s]\n== First <<t>>footnote:[note]\n\nSee <<s>>.");

        assert_eq!(first_paragraph(&doc), r##"See <a href="#s">First T</a>."##);

        // The heading keeps it.
        assert!(
            sections(&doc)[1]
                .section_title()
                .contains(r#"<sup class="footnote">"#)
        );
    }

    /// The space that sets the marker apart from the text goes with it.
    #[test]
    fn the_space_in_front_of_a_footnote_marker_stays_out_of_the_reference() {
        for (heading, expected) in [
            ("Sec footnote:[T1]", "Sec"),
            ("Sec footnote:[T1] more", "Sec more"),
            ("Secfootnote:[T1] more", "Sec more"),
            ("footnote:[T1] Sec", "Sec"),
            ("Sec footnote:[T1] footnote:[T2]", "Sec"),
        ] {
            let doc = Parser::default().parse(&format!("[#s]\n== {heading}\n\nSee <<s>>."));

            assert_eq!(
                first_paragraph(&doc),
                format!(r##"See <a href="#s">{expected}</a>."##),
                "{heading:?}"
            );
        }
    }

    /// Wherever the footnote sits in the heading.
    ///
    /// Asciidoctor leaves a footnote macro inside `<<t,…>>` text as literal
    /// text, where this crate renders the footnote. That difference is not
    /// this test's subject: it checks only that a marker the crate renders
    /// stays out of the reference.
    #[test]
    fn a_nested_footnote_marker_stays_out_of_the_reference() {
        for (heading, expected) in [
            ("== First <<t>> _a footnote:[note]_", "First T <em>a</em>"),
            ("== First <<t,a footnote:[note]>>", "First a"),
            ("== First <<t>> ((a footnote:[note]))", "First T a"),
        ] {
            let doc =
                Parser::default().parse(&format!("[#t]\n== T\n\n[#s]\n{heading}\n\nSee <<s>>."));

            assert_eq!(
                first_paragraph(&doc),
                format!(r##"See <a href="#s">{expected}</a>."##),
                "{heading:?}"
            );
        }
    }

    /// A block title's reference text keeps its footnote marker, as a block
    /// title without a cross-reference does.
    #[test]
    fn a_block_titles_footnote_marker_stays_in_the_reference() {
        let doc = Parser::default().parse(
            "[#t]\n== T\n\n[#b]\n.Title <<t>>footnote:[note]\n----\ncode\n----\n\nSee <<b>>.",
        );

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#b">Title T<sup class="footnote">[1]</sup></a>."##
        );
    }

    /// A host resolver that picks its own text for a local target keeps it.
    #[test]
    fn a_host_resolvers_own_text_wins() {
        struct Chooser<'a>(CatalogResolver<'a>);

        impl ReferenceResolver for Chooser<'_> {
            fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
                let mut resolved = self.0.resolve(context)?;
                if context.target == "s" {
                    resolved.text = Some("Chosen".to_owned());
                }
                Some(resolved)
            }
        }

        let mut doc =
            Parser::default().parse_deferred("[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s>>.");

        let catalog = doc.catalog().clone();
        doc.resolve_references(
            &Chooser(CatalogResolver::new(&catalog)),
            &HtmlInlineRenderer::new(),
        );

        assert_eq!(first_paragraph(&doc), r##"See <a href="#s">Chosen</a>."##);
    }

    /// A host resolver that sends a reference to another document keeps that
    /// answer, even when its text is the target's reference text here.
    #[test]
    fn a_host_resolvers_other_destination_wins() {
        let mut doc =
            Parser::default().parse_deferred("[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s>>.");

        let mut index = HashMap::new();
        for id in ["s", "t"] {
            let entry = doc.catalog().entry(id).unwrap();
            index.insert(
                id.to_owned(),
                ResolvedReference::from_entry(format!("elsewhere.html#{id}"), entry),
            );
        }

        doc.resolve_references(&CrossDocResolver { index }, &HtmlInlineRenderer::new());

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="elsewhere.html#s">First [t]</a>."##
        );
    }

    /// Each sweep is independent, so a second one shows the same text.
    #[test]
    fn resolving_again_shows_the_same_text() {
        let mut doc =
            Parser::default().parse_deferred("[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s>>.");

        for _ in 0..2 {
            let catalog = doc.catalog().clone();
            doc.resolve_references(&CatalogResolver::new(&catalog), &HtmlInlineRenderer::new());

            assert_eq!(first_paragraph(&doc), r##"See <a href="#s">First T</a>."##);
        }
    }

    /// A heading frozen while parsing (issue #1110) is shown frozen, as before.
    /// Asciidoctor agrees here, though for a reason of its own: a title it
    /// converts on behalf of a reference shows every reference nested in it as
    /// `[id]`.
    #[test]
    fn a_frozen_heading_is_shown_frozen() {
        let doc = Parser::default()
            .parse("[#s1]\n== <<forward>>\n\n== <<s1>>\n\n[#forward]\n== Forward\n\nSee <<s1>>.");

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#s1">[forward]</a>."##
        );
    }

    /// The first heading with an ID it lost to a duplicate keeps its own
    /// resolution, rather than the frozen one of the ID's owner.
    #[test]
    fn a_duplicate_of_a_frozen_heading_keeps_its_own_title() {
        let doc = Parser::default()
            .parse("[#b]\n== B\n\n[#c]\n== C\n\n[#a]\n== <<b>>\n\n[#a]\n== <<c>>\n\n== <<a>>");

        assert_eq!(sections(&doc)[3].section_title(), r##"<a href="#c">C</a>"##);
    }

    /// A heading that references the document title, through the document's
    /// ID: a reference to the heading shows the document title resolved too.
    /// These are a standalone Asciidoctor conversion's values, which converts
    /// the document title first.
    #[test]
    fn a_heading_that_references_the_document_title() {
        let doc = Parser::default().parse(
            "[#top]\n= Doc <<t>>\n\n[#t]\n== T\n\n[#s]\n== About <<top>>\n\nSee <<s>> and <<top>>.",
        );

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#s">About Doc T</a> and <a href="#top">Doc T</a>."##
        );
    }

    /// The same, through a reference to the document as a whole.
    #[test]
    fn a_heading_that_references_the_document_as_a_whole() {
        let doc = Parser::default()
            .parse("= Doc <<t>>\n\n[#t]\n== T\n\n[#s]\n== About <<#>>\n\nSee <<s>> and <<#>>.");

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#s">About Doc T</a> and <a href="#">Doc T</a>."##
        );
    }

    /// A document title that references the heading as well. A standalone
    /// Asciidoctor conversion converts the document title first, and with it
    /// the heading's title, for its link text, so the heading's reference to
    /// `t` is bracketed (see the module docs of `document::title_refs`). The
    /// heading and the reference from the body show that conversion too. (An
    /// embedded conversion never converts the document title, and gives
    /// `First T` for both.)
    #[test]
    fn a_document_title_that_references_the_heading_too() {
        let doc = Parser::default()
            .parse("= The <<s>>\n\n[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s>>.");

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#s">First [t]</a>."##
        );

        assert_eq!(
            sections(&doc)[1].section_title(),
            r##"First <a href="#t">[t]</a>"##
        );

        assert_eq!(
            doc.header().title(),
            Some(r##"The <a href="#s">First [t]</a>"##)
        );
    }

    /// A heading that references a document title holding a cross-document
    /// reference, referenced from a paragraph after it: the paragraph shows
    /// the heading as the heading's own conversion gave it.
    #[test]
    fn a_reference_to_a_heading_that_references_the_document() {
        let doc = Parser::default()
            .parse("[#top]\n= Doc xref:other.adoc[]\n\n[#s]\n== First <<top>>\n\nSee <<s>>.");

        assert_eq!(
            first_paragraph(&doc),
            r##"See <a href="#s">First Doc other.html</a>."##
        );
    }

    /// A footnote that references the heading, in a document whose title holds
    /// no reference.
    #[test]
    fn a_footnote_beside_a_plain_document_title() {
        let doc = Parser::default().parse(
            "= Doc\n\n[#t]\n== T\n\n[#s]\n== First <<t>>\n\nSee <<s>>.footnote:[Note <<s>>.]",
        );

        let footnotes = doc.catalog().footnotes();
        assert_eq!(footnotes.len(), 1);
        assert_eq!(footnotes[0].text, r##"Note <a href="#s">First T</a>."##);
    }
}

#[test]
fn explicit_reftext_substitution_reports_a_missing_attribute_once() {
    // The block's attribute list reports the missing attribute where it is
    // written. Applying the reftext substitutions then parses the attributed
    // quote's own attribute list, which names it again — at an offset into the
    // reference text, which is no position in the document. That second
    // report is discarded. (Asciidoctor repeats its warning every time the
    // reference text is shown; it has no location to get wrong.)
    let doc = Parser::default()
        .with_intrinsic_attribute(
            "attribute-missing",
            "warn",
            crate::parser::ModificationContext::Anywhere,
        )
        .parse(concat!(
            "= Doc\n",
            "\n",
            "[#p1,reftext=\"Ref [.{missing}]#styled#\"]\n",
            "Para one.\n",
            "\n",
            "see <<p1>> and <<p1>>\n",
        ));

    assert_eq!(
        doc.catalog().entry("p1").unwrap().reftext.as_deref(),
        Some(r#"Ref <span class="{missing}">styled</span>"#)
    );

    let warnings: Vec<_> = doc.warnings().collect();

    assert_eq!(warnings.len(), 1);

    assert_eq!(
        warnings[0].kind,
        crate::warnings::WarningKind::SkippingReferenceToMissingAttribute {
            name: "missing".to_string()
        }
    );

    assert_eq!(warnings[0].location.line(), 3);
}

/// A `reftext` attribute line and a `[[id,reftext]]` block anchor line above a
/// block other than a section: Asciidoctor writes both into the same `reftext`
/// attribute, so whichever line comes last wins. Expected values are
/// Asciidoctor 2.0.26's output.
mod block_anchor_and_reftext_attribute {
    use crate::tests::prelude::*;

    /// Parses each source and checks the rendered text of its last paragraph,
    /// which holds the cross references.
    fn assert_last_paragraphs(cases: &[(&str, &str)]) {
        for (source, expected) in cases {
            let doc = Parser::default().parse(source);
            let paragraphs = rendered_paragraphs(&doc);
            assert_eq!(
                paragraphs.last().map(String::as_str),
                Some(*expected),
                "source: {source:?}"
            );
        }
    }

    #[test]
    fn paragraph() {
        assert_last_paragraphs(&[
            (
                "[reftext=\"From Attribute\"]\n[[p1,From Block Anchor]]\nA paragraph.\n\nsee <<p1>>\n",
                r##"see <a href="#p1">From Block Anchor</a>"##,
            ),
            (
                "[[p1,From Block Anchor]]\n[reftext=\"From Attribute\"]\nA paragraph.\n\nsee <<p1>>\n",
                r##"see <a href="#p1">From Attribute</a>"##,
            ),
            (
                "[reftext=\"From Attribute\"]\n.Title\n[[p1,From Block Anchor]]\nA paragraph.\n\nsee <<p1>>\n",
                r##"see <a href="#p1">From Block Anchor</a>"##,
            ),
            (
                "[[p1,From Block Anchor]]\n// note\n[reftext=\"From Attribute\"]\nA paragraph.\n\nsee <<p1>>\n",
                r##"see <a href="#p1">From Attribute</a>"##,
            ),
        ]);
    }

    #[test]
    fn natural_cross_references() {
        assert_last_paragraphs(&[
            (
                concat!(
                    "[reftext=\"From Attribute\"]\n",
                    "[[p1,From Block Anchor]]\n",
                    "A paragraph.\n",
                    "\n",
                    "see <<From Block Anchor>> and <<From Attribute>>\n",
                ),
                concat!(
                    r##"see <a href="#p1">From Block Anchor</a> and "##,
                    r##"<a href="#From Attribute">[From Attribute]</a>"##,
                ),
            ),
            (
                concat!(
                    "[[p1,From Block Anchor]]\n",
                    "[reftext=\"From Attribute\"]\n",
                    "A paragraph.\n",
                    "\n",
                    "see <<From Block Anchor>> and <<From Attribute>>\n",
                ),
                concat!(
                    r##"see <a href="#From Block Anchor">[From Block Anchor]</a> and "##,
                    r##"<a href="#p1">From Attribute</a>"##,
                ),
            ),
        ]);
    }

    #[test]
    fn later_reftext_attribute_wins() {
        assert_last_paragraphs(&[(
            "[reftext=\"First\"]\n[reftext=\"Second\"]\n[[p1]]\nA paragraph.\n\nsee <<p1>>\n",
            r##"see <a href="#p1">Second</a>"##,
        )]);
    }

    #[test]
    fn later_id_keeps_the_anchor_reftext() {
        assert_last_paragraphs(&[(
            "[[p1,From Block Anchor]]\n[#p2]\nA paragraph.\n\nsee <<p2>> and <<p1>>\n",
            r##"see <a href="#p2">From Block Anchor</a> and <a href="#p1">[p1]</a>"##,
        )]);
    }

    #[test]
    fn anchor_reftext_is_resolved_and_substituted_once() {
        assert_last_paragraphs(&[
            (
                concat!(
                    ":os: Linux\n",
                    "\n",
                    "[reftext=\"From Attribute\"]\n",
                    "[[p1,Notes for {os}]]\n",
                    "A paragraph.\n",
                    "\n",
                    ":os: Windows\n",
                    "\n",
                    "see <<p1>> and <<Notes for Linux>>\n",
                ),
                r##"see <a href="#p1">Notes for Linux</a> and <a href="#p1">Notes for Linux</a>"##,
            ),
            (
                "[reftext=\"From Attribute\"]\n[[p1,A *b* & <c>]]\nA paragraph.\n\nsee <<p1>>\n",
                r##"see <a href="#p1">A <strong>b</strong> &amp; &lt;c&gt;</a>"##,
            ),
        ]);
    }

    #[test]
    fn other_blocks() {
        assert_last_paragraphs(&[
            (
                "[reftext=\"From Attribute\"]\n[[e1,From Block Anchor]]\n====\nBody\n====\n\nsee <<e1>>\n",
                r##"see <a href="#e1">From Block Anchor</a>"##,
            ),
            (
                "[reftext=\"From Attribute\"]\n[[t1,From Block Anchor]]\n|===\n|a\n|===\n\nsee <<t1>>\n",
                r##"see <a href="#t1">From Block Anchor</a>"##,
            ),
            (
                "[reftext=\"From Attribute\"]\n[[a1,From Block Anchor]]\nNOTE: hi\n\nsee <<a1>>\n",
                r##"see <a href="#a1">From Block Anchor</a>"##,
            ),
            (
                "[reftext=\"From Attribute\"]\n[[l1,From Block Anchor]]\n* item\n\nsee <<l1>>\n",
                r##"see <a href="#l1">From Block Anchor</a>"##,
            ),
        ]);
    }

    #[test]
    fn media_block_macro() {
        // A `reftext` inside the macro's brackets wins over both lines.
        assert_last_paragraphs(&[
            (
                concat!(
                    "[reftext=\"From Attribute\"]\n",
                    "[[m1,From Block Anchor]]\n",
                    "image::a.png[reftext=\"From Macro\"]\n",
                    "\n",
                    "see <<m1>>\n",
                ),
                r##"see <a href="#m1">From Macro</a>"##,
            ),
            (
                "[reftext=\"From Attribute\"]\n[[m1,From Block Anchor]]\nimage::a.png[]\n\nsee <<m1>>\n",
                r##"see <a href="#m1">From Block Anchor</a>"##,
            ),
        ]);
    }

    #[test]
    fn list_nested_in_a_list_item() {
        assert_last_paragraphs(&[
            (
                concat!(
                    "* item\n",
                    "+\n",
                    "[reftext=\"From Attribute\"]\n",
                    "[[l1,From Block Anchor]]\n",
                    ". nested\n",
                    "\n",
                    "see <<l1>>\n",
                ),
                r##"see <a href="#l1">From Block Anchor</a>"##,
            ),
            // The metadata lines may be split by a blank line.
            (
                concat!(
                    "* item\n",
                    "+\n",
                    "[[l1,From Block Anchor]]\n",
                    "\n",
                    "[reftext=\"From Attribute\"]\n",
                    ". nested\n",
                    "\n",
                    "see <<l1>>\n",
                ),
                r##"see <a href="#l1">From Attribute</a>"##,
            ),
            (
                concat!(
                    "* item\n",
                    "+\n",
                    "[reftext=\"From Attribute\"]\n",
                    "\n",
                    "[[l1,From Block Anchor]]\n",
                    ". nested\n",
                    "\n",
                    "see <<l1>>\n",
                ),
                r##"see <a href="#l1">From Block Anchor</a>"##,
            ),
            (
                concat!(
                    "* item\n",
                    "+\n",
                    "[[l1,From Block Anchor]]\n",
                    "\n",
                    "[.role]\n",
                    ". nested\n",
                    "\n",
                    "see <<l1>>\n",
                ),
                r##"see <a href="#l1">From Block Anchor</a>"##,
            ),
            (
                concat!(
                    "* item\n",
                    "+\n",
                    "[reftext=\"From Attribute\"]\n",
                    "[[l1,From Block Anchor]]\n",
                    "\n",
                    "[.role]\n",
                    ". nested\n",
                    "\n",
                    "see <<l1>>\n",
                ),
                r##"see <a href="#l1">From Block Anchor</a>"##,
            ),
        ]);
    }
}

#[test]
fn xrefstyle_uses_a_custom_caption() {
    let link_text = |block: &str, xrefstyle: &str| {
        let source = format!(":xrefstyle: {xrefstyle}\n\n<<t>>\n\n{block}");
        let doc = Parser::default().parse(&source);

        first_paragraph(&doc)
            .strip_prefix("<a href=\"#t\">")
            .and_then(|text| text.strip_suffix("</a>"))
            .unwrap()
            .to_owned()
    };

    for block in [
        "[#t,caption=\"Table A. \"]\n.Second\n|===\n| a\n|===",
        "[#t,caption=\"Table A. \"]\n.Second\n====\na\n====",
        "[#t,caption=\"Table A. \"]\n.Second\n----\na\n----",
        "[#t,caption=\"Table A. \"]\n.Second\nimage::a.png[]",
        "[#t]\n.Second\nimage::a.png[caption=\"Table A. \"]",
    ] {
        assert_eq!(link_text(block, "short"), "Table A", "{block}");

        assert_eq!(
            link_text(block, "full"),
            "Table A, &#8220;Second&#8221;",
            "{block}"
        );

        assert_eq!(link_text(block, "basic"), "Second", "{block}");
    }

    // Only a trailing `. ` is removed.
    let example = |caption: &str| format!("[#t,caption=\"{caption}\"]\n.Second\n====\na\n====");
    assert_eq!(link_text(&example("Case A: "), "short"), "Case A: ");
    assert_eq!(link_text(&example("Case A."), "short"), "Case A.");

    // An empty caption leaves the block without one.
    assert_eq!(link_text(&example(""), "short"), "Second");

    // An explicit reftext is used as it is.
    assert_eq!(
        link_text(
            "[#t,caption=\"Case A. \",reftext=Ref]\n.Second\n====\na\n====",
            "full"
        ),
        "Ref"
    );

    // A quote block takes no caption.
    assert_eq!(
        link_text("[#t,caption=\"Case A. \"]\n.Second\n____\na\n____", "short"),
        "Second"
    );

    // A document-wide `caption` attribute is a custom caption, too.
    let doc = Parser::default()
        .parse(":xrefstyle: short\n:caption: Global\n\n<<t>>\n\n[#t]\n.Second\n====\na\n====");

    assert_eq!(first_paragraph(&doc), "<a href=\"#t\">Global</a>");
}

/// The `nofollow` and `noopener` options of an `xref:` macro (#1835).
mod link_options {
    use crate::{Parser, tests::prelude::rendered_paragraphs};

    fn rendered(source: &str) -> String {
        rendered_paragraphs(&Parser::default().parse(source)).join("\n")
    }

    #[test]
    fn a_reference_to_another_document_takes_them() {
        for (attrs, expected) in [
            ("opts=nofollow", r#" rel="nofollow""#),
            ("options=nofollow", r#" rel="nofollow""#),
            (r#"opts="a,nofollow""#, r#" rel="nofollow""#),
            ("opts=nofollow,role=r", r#" class="r" rel="nofollow""#),
            (
                "opts=nofollow,window=_blank",
                r#" target="_blank" rel="nofollow noopener""#,
            ),
            (
                r#"opts="nofollow,noopener",window=w"#,
                r#" target="w" rel="nofollow noopener""#,
            ),
            ("opts=noopener,window=w", r#" target="w" rel="noopener""#),
            // Asciidoctor writes no `rel` for these two.
            ("opts=nofollow,window=w", r#" target="w""#),
            ("opts=noopener", ""),
        ] {
            assert_eq!(
                rendered(&format!("xref:other.adoc[T,{attrs}]")),
                format!(r#"<a href="other.html"{expected}>T</a>"#),
                "{attrs}"
            );
        }
    }

    #[test]
    fn a_footnote_keeps_them() {
        let doc = Parser::default()
            .parse("a footnote:[xref:other.adoc[T,opts=nofollow] and xref:s[]]\n\n[#s]\n== S");

        assert_eq!(
            doc.catalog().footnotes()[0].text,
            r##"<a href="other.html" rel="nofollow">T</a> and <a href="#s">S</a>"##
        );
    }

    #[test]
    fn a_reference_within_the_document_ignores_them() {
        assert_eq!(
            rendered("xref:s[T,opts=\"nofollow,noopener\"]\n\n[#s]\n== S"),
            r##"<a href="#s">T</a>"##
        );
    }

    #[test]
    fn the_shorthand_is_not_an_option() {
        assert_eq!(
            rendered("xref:other.adoc[%nofollow,role=r]"),
            r#"<a href="other.html" class="r">%nofollow</a>"#
        );
    }
}
