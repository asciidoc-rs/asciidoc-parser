//! Regression coverage for the inline builder's two recursion bounds (issue
//! #1500): the depth of the tree it builds, and the depth of the passthrough
//! builds it nests.
//!
//! Block parsing descends once per nested block and so needs the explicit
//! `max-block-nesting` cap (see `block_nesting_depth.rs`). The inline tree
//! needs no such cap, though it is recursive ([`Styled`], [`Ref`],
//! [`Footnote`], [`IndexTerm`], and [`Stem`] nodes hold children; an [`Anchor`]
//! can hold a reftext tree), and the builder steps, the fold, the side-effect
//! passes, and the derived `Drop` / `PartialEq` / `Debug` impls all walk it
//! recursively. What keeps that safe is that the tree's **depth is bounded by a
//! constant**, independent of how deeply the source nests its markup. The
//! "Nesting depth" section of the `inline_builder` module's README states the
//! three properties this rests on:
//!
//! 1. A construct ends at its first closing delimiter (lazy, non-overlapping
//!    matches; no delimiter balancing), so it never encloses a complete
//!    instance of itself.
//! 2. Every quote sub and macro family matches at most once per level and never
//!    re-scans a node it created itself.
//! 3. A nested build (a passthrough body built under its own substitution
//!    group) is folded to a string and kept as one opaque [`Raw`] leaf, never
//!    spliced into the enclosing tree.
//!
//! These tests feed the parser constructs nested thousands of levels deep, one
//! family at a time and then all mixed together, and assert the resulting
//! tree stays shallow. A change that broke these properties (say, matching
//! macro brackets greedily *and* re-scanning the `Ref` a family just built)
//! would make depth grow with the input and fail here — long before a real
//! document could turn it into a stack overflow.
//!
//! The tree's depth is not the only recursion, though. Building a passthrough
//! body is itself a nested build, and an escaped passthrough chain
//! (`pass:m[pass:m[x\]]`) nests those without bound while the tree stays
//! shallow. Those builds *are* capped, at
//! [`MAX_PASSTHROUGH_NESTING`](Parser::MAX_PASSTHROUGH_NESTING); the last
//! section of this file pins that cap.
//!
//! [`Styled`]: crate::inlines::Styled
//! [`Ref`]: crate::inlines::Ref
//! [`Footnote`]: crate::inlines::Footnote
//! [`IndexTerm`]: crate::inlines::IndexTerm
//! [`Stem`]: crate::inlines::Stem
//! [`Anchor`]: crate::inlines::Anchor
//! [`Raw`]: InlineNode::Raw

use crate::{
    Parser,
    blocks::{FindBlocks, IsBlock},
    inlines::InlineNode,
    warnings::WarningKind,
};

/// How many levels deep each pathological input nests its markup.
///
/// Far beyond any constant depth bound (so input-proportional depth cannot
/// hide under [`MAX_EXPECTED_DEPTH`]), but small enough that a regression
/// which *did* make depth input-proportional still completes on
/// [`PARSE_STACK_SIZE`] and fails on the assertion instead of aborting the
/// test binary.
const NESTING: usize = 2_000;

/// The deepest inline tree any input may produce.
///
/// The properties this file pins bound depth at roughly one level per quote
/// sub (there are 12) plus a few macro-family levels; the deepest tree these
/// tests reach today is 11 levels. This leaves headroom for a new construct or
/// quote sub to add a level or two without tripping the test, while staying a
/// small fraction of [`NESTING`].
const MAX_EXPECTED_DEPTH: usize = 32;

/// Stack size for the parse thread.
///
/// Generous on purpose (as in `block_nesting_depth.rs`): with a bounded tree
/// the parse needs far less, but if a regression made depth input-proportional
/// this keeps a [`NESTING`]-deep tree from overflowing, so the failure is a
/// readable assertion rather than a process abort.
const PARSE_STACK_SIZE: usize = 64 * 1024 * 1024;

