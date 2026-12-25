//! The macros substitution step, split by macro family.

use std::sync::LazyLock;

use regex::Regex;

pub(super) mod anchors;
pub(super) mod image;
mod indexterm;
pub(super) mod links;
mod ui;
mod xref;

use anchors::{anchor_macros_level, biblio_anchor_level};
use image::{image_macros_level, range_is_verbatim_or_synthesized};
use indexterm::indexterm_macros_level;
use links::{email_level, inline_link_level, link_macro_level, nodes_inside_inline_link_text};
use ui::{kbd_btn_macros_level, menu_macros_level};
use xref::{apply_xrefs, may_hold_xref};

use super::{
    ENTITY_NAME,
    quotes::{
        LevelContext, LevelSlicer, Piece, TakenNodes, build_match_string, charref_entity,
        emit_range_from, overlapping_pieces, single_text_value, special_entity,
    },
    special_chars::{Masked, unescaped_value_children},
};
use crate::{
    HasSpan, Parser, Span,
    attributes::element_attribute::{
        MASKED_PIECE_PLACEHOLDER, escape_masked_piece_bytes, unescape_masked_piece_bytes,
    },
    inlines::{CharRef, InlineNode},
    strings::CowStr,
};

/// A **restored** entity reference (`&copy;`, `&#8217;`) as it appears once
/// the character-replacements step's restore-entities rule has un-escaped
/// it — that is, the same class that rule matches, minus the `&amp;`
/// escaping its `&` had before the rule ran.
///
/// Needed here to find such an entity inside a value this module computed
/// off an already-escaped string, so the entity becomes its own
/// [`CharRef`](crate::inlines::InlineNode::CharRef)`::Entity` child rather
/// than text a fold would escape a second time.
fn restored_entity_pattern() -> &'static Regex {
    &RESTORED_ENTITY
}

static RESTORED_ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)]
    Regex::new(&format!(r#"^&{ENTITY_NAME};"#)).unwrap()
});

/// Whether the escaping step has already run by the time the macros step reads
/// a value off the level's match string.
///
/// What a fragment is worth is decided by *where the steps sit* in
/// the group's effective order, not by where the fragment came from. The
/// attribute-references step already makes that decision for the value it
/// splices in
/// ([`SplicedSpecials`](super::attribute_refs::SplicedSpecials)); this is the
/// same decision for the one thing the macros step reads as bytes rather than
/// carries structurally — an attribute list's positional value, which comes
/// back from a *parse* and so has no range of nodes to rebuild from.
///
/// Both halves are decided in
/// [`build_for_group`](super::build_for_group), where the effective order is
/// in hand, and carried down to the families that compute such a value (the
/// `link:`/`mailto:` macro, the auto-link / formal-URL family, and the
/// cross-reference macro).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ComputedSpecials {
    /// `SpecialCharacters` sits **before** `Macros` in this order, so a
    /// computed value holds already-escaped bytes read out of the level's own
    /// escaped match string: `&lt;` is an escaped special
    /// standing for a logical `<`, which [`escaped_value_children`] unwinds one
    /// level so the fold escapes it back exactly once.
    Escaped,

    /// No `SpecialCharacters` step has run yet — either the order has none at
    /// all (`subs=attributes,macros`) or it runs *after* `Macros`
    /// (`subs=macros,specialcharacters`) — so a computed value holds the
    /// author's own bytes, spliced in verbatim:
    /// `&lt;` is six literal characters, not an escaped `<`, and
    /// [`unescaped_value_children`] classifies it as such.
    Verbatim,
}

/// The macros substitution, as a node transducer.
///
/// This recognizes **image and icon macros** (`image:target[…]`,
/// `icon:target[…]`), the **UI macros** (`kbd:[…]`, `btn:[…]`, `menu:…[…]`),
/// **index terms** (`((term))`, `(((primary, secondary)))`,
/// `indexterm:[…]`, `indexterm2:[…]`), **auto-links and formal-URL links**
/// (`https://example.org`, `https://example.org[text]`), the
/// **`link:`/`mailto:` macro** (`link:target[…]`, `mailto:addr[…]`), **bare
/// e-mail addresses** (`doc@example.org`), **inline anchors** (`[[id]]`,
/// `anchor:id[…]`), and **cross-references** (`xref:id[…]`, `<<id>>`),
/// replacing each with an [`Image`](InlineNode::Image), [`Ui`](InlineNode::Ui),
/// [`IndexTerm`](crate::inlines::IndexTerm), or [`Ref`](InlineNode::Ref) node.
/// An image node carries its own owned
/// [`Attrlist`](crate::attributes::Attrlist) — the step that makes a macro node
/// *self-describing*, so the fold reconstructs the render parameters and calls
/// the same `render_image`/`render_icon`; a UI node
/// carries the computed keys / label / menu path, so its
/// fold calls the same `render_ui`; a link
/// node (whether a `link:`/`mailto:` macro, an auto-link, or a bare e-mail
/// address) carries the
/// computed target, display text (as [`Text`](InlineNode::Text) children), and
/// roles/window, so its fold calls the same `render_link`. Footnotes and STEM
/// macros are recognized by their own separate transducers elsewhere in
/// [`build`](super::build) rather than here (see
/// [`link_macro_level`], [`inline_link_level`], and
/// [`email_level`] for the three link forms).
///
/// It also recognizes the **bibliography anchor** (`[[[label]]]`) that prefixes
/// a bibliography list item, as an [`Anchor`](InlineNode::Anchor) node whose
/// `is_bibliography` is set — the one family that is not a level pass, since
/// its pattern is `^`-anchored to the whole content (see
/// [`biblio_anchor_level`]).
///
/// Each family is applied at each level in a fixed order — keyboard/button,
/// then menu, then image/icon, then index terms, then
/// auto-links (`InlineLinks`), then the `link:`/`mailto:` macro
/// (`INLINE_LINK_MACRO`), then a bare e-mail address (`INLINE_EMAIL`), then
/// inline anchors — so a level's overlapping constructs resolve
/// consistently. Cross-references come after all of them, in a pass of their
/// own that reaches into the text of a link (see [`apply_xrefs`]). Like the
/// other steps it descends into the [`Styled`](crate::inlines::Styled)/[`Ref`](InlineNode::Ref)
/// children earlier steps created — a macro can appear inside a rendered span
/// (`*image:x[]*`) — then matches at each level.
///
/// # The UI macros are gated on `experimental`
///
/// `kbd:`/`btn:`/`menu:` are recognized only when the
/// `experimental` document attribute is set (an optimization that skips the
/// work in the common case), so with
/// `experimental` off a `kbd:[…]` stays literal.
///
/// # Scope: verbatim macros only
///
/// A recognized macro is built into an `'src`-borrowing node only when its
/// whole match is **verbatim source** — no special character (`< > &`, an
/// atomic [`CharRef`](InlineNode::CharRef)) and no rendered
/// [`Styled`](crate::inlines::Styled) span falls inside it. A macro
/// containing (say) a `&` sees `&amp;` in its target/attrlist once
/// `specialcharacters` has escaped it, and a self-describing node
/// cannot carry that escaped text as an `'src` slice. Such a macro is therefore
/// **left unrecognized** here, mirroring how the quotes step documents its own
/// cross-span boundary (crossed delimiters). A family relaxes that gate where
/// the escaped piece is a delimiter *it consumes and never slices* — the
/// angle-bracketed URL's own `&lt;`/`&gt;` (see
/// `links::build_inline_link_node`) — or, for **every** family that can carry a
/// target, a display text, or any other computed value (the
/// **cross-reference**, the **`link:`/`mailto:` macro**, the **auto-link /
/// formal-URL**, the **bare e-mail**, the **image/icon**, and the **UI**
/// families), wherever the escaped text need not
/// ride on the node as an `'src` slice at all: none of those families' targets
/// is `Span`-typed, so each reads its values out of the match string
/// and rebuilds its display text
/// as structured children through [`macro_text_children`], keeping each special
/// as its own `CharRef` (see `xref::find_xref_matches`,
/// `links::find_link_macro_matches`, `links::build_inline_link_node`,
/// `links::email_level`, `image::build_image_node`, `ui::find_kbd_btn_matches`,
/// `ui::find_menu_matches`, and
/// [`range_has_no_opaque_piece`](image::range_has_no_opaque_piece)). A
/// **restored entity** (`&copy;`, `&#8217;` — an author-written entity the
/// replacements step un-escaped) rides on that same gate, since
/// [`build_match_string`] gives it its own
/// bytes too; it needs no per-family work, so it is admitted for the
/// index-term, anchor and STEM families as well, and a footnote's text — which
/// is structured children rather than a sliced value — carries either leaf as
/// its own child with no gate at all. An
/// [`Attrlist`](crate::attributes::Attrlist) is no exception: a link's
/// attribute-list-bearing display text and an image's non-empty bracket are
/// parsed from the match string where they are not verbatim source. The e-mail
/// family keeps a narrow deferral of its own, for an address *abutting* an
/// opaque piece. Each family's differential corpus pins the cases it
/// recognizes.
///
/// An **opaque** piece — a rendered span, an earlier-recognized macro node, a
/// masked passthrough — is admitted where a family carries it *structurally*
/// rather than reading its bytes: a **display or reference text** built with
/// [`macro_text_children`] keeps the piece's own node as a child (see
/// `xref::find_xref_matches`, `links::find_link_macro_matches`, and
/// `links::build_inline_link_node`, the three reference-bearing families to
/// have taken that lift), the way a footnote's content always has.
/// Every value a family *computes* — a target, an attribute list, a display
/// text baked into one `Text` — still defers on it, since the markup an opaque
/// piece folds to exists only at fold time.
pub(super) fn apply_macros<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    masked: Masked<'_>,
    specials: ComputedSpecials,
) -> Vec<InlineNode<'src>> {
    // One shared gate over every family's own sniff, taken while the content
    // is still one lone `Text` node — a plain paragraph's shape. Each family
    // sniffs for its own literals, and every one of those needles — `[[`,
    // `[[[`, `anchor:`, `image:`, `icon:`, `kbd:`/`btn:`/`menu:` with `:[`,
    // `((`, `indexterm` with `:[`, `://`, `link:`, `mailto:`, `@`, `xref:`,
    // and the escaped `&lt;&lt;` — spells at least one of these five bytes,
    // so a value carrying none of them fails every family's sniff before any
    // is asked ([`level_may_have_macros`];
    // `every_macro_family_needle_carries_a_gate_byte` pins the needle list).
    // Nothing to recognize also means nothing to descend into: a lone `Text`
    // node has no children, so the whole step is a no-op.
    if single_text_value(&nodes).is_some_and(|value| !level_may_have_macros(value)) {
        return nodes;
    }

    // The bibliography anchor (`[[[label]]]`) runs before every other family.
    // It runs *only here*, at the content's own top level — its pattern is
    // `^`-anchored, so it can only ever match the very start of the whole
    // content, never the start of a span's children (see
    // [`biblio_anchor_level`]) — which is why it sits outside
    // [`apply_macro_families`]'s own recursion, and why it needs no
    // [`LevelContext`] of its own: the top level is the one level nothing
    // encloses.
    let nodes = biblio_anchor_level(nodes, root, parser, masked);

    let mut saw_xref = false;

    let nodes = apply_macro_families(
        nodes,
        root,
        parser,
        LevelContext::ROOT,
        masked,
        specials,
        false,
        &mut saw_xref,
    );

    // Cross-references (`xref:id[…]`, `<<id>>`) come last, and from the
    // outside in, so this is a pass of its own over the finished tree. Most
    // content holds none and skips it.
    if saw_xref {
        apply_xrefs(nodes, root, parser, masked, specials)
    } else {
        nodes
    }
}

/// Reports whether `value` holds any byte a macro family's own sniff could
/// possibly be satisfied by — see the gate in [`apply_macros`] for the
/// needle-by-needle accounting this five-byte class summarizes.
///
/// `pub(super)` (and re-exported for tests) so
/// `tests::inline_builder_macro_gate` can pin every family's needle
/// against the byte class from outside this module.
pub(crate) fn level_may_have_macros(value: &str) -> bool {
    value
        .bytes()
        .any(|b| matches!(b, b':' | b'[' | b'(' | b'@' | b'&'))
}

