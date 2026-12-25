//! Integration tests for the **production inline tree** — the
//! [`InlineNode`](crate::inlines::InlineNode) tree every parse builds for each
//! [`Content`](crate::content::Content) and exposes through
//! [`IsBlock::inlines`](crate::blocks::IsBlock) — and for the resolution
//! machinery that installs cross-reference destinations back into it.
//!
//! This began life as `inline_recorder.rs`, the corpus for a since-retired
//! `RecordingRenderer` that recovered a tree from the string pipeline's
//! rendered output. That recorder retired along with the string pipeline it
//! wrapped; its corpus tests, which compared
//! its tree against that pipeline's own bytes, could only ever compare the
//! pipeline against itself once both were gone, so they went with it. What
//! stayed is everything here: tests whose subject is the single-pass
//! builder's tree as production builds, resolves, and re-folds it.

use crate::{
    Document, Parser, Span,
    blocks::{Block, FindBlocks},
    content::Content,
    inlines::{CharRef, Footnote, InlineNode, Ref, RefVariant, SpanForm, StyleVariant},
    parser::{
        InlineRenderer, ReferenceResolver, RenderContext, ResolutionContext, ResolvedReference,
        SpecialCharacter,
    },
};

/// Collects the rendered inline content of every content-bearing location in
/// `doc`, in a fixed document order.
fn collect_rendered(doc: &Document) -> Vec<String> {
    use crate::blocks::{Block, IsBlock, TableCellContent, TableRow};

    fn cells(row: &TableRow<'_>, out: &mut Vec<String>) {
        for cell in row.cells() {
            // Only inline (`Simple`) cells carry a single `Content`; an
            // `AsciiDoc` cell is a nested standalone document and is out of
            // scope for this harness.
            if let TableCellContent::Simple(content) = cell.content() {
                out.push(content.rendered().to_string());
            }
        }
    }

    fn walk(block: &Block<'_>, out: &mut Vec<String>) {
        if let Some(title) = block.title() {
            out.push(title.to_string());
        }

        match block {
            Block::Simple(simple) => out.push(simple.content().rendered().to_string()),

            Block::Section(section) => out.push(section.section_title().to_string()),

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

/// Collects the first simple block's content from a parsed document.
fn first_simple_inlines<'a>(doc: &'a Document) -> &'a [InlineNode<'a>] {
    use crate::blocks::Block;

    for block in doc.child_blocks() {
        if let Block::Simple(simple) = block {
            return simple.content().inlines();
        }
    }

    panic!("no simple block found");
}

/// The rendered (string-pipeline) content of the first simple block in `doc` —
/// the counterpart of [`first_simple_inlines`], for a test that pins both
/// views of the same content.
fn first_simple_rendered(doc: &Document) -> &str {
    use crate::blocks::Block;

    for block in doc.child_blocks() {
        if let Block::Simple(simple) = block {
            return simple.content().rendered();
        }
    }

    panic!("no simple block found");
}

/// Every construct whose tree the builder can produce without consulting a
/// renderer — which is everything except the two shapes that run an arbitrary
/// substitution list and the footnote, whose catalog entry the build has to
/// *render* to register (see
/// [`a_footnotes_catalog_entry_is_rendered_while_building`]).
const RENDERER_FREE_CONSTRUCTS: &[&str] = &[
    "a < b",
    "++a < b++",
    "+++a < b+++",
    "$$a < b$$",
    "+a < b+",
    "pass:[a < b]",
    "[.role]#a < b#",
    "[.a<b]#x#",
    "[x-]++a < b++",
    "image:x.png[a < b]",
    "link:x.html[a < b]",
    "<<tgt,a < b>>",
    "kbd:[Ctrl+T] and a < b",
    "a < b -- c (C) d",
];

/// A renderer that reports, through its own output, how many times it has been
/// called — the only way to observe an `Arc<dyn InlineRenderer>`,
/// which cannot be downcast to read a counter field.
#[derive(Debug, Default)]
struct OrdinalRenderer {
    calls: std::sync::atomic::AtomicUsize,
}

impl InlineRenderer for OrdinalRenderer {
    fn render_special_character(
        &self,
        _type_: SpecialCharacter,
        _context: &RenderContext,
        dest: &mut String,
    ) {
        let call = self
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        dest.push_str(&format!("[{call}]"));
    }
}

/// Builds `source`'s tree and returns how many times the build consulted
/// `parser`'s renderer.
fn renderer_calls_while_building(source: &str) -> usize {
    let parser = Parser::default().with_inline_renderer(OrdinalRenderer::default());

    let _ = crate::content::inline_builder::build(crate::Span::new(source), &parser, None);

    let mut probe = String::new();
    parser.renderer.render_special_character(
        crate::parser::SpecialCharacter::Lt,
        &parser.render_context(),
        &mut probe,
    );

    // The probe is itself a call, so its ordinal is one more than the build's.
    probe
        .trim_matches(|c: char| !c.is_ascii_digit())
        .parse::<usize>()
        .expect("the probe reports its own ordinal")
        - 1
}

#[test]
fn building_the_tree_does_not_consult_the_documents_renderer() {
    // The tree is a *derived* artifact, so building it must not be observable.
    // A renderer with state is how "observable" gets measured — any call the
    // build makes shifts a *later block's* rendered output under a renderer
    // that has done nothing wrong.
    //
    // Measured at `build` rather than at `parse`, deliberately. A whole parse
    // legitimately calls the renderer, to fold the tree, and for some
    // constructs more than once. Counting the build alone asks the one question
    // that matters: does building add any?
    for source in RENDERER_FREE_CONSTRUCTS {
        assert_eq!(
            renderer_calls_while_building(source),
            0,
            "building the tree for {source:?} consulted the renderer"
        );
    }
}

#[test]
fn the_three_non_specialcharacters_bodies_still_consult_the_renderer() {
    // The documented complement, pinned so it is a decision rather than a gap.
    // Three shapes, each for the same underlying reason: their value is not a
    // *specialcharacters* body, so no `RawForm` describes it and it has to be
    // computed at build time, against the parse's renderer.
    //
    //   - `pass:c,q[…]` and `stem:[…]` each run an **arbitrary substitution
    //     list**, which is a whole pipeline.
    //   - a bare `+…+` body enclosing an already-extracted construct
    //     interleaves escaped text with that construct's own **fold** bytes,
    //     which is a mixture rather than a form.
    //
    // All three owe `render_with` the same debt every frozen value on this
    // branch does, and when that lands this test is what should start
    // failing.
    for source in ["pass:c[a < b]", "stem:[x < y]", "+a $$b < c$$ d+"] {
        let calls = renderer_calls_while_building(source);

        assert!(
            calls > 0,
            "expected {source:?} to still consult the renderer while building, got {calls}"
        );
    }
}

/// Applies `source`'s whole substitution group — both passes and the fold —
/// and returns how many times that consulted `parser`'s renderer.
///
/// The sibling of [`renderer_calls_while_building`], which counts the build
/// alone. This one counts everything, which is the only way to see a body
/// being substituted an extra *time* rather than an extra *way*.
fn renderer_calls_while_applying(source: &str) -> usize {
    let parser = Parser::default().with_inline_renderer(OrdinalRenderer::default());
    let mut content = crate::content::Content::from_span(crate::Span::new(source));

    crate::content::SubstitutionGroup::Normal.apply(&mut content, &parser, None);

    let mut probe = String::new();
    parser.renderer.render_special_character(
        crate::parser::SpecialCharacter::Lt,
        &parser.render_context(),
        &mut probe,
    );

    probe
        .trim_matches(|c: char| !c.is_ascii_digit())
        .parse::<usize>()
        .expect("the probe reports its own ordinal")
        - 1
}

#[test]
fn a_passthrough_body_is_substituted_once_per_apply() {
    // A passthrough body reaches the renderer exactly once per `apply`,
    // pinned.
    //
    // `passthrough_text` builds and folds the body's own tree rather than
    // re-entering `SubstitutionGroup::apply` for it, so there is no nested
    // `apply` to substitute the body a second time.
    //
    // Nothing stateless could see an extra pass, which would produce the same
    // bytes. A *stateful* renderer can, which is what `OrdinalRenderer` is for.
    //
    // What is counted is the body's one render at build time
    // (`passthrough_text`), whose `Raw` leaf the fold then emits verbatim.
    //
    // The exact number is not the claim; that the three agree is.
    for source in ["pass:c[a < b]", "pass:c,q[*a < b*]", "stem:[x < y]"] {
        assert_eq!(
            renderer_calls_while_applying(source),
            1,
            "{source:?} was substituted more times than the seam should ask for"
        );
    }

    // The bare-`+` mixture body is the control: it reaches the renderer through
    // a different path (its value interleaves escaped text with an extracted
    // construct's own fold, rather than re-entering `apply`), so a change that
    // quietly added a pass to the three above would move them away from it.
    assert_eq!(renderer_calls_while_applying("+a $$b < c$$ d+"), 1);
}

#[test]
fn a_footnotes_catalog_entry_is_rendered_while_building() {
    // The fourth build-time renderer consumer, and the only one that is not a
    // frozen-value debt: a footnote's *catalog entry*.
    //
    // Every other recognition side effect is staged and replayed after the
    // build, which is what lets the build stay unobservable. A footnote's
    // cannot be. Its entry is registered at recognition — that is where the
    // `footnote-number` counter advances, and where a later `footnote:id[]` in
    // the same content has to find the id already registered — and the entry's
    // payload is a *rendered* string, so registering it and rendering it are
    // one act.
    //
    // Pinned rather than merely allowed: a build that stopped rendering here
    // would go back to registering the raw match string, in which an
    // already-recognized construct is one opaque placeholder codepoint — the
    // divergence `inline_builder_side_effect_parity`'s footnote sweep exists
    // to catch.
    let calls = renderer_calls_while_building("footnote:[a < b]");

    assert!(
        calls > 0,
        "expected a footnote's entry to be rendered while building, got {calls} renderer calls"
    );

    // A footnote whose text needs no escaping needs no renderer either: the
    // fold routes only `<`, `>` and `&` through it. Without this the assertion
    // above would pass for any footnote at all, and would keep passing if the
    // fold were replaced by something that merely touched the renderer once.
    assert_eq!(
        renderer_calls_while_building("footnote:[plain text]"),
        0,
        "a footnote with nothing to escape must not consult the renderer"
    );
}

#[test]
fn inline_tree_is_built_by_default() {
    // A plain `Parser::default()` builds the tree, with no opt-in needed.
    let mut parser = Parser::default();
    let doc = parser.parse("One *word* is strong.");

    assert!(
        !first_simple_inlines(&doc).is_empty(),
        "every parse must build the inline tree"
    );
}

#[test]
fn inline_tree_is_built_for_a_default_parser() {
    let mut parser = Parser::default();
    let doc = parser.parse("One *word* is strong.");

    let tree = first_simple_inlines(&doc);

    // "One " → Text, "*word*" → Styled(Strong), " is strong." → Text.
    assert_eq!(tree.len(), 3);
    assert!(matches!(&tree[0], InlineNode::Text { .. }));

    let InlineNode::Styled(styled) = &tree[1] else {
        panic!("expected a styled node, got {:?}", tree[1]);
    };

    assert_eq!(styled.variant, StyleVariant::Strong);
    assert!(matches!(&tree[2], InlineNode::Text { .. }));
}

// ─── Public API: `IsBlock::inlines()` ───────────────────────────────────────
//
// The public inline accessor is the structured counterpart of
// `IsBlock::rendered_content()`: the same content-bearing blocks carry
// each. A content-bearing block returns `Some(tree)`; a block with no
// directly-contained inline content returns `None`.

#[test]
fn is_block_inlines_exposes_the_content_tree() {
    use crate::blocks::{Block, IsBlock};

    let mut parser = Parser::default();
    let doc = parser.parse("One *word* is strong.");

    let block = doc.child_blocks().next().expect("a block");

    // The trait accessor returns the same tree the block's `Content` carries.
    let via_trait = block.inlines().expect("a content-bearing block");
    let Block::Simple(simple) = block else {
        panic!("expected a simple block, got {block:?}");
    };

    assert_eq!(via_trait, simple.content().inlines());
    assert_eq!(via_trait.len(), 3);
    assert!(matches!(&via_trait[1], InlineNode::Styled(_)));
}

#[test]
fn is_block_inlines_is_some_and_empty_for_empty_content() {
    use crate::blocks::IsBlock;

    // `Some(&[])` and `None` mean different things, and the distinction
    // outlives the retired opt-in: `None` is a block with no direct inline
    // content at all (the test below), while `Some(&[])` is a block that has
    // content whose tree is legitimately empty. `build_for_group` returns no
    // nodes for empty content, which an empty listing block's body is.
    let mut parser = Parser::default();
    let doc = parser.parse("----\n----");

    let block = doc.child_blocks().next().expect("a block");

    assert_eq!(block.inlines(), Some(&[][..]));
}

#[test]
fn is_block_inlines_is_none_for_a_block_without_direct_content() {
    use crate::blocks::IsBlock;

    // A section is a compound block: its inline content lives in its child
    // blocks, so the section itself has no direct tree.
    let mut parser = Parser::default();
    let doc = parser.parse("== Title\n\nBody.");

    let section = doc.child_blocks().next().expect("a section block");

    assert_eq!(section.inlines(), None);
}

/// Names the [`Block`](crate::blocks::Block) variant, so a test can assert its
/// fixture reaches every one.
fn block_variant_name(block: &Block<'_>) -> &'static str {
    use crate::blocks::Block;

    match block {
        Block::Simple(_) => "Simple",
        Block::Media(_) => "Media",
        Block::Section(_) => "Section",
        Block::List(_) => "List",
        Block::ListItem(_) => "ListItem",
        Block::RawDelimited(_) => "RawDelimited",
        Block::CompoundDelimited(_) => "CompoundDelimited",
        Block::Admonition(_) => "Admonition",
        Block::Quote(_) => "Quote",
        Block::Table(_) => "Table",
        Block::Preamble(_) => "Preamble",
        Block::Break(_) => "Break",
        Block::Toc(_) => "Toc",
        Block::DocumentAttribute(_) => "DocumentAttribute",
    }
}

#[test]
fn is_block_inlines_matches_rendered_content_across_every_block_kind() {
    use std::collections::BTreeSet;

    use crate::blocks::{FindBlocks, IsBlock};

    // A document exercising all fourteen `Block` variants: a title + section
    // give a `Preamble` (wrapping everything before the section) and a
    // `Section`; the leaf/container blocks cover the rest. Each is walked with
    // the inline-tree flag on so `inlines()` is populated for the
    // content-bearing kinds.
    let mut parser = Parser::default();
    let doc = parser.parse(concat!(
        "= Doc Title\n\n",
        "Preamble *para*.\n\n",
        "NOTE: A _note_.\n\n",
        "[verse]\n____\nA `verse`.\n____\n\n",
        "----\nlisting\n----\n\n",
        "====\nexample\n====\n\n",
        "* item one\n* item two\n\n",
        "|===\n|cell\n|===\n\n",
        "'''\n\n",
        "image::pic.png[Alt]\n\n",
        "toc::[]\n\n",
        ":bodyattr: v2\n\n",
        "== A Section\n\nSection body.\n",
    ));

    let mut seen = BTreeSet::new();

    for block in doc.descendant_blocks() {
        seen.insert(block_variant_name(block));

        // `inlines()` is the structured counterpart of
        // `rendered_content()`: the same content-bearing blocks
        // carry each, so their presence agrees for every kind (this
        // also drives every `Block::inlines()` dispatch arm and each
        // block type's override).
        assert_eq!(
            block.inlines().is_some(),
            block.rendered_content().is_some(),
            "`inlines()`/`rendered_content()` presence disagree for a {} block",
            block_variant_name(block),
        );
    }

    // The fixture must actually reach every variant, or the walk above proves
    // nothing about the arms it never visited.
    let expected: BTreeSet<&str> = [
        "Simple",
        "Media",
        "Section",
        "List",
        "ListItem",
        "RawDelimited",
        "CompoundDelimited",
        "Admonition",
        "Quote",
        "Table",
        "Preamble",
        "Break",
        "Toc",
        "DocumentAttribute",
    ]
    .into_iter()
    .collect();

    assert_eq!(
        seen, expected,
        "the fixture did not reach every block variant"
    );
}

#[test]
fn is_block_inlines_carries_a_real_tree_for_each_content_bearing_kind() {
    use crate::blocks::{Block, FindBlocks, IsBlock};

    // Beyond `Some` vs `None`, the override bodies for the content-bearing
    // block kinds must return the *actual* parsed tree — so a formatting
    // construct in each shows up as a `Styled` node, not an empty slice.
    let mut parser = Parser::default();
    let doc = parser.parse(concat!(
        "NOTE: A _note_.\n\n",
        "[verse]\n____\nA `verse`.\n____\n\n",
        "----\nlisting\n----\n",
    ));

    let mut admonition_styled = None;
    let mut quote_styled = None;
    let mut listing_tree_len = None;

    for block in doc.descendant_blocks() {
        let Some(tree) = block.inlines() else {
            continue;
        };

        match block {
            Block::Admonition(_) => {
                admonition_styled = Some(has_styled(tree, StyleVariant::Emphasis))
            }
            Block::Quote(_) => quote_styled = Some(has_styled(tree, StyleVariant::Code)),
            Block::RawDelimited(_) => listing_tree_len = Some(tree.len()),
            _ => {}
        }
    }

    assert_eq!(
        admonition_styled,
        Some(true),
        "the admonition tree lost its `_note_` emphasis"
    );
    assert_eq!(
        quote_styled,
        Some(true),
        "the verse tree lost its `verse` code span"
    );

    // A listing applies verbatim subs, so its tree is a single text run — but a
    // populated one, proving the `RawDelimited` override returns the parse.
    assert_eq!(
        listing_tree_len,
        Some(1),
        "the listing tree should be one text run"
    );
}

/// Whether `nodes` contains a top-level [`Styled`](InlineNode::Styled) node of
/// the given variant.
fn has_styled(nodes: &[InlineNode<'_>], variant: StyleVariant) -> bool {
    nodes
        .iter()
        .any(|node| matches!(node, InlineNode::Styled(styled) if styled.variant == variant))
}

#[test]
fn inline_tree_honors_a_blocks_custom_subs_list() {
    // A `subs="quotes"` paragraph runs only the quotes step, so the
    // group-aware tree builder must mirror the string pipeline's own step
    // selection: the tree carries a `Styled` node for `*bold*`, while `<`
    // stays inside a plain `Text` run (no `CharRef` — the special-characters
    // step never ran) exactly as the rendered string leaves it unescaped.
    let mut parser = Parser::default();
    let doc = parser.parse("[subs=quotes]\nkeep *bold* and a < b\n");

    let tree = first_simple_inlines(&doc);

    assert!(
        has_styled(tree, StyleVariant::Strong),
        "the quotes step did not run for the custom subs list: {tree:?}"
    );

    assert!(
        !tree
            .iter()
            .any(|node| matches!(node, InlineNode::CharRef { .. })),
        "the special-characters step ran despite being absent from the subs list: {tree:?}"
    );
}

#[test]
fn inline_tree_for_none_group_content_is_the_untouched_seed() {
    // A `[pass]`-style paragraph applies no substitutions at all, so its tree
    // is the untouched seed: the content exactly as written, mirroring the
    // string pipeline leaving the text unchanged. It is not a *single* `Text`
    // run, though: because no `SpecialCharacters` step ever acted on it, each
    // literal `<`/`>`/`&` is a `Raw` leaf the fold emits verbatim rather than
    // a `Text` character the fold would escape.
    let mut parser = Parser::default();
    let doc = parser.parse("[pass]\n<b>raw</b> and *not bold*\n");

    let tree = first_simple_inlines(&doc);

    let rejoined: String = tree
        .iter()
        .map(|node| match node {
            InlineNode::Text { value, .. } | InlineNode::Raw { value, .. } => value.as_ref(),
            other => panic!("expected only text and raw-special leaves, got {other:?}"),
        })
        .collect();

    assert_eq!(
        rejoined, "<b>raw</b> and *not bold*",
        "expected the untouched seed: {tree:?}"
    );

    assert!(
        tree.iter()
            .any(|node| matches!(node, InlineNode::Raw { value, .. } if value.as_ref() == "<")),
        "expected the unescaped `<` to be a Raw leaf: {tree:?}"
    );

    // The rendered string is the string pipeline's own, unescaped output — the
    // invariant the classification above exists to let the fold reproduce.
    assert_eq!(first_simple_rendered(&doc), "<b>raw</b> and *not bold*");
}

#[test]
fn inline_tree_for_a_listing_block_carries_callout_nodes() {
    use crate::blocks::{Block, FindBlocks, IsBlock};

    // A listing block applies the verbatim group (special characters, then
    // callouts), so its tree must carry a `Callout` node for the trailing
    // `<1>` — driving the group-aware builder's `Callouts` dispatch through a
    // real parse.
    let mut parser = Parser::default();
    let doc = parser.parse("----\ncode line <1>\n----\n");

    let listing = doc
        .descendant_blocks()
        .find(|block| matches!(block, Block::RawDelimited(_)))
        .expect("a listing block");

    let tree = listing.inlines().expect("a content-bearing block");

    assert!(
        tree.iter()
            .any(|node| matches!(node, InlineNode::Callout(_))),
        "expected a callout node in the listing tree: {tree:?}"
    );
}

#[test]
fn the_xref_mirror_correlates_the_form_that_used_to_defer() {
    // The counterpart of the deferral divergence that closed with the
    // string-substitution pipeline's retirement, seen from resolution.
    //
    // `xref:sec[a *b, c* d,role=hl]` used to be deferred by the builder,
    // because the string replacer splits the attribute list over the span's
    // **markup** and the `<strong>b, c</strong>` it writes hides a comma the
    // split reads. The tree then held *fewer* cross-reference nodes than the
    // pipeline deferred, the positional mirror detected the count mismatch and
    // skipped, and this content stayed on the template path carrying the
    // replacer's own answer — an anchor cut short inside the tag.
    //
    // The tree's reading stands now, so the counts agree, the mirror
    // correlates, and the rendering is the fold's: a whole anchor with the span
    // intact inside it and the role where the author put it.
    let mut parser = Parser::default();
    let doc = parser.parse("[[sec]]The target.\n\nSee xref:sec[a *b, c* d,role=hl].");

    let rendered = collect_rendered(&doc);
    assert!(
        rendered
            .iter()
            .any(|s| s.contains(r##"<a href="#sec" class="hl">a <strong>b, c</strong> d</a>"##)),
        "the xref did not resolve through the tree: {rendered:?}"
    );

    // The malformed shape the replacer produces, pinned as *absent* — this is
    // the divergence, and it is the whole reason the deferral went.
    assert!(
        !rendered.iter().any(|s| s.contains("<strong>b</a>")),
        "the replacer's cut-short anchor came back: {rendered:?}"
    );

    // And the tree carries the node the mirror correlated against.
    let refs = collect_refs(&doc);
    assert!(
        refs.iter().any(|r| r.variant == RefVariant::Xref),
        "expected the form to be recognized in the tree: {refs:?}"
    );
}
#[test]
fn a_title_resolves_the_form_that_used_to_defer_on_its_own_path() {
    // The deferral divergence crossed with the **title** container, which
    // resolves on a path of its own: `title_refs::compute` coordinates
    // cross-title references and re-derives the ordered destinations itself,
    // rather than going through `Content::resolve_references`. Both paths have
    // to agree about this form, and a corpus covering it only on paragraphs (as
    // this one did) would never say so.
    //
    // Same form as `the_xref_mirror_correlates_the_form_that_used_to_defer`,
    // written as a block title. The tree's reading stands on this path too.
    let mut parser = Parser::default();
    let doc = parser.parse("[[sec]]The target.\n\n.See xref:sec[a *b, c* d,role=hl]\nA paragraph.");

    // `collect_rendered` walks block titles as well as block content.
    let titles = collect_rendered(&doc);

    assert!(
        titles
            .iter()
            .any(|t| t.contains(r##"<a href="#sec" class="hl">a <strong>b, c</strong> d</a>"##)),
        "the title did not resolve through the tree: {titles:?}"
    );

    assert!(
        titles.iter().all(|t| !t.contains("<strong>b</a>")),
        "the replacer's cut-short anchor came back in a title: {titles:?}"
    );

    assert!(
        titles
            .iter()
            .all(|t| !t.contains('\u{E000}') && !t.contains('\u{E001}')),
        "a placeholder sentinel reached a rendered title: {titles:?}"
    );
}
#[test]
fn an_index_term_macro_hiding_a_reference_folds_through_the_tree() {
    // An `indexterm2:[…]` argument holding no `=` is not an attribute list, so
    // its term is the whole shown range and the range's nodes are carried. The
    // `<<b>>` inside it is therefore a node of its own, and the reference
    // resolves through the fold.
    let mut parser = Parser::default();
    let doc = parser.parse("[[b]]B target.\n\nSee indexterm2:[<<b>>] here.");

    let rendered = collect_rendered(&doc);

    assert!(
        rendered.iter().any(|s| s.contains(r##"<a href="#b">"##)),
        "the reference did not resolve: {rendered:?}"
    );

    // And nothing leaks: a cleared deferred state would leave the raw
    // placeholder sentinels in the output instead.
    assert!(
        rendered
            .iter()
            .all(|s| !s.contains('\u{E000}') && !s.contains('\u{E001}')),
        "a placeholder sentinel reached the rendered output: {rendered:?}"
    );

    // The node the fold resolved against, asserted where it actually lives —
    // inside the index term's own `children`. `collect_refs` walks the
    // containers it knows, and an `IndexTerm`'s shown text is not one of them,
    // so reading the tree through it here would pass whether or not the term
    // carried anything.
    let terms: Vec<_> = doc
        .descendant_blocks()
        .filter_map(|block| match block {
            crate::blocks::Block::Simple(simple) => Some(simple.content()),
            _ => None,
        })
        .flat_map(|content| content.inlines().to_vec())
        .filter_map(|node| match node {
            InlineNode::IndexTerm(term) => Some(term),
            _ => None,
        })
        .collect();

    assert!(
        terms.iter().any(|term| term
            .children
            .iter()
            .any(|child| matches!(child, InlineNode::Ref(_)))),
        "the macro spelling's term carries no reference node: {terms:?}"
    );
}
#[test]
fn a_span_in_a_string_valued_xref_attribute_now_mirrors() {
    // A rendered span can reach one of the three values this family reads as a
    // **string**, where there is nowhere to put a node. The slot takes the
    // author's own source for the piece instead, so the construct is
    // recognized, the counts agree, and the mirror installs the destination.
    let mut parser = Parser::default();
    let doc = parser.parse("[[sec]]The target.\n\nSee xref:sec[*bold*,role=*hl*].");

    let refs = collect_refs(&doc);

    assert!(
        refs.iter().any(|r| r.variant == RefVariant::Xref
            && r.roles.iter().any(|role| role.as_ref() == "*hl*")
            && r.resolved.as_ref().is_some_and(|res| res.href == "#sec")),
        "expected a resolved xref carrying the untranslated role: {refs:?}"
    );

    // And the rendering follows the tree rather than the string pipeline's
    // `class="&lt;strong&gt;hl&lt;/strong&gt;"` — the documented divergence.
    let rendered = collect_rendered(&doc);
    assert!(
        rendered
            .iter()
            .any(|s| s.contains("class=\"*hl*\"") && s.contains("<strong>bold</strong>")),
        "the rendered xref regressed: {rendered:?}"
    );
}

#[test]
fn a_footnote_subtree_that_defers_a_reference_form_still_mirrors_what_it_holds() {
    // The footnote-side counterpart, and the one place reading the deferred
    // cross-references **off the tree** does more than reproduce the string
    // pipeline's answer.
    //
    // One of the footnote's two embedded cross-references is a documented
    // builder divergence, so the footnote subtree holds one node where the
    // string pipeline re-homed two segments. That used to make the footnote
    // mirror skip: its list came from the flat, placeholder-indexed list, whose
    // footnote half (2) could not be correlated positionally against the
    // subtree's nodes (1), so the recognized `<<c>>` was left honestly
    // unresolved rather than misassigned.
    //
    // The tree's own walk partitions structurally, so the footnote list holds
    // exactly the nodes it belongs to and the correlation is exact: the
    // recognized `<<c>>` now carries its real destination, and the
    // unrecognized sibling simply is not in either list. Nothing rendered
    // changes — a fold emits a footnote's marker without descending into its
    // subtree — so what moves is only what a consumer reading `inlines()`
    // sees, in the direction of being right.
    //
    // (The deferred form here is a shorthand whose *id* crosses an opaque
    // piece — a masked passthrough — since a footnote's own bracketed text
    // ends at the first `]`, which rules out the bracket-carrying spellings.)
    let mut parser = Parser::default();
    let doc = parser.parse(
        "[[a]]A target.\n\n[[c]]Another.\n\nSee <<c>>.footnote:[see <<a +++b+++ c>> and <<c>>]",
    );

    let refs = collect_refs(&doc);

    // The block-level `<<c>>` still mirrors its resolved destination …
    assert!(
        refs.iter().any(|r| r.variant == RefVariant::Xref
            && r.resolved.as_ref().is_some_and(|res| res.href == "#c")),
        "the block-level xref should still resolve: {refs:?}"
    );

    // … and the footnote's recognized `<<c>>` carries its own destination,
    // where the flat list's un-correlatable footnote half used to leave it
    // unresolved. The unrecognized sibling contributes no node, so there is
    // exactly one to check.
    let footnote_refs = collect_footnote_refs(&doc);
    assert_eq!(
        footnote_refs.len(),
        1,
        "expected exactly the footnote's recognized xref node: {footnote_refs:?}"
    );
    assert_eq!(
        footnote_refs[0].resolved.as_ref().map(|r| r.href.as_str()),
        Some("#c"),
        "the footnote subtree's own reference should mirror: {footnote_refs:?}"
    );

    // The block's own rendering is unaffected either way, which is what makes
    // the change above a tree-fidelity one rather than an output one: a
    // footnote's text is extracted out of the block, so what the block renders
    // for it is the marker, which the fold emits without descending into the
    // subtree at all.
    let rendered = collect_rendered(&doc);
    assert!(
        rendered
            .iter()
            .any(|s| s.contains("href=\"#c\"") && s.contains("class=\"footnote\"")),
        "the rendered block regressed: {rendered:?}"
    );
}

/// Collects every cross-reference/link node found inside footnote subtrees of
/// simple blocks in `doc`.
fn collect_footnote_refs<'a>(doc: &'a Document) -> Vec<Ref<'a>> {
    use crate::blocks::Block;

    fn walk<'a>(nodes: &[InlineNode<'a>], in_footnote: bool, out: &mut Vec<Ref<'a>>) {
        for node in nodes {
            match node {
                InlineNode::Footnote(footnote) => walk(&footnote.children, true, out),

                InlineNode::Ref(reference) => {
                    if in_footnote {
                        out.push((**reference).clone());
                    }

                    walk(&reference.children, in_footnote, out);
                }

                InlineNode::Styled(styled) => walk(&styled.children, in_footnote, out),

                _ => {}
            }
        }
    }

    let mut out = vec![];

    for block in doc.child_blocks() {
        if let Block::Simple(simple) = block {
            walk(simple.content().inlines(), false, &mut out);
        }
    }

    out
}

#[test]
fn inline_tree_numbers_footnotes_in_document_order() {
    // A footnote in the second paragraph is numbered "2" in its tree — matching
    // `rendered()` — rather than restarting at "1".
    let mut parser = Parser::default();
    let doc =
        parser.parse("Body text.footnote:[the first note]\n\nMore text.footnote:[the second note]");

    use crate::blocks::Block;

    let numbers: Vec<String> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple),
            _ => None,
        })
        .flat_map(|simple| simple.content().inlines().to_vec())
        .filter_map(|node| match node {
            InlineNode::Footnote(footnote) => {
                footnote.number.as_ref().map(|n| n.as_ref().to_string())
            }
            _ => None,
        })
        .collect();

    assert_eq!(numbers, vec!["1".to_string(), "2".to_string()]);
}

// ─── Wiring: cross-reference resolution reaches the tree ─────────────────────
//
// After a full parse (which resolves references against the document's own
// catalog), a cross-reference in the inline tree carries the same resolved
// destination the rendered string reflects — so a consumer that walks
// `inlines()` sees resolved xrefs, not just the parse-time `resolved: None`
// state the tree is first built with.

/// Collects every [`Ref`](InlineNode::Ref) node from the simple blocks of
/// `doc`, recursing into formatting spans and reference children.
fn collect_refs<'a>(doc: &'a Document) -> Vec<Ref<'a>> {
    use crate::blocks::Block;

    fn walk<'a>(nodes: &[InlineNode<'a>], out: &mut Vec<Ref<'a>>) {
        for node in nodes {
            match node {
                InlineNode::Ref(reference) => {
                    out.push((**reference).clone());
                    walk(&reference.children, out);
                }

                InlineNode::Styled(styled) => walk(&styled.children, out),
                InlineNode::Footnote(footnote) => walk(&footnote.children, out),
                _ => {}
            }
        }
    }

    let mut out = vec![];

    for block in doc.child_blocks() {
        if let Block::Simple(simple) = block {
            walk(simple.content().inlines(), &mut out);
        }
    }

    out
}

