//! A **whole-document** differential harness for the single-pass builder.
//!
//! The builder's own corpora
//! ([`inline_builder`](crate::content::inline_builder)'s test module) drive
//! [`SubstitutionGroup::apply`](crate::content::SubstitutionGroup)
//! on a bare [`Content`](crate::content::Content), which has no document
//! catalog and so **cannot resolve cross-references**.
//!
//! That leaves one thing unverified, and it is the guarantee the whole
//! single-pass design rests on: **the tree the single-pass builder produces,
//! folded *after* cross-reference resolution has run, reproduces the
//! rendered string byte-for-byte.** Resolution is non-destructive and
//! re-resolvable by construction — an `xref` is a
//! [`Ref`](crate::inlines::Ref)`{resolved: None}` node that resolution fills in
//! place, with no template involved — for all three cases this harness
//! checks: plain cross-references, section titles (whose own document-order
//! pass mutates the title's tree), and footnote-embedded references (which
//! live in a footnote's subtree).
//!
//! This harness checks all three, over whole documents, in one parse: every
//! content location carries *both* its rendered string and its tree, so the two
//! are compared directly rather than reconstructed from a second parse.

use std::sync::Arc;

use crate::{
    Document, Parser,
    blocks::{Block, FindBlocks, IsBlock, TableCellContent, TableRow},
    content::{Content, inline_builder::fold_html},
    inlines::{Anchor, InlineNode, Stem, StyleVariant, Styled},
    parser::{HtmlInlineRenderer, InlineRenderer, ModificationContext, RenderContext},
};

/// One content location: its rendered string, and the tree the builder produced
/// for the same content.
struct Location<'a, 'src> {
    what: String,
    rendered: String,
    inlines: &'a [InlineNode<'src>],
}

/// Collects every content-bearing location in `doc` that carries a tree, in a
/// fixed document order.
fn locations<'src>(doc: &'src Document) -> Vec<Location<'src, 'src>> {
    fn cells<'src>(row: &'src TableRow<'src>, out: &mut Vec<Location<'src, 'src>>) {
        for cell in row.cells() {
            // Only inline (`Simple`) cells carry a single `Content`; an
            // `AsciiDoc` cell is a nested standalone document and is out of
            // scope for this harness.
            if let TableCellContent::Simple(content) = cell.content() {
                out.push(Location {
                    what: "table cell".to_string(),
                    rendered: content.rendered_html().to_string(),
                    inlines: content.inlines(),
                });
            }
        }
    }

    fn walk<'src>(block: &'src Block<'src>, out: &mut Vec<Location<'src, 'src>>) {
        // Every block kind that directly carries content, taken through the
        // one pair of accessors that answers for all of them
        // ([`IsBlock::rendered_html_content`] and [`IsBlock::inlines`], the
        // structured counterpart of the first — "the same blocks carry each").
        // Reading them rather than matching per variant is what keeps this
        // walk from silently narrowing: a block kind added later, or one this
        // sweep's author did not think of (a quote, an admonition, a raw
        // delimited block, a list item), is covered because it implements the
        // trait, not because it was named here.
        if let (Some(rendered), Some(inlines)) = (block.rendered_html_content(), block.inlines()) {
            out.push(Location {
                what: block.raw_context().to_string(),
                rendered: rendered.to_string(),
                inlines,
            });
        }

        // A **block title** (`.Title`) is substituted content in its own
        // right and carries its own tree, but it is not the block's content,
        // so neither accessor above reaches it. `IsBlock::title_content` is
        // the read-only counterpart of the mutable accessor the
        // document-order title pass uses.
        if let Some(title) = block.title_content() {
            out.push(Location {
                what: "block title".to_string(),
                rendered: title.rendered_html().to_string(),
                inlines: title.inlines(),
            });
        }

        // The two remaining locations that are *not* a block's own content,
        // and so are reached by none of the accessors above.
        match block {
            // A section's title: `SectionBlock` implements neither accessor
            // above (a section's own content is its children), so its title —
            // whose tree the document-order pass in `title_refs` mutates — is
            // reached only this way.
            Block::Section(section) => out.push(Location {
                what: "section title".to_string(),
                rendered: section.section_title().to_string(),
                inlines: section.section_title_inlines(),
            }),

            // A table's cells are not blocks at all.
            Block::Table(table) => {
                if let Some(header) = table.header_row() {
                    cells(header, out);
                }

                for row in table.body_rows() {
                    cells(row, out);
                }

                if let Some(footer) = table.footer_row() {
                    cells(footer, out);
                }
            }

            _ => {}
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

/// Every [`Footnote`](InlineNode::Footnote) node in `nodes`, in document order,
/// recursing into every container one can be nested inside.
fn footnote_subtrees<'a, 'src>(
    nodes: &'a [InlineNode<'src>],
    out: &mut Vec<&'a [InlineNode<'src>]>,
) {
    for node in nodes {
        match node {
            InlineNode::Footnote(footnote) => {
                // A bare reference (`footnote:id[]`) defines nothing and keeps
                // the empty subtree its node type documents; the catalog has
                // no text for it either.
                if !footnote.is_reference {
                    out.push(&footnote.children);
                }

                footnote_subtrees(&footnote.children, out);
            }

            InlineNode::Styled(styled) => footnote_subtrees(&styled.children, out),
            InlineNode::Ref(reference) => footnote_subtrees(&reference.children, out),
            InlineNode::IndexTerm(index_term) => footnote_subtrees(&index_term.children, out),

            _ => {}
        }
    }
}

