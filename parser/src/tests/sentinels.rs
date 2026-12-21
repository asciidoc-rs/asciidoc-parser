//! Regression tests for documents that type the codepoints the string
//! substitution pipeline used as in-band control sentinels (issue #1235).
//!
//! That pipeline marked its own work inside the text it was substituting: a
//! deferred cross-reference left `U+E000 <index> U+E001` behind, a footnote
//! marker in a section title was bracketed with `U+E002`/`U+E003`, and an
//! extracted passthrough was stood in for by `U+0096 <index> U+0097`. Those
//! codepoints are unassigned (Private Use Area) or non-printing (C1), but a
//! document can type them, so the pipeline escaped them out of the document's
//! own text before substituting and restored them on the way out. The
//! single-pass builder needs none of that — it recognizes constructs by range
//! over the source, and a carried title's deferred template (the splice that
//! outlives the parse) is a structured piece list rather than a marked
//! string — so these tests now pin the simpler invariant that a typed
//! sentinel is ordinary content. The last in-band form, a footnote's
//! deferred template, has retired too (see `FootnoteDeferred::render`):
//! it is now a structured piece list rather than escaped sentinel text.
//!
//! Two properties are covered:
//!
//!   * the output carries exactly the cross-references, footnotes, and
//!     passthroughs the document wrote — a typed sentinel sequence is never
//!     read back as the parser's own; and
//!   * the typed codepoints reach the output unchanged, since a Private Use
//!     Area character is content like any other.
//!
//! One byte-pattern mechanism is still live, and the last several tests here
//! are about it rather than about issue #1235: `tokened_bracket`/`tokened_text`
//! write a `MASKED_PIECE_PLACEHOLDER` pair per masked piece into the text
//! `Attrlist::parse` splits, and every reader recovers which piece an
//! occurrence stands for by counting occurrences in the parsed text. Those
//! readers no longer have to tell a genuine occurrence from a document's own
//! copy of the same two codepoints: the two tokeners escape every non-tokened
//! byte they copy (`escape_masked_piece_bytes`), so every occurrence in a
//! tokened text is one a tokener wrote, and every consumer unescapes on the way
//! out — which is what makes a typed pair ordinary content here as much as
//! anywhere else in this file. Those tests come in three groups: four pin that
//! property (a typed pair, and the escape's own introducer, round-tripping
//! beside a real masked piece and alone); four cover what used to be a
//! **second** point at which bytes entered a tokened text — an
//! attribute-reference substitution the bracket's own parse ran, which a
//! `subs=` list naming `macros` without `attributes` reached with every
//! reference unresolved, *after* the tokener escaped its copy. That pass is
//! gone (Asciidoctor never runs one over an inline macro's attribute list), so
//! the tokened call sites parse through `Attrlist::parse_substituted` and
//! nothing writes into a tokened text but the tokener. Those four pin the
//! literal reference (and the content-level expansion that does happen under
//! the normal substitutions) for each tokened family, and pin that ordinary
//! content is *not* escaped. One more pins an input that rules out replacing
//! the whole scheme with a byte-offset table carried through the parse.

use crate::{
    Document, Parser,
    blocks::{Block, FindBlocks, IsBlock, SimpleBlock},
};

/// Returns the rendered text of the last paragraph in `doc`, which is where
/// each of these documents writes the text under test (an anchor the
/// cross-references point at comes first).
fn last_paragraph(doc: &Document) -> &str {
    fn walk<'a>(blocks: impl Iterator<Item = &'a Block<'a>>, found: &mut Vec<&'a SimpleBlock<'a>>) {
        for block in blocks {
            if let Block::Simple(simple) = block {
                found.push(simple);
            } else {
                walk(block.child_blocks(), found);
            }
        }
    }

    let mut found = vec![];
    walk(doc.child_blocks(), &mut found);

    found
        .last()
        .expect("expected at least one simple block")
        .content()
        .rendered()
}