#[test]
fn inline_tree_xref_is_resolved_after_parse() {
    // The target is anchored in the first paragraph and referenced in the
    // second; after the parse's own-catalog resolution, the tree's xref node
    // carries the resolved `#tgt` destination.
    let mut parser = Parser::default();
    let doc = parser.parse("[[tgt]]The target paragraph.\n\nSee <<tgt>> for details.");

    let refs = collect_refs(&doc);
    let reference = refs
        .iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref node");

    let resolved = reference
        .resolved
        .as_ref()
        .expect("the xref should be resolved after parse");

    assert_eq!(resolved.href, "#tgt");
}

#[test]
fn inline_tree_xref_inside_formatting_is_resolved() {
    // The recursion reaches an xref nested inside a formatting span, so a
    // `Ref` node that lives under a `Styled` node is resolved too.
    let mut parser = Parser::default();
    let doc = parser.parse("[[tgt]]The target.\n\nSee *the <<tgt>> link* here.");

    let refs = collect_refs(&doc);
    let reference = refs
        .iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref node nested in formatting");

    assert_eq!(
        reference
            .resolved
            .as_ref()
            .expect("nested xref should be resolved")
            .href,
        "#tgt"
    );
}

#[test]
fn inline_tree_unresolved_xref_stays_none() {
    // A reference whose target has no catalog entry is left unresolved in the
    // tree, mirroring the unresolved-fallback the rendered string shows.
    let mut parser = Parser::default();
    let doc = parser.parse("See <<missing>> here.");

    let refs = collect_refs(&doc);
    let reference = refs
        .iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref node");

    assert!(
        reference.resolved.is_none(),
        "an unresolvable target must not carry a resolved destination"
    );
}

