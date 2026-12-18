//! Builds the inline AST **directly from source in a single forward pass**.
//!
//! See this module's own `README.md` for the background this doc comment
//! assumes — how the crate's inline-substitution implementation moved from
//! string rewriting to this tree, the escaping-order rule several steps
//! below refer to, and how a construct with no `Span`-typed field recovers
//! its text from a level's match string. See "What \"defer\" means" below
//! for what "defer"/"deferred" means throughout the comments here (several
//! distinct senses share the word).
//!
//! Each substitution step is recast as a **transducer** over a node list,
//! `Vec<InlineNode<'src>> -> Vec<InlineNode<'src>>`, that refines the tree in
//! place. Building the tree directly gives two properties that recovering it
//! after the fact from a rendered string cannot:
//!
//! 1. **Honest per-node spans.** A node is sliced straight from the source
//!    [`Span`], so its `location` reports the real `line`/`col`/`offset` of the
//!    construct, instead of every node carrying the whole-content span.
//! 2. **`'src` borrowing by construction.** A verbatim text run's `value`
//!    borrows the very bytes its `location` covers, so the common case does not
//!    allocate.
//!
//! # What each step does
//!
//! - [`build`] seeds a single borrowed whole-source [`Text`](InlineNode::Text)
//!   node and threads it through the steps; [`build_from_value`] generalizes
//!   the seed to the `(value, location)` pair
//!   [`Content`](crate::content::Content) itself is built from, so a genuinely
//!   multi-line, filtered block — whose joined text has no single contiguous
//!   `'src` slice — can be processed too, with every node it produces falling
//!   back to `location` as its coarse span.
//! - [`apply_special_characters`] splits each `Text` run on `<`/`>`/`&` into
//!   precise-span [`Text`](InlineNode::Text) and
//!   [`CharRef`](InlineNode::CharRef) nodes.
//! - [`apply_quotes`] recognizes [quoted text] and wraps each matched run in a
//!   [`Styled`](crate::inlines::Styled) span, **introducing nesting** — `*a _b_
//!   c*` becomes a tree, not a flat run. It matches with the *exact*
//!   [`quote_subs`] patterns the crate uses for quoted text everywhere. An
//!   attributed span's own attribute list (`['a<b']*bold*`) is parsed from the
//!   level's **match string** — the escaped bytes recovered from the level's
//!   own haystack, since `specialcharacters` has already run — so the entity,
//!   not the author's raw `<`, reaches the rendered `class`/`id` (see
//!   [`quote_attributes`](quotes)).
//! - [`apply_attribute_references`] recognizes attribute references (`{name}`),
//!   splicing a set attribute's resolved value into the node stream, classified
//!   into [`Text`](InlineNode::Text) and [`Raw`](InlineNode::Raw) runs — a
//!   literal `<`/`>`/`&` in the value is *not* re-escaped, since
//!   [`apply_special_characters`] has already run, unless the group's effective
//!   order puts that step *after* this one (only a `subs=` list can, and
//!   `subs=attributes+` does), in which case the value is spliced as one
//!   ordinary `Text` run for it to escape (see [`SplicedSpecials`]). It uses
//!   the shared [`ATTRIBUTE_REFERENCE`](crate::content::ATTRIBUTE_REFERENCE)
//!   pattern. A `counter`/`counter2` directive resolves *and advances* the
//!   named counter via [`Parser::counter`], the same required side effect
//!   [`apply_footnotes`] performs for footnote numbering. A missing-attribute
//!   reference under `AttributeMissing::Drop` / `::DropLine` *is* recognized
//!   (unlike this doc comment's other uses of "defer") — what's deferred is
//!   only the decision of what removing it does to the surrounding line, which
//!   `surviving_lines` picks up once every match at the level is known (see
//!   [`apply_attribute_references`] and the README's "What \"defer\" means"
//!   section for the two narrower shapes this can't resolve at all). A
//!   character replacement *inside* an expanded value ((C) → ©, `--`, …) is
//!   recognized too: [`build_match_string`](quotes::build_match_string) looks
//!   inside a [`synthesized`](quotes::Piece::synthesized) run rather than
//!   treating it as opaque, and no **macro** family defers there. An
//!   [`Attrlist`] a node carries needs no `'src` slice of its own — an image's
//!   bracket, both link families' attribute-list-bearing display texts, and an
//!   attributed span's own list are parsed from the level's own match string
//!   and [`into_owned`](Attrlist::into_owned)ed off it — so
//!   [`range_is_verbatim`](macros::image::range_is_verbatim) survives only
//!   where a *borrow* is still preferred, not as a boundary. And a macro
//!   needing only its own *text* (no `Span`-typed field) — an anchor's id, a
//!   bare e-mail address, a UI macro's keys/label/menu path, an index term's
//!   shown text, or a cross-reference's target and reference text — is
//!   recovered exactly via [`text_slice`](quotes::text_slice) or straight out
//!   of the match string instead (see
//!   [`range_is_verbatim_or_synthesized`](macros::image::range_is_verbatim_or_synthesized),
//!   and [`range_has_no_opaque_piece`](macros::image::range_has_no_opaque_piece)
//!   for the families whose gate also admits an escaped special, a restored
//!   entity, or a typographic replacement).
//! - [`apply_character_replacements`] recognizes [character replacements] —
//!   `(C)`, `--`, `...`, arrows, apostrophes, and restored entities — replacing
//!   each with a [`CharRef::Replacement`](crate::inlines::CharRef::Replacement)
//!   or [`CharRef::Entity`](crate::inlines::CharRef::Entity) leaf. It matches
//!   over the *escaped* text, as Asciidoctor does, so an arrow (`-&gt;`) or
//!   entity (`&amp;copy;`) can straddle a `Text`/`CharRef` boundary.
//! - [`apply_macros`] recognizes **image and icon macros** (`image:target[…]`,
//!   `icon:target[…]`), the **UI macros** (`kbd:[…]`, `btn:[…]`, `menu:…[…]`),
//!   the **`link:`/`mailto:` macro** (`link:target[…]`, `mailto:addr[…]`),
//!   **auto-links and formal-URL links** (`https://example.org`,
//!   `https://example.org[text]`), **bare e-mail addresses**
//!   (`doc@example.org`), **cross-references** in both the
//!   `xref:` macro form (`xref:id[text]`) and the `<<id>>` shorthand, and
//!   **inline anchors** (`[[id]]`, `[[id,reftext]]`, `anchor:id[reftext]`) and
//!   **index terms** (`((term))`, `(((primary, secondary)))`, `indexterm:[…]`,
//!   `indexterm2:[…]`), replacing each with an [`Image`](InlineNode::Image),
//!   [`Ui`](InlineNode::Ui), [`Ref`](InlineNode::Ref),
//!   [`Anchor`](InlineNode::Anchor), or [`IndexTerm`](InlineNode::IndexTerm)
//!   node. An image node
//!   captures its own owned [`Attrlist`] — the step that makes a macro node
//!   *self-describing*; a link or cross-reference node bakes its computed display
//!   text into [`Text`](InlineNode::Text) children so its fold needs no
//!   build-time state. A link whose display text carried its own attribute list
//!   (`link:x[text,role=hl]`) likewise carries the parsed
//!   [`Attrlist`] on [`Ref::attrs`](crate::inlines::Ref::attrs)
//!   — needed because `render_link` reads more out of it than `roles`/`window`
//!   alone (an `id`, a `title`, the `nofollow`/`noopener` options) — sliced
//!   from `'src` where that text is verbatim, and parsed from the match string
//!   otherwise; a `mailto:` text's own comma-delimited subject/body is encoded
//!   straight into the target, the same way. A bare address needs no attribute
//!   list at all — it folds through the same `render_link` with a `mailto:`
//!   target and the address as its display text — so, like an anchor's id, it
//!   is recognized even inside a [`synthesized`](quotes::Piece::synthesized)
//!   run; an address carrying an escaped `&`, or one abutting an
//!   already-recognized construct (whose *rendered* last character the
//!   pattern's mismatch-prefix group reads and a placeholder hides — the same
//!   boundary the auto-link family's own required prefix already enforces), is
//!   deferred. A link node also records **which of the three spellings** wrote
//!   it ([`Ref::link_form`](crate::inlines::Ref::link_form)) — a fact a
//!   consumer writing AsciiDoc back out needs, and the one
//!   [`apply_link_side_effects`](macros::links::apply_link_side_effects) reads
//!   to fill the asset catalog in the order AsciiDoc's own substitution does
//!   (three passes over the whole content, not document order). Recording it
//!   on the node rather than re-deriving it from the node's `location` is what
//!   lets a `link:`/`mailto:` macro be recognized when its own marker is not
//!   verbatim source — a *wholly* expanded macro (`:m: link:index.html[Docs]`,
//!   then `{m}`), one in a wholly-synthesized seed, and one written inside
//!   markup an earlier step of the same order flattened. Each family matches
//!   with a pattern private to its own module (`INLINE_IMAGE_MACRO`,
//!   `INLINE_KBD_BTN_MACRO`, `INLINE_MENU_MACRO`, `INLINE_LINK_MACRO`,
//!   `INLINE_LINK`, `INLINE_EMAIL`, `INLINE_XREF`, `INLINE_ANCHOR`,
//!   `INLINE_INDEXTERM`), and borrows from `'src` only where the macro is
//!   verbatim source. The UI macros are recognized only under the
//!   `experimental` document attribute, exactly as Asciidoctor gates them. The
//!   cross-reference pass claims the same-document, inter-document, and
//!   document-as-a-whole target forms in both spellings (`xref:id[text]` and
//!   `<<id>>` / `<<id,text>>`), and the `xref:` macro's own attribute-list
//!   text, so what a cross-reference defers is decided entirely by the gate
//!   that precedes both builders — and that gate now admits a
//!   [`synthesized`](quotes::Piece::synthesized) run, since nothing on a
//!   `Ref{Xref}` node is `Span`-typed (its own attribute list is parsed from a
//!   normalized copy, never a source slice), so a cross-reference inside an
//!   expanded attribute value is recognized with its exact target and text.
//!   That same gate also admits an **escaped special** for the cross-reference
//!   family (`xref:sec[a<b]`, `<<sec,Tom & Jerry>>`), for the
//!   **`link:`/`mailto:` macro** (`link:a&b.html[]`, `link:index.html[a < b]`),
//!   and for the **auto-link / formal-URL** family in both of `INLINE_LINK`'s
//!   branches (`https://example.org/?a=1&b=2`, `https://example.org[a < b]`,
//!   `<https://example.org/a&b>`): the level's match string carries a
//!   [`CharRef`](InlineNode::CharRef)`::Special`'s canonical entity — the same
//!   escaped bytes every value these families read off that string reads.
//!   The display text then becomes **structured children** rather than one
//!   sliced or baked `Text` — the special stays the `CharRef` it already is,
//!   folding back to the same entity instead of being escaped twice — which for
//!   a *bare* link (a macro's target-derived text, an auto-link's or an angle
//!   link's URL) covers the text it shows as well. A **restored entity**
//!   (`&copy;`, `&#8217;`) and a **typographic replacement** (`(C)`, a smart
//!   apostrophe, an arrow) are admitted on the same terms, for **every**
//!   family at once, since recoverability is a property of the piece rather
//!   than of the family reading across it: the match string carries the
//!   entity's own bytes, and a replacement's built-in rendering
//!   ([`replacement_entity`](quotes::replacement_entity)). All of these pieces
//!   are also admitted in a display text carrying an attribute list, and in a
//!   **bare URL whose trailing-punctuation strip** cuts inside an escaped
//!   special (`https://example.org/a&`, whose match-string tail `&amp;` ends in
//!   the very `;` the strip keys off), where the leaf is split into two
//!   [`Raw`](InlineNode::Raw) halves. A display/reference text crossing a
//!   rendered *span* (`xref:id[*bold*]`, `<<id,*bold*>>`, `link:x[*bold*]`,
//!   `https://example.org[*bold*]`) is admitted for every
//!   **reference-bearing** family — the cross-reference one, the
//!   `link:`/`mailto:` macro, and the auto-link / formal-URL family — each of
//!   which carries it *structurally*: a span really is unrecoverable — it
//!   exists only as rendered markup produced at fold time, with no source
//!   bytes to read back — but a display text is never read as
//!   bytes, and
//!   [`macro_text_children`](macros::macro_text_children)'s
//!   [`emit_range`](quotes::emit_range) path clones the piece's own **node**
//!   into the children, the way a footnote's content always has. What each
//!   family *computes* off the match string — a target, an attribute list's
//!   parsed value, a bare link's shown text (a slice of its own target) —
//!   keeps the gate, and so does the recognition's own
//!   agreement: matching over one placeholder rather than over rendered markup
//!   leaves a handful of documented divergences from a markup-based reading —
//!   cases where markup would carry a `]` or `&gt;&gt;` inside the span, or its
//!   own attribute-list `=`/`,` probe beside a comma — each the
//!   markup-perturbed reading against the tree's well-formed one. A
//!   **cross-reference** carries it through its *attribute-list* text too
//!   (`xref:sec[*bold*,role=hl]`): the value that parse hands back becomes the
//!   node's children, so each opaque piece is tokened before the split
//!   ([`tokened_text`](macros::tokened_text)) and spliced back as the node
//!   itself ([`restored_value_children`](macros::restored_value_children)).
//!   The boundary is then drawn per **slot** rather than per family — a piece
//!   reaching the `window=` / `role=` / `xrefstyle=` this family reads as a
//!   *string* has no bytes to be read as, and that shape alone defers. The
//!   token is what makes the *split* reproducible — a bracket's `,` / `=` / `"`
//!   are the only bytes it reads, and a placeholder carries none of them.
//!   Splitting over the piece's own rendered **markup** would carry them
//!   instead: `xref:sec[a *b, c* d,role=hl]` renders
//!   `a <strong>b, c</strong> d`, whose list would split at the comma inside the
//!   tag and leave the anchor's text as `a <strong>b`, unbalanced — disagreeing
//!   with the tree's own reading about the match's extent, which would let a
//!   comma inside a span decide whether the
//!   macro was recognized **at all**. That is the wrong answer, so **the tree's
//!   split is the one that stands** and this
//!   crate diverges from Asciidoctor for that shape.
//!   The principle it rests on: a bracket
//!   split must not read bytes that a markup-producing step introduced, and the
//!   tokened side is exactly the side that holds to it. The two **link**
//!   families take the same move through
//!   [`tokened_bracket`](macros::image::tokened_bracket), which under
//!   [`Tokened::MaskedOrRendered`](macros::image::Tokened) admits a rendered
//!   piece and pairs it with the build-time fold — faithful for a value
//!   nothing emits, which is exactly the display text, and refused for every
//!   other slot `render_link` writes out. An image's attribute list is
//!   recognized over a rendered span too, with that span's build-time fold as
//!   its bytes. An anchor renders from its id alone, so it is recognized
//!   whenever that id does not cross a rendered span — its character class
//!   rules out an escaped special entirely. Unlike every other
//!   reference-bearing family, an anchor is now recognized even when its id
//!   sits inside a [`synthesized`](quotes::Piece::synthesized) run (an
//!   attribute expansion, or — reached at a tree's root — a filtered multi-line
//!   block's own joined seed): [`text_slice`](quotes::text_slice) recovers the
//!   id's exact text there, with only the node's `location` falling back to the
//!   coarse enclosing span. A non-verbatim reference text — which does not
//!   reach the flow — still just leaves the node's `reftext` unpopulated
//!   without deferring the whole anchor.
//!   Likewise a *concealed* index term (`indexterm:[…]`, `(((…)))`) renders
//!   nothing, so it too is always recognized; a *visible* term (`indexterm2:[…]`,
//!   `((term))`) shows its text in the flow, and where that text **encloses** a
//!   rendered span it is carried as the node's
//!   [`children`](crate::inlines::IndexTerm::children) rather than as a computed
//!   string, so the span's markup is written by the fold (`((*tiger*))`). Only
//!   an argument that is *both* an **attribute list** (an `=`) and enclosing
//!   such a span still defers, its shown term coming back from
//!   [`Attrlist::parse`](crate::attributes::Attrlist) rather than from a range;
//!   a plain attribute list is not deferred, since the list only decides which
//!   of that argument's own bytes are shown and is consumed rather than
//!   carried. An escaped shorthand keeps its match literal
//!   minus the backslash, *except* the paren-wrapped `\(((x)))`, which
//!   Asciidoctor still renders as the flow term nested inside it: that one
//!   becomes a **pair** of matches (the backslash's own, then the term's,
//!   keeping a literal paren at each end). The **UI**, **index-term**, and
//!   **cross-reference** families share the anchor's synthesized-run lift, and
//!   for the same reason — none of those nodes carries a `Span`-typed field, so
//!   a `kbd:`/`btn:`/`menu:` macro, an index term, or a cross-reference inside
//!   an expanded attribute value is recognized with its exact text (only the
//!   node's `location` taking the coarse fallback).
//! - [`apply_footnotes`] recognizes **footnotes** (`footnote:[…]`,
//!   `footnote:id[…]`, `footnote:id[]`), replacing each with a
//!   [`Footnote`](InlineNode::Footnote) node, matching the same
//!   `INLINE_FOOTNOTE_MACRO` pattern every other family matches its own
//!   construct against. It is its **own step** in [`build`], run once over the
//!   whole tree *after* [`apply_macros`] has resolved every other family at
//!   every level, rather than a level pass inside [`apply_macros`] — because it
//!   is the one macro family whose recognition performs a *required* side
//!   effect: a footnote's marker digits are the number
//!   [`Parser::define_footnote`] / [`Parser::footnote_index_for_id`] assign, so
//!   numbering must follow true left-to-right source order regardless of
//!   nesting depth, which [`apply_macros`]'s depth-first child recursion does
//!   not guarantee (see [`apply_footnotes`]'s doc comment). Registering the
//!   number cannot be deferred to the post-fold side-effect pass the way every
//!   other family's catalog/warning side effect is, without breaking output
//!   parity (see `build_footnote_node`). Its content becomes structured
//!   children via [`emit_range`](quotes::emit_range) rather than a literal
//!   attribute value, so — unlike the other families — a content crossing an
//!   already-recognized construct is not deferred: nesting is the point. A
//!   content carrying an **escaped closing bracket** (`\]`) is recognized too,
//!   the backslash dropped as a *gap* in the emitted ranges by the
//!   reference-bearing families' own
//!   [`emit_range_unescaping_brackets`](macros::emit_range_unescaping_brackets),
//!   so the subtree carries the literal `]`, matching Asciidoctor's own
//!   footnote-text normalization. The deprecated `footnoteref:[id,text]` /
//!   `footnoteref:[id]` form (`build_footnoteref_node`) is recognized too,
//!   splitting its one bracket on the first comma rather than taking an id from
//!   the macro target (an id, unlike the text half, keeps its own literal
//!   `\]`); only its own deprecation warning (a diagnostic, deferred to that
//!   post-fold side-effect pass like every other family's) remains deferred.
//! - [`apply_stem`] recognizes **inline STEM macros** (`stem:[…]`,
//!   `asciimath:[…]`, `latexmath:[…]`), replacing each with a
//!   [`Stem`](InlineNode::Stem) leaf. Like [`apply_passthroughs`], it is an
//!   implicit-passthrough step: it runs immediately after
//!   [`apply_passthroughs`] (mirroring `Passthroughs::extract_from`'s own
//!   ordering, which extracts STEM macros last, after both passthrough passes,
//!   *specifically so a nested passthrough placeholder survives*), so a STEM
//!   expression's content is never touched by specialcharacters, quotes,
//!   replacements, or macros. It reuses the shared
//!   [`INLINE_STEM_MACRO`](crate::content::INLINE_STEM_MACRO) pattern and
//!   [`stem_notation`](crate::content::stem_notation) helper, so only the
//!   recognition *sink* differs. Because it runs right after
//!   [`apply_passthroughs`], the only node kinds it can ever see are `Text` and
//!   [`Raw`](InlineNode::Raw); a match embedding an already-extracted `Raw`
//!   passthrough (`stem:[+++<b>x</b>+++]`) is never deferred — the `Raw` is
//!   spliced into the node's value verbatim, unlike every other macro family's
//!   "crosses an already-recognized construct" boundary. A macro carrying an
//!   explicit substitution list (`stem:c,q[…]`) is recognized too: the list
//!   resolves to a [`SubstitutionGroup`] the expression runs through in place
//!   of the bare macro's [`SubstitutionGroup::Stem`] — the same
//!   `passthrough_text`-through-the-real-pipeline treatment that resolves the
//!   analogous `pass:c,q[…]` form (see [`apply_passthroughs`]'s doc comment),
//!   except a `Stem` node already has a single `value` field to hold the
//!   result, so no richer subtree is needed.
//!
//! [`fold_html`] folds a finished tree back to output bytes; a section title
//! also needs the **footnote-free** reading its cross-reference text and its
//! auto-generated id are derived from, which
//! [`fold_reference_text`] gives by skipping each
//! [`Footnote`](InlineNode::Footnote) node wherever it sits — the two are
//! independent folds of the same tree, rather than one rendering with the
//! footnote-bracketed regions cut back out of it after the fact (see
//! `parser/snapshots/README.md` for how the crate used to do the latter).
//!
//! - [`apply_post_replacements`] turns a trailing ` +` at the end of a line
//!   into a [`LineBreak`](InlineNode::LineBreak) leaf. Under the block-wide
//!   `hardbreaks` option — the enclosing block's own `attrlist`, or the
//!   document's `hardbreaks-option` attribute — it instead turns *every* line
//!   ending into a break, stripping a redundant trailing ` +` rather than
//!   doubling it.
//! - [`fold_html`] folds the resulting leaves and spans back to output bytes
//!   through an [`InlineRenderer`](crate::parser::InlineRenderer) — the sole
//!   fold over the *public* [`InlineNode`] tree.
//!
//! [quoted text]: https://docs.asciidoctor.org/asciidoc/latest/subs/quotes/
//! [character replacements]:
//!     https://docs.asciidoctor.org/asciidoc/latest/subs/replacements/
//!
//! This module is **the production tree source** for every parse:
//! [`SubstitutionGroup::apply`](crate::content::SubstitutionGroup::apply) calls
//! [`build_for_group`] — the group-aware
//! entry point mirroring the step selection for the content's substitution
//! group — over the pre-substitution content value, against a counter-safe
//! clone of the parser, and stores the result on
//! [`Content::inlines`](crate::content::Content::inlines).
//! [`Content::rendered_html`](crate::content::Content::rendered_html) is
//! itself a fold of that tree, through [`fold_html`]. A form documented as
//! deferred elsewhere in this module is left as literal text in the tree
//! (never a wrong node), so the fold-parity guarantee is scoped to the
//! constructs the builder recognizes.
//!
//! # What "defer" means
//!
//! A family that **defers** a construct in some shape does not recognize it as
//! a node at all: the shape's source text is left untouched in the tree, as
//! ordinary [`Text`](InlineNode::Text) — the same literal reading the retired
//! string-substitution pipeline gave it. This is the module's most common
//! sense of the word, used throughout the macro families' own doc comments
//! and gate functions ([`range_is_verbatim`](macros::image::range_is_verbatim),
//! [`range_is_verbatim_or_synthesized`](macros::image::range_is_verbatim_or_synthesized),
//! and the family-specific gates built on them). Each site that defers a
//! shape pairs the comment with a divergence or golden test pinning that the
//! fold output still matches what the string pipeline produced — a construct
//! this module declines to structure is never silently rendered *wrong*, only
//! less richly.
//!
//! Deferred text is picked back up in exactly one way, and otherwise not at
//! all:
//!
//! - **By a later step in the same build.** [`apply_attribute_references`]
//!   splices a set attribute's value in as plain text; a macro embedded in that
//!   value (an image's attribute-list-bearing bracket, a wholly expanded
//!   `link:`/`mailto:` target) is not recognized there — it is picked up by
//!   [`apply_macros`], which runs later in the same [`build_for_group`] call
//!   and scans the now-spliced text like any other. See
//!   [`apply_attribute_references`]'s own doc comment for the shapes it defers
//!   this way, and why.
//! - **Never, for every other site.** The overwhelming majority of "defers"
//!   comments name a shape no later step is prepared to recognize either — a
//!   `Styled` span's rendered markup, a construct split across an opaque piece
//!   — so the text simply stays literal for the rest of the build. This is
//!   deliberate scope, not a gap: each such site is pinned by its own test
//!   showing the fold still matches the golden reading.
//!
//! Two other, similarly-named mechanisms in this module are unrelated to this
//! one:
//!
//! - **Recognition side effects** (catalog registration, warnings) are also
//!   deferred, but to a single replay pass after the tree is folded — see
//!   "Recognition side effects" below.
//! - A **deferred cross-reference** is a distinct concept entirely: a
//!   [`Ref`](InlineNode::Ref) node whose destination is not yet known at build
//!   time, resolved in place once the document's catalog is complete (see
//!   [`fold_deferring_xrefs`]'s own doc comment). It has nothing to do with a
//!   family declining to recognize a construct.
//!
//! [`attribute_refs`] uses "defer" a third way, narrower than either. A
//! missing-attribute reference under `AttributeMissing::Drop`/
//! `AttributeMissing::DropLine` *is* recognized, as an
//! `AttributeMatchKind::DropMissing` match — what's deferred is only the
//! decision of what removing it actually does to the surrounding line, since
//! that requires seeing every match at the level together. `surviving_lines`
//! picks that decision up once recognition of the whole level is complete.
//! The one exception is the two shapes [`apply_attribute_references`]'s own
//! "shapes it defers" section names, where that line-based reasoning cannot
//! be trusted at all: those fall back to leaving the reference literal, so
//! `surviving_lines` never gets a chance to resolve them either.
//!
//! # Recognition side effects
//!
//! Every macro family above recognizes its construct without performing the
//! **recognition side effect** that goes with it — registering an id, link,
//! or image target in the document catalog, or recording a warning. Each
//! family's own side effect is instead its own reviewable building block —
//! `register_image` and the `link=` dangerous-scheme/self-href warning for
//! `image:`/`icon:`, `register_link` for the five link forms, and the
//! `register_ref` pair for anchors and id-carrying attributed spans — and
//! [`apply_macro_side_effects`] composes all three, in the crate's own
//! family-pass order, into the single call
//! [`SubstitutionGroup::apply`](crate::content::SubstitutionGroup::apply)
//! makes exactly once per parse, after the tree is built and folded.
//! Callouts are a sibling of that call rather than
//! one of the three, registered by [`apply_callout_side_effects`] instead,
//! since callouts are recognized in verbatim content, where the macros step
//! does not run at all.
//!
//! # A note on quote nesting
//!
//! [`apply_quotes`] applies each of the ordered [`quote_subs`] to the node
//! tree in turn and, before matching at a level, descends into the
//! [`Styled`](crate::inlines::Styled) spans an earlier sub created — so `*a
//! `b` c*` (strong containing a later-recognized monospace) and `*a _b_ c*`
//! nest correctly. A [`Styled`](crate::inlines::Styled) span an earlier sub
//! produced is otherwise **opaque** to a later sub at the same level
//! (represented by a single placeholder while matching); the differential
//! corpus pins the cases this covers.
//!
//! [`Text`]: InlineNode::Text
//! [`quote_subs`]: quotes::quote_subs