/// Returns the depth of an inline tree: `0` for an empty node list, `1` for a
/// list of leaves.
///
/// Iterative on purpose, so measuring a (hypothetically) deep tree cannot
/// itself overflow. The match is exhaustive, with no `_` arm, so a new node
/// kind that can hold children must be accounted for here.
fn tree_depth(nodes: &[InlineNode<'_>]) -> usize {
    let mut max = 0;
    let mut pending: Vec<(&[InlineNode<'_>], usize)> = vec![(nodes, 1)];

    while let Some((level, depth)) = pending.pop() {
        if level.is_empty() {
            continue;
        }

        max = max.max(depth);

        for node in level {
            let children: Option<&[InlineNode<'_>]> = match node {
                InlineNode::Styled(styled) => Some(&styled.children),
                InlineNode::Ref(r) => Some(&r.children),
                InlineNode::Footnote(footnote) => Some(&footnote.children),
                InlineNode::IndexTerm(term) => Some(&term.children),
                InlineNode::Stem(stem) => Some(&stem.children),
                InlineNode::Anchor(anchor) => anchor.reftext.as_deref(),
                InlineNode::Text { .. }
                | InlineNode::CharRef { .. }
                | InlineNode::Raw { .. }
                | InlineNode::Image(_)
                | InlineNode::Ui(_)
                | InlineNode::Callout(_)
                | InlineNode::LineBreak { .. } => None,
            };

            if let Some(children) = children {
                pending.push((children, depth + 1));
            }
        }
    }

    max
}

/// Parses `source` on a large, named thread and returns the depth of the
/// deepest inline tree among the document's top-level blocks.
///
/// The thread is named so that, should a regression overflow even
/// [`PARSE_STACK_SIZE`], the abort message points back at this harness.
fn max_inline_depth(source: String) -> usize {
    std::thread::Builder::new()
        .name("inline_nesting_depth".to_string())
        .stack_size(PARSE_STACK_SIZE)
        .spawn(move || {
            let doc = Parser::default().parse(&source);

            doc.child_blocks()
                .filter_map(|block| block.inlines())
                .map(tree_depth)
                .max()
                .unwrap_or(0)
        })
        .expect("spawn parse thread")
        .join()
        .expect("parsing deeply-nested inline markup must not overflow the stack")
}

/// Builds `open` repeated [`NESTING`] times, then `x`, then `close` repeated
/// as often — the shape of most of the inputs here.
fn nest(open: &str, close: &str) -> String {
    format!("{}x{}", open.repeat(NESTING), close.repeat(NESTING))
}

/// Builds a nest that cycles through `wraps` (`(open, close)` pairs), closing
/// in the reverse order it opened, [`NESTING`] levels deep.
fn nest_cycle(wraps: &[(&str, &str)]) -> String {
    let mut open = String::new();
    let mut close = Vec::with_capacity(NESTING);

    for (o, c) in wraps.iter().cycle().take(NESTING) {
        open.push_str(o);
        close.push(*c);
    }

    close.reverse();
    format!("{open}x{}", close.concat())
}

/// Asserts the inline tree `source` produces is no deeper than
/// [`MAX_EXPECTED_DEPTH`], returning the depth for any further checks.
#[track_caller]
fn assert_bounded(source: String) -> usize {
    let depth = max_inline_depth(source);

    assert!(
        depth <= MAX_EXPECTED_DEPTH,
        "a {NESTING}-deep nest built a {depth}-deep inline tree; the inline tree's depth must not \
         grow with the input (see the \"Nesting depth\" section of \
         parser/src/content/inline_builder/README.md)"
    );

    depth
}

#[test]
fn harness_measures_depth() {
    // Pins `tree_depth` itself, so the bound below can't pass vacuously.
    assert_eq!(tree_depth(&[]), 0);
    assert_eq!(max_inline_depth("plain".to_string()), 1);
    assert_eq!(max_inline_depth("*bold*".to_string()), 2);
    assert_eq!(max_inline_depth("*_bold emphasis_*".to_string()), 3);
    assert_eq!(max_inline_depth("[[a,*b*]]x".to_string()), 3);
}

#[test]
fn first_closing_delimiter_wins() {
    // Property 1, on the README's own examples: neither nests.
    fn html(source: &str) -> String {
        let doc = Parser::default().parse(source);
        let block = doc.child_blocks().next().expect("one block");
        block
            .rendered_content()
            .expect("a paragraph has content")
            .to_string()
    }

    assert_eq!(
        html("**a **b** c**"),
        "<strong>a </strong>b<strong> c</strong>"
    );
    assert_eq!(html("xref:a[xref:b[c]]"), "<a href=\"#a\">xref:b[c</a>]");
}

#[test]
fn constrained_quotes() {
    assert_bounded(nest_cycle(&[
        ("*", "*"),
        ("_", "_"),
        ("#", "#"),
        ("`", "`"),
    ]));
}

#[test]
fn unconstrained_quotes() {
    assert_bounded(nest_cycle(&[("**", "**"), ("__", "__")]));
}

#[test]
fn triple_delimiters() {
    // A constrained span that opens inside a same-tag unconstrained span and
    // closes after it (`***x***`) puts its new span one level inside that
    // span's own children, and moves the nodes it closes over one level in.
    // That happens once per sub per level, so stacking the shape still adds
    // only a constant.
    assert_bounded(nest("***", "***"));
    assert_bounded(nest_cycle(&[
        ("***", "***"),
        ("___", "___"),
        ("###", "###"),
        ("```", "```"),
    ]));
    assert_bounded(nest("***a** ", " b*"));

    // One that closes inside a later span does the same.
    assert_bounded(nest("*****", "*****"));
    assert_bounded(nest("*a **b* ", " c**"));
    assert_bounded(nest("*a **b* c *d** ", " e*"));
}

#[test]
fn same_quote_repeated() {
    // Each match ends at the first closing `**`, so stacking one quote type
    // yields siblings, not nesting.
    assert_bounded(nest("**", "**"));
}

#[test]
fn role_spans() {
    assert_bounded(nest("[.r]#a ", " b#"));
}

#[test]
fn footnotes() {
    assert_bounded(nest("footnote:[", "]"));
}

#[test]
fn xref_macros() {
    assert_bounded(nest("xref:x[", "]"));
}

#[test]
fn xref_shorthand() {
    assert_bounded(nest("<<x,", ">>"));
}

#[test]
fn link_macros() {
    assert_bounded(nest("link:x[", "]"));
}

#[test]
fn anchor_reftext() {
    assert_bounded(nest("[[a,", "]]"));
}

#[test]
fn index_terms() {
    assert_bounded(nest("indexterm:[", "]"));
    assert_bounded(nest("((", "))"));
}

#[test]
fn passthroughs() {
    // A passthrough body is built separately and folded into one opaque leaf;
    // these keep it from being spliced back into the enclosing tree.
    assert_bounded(nest("[x-]++", "++"));
    assert_bounded(nest("pass:q[*", "*]"));
    assert_bounded(nest("+", "+"));
}

#[test]
fn attribute_reference_chain() {
    // Each attribute's value references the previous one inside a quote. A
    // value is substituted once, at definition, and referenced as text, so
    // the chain does not nest.
    let mut source = String::from(":a0: x\n");

    for i in 1..NESTING {
        source.push_str(&format!(":a{i}: *{{a{}}}*\n", i - 1));
    }

    source.push_str(&format!("\n{{a{}}}\n", NESTING - 1));
    assert_bounded(source);
}

#[test]
fn every_construct_mixed() {
    // Cycles every child-bearing construct so each can try to nest inside
    // each of the others — the case most likely to catch a family that starts
    // re-scanning a node it (or a later family) created. This is also the
    // deepest tree here, so it doubles as a check the harness is not
    // vacuous.
    let depth = assert_bounded(nest_cycle(&[
        ("footnote:[", "]"),
        ("xref:x[", "]"),
        ("link:y[", "]"),
        ("indexterm:[", "]"),
        ("((", "))"),
        ("[[a,", "]]"),
        ("[.r]#", "#"),
        ("**", "**"),
        ("__", "__"),
        ("``", "``"),
        ("##", "##"),
        ("^", "^"),
        ("~", "~"),
        ("*", "*"),
        ("_", "_"),
        ("`", "`"),
        ("#", "#"),
        ("'`", "`'"),
        ("\"`", "`\""),
        ("kbd:[", "]"),
        ("btn:[", "]"),
        ("stem:[", "]"),
    ]));

    // Four rather than five since a constrained `*` may open inside the
    // cycle's `**` span and close after it (`***x***`, #1669 item 4): here it
    // does, which pulls the cycle's later `]`s into that span's subtree, so
    // the leading `footnote:[` macro (matched at the top level) now runs on
    // past them and holds far more of the cycle as one flatter body.
    assert!(
        depth >= 4,
        "expected the mixed nest to build a multi-level tree, got depth {depth}"
    );
}

// ---------------------------------------------------------------------------
// Nested passthrough builds.
//
// The tree's depth is not the whole story: a passthrough body whose
// substitution list includes `macros` is built by a nested build that extracts
// passthroughs again, and each such build holds native stack until its body is
// folded to one `Raw` leaf. Escaping each closing `]` nests these builds
// without bound while the tree stays shallow, so they are capped separately at
// `Parser::MAX_PASSTHROUGH_NESTING`.
// ---------------------------------------------------------------------------

/// Wraps `inner` in `levels` levels of `open … ]`, escaping every `]` already
/// inside once more per level, so each level's body unescapes to exactly the
/// next level (`pass:m[pass:m[x\]]`, `pass:m[pass:m[pass:m[x\\]\]]`, …).
fn escaped_chain(open: &str, inner: &str, levels: usize) -> String {
    let mut source = inner.to_string();

    for _ in 0..levels {
        source = format!("{open}{}]", source.replace(']', "\\]"));
    }

    source
}

/// Parses `source` on a large stack (see [`max_inline_depth`]) and returns the
/// first block's rendered HTML and how many
/// [`MaxPassthroughNestingExceeded`](WarningKind::MaxPassthroughNestingExceeded)
/// warnings the document reported, with the limit each reported.
fn passthrough_outcome(source: String) -> (String, Vec<usize>) {
    std::thread::Builder::new()
        .name("inline_nesting_depth".to_string())
        .stack_size(PARSE_STACK_SIZE)
        .spawn(move || {
            let mut parser = Parser::default();
            let doc = parser.parse(&source);

            let html = doc
                .child_blocks()
                .next()
                .and_then(|block| block.rendered_content())
                .unwrap_or_default()
                .to_string();

            let limits = doc
                .warnings()
                .filter_map(|w| match &w.kind {
                    WarningKind::MaxPassthroughNestingExceeded { limit } => Some(*limit),
                    _ => None,
                })
                .collect();

            // The depth scope is always restored, so the parser is ready for
            // its next document.
            assert_eq!(parser.passthrough_nesting_depth.get(), 0);

            (html, limits)
        })
        .expect("spawn parse thread")
        .join()
        .expect("parsing nested passthroughs must not overflow the stack")
}

#[test]
fn passthrough_chain_up_to_the_cap_is_fully_substituted() {
    // `MAX_PASSTHROUGH_NESTING` nested builds are allowed: every level is
    // unwrapped, and nothing is reported.
    let (html, limits) = passthrough_outcome(escaped_chain(
        "pass:m[",
        "x",
        Parser::MAX_PASSTHROUGH_NESTING,
    ));

    assert_eq!(html, "x");
    assert!(limits.is_empty(), "unexpected warnings: {limits:?}");
}

#[test]
fn passthrough_chain_past_the_cap_stops_extracting() {
    // One level more, and the innermost body is built without `macros`: its
    // own text is still `x`, so the output is unchanged, but the cap is
    // reported once.
    let (html, limits) = passthrough_outcome(escaped_chain(
        "pass:m[",
        "x",
        Parser::MAX_PASSTHROUGH_NESTING + 1,
    ));

    assert_eq!(html, "x");
    assert_eq!(limits, vec![Parser::MAX_PASSTHROUGH_NESTING]);
}

#[test]
fn long_passthrough_chain_is_cut_off_at_the_cap() {
    // Before the cap, a chain like this overflowed a 2 MiB thread stack
    // (release build) at ~1,500 levels and aborted the process. Now the
    // nested builds stop at the cap: the body that would have started one
    // more is built without `macros`, so the rest of the chain is emitted as
    // its own text, exactly the chain that many levels shorter.
    let levels = 200;
    let cut = Parser::MAX_PASSTHROUGH_NESTING + 1;

    for open in ["pass:m[", "pass:n[", "pass:q,m["] {
        let (html, limits) = passthrough_outcome(escaped_chain(open, "x", levels));

        assert_eq!(
            html,
            escaped_chain(open, "x", levels - cut),
            "{open}…] chain"
        );
        assert_eq!(
            limits,
            vec![Parser::MAX_PASSTHROUGH_NESTING],
            "{open}…] chain"
        );
    }
}

#[test]
fn compat_passthrough_at_the_cap_is_built_without_macros() {
    // The `[x-]++…++` compatibility form runs its body through a nested
    // `Normal` build (rendered as monospace), so it counts toward the same
    // cap. At the cap, that body gets `Normal` minus `macros`: quotes and
    // special characters still apply, but the `pass:[…]` inside it is no
    // longer extracted.
    let (html, limits) = passthrough_outcome(escaped_chain(
        "pass:m[",
        "[x-]++*b* pass:[<i>]++",
        Parser::MAX_PASSTHROUGH_NESTING,
    ));

    assert_eq!(html, "<code><strong>b</strong> pass:[&lt;i&gt;]</code>");
    assert_eq!(limits, vec![Parser::MAX_PASSTHROUGH_NESTING]);

    // One level shallower, the same body is built with `macros` and its own
    // passthrough is honored.
    let (html, limits) = passthrough_outcome(escaped_chain(
        "pass:m[",
        "[x-]++*b* pass:[<i>]++",
        Parser::MAX_PASSTHROUGH_NESTING - 1,
    ));

    assert_eq!(html, "<code><strong>b</strong> <i></code>");
    assert!(limits.is_empty(), "unexpected warnings: {limits:?}");
}

#[test]
fn capped_passthrough_chain_fits_a_default_thread_stack() {
    // The point of the cap: a chain far past it runs in bounded stack. A
    // capped chain needs a few hundred KiB in a debug build (well under
    // 100 KiB in release) however long it is; before the cap, 400 levels
    // needed more than 512 KiB even in release. So this runs a long chain on
    // the 2 MiB stack `std::thread` gives a spawned thread by default.
    //
    // Unlike the tests above, a regression here aborts the test binary (a
    // stack overflow cannot be caught) rather than failing an assertion; the
    // thread's name says which test it was.
    let source = escaped_chain("pass:m[", "x", 500);

    let limits = std::thread::Builder::new()
        .name("capped_passthrough_chain_fits_a_default_thread_stack".to_string())
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            Parser::default()
                .parse(&source)
                .warnings()
                .filter(|w| matches!(w.kind, WarningKind::MaxPassthroughNestingExceeded { .. }))
                .count()
        })
        .expect("spawn parse thread")
        .join()
        .expect("a capped passthrough chain must fit a default thread stack");

    assert_eq!(limits, 1);
}