/// Applies each macro family at this level — and, first, at every level nested
/// inside it — in a fixed family order. See
/// [`apply_macros`], which wraps this with the once-per-content
/// bibliography-anchor pass.
///
/// # The boundary an enclosing construct presents
///
/// `ctx` is the [`LevelContext`] this level sits in — the character an
/// enclosing construct's own rendering presents immediately before it, which
/// a fully rendered flat string holds there but a level matched in
/// isolation does not have on its own. Two of this step's families read exactly
/// that character: `InlineLinks`'s boundary-prefix group and `INLINE_EMAIL`'s
/// "prefix that causes a mismatch" group (see
/// [`links::inline_link_level`] and [`links::email_level`]). Without it,
/// `*doc@example.org*` links here while a flat-string reading — seeing the `>`
/// that ends `<strong>`, one of that group's own mismatch characters — leaves
/// the address literal.
///
/// Each level's own match string is wrapped in that character before any
/// family's pattern runs over it, and the level's [`Piece`]s are moved into the
/// wrapped string's coordinates with [`LevelContext::shift`] — so a family
/// reads one coordinate system throughout and nothing else in this module
/// changes signature. Only the **opening** character is applied, for the
/// reason [`LevelContext::shift`] itself documents: a boundary class reads one
/// character, while a macro *body* class consumes greedily and would swallow a
/// half-supplied closing one.
///
/// The seven other families read no character before their match — each is
/// anchored on a literal (`image:`, `kbd:`, `menu:`, `indexterm`, `((`, `[[`,
/// `anchor:`, `&lt;&lt;`, `xref:`, `link:`, `mailto:`) that no context
/// character can begin — so for them the wrap is inert, and they take it for
/// uniformity rather than for effect.
///
/// A span that renders **no markup of its own** encloses nothing, so its
/// children read what stands beside the *span* instead; that is
/// [`LevelContext::child_contexts`]'s own job, and this function takes the
/// answer it gives without caring which of the two it is.
///
/// # The boundary a sibling presents
///
/// The same two families read the character a construct written *beside* a
/// rendered span presents, which
/// [`build_match_string`] writes around
/// that span's own placeholder — the two outer characters of its markup, or,
/// for a span rendering to its **body** and nothing else, that body's own two
/// outer characters. Either one it can write only for a span really
/// rendered here, not for the passthrough-extraction pass's own
/// wrapper (see [`Masked`]), whose body stands in as an opaque placeholder
/// regardless of what that body itself renders as. This step is where `masked`
/// is carried, and only here, because these two prefix groups are the only
/// classes in the whole module that read a tag's `>` differently from the
/// bare placeholder: `**bold**https://example.org` links against a
/// fully rendered reading, which sees the `>` that ends `</strong>`, where a
/// quote sub's own `(^|[^\w&;:}])` accepts the two alike. Every other step goes
/// on passing [`Masked::UNKNOWN`](super::special_chars::Masked::UNKNOWN), which
/// is not a shortcut but the same answer stated once.
///
/// # Inside an auto-link's display text
///
/// `in_link_text` is set for a level nested inside the bracketed display text
/// of an [`InlineLinks`](links) match at some enclosing level
/// (`link:https://x.y/docs[`https://x.y/docs`]`, `https://x.y[*https://x.y*]`).
/// Asciidoctor matches that pattern once over the flat string, so the outer
/// match consumes its whole text and a URL inside a span there is never
/// auto-linked a second time; this step matches inside out, so it has to be
/// told — see [`nodes_inside_inline_link_text`]. Such a level skips the
/// auto-link pass alone: every later family still runs over the outer link's
/// text in Asciidoctor, too.
#[allow(clippy::too_many_arguments)]
fn apply_macro_families<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    ctx: LevelContext,
    masked: Masked<'_>,
    specials: ComputedSpecials,
    in_link_text: bool,
    saw_xref: &mut bool,
) -> Vec<InlineNode<'src>> {
    // Recurse into spans/refs first, so every level is matched, inside out.
    // Each nested level is matched in the context its own
    // enclosing construct's rendering presents (see this function's own doc
    // comment); a span the built-in backend renders with no markup of its own
    // is transparent, so `child_contexts` hands its children the character its
    // own *siblings* present instead.
    // A level with no parent node to descend into — the common leaf-only case
    // — skips the context derivation and the walk over its nodes entirely
    // (the same scan-first shape the shown-term hop below uses). The descent
    // mutates each parent's children in place rather than moving every node
    // through a rebuild of the level's vector: only the one field the
    // recursion refines changes hands.
    let has_parent = nodes
        .iter()
        .any(|node| matches!(node, InlineNode::Styled(_) | InlineNode::Ref(_)));

    let mut nodes = nodes;

    if has_parent {
        let contexts = LevelContext::child_contexts(&nodes, ctx, masked);

        // Which of this level's nodes sit inside an auto-link's display text
        // (see this function's own doc comment). A level already inside one
        // passes that down to every node, and need not look.
        let inside_link_text = if in_link_text {
            vec![true; nodes.len()]
        } else {
            nodes_inside_inline_link_text(&nodes, ctx, masked)
        };

        for ((node, inner), in_link_text) in nodes.iter_mut().zip(contexts).zip(inside_link_text) {
            match node {
                // An extraction wrapper's body is **not** this content's to
                // substitute. It is an opaque placeholder for
                // every step from here on, and the body was already
                // substituted once — by the separate, nested `Normal` build
                // the `x-` compatibility form (`[x-]++text++`) runs it
                // through — so descending here would apply this step's
                // families to it a *second* time
                // (`[x-]++**b**https://example.org++` grows an `<a>` inside
                // the `<a>` that build already made). It is also the one
                // place this level's `masked` could not answer even if it did
                // descend, since the list is collected from one content's own
                // top level and knows nothing of a nested build's nodes.
                InlineNode::Styled(styled) if masked.covers(styled.location) => {}

                InlineNode::Styled(styled) => {
                    let children = std::mem::take(&mut styled.children);
                    styled.children = apply_macro_families(
                        children,
                        root,
                        parser,
                        inner,
                        masked,
                        specials,
                        in_link_text,
                        saw_xref,
                    );
                }

                InlineNode::Ref(reference) => {
                    let children = std::mem::take(&mut reference.children);
                    reference.children = apply_macro_families(
                        children,
                        root,
                        parser,
                        inner,
                        masked,
                        specials,
                        in_link_text,
                        saw_xref,
                    );
                }

                _ => {}
            }
        }
    }

    // One shifted match string for the whole level, shared across every
    // family's turn below (see [`shifted_level`]): a family fills it lazily,
    // and a family that rebuilds the level clears it.
    let mut level = LevelSniff::default();

    // The UI macros run before image/icon and only under `experimental`,
    // mirroring Asciidoctor's order and gate.
    let nodes = if parser.is_attribute_set("experimental") {
        let nodes = kbd_btn_macros_level(nodes, root, ctx, masked, &mut level);
        menu_macros_level(nodes, root, ctx, masked, &mut level)
    } else {
        nodes
    };

    let nodes = image_macros_level(nodes, root, parser, ctx, masked, &mut level);

    // Index terms (`((term))`, `(((primary, secondary)))`, `indexterm:[…]`,
    // `indexterm2:[…]`) run after image/icon and before the link families.
    let mut nodes = indexterm_macros_level(nodes, root, parser, ctx, masked, &mut level);

    // A **visible** term's shown text is not a boundary the later families
    // stop at — it is ordinary flow content, and
    // `((a term with a link:t.html[T]))` links exactly as if the parentheses
    // were not there. So the families
    // below descend into the term's own
    // [`children`](crate::inlines::IndexTerm::children), which is where this
    // pass has just put that text. (A *concealed* term shows nothing, so its
    // `children` are empty and there is nothing for them to scan.)
    //
    // Their own level, rather than one flat scan across the term and its
    // neighbours: a term renders its shown text with no markup of its own, so
    // its children read what stands beside the *term*, which is exactly the
    // transparent case [`LevelContext::child_contexts`] already answers.
    //
    // The scan comes first because most levels hold no such term at all, and
    // `child_contexts` builds a `Vec` (and, for a transparent span, this
    // level's whole match string) that would then be thrown away.
    let has_shown_term = nodes
        .iter()
        .any(|node| matches!(node, InlineNode::IndexTerm(term) if !term.children.is_empty()));

    if has_shown_term {
        let contexts = LevelContext::child_contexts(&nodes, ctx, masked);

        for (node, inner) in nodes.iter_mut().zip(contexts) {
            if let InlineNode::IndexTerm(index_term) = node
                && !index_term.children.is_empty()
            {
                // The term's children are their own level, with their own
                // slot.
                let mut term_level = LevelSniff::default();

                index_term.children = apply_reference_families(
                    std::mem::take(&mut index_term.children),
                    root,
                    parser,
                    inner,
                    masked,
                    specials,
                    in_link_text,
                    saw_xref,
                    &mut term_level,
                );
            }
        }

        // A visible term is *transparent* — the boundary characters it
        // presents to this level's match string are its body's own outer
        // characters — so refining its children above can change what this
        // level's string holds. Rebuild it on the next family's turn.
        level.invalidate();
    }

    apply_reference_families(
        nodes,
        root,
        parser,
        ctx,
        masked,
        specials,
        in_link_text,
        saw_xref,
        &mut level,
    )

    // Footnotes are **not** handled here. Every other family's recognition is
    // order-independent (no cross-node side effect), so it is safe for them to
    // run under this function's "resolve a whole subtree's children, then this
    // level" recursion (see the closure at the top of this function). A
    // footnote's assigned number is *not* order-independent, so it needs its
    // own recursive walk that visits nodes in true left-to-right source order
    // regardless of nesting depth — see [`apply_footnotes`], run once, as its
    // own step in [`build`], after `apply_macros` has fully resolved every
    // other family at every level.
}

/// The macro families that run **after** the index-term pass — the three link
/// spellings and inline anchors — in their fixed order. Cross-references come
/// after all of them, in [`apply_xrefs`].
///
/// Split out of [`apply_macro_families`] because it has two callers rather
/// than one: this level, and a visible index term's shown text, which is
/// ordinary flow content reaching exactly these passes. See the call site for
/// why the term's children are their own level, and [`apply_macro_families`]
/// for `in_link_text`.
#[allow(clippy::too_many_arguments)]
fn apply_reference_families<'src>(
    nodes: Vec<InlineNode<'src>>,
    root: Span<'src>,
    parser: &Parser,
    ctx: LevelContext,
    masked: Masked<'_>,
    specials: ComputedSpecials,
    in_link_text: bool,
    saw_xref: &mut bool,
    level: &mut LevelSniff,
) -> Vec<InlineNode<'src>> {
    // Note whether the cross-reference pass has work to do, while the text of
    // this level's links is still part of its match string.
    if !*saw_xref {
        let (s, _, digrams) = level.shifted(&nodes, ctx, masked);
        *saw_xref = digrams & XREF_DIGRAMS != 0 && may_hold_xref(s);
    }

    // Auto-links and formal-URL links (`InlineLinks`) run after the index-term
    // pass and before the `link:`/`mailto:` macro — except inside an enclosing
    // auto-link's own display text, which that link's match already consumed.
    let nodes = if in_link_text {
        nodes
    } else {
        inline_link_level(nodes, root, parser, ctx, masked, specials, level)
    };

    // The `link:`/`mailto:` macro runs after the auto-link pass.
    let nodes = link_macro_level(nodes, root, parser, ctx, masked, specials, level);

    // A bare e-mail address (`doc@example.org`) runs after both URL-link
    // families and before the anchor pass — so an address that is really the
    // tail of a URL, or a `mailto:` macro's own target, is already inside an
    // opaque node and is not re-recognized.
    let nodes = email_level(nodes, root, ctx, masked, level);

    // Inline anchors (`[[id]]`, `anchor:id[…]`) run after the link families and
    // before cross-references, which are a pass of their own (see
    // [`apply_xrefs`]). (The bibliography-anchor pass — a `^`-anchored
    // `[[[id]]]`, recognized only inside a bibliography list item — runs
    // first, in [`apply_macros`], outside this recursion.)
    anchor_macros_level(nodes, root, ctx, masked, level)
}