mod attribute_refs;
mod callouts;
mod char_replacements;
mod fold;
mod footnotes;
mod macros;
mod passthrough_step;
mod post_replacements;
mod quotes;
mod special_chars;
mod stem_step;
mod trigger_scan;

#[cfg(test)]
pub(crate) mod snapshot;

#[cfg(test)]
mod test_support;

use attribute_refs::{SplicedSpecials, apply_attribute_references};
pub(crate) use callouts::apply_callout_side_effects;
use callouts::apply_callouts;
use char_replacements::apply_character_replacements;
pub(crate) use fold::{fold_deferring_xrefs, fold_html, fold_reference_text};
use footnotes::apply_footnotes;
pub(crate) use macros::apply_macro_side_effects;
#[cfg(test)]
pub(crate) use macros::level_may_have_macros;
use macros::{ComputedSpecials, apply_macros};
use passthrough_step::apply_passthroughs;
use post_replacements::apply_post_replacements;
use quotes::apply_quotes;
#[cfg(test)]
pub(crate) use quotes::{
    candidate_needle, closing_needle, find_matches, maybe_has_replacements, quote_subs,
    reference_find_matches,
};
use special_chars::{
    Masked, apply_special_characters, classify_unescaped_specials, flatten_prior_markup,
    masked_locations,
};
use stem_step::apply_stem;
#[cfg(test)]
pub(crate) use trigger_scan::{
    ATTRIBUTE_TRIGGERS, MACRO_TRIGGERS, PASSTHROUGH_TRIGGERS, POST_REPLACEMENT_TRIGGERS,
    QUOTE_TRIGGERS, REPLACEMENT_TRIGGERS, SPECIAL_TRIGGERS, STEM_TRIGGERS, trigger_mask,
};

use crate::{
    Parser, Span,
    attributes::Attrlist,
    content::{SubstitutionGroup, SubstitutionStep},
    inlines::InlineNode,
    strings::CowStr,
};

/// The name an entity reference must carry to be recognized as one: a named
/// entity (`copy`, `hellip`, `frac12`), a decimal numeric reference
/// (`#8217`), or a hexadecimal one (`#x2014`).
///
/// Shared between [`char_replacements`]'s restore-entities rule (which
/// *produces* a restored entity) and [`macros`]'s own pattern for one already
/// produced, so the two spellings of the same class cannot drift.
pub(super) const ENTITY_NAME: &str =
    r#"(?:[a-zA-Z][a-zA-Z]+\d{0,2}|#\d\d\d{0,4}|#x[\da-fA-F][\da-fA-F][\da-fA-F]{0,3})"#;

/// Builds the inline tree for `source` in a single forward pass.
///
/// The tree is seeded as one borrowed whole-source [`Text`](InlineNode::Text)
/// node and refined by each substitution step in turn. `source` is the exact
/// text to process, so a caller controls precisely what is built.
///
/// This is the common-case wrapper around [`build_from_value`] for a `source`
/// that is itself the verbatim seed (the overwhelming majority of content,
/// per [`Content::from_filtered_lines`](crate::content::Content::from_filtered_lines)'s
/// own single-surviving-line fast path); see `build_from_value` for the
/// filtered/joined case a real block's content can also produce.
///
/// `parser` is consulted to parse the attribute list of an attributed quote
/// (`[.role]#…#`) and to read the document-wide `hardbreaks-option`
/// attribute; a caller with no document context can pass a default
/// [`Parser`]. `attrlist` is the enclosing block's own attribute list (for
/// its `hardbreaks` option, [`apply_post_replacements`]'s only consumer of
/// it today); a caller with no block context can pass `None`.
pub(crate) fn build<'src>(
    source: Span<'src>,
    parser: &Parser,
    attrlist: Option<&Attrlist<'src>>,
) -> Vec<InlineNode<'src>> {
    build_from_value(CowStr::from(source.data()), source, parser, attrlist)
}

/// Builds the inline tree from an already-computed content **value**,
/// anchored at `location` — the single-pass counterpart of the `(value,
/// location)` pair [`Content`](crate::content::Content) itself is built from
/// (see [`Content::from_filtered`](crate::content::Content::from_filtered) /
/// [`Content::from_filtered_lines`](crate::content::Content::from_filtered_lines)).
///
/// `location` seeds every downstream construct's coarse-fallback span
/// and is threaded through as each step's own `root`/`source`
/// parameter, so it must be a `Span` that contains — and is used consistently
/// with — the source bytes `value` was ultimately derived from.
///
/// Two cases fall out of the relationship between `value` and `location`,
/// exactly mirroring the verbatim/synthesized split
/// [`apply_special_characters`]'s own [`split_text`](special_chars) already
/// makes for a single node deeper in the tree:
///
/// - **`value` is exactly `location.data()`** (the common case — a plain
///   paragraph, or any content
///   [`from_filtered_lines`](crate::content::Content::from_filtered_lines)'s
///   single-surviving-line fast path borrowed unmodified): every node built
///   from it gets an honest, precise `'src` span, sliced straight from
///   `location`.
/// - **`value` differs from `location.data()`** (a multi-line block whose
///   surviving lines were joined with `\n`, or any other filtered value with no
///   single contiguous `'src` slice of its own): the seed is *synthesized* —
///   every node the builder produces from it still gets a real `InlineNode`,
///   but one whose `location` coarsely falls back to the whole of `location`,
///   the same fallback an attribute-reference expansion or a `counter`
///   directive's resolved value already receives. This is what lets the
///   single-pass builder process a real, multi-line, filtered block's content —
///   not just a single contiguous source span — while every step's shared
///   [`build_match_string`](quotes::build_match_string) /
///   [`source_slice`](quotes::source_slice) machinery handles the fallback with
///   no further change: it already treats *any* non-verbatim `Text` node this
///   way, regardless of where in the tree — or how early — that node was
///   produced.
pub(crate) fn build_from_value<'src>(
    value: CowStr<'src>,
    location: Span<'src>,
    parser: &Parser,
    attrlist: Option<&Attrlist<'src>>,
) -> Vec<InlineNode<'src>> {
    build_for_group(
        &SubstitutionGroup::Normal,
        value,
        location,
        parser,
        attrlist,
    )
}

/// Reports whether [`build_for_group`] runs the passthrough-extraction step
/// (and inline STEM, extracted alongside it) for `group`.
///
/// That step is the only place a build starts another, nested build — a
/// passthrough body with its own substitution list (see
/// [`passthrough_text`](passthrough_step::passthrough_text)) — so this is also
/// exactly the set of groups whose builds can recurse.
pub(super) fn extracts_passthroughs(group: &SubstitutionGroup) -> bool {
    group.steps().contains(&SubstitutionStep::Macros) || group == &SubstitutionGroup::Header
}