#[test]
fn a_typed_placeholder_cannot_forge_a_cross_reference() {
    // The document writes one cross-reference and, separately, the characters
    // that the cross-reference substitution uses to mark a deferred reference.
    let doc = Parser::default().parse(concat!(
        "[[a]]anchor\n",
        "\n",
        "<<a>> x\u{e000}0\u{e001}y\n",
    ));

    let rendered = last_paragraph(&doc);

    assert_eq!(
        rendered.matches("<a href=").count(),
        1,
        "the document wrote one cross-reference; got {rendered:?}"
    );

    // The typed codepoints are content, and reach the output as content.
    assert_eq!(rendered, "<a href=\"#a\">[a]</a> x\u{e000}0\u{e001}y");
}

#[test]
fn a_typed_placeholder_start_does_not_capture_a_real_placeholder() {
    // A lone start sentinel ahead of a real cross-reference would, unescaped,
    // make the reference's own placeholder look like the tail of a malformed
    // one — the case that reached `debug_assert!(false, …)` before this was
    // escaped.
    let doc = Parser::default().parse(concat!("[[a]]anchor\n", "\n", "\u{e000}<<a>>\n"));

    assert_eq!(
        last_paragraph(&doc),
        "\u{e000}<a href=\"#a\">[a]</a>",
        "the typed sentinel is content and the reference renders once"
    );
}

#[test]
fn a_typed_placeholder_is_inert_without_any_cross_reference() {
    // Nothing to forge here, but the text must still round-trip exactly.
    let doc = Parser::default().parse("a\u{e000}0\u{e001}b\n");
    assert_eq!(last_paragraph(&doc), "a\u{e000}0\u{e001}b");
}

#[test]
fn a_placeholder_from_an_attribute_value_cannot_forge_a_cross_reference() {
    // An attribute value is substituted into the text after it was escaped, so
    // it is escaped as it is spliced in; otherwise it is a second road to the
    // same forgery.
    let doc = Parser::default().parse(concat!(
        ":sentinel: \u{e000}0\u{e001}\n",
        "\n",
        "[[a]]anchor\n",
        "\n",
        "<<a>> {sentinel}\n",
    ));

    let rendered = last_paragraph(&doc);

    assert_eq!(rendered.matches("<a href=").count(), 1, "{rendered:?}");
    assert_eq!(rendered, "<a href=\"#a\">[a]</a> \u{e000}0\u{e001}");
}

#[test]
fn a_placeholder_from_an_attribute_value_cannot_forge_an_image_restore() {
    // `image:`/`icon:` and the link families' display-text list are the one
    // place left where a masked passthrough or STEM expression is restored
    // by scanning parsed text for its own [`MASKED_PIECE_PLACEHOLDER`]
    // occurrence (`tokened_bracket`/`Attrlist::into_owned_restoring`), rather
    // than by node structure. An attribute reference is substituted into the
    // bracket *before* the image macro is even recognized, so an attribute
    // whose value happens to spell that same pair — sitting in the same
    // bracket as a real passthrough — would otherwise be indistinguishable
    // from the pipeline's own placeholder and splice the passthrough's
    // rendered body into `alt` instead of the literal text the document
    // defined.
    //
    // The forged value has to spell the placeholder **exactly**
    // (`MASKED_PIECE_PLACEHOLDER`'s own two adjacent codepoints, no digit
    // between them) and has to sit **ahead** of the real masked piece: this
    // test spelled the retired digit-carrying shape in the other order until
    // 2026-08-30, which made it pass with the guard of the day
    // (`escape_passthrough_sentinels`) removed — pinning that guard's *output*
    // rather than the forgery it existed to prevent. Both halves are kept
    // because they are what make the fixture a real forgery attempt.
    //
    // What stops it is no longer that guard, which is retired: it is the
    // tokener's own escape over every non-tokened byte it copies, so this
    // spliced spelling and the typed-in-the-clear one
    // (`a_typed_placeholder_beside_a_masked_piece_cannot_forge_a_bracket_restore`)
    // are now stopped by one mechanism. Being two-way, it also lets the value
    // reach the output as the document defined it rather than in escaped form.
    let doc = Parser::default().parse(concat!(
        ":forge: \u{96}\u{97}\n",
        "\n",
        "image:x.png[alt={forge},++real++]\n",
    ));

    let rendered = last_paragraph(&doc);

    assert!(
        !rendered.contains("alt=\"real\""),
        "the forged attribute value must not restore the passthrough's body: {rendered:?}"
    );

    // The genuine occurrence keeps the one body supplied, in the positional
    // slot it actually stands in (`width`), and the forged value reaches the
    // output verbatim.
    assert_eq!(
        rendered,
        "<span class=\"image\"><img src=\"x.png\" alt=\"\u{96}\u{97}\" width=\"real\"></span>"
    );
}