/// A level's **shifted** match string and [`Piece`] map — one
/// [`build_match_string`]-plus-[`shift`](LevelContext::shift) result, held so
/// the family passes at one level can share a single build rather than each
/// repeating it. A family that rebuilds the level clears the slot; the next
/// family's turn rebuilds it lazily.
pub(super) type LevelStrings = (String, Vec<Piece>);

/// The digram bit for one adjacent byte pair — the single source both the
/// family classes below and [`digram_mask`]'s per-pair classification are
/// built from. Each family's class holds the **first two bytes** of every
/// needle its exact prefilter looks for, so a needle's presence always
/// implies its family's bit: the digram gate can only be more permissive
/// than the `contains` sweep it fronts, and the exact sweep still confirms.
/// `every_family_needle_carries_its_digram` (in the tests below) pins each
/// spelled needle to its class.
const fn digram_bit(a: u8, b: u8) -> u32 {
    match (a, b) {
        (b'[', b'[') => 1 << 0,
        (b'r', b':') => 1 << 1,
        (b'e', b':') => 1 << 2,
        (b'n', b':') => 1 << 3,
        (b'(', b'(') => 1 << 4,
        (b':', b'[') => 1 << 5,
        (b'k', b':') => 1 << 6,
        (b'o', b':') => 1 << 7,
        (b':', b'/') => 1 << 8,
        (b'f', b':') => 1 << 9,
        (b'&', b'l') => 1 << 10,
        (b'd', b':') => 1 << 11,
        (b'u', b':') => 1 << 12,

        _ => 0,
    }
}

/// Whether `b` closes any digram in [`digram_bit`]'s table — the scan's
/// per-byte fast path. Every digram was chosen to end in one of these five
/// characters, all uncommon in prose, so the two-byte classification only
/// runs at the few positions that could close one.
const fn closes_digram(b: u8) -> bool {
    matches!(b, b':' | b'[' | b'(' | b'/' | b'l')
}

/// The digram classes present anywhere in `s`: one fused pass, standing in
/// for every family's own needle sweep over the same bytes.
fn digram_mask(s: &str) -> u32 {
    let bytes = s.as_bytes();
    let mut mask = 0u32;

    for (a, b) in bytes.iter().zip(bytes.iter().skip(1)) {
        if closes_digram(*b) {
            mask |= digram_bit(*a, *b);
        }
    }

    mask
}

/// Anchors: `[[`, and `anchor:`'s `r:` tail.
pub(super) const ANCHOR_DIGRAMS: u32 = digram_bit(b'[', b'[') | digram_bit(b'r', b':');

/// Image/icon macros: `image:`'s `e:` and `icon:`'s `n:` tails.
pub(super) const IMAGE_DIGRAMS: u32 = digram_bit(b'e', b':') | digram_bit(b'n', b':');

/// Index terms: the `((` shorthand and the `indexterm:[`/`indexterm2:[`
/// macro forms' `:[`.
pub(super) const INDEXTERM_DIGRAMS: u32 = digram_bit(b'(', b'(') | digram_bit(b':', b'[');

/// The `link:`/`mailto:` macro: `link:`'s `k:` and `mailto:`'s `o:` tails.
pub(super) const LINK_MACRO_DIGRAMS: u32 = digram_bit(b'k', b':') | digram_bit(b'o', b':');

/// Auto-links: the `://` scheme separator.
pub(super) const INLINE_LINK_DIGRAMS: u32 = digram_bit(b':', b'/');

/// Cross-references: `xref:`'s `f:` tail and the shorthand's escaped
/// `&lt;&lt;` opener.
pub(super) const XREF_DIGRAMS: u32 = digram_bit(b'f', b':') | digram_bit(b'&', b'l');

/// Keyboard/button macros: `kbd:`'s `d:` and `btn:`'s `n:` tails.
pub(super) const KBD_BTN_DIGRAMS: u32 = digram_bit(b'd', b':') | digram_bit(b'n', b':');

/// The menu macro: `menu:`'s `u:` tail.
pub(super) const MENU_DIGRAMS: u32 = digram_bit(b'u', b':');

/// The families' shared per-level sniff state: the one shifted match-string
/// build ([`LevelStrings`]) with its [`digram_mask`], computed at most once
/// per level, however many families ask.
///
/// The string a family reads is the *shifted* one (it carries the enclosing
/// construct's boundary characters), which can only make its prefilter more
/// permissive than the unshifted read the families took before sharing: the
/// real matcher, which always ran over the shifted string, still decides.
#[derive(Default)]
pub(super) struct LevelSniff {
    /// The shared shifted build and its digram mask.
    strings: Option<(LevelStrings, u32)>,
}

impl LevelSniff {
    /// Fills the shared build if it is empty and hands back the entry with
    /// its digram mask; a family tests its class against the mask before
    /// paying for its exact needle sweep.
    pub(super) fn shifted(
        &mut self,
        nodes: &[InlineNode<'_>],
        ctx: LevelContext,
        masked: Masked<'_>,
    ) -> (&str, &[Piece], u32) {
        let ((s, pieces), digrams) = self.strings.get_or_insert_with(|| {
            let (s, pieces) = build_match_string(nodes, masked);
            let shifted = ctx.shift(s, pieces);
            let digrams = digram_mask(&shifted.0);
            (shifted, digrams)
        });

        (s.as_str(), pieces.as_slice(), *digrams)
    }

    /// Clears everything the sniff holds; called by a family that rebuilt
    /// the level (and after the visible-index-term walk, whose child
    /// refinement can change a transparent term's boundary characters).
    pub(super) fn invalidate(&mut self) {
        self.strings = None;
    }
}

/// The single entry point for
/// **every** recognition side effect the macro families above defer —
/// composing [`anchors::apply_biblio_side_effects`],
/// [`image::apply_image_side_effects`], [`links::apply_link_side_effects`], and
/// [`anchors::register_cataloged_anchors`], each its own reviewable
/// building block, into the one call
/// [`SubstitutionGroup::apply`](crate::content::SubstitutionGroup) makes
/// exactly once per parse.
///
/// # Ordering
///
/// The four are called in the crate's own macro-family order (the
/// bibliography anchor, then image/icon, …, links, …, anchors, … — see
/// [`apply_macros`]'s own doc comment): bibliography anchor,
/// then image, then link, then anchor/ref.
/// This is not cosmetic — it is what keeps output identical to
/// the recorded golden output whenever more than one family's side effect
/// touches the *same* shared list. Concretely,
/// [`Parser::record_substitution_warning`] appends to one shared warnings list,
/// and both [`image::apply_image_side_effects`]'s dangerous-link-scheme warning
/// and [`anchors::register_cataloged_anchors`]'s duplicate-id warning write to
/// it — a content whose image triggers the first and whose anchor triggers the
/// second must see the image warning recorded first, matching the
/// image-then-anchor family order. The same holds one
/// step earlier for [`anchors::apply_biblio_side_effects`]'s own duplicate-id
/// warning, recorded ahead of both. (The
/// asset/ref catalogs the three write to are otherwise disjoint from one
/// another — images, links, and refs are three separate lists — so this
/// ordering does not, by itself, need to hold *within* a single catalog; see
/// [`links::apply_link_side_effects`]'s own doc comment for the finer-grained
/// ordering *within* the link family that the golden recordings also require.)
///
/// Index terms, cross-references, and footnotes are not part of this
/// function: index terms and cross-references perform no recognition side
/// effect at all (an index term has no catalog in the HTML backend; a
/// cross-reference is resolved, not registered), and a footnote's one
/// required side effect — its assigned number — is not deferred in the first
/// place (see [`apply_footnotes`](super::footnotes::apply_footnotes)'s own doc
/// comment); it already runs during [`build`](super::build), not here.
///
/// [`SubstitutionGroup::apply`](crate::content::SubstitutionGroup) calls this
/// once per content, from the tree it just built.
///
/// It runs *after* the whole tree is built rather than during the macros step
/// itself. Across contents that preserves document order, and within one
/// content the composition below preserves the crate's own macro-family
/// order, which is what the two orderings above require. `source` and
/// `cataloged` are threaded straight through to
/// [`anchors::register_cataloged_anchors`] — see its own doc comment for both.
///
/// The image and link families' share is [`apply_asset_side_effects`], which
/// a content that catalogs its assets but registers no id calls on its own.
pub(crate) fn apply_macro_side_effects(
    nodes: &[InlineNode<'_>],
    parser: &Parser,
    source: Span<'_>,
    cataloged: &[anchors::ResolvedAnchor],
) {
    anchors::apply_biblio_side_effects(nodes, parser, source);
    apply_asset_side_effects(nodes, parser, source);
    anchors::register_cataloged_anchors(cataloged, parser, source);
}

/// The **asset** side effects alone — [`image::apply_image_side_effects`],
/// then [`links::apply_link_side_effects`], in the family order
/// [`apply_macro_side_effects`] composes them in — without registering a
/// single id: no inline anchor or bibliography entry enters the reference
/// catalog, and no duplicate-id warning is raised.
///
/// "Assets" in Asciidoctor's own sense: the images and links that its
/// `catalog_assets` option catalogs, which Asciidoctor registers while it
/// *converts* inline text. An inline id, by contrast, it registers while it
/// *parses* the few blocks that scan for one (paragraphs, list items,
/// description-list terms, table cells), so a content it only converts
/// catalogs its assets and none of its ids. The document title is such a
/// content, committed through this by `Header::parse`: `= [[a]]T image:a.png[]`
/// catalogs `a.png` and leaves `a` free for a body anchor. A section title, a
/// block title and a single-quoted block attribute value are others. They go
/// through
/// [`SubstitutionGroup::apply_without_ids`](crate::content::SubstitutionGroup::apply_without_ids),
/// whose replay registers no anchor ([`anchors::CatalogedAnchors::Nothing`])
/// and so amounts to this: its bibliography pass finds nothing, since a
/// bibliography anchor is recognized only in a bibliography entry's own text.
pub(crate) fn apply_asset_side_effects(
    nodes: &[InlineNode<'_>],
    parser: &Parser,
    source: Span<'_>,
) {
    image::apply_image_side_effects(nodes, parser, source);
    links::apply_link_side_effects(nodes, parser);
}

/// One recognized macro match at a level, in absolute match-string byte
/// offsets. Shared across the macro families, which differ only in how they
/// *build* a match's node.
pub(super) struct MacroMatch<'src> {
    /// The whole match, `[start, end)`.
    pub(super) full: std::ops::Range<usize>,

    /// What to emit in place of `full`.
    pub(super) kind: MacroMatchKind<'src>,
}

pub(super) enum MacroMatchKind<'src> {
    /// An escaped macro (`\image:…`, `\kbd:[…]`, `\https://…`): drop the single
    /// backslash at `backslash` and keep the rest of the match as literal
    /// nodes, replacing nothing. The backslash is at the match start for the
    /// prefix-less macros, and at the scheme for an escaped auto-link whose
    /// match carries a boundary prefix.
    Unescape { backslash: usize },

    /// A recognized macro, built into its node ([`Image`](InlineNode::Image),
    /// [`Ui`](InlineNode::Ui), [`Ref`](InlineNode::Ref), …). Boxed to keep this
    /// enum small — a macro node is far larger than the
    /// [`Unescape`](Self::Unescape) variant.
    ///
    /// The node replaces only the `consumed` sub-range of the match; the match
    /// text before it (`[full.start, consumed.start)`, a boundary prefix a
    /// non-angle auto-link keeps) and after it (`[consumed.end, full.end)`, the
    /// trailing punctuation a bare URL strips) is kept as literal. For the
    /// macro families that consume their whole match (image, UI,
    /// `link:`/`mailto:`), `consumed` equals the full match, so no prefix
    /// or suffix is kept.
    Node {
        consumed: std::ops::Range<usize>,
        node: Box<InlineNode<'src>>,
    },
}

/// Rebuilds a level's node list from its macro matches: each gap keeps its
/// original nodes; each match becomes either its literal text (an escape, with
/// the leading backslash dropped) or the built macro node. Shared across the
/// macro families, which differ only in how they produce the [`MacroMatch`]
/// list.
pub(super) fn rebuild_macro_level<'src>(
    nodes: Vec<InlineNode<'src>>,
    pieces: &[Piece],
    s: &str,
    matches: Vec<MacroMatch<'src>>,
) -> Vec<InlineNode<'src>> {
    // The level is taken by value: every caller replaces it with the rebuilt
    // vector, so each node re-emitted whole is **moved** out rather than
    // deep-cloned and then dropped with the old vector — the same owning
    // rebuild the quotes step takes, on the same disjointness argument (a
    // gap ends where a node's consumed range starts, a kept suffix starts
    // where it ends, an unescape skips only its backslash, and the cursor
    // only advances). See [`NodeSupply`](super::quotes::NodeSupply).
    let mut supply = TakenNodes::new(nodes);

    let mut out = Vec::new();
    let mut cursor = 0usize;

    for m in matches {
        let MacroMatch { full, kind } = m;

        match kind {
            MacroMatchKind::Unescape { backslash } => {
                // Keep the whole match with the single backslash dropped.
                emit_range_from(&mut supply, pieces, cursor..backslash, &mut out);
                emit_range_from(&mut supply, pieces, (backslash + 1)..full.end, &mut out);
            }

            MacroMatchKind::Node { consumed, node } => {
                // The gap runs to the node, absorbing any kept boundary prefix;
                // the node replaces `consumed`; any stripped trailing
                // punctuation after it is kept as literal.
                emit_range_from(&mut supply, pieces, cursor..consumed.start, &mut out);
                out.push(*node);
                emit_range_from(&mut supply, pieces, consumed.end..full.end, &mut out);
            }
        }

        cursor = full.end;
    }

    if cursor < s.len() {
        emit_range_from(&mut supply, pieces, cursor..s.len(), &mut out);
    }

    out
}