/// A parser with `experimental` set, so the UI macros a fixture may carry are
/// recognized by both sides alike, and with tree building on.
fn parser() -> Parser {
    Parser::default().with_intrinsic_attribute_bool(
        "experimental",
        true,
        ModificationContext::Anywhere,
    )
}

/// Parses `source` once and asserts that folding each content location's tree
/// reproduces that location's own `rendered_html()` string — cross-references
/// resolved, section titles included, footnote texts included.
fn check_document(source: &str) -> Vec<String> {
    let mut parser = parser();
    let doc = parser.parse(source);

    let renderer = HtmlInlineRenderer::new();

    // The fold's `&Parser` supplies document render context (an image's safe
    // mode, `data-uri`, `icons`); a default one matches these fixtures, none of
    // which sets an attribute the image renderer reads.
    let fold_parser = Parser::default();

    let locations = locations(&doc);

    // Guard against a fixture that exercises nothing — and against the
    // subtler vacuity of a location whose tree is empty, which would fold to
    // the empty string and match an empty rendering.
    assert!(
        locations.iter().any(|l| !l.inlines.is_empty()),
        "document fixture folded no content for {source:?}"
    );

    for location in &locations {
        assert_eq!(
            fold_html(location.inlines, &renderer, &fold_parser.render_context()),
            location.rendered,
            "the {} fold diverged from its rendered string for {source:?}",
            location.what
        );
    }

    // A footnote's text is extracted out of the block it was written in, so it
    // reaches no `rendered_html()` string above; it is nonetheless substituted
    // inline content, and the source of a footnote node's subtree, so it folds
    // under the same invariant. The catalog's entries are in document order,
    // and so is this walk.
    let mut subtrees = vec![];

    for location in &locations {
        footnote_subtrees(location.inlines, &mut subtrees);
    }

    let catalog = doc.catalog();

    let texts: Vec<String> = catalog
        .footnotes()
        .iter()
        .map(|footnote| footnote.text.clone())
        .collect();

    let kinds = locations.iter().map(|l| l.what.clone()).collect();

    assert_eq!(
        subtrees.len(),
        texts.len(),
        "footnote subtree count differs from the catalog's for {source:?}"
    );

    for (subtree, text) in subtrees.iter().zip(texts.iter()) {
        assert_eq!(
            &fold_html(subtree, &renderer, &fold_parser.render_context()),
            text,
            "a footnote's subtree fold diverged from its registered text for {source:?}"
        );
    }

    kinds
}