/// Builds the inline tree from an already-computed content **value** under the
/// substitution group that governs the content — the group-aware counterpart
/// of [`build_from_value`], selecting steps by the content's own
/// [`SubstitutionGroup`].
///
/// - Passthrough (and, with it, inline-STEM) extraction runs first, ahead of
///   every step, **iff** the group's steps include
///   [`Macros`](SubstitutionStep::Macros) or the group is
///   [`Header`](SubstitutionGroup::Header).
/// - Each of the group's [`steps()`](SubstitutionGroup::steps) then runs in the
///   group's own order, each recast as its node transducer. The
///   [`Macros`](SubstitutionStep::Macros) step runs [`apply_macros`] and then
///   [`apply_footnotes`] — footnotes are recognized as part of the macros
///   family in AsciiDoc's own substitution model, but are their own transducer
///   here so numbering follows true source order (see [`apply_footnotes`]'s doc
///   comment).
///
/// A group whose steps are empty ([`Pass`](SubstitutionGroup::Pass) /
/// [`None`](SubstitutionGroup::None), or an empty custom list) yields the
/// untouched seed: a single [`Text`](InlineNode::Text) node holding `value`,
/// with its text left unchanged. Empty
/// content is seeded with **no** node at all rather than an empty one: a leaf
/// carrying nothing is not something a consumer should have to skip, and the
/// steps would have nothing to do with it anyway. (The distinction matters
/// because an empty `Text` node *elsewhere* in the tree is meaningful — a
/// `<<id,>>` cross-reference's present-but-empty reference text is exactly one
/// — so the steps themselves preserve one where they find it.)
///
/// ## Relationship to [`SubstitutionGroup::apply`]
///
/// This function does the recognition — text in, tree out — and nothing
/// else: no rendering, no catalog registration, no state stored anywhere. It
/// is the shared, side-effect-free primitive underneath **two** kinds of
/// caller, neither of which duplicates the other:
///
/// - [`SubstitutionGroup::apply`] is the one caller that turns a build into an
///   *authoritative* pass over a [`Content`](crate::content::Content): it calls
///   this function once, then folds the tree to HTML, replays macro
///   registration, and stores the tree back onto that `Content`. See its own
///   doc comment for the full list.
/// - Every other production caller (rebuilding an attribute value's tree
///   fragment in [`attribute_refs`], a passthrough's own body in
///   [`passthrough_text`](passthrough_step::passthrough_text), a footnote's
///   macros-only rebuild, a macro family's own display-text fragment) wants
///   *just the tree* for some sub-computation, with no `Content` to store state
///   on and no registration to replay — replaying it would double-register
///   catalog entries and warnings that the enclosing
///   [`apply`](SubstitutionGroup::apply) call already replays once for the
///   whole content. Those callers, and the tests that call this function
///   directly to inspect the tree it produces or to compare it against
///   [`apply`](SubstitutionGroup::apply)'s own golden output, are expected to
///   reach for this function rather than `apply` for exactly that reason.
pub(crate) fn build_for_group<'src>(
    group: &SubstitutionGroup,
    value: CowStr<'src>,
    location: Span<'src>,
    parser: &Parser,
    attrlist: Option<&Attrlist<'src>>,
) -> Vec<InlineNode<'src>> {
    let steps = group.steps();

    if value.is_empty() {
        return vec![];
    }

    let mut nodes = vec![InlineNode::Text { value, location }];

    // The fused per-step gate: while the tree is still a single `Text` node,
    // one shared scan of its bytes (see [`trigger_scan`]) answers every
    // step's own lone-text sniff at once, and a step whose trigger bytes are
    // absent is skipped without being called at all. Every step that *does*
    // run invalidates the scan, so a step that transforms the tree can never
    // leave a stale answer behind (see [`trigger_scan::LoneTextSniff`] for
    // when a rescan is actually needed); everything after it proceeds
    // exactly as before.
    let mut sniff = trigger_scan::LoneTextSniff::default();

    // The root level's reconstructed match string, shared across the step
    // families that build it the same way (under `Masked::UNKNOWN`) — the
    // quotes step, character replacements, footnotes, and post-replacements
    // each reuse whatever the previous family left valid instead of
    // rebuilding it for an unchanged level. Each family that takes the slot
    // maintains it honestly (a rebuild empties or refreshes it); a step that
    // does not take it clears it in its own arm below. `LevelStrings`
    // documents the contract.
    let mut root_level: Option<quotes::LevelStrings> = None;

    // Passthroughs are extracted before every other step (mirroring
    // `Passthroughs::extract_from`'s own gate), so their content is
    // never touched by specialcharacters, quotes, replacements, or macros.
    if extracts_passthroughs(group) {
        if sniff.may(&nodes, trigger_scan::PASSTHROUGH_TRIGGERS) {
            nodes = apply_passthroughs(nodes, location, parser);
            sniff.invalidate();
        }

        // Inline STEM is an implicit passthrough too, extracted last
        // (mirroring `Passthroughs::extract_from`'s own ordering) so a
        // passthrough placeholder nested inside a STEM expression survives.
        if sniff.may(&nodes, trigger_scan::STEM_TRIGGERS) {
            nodes = apply_stem(nodes, location, parser);
            sniff.invalidate();
        }
    }

    // What the extraction pass masked, recorded — as it must be — *before* any
    // step runs, since a wrapper is told from an ordinary span by its identity
    // alone. Two consumers read it, which is why it is taken unconditionally
    // rather than only for the order that needs the first:
    //
    //   - `flatten_prior_markup`, for a `subs=` list that puts the escaping
    //     step *after* a step that already produced markup: escaping needs to
    //     see the tags that step wrote as logical text, and this is what tells
    //     those from a passthrough body the escaping step never touches.
    //
    //   - recognition itself (`build_match_string`, via `Masked`), for every
    //     order: a sibling reads a rendered span's own markup, and a wrapper
    //     presents no markup to read.
    let masked = masked_locations(&nodes);

    for (position, step) in steps.iter().enumerate() {
        // The fused gate's per-step answer. `Callouts` takes no class here:
        // it runs only in the Verbatim group's order and keeps its own sniff.
        let triggers = match step {
            SubstitutionStep::SpecialCharacters => Some(trigger_scan::SPECIAL_TRIGGERS),
            SubstitutionStep::Quotes => Some(trigger_scan::QUOTE_TRIGGERS),
            SubstitutionStep::AttributeReferences => Some(trigger_scan::ATTRIBUTE_TRIGGERS),
            SubstitutionStep::CharacterReplacements => Some(trigger_scan::REPLACEMENT_TRIGGERS),
            SubstitutionStep::Macros => Some(trigger_scan::MACRO_TRIGGERS),
            SubstitutionStep::PostReplacement => Some(trigger_scan::POST_REPLACEMENT_TRIGGERS),
            SubstitutionStep::Callouts => None,
        };

        if let Some(triggers) = triggers
            && !sniff.may(&nodes, triggers)
        {
            continue;
        }

        sniff.invalidate();

        nodes = match step {
            SubstitutionStep::SpecialCharacters => {
                // Applied to this step's own *position* in the order:
                // anything an earlier step of this order already turned into
                // markup is logical text by the time the escaping step reaches
                // it (see `flatten_prior_markup`). A no-op when this step runs
                // first — every built-in group's order — and equally when the
                // steps ahead of it produced nothing but text.
                let nodes = if position == 0 {
                    nodes
                } else {
                    flatten_prior_markup(nodes, &masked, &*parser.renderer, parser)
                };

                root_level = None;
                apply_special_characters(nodes)
            }

            SubstitutionStep::Quotes => apply_quotes(nodes, location, parser, &mut root_level),

            // In the *normal* effective order (specialcharacters → quotes →
            // attributes → replacements → macros), by this
            // point `<`/`>`/`&` are already `CharRef` leaves and quoted spans
            // are already `Styled` nodes, and whatever this step splices in
            // is exactly what the steps still ahead see and refine.
            //
            // A `Custom` order can put `SpecialCharacters` *after* this step
            // instead — `subs=attributes+` prepends it — and then the spliced
            // value is escaped like any other text. That is
            // the one thing a spliced value's classification turns on, so it
            // is decided here, where the order is in hand, and carried down as
            // `SplicedSpecials`.
            SubstitutionStep::AttributeReferences => {
                let specials = if steps
                    .get(position + 1..)
                    .is_some_and(|ahead| ahead.contains(&SubstitutionStep::SpecialCharacters))
                {
                    SplicedSpecials::EscapedLater
                } else {
                    SplicedSpecials::Verbatim
                };

                root_level = None;
                apply_attribute_references(nodes, location, parser, specials)
            }

            SubstitutionStep::CharacterReplacements => {
                apply_character_replacements(nodes, location, &mut root_level)
            }

            SubstitutionStep::Macros => {
                // The one thing this step reads as *bytes* rather than
                // carrying structurally is an attribute list's positional
                // value: it comes back from a parse, so there is no range of
                // nodes to rebuild it from and its classification has to be
                // re-derived from the bytes. Whether those bytes are already
                // escaped is decided by where the escaping step sits in this
                // order, exactly as `SplicedSpecials` decides it for the step
                // above —
                // so it is decided here, where the order is in hand, and
                // carried down as `ComputedSpecials`.
                let specials = if steps
                    .get(..position)
                    .is_some_and(|behind| behind.contains(&SubstitutionStep::SpecialCharacters))
                {
                    ComputedSpecials::Escaped
                } else {
                    ComputedSpecials::Verbatim
                };

                // Footnotes are their own transducer, run once over the
                // *whole* tree after every other macro family has been
                // resolved at every level — see `apply_footnotes`'s doc
                // comment for why this cannot be folded into `apply_macros`
                // as an ordinary level pass.
                let nodes = apply_macros(nodes, location, parser, Masked::known(&masked), specials);

                // The macros step builds its strings under `Masked::known`
                // and keeps its own cache (`LevelSniff`), so the shared slot
                // is stale by construction here.
                root_level = None;
                apply_footnotes(nodes, location, parser, &mut root_level)
            }

            SubstitutionStep::PostReplacement => {
                apply_post_replacements(nodes, location, parser, attrlist, &mut root_level)
            }

            SubstitutionStep::Callouts => {
                root_level = None;
                apply_callouts(nodes, location, parser, attrlist)
            }
        };
    }

    // A literal `<`/`>`/`&` that no `SpecialCharacters` step
    // ever acted on is emitted verbatim, so it is a
    // `Raw` leaf here rather than the `Text` run the fold would escape. This
    // runs last, after the group's own steps, so every transducer still sees
    // the specials as ordinary text.
    if !steps.contains(&SubstitutionStep::SpecialCharacters)
        && sniff.may(&nodes, trigger_scan::SPECIAL_TRIGGERS)
    {
        nodes = classify_unescaped_specials(nodes);
    }

    nodes
}