#[test]
fn a_typed_placeholder_beside_a_masked_piece_cannot_forge_a_bracket_restore() {
    // The road `escape_passthrough_sentinels` never covered, now closed.
    //
    // That guard sat at `split_attribute_value`, the attribute-reference
    // step's own content-level splice, so it saw only a value *spliced* into
    // the bracket. A document that types the pair **in the clear** never
    // passes through that splice, and ahead of a real masked piece it captured
    // that piece's body exactly as a spliced forgery would (this test pinned
    // that as a known gap until 2026-08-31).
    //
    // What closes it is provenance where the placeholder is *written*:
    // `tokened_bracket` escapes every non-tokened byte it copies
    // (`escape_masked_piece_bytes`), so the only occurrences in the text
    // `Attrlist::parse` splits are the ones it wrote itself, and the restore
    // has nothing to be fooled by. The escape being two-way is what lets the
    // typed pair itself land in `alt` as the document wrote it rather than in
    // escaped form.
    let doc = Parser::default().parse("image:x.png[alt=\u{96}\u{97},++real++]\n");

    let rendered = last_paragraph(&doc);

    assert!(
        !rendered.contains("alt=\"real\""),
        "the typed pair must not restore the passthrough's body: {rendered:?}"
    );

    assert_eq!(
        rendered,
        "<span class=\"image\"><img src=\"x.png\" alt=\"\u{96}\u{97}\" width=\"real\"></span>"
    );

    // The link family's display-text list shares `tokened_bracket`, so it
    // shares the fix: `++real++` stays the second entry (no positional display
    // text, hence the `bare` role and the target standing in for the text),
    // and the typed pair reaches the role verbatim.
    let doc = Parser::default().parse("link:x[role=\u{96}\u{97},++real++]\n");

    let rendered = last_paragraph(&doc);

    assert!(
        !rendered.contains("class=\"bare real\""),
        "the typed pair must not restore the passthrough's body: {rendered:?}"
    );

    assert_eq!(rendered, "<a href=\"x\" class=\"bare \u{96}\u{97}\">x</a>");
}

#[test]
fn a_typed_placeholder_round_trips_through_a_bracket_untouched() {
    // The other half of what the tokener's escape has to be: two-way. With no
    // masked piece anywhere near it, a typed pair is ordinary content, and the
    // escape written over it on the way into `Attrlist::parse` has to come
    // back off before the value is rendered — every consumer of a tokened
    // parse unescapes (`unescape_masked_piece_bytes`), including the
    // no-placeholder early return in `restore_into` that does no restoring at
    // all.
    let doc = Parser::default().parse("image:x.png[alt=a\u{96}\u{97}b]\n");

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"a\u{96}\u{97}b\"></span>"
    );

    // The link family's display-text list, whose values take the same restore
    // and whose *text* takes `restored_value_children`'s own rebuild.
    let doc = Parser::default().parse("link:x[role=a\u{96}\u{97}b]\n");

    assert_eq!(
        last_paragraph(&doc),
        "<a href=\"x\" class=\"bare a\u{96}\u{97}b\">x</a>"
    );

    // And the cross-reference family's `tokened_text`, whose display text and
    // roles are read back through `restored_value_children` and
    // `untranslated_value` respectively.
    let doc = Parser::default().parse(concat!(
        "[[a]]anchor\n",
        "\n",
        "xref:a[t\u{96}\u{97}u,role=r\u{96}\u{97}s]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<a href=\"#a\" class=\"r\u{96}\u{97}s\">t\u{96}\u{97}u</a>"
    );
}