#[test]
fn fold_matches_the_rendered_string_after_resolution() {
    // The corpus this harness exists for: documents whose cross-references
    // actually resolve, so the fold is exercised *after* the resolution pass
    // has mutated the tree in place.
    let mut kinds: Vec<String> = vec![];

    for source in [
        // Resolved cross-references, both spellings, in block content.
        "[[tgt]]The target paragraph.\n\nSee <<tgt>> for details.",
        "[[tgt]]Target.\n\nSee <<tgt,the target>> now.",
        "[[tgt]]Target.\n\nSee xref:tgt[the target] now.",
        // Several references, one unresolved, so both branches of the fold's
        // `resolved` handling are reached in one document.
        "[[a]]First.\n\n[[b]]Second.\n\nSee <<a>>, <<b>>, and <<missing>>.",
        // A reference resolving to a *section*, whose destination text is the
        // heading's own reference text — the title pass's own output.
        "== Install\n\nSee <<_install>> for details.",
        "[#setup]\n== Set Up\n\nSee <<setup>> and <<setup,the setup>>.",
        // Forward and circular references between headings, which is why the
        // title pass exists at all.
        "[#one]\n== See <<two>>\n\nBody.\n\n[#two]\n== See <<one>>\n\nBody.",
        // A reference inside a rendered span, and one inside a formatted
        // heading — resolution has to reach into the span's children.
        "[[tgt]]Target.\n\nSee *the <<tgt>> here*.",
        "[[tgt]]Target.\n\n== A *bold* <<tgt>> heading\n\nBody.",
        // Footnote-embedded cross-references, resolved and unresolved: the
        // reference lives in the footnote's own subtree.
        "[[tgt]]The target.\n\nA claim.footnote:[see <<tgt>> for details]",
        "A claim.footnote:[see <<missing>>]",
        "[[a]]A.\n\n[[b]]B.\n\nSee <<a>>.footnote:[and also <<b>>] and <<b>>.",
        // A footnote in a heading, beside a reference to that heading.
        "[#sect]\n== Section footnote:[a note]\n\nSee <<sect>>.",
        // Document-wide `xrefstyle`, which only shows on a reference whose
        // target carries a signifier (hence `:sectnums:`). The effective style
        // is a *document-order* fact — a `:xrefstyle:` line rebinds it for
        // everything after it — so these are what pin that the node carries the
        // style in effect where the reference was written rather than the fold
        // asking the document for it. Both spellings, and both the set and the
        // rebound state.
        ":sectnums:\n:xrefstyle: full\n\n== Install\n\nSee <<_install>> and xref:_install[].",
        ":sectnums:\n\n== Install\n\nSee <<_install>>.\n\n:xrefstyle: full\n\nAgain <<_install>>.",
        ":sectnums:\n:xrefstyle: full\n\n== Install\n\nSee <<_install>>.\n\n:xrefstyle: short\n\nAgain <<_install>>.",
        // A macro-level `xrefstyle=` beside a document-wide one it overrides.
        ":sectnums:\n:xrefstyle: full\n\n== Install\n\nSee xref:_install[xrefstyle=short].",
        // A footnote nested in a child that falls between two of its level's
        // own: the catalog's footnote list is in document order, so this
        // fixture fails on the *subtree-to-text* pairing — not only on the
        // fold — if the numbering order slips.
        "before footnote:[a] *span footnote:[b]* after footnote:[c]",
        "before footnote:[a] ((a term footnote:[b])) after footnote:[c]",
        // Footnote texts carrying their own inline constructs.
        "A claim.footnote:[the *strong* and _soft_ evidence]",
        "A claim.footnote:[see link:https://example.org[the source]]",
        // A named footnote defined once and referenced again: the reference
        // defines nothing, so it contributes no subtree.
        "Named.footnote:disc[a *discussion*] then footnote:disc[].",
        // Table cells, which carry their own `Content` and their own trees.
        "|===\n|A *bold* cell |A `code` cell\n|===",
        // Block titles, which carry their own tree — including one whose own
        // cross-reference the document-order title pass resolves, on each of
        // the block kinds that can carry one.
        "[[tgt]]Target.\n\n.A *bold* title with <<tgt>>\nA paragraph.",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\n|===\n|cell\n|===",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\n====\nAn example.\n====",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\n----\nlisting\n----",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\n* An item",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\nimage::pic.png[Alt]",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\n[NOTE]\n====\nnote body\n====",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\n[quote]\n____\nquoted\n____",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\n'''",
        "[[tgt]]Target.\n\n.A title with <<tgt>>\ntoc::[]",
        "[[tgt]]Target.\n\n|===\n|See <<tgt>> here\n|===",
        // Nested blocks, so the walk's recursion is exercised.
        "====\nAn example with *bold*.\n\nAnd a second para.\n====",
        "* A *list* item\n* Another with <<tgt>>\n\n[[tgt]]Target.",
        // The other content-bearing block kinds the walk reaches through
        // `IsBlock` rather than by name: a quote, an admonition, the raw
        // delimited blocks (whose verbatim groups run a *different* step
        // selection through `build_for_group`), a media block's own alt text,
        // and a list's principal text beside its attached blocks.
        "[quote,Author]\n____\nA quote with *bold* and <<tgt>>.\n____\n\n[[tgt]]Target.",
        "____\nA bare quote with `code` and an image:q.png[Q].\n____",
        "NOTE: An admonition with *bold* and a link:n.html[note].",
        "[NOTE]\n====\nA block admonition with <<tgt>>.\n====\n\n[[tgt]]Target.",
        "----\nlisting with a < b and *no* quotes\n----",
        "....\nliteral with a < b and *no* quotes\n....",
        "[source,rust]\n----\nlet x = a < b; // <1>\n----\n<1> A callout.",
        "++++\n<p>passthrough with a < b</p>\n++++",
        // A media block carries a tree, but an empty one — its alt text lives
        // in the attribute list, not in inline content — so it rides beside a
        // paragraph rather than standing alone, which the non-vacuity guard
        // would (rightly) reject.
        "image::pic.png[An *alt* text]\n\nA *para* beside it.",
        "* Principal *text*\n+\nAn attached para with <<tgt>>.\n\n[[tgt]]Target.",
        "term:: A *definition* with <<tgt>>.\n\n[[tgt]]Target.",
        // Plain documents, so the harness is not only about references.
        "First *para* here.\n\nSecond _para_ with `code` and (C).",
        "== Heading\n\nBody with an image:x.png[Alt] and a kbd:[Ctrl,T].",
        // A preamble: content before the first section title, wrapped in its
        // own compound block. A preamble is only synthesized when the
        // document has a title (`Document::parse`), which every other
        // fixture above omits. `Preamble` carries no content and no title
        // directly (its own `IsBlock::rendered_html_content`/`inlines`/
        // `title_content` all return `None`), so it contributes no location of
        // its own — but this is still the only fixture that reaches that arm
        // of the walk's dispatch. The intro paragraph inside it is what still
        // shows up as `paragraph`, via the walk's own recursion into its
        // children.
        "= Doc Title\n\nIntro *para* before any heading.\n\n== Heading\n\nBody.",
    ] {
        kinds.extend(check_document(source));
    }

    // The walk reads `IsBlock` rather than matching per variant, which is what
    // keeps it from silently narrowing. Pin the whole set of location kinds
    // the corpus reaches, rather than a hand-picked few: a walk that stopped
    // visiting a kind, or a fixture that stopped producing one, shrinks this
    // set and fails here instead of passing over a location nobody looked at.
    //
    // The four beyond `paragraph` / `section title` / `table cell` are what
    // reading the trait added — the raw-delimited family (`listing`,
    // `literal`, `pass`, whose verbatim groups run a *different* step
    // selection through `build_for_group`) and an inline `admonition`. A
    // *quote* block is not among them and needs no fixture of its own: like
    // every compound delimited block it carries no content directly, and the
    // paragraphs inside it are reached by this walk's own recursion.
    kinds.sort();
    kinds.dedup();

    assert_eq!(
        kinds,
        [
            "admonition",
            "block title",
            "listing",
            "literal",
            "paragraph",
            "pass",
            "section title",
            "table cell",
        ]
    );

    // And the property the corpus above exists to exercise, asserted directly
    // so the sweep cannot pass by never reaching a resolved reference at all.
    // Both branches of the fold's `resolved` handling are covered: a reference
    // that resolved carries its destination and its text, and one that did not
    // carries the bracketed fallback.
    let mut parser = parser();
    let doc = parser.parse("[[tgt]]Target.\n\nSee <<tgt,the target>> and <<missing>>.");

    let folded: Vec<String> = locations(&doc)
        .iter()
        .map(|l| {
            fold_html(
                l.inlines,
                &HtmlInlineRenderer::new(),
                &Parser::default().render_context(),
            )
        })
        .collect();

    assert!(
        folded
            .iter()
            .any(|f| f.contains(r##"<a href="#tgt">the target</a>"##)),
        "the sweep never reached a resolved reference: {folded:?}"
    );

    assert!(
        folded.iter().any(|f| f.contains("[missing]")),
        "the sweep never reached an unresolved reference: {folded:?}"
    );
}

#[test]
fn a_stateful_renderer_is_not_required_for_the_fold() {
    // The fold takes the renderer as an argument, so the same tree renders
    // through a second, independently-constructed renderer to the same bytes —
    // the property `render_with` rests on. Driven here on
    // a document whose references resolve, since that is this harness's own
    // subject.
    let mut parser = parser();
    let doc = parser.parse("[[tgt]]Target.\n\nSee <<tgt>> and *bold* and footnote:[a note].");

    let fold_parser = Parser::default();

    for location in locations(&doc) {
        let once = fold_html(
            location.inlines,
            &HtmlInlineRenderer::new(),
            &fold_parser.render_context(),
        );
        let twice = fold_html(
            location.inlines,
            &HtmlInlineRenderer::new(),
            &fold_parser.render_context(),
        );

        assert_eq!(once, twice);
        assert_eq!(once, location.rendered);
    }

    // And through a renderer handed out as a shared `Arc`, which is how
    // `Parser::with_inline_renderer` installs one.
    let shared: Arc<HtmlInlineRenderer> = Arc::new(HtmlInlineRenderer::new());

    for location in locations(&doc) {
        assert_eq!(
            fold_html(
                location.inlines,
                shared.as_ref(),
                &fold_parser.render_context()
            ),
            location.rendered
        );
    }
}

// The document-attribute state each content retains for the fold that runs
// *after* resolution.

#[test]
fn document_stays_send_and_sync() {
    // A consumer that parses on one thread and renders on another — or that
    // parses many documents on worker threads and collects them to build a
    // site-wide cross-reference index — depends on this. Nothing else pins
    // it: any `Rc` or `Cell`-family field added under `Document` would take
    // it away silently. (`Parser`, by contrast, is `Send` but deliberately not
    // `Sync`; see its "Threads" docs and the assertions beside it.)
    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}

    assert_send::<crate::Document>();
    assert_sync::<crate::Document>();
}

#[test]
fn every_substituted_content_retains_its_render_snapshot() {
    use crate::blocks::Block;

    // Retention is unconditional: `Content::render_with` folds *any* content
    // through a caller's renderer, later than the parse, and the fold consults
    // the document attributes that were in effect where the content was
    // written, and the path resolver and file handlers the parse was
    // configured with. Narrowing this to the contents the crate itself
    // re-renders would make that public API silently wrong for exactly the
    // documents that rebind an attribute mid-flight. The snapshot is
    // `Arc`-shared internally, so each one allocates nothing beyond its box.
    let mut parser = crate::Parser::default();

    let doc = parser.parse("[[tgt]]Plain paragraph.\n\nSee <<tgt>> and <<missing>>.");

    let retained: Vec<bool> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content().render_snapshot().is_some()),
            _ => None,
        })
        .collect();

    assert_eq!(retained, vec![true, true]);

    // Including content with no cross-reference anywhere, which the crate
    // never re-renders on its own.
    let doc = parser.parse("Just prose with an image:x.png[X].");

    let Some(Block::Simple(simple)) = doc.child_blocks().next() else {
        panic!("expected a simple block");
    };

    assert!(simple.content().render_snapshot().is_some());
}

