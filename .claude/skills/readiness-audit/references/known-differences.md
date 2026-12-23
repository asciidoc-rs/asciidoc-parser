# Differences that are not findings

Recorded during the audit of 0.33.0 (commit `f6d6747`, December 2026) against Asciidoctor 2.0.26. Each entry
differs from Asciidoctor and was judged not to be a defect of this parser, for the reason given. Several
seed probes exist to pin these, so they stay in the "still differing" count on purpose.

This is a snapshot. Before relying on an entry, check that the behavior is still what it describes; an
entry whose reason no longer holds (the pinning test is gone, the maintainer changed their mind, the
converter was fixed) should be removed. List these in the report under "not reported as defects", so the
maintainer can overrule any of them.

## Contents

1. Out of scope by documentation
2. Deliberate in the parser
3. Asciidoctor's own bugs and quirks
4. Converter-level (asciidoc-html5)
5. Noise

## 1. Out of scope by documentation

The README section "No planned support for some AsciiDoc features" is the source of truth; read it at the
start of every audit, because it changes. At the time of writing it excluded: UTF-16 input; doctypes
other than `article`, including book parts, level-0 headings in the body and `[partintro]`; `compat-mode`;
setext (two-line) titles; back ends other than HTML; `{set:name:value}` inline attribute entries; includes
by URL; the `"File > Save"` menu shorthand. The README section on extensions excludes those as well.

`scripts/classify.py` tags corpus inputs that use these features. In hand-written probes, simply do not
use them.

## 2. Deliberate in the parser