#[test]
fn inline_tree_resolution_walks_past_a_footnote_and_a_link() {
    // A block carrying a resolvable cross-reference alongside a footnote and a
    // link exercises the other arms of the resolution walk: the xref resolves,
    // the walk recurses into the footnote node's (currently empty) subtree
    // without disturbing it, and a link (a `Ref` of variant `Link`) passes
    // through untouched because only an `Xref` has a catalog destination.
    let mut parser = Parser::default();
    let doc = parser
        .parse("[[tgt]]The target.\n\nSee <<tgt>> and https://example.org[x].footnote:[a note]");

    use crate::blocks::Block;

    let tree: Vec<InlineNode<'_>> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple),
            _ => None,
        })
        .flat_map(|simple| simple.content().inlines().to_vec())
        .collect();

    // The cross-reference in the same block still resolves ...
    let refs = collect_refs(&doc);
    assert_eq!(
        refs.iter()
            .find(|r| r.variant == RefVariant::Xref)
            .and_then(|r| r.resolved.as_ref())
            .map(|resolved| resolved.href.as_str()),
        Some("#tgt")
    );

    // ... the link (a `Ref` of variant `Link`) is left untouched by resolution
    // ...
    let link = refs
        .iter()
        .find(|r| r.variant == RefVariant::Link)
        .expect("expected a link node");
    assert!(
        link.resolved.is_none(),
        "a link has no catalog destination and must stay unresolved"
    );

    // ... and the footnote node survives the walk.
    assert!(
        tree.iter().any(|n| matches!(n, InlineNode::Footnote(_))),
        "expected a footnote node alongside the resolved xref in {tree:?}"
    );
}