#[test]
fn each_content_retains_the_attributes_of_its_own_point_in_the_document() {
    use crate::blocks::Block;

    // The reason the context is taken during the parse rather than
    // reconstructed at resolution time. Document attributes are mutable parse
    // state: `:imagesdir:` rebinds for everything after it, so the value in
    // effect at the *end* of a document is not generally the value in effect
    // where a given content was written.
    //
    // Two cross-reference-bearing paragraphs straddling a `:imagesdir:` line
    // must therefore disagree about it — which is exactly what a fold running
    // after resolution has to reproduce, and what a single end-of-parse
    // snapshot could not.
    let mut parser = crate::Parser::default();

    let doc = parser.parse(concat!(
        "[[tgt]]Target.\n\n",
        "First <<tgt>>.\n\n",
        ":imagesdir: img\n\n",
        "Second <<tgt>>.",
    ));

    let dirs: Vec<String> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => simple.content().render_snapshot(),
            _ => None,
        })
        .map(|snapshot| {
            snapshot
                .attributes()
                .attribute_value("imagesdir")
                .as_maybe_str()
                .unwrap_or("<unset>")
                .to_string()
        })
        .collect();

    // Every content retains, so the anchor-bearing paragraph is here too; the
    // point is that the two straddling the `:imagesdir:` line disagree.
    assert_eq!(
        dirs,
        vec![
            "<unset>".to_string(),
            "<unset>".to_string(),
            "img".to_string()
        ]
    );
}