/// Builds the display-text children for a macro whose text is taken **straight
/// from the level's match string** (rather than computed by an attribute-list
/// parse or derived from the target). Shared by the families that recognize
/// such a text — the cross-reference spellings
/// ([`xref::build_xref_node`](xref) and its shorthand) and the
/// `link:`/`mailto:` macro ([`links::build_link_node`](links)) — so the one
/// subtle part, the escaped-special rebuild below, cannot drift between them.
///
/// `raw_text` is the match string's own bytes for `text_range`, and
/// `unescape_bracket` selects the one behavior the callers do *not* share: the
/// `xref:` and `link:`/`mailto:` macro forms unescape an escaped closing
/// bracket (`\]`) in their bracketed text, while the `<<id,text>>` shorthand —
/// which has no
/// bracket to escape — keeps the pair literal.
///
/// The common case is one [`Text`](InlineNode::Text) child: an unescaped
/// bracket makes its logical value a computed (owned) one — a *synthesized*
/// `Text` whose value need not coincide with its source — while otherwise
/// [`text_slice`] recovers the range's own bytes, borrowing a single verbatim
/// run (the builder's `'src`-borrowing goal) and, for a text crossing a
/// [`synthesized`](Piece::synthesized) run, taking the match string's bytes —
/// the expanded value exactly —
/// as an owned value, with only its location falling back to the
/// enclosing run's coarse span.
///
/// [`text_slice`] rather than `text_location.data()`, because a verbatim range
/// is **not always contiguous in the source**: an earlier step can drop a byte
/// from the flow without splicing a node in its place, leaving two adjacent
/// verbatim runs whose match-string bytes run on while their source spans skip
/// one. An escaped attribute reference is exactly that (`link:x[\{name}]`,
/// whose backslash
/// [`apply_attribute_references`](super::attribute_refs::apply_attribute_references)
/// drops as a *gap* in the ranges it emits), and re-reading the enclosing
/// source span would put the backslash back — a byte the tree no
/// longer carries. Slicing the pieces themselves, as [`emit_range`] already
/// does for the structured path below, cannot reintroduce it.
///
/// A text crossing an **escaped special** (`xref:sec[a<b]`, `link:x[a<b]`) or a
/// **restored entity** (`xref:sec[a &copy; b]`), or a **typographic
/// replacement** (`xref:sec[a (C) b]`) — or, degenerately, one
/// [`text_slice`] declines to recover — instead becomes
/// **structured children**, recovered with [`emit_range`]: the
/// leaf is its own [`CharRef`] child that folds
/// back to the same bytes, where one `Text`
/// child holding the match string's `&lt;` (or `&copy;`) would be escaped a
/// second time by
/// the fold.
///
/// A text crossing an **opaque** piece (a rendered span, an
/// earlier-recognized macro node, a masked passthrough) takes that same
/// structured path, and is where it earns its keep: [`emit_range`] clones the
/// piece's whole node into the children, so the text carries the construct
/// itself rather than the markup it will fold to — the recovery a footnote's
/// own content has always used. Only a caller that admits such a piece reaches
/// this (see `xref::find_xref_matches`, `links::find_link_macro_matches`, and
/// `links::build_inline_link_node`);
/// the callers whose gate is still
/// [`range_has_no_opaque_piece`](image::range_has_no_opaque_piece) throughout
/// never hand one in.
///
/// [`emit_range`]: crate::content::inline_builder::quotes::emit_range
/// [`text_slice`]: crate::content::inline_builder::quotes::text_slice
pub(super) fn macro_text_children<'src>(
    raw_text: &str,
    text_range: std::ops::Range<usize>,
    unescape_bracket: bool,
    nodes: &[InlineNode<'src>],
    pieces: &[Piece],
    slicer: &mut LevelSlicer<'src>,
) -> Vec<InlineNode<'src>> {
    let text_location = slicer.source_slice(pieces, text_range.clone());

    // The one-`Text` value, when this range has one: `None` selects the
    // structured rebuild below.
    let value = if !range_is_verbatim_or_synthesized(pieces, &text_range) {
        None
    } else if unescape_bracket && raw_text.contains("\\]") {
        Some(CowStr::from(raw_text.replace("\\]", "]")))
    } else {
        slicer.text_slice(nodes, pieces, text_range.clone())
    };

    match value {
        Some(value) => vec![InlineNode::Text {
            value,
            location: text_location,
        }],

        None => {
            // The text crosses an escaped special (the only atomic piece the
            // callers' gate admits) — or, degenerately, is a range `text_slice`
            // declined to recover. Rebuild it out of the nodes it covers, so
            // each special stays the `CharRef` it already is.
            let mut children = Vec::new();

            if unescape_bracket {
                emit_range_unescaping_brackets(
                    raw_text,
                    text_range,
                    nodes,
                    pieces,
                    slicer,
                    &mut children,
                );
            } else {
                slicer.emit_range(nodes, pieces, text_range, &mut children);
            }

            children
        }
    }
}

/// Emits the nodes `range` covers into `out` (as [`emit_range`] does), with
/// each **escaped closing bracket**'s backslash dropped — the `\]` unescape
/// every bracket-bearing macro form performs, expressed structurally.
///
/// `raw_text` is the level's own match-string slice for `range`, so this
/// agrees with a plain `replace("\\]", "]")` over the same bytes on
/// which backslashes pair off: [`str::match_indices`] scans non-overlapping and
/// left to right, exactly as [`str::replace`] does, so a run of backslashes
/// resolves identically on both sides.
///
/// The unescape is a *gap* in the emitted ranges — every byte but the backslash
/// is emitted — rather than a `replace` over each recovered node. Doing it per
/// node would miss a pair astride two adjacent runs, which two
/// [`Text`](InlineNode::Text) nodes can be without an atomic piece between
/// them: an attribute expansion splices its value as its own node, so a value
/// ending in a backslash followed by a literal `]` (`:t: b\`, then
/// `xref:foo[a<{t}]x]`) puts the two characters in different runs. Skipping the
/// backslash by range is boundary-agnostic, and leaves every surviving fragment
/// borrowing `'src` where a rebuilt value would have had to own its
/// bytes.
///
/// A **rendered** construct in the range is one placeholder in `raw_text`, so a
/// pair *inside* it (`link:x[*a\]b*]`) is not among those the scan finds;
/// [`unescape_brackets_within`] drops its backslash from the emitted node.
///
/// Shared with the footnote family — whose content is *always* structured
/// children, so it has no one-`Text` fast path to take the unescape through —
/// so the two cannot drift on it.
///
/// [`emit_range`]: crate::content::inline_builder::quotes::emit_range
pub(in crate::content::inline_builder) fn emit_range_unescaping_brackets<'src>(
    raw_text: &str,
    range: std::ops::Range<usize>,
    nodes: &[InlineNode<'src>],
    pieces: &[Piece],
    slicer: &mut LevelSlicer<'src>,
    out: &mut Vec<InlineNode<'src>>,
) {
    let first_emitted = out.len();
    let mut cursor = range.start;

    for (offset, _) in raw_text.match_indices("\\]") {
        let backslash = range.start + offset;
        slicer.emit_range(nodes, pieces, cursor..backslash, out);
        cursor = backslash + 1;
    }

    slicer.emit_range(nodes, pieces, cursor..range.end, out);

    for node in out.iter_mut().skip(first_emitted) {
        unescape_brackets_within(node);
    }
}

/// Drops the backslash of each escaped closing bracket (`\]`) in the text a
/// rendered construct **encloses**, for a construct standing inside a macro's
/// own brackets.
///
/// Asciidoctor replaces `\]` with `]` in the whole bracketed text, and by then
/// that text holds the *rendered* markup of any formatting in it, so the
/// replacement reaches the formatted text too (`link:x[*a\]b*]` shows
/// `<strong>a]b</strong>`). Here the construct is a node, so the replacement
/// goes to its children.
///
/// What it leaves alone is what Asciidoctor's own text holds only a
/// placeholder for: a passthrough or a STEM expression, whether it is a leaf
/// or the span an attribute list on a passthrough makes
/// ([`Styled::passthrough`](crate::inlines::Styled)).
///
/// `node` itself being a [`Text`](InlineNode::Text) changes nothing: a run
/// directly in the bracket has had its pairs replaced by the caller, and a
/// second replacement would take a backslash the author kept (`\\]`).
pub(in crate::content::inline_builder) fn unescape_brackets_within(node: &mut InlineNode<'_>) {
    let Some(children) = enclosed_children(node) else {
        return;
    };

    // Walked from the end, because a pair can be astride two adjacent runs (an
    // expanded attribute value ending in the backslash), and what decides
    // whether a run's last backslash goes is the run after it.
    let mut before_bracket = false;

    for child in children.iter_mut().rev() {
        let InlineNode::Text { value, .. } = child else {
            unescape_brackets_within(child);
            before_bracket = false;
            continue;
        };

        let opens_with_bracket = value.starts_with(']');

        if before_bracket && let Some(kept) = value.strip_suffix('\\') {
            *value = CowStr::from(kept.to_string());
        }

        if value.contains("\\]") {
            *value = CowStr::from(value.replace("\\]", "]"));
        }

        before_bracket = opens_with_bracket;
    }
}

/// Replaces each line break in the text a rendered construct encloses with a
/// space, for a construct standing in a macro text that is read as an attribute
/// list.
///
/// Asciidoctor joins the lines of such a text before it parses the list, when
/// the construct is already markup in it, so `image:x.png[*a\nb*]` has the alt
/// text `<strong>a b</strong>`. A text that is *not* read as a list keeps its
/// line breaks, which is why this is apart from [`unescape_brackets_within`];
/// it leaves the same placeholders alone.
pub(in crate::content::inline_builder) fn join_lines_within(node: &mut InlineNode<'_>) {
    for child in enclosed_children(node).into_iter().flatten() {
        match child {
            InlineNode::Text { value, .. } if value.contains('\n') => {
                *value = CowStr::from(value.replace('\n', " "));
            }

            other => join_lines_within(other),
        }
    }
}

/// The text a rendered construct encloses, as nodes, or `None` for one that
/// encloses none or that Asciidoctor's own text holds only a placeholder for
/// (see [`unescape_brackets_within`]).
fn enclosed_children<'a, 'src>(
    node: &'a mut InlineNode<'src>,
) -> Option<&'a mut Vec<InlineNode<'src>>> {
    match node {
        InlineNode::Styled(styled) if styled.passthrough.is_none() => Some(&mut styled.children),
        InlineNode::Ref(reference) => Some(&mut reference.children),
        InlineNode::IndexTerm(term) => Some(&mut term.children),
        _ => None,
    }
}