#[test]
fn inline_tree_same_target_refs_keep_per_reference_resolution() {
    // Two references to the same target, resolved by a custom resolver that
    // varies its destination by the reference's provided text. Correlating each
    // tree node with its own segment positionally (rather than keying by
    // target) gives each node its own destination instead of collapsing
    // both onto the first.
    use crate::parser::{
        HtmlInlineRenderer, ReferenceResolver, ResolutionContext, ResolvedReference,
    };

    #[derive(Debug)]
    struct PerTextResolver;

    impl ReferenceResolver for PerTextResolver {
        fn resolve(&self, context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
            // Same target, distinct destination per provided text.
            let href = match context.provided_text {
                Some("first") => "#one",
                Some("second") => "#two",
                _ => "#default",
            };

            Some(ResolvedReference::new(href.to_string(), None))
        }
    }

    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("See <<tgt,first>> and <<tgt,second>>.");
    doc.resolve_references(&PerTextResolver, &HtmlInlineRenderer::new());

    let hrefs: Vec<String> = collect_refs(&doc)
        .iter()
        .filter(|r| r.variant == RefVariant::Xref)
        .map(|r| {
            r.resolved
                .as_ref()
                .expect("each xref should resolve")
                .href
                .clone()
        })
        .collect();

    assert_eq!(hrefs, vec!["#one".to_string(), "#two".to_string()]);
}

#[test]
fn inline_tree_xref_resolution_matches_the_rendered_string() {
    // The tree's resolved destination and the rendered HTML are two projections
    // of the same resolution: the `#tgt` fragment in the resolved node is the
    // same href the rendered `<a>` carries.
    let mut parser = Parser::default();
    let doc = parser.parse("[[tgt]]The target.\n\nSee <<tgt,the target>> now.");

    use crate::blocks::Block;

    let rendered = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content().rendered().to_string()),
            _ => None,
        })
        .find(|r| r.contains("<a href"))
        .expect("expected a rendered link");

    assert!(
        rendered.contains("href=\"#tgt\""),
        "rendered string should link to #tgt: {rendered:?}"
    );

    let refs = collect_refs(&doc);
    let reference = refs
        .iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref node");

    assert_eq!(
        reference
            .resolved
            .as_ref()
            .expect("xref should be resolved")
            .href,
        "#tgt"
    );
}