| Difference | Why it stands |
| --- | --- |
| `javascript:` link targets are rejected; attribute values are escaped in more places than Asciidoctor escapes them | Hardening, described in the README's security section. |
| Resource caps: include depth (Asciidoctor recurses to 64), `[cols="88888881"]`, `indent=99999`, the `max-*` attributes | Deliberate limits; a document cannot raise them. |
| A footnote in a section title is numbered in document order; Asciidoctor numbers it out of sequence. The footnote's number also stays out of the auto-generated section ID (`== footnote:[x] title` gets `_title`; Asciidoctor gives `_1_title`) | Tracked as intentional in issue 594; the one remaining `#[ignore]` in `substitutions_test.rs` documents it, and the comment in `parser/src/blocks/section.rs` where the title's substitutions are applied explains both halves. |
| A footnote in the document title is registered, and numbered first, even when embedded output hides the title. Asciidoctor leaves it out and numbers the body's footnotes from 1 | Accepted by the maintainer while following up issue 1638. Asciidoctor converts the title only when something reads it, so its catalog depends on the output mode. The crate converts the title while parsing, before the mode is known. Standalone output, and embedded output with `showtitle`, match. Tests `title_with_footnote_and_later_defined_reference_registers_once` and `a_doctitle_entry_with_a_footnote_defines_it_for_the_title` in `document/header.rs`. |
| Counters in section titles are numbered in document order | Same family as the section-title footnote case: Asciidoctor evaluates titles at parse time and paragraphs at conversion time. |
| An `appendix-number`, `chapter-number` or `appendix-caption` entry in a section's body applies from the next section on. In Asciidoctor it reaches back to the section it is written in: `:appendix-number: C` inside the first appendix makes that one D and the next E, where the crate gives A and D | Declined in issue 1775, item 1. Asciidoctor numbers a section only after parsing its body. An entry written ahead of the next appendix is meant for that one, and numbering late also leaves the number out of a subsection's reference to its own parent (`Appendix , First`, with the ID `_sub_appendix_first`). Tests `entry_in_an_appendix_letters_the_next_one` and `chapter_number_entry_in_a_chapter_numbers_the_next_one` in `blocks/section.rs`. |
| A forward cross reference inside a section title resolves; Asciidoctor prints `[id]` | The crate resolves references after parsing. Better output, and pinned by tests. |
| Well-nested HTML where Asciidoctor's regex passes produce mis-nested tags (for example `` #`CB###2`# ``, `*x _y* z_`) | The inline AST cannot represent mis-nesting, on purpose. |
| `<<a +++b+++ c>>`: a passthrough inside a cross reference target | Pinned by the snapshot `xref_passthrough_divergence.txt`. |
| `{cxx}` resolves to `C++`; Asciidoctor 2.0.26 leaves it unresolved | The language documentation defines `cxx`; `cpp` is the deprecated spelling (`parser/src/parser/built_in_attrs.rs`). |
| A natural cross reference to a title that contains formatting (``<<Using `foo`>>``) does not resolve | Recorded as deliberate in the crate's tests. |
| `btn:`, `kbd:`, `menu:` content that contains formatting, a character attribute such as `{nbsp}`, or part of a passthrough is not recognized. `kbd:[Ctrl++] … kbd:[Ctrl+-]` is the common way to hit the last one: the two `+` signs form a passthrough across both macros, and Asciidoctor's own output for it is garbled | Test `a_ui_macro_crossing_an_opaque_piece_is_a_documented_divergence`. |
| `attribute-missing: drop` has no effect in content where a formatting span crosses a line break | Recorded as deliberate in the crate's tests. |
| In a list item, the lines from a literal paragraph to the next blank line are the item's, but two things there are read differently. An item of the same list starts a sibling item; Asciidoctor nests it in the item above. A delimited block with a blank line inside ends the list and stays whole; Asciidoctor cuts it in two at that blank line | Asciidoctor's result is an artifact of how it buffers lines, and loses the document's structure. Issue 1773, item 7. Module `lines_below_a_literal_paragraph` in `blocks/tests/list_edge_cases.rs`. |
| An attribute entry between two lines of description list text (`a:: A`, `:x: y`, `more`) has no effect. In Asciidoctor, it has none on text below the list either, but it does apply to what is read while parsing: a later section title or block attribute list | Asciidoctor applies the entry while parsing and forgets it to convert, so one document shows both values. The crate has one value, and keeps the one that text shows. Issue 1773, item 1. Test `does_not_affect_later_attribute_lists` in `blocks/tests/list_edge_cases.rs`. |
| Two or more blank lines below a description list term with no text, a paragraph with a block style (`[quote]` above `text`) ends the list; Asciidoctor keeps it in the item | Known gap, not a ruling. Left over from issue 1773, item 6, which made the crate read any other attribute line there as Asciidoctor does. Test `with_a_block_style` in `blocks/tests/list_edge_cases.rs`. |
| Attaching a block to an ancestor list item (blank lines before `+`) at three or more levels of nesting goes up one level per blank line; Asciidoctor attaches to the outermost item | The crate follows the language documentation's rule. It holds whatever the `+` attaches: with an indented paragraph below it (`* a`, `** b`, blank, `+`, `  lit`), Asciidoctor gives the paragraph to the innermost item instead. A literal paragraph that the innermost item holds above the blank lines makes no difference to the level (issue 1806). Test `literal_paragraph_below_a_nested_item::above_a_list_continuation` in `blocks/tests/list_edge_cases.rs`. |
| Two or more blank lines between two items of a nested list (`* a`, `** b`, two blank lines, `** c`) split it into two lists; Asciidoctor keeps one | Known gap, not a ruling. Found while fixing issue 1806 and left alone there. An item that holds only its text gives up one blank line per level, for the `+` rule above. With a literal paragraph below `b`, the list stays whole. |
| A comment line between a list item's text and the blank line above an indented paragraph (`a:: A`, `// c`, blank, `  lit`) changes nothing: the paragraph is a literal one. Asciidoctor makes it an ordinary paragraph in a description list, and in any list ends it at the next list item line | Known gap, not a ruling. Found while fixing issue 1806; nesting plays no part in it. |
| In a description list item, directly below a literal paragraph, an attribute line above the next term (`a:: A`, blank, `  lit`, `[.r]`, `c:: C`) starts a new list, and one above an indented line decorates a literal paragraph. Asciidoctor drops the first and keeps one list, and makes the second an ordinary paragraph | Known gap, not a ruling. Found while fixing issue 1806; nesting plays no part in it. |
| `cols="0,1"` and `[width=0]` are treated as unset | Deliberate. |
| `:author: Jane Doe <jd@example.com>` as an attribute entry populates `{email}` and leaves the address out of the name parts; Asciidoctor leaves `{email}` unset and keeps the address in the last name | Asciidoctor takes an email only from the author line. Test `email_in_author_entry_follows_the_entry` in `document/header.rs` records that the crate's reading is its own. It covers email addresses only, for names of any length: other text in brackets (`<Acme Corp>`, a URL) stays in the name, as in Asciidoctor (issue 1781, test `author_entry_takes_only_an_address_as_its_email`). An `:author:` value in a `pass:` macro, and any `:author_N:` or `:authors:` value, never gives an email, also as in Asciidoctor (issue 1800, test `indexed_author_entries_never_take_an_email`). |
| `pass:[Jane Doe <Acme Corp>]` in an `:author:`, `:author_N:` or `:authors:` entry gives the last name `Doe`; Asciidoctor gives the middle name `Doe` and an empty last name | Asciidoctor strips the bracketed text and splits what is left, and the space before the brackets makes one more, empty, part. The crate trims that space (issue 1800). Test `indexed_author_entries_keep_bracketed_text_and_strip_tags` in `document/header.rs`. |
| `{counter:n}` on the author line (`Ann {counter:n}`) advances the counter twice, and `{author}`, `{firstname}` and `{authors}` all show the first value. Asciidoctor advances it three times, and shows `Ann 2`, `Ann 1` and `Ann 3` | Known gap, not a ruling. Asciidoctor resolves the references once for each attribute that the line sets, so one author has three names there. The crate resolves them once for the rendered name and once for the raw one, so `Author::raw_name()` can also show the next value. Left alone in issue 1811, which made a counter in an `:author:` *entry* advance once, as in Asciidoctor. |
| Include `indent` leaves a block alone when one of its lines is already flush left | The language documentation's WARNING says so; `include_with_indent.rs` asserts it. The tab-handling half of the same code was a real finding (issue 1644). |
| Per-macro `imagesdir=` on an image is honored; `window=` on an internal `xref:` is emitted | The crate follows the language documentation here; Asciidoctor 2.0.x does not implement either. |
| Whitespace after the target of a shorthand cross reference is dropped: `<<s , t>>` and `<<s >>` link to `#s`. Asciidoctor links to `#s ` | Declined in issue 1775, item 4: no element can have an ID that ends in a space, so Asciidoctor's link is always broken. The `xref:s [t]` macro keeps the space in both. Test `space_around_a_shorthand_target_is_dropped` in `tests/xref.rs`. |
| `image:a.png[link=self]` links to the image; Asciidoctor writes `href="self"` for an inline image | Declined in #1690 (issue 1640): a literal `self` is never what an author means. The comment in `render_icon_or_image` records it. |
| A caption label that is set to nothing (`:table-caption:`, and the same for `figure`, `example`, `listing` and `appendix`) is read as unset: the block has a title and no number, and an appendix heading starts with `A. `. Asciidoctor drops only the label, which leaves ` 1. T` and ` A: S` | Declined in issue 1810: the stray space in front shows that nobody designed that result, and the language documentation describes only unsetting the label. An author who writes this wants no caption. Tests `an_empty_caption_attribute_is_deliberately_read_as_unset` in `blocks/caption.rs` and `an_empty_appendix_caption_is_deliberately_read_as_unset` in `blocks/section.rs`. |
| An unknown `frame`, `grid` or `stripes` value on a table falls back to the default; Asciidoctor writes it into the class | Declined in #1686 (issue 1652, item 7): the values are public enums with a documented fallback. |
| The attribute list on quoted text is parsed in full: `[role=red]#a#` gets the class `red`, `[x.y]#b#` gets `x y`, `[.a,role=b]#c#` gets `a b`, `[id=i]#d#` gets an ID, and `[#i.a%opt]#x#` gets the class `a`. Asciidoctor's simplified parser gives the classes `role=red`, `x.y`, `a`, `id=i` and `a%opt`. So a repeated name or a `None` follows the rules of every other attribute list: `[role=a,role=b]#e#` gets `b` and `[role="None"]#f#` gets `None`, where Asciidoctor gives `role=a` and `role="None"` | Declined in #1690 (issue 1669, items 3 and 10): the crate's reading is what an author writing those lists means. The doc comment of `Attrlist::quoted_text_roles` records it. Test `repeated_names_before_formatted_text` in `attributes/attrlist.rs` pins the repeated names and `None`. |
| ` ---` (one to three leading spaces) is a literal paragraph; Asciidoctor makes it a thematic break | Declined in #1689 (issue 1659, item 9): leading whitespace makes a literal paragraph in AsciiDoc generally. The port in `asciidoctor_rb/text_test.rs` records it. |
| `Document::doctitle()` is `None` for a document without a title, where Asciidoctor's `Document#doctitle` goes on to the title of the first section | A converter that shows `doctitle()` above the body, as asciidoc-html5 does under `showtitle`, would repeat the section's heading there. A reference to the document (`<<#>>`) does show the first section's title (issue 1767). The accessor's doc comment says how to get it for an HTML `<title>`. Test `doctitle_does_not_fall_back_to_the_first_section` in `tests/document_title.rs`. |
| `{title}` in a block attribute line (`[.{title}]`), below a `:title:` entry in the header, is not resolved | Asciidoctor reads such lines while parsing, when the header's `title` is still set, though the body's text no longer sees it. Left alone in issue 1768, which is about the document's title and not about references to the attribute. Headings and block titles converted during the parse do resolve it. |
| Below `:toc: preamble` or `:toc: macro`, a heading with an explicit ID that shows the document's title (`[#a]`, `== S <<#>>`) takes the `title` attribute in effect at the heading; Asciidoctor takes the one in effect at the table of contents | Left alone in issue 1768: it needs a body `:title:` entry between the two. An automatically placed table of contents is handled. |
| A named style on a later attribute line than the positional one, beside shorthand (`[quote]` above `[.r,style=x]`), is ignored: the block's style stays `quote`. Asciidoctor records `x`, though it still parses the block as a quote | An accident of how Asciidoctor merges the lines: it applies the positional style again only when a line has no first positional attribute, so `[style=x]` or one more line restores `quote`. Everywhere else a positional style wins. Matching it means keeping line order in the merged list, for a combination with no use. Test `positional_style_wins_across_lines` in `blocks/tests/named_style.rs`. |
| An attribution or citation with an empty value (`[quote,""]`, `[quote,A,citetitle=]`) is treated as absent. Asciidoctor writes a dash with nothing after it, or an empty `<cite>` | An empty attribution line is never what an author means, and the `extract_attribution` doc comment in `blocks/quote.rs` records the crate's reading. An empty *positional* value does still replace a named one, as in Asciidoctor (issue 1799). Test `empty_positional_attribution_hides_the_named_one`. |
| `attribution=` or `citetitle=` above a Markdown quote (`> x`) with no `--` line, or `citetitle=` above a quoted paragraph whose `-- Me` line gives no source, is ignored; Asciidoctor uses it | Known gap, not a ruling. Found while fixing issue 1799 and left alone there: it is about a named attribute with nothing positional beside it. |
| A later attribute line whose first position is blank (`[verse]` above `[,A]`) keeps the style of the line above; Asciidoctor drops it, so a paragraph below is an ordinary one, and a `____` block is a quote | Left alone in issue 1799, which made a blank *later* position clear the value above it. The first position also carries the ID, roles and options, which Asciidoctor keeps, so losing only the style is an accident of how it stores the line. |
| A line above a block whose first entry is a text with a space in it, or is empty, keeps the style of the line above that: `[quote]` above `[Two words]` or `[,A]` still makes a quote block; Asciidoctor makes a paragraph | Known gap, not a ruling. Found while fixing issue 1812, whose fix reads the value for an image's alt text only: using it for the style would change how blocks are parsed. |