/// Replaces each escaped closing bracket (`\]`) in a macro's bracketed text
/// with the bracket, as Asciidoctor does **before** it parses that text as an
/// attribute list — so the replacement reaches the positional and the named
/// values alike, quoted or not.
///
/// It must run on the whole text rather than on each piece of it, because a
/// pair can be astride two pieces (see [`emit_range_unescaping_brackets`]), and
/// only once the text is no longer addressed by match-string offsets, since it
/// shortens the text.
pub(super) fn unescape_brackets(text: String) -> String {
    if text.contains("\\]") {
        text.replace("\\]", "]")
    } else {
        text
    }
}

/// Rewrites the **opaque** pieces inside one computed text's own match-string
/// bytes into [`MASKED_PIECE_PLACEHOLDER`] occurrences, returning that text
/// alongside the nodes those occurrences stand for, in left-to-right order.
///
/// This is [`tokened_bracket`](image::tokened_bracket)'s counterpart for a
/// value that is **carried structurally** rather than restored as bytes, and
/// the two differ in exactly one way. A masked passthrough or STEM expression
/// has a body known at build time, so `tokened_bracket` pairs each occurrence
/// with it and the caller can splice those bytes back into a *parsed* value.
/// A rendered [`Styled`](crate::inlines::Styled) span — or any
/// earlier-recognized macro node — has no such body: its markup exists only
/// when the tree is folded. There is still nothing to restore *into bytes*,
/// but there is something to carry: the **node**. So this tokens every atomic
/// piece [`build_match_string`] stands in
/// as one placeholder, whatever kind it is, and the caller splices each node
/// back through [`restored_value_children`].
///
/// The placeholder carries no index of its own — [`Attrlist::parse`] just
/// needs an atomic run at that position, carrying none of the `,`/`=`/`"` a
/// value's own bytes might. Which node an occurrence stands for is recovered
/// by *position*, exactly as for [`tokened_bracket`](image::tokened_bracket):
/// the Nth occurrence, scanned left to right, is `carried[N]`.
///
/// The text comes back with each escaped closing bracket (`\]`) replaced by the
/// bracket, exactly as [`tokened_bracket`](image::tokened_bracket)'s does.
///
/// [`Attrlist::parse`]: crate::attributes::Attrlist::parse
pub(super) fn tokened_text<'src>(
    text: &str,
    range: &std::ops::Range<usize>,
    nodes: &[InlineNode<'src>],
    pieces: &[Piece],
) -> (String, Vec<InlineNode<'src>>) {
    let mut tokened = String::new();
    let mut carried: Vec<InlineNode<'src>> = Vec::new();

    // Walked **piece by piece** rather than by copying the gaps between the
    // opaque ones, because a byte of the match string may belong to no piece
    // at all: `styled_sibling_boundaries` wraps an opaque span's placeholder
    // in the two characters its own rendering presents to a neighbour (the `<`
    // and `>` of a tag), which exist for *recognition* and stand for markup
    // this token already carries whole. Copying them would splice a stray `<`
    // and `>` into the value beside the node.
    for piece in overlapping_pieces(pieces, range) {
        let p_start = piece.s_start;
        let p_end = piece.s_start + piece.s_len;

        let lo = p_start.max(range.start);
        let hi = p_end.min(range.end);

        // The pieces that become a token are the **opaque** ones — atomic, and
        // not one of the three [`CharRef`](InlineNode::CharRef) leaves
        // [`build_match_string`] gives real
        // bytes to. Every other piece contributes its own bytes as it stands,
        // and the caller's own rebuild
        // ([`computed_value_children`]) already knows how to unwind them.
        let opaque = piece
            .atomic
            .then(|| nodes.get(piece.node_index))
            .flatten()
            .filter(|node| charref_entity(node).is_none());

        match opaque {
            Some(node) => {
                let mut node = node.clone();
                unescape_brackets_within(&mut node);
                join_lines_within(&mut node);

                tokened.push_str(MASKED_PIECE_PLACEHOLDER);
                carried.push(node);
            }

            // A piece that keeps its own bytes has them **escaped** on the way
            // in, exactly as in
            // [`tokened_bracket`](image::tokened_bracket): after this, the
            // only `MASKED_PIECE_PLACEHOLDER` occurrences in `tokened` are the
            // ones written just above.
            None => tokened.push_str(&escape_masked_piece_bytes(
                text.get(lo.saturating_sub(range.start)..hi.saturating_sub(range.start))
                    .unwrap_or_default(),
            )),
        }
    }

    // A text that tokened nothing keeps its own bytes as written rather than
    // the piece-by-piece copy above — but still escaped, so every consumer can
    // unescape unconditionally.
    if carried.is_empty() {
        tokened = escape_masked_piece_bytes(text).into_owned();
    }

    (unescape_brackets(tokened), carried)
}

/// Rebuilds a computed value a family reads as a **string** — an `xref`'s
/// `role`, `window` or `xrefstyle`, and the link and image families'
/// equivalents — replacing each [`tokened_text`] token with the *untranslated*
/// text of the node it stands for.
///
/// A string slot has nowhere to put a node, so the alternative to this is
/// refusing the whole match, or spelling the
/// token into the output as either rendered markup or a raw `\u{96}0\u{97}`
/// placeholder. Neither is what
/// the author wrote. What they wrote is the source, so that is what the slot
/// takes.
///
/// "Untranslated" is per node kind, and the two cases differ for a reason:
///
/// - a [`Raw`](InlineNode::Raw) leaf contributes its **value**, not its source
///   span: a passthrough's `+++`/`++`/`$$` delimiters are syntax saying *do not
///   substitute this*, so the body is precisely the literal text the author
///   asked for, and the delimiters have no business in a class name;
/// - every other node contributes its **source span**, so `role=*hl*` yields
///   `*hl*` rather than the `<strong>hl</strong>` the Quotes step made of it.
///   An escaped closing bracket in it (`role=*h\]l*`) is still the enclosing
///   macro's syntax, so its backslash goes, as it does everywhere else in the
///   brackets.
///
/// Attribute references and special characters are untouched by either rule —
/// they are resolved before this value is read (`role={rolename}` still
/// expands), and only markup the *Quotes* step produced is unwound.
///
/// The renderer escapes what it receives for the attribute it is building, so a
/// body carrying a `"` lands inert rather than breaking out. That is this
/// crate's own guarantee: Asciidoctor splices such a body in raw (asciidoctor
/// issue #2661, open since 2018 and settled there as intended behavior), which
/// is a divergence this crate takes deliberately.
///
/// The walk is left to right and **positional**, exactly like
/// [`restored_value_children`]'s: each [`MASKED_PIECE_PLACEHOLDER`]
/// occurrence is sought only in the bytes after the previous one, and is
/// paired with the next of `carried` in turn. `carried` must already be
/// sliced to start at `text`'s own first occurrence — see
/// [`Attrlist::nth_attribute_token_offset`]/
/// [`Attrlist::named_attribute_token_offset`] for how a caller reading `text`
/// out of a larger parsed [`Attrlist`] finds that starting point — since a bare
/// occurrence carries no index of its own to re-align with if `carried` starts
/// anywhere else.
///
/// [`Attrlist`]: crate::attributes::Attrlist
/// [`Attrlist::nth_attribute_token_offset`]: crate::attributes::Attrlist::nth_attribute_token_offset
/// [`Attrlist::named_attribute_token_offset`]: crate::attributes::Attrlist::named_attribute_token_offset
pub(super) fn untranslated_value(text: &str, carried: &[InlineNode<'_>]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    for node in carried {
        let Some(pos) = rest.find(MASKED_PIECE_PLACEHOLDER) else {
            break;
        };

        // Only the bytes *between* occurrences are unescaped: they are the
        // tokener's own copy of the author's text (see
        // [`escape_masked_piece_bytes`]), where a node's untranslated bytes
        // below come straight from the source and never passed through it.
        out.push_str(&unescape_masked_piece_bytes(
            rest.get(..pos).unwrap_or_default(),
        ));

        match node {
            InlineNode::Raw { value, .. } => out.push_str(value.as_ref()),
            other => out.push_str(&other.span().data().replace("\\]", "]")),
        }

        rest = rest
            .get(pos + MASKED_PIECE_PLACEHOLDER.len()..)
            .unwrap_or_default();
    }

    out.push_str(&unescape_masked_piece_bytes(rest));

    out
}

/// Rebuilds a computed value that still holds [`tokened_text`] /
/// [`tokened_bracket`](image::tokened_bracket) tokens as a node's children:
/// each token becomes the node it stands for, and the bytes around it take
/// [`computed_value_children`]'s own rebuild.
///
/// Splicing the node rather than its bytes is what keeps the fold honest. A
/// [`Raw`](InlineNode::Raw) leaf's body is emitted verbatim and a
/// [`Stem`](InlineNode::Stem) leaf's is rendered at fold time — where those
/// same bytes spliced into a
/// [`Text`](InlineNode::Text) would be escaped a second time:
/// `link:x[++<b>a</b>++,role=hl]` would show `&amp;lt;b&amp;gt;` against the
/// golden's `&lt;b&gt;`. A rendered
/// [`Styled`](crate::inlines::Styled) span has no bytes to splice at all —
/// its markup exists only at fold time — so for it the node *is* the only
/// honest reading.
///
/// The walk is left to right and **positional**: each
/// [`MASKED_PIECE_PLACEHOLDER`] occurrence is sought only in the bytes after
/// the previous one, and is paired with the next of `restores` in turn.
/// `restores` must already be sliced to start at `text`'s own first
/// occurrence — see
/// [`Attrlist::nth_attribute_token_offset`]/
/// [`Attrlist::named_attribute_token_offset`] for how a caller reading `text`
/// out of a larger parsed [`Attrlist`] finds that starting point, exactly as
/// [`untranslated_value`] needs it — since a bare occurrence carries no index
/// of its own to re-align with if `restores` starts anywhere else.
///
/// [`Attrlist`]: crate::attributes::Attrlist
/// [`Attrlist::nth_attribute_token_offset`]: crate::attributes::Attrlist::nth_attribute_token_offset
/// [`Attrlist::named_attribute_token_offset`]: crate::attributes::Attrlist::named_attribute_token_offset
pub(super) fn restored_value_children<'src>(
    text: &str,
    restores: &[InlineNode<'src>],
    location: Span<'src>,
    specials: ComputedSpecials,
) -> Vec<InlineNode<'src>> {
    let mut children: Vec<InlineNode<'src>> = Vec::new();
    let mut rest = text;

    for node in restores {
        let Some(pos) = rest.find(MASKED_PIECE_PLACEHOLDER) else {
            break;
        };

        children.append(&mut computed_value_children(
            rest.get(..pos).unwrap_or_default(),
            location,
            specials,
        ));

        children.push(node.clone());
        rest = rest
            .get(pos + MASKED_PIECE_PLACEHOLDER.len()..)
            .unwrap_or_default();
    }

    children.append(&mut computed_value_children(rest, location, specials));

    children
}

/// Rebuilds a value the macros step **computed** off the level's match string
/// as the children a node shows, taking whichever half
/// `specials` names.
///
/// A computed value is the one thing this step reads as *bytes* rather than
/// carrying structurally: it comes back from an
/// [`Attrlist`](crate::attributes::Attrlist) parse, so there is no range of
/// nodes to rebuild it from and its classification has to be re-derived from
/// the bytes themselves. What those bytes are worth is exactly what
/// [`ComputedSpecials`] answers — see its two halves,
/// [`escaped_value_children`] and [`unescaped_value_children`].
pub(super) fn computed_value_children<'src>(
    text: &str,
    location: Span<'src>,
    specials: ComputedSpecials,
) -> Vec<InlineNode<'src>> {
    // This is where a run of a tokened text's own bytes leaves the pipeline,
    // so it is where the tokener's escape comes back off (see
    // [`escape_masked_piece_bytes`]). Its caller
    // ([`restored_value_children`]) has already split the genuine
    // `MASKED_PIECE_PLACEHOLDER` occurrences out, so what arrives here is only
    // ever the author's own bytes — unescaping ahead of the special/entity
    // trichotomy below is safe because none of the escape's own codepoints is
    // an `&`.
    let text = unescape_masked_piece_bytes(text);

    match specials {
        ComputedSpecials::Escaped => escaped_value_children(&text, location),
        ComputedSpecials::Verbatim => unescaped_value_children(&text, location),
    }
}