#[test]
fn inline_tree_build_tolerates_a_stateful_renderer() {
    /// A renderer whose output depends on mutable internal state: it emits
    /// different bytes on each invocation. The single-pass builder derives the
    /// tree from source — a `CharRef` node carries the *logical* character, not
    /// renderer output — so a stateful renderer is safe: the rendered string
    /// sees the renderer's stateful bytes, and the tree stays logical.
    #[derive(Debug, Default)]
    struct FlipRenderer {
        flipped: std::sync::atomic::AtomicBool,
    }

    impl InlineRenderer for FlipRenderer {
        fn render_special_character(
            &self,
            _type_: SpecialCharacter,
            _context: &RenderContext,
            dest: &mut String,
        ) {
            if self
                .flipped
                .swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                dest.push_str("[second]");
            } else {
                dest.push_str("[first]");
            }
        }
    }

    let mut parser = Parser::default().with_inline_renderer(FlipRenderer::default());

    let doc = parser.parse("a < b");

    let block = doc.child_blocks().next().unwrap();
    let content = match block {
        crate::blocks::Block::Simple(simple) => simple.content(),
        _ => panic!("expected a simple block"),
    };

    // The rendered string reflects the stateful renderer's *first* invocation:
    // `rendered()` is the fold of the tree, and the fold is the only thing
    // that consults the renderer for this content. Pinned exactly, so an extra
    // render shows up here as a signal.
    assert_eq!(content.rendered(), "a [first] b");

    // … while the tree carries the logical special character, unpolluted by
    // the renderer's state.
    let has_logical_charref = content.inlines().iter().any(|node| {
        matches!(
            node,
            InlineNode::CharRef {
                value: CharRef::Special('<'),
                ..
            }
        )
    });
    assert!(
        has_logical_charref,
        "expected a logical CharRef('<') in the tree: {:?}",
        content.inlines()
    );
}

// ─── Wiring: title cross-reference resolution reaches the tree ───────────────
//
// A cross-reference embedded in a section heading or a block `.Title` is owned
// by the separate document-order title pass (`title_refs`), which coordinates
// cross-title references — including forward and circular ones — that the
// per-content pass cannot. That pass mirrors each resolved destination into the
// title's own inline tree, so a consumer that walks a title's `inlines()` sees
// the same destinations the rendered title reflects.

/// Collects every cross-reference/link node from the inline tree of every
/// section heading in `doc`, recursing into nested sections and into formatting
/// spans and reference children within each title.
fn collect_section_title_refs<'a>(doc: &'a Document) -> Vec<Ref<'a>> {
    use crate::blocks::{Block, FindBlocks};

    fn refs_in<'a>(nodes: &[InlineNode<'a>], out: &mut Vec<Ref<'a>>) {
        for node in nodes {
            match node {
                InlineNode::Ref(reference) => {
                    out.push((**reference).clone());
                    refs_in(&reference.children, out);
                }

                InlineNode::Styled(styled) => refs_in(&styled.children, out),
                InlineNode::Footnote(footnote) => refs_in(&footnote.children, out),
                _ => {}
            }
        }
    }

    fn walk<'a>(blocks: impl Iterator<Item = &'a Block<'a>>, out: &mut Vec<Ref<'a>>) {
        for block in blocks {
            if let Block::Section(section) = block {
                refs_in(section.section_title_inlines(), out);
            }

            walk(block.child_blocks(), out);
        }
    }

    let mut out = vec![];
    walk(doc.child_blocks(), &mut out);
    out
}

#[test]
fn section_title_forward_xref_is_resolved_in_the_tree() {
    // The first heading forward-references a section defined later. The title
    // pass resolves it in document order and mirrors the destination into the
    // heading's tree, so the title's `Ref` node carries `#the-end`.
    let mut parser = Parser::default();
    let doc = parser.parse("== See <<the-end>>\n\n[#the-end]\n== The End\n");

    let refs = collect_section_title_refs(&doc);
    let reference = refs
        .iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref node in a section heading");

    assert_eq!(
        reference
            .resolved
            .as_ref()
            .expect("the title xref should be resolved after parse")
            .href,
        "#the-end"
    );
}

#[test]
fn circular_section_title_xrefs_are_both_resolved_in_the_tree() {
    // Two headings reference each other. The title pass breaks the cycle for
    // the rendered link *text*, but each reference still resolves to its
    // target's destination — and both destinations are now mirrored into
    // the two headings' trees.
    let mut parser = Parser::default();
    let doc = parser.parse("[#a]\n== See <<b>>\n\n[#b]\n== See <<a>>\n");

    let hrefs: Vec<String> = collect_section_title_refs(&doc)
        .iter()
        .filter(|r| r.variant == RefVariant::Xref)
        .map(|r| {
            r.resolved
                .as_ref()
                .expect("each circular title xref should resolve")
                .href
                .clone()
        })
        .collect();

    assert_eq!(hrefs, vec!["#b".to_string(), "#a".to_string()]);
}

#[test]
fn unresolved_section_title_xref_stays_none_in_the_tree() {
    // A heading whose cross-reference names no catalog entry is left unresolved
    // in the tree, mirroring the unresolved fallback the rendered title shows.
    let mut parser = Parser::default();
    let doc = parser.parse("== See <<missing>>\n");

    let refs = collect_section_title_refs(&doc);
    let reference = refs
        .iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref node in the heading");

    assert!(
        reference.resolved.is_none(),
        "an unresolvable title target must not carry a resolved destination"
    );
}

#[test]
fn block_title_xref_is_resolved_in_the_tree() {
    // A block `.Title` carrying a cross-reference is resolved by the same title
    // pass, which mirrors the destination into the block title's tree — a site
    // the per-content pass never resolved at all.
    let mut parser = Parser::default();
    let doc =
        parser.parse("[[tgt]]The target paragraph.\n\n.See <<tgt>>\nA captioned paragraph.\n");

    use crate::blocks::{Block, IsBlock};

    let title = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => simple.title_content(),
            _ => None,
        })
        .find(|content| {
            content
                .inlines()
                .iter()
                .any(|node| matches!(node, InlineNode::Ref(_)))
        })
        .expect("expected a block title carrying a cross-reference");

    let reference = title
        .inlines()
        .iter()
        .find_map(|node| match node {
            InlineNode::Ref(reference) if reference.variant == RefVariant::Xref => Some(reference),
            _ => None,
        })
        .expect("expected an xref node in the block title");

    assert_eq!(
        reference
            .resolved
            .as_ref()
            .expect("the block title xref should be resolved after parse")
            .href,
        "#tgt"
    );
}

#[test]
fn re_resolving_a_title_clears_a_now_unresolved_tree_destination() {
    // Resolving a document twice, the second time with a resolver that no
    // longer recognizes the title's target, must leave the title tree's
    // `Ref` node *unresolved* — not stale at the first pass's destination.
    // The title pass rebuilds the ordered destinations each run (the
    // template, and so the list length, is stable), and the mirror
    // overwrites each slot unconditionally (to `Some` or `None`), so the
    // tree tracks the rendered title rather than retaining a superseded
    // link.
    use crate::parser::{
        HtmlInlineRenderer, ReferenceResolver, ResolutionContext, ResolvedReference,
    };

    /// Resolves every target to a fixed destination, or to nothing when `None`.
    #[derive(Debug)]
    struct FixedResolver(Option<&'static str>);

    impl ReferenceResolver for FixedResolver {
        fn resolve(&self, _context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
            self.0
                .map(|href| ResolvedReference::new(href.to_string(), None))
        }
    }

    /// The resolved `href` of the first cross-reference in any section heading,
    /// scoped so the tree borrow is released before the next resolution.
    fn title_xref_href(doc: &Document) -> Option<String> {
        collect_section_title_refs(doc)
            .iter()
            .find(|r| r.variant == RefVariant::Xref)
            .and_then(|r| r.resolved.as_ref())
            .map(|resolved| resolved.href.clone())
    }

    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("== See <<tgt>>\n\n[#tgt]\n== Target\n");

    // First pass: the resolver recognizes the target, so the heading's tree
    // xref carries its destination.
    doc.resolve_references(&FixedResolver(Some("#tgt")), &HtmlInlineRenderer::new());
    assert_eq!(title_xref_href(&doc).as_deref(), Some("#tgt"));

    // Second pass: the resolver no longer recognizes the target, so the tree
    // xref must fall back to unresolved rather than keep the stale
    // destination.
    doc.resolve_references(&FixedResolver(None), &HtmlInlineRenderer::new());
    assert_eq!(
        title_xref_href(&doc),
        None,
        "a re-resolution that fails must clear the title tree's stale destination"
    );
}

// ─── Wiring: the footnote subtree and its cross-references ──────────────────
//
// A footnote's text is extracted out of the flow of the block during the macros
// substitution step — only its marker is left behind — so it never reaches the
// block's rendered string. The tree carries it as the footnote node's own child
// subtree.
//
// A cross-reference *inside* a footnote lives in that subtree too, and the
// shared mirror installs its resolved destination there — the same destination
// the rendered footnote text reflects.

/// The first [`Footnote`](InlineNode::Footnote) node found anywhere in the
/// simple blocks of `doc`, in document order.
fn first_footnote<'a>(doc: &'a Document) -> Footnote<'a> {
    use crate::blocks::Block;

    fn find<'a>(nodes: &[InlineNode<'a>]) -> Option<Footnote<'a>> {
        for node in nodes {
            let found = match node {
                InlineNode::Footnote(footnote) => Some((**footnote).clone()),
                InlineNode::Styled(styled) => find(&styled.children),
                InlineNode::Ref(reference) => find(&reference.children),
                _ => None,
            };

            if found.is_some() {
                return found;
            }
        }

        None
    }

    for block in doc.child_blocks() {
        if let Block::Simple(simple) = block
            && let Some(footnote) = find(simple.content().inlines())
        {
            return footnote;
        }
    }

    panic!("no footnote node found");
}

/// Every cross-reference node in `nodes`, recursing through formatting spans,
/// reference children, and footnote subtrees.
fn refs_in<'a>(nodes: &[InlineNode<'a>]) -> Vec<Ref<'a>> {
    let mut out = vec![];

    fn walk<'a>(nodes: &[InlineNode<'a>], out: &mut Vec<Ref<'a>>) {
        for node in nodes {
            match node {
                InlineNode::Ref(reference) => {
                    out.push((**reference).clone());
                    walk(&reference.children, out);
                }

                InlineNode::Styled(styled) => walk(&styled.children, out),
                InlineNode::Footnote(footnote) => walk(&footnote.children, out),
                _ => {}
            }
        }
    }

    walk(nodes, &mut out);
    out
}