#[test]
fn a_typed_placeholder_round_trips_beside_a_real_masked_piece() {
    // The same round-trip with a genuine masked piece in the same bracket, so
    // the restore walk actually runs: the typed pair has to survive the walk
    // that substitutes the piece beside it, and the piece has to land in its
    // own positional slot rather than in the forged one.
    let doc = Parser::default().parse("image:x.png[alt=a\u{96}\u{97}b,++real++]\n");

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"a\u{96}\u{97}b\" width=\"real\"></span>"
    );

    // The link family's *display text*, where the pair rides in the same
    // value as the piece rather than in a neighbouring one — so the split
    // `restored_value_children` makes on the genuine occurrence has to leave
    // the typed one alone, and `computed_value_children` has to unescape the
    // runs either side of it.
    let doc = Parser::default().parse("link:x[a\u{96}\u{97}b ++real++,role=hl]\n");

    assert_eq!(
        last_paragraph(&doc),
        "<a href=\"x\" class=\"hl\">a\u{96}\u{97}b real</a>"
    );
}

#[test]
fn a_typed_escape_introducer_round_trips_through_a_bracket() {
    // The escape has to be unambiguous against *itself*, so
    // `escape_masked_piece_bytes` escapes its own introducer
    // (`\u{e005}` → `\u{e005}g`). Without that, a document that types the
    // introducer followed by one of the escape's tag characters — `s` here,
    // which names the placeholder's start codepoint — would get back a
    // `\u{96}` it never wrote.
    let doc = Parser::default().parse("image:x.png[alt=a\u{e005}sb,++real++]\n");

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"a\u{e005}sb\" width=\"real\"></span>"
    );

    let doc = Parser::default().parse(concat!(
        "[[a]]anchor\n",
        "\n",
        "xref:a[t\u{e005}su ++real++,role=hl]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<a href=\"#a\" class=\"hl\">t\u{e005}su real</a>"
    );
}