/// Rebuilds an **already-escaped computed value** — a value a family read off
/// the level's own match string rather than out of the tree, here a reference-
/// or link-family attribute list's positional value — as the nodes that fold
/// back to exactly those bytes, all sharing `location` (the value has no `'src`
/// slice of its own, so the coarse fallback is the only honest span
/// for any part of it).
///
/// The rebuild applies the same trichotomy to a string:
/// [`build_match_string`] gives an escaped
/// special its canonical entity and a *restored* entity its own bytes, while a
/// [`Text`](InlineNode::Text) node holds **logical** text the fold escapes. So
/// the two classes come apart here — the special becomes the character it
/// stands for (inside a `Text` the fold escapes back), and the restored entity
/// becomes its own [`CharRef`](InlineNode::CharRef)`::Entity` leaf (which the
/// fold emits verbatim) — where one `Text` holding both would escape the
/// entity's `&` a second time.
///
/// The scan is left to right, one `&` at a time, precisely because the two
/// classes can nest: `&amp;copy;` is a literal `&` followed by the letters
/// `copy;`, **not** a `&copy;` entity, and only consuming the `&amp;` first
/// tells them apart. That is the same one-level unwind the fold performs in
/// reverse.
///
/// Splitting on the three specials is exact rather than heuristic: inside such
/// a value an `&` can only ever open one of these two classes or stand alone —
/// a verbatim run holds no special at all (the `SpecialCharacters` step split
/// every one into its own leaf) and a synthesized run's own specials are
/// [`Raw`](InlineNode::Raw) leaves, which are opaque and so rejected by the
/// caller's gate. Under an effective order that never escapes a
/// literal `&` *does* survive into a verbatim run, and is left exactly as it
/// is here, since neither class matches it.
///
/// That last branch — a bare `&` opening neither class — is what makes the scan
/// total over arbitrary bytes, and no effective order reaches it: this half is
/// called only for an order that has already escaped
/// ([`ComputedSpecials::Escaped`], dispatched by
/// [`computed_value_children`]), and under one of those every `&` in the
/// level's match string belongs to a leaf that opens a class — a
/// [`Special`](CharRef::Special)'s canonical entity, a restored
/// [`Entity`](CharRef::Entity)'s own bytes, or a typographic
/// [`Replacement`](CharRef::Replacement)'s numeric one. A *literal* `&` (an
/// attribute expansion splicing one in after the escaping step) is a
/// [`Raw`](InlineNode::Raw) leaf, which
/// [`build_match_string`] stands in as an
/// opaque placeholder carrying no `&` at all — so it never reaches a computed
/// value as bytes. The branch is pinned by a direct unit test rather than by
/// the corpus.
///
/// Visible past this module for [`unescaped_value_children`]'s own doc link
/// alone; [`computed_value_children`] is the entry point every caller takes.
pub(super) fn escaped_value_children<'src>(
    text: &str,
    location: Span<'src>,
) -> Vec<InlineNode<'src>> {
    let mut children: Vec<InlineNode<'src>> = Vec::new();
    let mut pending = String::new();
    let mut rest = text;

    while let Some(at) = rest.find('&') {
        let (before, from_amp) = rest.split_at(at);

        // Everything before this `&` is ordinary logical text.
        pending.push_str(before);

        let consumed = if let Some((ch, len)) = special_of(from_amp) {
            // An escaped special: the character it stands for, which the fold
            // escapes back to these very bytes.
            pending.push(ch);
            len
        } else if let Some(entity) = restored_entity_pattern().find(from_amp) {
            // A restored entity: its own leaf, emitted verbatim by the fold.
            if !pending.is_empty() {
                children.push(InlineNode::Text {
                    value: CowStr::from(std::mem::take(&mut pending)),
                    location,
                });
            }

            children.push(InlineNode::CharRef {
                value: CharRef::Entity(CowStr::from(entity.as_str().to_string())),
                location,
            });

            // The pattern is `^`-anchored, so the match ends where the entity
            // does.
            entity.end()
        } else {
            // A bare `&` that opens neither class: ordinary logical text like
            // any other byte. This is what makes the scan total over arbitrary
            // bytes; no effective order presents one here (see this function's
            // own doc comment), so it is pinned by
            // [`a_bare_ampersand_in_a_computed_value_stays_logical_text`]
            // rather than by the corpus.
            pending.push('&');
            '&'.len_utf8()
        };

        rest = from_amp.get(consumed..).unwrap_or_default();
    }

    pending.push_str(rest);

    if !pending.is_empty() {
        children.push(InlineNode::Text {
            value: CowStr::from(pending),
            location,
        });
    }

    children
}