#[test]
fn footnote_carries_its_text_as_child_nodes() {
    // The footnote's text is a subtree, not an opaque string: the formatting
    // inside it is structure the block's rendered string never carries.
    let mut parser = Parser::default();
    let doc = parser.parse("A claim.footnote:[the *strong* evidence]");

    let footnote = first_footnote(&doc);

    assert!(!footnote.is_reference);
    assert_eq!(footnote.number.as_deref(), Some("1"));

    // "the " → Text, "*strong*" → Styled(Strong), " evidence" → Text.
    assert_eq!(footnote.children.len(), 3);
    assert!(
        matches!(&footnote.children[0], InlineNode::Text { value, .. } if value.as_ref() == "the ")
    );

    let InlineNode::Styled(styled) = &footnote.children[1] else {
        panic!("expected a styled node, got {:?}", footnote.children[1]);
    };

    assert_eq!(styled.variant, StyleVariant::Strong);
    assert!(
        matches!(&styled.children[0], InlineNode::Text { value, .. } if value.as_ref() == "strong")
    );

    assert!(
        matches!(&footnote.children[2], InlineNode::Text { value, .. } if value.as_ref() == " evidence")
    );
}

#[test]
fn footnote_subtree_carries_a_nested_macro() {
    // A macro substituted before footnotes (here a link) is captured as part of
    // the footnote's text, so it surfaces as a node of the footnote's subtree
    // rather than being absorbed into the block.
    let mut parser = Parser::default();
    let doc = parser.parse("A claim.footnote:[see link:https://example.org[the source]]");

    let footnote = first_footnote(&doc);

    let reference = footnote
        .children
        .iter()
        .find_map(|node| match node {
            InlineNode::Ref(reference) => Some(reference),
            _ => None,
        })
        .expect("expected a link node inside the footnote subtree");

    assert_eq!(reference.variant, RefVariant::Link);
    assert_eq!(reference.target.as_ref(), "https://example.org");
}

#[test]
fn footnote_reference_keeps_an_empty_subtree() {
    // `footnote:id[]` defines nothing — it re-uses an earlier footnote's number
    // — so it consumes no footnote text and keeps the empty subtree its
    // node type documents, while the defining occurrence carries the text.
    let mut parser = Parser::default();
    let doc = parser.parse("Named.footnote:disc[a *discussion*] then footnote:disc[].");

    use crate::blocks::Block;

    let footnotes: Vec<Footnote<'_>> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple),
            _ => None,
        })
        .flat_map(|simple| simple.content().inlines().to_vec())
        .filter_map(|node| match node {
            InlineNode::Footnote(footnote) => Some(*footnote),
            _ => None,
        })
        .collect();

    assert_eq!(footnotes.len(), 2);

    assert!(!footnotes[0].is_reference);
    assert_eq!(footnotes[0].children.len(), 2);

    assert!(footnotes[1].is_reference);
    assert!(
        footnotes[1].children.is_empty(),
        "a bare reference defines no text: {:?}",
        footnotes[1].children
    );
}

#[test]
fn footnote_subtrees_track_document_order_across_blocks() {
    // The second paragraph's footnote gets its own text rather than the first
    // one's.
    let mut parser = Parser::default();
    let doc = parser.parse("One.footnote:[first note]\n\nTwo.footnote:[second note]");

    use crate::blocks::Block;

    let texts: Vec<String> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple),
            _ => None,
        })
        .flat_map(|simple| simple.content().inlines().to_vec())
        .filter_map(|node| match node {
            InlineNode::Footnote(footnote) => Some(footnote),
            _ => None,
        })
        .map(|footnote| {
            footnote
                .children
                .iter()
                .filter_map(|child| match child {
                    InlineNode::Text { value, .. } => Some(value.as_ref().to_string()),
                    _ => None,
                })
                .collect::<String>()
        })
        .collect();

    assert_eq!(
        texts,
        vec!["first note".to_string(), "second note".to_string()]
    );
}

#[test]
fn footnote_embedded_xref_is_resolved_in_the_tree() {
    // The cross-reference lives in the footnote's subtree, and its destination
    // is mirrored there from the same resolution sweep that resolved the
    // block's own references — so the tree agrees with the rendered
    // footnote text.
    let mut parser = Parser::default();
    let doc = parser.parse("[[tgt]]The target.\n\nA claim.footnote:[see <<tgt>> for details]");

    let footnote = first_footnote(&doc);

    let reference = refs_in(&footnote.children)
        .into_iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref node inside the footnote subtree");

    assert_eq!(reference.target.as_ref(), "tgt");
    assert_eq!(
        reference
            .resolved
            .as_ref()
            .expect("the footnote-embedded xref should be resolved after parse")
            .href,
        "#tgt"
    );

    // The rendered footnote text is the other projection of that same
    // resolution, so the two must agree.
    let text = &doc.catalog().footnotes()[0].text;
    assert!(
        text.contains("href=\"#tgt\""),
        "the rendered footnote text should link to #tgt: {text:?}"
    );
}

#[test]
fn footnote_embedded_xref_does_not_displace_block_xrefs() {
    // A footnote-embedded reference is re-homed out of the block template, so
    // it must not consume a slot of the block-level list. Were the block
    // walk to descend into the footnote subtree, the reference *after* the
    // footnote would take the footnote's destination.
    let mut parser = Parser::default();
    let doc = parser.parse(
        "[[one]]First.\n\n[[two]]Second.\n\nSee <<one>>.footnote:[also <<two>>] and <<two>>.",
    );

    use crate::blocks::Block;

    let tree: Vec<InlineNode<'_>> = doc
        .child_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple),
            _ => None,
        })
        .flat_map(|simple| simple.content().inlines().to_vec())
        .collect();

    // The two block-level references keep their own destinations ...
    let block_hrefs: Vec<String> = tree
        .iter()
        .filter_map(|node| match node {
            InlineNode::Ref(reference) if reference.variant == RefVariant::Xref => reference
                .resolved
                .as_ref()
                .map(|resolved| resolved.href.clone()),
            _ => None,
        })
        .collect();

    assert_eq!(block_hrefs, vec!["#one".to_string(), "#two".to_string()]);

    // ... and the footnote-embedded one gets its own.
    let footnote = first_footnote(&doc);
    let embedded = refs_in(&footnote.children)
        .into_iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref inside the footnote subtree");

    assert_eq!(
        embedded
            .resolved
            .as_ref()
            .expect("the footnote-embedded xref should resolve")
            .href,
        "#two"
    );
}

#[test]
fn unresolved_footnote_embedded_xref_stays_none() {
    // A footnote-embedded reference whose target has no catalog entry is left
    // unresolved in the subtree, mirroring the unresolved fallback the rendered
    // footnote text shows.
    let mut parser = Parser::default();
    let doc = parser.parse("A claim.footnote:[see <<missing>>]");

    let footnote = first_footnote(&doc);
    let reference = refs_in(&footnote.children)
        .into_iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref node inside the footnote subtree");

    assert!(
        reference.resolved.is_none(),
        "an unresolvable footnote target must not carry a resolved destination"
    );
}