/// A whole-pipeline differential corpus: [`build`] against the *real*,
/// public [`SubstitutionGroup::apply`] entry point, over fixtures that
/// **combine** several construct families in one piece of content.
///
/// Every other differential corpus in this module (each scoped to its own step,
/// e.g. [`test_support::golden_macros`]) hand-chains only the
/// [`SubstitutionStep`]s it needs, skipping `AttributeReferences` unless the
/// fixture needs it, and never runs passthrough extraction/restore or deferred
/// cross-reference finalization alongside the other steps. That is enough to
/// pin each step in isolation, but it never exercises the *fully assembled*
/// pipeline [`SubstitutionGroup::Normal.
/// apply`](crate::content::SubstitutionGroup::apply) runs in production —
/// passthrough/STEM extraction, every step in true order, passthrough restore,
/// and deferred-reference finalization, all against one `Content` — which is
/// exactly what [`build`] (this module's own single call) reproduces, since
/// `SubstitutionGroup::apply` calls it for every parse in production. This
/// closes that gap:
/// each fixture below mixes constructs that were previously verified only in
/// separate, single-family corpora (quotes nested around an attribute
/// reference, a footnote whose text itself carries an attribute reference, a
/// passthrough beside a macro, a counter directive beside a formatted span, …),
/// so a boundary-crossing interaction between two steps that individually pass
/// would still be caught here.
///
/// As with every other corpus in this module, a fixture is chosen to stay
/// inside the vocabulary [`build`] already covers — it avoids the forms still
/// documented as deferred elsewhere in this module (e.g. an attribute value
/// that itself embeds a construct `CharacterReplacements`/`Macros` would
/// recognize).
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{build, build_from_value};
    use crate::{
        Parser, Span,
        content::inline_builder::fold_html,
        inlines::{InlineNode, PassthroughOrigin, RawOrigin},
        parser::{HtmlInlineRenderer, ModificationContext},
        strings::CowStr,
    };

    #[test]
    fn a_raw_leafs_origin_says_who_produced_it() {
        // `RawOrigin` is a property of the *node*, not of the pass that happens
        // to be looking at it. That is the point: a recognition gate can ask
        // "was this text extracted as a passthrough, or is it a literal byte
        // sequence?"
        // without knowing whether the extraction pass's identity is in hand —
        // which is what an earlier attempt at this got wrong, by inferring
        // provenance from a `Masked` list that is empty on some call paths.
        let parser = Parser::default();

        let origins = |source: &str| -> Vec<(RawOrigin, String)> {
            build(Span::new(source), &parser, None)
                .iter()
                .filter_map(|node| match node {
                    InlineNode::Raw { origin, value, .. } => {
                        Some((origin.clone(), value.as_ref().to_string()))
                    }

                    _ => None,
                })
                .collect()
        };

        // Every construction is folded into one comparison per group, with the
        // source carried *in* the compared value rather than in an assertion
        // message. A message argument on a line of its own is a failure-only
        // region the coverage report counts as uncovered at every call site —
        // the same trap `assert_special_char` documents in `test_support`.

        // Every explicit passthrough spelling: the author asked for this text
        // to be off limits, and the extraction pass is holding it.
        let by_spelling: Vec<(&str, Vec<RawOrigin>)> =
            ["+++<b>x</b>+++", "++a < b++", "$$<i>$$", "pass:[<b>]"]
                .into_iter()
                .map(|source| {
                    let found = origins(source).into_iter().map(|(o, _)| o).collect();
                    (source, found)
                })
                .collect();

        assert_eq!(
            by_spelling,
            vec![
                (
                    "+++<b>x</b>+++",
                    vec![RawOrigin::Passthrough(Box::new(PassthroughOrigin {
                        subs: crate::content::SubstitutionGroup::None,
                        source_text: None,
                    }))]
                ),
                (
                    "++a < b++",
                    vec![RawOrigin::Passthrough(Box::new(PassthroughOrigin {
                        subs: crate::content::SubstitutionGroup::Verbatim,
                        source_text: None,
                    }))]
                ),
                (
                    "$$<i>$$",
                    vec![RawOrigin::Passthrough(Box::new(PassthroughOrigin {
                        subs: crate::content::SubstitutionGroup::Verbatim,
                        source_text: None,
                    }))]
                ),
                (
                    "pass:[<b>]",
                    vec![RawOrigin::Passthrough(Box::new(PassthroughOrigin {
                        subs: crate::content::SubstitutionGroup::None,
                        source_text: None,
                    }))]
                ),
            ]
        );

        // An expanded attribute value's literal `&`, unescaped because the
        // value expands *after* `specialcharacters` already ran.
        // Nothing extracted it and nothing restores it — it flows into the
        // tree as a literal byte. `{cpp}` is `C&#43;&#43;`, so the expansion
        // leaves one `Raw` per `&`.
        //
        // Deliberately in plain flow rather than inside a macro: a construct
        // that *recognizes* the expanded value consumes these leaves into its
        // own node, which is exactly what
        // `an_xref_target_may_be_attribute_expanded` pins for `xref:{cpp}[…]`.
        assert_eq!(
            origins("see {cpp} today."),
            vec![
                (RawOrigin::Substitution, "&".to_string()),
                (RawOrigin::Substitution, "&".to_string()),
            ]
        );
    }

    /// Builds and folds the single-pass tree for `source` through the
    /// built-in HTML renderer.
    fn built(source: &str, parser: &Parser) -> String {
        let nodes = build(Span::new(source), parser, None);
        fold_html(&nodes, &HtmlInlineRenderer::new(), &parser.render_context())
    }

    /// Asserts that the single-pass builder's fold of `source` matches the
    /// frozen recording of the known-good output for it, under a
    /// document configured by `configure`.
    ///
    /// `configure` builds the parser here rather than the caller passing one
    /// in — a signature kept from when this assertion also ran the crate's
    /// retired string-substitution implementation (see this module's
    /// `README.md`) and each side needed its own identically-configured
    /// document (both sides advanced footnote numbers and `{counter:...}`
    /// values for real, so sharing one parser would have doubled them).
    /// Only [`built`]'s side runs today, but every call site passes a
    /// constructor, so the shape stays.
    fn assert_parity_with(source: &str, configure: impl Fn() -> Parser) {
        assert_parity_in("whole_pipeline", source, configure);
    }

    /// [`assert_parity_with`], reading a named corpus.
    ///
    /// The fold is handed to [`snapshot::assert_recorded`], which checks it
    /// against a checked-in recording of the known-good bytes, originally
    /// produced by the crate's retired string-substitution implementation.
    /// The fold is never what a recording
    /// is written from, which is what keeps this corpus honest now that
    /// `rendered_html()` is itself a fold of the tree
    /// (see [`snapshot`](super::snapshot)).
    fn assert_parity_in(corpus: &str, source: &str, configure: impl Fn() -> Parser) {
        super::snapshot::assert_recorded(corpus, source, &built(source, &configure()));
    }

    fn assert_parity(source: &str) {
        assert_parity_with(source, Parser::default);
    }

    /// Every construct this module recognizes, written inside every nested
    /// node list a tree can hold one in.
    ///
    /// The sweeps beside this one are corpora of *fixtures* — shapes someone
    /// thought to write down. This one is a **cross-product**, generated from
    /// two lists, and it exists because the shapes that turned out to be
    /// broken were the ones nobody thought to write down. Three separate
    /// fixes closed a walk that failed to descend into a
    /// container (a visible index term's shown text, an anchor's reference
    /// text, a footnote nested in a child), and in each case the reason no
    /// corpus caught it was the same: the construct and the container were
    /// each covered, but never crossed.
    ///
    /// Generating the cross-product makes "covered" mean something a fixture
    /// list cannot. Adding a construct or a container extends the sweep by a
    /// whole row or column rather than by one case, and a pair that starts
    /// diverging fails here even when nobody had that pair in mind.
    ///
    /// The pairs that *do* diverge are pinned as a **set**, not skipped: each
    /// is a documented keep with its own test (see
    /// [`DIVERGING_PAIRS`]), and a pair leaving or joining that set is a
    /// result either way.
    const CONTAINERS: &[(&str, &str, &str)] = &[
        // A rendered span: the container every other one nests inside too.
        ("styled", "x *pre ", " post* y"),
        // A smart-quoted span, which renders its own markup around a body
        // this level's later steps still scan.
        ("quoted", "x \"`pre ", " post`\" y"),
        // The three display texts a `Ref` node carries.
        ("link text", "x link:t.html[pre ", " post] y"),
        ("xref text", "x xref:tgt[pre ", " post] y"),
        // A visible index term's shown text, which reaches the flow.
        ("index term", "x ((pre ", " post)) y"),
        // A footnote's text, which reaches the catalog rather than the flow —
        // so the *marker* is all the fold emits, and parity here is about the
        // number and the marker, not about the text's own rendering.
        ("footnote text", "x footnote:[pre ", " post] y"),
        // An anchor's reference text, which reaches neither: the anchor
        // replacer consumes it. Parity is therefore expected to be trivial,
        // and that is the point — it pins that nothing the reference text
        // encloses leaks into the flow.
        ("anchor reftext", "x [[an,pre ", " post]] y"),
    ];

    /// Every construct the cross-product above writes into each container.
    const CONSTRUCTS: &[(&str, &str)] = &[
        ("bold", "*b*"),
        ("subscript", "~s~"),
        ("replacement", "(C)"),
        ("line break", "z +\nw"),
        ("image", "image:i.png[A]"),
        ("icon", "icon:home[]"),
        ("link macro", "link:l.html[L]"),
        ("auto link", "https://e.example"),
        ("email", "a@e.example"),
        ("anchor", "[[an2]]"),
        ("xref", "xref:tgt[T]"),
        ("index term", "((t))"),
        ("footnote", "footnote:[n]"),
        ("passthrough", "+++<i>r</i>+++"),
        ("stem", "stem:[x^2]"),
        ("kbd", "kbd:[C]"),
        ("attribute", "{product}"),
    ];

    /// The `(container, construct)` pairs the cross-product finds divergent,
    /// each a documented keep carrying its own test. Named as a set so that a
    /// pair joining it — or leaving it, which a fix does — fails the sweep.
    const DIVERGING_PAIRS: &[(&str, &str)] = &[
        // A later macro family matching **across** the markup an earlier
        // family of the same step already emitted: Asciidoctor's own
        // regex-driven substitution scans a flat string that by then
        // holds the link pass's own `</a>`, and matches through it. See
        // `a_family_matching_across_an_earlier_familys_markup_is_a_documented_divergence`
        // in `macros/mod.rs`.
        ("link text", "xref"),
        ("link text", "footnote"),
        // A post-replacement inside a **cross-reference's** display text.
        // Asciidoctor's own substitution order never scans that text: a
        // deferred cross-reference is resolved through a template outside the
        // flat string the post-replacement
        // step runs over — where a *link's* display text, in the same
        // position, is scanned and does get its `<br>`. The tree treats the
        // two alike now that a cross-reference is resolved in place rather
        // than deferred through a template. See
        // `a_post_replacement_in_a_cross_reference_text_is_a_documented_divergence`
        // in `post_replacements.rs`.
        ("xref text", "line break"),
    ];

    /// A parser for the cross-product: `experimental` for the UI macros, and
    /// the one attribute its `{product}` construct references.
    fn cross_product_parser() -> Parser {
        Parser::default()
            .with_intrinsic_attribute("experimental", "", ModificationContext::Anywhere)
            .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
    }

    #[test]
    fn fold_matches_the_real_pipeline_for_every_construct_in_every_container() {
        let mut diverged: Vec<(&str, &str)> = vec![];

        for (container, prefix, suffix) in CONTAINERS {
            for (construct, body) in CONSTRUCTS {
                let source = format!("{prefix}{body}{suffix}");

                // The pair diverges exactly when the fold differs from the
                // recorded known-good rendering. Reading the recording rather
                // than re-deriving the golden is what keeps this sweep from
                // collapsing to "no pairs diverge" once `rendered_html()` is
                // itself a fold — see [`snapshot`](super::snapshot).
                if !super::snapshot::matches_recording(
                    "cross_product",
                    &source,
                    &built(&source, &cross_product_parser()),
                ) {
                    diverged.push((container, construct));
                }
            }
        }

        assert_eq!(
            diverged, DIVERGING_PAIRS,
            "the set of diverging (container, construct) pairs changed"
        );
    }

    /// A broad, general-purpose sweep of inline fixtures, run against
    /// `build` and `fold_html`. Unlike
    /// the hand-picked combined-constructs corpus above, this one is not
    /// curated to stay inside `build`'s claimed vocabulary, so it is exactly
    /// the kind of audit that finds real gaps (it once caught a `hardbreaks`
    /// handling bug this way): a fixture here
    /// that turns out to diverge is either a real, previously-unknown bug (fix
    /// it) or a form already documented as deferred (drop it from this sweep
    /// and make sure it has its own divergence test instead — e.g. a link
    /// target crossing a rendered span).
    #[test]
    fn fold_matches_the_real_pipeline_across_a_broad_general_purpose_sweep() {
        let fixtures = [
            "",
            "plain text with no constructs",
            "text with trailing spaces   and   runs",
            "a < b && c > d",
            "1 < 2 & 3 > 0",
            "<>&",
            "One *word* is strong.",
            "An _emphasized_ phrase.",
            "Some `monospaced` text.",
            "A #highlighted# span.",
            "H~2~O and E = mc^2^.",
            "A bold *phrase of text* here.",
            "Bold c**hara**cter**s** in a word.",
            "un__frac__tured emphasis",
            "a##b##c",
            "*a _b_ c*",
            "*bold _and italic_ mix*",
            "_*strong inside emphasis*_",
            "[.myrole]#roled text#",
            "[#anchor]#anchored#",
            "[.a.b]#multi role#",
            "*a < b* and _c > d_",
            "code `x < y && z` here",
            "\"`double`\" and '`single`' quotes",
            "(C) (R) (TM)",
            "An em -- dash and an ellipsis...",
            "arrows -> => <- <=",
            "Sam's apostrophe",
            "named &amp; numeric &#8217; entities",
            "plain {backend} attribute",
            "See https://example.org for details.",
            "An angle-bracketed <https://example.org> link.",
            "<https://example.org[the site] keeps its bracket.",
            "unterminated <https://example.org stays literal",
            "A link:https://example.org[example] link.",
            "mailto:a@b.com[email me]",
            "write to doc.writer@example.com today",
            "**bold**doc@example.com",
            "link:index.html[Docs]doc@example.com",
            "an image:photo.png[Alt Text] inline",
            "image:pic.png[Scaled,200,100]",
            "see <<target>> for more",
            "see <<target,the target>> now",
            "see <<target,Tom & Jerry>> now",
            "xref:other.adoc#frag[Other] doc",
            "xref:target[a < b & c] doc",
            "xref:target[the *bold* steps,role=hl] doc",
            "link:a&b.html[x] macro",
            "link:index.html[Tom & Jerry] macro",
            "mailto:a&b@example.org[] address",
            "https://example.org/?a=1&b=2 auto-link",
            "https://example.org/a&b[Text] formal",
            "https://example.org[Tom & Jerry] formal",
            "<https://example.org/x&y> angle",
            r"http://google.com[\{google_homepage}]",
            r"link:index.html[\{name}]",
            r"xref:target[\{name}]",
            "A claim.footnote:[the evidence]",
            "Named.footnote:disc[a discussion] then footnote:disc[].",
            "A claim.footnote:[the *strong* evidence and a link:https://e.org[source]]",
            "Two notes.footnote:[first] and again.footnote:[second]",
            r"A claim.footnote:[see \[the appendix\]] here.",
            r"footnoteref:[disc,a note ending in a\]bracket]",
            "Press kbd:[Ctrl+T] now.",
            "Press kbd:[Ctrl,Shift,N] now.",
            "Click btn:[Save] please.",
            "Choose menu:File[Save As > PDF].",
            "A flow ((visible term)) here.",
            "A concealed (((primary,secondary))) term.",
            "[[the-anchor]]Anchored paragraph.",
            "first line +\nsecond line",
            "*bold* _em_ `code` (C) https://x.y[link] <<ref>> image:i.png[i]",
            "A mix of {backend}, *bold < text*, and a footnote:[with `code`].",
            r"a \*not bold* b",
            r"an \_not emphasized_ here",
            r"literal \`backtick\` text",
            "*a _b `c` d_ e*",
            "*one* *two* *three*",
            "_a_ and _b_ and _c_",
            "`code with *stars* inside`",
            "pre**mid**post and a__b__c",
            "x^sup^y and p~sub~q",
            "[.role1.role2#the-id]#decorated#",
            "[#only-id]#text#",
            "`a < b > c & d`",
            "(C) then (R) then (TM) end",
            "First... then -- and -> arrows <-",
            "a &amp; b and &#8482; and &copy;",
            "an {undefined-attr} reference",
            "link:https://example.org[Example,role=external,window=_blank]",
            "https://example.org[Example^]",
            "a https://example.org[] bare-macro link",
            "visit https://example.org/path?q=1 now",
            "write to a&b@example.com about it",
            "an user@ex&ample.com non-address",
            "image:a.png[An image with spaces,role=thumb]",
            "before image:b.svg[Vector] after",
            "an image:a&b.png[Query] target",
            "an image:a&copy;b.png[Entity] target",
            "link:a&copy;b.html[a &copy; b] and xref:s&copy;c[a &copy; b]",
            "https://example.org/?a=&copy;b and doc&copy;a@example.org",
            "an image:a(C)b.png[Replacement] target",
            "image:pause.png[title=Pause (C) Resume] macro",
            "link:a(C)b.html[a (C) b] and xref:s(C)c[a (C) b]",
            "https://example.org/?a=(C)b and a(C)b@example.com",
            "see <<Cub => Tiger>> now",
            "a ((Coffee (C) Beans)) term and kbd:[a(C)b]",
            "an O'Reilly link:x.html[O'Reilly] title",
            "<<a>> and <<b>> and <<c,C text>> and <<d,>>",
            "a ((flow term)) and (((c1, c2, c3))) end",
            "indexterm:[primary, secondary]",
            "indexterm2:[shown]",
            "indexterm2:[Flash,see=HTML 5] then indexterm2:[see-also=\"CSS 3\"]",
            r"an escaped \(((Coffee))) shorthand and its \((literal)) twin",
            "a ((*bold* term)) and an indexterm2:[_em_ term] enclosing a span",
            "[[mid-anchor]] after the anchor",
            "text before anchor:named[Ref Text] and after",
            "a +++<b>raw</b>+++ passthrough",
            "+a bare form over a $$nested$$ pass:q[`one`]+",
            r"an escaped \[attrs]++<b>*x*</b>++ bracket",
            r"an escaped \[x-]++*bold*++ bracket",
            "a prohibited index:[attrs]+text+ prefix",
            r"a prohibited \[x-]`text` prefix",
            "inline pass:[<i>x</i>] macro",
            "math $$a < b$$ here",
            "a +literal *stars*+ b",
            "line one +\nline two +\nline three",
            "stem:[a < b] expression",
            "asciimath:[a < b] inline",
            "latexmath:[x < y] inline",
            "an icon:home[] icon",
            "icon:star[2x,role=gold] rated",
            "link:index.html[a *bold* label] macro",
            "mailto:a@example.org[write _now_] address",
            "link:index.html[the image:logo.png[Logo] one] macro",
            "https://example.org[a *bold* label] auto-link",
            "<https://example.org[an _angle_ label] auto-link",
            "https://example.org[the image:logo.png[Logo] one] auto-link",
            // A construct written against an enclosing span's own edge — a
            // markup-based match would see that span's rendered markup
            // there, while the tree holds the level's own start or end.
            r#""``end points``""#,
            r#""`_e_`""#,
            r#""`x `code` y`""#,
            "*x --*",
            "*-- x*",
            "[.r]#x --#",
            r#""`x --`""#,
            "*a -- b*",
            // The same seam one level *out*: a construct written **beside** an
            // entity-rendered span — a markup-based match would see
            // that span's own closing `&#8221;` there, while the tree holds one
            // placeholder.
            r#""`a`"`code`"#,
            r#"'`a`'`code`"#,
            r##""`a`"#mark#"##,
            r#""`a`"'`b`'"#,
            r#""`a`" `code`"#,
            // And the **tag**-rendered half of the same seam, told from the
            // passthrough-extraction pass's own wrapper by the identity the
            // macros step now carries: a markup-based match would read the `>`
            // that ends `</strong>` where the tree used to hold a bare
            // placeholder.
            "**bold**https://example.org",
            "__em__https://example.org",
            "``code``https://example.org",
            "[.r]##a##https://example.org",
            "**bold** https://example.org",
            "https://example.org**bold**",
            "**bold**doc@example.com",
            "[quotes]++x++https://example.org",
            // The macros step's own boundary-reading families at the same
            // seam: the bare e-mail's mismatch prefix and the auto-link's
            // boundary prefix.
            "*doc@example.org*",
            "_doc@example.org writes_",
            "`doc@example.org`",
            r#""`doc@example.org`""#,
            "*write to doc@example.org now*",
            "*https://example.org*",
            "*https://example.org[Docs]*",
            r#""`https://example.org[Docs]`""#,
            // A **transparent** span between the construct and its enclosing
            // one: rendering to its body and nothing else, it presents no
            // markup, so what a construct inside it reads is whatever stands
            // beside the *span*.
            "*x [width=10]#doc@example.org#*",
            "x [width=10]#doc@example.org#",
            "*[width=10]#doc@example.org#*",
            "*x [width=10]#https://example.org#*",
            "x[width=10]###c# d##",
            "x [width=10]###c# d##",
            "*x[width=10]###c# d##*",
            // And the same transparent span read *as* a sibling, where what
            // it presents is its own body rather than any markup: the space
            // `x ` ends with, which a flat markup-based reading would hold
            // beside the construct.
            "[width=10]##x ##https://example.org",
            "[width=10]##x ##doc@example.org",
            "[width=10]##x##https://example.org",
            "https://example.org[width=10]## x##",
            "*[width=10]##x ##https://example.org*",
            "[width=10]++x ++https://example.org",
            "   ",
            "a\nb\nc",
        ];

        for fixture in fixtures {
            assert_parity(fixture);
        }
    }

    #[test]
    fn fold_matches_the_real_pipeline_across_combined_constructs() {
        let with_product = || {
            Parser::default().with_intrinsic_attribute(
                "product",
                "Widget",
                ModificationContext::Anywhere,
            )
        };

        // Quotes wrapping an attribute reference: the quotes step matches
        // `*...*` before the reference expands, so the splice must still
        // reach inside the already-built `Styled` span.
        assert_parity_with("The {product} is *fast* and reliable.", with_product);

        // A cross-reference and a footnote in the same sentence, the
        // footnote's own text carrying a nested attribute reference.
        assert_parity_with(
            "See <<intro>> for details.footnote:[Also check the {product} docs.]",
            with_product,
        );

        // A footnote whose text carries an escaped closing bracket, beside a
        // second one that carries none: the bracket group runs past the escape
        // on both sides, so the two are numbered alike.
        assert_parity("A claim.footnote:[see \\[the appendix\\]] and one more.footnote:[q.e.d.]");

        // A delimited passthrough beside a quoted span and an image macro.
        assert_parity("+++<u>raw</u>+++ combined with *bold* and image:foo.png[Alt Text].");

        // An *escaped* attribute-list bracket beside its unescaped twin: the
        // escaped one keeps a literal `[.role]` prefix — itself substituted
        // by the later steps, quotes included — and an ordinary passthrough,
        // while the unescaped one still builds its `Styled` span.
        assert_parity(
            r"An escaped \[.role *x*]++<b>raw</b>++ beside [.role]++<b>raw</b>++ and *bold*.",
        );

        // A prohibited prefix ahead of an attribute-list-prefixed bare form:
        // the retry keeps `[.role]` literal — substituted by the later steps
        // like any other flow — and recognizes the bare `+…+` inside it,
        // beside the unprefixed twin that still builds its `Styled` span.
        assert_parity(
            "An index:[.role]+<b>raw</b>+ beside [.role]+<b>raw</b>+ and *bold* and image:foo.png[Alt].",
        );

        // The bare unconstrained form whose body encloses a construct this
        // step's *first* pass already extracted: the verbatim substitution
        // runs over the placeholder and the inner body is spliced after —
        // restore-last order.
        assert_parity("+Sometimes you feel pass:q[`mono`].+ Sometimes you +$$don't$$+ and *bold*.");

        // Inline STEM beside a quoted span and a character replacement.
        assert_parity("Equation stem:[x^2+y^2=z^2] appears in *bold* text with (C) 2024.");

        // A character replacement *inside* several families' captured values
        // at once — the third recoverable piece, whose match-string bytes are
        // the entity the built-in backend renders it as.
        assert_parity(
            "image:a(C)b.png[Pause (C) Resume] beside link:x(C)y.html[O'Reilly]              and <<s(C)c,Tom (C) Jerry>> and a ((Coffee (C) Beans)) term.",
        );

        // An `indexterm2:[…]` attribute list beside the other families that
        // parse one, and beside the shorthand spelling that has no such list:
        // the shown term is the list's first positional attribute, while its
        // `see` / `region` names an index entry that reaches the flow through
        // nothing.
        assert_parity(
            "An indexterm2:[Coffee (C) Beans,see=Tea] term beside a ((Coffee (C) Beans)) one and link:x.html[O'Reilly,role=hl] and *bold*.",
        );

        // The escaped paren-wrapped shorthand — a *pair* of matches, where the
        // backslash's own match drops it and the nested term rides between two
        // kept parens — beside the escaped spellings that stay literal, a
        // concealed term the shown one's output keeps from being the level's
        // `Cow::Borrowed` no-op, and a character replacement inside the term.
        assert_parity(
            "An escaped \\(((Tom (C) Jerry >> Cartoons))) term beside \\((literal)) and (((concealed))) and *bold*.",
        );

        // A visible term *enclosing* a rendered span, in all three visible
        // spellings — carried as the node's `children` and rendered by the
        // fold — beside a term that still computes its own string, so the two
        // paths run in one content.
        assert_parity(
            "A ((*Tom* (C) Jerry >> Cartoons)) term beside indexterm2:[an _em_ term] and \\(((a `code` term))) and ((plain)) and link:x.html[Docs].",
        );

        // UI macros (kbd/menu, gated on `experimental`) beside a quoted span.
        let with_experimental = || {
            Parser::default().with_intrinsic_attribute_bool(
                "experimental",
                true,
                ModificationContext::Anywhere,
            )
        };

        assert_parity_with(
            "kbd:[Ctrl+Alt+Del] opens the *Task Manager* via menu:File[Save].",
            with_experimental,
        );

        // A menu's `&gt;` submenu form beside a quoted span and a character
        // replacement — its caret delimiters are escaped specials, so this
        // crosses the relaxed gate with the other families live.
        assert_parity_with(
            "Choose menu:View[Zoom > Reset] in the *Task Manager* (C) 2024.",
            with_experimental,
        );

        // The UI family across a *recoverable* piece, with the other families
        // live around it: a keyboard macro whose key crosses an escaped
        // special, a menu whose name crosses a restored entity, and a button
        // label crossing one — each read out of the match string, whose bytes
        // there are the same escaped/canonical bytes Asciidoctor's own
        // substitution produces.
        assert_parity_with(
            "Press kbd:[Ctrl&C] then menu:&#8942;[More Tools, Extensions] in *bold* text.",
            with_experimental,
        );

        assert_parity_with(
            "Click btn:[Save &copy; Close] beside a footnote:[note & text] and image:x.png[X].",
            with_experimental,
        );

        // Several link forms and a cross-reference in one sentence.
        assert_parity(
            "Visit https://example.org[the site] or mailto:a@example.org[email us], \
             then see <<conclusion,the conclusion>>.",
        );

        // Both cross-reference spellings carrying an *escaped special* in
        // their reference text, beside a quoted span and a live attribute
        // reference: the text becomes structured children (a `CharRef` between
        // two `Text` runs) with the other families running around it.
        assert_parity_with(
            "See xref:intro[Tom & Jerry] and <<intro,1 < 2>> about *{product}*.",
            with_product,
        );

        // Both shorthand cross-reference bodies in one sentence — a
        // present-but-empty reference text (`<<id,>>`, an empty `<a>…</a>`)
        // beside one with no text at all (`<<id>>`, the bracketed fallback) —
        // with the other families live around them.
        assert_parity_with(
            "See <<intro,>> and <<intro>> about *{product}*, or <<intro,the intro>>.",
            with_product,
        );

        // All three link-recognizing passes in one sentence, the bare address
        // last (its own pass runs after both URL-link families).
        assert_parity(
            "Visit https://example.org or link:docs.html[the docs], \
             or just write to doc@example.org.",
        );

        // A `link:`/`mailto:` macro carrying an *escaped special* in its
        // target and in its display text, beside a quoted span and a live
        // attribute reference: the display text becomes structured children (a
        // `CharRef` between two `Text` runs) while a bare macro's
        // target-derived text is unescaped back to logical text, with the
        // other families running around them.
        assert_parity_with(
            "See link:a&b.html[Tom & Jerry] and link:c&d.html[] \
             or mailto:x&y@example.org[] about *{product}*.",
            with_product,
        );

        // Every spelling of the URL-link family, including both ANGLE-branch
        // forms, beside a quoted span and a character replacement — the
        // delimiters of the angle forms are escaped specials, so this crosses
        // the relaxed verbatim gate with the other families live.
        assert_parity(
            "See <https://example.org> and <https://example.org/docs[the docs] \
             beside *bold* text and (C) 2024, plus https://plain.example.",
        );

        // The same escaped-special lift, for the auto-link / formal-URL family:
        // a bare URL and an angle-bracketed one whose *targets* cross a
        // special (their shown text recovered from the URL's own range as
        // structured children) beside a formal link whose *display text* does,
        // with a quoted span and a live attribute reference around them.
        assert_parity_with(
            "See https://example.org/?a=1&b=2 and <https://other.example/x&y>, \
             or https://docs.example[Tom & Jerry] about *{product}*.",
            with_product,
        );

        // The last of the link family's spellings to take the same lift: a
        // bare address whose local part carries an *escaped special* (the
        // pattern's own `&amp;` alternative), beside a plain address, a quoted
        // span, and a live attribute reference — its shown text becoming
        // structured children while the other families run around it.
        assert_parity_with(
            "Write to a&b@example.com or plain@example.org about *{product}*.",
            with_product,
        );

        // The last family to take the escaped-special lift, and the only one
        // that keeps it for a *capture* rather than for the whole match: two
        // images whose targets cross a special (their entity bytes read off
        // the match string), beside a quoted span and a live attribute
        // reference. The bracket that still defers is a divergence, so it is
        // pinned in `image.rs`'s own test rather than here.
        assert_parity_with(
            "See image:a&b.png[Chart] and image:c<d.png[Diagram] \
             about *{product}*.",
            with_product,
        );

        // The same lift reached through an expansion: a target crossing *both*
        // a synthesized run and an escaped special, which only the level's own
        // match string carries the bytes of.
        assert_parity_with("See image:{product}/a&b.png[Chart] here.", with_product);

        // A bare e-mail address spliced in by an attribute reference — a
        // *synthesized* run, which the e-mail family recognizes exactly the
        // way the anchor family does (see `links.rs`'s own note). The real
        // `AttributeReferences` step runs here, unlike the family-scoped
        // corpora.
        assert_parity_with("Write to {contact} about *{product}*.", || {
            Parser::default()
                .with_intrinsic_attribute(
                    "contact",
                    "doc@example.com",
                    ModificationContext::Anywhere,
                )
                .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
        });

        // A `counter` directive beside a quoted span carrying an attribute
        // reference and a STEM expression — the ordering that
        // `attribute_refs.rs`'s `resolve_counters` pass exists to keep.
        assert_parity_with(
            "{counter:step}. Step one uses *{product}* and stem:[x+1].",
            with_product,
        );

        // An inline anchor, a quoted span, an index term, and an attribute
        // reference together.
        assert_parity_with(
            "[[custom-id]]Anchored *text* referencing ((index term)) and {product}.",
            with_product,
        );

        // Escaped constructs (quotes, a character replacement) beside a live
        // attribute reference.
        assert_parity_with(
            r"An escaped \*not bold\* attribute {product} and \(C) not replaced.",
            with_product,
        );

        // Multiple footnotes (numbered in document order) and a
        // cross-reference, one footnote's text carrying an attribute
        // reference.
        assert_parity_with(
            "First footnote:[a {product} note] then footnote:[b unrelated note], \
             and finally <<see-also>>.",
            with_product,
        );

        // The externalized-footnote idiom: a document attribute whose *whole
        // value* is a footnote macro, inserted twice (the second occurrence a
        // reference reusing the first's number), beside a quoted span and a
        // live attribute reference. The id reaches the node from the
        // expansion's own bytes, not from the `{fn-disclaimer}` reference
        // that spliced it.
        assert_parity_with(
            "A bold statement about *{product}*!{fn-disclaimer} \
             Another outrageous statement.{fn-disclaimer}",
            || {
                Parser::default()
                    .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
                    .with_intrinsic_attribute(
                        "fn-disclaimer",
                        "footnote:disclaimer[Opinions are my own.]",
                        ModificationContext::Anywhere,
                    )
            },
        );

        // The same lift reached through the id alone: a footnote whose
        // `footnote:{id}[…]` target comes from an expansion, referenced later
        // by that id's literal spelling.
        assert_parity_with(
            "A claim.footnote:{id}[a {product} note] and again.footnote:disc[]",
            || {
                Parser::default()
                    .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
                    .with_intrinsic_attribute("id", "disc", ModificationContext::Anywhere)
            },
        );

        // The document-wide `hardbreaks-option` attribute breaking every
        // line, one of which carries a quoted span and an attribute
        // reference.
        assert_parity_with(
            "Line one uses *{product}*.\nLine two is plain.\nLine three too.",
            || {
                Parser::default()
                    .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
                    .with_intrinsic_attribute_bool(
                        "hardbreaks-option",
                        true,
                        ModificationContext::Anywhere,
                    )
            },
        );

        // A bibliography entry: the `^`-anchored bibliography-anchor pass runs
        // ahead of every other macro family, and the bracketed label it leaves
        // in the flow is then seen by those families exactly as the string
        // pipeline's later passes see it.
        let in_bibliography_list_item = || {
            let parser = Parser::default().with_intrinsic_attribute(
                "product",
                "Widget",
                ModificationContext::Anywhere,
            );

            parser.in_bibliography_list_item.set(true);
            parser
        };

        assert_parity_with(
            "[[[gof,GoF]]] Gamma, Erich et al. _Design Patterns_. https://example.org",
            in_bibliography_list_item,
        );

        assert_parity_with(
            "[[[widget]]] The {product} handbook, with a footnote:[note] and an [[extra]] anchor.",
            in_bibliography_list_item,
        );

        // The two `attribute-missing` modes that *remove* content, each with
        // a resolvable reference and other constructs on both the dropped and
        // the surviving lines. These run through the real pipeline, so the
        // builder's own line-drop pass must line up with `apply_attributes`'s
        // line loop across every other step (see `attribute_refs.rs`).
        let missing_mode = |mode: &'static str| {
            move || {
                Parser::default()
                    .with_intrinsic_attribute(
                        "attribute-missing",
                        mode,
                        ModificationContext::Anywhere,
                    )
                    .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
            }
        };

        assert_parity_with(
            "The *{product}* is here.\n{nope} and image:x.png[X]\nA closing (C) line.",
            missing_mode("drop-line"),
        );

        assert_parity_with(
            "A {nope} in *bold {product}* text.\n{nope}\nlink:docs.html[Docs] {nope} tail.",
            missing_mode("drop"),
        );

        // UI macros and index terms spliced in by attribute references —
        // *synthesized* runs, which those two families now recognize exactly
        // the way the anchor and bare-e-mail families do (neither node carries
        // a `Span`-typed field). The real `AttributeReferences` step runs
        // here, unlike the family-scoped corpora.
        let with_ui_attributes = || {
            Parser::default()
                .with_intrinsic_attribute_bool("experimental", true, ModificationContext::Anywhere)
                .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
                .with_intrinsic_attribute("view", "View", ModificationContext::Anywhere)
                .with_intrinsic_attribute("key", "Ctrl+T", ModificationContext::Anywhere)
        };

        assert_parity_with(
            "Press kbd:[{key}] then choose menu:{view}[Zoom > Reset] in *{product}*.",
            with_ui_attributes,
        );

        assert_parity_with(
            "The (({product})) index term beside *bold* text and indexterm:[{product}, docs].",
            with_product,
        );

        // Cross-references spliced in by attribute references, in both
        // spellings and in both halves (target and reference text) — the same
        // synthesized-run lift, for the family whose attribute list is parsed
        // from a normalized copy rather than a source slice, so nothing on its
        // node is `Span`-typed.
        let with_xref_attributes = || {
            Parser::default()
                .with_intrinsic_attribute("id", "install", ModificationContext::Anywhere)
                .with_intrinsic_attribute("label", "Install Now", ModificationContext::Anywhere)
                .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
        };

        assert_parity_with(
            "See *xref:{id}[{label}]* and <<{id},the {product} steps>> plus a (C) mark.",
            with_xref_attributes,
        );

        // Links and images spliced in by attribute references — the last two
        // families to make that lift, and the two that hold a real
        // `Attrlist<'src>`. Their targets and display texts come from the
        // match string like every other family's values, and so now does
        // every attribute list they carry: a capture with no `'src` slice is
        // parsed from that same match string — the same escaped bytes
        // Asciidoctor's own substitution reads — and owned off it. What still
        // defers is a wholly expanded `link:` macro (pinned by its own
        // divergence test in `macros/links.rs`).
        let with_link_attributes = || {
            Parser::default()
                .with_intrinsic_attribute("url", "index.html", ModificationContext::Anywhere)
                .with_intrinsic_attribute("host", "example.org", ModificationContext::Anywhere)
                .with_intrinsic_attribute("label", "Docs", ModificationContext::Anywhere)
                .with_intrinsic_attribute("logo", "sunset.jpg", ModificationContext::Anywhere)
                .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
        };

        assert_parity_with(
            "Read *link:{url}[{label}]* or visit https://{host}/docs about {product}.",
            with_link_attributes,
        );

        assert_parity_with(
            "See image:{logo}[Logo] and image:{logo}[] beside <https://{host}> and a (C) mark.",
            with_link_attributes,
        );

        // An image whose *attribute list* has no `'src` slice of its own, in
        // both spellings of that: crossing an expansion and crossing an
        // escaped special, with the other families live around it.
        assert_parity_with(
            "See image:{logo}[{label},200] and image:x.png[a < b,role=hl] about *{product}*.",
            with_link_attributes,
        );

        // The same for the two link-family display-text attribute lists —
        // the `link:`/`mailto:` macro's and the formal URL's — each crossing
        // an expansion or an escaped special, with the other families live
        // around them.
        assert_parity_with(
            "Read link:{url}[{label},role=hl] or https://{host}[a < b,window=_blank] for \
             *{product}*.",
            with_link_attributes,
        );

        assert_parity_with(
            "Write mailto:team@{host}[{label},Hello there] about image:{logo}[Logo] and (C).",
            with_link_attributes,
        );

        // A cross-reference whose reference text crosses a *rendered span*, in
        // both spellings and beside the other families: the text is carried
        // structurally (the span's own node becomes a child), so the fold
        // re-renders exactly the markup Asciidoctor's own substitution
        // would produce.
        assert_parity_with(
            "See xref:{id}[the *bold* steps] and <<{id},a _slanted_ label>> about {product}.",
            with_xref_attributes,
        );

        // The same text carrying an **attribute list**, whose parsed positional
        // value is the node's children too: each opaque piece is tokened before
        // the split and spliced back as the node itself, while the named
        // attributes the split takes off reach the node's own plain fields.
        assert_parity_with(
            "See xref:{id}[the *bold* steps,role=hl] and xref:{id}[a `code` label,window=_blank].",
            with_xref_attributes,
        );

        // A **masked** construct in such a text: the passthrough sits behind
        // an opaque placeholder there too, so the split-agreement check
        // leaves its token alone rather than comparing the tokened split
        // against a body only spliced back in at the very end. Driven
        // through the whole pipeline, which is the only harness that runs the
        // passthrough-extraction pass on both sides.
        assert_parity(
            "See xref:sec[a ++<b>x</b>++ b,role=hl] and xref:sec[*a* and stem:[x^2],role=hl].",
        );

        // The same lift where the opaque piece is a **masked passthrough** —
        // the one construct every substitution order holds as a placeholder
        // of its own, since passthroughs are restored only after every step.
        // These need the real `SubstitutionGroup::apply` (which brackets the
        // steps with that extraction), so they cannot live in the family's own
        // step-driven corpus.
        assert_parity("See the <<tigers, `+[tigers]+`>> section about tigers.");
        assert_parity("See xref:sec[a +[literal]+ text] and <<sec,a +++<b>x</b>+++ text>>.");

        // The `link:`/`mailto:` macro's own version of that lift — the second
        // family to take it — with the target still expanded from an attribute
        // reference, so the display text's structural recovery and the target's
        // own synthesized-run lift are exercised together.
        assert_parity_with(
            "Read link:{url}[the *bold* {label}] or mailto:team@{host}[write _now_].",
            with_link_attributes,
        );

        // And the same, where the opaque piece inside the display text is a
        // **masked passthrough**.
        assert_parity("Read link:index.html[a +[literal]+ label] now.");
        assert_parity("Mail mailto:team@example.org[a +++<b>x</b>+++ label] today.");

        // The auto-link / formal-URL family's own version of that lift — the
        // third family to take it — with the target still expanded from an
        // attribute reference, so the display text's structural recovery and
        // the target's own synthesized-run lift are exercised together, in the
        // plain spelling and in the ANGLE branch's `[…]` alternative (which
        // keeps its `&lt;`).
        assert_parity_with(
            "Visit https://{host}/docs[the *bold* {label}] or <https://{host}[_here_].",
            with_link_attributes,
        );

        // And the same, where the opaque piece inside the display text is a
        // **masked passthrough**.
        assert_parity("Visit https://example.org[a +[literal]+ label] now.");
        assert_parity("Visit https://example.org[a +++<b>x</b>+++ label] today.");

        // The image family's **bracket** over a masked passthrough — the
        // restore that happens *inside* a parsed attribute-list value, run
        // here through the whole assembled pipeline. The two fixtures that
        // matter are a body carrying the split's own delimiters (which must
        // stay one value, as it does wherever a passthrough placeholder is
        // read as a single opaque token) and one sitting ahead of a shorthand
        // item (whose offsets shift with the restore).
        assert_parity("See image:chart.png[++a, b = c++] and image:x.png[++A & B++].");
        assert_parity("An image:y.png[++abc++.myrole] beside *bold* text.");

        // Both token kinds in one image bracket: a masked passthrough beside a
        // rendered span, through the real pipeline (which runs passthrough
        // extraction, where `golden_macros` does not).
        assert_parity("image:x.png[title=$$<b>$$ and *c*]");
        assert_parity("image:x.png[title=pass:[<b>] and *c*]");

        // A construct written against an enclosing span's own edge, where a
        // markup-based match would see that span's rendered markup and a
        // level matched in isolation holds its own start or end — the quotes
        // and character-replacements steps' own boundary context, here running
        // through the whole assembled pipeline (so the *other* steps see the
        // spans these decisions leave behind).
        assert_parity(r#"He said "``end points``" and then "`_left it_`" alone."#);
        assert_parity("A *span ending in a dash --* and a _-- leading one_.");
        assert_parity_with(
            r#"The "`{product} -- *now*`" release ships (C) today."#,
            with_product,
        );
        assert_parity("A [.r]#roled -- span# and a `code -- span` here.");

        // The same seam one level out, where the construct sits **beside** the
        // span rather than inside it: the monospace and mark subs read the
        // `;` ending that span's own `&#8221;`, so they leave them
        // literal, and the surrounding constructs still resolve normally.
        assert_parity(r##"He said "`hello`"`code` and then "`bye`"#mark# alone."##);
        assert_parity(r#"Quoting "`one`"'`two`' back to back, plus a *bold* run."#);

        // The **tag**-rendered half of that seam, in the one family that can
        // tell a `>` from the placeholder: `INLINE_LINK`'s boundary-prefix
        // group accepts the `>` a closing tag ends with, so a URL written
        // straight against a span's outer edge is linked — while the
        // extraction pass's own wrapper, which represents a passthrough as an
        // opaque placeholder, presents no such character and leaves it
        // literal.
        assert_parity("A **bold**https://example.org run and __em__https://example.org too.");
        assert_parity("Then [quotes]++x++https://example.org stays literal.");

        // The same seam for the **macros** step, whose bare e-mail and
        // auto-link families read a boundary character of their own: a
        // tag-rendered span's opening `>` is one of the e-mail pattern's
        // mismatch characters (so the address stays literal in both
        // pipelines), while a smart quote's `;` is not (so both link it), and
        // the auto-link's own prefix class accepts either.
        assert_parity("*doc@example.org* and _doc@example.org writes_.");
        assert_parity(r#"He said "`doc@example.org`" and `doc@example.org` too."#);
        assert_parity("*write to doc@example.org now* and doc@example.org here.");
        assert_parity("*https://example.org* and _https://example.org[Docs]_.");
        assert_parity(r#"He said "`https://example.org[Docs]`" today."#);

        // The same seam through a **transparent** span, which renders to its
        // body and nothing else: a construct inside one reads what stands
        // beside the span, not the enclosing construct's own markup.
        assert_parity(
            "Mail *write to [width=10]#doc@example.org# now* or x [width=10]#doc@example.org# here.",
        );
        assert_parity("Beside x[width=10]###c# d## and x [width=10]###c# d## in one line.");

        // And the same span read *as* a sibling: a construct written beside
        // one reads the span's own body, so an address or a URL links where
        // that body ends in a space and stays literal where it ends in a word
        // character.
        assert_parity(
            "See [width=10]##x ##https://example.org and [width=10]##y##https://example.org here.",
        );
        assert_parity(
            "Mail [width=10]##x ##doc@example.org or *a [width=10]##b ##doc@example.org* now.",
        );
    }

    /// [`build_from_value`] against the real pipeline, seeded from a
    /// **synthesized** value — one that differs from the `location` span it
    /// is anchored at, the shape `Content::from_filtered_lines` produces for
    /// a genuinely multi-line block once per-line filtering (leading-indent
    /// stripping, in these fixtures) leaves the joined text with no single
    /// contiguous `'src` slice of its own.
    ///
    /// Each fixture pairs an indented multi-line `source` (the `location`,
    /// standing in for the block's real, unfiltered span) with the
    /// corresponding de-indented `filtered` text (the `value`, standing in
    /// for `Content::rendered` after per-line filtering). The golden
    /// comparison is against `filtered` taken through the real pipeline as
    /// ordinary contiguous source — exactly the text a real `Content` would
    /// hold pre-substitution — since that is the logical content being
    /// substituted regardless of which span it is anchored at. This is the
    /// same kind of audit
    /// `fold_matches_the_real_pipeline_across_a_broad_general_purpose_sweep`
    /// already caught once for `hardbreaks`: it exercises every step through
    /// [`build_from_value`]'s synthesized-seed path, at the tree's *root*
    /// rather than a nested spliced value. A `link:` macro is exercised
    /// separately, by
    /// `a_macro_construct_is_recognized_when_the_whole_seed_is_synthesized`
    /// below.
    #[test]
    fn fold_matches_the_real_pipeline_when_seeded_from_a_synthesized_value() {
        let fixtures = [
            ("  plain text", "plain text"),
            ("  a < b && c > d", "a < b && c > d"),
            ("  *bold* and _emphasis_", "*bold* and _emphasis_"),
            ("  line one\n  *bold* line two", "line one\n*bold* line two"),
            (
                "  a (C) mark\n  and an em -- dash",
                "a (C) mark\nand an em -- dash",
            ),
            (
                "  A claim.footnote:[the *evidence*]\n  continues here.",
                "A claim.footnote:[the *evidence*]\ncontinues here.",
            ),
            // An *id-carrying* footnote in a wholly-synthesized seed, defined
            // and then referenced: like an anchor's id and a bare address, the
            // id is recovered exactly by `text_slice` rather than taken from
            // the seed's own coarse span (which is the whole block here).
            (
                "  A claim.footnote:disc[the evidence]\n  and again.footnote:disc[]",
                "A claim.footnote:disc[the evidence]\nand again.footnote:disc[]",
            ),
            ("  first line +\n  second line", "first line +\nsecond line"),
            // A bare e-mail address in a wholly-synthesized seed: like an
            // anchor's id, and unlike a URL link's own target, an address is
            // recovered exactly by `text_slice` rather than deferred.
            (
                "  write to doc@example.com\n  today",
                "write to doc@example.com\ntoday",
            ),
            // An index term in a wholly-synthesized seed: like an anchor's id
            // and a bare address, its shown text is recovered exactly (from
            // the match string) rather than deferred. The UI macros need the
            // `experimental` attribute, so they are exercised by `ui.rs`'s own
            // `ui_macros_are_recognized_when_the_whole_seed_is_synthesized`
            // instead.
            (
                "  a ((flow term)) here\n  and a (((c1, c2))) one",
                "a ((flow term)) here\nand a (((c1, c2))) one",
            ),
            // A construct crossing a *typographic replacement* at a
            // synthesized tree's root: the leaf carries the entity the
            // built-in backend renders it as, so a value read off the match
            // string matches what Asciidoctor's own substitution would read.
            (
                "  a ((Coffee (C) Beans)) term\n  and <<s(C)c,Tom (C) Jerry>>",
                "a ((Coffee (C) Beans)) term\nand <<s(C)c,Tom (C) Jerry>>",
            ),
            // A cross-reference in a wholly-synthesized seed, in both
            // spellings: nothing on a `Ref{Xref}` node is `Span`-typed, so its
            // target and reference text come from the match string (or
            // `text_slice`) rather than an `'src` slice.
            (
                "  see <<target>> and\n  xref:other[the other one]",
                "see <<target>> and\nxref:other[the other one]",
            ),
            // The URL-link family in a wholly-synthesized seed, and an image
            // macro in either spelling of its bracket: neither needs an `'src`
            // slice — an empty attribute list parses from a zero-length span,
            // and a non-empty one is parsed from the match string and owned
            // off it. The `link:`/`mailto:` macro joins them now that the node
            // records its own spelling (`Ref::link_form`) rather than having it
            // re-derived from `location`.
            (
                "  visit https://example.org[the site]\n  or https://plain.example",
                "visit https://example.org[the site]\nor https://plain.example",
            ),
            (
                "  read link:index.html[the docs]\n  or mailto:team@example.org[write]",
                "read link:index.html[the docs]\nor mailto:team@example.org[write]",
            ),
            (
                "  see image:sunset.jpg[] and\n  icon:home[] here",
                "see image:sunset.jpg[] and\nicon:home[] here",
            ),
            (
                "  see image:sunset.jpg[Sunset,200] and\n  icon:home[2x,role=gold] here",
                "see image:sunset.jpg[Sunset,200] and\nicon:home[2x,role=gold] here",
            ),
            // A formal URL link whose *display text* carries its own attribute
            // list, which needs no `'src` slice either now: it is parsed from
            // the match string and owned onto the seed's coarse span.
            (
                "  visit https://example.org[the site,role=hl]\n  now",
                "visit https://example.org[the site,role=hl]\nnow",
            ),
        ];

        for (source, filtered) in fixtures {
            let built_parser = Parser::default();

            let golden =
                crate::content::inline_builder::snapshot::recorded("build_from_value", filtered);

            let nodes = build_from_value(
                CowStr::from(filtered.to_string()),
                Span::new(source),
                &built_parser,
                None,
            );
            let built = fold_html(
                &nodes,
                &HtmlInlineRenderer::new(),
                &built_parser.render_context(),
            );

            assert_eq!(
                built, golden,
                "fold diverged from the real pipeline for synthesized value {filtered:?} \
                 (location {source:?})"
            );
        }
    }

    /// The group-aware entry point ([`build_for_group`]) against the real
    /// pipeline, for the substitution groups whose step lists differ from
    /// [`SubstitutionGroup::Normal`] — pinning both the per-group step
    /// selection and the passthrough-extraction gate (`Macros` in the steps,
    /// or the `Header` group), which mirror `run_pipeline`'s own.
    mod build_for_group {
        #![allow(clippy::panic)]
        #![allow(clippy::unwrap_used)]

        use super::super::{build_for_group, fold_html};
        use crate::{
            Parser, Span,
            content::SubstitutionGroup,
            inlines::{CharRef, InlineNode},
            parser::{HtmlInlineRenderer, ModificationContext},
            strings::CowStr,
        };

        /// The parser both sides of every parity assertion in this module
        /// are configured with: `product` for the fixtures carrying an
        /// attribute reference, `experimental` for the one carrying a UI macro
        /// (which gates that family), and three values carrying a literal `<`,
        /// `>`, or `&` for the corpus that pins how a spliced value's specials
        /// are classified under an order that escapes *after* expanding (see
        /// [`a_group_that_escapes_after_expanding_folds_its_spliced_specials_escaped`]).
        fn parser_with_product() -> Parser {
            Parser::default()
                .with_intrinsic_attribute("product", "Widget", ModificationContext::Anywhere)
                .with_intrinsic_attribute_bool("experimental", true, ModificationContext::Anywhere)
                // The very shape the AsciiDoc docs use to show what
                // `pass:quotes[…]` stores in an attribute entry.
                .with_intrinsic_attribute("tag", "MyApp<sup>2</sup>", ModificationContext::Anywhere)
                .with_intrinsic_attribute("amp", "a & b", ModificationContext::Anywhere)
                .with_intrinsic_attribute("host", "a&b.example.org", ModificationContext::Anywhere)
        }

        /// The "actual" side of this module's parity tests: the tree
        /// `build_for_group` produces for `source` under `group`, compared
        /// against [`golden_for_group`]'s frozen recording below. Calls
        /// `build_for_group` directly rather than going through
        /// `SubstitutionGroup::apply` because there is no `Content` here to
        /// fold onto or replay registration against — see
        /// `build_for_group`'s own doc comment for that split.
        fn build_group<'src>(
            group: &SubstitutionGroup,
            source: &'src str,
            parser: &Parser,
        ) -> Vec<InlineNode<'src>> {
            build_for_group(group, CowStr::from(source), Span::new(source), parser, None)
        }

        /// The real pipeline's own output for `source` under `group` — the
        /// golden every parity assertion in this module compares against.
        fn golden_for_group(group: &SubstitutionGroup, source: &str) -> String {
            let _golden_parser = parser_with_product();

            // One corpus, keyed by the **group and** the source: a corpus is
            // keyed by its source alone, and the whole subject here is that
            // the same source renders differently under each group. (A corpus
            // per group would be thirty files, most of them one line, named
            // after a `Custom` step list.)
            crate::content::inline_builder::snapshot::recorded(
                "build_for_group",
                &format!("[{group:?}] {source}"),
            )
        }

        /// Runs `source` through the real pipeline under `group` and asserts
        /// the group-aware tree folds to the same bytes.
        fn assert_group_parity(group: &SubstitutionGroup, source: &str) {
            let golden = golden_for_group(group, source);

            let built_parser = parser_with_product();
            let nodes = build_group(group, source, &built_parser);
            let built = fold_html(
                &nodes,
                &HtmlInlineRenderer::new(),
                &built_parser.render_context(),
            );

            assert_eq!(
                built, golden,
                "group-aware fold diverged from the real pipeline for {source:?} under {group:?}"
            );
        }

        #[test]
        fn header_group_extracts_passthroughs_and_expands_attributes() {
            // The header group runs special characters and attribute
            // references only — but, uniquely among the non-`Macros` groups,
            // it *does* extract passthroughs (`run_pipeline`'s own gate).
            let source = "v pass:[<raw>] {product} *plain* < end";
            let parser = parser_with_product();
            let nodes = build_group(&SubstitutionGroup::Header, source, &parser);

            // The pass macro was extracted (a `Raw` leaf) …
            assert!(
                nodes.iter().any(
                    |n| matches!(n, InlineNode::Raw { value, .. } if value.as_ref() == "<raw>")
                ),
                "expected the pass macro's Raw leaf: {nodes:?}"
            );

            // … the attribute reference expanded …
            assert!(
                nodes
                    .iter()
                    .any(|n| matches!(n, InlineNode::Text { value, .. } if value.as_ref().contains("Widget"))),
                "expected the expanded attribute value: {nodes:?}"
            );

            // … and the quotes step did not run.
            assert!(
                !nodes.iter().any(|n| matches!(n, InlineNode::Styled(_))),
                "the quotes step must not run for the header group: {nodes:?}"
            );

            assert_group_parity(&SubstitutionGroup::Header, source);
        }

        #[test]
        fn attribute_entry_value_group_does_not_extract_passthroughs() {
            // The attribute-entry-value group runs the same two steps as the
            // header group but does *not* extract passthroughs, so a
            // `pass:[…]` stays literal text — mirroring `run_pipeline`'s
            // extraction gate exactly.
            let source = "v pass:[x] {product}";
            let parser = parser_with_product();
            let nodes = build_group(&SubstitutionGroup::AttributeEntryValue, source, &parser);

            assert!(
                !nodes.iter().any(|n| matches!(n, InlineNode::Raw { .. })),
                "a pass macro must stay literal for the attribute-entry-value group: {nodes:?}"
            );

            assert_group_parity(&SubstitutionGroup::AttributeEntryValue, source);
        }

        #[test]
        fn pass_and_none_groups_yield_the_untouched_seed() {
            // Neither group runs a single step, so the seed reaches the fold
            // untouched *as text* — but "untouched" is a claim about the bytes
            // the fold emits, not about the node kinds: because no
            // `SpecialCharacters` step ever acted on it, a literal `<`/`>`/`&`
            // is a `Raw` leaf the fold emits verbatim, not a `Text` run the
            // fold would escape. Everything between the
            // specials is one borrowed `Text` run, and nothing else is
            // recognized.
            let source = "<b>raw</b> *not bold* {product}";
            let parser = parser_with_product();

            for group in [SubstitutionGroup::Pass, SubstitutionGroup::None] {
                let nodes = build_group(&group, source, &parser);

                assert!(
                    nodes
                        .iter()
                        .all(|n| matches!(n, InlineNode::Text { .. } | InlineNode::Raw { .. })),
                    "expected only text and raw-special leaves under {group:?}: {nodes:?}"
                );

                assert!(
                    nodes.iter().any(
                        |n| matches!(n, InlineNode::Raw { value, .. } if value.as_ref() == "<")
                    ),
                    "expected the unescaped `<` to be a Raw leaf under {group:?}: {nodes:?}"
                );

                // That the leaves rejoin to the *untouched* seed is what the
                // parity assertion itself pins: neither group runs a step, so
                // this content's known-good output is the
                // source verbatim, and the fold must reproduce it.
                assert_eq!(
                    golden_for_group(&group, source),
                    source,
                    "this content must render untouched under {group:?}"
                );

                assert_group_parity(&group, source);
            }
        }

        #[test]
        fn stem_group_applies_special_characters_only() {
            let source = "*a* < {product}";
            let parser = parser_with_product();
            let nodes = build_group(&SubstitutionGroup::Stem, source, &parser);

            // `<` became a CharRef; `*a*` and `{product}` stayed literal.
            assert!(
                nodes
                    .iter()
                    .any(|n| matches!(n, InlineNode::CharRef { .. })),
                "expected the escaped special character: {nodes:?}"
            );
            assert!(
                !nodes.iter().any(|n| matches!(n, InlineNode::Styled(_))),
                "the quotes step must not run for the stem group: {nodes:?}"
            );

            assert_group_parity(&SubstitutionGroup::Stem, source);
        }

        #[test]
        fn a_custom_list_runs_exactly_the_named_steps_in_order() {
            // `subs=quotes` alone: `*bold*` is recognized, `<` is emitted
            // unescaped (a `Raw` leaf, not a `CharRef`, since
            // no `SpecialCharacters` step acts on it), and `{product}` stays
            // unexpanded.
            let (group, invalid) = SubstitutionGroup::from_custom_string(None, "quotes");
            assert!(invalid.is_empty());

            let source = "keep *bold* and a < b with {product}";
            let parser = parser_with_product();
            let nodes = build_group(&group, source, &parser);

            assert!(
                nodes.iter().any(|n| matches!(n, InlineNode::Styled(_))),
                "expected the quoted span: {nodes:?}"
            );
            assert!(
                !nodes
                    .iter()
                    .any(|n| matches!(n, InlineNode::CharRef { .. })),
                "the special-characters step must not run for subs=quotes: {nodes:?}"
            );
            assert!(
                nodes
                    .iter()
                    .any(|n| matches!(n, InlineNode::Raw { value, .. } if value.as_ref() == "<")),
                "the unescaped `<` must be a Raw leaf for subs=quotes: {nodes:?}"
            );
            assert!(
                nodes
                    .iter()
                    .any(|n| matches!(n, InlineNode::Text { value, .. } if value.as_ref().contains("{product}"))),
                "the attribute reference must stay literal for subs=quotes: {nodes:?}"
            );

            assert_group_parity(&group, source);
        }

        #[test]
        fn a_custom_list_including_macros_extracts_passthroughs() {
            // A custom list naming `macros` triggers passthrough extraction
            // (the same `steps.contains(Macros)` gate `run_pipeline` uses), so
            // a `+++…+++` passthrough is a `Raw` leaf even under a custom
            // list.
            let (group, invalid) = SubstitutionGroup::from_custom_string(None, "macros");
            assert!(invalid.is_empty());

            let source = "a +++<u>raw</u>+++ and image:pic.png[Alt]";
            let parser = parser_with_product();
            let nodes = build_group(&group, source, &parser);

            assert!(
                nodes.iter().any(
                    |n| matches!(n, InlineNode::Raw { value, .. } if value.as_ref() == "<u>raw</u>")
                ),
                "expected the passthrough's Raw leaf: {nodes:?}"
            );
            assert!(
                nodes.iter().any(|n| matches!(n, InlineNode::Image(_))),
                "expected the image macro's node: {nodes:?}"
            );

            assert_group_parity(&group, source);
        }

        /// A differential corpus for the classification the group-aware
        /// entry point applies last: under an effective order whose steps
        /// **never include** `SpecialCharacters`, a literal `<`/`>`/`&` must
        /// fold verbatim here too — matching Asciidoctor's own output when
        /// `specialcharacters` is skipped.
        ///
        /// This is the case a `Text` node cannot express on its own — `Text`
        /// is logical text the fold *escapes* — so every fixture
        /// below folded to escaped entities before the classification landed,
        /// diverging from the real pipeline. The corpus crosses a set of
        /// specials-bearing fixtures with every real group that takes this
        /// path: the two step-less groups (`Pass` for a passthrough block,
        /// `None` for a comment block) and the `subs=` custom lists that omit
        /// `specialcharacters`.
        #[test]
        fn a_group_that_never_escapes_folds_its_specials_verbatim() {
            let custom = |subs: &str| {
                let (group, invalid) = SubstitutionGroup::from_custom_string(None, subs);
                assert!(invalid.is_empty(), "unexpected invalid subs in {subs:?}");
                group
            };

            let groups = [
                SubstitutionGroup::Pass,
                SubstitutionGroup::None,
                // `subs=","` resolves to an empty step list (Ruby's
                // `split(',')` drops the trailing empties), the third way to
                // reach a group that runs nothing at all.
                custom(","),
                custom("quotes"),
                custom("attributes"),
                custom("replacements"),
                custom("macros"),
                custom("post_replacements"),
                custom("callouts"),
                custom("quotes,attributes"),
                custom("quotes,attributes,replacements,macros,post_replacements"),
            ];

            let fixtures = [
                // Bare specials, in every position a run can put them.
                "<b>raw</b>",
                "a < b & c > d",
                "<",
                "&",
                "leading < text",
                "text trailing >",
                "<>&",
                "a<b>c",
                // Specials that would look like a construct once escaped —
                // the escaped `&lt;&lt;` is what an `<<id>>` shorthand keys
                // off, and an escaped `&` is what a restored entity keys off,
                // so these pin that the classification does not perturb (or
                // depend on) recognition.
                "<<tigers>> stays literal",
                // The converse: a source-written `&lt;&lt;…&gt;&gt;` *is* the
                // shorthand's escaped spelling, so the group that runs
                // `macros` recognizes it (matching the very
                // bytes the author wrote, the same way Asciidoctor's own
                // substitution does). Its present-but-empty reference
                // text is one empty `Text` child, which the classification
                // must carry through rather than split away — splitting emits
                // no empty run, and the fold reads an absent child as "no text
                // provided" (a different rendering entirely).
                "&lt;&lt;install,&gt;&gt;",
                "&#169; stays literal",
                "-> and <- stay literal",
                // A restored entity beside — and inside — a construct these
                // orders can recognize, so the piece's own match-string bytes
                // are exercised under an order that reaches the replacements
                // step and one that does not.
                "a &copy; b and image:x&copy;y.png[]",
                // A cross-reference attribute-list text carrying a bare `&`,
                // which only an order *without* `specialcharacters` can
                // present: the parse hands back the author's own bytes, so
                // `unescaped_value_children` classifies the `&` as the `Raw`
                // leaf the classification pass would have made of it anyway.
                "xref:sec[a & b,role=hl]",
                // An `indexterm2:[…]` attribute list carrying the same bare
                // special. Unlike the three families above, this one *shows*
                // its computed value as flow text rather than splicing it into
                // a target or a label, so what the order decides is only which
                // bytes the list is parsed from — the shown term is those same
                // bytes either way.
                "an indexterm2:[a & b,region=Kona] term",
                "an indexterm2:[Coffee,region=a < b] term",
                // The escaped paren-wrapped shorthand's nested term, carrying
                // the same bare special. What an order decides here is only
                // which bytes the term is read from; the two kept parens beside
                // it are the level's own either way, and the backslash the
                // pair's first match drops is never a special.
                r"an escaped \(((a & b))) term",
                r"an escaped \(((a &lt; b))) term",
                // A visible term *enclosing* a rendered span, whose shown text
                // is the node's `children` rather than a computed string. What
                // an order decides here is only whether the enclosed construct
                // is recognized at all: under one without `quotes` the `*b*`
                // is plain text the term shows as itself, and under one with it
                // the span is a child the fold renders.
                "a ((*b* term)) here",
                "an indexterm2:[*b* term] here",
                // The same value written as the *entity spelling* of a
                // special, for each of the three families that compute an
                // attribute-list value. Under these orders nothing escaped it,
                // so the six bytes are the author's own and the string
                // replacer splices them in untouched — where reading them as
                // an escaped special would unwind one level too far and fold
                // `&lt;` back as a bare `<`. This is what `ComputedSpecials`
                // decides (see
                // `a_computed_value_is_classified_by_where_the_escaping_step_sits`,
                // which pins the same fixtures from both sides).
                "xref:sec[{product} &lt; y,role=hl] here",
                "link:index.html[{product} &lt; y,role=hl] here",
                "https://example.org[{product} &lt; y,role=hl] here",
                // The same, with a *restored* entity beside it, so the one
                // class this half still recognizes on its own — an entity the
                // replacements step un-escaped, which folds verbatim either
                // way — is exercised in the same value.
                "link:index.html[{product} &copy; y,role=hl] here",
                // And with a masked passthrough in the same text, so the
                // token-splitting rebuild (`restored_value_children`) reaches
                // this half too rather than only the escaped one.
                "link:index.html[{product} &lt; ++<b>x</b>++,role=hl] here",
                // A cross-reference reference text crossing a *rendered span*,
                // carried as structured children: under these orders the span
                // is opaque exactly as it is under the normal one, and the
                // classification must reach the children it recovered.
                "xref:sec[a *bold* c] and a < b",
                // And the same text carrying an attribute list, whose parsed
                // positional value is tokened before the split and spliced back
                // as the span's own node.
                "xref:sec[a *bold* c,role=hl] and a < b",
                // The same, for the `link:`/`mailto:` macro's own display text
                // — the second family to carry an opaque piece structurally —
                // and for the auto-link / formal-URL family's, the third.
                "link:index.html[a *bold* c] and a < b",
                "https://example.org[a *bold* c] and a < b",
                // Specials beside each construct these orders *can*
                // recognize, so the classification is exercised inside and
                // around a built node's own children.
                "keep *bold < text* and a < b",
                "a < b {product} > c",
                "an <b>image</b> image:pic.png[Alt] here",
                // An image whose *attribute list* comes from an expansion, so
                // the bracket is parsed from the match string and owned off
                // it: under an order that omits `specialcharacters` the
                // classification pass runs last, over a tree that already
                // holds that owned list, and must leave it alone.
                "image:x.png[{product} < y] here",
                // The two link-family display-text attribute lists, likewise
                // parsed from the match string and owned off it: under an
                // order that never escapes, the value the parse returns holds
                // the author's own `<` and must survive the classification
                // pass unchanged.
                "link:index.html[{product} < y,role=hl] here",
                "https://example.org[{product} < y,role=hl] here",
                "a footnote:[note < text] and a < b",
                // A UI macro whose key crosses a bare `&`, which only an order
                // *without* `specialcharacters` can present: the family reads
                // its keys from the match string either way, so the group that
                // runs `macros` recognizes the very bytes the author wrote.
                // (The UI macros are gated on `experimental`, which
                // `parser_with_product` sets for both sides.)
                "kbd:[Ctrl&C] and a < b",
                "line one < +\nline two > end",
                // A construct written against an enclosing span's own edge:
                // the boundary characters that span presents come from its
                // rendering, which no effective order changes, so the same
                // decision holds for a group that never escapes.
                r#""``end points``" and a < b"#,
                "*x --* and a < b",
                // The same, one level out: what a span presents to a
                // **sibling** likewise comes from its rendering, not from the
                // order.
                r#""`a`"`code` and a < b"#,
                "**bold**https://example.org and a < b",
                // The same for the macros step's own boundary-reading
                // families, whose decision likewise comes from the enclosing
                // span's rendering rather than from the order.
                "*doc@example.org* and a < b",
                "*https://example.org* and a < b",
                // And through a **transparent** span, whose children read
                // what stands beside the span: what a sibling renders comes
                // from its own rendering, which no effective order changes
                // either.
                "*x [width=10]#doc@example.org#* and a < b",
                "x[width=10]###c# d## and a < b",
                // And the same span read *as* a sibling, whose own body is
                // what it presents — again its rendering, not the order.
                "[width=10]##x ##https://example.org and a < b",
                "[width=10]##x ##doc@example.org and a < b",
                // An escaped attribute-list bracket, whose kept literal
                // prefix is ordinary flow from here on: whether its `<` is
                // escaped is the *order's* decision, exactly as it is for the
                // text around it, while the delimited remainder the pair's
                // second match builds is opaque to every step either way.
                r"\[a<b]++x < y++ and a < b",
                // A prohibited prefix ahead of that same bracket: the retry's
                // kept `[a<b]` prefix is ordinary flow here too, so whether
                // its `<` is escaped is again the *order's* decision, while
                // the `+…+` the retry recognizes stays opaque either way.
                "index:[a<b]+x < y+ and a < b",
                // Multi-line, so a run spanning a newline is split the same
                // way as a single-line one.
                "first < line\nsecond & line\nthird > line",
            ];

            for group in &groups {
                for source in fixtures {
                    assert_group_parity(group, source);
                }
            }
        }

        /// The complement of the corpus above, for the *other* order case the
        /// escaping-order rule has to answer for: not a group that never
        /// escapes, but one that escapes **after** expanding an
        /// attribute reference.
        ///
        /// Every built-in group that runs both steps escapes first and expands
        /// later, which is why a spliced value's literal `<`/`>`/`&` has always
        /// been a `Raw` leaf here (nothing left to escape it). Only a `subs=`
        /// list can reverse the two — and `subs=attributes+`, which *prepends*
        /// the step, is the documented AsciiDoc idiom for inspecting what a
        /// `pass:quotes[…]` attribute entry actually stores, so the reversed
        /// order is a real one. Under it, Asciidoctor's own substitution
        /// escapes the
        /// spliced value like any other text (`MyApp<sup>2</sup>` renders as
        /// `MyApp&lt;sup&gt;2&lt;/sup&gt;`), which every fixture below folded
        /// verbatim — and so diverged — before `SplicedSpecials` landed.
        ///
        /// The corpus crosses specials-bearing fixtures with the real groups
        /// that take this path: `attributes+` over each of the two base groups
        /// it is written on (a paragraph's `Normal` and a listing block's
        /// `Verbatim`), and the explicit `subs=` lists that name the two steps
        /// in that order. Each list keeps `specialcharacters` ahead of every
        /// *markup-producing* step, because a step that emits markup before
        /// the escaping one is a different question — escaping the tags that
        /// step already wrote is what a flat-string reading would do, while a
        /// tree's markup
        /// exists only at fold time — and is pinned as its own divergence by
        /// [`a_markup_producing_step_before_the_escaping_one_is_a_documented_divergence`].
        #[test]
        fn a_group_that_escapes_after_expanding_folds_its_spliced_specials_escaped() {
            let custom = |subs: &str| {
                let (group, invalid) = SubstitutionGroup::from_custom_string(None, subs);
                assert!(invalid.is_empty(), "unexpected invalid subs in {subs:?}");
                group
            };

            let prepended = |base: &SubstitutionGroup| {
                let (group, invalid) =
                    SubstitutionGroup::from_custom_string(Some(base), "attributes+");
                assert!(invalid.is_empty());
                group
            };

            let groups = [
                // `[attributes, specialcharacters, quotes, replacements,
                // macros, post_replacements]` — the step appears once, first,
                // because `from_custom_string` dedupes.
                prepended(&SubstitutionGroup::Normal),
                // `[attributes, specialcharacters, callouts]` — the listing
                // block the AsciiDoc docs use for the inspection trick.
                prepended(&SubstitutionGroup::Verbatim),
                custom("attributes,specialcharacters"),
                custom("attributes,specialcharacters,quotes"),
                custom("attributes,specialcharacters,macros"),
                custom("attributes,specialcharacters,callouts"),
                custom("attributes,specialcharacters,quotes,replacements,macros,post_replacements"),
            ];

            let fixtures = [
                // The stored value on its own, and in flow.
                "{tag}",
                "before {tag} after",
                "{amp}",
                // The author's own specials beside a spliced one: both are
                // escaped, by the one step, in one pass.
                "a < {tag} > b",
                "{amp} & {amp}",
                // Adjacent splices, so a run boundary falls between two
                // synthesized values rather than against source text.
                "{tag}{amp}",
                // A *value-less* `Set` attribute expands to nothing, so the
                // splice emits no node at all — the one path through the
                // classifier that pushes nothing. (`experimental` is set as a
                // bare flag by `parser_with_product`.)
                "{experimental}",
                "a < {experimental} > b",
                // A reference the step leaves alone still reaches the escaping
                // step as ordinary text.
                "{undefined-thing} < b",
                "\\{tag} stays literal",
                // A `counter` directive splices through the same classifier.
                "{counter:step} < {counter:step}",
                // Multi-line, so a spliced value sits on one line of several.
                "a < b\n{tag}\nc & d",
                // A construct *recognized over* a spliced special — the
                // fidelity half of this policy, not just the classification
                // half. A `Raw` leaf is opaque to `build_match_string`, so
                // splicing one here would have hidden the `&` from the macros
                // step that runs later in the order; a `Text` run the escaping
                // step turns into a `CharRef` is exactly what that step's own
                // gate admits, matching Asciidoctor's own macros pass, which
                // likewise runs over the already-escaped `a&amp;b.example.org`.
                "link:{host}/x[go]",
                "https://{host}/docs auto-link",
                // The same, for the two steps that read a spliced run's own
                // bytes rather than a macro's captures.
                "*{tag}* and _{amp}_",
                "{amp} (C) {tag}",
            ];

            for group in &groups {
                for source in fixtures {
                    assert_group_parity(group, source);
                }
            }
        }

        /// The other half of "an order that escapes late", closed by
        /// [`flatten_prior_markup`](super::super::special_chars::flatten_prior_markup):
        /// a step that produces **markup** ahead of the escaping one.
        ///
        /// `subs=quotes,specialcharacters` runs the quotes step first, so a
        /// flat-string reading holds `<strong>bold</strong>` by the time
        /// `specialcharacters` runs — and Asciidoctor's own substitution
        /// escapes those very tags, emitting
        /// `&lt;strong&gt;bold&lt;/strong&gt;`. A tree has no rendered tags at
        /// that point: a [`Styled`](crate::inlines::Styled) span's markup
        /// exists only at fold time. The policy is to reach fold time for that
        /// one node early — folding it through the configured renderer and
        /// keeping the result as one [`Text`](InlineNode::Text) node's value,
        /// which the escaping step then splits like any other text.
        ///
        /// The corpus crosses markup-producing fixtures with the real `subs=`
        /// lists that can reverse the two: each markup-producing step ahead of
        /// the escaping one on its own, several of them together, and the
        /// orders that additionally run a step *after* it (so the flattened
        /// text is what those later steps see, exactly as the string
        /// pipeline's own later steps read the escaped tags).
        #[test]
        fn a_markup_producing_step_before_the_escaping_one_folds_its_markup_escaped() {
            let custom = |subs: &str| {
                let (group, invalid) = SubstitutionGroup::from_custom_string(None, subs);
                assert!(invalid.is_empty(), "unexpected invalid subs in {subs:?}");
                group
            };

            // The fixture that pinned this as a divergence until the policy
            // landed: the author's own `<b>` was already escaped on both
            // sides; only the quotes step's own markup differed.
            let quotes_first = custom("quotes,specialcharacters");
            assert_eq!(
                golden_for_group(&quotes_first, "<b> *bold*"),
                "&lt;b&gt; &lt;strong&gt;bold&lt;/strong&gt;"
            );
            assert_group_parity(&quotes_first, "<b> *bold*");

            let cases: [(&str, &[&str]); 9] = [
                (
                    "quotes,specialcharacters",
                    &[
                        "*bold*",
                        "plain text with no markup at all",
                        "*a* and _b_ and `c`",
                        "*a < b* & _c > d_",
                        "*a _b_ c*",
                        "[.role]#roled#",
                        "[#id]#anchored#",
                        "\"`smart`\" quotes",
                        "H~2~O and E = mc^2^",
                        "a *b* c",
                    ],
                ),
                (
                    "replacements,specialcharacters",
                    &[
                        "(C) 2024",
                        "a -- b",
                        "it's",
                        "a -> b",
                        "and so on...",
                        "&copy;",
                    ],
                ),
                (
                    "macros,specialcharacters",
                    &[
                        "image:a.png[Alt]",
                        "an image:a.png[Alt] inline",
                        "link:index.html[Docs]",
                        "https://example.org auto-link",
                        "a footnote:[the note] here",
                        "kbd:[Ctrl+T] pressed",
                        "((coffee)) term",
                        "[[an-id]]anchored",
                        "xref:sec[Section] here",
                    ],
                ),
                (
                    "post_replacements,specialcharacters",
                    &["first +\nsecond", "no break here"],
                ),
                (
                    "callouts,specialcharacters",
                    &["a line of code <1>", "no callout here"],
                ),
                (
                    // Several markup-producing steps ahead of the escaping
                    // one.
                    "quotes,replacements,specialcharacters",
                    &["*bold* and (C)", "*a (C) b*", "*a -- b* and it's"],
                ),
                (
                    // A step whose own output is text (an expansion) ahead of
                    // the markup-producing one, so the flattening runs over a
                    // level that already holds a synthesized run.
                    "attributes,quotes,specialcharacters",
                    &["*{product}*", "{tag} and *bold*", "*a {amp} b*"],
                ),
                (
                    // Multi-line, so a flattened span sits on one line of
                    // several.
                    "quotes,specialcharacters",
                    &["a < b\n*bold*\nc & d", "*spanning\ntwo lines*"],
                ),
                (
                    // Two markup-producing steps ahead of the escaping one, so
                    // the flattened node is a span whose own *children* are
                    // already macro nodes — every container the fold descends
                    // into, reached before the escaping step rather than after
                    // it.
                    "quotes,macros,specialcharacters",
                    &[
                        "*a https://example.org b*",
                        "*a link:index.html[Docs] b*",
                        "*a image:sunset.jpg[Sunset] b*",
                        "*a footnote:[the note] b*",
                        "*a [[an-id,the ref text]] b*",
                        "*a ((coffee)) b*",
                        "*a kbd:[Ctrl+T] b*",
                    ],
                ),
            ];

            for (subs, fixtures) in cases {
                let group = custom(subs);
                for source in fixtures {
                    assert_group_parity(&group, source);
                }
            }

            // Orders that run a step *after* the escaping one, so the
            // flattened text is what that later step reads — matching the
            // escaped tags Asciidoctor's own substitution would hand that
            // later step. The
            // extraction pass runs for each of these (they name `macros`), so
            // they also exercise the masked/unmasked split
            // `flatten_prior_markup` draws.
            for subs in [
                "quotes,specialcharacters,macros",
                "quotes,specialcharacters,macros,post_replacements",
            ] {
                let group = custom(subs);
                for source in [
                    "*bold* then link:index.html[Docs]",
                    "*a https://example.org b*",
                    "*a image:sunset.jpg[Sunset] b*",
                    "*a footnote:[the note] b*",
                    "*a ((coffee)) b*",
                    "*a [[an-id]] b*",
                    "[quotes]++*not bold*++ and *bold*",
                    "pass:[<raw>] and *bold*",
                    "*bold* and stem:[x + y]",
                ] {
                    assert_group_parity(&group, source);
                }
            }
        }

        /// The flattened markup is *text*, not a span whose fold happens to be
        /// escaped: the tree a late-escaping order produces carries no
        /// [`Styled`](crate::inlines::Styled) node at all, and the tags are
        /// ordinary [`Text`](InlineNode::Text) runs and
        /// [`CharRef`](InlineNode::CharRef) leaves the fold escapes once.
        /// That is what the document genuinely says under such an
        /// order — the content is no longer a strong span, it is text that
        /// reads like a tag.
        ///
        /// The whole node list is asserted rather than only the text it folds
        /// to, so it pins the spans as well: a flattened node's value is the
        /// fold, which has no `'src` slice of its own, so every fragment the
        /// escaping step splits it into takes the coarse
        /// enclosing-span fallback — here the `*bold*` the quotes step
        /// consumed, which is this fixture's whole source.
        #[test]
        fn a_late_escaping_order_leaves_the_flattened_markup_as_text() {
            let (group, invalid) =
                SubstitutionGroup::from_custom_string(None, "quotes,specialcharacters");
            assert!(invalid.is_empty());

            let source = "*bold*";
            let parser = parser_with_product();
            let nodes = build_group(&group, source, &parser);

            let coarse = Span::new(source);
            let text = |value: &'static str| InlineNode::Text {
                value: CowStr::from(value),
                location: coarse,
            };
            let special = |ch| InlineNode::CharRef {
                value: CharRef::Special(ch),
                location: coarse,
            };

            assert_eq!(
                nodes,
                vec![
                    special('<'),
                    text("strong"),
                    special('>'),
                    text("bold"),
                    special('<'),
                    text("/strong"),
                    special('>'),
                ]
            );
        }

        /// A documented divergence, not a bug: a construct held as a
        /// **placeholder** at escaping time, nested
        /// *inside* a node an earlier step turned into markup.
        ///
        /// There are two such constructs, and the fixtures pin one of each: a
        /// passthrough (or inline-STEM) body, extracted ahead of every step
        /// and restored after the last one, and a deferred cross-reference,
        /// recorded by the macros step as an
        /// [`XrefSegment`](crate::content::XrefSegment) and resolved once
        /// every
        /// step has run. The escaping step acts on neither,
        /// so it escapes *around* the placeholder and the construct comes back
        /// unescaped: `&lt;strong&gt;a <x> b&lt;/strong&gt;`.
        ///
        /// Folding the enclosing span whole would inline the construct into
        /// the escaped text instead. Splitting one node's fold back around its
        /// placeholder descendants would need its own placeholder-aware
        /// mechanism, which
        /// this module deliberately does not have — so such a node is left
        /// alone, exactly as an unrecognized construct is elsewhere here.
        ///
        /// Either construct on its *own* — not nested inside a
        /// markup-producing step's node — is unaffected and stays parity; the
        /// corpus above pins both.
        #[test]
        fn a_placeholder_construct_inside_a_markup_node_is_a_documented_divergence() {
            let cases = [
                (
                    "quotes,specialcharacters,macros",
                    "*a +++<x>+++ b*",
                    "&lt;strong&gt;a <x> b&lt;/strong&gt;",
                    "<strong>a <x> b</strong>",
                ),
                (
                    "quotes,macros,specialcharacters",
                    "*see xref:sec[S] now*",
                    "&lt;strong&gt;see <a href=\"#sec\">S</a> now&lt;/strong&gt;",
                    "<strong>see <a href=\"#sec\">S</a> now</strong>",
                ),
                // The same, where the enclosing markup node is a macro rather
                // than a quoted span — every container the walk descends into.
                (
                    "macros,specialcharacters",
                    "link:index.html[a +++<b>+++ c]",
                    "&lt;a href=\"index.html\"&gt;a <b> c&lt;/a&gt;",
                    "<a href=\"index.html\">a <b> c</a>",
                ),
                (
                    "macros,specialcharacters",
                    "footnote:[a +++<b>+++ c]",
                    "&lt;sup class=\"footnote\"&gt;[&lt;a id=\"_footnoteref_1\" class=\"footnote\" \
                     href=\"#_footnotedef_1\" title=\"View footnote.\"&gt;1&lt;/a&gt;]&lt;/sup&gt;",
                    "<sup class=\"footnote\">[<a id=\"_footnoteref_1\" class=\"footnote\" \
                     href=\"#_footnotedef_1\" title=\"View footnote.\">1</a>]</sup>",
                ),
            ];

            for (subs, source, expected_golden, expected_built) in cases {
                let (group, invalid) = SubstitutionGroup::from_custom_string(None, subs);
                assert!(invalid.is_empty());

                let golden = golden_for_group(&group, source);
                assert_eq!(golden, expected_golden);

                let built_parser = parser_with_product();
                let nodes = build_group(&group, source, &built_parser);
                let built = fold_html(
                    &nodes,
                    &HtmlInlineRenderer::new(),
                    &built_parser.render_context(),
                );

                assert_ne!(
                    built, golden,
                    "expected the documented divergence to still reproduce for {source:?}; the \
                     boundary may have been lifted — if so, fold this fixture into the parity \
                     corpus above"
                );
                assert_eq!(built, expected_built);
            }
        }

        /// A documented divergence the flattening policy inherits rather than
        /// closed: a `link:`/`mailto:` **macro** written inside a node an
        /// earlier step turned into markup.
        ///
        /// The flattened markup is a *synthesized* run — its value is the
        /// fold, which has no `'src` slice of its own — and that pass alone
        /// among the macro families used to require its own `link:`/`mailto:`
        /// marker to be verbatim, because the family told this pass's nodes
        /// from the other link passes' by whether the node's `location`
        /// started with that literal marker. It no longer does: the node
        /// records its own spelling
        /// ([`Ref::link_form`](crate::inlines::Ref::link_form)), which is what
        /// [`apply_link_side_effects`](macros::links::apply_link_side_effects)
        /// reads to replay the crate's own family-pass registration
        /// order. So this reads like every other family — which computes what
        /// it needs from the level's match string and is recognized in
        /// flattened text just as it is recognized in Asciidoctor's own
        /// escaped tags; the corpus above pins an auto-link, an image macro,
        /// and a footnote doing the same.
        #[test]
        fn a_link_macro_inside_flattened_markup_folds_to_the_string_pipelines_bytes() {
            // Under an order that escapes *after* a markup-producing step, the
            // quotes step's own output is flattened into one `Text` for the
            // escaping step to split — so a `link:` macro written inside it
            // sits in a wholly-synthesized run. That used to defer, because
            // this family required its own marker to be verbatim source; the
            // node now records its spelling instead (`Ref::link_form`), so the
            // macro is recognized and the fold reproduces the same bytes
            // Asciidoctor's own substitution would produce.
            let (group, invalid) =
                SubstitutionGroup::from_custom_string(None, "quotes,specialcharacters,macros");
            assert!(invalid.is_empty());

            let source = "*a link:index.html[Docs] b*";
            let golden = golden_for_group(&group, source);
            assert_eq!(
                golden,
                "&lt;strong&gt;a <a href=\"index.html\">Docs</a> b&lt;/strong&gt;"
            );

            let built_parser = parser_with_product();
            let nodes = build_group(&group, source, &built_parser);
            let built = fold_html(
                &nodes,
                &HtmlInlineRenderer::new(),
                &built_parser.render_context(),
            );

            assert_eq!(built, golden);
        }
    }

    /// A `link:`/`mailto:` macro is recognized when the *whole* seed is
    /// synthesized, even though its own marker is then not verbatim source: the
    /// node records its own spelling
    /// ([`Ref::link_form`](crate::inlines::Ref::link_form)), so nothing has to
    /// read that marker back from its `location`.
    ///
    /// Every other family is recognized here too. An image macro with an empty
    /// bracket and every URL-link spelling are exercised by the parity sweep
    /// above, alongside the steps and families that never needed a verbatim
    /// slice in the first place (quotes, specialcharacters, attribute
    /// references, character replacements, post-replacement, and the anchor /
    /// bare-e-mail / UI / index-term / cross-reference families, each of which
    /// computes every value it holds from the match string or
    /// [`text_slice`](quotes::text_slice)).
    #[test]
    fn a_macro_construct_is_recognized_when_the_whole_seed_is_synthesized() {
        // A wholly-synthesized seed is a filtered, multi-line block whose
        // joined text has no contiguous `'src` slice. The macro is recognized
        // with only its `location` taking the coarse span fallback.
        let filtered = "see link:https://example.org[Example] here";
        let source = "  see link:https://example.org[Example] here";

        let golden =
            crate::content::inline_builder::snapshot::recorded("build_from_value", filtered);
        assert!(
            golden.contains(r#"href="https://example.org""#),
            "golden fixture stopped recognizing the link: {golden:?}"
        );

        let built_parser = Parser::default();
        let nodes = build_from_value(
            CowStr::from(filtered.to_string()),
            Span::new(source),
            &built_parser,
            None,
        );
        let built = fold_html(
            &nodes,
            &HtmlInlineRenderer::new(),
            &built_parser.render_context(),
        );

        assert_eq!(built, golden);
    }

    /// A level dense with each family's constructs — the shape that made the
    /// families' per-match source slicing and gap emission quadratic — still
    /// carries, on every node at every depth, the line and column a direct
    /// slice of the source gives: each family's pass now slices through one
    /// forward-moving [`LevelSlicer`](super::quotes::LevelSlicer) (issue
    /// #1462).
    #[test]
    fn dense_families_rebuild_locations_like_direct_slicing_issue_1462() {
        use super::test_support::assert_locations_slice_directly;

        let fixtures = [
            "https://a.b[x] <https://c.d> link:e[f,role=g] mailto:h@i.j[k] <l@m.n>\n",
            "https://o.p[q,role=r] https://s.t[\"u, v\",window=_blank] ",
            "xref:a[b] <<c,d>> xref:e[] <<f>> ",
            "footnote:[x] footnote:a[y *z*] footnote:a[] ",
            "image:a.png[] icon:b[] image:c.png[d,10,20] ",
            "[[a]] [[b,c]] anchor:d[e] anchor:f[g\\]h] ",
            "((a)) (((b, c))) indexterm:[d] indexterm2:[e\nf] ",
            "+a+ [x]+b+ pass:[c] pass:q[*d*] `+e+` ",
            "stem:[a] latexmath:[b] asciimath:[c] ",
            "a +\nb +\n",
            "{counter:n} {empty} \\{x} {counter2:n} ",
            "é *x footnote:[ü *y*]* _image:z.png[]_ ((ö))\n",
        ];

        let parser = Parser::default();

        for unit in fixtures {
            let source = unit.repeat(30);
            let root = Span::new(&source);
            let nodes = build(root, &parser, None);

            // A level no family recognized anything in stays one `Text`
            // node; each recognized match splits it at least once more.
            assert!(nodes.len() >= 50, "only {} nodes for {unit:?}", nodes.len());

            assert_locations_slice_directly(&nodes, root, &source);
        }
    }

    /// A paragraph dense with attribute-list-prefixed passthroughs builds
    /// exactly the tree its units build one at a time. Each unit is built from
    /// its own slice of the same source, so every location is absolute and
    /// the comparison is plain equality. Each such passthrough is an
    /// extraction-pass wrapper, and every styled node recognition meets is
    /// looked up in the content's list of wrappers
    /// ([`masked_locations`](special_chars::masked_locations)). That lookup was
    /// a linear scan, so a level of *n* wrappers cost O(*n*²): 160,000
    /// `[x]+a+ ` took about 12 s in a release build. The fixtures mix wrappers
    /// with rendered spans and with constructs whose recognition reads a
    /// wrapper's neighbours (a URL after one, a transparent span beside one).
    #[test]
    fn a_dense_level_of_wrapped_passthroughs_builds_the_same_tree_as_its_units() {
        let units = [
            "[x]+a+ ",
            "[x]++a++ [y]+++b+++ ",
            "[.r]#a# [x]+b+ *c* ",
            "[x]++a++https://example.org ",
            "[width=10]##a ##[x]+b+ ",
            "[x-]`a` [x]+*b*+ ",
        ];

        let parser = Parser::default();

        for unit in units {
            let repeats = 200;
            let source = unit.repeat(repeats);
            let root = Span::new(&source);

            let dense = build(root, &parser, None);

            let alone: Vec<InlineNode<'_>> = (0..repeats)
                .flat_map(|i| {
                    let slice = root.slice(i * unit.len()..(i + 1) * unit.len());
                    build(slice, &parser, None)
                })
                .collect();

            assert_eq!(dense, alone, "dense level diverged for {unit:?}");

            // Not a vacuous match: every unit contributes at least one span.
            let spans = dense
                .iter()
                .filter(|node| matches!(node, InlineNode::Styled(_)))
                .count();

            assert!(spans >= repeats, "expected a span per unit for {unit:?}");
        }
    }
}