/// The character an escaped special's canonical entity at the start of `rest`
/// stands for, with the entity's own length, or `None` when `rest` does not
/// open one.
fn special_of(rest: &str) -> Option<(char, usize)> {
    // The same three characters `SpecialCharacters` splits into their own
    // leaves, read through `build_match_string`'s own mapping rather than a
    // second copy of it.
    for ch in ['<', '>', '&'] {
        let entity = special_entity(ch);

        if rest.starts_with(entity) {
            return Some((ch, entity.len()));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use super::{
        super::special_chars::Masked,
        ComputedSpecials,
        anchors::{CatalogedAnchors, cataloged_anchors, resolve_cataloged_anchors},
        apply_macro_side_effects, apply_macros, escaped_value_children,
    };
    use crate::{
        Parser, Span,
        content::{
            Content, SubstitutionGroup, SubstitutionStep,
            inline_builder::{build, build_for_group, fold_html},
        },
        inlines::{CharRef, InlineNode, Ref, RefVariant},
        parser::{HtmlInlineRenderer, ModificationContext},
        strings::CowStr,
        warnings::WarningKind,
    };

    // Several tests below call `build_for_group` directly rather than going
    // through `SubstitutionGroup::apply`: each wants only the tree a
    // particular group's steps produce, to inspect its node shape or fold it
    // independently, with no `Content` to store state on and no macro-family
    // registration to replay. See `build_for_group`'s own doc comment for
    // that split of responsibilities.

    #[test]
    fn a_display_text_after_an_escaped_attribute_reference_drops_the_backslash() {
        // `macro_text_children` recovers its value with `text_slice`, not by
        // re-reading the enclosing source span, precisely because a *verbatim*
        // range need not be contiguous in the source: the attribute-references
        // step drops an escaped reference's backslash as a gap in the ranges it
        // emits, leaving two adjacent verbatim runs whose match-string bytes
        // run on while their source spans skip one. Re-reading the span would
        // put the backslash back — a byte the tree no longer
        // carries — so this pins all three families that build a display text
        // through the shared helper.
        let parser = Parser::default();

        for source in [
            r"http://google.com[\{name}]",
            r"link:index.html[\{name}]",
            r"mailto:team@example.org[\{name}]",
            r"xref:target[\{name}]",
            r"<<target,a \{name} b>>",
        ] {
            let nodes = build_for_group(
                &SubstitutionGroup::Normal,
                CowStr::from(source),
                Span::new(source),
                &parser,
                None,
            );

            // The golden itself carries no backslash — the escaped reference
            // drops it — so this one comparison pins both the parity and the
            // drop. (No `{source:?}` message: a multi-line assertion's message
            // argument is a failure-only region, which the coverage report
            // counts as an uncovered line in a file whose tests it measures.)
            let folded = fold_html(&nodes, &HtmlInlineRenderer::new(), &parser.render_context());

            assert_eq!(
                folded,
                crate::content::inline_builder::snapshot::recorded(
                    "build_for_group_escaped_reference",
                    source
                )
            );
            assert!(!folded.contains('\\'));
        }
    }

    #[test]
    fn a_computed_value_is_classified_by_where_the_escaping_step_sits() {
        // [`escaped_value_children`] reads its input as the *escaped* text a
        // family took off the level's match string, so it unwinds one level of
        // the trichotomy: `&lt;` becomes the logical `<` a `Text` node
        // holds, which the fold escapes back. That is exact under an order
        // that runs `SpecialCharacters` **before** `Macros` — every built-in
        // group — and exactly wrong under one that does not, where the same
        // six bytes are the author's own and get spliced in
        // untouched.
        //
        // An attribute list is parsed under *any* order that runs `Macros`, so
        // both readings are reachable, and which one a value takes is decided
        // the way every other classification is: by where the
        // escaping step actually sits in the group's effective order. This
        // pins that decision from both sides over one fixture per family — the
        // three that compute an attribute-list value — so neither half can
        // drift into the other's order.
        let parser = Parser::default().with_intrinsic_attribute(
            "product",
            "Widget",
            ModificationContext::Anywhere,
        );

        // Escapes before `Macros`, as every built-in group does.
        let escaping = SubstitutionGroup::Custom(vec![
            SubstitutionStep::SpecialCharacters,
            SubstitutionStep::AttributeReferences,
            SubstitutionStep::Macros,
        ]);

        // Never escapes at all — `subs=attributes,macros`.
        let verbatim = SubstitutionGroup::Custom(vec![
            SubstitutionStep::AttributeReferences,
            SubstitutionStep::Macros,
        ]);

        // The value is non-verbatim in every fixture (an attribute expansion
        // splices into it), which is what routes it through the computed-value
        // rebuild rather than through `macro_text_children`'s own ranges.
        for text in ["{product} < y", "{product} &lt; y"] {
            for shape in [
                "xref:sec[TEXT,role=hl] here",
                "link:index.html[TEXT,role=hl] here",
                "https://example.org[TEXT,role=hl] here",
            ] {
                let source = shape.replace("TEXT", text);

                // The truth table, in the order the two groups are declared
                // above:
                //
                //   `<`     escaping → `&lt;`     (the escaping step ran, so
                //                                  the value holds `&lt;`,
                //                                  which unwinds to a logical
                //                                  `<` the fold escapes back)
                //   `<`     verbatim → `<`        (nothing escaped it, in
                //                                  either pipeline)
                //   `&lt;`  escaping → `&amp;lt;` (the escaping step escaped
                //                                  the author's own `&`)
                //   `&lt;`  verbatim → `&lt;`     (the author's six bytes,
                //                                  spliced in untouched — the
                //                                  cell that used to unwind
                //                                  one level too far)
                // A corpus per group: the two render the same source
                // differently — which is the whole subject here — and one
                // corpus is keyed by source alone.
                for (corpus, group, expected) in [
                    (
                        "group_order_escaping",
                        &escaping,
                        if text.contains('&') {
                            "Widget &amp;lt; y"
                        } else {
                            "Widget &lt; y"
                        },
                    ),
                    (
                        "group_order_verbatim",
                        &verbatim,
                        if text.contains('&') {
                            "Widget &lt; y"
                        } else {
                            "Widget < y"
                        },
                    ),
                ] {
                    let nodes = build_for_group(
                        group,
                        CowStr::from(source.clone()),
                        Span::new(&source),
                        &parser,
                        None,
                    );

                    let folded =
                        fold_html(&nodes, &HtmlInlineRenderer::new(), &parser.render_context());

                    assert_eq!(
                        folded,
                        crate::content::inline_builder::snapshot::recorded(corpus, &source),
                        "{source:?}"
                    );
                    assert!(folded.contains(expected), "{source:?}: {folded:?}");
                }
            }
        }

        // The `Verbatim` half is *not* "the order has no escaping step" but
        // "none has run yet", so it covers an order that escapes **after**
        // `Macros` too. Only the cross-reference family can be pinned to
        // parity there, because it is the one family whose node stays an
        // unresolved placeholder in the tree
        // when the escaping step runs — so `flatten_prior_markup` leaves it
        // alone, where a link's already-emitted `<a …>` markup is
        // escaped, which is the separate divergence
        // `a_markup_producing_step_before_the_escaping_one_is_a_documented_divergence`
        // pins. Both spellings reach parity; the bare `<` did not before the
        // decision became position-aware.
        let escaping_last = SubstitutionGroup::Custom(vec![
            SubstitutionStep::AttributeReferences,
            SubstitutionStep::Macros,
            SubstitutionStep::SpecialCharacters,
        ]);

        for (source, expected) in [
            ("xref:sec[{product} < y,role=hl] here", "Widget < y"),
            ("xref:sec[{product} &lt; y,role=hl] here", "Widget &lt; y"),
        ] {
            let mut content = Content::from_span(Span::new(source));
            escaping_last.apply(&mut content, &parser, None);

            let nodes = build_for_group(
                &escaping_last,
                CowStr::from(source),
                Span::new(source),
                &parser,
                None,
            );

            let folded = fold_html(&nodes, &HtmlInlineRenderer::new(), &parser.render_context());

            assert_eq!(folded, content.rendered(), "{source:?}");
            assert!(folded.contains(expected), "{source:?}: {folded:?}");
        }
    }

    #[test]
    fn a_bare_ampersand_in_a_computed_value_stays_logical_text() {
        // The third arm of `escaped_value_children`'s scan — an `&` opening
        // neither of the two recoverable classes — is what makes it total over
        // arbitrary bytes, and no effective order presents one: the half runs
        // only for an order that has already escaped, and there every `&` in
        // the level's match string is a `CharRef` leaf's own entity, while a
        // literal one is a `Raw` leaf the match string stands in as an opaque
        // placeholder. So it is pinned directly, on the classification it
        // makes: one logical `Text` run, which the fold escapes back to
        // `&amp;`.
        let src = Span::new("x");
        let children = escaped_value_children("a & b &copy; c &lt; d", src);

        assert_eq!(
            children
                .iter()
                .filter(|n| matches!(n, InlineNode::Text { .. }))
                .count(),
            2,
            "{children:?}"
        );

        // The bare `&` stays inside its own run as logical text; only the
        // entity comes out as its own leaf, and only the escaped special is
        // unwound.
        assert!(
            matches!(&children[0], InlineNode::Text { value, .. } if value.as_ref() == "a & b "),
            "{children:?}"
        );
        assert!(
            matches!(&children[1], InlineNode::CharRef { value: CharRef::Entity(e), .. }
                if e.as_ref() == "&copy;"),
            "{children:?}"
        );
        assert!(
            matches!(&children[2], InlineNode::Text { value, .. } if value.as_ref() == " c < d"),
            "{children:?}"
        );
    }

    #[test]
    fn the_other_families_recognize_a_construct_crossing_a_restored_entity() {
        // A restored entity is a property of the *piece*, not of any one
        // family, so admitting it lifts the boundary wherever a family's own
        // gate is the opaque-piece one — including the families with no
        // escaped-special corpus of their own, which this pins. (The UI
        // family and a footnote's text reach the same parity through their
        // own route; see
        // `the_ui_and_footnote_families_recognize_a_construct_crossing_a_recoverable_piece`
        // below.)
        let parser = Parser::default().with_intrinsic_attribute(
            "experimental",
            "",
            ModificationContext::Anywhere,
        );

        for source in [
            // Index terms: the flow form, the concealed form, and both macros.
            "((term &copy; other))",
            "(((a &copy; b, c)))",
            "indexterm:[a &copy; b]",
            "indexterm2:[a &copy; b]",
            // Anchors: the macro form, the shorthand, and the bibliography
            // anchor.
            "anchor:id[Tom &copy; Jerry]",
            "[[i&copy;d]]text",
            "[[[b&copy;bref]]] entry",
            // A footnote *id*, which is read off the match string (its text
            // is a separate capture — see the companion test).
            "footnote:i&copy;d[Tom]",
            // A bare e-mail address, whose own local part admits an entity.
            "doc&copy;a@example.org",
            // Inline STEM, whose expression is a passthrough.
            "stem:[a &copy; b]",
        ] {
            let nodes = build_for_group(
                &SubstitutionGroup::Normal,
                CowStr::from(source),
                Span::new(source),
                &parser,
                None,
            );

            assert_eq!(
                fold_html(&nodes, &HtmlInlineRenderer::new(), &parser.render_context()),
                crate::content::inline_builder::snapshot::recorded(
                    "build_for_group_restored_entity",
                    source
                ),
                "fold diverged from the golden output for {source:?}"
            );
        }
    }

    #[test]
    fn the_ui_and_footnote_families_recognize_a_construct_crossing_a_recoverable_piece() {
        // The two families this module's `the_other_families_recognize_a_
        // construct_crossing_a_restored_entity` companion once excluded now
        // take the same lift, closing the escaped-special / restored-entity
        // boundary for every macro family:
        //
        // - The **UI** family (`kbd:`/`btn:`/`menu:`) swapped its own gate for
        //   the shared opaque-piece one. Every value a `Ui` node holds is
        //   already-substituted text read out of the match string.
        //
        // - A **footnote's text** needed no code change at all: its content is
        //   structured children (`emit_range` keeps a `CharRef` leaf as its own
        //   child), so it never sliced `'src` for a value in the first place.
        //   What made this look like a boundary was the *harness*: the test
        //   that pinned it drove the golden pipeline and the builder from one
        //   shared `Parser`, so each fixture's footnote was numbered twice (`1`
        //   on the golden side, `2` on the built side) and the two sides
        //   "diverged" for a reason that had nothing to do with the entity.
        //   Hence `parity`, below, which configures one parser per side — the
        //   two-independent-parsers discipline every footnote-bearing corpus in
        //   this module already uses.
        let configure = || {
            Parser::default().with_intrinsic_attribute(
                "experimental",
                "",
                ModificationContext::Anywhere,
            )
        };

        let parity = |source: &str| {
            let built_parser = configure();

            let nodes = build_for_group(
                &SubstitutionGroup::Normal,
                CowStr::from(source),
                Span::new(source),
                &built_parser,
                None,
            );

            assert_eq!(
                fold_html(
                    &nodes,
                    &HtmlInlineRenderer::new(),
                    &built_parser.render_context()
                ),
                crate::content::inline_builder::snapshot::recorded(
                    "build_for_group_recoverable_piece",
                    source
                ),
                "fold diverged from the golden output for {source:?}"
            );
        };

        for (special, entity) in [
            ("kbd:[Ctrl&C]", "kbd:[Ctrl&copy;C]"),
            ("btn:[Save & Close]", "btn:[Save &copy; Close]"),
            ("menu:F&le[Save]", "menu:F&copy;le[Save]"),
            ("menu:File[Save & Exit]", "menu:File[Save &copy; Exit]"),
            ("footnote:[Tom & Jerry]", "footnote:[Tom &copy; Jerry]"),
        ] {
            parity(special);
            parity(entity);
        }
    }

    #[test]
    fn apply_macros_recognizes_a_macro_inside_reference_children() {
        // The macros step descends into a [`Ref`](InlineNode::Ref)'s display
        // children before matching at its own level (mirroring the string
        // pipeline's whole-string pass). The builder never leaves an
        // unrecognized macro inside freshly-built reference children, so this
        // descent is exercised directly: a hand-built `Ref` whose child text is
        // an `image:` macro has that macro recognized inside it.
        let root = Span::new("image:x.png[X]");

        let reference = InlineNode::Ref(Box::new(Ref {
            variant: RefVariant::Link,
            link_form: Some(crate::inlines::LinkForm::Macro),
            target: CowStr::from("https://example.org"),
            children: vec![InlineNode::Text {
                value: CowStr::from(root.data()),
                location: root,
            }],
            roles: vec![],
            window: None,
            nofollow: false,
            noopener: false,
            resolved: None,
            derived: None,
            xrefstyle: None,
            attrs: crate::attributes::Attrlist::empty(root.slice(0..0)),
            location: root,
        }));

        let out = apply_macros(
            vec![reference],
            root,
            &Parser::default(),
            Masked::UNKNOWN,
            ComputedSpecials::Escaped,
        );

        // The reference survives, and its single child is now the recognized
        // image node.
        assert_eq!(out.len(), 1);

        match &out[0] {
            InlineNode::Ref(reference) => {
                assert_eq!(reference.children.len(), 1);

                assert!(
                    matches!(reference.children[0], InlineNode::Image(_)),
                    "expected the child macro to be recognized, got {:?}",
                    reference.children[0]
                );
            }

            other => panic!("expected the Ref to survive, got {other:?}"),
        }
    }

    #[test]
    fn a_family_matching_across_an_earlier_familys_markup_is_a_documented_divergence() {
        // Found by the cross-product sweep in this module's parent
        // (`fold_matches_the_real_pipeline_for_every_construct_in_every_container`),
        // and the same class as
        // [`flatten_prior_markup`](super::super::special_chars::flatten_prior_markup)'s
        // own — a step acting on another step's *emitted markup* — one level
        // finer: not a later **step** reading an earlier step's tags, but a
        // later **family of this same step** reading an earlier family's.
        //
        // The crate's old string-substitution implementation ran its macro
        // families as passes over one flat
        // string, so by the time the cross-reference and footnote passes ran,
        // that string already held the `</a>` the link pass had written. Their
        // patterns matched straight through it, and the bracket a family read
        // as its own could begin inside one link's display text and end outside
        // it: `link:t.html[pre xref:tgt[T] post]` rendered an `<a>` nested
        // inside an `<a>`, because the cross-reference's own bracketed text was
        // `T</a> post`.
        //
        // The cross-reference pass reads that shape the same way, with the link
        // running to the second bracket (see `xref::apply_xrefs`), and leaves
        // out the inner `<a>`.
        //
        // A footnote does not. A tree has no tags to match through: the
        // construct stays where it was written, and the link keeps the text it
        // was given. This is a **keep**: the old implementation's answer lost
        // the link's end tag.

        // `golden_html` is what the old pipeline rendered — kept in the
        // fixture as the recorded half of the divergence now that the
        // pipeline itself is gone, exactly as the divergence corpora keep
        // theirs in `snapshots/`.
        for (source, golden_html, folded_html) in [
            (
                "x link:t.html[pre xref:tgt[T] post] y",
                r##"x <a href="t.html">pre <a href="#tgt">T</a> post</a> y"##,
                r##"x <a href="t.html">pre T post</a> y"##,
            ),
            (
                "x link:t.html[pre footnote:[n] post] y",
                concat!(
                    r##"x <a href="t.html">pre <sup class="footnote">[<a id="_footnoteref_1" "##,
                    r##"class="footnote" href="#_footnotedef_1" title="View footnote.">1</a>]"##,
                    r##"</sup> y"##,
                ),
                r##"x <a href="t.html">pre footnote:[n</a> post] y"##,
            ),
        ] {
            let folded = fold_html(
                &build(Span::new(source), &Parser::default(), None),
                &HtmlInlineRenderer::new(),
                &Parser::default().render_context(),
            );

            assert_eq!(folded, folded_html);

            // The divergence itself, pinned as bytes.
            assert_ne!(folded, golden_html);
        }
    }

    #[test]
    fn registers_every_family_from_a_single_call() {
        let source =
            "image:a.png[] link:b.html[B] https://c.example [[anchor-id]] xref:anchor-id[]";
        let parser = Parser::default().with_catalog_assets(true);
        let nodes = build(Span::new(source), &parser, None);

        apply_macro_side_effects(
            &nodes,
            &parser,
            Span::new(source),
            &resolve_cataloged_anchors(
                &cataloged_anchors(source, CatalogedAnchors::All, true),
                &parser,
                Span::new(source),
            ),
        );

        let catalog = parser.catalog();
        assert_eq!(
            catalog
                .images()
                .iter()
                .map(|i| i.target.clone())
                .collect::<Vec<_>>(),
            ["a.png"]
        );
        assert_eq!(catalog.links(), ["https://c.example", "b.html"]);
        assert!(catalog.contains_id("anchor-id"));
    }

    #[test]
    fn registers_the_recorded_order_and_warnings_for_mixed_families() {
        // A content that exercises every family this function composes in one
        // go: an image whose `link=` targets a dangerous scheme (a warning
        // from the image family) *before* a duplicate anchor id (a warning
        // from the anchor family) — the crate's own image-then-
        // anchor pass order (`apply_macros`'s own doc comment) must land the
        // two warnings in that order, not the reverse. Each side uses its own
        // *independent* parser — the two-independent-parsers
        // discipline every warning-ordering test in this module uses.
        let source = "image:x.png[alt,link=javascript:alert(1)] then [[dup]] and [[dup]]";

        let builder_parser = Parser::default().with_catalog_assets(true);
        let nodes = build(Span::new(source), &builder_parser, None);
        apply_macro_side_effects(
            &nodes,
            &builder_parser,
            Span::new(source),
            &resolve_cataloged_anchors(
                &cataloged_anchors(source, CatalogedAnchors::All, true),
                &builder_parser,
                Span::new(source),
            ),
        );

        // Frozen at the last differentially-verified parity, like every other
        // registration expectation in this module.
        assert_eq!(
            builder_parser
                .catalog()
                .images()
                .iter()
                .map(|i| i.target.clone())
                .collect::<Vec<_>>(),
            ["x.png"],
        );

        let builder_warnings: Vec<_> = builder_parser
            .drain_substitution_warnings_since(0)
            .into_iter()
            .map(|w| w.warning)
            .collect();

        assert_eq!(
            builder_warnings,
            [
                WarningKind::UnsafeLinkSchemeRejected {
                    target: "javascript:alert(1)".to_string()
                },
                WarningKind::DuplicateId {
                    id: "dup".to_string()
                },
            ]
        );
    }

    #[test]
    fn a_bibliography_entry_registers_before_every_other_family() {
        // The bibliography-anchor pass runs *first*, ahead
        // of every other macro family, so a duplicate bibliography id must be
        // warned about before an image's dangerous-link-scheme warning in the
        // one shared warnings list — the same ordering this function's own doc
        // comment records for image-before-anchor, one place earlier. Each side
        // uses its own independent parser.
        let source = "[[[dup]]] image:x.png[alt,link=javascript:alert(1)] entry";

        let builder_parser = Parser::default().with_catalog_assets(true);
        builder_parser.in_bibliography_list_item.set(true);
        builder_parser
            .register_ref("dup", None, crate::document::RefType::Bibliography)
            .unwrap();

        let nodes = build(Span::new(source), &builder_parser, None);
        apply_macro_side_effects(
            &nodes,
            &builder_parser,
            Span::new(source),
            &resolve_cataloged_anchors(
                &cataloged_anchors(source, CatalogedAnchors::All, true),
                &builder_parser,
                Span::new(source),
            ),
        );

        let builder_warnings = builder_parser
            .drain_substitution_warnings_since(0)
            .into_iter()
            .map(|w| w.warning)
            .collect::<Vec<_>>();

        // Frozen at the last differentially-verified parity: the string
        // pipeline's own pass order landed the same two warnings in the same
        // order until the commit that deleted it.
        assert_eq!(
            builder_warnings,
            [
                WarningKind::DuplicateId {
                    id: "dup".to_string()
                },
                WarningKind::UnsafeLinkSchemeRejected {
                    target: "javascript:alert(1)".to_string()
                },
            ]
        );
    }

    #[test]
    fn every_family_needle_carries_its_digram() {
        // The digram gate fronts each family's exact needle sweep, so every
        // needle a family's prefilter looks for must carry at least one byte
        // pair of that family's class — otherwise the gate would silently
        // disable the construct. Each needle is spelled here as its family's
        // prefilter spells it.
        use super::{
            ANCHOR_DIGRAMS, IMAGE_DIGRAMS, INDEXTERM_DIGRAMS, INLINE_LINK_DIGRAMS, KBD_BTN_DIGRAMS,
            LINK_MACRO_DIGRAMS, MENU_DIGRAMS, XREF_DIGRAMS, digram_mask,
        };

        for (family, class, needles) in [
            ("anchors", ANCHOR_DIGRAMS, &["[[", "anchor:"][..]),
            ("image", IMAGE_DIGRAMS, &["image:", "icon:"][..]),
            ("indexterm", INDEXTERM_DIGRAMS, &["((", ":["][..]),
            ("link macro", LINK_MACRO_DIGRAMS, &["link:", "mailto:"][..]),
            ("inline link", INLINE_LINK_DIGRAMS, &["://"][..]),
            ("xref", XREF_DIGRAMS, &["xref:", "&lt;&lt;"][..]),
            ("kbd/btn", KBD_BTN_DIGRAMS, &["kbd:", "btn:"][..]),
            ("menu", MENU_DIGRAMS, &["menu:"][..]),
        ] {
            for needle in needles {
                assert_ne!(
                    digram_mask(needle) & class,
                    0,
                    "{family}: needle {needle:?} carries no byte pair of its class"
                );
            }
        }
    }

    /// An inline macro's attribute list gets no attribute-reference pass of
    /// its own: Asciidoctor 2.0.26 splits every inline macro's bracket with a
    /// bare `AttributeList#parse` (no `sub_input`), so the content-level
    /// attributes step is the only one that expands a reference there. Every
    /// expected value below is Asciidoctor's own output for the same
    /// document (`asciidoctor -e`), its `<p>` wrapper aside.
    mod attrlist_attribute_references {
        #![allow(clippy::expect_used)]
        #![allow(clippy::panic)]

        use crate::{
            Document, Parser,
            blocks::{Block, FindBlocks},
        };

        const HEADER: &str = ":t: Text\n:icons: font\n\n[[a]]anchor\n\n";

        fn last_paragraph(body: &str) -> String {
            let source = format!("{HEADER}{body}\n");
            let doc: Document = Parser::default().parse(&source);

            doc.descendant_blocks()
                .filter_map(|block| match block {
                    Block::Simple(simple) => Some(simple.content().rendered().to_string()),
                    _ => None,
                })
                .last()
                .expect("expected at least one paragraph")
        }

        fn assert_renders(body: &str, expected: &str) {
            assert_eq!(last_paragraph(body), expected, "for {body:?}");
        }

        #[test]
        fn subs_without_attributes_leave_a_reference_literal() {
            for (body, expected) in [
                (
                    "[subs=macros]\nlink:https://example.com[{t},role=x]",
                    r#"<a href="https://example.com" class="x">{t}</a>"#,
                ),
                (
                    "[subs=macros]\nlink:https://x.y[role={t}]",
                    r#"<a href="https://x.y" class="bare {t}">https://x.y</a>"#,
                ),
                (
                    "[subs=macros]\nhttps://x.y[{t},role=x]",
                    r#"<a href="https://x.y" class="x">{t}</a>"#,
                ),
                (
                    "[subs=macros]\nmailto:a@b.c[{t},subj]",
                    r#"<a href="mailto:a@b.c?subject=subj">{t}</a>"#,
                ),
                (
                    "[subs=macros]\nmailto:a@b.c[x,{t}]",
                    r#"<a href="mailto:a@b.c?subject=%7Bt%7D">x</a>"#,
                ),
                (
                    "[subs=macros]\nimage:a.png[{t}]",
                    r#"<span class="image"><img src="a.png" alt="{t}"></span>"#,
                ),
                (
                    "[subs=macros]\nimage:a.png[alt=x,title={t}]",
                    r#"<span class="image"><img src="a.png" alt="x" title="{t}"></span>"#,
                ),
                (
                    "[subs=macros]\nicon:heart[{t}]",
                    r#"<span class="icon"><i class="fa fa-heart fa-{t}"></i></span>"#,
                ),
                (
                    "[subs=macros]\nicon:heart[title={t}]",
                    r#"<span class="icon"><i class="fa fa-heart" title="{t}"></i></span>"#,
                ),
                (
                    "[subs=macros]\nxref:a[{t},role=x]",
                    r##"<a href="#a" class="x">{t}</a>"##,
                ),
                (
                    "[subs=macros]\nxref:a[x,role={t}]",
                    r##"<a href="#a" class="{t}">x</a>"##,
                ),
                ("[subs=macros]\nindexterm2:[{t},see=y]x", "{t}x"),
            ] {
                assert_renders(body, expected);
            }
        }

        #[test]
        fn an_escaped_reference_is_not_expanded_a_second_time() {
            for (body, expected) in [
                (
                    r"link:https://x.y[\{t},role=x]",
                    r#"<a href="https://x.y" class="x">{t}</a>"#,
                ),
                (
                    r"link:https://x.y[role=\{t}]",
                    r#"<a href="https://x.y" class="bare {t}">https://x.y</a>"#,
                ),
                (
                    r#"link:https://x.y["\{t}",role=x]"#,
                    r#"<a href="https://x.y" class="x">{t}</a>"#,
                ),
                (
                    r"https://x.y[\{t},role=x]",
                    r#"<a href="https://x.y" class="x">{t}</a>"#,
                ),
                (
                    r"mailto:a@b.c[\{t},subj]",
                    r#"<a href="mailto:a@b.c?subject=subj">{t}</a>"#,
                ),
                (
                    r"mailto:a@b.c[x,\{t}]",
                    r#"<a href="mailto:a@b.c?subject=%7Bt%7D">x</a>"#,
                ),
                (
                    r"xref:a[\{t},role=x]",
                    r##"<a href="#a" class="x">{t}</a>"##,
                ),
                (
                    r"xref:a[x,role=\{t}]",
                    r##"<a href="#a" class="{t}">x</a>"##,
                ),
                (r"indexterm2:[\{t},see=y]x", "{t}x"),
                // The image family's verbatim bracket used to be parsed from
                // the source slice (`\{t}`), whose own attribute pass gave the
                // right answer here only by accident.
                (
                    r"image:a.png[\{t},title=x]",
                    r#"<span class="image"><img src="a.png" alt="{t}" title="x"></span>"#,
                ),
                (
                    r"icon:heart[2x,title=\{t}]",
                    r#"<span class="icon"><i class="fa fa-heart fa-2x" title="{t}"></i></span>"#,
                ),
            ] {
                assert_renders(body, expected);
            }
        }

        #[test]
        fn an_escaped_reference_under_subs_without_attributes_keeps_its_backslash() {
            for (body, expected) in [
                (
                    "[subs=macros]\nlink:https://x.y[\\{t},role=x]",
                    r#"<a href="https://x.y" class="x">\{t}</a>"#,
                ),
                (
                    "[subs=macros]\nimage:a.png[\\{t}]",
                    r#"<span class="image"><img src="a.png" alt="\{t}"></span>"#,
                ),
                (
                    "[subs=macros]\nxref:a[x,role=\\{t}]",
                    r##"<a href="#a" class="\{t}">x</a>"##,
                ),
            ] {
                assert_renders(body, expected);
            }
        }

        #[test]
        fn a_value_holding_attrlist_syntax_is_split_after_content_level_expansion() {
            // The attributes step expands the reference before the macro is
            // matched, so the value's own `,`, `=` or `]` is markup by the
            // time the bracket is split, as in Asciidoctor.
            let header = ":c: a,role=y\n:b: x]y\n:e: k=v\n\n";

            for (body, expected) in [
                (
                    "link:https://x.y[{c}]",
                    r#"<a href="https://x.y" class="y">a</a>"#,
                ),
                ("link:https://x.y[{b}]", r#"<a href="https://x.y">x</a>y]"#),
                (
                    "image:a.png[{e}]",
                    r#"<span class="image"><img src="a.png" alt="a"></span>"#,
                ),
                ("xref:a[{c}]", r##"<a href="#a" class="y">a</a>"##),
            ] {
                assert_renders(&format!("{header}{body}"), expected);
            }
        }

        #[test]
        fn a_counter_in_a_bracket_advances_once() {
            assert_renders(
                "link:https://x.y[{counter:n},role=x] {n}",
                r#"<a href="https://x.y" class="x">1</a> 1"#,
            );

            assert_renders(
                "[subs=macros]\nlink:https://x.y[{counter:n},role=x]",
                r#"<a href="https://x.y" class="x">{counter:n}</a>"#,
            );
        }

        #[test]
        fn a_block_macro_attribute_list_keeps_its_own_attribute_pass() {
            // Asciidoctor's parser does substitute a block macro's attribute
            // list (`parse_attributes … sub_input: true`): for
            // `image::a.png[\{t},title={t}]` it renders `alt="{t}"` and the
            // title `Text`.
            let doc = Parser::default().parse(":t: Text\n\nimage::a.png[\\{t},title={t}]\n");

            let Some(Block::Media(media)) = doc.descendant_blocks().last() else {
                panic!("expected a media block");
            };

            let attrlist = media.macro_attrlist();
            assert_eq!(attrlist.nth_attribute(1).map(|a| a.value()), Some("{t}"));
            assert_eq!(
                attrlist.named_attribute("title").map(|a| a.value()),
                Some("Text")
            );
        }

        #[test]
        fn an_escaped_reference_in_an_anchor_reftext_keeps_its_whole_text() {
            // The shorthand anchor's reference text used to be cut from the
            // source slice by the unescaped text's length (`\{t` for
            // `\{t}`).
            assert_renders("[[b,\\{t}]]x\n\nxref:b[]", r##"<a href="#b">{t}</a>"##);

            assert_renders("[[b,a\\{t}b ]]x\n\nxref:b[]", r##"<a href="#b">a{t}b</a>"##);
        }
    }
}