#[test]
fn an_attrlist_level_expansion_cannot_forge_a_bracket_restore() {
    // The parse that splits a tokened bracket (`Attrlist::parse_substituted`)
    // runs no attribute-reference substitution of its own, so nothing can be
    // spliced into a tokened text after the tokener escaped it. Under a
    // `subs=` list naming `macros` without `attributes` a reference therefore
    // stays literal, as in Asciidoctor 2.0.26 — which gives
    // `<img src="x.png" alt="{forge}" width="real">` here — rather than being
    // expanded by the bracket parse (as it used to be, which is what once let
    // a value spelling the placeholder reach `restore_into` unescaped).
    let doc = Parser::default().parse(concat!(
        ":forge: \u{96}\u{97}\n",
        "\n",
        "[subs=macros]\n",
        "image:x.png[alt={forge},++real++]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"{forge}\" width=\"real\"></span>"
    );

    // Under the normal substitutions the reference is expanded by the
    // content-level attributes step, before the tokener runs, so the tokener's
    // own escape covers the value: an escape introducer spliced in that way
    // round-trips whether or not the byte after it is one of the three tags
    // this crate writes — `z` (not a tag) and `s` (a tag) here. Asciidoctor
    // gives the same `alt`/`title` values.
    let doc = Parser::default().parse(concat!(
        ":stray: p\u{e005}zq\n",
        "\n",
        "image:x.png[alt={stray},++real++]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"p\u{e005}zq\" width=\"real\"></span>"
    );

    let doc = Parser::default().parse(concat!(
        ":stray: p\u{e005}sq\n",
        "\n",
        "image:x.png[alt={stray},title=++real++]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"p\u{e005}sq\" title=\"real\"></span>"
    );
}

#[test]
fn a_tokened_bracket_leaves_an_unsubstituted_reference_literal_in_every_family() {
    // Each family that parses a tokened bracket, under `[subs=macros]`: the
    // reference is never expanded, matching Asciidoctor 2.0.26.
    //
    // The link families' display-text list (Asciidoctor:
    // `<a href="x" class="bare {forge}">x</a>`).
    let doc = Parser::default().parse(concat!(
        ":forge: \u{96}\u{97}\n",
        "\n",
        "[subs=macros]\n",
        "link:x[role={forge},++real++]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<a href=\"x\" class=\"bare {forge}\">x</a>"
    );

    // The cross-reference family's `tokened_text` (Asciidoctor:
    // `<a href="#a" class="{forge}">t real</a>`).
    let doc = Parser::default().parse(concat!(
        ":forge: \u{96}\u{97}\n",
        "\n",
        "[[a]]anchor\n",
        "\n",
        "[subs=macros]\n",
        "xref:a[t ++real++,role={forge}]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<a href=\"#a\" class=\"{forge}\">t real</a>"
    );

    // A shorthand role list beside a role the document wrote and a masked
    // piece in a third slot, now under the normal substitutions: the value
    // expanded by the attributes step survives the shorthand scan, which
    // splits on `#`/`.`/`%` — none of which is one of the escape's own tags.
    // Asciidoctor gives the same classes.
    let doc = Parser::default().parse(concat!(
        ":forge: \u{96}\u{97}\n",
        "\n",
        "image:x.png[alt=a,role={forge} hl,title=++real++]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image \u{96}\u{97} hl\"><img src=\"x.png\" alt=\"a\" title=\"real\"></span>"
    );
}

#[test]
fn an_expansion_into_ordinary_content_is_never_escaped() {
    // The other half of the gate: the escape is a property of *tokened* text,
    // and ordinary prose has no such invariant to protect. A content-level
    // attribute-reference substitution splices a value carrying all three
    // reserved codepoints exactly as the document wrote it — nothing
    // downstream of ordinary content unescapes, so escaping here would put
    // the escape's own bytes in the output.
    let doc = Parser::default().parse(concat!(
        ":v: a\u{96}\u{97}b\u{e005}sc\n",
        "\n",
        "plain {v} text\n",
    ));

    assert_eq!(last_paragraph(&doc), "plain a\u{96}\u{97}b\u{e005}sc text");

    // And the same value spliced into an attribute list that was never
    // tokened — a quoted-text span's, which is parsed from the author's own
    // bytes.
    let doc = Parser::default().parse(concat!(
        ":v: a\u{96}\u{97}b\u{e005}sc\n",
        "\n",
        "[.{v}]#hi#\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"a\u{96}\u{97}b\u{e005}sc\">hi</span>"
    );
}

#[test]
fn a_counter_in_a_tokened_bracket_keeps_its_expressions_own_bytes() {
    // Under `[subs=macros]` a counter directive in the bracket is neither
    // displayed nor advanced: the bracket's parse substitutes nothing, as
    // Asciidoctor 2.0.26 does not (`alt="{counter:c:5}"`).
    let doc = Parser::default().parse(concat!(
        "[subs=macros]\n",
        "image:x.png[alt={counter:c:5},title=++real++] {counter:c}\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"{counter:c:5}\" title=\"real\"></span> {counter:c}"
    );

    // Under the normal substitutions the attributes step advances it, before
    // the tokener runs, so the value — fresh from the seed or advanced from
    // persisted state — is escaped by the tokener's own copy and comes back
    // out as the document wrote it. Asciidoctor gives `5`, `q\u{e005}`, `6`
    // and `p\u{e005}sr`.
    let doc = Parser::default().parse("image:x.png[alt={counter:c:5},title=++real++]\n");

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"5\" title=\"real\"></span>"
    );

    let doc = Parser::default().parse("image:x.png[alt={counter:d:q\u{e005}},title=++real++]\n");

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"q\u{e005}\" title=\"real\"></span>"
    );

    let doc = Parser::default().parse(concat!(
        ":e: 5\n",
        "\n",
        "image:x.png[alt={counter:e},title=++real++]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"6\" title=\"real\"></span>"
    );

    let doc = Parser::default().parse(concat!(
        ":f: p\u{e005}sq\n",
        "\n",
        "image:x.png[alt={counter:f},title=++real++]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"p\u{e005}sr\" title=\"real\"></span>",
        "the document's own escape-shaped bytes, persisted in an attribute, must survive a counter advance"
    );
}

#[test]
fn an_unsubstituted_reference_leaves_a_placeholder_where_the_tokener_wrote_it() {
    // A `subs=` list naming `macros` but not `attributes` reaches the macros
    // step with every reference unresolved, and the bracket's parse leaves it
    // so: the text it splits is the one `tokened_bracket` wrote, placeholder
    // and all, byte for byte. Asciidoctor 2.0.26 renders `alt="{name}"` and
    // `class="{name}"` here.
    let doc = Parser::default().parse(concat!(
        ":name: a-much-longer-value\n",
        "\n",
        "[subs=macros]\n",
        "image:x.png[alt={name},title=++real++]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"{name}\" title=\"real\"></span>"
    );

    let doc = Parser::default().parse(concat!(
        ":name: a-much-longer-value\n",
        "\n",
        "[subs=macros]\n",
        "link:x[++real++,role={name}]\n",
    ));

    assert_eq!(
        last_paragraph(&doc),
        "<a href=\"x\" class=\"{name}\">real</a>"
    );
}

#[test]
fn a_quoted_values_own_unescape_moves_a_placeholder_in_the_parsed_value() {
    // Evidence that a byte-offset table recorded against the tokened text
    // could not replace the positional restore.
    //
    // Even if the text `Attrlist::parse` splits were byte-identical to what
    // `tokened_bracket` wrote, a *parsed value* is not a slice of it:
    // `ElementAttribute::parse` skips leading whitespace, strips the name and
    // `=`, strips the quotes, rewrites `\"` to `"` with a plain
    // `String::replace`, and trims trailing spaces — and reports none of
    // that back, returning only the attribute and the offset the entry ends
    // at. The `\"` here sits ahead of the placeholder and shortens the value
    // by one byte, so an offset recorded against the tokened text lands one
    // byte late inside the value even before the four bytes `alt="` accounts
    // for.
    let doc = Parser::default().parse("image:x.png[alt=\"a \\\" b ++real++ c\"]\n");

    assert_eq!(
        last_paragraph(&doc),
        "<span class=\"image\"><img src=\"x.png\" alt=\"a &quot; b real c\"></span>"
    );
}

#[test]
fn a_placeholder_from_an_attribute_value_cannot_forge_a_link_display_text_restore() {
    // The `link:` macro's display-text list shares `tokened_bracket` and
    // `Attrlist::into_owned_restoring` with the image family's bracket (see
    // `a_placeholder_from_an_attribute_value_cannot_forge_an_image_restore`,
    // including why the forged value has to spell the pair exactly and sit
    // ahead of the real passthrough), so the same forgery reaches it through
    // a `role=` attribute sitting beside a real passthrough in the same
    // display-text list, absent the same escape.
    let doc = Parser::default().parse(concat!(
        ":forge: \u{96}\u{97}\n",
        "\n",
        "link:x[role={forge},++real++]\n",
    ));

    let rendered = last_paragraph(&doc);

    assert!(
        !rendered.contains("class=\"bare real\""),
        "the forged attribute value must not restore the passthrough's body: {rendered:?}"
    );

    // With no positional attribute left to be the display text, the target
    // stands in for it and the auto-link `bare` role joins the value the
    // document defined — which reaches the role verbatim, the tokener's escape
    // being two-way.
    assert_eq!(rendered, "<a href=\"x\" class=\"bare \u{96}\u{97}\">x</a>");
}

#[test]
fn a_typed_passthrough_placeholder_cannot_forge_a_passthrough() {
    // The passthrough placeholders are the same kind of in-band mark, and are
    // escaped alongside the cross-reference ones: this document's `<b>` is
    // unescaped output the passthrough asked for, and must appear exactly once.
    let doc = Parser::default().parse("+++<b>+++ and \u{96}0\u{97} tail\n");

    let rendered = last_paragraph(&doc);

    assert_eq!(rendered.matches("<b>").count(), 1, "{rendered:?}");
    assert_eq!(rendered, "<b> and \u{96}0\u{97} tail");
}

#[test]
fn a_typed_placeholder_inside_a_passthrough_cannot_forge_a_cross_reference() {
    // A passthrough's text is spliced back in after the cross-reference
    // substitution ran, so it is restored into text that already carries
    // placeholders.
    let doc = Parser::default().parse(concat!(
        "[[a]]anchor\n",
        "\n",
        "<<a>> +x\u{e000}0\u{e001}+\n",
    ));

    let rendered = last_paragraph(&doc);

    assert_eq!(rendered.matches("<a href=").count(), 1, "{rendered:?}");
    assert_eq!(rendered, "<a href=\"#a\">[a]</a> x\u{e000}0\u{e001}");
}

#[test]
fn a_typed_placeholder_in_a_carried_title_cannot_forge_a_cross_reference() {
    // A block title carried across a section heading is the one content that
    // renders from a deferred template in production, synthesized from the
    // title's inline tree (`carried_title_template`). The template is a
    // structured piece list — a splice point is a variant, not a byte pattern
    // — so the typed sequence here is just bytes inside a literal piece:
    // nothing scans it, and no escaping is needed to keep it apart from the
    // real cross-reference spliced beside it.
    let doc = Parser::default().parse(concat!(
        "[[a]]anchor\n",
        "\n",
        ".x\u{e000}0\u{e001}y <<a>>\n",
        "== Section\n",
        "\n",
        "para\n",
    ));

    let Some(Block::Section(section)) = doc.child_blocks().nth(1) else {
        panic!("expected a section block");
    };

    let title = section
        .child_blocks()
        .next()
        .expect("expected the section's first child block")
        .title()
        .expect("expected the carried title");

    assert_eq!(
        title.matches("<a href=").count(),
        1,
        "the title wrote one cross-reference; got {title:?}"
    );

    assert_eq!(title, "x\u{e000}0\u{e001}y <a href=\"#a\">[a]</a>");
}

#[test]
fn a_typed_marker_sentinel_does_not_truncate_a_section_reftext() {
    // The footnote-marker sentinels bracket a marker so it can be excised from
    // a section's reference text and auto-generated ID. A typed start sentinel
    // would otherwise open a span that the real marker's end sentinel closes,
    // swallowing the title text in between.
    let doc = Parser::default().parse(concat!(
        "== Alpha\u{e002}beta footnote:[a note]\n",
        "\n",
        "body\n",
    ));

    let Some(Block::Section(section)) = doc.child_blocks().next() else {
        panic!("expected a section block");
    };

    let title = section.section_title();

    // The heading keeps every character the document wrote, plus its footnote
    // marker.
    assert!(title.starts_with("Alpha\u{e002}beta"), "{title:?}");
    assert!(title.contains(r#"class="footnote""#), "{title:?}");

    // The reference text (and the ID derived from it) drops only the footnote
    // marker.
    assert_eq!(section.id(), Some("_alphabeta"));
}

/// Returns the rendered text of the last paragraph together with the number of
/// warnings the parse recorded — an unresolved cross-reference both renders its
/// fallback and warns, so the count is what separates "resolved" from "looks
/// resolved".
fn last_paragraph_and_warnings(source: &str) -> (String, usize) {
    let doc = Parser::default().parse(source);
    let warnings = doc.warnings().count();

    let mut rendered = String::new();
    for block in doc.descendant_blocks() {
        if let Block::Simple(simple) = block {
            rendered = simple.content().rendered().to_string();
        }
    }

    (rendered, warnings)
}

#[test]
fn a_natural_cross_reference_matches_a_title_holding_a_sentinel() {
    // A natural cross-reference matches on the target's *reference text*, which
    // for a section is its rendered title — the document's own text, held
    // outside the escaped form the substitution works in. The target is read
    // out of escaped text, so it leaves escaped form to be matched, or a title
    // carrying a reserved codepoint could never be referenced by name.
    let (rendered, warnings) =
        last_paragraph_and_warnings("== Alpha\u{e000}beta\n\nSee <<Alpha\u{e000}beta>>.\n");

    assert_eq!(warnings, 0, "reference did not resolve: {rendered:?}");
    assert_eq!(
        rendered,
        "See <a href=\"#_alphabeta\">Alpha\u{e000}beta</a>."
    );
}

#[test]
fn an_id_holding_a_sentinel_reaches_the_output_as_written() {
    // An ID assigned to inline quoted text is read out of escaped text, and
    // reaches the output as the document wrote it, on the span and in a
    // cross-reference to it. The reference is unresolved, and reported: as in
    // Asciidoctor 2.0.26, the ID of quoted text is never cataloged.
    let doc = Parser::default().parse("[#a\u{e000}b]#phrase#\n\nSee <<a\u{e000}b>>.\n");

    let paragraphs: Vec<&str> = doc
        .descendant_blocks()
        .filter_map(|block| match block {
            Block::Simple(simple) => Some(simple.content().rendered()),
            _ => None,
        })
        .collect();

    assert_eq!(
        paragraphs,
        [
            "<span id=\"a\u{e000}b\">phrase</span>",
            "See <a href=\"#a\u{e000}b\">[a\u{e000}b]</a>.",
        ]
    );

    assert_eq!(
        doc.warnings()
            .map(|warning| warning.kind.clone())
            .collect::<Vec<_>>(),
        [crate::warnings::WarningKind::PossibleInvalidReference {
            target: "a\u{e000}b".to_owned()
        }]
    );
}

#[test]
fn a_cross_reference_matches_a_block_id_holding_a_sentinel() {
    // A block's ID comes from its attribute list, which is parsed from the
    // source and so never enters escaped form at all. The target it is matched
    // against does, which is why the two meet unescaped.
    let (rendered, warnings) =
        last_paragraph_and_warnings("[#a\u{e000}b]\nparagraph\n\nSee <<a\u{e000}b>>.\n");

    assert_eq!(warnings, 0, "reference did not resolve: {rendered:?}");
    assert_eq!(rendered, "See <a href=\"#a\u{e000}b\">[a\u{e000}b]</a>.");
}

#[test]
fn a_typed_escape_introducer_round_trips() {
    // The codepoint that introduces an escaped sentinel is itself escaped, so a
    // document that types it — even followed by a character that is otherwise
    // an escape tag — gets it back verbatim rather than as some other sentinel.
    let doc = Parser::default().parse("x\u{e004}ay\u{e004}gz\n");
    assert_eq!(last_paragraph(&doc), "x\u{e004}ay\u{e004}gz");
}

/// A source whose ids carry a typed escape introducer beside both
/// cross-reference spellings. `\u{e004}b` in the id is the sequence a
/// decode-once pass corrupts: `\u{e004}` introduces an escaped sentinel and `b`
/// is one of its tags.
const SENTINEL_ID_SOURCE: &str = concat!(
    "[#a\u{e004}b]\n",
    "The target.\n",
    "\n",
    "See <<a\u{e004}b>> and xref:a\u{e004}b[a *b, c* d,role=hl].\n",
);

#[test]
fn a_resolved_destination_holding_a_sentinel_survives_resolution() {
    // The destination comes back from the **resolver**, which was handed the
    // document's own text and answered in kind — so it is not in escaped form
    // and must not be decoded on its way into the output. The paragraph's
    // rendering is a fold of its tree at the end of resolution, whose text is
    // the document's own; the historical hazard this pins was the template
    // path's decode-once pass, which turned `#a\u{e004}b` into `#a\u{e001}`.
    //
    // The second anchor is whole rather than cut short inside its span since
    // the deferral divergence closed — the sentinel handling this test is
    // about is unchanged by that, and the expected bytes simply carry the
    // tree's reading now.
    let (rendered, warnings) = last_paragraph_and_warnings(SENTINEL_ID_SOURCE);

    assert_eq!(warnings, 0, "reference did not resolve: {rendered:?}");

    assert_eq!(
        rendered,
        concat!(
            "See <a href=\"#a\u{e004}b\">[a\u{e004}b]</a> and ",
            "<a href=\"#a\u{e004}b\" class=\"hl\">a <strong>b, c</strong> d</a>."
        ),
        "the id reaches the output as the document wrote it"
    );
}

#[test]
fn a_title_keeps_a_resolved_sentinel_too() {
    // The same crossing with the **title** container, which resolves through
    // the document-order title pass on a path of its own.
    let mut parser = Parser::default();

    let doc = parser.parse(concat!(
        "[#a\u{e004}b]\n",
        "The target.\n",
        "\n",
        ".See <<a\u{e004}b>> and xref:a\u{e004}b[a *b, c* d,role=hl]\n",
        "A paragraph.\n",
    ));

    let titles: Vec<String> = doc
        .descendant_blocks()
        .filter_map(|block| block.title().map(str::to_string))
        .collect();

    assert!(
        titles
            .iter()
            .any(|t| t.contains("href=\"#a\u{e004}b\"") && !t.contains('\u{e001}')),
        "a resolved destination was decoded in a title: {titles:?}"
    );
}