## 3. Asciidoctor's own bugs and quirks

Do not report the crate for declining to copy these.

| Input | What Asciidoctor does |
| --- | --- |
| `ifeval::['a' == "a"]` | Evaluates to false because of a slicing bug in its expression parser. |
| `[separator=\|\|]` on a table | Strips only one character of a two-character separator at line start. |
| `include::a.rb[lines=0..2;-1]` | Produces an empty block. |
| An attribute entry on the last line of a delimited block | Does not take effect in Asciidoctor; it does in the crate. |
| `> a [[md]]b` (an inline anchor in a Markdown quote) | Catalogs the quote's lines twice, so every anchor in it logs `id assigned to anchor already in use`. The crate catalogs it once, with no warning. Test `anchor_cataloging::deliberate_divergence::markdown_quote_paragraph_is_cataloged_once`. |
| A table cell whose first line starts with `[[` but not with an anchor (`[[ x`), above a line that starts with one (`[[id]]y`) | Catalogs the anchor on the later line: the cell's leading-anchor pattern is anchored by Ruby's `^`, which matches at the start of any line. The crate catalogs only an anchor that starts the cell (test `anchor_leading_a_later_line_is_not_cataloged` in `tables_test.rs`). |
| `a +[[pt]]+ b` (an inline anchor inside a passthrough: `+…+`, `+++…+++`, `` `+…+` ``, `$$…$$`, `pass:[ …]`) | Catalogs `pt`, though the passthrough renders `[[pt]]` as text and no element has the id: `catalog_inline_anchors` scans a paragraph's raw lines before passthroughs are extracted. So `<<pt>>` links to a fragment that does not exist, and nothing reports it. Beside a real `[[pt]]`, the literal one takes the id: the real anchor logs `id assigned to anchor already in use`, and `<<pt>>` shows the literal one's reference text. The scan misses `pass:[[[pt]]]` and never reads list-item text or table cells. The crate catalogs only anchors that render, so it reports the reference. Tests `anchor_cataloging::deliberate_divergence::anchor_spelled_in_a_passthrough_is_not_cataloged` and `…_is_no_duplicate`. |
| `[[[id,_Italic_ Ref]]]`: formatting in a bibliography label | Escapes the label's markup a second time in the entry itself (`[&lt;em&gt;Italic&lt;/em&gt; Ref]`), though a reference to it shows `[<em>Italic</em> Ref]`. An attribute reference in the label is resolved in the entry and left as written in a reference to it. The crate shows the formatted label, with the attribute resolved, in both places (issue 1734). |
| `[style=bibliography]` above `* [[[id,Label]]] …`: a named style on a list with labeled entries | Shows `[Label]` in the entry but `[id]` in a reference to it: the named style reaches the conversion of the entry and not its registration. With `[bibliography]`, both show `[Label]`, and the crate does that for either spelling. Test `named_bibliography_style` in `blocks/tests/named_style.rs`. |
| An author line entry that resolves to nothing (`{empty}; Jane Doe`) or is only whitespace (`Jane Doe;  ; Ann Lee`) | Treats the first as an author until the header ends, which leaves the attributes of a position past `authorcount` set, a `{` in `authorinitials`, and empty names in `authors`; counts the second as an author with no name. The crate leaves both out from the start (issue 1726, items 1, 3 and 4; issue 1732, item 4). Test `an_unnamed_author_is_deliberately_not_kept` in `document/header.rs`. |
| An `:author:`, `:authors:` or `:author_1:` entry that resolves to nothing but spaces (`:author: {empty} {empty}`, `:author: {sp}`, `:author: pass:[ ]`), or a name that ends in one (`:author: Jane {empty}`) | Counts the first as an author whose name is empty: `{authorcount}` is `1`, and `author`, `firstname`, `authorinitials` and `authors` are all set to nothing. Gives the second an empty `lastname`. The crate leaves an unnamed author out, as above: the attribute keeps its spaces, and `{authorcount}` is `0`. An author line's authors stand when such an entry follows it. Declined in issue 1774, item 7: such a value names nobody, so there is no author to report. Test `an_author_entry_that_is_only_spaces_is_deliberately_not_an_author` in `document/header.rs`. |
| A reference to a later title, in a heading whose ID is generated (`== First <<later>>`), or in a title with a `{` in it on a block with an ID (`.See <<later>> {x}` above `[#b]`) | Converts the heading or title while it parses, before the target exists, so the reference stays `[later]`. The crate shows the target's title. See the module docs of `document/title_refs.rs`. |
| A footnote in a block title that goes unused: one above a section heading whose first block has a title of its own | Never converts the title, so it has no such footnote. The crate converts a title where it is written, so the footnote takes a number and is listed. Found while fixing issue 1809. |
| A natural reference in a title (`== Tb <<Some Title>>`) | Converts every title in the middle of converting this one, so a reference in one of the others can stay `[id]`. The crate shows the text of its target. See `convert_targets` in `document/title_refs.rs`. |
| A document title, or an untitled document's first section title, that itself holds a reference (`= T <<later>>`), with a `<<#>>` in the body | The text of `<<#>>` depends on the output mode. In a standalone document the page's title is converted first, and its own reference resolves; in embedded output `<<#>>` converts it, and the reference inside stays in brackets (`T [later]`). The crate does not know the mode. It follows the standalone order for a document title and the embedded order for a first section, as for any section title a reference reaches before its heading. |
| `footnote:[N <<s>>]` where the text of `<<s>>` ends in a bracketed fallback (`First [t]`) | Ends the footnote at the fallback's `]`, which cuts the note short and spills the rest into the paragraph. |
| `link:a[kbd:[\]],title=t]`: a macro whose own text holds a `]`, inside the brackets of another macro (also `link:a[*xref:s[b\]c]*,role=r]`, where Asciidoctor reads the outer macro first) | Ends one of the two macros at the wrong bracket. Its passes run over text in which the other macro, or its backslash, is already replaced, so a bare `]` stands where the author escaped one. The rest of the list spills into the paragraph (`,title=t]`). The crate ends each macro at its own bracket. Found in issue 1807, which is about the backslash and leaves this alone. |