#[test]
fn re_resolving_clears_a_now_unresolved_footnote_tree_destination() {
    // The footnote mirror overwrites each slot unconditionally, exactly as the
    // block and title mirrors do, so a second resolution that no longer
    // recognizes the target clears the subtree's destination rather than
    // leaving the first pass's stale link behind.
    use crate::parser::{
        HtmlInlineRenderer, ReferenceResolver, ResolutionContext, ResolvedReference,
    };

    /// Resolves every target to a fixed destination, or to nothing when `None`.
    #[derive(Debug)]
    struct FixedResolver(Option<&'static str>);

    impl ReferenceResolver for FixedResolver {
        fn resolve(&self, _context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
            self.0
                .map(|href| ResolvedReference::new(href.to_string(), None))
        }
    }

    /// The resolved `href` of the first cross-reference in the first footnote's
    /// subtree, scoped so the tree borrow is released before the next
    /// resolution.
    fn footnote_xref_href(doc: &Document) -> Option<String> {
        refs_in(&first_footnote(doc).children)
            .into_iter()
            .find(|r| r.variant == RefVariant::Xref)
            .and_then(|r| r.resolved)
            .map(|resolved| resolved.href)
    }

    let mut parser = Parser::default();
    let mut doc = parser.parse_deferred("A claim.footnote:[see <<tgt>>]");

    doc.resolve_references(&FixedResolver(Some("#tgt")), &HtmlInlineRenderer::new());
    assert_eq!(footnote_xref_href(&doc).as_deref(), Some("#tgt"));

    doc.resolve_references(&FixedResolver(None), &HtmlInlineRenderer::new());
    assert_eq!(
        footnote_xref_href(&doc),
        None,
        "a re-resolution that fails must clear the footnote subtree's stale destination"
    );
}

#[test]
fn a_footnotes_rendering_is_refolded_from_its_subtree_at_resolution() {
    // A footnote's catalog text is a **fold of its own subtree**, taken when
    // resolution runs, rather than a splice into the placeholder template
    // captured at parse time.
    //
    // No output comparison can see the difference, since the two produce the
    // same bytes. What can see it is a renderer with *state*: `OrdinalRenderer`
    // stamps an increasing ordinal into every special character it renders, so
    // a `<` inside the footnote carries one ordinal if it was rendered once, at
    // parse time, and spliced verbatim thereafter, and a **higher** one if the
    // subtree was folded again at resolution.
    //
    // If the fold were removed and every footnote fell back to its template,
    // the two readings below would be equal and this test would fail.
    struct FixedResolver(Option<&'static str>);

    impl ReferenceResolver for FixedResolver {
        fn resolve(&self, _context: &ResolutionContext<'_>) -> Option<ResolvedReference> {
            self.0
                .map(|href| crate::parser::ResolvedReference::new(href.to_string(), None))
        }
    }

    let mut parser = Parser::default().with_inline_renderer(OrdinalRenderer::default());

    let mut doc = parser.parse_deferred("A claim.footnote:[x < y, see <<tgt>>]\n\n[[tgt]]Target.");

    let at_parse = doc
        .catalog()
        .footnotes()
        .first()
        .expect("the footnote is registered while parsing")
        .text
        .clone();

    doc.resolve_references(&FixedResolver(Some("#tgt")), &*parser.renderer);

    let at_resolution = doc
        .catalog()
        .footnotes()
        .first()
        .expect("the footnote survives resolution")
        .text
        .clone();

    // Both readings render the same `<`, so both contain an ordinal; the
    // question is whether the second one is a *fresh* render.
    assert!(
        at_parse.contains('['),
        "the parse-time rendering should carry an ordinal: {at_parse:?}"
    );

    assert_ne!(
        at_parse, at_resolution,
        "a footnote's rendering must be refolded from its subtree at resolution, \
         not spliced from the parse-time template"
    );
}

#[test]
fn section_title_footnote_carries_its_subtree_and_resolved_xref() {
    // A footnote in a section heading is owned by the document-order title
    // pass, which resolves the heading's cross-references and now mirrors
    // the footnote-embedded ones into the heading tree's footnote subtree
    // too.
    use crate::blocks::{Block, FindBlocks};

    let mut parser = Parser::default();
    let doc = parser.parse("[[tgt]]The target.\n\n== A Heading.footnote:[see <<tgt>>]\n\nBody.\n");

    fn headings<'a>(
        blocks: impl Iterator<Item = &'a Block<'a>>,
        out: &mut Vec<Vec<InlineNode<'a>>>,
    ) {
        for block in blocks {
            if let Block::Section(section) = block {
                out.push(section.section_title_inlines().to_vec());
            }

            headings(block.child_blocks(), out);
        }
    }

    let mut titles = vec![];
    headings(doc.child_blocks(), &mut titles);

    let footnote = titles
        .iter()
        .flatten()
        .find_map(|node| match node {
            InlineNode::Footnote(footnote) => Some(footnote),
            _ => None,
        })
        .expect("expected a footnote node in the section heading tree");

    assert!(
        !footnote.children.is_empty(),
        "the heading's footnote should carry its text as a subtree"
    );

    let reference = refs_in(&footnote.children)
        .into_iter()
        .find(|r| r.variant == RefVariant::Xref)
        .expect("expected an xref inside the heading footnote's subtree");

    assert_eq!(
        reference
            .resolved
            .as_ref()
            .expect("the heading footnote's xref should be resolved after parse")
            .href,
        "#tgt"
    );
}

// ─── Unit: the footnote-subtree xref mirror ─────────────────────────────────
//
// A footnote can be written inside a link's display text, which puts a
// `Footnote` node under a `Ref` node. The mirror walk descends through
// reference children (and formatting spans) to reach such a subtree; the
// shape is driven directly here with hand-built nodes.

/// A cross-reference node, unresolved.
fn unresolved_xref() -> InlineNode<'static> {
    InlineNode::Ref(Box::new(crate::inlines::Ref {
        variant: RefVariant::Xref,
        link_form: None,
        target: "tgt".into(),
        children: vec![],
        roles: vec![],
        window: None,
        nofollow: false,
        noopener: false,
        resolved: None,
        derived: None,
        xrefstyle: None,
        attrs: crate::attributes::Attrlist::empty(Span::new("").slice(0..0)),
        location: Span::new(""),
    }))
}