// A deferred content's rendering is a fold of its tree, taken at the end of
// resolution. The golden-HTML assertions across the suite pin its bytes.

#[test]
fn at_least_one_fold_was_authoritative() {
    use crate::blocks::Block;
    // The tree, not just the rendered string, carries resolution's answer: a
    // resolved cross-reference is installed back into its own node, which is
    // what `Content::refold` folds the rendering from. Pinned directly.
    use crate::inlines::{InlineNode, RefVariant};

    let mut parser = parser();
    let doc = parser.parse("[[tgt]]Target.\n\nSee <<tgt>>.");

    let has_resolved_xref = doc.child_blocks().any(|block| {
        let Block::Simple(simple) = block else {
            return false;
        };

        simple.content().inlines().iter().any(|node| {
            matches!(node, InlineNode::Ref(reference)
                if reference.variant == RefVariant::Xref && reference.resolved.is_some())
        })
    });

    assert!(
        has_resolved_xref,
        "expected the tree to carry the resolved cross-reference the fold reads"
    );
}

#[test]
fn resolution_renders_a_deferred_content_once() {
    use crate::parser::{CatalogResolver, InlineRenderer, XrefRenderParams};

    // A renderer is a host-supplied trait object, so *how many times* it is
    // called during one resolution pass is observable — a stateful one (a
    // recorder, a numbering backend, anything counting its own callbacks) sees
    // whatever this pass does.
    //
    // Both renderings exist: the template's (`render_xref_template`, in the
    // title pass) and the tree's (`refold`). Exactly one of them runs for any
    // given content — whichever is authoritative for it — rather than one
    // running and then being overwritten by the other.
    #[derive(Debug, Default)]
    struct CountingRenderer {
        xrefs: std::sync::atomic::AtomicUsize,
    }

    impl InlineRenderer for CountingRenderer {
        fn render_xref(
            &self,
            params: &XrefRenderParams,
            context: &RenderContext,
            dest: &mut String,
        ) {
            self.xrefs
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            HtmlInlineRenderer::new().render_xref(params, context, dest);
        }
    }

    // Two cross-references, so a doubled pass reads 4 rather than 2 and the
    // assertion cannot pass by an off-by-one coincidence.
    let mut parser = parser();
    let mut doc = parser.parse_deferred("[[tgt]]Target.\n\nSee <<tgt>> and <<tgt>> again.");

    let catalog = doc.catalog().clone();
    let resolver = CatalogResolver::new(&catalog);
    let counting = CountingRenderer::default();

    doc.resolve_references(&resolver, &counting);

    assert_eq!(
        counting.xrefs.load(std::sync::atomic::Ordering::Relaxed),
        2,
        "resolution rendered this content's cross-references more than once"
    );
}