## 4. Converter-level (asciidoc-html5)

The parser's tree is right; the converter's HTML differs. These belong on the converter's tracker, which
may be outside the session's reach, so list them in the report.

- A custom style on an open block is not emitted as a class; `[stem]` over `--` loses its class.
- `[options=…]` on the attribute line above `video::` or `audio::` is ignored.
- So are `width=`, `height=` and `poster=` on the attribute line above `video::`.
- Block images: `>` is escaped in `src`; `&` in a target becomes `&amp;amp;`; `//` in the `imagesdir`
  path is handled differently; a mid-document `:imagesdir:` applies its final value to earlier images.
- Source blocks: `>` is escaped in the language class; `[,lang]` above a fenced block is honored where
  Asciidoctor ignores it; `` ```,linenums `` emits an empty language class.
- `notitle` and `embedded` are not set for embedded conversion; `:showtitle:` and `:doctype: inline` set
  in the body behave differently.
- A description list item whose text is `{empty}` does not get the empty `<dd><p></p></dd>`, although the
  parser reports `has_empty_principal_text`.
- `[indent=N]` and `tabsize` re-indent an implicit (indented) literal paragraph.
- A table cell's blank line does not separate paragraphs when the source has CRLF line endings: the
  converter looks for `\n\n` in the cell's source span. The parser's cell content has it (issue 1694).
- `[levels=…]` on the attribute line above `toc::[]` is ignored (one inside the macro is read); the
  `sectlevel` class differs when a heading level is skipped.
- `[comment]` above a list, a block macro or a delimited block is handled differently; `[role=]` leaves
  different class spacing.
- "Unresolved directive in …" prints the full path; an "unsupported block context 'quote'" comment
  appears in one case; an empty `sectionbody` differs by a blank line; the standalone header `div` and
  `mailto:` rendering have small differences.

## 5. Noise

- Clock values (`{docdatetime}`, `{localtime}`, "Last updated") differ between any two runs.
- Whitespace-only differences in the HTML are almost always the converter's layout.
- Absolute paths in error messages for include probes (`incpairs.py` prints the directory as `<DIR>`).