/// A defining footnote node holding `children`.
fn defining_footnote(children: Vec<InlineNode<'static>>) -> InlineNode<'static> {
    InlineNode::Footnote(Box::new(crate::inlines::Footnote {
        id: None,
        number: Some("1".into()),
        is_reference: false,
        children,
        location: Span::new(""),
    }))
}

/// A link node holding `children` as its display text.
fn link_over(children: Vec<InlineNode<'static>>) -> InlineNode<'static> {
    InlineNode::Ref(Box::new(crate::inlines::Ref {
        variant: RefVariant::Link,
        link_form: Some(crate::inlines::LinkForm::Macro),
        target: "https://example.org".into(),
        children,
        roles: vec![],
        window: None,
        nofollow: false,
        noopener: false,
        resolved: None,
        derived: None,
        xrefstyle: None,
        attrs: crate::attributes::Attrlist::empty(Span::new("").slice(0..0)),
        location: Span::new(""),
    }))
}

/// A strong span holding `children`.
fn strong_over(children: Vec<InlineNode<'static>>) -> InlineNode<'static> {
    InlineNode::Styled(Box::new(crate::inlines::Styled {
        variant: StyleVariant::Strong,
        form: SpanForm::Constrained,
        id: None,
        roles: vec![],
        attrs: crate::attributes::Attrlist::empty(Span::new("").slice(0..0)),
        children,
        passthrough: None,
        location: Span::new(""),
    }))
}

/// A `Content` carrying `inlines` as its inline tree.
fn content_with(inlines: Vec<InlineNode<'static>>) -> Content<'static> {
    let mut content = Content::from_span(Span::new("source"));
    content.set_inlines(inlines);
    content
}

#[test]
fn footnote_xref_mirror_reaches_through_a_reference_child() {
    let mut content = content_with(vec![link_over(vec![defining_footnote(vec![
        unresolved_xref(),
    ])])]);

    content.mirror_tree_xref_resolution(&[], &fixed_destination());

    assert_eq!(resolved_href_in(content.inlines()).as_deref(), Some("#tgt"));
}

#[test]
fn footnote_xref_mirror_reaches_through_a_formatting_span() {
    let mut content = content_with(vec![strong_over(vec![defining_footnote(vec![
        unresolved_xref(),
    ])])]);

    content.mirror_tree_xref_resolution(&[], &fixed_destination());

    assert_eq!(resolved_href_in(content.inlines()).as_deref(), Some("#tgt"));
}

#[test]
fn footnote_xref_mirror_leaves_a_block_level_reference_alone() {
    // A block-level cross-reference belongs to the *other* list; the footnote
    // walk must not consume a footnote slot for it.
    let mut content = content_with(vec![unresolved_xref()]);

    content.mirror_tree_xref_resolution(&[None], &[]);

    assert_eq!(resolved_href_in(content.inlines()), None);
}

#[test]
fn a_description_list_term_carries_an_inline_tree() {
    // A description-list term runs through
    // `SubstitutionGroup::apply_to_description_list_term`, so like every other
    // content it has a tree, and its recognition side effects are replayed from
    // that tree.
    let mut parser = Parser::default();
    let doc = parser.parse("[[cpu]]*CPU*:: The brain of the computer.");

    let tree = description_term_tree(&doc);

    assert!(
        matches!(tree.first(), Some(InlineNode::Anchor(anchor)) if anchor.id.as_ref() == "cpu"),
        "expected the term's leading anchor as a node: {tree:?}"
    );

    assert!(
        matches!(tree.get(1), Some(InlineNode::Styled(_))),
        "expected the term's formatting span as a node: {tree:?}"
    );
}

#[test]
fn a_term_registers_its_leading_anchor() {
    // The term's own rule: a leading `[[id]]` takes the **rest of the term**
    // as its default reference text (see
    // `SubstitutionGroup::apply_to_description_list_term`). An explicit
    // `[[id,reftext]]` still wins over the default.
    let mut parser = Parser::default();
    let doc = parser.parse("[[cpu]]CPU:: The brain.\n\n[[gpu,Graphics]]GPU:: The other one.");

    assert_eq!(
        doc.catalog().entry("cpu").unwrap().reftext.as_deref(),
        Some("CPU")
    );

    assert_eq!(
        doc.catalog().entry("gpu").unwrap().reftext.as_deref(),
        Some("Graphics")
    );
}

#[test]
fn a_terms_default_reftext_is_the_rest_of_the_term_as_written() {
    // Asciidoctor registers the source text after the anchor and applies only
    // the reference-text substitutions (special characters, quotes and
    // replacements) when a reference shows it. So formatting renders, and a
    // macro or a passthrough stays as written, a second anchor included. Each
    // expected value is Asciidoctor 2.0.26's link text for `<<t>>`. (Issue
    // #1775, item 5.)
    for (term, expected) in [
        ("[[t]]Term [[w,MidTerm]] x", "Term [[w,MidTerm]] x"),
        ("[[t]]Term anchor:w[M] x", "Term anchor:w[M] x"),
        ("[[t]][[w]]", "[[w]]"),
        (r"[[t]]Term \[[w]] x", r"Term \[[w]] x"),
        ("[[t]]*b* & (C)", "<strong>b</strong> &amp; &#169;"),
        ("[[t]]image:a.png[]Term", "image:a.png[]Term"),
        ("[[t]]https://x.org[L] T", "https://x.org[L] T"),
        ("[[t]]See <<b>>", "See &lt;&lt;b&gt;&gt;"),
        ("[[t]]T footnote:[n] u", "T footnote:[n] u"),
        ("[[t]]a +*x*+", "a +<strong>x</strong>+"),
        ("[[t]]((Term)) x", "((Term)) x"),
        // Attribute references are resolved, an anchor from one included.
        ("[[t]]Term {a} z", "Term [[v]] z"),
        // Only leading whitespace is stripped.
        ("[[t]]  Term  ", "Term  "),
        ("[[t]]", ""),
        // A reference text of the anchor's own wins.
        ("[[t,E]]Term [[w]] x", "E"),
    ] {
        let mut parser = Parser::default();
        let doc = parser.parse(&format!(":a: [[v]]\n\n{term}:: d"));

        assert_eq!(
            doc.catalog().entry("t").unwrap().reftext.as_deref(),
            Some(expected),
            "for {term:?}"
        );
    }
}

#[test]
fn a_terms_leading_anchor_is_read_from_its_source() {
    // Asciidoctor matches the anchor in the term's source, so the quotes step
    // breaking its markup up (`_a_` is emphasized) does not keep it from being
    // registered. An anchor that comes to lead the term only once an attribute
    // reference is resolved is not registered.
    let mut parser = Parser::default();
    let doc = parser.parse("[[_a_]]T:: d");
    assert_eq!(
        doc.catalog().entry("_a_").unwrap().reftext.as_deref(),
        Some("T")
    );

    for source in ["Z::\n{empty}[[t]]T:: d", ":a: [[t]]\n\n{a}T:: d"] {
        let mut parser = Parser::default();
        let doc = parser.parse(source);
        assert!(doc.catalog().entry("t").is_none(), "for {source:?}");
    }
}

#[test]
fn a_term_performs_each_recognition_side_effect_exactly_once() {
    // What the replay has to get right for a term specifically: a construct
    // that registers must be recorded once by the replay — not twice, and not
    // zero times.
    let mut parser = Parser::default().with_catalog_assets(true);
    let doc = parser.parse("image:a.png[]Term:: https://example.org[Link]");

    let catalog = doc.catalog();

    assert_eq!(
        catalog
            .images
            .iter()
            .map(|i| i.target.as_str())
            .collect::<Vec<_>>(),
        vec!["a.png"]
    );

    // The description (not the term) carries the link, which registers through
    // the ordinary content path — so the two halves of the item agree.
    assert_eq!(
        catalog.links.iter().map(|l| l.as_str()).collect::<Vec<_>>(),
        vec!["https://example.org"]
    );
}

/// The inline tree of the first description-list term in `doc`.
fn description_term_tree<'a>(doc: &'a Document) -> Vec<InlineNode<'a>> {
    use crate::blocks::{Block, FindBlocks, ListItemMarker};

    for block in doc.descendant_blocks() {
        if let Block::ListItem(item) = block
            && let ListItemMarker::DefinedTerm { term, .. } = item.list_item_marker()
        {
            return term.inlines().to_vec();
        }
    }

    panic!("no description-list term in the document");
}

/// One resolved destination, for the footnote-embedded list.
fn fixed_destination() -> Vec<Option<ResolvedReference>> {
    vec![Some(crate::parser::ResolvedReference::new(
        "#tgt".to_string(),
        None,
    ))]
}

/// The resolved `href` of the first cross-reference in `nodes`, using the same
/// recursion the other resolution tests use.
fn resolved_href_in(nodes: &[InlineNode<'_>]) -> Option<String> {
    refs_in(nodes)
        .into_iter()
        .find(|r| r.variant == RefVariant::Xref)
        .and_then(|r| r.resolved)
        .map(|resolved| resolved.href)
}

#[test]
fn a_passthrough_body_renders_under_every_order_its_own_list_can_name() {
    // `passthrough_text` builds the body's own tree, so `build_for_group` has
    // to honor the resolved step list in the author's own order — including the
    // orders no built-in group has, where the escaping step comes *after* a
    // step that already produced markup.
    //
    // That is not hypothetical: sweeping the suite, a passthrough body reaches
    // its rendering under fifteen distinct `Custom` spellings, and
    // `Custom([Quotes, SpecialCharacters])` and
    // `Custom([AttributeReferences, Quotes])` are among them. The fixtures
    // below name both orders of each pair explicitly, so a builder that
    // silently normalized to the *normal* order (specialcharacters first)
    // would fail here rather than in whichever corpus happened to carry one.
    let parser = Parser::default().with_intrinsic_attribute(
        "tag",
        "<b>bold</b>",
        crate::parser::ModificationContext::Anywhere,
    );

    for (source, expected) in [
        // `c` alone, and `q` alone — the single-step controls.
        ("pass:c[a < b]", "a &lt; b"),
        ("pass:q[*x* &]", "<strong>x</strong> &"),
        // Both orders of the escaping/quotes pair. `c,q` escapes first, so the
        // `<` the author wrote is an entity by the time quotes runs; `q,c`
        // runs quotes first and then escapes what it produced, which is why
        // the `<strong>` tags come out as entities.
        ("pass:c,q[*x* < y]", "<strong>x</strong> &lt; y"),
        ("pass:q,c[*x* < y]", "&lt;strong&gt;x&lt;/strong&gt; &lt; y"),
        // Both orders of the attributes/quotes pair. With `a` first the
        // expanded value is present when quotes runs; the expansion carries
        // markup either way, and neither order escapes it since `c` is absent.
        (
            "pass:a,q[{tag} and *x*]",
            "<b>bold</b> and <strong>x</strong>",
        ),
        (
            "pass:q,a[*x* and {tag}]",
            "<strong>x</strong> and <b>bold</b>",
        ),
        // Attributes with escaping after it: the spliced value is escaped like
        // any other text, which is the case `SplicedSpecials` exists for.
        ("pass:a,c[{tag}]", "&lt;b&gt;bold&lt;/b&gt;"),
        // And escaping before it, where the spliced value is left alone.
        ("pass:c,a[{tag} < x]", "<b>bold</b> &lt; x"),
        // The empty list, which renders the body untouched.
        ("pass:[]", ""),
    ] {
        let mut content = crate::content::Content::from_span(crate::Span::new(source));
        crate::content::SubstitutionGroup::Normal.apply(&mut content, &parser, None);

        assert_eq!(content.rendered_str(), expected, "for {source:?}");
    }
}

/// `Styled::roles` holds every role the HTML renderer writes into the span's
/// `class`, one role per entry — including a bare first positional attribute
/// and a quote-delimited one, which the shorthand-only derivation used to
/// leave out (#1480).
#[test]
fn styled_roles_match_the_rendered_class_list_issue_1480() {
    for (span, expected_roles, expected_html) in [
        ("[.x]#y#", &["x"][..], r#"<span class="x">y</span>"#),
        ("[x]#y#", &["x"][..], r#"<span class="x">y</span>"#),
        ("[x y]#y#", &["x", "y"][..], r#"<span class="x y">y</span>"#),
        (
            "[x\ty]#y#",
            &["x", "y"][..],
            "<span class=\"x\ty\">y</span>",
        ),
        ("[x.y]#y#", &["x", "y"][..], r#"<span class="x y">y</span>"#),
        (
            "[x,role=r]#y#",
            &["x", "r"][..],
            r#"<span class="x r">y</span>"#,
        ),
        (
            r#"["q"]#y#"#,
            &[r#""q""#][..],
            r#"<span class="&quot;q&quot;">y</span>"#,
        ),
        ("[x]+y+", &["x"][..], r#"<span class="x">y</span>"#),
        ("[x]++y++", &["x"][..], r#"<span class="x">y</span>"#),
        ("[#a]#y#", &[][..], r#"<span id="a">y</span>"#),
        ("[x]*y*", &["x"][..], r#"<strong class="x">y</strong>"#),
    ] {
        let source = format!("Lead {span} end.");
        let doc = Parser::default().parse(&source);

        let Some(Block::Simple(simple)) = doc.child_blocks().next() else {
            panic!("expected a simple block for {span:?}");
        };

        let styled = simple
            .content()
            .inlines()
            .iter()
            .find_map(|node| match node {
                InlineNode::Styled(styled) => Some(styled),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected a styled span for {span:?}"));

        let roles: Vec<&str> = styled.roles.iter().map(|role| role.as_ref()).collect();
        assert_eq!(roles, expected_roles, "roles for {span:?}");

        assert_eq!(
            simple.content().rendered(),
            format!("Lead {expected_html} end."),
            "HTML for {span:?}"
        );
    }
}

#[test]
fn a_concealed_index_term_records_its_levels_in_a_real_document() {
    // A concealed term's levels are read after the earlier substitutions, as
    // Asciidoctor reads them: an attribute reference is expanded, and the
    // result is the same already-substituted text a visible term holds.
    let doc = Parser::default().parse(
        ":product: Coffee\n\nindexterm:[{product}, robusta] (((+*x*+, b))) ((Tea)) (((Tea, green)))",
    );

    let terms: Vec<(bool, Vec<String>)> = doc
        .descendant_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content()),
            _ => None,
        })
        .flat_map(|content| content.inlines().to_vec())
        .filter_map(|node| match node {
            InlineNode::IndexTerm(term) => Some((
                term.visible,
                term.terms.iter().map(|t| t.to_string()).collect(),
            )),
            _ => None,
        })
        .collect();

    assert_eq!(
        terms,
        [
            (false, vec!["Coffee".to_owned(), "robusta".to_owned()]),
            (false, vec![]),
            (true, vec!["Tea".to_owned()]),
            (false, vec!["Tea".to_owned(), "green".to_owned()]),
        ]
    );

    // Recording the levels changes nothing about the output.
    assert_eq!(
        doc.descendant_blocks()
            .find_map(|block| match block {
                Block::Simple(simple) => Some(simple.content().rendered().to_owned()),
                _ => None,
            })
            .unwrap(),
        "  Tea "
    );
}

#[test]
fn a_concealed_attrlist_index_term_does_not_substitute_its_attributes_again() {
    // The argument of a concealed `indexterm:[…]` has already been through the
    // attribute substitution when its levels are read, so reading them must
    // not run that substitution a second time. If it did, the escaped
    // `\{counter:n}` (left as the text `{counter:n}` by the first pass) would
    // advance the counter, and the later paragraph would show `2`. Asciidoctor
    // shows `1`.
    let doc = Parser::default().parse("indexterm:[\\{counter:n}, see=x]\n\n{counter:n}");

    let paragraphs: Vec<&Content> = doc
        .descendant_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content()),
            _ => None,
        })
        .collect();

    let [first, second] = paragraphs.as_slice() else {
        panic!("expected two paragraphs, got {paragraphs:?}");
    };

    let terms: Vec<Vec<String>> = first
        .inlines()
        .iter()
        .filter_map(|node| match node {
            InlineNode::IndexTerm(term) => Some(term.terms.iter().map(|t| t.to_string()).collect()),
            _ => None,
        })
        .collect();

    assert_eq!(terms, [vec!["{counter:n}".to_owned()]]);
    assert_eq!(second.rendered(), "1");
}