#[test]
fn a_folded_heading_keeps_the_cross_title_coordination() {
    // A title's rendering is a fold of its tree too, taken by the
    // document-order pass (`title_refs`) in place of the template render it
    // used to do — not after it, since that string is also the link text a
    // reference *to* this title splices in, and computing both would put every
    // deferred title through a host renderer twice.
    //
    // What makes a title its own case is the coordination: the pass resolves
    // titles in document order and lets one title's rendering become another's
    // reference text, breaking cycles the way Asciidoctor does. That survives
    // the fold because it rides on the *destination* — a `ResolvedReference`
    // carries the text the pass computed, the mirror installs it on the node,
    // and `fold_xref` reads it there — rather than on the template.
    //
    // So the oracle here is the coordinated answer itself, not the title's own
    // template: a title's deferred segments are never resolved in place (the
    // pass resolves a clone), so rendering that template would give the
    // *uncoordinated* fallback and prove nothing.
    let cases = [
        // A forward reference: `<<second>>` names a heading parsed later, whose
        // reference text is its own title. The uncoordinated answer is
        // `[second]`.
        (
            "== See <<second>>\n\nBody.\n\n[[second]]\n== The Second\n\nMore.",
            vec![r##"See <a href="#second">The Second</a>"##, "The Second"],
        ),
        // A cycle: computing `a` recurses into `b`, which reaches `a` while it
        // is still in progress and falls back to the bracketed `[a]` rather
        // than recursing forever. `b`'s rendering is then spliced into `a`'s as
        // link text, where the renderer drops the nested anchor.
        (
            "[[a]]\n== A cites <<b>>\n\nBody.\n\n[[b]]\n== B cites <<a>>\n\nMore.",
            vec![
                r##"A cites <a href="#b">B cites [a]</a>"##,
                r##"B cites <a href="#a">[a]</a>"##,
            ],
        ),
        // A footnote inside a heading: its embedded reference is re-homed out
        // of the title's own template, so the two correlation lists partition.
        (
            "[[tgt]]Target.\n\n== A Heading.footnote:[see <<tgt>>]\n\nBody.",
            vec![concat!(
                "A Heading.",
                r##"<sup class="footnote">[<a id="_footnoteref_1" class="footnote" "##,
                r##"href="#_footnotedef_1" title="View footnote.">1</a>]</sup>"##
            )],
        ),
    ];

    for (source, expected) in cases {
        let mut parser = parser();
        let doc = parser.parse(source);

        let headings: Vec<String> = doc
            .child_blocks()
            .filter_map(|block| match block {
                crate::blocks::Block::Section(section) => Some(section.section_title().to_string()),
                _ => None,
            })
            .collect();

        assert_eq!(headings, expected, "for {source:?}");
    }
}

#[test]
fn the_title_pass_renders_each_title_once() {
    use crate::parser::{CatalogResolver, InlineRenderer, XrefRenderParams};

    // The title-side counterpart of
    // `resolution_renders_a_deferred_content_once`, and the property that
    // makes the fold a *replacement* for the document-order pass's template
    // render rather than an addition to it.
    //
    // The pass needs each title's rendering while it runs — it is the link text
    // a reference to that title splices in — so the fold has to happen inside
    // `compute`, in place of `render_xref_template`. Folding after the pass
    // instead (in its write-back walk, the obvious place) would leave both, and
    // every deferred title would reach a host renderer twice.
    #[derive(Debug, Default)]
    struct CountingRenderer {
        xrefs: std::sync::atomic::AtomicUsize,
    }

    impl InlineRenderer for CountingRenderer {
        fn render_xref(
            &self,
            params: &XrefRenderParams,
            context: &RenderContext,
            dest: &mut String,
        ) {
            self.xrefs
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            HtmlInlineRenderer::new().render_xref(params, context, dest);
        }
    }

    // Two headings, one cross-reference each, and neither references the other
    // — so the pass has no reason to render either more than once and the count
    // is exactly the number of cross-references.
    let mut parser = parser();
    let mut doc = parser.parse_deferred(concat!(
        "[[tgt]]Target.\n\n",
        "== First sees <<tgt>>\n\n",
        "Body.\n\n",
        "== Second sees <<tgt>>\n\n",
        "More.",
    ));

    let catalog = doc.catalog().clone();
    let resolver = CatalogResolver::new(&catalog);
    let counting = CountingRenderer::default();

    doc.resolve_references(&resolver, &counting);

    assert_eq!(
        counting.xrefs.load(std::sync::atomic::Ordering::Relaxed),
        2,
        "the document-order title pass rendered a title more than once"
    );
}

/// A backend that renders strong emphasis its own way and inherits everything
/// else, so a fold through it is visibly not the built-in HTML fold.
#[derive(Debug)]
struct BracketStrong;

impl InlineRenderer for BracketStrong {
    fn render_styled(
        &self,
        styled: &Styled<'_>,
        body: &str,
        context: &RenderContext,
        dest: &mut String,
    ) {
        if styled.variant == StyleVariant::Strong {
            dest.push_str("**");
            dest.push_str(body);
            dest.push_str("**");
            return;
        }

        HtmlInlineRenderer::new().render_styled(styled, body, context, dest);
    }
}

#[test]
fn render_with_reproduces_the_built_in_html_rendering() {
    // `rendered_html()` is the cached default-HTML fold of the same tree, so
    // folding it again through the built-in renderer must agree byte for byte.
    let mut parser = crate::Parser::default();
    let doc = parser.parse("A *bold* word and a https://example.org[link].");

    let Some(crate::blocks::Block::Simple(simple)) = doc.child_blocks().next() else {
        panic!("expected a simple block");
    };

    assert_eq!(
        simple.content().render_with(&HtmlInlineRenderer::new()),
        simple.content().rendered_html()
    );
}

#[test]
fn render_with_drives_a_caller_supplied_backend() {
    // The capability itself: one parse, a second rendering through a backend
    // that is not the built-in HTML one, with no reparse and no parser
    // reconfiguration.
    let mut parser = crate::Parser::default();
    let doc = parser.parse("A *bold* word.");

    let Some(crate::blocks::Block::Simple(simple)) = doc.child_blocks().next() else {
        panic!("expected a simple block");
    };

    assert_eq!(
        simple.content().render_with(&BracketStrong),
        "A **bold** word."
    );

    // The cached default rendering is untouched by the custom fold.
    assert_eq!(
        simple.content().rendered_html(),
        "A <strong>bold</strong> word."
    );
}

/// A backend that renders each anchor and STEM expression from the node it is
/// handed, so a test can see what reached it.
#[derive(Debug)]
struct NodeEcho;

impl InlineRenderer for NodeEcho {
    fn render_anchor(
        &self,
        anchor: &Anchor<'_>,
        reftext: Option<&str>,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        dest.push_str(&format!(
            "[anchor {} {:?} biblio={}]",
            &*anchor.id, reftext, anchor.is_bibliography
        ));
    }

    fn render_stem(&self, stem: &Stem<'_>, _context: &RenderContext, dest: &mut String) {
        dest.push_str(&format!("[{:?} {}]", stem.notation, &*stem.value));
    }

    fn render_styled(
        &self,
        styled: &Styled<'_>,
        body: &str,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        dest.push_str(&format!(
            "[{:?}/{:?} id={:?} roles={:?} {body}]",
            styled.variant,
            styled.form,
            styled.id.as_deref(),
            styled.roles.iter().map(|r| &**r).collect::<Vec<_>>(),
        ));
    }
}

#[test]
fn render_with_hands_the_backend_the_node() {
    let mut parser = crate::Parser::default();
    let doc = parser.parse(
        "[[a1,Ref Text]]x [#i.r]*b* __e__ latexmath:[p < q] stem:[a].\n\n[bibliography]\n* [[[bib]]] Entry\n",
    );

    let mut blocks = doc.child_blocks();

    let Some(crate::blocks::Block::Simple(simple)) = blocks.next() else {
        panic!("expected a simple block");
    };

    assert_eq!(
        simple.content().render_with(&NodeEcho),
        "[anchor a1 Some(\"Ref Text\") biblio=false]x \
         [Strong/Constrained id=Some(\"i\") roles=[\"r\"] b] \
         [Emphasis/Unconstrained id=None roles=[] e] \
         [LatexMath p &lt; q] [AsciiMath a]."
    );

    let Some(crate::blocks::Block::List(list)) = blocks.next() else {
        panic!("expected a list");
    };

    let Some(crate::blocks::Block::ListItem(item)) = list.child_blocks().next() else {
        panic!("expected a list item");
    };

    let Some(crate::blocks::Block::Simple(principal)) = item.child_blocks().next() else {
        panic!("expected the item's principal text");
    };

    assert_eq!(
        principal.content().render_with(&NodeEcho),
        "[anchor bib None biblio=true][bib] Entry"
    );
}

#[test]
fn render_with_uses_the_attributes_the_content_was_parsed_under() {
    // The reason a content retains its own attribute snapshot. `icons` is a
    // fold-time input, and this document rebinds it *after* the first block:
    // rendering that block later must still see the value in effect where it
    // was written, not the parser's end-of-document state.
    let mut parser = crate::Parser::default();
    let doc = parser.parse(":icons: font\n\nicon:home[]\n\n:icons:\n\nicon:home[]\n");

    // The `:icons:` lines are themselves blocks, so take the paragraphs only.
    let paragraphs: Vec<_> = doc
        .child_blocks()
        .filter_map(|block| match block {
            crate::blocks::Block::Simple(simple) => Some(simple.content()),
            _ => None,
        })
        .collect();

    assert_eq!(paragraphs.len(), 2);

    let render = |content: &Content<'_>| content.render_with(&HtmlInlineRenderer::new());

    let first = render(paragraphs[0]);
    let second = render(paragraphs[1]);

    // Written under `icons=font`: a font icon, not an image.
    assert!(first.contains("fa-home"), "{first}");
    assert!(!first.contains("<img"), "{first}");

    // Written after `icons` was rebound: an image.
    assert!(second.contains("<img"), "{second}");
}

#[test]
fn render_with_returns_the_literal_text_of_a_content_with_no_tree() {
    // A `Content` built straight from a span — the public `From<Span>` impl —
    // has never been substituted: there is no tree to fold, and no retained
    // attributes to fold it under. Its literal text is the honest answer.
    let content = crate::content::Content::from(crate::Span::new("Not interpreted *at all*."));

    assert!(content.inlines().is_empty());

    assert_eq!(
        content.render_with(&BracketStrong),
        "Not interpreted *at all*."
    );
}

#[test]
fn render_with_uses_the_configuration_the_content_was_parsed_under() {
    // `render_with` takes no parser: a content retains the parse's path
    // resolver and file handlers alongside its document attributes. Reshaping
    // the parser after the parse, or dropping it, therefore cannot change how
    // the content renders.
    #[derive(Debug)]
    struct CdnPathResolver;

    impl crate::parser::PathResolver for CdnPathResolver {
        fn web_path(&self, target: &str, _start: Option<&str>) -> String {
            format!("https://cdn.example.com/{target}")
        }
    }

    let mut parser = crate::Parser::default().with_path_resolver(CdnPathResolver);
    let doc = parser.parse("image:tiger.png[tiger]");

    // Reconfiguring copies the parser's configuration on write, so the
    // content's retained resolver is untouched; dropping the parser then
    // leaves the content holding the only reference to it.
    let parser = parser.with_path_resolver(crate::parser::DefaultPathResolver::default());
    drop(parser);

    let Some(content) = doc.child_blocks().find_map(|block| match block {
        crate::blocks::Block::Simple(simple) => Some(simple.content()),
        _ => None,
    }) else {
        panic!("expected a simple block");
    };

    let rendered = content.render_with(&HtmlInlineRenderer::new());

    assert!(
        rendered.contains(r#"src="https://cdn.example.com/tiger.png""#),
        "{rendered}"
    );
}
